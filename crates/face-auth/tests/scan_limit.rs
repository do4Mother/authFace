//! The real program obeys the limit on failed scans, both for PAM and for the
//! lock screen. It runs as root of a user namespace of its own, with an empty
//! /run, so that it can reach neither the real count nor a saved face.

use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Says that user 0, which is this user outside, is at the computer.
const LOGINCTL: &str = "#!/bin/sh
case \"$1\" in
    show-seat) echo 1 ;;
    *) printf 'User=0\\nRemote=no\\nClass=user\\nState=active\\n' ;;
esac
";

const SCRIPT: &str = r#"
set -e
mount -t tmpfs tmpfs /run
mkdir -m 0700 /run/face-auth
echo "$2 $(cut -d. -f1 /proc/uptime)" >/run/face-auth/root.failures
[ ! -e /usr/bin/loginctl ] || mount --bind "$3" /usr/bin/loginctl
bin="$1"
shift 3
exec "$bin" "$@"
"#;

/// The exit code, errors and answer over the socket, after `failures` failed
/// scans. `None` where namespaces are not available.
fn run(failures: u32, args: &[&str]) -> Option<(Option<i32>, String, Vec<u8>)> {
    let available = Command::new("unshare").args(["-rm", "true"]).output();
    if !available.is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: unprivileged user namespaces are not available");
        return None;
    }
    let loginctl: PathBuf =
        std::env::temp_dir().join(format!("authface-loginctl-{}-{failures}-{}", std::process::id(), args.len()));
    std::fs::write(&loginctl, LOGINCTL).unwrap();
    std::fs::set_permissions(&loginctl, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    let (server, mut client) = UnixStream::pair().unwrap();
    let output = Command::new("unshare")
        .args(["-rm", "bash", "-c", SCRIPT, "bash"])
        .arg(env!("CARGO_BIN_EXE_face-auth"))
        .arg(failures.to_string())
        .arg(&loginctl)
        .args(args)
        .env("PAM_USER", "root")
        .env_remove("RUST_LOG")
        .stdin(Stdio::from(OwnedFd::from(server)))
        .output()
        .unwrap();
    std::fs::remove_file(loginctl).unwrap();
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    Some((output.status.code(), stderr, answer))
}

#[test]
fn pam_mode_is_paused() {
    let Some((code, stderr, _)) = run(5, &[]) else { return };
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("paused after 5 failed scans"), "{stderr}");

    let (code, stderr, _) = run(4, &[]).unwrap();
    assert_eq!(code, Some(2), "{stderr}");
    assert!(!stderr.contains("paused"), "{stderr}");
}

#[test]
fn the_lock_screen_service_is_paused() {
    let Some((_, stderr, answer)) = run(5, &["--serve"]) else { return };
    assert!(stderr.contains("paused after 5 failed scans"), "{stderr}");
    let (_, stderr, no_verdict) = run(4, &["--serve"]).unwrap();
    assert!(stderr.contains("no face verdict"), "{stderr}");
    assert!(!stderr.contains("paused"), "{stderr}");
    assert_eq!(answer, no_verdict);
}
