//! Whether an account has a password, without keeping any of its hash.

use std::ffi::{c_char, CStr};
use std::ptr;

/// Far longer than any shadow entry. A longer one counts as unreadable.
const BUFFER_SIZE: usize = 16 * 1024;

/// True only if the shadow entry of `user` can be read and its hash is not
/// empty. Locked hashes such as "!" count: an empty password fails for them too.
pub fn has_password(user: &CStr) -> bool {
    let mut buffer = [0u8; BUFFER_SIZE];
    // SAFETY: every pointer is valid for the call, and the length is that of
    // `buffer`. A non-null `entry` points to `storage`, whose strings are in
    // `buffer`; both outlive its use. All zeroes is a valid spwd.
    unsafe {
        let mut storage: libc::spwd = std::mem::zeroed();
        let mut entry = ptr::null_mut();
        let status = libc::getspnam_r(
            user.as_ptr(),
            &mut storage,
            buffer.as_mut_ptr().cast::<c_char>(),
            buffer.len(),
            &mut entry,
        );
        let known = status == 0
            && !entry.is_null()
            && !(*entry).sp_pwdp.is_null()
            && *(*entry).sp_pwdp != 0;
        libc::explicit_bzero(buffer.as_mut_ptr().cast(), buffer.len());
        known
    }
}
