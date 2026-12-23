pub mod align;
pub mod capture;
pub mod config;
pub mod detector;
pub mod error;
mod illuminator;
pub mod inference;
pub mod limit;
pub mod preprocess;
pub mod storage;
pub mod trust;
pub mod user;
pub mod verify;

use crate::align::align_face;
use crate::capture::IrFrame;
pub use crate::capture::Camera;
pub use crate::config::FaceAuthConfig;
use crate::detector::{assess_frame, FaceDetector, FrameQuality};
use crate::error::FaceAuthError;
use crate::inference::FaceEncoder;
use crate::limit::{Attempt, ScanLimit};
use crate::storage::EmbeddingStore;
use crate::verify::verify_embedding;
use anyhow::Result;
use std::path::Path;
use std::time::{Duration, Instant};

/// Progress reporting for the interactive enrolment paths.
///
/// The library never writes to stdout itself — `face-auth` runs under
/// `pam_exec`, where stray output lands on the user's terminal on every
/// `sudo`. Callers that *are* interactive supply a sink.
pub type ProgressFn<'a> = &'a mut dyn FnMut(EnrollProgress);

#[derive(Debug, Clone)]
pub enum EnrollProgress {
    Capturing { captured: usize, wanted: usize, attempt: usize },
    NoContent,
    NoFace,
    Captured { captured: usize, wanted: usize },
}

pub struct FaceAuth {
    config: FaceAuthConfig,
    encoder: FaceEncoder,
    detector: FaceDetector,
    limit: Option<ScanLimit>,
}

impl FaceAuth {
    pub fn new(config: FaceAuthConfig) -> Result<Self> {
        config.validate()?;
        let encoder = FaceEncoder::new(&config.model_path())?;
        let detector = FaceDetector::new(&config.detector_model_path(), config.detector_threshold())?;
        Ok(Self { config, encoder, detector, limit: None })
    }

    /// For letting `user` in: scans count towards the limit on failed ones.
    ///
    /// Fails before loading the models if face unlock is paused, since KDE keeps
    /// asking for as long as its password box is showing.
    pub fn for_login(config: FaceAuthConfig, user: &str) -> Result<Self> {
        Self::with_limit(config, user, Path::new(limit::LIMIT_DIR))
    }

    fn with_limit(config: FaceAuthConfig, user: &str, dir: &Path) -> Result<Self> {
        let limit = ScanLimit::new(dir, user)?;
        limit.check(limit::now()?)?;
        Ok(Self { limit: Some(limit), ..Self::new(config)? })
    }

    pub fn config(&self) -> &FaceAuthConfig {
        &self.config
    }

    fn embed(&mut self, frame: &IrFrame) -> Result<Option<Vec<f32>>> {
        embed(&mut self.encoder, &mut self.detector, frame)
    }

    /// Keep capturing until a frame matches or the scan window closes.
    pub fn authenticate_scan(
        &mut self,
        user: &str,
        duration_ms: u64,
        interval_ms: u64,
    ) -> Result<bool> {
        let matched = self.authenticate_scan_until(user, duration_ms, interval_ms, &|| false)?;
        Ok(matched == Some(true))
    }

    /// Like [`FaceAuth::authenticate_scan`], but gives up with `Ok(None)` once
    /// `stop` returns true. The camera is closed when this returns.
    pub fn authenticate_scan_until(
        &mut self,
        user: &str,
        duration_ms: u64,
        interval_ms: u64,
        stop: &dyn Fn() -> bool,
    ) -> Result<Option<bool>> {
        let t0 = Instant::now();
        let store = EmbeddingStore::load(user, &self.config.embeddings_dir())?;
        tracing::debug!(elapsed = ?t0.elapsed(), "store loaded");

        // Checks the limit again: another scan may have failed in the meantime.
        let attempt = Attempt::start(self.limit.as_ref(), limit::now()?)?;
        let mut cam = self.config.open_camera()?;
        tracing::debug!(elapsed = ?t0.elapsed(), "camera open");

        let (timeout, threshold) = (self.config.capture_timeout_ms(), self.config.threshold());
        let (encoder, detector) = (&mut self.encoder, &mut self.detector);
        let mut capture = || cam.capture_illuminated_frame_until(timeout, stop);
        let mut judge = |frame: &IrFrame| match embed(encoder, detector, frame)? {
            Some(embedding) => verify_embedding(&embedding, &store, threshold).map(Some),
            None => Ok(None),
        };
        scan_pictures(attempt, duration_ms, interval_ms, stop, &mut capture, &mut judge)
    }

