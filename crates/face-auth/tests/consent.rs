//! `sudo` asks before it scans. The real program runs as root of a user namespace
//! of its own, with an empty /run, a pretend `notify-send`, settings of the test and
//! a camera that does not exist. An error about that camera means that the scan
//! was started.

use face_auth_core::storage::EmbeddingStore;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const CAMERA: &str = "/dev/authface-no-such-camera";
const NEEDED: [&str; 4] = [
    "/usr/bin/notify-send",
    "/etc/face-auth.toml",
    "/usr/local/share/face-auth/w600k_mbf.onnx",
    "/usr/local/share/face-auth/det_500m.onnx",
];

const SCRIPT: &str = r#"
set -e
dir="$1"
mount -t tmpfs tmpfs /run
mkdir -m 0700 /run/face-auth
cp "$dir/before" /run/face-auth/root.failures
if [ -e "$dir/desktop" ]; then
    mkdir -p /run/user/0
    touch /run/user/0/bus
fi
if [ -e "$dir/screen" ]; then
    systemd-socket-activate -l /run/user/0/wayland-0 true 2>/dev/null &
    until [ -S /run/user/0/wayland-0 ]; do sleep 0.02; done
fi
mount --bind "$dir/notify-send" /usr/bin/notify-send
mount --bind "$dir/config" /etc/face-auth.toml
status=0
"$2" || status=$?
cp /run/face-auth/root.failures "$dir/after"
kill %1 2>/dev/null || true
exit "$status"
"#;

/// Ctrl+C in the terminal of `sudo`, which blocks it for now.
const CTRL_C_THEN_ALLOW: &str =
    "kill -INT $(sed -n 's/^PPid:[[:space:]]*//p' /proc/$PPID/status); echo allow";

struct Case {
    service: Option<&'static str>,
    /// What the pretend `notify-send` does after noting that it was called.
    answer: &'static str,
    /// A session bus, as every login has.
    desktop: bool,
    /// A desktop that is running.
    screen: bool,
    face: bool,
    failures: u32,
}

const ALLOWED: Case =
    Case { service: Some("sudo"), answer: "echo allow", desktop: true, screen: true, face: true, failures: 1 };

struct Seen {
    code: Option<i32>,
    stderr: String,
    /// The arguments of `notify-send`, one per line.
    asked: Option<String>,
    scanned: bool,
    counted: bool,
}

/// `None` where this cannot be tried.
fn run(name: &str, case: Case) -> Option<Seen> {
    let namespaces = Command::new("unshare").args(["-rmn", "true"]).output();
    if !namespaces.is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: unprivileged user namespaces are not available");
        return None;
    }
    if let Some(missing) = NEEDED.iter().find(|path| !Path::new(path).exists()) {
        eprintln!("skipped: {missing} is not installed");
        return None;
    }

    let dir: PathBuf = std::env::temp_dir().join(format!("authface-consent-{}-{name}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let asked = dir.join("asked");
    let notify = format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >'{}'\n{}\n", asked.display(), case.answer);
    fs::write(dir.join("notify-send"), notify).unwrap();
    fs::set_permissions(dir.join("notify-send"), fs::Permissions::from_mode(0o755)).unwrap();
    let store = dir.join("faces");
    let config = format!("device = \"{CAMERA}\"\nembeddings_dir = \"{}\"\n", store.display());
    fs::write(dir.join("config"), config).unwrap();
    let uptime = fs::read_to_string("/proc/uptime").unwrap();
    let before = format!("{} {}\n", case.failures, uptime.split('.').next().unwrap());
    fs::write(dir.join("before"), &before).unwrap();
    if case.desktop {
        fs::write(dir.join("desktop"), "").unwrap();
    }
    if case.screen {
        fs::write(dir.join("screen"), "").unwrap();
    }
    if case.face {
        EmbeddingStore { embeddings: vec![vec![0.1; 512]] }.save("root", &store).unwrap();
    }

    let mut command = Command::new("unshare");
    command
        // Without the sockets of the desktop that these tests may run in.
        .args(["-rmn", "bash", "-c", SCRIPT, "the-parent"])
        .arg(&dir)
        .arg(env!("CARGO_BIN_EXE_face-auth"))
        .env("PAM_USER", "root")
        .env("RUST_LOG", "info")
        .env_remove("PAM_SERVICE");
    if let Some(service) = case.service {
        command.env("PAM_SERVICE", service);
    }
    // SAFETY: only makes system calls, on a set that sigemptyset initialises.
    unsafe {
        command.pre_exec(|| {
            let mut set = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGINT);
            libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
            Ok(())
        })
    };
    let output = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let seen = Seen {
        code: output.status.code(),
        scanned: stderr.contains(CAMERA),
        stderr,
        asked: fs::read_to_string(asked).ok(),
        counted: fs::read_to_string(dir.join("after")).unwrap() != before,
    };
    fs::remove_dir_all(dir).unwrap();
    Some(seen)
}

fn check(name: &str, case: Case, asked: bool, scanned: bool) -> Option<Seen> {
    let seen = run(name, case)?;
    assert_eq!(seen.asked.is_some(), asked, "asked: {}", seen.stderr);
    assert_eq!(seen.scanned, scanned, "scanned: {}", seen.stderr);
    // Also after Allow, because there is no camera.
    assert_eq!(seen.code, Some(2), "{}", seen.stderr);
    assert!(!seen.counted, "counted as a failed scan");
    Some(seen)
}

#[test]
fn allow_starts_the_scan() {
    let Some(seen) = check("allow", ALLOWED, true, true) else { return };
    let asked = seen.asked.unwrap();
    // The command line of whatever started the program.
    assert!(asked.contains("\nAllow sudo?\nbash -c"), "{asked}");
    assert!(asked.contains("/face-auth\nfrom: "), "{asked}");
}

#[test]
fn decline_does_not() {
    check("decline", Case { answer: "echo decline", ..ALLOWED }, true, false);
}

#[test]
fn closing_it_does_not() {
    check("close", Case { answer: "exit 0", ..ALLOWED }, true, false);
}

#[test]
fn no_desktop_does_not() {
    check("no-desktop", Case { desktop: false, screen: false, ..ALLOWED }, false, false);
}

#[test]
fn a_text_console_is_not_kept_waiting() {
    check("console", Case { screen: false, ..ALLOWED }, false, false);
}

#[test]
fn allow_after_ctrl_c_does_not() {
    check("ctrl-c", Case { answer: CTRL_C_THEN_ALLOW, ..ALLOWED }, true, false);
}

#[test]
fn sudo_i_asks_too() {
    check("sudo-i", Case { service: Some("sudo-i"), answer: "echo decline", ..ALLOWED }, true, false);
}

#[test]
fn other_services_do_not_ask() {
    check("swaylock", Case { service: Some("swaylock"), answer: "echo decline", ..ALLOWED }, false, true);
    check("unset", Case { service: None, answer: "echo decline", ..ALLOWED }, false, true);
}

#[test]
fn no_question_without_a_face() {
    check("no-face", Case { face: false, ..ALLOWED }, false, false);
}

#[test]
fn no_question_while_paused() {
    check("paused", Case { failures: 5, ..ALLOWED }, false, false);
}
