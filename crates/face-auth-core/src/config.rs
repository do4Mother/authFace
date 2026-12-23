use crate::capture::{ir_devices, open_trusted, Camera};
use crate::error::FaceAuthError;
use crate::user;
use anyhow::{bail, Context, Result};
use config::{Config, Environment, File};
use serde::Deserialize;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub const SYSTEM_CONFIG_PATH: &str = "/etc/face-auth.toml";

/// Default embeddings location. Must stay root-owned and 0700 — see deploy.sh.
pub const DEFAULT_EMBEDDINGS_DIR: &str = "/var/lib/face-auth";

// Bounds applied to every config source. A threshold near zero accepts any
// face at all, so the floor is enforced rather than merely documented.
const THRESHOLD_RANGE: std::ops::RangeInclusive<f32> = 0.3..=1.0;
const DETECTOR_THRESHOLD_RANGE: std::ops::RangeInclusive<f32> = 0.05..=1.0;
const CAPTURE_TIMEOUT_RANGE: std::ops::RangeInclusive<u64> = 100..=30_000;
const SCAN_DURATION_RANGE: std::ops::RangeInclusive<u64> = 500..=30_000;
const SCAN_INTERVAL_RANGE: std::ops::RangeInclusive<u64> = 0..=5_000;

const MAX_USER_CONFIG_SIZE: usize = 64 * 1024;

/// The check for a solid face, see [`crate::liveness`].
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Liveness {
    Off,
    /// Measure after an unlock at the lock screen, and write it to the log.
    Log,
    /// Refused by [`FaceAuthConfig::validate`] until it exists.
    On,
}

#[derive(Debug, Deserialize, Clone)]
pub struct FaceAuthConfig {
    pub device: Option<String>,
    /// Also accept cameras that somebody could have plugged in.
    pub allow_external_camera: Option<bool>,
    pub threshold: Option<f32>,
    pub model_path: Option<String>,
    pub embeddings_dir: Option<String>,
    pub capture_timeout_ms: Option<u64>,
    pub detector_model_path: Option<String>,
    pub detector_threshold: Option<f32>,
    pub scan_duration_ms: Option<u64>,
    pub scan_interval_ms: Option<u64>,
    pub liveness: Option<Liveness>,
}

impl Default for FaceAuthConfig {
    fn default() -> Self {
        Self {
            device: None,
            allow_external_camera: None,
            threshold: Some(0.6),
            model_path: None,
            embeddings_dir: None,
            capture_timeout_ms: Some(5000),
            detector_model_path: None,
            detector_threshold: Some(0.5),
            scan_duration_ms: Some(5000),
            scan_interval_ms: Some(0),
            liveness: None,
        }
    }
}

/// Read a regular file, refusing to follow a symlink at the final component.
/// Stops one byte past `MAX_USER_CONFIG_SIZE`, so that callers can tell that a
/// file is too large.
///
/// Used for config files under a user's home: the authentication helper runs
/// as root, and a symlink there would otherwise aim root's read at a file the
/// user cannot open themselves. A FIFO would block the open for good, hence
/// `O_NONBLOCK`, which has no effect on regular files.
fn read_nofollow(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let mut contents = Vec::new();
    file.take(MAX_USER_CONFIG_SIZE as u64 + 1).read_to_end(&mut contents)?;
    Ok(contents)
}

impl FaceAuthConfig {
    /// Full layered load: system file, then the calling user's file, then
    /// `FACE_AUTH_*` environment overrides.
    ///
    /// Every source here is writable by whoever runs the process, so this is
    /// for unprivileged tools only — `face-enroll` and the settings GUI. The
    /// authentication path must use [`FaceAuthConfig::load_for_auth`].
    pub fn load() -> Result<Self> {
        let mut builder = Config::builder();

        let system_config = PathBuf::from(SYSTEM_CONFIG_PATH);
        if system_config.exists() {
            builder = builder.add_source(File::from(system_config));
        }

        if let Some(config_dir) = dirs::config_dir() {
            let user_config = config_dir.join("face-auth.toml");
            if user_config.exists() {
                builder = builder.add_source(File::from(user_config));
            }
        }

        // try_parsing so numeric keys coerce from their string env values.
        builder = builder.add_source(Environment::with_prefix("FACE_AUTH").try_parsing(true));

        let config: FaceAuthConfig = builder.build()?.try_deserialize()?;
        config.validate()?;
        Ok(config)
    }

