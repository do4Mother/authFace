//! `face-auth --serve`: the root side of face unlock for the KDE lock screen.
//!
//! systemd starts one process per connection, with the connection as standard
//! input. Any local user can connect, so nothing is read from the client: the
//! kernel says who it is, and logind whether that user is at this machine.

use crate::protocol::Verdict;
use face_auth_core::handover::Handover;
use face_auth_core::limit::LIMIT_DIR;
use face_auth_core::liveness::PASS_MARK;
use face_auth_core::{user, Ended, FaceAuth, FaceAuthConfig, Measurement, Outcome};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::net::Shutdown;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const LOGINCTL: &str = "/usr/bin/loginctl";

/// In the service's root-only runtime directory.
const LOCK_PATH: &str = "/run/face-auth/scan.lock";
/// Outlasts a scan of the default length that is still running.
const LOCK_PATIENCE: Duration = Duration::from_secs(6);
const LOCK_RETRY: Duration = Duration::from_millis(100);

static TERMINATED: AtomicBool = AtomicBool::new(false);

/// How a scan ended, or the reason why no face was judged.
type ScanResult = Result<Outcome, String>;

/// Serves the connection on standard input and returns the exit code.
pub fn run() -> i32 {
    let conn = match connection() {
        Ok(conn) => conn,
        Err(e) => {
            eprintln!("--serve needs a Unix socket as standard input: {e}");
            return 2;
        }
    };
    // SAFETY: takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("--serve must be started by systemd as root");
        return 2;
    }
    // Without the handler, SIGTERM would leave the infrared light on.
    if let Err(e) = stop_on_sigterm() {
        eprintln!("cannot handle SIGTERM: {e}");
        return 2;
    }
    answer(&conn, &is_at_this_machine, &mut scan_and_log);
    0
}

/// Scans for the user at the other end of `conn` if `active` allows it, and
/// sends the verdict. `scan` is given a check for when to give up, and a way to
/// send its verdict before it returns. Only the first verdict is sent.
pub fn answer(
    conn: &UnixStream,
    active: &dyn Fn(u32) -> bool,
    scan: &mut dyn FnMut(u32, &dyn Fn() -> bool, &mut dyn FnMut(Verdict)) -> Verdict,
) {
    let stop = || TERMINATED.load(Ordering::Relaxed) || client_left(conn);
    let mut sent = false;
    let mut send = |verdict: Verdict| {
        if !std::mem::replace(&mut sent, true) {
            // Fails if the client has gone, and then nobody needs the answer.
            let _ = (&*conn).write_all(&[verdict.to_byte()]);
            // The client reads to the end.
            let _ = conn.shutdown(Shutdown::Write);
        }
    };
    let verdict = match peer_uid(conn) {
        Ok(uid) if active(uid) => scan(uid, &stop, &mut send),
        Ok(_) => Verdict::NoVerdict,
        Err(e) => {
            log("unknown", &Err(format!("cannot identify the client: {e}")));
            Verdict::NoVerdict
        }
    };
    send(verdict);
}

/// Whether `loginctl show-session` describes the active, local session of `uid`.
pub fn owns_active_session(session: &str, uid: u32) -> bool {
    let user = format!("User={uid}");
    [user.as_str(), "Remote=no", "Class=user", "State=active"]
        .iter()
        .all(|wanted| session.lines().any(|line| line == *wanted))
}

fn connection() -> io::Result<UnixStream> {
    let fd = io::stdin().as_fd().try_clone_to_owned()?;
    let conn = UnixStream::from(fd);
    let mut domain: libc::c_int = 0;
    // SAFETY: SO_DOMAIN fills in a c_int.
    unsafe { socket_option(&conn, libc::SO_DOMAIN, &mut domain)? };
    if domain != libc::AF_UNIX {
        return Err(io::Error::other("it is another kind of socket"));
    }
    Ok(conn)
}

/// The user who connected, as recorded by the kernel.
fn peer_uid(conn: &UnixStream) -> io::Result<u32> {
    let mut peer = libc::ucred {
        pid: 0,
        uid: libc::uid_t::MAX,
        gid: libc::gid_t::MAX,
    };
    // SAFETY: SO_PEERCRED fills in a ucred.
    unsafe { socket_option(conn, libc::SO_PEERCRED, &mut peer)? };
    Ok(peer.uid)
}

