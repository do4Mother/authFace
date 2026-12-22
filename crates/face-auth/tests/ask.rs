//! Runs the real `face-auth --ask`. Its socket path is fixed, so each client
//! gets a namespace of its own, with a scratch directory in place of /run.

use std::ffi::CString;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::time::{Duration, Instant};

const FACE_AUTH: &str = env!("CARGO_BIN_EXE_face-auth");
const PAUSE: Duration = Duration::from_secs(5);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("face-auth-{}-{name}", std::process::id()));
        fs::create_dir(&path).unwrap();
        TempDir(path)
    }

    fn listen(&self) -> UnixListener {
        UnixListener::bind(self.0.join("face-auth.sock")).unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Makes `command` see `dir` as /run. The real one is not touched.
fn replace_run(command: &mut Command, dir: &Path) {
    let dir = CString::new(dir.as_os_str().as_bytes()).unwrap();
    // SAFETY: take no arguments and cannot fail.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let uid_map = format!("{uid} {uid} 1");
    let gid_map = format!("{gid} {gid} 1");
    // SAFETY: the closure only makes system calls and does not allocate.
    unsafe {
        command.pre_exec(move || {
            if libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) != 0 {
                return Err(io::Error::last_os_error());
            }
            fs::write("/proc/self/setgroups", "deny")?;
            fs::write("/proc/self/uid_map", &uid_map)?;
            fs::write("/proc/self/gid_map", &gid_map)?;
            let target = c"/run".as_ptr();
            if libc::mount(
                dir.as_ptr(),
                target,
                ptr::null(),
                libc::MS_BIND,
                ptr::null(),
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Some systems forbid unprivileged user namespaces.
fn can_replace_run(test: &str) -> bool {
    let mut command = Command::new("true");
    replace_run(&mut command, &std::env::temp_dir());
    let reason = match command.status() {
        Ok(status) if status.success() => return true,
        Ok(status) => status.to_string(),
        Err(error) => error.to_string(),
    };
    // Not eprintln, which cargo hides when the test passes.
    let _ = writeln!(
        io::stderr(),
        "SKIPPED {test}: cannot replace /run in a namespace: {reason}"
    );
    false
}

fn accept_soon(listener: &UnixListener) -> UnixStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match listener.accept() {
            Ok((conn, _)) => {
                conn.set_nonblocking(false).unwrap();
                return conn;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "the client did not connect");
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// Exit code, running time and output of a client that is sent `answer`, or
/// finds no socket.
fn ask(dir: &TempDir, answer: Option<&[u8]>) -> (Option<i32>, Duration, Vec<u8>) {
    let listener = answer.map(|_| dir.listen());
    let mut command = Command::new(FACE_AUTH);
    command
        .arg("--ask")
        .env("RUST_LOG", "trace")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    replace_run(&mut command, &dir.0);
    let started = Instant::now();
    let client = command.spawn().unwrap();
    if let (Some(listener), Some(answer)) = (&listener, answer) {
        accept_soon(listener).write_all(answer).unwrap();
    }
    let output = client.wait_with_output().unwrap();
    let printed = [output.stdout, output.stderr].concat();
    (output.status.code(), started.elapsed(), printed)
}

#[test]
fn verdict_becomes_the_exit_code() {
    if !can_replace_run("verdict_becomes_the_exit_code") {
        return;
    }
    for (name, answer, expected) in [("match", b"Y", 0), ("no-match", b"N", 1)] {
        let (code, elapsed, printed) = ask(&TempDir::new(name), Some(answer));
        assert_eq!(code, Some(expected), "{name}");
        assert!(elapsed < Duration::from_secs(2), "{name}: {elapsed:?}");
        assert_eq!(printed, b"", "{name}");
    }
}

#[test]
fn pauses_after_no_verdict() {
    if !can_replace_run("pauses_after_no_verdict") {
        return;
    }
    std::thread::scope(|scope| {
        for (name, answer) in [("error", Some(&b"E"[..])), ("no-socket", None)] {
            scope.spawn(move || {
                let (code, elapsed, printed) = ask(&TempDir::new(name), answer);
                assert_eq!(code, Some(2), "{name}");
                assert!(elapsed >= PAUSE, "{name}: {elapsed:?}");
                assert!(elapsed < PAUSE * 2, "{name}: {elapsed:?}");
                assert_eq!(printed, b"", "{name}");
            });
        }
    });
}

/// Kills the parent of a client once the client is connected, and waits for the
/// client to end. The parent leaves SIGTERM ignored and blocked, as the lock
/// screen might.
fn orphan(dir: &TempDir, during: impl FnOnce(UnixStream) -> Option<UnixStream>) {
    let listener = dir.listen();
    let mut command = Command::new("sh");
    command
        // The second command keeps the shell from replacing itself.
        .args(["-c", "trap '' TERM; \"$0\" --ask; exit $?", FACE_AUTH])
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    replace_run(&mut command, &dir.0);
    // SAFETY: the closure only makes async-signal-safe calls.
    unsafe {
        command.pre_exec(|| {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGTERM);
            libc::sigprocmask(libc::SIG_BLOCK, &set, ptr::null_mut());
            Ok(())
        });
    }
    let mut parent = command.spawn().unwrap();
    let conn = during(accept_soon(&listener));

    let killed = Instant::now();
    parent.kill().unwrap();
    parent.wait().unwrap();
    if let Some(mut conn) = conn {
        conn.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let read = conn.read(&mut [0]);
        assert_eq!(read.expect("the client kept its connection"), 0);
    }
    // The client holds the other end of this pipe for as long as it lives.
    let mut printed = Vec::new();
    let mut stdout = parent.stdout.take().unwrap();
    stdout.read_to_end(&mut printed).unwrap();
    let elapsed = killed.elapsed();
    assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
}

#[test]
fn client_dies_with_its_parent() {
    if !can_replace_run("client_dies_with_its_parent") {
        return;
    }
    orphan(&TempDir::new("orphan"), Some);
}

#[test]
fn pause_ends_with_the_parent() {
    if !can_replace_run("pause_ends_with_the_parent") {
        return;
    }
    orphan(&TempDir::new("orphan-pause"), |conn| {
        drop(conn);
        // Lets the client get to its pause.
        std::thread::sleep(Duration::from_millis(300));
        None
    });
}

#[test]
fn ask_takes_no_arguments() {
    for args in [&["--ask", "root"][..], &["--ask", "--ask"], &["--ask", ""]] {
        let started = Instant::now();
        let output = Command::new(FACE_AUTH).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("face-auth --ask"), "{stderr}");
        assert!(started.elapsed() < Duration::from_secs(2), "{args:?}");
    }
}