    /// Configuration for the PAM authentication path.
    ///
    /// Trust model: only the root-owned system file may decide *what* is
    /// checked — camera device, models, and the embeddings directory. The
    /// target user's own config is consulted for comfort settings, and for
    /// thresholds it may only ever tighten the system value, never relax it.
    /// The environment is ignored outright.
    ///
    /// Without this split, anything running as the user (malware that never
    /// learned their password) could drop a `~/.config/face-auth.toml` with a
    /// permissive threshold, or repoint `embeddings_dir` at a directory it
    /// controls, and turn their next `sudo` into root.
    pub fn load_for_auth(username: &str) -> Result<Self> {
        let mut config = Self::load_system()?;
        if let Some(overlay) = load_user_overlay(username) {
            config.apply_user_overlay(&overlay);
        }
        Ok(config)
    }

    /// Only the root-owned system file.
    pub fn load_system() -> Result<Self> {
        let mut builder = Config::builder();
        let system_config = PathBuf::from(SYSTEM_CONFIG_PATH);
        if system_config.exists() {
            builder = builder.add_source(File::from(system_config));
        }
        let config: FaceAuthConfig = builder.build()?.try_deserialize()?;
        config.validate().context("invalid system config")?;
        Ok(config)
    }

    /// Merge the safe subset of a user's config over a system baseline.
    fn apply_user_overlay(&mut self, overlay: &FaceAuthConfig) {
        // Thresholds: accept only values at least as strict as the system's.
        if let Some(t) = overlay.threshold {
            if t.is_finite() && t >= self.threshold() && THRESHOLD_RANGE.contains(&t) {
                self.threshold = Some(t);
            } else {
                tracing::debug!(
                    requested = t,
                    floor = self.threshold(),
                    "ignoring user threshold: would weaken authentication"
                );
            }
        }
        if let Some(t) = overlay.detector_threshold {
            if t.is_finite()
                && t >= self.detector_threshold()
                && DETECTOR_THRESHOLD_RANGE.contains(&t)
            {
                self.detector_threshold = Some(t);
            }
        }

        // Timing preferences cannot weaken a match decision, only how long the
        // user is willing to wait, so they are honoured within bounds.
        if let Some(v) = overlay.capture_timeout_ms {
            if CAPTURE_TIMEOUT_RANGE.contains(&v) {
                self.capture_timeout_ms = Some(v);
            }
        }
        if let Some(v) = overlay.scan_duration_ms {
            if SCAN_DURATION_RANGE.contains(&v) {
                self.scan_duration_ms = Some(v);
            }
        }
        if let Some(v) = overlay.scan_interval_ms {
            if SCAN_INTERVAL_RANGE.contains(&v) {
                self.scan_interval_ms = Some(v);
            }
        }

        // Which IR sensor to use is a preference on a multi-camera machine, so
        // it is honoured — but only after confirming the path really is an IR
        // capture device here. Taken unchecked it would let an unprivileged
        // setting aim authentication at any video source at all.
        if let Some(dev) = overlay.device.as_deref() {
            if crate::capture::is_ir_capture_device(dev, self.allow_external_camera()) {
                self.device = Some(dev.to_string());
            } else {
                tracing::warn!(device = dev, "ignoring user camera: not a built-in IR capture device");
            }
        }

        // model_path, detector_model_path, embeddings_dir, liveness and
        // allow_external_camera stay system policy: each decides what gets
        // compared against what.
    }