/// # Safety
/// `T` must be the plain C type that the kernel fills in for `option`.
unsafe fn socket_option<T>(
    conn: &UnixStream,
    option: libc::c_int,
    value: &mut T,
) -> io::Result<()> {
    let mut len = std::mem::size_of::<T>() as libc::socklen_t;
    let value = ptr::from_mut(value).cast();
    if libc::getsockopt(conn.as_raw_fd(), libc::SOL_SOCKET, option, value, &mut len) != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Whether the client closed its end. Input from it is ignored.
fn client_left(conn: &UnixStream) -> bool {
    let mut poll = libc::pollfd {
        fd: conn.as_raw_fd(),
        // POLLHUP and POLLERR are always reported.
        events: libc::POLLRDHUP,
        revents: 0,
    };
    // A failing poll also ends the scan: nothing else would notice a hangup.
    // SAFETY: `poll` is one valid pollfd.
    unsafe { libc::poll(&mut poll, 1, 0) != 0 }
}

extern "C" fn on_sigterm(_signal: libc::c_int) {
    TERMINATED.store(true, Ordering::Relaxed);
}

/// Makes SIGTERM end the scan through normal cleanup.
fn stop_on_sigterm() -> io::Result<()> {
    let handler: extern "C" fn(libc::c_int) = on_sigterm;
    // SAFETY: all zeroes is a valid sigaction, and the handler only stores to an
    // atomic, which is async-signal-safe.
    let done = unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handler as libc::sighandler_t;
        libc::sigaction(libc::SIGTERM, &action, ptr::null_mut())
    };
    if done != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Whether `uid` owns the active session on seat0. Logs a refusal.
fn is_at_this_machine(uid: u32) -> bool {
    let refusal = match active_session() {
        Ok(session) if owns_active_session(&session, uid) => return true,
        Ok(_) => "not the user of the active local session".to_string(),
        Err(reason) => reason,
    };
    let name = user::lookup_uid(uid).map_or_else(|_| uid.to_string(), |info| info.name);
    log(&name, &Err(refusal));
    false
}

fn active_session() -> Result<String, String> {
    let id = loginctl(&["show-seat", "seat0", "-p", "ActiveSession", "--value"])?;
    let id = id.trim();
    if id.is_empty() {
        return Err("no active session on seat0".to_string());
    }
    loginctl(&[
        "show-session",
        id,
        "-p",
        "User",
        "-p",
        "Remote",
        "-p",
        "Class",
        "-p",
        "State",
    ])
}

fn loginctl(args: &[&str]) -> Result<String, String> {
    let output = Command::new(LOGINCTL)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run {LOGINCTL}: {e}"))?;
    if !output.status.success() {
        return Err(format!("{LOGINCTL} {} failed: {}", args[0], output.status));
    }
    String::from_utf8(output.stdout).map_err(|e| format!("{LOGINCTL} {}: {e}", args[0]))
}

fn scan_and_log(
    uid: u32,
    stop: &dyn Fn() -> bool,
    send: &mut dyn FnMut(Verdict),
) -> Verdict {
    let name = match user::lookup_uid(uid) {
        Ok(info) => info.name,
        Err(e) => {
            log(&uid.to_string(), &Err(format!("{e:#}")));
            return Verdict::NoVerdict;
        }
    };
    tell(&name, send, &mut |on_match| scan(&name, stop, on_match))
}

/// Logs the result of `scan` and returns the verdict. If `scan` reports a match
/// before it returns, both happen at that moment.
fn tell(
    name: &str,
    send: &mut dyn FnMut(Verdict),
    scan: &mut dyn FnMut(&mut dyn FnMut()) -> ScanResult,
) -> Verdict {
    let mut told = false;
    let result = scan(&mut || {
        send(Verdict::Match);
        log(name, &Ok(Outcome::Match));
        told = true;
    });
    if !told {
        log(name, &result);
    }
    verdict(&result)
}

/// The camera is closed again when this returns. That can be seconds after a match,
/// and then `on_match` has been called.
fn scan(name: &str, stop: &dyn Fn() -> bool, on_match: &mut dyn FnMut()) -> ScanResult {
    let asked = Instant::now();
    // The scan before this one may only be measuring, and then it makes way.
    let handover = Handover::new(Path::new(LIMIT_DIR));
    let waiting = || {
        handover.ask();
        stop()
    };
    // Before the configuration, because choosing a camera opens it.
    let lock = lock(Path::new(LOCK_PATH), LOCK_PATIENCE, &waiting);
    handover.clear();
    let lock = lock?;
    let Some(_lock) = lock else {
        return Ok(Outcome::Stopped);
    };
    let config = FaceAuthConfig::load_for_auth(name).map_err(|e| format!("config error: {e:#}"))?;
    let (window, interval) = (config.scan_duration_ms(), config.scan_interval_ms());
    let mut auth = FaceAuth::for_login(config, name).map_err(|e| format!("init error: {e:#}"))?;
    let terminated = || TERMINATED.load(Ordering::Relaxed);
    let mut answered = Duration::ZERO;
    let mut on_match = || {
        on_match();
        answered = asked.elapsed();
    };
    let (outcome, measured) = auth
        .authenticate_scan_measured(name, window, interval, stop, &mut on_match, &terminated)
        .map_err(|e| format!("{e:#}"))?;
    if let Some(measured) = measured {
        let _ = writeln!(io::stderr(), "{}", measurement_line(name, answered, &measured));
    }
    Ok(outcome)
}

/// Numbers only. See `liveness` in the configuration.
fn measurement_line(user: &str, answered: Duration, measured: &Measurement) -> String {
    let watched = measured.watched.as_secs_f32();
    let outcome = match (measured.passed_after, &measured.ended) {
        (Some(after), _) => format!("would pass after {:.1} s", after.as_secs_f32()),
        (None, Ended::CutShort(reason)) => {
            let reason = reason.replace(char::is_control, " ");
            format!("INCOMPLETE after {watched:.1} s ({reason})")
        }
        (None, _) => format!("would NOT pass within {watched:.1} s"),
    };
    format!(
        "movement check for user {user} (not used yet): {outcome}, nose moved {:.2} of {PASS_MARK:.2}, \
         largest step {:.2}, face matched after {:.1} s, screen answered after {:.1} s, {} pictures, {} restarts",
        measured.moved,
        measured.largest_step,
        measured.matched_after.as_secs_f32(),
        answered.as_secs_f32(),
        measured.pictures,
        measured.restarts,
    )
}

/// Waits for the scan before this one, which may still be closing the camera.
/// Held until the file is dropped; `None` if `stop` ended the wait.
fn lock(path: &Path, patience: Duration, stop: &dyn Fn() -> bool) -> Result<Option<File>, String> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let deadline = Instant::now() + patience;
    while !stop() {
        // SAFETY: flock takes no pointers.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(Some(file));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::WouldBlock {
            return Err(format!("cannot lock {}: {error}", path.display()));
        }
        if Instant::now() >= deadline {
            return Err("another scan is still running".to_string());
        }
        std::thread::sleep(LOCK_RETRY);
    }
    Ok(None)
}

