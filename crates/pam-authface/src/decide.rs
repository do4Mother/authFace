//! Module arguments, and what each helper result means to PAM.

use std::path::PathBuf;
use std::time::Duration;

const DEFAULT_HELPER: &str = "/usr/local/bin/face-auth";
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
    /// No verdict on the face: PAM moves on to the password check.
    Ignore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub helper: PathBuf,
    pub timeout: Duration,
}

/// Reads `helper=<absolute path>` and `timeout=<seconds>` (clamped to 1..=60).
/// Anything unusable keeps its default, so a typo cannot disable the module.
pub fn parse_args<'a>(args: impl Iterator<Item = &'a str>) -> Options {
    let mut helper = PathBuf::from(DEFAULT_HELPER);
    let mut secs = DEFAULT_TIMEOUT_SECS;
    for arg in args {
        match arg.split_once('=') {
            Some(("helper", path)) if path.starts_with('/') => helper = PathBuf::from(path),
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
    }
}

/// Only exit 0 lets anyone in, and only exit 1 rejects.
pub fn outcome(result: HelperResult) -> Outcome {
    match result {
        HelperResult::Exited(0) => Outcome::Success,
        HelperResult::Exited(1) => Outcome::AuthErr,
        HelperResult::Exited(_) | HelperResult::TimedOut | HelperResult::Failed => Outcome::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_mapping() {
        assert_eq!(outcome(HelperResult::Exited(0)), Outcome::Success);
        assert_eq!(outcome(HelperResult::Exited(1)), Outcome::AuthErr);
        for result in [
            HelperResult::Exited(2),
            HelperResult::Exited(101),
            HelperResult::TimedOut,
            HelperResult::Failed,
        ] {
            assert_eq!(outcome(result), Outcome::Ignore, "{result:?}");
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
    }
}
