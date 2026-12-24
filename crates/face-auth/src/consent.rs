//! Asks the user before `sudo` scans their face.
//!
//! A scan is quick and silent, so a program that runs `sudo` could get root while
//! the user sits at the computer and notices nothing. This is for such requests. It
//! does not stop a program that is after the user's account and already runs in it,
//! since that can press the button itself.
//!
//! Whatever goes wrong here means no.

use face_auth_core::user::UserInfo;
use std::fs;
use std::io::{self, ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::{parent_id, CommandExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const NOTIFY_SEND: &str = "/usr/bin/notify-send";
const TIME_LIMIT: Duration = Duration::from_secs(20);
/// For `notify-send` to take its notification back.
const CLOSE_TIME: Duration = Duration::from_secs(1);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// What `notify-send` prints for the button.
const ALLOW: &str = "allow";
const MAX_OUTPUT: usize = 64;
const MAX_COMMAND: usize = 200;
const CUT: &str = " […] ";

pub fn needed(service: Option<&str>) -> bool {
    matches!(service, Some("sudo" | "sudo-i"))
}

/// `Ok` only if the user pressed Allow. Otherwise the reason, for the log.
///
/// Has to be called from the process that `sudo` started.
pub fn ask(user: &UserInfo) -> Result<(), String> {
    let runtime_dir = format!("/run/user/{}", user.uid);
    // Every login has a bus. Without a desktop, notify-send would wait there for one.
    let sockets = fs::read("/proc/net/unix").unwrap_or_default();
    if !Path::new(&runtime_dir).join("bus").exists()
        || !has_desktop(&String::from_utf8_lossy(&sockets), user.uid)
    {
        return Err("the user has no desktop session to ask in".into());
    }
    let sudo = parent_id();
    let command = fs::read(format!("/proc/{sudo}/cmdline")).ok().and_then(|args| describe(&args));
    let mut notify = Command::new(NOTIFY_SEND);
    notify
        .args(["--app-name=Face unlock", "--icon=dialog-password", "--urgency=critical"])
        // Keeps commands out of the history of notifications.
        .arg("--transient")
        .arg(format!("--action={ALLOW}=Allow"))
        .arg("--action=decline=Decline")
        .args(["--", "Allow sudo?"])
        .arg(body(command.as_deref(), &ancestors(sudo)))
        .env_clear()
        .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={runtime_dir}/bus"))
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .current_dir("/");
    // SAFETY: takes nothing and cannot fail.
    if unsafe { libc::geteuid() } != user.uid {
        // Drops root's other groups as well.
        notify.gid(user.gid).uid(user.uid);
    }
    let gone = || parent_id() != sudo || interrupted(sudo);
    wait(&mut notify, TIME_LIMIT, &gone)?;
    // Since the last look.
    if gone() {
        return Err("sudo was cancelled".into());
    }
    Ok(())
}

/// Whether Ctrl+C was pressed. `sudo` blocks it while it checks who is there, so it
/// stays pending and `sudo` does not end.
fn interrupted(sudo: u32) -> bool {
    let wanted = 1u64 << (libc::SIGINT - 1) | 1u64 << (libc::SIGQUIT - 1);
    let status = fs::read(format!("/proc/{sudo}/status")).unwrap_or_default();
    String::from_utf8_lossy(&status)
        .lines()
        .filter_map(|line| line.strip_prefix("SigPnd:").or_else(|| line.strip_prefix("ShdPnd:")))
        .filter_map(|signals| u64::from_str_radix(signals.trim(), 16).ok())
        .any(|signals| signals & wanted != 0)
}

/// Whether a desktop of `uid` is listening, from `/proc/net/unix`. The file of its
/// socket is not enough, because it stays behind when a desktop crashes.
fn has_desktop(sockets: &str, uid: u32) -> bool {
    let wayland = format!("/run/user/{uid}/wayland-");
    sockets.lines().filter_map(|line| line.split_whitespace().nth(7)).any(|path| {
        path.starts_with(&wayland) || path.trim_start_matches('@').starts_with("/tmp/.X11-unix/X")
    })
}

/// A command line from `/proc`, as one line of text.
fn describe(args: &[u8]) -> Option<String> {
    let args = args.strip_suffix(b"\0").unwrap_or(args);
    let text = clean(&String::from_utf8_lossy(args).replace('\0', " "));
    let length = text.chars().count();
    if length <= MAX_COMMAND {
        return (!text.trim().is_empty()).then_some(text);
    }
    let keep = MAX_COMMAND - CUT.chars().count();
    let start: String = text.chars().take(keep / 2).collect();
    let end: String = text.chars().skip(length - (keep - keep / 2)).collect();
    Some(format!("{start}{CUT}{end}"))
}

/// Without characters that cannot be seen or that move the text around them.
fn clean(text: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c,
                '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
    };
    text.chars()
        .map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c })
        .filter(|&c| !hidden(c))
        .collect()
}