    pub fn validate(&self) -> Result<()> {
        let t = self.threshold();
        if !t.is_finite() || !THRESHOLD_RANGE.contains(&t) {
            bail!(
                "threshold {} outside safe range {}..={}",
                t,
                THRESHOLD_RANGE.start(),
                THRESHOLD_RANGE.end()
            );
        }
        let d = self.detector_threshold();
        if !d.is_finite() || !DETECTOR_THRESHOLD_RANGE.contains(&d) {
            bail!("detector_threshold {} outside safe range", d);
        }
        if !self.embeddings_dir().is_absolute() {
            bail!("embeddings_dir must be an absolute path");
        }
        if self.liveness() == Liveness::On {
            bail!("liveness = \"on\" is not available yet; use \"off\" or \"log\"");
        }
        Ok(())
    }

    /// The camera to use, for display.
    pub fn device(&self) -> String {
        self.device
            .clone()
            .or_else(|| crate::capture::detect_ir_camera(self.allow_external_camera()))
            .unwrap_or_else(|| "none found".to_string())
    }

    pub fn liveness(&self) -> Liveness {
        self.liveness.unwrap_or(Liveness::Off)
    }

    pub fn allow_external_camera(&self) -> bool {
        self.allow_external_camera.unwrap_or(false)
    }

    /// Open the camera that faces are judged by.
    ///
    /// A device named in the configuration is checked as well: device numbers
    /// change, and a plugged-in camera can end up with that of the built-in one.
    pub fn open_camera(&self) -> Result<Camera> {
        let paths = match &self.device {
            Some(device) => vec![device.clone()],
            None => ir_devices().into_iter().map(|(path, _)| path).collect(),
        };
        open_trusted(paths, self.allow_external_camera())
            .map(|(_, camera)| camera)
            .map_err(|error| self.explain(error))
    }

    /// A configured camera that is refused may only have got a new number.
    fn explain(&self, error: anyhow::Error) -> anyhow::Error {
        match error.downcast_ref() {
            Some(FaceAuthError::ExternalCamera { device }) if self.device.is_some() => {
                FaceAuthError::ConfiguredExternalCamera { device: device.clone() }.into()
            }
            _ => error,
        }
    }

    pub fn threshold(&self) -> f32 {
        self.threshold.unwrap_or(0.6)
    }

    pub fn model_path(&self) -> String {
        self.model_path
            .clone()
            .unwrap_or_else(|| "/usr/local/share/face-auth/w600k_mbf.onnx".to_string())
    }

    pub fn capture_timeout_ms(&self) -> i32 {
        self.capture_timeout_ms
            .unwrap_or(5000)
            .clamp(*CAPTURE_TIMEOUT_RANGE.start(), *CAPTURE_TIMEOUT_RANGE.end()) as i32
    }

    pub fn embeddings_dir(&self) -> PathBuf {
        self.embeddings_dir
            .clone()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_EMBEDDINGS_DIR))
    }

    pub fn detector_model_path(&self) -> String {
        self.detector_model_path
            .clone()
            .unwrap_or_else(|| "/usr/local/share/face-auth/det_500m.onnx".to_string())
    }

    pub fn detector_threshold(&self) -> f32 {
        self.detector_threshold.unwrap_or(0.5)
    }

    pub fn scan_duration_ms(&self) -> u64 {
        self.scan_duration_ms
            .unwrap_or(5000)
            .clamp(*SCAN_DURATION_RANGE.start(), *SCAN_DURATION_RANGE.end())
    }

    /// Extra delay between scan attempts.
    ///
    /// Defaults to zero: the loop is already paced by the camera, which
    /// delivers 15 frames a second while a single attempt costs ~235ms of
    /// inference, so it cannot spin. The old 200ms default added most of a
    /// second across a handful of attempts for nothing.
    pub fn scan_interval_ms(&self) -> u64 {
        self.scan_interval_ms
            .unwrap_or(0)
            .clamp(*SCAN_INTERVAL_RANGE.start(), *SCAN_INTERVAL_RANGE.end())
    }
}

