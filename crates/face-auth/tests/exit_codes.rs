//! Exit codes for the paths that end before the camera or any config is touched.
//! 1 means a completed scan rejected the face, so none of these may return it.

use std::process::Command;

fn exit_code(env: &[(&str, &str)]) -> Option<i32> {
    Command::new(env!("CARGO_BIN_EXE_face-auth"))
        .env_clear()
        .envs(env.iter().copied())
        .status()
        .expect("run face-auth")
        .code()
}

#[test]
fn missing_pam_user_is_a_setup_error() {
    assert_eq!(exit_code(&[]), Some(2));
}

#[test]
fn unknown_user_is_a_setup_error() {
    assert_eq!(exit_code(&[("PAM_USER", "authface-no-such-user")]), Some(2));
}

#[test]
fn remote_session_is_declined() {
    let output = Command::new(env!("CARGO_BIN_EXE_face-auth"))
        .env_clear()
        .envs([
            ("PAM_USER", "root"),
            ("PAM_RHOST", "203.0.113.5"),
            ("RUST_LOG", "info"),
        ])
        .output()
        .expect("run face-auth");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("remote session"), "{stderr}");
}