/// The names of the programs above `sudo`, outermost first. Only a hint, because
/// programs choose their own names.
fn ancestors(sudo: u32) -> Vec<String> {
    let mut names = Vec::new();
    let mut pid = parent_of(sudo);
    while let Some(current) = pid.filter(|&pid| pid > 1 && names.len() < 2) {
        let Ok(name) = fs::read(format!("/proc/{current}/comm")) else { break };
        let name = clean(String::from_utf8_lossy(&name).trim_end());
        if name == "systemd" {
            break;
        }
        names.insert(0, name);
        pid = parent_of(current);
    }
    names
}

fn parent_of(pid: u32) -> Option<u32> {
    let status = fs::read(format!("/proc/{pid}/status")).ok()?;
    String::from_utf8_lossy(&status)
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .and_then(|parent| parent.trim().parse().ok())
}

fn body(command: Option<&str>, from: &[String]) -> String {
    // The desktop reads markup, and notify-send reads backslashes.
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('\\', r"\\")
    };
    let mut body = command.map_or_else(|| "unknown command".into(), escape);
    if !from.is_empty() {
        body.push_str("\nfrom: ");
        body.push_str(&escape(&from.join(" › ")));
    }
    body
}

/// Runs `command` until it answers, `limit` is over or `gone` returns true.
fn wait(command: &mut Command, limit: Duration, gone: &dyn Fn() -> bool) -> Result<(), String> {
    let deadline = Instant::now() + limit;
    // SAFETY: the closure only makes system calls and does not allocate.
    unsafe { command.pre_exec(accept_interrupts) };
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot ask: {e}"))?;
    let answer = answer(&mut child, deadline, gone);
    if answer.is_err() {
        close(&mut child);
    }
    answer
}

/// `sudo` blocks SIGINT, and a shell ignores it for what runs in the background. Both
/// would be inherited, and `close` needs it.
fn accept_interrupts() -> io::Result<()> {
    // SAFETY: sigemptyset initialises the set, which is valid for both calls.
    let result = unsafe {
        let mut none = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        libc::signal(libc::SIGINT, libc::SIG_DFL);
        libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut())
    };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

