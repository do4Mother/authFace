use nix::fcntl::{open, OFlag};
use nix::sys::stat::Mode;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use libc::{c_void, mmap, munmap, pollfd, PROT_READ, MAP_SHARED, MAP_FAILED, POLLIN};
use anyhow::Result;
use crate::error::FaceAuthError;
use crate::illuminator::{sysfs_interface, Illuminator};
use crate::trust;
use std::time::{Duration, Instant};

// Correct ioctl numbers from kernel headers (x86_64)
// NOTE: This module is x86_64-only. ioctl numbers and struct layouts are ABI-dependent.
// For ARM/aarch64 support, replace with the `v4l` or `v4l2-sys` crates.
const VIDIOC_G_FMT: u64 = 0xc0d05604;
const VIDIOC_REQBUFS: u64 = 0xc0145608;
const VIDIOC_QUERYBUF: u64 = 0xc0585609;
const VIDIOC_QBUF: u64 = 0xc058560f;
const VIDIOC_DQBUF: u64 = 0xc0585611;
const VIDIOC_STREAMON: u64 = 0x40045612;
const VIDIOC_STREAMOFF: u64 = 0x40045613;

const V4L2_BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
const V4L2_MEMORY_MMAP: u32 = 1;

/// v4l2_fourcc('G','R','E','Y') — 8-bit greyscale, what Windows Hello IR
/// sensors expose. The capture path widens each byte to u16 directly, so any
/// other format (YUYV, MJPEG) would be fed to the model as noise.
const V4L2_PIX_FMT_GREY: u32 = 0x5945_5247;

/// Refuse implausible geometry from `G_FMT` before it sizes an allocation.
const MAX_DIMENSION: u32 = 8192;

/// Buffers to request from the driver.
///
/// One is not enough. Between `DQBUF` and the following `QBUF` the driver has
/// nowhere to put an incoming frame, so it drops it — which means two
/// successive captures are not necessarily adjacent frames. On a sensor that
/// strobes its illuminator on alternate frames, that makes the phase of what
/// you get unpredictable, and "take the brighter of two" can hand back two
/// unlit frames in a row. A small ring keeps a buffer queued at all times.
const BUFFER_COUNT: u32 = 4;

/// How long a wait for a frame can go without checking whether to stop.
const STOP_CHECK_INTERVAL: Duration = Duration::from_millis(100);

// Kernel struct v4l2_format: type(4) + padding(4) + union raw_data[200] = 208 bytes
#[repr(C)]
struct v4l2_format {
    type_: u32,
    _pad: [u8; 4],
    raw: [u8; 200],
}

fn make_v4l2_format(type_: u32, width: u32, height: u32, pixelformat: u32) -> v4l2_format {
    let mut fmt = v4l2_format {
        type_,
        _pad: [0; 4],
        raw: [0; 200],
    };
    let pix: &mut v4l2_pix_format = unsafe { &mut *(fmt.raw.as_mut_ptr() as *mut v4l2_pix_format) };
    pix.width = width;
    pix.height = height;
    pix.pixelformat = pixelformat;
    fmt
}