    fn capture_embeddings(
        &mut self,
        cam: &mut Camera,
        store: &mut EmbeddingStore,
        frames: usize,
        interval_ms: u64,
        progress: ProgressFn<'_>,
    ) -> Result<()> {
        let mut captured = 0usize;
        let mut attempts = 0usize;
        let max_attempts = frames.saturating_mul(3);
        let before = store.embeddings.len();
        let mut last_reject: Option<FrameQuality> = None;

        while captured < frames && attempts < max_attempts {
            attempts += 1;
            progress(EnrollProgress::Capturing { captured, wanted: frames, attempt: attempts });

            let frame = cam.capture_illuminated_frame(self.config.capture_timeout_ms())?;

            let quality = assess_frame(&frame);
            if quality != FrameQuality::Ok {
                last_reject = Some(quality);
                progress(EnrollProgress::NoContent);
                std::thread::sleep(Duration::from_millis(interval_ms));
                continue;
            }

            let Some(embedding) = self.embed(&frame)? else {
                progress(EnrollProgress::NoFace);
                std::thread::sleep(Duration::from_millis(interval_ms));
                continue;
            };
            store.add_embedding(embedding);
            captured += 1;
            progress(EnrollProgress::Captured { captured, wanted: frames });

            if captured < frames {
                std::thread::sleep(Duration::from_millis(interval_ms));
            }
        }

        // Check what *this* run produced. Testing the whole store would let an
        // append silently succeed having captured nothing.
        if store.embeddings.len() == before {
            match last_reject {
                Some(q) => anyhow::bail!(
                    "no usable frame in {} attempts: {}\n\
                     Run `cargo run --example frame-stats` to see what the sensor is \
                     delivering.",
                    attempts,
                    q
                ),
                None => anyhow::bail!(
                    "no face detected in any of {} attempts — check the camera is the IR \
                     sensor and that your face is lit and in frame",
                    attempts
                ),
            }
        }

        Ok(())
    }

    /// Replace the user's enrolled embeddings.
    pub fn enroll(
        &mut self,
        user: &str,
        frames: usize,
        interval_ms: u64,
        progress: ProgressFn<'_>,
    ) -> Result<usize> {
        let mut store = EmbeddingStore::default();
        let mut cam = self.config.open_camera()?;
        self.capture_embeddings(&mut cam, &mut store, frames, interval_ms, progress)?;

        let saved = store.embeddings.len();
        store.save(user, &self.config.embeddings_dir())?;
        Ok(saved)
    }

    /// Append to the user's enrolled embeddings, improving coverage across
    /// lighting and angles.
    pub fn enroll_append(
        &mut self,
        user: &str,
        frames: usize,
        interval_ms: u64,
        progress: ProgressFn<'_>,
    ) -> Result<(usize, usize)> {
        let mut store = match EmbeddingStore::load(user, &self.config.embeddings_dir()) {
            Ok(s) => s,
            // Only "nothing enrolled yet" starts from empty. Any other error
            // (corrupt or unreadable file) must not silently discard what is
            // already there — saving would overwrite it.
            Err(e) if matches!(e.downcast_ref::<FaceAuthError>(), Some(FaceAuthError::NoEmbeddings)) => {
                EmbeddingStore::default()
            }
            Err(e) => return Err(e.context("refusing to append: existing embeddings unreadable")),
        };

        let existing = store.embeddings.len();
        let mut cam = self.config.open_camera()?;
        self.capture_embeddings(&mut cam, &mut store, frames, interval_ms, progress)?;

        let total = store.embeddings.len();
        store.save(user, &self.config.embeddings_dir())?;
        Ok((total - existing, total))
    }
}

