//! `face-auth --ask`: the user side of face unlock for the KDE lock screen.
//!
//! Runs without privileges, through `pam_exec`, and asks the root service for a
//! scan. It prints nothing, and exits 0 only if the service says "match".

use crate::protocol::{Verdict, SOCKET};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::ptr;
use std::time::{Duration, Instant};

/// Longer than systemd lets the service run.
const TIMEOUT: Duration = Duration::from_secs(20);
/// KDE asks again as soon as this fails. Without a camera, say, that would start
/// the service over and over.
const PAUSE: Duration = Duration::from_secs(5);

/// Asks for a scan and returns the exit code.
pub fn run() -> i32 {
    if !die_with_parent() {
        return exit_code(Verdict::NoVerdict);
    }
    let verdict = ask(Path::new(SOCKET), TIMEOUT);
    if verdict == Verdict::NoVerdict {
        std::thread::sleep(PAUSE);
    }
    exit_code(verdict)
}

/// The answer of the service at `socket`. Every failure is `NoVerdict`.
pub fn ask(socket: &Path, timeout: Duration) -> Verdict {
    exchange(socket, Instant::now() + timeout).unwrap_or(Verdict::NoVerdict)
}

pub fn exit_code(verdict: Verdict) -> i32 {
    match verdict {
        Verdict::Match => 0,
        Verdict::NoMatch => 1,
        Verdict::NoVerdict => 2,
    }
}

/// Makes the kernel end this process when the lock screen goes away, which
/// closes the connection and so stops the scan. False if it already has.
fn die_with_parent() -> bool {
    // SAFETY: plain system calls; the signal set is initialised before use.
    unsafe {
        let parent = libc::getppid();
        // An ignored or blocked signal stays so in the programs a process starts.
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigprocmask(libc::SIG_UNBLOCK, &set, ptr::null_mut());
        // Says nothing about a parent that died before this call. Such a process
        // gets a new parent, which need not be pid 1.
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == 0 && libc::getppid() == parent
    }
}

