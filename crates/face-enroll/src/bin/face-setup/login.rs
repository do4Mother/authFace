//! Whether the user is still in front of an unlocked screen.
//!
//! A registration that goes on behind the lock screen would take the face of whoever
//! comes by.

use anyhow::{Context, Result};
use std::process::Command;

/// An error if that cannot be told.
pub fn is_open(uid: u32) -> Result<bool> {
    let session = ask(&["show-user", &uid.to_string(), "--property=Display", "--value"])?;
    let session = session.trim();
    anyhow::ensure!(!session.is_empty(), "user {uid} has no graphical session");
    Ok(open(&ask(&["show-session", session, "--property=Active", "--property=LockedHint"])?))
}

fn ask(args: &[&str]) -> Result<String> {
    let output = Command::new("loginctl").args(args).output().context("cannot run loginctl")?;
    let error = String::from_utf8_lossy(&output.stderr);
    anyhow::ensure!(output.status.success(), "loginctl: {}", error.trim());
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn open(session: &str) -> bool {
    let has = |wanted: &str| session.lines().any(|line| line == wanted);
    has("Active=yes") && has("LockedHint=no")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_active_and_unlocked_session_is_open() {
        assert!(open("Active=yes\nLockedHint=no\n"));
        for session in
            ["Active=yes\nLockedHint=yes\n", "Active=no\nLockedHint=no\n", "Active=yes\n", "LockedHint=no\n", ""]
        {
            assert!(!open(session), "{session:?}");
        }
    }
}
