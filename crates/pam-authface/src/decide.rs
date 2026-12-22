//! Module arguments, and what each helper result means to PAM.

use std::path::PathBuf;
use std::time::Duration;

const DEFAULT_HELPER: &str = "/usr/local/bin/face-auth";
const DEFAULT_DECRYPTOR: &str = "/usr/bin/systemd-creds";
const DEFAULT_PASSWORD_DIR: &str = "/var/lib/face-auth";
const DEFAULT_TIMEOUT_SECS: u64 = 15;

/// How a helper run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperResult {
    Exited(i32),
    TimedOut,
    /// It could not be started or waited for, or a signal killed it.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Success,
    AuthErr,
    /// PAM moves on to the password check.
    Ignore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub helper: PathBuf,
    pub timeout: Duration,
    /// `systemd-creds`, which decrypts the stored password.
    pub decryptor: PathBuf,
    /// Holds `<user>/password.cred`.
    pub password_dir: PathBuf,
}

/// Reads `helper=`, `decryptor=` and `password_dir=`, which take an absolute
/// path, and `timeout=<seconds>` (clamped to 1..=60).
/// Anything unusable keeps its default, so a typo cannot disable the module.
pub fn parse_args<'a>(args: impl Iterator<Item = &'a str>) -> Options {
    let mut helper = PathBuf::from(DEFAULT_HELPER);
    let mut decryptor = PathBuf::from(DEFAULT_DECRYPTOR);
    let mut password_dir = PathBuf::from(DEFAULT_PASSWORD_DIR);
    let mut secs = DEFAULT_TIMEOUT_SECS;
    for arg in args {
        match arg.split_once('=') {
            Some(("helper", path)) if path.starts_with('/') => helper = PathBuf::from(path),
            Some(("decryptor", path)) if path.starts_with('/') => decryptor = PathBuf::from(path),
            Some(("password_dir", path)) if path.starts_with('/') => {
                password_dir = PathBuf::from(path)
            }
            Some(("timeout", value)) => {
                if let Ok(value) = value.parse::<u64>() {
                    secs = value.clamp(1, 60);
                }
            }
            _ => {}
        }
    }
    Options {
        helper,
        timeout: Duration::from_secs(secs),
        decryptor,
        password_dir,
    }
}

/// Only exit 0 lets anyone in. Without a verdict on the face, `has_password`
/// says whether the account is known to have a password. If so, the empty one
/// that was entered cannot succeed, and passing it on would only add a failed
/// login to pam_faillock. If not, the password check decides, so that accounts
/// without a password still work.
pub fn outcome(result: HelperResult, has_password: impl FnOnce() -> bool) -> Outcome {
    match result {
        HelperResult::Exited(0) => Outcome::Success,
        HelperResult::Exited(1) => Outcome::AuthErr,
        HelperResult::Exited(_) | HelperResult::TimedOut | HelperResult::Failed => {
            if has_password() {
                Outcome::AuthErr
            } else {
                Outcome::Ignore
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_mapping() {
        use HelperResult::*;
        for (result, with_password, without) in [
            (Exited(0), Outcome::Success, Outcome::Success),
            (Exited(1), Outcome::AuthErr, Outcome::AuthErr),
            (Exited(2), Outcome::AuthErr, Outcome::Ignore),
            (Exited(101), Outcome::AuthErr, Outcome::Ignore),
            (Exited(-1), Outcome::AuthErr, Outcome::Ignore),
            (TimedOut, Outcome::AuthErr, Outcome::Ignore),
            (Failed, Outcome::AuthErr, Outcome::Ignore),
        ] {
            assert_eq!(outcome(result, || true), with_password, "{result:?}");
            assert_eq!(outcome(result, || false), without, "{result:?}");
        }
    }

    #[test]
    fn a_verdict_needs_no_password_lookup() {
        for code in [0, 1] {
            outcome(HelperResult::Exited(code), || panic!("looked up"));
        }
    }

    #[test]
    fn argument_parsing() {
        let parse = |args: &[&str]| {
            let opts = parse_args(args.iter().copied());
            (
                opts.helper.to_str().unwrap().to_owned(),
                opts.timeout.as_secs(),
            )
        };
        let default = |secs| (DEFAULT_HELPER.to_owned(), secs);

        assert_eq!(DEFAULT_HELPER, "/usr/local/bin/face-auth");
        assert_eq!(parse(&[]), default(15));
        assert_eq!(parse(&["timeout=0"]), default(1));
        assert_eq!(parse(&["timeout=999"]), default(60));
        assert_eq!(parse(&["timeout=x"]), default(15));
        assert_eq!(parse(&["helper=relative"]), default(15));
        assert_eq!(
            parse(&["helper=/opt/scan", "unknown", "timeout=20"]),
            ("/opt/scan".to_owned(), 20)
        );

        let stored = |args: &[&str]| {
            let opts = parse_args(args.iter().copied());
            [opts.decryptor, opts.password_dir].map(|path| path.to_str().unwrap().to_owned())
        };
        let default = ["/usr/bin/systemd-creds", "/var/lib/face-auth"];
        assert_eq!(stored(&[]), default);
        assert_eq!(stored(&["decryptor=relative", "password_dir="]), default);
        assert_eq!(
            stored(&["decryptor=/opt/decrypt", "password_dir=/opt/store"]),
            ["/opt/decrypt", "/opt/store"]
        );
    }
}
