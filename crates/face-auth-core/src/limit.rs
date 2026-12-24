//! Pauses face unlock after too many failed scans in a row.
//!
//! One small file per account, shared by the lock screen, login and `sudo`. It is
//! in `/run`, so a restart clears it, as it does for `pam_faillock`.

use crate::error::FaceAuthError;
use crate::user::validate_username;
use anyhow::{Context, Result};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Also the runtime directory of the lock screen service.
pub const LIMIT_DIR: &str = "/run/face-auth";
pub const MAX_FAILURES: u32 = 5;
/// From the last failure.
pub const PAUSE_SECS: u64 = 600;
/// How long a face may match without proving that it is solid, from the first
/// picture of it, until the scan counts as failed.
pub const UNPROVEN_LIMIT: Duration = Duration::from_secs(3);

/// The count of failed scans of one account.
#[derive(Debug)]
pub struct ScanLimit {
    path: PathBuf,
}

/// Failures in a row, and when the last one was.
#[derive(Debug, Clone, Copy, Default)]
struct Record {
    failures: u32,
    last: u64,
}

impl ScanLimit {
    pub fn new(dir: &Path, user: &str) -> Result<Self> {
        validate_username(user)?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("cannot create {}", dir.display()))?;
        Ok(Self { path: dir.join(format!("{user}.failures")) })
    }

    /// Fails with [`FaceAuthError::Paused`] if faces are refused now.
    ///
    /// Like the others, it asks for the time only once the file is locked. An
    /// earlier time could be before a failure that another scan has just counted.
    pub fn check(&self, now: impl FnOnce() -> Result<u64>) -> Result<()> {
        let file = self.open()?;
        let now = now()?;
        let record = self.read(&file, now)?;
        if record.failures < MAX_FAILURES {
            return Ok(());
        }
        let left = PAUSE_SECS - (now - record.last);
        Err(FaceAuthError::Paused { minutes: left.div_ceil(60) }.into())
    }

    /// Counts a failed scan and returns the new count.
    pub fn failed(&self, now: impl FnOnce() -> Result<u64>) -> Result<u32> {
        let file = self.open()?;
        let now = now()?;
        let failures = self.read(&file, now)?.failures.saturating_add(1);
        let contents = format!("{failures} {now}\n");
        // Cut to length only afterwards: an empty file would mean no failures.
        file.write_all_at(contents.as_bytes(), 0)
            .and_then(|()| file.set_len(contents.len() as u64))
            .with_context(|| format!("cannot write {}", self.path.display()))?;
        Ok(failures)
    }

    pub fn clear(&self) -> Result<()> {
        self.open()?
            .set_len(0)
            .with_context(|| format!("cannot write {}", self.path.display()))
    }

    /// The file, locked until it is dropped. Needs write access even to read:
    /// where a failure could not be counted, no face may be judged.
    fn open(&self) -> Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.path)
            .with_context(|| format!("cannot open {}", self.path.display()))?;
        // SAFETY: flock takes no pointers.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("cannot lock {}", self.path.display()));
        }
        Ok(file)
    }

    /// What the file says at `now`. Failures older than a pause are forgotten.
    fn read(&self, file: &File, now: u64) -> Result<Record> {
        let mut contents = String::new();
        let record = match file.take(64).read_to_string(&mut contents) {
            Ok(0) => Some(Record::default()),
            Ok(_) => parse(&contents).filter(|record| record.last <= now),
            Err(_) => None,
        };
        let record = record.ok_or_else(|| FaceAuthError::DamagedLimit {
            path: self.path.display().to_string(),
        })?;
        Ok(if now - record.last >= PAUSE_SECS { Record::default() } else { record })
    }
}

fn parse(contents: &str) -> Option<Record> {
    let (failures, last) = contents.trim_end().split_once(' ')?;
    Some(Record { failures: failures.parse().ok()?, last: last.parse().ok()? })
}

/// Seconds since the computer started, including sleep. Unlike the time of day,
/// nobody can set it.
pub fn now() -> Result<u64> {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: fills in the timespec.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time) } != 0 {
        return Err(std::io::Error::last_os_error()).context("cannot read the clock");
    }
    Ok(time.tv_sec as u64)
}

/// One scan, which counts as failed from its first picture of a face that does
/// not match. Counting at the end would let anyone who stops each scan early try
/// for ever.
pub struct Attempt<'a> {
    limit: Option<&'a ScanLimit>,
    counted: bool,
}

