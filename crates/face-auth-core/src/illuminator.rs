//! Turns on the infrared light of Windows Hello cameras.
//!
//! These cameras keep their illuminator off until the host asks for it through
//! Microsoft's UVC extension unit. Windows does that for every face login;
//! `uvcvideo` does not, which leaves the sensor with whatever daylight there is.
//!
//! Reference: "Microsoft extensions to USB Video Class 1.5 specification",
//! MSXU_CONTROL_FACE_AUTHENTICATION. Only values the camera itself reports as
//! supported are written, and the previous value is put back afterwards. A
//! process that is killed cannot do that; the mode then stays selected, which
//! only matters to whatever streams from the infrared sensor next.

use std::os::fd::RawFd;
use std::path::{Path, PathBuf};

/// {0f3f95dc-2632-4c4e-92c9-a04782f43bc8} in descriptor byte order.
const MS_EXTENSION_GUID: [u8; 16] = [
    0xdc, 0x95, 0x3f, 0x0f, 0x32, 0x26, 0x4e, 0x4c, 0x92, 0xc9, 0xa0, 0x47, 0x82, 0xf4, 0x3b, 0xc8,
];
const FACE_AUTH_SELECTOR: u8 = 6;
/// Light every other frame, so lit and ambient frames alternate.
const ALTERNATING_ILLUMINATION: u8 = 1 << 1;

const DESC_INTERFACE: u8 = 0x04;
const DESC_CS_INTERFACE: u8 = 0x24;
const VC_EXTENSION_UNIT: u8 = 0x06;

const UVC_SET_CUR: u8 = 0x01;
const UVC_GET_CUR: u8 = 0x81;
const UVC_GET_MAX: u8 = 0x83;
const UVC_GET_LEN: u8 = 0x85;
/// `_IOWR('u', 0x21, struct uvc_xu_control_query)` on x86_64.
const UVCIOC_CTRL_QUERY: u64 = 0xc010_7521;
/// Size of one stream's entry: its interface number and 56 flag bits.
const ENTRY_SIZE: usize = 8;
/// Room for seven streams. Larger answers are not this control.
const MAX_CONTROL_SIZE: usize = 64;

#[repr(C)]
struct UvcXuControlQuery {
    unit: u8,
    selector: u8,
    query: u8,
    size: u16,
    data: *mut u8,
}

/// Alternating illumination, for as long as this value lives.
pub struct Illuminator {
    fd: RawFd,
    unit: u8,
    previous: Vec<u8>,
}

impl Illuminator {
    /// Switch the light on for the camera open as `fd`, before it streams.
    ///
    /// `None` if the camera has no such control, already uses it, or refuses.
    /// None of those is an error: many IR cameras light up by themselves.
    ///
    /// `fd` must stay open until the returned value is dropped.
    pub fn enable(fd: RawFd) -> Option<Self> {
        let device = sysfs_interface(fd)?;
        let number = std::fs::read_to_string(device.join("bInterfaceNumber")).ok()?;
        let number = u8::from_str_radix(number.trim(), 16).ok()?;
        let descriptors = std::fs::read(device.parent()?.join("descriptors")).ok()?;
        let unit = face_auth_unit(&descriptors, number)?;

        let mut len = [0u8; 2];
        query(fd, unit, UVC_GET_LEN, &mut len).ok()?;
        let len = u16::from_le_bytes(len) as usize;
        if len > MAX_CONTROL_SIZE {
            return None;
        }
        let mut previous = vec![0u8; len];
        let mut max = vec![0u8; len];
        query(fd, unit, UVC_GET_CUR, &mut previous).ok()?;
        query(fd, unit, UVC_GET_MAX, &mut max).ok()?;

        let Some(mut wanted) = with_illumination(&previous, &max) else {
            tracing::debug!(unit, ?previous, ?max, "infrared illuminator left as it is");
            return None;
        };
        match query(fd, unit, UVC_SET_CUR, &mut wanted) {
            Ok(()) => {
                tracing::debug!(unit, "infrared illuminator enabled");
                Some(Self { fd, unit, previous })
            }
            Err(e) => {
                tracing::warn!(unit, "could not enable the infrared illuminator: {e}");
                None
            }
        }
    }
}