#[repr(C)]
struct v4l2_pix_format {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    priv_: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

#[repr(C)]
struct v4l2_requestbuffers {
    count: u32,
    type_: u32,
    memory: u32,
    reserved: [u32; 2],
}

// Kernel struct v4l2_buffer: 88 bytes
#[repr(C)]
struct v4l2_buffer {
    index: u32,
    type_: u32,
    bytesused: u32,
    flags: u32,
    field: u32,
    timestamp: [i64; 2],      // struct timeval
    timecode: [u32; 4],       // struct v4l2_timecode: type, flags, frames, seconds, minutes, hours, userbits[4] → packed as 4 u32
    sequence: u32,
    memory: u32,
    m: u64,                   // union { offset, userptr, planes, fd }
    length: u32,
    reserved2: u32,
    reserved: u32,
}

pub struct IrFrame {
    pub data: Vec<u16>,
    pub width: u32,
    pub height: u32,
}

impl IrFrame {
    /// Mean sample value, 0.0–65535.0. Accumulated in f64 because a 640x400
    /// frame sums a quarter of a million terms.
    pub fn mean_intensity(&self) -> f64 {
        if self.data.is_empty() {
            return 0.0;
        }
        self.data.iter().map(|&v| v as f64).sum::<f64>() / self.data.len() as f64
    }
}

/// One mmap'd capture buffer.
struct MappedBuffer {
    ptr: *mut c_void,
    length: usize,
}

pub struct Camera {
    fd: OwnedFd,
    buffers: Vec<MappedBuffer>,
    width: u32,
    height: u32,
    stream_on: bool,
    /// Held while streaming. Dropping it switches the light setting back.
    illuminator: Option<Illuminator>,
}

unsafe impl Send for Camera {}

impl Camera {
    pub fn open(device_path: &str) -> Result<Self> {
        let fd = open(device_path, OFlag::O_RDWR, Mode::empty())
            .map_err(|e| anyhow::anyhow!("Failed to open {}: {}", device_path, e))?;
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };

        // Query current format instead of setting it.
        // VIDIOC_S_FMT triggers sensor init on IR cameras (~2s delay).
        // The camera is already configured correctly, so G_FMT is instant.
        let mut fmt = make_v4l2_format(V4L2_BUF_TYPE_VIDEO_CAPTURE, 0, 0, 0);
        ioctl(fd.as_raw_fd(), VIDIOC_G_FMT, &mut fmt as *mut _ as *mut c_void)?;
        let pix: &v4l2_pix_format = unsafe { &*(fmt.raw.as_ptr() as *const v4l2_pix_format) };
        let width = pix.width;
        let height = pix.height;
        let pixelformat = pix.pixelformat;

        // Validate what the driver reports rather than assuming it. Pointed at
        // an ordinary RGB webcam this would otherwise silently reinterpret
        // YUYV or MJPEG bytes as greyscale and compare the noise against a
        // real template.
        if pixelformat != V4L2_PIX_FMT_GREY {
            let fourcc: String = pixelformat
                .to_le_bytes()
                .iter()
                .map(|&b| if b.is_ascii_graphic() { b as char } else { '?' })
                .collect();
            return Err(anyhow::anyhow!(
                "{} reports pixel format '{}' ({:#010x}); this tool requires raw 8-bit GREY \
                 from an IR sensor",
                device_path,
                fourcc,
                pixelformat
            ));
        }
        if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
            return Err(anyhow::anyhow!(
                "{} reports implausible frame geometry {}x{}",
                device_path,
                width,
                height
            ));
        }

        let mut reqbuf = v4l2_requestbuffers {
            count: BUFFER_COUNT,
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            memory: V4L2_MEMORY_MMAP,
            reserved: [0, 0],
        };
        ioctl(fd.as_raw_fd(), VIDIOC_REQBUFS, &mut reqbuf as *mut _ as *mut c_void)?;
        if reqbuf.count == 0 {
            return Err(anyhow::anyhow!("{} allocated no capture buffers", device_path));
        }

        // The driver may grant fewer buffers than requested; honour what it says.
        let mut buffers: Vec<MappedBuffer> = Vec::with_capacity(reqbuf.count as usize);
        for index in 0..reqbuf.count {
            let mut buf = v4l2_buffer {
                index,
                type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
                memory: V4L2_MEMORY_MMAP,
                ..unsafe { std::mem::zeroed() }
            };
            ioctl(fd.as_raw_fd(), VIDIOC_QUERYBUF, &mut buf as *mut _ as *mut c_void)?;

            let length = buf.length as usize;
            let offset = buf.m as libc::off_t;
            let ptr = unsafe {
                mmap(
                    std::ptr::null_mut(),
                    length,
                    PROT_READ,
                    MAP_SHARED,
                    fd.as_raw_fd(),
                    offset,
                )
            };
            if ptr == MAP_FAILED {
                // Unmap whatever succeeded before giving up.
                for b in &buffers {
                    unsafe { munmap(b.ptr, b.length) };
                }
                return Err(anyhow::anyhow!("mmap failed for buffer {index}"));
            }
            buffers.push(MappedBuffer { ptr, length });
        }

