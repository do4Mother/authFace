pub mod align;
pub mod capture;
pub mod config;
pub mod detector;
pub mod error;
pub mod guided;
pub mod handover;
mod illuminator;
pub mod inference;
pub mod limit;
pub mod liveness;
pub mod preprocess;
pub mod storage;
pub mod trust;
pub mod user;
pub mod verify;

use crate::align::{align_face, Landmarks};
use crate::capture::IrFrame;
pub use crate::capture::Camera;
pub use crate::config::FaceAuthConfig;
use crate::config::Liveness;
use crate::detector::{assess_frame, FaceDetector, FrameQuality};
use crate::error::FaceAuthError;
use crate::guided::{only_face, Seen};
use crate::handover::Handover;
use crate::inference::FaceEncoder;
use crate::limit::{Attempt, ScanLimit};
use crate::liveness::{Movement, MAX_GAP};
use crate::storage::EmbeddingStore;
use crate::verify::verify_embedding;
use anyhow::Result;
use std::cell::{Cell, RefCell};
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

/// How a scan ended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Outcome {
    Match,
    NoMatch,
    /// The face matched, but the head did not turn enough. Only with
    /// `liveness = "on"`.
    NotTurned { moved: f32 },
    /// `stop` ended it.
    Stopped,
}

/// What a picture of a face shows.
#[derive(Debug, Clone, Copy)]
enum Judged {
    Stranger,
    /// Matches, but could still be a photo. The nose has `moved` this far.
    Unproven { moved: f32 },
    /// Let them in.
    Proven,
}

/// How long a scan may last. The two differ only with `liveness = "on"`.
#[derive(Debug, Clone, Copy)]
struct Window {
    usual: Duration,
    /// As long as a matching face is in view that has not turned enough yet.
    longest: Duration,
}

impl Window {
    fn new(duration_ms: u64, liveness: Liveness) -> Self {
        let usual = Duration::from_millis(duration_ms);
        let longest = if liveness == Liveness::On { usual.max(TURN_LIMIT) } else { usual };
        Self { usual, longest }
    }
}

/// From the start of the scan, for turning the head. The lock screen service has 15
/// seconds in all, of which it may spend 6 waiting for the scan before this one.
const TURN_LIMIT: Duration = Duration::from_secs(8);

/// How long the extra time goes on without a matching face. Turning is when one is
/// most likely to be missed for a picture or two.
const LOST_FACE_PATIENCE: Duration = MAX_GAP;

/// With `liveness = "on"`, whatever the setting says. Pictures further apart than
/// [`MAX_GAP`] would never show a movement, and taking one needs time as well.
const MAX_TURN_INTERVAL_MS: u64 = 200;

/// After a match, with `liveness = "log"`.
const MEASURE_AFTER_MATCH: Duration = Duration::from_secs(5);
/// From the start of the scan.
const MEASURE_LIMIT: Duration = TURN_LIMIT;

/// What the check for a solid face saw during an unlock. Times are from the start
/// of the scan.
#[derive(Debug, Clone, PartialEq)]
pub struct Measurement {
    pub matched_after: Duration,
    /// `None` if the check would not have passed.
    pub passed_after: Option<Duration>,
    pub moved: f32,
    /// Of the nose, between two pictures.
    pub largest_step: f32,
    /// Those with a matching face.
    pub pictures: u32,
    pub restarts: u32,
    pub watched: Duration,
    pub ended: Ended,
}

/// Why a measurement ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Passed,
    TimeUp,
    /// Before its time, so not passing means nothing.
    CutShort(String),
}

/// What to do after a match with `liveness = "log"`.
struct Measure<'a> {
    on_match: &'a mut dyn FnMut(),
    stop: &'a dyn Fn() -> bool,
}

/// How long a scan asks a measurement for the camera.
const HANDOVER_PATIENCE: Duration = Duration::from_millis(1500);
const HANDOVER_RETRY: Duration = Duration::from_millis(50);

pub struct FaceAuth {
    config: FaceAuthConfig,
    encoder: FaceEncoder,
    detector: FaceDetector,
    limit: Option<ScanLimit>,
    /// Only with a limit and `liveness = "log"`.
    handover: Option<Handover>,
}

impl FaceAuth {
    pub fn new(config: FaceAuthConfig) -> Result<Self> {
        config.validate()?;
        let encoder = FaceEncoder::new(&config.model_path())?;
        let detector = FaceDetector::new(&config.detector_model_path(), config.detector_threshold())?;
        Ok(Self { config, encoder, detector, limit: None, handover: None })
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
        limit.check(limit::now)?;
        let handover = (config.liveness() == Liveness::Log).then(|| Handover::new(dir));
        Ok(Self { limit: Some(limit), handover, ..Self::new(config)? })
    }

    /// Fails as a scan would if `user` has no usable saved face, but without the camera.
    pub fn check_registered(&self, user: &str) -> Result<()> {
        EmbeddingStore::load(user, &self.config.embeddings_dir()).map(drop)
    }

    /// For registering and testing a face from the settings. Failed scans are not
    /// counted, and the camera is taken from a measurement that is still running.
    pub fn for_setup(config: FaceAuthConfig) -> Result<Self> {
        let handover = Handover::new(Path::new(limit::LIMIT_DIR));
        Ok(Self { handover: Some(handover), ..Self::new(config)? })
    }

