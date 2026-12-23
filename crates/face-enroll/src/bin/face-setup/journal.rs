//! Leaves a trace in the system log of every change to a registered face.

use std::ffi::CString;

pub fn write(message: &str) {
    // One line, whatever an error message contains.
    let message: String = message.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let message = CString::new(message).unwrap_or_default();
    // SAFETY: both strings end with a zero, and the name lives as long as the program.
    unsafe {
        libc::openlog(c"face-setup".as_ptr(), libc::LOG_PID, libc::LOG_AUTH);
        libc::syslog(libc::LOG_NOTICE, c"%s".as_ptr(), message.as_ptr());
    }
}
