//! The login password a user has stored for use after a face match.

use crate::decide::Options;
use crate::helper::{self, Secret};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

// Together the 3 seconds that a stored password may delay a login. The TPM
// normally answers within one.
const TIMEOUT: Duration = Duration::from_millis(2500);
const REAP_TIMEOUT: Duration = Duration::from_millis(500);

/// `Ok(None)` if nothing is stored. The error is a reason to log.
pub fn password(opts: &Options, user: &str) -> Result<Option<Secret>, &'static str> {
    let Some(path) = credential_path(&opts.password_dir, user) else {
        return Ok(None);
    };
    match path.try_exists() {
        Ok(true) => {}
        Ok(false) => return Ok(None),
        Err(_) => return Err("its file cannot be accessed"),
    }

    let mut command = Command::new(&opts.decryptor);
    command
        .arg("decrypt")
        .arg(format!("--name=authface-{user}"))
        .arg(path)
        .arg("-");
    helper::capture(&mut command, TIMEOUT, REAP_TIMEOUT).map(Some)
}

/// `None` for names that would lead out of the account's own directory.
fn credential_path(dir: &Path, user: &str) -> Option<PathBuf> {
    if user.is_empty() || user.starts_with('.') || user.contains('/') {
        return None;
    }
    Some(dir.join(user).join("password.cred"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_user_names_have_no_path() {
        let dir = Path::new("/store");
        for user in ["", ".", "..", "../x", "a/b"] {
            assert_eq!(credential_path(dir, user), None, "{user:?}");
        }
        assert_eq!(
            credential_path(dir, "user"),
            Some(PathBuf::from("/store/user/password.cred"))
        );
    }
}
