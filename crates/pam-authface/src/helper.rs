//! Runs `face-auth` and the password decryptor from inside a login process this
//! module does not own.

use crate::decide::{HelperResult, Options};
use std::ffi::CStr;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::ptr;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// How long to wait for a killed helper to disappear. A process stuck in a
/// camera driver ignores even SIGKILL, and the password check must not wait
/// for it.
const REAP_TIMEOUT: Duration = Duration::from_secs(1);

/// libpam accepts passwords of up to 511 bytes and a terminator.
const SECRET_SIZE: usize = 512;

/// A password, wiped on drop. Boxed, because moving an array would leave copies
/// behind.
pub struct Secret(Box<[u8; SECRET_SIZE]>);

impl Secret {
    pub fn as_c_str(&self) -> &CStr {
        CStr::from_bytes_until_nul(&self.0[..]).unwrap_or(c"")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // SAFETY: the pointer and the length are those of the buffer.
        unsafe { libc::explicit_bzero(self.0.as_mut_ptr().cast(), SECRET_SIZE) };
    }
}

pub fn run(opts: &Options, user: &str, rhost: Option<&str>) -> HelperResult {
    let mut command = Command::new(&opts.helper);
    isolate(&mut command);
    command.env("PAM_USER", user).stdout(Stdio::null());
    if let Some(rhost) = rhost {
        command.env("PAM_RHOST", rhost);
    }

    let Ok(_sigchld) = DefaultSigchld::set() else {
        return HelperResult::Failed;
    };
    let Ok(mut child) = command.spawn() else {
        return HelperResult::Failed;
    };
    let result = match wait_until(&mut child, Instant::now() + opts.timeout) {
        // No exit code means a signal ended it.
        Ok(Some(status)) => {
            return status
                .code()
                .map_or(HelperResult::Failed, HelperResult::Exited)
        }
        Ok(None) => HelperResult::TimedOut,
        Err(_) => HelperResult::Failed,
    };

    kill_and_reap(&mut child);
    result
}

/// What `command` prints, if it exits 0 within `timeout` and that is usable as
/// a password: 1 to 511 bytes without NUL.
pub fn capture(command: &mut Command, timeout: Duration) -> Option<Secret> {
    isolate(command);
    command.stdout(Stdio::piped());

    let _sigchld = DefaultSigchld::set().ok()?;
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + timeout;
    if let Some(secret) = read_secret(&mut child, deadline) {
        if let Ok(Some(status)) = wait_until(&mut child, deadline) {
            return status.success().then_some(secret);
        }
    }
    kill_and_reap(&mut child);
    None
}

/// Reads until end of file, straight into the buffer that is wiped.
fn read_secret(child: &mut Child, deadline: Instant) -> Option<Secret> {
    let mut stdout = child.stdout.take()?;
    let mut secret = Secret(Box::new([0; SECRET_SIZE]));
    let mut len = 0;
    // A full buffer has no room for the terminator, so it is too long.
    while len < SECRET_SIZE {
        wait_readable(&stdout, deadline)?;
        match stdout.read(&mut secret.0[len..]) {
            Ok(0) => {
                let usable = len > 0 && !secret.0[..len].contains(&0);
                return usable.then_some(secret);
            }
            Ok(count) => len += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    None
}

/// Returns once a read cannot block, or `None` at `deadline`. A plain read could
/// wait forever, because a grandchild can hold the pipe open.
fn wait_readable(stdout: &ChildStdout, deadline: Instant) -> Option<()> {
    let mut poll = libc::pollfd {
        fd: stdout.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        let left = deadline.checked_duration_since(Instant::now())?;
        // Rounded up, so that the last millisecond is not a busy loop.
        let millis = libc::c_int::try_from(left.as_millis() + 1).unwrap_or(libc::c_int::MAX);
        // SAFETY: `poll` is one valid pollfd.
        match unsafe { libc::poll(&mut poll, 1, millis) } {
            0 => {}
            -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {}
            -1 => return None,
            _ => return Some(()),
        }
    }
}

/// Keeps the login process's environment, input and open files from a command.
fn isolate(command: &mut Command) {
    command
        .env_clear()
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        // Its own group, so that a timeout also kills whatever it started.
        .process_group(0);
    // SAFETY: the closure only makes system calls and does not allocate.
    unsafe { command.pre_exec(close_inherited_on_exec) };
}

fn kill_and_reap(child: &mut Child) {
    // SAFETY: kill takes no pointers. The child leads a group with its own pid.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    let _ = wait_until(child, Instant::now() + REAP_TIMEOUT);
}

/// The exit status, or `None` if the child is still running at `deadline`.
fn wait_until(child: &mut Child, deadline: Instant) -> io::Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Holds SIGCHLD at its default action and restores the previous one on drop.
/// A host that ignores SIGCHLD has its children reaped by the kernel, which
/// loses the exit code; a host's own handler could reap the helper first.
struct DefaultSigchld(libc::sigaction);

impl DefaultSigchld {
    fn set() -> io::Result<Self> {
        // SAFETY: sigaction is plain data, and all zeroes means SIG_DFL with no
        // flags and an empty mask. Both pointers are valid for the call.
        unsafe {
            let default: libc::sigaction = std::mem::zeroed();
            let mut previous: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(libc::SIGCHLD, &default, &mut previous) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(previous))
        }
    }
}

impl Drop for DefaultSigchld {
    fn drop(&mut self) {
        // SAFETY: self.0 is the action the kernel returned in `set`.
        unsafe { libc::sigaction(libc::SIGCHLD, &self.0, ptr::null_mut()) };
    }
}

/// Keeps the login process's open files away from the helper. Runs between fork
/// and exec, so it must stay async-signal-safe: no allocation.
///
/// Descriptors are marked rather than closed because the standard library
/// reports exec errors through one of them.
fn close_inherited_on_exec() -> io::Result<()> {
    // SAFETY: close_range takes no pointers. The raw call avoids needing a
    // glibc that has the wrapper.
    let done = unsafe {
        libc::syscall(
            libc::SYS_close_range,
            3 as libc::c_uint,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    };
    if done != 0 {
        mark_each_cloexec();
    }
    Ok(())
}

/// For kernels before 5.11, which lack CLOSE_RANGE_CLOEXEC. The cap keeps an
/// unlimited descriptor limit from stalling the login.
fn mark_each_cloexec() {
    // SAFETY: getrlimit writes only to `limit`; fcntl takes no pointers here
    // and fails harmlessly on descriptors that are not open.
    unsafe {
        let mut limit: libc::rlimit = std::mem::zeroed();
        libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit);
        for fd in 3..limit.rlim_cur.clamp(1024, 65536) as libc::c_int {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_marks_descriptors_cloexec() {
        unsafe {
            let fd = libc::fcntl(2, libc::F_DUPFD, 3);
            assert!(fd >= 3);
            assert_eq!(libc::fcntl(fd, libc::F_GETFD), 0);
            mark_each_cloexec();
            assert_eq!(libc::fcntl(fd, libc::F_GETFD), libc::FD_CLOEXEC);
            libc::close(fd);
        }
    }

    #[test]
    fn capture_does_not_wait_for_a_grandchild() {
        // The shell exits 0 at once, but its child keeps the pipe open.
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "printf s3cret; sleep 10 &"]);
        let started = Instant::now();
        assert!(capture(&mut command, Duration::from_millis(200)).is_none());
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