impl Drop for Illuminator {
    fn drop(&mut self) {
        if let Err(e) = query(self.fd, self.unit, UVC_SET_CUR, &mut self.previous) {
            tracing::debug!("could not restore the infrared illuminator: {e}");
        }
    }
}

/// The sysfs directory of the USB interface behind an open video device.
pub(crate) fn sysfs_interface(fd: RawFd) -> Option<PathBuf> {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut stat) } != 0 {
        return None;
    }
    let (major, minor) = (libc::major(stat.st_rdev), libc::minor(stat.st_rdev));
    Path::new(&format!("/sys/dev/char/{major}:{minor}/device"))
        .canonicalize()
        .ok()
}

fn query(fd: RawFd, unit: u8, query: u8, data: &mut [u8]) -> std::io::Result<()> {
    let mut request = UvcXuControlQuery {
        unit,
        selector: FACE_AUTH_SELECTOR,
        query,
        size: data.len() as u16,
        data: data.as_mut_ptr(),
    };
    // SAFETY: the kernel reads or writes `size` bytes at `data`, which is the
    // slice, and both outlive the call.
    let status = unsafe {
        libc::ioctl(
            fd,
            UVCIOC_CTRL_QUERY as libc::Ioctl,
            &mut request as *mut UvcXuControlQuery,
        )
    };
    if status < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// The extension unit on `interface` that offers the face authentication control.
fn face_auth_unit(descriptors: &[u8], interface: u8) -> Option<u8> {
    let mut rest = descriptors;
    let mut current = None;
    while let [length, kind, ..] = *rest {
        let length = length as usize;
        if length < 2 || length > rest.len() {
            return None;
        }
        let (descriptor, tail) = rest.split_at(length);
        rest = tail;

        if kind == DESC_INTERFACE {
            current = descriptor.get(2).copied();
        } else if kind == DESC_CS_INTERFACE
            && current == Some(interface)
            && descriptor.get(2) == Some(&VC_EXTENSION_UNIT)
            && descriptor.get(4..20) == Some(&MS_EXTENSION_GUID[..])
        {
            // The control bitmap follows a variable number of input pins.
            // Bit 0 of its first byte is selector 1.
            let pins = *descriptor.get(21)? as usize;
            let controls = *descriptor.get(23 + pins)?;
            if controls & (1 << (FACE_AUTH_SELECTOR - 1)) != 0 {
                return Some(descriptor[3]);
            }
        }
    }
    None
}

/// `current` with alternating illumination selected for every stream whose
/// `max` allows it. `None` if that changes nothing.
///
/// The control is a count, then an interface number and 56 flag bits for each
/// stream. Exactly one flag is set at a time, and the known ones are all in the
/// first flag byte.
fn with_illumination(current: &[u8], max: &[u8]) -> Option<Vec<u8>> {
    let end = 1 + ENTRY_SIZE * *current.first()? as usize;
    if max.first() != current.first() || current.len() < end || max.len() < end {
        return None;
    }
    let mut wanted = current.to_vec();
    for (entry, max) in wanted[1..end]
        .chunks_exact_mut(ENTRY_SIZE)
        .zip(max[1..end].chunks_exact(ENTRY_SIZE))
    {
        if entry[0] == max[0] && max[1] & ALTERNATING_ILLUMINATION != 0 {
            entry[1..].fill(0);
            entry[1] = ALTERNATING_ILLUMINATION;
        }
    }
    (wanted != current).then_some(wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interface(number: u8) -> Vec<u8> {
        vec![9, DESC_INTERFACE, number, 0, 0, 0x0e, 1, 0, 0]
    }

    fn extension_unit(id: u8, guid: [u8; 16], controls: [u8; 4]) -> Vec<u8> {
        let mut d = vec![29, DESC_CS_INTERFACE, VC_EXTENSION_UNIT, id];
        d.extend(guid);
        d.extend([2, 1, 13, 4]); // two controls, one input pin (unit 13), four bitmap bytes
        d.extend(controls);
        d.push(0);
        d
    }

    /// The layout of the Yoga Pro 7 camera (174f:1820): both interfaces have
    /// the unit, but only the IR one has the control.
    fn yoga() -> Vec<u8> {
        [
            interface(0),
            extension_unit(8, MS_EXTENSION_GUID, [0x00, 0x01, 0, 0]),
            interface(2),
            extension_unit(13, [0xaa; 16], [0xff; 4]),
            extension_unit(14, MS_EXTENSION_GUID, [0x26, 0x01, 0, 0]),
        ]
        .concat()
    }

    #[test]
    fn finds_the_unit_on_the_right_interface_only() {
        assert_eq!(face_auth_unit(&yoga(), 2), Some(14));
        assert_eq!(face_auth_unit(&yoga(), 0), None);
        assert_eq!(face_auth_unit(&yoga(), 1), None);
    }

    #[test]
    fn malformed_descriptors_are_harmless() {
        let full = yoga();
        for end in 0..full.len() {
            face_auth_unit(&full[..end], 2);
        }
        assert_eq!(face_auth_unit(&[0, 0, 0], 2), None);
        // A pin count that points past the end of the descriptor.
        let mut unit = extension_unit(14, MS_EXTENSION_GUID, [0x26, 0, 0, 0]);
        unit[21] = 255;
        assert_eq!(face_auth_unit(&[interface(2), unit].concat(), 2), None);
    }

    #[test]
    fn selects_alternating_illumination() {
        // Values read from the Yoga Pro 7: one stream, on interface 3.
        let off = [1, 3, 1, 0, 0, 0, 0, 0, 0];
        let max = [1, 3, 3, 0, 0, 0, 0, 0, 0];
        let on = vec![1, 3, 2, 0, 0, 0, 0, 0, 0];
        assert_eq!(with_illumination(&off, &max), Some(on.clone()));
        assert_eq!(with_illumination(&on, &max), None);
    }

    /// One 8-byte entry: an interface number and 56 flag bits.
    fn stream(interface: u8, flags: u8) -> [u8; 8] {
        [interface, flags, 0, 0, 0, 0, 0, 0]
    }

    fn control(streams: &[[u8; 8]]) -> Vec<u8> {
        let mut c = vec![streams.len() as u8];
        c.extend(streams.concat());
        c
    }

    #[test]
    fn handles_each_stream_on_its_own() {
        // Both off, both able.
        assert_eq!(
            with_illumination(
                &control(&[stream(3, 1), stream(5, 1)]),
                &control(&[stream(3, 3), stream(5, 3)])
            ),
            Some(control(&[stream(3, 2), stream(5, 2)]))
        );
        // Only the second one is able.
        assert_eq!(
            with_illumination(
                &control(&[stream(3, 1), stream(5, 1)]),
                &control(&[stream(3, 1), stream(5, 3)])
            ),
            Some(control(&[stream(3, 1), stream(5, 2)]))
        );
        // The example in Microsoft's specification: the second is always lit.
        assert_eq!(
            with_illumination(
                &control(&[stream(3, 1), stream(0x0b, 2)]),
                &control(&[stream(3, 3), stream(0x0b, 2)])
            ),
            Some(control(&[stream(3, 2), stream(0x0b, 2)]))
        );
    }

    #[test]
    fn leaves_streams_without_the_mode_alone() {
        let off = control(&[stream(3, 1)]);
        assert_eq!(with_illumination(&off, &off), None);
        // Background subtraction only.
        assert_eq!(with_illumination(&off, &control(&[stream(3, 5)])), None);
        // Entries that name different streams cannot be compared.
        assert_eq!(with_illumination(&off, &control(&[stream(4, 3)])), None);
    }

    #[test]
    fn malformed_controls_are_refused() {
        assert_eq!(with_illumination(&[], &[]), None);
        assert_eq!(with_illumination(&[0; 9], &[0; 9]), None);
        let (off, max) = (control(&[stream(3, 1)]), control(&[stream(3, 3)]));
        assert_eq!(with_illumination(&off[..8], &max), None);
        assert_eq!(with_illumination(&off, &max[..8]), None);
        // More entries announced than there is data for.
        let (mut off, mut max) = (off, max);
        off[0] = 9;
        max[0] = 9;
        assert_eq!(with_illumination(&off, &max), None);
    }
}