    /// Registers `user` with [`guided::Guide`]. With `add`, keeps what is saved.
    ///
    /// Saves once, at the end. Until then, and if anything fails, the registered face
    /// stays as it is.
    pub fn register(
        &mut self,
        user: &str,
        add: bool,
        screen: &mut dyn guided::Screen,
    ) -> Result<guided::Next> {
        let mut cam = open_when_free(self.handover.as_ref(), &mut || self.config.open_camera())?;
        // Read while the camera is ours, so nobody else is registering meanwhile.
        let dir = self.config.embeddings_dir();
        let saved = if add { Some(EmbeddingStore::load(user, &dir)?.embeddings) } else { None };
        let guide = match guided::Guide::new(saved, self.config.threshold()) {
            Ok(guide) => guide,
            Err(failure) => return Ok(guided::Next::Failed(failure)),
        };

        // Goes on while the computer sleeps.
        let start = limit::now()?;
        let elapsed = || limit::now().map_or(guided::TIME_LIMIT, |now| Duration::from_secs(now - start));
        let timeout = self.config.capture_timeout_ms();
        let (encoder, detector) = (&mut self.encoder, &self.detector);
        let mut capture = |stop: &dyn Fn() -> bool| cam.capture_illuminated_frame_until(timeout, stop);
        let mut look = |frame: &IrFrame| {
            if assess_frame(frame) != FrameQuality::Ok {
                return Ok(Seen::Unclear);
            }
            let face = match only_face(detector.find_faces(frame)?, frame.width, frame.height) {
                Ok(face) => face,
                Err(seen) => return Ok(seen),
            };
            let embedding = encode_face(encoder, frame, &face.landmarks)?;
            Ok(Seen::Face { embedding, landmarks: face.landmarks })
        };
        let next = guided::run(guide, screen, &mut capture, &mut look, &elapsed)?;
        if let guided::Next::Finished(embeddings) = &next {
            EmbeddingStore { embeddings: embeddings.clone() }.save(user, &dir)?;
        }
        Ok(next)
    }

    pub fn config(&self) -> &FaceAuthConfig {
        &self.config
    }

    fn embed(&mut self, frame: &IrFrame) -> Result<Option<Vec<f32>>> {
        let found = embed(&mut self.encoder, &mut self.detector, frame)?;
        Ok(found.map(|(embedding, _)| embedding))
    }

    /// Keep capturing until a frame matches or the scan window closes. With
    /// `liveness = "on"` the head has to turn as well.
    pub fn authenticate_scan(
        &mut self,
        user: &str,
        duration_ms: u64,
        interval_ms: u64,
    ) -> Result<Outcome> {
        self.authenticate_scan_until(user, duration_ms, interval_ms, &|| false)
    }

    /// Like [`FaceAuth::authenticate_scan`], but gives up once `stop` returns true. The camera is closed when this returns.
    pub fn authenticate_scan_until(
        &mut self,
        user: &str,
        duration_ms: u64,
        interval_ms: u64,
        stop: &dyn Fn() -> bool,
    ) -> Result<Outcome> {
        self.scan(user, duration_ms, interval_ms, stop, None)
            .map(|(outcome, _)| outcome)
    }

    /// Like [`FaceAuth::authenticate_scan_until`], but with `liveness = "log"` it
    /// goes on after a match, to measure how the head moves.
    ///
    /// `on_match` is called first and has to let the user in, because this returns
    /// seconds later. From then on only `stop_measuring` can end it early. Otherwise
    /// `on_match` is not called.
    pub fn authenticate_scan_measured(
        &mut self,
        user: &str,
        duration_ms: u64,
        interval_ms: u64,
        stop: &dyn Fn() -> bool,
        on_match: &mut dyn FnMut(),
        stop_measuring: &dyn Fn() -> bool,
    ) -> Result<(Outcome, Option<Measurement>)> {
        let measure = Measure { on_match, stop: stop_measuring };
        self.scan(user, duration_ms, interval_ms, stop, Some(measure))
    }