/// Sleeps for `duration`, or until shortly after `stop` returns true.
fn pause(duration: Duration, stop: &dyn Fn() -> bool) {
    const STEP: Duration = Duration::from_millis(100);
    let deadline = Instant::now() + duration;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || stop() {
            return;
        }
        std::thread::sleep(left.min(STEP));
    }
}

/// The verdict once the scan window closes without a match. A camera that
/// failed and never delivered a frame has not rejected anyone, so that is an
/// error rather than "no match".
fn close_window(frames_captured: usize, last_error: Option<anyhow::Error>) -> Result<bool> {
    match last_error {
        Some(e) if frames_captured == 0 => Err(e),
        _ => Ok(false),
    }
}

/// The embedding of the largest face in `frame`, or `None` without a face.
///
/// Enrolment and authentication both use this, so that they always compare the
/// same thing: the straightened face, and nothing of the room.
fn embed(
    encoder: &mut FaceEncoder,
    detector: &mut FaceDetector,
    frame: &IrFrame,
) -> Result<Option<Vec<f32>>> {
    let Some(face) = detector.find_face(frame)? else {
        return Ok(None);
    };
    let crop = align_face(frame, &face.landmarks)?;
    let input = crate::preprocess::preprocess_ir_frame(&crop)?;
    Ok(Some(encoder.encode(input.view())?))
}