/// Read `~/.config/face-auth.toml` for the account being authenticated.
///
/// Resolved through NSS rather than `$HOME`, which under `pam_exec` belongs to
/// whoever invoked the stack rather than to the target user. Any failure is
/// non-fatal: the system configuration alone is a valid setup.
fn load_user_overlay(username: &str) -> Option<FaceAuthConfig> {
    let info = user::lookup(username)
        .map_err(|e| tracing::debug!("no passwd entry for '{username}': {e}"))
        .ok()?;

    read_user_overlay(&info.home.join(".config/face-auth.toml"))
}

fn read_user_overlay(path: &Path) -> Option<FaceAuthConfig> {
    let contents = read_nofollow(path)
        .map_err(|e| tracing::debug!("no readable user config at {}: {e}", path.display()))
        .ok()?;

    // Cap the size so a huge or binary file cannot become a parsing problem.
    if contents.len() > MAX_USER_CONFIG_SIZE {
        tracing::warn!("user config {} too large, ignoring", path.display());
        return None;
    }

    // After the size check, because a file cut short may end inside a character.
    let contents = String::from_utf8(contents)
        .map_err(|e| tracing::debug!("no readable user config at {}: {e}", path.display()))
        .ok()?;

    // Not up to the user, so a bad value must not void the rest of the file.
    let overlay = toml::from_str::<toml::Table>(&contents).and_then(|mut table| {
        table.remove("liveness");
        table.try_into::<FaceAuthConfig>()
    });
    match overlay {
        Ok(cfg) => Some(cfg),
        Err(e) => {
            tracing::warn!("ignoring malformed user config {}: {e}", path.display());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system_baseline() -> FaceAuthConfig {
        FaceAuthConfig {
            threshold: Some(0.6),
            detector_threshold: Some(0.5),
            embeddings_dir: Some(DEFAULT_EMBEDDINGS_DIR.to_string()),
            device: Some("/dev/video3".to_string()),
            model_path: Some("/usr/local/share/face-auth/w600k_mbf.onnx".to_string()),
            ..FaceAuthConfig::default()
        }
    }

    #[test]
    fn a_configured_external_camera_is_explained() {
        let refused = || FaceAuthError::ExternalCamera { device: "/dev/video4".to_string() }.into();
        let detected = FaceAuthConfig::default().explain(refused()).to_string();
        assert!(!detected.contains("remove"), "{detected}");

        let configured = system_baseline().explain(refused()).to_string();
        for part in ["/dev/video4", "is not a built-in camera", "remove", "`device`", "allow_external_camera"] {
            assert!(configured.contains(part), "{part}: {configured}");
        }
        let busy = system_baseline().explain(FaceAuthError::CameraBusy.into()).to_string();
        assert!(busy.contains("in use"), "{busy}");
    }

    #[test]
    fn liveness_setting() {
        let read = |text: &str| -> Result<FaceAuthConfig> {
            let source = File::from_str(text, config::FileFormat::Toml);
            let config: FaceAuthConfig =
                Config::builder().add_source(source).build()?.try_deserialize()?;
            config.validate()?;
            Ok(config)
        };
        assert_eq!(read("threshold = 0.7").unwrap().liveness(), Liveness::Off);
        assert_eq!(read("liveness = \"off\"").unwrap().liveness(), Liveness::Off);
        assert_eq!(read("liveness = \"log\"").unwrap().liveness(), Liveness::Log);
        // Nobody may believe that they are protected.
        let error = read("liveness = \"on\"").unwrap_err().to_string();
        assert!(error.contains("not available yet"), "{error}");
        for other in ["\"yes\"", "\"\"", "true", "1"] {
            assert!(read(&format!("liveness = {other}")).is_err(), "{other}");
        }
    }

    #[test]
    fn bad_liveness_does_not_void_a_user_config() {
        let path = std::env::temp_dir().join(format!("authface-liveness-{}", std::process::id()));
        for value in ["\"strict\"", "true", "\"on\"", "\"log\""] {
            std::fs::write(&path, format!("threshold = 0.8\nliveness = {value}\n")).unwrap();
            let overlay = read_user_overlay(&path).expect(value);
            assert_eq!((overlay.threshold, overlay.liveness), (Some(0.8), None), "{value}");
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn user_overlay_cannot_change_liveness() {
        for (system, user) in [(None, Liveness::Log), (Some(Liveness::Log), Liveness::Off)] {
            let mut cfg = FaceAuthConfig { liveness: system, ..FaceAuthConfig::default() };
            let before = cfg.liveness();
            cfg.apply_user_overlay(&FaceAuthConfig {
                liveness: Some(user),
                ..FaceAuthConfig::default()
            });
            assert_eq!(cfg.liveness(), before);
        }
    }

    #[test]
    fn external_cameras_are_off_by_default() {
        assert!(!FaceAuthConfig::default().allow_external_camera());
        let config: FaceAuthConfig = toml::from_str("threshold = 0.7").unwrap();
        assert!(!config.allow_external_camera());
        let config: FaceAuthConfig = toml::from_str("allow_external_camera = true").unwrap();
        assert!(config.allow_external_camera());
    }

    #[test]
    fn user_overlay_cannot_allow_external_cameras() {
        let mut cfg = FaceAuthConfig::default();
        let overlay = FaceAuthConfig {
            allow_external_camera: Some(true),
            ..FaceAuthConfig::default()
        };
        cfg.apply_user_overlay(&overlay);
        assert!(!cfg.allow_external_camera());
    }

    #[test]
    fn user_overlay_cannot_weaken_threshold() {
        let mut cfg = system_baseline();
        let overlay = FaceAuthConfig {
            threshold: Some(0.1),
            ..FaceAuthConfig::default()
        };
        cfg.apply_user_overlay(&overlay);
        assert_eq!(
            cfg.threshold(),
            0.6,
            "user must not be able to relax matching"
        );
    }

    #[test]
    fn user_overlay_may_tighten_threshold() {
        let mut cfg = system_baseline();
        let overlay = FaceAuthConfig {
            threshold: Some(0.8),
            ..FaceAuthConfig::default()
        };
        cfg.apply_user_overlay(&overlay);
        assert_eq!(cfg.threshold(), 0.8);
    }

    #[test]
    fn user_overlay_cannot_redirect_lookups() {
        let mut cfg = system_baseline();
        let overlay = FaceAuthConfig {
            embeddings_dir: Some("/home/mallory/faces".to_string()),
            model_path: Some("/home/mallory/evil.onnx".to_string()),
            detector_model_path: Some("/home/mallory/evil2.onnx".to_string()),
            ..FaceAuthConfig::default()
        };
        cfg.apply_user_overlay(&overlay);
        assert_eq!(cfg.embeddings_dir(), PathBuf::from(DEFAULT_EMBEDDINGS_DIR));
        assert!(cfg.model_path().starts_with("/usr/local/share"));
        assert!(cfg.detector_model_path().starts_with("/usr/local/share"));
    }

    #[test]
    fn user_overlay_rejects_a_camera_that_is_not_an_ir_device() {
        // No such node exists in the test environment, so the validation in
        // is_ir_capture_device must reject it and keep the system choice.
        let mut cfg = system_baseline();
        let overlay = FaceAuthConfig {
            device: Some("/dev/video99".to_string()),
            ..FaceAuthConfig::default()
        };
        cfg.apply_user_overlay(&overlay);
        assert_eq!(cfg.device, Some("/dev/video3".to_string()));

        for bogus in ["/etc/passwd", "../dev/video0", "/dev/../etc/passwd", "video0"] {
            let mut cfg = system_baseline();
            cfg.apply_user_overlay(&FaceAuthConfig {
                device: Some(bogus.to_string()),
                ..FaceAuthConfig::default()
            });
            assert_eq!(cfg.device, Some("/dev/video3".to_string()), "accepted {bogus}");
        }
    }

    #[test]
    fn user_overlay_honours_timing_within_bounds() {
        let mut cfg = system_baseline();
        let overlay = FaceAuthConfig {
            scan_duration_ms: Some(8000),
            scan_interval_ms: Some(999_999),
            ..FaceAuthConfig::default()
        };
        cfg.apply_user_overlay(&overlay);
        assert_eq!(cfg.scan_duration_ms(), 8000);
        assert_eq!(cfg.scan_interval_ms(), 0, "out-of-range value ignored");
    }

    #[test]
    fn validate_rejects_permissive_threshold() {
        let cfg = FaceAuthConfig {
            threshold: Some(0.0),
            ..FaceAuthConfig::default()
        };
        assert!(cfg.validate().is_err());

        let cfg = FaceAuthConfig {
            threshold: Some(f32::NAN),
            ..FaceAuthConfig::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_rejects_relative_embeddings_dir() {
        let cfg = FaceAuthConfig {
            embeddings_dir: Some("relative/path".to_string()),
            ..FaceAuthConfig::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn empty_config_deserialises_to_all_defaults() {
        // load_for_auth builds from zero sources when /etc/face-auth.toml is
        // absent. If that errored, face-auth would refuse to start on a system
        // with no system config rather than falling back to defaults.
        let cfg: FaceAuthConfig = Config::builder().build().unwrap().try_deserialize().unwrap();
        assert!(cfg.validate().is_ok());
        assert_eq!(cfg.threshold(), 0.6);
        assert_eq!(cfg.embeddings_dir(), PathBuf::from(DEFAULT_EMBEDDINGS_DIR));
    }

    #[test]
    fn defaults_are_valid() {
        assert!(FaceAuthConfig::default().validate().is_ok());
    }

    /// A user config in a directory of its own, removed on drop.
    struct UserConfig(PathBuf);

    impl UserConfig {
        fn new(test: &str) -> Self {
            let name = format!("face-auth-config-{}-{test}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> PathBuf {
            self.0.join("face-auth.toml")
        }

        /// Valid settings, padded with a comment to `size` bytes.
        fn write(&self, size: usize) {
            let mut contents = "threshold = 0.8\n#".to_string();
            contents.push_str(&"x".repeat(size - contents.len()));
            std::fs::write(self.path(), contents).unwrap();
        }
    }

    impl Drop for UserConfig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn user_config_is_read_up_to_the_size_limit() {
        let config = UserConfig::new("size");
        for size in [100, MAX_USER_CONFIG_SIZE] {
            config.write(size);
            let overlay = read_user_overlay(&config.path()).expect("usable");
            assert_eq!(overlay.threshold, Some(0.8), "{size}");
        }
        config.write(MAX_USER_CONFIG_SIZE + 1);
        assert!(read_user_overlay(&config.path()).is_none());
    }

    #[test]
    fn user_config_that_is_huge_is_not_read_whole() {
        let config = UserConfig::new("huge");
        let file = std::fs::File::create(config.path()).unwrap();
        file.set_len(64 * 1024 * 1024).unwrap(); // sparse
        let contents = read_nofollow(&config.path()).unwrap();
        assert_eq!(contents.len(), MAX_USER_CONFIG_SIZE + 1);
        assert!(read_user_overlay(&config.path()).is_none());
    }

    #[test]
    fn user_config_that_is_no_file_is_ignored() {
        let config = UserConfig::new("kind");
        assert!(read_user_overlay(&config.path()).is_none(), "missing");
        assert!(read_user_overlay(&config.0).is_none(), "directory");

        config.write(100);
        let link = config.0.join("link");
        std::os::unix::fs::symlink(config.path(), &link).unwrap();
        assert!(read_user_overlay(&link).is_none(), "symlink");
    }

    #[test]
    fn user_config_that_is_a_fifo_does_not_block() {
        use std::os::unix::ffi::OsStrExt;

        let config = UserConfig::new("fifo");
        let path = std::ffi::CString::new(config.path().as_os_str().as_bytes()).unwrap();
        // SAFETY: `path` is a valid C string.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);

        // In a thread, so that a blocked open fails the test instead of hanging it.
        let (sender, receiver) = std::sync::mpsc::channel();
        let path = config.path();
        std::thread::spawn(move || sender.send(read_user_overlay(&path).is_none()));
        let ignored = receiver.recv_timeout(std::time::Duration::from_secs(5));
        assert_eq!(ignored, Ok(true));
    }
}