fn answer(child: &mut Child, deadline: Instant, gone: &dyn Fn() -> bool) -> Result<(), String> {
    let mut stdout = child.stdout.take().ok_or("cannot read the answer")?;
    // Something else may hold the pipe open, so a read must never wait.
    // SAFETY: the descriptor is open, and no pointers are passed.
    if unsafe { libc::fcntl(stdout.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } != 0 {
        return Err("cannot read the answer".into());
    }
    let mut output = Vec::new();
    loop {
        if gone() {
            return Err("sudo was cancelled".into());
        }
        if Instant::now() >= deadline {
            return Err("no answer in time".into());
        }
        // Before the read, so that nothing written before the end is missed.
        let status = child.try_wait().map_err(|e| format!("cannot ask: {e}"))?;
        let mut buffer = [0; MAX_OUTPUT];
        loop {
            match stdout.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => output.extend_from_slice(&buffer[..count]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("cannot read the answer: {e}")),
            }
            if output.len() > MAX_OUTPUT {
                return Err("not an answer".into());
            }
        }
        if let Some(status) = status {
            // It also exits 0 if the notification was closed.
            let output = output.strip_suffix(b"\n").unwrap_or(&output);
            return if status.success() && output == ALLOW.as_bytes() {
                Ok(())
            } else {
                Err("the user did not allow it".into())
            };
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// `notify-send` takes its notification back on SIGINT, but not on SIGTERM.
fn close(child: &mut Child) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    // SAFETY: takes no pointers. The child has not been waited for, so the pid is its own.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) };
    let deadline = Instant::now() + CLOSE_TIME;
    while Instant::now() < deadline {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn only_sudo_asks() {
        assert!(needed(Some("sudo")) && needed(Some("sudo-i")));
        for service in [None, Some(""), Some("sudo2"), Some("gdm-password"), Some("swaylock")] {
            assert!(!needed(service), "{service:?}");
        }
    }

    #[test]
    fn the_command_is_readable() {
        assert_eq!(describe(b"sudo\0pacman\0-Syu\0").unwrap(), "sudo pacman -Syu");
        assert_eq!(describe(b"sudo\0a\nb\x1b\0").unwrap(), "sudo a b");
        // Reverses the text after it.
        assert_eq!(describe("sudo\0a\u{202e}b\0".as_bytes()).unwrap(), "sudo ab");
        assert_eq!(describe(b""), None);
    }

    #[test]
    fn a_long_command_keeps_its_start_and_end() {
        let long = format!("sudo\0start{}end\0", "x".repeat(5000));
        let text = describe(long.as_bytes()).unwrap();
        assert!(text.starts_with("sudo start") && text.ends_with("end"));
        assert!(text.contains(" […] ") && text.chars().count() <= 200, "{text}");
    }

    #[test]
    fn nothing_in_the_command_is_interpreted() {
        let text = body(Some(r"sudo a\nb <b> & c"), &["konsole".into(), "fi<sh".into()]);
        assert_eq!(text, "sudo a\\\\nb &lt;b&gt; &amp; c\nfrom: konsole › fi&lt;sh");
        assert!(body(None, &[]).contains("unknown command"));
    }

    fn answer(script: &str) -> Result<(), String> {
        wait(Command::new("sh").args(["-c", script]), Duration::from_secs(5), &|| false)
    }

    #[test]
    fn only_allow_allows() {
        assert!(answer("echo allow").is_ok());
        for script in [
            "echo decline",
            "true",
            "echo allow; exit 1",
            "echo allowed",
            "echo allow; echo x",
            "echo ' allow'",
            "echo Wait cancelled",
            "yes",
        ] {
            assert!(answer(script).is_err(), "{script}");
        }
        assert!(wait(&mut Command::new("/no/such/program"), Duration::from_secs(5), &|| false).is_err());
    }

    #[test]
    fn a_grandchild_that_keeps_the_pipe_open_does_not_block() {
        let t0 = Instant::now();
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 3 & echo allow"]);
        let _ = wait(&mut command, Duration::from_millis(300), &|| false);
        assert!(t0.elapsed() < Duration::from_secs(2));
    }

    /// As `sudo` does while it checks who is there.
    fn block_interrupts() -> std::io::Result<()> {
        // SAFETY: the set is initialised by sigemptyset, and nothing allocates.
        unsafe {
            let mut set = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGINT);
            libc::sigaddset(&mut set, libc::SIGQUIT);
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        }
        Ok(())
    }

    #[test]
    fn the_question_closes_although_sudo_blocks_interrupts() {
        let closed = std::env::temp_dir().join(format!("authface-closed-{}", std::process::id()));
        let script = format!("trap 'touch {}; exit 0' INT; while :; do sleep 0.05; done", closed.display());
        std::thread::spawn(move || {
            block_interrupts().unwrap();
            let mut command = Command::new("sh");
            command.args(["-c", &script]);
            assert!(wait(&mut command, Duration::from_millis(300), &|| false).is_err());
        })
        .join()
        .unwrap();
        assert!(fs::remove_file(closed).is_ok(), "killed instead of interrupted");
    }

    #[test]
    fn a_blocked_ctrl_c_is_noticed() {
        for signal in [libc::SIGINT, libc::SIGQUIT] {
            let mut command = Command::new("sleep");
            command.arg("10");
            // SAFETY: only makes system calls.
            unsafe { command.pre_exec(block_interrupts) };
            let mut sudo = command.spawn().unwrap();
            assert!(!interrupted(sudo.id()));
            // SAFETY: takes no pointers.
            unsafe { libc::kill(sudo.id() as libc::pid_t, signal) };
            assert!(interrupted(sudo.id()));
            sudo.kill().unwrap();
            sudo.wait().unwrap();
        }
    }

    #[test]
    fn a_desktop_is_one_that_listens() {
        let line = |path: &str| format!("Num RefCount Protocol\n0: 00000002 0 00010000 0001 01 4711 {path}\n");
        assert!(has_desktop(&line("/run/user/1000/wayland-0"), 1000));
        assert!(has_desktop(&line("/tmp/.X11-unix/X0"), 1000));
        assert!(has_desktop(&line("@/tmp/.X11-unix/X0"), 1000));
        for other in ["/run/user/1000/bus", "/run/user/100/wayland-0", "/run/user/10000/wayland-0", ""] {
            assert!(!has_desktop(&line(other), 1000), "{other}");
        }
    }

    #[test]
    fn silence_and_a_cancelled_sudo_close_the_question() {
        // Says allow when interrupted, which must not count.
        let script = "trap 'echo allow; exit 0' INT; while :; do sleep 0.05; done";
        for (limit, gone) in [(300, false), (60_000, true)] {
            let t0 = Instant::now();
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            assert!(wait(&mut command, Duration::from_millis(limit), &|| gone).is_err());
            assert!(t0.elapsed() < Duration::from_secs(3));
        }
        // Ignores the interruption, so it has to be killed.
        let t0 = Instant::now();
        let mut stubborn = Command::new("sh");
        stubborn.args(["-c", "trap '' INT; while :; do sleep 0.05; done"]);
        assert!(wait(&mut stubborn, Duration::from_millis(100), &|| false).is_err());
        assert!(t0.elapsed() < Duration::from_secs(4));
    }
}