        Ok(Self { fd, buffers, width, height, stream_on: false, illuminator: None })
    }

    /// Whether this camera is part of the computer. Judged by the device that is
    /// open, since its path may lead to another one by now.
    pub fn is_built_in(&self) -> bool {
        sysfs_interface(self.fd.as_raw_fd()).is_some_and(|device| trust::is_built_in(&device))
    }

    pub fn capture_frame(&mut self, timeout_ms: i32) -> Result<IrFrame> {
        self.capture_frame_until(timeout_ms, &|| false)
    }

    fn capture_frame_until(&mut self, timeout_ms: i32, stop: &dyn Fn() -> bool) -> Result<IrFrame> {
        if !self.stream_on {
            if self.illuminator.is_none() {
                self.illuminator = Illuminator::enable(self.fd.as_raw_fd());
            }
            // Queue every buffer before streaming, so the driver always has
            // somewhere to write and never has to drop a frame.
            for index in 0..self.buffers.len() as u32 {
                let buf = v4l2_buffer {
                    index,
                    type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
                    memory: V4L2_MEMORY_MMAP,
                    ..unsafe { std::mem::zeroed() }
                };
                ioctl(self.fd.as_raw_fd(), VIDIOC_QBUF, &buf as *const _ as *mut c_void)?;
            }
            let stream_type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            ioctl(self.fd.as_raw_fd(), VIDIOC_STREAMON, &stream_type as *const _ as *mut c_void)?;
            self.stream_on = true;
        }

        wait_for_frame(self.fd.as_raw_fd(), timeout_ms, stop)?;

        let mut buf = v4l2_buffer {
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            memory: V4L2_MEMORY_MMAP,
            ..unsafe { std::mem::zeroed() }
        };
        if ioctl(self.fd.as_raw_fd(), VIDIOC_DQBUF, &mut buf as *mut _ as *mut c_void).is_err() {
            let err = std::io::Error::last_os_error();
            return Err(anyhow::anyhow!("Failed to capture frame: {}", err));
        }

        let index = buf.index as usize;
        let Some(mapped) = self.buffers.get(index) else {
            return Err(anyhow::anyhow!(
                "driver dequeued buffer index {index}, only {} are mapped",
                self.buffers.len()
            ));
        };

        // `bytesused` comes from the driver and is not trusted to fit the
        // mapping: this is the one place external data sizes an unsafe read,
        // and an oversized value would run off the end of the mmap.
        let bytes_used = (buf.bytesused as usize).min(mapped.length);
        if bytes_used < buf.bytesused as usize {
            tracing::warn!(
                reported = buf.bytesused,
                mapped = mapped.length,
                "driver reported more bytes than the buffer holds; truncating"
            );
        }
        let data_slice = unsafe { std::slice::from_raw_parts(mapped.ptr as *const u8, bytes_used) };
        let data: Vec<u16> = data_slice.iter().map(|&b| (b as u16) * 257).collect();

        // Hand the buffer straight back so the ring stays full.
        let _ = ioctl(self.fd.as_raw_fd(), VIDIOC_QBUF, &mut buf as *mut _ as *mut c_void);

        let expected = self.width as usize * self.height as usize;
        if data.len() < expected {
            return Err(anyhow::anyhow!(
                "short frame: got {} bytes, expected {} for {}x{} GREY",
                data.len(),
                expected,
                self.width,
                self.height
            ));
        }

        Ok(IrFrame { data, width: self.width, height: self.height })
    }

    /// Capture a frame, preferring an illuminated one.
    ///
    /// Windows Hello IR modules commonly strobe their illuminator, emitting a
    /// lit frame and a near-black ambient frame alternately. On the reference
    /// ASUS sensor the lit frames average 48–96 (of 255) and the dark ones
    /// 2–8, strictly alternating at 15 fps.
    ///
    /// A dark frame is not merely useless: histogram equalisation stretches its
    /// 0–23 range across the full scale and turns sensor noise into a
    /// high-contrast grey field, which the detector then searches in vain.
    /// Worse, a capture interval that happens to be an even number of frames
    /// locks onto one phase, so an unlucky caller sees *only* dark frames.
    ///
    /// Taking the brighter of two consecutive frames sidesteps all of that
    /// without assuming the strobe exists: on a camera that does not strobe the
    /// two frames are alike and either will do.
    pub fn capture_illuminated_frame(&mut self, timeout_ms: i32) -> Result<IrFrame> {
        self.capture_illuminated_frame_until(timeout_ms, &|| false)
    }

    /// Like [`Camera::capture_illuminated_frame`], but fails soon after `stop`
    /// returns true.
    pub fn capture_illuminated_frame_until(
        &mut self,
        timeout_ms: i32,
        stop: &dyn Fn() -> bool,
    ) -> Result<IrFrame> {
        brighter_of_two(|| self.capture_frame_until(timeout_ms, stop), stop)
    }

    fn stop_stream(&mut self) {
        if self.stream_on {
            let stream_type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            let _ = ioctl(self.fd.as_raw_fd(), VIDIOC_STREAMOFF, &stream_type as *const _ as *mut c_void);
            self.stream_on = false;
        }
        // Also when streaming never started. The descriptor is still open here.
        self.illuminator = None;
    }
}