/// Sends nothing and leaves both directions open: see `protocol.rs`.
fn exchange(socket: &Path, deadline: Instant) -> io::Result<Verdict> {
    let mut conn = connect(socket, deadline)?;
    let mut answer = [0; 2];
    let mut len = 0;
    while len < answer.len() {
        conn.set_read_timeout(Some(remaining(deadline)?))?;
        match conn.read(&mut answer[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let verdict = match answer[..len] {
        [byte] => Verdict::from_byte(byte),
        _ => None,
    };
    Ok(verdict.unwrap_or(Verdict::NoVerdict))
}

/// `UnixStream::connect` would wait without limit while the queue of the
/// listener is full.
fn connect(socket: &Path, deadline: Instant) -> io::Result<UnixStream> {
    let path = socket.as_os_str().as_bytes();
    // SAFETY: all zeroes is a valid sockaddr_un.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    // Leaves room for the terminating zero.
    if path.len() >= address.sun_path.len() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    for (to, from) in address.sun_path.iter_mut().zip(path) {
        *to = *from as libc::c_char;
    }

    // SAFETY: takes no pointers.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a new descriptor that nothing else owns.
    let conn = UnixStream::from(unsafe { OwnedFd::from_raw_fd(fd) });
    // On Linux this limits connecting too.
    conn.set_write_timeout(Some(remaining(deadline)?))?;
    let size = std::mem::size_of_val(&address) as libc::socklen_t;
    // SAFETY: `address` is a sockaddr_un of `size` bytes.
    if unsafe { libc::connect(conn.as_raw_fd(), ptr::from_ref(&address).cast(), size) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(conn)
}

/// The time left, which is never zero: a zero socket timeout means no limit.
fn remaining(deadline: Instant) -> io::Result<Duration> {
    match deadline.checked_duration_since(Instant::now()) {
        Some(left) if !left.is_zero() => Ok(left),
        _ => Err(io::ErrorKind::TimedOut.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::thread;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let name = format!("face-auth-ask-{}-{name}", std::process::id());
            let path = std::env::temp_dir().join(name);
            std::fs::create_dir(&path).unwrap();
            TempDir(path)
        }

        fn socket(&self) -> PathBuf {
            self.0.join("socket")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// What `ask` makes of a server that does `serve`, and how long it takes.
    fn ask_server(
        name: &str,
        timeout: Duration,
        serve: impl FnOnce(UnixStream) + Send,
    ) -> (Verdict, Duration) {
        let dir = TempDir::new(name);
        let listener = UnixListener::bind(dir.socket()).unwrap();
        thread::scope(|scope| {
            scope.spawn(|| serve(listener.accept().unwrap().0));
            let started = Instant::now();
            (ask(&dir.socket(), timeout), started.elapsed())
        })
    }

    fn answered(name: &str, answer: &[u8]) -> Verdict {
        ask_server(name, Duration::from_secs(5), |mut conn| {
            conn.write_all(answer).unwrap();
        })
        .0
    }

    #[test]
    fn match_is_a_match() {
        assert_eq!(answered("match", b"Y"), Verdict::Match);
    }

    #[test]
    fn no_match() {
        assert_eq!(answered("no-match", b"N"), Verdict::NoMatch);
    }

    #[test]
    fn everything_else_is_no_verdict() {
        for (name, answer) in [
            ("closed", &b""[..]),
            ("error", b"E"),
            ("lower-case", b"y"),
            ("nul", b"\0"),
            ("two-bytes", b"YN"),
            ("two-matches", b"YY"),
        ] {
            assert_eq!(answered(name, answer), Verdict::NoVerdict, "{name}");
        }

        let dir = TempDir::new("no-server");
        let timeout = Duration::from_secs(5);
        assert_eq!(ask(&dir.socket(), timeout), Verdict::NoVerdict);
        drop(UnixListener::bind(dir.socket()).unwrap());
        assert!(dir.socket().exists());
        assert_eq!(ask(&dir.socket(), timeout), Verdict::NoVerdict);
        let too_long = dir.0.join("x".repeat(200));
        assert_eq!(ask(&too_long, timeout), Verdict::NoVerdict);
    }

    /// The server takes a half-closed connection for a client that has gone.
    #[test]
    fn only_waits_for_the_answer() {
        let (verdict, _) = ask_server("waits", Duration::from_secs(5), |mut conn| {
            conn.set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            let read = conn.read(&mut [0]);
            assert_eq!(read.unwrap_err().kind(), io::ErrorKind::WouldBlock);
            conn.write_all(b"Y").unwrap();
        });
        assert_eq!(verdict, Verdict::Match);
    }

    #[test]
    fn silent_server_times_out() {
        let timeout = Duration::from_millis(300);
        let (verdict, elapsed) = ask_server("silent", timeout, |mut conn| {
            // Until the client gives up.
            let _ = conn.read(&mut [0]);
        });
        assert_eq!(verdict, Verdict::NoVerdict);
        assert!(elapsed >= timeout, "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    }

    #[test]
    fn timeout_covers_the_whole_answer() {
        let timeout = Duration::from_millis(1000);
        let (verdict, elapsed) = ask_server("slow", timeout, |mut conn| {
            thread::sleep(Duration::from_millis(700));
            conn.write_all(b"Y").unwrap();
            let _ = conn.read(&mut [0]);
        });
        // Without the end of file, more could follow the match.
        assert_eq!(verdict, Verdict::NoVerdict);
        assert!(elapsed < Duration::from_millis(1500), "{elapsed:?}");
    }

    #[test]
    fn timeout_covers_connecting() {
        let dir = TempDir::new("queue");
        let listener = UnixListener::bind(dir.socket()).unwrap();
        // SAFETY: listen takes no pointers.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
        // Fills the queue, so that the next client has to wait.
        let _first = UnixStream::connect(dir.socket()).unwrap();

        let timeout = Duration::from_millis(300);
        let started = Instant::now();
        assert_eq!(ask(&dir.socket(), timeout), Verdict::NoVerdict);
        let elapsed = started.elapsed();
        assert!(elapsed >= timeout, "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");

        // Time spent connecting is not available for reading.
        let timeout = Duration::from_millis(1000);
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(700));
                let _first = listener.accept().unwrap();
                let (mut conn, _) = listener.accept().unwrap();
                let _ = conn.read(&mut [0]);
            });
            let started = Instant::now();
            assert_eq!(ask(&dir.socket(), timeout), Verdict::NoVerdict);
            let elapsed = started.elapsed();
            assert!(elapsed >= Duration::from_millis(900), "{elapsed:?}");
            assert!(elapsed < Duration::from_millis(1500), "{elapsed:?}");
        });
    }

    #[test]
    fn exit_codes() {
        assert_eq!(exit_code(Verdict::Match), 0);
        assert_eq!(exit_code(Verdict::NoMatch), 1);
        assert_eq!(exit_code(Verdict::NoVerdict), 2);
    }
}