    fn scan(
        &mut self,
        user: &str,
        duration_ms: u64,
        interval_ms: u64,
        stop: &dyn Fn() -> bool,
        measure: Option<Measure<'_>>,
    ) -> Result<(Outcome, Option<Measurement>)> {
        let t0 = Instant::now();
        let store = EmbeddingStore::load(user, &self.config.embeddings_dir())?;
        tracing::debug!(elapsed = ?t0.elapsed(), "store loaded");

        // Checks the limit again: another scan may have failed in the meantime.
        let attempt = Attempt::start(self.limit.as_ref(), limit::now)?;
        let handover = self.handover.as_ref();
        let mut cam = open_when_free(handover, &mut || self.config.open_camera())?;
        tracing::debug!(elapsed = ?t0.elapsed(), "camera open");

        let (timeout, threshold) = (self.config.capture_timeout_ms(), self.config.threshold());
        let (encoder, detector) = (&mut self.encoder, &mut self.detector);
        let wanted = || handover.is_some_and(Handover::asked);
        let mut capture = |stop: &dyn Fn() -> bool| cam.capture_illuminated_frame_until(timeout, stop);
        let mut look = |frame: &IrFrame| {
            let Some((embedding, landmarks)) = embed(encoder, detector, frame)? else {
                return Ok(None);
            };
            Ok(Some((verify_embedding(&embedding, &store, threshold)?, landmarks)))
        };
        let Some(measure) = measure else {
            return scan_by_config(
                &self.config, attempt, duration_ms, interval_ms, stop, None, &mut capture, &mut look,
            );
        };
        let mut on_match = || {
            if let Some(handover) = handover {
                handover.clear();
            }
            (measure.on_match)();
        };
        let measure = Measure { on_match: &mut on_match, stop: &|| (measure.stop)() || wanted() };
        scan_by_config(
            &self.config, attempt, duration_ms, interval_ms, stop, Some(measure), &mut capture, &mut look,
        )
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
fn close_window(frames_captured: usize, last_error: Option<anyhow::Error>) -> Result<Outcome> {
    match last_error {
        Some(e) if frames_captured == 0 => Err(e),
        _ => Ok(Outcome::NoMatch),
    }
}

/// The embedding of the largest face in `frame` and where its landmarks are, or
/// `None` without a face.
///
/// Enrolment and authentication both use this, so that they always compare the
/// same thing: the straightened face, and nothing of the room.
fn embed(
    encoder: &mut FaceEncoder,
    detector: &mut FaceDetector,
    frame: &IrFrame,
) -> Result<Option<(Vec<f32>, Landmarks)>> {
    let Some(face) = detector.find_face(frame)? else {
        return Ok(None);
    };
    Ok(Some((encode_face(encoder, frame, &face.landmarks)?, face.landmarks)))
}

fn encode_face(encoder: &mut FaceEncoder, frame: &IrFrame, landmarks: &Landmarks) -> Result<Vec<f32>> {
    let crop = align_face(frame, landmarks)?;
    let input = crate::preprocess::preprocess_ir_frame(&crop)?;
    encoder.encode(input.view())
}

fn measure_until(start: Instant, matched_at: Instant) -> Instant {
    (matched_at + MEASURE_AFTER_MATCH).min(start + MEASURE_LIMIT)
}

/// Open the camera, asking a measurement that may still be using it to stop.
fn open_when_free<C>(
    handover: Option<&Handover>,
    open: &mut dyn FnMut() -> Result<C>,
) -> Result<C> {
    let busy = |result: &Result<C>| {
        let error = result.as_ref().err();
        matches!(error.and_then(|e| e.downcast_ref()), Some(FaceAuthError::CameraBusy))
    };
    let mut result = open();
    let Some(handover) = handover else {
        return result;
    };
    let deadline = Instant::now() + HANDOVER_PATIENCE;
    while busy(&result) && Instant::now() < deadline {
        handover.ask();
        std::thread::sleep(HANDOVER_RETRY);
        result = open();
    }
    handover.clear();
    result
}

/// A picture, or an error once the given check says to stop.
type Capture<'a> = &'a mut dyn FnMut(&dyn Fn() -> bool) -> Result<IrFrame>;
/// Whether the face in a picture matches and where it is, or `None` without one.
type Look<'a> = &'a mut dyn FnMut(&IrFrame) -> Result<Option<(bool, Landmarks)>>;

/// Scan as `config` asks for. Every scan goes through here, so that no caller can
/// leave out the check. Without `measure`, `"log"` is the same as `"off"`.
#[allow(clippy::too_many_arguments)]
fn scan_by_config(
    config: &FaceAuthConfig,
    attempt: Attempt<'_>,
    duration_ms: u64,
    interval_ms: u64,
    stop: &dyn Fn() -> bool,
    measure: Option<Measure<'_>>,
    capture: Capture<'_>,
    look: Look<'_>,
) -> Result<(Outcome, Option<Measurement>)> {
    let liveness = match (config.liveness(), &measure) {
        (Liveness::Log, None) => Liveness::Off,
        (liveness, _) => liveness,
    };
    let window = Window::new(duration_ms, liveness);
    let scan = |measure: Measure<'_>| {
        scan_and_measure(attempt, window, interval_ms, stop, liveness, measure, capture, look)
    };
    match measure {
        Some(measure) => scan(measure),
        None => scan(Measure { on_match: &mut || {}, stop: &|| false }),
    }
}

/// Decide as [`scan_pictures`] does. Then, with [`Liveness::Log`] and after a
/// match, let the user in and only after that go on measuring.
#[allow(clippy::too_many_arguments)]
fn scan_and_measure(
    attempt: Attempt<'_>,
    window: Window,
    interval_ms: u64,
    stop: &dyn Fn() -> bool,
    liveness: Liveness,
    measure: Measure<'_>,
    capture: Capture<'_>,
    look: Look<'_>,
) -> Result<(Outcome, Option<Measurement>)> {
    let start = Instant::now();
    let movement = RefCell::new(Movement::default());
    let pictures = Cell::new(0);
    let mut judge = |frame: &IrFrame| {
        let found = look(frame)?;
        let mut movement = movement.borrow_mut();
        let Some((matched, landmarks)) = found else {
            movement.interrupted();
            return Ok(None);
        };
        if !matched {
            movement.interrupted();
            return Ok(Some(Judged::Stranger));
        }
        movement.matched(&landmarks, start.elapsed());
        pictures.set(pictures.get() + 1);
        Ok(Some(if liveness != Liveness::On || movement.passed_after().is_some() {
            Judged::Proven
        } else {
            Judged::Unproven { moved: movement.moved() }
        }))
    };
    let interval_ms = match liveness {
        Liveness::On => interval_ms.min(MAX_TURN_INTERVAL_MS),
        Liveness::Off | Liveness::Log => interval_ms,
    };
    // A camera that goes silent must not hold up the end of a scan with the check on.
    let late = || liveness == Liveness::On && start.elapsed() >= window.longest;
    let next = &mut || capture(&|| stop() || late());
    let outcome = scan_pictures(attempt, window, interval_ms, stop, next, &mut judge)?;
    if outcome != Outcome::Match || liveness != Liveness::Log {
        return Ok((outcome, None));
    }

    (measure.on_match)();
    let matched_at = Instant::now();
    let passed = || movement.borrow().passed_after().is_some();
    // Not `stop`: whoever asked for the scan has the answer and leaves.
    let stop = || (measure.stop)() || passed();
    let mut ended = keep_measuring(measure_until(start, matched_at), &stop, capture, &mut judge);
    if passed() {
        ended = Ended::Passed;
    }
    let movement = movement.borrow();
    let measurement = Measurement {
        matched_after: matched_at - start,
        passed_after: movement.passed_after(),
        moved: movement.moved(),
        largest_step: movement.largest_step(),
        pictures: pictures.get(),
        restarts: movement.restarts(),
        watched: start.elapsed(),
        ended,
    };
    Ok((outcome, Some(measurement)))
}

/// Show `judge` more pictures after the decision. Its answers are dropped, because
/// nobody may be let in or refused by what happens here.
fn keep_measuring(
    until: Instant,
    stop: &dyn Fn() -> bool,
    capture: Capture<'_>,
    judge: &mut dyn FnMut(&IrFrame) -> Result<Option<Judged>>,
) -> Ended {
    let time_up = || Instant::now() >= until;
    let mut errors = 0;
    loop {
        if time_up() {
            return Ended::TimeUp;
        }
        if stop() {
            return Ended::CutShort("stopped".to_string());
        }
        let judged = capture(&|| time_up() || stop()).and_then(|frame| match assess_frame(&frame) {
            FrameQuality::Ok => judge(&frame),
            _ => Ok(None),
        });
        match judged {
            Ok(_) => errors = 0,
            Err(_) if time_up() || stop() => {}
            Err(e) => {
                errors += 1;
                if errors == 3 {
                    return Ended::CutShort(format!("{e:#}"));
                }
            }
        }
    }
}

/// Judge pictures from `capture` until one is proven or the window closes.
///
/// `judge` says what the face in a picture shows, or `None` without a face. Every
/// one of its answers is counted before it is acted on.
fn scan_pictures(
    mut attempt: Attempt<'_>,
    window: Window,
    interval_ms: u64,
    stop: &dyn Fn() -> bool,
    capture: &mut dyn FnMut() -> Result<IrFrame>,
    judge: &mut dyn FnMut(&IrFrame) -> Result<Option<Judged>>,
) -> Result<Outcome> {
    let t0 = Instant::now();
    let mut deadline = t0 + window.usual;
    // When a face first matched without being let in, and how far its nose has moved.
    let mut unproven: Option<(Instant, f32)> = None;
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
        // Before anything that ends the scan, or cancelling would avoid the count.
        if let Some((since, _)) = unproven {
            attempt
                .unproven(since.elapsed(), limit::now)
                .map_err(|e| e.context("cannot count a failed scan"))?;
        }
        if stop() {
            return Ok(Outcome::Stopped);
        }
        if Instant::now() >= deadline {
            if let Some((_, moved)) = unproven {
                tracing::debug!(frames = frame_num, moved, "the head did not turn enough");
                return Ok(Outcome::NotTurned { moved });
            }
            // If nothing ever reached the detector, say why: "no match" and
            // "the illuminator never fired" need very different fixes.
            match last_reject {
                Some(q) => tracing::debug!(
                    frames = frame_num,
                    "scan window elapsed; no frame passed quality checks — last: {q}"
                ),
                None => tracing::debug!(frames = frame_num, "scan window elapsed without a match"),
            }
            return close_window(frames_captured, last_error);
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
                    continue;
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

        let judged = judge(&frame)?;
        match judged {
            None => {}
            Some(Judged::Unproven { moved }) => {
                let until = Instant::now() + LOST_FACE_PATIENCE;
                deadline = until.clamp(t0 + window.usual, t0 + window.longest);
                let since = unproven.map_or_else(Instant::now, |(since, _)| since);
                unproven = Some((since, moved));
            }
            Some(Judged::Stranger) => attempt
                .judged(false, limit::now)
                .map_err(|e| e.context("cannot count a failed scan"))?,
            Some(Judged::Proven) => {
                if let Err(e) = attempt.judged(true, limit::now) {
                    tracing::warn!("cannot clear the failed scans: {e:#}");
                }
                tracing::debug!(frame = frame_num, elapsed = ?t0.elapsed(), "match");
                return Ok(Outcome::Match);
            }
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

    /// Without extra time for a face that has not turned yet.
    fn window(ms: u64) -> Window {
        Window::new(ms, Liveness::Off)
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
            let attempt = Attempt::start(Some(&limit), limit::now).unwrap();
            let seen = std::cell::Cell::new(false);
            let result = scan_pictures(attempt, window(5000), 1, &|| seen.get(), &mut picture, &mut |_| {
                seen.set(true);
                Ok(Some(Judged::Stranger))
            });
            assert_eq!(result.unwrap(), Outcome::Stopped, "scan {n}");
        }
        let error = Attempt::start(Some(&limit), limit::now).err().unwrap();
        assert!(matches!(error.downcast_ref(), Some(FaceAuthError::Paused { .. })), "{error}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn scans_without_a_face_do_not_count() {
        let dir = std::env::temp_dir().join(format!("authface-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let limit = ScanLimit::new(&dir, "anna").unwrap();
        let attempt = Attempt::start(Some(&limit), limit::now).unwrap();
        let result = scan_pictures(attempt, window(20), 1, &|| false, &mut picture, &mut |_| Ok(None));
        assert_eq!(result.unwrap(), Outcome::NoMatch);
        assert_eq!(limit.failed(limit::now).unwrap(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failure_that_cannot_be_counted_ends_the_scan() {
        let dir = std::env::temp_dir().join(format!("authface-lost-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let limit = ScanLimit::new(&dir, "anna").unwrap();
        let attempt = Attempt::start(Some(&limit), limit::now).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        // The next picture would match.
        let mut answers = [Ok(Some(Judged::Stranger)), Ok(Some(Judged::Proven))].into_iter();
        let result =
            scan_pictures(attempt, window(5000), 1, &|| false, &mut picture, &mut |_| answers.next().unwrap());
        assert!(result.is_err());
    }

    #[test]
    fn measuring_ends_when_it_should() {
        let soon = || Instant::now() + Duration::from_millis(50);
        let far = Instant::now() + Duration::from_secs(60);
        let seen = Cell::new(0);
        let count = &mut |_: &IrFrame| {
            seen.set(seen.get() + 1);
            Ok(None)
        };
        let good = &mut |_: &dyn Fn() -> bool| picture();
        assert_eq!(keep_measuring(soon(), &|| false, good, count), Ended::TimeUp);
        assert!(seen.get() > 0);
        seen.set(0);
        assert_eq!(keep_measuring(far, &|| seen.get() == 3, good, count), Ended::CutShort("stopped".into()));
        assert_eq!(seen.get(), 3);

        // Like a scan, it gets over two failures in a row, but not over three.
        let mut calls = 0;
        let mut shaky = |_: &dyn Fn() -> bool| {
            calls += 1;
            if calls % 3 == 0 { picture() } else { anyhow::bail!("unplugged") }
        };
        assert_eq!(keep_measuring(soon(), &|| false, &mut shaky, count), Ended::TimeUp);
        let dead = &mut |_: &dyn Fn() -> bool| anyhow::bail!("unplugged");
        assert_eq!(keep_measuring(far, &|| false, dead, count), Ended::CutShort("unplugged".into()));
        let broken = &mut |_: &IrFrame| anyhow::bail!("broken");
        assert_eq!(keep_measuring(far, &|| false, good, broken), Ended::CutShort("broken".into()));
    }

    /// A camera that sends nothing must not hold up the next scan.
    #[test]
    fn a_silent_camera_does_not_prolong_measuring() {
        let start = Instant::now();
        let silent = &mut |stop: &dyn Fn() -> bool| {
            while !stop() && start.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(5));
            }
            anyhow::bail!("stopped")
        };
        let ended =
            keep_measuring(start + Duration::from_millis(50), &|| false, silent, &mut |_| Ok(None));
        assert_eq!(ended, Ended::TimeUp);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    /// Runs a scan of what `head` says for each picture, counted from 1: whether the
    /// face matches and how far the nose has moved in pixels, or `None` without one.
    #[allow(clippy::too_many_arguments)]
    fn scan_pictures_of(
        liveness: Liveness,
        window: Window,
        limit: Option<&ScanLimit>,
        stop: &dyn Fn() -> bool,
        on_match: &mut dyn FnMut(),
        stop_measuring: &dyn Fn() -> bool,
        capture: Capture<'_>,
        head: &dyn Fn(u32) -> Option<(bool, f32)>,
    ) -> (Outcome, Option<Measurement>, u32) {
        let mut pictures = 0;
        let (outcome, measured) = scan_and_measure(
            Attempt::start(limit, limit::now).unwrap(),
            window,
            0,
            stop,
            liveness,
            Measure { on_match, stop: stop_measuring },
            capture,
            &mut |_| {
                pictures += 1;
                Ok(head(pictures).map(|(matched, moved)| {
                    let mut face = align::TEMPLATE;
                    face[2][0] += moved;
                    (matched, face)
                }))
            },
        )
        .unwrap();
        (outcome, measured, pictures)
    }

    /// Runs a scan of a head that turns, with a face that matches unless `stranger`
    /// says otherwise for that picture.
    fn scan_of_a_head(
        liveness: Liveness,
        stop: &dyn Fn() -> bool,
        on_match: &mut dyn FnMut(),
        stop_measuring: &dyn Fn() -> bool,
        stranger: &dyn Fn(u32) -> bool,
    ) -> (Outcome, Option<Measurement>, u32) {
        let head = |n| Some((!stranger(n), turning(n)));
        let capture = &mut |_: &dyn Fn() -> bool| picture();
        scan_pictures_of(liveness, window(200), None, stop, on_match, stop_measuring, capture, &head)
    }

    fn turning(picture: u32) -> f32 {
        picture as f32 * 0.5
    }

    fn still(_: u32) -> Option<(bool, f32)> {
        Some((true, 0.0))
    }

    /// A scan with the check on, that may last 200 ms, or 400 while a face matches.
    fn scan_with_check(
        limit: Option<&ScanLimit>,
        head: &dyn Fn(u32) -> Option<(bool, f32)>,
    ) -> (Outcome, u32) {
        let window =
            Window { usual: Duration::from_millis(200), longest: Duration::from_millis(400) };
        // Like a camera, or the measurement would get thousands of pictures.
        let capture = &mut |_: &dyn Fn() -> bool| {
            std::thread::sleep(Duration::from_millis(2));
            picture()
        };
        let told = &mut || panic!("nobody waits for a measurement");
        let (outcome, measured, pictures) =
            scan_pictures_of(Liveness::On, window, limit, &|| false, told, &|| false, capture, head);
        assert_eq!(measured, None);
        (outcome, pictures)
    }

    /// With one failed scan on record.
    fn one_failure(tag: &str) -> (std::path::PathBuf, ScanLimit) {
        let dir = std::env::temp_dir().join(format!("authface-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let limit = ScanLimit::new(&dir, "anna").unwrap();
        limit.failed(limit::now).unwrap();
        (dir, limit)
    }

    /// One picture, and then nothing until the capture is told to stop.
    fn one_picture_then_silence() -> impl FnMut(&dyn Fn() -> bool) -> Result<IrFrame> {
        let mut sent = false;
        move |stop| {
            if !std::mem::replace(&mut sent, true) {
                return picture();
            }
            let start = Instant::now();
            while !stop() && start.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(5));
            }
            anyhow::bail!("stopped")
        }
    }

    #[test]
    fn windows() {
        let times = |ms, liveness| {
            let w = Window::new(ms, liveness);
            (w.usual.as_millis(), w.longest.as_millis())
        };
        assert_eq!(times(5000, Liveness::On), (5000, 8000));
        assert_eq!(times(10_000, Liveness::On), (10_000, 10_000));
        assert_eq!(times(5000, Liveness::Off), (5000, 5000));
        assert_eq!(times(5000, Liveness::Log), (5000, 5000));
    }

    #[test]
    fn on_lets_in_a_turning_head() {
        let (outcome, pictures) = scan_with_check(None, &|n| Some((true, turning(n))));
        assert_eq!(outcome, Outcome::Match);
        assert!(pictures > 1, "{pictures}");
    }

    #[test]
    fn on_refuses_a_still_face() {
        let start = Instant::now();
        let (outcome, _) = scan_with_check(None, &still);
        assert!(matches!(outcome, Outcome::NotTurned { moved } if moved < 0.01), "{outcome:?}");
        let took = start.elapsed().as_millis();
        assert!((400..1000).contains(&took), "{took}");
    }

    #[test]
    fn on_refuses_a_stranger_who_turns() {
        let start = Instant::now();
        let (outcome, _) = scan_with_check(None, &|n| Some((false, turning(n))));
        assert_eq!(outcome, Outcome::NoMatch);
        assert!(start.elapsed() < Duration::from_millis(400));
    }

    #[test]
    fn on_does_not_mix_a_photo_with_another_head() {
        let (outcome, _) = scan_with_check(None, &|n| Some((n <= 5, if n <= 5 { 0.0 } else { turning(n) })));
        assert!(matches!(outcome, Outcome::NotTurned { .. }), "{outcome:?}");
    }

    #[test]
    fn on_survives_a_lost_face() {
        let (outcome, _) = scan_with_check(None, &|n| (n != 3).then(|| (true, turning(n))));
        assert_eq!(outcome, Outcome::Match);
    }

    /// A scan with the check on, for up to 4 seconds while a face matches. `head` gets
    /// the milliseconds since the start.
    fn timed_scan_with_check(
        usual_ms: u64,
        interval_ms: u64,
        head: &dyn Fn(u32) -> Option<(bool, f32)>,
    ) -> (Outcome, Duration) {
        let start = Instant::now();
        let window =
            Window { usual: Duration::from_millis(usual_ms), longest: Duration::from_secs(4) };
        let (outcome, _) = scan_and_measure(
            Attempt::start(None, limit::now).unwrap(),
            window,
            interval_ms,
            &|| false,
            Liveness::On,
            Measure { on_match: &mut || {}, stop: &|| false },
            &mut |_| {
                std::thread::sleep(Duration::from_millis(20));
                picture()
            },
            &mut |_| {
                Ok(head(start.elapsed().as_millis() as u32).map(|(matched, moved)| {
                    let mut face = align::TEMPLATE;
                    face[2][0] += moved;
                    (matched, face)
                }))
            },
        )
        .unwrap();
        (outcome, start.elapsed())
    }

    #[test]
    fn on_ends_soon_after_the_face_is_gone() {
        let (outcome, took) = timed_scan_with_check(200, 0, &|ms| (ms < 300).then_some((true, 0.0)));
        assert!(matches!(outcome, Outcome::NotTurned { .. }), "{outcome:?}");
        assert!((600..2000).contains(&took.as_millis()), "{took:?}");
    }

    /// Turning is when the detector is most likely to miss a face, or the
    /// recogniser to doubt it.
    #[test]
    fn on_survives_a_lost_face_in_the_extra_time() {
        for lost in [None, Some((false, 0.0))] {
            let (outcome, took) = timed_scan_with_check(200, 0, &|ms| match ms {
                0..300 => Some((true, 0.0)),
                300..400 => lost,
                _ => Some((true, (ms - 400) as f32 * 0.02)),
            });
            assert_eq!(outcome, Outcome::Match, "{lost:?} {took:?}");
        }
    }

    /// Pictures too far apart would never make a run.
    #[test]
    fn a_long_interval_does_not_rule_out_turning() {
        let (outcome, _) = timed_scan_with_check(3500, 1000, &|ms| Some((true, ms as f32 * 0.008)));
        assert_eq!(outcome, Outcome::Match);
    }

    /// What `sudo` and login get, from the setting to the answer.
    #[test]
    fn the_setting_decides_without_measuring() {
        let scan = |liveness, turns: bool| {
            let start = Instant::now();
            let config = FaceAuthConfig { liveness: Some(liveness), ..FaceAuthConfig::default() };
            let mut pictures = 0;
            let (outcome, measured) = scan_by_config(
                &config,
                Attempt::start(None, limit::now).unwrap(),
                5000,
                0,
                &|| start.elapsed() > Duration::from_millis(500),
                None,
                &mut |_| {
                    std::thread::sleep(Duration::from_millis(5));
                    picture()
                },
                &mut |_| {
                    pictures += 1;
                    let mut face = align::TEMPLATE;
                    face[2][0] += if turns { turning(pictures) } else { 0.0 };
                    Ok(Some((true, face)))
                },
            )
            .unwrap();
            assert_eq!(measured, None);
            (outcome, pictures)
        };
        assert_eq!(scan(Liveness::On, false).0, Outcome::Stopped);
        let (outcome, pictures) = scan(Liveness::On, true);
        assert!(outcome == Outcome::Match && pictures > 1, "{outcome:?} {pictures}");
        for liveness in [Liveness::Off, Liveness::Log] {
            assert_eq!(scan(liveness, false), (Outcome::Match, 1), "{liveness:?}");
        }
    }

    #[test]
    fn on_ends_with_a_silent_camera() {
        let start = Instant::now();
        let window =
            Window { usual: Duration::from_millis(200), longest: Duration::from_millis(400) };
        let camera = &mut one_picture_then_silence();
        let (outcome, _, _) = scan_pictures_of(
            Liveness::On, window, None, &|| false, &mut || {}, &|| false, camera, &still,
        );
        assert!(matches!(outcome, Outcome::NotTurned { .. }), "{outcome:?}");
        assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    }

    #[test]
    fn a_photo_does_not_clear_the_count() {
        let (dir, limit) = one_failure("photo");
        scan_with_check(Some(&limit), &still);
        assert_eq!(limit.failed(limit::now).unwrap(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_turned_head_clears_the_count() {
        let (dir, limit) = one_failure("turned");
        scan_with_check(Some(&limit), &|n| Some((true, turning(n))));
        assert_eq!(limit.failed(limit::now).unwrap(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Even if nothing is seen any more when the scan is cancelled.
    #[test]
    fn a_photo_that_is_taken_away_counts() {
        let (dir, limit) = one_failure("away");
        let start = Instant::now();
        let stop = || start.elapsed() >= Duration::from_millis(3200);
        let window = Window::new(5000, Liveness::On);
        let camera = &mut one_picture_then_silence();
        let (outcome, _, _) = scan_pictures_of(
            Liveness::On, window, Some(&limit), &stop, &mut || {}, &|| false, camera, &still,
        );
        assert_eq!(outcome, Outcome::Stopped);
        assert_eq!(limit.failed(limit::now).unwrap(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn off_and_log_clear_at_the_first_match() {
        for liveness in [Liveness::Off, Liveness::Log] {
            let (dir, limit) = one_failure("first");
            let capture = &mut |_: &dyn Fn() -> bool| picture();
            let (outcome, _, pictures) = scan_pictures_of(
                liveness, window(200), Some(&limit), &|| false, &mut || {}, &|| true, capture, &still,
            );
            assert_eq!((outcome, pictures), (Outcome::Match, 1), "{liveness:?}");
            assert_eq!(limit.failed(limit::now).unwrap(), 1, "{liveness:?}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn off_ends_at_the_match() {
        let mut told = false;
        let (matched, measured, pictures) =
            scan_of_a_head(Liveness::Off, &|| false, &mut || told = true, &|| false, &|_| false);
        assert_eq!((matched, measured, pictures, told), (Outcome::Match, None, 1, false));
    }

    #[test]
    fn log_tells_at_the_match_and_then_measures() {
        // Whoever asked has left as soon as the answer was there.
        let told = Cell::new(0);
        let (matched, measured, pictures) = scan_of_a_head(
            Liveness::Log,
            &|| told.get() > 0,
            &mut || told.set(told.get() + 1),
            &|| false,
            &|n| n < 3,
        );
        assert_eq!((matched, told.get()), (Outcome::Match, 1));
        let measured = measured.unwrap();
        assert!(measured.passed_after.is_some(), "{measured:?}");
        assert_eq!(measured.ended, Ended::Passed);
        assert!(measured.watched >= measured.matched_after);
        assert_eq!(measured.pictures, pictures - 2);
    }

    #[test]
    fn a_stranger_restarts_the_measurement() {
        let left = Cell::new(400);
        let stop = || {
            left.set(left.get() - 1);
            left.get() == 0
        };
        let (_, measured, _) =
            scan_of_a_head(Liveness::Log, &|| false, &mut || {}, &stop, &|n| n % 6 == 0);
        let measured = measured.unwrap();
        assert_eq!(measured.passed_after, None, "{measured:?}");
        assert!(measured.restarts > 5, "{measured:?}");
    }

    #[test]
    fn a_scan_without_a_match_gets_no_more_time() {
        let start = Instant::now();
        let mut told = false;
        let (matched, measured, _) =
            scan_of_a_head(Liveness::Log, &|| false, &mut || told = true, &|| false, &|_| true);
        assert_eq!((matched, measured, told), (Outcome::NoMatch, None, false));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_scan_gets_the_camera_from_a_measurement() {
        let dir = std::env::temp_dir().join(format!("authface-handover-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let handover = Handover::new(&dir);
        fn busy<C>() -> Result<C> {
            Err(FaceAuthError::CameraBusy.into())
        }
        // As the measurement would do, but only on the third look.
        let tries = Cell::new(0);
        let camera = open_when_free(Some(&handover), &mut || {
            tries.set(tries.get() + 1);
            if tries.get() < 3 { busy() } else { assert!(handover.asked()); Ok(7) }
        });
        assert_eq!(camera.unwrap(), 7);
        assert!(!handover.asked());

        // Another program does not give it up, and that has to be said soon.
        let start = Instant::now();
        assert!(open_when_free(Some(&handover), &mut busy::<()>).is_err());
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(!handover.asked());

        // Other errors, and scans without measurements, are not held up.
        for (handover, error) in [(Some(&handover), "gone"), (None, "busy")] {
            let mut tries = 0;
            let result: Result<()> = open_when_free(handover, &mut || {
                tries += 1;
                if error == "busy" { busy() } else { anyhow::bail!("gone") }
            });
            assert!(result.is_err());
            assert_eq!(tries, 1, "{error}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn measuring_is_limited_in_time() {
        let start = Instant::now();
        let end = |matched_ms| measure_until(start, start + Duration::from_millis(matched_ms));
        assert_eq!(end(600), start + Duration::from_millis(5600));
        assert_eq!(end(4900), start + Duration::from_millis(8000));
        assert!(end(9000) <= start + Duration::from_millis(9000));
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
            limit.failed(limit::now).unwrap();
        }
        assert!(matches!(error().downcast_ref(), Some(FaceAuthError::Paused { .. })), "{}", error());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[ignore = "needs a built-in infrared camera"]
    fn a_real_camera_is_handed_over() {
        let dir = std::env::temp_dir().join(format!("authface-camera-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let handover = Handover::new(&dir);
        let config = FaceAuthConfig::default();
        let mut cam = config.open_camera().unwrap();
        cam.capture_illuminated_frame(3000).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut capture = |stop: &dyn Fn() -> bool| cam.capture_illuminated_frame_until(3000, stop);
                let until = Instant::now() + Duration::from_secs(5);
                keep_measuring(until, &|| handover.asked(), &mut capture, &mut |_| Ok(None));
                drop(cam);
            });
            let start = Instant::now();
            let mut second = open_when_free(Some(&handover), &mut || config.open_camera()).unwrap();
            println!("handed over after {:?}", start.elapsed());
            assert!(start.elapsed() < Duration::from_secs(1));
            second.capture_illuminated_frame(3000).unwrap();
        });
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
            handover: None,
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
        assert_eq!(result.unwrap(), Outcome::NoMatch);
    }

    #[test]
    fn window_with_frames_and_no_error_is_no_match() {
        assert_eq!(close_window(4, None).unwrap(), Outcome::NoMatch);
    }

    #[test]
    fn window_with_no_capture_attempt_is_no_match() {
        assert_eq!(close_window(0, None).unwrap(), Outcome::NoMatch);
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
