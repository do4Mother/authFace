//! Runs `face-auth` from inside a login process this module does not own.

use crate::decide::{HelperResult, Options};
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::ptr;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// How long to wait for a killed helper to disappear. A process stuck in a
/// camera driver ignores even SIGKILL, and the password check must not wait
/// for it.
const REAP_TIMEOUT: Duration = Duration::from_secs(1);

pub fn run(opts: &Options, user: &str, rhost: Option<&str>) -> HelperResult {
    let mut command = Command::new(&opts.helper);
    command
        .env_clear()
        .env("PAM_USER", user)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        // Its own group, so that a timeout also kills whatever it started.
        .process_group(0);
    if let Some(rhost) = rhost {
        command.env("PAM_RHOST", rhost);
    }
    // SAFETY: the closure only makes system calls and does not allocate.
    unsafe { command.pre_exec(close_inherited_on_exec) };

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

    // SAFETY: kill takes no pointers. The child leads a group with its own pid.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    let _ = wait_until(&mut child, Instant::now() + REAP_TIMEOUT);
    result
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
}