/// Judge pictures from `capture` until one matches or the window closes.
///
/// `judge` says whether the face in a picture matches, or `None` without a face.
/// Every one of its answers is counted before it is acted on.
fn scan_pictures(
    mut attempt: Attempt<'_>,
    duration_ms: u64,
    interval_ms: u64,
    stop: &dyn Fn() -> bool,
    capture: &mut dyn FnMut() -> Result<IrFrame>,
    judge: &mut dyn FnMut(&IrFrame) -> Result<Option<bool>>,
) -> Result<Option<bool>> {
    let t0 = Instant::now();
    let deadline = Instant::now() + Duration::from_millis(duration_ms);
    let mut frame_num: usize = 0;
    let mut consecutive_errors = 0u32;
    let mut frames_captured: usize = 0;
    let mut last_error = None;
    let mut last_reject: Option<FrameQuality> = None;

    // Wait out the remainder of the interval without overrunning the window.
    let nap = |deadline: Instant| {
        let left = deadline.saturating_duration_since(Instant::now());
        pause(Duration::from_millis(interval_ms).min(left), stop);
    };

    loop {
        if stop() {
            return Ok(None);
        }
        if Instant::now() >= deadline {
            // If nothing ever reached the detector, say why: "no match" and
            // "the illuminator never fired" need very different fixes.
            match last_reject {
                Some(q) => tracing::debug!(
                    frames = frame_num,
                    "scan window elapsed; no frame passed quality checks — last: {q}"
                ),
                None => tracing::debug!(frames = frame_num, "scan window elapsed without a match"),
            }
            return close_window(frames_captured, last_error).map(Some);
        }

        frame_num += 1;
        let frame = match capture() {
            Ok(f) => {
                consecutive_errors = 0;
                frames_captured += 1;
                f
            }
            Err(e) => {
                // Not a camera error: `stop` ends the wait for a frame.
                if stop() {
                    return Ok(None);
                }
                consecutive_errors += 1;
                tracing::warn!(frame = frame_num, error = %e, "capture failed");
                if consecutive_errors >= 3 {
                    return Err(e);
                }
                last_error = Some(e);
                nap(deadline);
                continue;
            }
        };

        let quality = assess_frame(&frame);
        if quality != FrameQuality::Ok {
            tracing::trace!(frame = frame_num, %quality, "frame rejected");
            last_reject = Some(quality);
            nap(deadline);
            continue;
        }

        let Some(matched) = judge(&frame)? else {
            nap(deadline);
            continue;
        };
        match attempt.judged(matched, limit::now()?) {
            Ok(()) => {}
            Err(e) if matched => tracing::warn!("cannot clear the failed scans: {e:#}"),
            Err(e) => return Err(e.context("cannot count a failed scan")),
        }
        if matched {
            tracing::debug!(frame = frame_num, elapsed = ?t0.elapsed(), "match");
            return Ok(Some(true));
        }

        nap(deadline);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_are_sane() {
        let config = FaceAuthConfig::default();
        assert_eq!(config.threshold(), 0.6);
        assert!(config.validate().is_ok());
    }

    /// A picture that is good enough to look for a face in.
    fn picture() -> Result<IrFrame> {
        let data = (0..64 * 64).map(|i| (i % 64) as u16 * 1000).collect();
        Ok(IrFrame { data, width: 64, height: 64 })
    }

    #[test]
    fn scans_cancelled_after_a_wrong_face_still_count() {
        let dir = std::env::temp_dir().join(format!("authface-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let limit = ScanLimit::new(&dir, "anna").unwrap();
        for n in 1..=limit::MAX_FAILURES {
            let attempt = Attempt::start(Some(&limit), limit::now().unwrap()).unwrap();
            let seen = std::cell::Cell::new(false);
            let result = scan_pictures(attempt, 5000, 1, &|| seen.get(), &mut picture, &mut |_| {
                seen.set(true);
                Ok(Some(false))
            });
            assert_eq!(result.unwrap(), None, "scan {n}");
        }
        let error = Attempt::start(Some(&limit), limit::now().unwrap()).err().unwrap();
        assert!(matches!(error.downcast_ref(), Some(FaceAuthError::Paused { .. })), "{error}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn scans_without_a_face_do_not_count() {
        let dir = std::env::temp_dir().join(format!("authface-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let limit = ScanLimit::new(&dir, "anna").unwrap();
        let attempt = Attempt::start(Some(&limit), limit::now().unwrap()).unwrap();
        let result = scan_pictures(attempt, 20, 1, &|| false, &mut picture, &mut |_| Ok(None));
        assert_eq!(result.unwrap(), Some(false));
        assert_eq!(limit.failed(limit::now().unwrap()).unwrap(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failure_that_cannot_be_counted_ends_the_scan() {
        let dir = std::env::temp_dir().join(format!("authface-lost-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let limit = ScanLimit::new(&dir, "anna").unwrap();
        let attempt = Attempt::start(Some(&limit), limit::now().unwrap()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        // The next picture would match.
        let mut answers = [Ok(Some(false)), Ok(Some(true))].into_iter();
        let result =
            scan_pictures(attempt, 5000, 1, &|| false, &mut picture, &mut |_| answers.next().unwrap());
        assert!(result.is_err());
    }

    #[test]
    fn a_paused_account_is_refused_before_loading_models() {
        let dir = std::env::temp_dir().join(format!("authface-paused-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config = || FaceAuthConfig {
            model_path: Some("/nonexistent/encoder.onnx".to_string()),
            detector_model_path: Some("/nonexistent/detector.onnx".to_string()),
            ..FaceAuthConfig::default()
        };
        let error = || FaceAuth::with_limit(config(), "anna", &dir).err().unwrap();
        assert!(error().to_string().contains("not found"), "{}", error());

        let limit = limit::ScanLimit::new(&dir, "anna").unwrap();
        for _ in 0..limit::MAX_FAILURES {
            limit.failed(limit::now().unwrap()).unwrap();
        }
        assert!(matches!(error().downcast_ref(), Some(FaceAuthError::Paused { .. })), "{}", error());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `portrait.png` next to the models: any picture of one face, such as the
    /// public-domain astronaut of scikit-image. Shown 340 pixels high.
    fn portrait_in_a_room(dir: &str, room: impl Fn(u32, u32) -> u8) -> IrFrame {
        let portrait = image::open(format!("{dir}/portrait.png")).unwrap().to_luma8();
        let portrait = image::imageops::resize(
            &portrait,
            340,
            340,
            image::imageops::FilterType::Triangle,
        );
        let data = (0..640u32 * 360)
            .map(|i| {
                let (x, y) = (i % 640, i / 640);
                let grey = match (x.checked_sub(150), y.checked_sub(10)) {
                    (Some(u), Some(v)) if u < 340 && v < 340 => portrait.get_pixel(u, v).0[0],
                    _ => room(x, y),
                };
                grey as u16 * 257
            })
            .collect();
        IrFrame { data, width: 640, height: 360 }
    }

    #[test]
    #[ignore = "needs FACE_AUTH_TEST_MODELS"]
    fn the_room_does_not_change_the_match() {
        let dir = std::env::var("FACE_AUTH_TEST_MODELS").expect("FACE_AUTH_TEST_MODELS");
        let mut auth = FaceAuth {
            config: FaceAuthConfig::default(),
            encoder: FaceEncoder::new(&format!("{dir}/w600k_mbf.onnx")).unwrap(),
            detector: FaceDetector::new(&format!("{dir}/det_500m.onnx"), 0.5).unwrap(),
            limit: None,
        };
        let dark = portrait_in_a_room(&dir, |_, _| 10);
        let bright = portrait_in_a_room(&dir, |x, y| if (x / 40 + y / 40) % 2 == 0 { 230 } else { 90 });

        let face = auth.detector.find_face(&dark).unwrap().expect("a face");
        let [left, top, right, bottom] = face.bbox;
        assert!(left > 150.0 && top > 10.0 && right < 490.0 && bottom < 350.0, "{face:?}");

        let similarity =
            |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        let a = auth.embed(&dark).unwrap().unwrap();
        let b = auth.embed(&bright).unwrap().unwrap();
        assert!(similarity(&a, &b) > 0.95, "{}", similarity(&a, &b));

        // The same comparison notices the room when it is let in.
        let mut whole = |frame: &IrFrame| {
            let input = crate::preprocess::preprocess_ir_frame(frame).unwrap();
            auth.encoder.encode(input.view()).unwrap()
        };
        let (a, b) = (whole(&dark), whole(&bright));
        assert!(similarity(&a, &b) < 0.9, "{}", similarity(&a, &b));
    }

    #[test]
    fn window_with_only_failed_captures_returns_the_error() {
        let result = close_window(0, Some(anyhow::anyhow!("Capture timed out after 5000ms")));
        assert_eq!(result.unwrap_err().to_string(), "Capture timed out after 5000ms");
    }

    #[test]
    fn window_with_frames_and_a_later_error_is_no_match() {
        let result = close_window(4, Some(anyhow::anyhow!("short frame")));
        assert!(!result.unwrap());
    }

    #[test]
    fn window_with_frames_and_no_error_is_no_match() {
        assert!(!close_window(4, None).unwrap());
    }

    #[test]
    fn window_with_no_capture_attempt_is_no_match() {
        assert!(!close_window(0, None).unwrap());
    }

    #[test]
    fn pause_lasts_unless_stopped() {
        let started = Instant::now();
        pause(Duration::from_millis(150), &|| false);
        assert!(started.elapsed() >= Duration::from_millis(150));

        let started = Instant::now();
        let stop = || started.elapsed() >= Duration::from_millis(50);
        pause(Duration::from_secs(5), &stop);
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