impl<'a> Attempt<'a> {
    /// Fails if face unlock is paused, so that no scan can go without the check.
    pub fn start(limit: Option<&'a ScanLimit>, now: impl FnOnce() -> Result<u64>) -> Result<Self> {
        if let Some(limit) = limit {
            limit.check(now)?;
        }
        Ok(Self { limit, counted: false })
    }

    /// To be called for every picture of a face that is let in or refused, before
    /// acting on the result.
    pub fn judged(&mut self, matched: bool, now: impl FnOnce() -> Result<u64>) -> Result<()> {
        let Some(limit) = self.limit else {
            return Ok(());
        };
        if matched {
            return limit.clear();
        }
        self.count(now)
    }

    /// To be called while a scan goes on in which a face has matched, `watched` ago,
    /// but was not let in. Never clears the count: a photo of the user matches too.
    pub fn unproven(&mut self, watched: Duration, now: impl FnOnce() -> Result<u64>) -> Result<()> {
        if watched < UNPROVEN_LIMIT {
            return Ok(());
        }
        self.count(now)
    }

    fn count(&mut self, now: impl FnOnce() -> Result<u64>) -> Result<()> {
        let Some(limit) = self.limit.filter(|_| !self.counted) else {
            return Ok(());
        };
        limit.failed(now)?;
        self.counted = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("authface-limit-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }

        fn limit(&self, user: &str) -> ScanLimit {
            ScanLimit::new(&self.0, user).unwrap()
        }

        fn file(&self, user: &str) -> PathBuf {
            self.0.join(format!("{user}.failures"))
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Minutes left if the result is a pause.
    fn pause(result: anyhow::Result<()>) -> Option<u64> {
        match result.err()?.downcast_ref::<FaceAuthError>() {
            Some(FaceAuthError::Paused { minutes }) => Some(*minutes),
            other => panic!("expected a pause, got {other:?}"),
        }
    }

    fn at(seconds: u64) -> impl Fn() -> anyhow::Result<u64> {
        move || Ok(seconds)
    }

    /// Read earlier, the time could be older than a failure that another scan
    /// counts while this one waits, and the file would seem damaged.
    #[test]
    fn the_time_is_read_while_the_file_is_locked() {
        let dir = Dir::new("order");
        let limit = dir.limit("anna");
        limit.failed(at(100)).unwrap();
        let locked = || {
            let file = File::open(dir.file("anna")).unwrap();
            // SAFETY: flock takes no pointers.
            let free = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
            assert!(!free, "the file is not locked yet");
            Ok(100)
        };
        limit.check(locked).unwrap();
        limit.failed(locked).unwrap();
    }

    #[test]
    fn fifth_failure_pauses() {
        let dir = Dir::new("fifth");
        let limit = dir.limit("anna");
        limit.check(at(100)).unwrap();
        for n in 1..=4 {
            assert_eq!(limit.failed(at(100)).unwrap(), n);
            limit.check(at(100)).unwrap();
        }
        assert_eq!(limit.failed(at(100)).unwrap(), 5);
        assert_eq!(pause(limit.check(at(100))), Some(10));
    }

    #[test]
    fn pause_ends_after_ten_minutes() {
        let dir = Dir::new("ends");
        let limit = dir.limit("anna");
        for _ in 0..5 {
            limit.failed(at(100)).unwrap();
        }
        assert_eq!(pause(limit.check(at(699))), Some(1));
        limit.check(at(700)).unwrap();
        assert_eq!(limit.failed(at(700)).unwrap(), 1);
    }

    #[test]
    fn old_failures_are_forgotten() {
        let dir = Dir::new("old");
        let limit = dir.limit("anna");
        for _ in 0..4 {
            limit.failed(at(100)).unwrap();
        }
        assert_eq!(limit.failed(at(700)).unwrap(), 1);
    }

    #[test]
    fn match_clears_the_count() {
        let dir = Dir::new("clear");
        let limit = dir.limit("anna");
        limit.clear().unwrap();
        for _ in 0..4 {
            limit.failed(at(100)).unwrap();
        }
        limit.clear().unwrap();
        assert_eq!(limit.failed(at(100)).unwrap(), 1);
    }

    #[test]
    fn accounts_are_separate() {
        let dir = Dir::new("accounts");
        for _ in 0..5 {
            dir.limit("anna").failed(at(100)).unwrap();
        }
        assert!(pause(dir.limit("anna").check(at(100))).is_some());
        dir.limit("ben").check(at(100)).unwrap();
        assert!(ScanLimit::new(&dir.0, "../ben").is_err());
    }

    #[test]
    fn a_scan_counts_once() {
        let dir = Dir::new("once");
        let limit = dir.limit("anna");
        let mut attempt = Attempt::start(Some(&limit), at(100)).unwrap();
        for _ in 0..10 {
            attempt.judged(false, at(100)).unwrap();
        }
        assert_eq!(limit.failed(at(100)).unwrap(), 2);
    }

    #[test]
    fn a_cancelled_scan_counts() {
        let dir = Dir::new("cancelled");
        let limit = dir.limit("anna");
        for _ in 0..5 {
            Attempt::start(Some(&limit), at(100)).unwrap().judged(false, at(100)).unwrap();
        }
        assert!(pause(limit.check(at(100))).is_some());
    }

    #[test]
    fn an_unproven_face_counts_once_after_three_seconds() {
        let dir = Dir::new("unproven");
        let limit = dir.limit("anna");
        let mut attempt = Attempt::start(Some(&limit), at(100)).unwrap();
        attempt.unproven(Duration::from_millis(2999), at(100)).unwrap();
        assert_eq!(fs::read_to_string(dir.file("anna")).unwrap(), "");
        for millis in [3000, 4000, 8000] {
            attempt.unproven(Duration::from_millis(millis), at(100)).unwrap();
        }
        attempt.judged(false, at(100)).unwrap();
        assert_eq!(limit.failed(at(100)).unwrap(), 2);
    }

    #[test]
    fn an_unproven_face_does_not_clear_the_count() {
        let dir = Dir::new("photo");
        let limit = dir.limit("anna");
        limit.failed(at(100)).unwrap();
        let mut attempt = Attempt::start(Some(&limit), at(100)).unwrap();
        attempt.unproven(Duration::ZERO, at(100)).unwrap();
        assert_eq!(limit.failed(at(100)).unwrap(), 2);
    }

    #[test]
    fn a_late_match_is_not_a_failure() {
        let dir = Dir::new("late");
        let limit = dir.limit("anna");
        let mut attempt = Attempt::start(Some(&limit), at(100)).unwrap();
        attempt.judged(false, at(100)).unwrap();
        attempt.judged(true, at(100)).unwrap();
        assert_eq!(limit.failed(at(100)).unwrap(), 1);
    }

    #[test]
    fn without_a_limit_nothing_is_counted() {
        let mut attempt = Attempt::start(None, at(100)).unwrap();
        attempt.judged(false, at(100)).unwrap();
        attempt.judged(true, at(100)).unwrap();
    }

    #[test]
    fn simultaneous_scans_all_count() {
        let dir = Dir::new("threads");
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| dir.limit("anna").failed(at(100)).unwrap());
            }
        });
        assert_eq!(dir.limit("anna").failed(at(100)).unwrap(), 9);
    }

    #[test]
    fn damaged_files_are_refused() {
        let dir = Dir::new("damaged");
        let limit = dir.limit("anna");
        for contents in ["x", "5", "-1 3", "1 2 3", "1 101", "99999999999 1"] {
            fs::write(dir.file("anna"), contents).unwrap();
            for error in [limit.check(at(100)).unwrap_err(), limit.failed(at(100)).unwrap_err()] {
                assert!(
                    matches!(error.downcast_ref(), Some(FaceAuthError::DamagedLimit { .. })),
                    "{contents:?}: {error}"
                );
                assert!(error.to_string().contains(dir.file("anna").to_str().unwrap()));
            }
        }
        fs::write(dir.file("anna"), "").unwrap();
        limit.check(at(100)).unwrap();
    }

    #[test]
    fn links_are_not_followed() {
        let dir = Dir::new("links");
        let limit = dir.limit("anna");
        let target = dir.0.join("target");
        fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, dir.file("anna")).unwrap();
        assert!(limit.failed(at(100)).is_err());
        assert!(limit.check(at(100)).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "keep");
    }

    #[test]
    fn unwritable_directory_is_an_error() {
        let dir = Dir::new("not-a-directory");
        fs::write(&dir.0, "").unwrap();
        assert!(ScanLimit::new(&dir.0, "anna").and_then(|l| l.failed(at(100))).is_err());
        fs::remove_file(&dir.0).unwrap();
    }

    #[test]
    fn only_the_owner_can_read_it() {
        let dir = Dir::new("modes");
        dir.limit("anna").failed(at(100)).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir.0), 0o700);
        assert_eq!(mode(&dir.file("anna")), 0o600);
    }

    #[test]
    fn the_clock_runs() {
        assert!(now().unwrap() > 0);
    }
}