/// Waits until `fd` has data. Fails after `timeout_ms`, or soon after `stop`
/// returns true.
///
/// A signal alone cannot be relied on to end the wait: one that arrives just
/// before `poll` does not interrupt it.
fn wait_for_frame(fd: RawFd, timeout_ms: i32, stop: &dyn Fn() -> bool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(0) as u64);
    loop {
        if stop() {
            return Err(anyhow::anyhow!("Capture stopped"));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        // Rounded up, so that the last step does not end before the deadline.
        let step = left.min(STOP_CHECK_INTERVAL).as_micros().div_ceil(1000) as i32;
        let mut pfd = pollfd { fd, events: POLLIN, revents: 0 };
        let poll_ret = unsafe { libc::poll(&mut pfd, 1, step) };
        if poll_ret < 0 {
            return Err(anyhow::anyhow!("poll failed: {}", std::io::Error::last_os_error()));
        }
        if poll_ret > 0 {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(anyhow::anyhow!("Capture timed out after {}ms", timeout_ms));
        }
    }
}

/// The brighter of two frames from `capture`. If the second one fails, the
/// first is still a usable answer, unless the failure is due to `stop`.
fn brighter_of_two(
    mut capture: impl FnMut() -> Result<IrFrame>,
    stop: &dyn Fn() -> bool,
) -> Result<IrFrame> {
    let first = capture()?;
    let second = match capture() {
        Ok(f) => f,
        Err(e) if stop() => return Err(e),
        Err(e) => {
            tracing::debug!("second frame of pair failed, using the first: {e}");
            return Ok(first);
        }
    };

    let (a, b) = (first.mean_intensity(), second.mean_intensity());
    tracing::trace!(first_mean = a, second_mean = b, "illumination pair");
    Ok(if b > a { second } else { first })
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.stop_stream();
        for b in &self.buffers {
            unsafe { munmap(b.ptr, b.length) };
        }
    }
}

fn ioctl(fd: i32, request: u64, arg: *mut c_void) -> Result<i32> {
    let ret = unsafe { libc::ioctl(fd, request as libc::Ioctl, arg) };
    if ret < 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::EBUSY) {
            return Err(FaceAuthError::CameraBusy.into());
        }
        Err(anyhow::anyhow!("ioctl failed: {error}"))
    } else {
        Ok(ret)
    }
}