fn verdict(result: &ScanResult) -> Verdict {
    match result {
        Ok(Outcome::Match) => Verdict::Match,
        Ok(Outcome::NoMatch | Outcome::NotTurned { .. }) => Verdict::NoMatch,
        Ok(Outcome::Stopped) | Err(_) => Verdict::NoVerdict,
    }
}

/// One line per request, for the journal.
fn log(user: &str, result: &ScanResult) {
    // Not eprintln, which panics if the journal has gone.
    let _ = writeln!(io::stderr(), "{}", journal_line(user, result));
}

fn journal_line(user: &str, result: &ScanResult) -> String {
    match result {
        Ok(Outcome::Match) => format!("face match for user {user}"),
        Ok(Outcome::NoMatch) => format!("no face match for user {user}"),
        Ok(Outcome::NotTurned { moved }) => format!(
            "no face match for user {user}: the face matched, but the head did not turn enough \
             (nose moved {moved:.2} of {PASS_MARK:.2})"
        ),
        Ok(Outcome::Stopped) => format!("scan for user {user} stopped"),
        Err(reason) => {
            // Configuration errors span several lines.
            let reason = reason.replace(char::is_control, " ");
            format!("no face verdict for user {user}: {reason}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::sync::{Mutex, PoisonError};

    /// SIGTERM reaches every `stop` in the process, so tests that look at one
    /// take turns.
    static STOP_TESTS: Mutex<()> = Mutex::new(());

    fn own_uid() -> u32 {
        // SAFETY: takes no arguments and cannot fail.
        unsafe { libc::getuid() }
    }

    /// Everything the client gets. Reads before the server side closes, because
    /// closing it with unread input resets the connection.
    fn received(server: &UnixStream, client: &mut UnixStream) -> Vec<u8> {
        server.shutdown(Shutdown::Write).unwrap();
        let mut bytes = Vec::new();
        client.read_to_end(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn scans_the_connecting_user() {
        let (server, mut client) = UnixStream::pair().unwrap();
        client.write_all(b"root\n0\n").unwrap();
        let mut scanned = Vec::new();
        answer(&server, &|uid| uid == own_uid(), &mut |uid, _, _| {
            scanned.push(uid);
            Verdict::Match
        });
        assert_eq!(scanned, [own_uid()]);
        assert_eq!(received(&server, &mut client), b"Y");
    }

    /// The client reads to the end of the answer, so sending it is not enough.
    #[test]
    fn an_early_answer_does_not_wait_for_the_scan() {
        let (server, mut client) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut early = Vec::new();
        answer(&server, &|_| true, &mut |_, _, send| {
            send(Verdict::Match);
            client.read_to_end(&mut early).unwrap();
            // Nothing that is found later may change it.
            send(Verdict::NoMatch);
            Verdict::NoVerdict
        });
        assert_eq!(early, b"Y");
        assert_eq!(client.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn refuses_without_active_session() {
        let (server, mut client) = UnixStream::pair().unwrap();
        answer(&server, &|_| false, &mut |_, _, _| panic!("scanned"));
        assert_eq!(received(&server, &mut client), b"E");
    }

    #[test]
    fn stops_when_client_leaves() {
        let _turn = STOP_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let (server, client) = UnixStream::pair().unwrap();
        let mut client = Some(client);
        // Input from the client is ignored, not taken for a hangup.
        client.as_mut().unwrap().write_all(b"x").unwrap();
        let mut stopped = false;
        answer(&server, &|_| true, &mut |_, stop, _| {
            assert!(!stop());
            drop(client.take());
            let deadline = Instant::now() + Duration::from_millis(200);
            while !stopped && Instant::now() < deadline {
                stopped = stop();
            }
            // Answering a client that has gone must be harmless.
            Verdict::Match
        });
        assert!(stopped);
    }

    #[test]
    fn stops_on_sigterm() {
        let _turn = STOP_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let (server, _client) = UnixStream::pair().unwrap();
        stop_on_sigterm().unwrap();
        let mut seen = Vec::new();
        answer(&server, &|_| true, &mut |_, stop, _| {
            seen.push(stop());
            // SAFETY: the handler installed above only sets a flag.
            unsafe { libc::raise(libc::SIGTERM) };
            seen.push(stop());
            Verdict::NoVerdict
        });
        // SAFETY: restores the default action.
        unsafe { libc::signal(libc::SIGTERM, libc::SIG_DFL) };
        TERMINATED.store(false, Ordering::Relaxed);
        assert_eq!(seen, [false, true]);
    }

    #[test]
    fn active_session_rules() {
        let good = "User=1000\nRemote=no\nClass=user\nState=active\n";
        assert!(owns_active_session(good, 1000));
        assert!(!owns_active_session(good, 1001));
        assert!(!owns_active_session(good, 100));
        assert!(!owns_active_session("", 1000));
        for (field, other) in [
            ("User=1000", "User=10001"),
            ("Remote=no", "Remote=yes"),
            ("Class=user", "Class=greeter"),
            ("State=active", "State=online"),
        ] {
            assert!(
                !owns_active_session(&good.replace(field, other), 1000),
                "{other}"
            );
            let missing = good.replace(&format!("{field}\n"), "");
            assert!(!owns_active_session(&missing, 1000), "no {field}");
        }
    }

    #[test]
    fn only_one_scan_at_a_time() {
        let path = std::env::temp_dir().join(format!("face-auth-lock-{}", std::process::id()));
        let patience = Duration::from_millis(300);
        let first = lock(&path, patience, &|| false).unwrap();
        assert!(first.is_some());

        let started = Instant::now();
        assert!(lock(&path, patience, &|| false).is_err());
        assert!(started.elapsed() >= patience);
        assert!(lock(&path, patience, &|| true).unwrap().is_none());

        // A retry gets its turn as soon as the scan before it ends.
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(first);
        });
        assert!(lock(&path, Duration::from_secs(5), &|| false)
            .unwrap()
            .is_some());
        release.join().unwrap();
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn journal_lines() {
        let line = |result| journal_line("alice", &result);
        assert_eq!(line(Ok(Outcome::Match)), "face match for user alice");
        assert_eq!(line(Ok(Outcome::NoMatch)), "no face match for user alice");
        assert_eq!(
            line(Ok(Outcome::NotTurned { moved: 0.091 })),
            "no face match for user alice: the face matched, but the head did not turn enough \
             (nose moved 0.09 of 0.18)"
        );
        assert_eq!(line(Ok(Outcome::Stopped)), "scan for user alice stopped");
        assert_eq!(
            line(Err("bad config\n  line 1".to_string())),
            "no face verdict for user alice: bad config   line 1"
        );
    }

    #[test]
    fn measurement_lines() {
        let mut measured = Measurement {
            matched_after: Duration::from_millis(640),
            passed_after: Some(Duration::from_millis(2310)),
            moved: 0.213,
            largest_step: 0.071,
            pictures: 17,
            restarts: 1,
            watched: Duration::from_millis(5640),
            ended: Ended::Passed,
        };
        let line = |measured: &_| measurement_line("alice", Duration::from_millis(910), measured);
        assert_eq!(
            line(&measured),
            "movement check for user alice (not used yet): would pass after 2.3 s, \
             nose moved 0.21 of 0.18, largest step 0.07, face matched after 0.6 s, screen answered after 0.9 s, \
             17 pictures, 1 restarts"
        );
        measured.passed_after = None;
        measured.ended = Ended::TimeUp;
        assert!(line(&measured).contains("would NOT pass within 5.6 s, "));
        measured.ended = Ended::CutShort("camera\ngone".to_string());
        assert!(line(&measured).contains("INCOMPLETE after 5.6 s (camera gone), "));
    }

    #[test]
    fn a_match_is_sent_before_the_scan_returns() {
        let sent = std::cell::RefCell::new(Vec::new());
        let result = tell("alice", &mut |v| sent.borrow_mut().push(v), &mut |on_match| {
            on_match();
            assert_eq!(*sent.borrow(), [Verdict::Match]);
            Ok(Outcome::Match)
        });
        assert_eq!(result, Verdict::Match);
        sent.borrow_mut().clear();
        let result = tell("alice", &mut |v| sent.borrow_mut().push(v), &mut |_| Ok(Outcome::NoMatch));
        assert_eq!(result, Verdict::NoMatch);
        assert!(sent.borrow().is_empty());
    }

    #[test]
    fn only_a_match_is_a_match() {
        assert_eq!(verdict(&Ok(Outcome::Match)), Verdict::Match);
        assert_eq!(verdict(&Ok(Outcome::NoMatch)), Verdict::NoMatch);
        assert_eq!(verdict(&Ok(Outcome::NotTurned { moved: 0.17 })), Verdict::NoMatch);
        assert_eq!(verdict(&Ok(Outcome::Stopped)), Verdict::NoVerdict);
        assert_eq!(verdict(&Err(String::new())), Verdict::NoVerdict);
    }
}
