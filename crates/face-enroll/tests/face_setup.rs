//! The real program, as root of a user namespace of its own with an empty store and
//! its own PAM files. No test here gets as far as the camera.

use std::process::{Command, Stdio};

const PROGRAM: &str = env!("CARGO_BIN_EXE_face-setup");

/// `$1` is run after the directories are covered.
const SCRIPT: &str = r#"
set -e
mount -t tmpfs tmpfs /var/lib
mount -t tmpfs tmpfs /etc/pam.d
printf 'auth required pam_unix.so\n' >/etc/pam.d/polkit-1
store="/var/lib/face-auth/$(getent passwd "$CALLER" | cut -d: -f1)"
mkdir -p "$store"
eval "$1"
shift
exec "$@"
"#;

fn uid() -> String {
    unsafe { libc::getuid() }.to_string()
}

/// Exit code and output of `face-setup args` for the user who runs the tests, or
/// `None` where that is not possible.
fn run(before: &str, args: &[&str], caller: Option<&str>) -> Option<(Option<i32>, String, String)> {
    let available = Command::new("unshare").args(["-rm", "true"]).output();
    if !available.is_ok_and(|output| output.status.success()) || uid() == "0" {
        eprintln!("skipped: needs unprivileged user namespaces");
        return None;
    }
    let mut command = Command::new("unshare");
    command
        .args(["-rm", "bash", "-c", SCRIPT, "bash", before, PROGRAM])
        .args(args)
        .env("CALLER", uid())
        .env_remove("PKEXEC_UID")
        .stdin(Stdio::null());
    if let Some(caller) = caller {
        command.env("PKEXEC_UID", caller);
    }
    let output = command.output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    Some((output.status.code(), text(&output.stdout), text(&output.stderr)))
}

/// Writes a face file with this version and one saved picture.
fn face_file(version: u8) -> String {
    format!(
        r#"{{ printf '\x{version:02x}\0\0\0\x01\0\0\0\0\x02\0\0'; head -c 2048 /dev/zero; }} >"$store/embeddings.bin""#
    )
}

#[test]
fn status_tells_whether_a_face_is_registered() {
    let me = uid();
    for (before, answer) in [
        ("true".to_string(), "status none\n"),
        (face_file(2), "status registered\n"),
        (face_file(1), "status outdated\n"),
        (r#"echo damaged >"$store/embeddings.bin""#.to_string(), "status unreadable\n"),
    ] {
        let Some((code, out, err)) = run(&before, &["status"], Some(&me)) else { return };
        assert_eq!((code, out.as_str()), (Some(0), answer), "{err}");
    }
}

#[test]
fn takes_one_word_and_nothing_else() {
    let me = uid();
    for args in [
        &[][..],
        &["status", "--embeddings-dir"],
        &["status", "root"],
        &["--status"],
        &["register", "--user", "root"],
        &["REGISTER"],
        &[""],
    ] {
        let Some((code, out, err)) = run("true", args, Some(&me)) else { return };
        assert_eq!((code, out.as_str()), (Some(2), ""), "{args:?}");
        assert!(err.contains("usage"), "{args:?}: {err}");
    }
}

#[test]
fn needs_to_know_who_calls() {
    for caller in [None, Some("0"), Some("somebody"), Some("4294967294")] {
        let Some((code, out, _)) = run("true", &["status"], caller) else { return };
        assert_eq!((code, out.as_str()), (Some(2), ""), "{caller:?}");
    }
    let output = Command::new(PROGRAM).arg("status").env("PKEXEC_UID", uid()).output().unwrap();
    if uid() != "0" {
        assert_eq!(output.status.code(), Some(2), "ran without root");
    }
}

#[test]
fn registers_nothing_if_the_password_prompt_accepts_a_face() {
    let me = uid();
    let before = "echo 'auth sufficient pam_exec.so /usr/local/bin/face-auth' >>/etc/pam.d/polkit-1";
    for word in ["register", "add"] {
        let Some((code, out, err)) = run(before, &[word], Some(&me)) else { return };
        assert_eq!((code, out.as_str()), (Some(1), "start\nend prompt-accepts-face\n"), "{err}");
    }
}

#[test]
fn does_nothing_while_the_screen_is_locked() {
    let me = uid();
    // Stands in for loginctl. Nothing here says that the screen is open, so no test
    // gets to the camera.
    let loginctl = |session: &str| {
        format!(
            r#"mkdir /etc/pam.d/bin; PATH="/etc/pam.d/bin:$PATH"
            printf '#!/bin/sh\ncase "$1" in show-user) echo 2 ;; *) {session} ;; esac\n' >/etc/pam.d/bin/loginctl
            chmod +x /etc/pam.d/bin/loginctl"#
        )
    };
    for (session, end) in [
        ("echo Active=yes; echo LockedHint=yes", "screen-locked"),
        ("echo Active=no; echo LockedHint=no", "screen-locked"),
        ("exit 1", "error"),
    ] {
        for word in ["register", "add", "test"] {
            let Some((code, out, err)) = run(&loginctl(session), &[word], Some(&me)) else { return };
            assert_eq!((code, out), (Some(1), format!("start\nend {end}\n")), "{err}");
        }
    }
}

#[test]
fn status_does_not_read_the_settings_of_the_user() {
    let me = uid();
    let before = r#"home="$(getent passwd "$CALLER" | cut -d: -f6)"
        mount -t tmpfs tmpfs "$home"; mkdir -p "$home/.config"
        echo 'secret line' >"$home/.config/face-auth.toml""#;
    // The program is in the home directory here.
    let copied = format!(r#"cp "$2" /etc/pam.d/program; {before}; set -- "$1" /etc/pam.d/program status; shift 0"#);
    let Some((code, out, err)) = run(&copied, &["status"], Some(&me)) else { return };
    assert_eq!((code, out.as_str(), err.as_str()), (Some(0), "status none\n", ""));
}

#[test]
fn the_password_rules_fit_the_program() {
    let policy = include_str!("../../../kde/com.github.pfalkingham.authface.policy");
    let actions: Vec<&str> = policy.split("<action id=").skip(1).collect();
    assert_eq!(actions.len(), 4);
    for (word, active) in
        [("register", "auth_admin"), ("add", "auth_admin"), ("test", "auth_admin"), ("status", "yes")]
    {
        let argument = format!("exec.argv1\">{word}</annotate>");
        let action = actions.iter().find(|action| action.contains(&argument)).expect(word);
        for part in [
            "exec.path\">/usr/local/libexec/face-setup</annotate>",
            "<allow_any>no</allow_any>",
            "<allow_inactive>no</allow_inactive>",
            &format!("<allow_active>{active}</allow_active>"),
        ] {
            assert!(action.contains(part), "{word}: {part}");
        }
    }
}