/// V4L2 card names are stored in a 32-byte field: at most 31 bytes plus a NUL.
const V4L2_CARD_NAME_MAX: usize = 31;

/// Does this V4L2 device name look like an IR sensor?
///
/// Matched on word boundaries rather than as a substring: plain `contains("ir")`
/// also fires on "Virtual Camera" (v4l2loopback) and "BRIO", either of which
/// would be picked as the authentication camera ahead of the real IR sensor.
///
/// V4L2 truncates the card name to 31 bytes, so "Integrated IR" can arrive as
/// "Integrated I". A name of exactly 31 bytes may therefore end mid-word: its
/// last word also counts when it is a non-empty prefix of `ir` or `infrared`.
/// Names shorter than 31 bytes were not truncated and get no such allowance.
/// Callers pass the name trimmed of sysfs's trailing newline.
pub fn name_suggests_ir(name: &str) -> bool {
    let lower = name.to_lowercase();
    let mut words = lower.split(|c: char| !c.is_ascii_alphanumeric());
    if words.clone().any(|word| word == "ir" || word == "infrared") {
        return true;
    }
    if name.len() != V4L2_CARD_NAME_MAX {
        return false;
    }
    words
        .next_back()
        .is_some_and(|last| {
            !last.is_empty() && ("ir".starts_with(last) || "infrared".starts_with(last))
        })
}

/// List usable IR capture devices, best candidate first.
///
/// UVC cameras commonly expose several `/dev/videoN` nodes under one name —
/// typically a capture node followed by a metadata node that accepts no
/// frames. Each candidate is opened to confirm it really is a GREY capture
/// device before being offered, and to skip cameras that are not built in unless
/// `allow_external` is set.
pub fn enumerate_ir_cameras(allow_external: bool) -> Vec<(String, String)> {
    ir_devices()
        .into_iter()
        .filter(|(path, _)| open_trusted([path.clone()], allow_external).is_ok())
        .collect()
}

/// Open the first of `paths` that is an IR capture device and built in, or any
/// IR capture device if `allow_external` is set.
pub fn open_trusted(
    paths: impl IntoIterator<Item = String>,
    allow_external: bool,
) -> Result<(String, Camera)> {
    first_trusted(paths, allow_external, |path| {
        // Enforces the GREY pixel format and sane geometry.
        let camera = Camera::open(path)?;
        let built_in = camera.is_built_in();
        Ok((camera, built_in))
    })
}

/// `open` returns a camera and whether it is built in.
fn first_trusted<C>(
    paths: impl IntoIterator<Item = String>,
    allow_external: bool,
    open: impl Fn(&str) -> Result<(C, bool)>,
) -> Result<(String, C)> {
    let (mut busy, mut external, mut failure) = (None, None, None);
    for path in paths {
        match open(&path) {
            Ok((camera, built_in)) if built_in || allow_external => return Ok((path, camera)),
            Ok(_) => external = external.or(Some(FaceAuthError::ExternalCamera { device: path }.into())),
            Err(e) if matches!(e.downcast_ref(), Some(FaceAuthError::CameraBusy)) => busy = Some(e),
            Err(e) => failure = failure.or(Some(e)),
        }
    }
    // Busy comes first: it passes, and advice to accept external cameras would
    // not help. Plain failures come last, because metadata nodes always fail.
    Err(busy.or(external).or(failure).unwrap_or_else(|| FaceAuthError::NoCamera.into()))
}

