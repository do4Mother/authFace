//! PAM module that offers face login when no password was typed.
//!
//! It is loaded into root login processes, so it does as little as possible
//! there: the camera and the matching stay in the separate `face-auth` binary.
//! A typed password always gets `PAM_IGNORE`, which leaves the password check to
//! decide. So does a scan without a verdict, unless the account is known to have
//! a password: the empty one cannot succeed then, so it is rejected here.
//!
//! A match leaves later modules such as pam_kwallet5 without a password. If the
//! user has stored theirs, it is decrypted and handed to them through libpam.
//! Failing to do so never fails the login.

pub mod decide;
pub mod helper;
mod shadow;
mod stored;

use decide::{HelperResult, Options, Outcome};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

// Values from security/_pam_types.h.
const PAM_SUCCESS: c_int = 0;
const PAM_AUTH_ERR: c_int = 7;
const PAM_IGNORE: c_int = 25;
const PAM_RHOST: c_int = 4;
const PAM_AUTHTOK: c_int = 6;

/// libpam's opaque `pam_handle_t`.
#[repr(C)]
pub struct PamHandle {
    _opaque: [u8; 0],
}

#[link(name = "pam")]
extern "C" {
    fn pam_get_authtok(
        pamh: *mut PamHandle,
        item: c_int,
        authtok: *mut *const c_char,
        prompt: *const c_char,
    ) -> c_int;
    fn pam_get_user(pamh: *mut PamHandle, user: *mut *const c_char, prompt: *const c_char)
        -> c_int;
    fn pam_get_item(pamh: *const PamHandle, item: c_int, value: *mut *const c_void) -> c_int;
    fn pam_set_item(pamh: *mut PamHandle, item: c_int, value: *const c_void) -> c_int;
    fn pam_syslog(pamh: *const PamHandle, priority: c_int, format: *const c_char, ...);
}

/// # Safety
/// Called by libpam with a valid handle and `argc` strings in `argv`.
#[no_mangle]
pub unsafe extern "C" fn pam_sm_authenticate(
    pamh: *mut PamHandle,
    _flags: c_int,
    argc: c_int,
    argv: *const *const c_char,
) -> c_int {
    // A panic must not unwind into the login process.
    catch_unwind(AssertUnwindSafe(|| unsafe {
        authenticate(pamh, argc, argv)
    }))
    .unwrap_or(PAM_IGNORE)
}

/// # Safety
/// Called by libpam; no argument is used.
#[no_mangle]
pub unsafe extern "C" fn pam_sm_setcred(
    _pamh: *mut PamHandle,
    _flags: c_int,
    _argc: c_int,
    _argv: *const *const c_char,
) -> c_int {
    PAM_SUCCESS
}

unsafe fn authenticate(pamh: *mut PamHandle, argc: c_int, argv: *const *const c_char) -> c_int {
    // libpam keeps what was typed, so pam_unix finds it without asking again.
    let mut password = ptr::null();
    let status = pam_get_authtok(pamh, PAM_AUTHTOK, &mut password, ptr::null());
    if status != PAM_SUCCESS || password.is_null() || *password != 0 {
        return PAM_IGNORE;
    }

    let mut user = ptr::null();
    if pam_get_user(pamh, &mut user, ptr::null()) != PAM_SUCCESS || user.is_null() {
        return PAM_IGNORE;
    }
    let account = CStr::from_ptr(user);
    let Ok(user) = account.to_str() else {
        return PAM_IGNORE;
    };

    // face-auth refuses remote sessions but treats a missing host as local, so
    // a host that cannot be passed on must end the scan here.
    let mut rhost = ptr::null();
    if pam_get_item(pamh, PAM_RHOST, &mut rhost) != PAM_SUCCESS {
        return PAM_IGNORE;
    }
    let rhost = if rhost.is_null() {
        None
    } else {
        match CStr::from_ptr(rhost.cast()).to_str() {
            Ok(rhost) => Some(rhost),
            Err(_) => return PAM_IGNORE,
        }
    };

    let args = (0..usize::try_from(argc).unwrap_or(0))
        .filter_map(|i| unsafe { CStr::from_ptr(*argv.add(i)) }.to_str().ok());
    let opts = decide::parse_args(args);

    let result = helper::run(&opts, user, rhost);
    log_result(pamh, result, &opts, user);
    match decide::outcome(result, || shadow::has_password(account)) {
        Outcome::Success => {
            if let Err(reason) = hand_over_password(pamh, &opts, user) {
                let message = format!("stored password for user {user} not used: {reason}");
                log(pamh, libc::LOG_WARNING, message);
            }
            PAM_SUCCESS
        }
        Outcome::AuthErr => PAM_AUTH_ERR,
        Outcome::Ignore => PAM_IGNORE,
    }
}

/// Puts the stored password, if there is one, where a typed one would be.
unsafe fn hand_over_password(
    pamh: *mut PamHandle,
    opts: &Options,
    user: &str,
) -> Result<(), &'static str> {
    let Some(password) = stored::password(opts, user)? else {
        return Ok(());
    };
    // libpam keeps a copy of its own, which it also wipes.
    match pam_set_item(pamh, PAM_AUTHTOK, password.as_c_str().as_ptr().cast()) {
        PAM_SUCCESS => Ok(()),
        _ => Err("libpam did not accept it"),
    }
}

/// One line per scan. The password must never appear here.
unsafe fn log_result(pamh: *const PamHandle, result: HelperResult, opts: &Options, user: &str) {
    let helper = opts.helper.display();
    let (priority, message) = match result {
        HelperResult::Exited(0) => (libc::LOG_NOTICE, format!("face match for user {user}")),
        HelperResult::Exited(1) => (libc::LOG_NOTICE, format!("no face match for user {user}")),
        HelperResult::Exited(code) => (
            libc::LOG_WARNING,
            format!("no face verdict for user {user}: {helper} exited with code {code}"),
        ),
        HelperResult::TimedOut => (
            libc::LOG_ERR,
            format!(
                "no face verdict for user {user}: {helper} was killed after {} seconds",
                opts.timeout.as_secs()
            ),
        ),
        HelperResult::Failed => (
            libc::LOG_ERR,
            format!("no face verdict for user {user}: {helper} could not be run or crashed"),
        ),
    };
    log(pamh, priority, message);
}

unsafe fn log(pamh: *const PamHandle, priority: c_int, message: String) {
    if let Ok(message) = CString::new(message) {
        pam_syslog(pamh, priority, c"%s".as_ptr(), message.as_ptr());
    }
}
