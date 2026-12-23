//! Lets a scan take the camera from a measurement that is still running after an
//! unlock, see `liveness = "log"`. Real scans never give the camera up.

use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// A file in the root-only runtime directory. While it exists, a scan is waiting.
#[derive(Debug)]
pub struct Handover {
    path: PathBuf,
}

impl Handover {
    pub fn new(dir: &Path) -> Self {
        Self { path: dir.join("camera.wanted") }
    }

    /// To be repeated while waiting, because a measurement that is just starting
    /// clears earlier requests. A failure only means a longer wait.
    pub fn ask(&self) {
        let _ = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.path);
    }

    pub fn asked(&self) -> bool {
        self.path.symlink_metadata().is_ok()
    }

    pub fn clear(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