/// Paths and names of everything that calls itself an IR camera, lowest number
/// first.
pub fn ir_devices() -> Vec<(String, String)> {
    let base = std::path::Path::new("/sys/class/video4linux");
    let mut candidates: Vec<(String, String)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(base) {
        for entry in entries.flatten() {
            let Ok(name) = std::fs::read_to_string(entry.path().join("name")) else {
                continue;
            };
            let name = name.trim().to_string();
            if !name_suggests_ir(&name) {
                continue;
            }
            let Some(device_name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            candidates.push((format!("/dev/{}", device_name), name));
        }
    }
    // Sort numerically: /dev/video9 must order before /dev/video10.
    candidates.sort_by_key(|(path, _)| {
        (
            path.trim_start_matches("/dev/video")
                .parse::<u32>()
                .unwrap_or(u32::MAX),
            path.clone(),
        )
    });
    candidates
}

pub fn detect_ir_camera(allow_external: bool) -> Option<String> {
    enumerate_ir_cameras(allow_external)
        .into_iter()
        .next()
        .map(|(path, _)| path)
}

/// Is `path` a real IR capture device on this machine?
///
/// Lets an unprivileged setting name *which* IR sensor to use without letting
/// it name an arbitrary video source: the device must live under `/dev`, carry
/// an IR-looking name in sysfs, open as a GREY capture node, and be built in
/// unless `allow_external` is set. Selecting
/// among the sensors physically present is a preference; pointing the
/// authentication camera at some other stream is not.
pub fn is_ir_capture_device(path: &str, allow_external: bool) -> bool {
    let Some(node) = path.strip_prefix("/dev/") else {
        return false;
    };
    if node.is_empty() || node.contains('/') || node.contains("..") {
        return false;
    }

    let name_path = std::path::Path::new("/sys/class/video4linux")
        .join(node)
        .join("name");
    let Ok(name) = std::fs::read_to_string(name_path) else {
        return false;
    };
    if !name_suggests_ir(name.trim()) {
        return false;
    }

    open_trusted([path.to_string()], allow_external).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opens nothing: `built-in`, `external`, `busy` and `broken` are what the
    /// device after the slash does.
    fn choose(paths: &[&str], allow_external: bool) -> std::result::Result<String, String> {
        first_trusted(paths.iter().map(|p| p.to_string()), allow_external, |path| {
            match path.rsplit('/').next().unwrap() {
                "built-in" => Ok(((), true)),
                "external" => Ok(((), false)),
                "busy" => Err(FaceAuthError::CameraBusy.into()),
                _ => Err(anyhow::anyhow!("ioctl failed")),
            }
        })
        .map(|(path, ())| path)
        .map_err(|e| e.to_string())
    }

    #[test]
    fn a_plugged_in_camera_is_passed_over() {
        assert_eq!(choose(&["0/external", "2/built-in"], false).unwrap(), "2/built-in");
        assert_eq!(choose(&["0/external", "2/built-in"], true).unwrap(), "0/external");
    }

    #[test]
    fn only_a_plugged_in_camera_is_refused() {
        // The second one is its metadata node, which never opens.
        let error = choose(&["0/external", "1/broken"], false).unwrap_err();
        assert!(error.contains("0/external is not a built-in camera"), "{error}");
        assert_eq!(choose(&["0/external"], true).unwrap(), "0/external");
    }

    /// Advice to accept other cameras would not help, and would weaken security.
    #[test]
    fn a_busy_camera_is_not_called_missing() {
        for paths in [&["2/busy", "3/broken"][..], &["0/external", "2/busy"]] {
            let error = choose(paths, false).unwrap_err();
            assert!(error.contains("in use"), "{error}");
            assert!(!error.contains("allow_external_camera"), "{error}");
        }
    }

    #[test]
    fn other_failures_say_why() {
        assert_eq!(choose(&["2/broken"], false).unwrap_err(), "ioctl failed");
        let error = choose(&[], false).unwrap_err();
        assert_eq!(error, "no infrared camera found");
    }

    #[test]
    #[ignore = "needs a built-in infrared camera"]
    fn a_camera_in_use_is_reported_as_busy() {
        let config = crate::FaceAuthConfig::default();
        let _in_use = config.open_camera().unwrap();
        let error = config.open_camera().err().expect("must be refused");
        assert!(matches!(error.downcast_ref(), Some(FaceAuthError::CameraBusy)), "{error:#}");
    }
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    #[test]
    fn recognises_ir_camera_names() {
        assert!(name_suggests_ir("Integrated IR Camera"));
        assert!(name_suggests_ir("Chicony USB2.0 Camera: Infrared"));
        assert!(name_suggests_ir("ir-camera"));
        assert!(name_suggests_ir("IR"));
    }

    #[test]
    fn does_not_match_ir_inside_unrelated_words() {
        // These are the cases plain substring matching got wrong.
        assert!(!name_suggests_ir("Virtual Camera"));
        assert!(!name_suggests_ir("Logitech BRIO"));
        assert!(!name_suggests_ir("Integrated Webcam"));
        assert!(!name_suggests_ir("Mirror Cam"));
    }

    #[test]
    fn recognises_ir_names_cut_off_by_v4l2() {
        // V4L2 card names hold 31 bytes plus a NUL.
        assert!(name_suggests_ir("Integrated Camera: Integrated I"));
        assert!(!name_suggests_ir("Integrated Camera: Integrated C"));
        assert!(name_suggests_ir("Some Vendor Camera Model: Infra")); // 31 bytes
        assert!(!name_suggests_ir("Camera I"));                        // not truncated
        assert!(!name_suggests_ir("Integrated Camera: Integrated: ")); // empty last word
    }

    fn frame(level: u16) -> IrFrame {
        IrFrame { data: vec![level; 4], width: 2, height: 2 }
    }

    /// The error of a wait on a socket that never has data, and how long it took.
    fn wait_in_vain(timeout_ms: i32, stop: &dyn Fn() -> bool) -> (String, Duration) {
        let (reader, _writer) = UnixStream::pair().unwrap();
        let started = Instant::now();
        let error = wait_for_frame(reader.as_raw_fd(), timeout_ms, stop).unwrap_err();
        (error.to_string(), started.elapsed())
    }

    #[test]
    fn wait_ends_when_data_is_ready() {
        let (reader, mut writer) = UnixStream::pair().unwrap();
        // Later than one step, so that waiting on is covered too.
        let writing = std::thread::spawn(move || {
            std::thread::sleep(STOP_CHECK_INTERVAL * 3 / 2);
            writer.write_all(b"x").unwrap();
            writer
        });
        let started = Instant::now();
        wait_for_frame(reader.as_raw_fd(), 5000, &|| false).unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(writing.join().unwrap());
    }

    #[test]
    fn wait_times_out_after_the_whole_timeout() {
        for timeout_ms in [20, 250] {
            let (error, elapsed) = wait_in_vain(timeout_ms, &|| false);
            assert_eq!(error, format!("Capture timed out after {timeout_ms}ms"));
            let timeout = Duration::from_millis(timeout_ms as u64);
            assert!(elapsed >= timeout, "{elapsed:?}");
            assert!(elapsed < timeout + Duration::from_millis(700), "{elapsed:?}");
        }
    }

    #[test]
    fn wait_notices_a_stop() {
        let started = Instant::now();
        let stop = || started.elapsed() >= Duration::from_millis(50);
        let (error, elapsed) = wait_in_vain(5000, &stop);
        assert_eq!(error, "Capture stopped");
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    }

    #[test]
    fn wait_does_not_start_when_already_stopped() {
        let (error, elapsed) = wait_in_vain(5000, &|| true);
        assert_eq!(error, "Capture stopped");
        assert!(elapsed < Duration::from_millis(700), "{elapsed:?}");
    }

    #[test]
    fn pair_gives_the_brighter_frame() {
        for levels in [[10, 200], [200, 10]] {
            let mut frames = levels.into_iter();
            let best = brighter_of_two(|| Ok(frame(frames.next().unwrap())), &|| false).unwrap();
            assert_eq!(best.data[0], 200);
        }
    }

    #[test]
    fn pair_survives_a_failed_second_frame_unless_stopped() {
        for stopped in [false, true] {
            let mut frames = [Ok(frame(10)), Err(anyhow::anyhow!("no frame"))].into_iter();
            let result = brighter_of_two(|| frames.next().unwrap(), &|| stopped);
            assert_eq!(result.is_err(), stopped);
        }
    }
}
