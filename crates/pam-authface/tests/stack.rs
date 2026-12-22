//! Runs the PAM block the installer writes through real libpam, from a
//! temporary configuration directory. Nothing here reads /etc/pam.d.
//!
//! Every transaction runs in its own process: this test binary again, filtered
//! down to `transaction_child`. The module changes the process-wide SIGCHLD
//! disposition, so transactions on parallel test threads would race.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::UnixDatagram;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PAM_SUCCESS: c_int = 0;
const PAM_AUTH_ERR: c_int = 7;
const PAM_BUF_ERR: c_int = 5;
const PAM_ESTABLISH_CRED: c_int = 2;
const PAM_RHOST: c_int = 4;

const CHILD_DIR: &str = "AUTHFACE_TEST_DIR";
const CHILD_PASSWORD: &str = "AUTHFACE_TEST_PASSWORD";
const CHILD_IGNORE_SIGCHLD: &str = "AUTHFACE_TEST_IGNORE_SIGCHLD";
const CHILD_RHOST: &str = "AUTHFACE_TEST_RHOST";
/// A descriptor the host leaves open across exec, as a careless login process
/// might.
const LEAKED_FD: c_int = 57;

#[repr(C)]
struct PamMessage {
    style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    retcode: c_int,
}

#[repr(C)]
struct PamConv {
    conv: unsafe extern "C" fn(
        c_int,
        *mut *const PamMessage,
        *mut *mut PamResponse,
        *mut c_void,
    ) -> c_int,
    appdata: *mut c_void,
}

#[link(name = "pam")]
extern "C" {
    fn pam_start_confdir(
        service: *const c_char,
        user: *const c_char,
        conv: *const PamConv,
        confdir: *const c_char,
        pamh: *mut *mut c_void,
    ) -> c_int;
    fn pam_set_item(pamh: *mut c_void, item: c_int, value: *const c_void) -> c_int;
    fn pam_authenticate(pamh: *mut c_void, flags: c_int) -> c_int;
    fn pam_setcred(pamh: *mut c_void, flags: c_int) -> c_int;
    fn pam_end(pamh: *mut c_void, status: c_int) -> c_int;
}

/// Answers every message with the password in `appdata`.
unsafe extern "C" fn converse(
    count: c_int,
    _messages: *mut *const PamMessage,
    responses: *mut *mut PamResponse,
    appdata: *mut c_void,
) -> c_int {
    let replies =
        libc::calloc(count as usize, std::mem::size_of::<PamResponse>()).cast::<PamResponse>();
    if replies.is_null() {
        return PAM_BUF_ERR;
    }
    for i in 0..count as usize {
        (*replies.add(i)).resp = libc::strdup(appdata.cast());
    }
    *responses = replies;
    PAM_SUCCESS
}

fn sigchld_is_ignored() -> bool {
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        assert_eq!(libc::sigaction(libc::SIGCHLD, ptr::null(), &mut action), 0);
        action.sa_sigaction == libc::SIG_IGN
    }
}

fn account_name() -> CString {
    unsafe {
        let account = libc::getpwuid(libc::getuid());
        assert!(!account.is_null(), "the test user has no passwd entry");
        CStr::from_ptr((*account).pw_name).to_owned()
    }
}

/// Not a test of its own: the process that hosts one PAM transaction for
/// `Case::run`. Does nothing in an ordinary test run.
#[test]
fn transaction_child() {
    let Some(dir) = std::env::var_os(CHILD_DIR).map(PathBuf::from) else {
        return;
    };
    let password = CString::new(std::env::var(CHILD_PASSWORD).unwrap()).unwrap();
    let confdir = CString::new(dir.join("pam.d").as_os_str().as_bytes()).unwrap();
    let conv = PamConv {
        conv: converse,
        appdata: password.as_ptr().cast_mut().cast(),
    };

    unsafe {
        if std::env::var_os(CHILD_IGNORE_SIGCHLD).is_some() {
            libc::signal(libc::SIGCHLD, libc::SIG_IGN);
        }
        assert_eq!(libc::dup2(2, LEAKED_FD), LEAKED_FD);

        let user = account_name();
        let mut pamh = ptr::null_mut();
        assert_eq!(
            pam_start_confdir(
                c"authface-test".as_ptr(),
                user.as_ptr(),
                &conv,
                confdir.as_ptr(),
                &mut pamh,
            ),
            PAM_SUCCESS
        );
        if let Some(rhost) = std::env::var_os(CHILD_RHOST) {
            let rhost = CString::new(rhost.as_bytes()).unwrap();
            assert_eq!(
                pam_set_item(pamh, PAM_RHOST, rhost.as_ptr().cast()),
                PAM_SUCCESS
            );
        }
        let started = Instant::now();
        let auth = pam_authenticate(pamh, 0);
        let elapsed = started.elapsed();
        let ignored = sigchld_is_ignored();
        let setcred = if auth == PAM_SUCCESS {
            pam_setcred(pamh, PAM_ESTABLISH_CRED)
        } else {
            -1
        };
        pam_end(pamh, auth);

        fs::write(
            dir.join("result"),
            format!(
                "auth={auth}\nsetcred={setcred}\nelapsed_ms={}\nsigchld_ignored={ignored}\n",
                elapsed.as_millis()
            ),
        )
        .unwrap();
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("pam-authface-{}-{name}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The module `cargo test` just built. The copy directly under target/debug is
/// refreshed only by `cargo build`, so using it could test stale code.
fn module_path() -> PathBuf {
    const FILE: &str = "libpam_authface.so";
    let exe = std::env::current_exe().unwrap();
    let exe_dir = exe.parent().unwrap();

    // Classic layout: deps/ holds both the test binary and the module.
    let sibling = exe_dir.join(FILE);
    if sibling.exists() {
        return sibling;
    }
    // Newer cargo: build/pam-authface/<hash>/out/, one <hash> per artifact.
    fs::read_dir(exe_dir.join("../.."))
        .unwrap()
        .map(|unit| unit.unwrap().path().join("out").join(FILE))
        .filter(|path| path.exists())
        .max_by_key(|path| fs::metadata(path).unwrap().modified().unwrap())
        .unwrap_or_else(|| panic!("{FILE} was not built next to {}", exe.display()))
}

fn write_script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Held while scripts are written and while a child is spawned. Otherwise a
/// child forked in between inherits the writable descriptor, and running the
/// script can fail with "text file busy".
static SCRIPTS_AND_SPAWN: Mutex<()> = Mutex::new(());

const SHADOW: &CStr = c"/etc/shadow";
const SYSLOG: &CStr = c"/dev/log";

/// Makes `command` see each file at the path paired with it, in user and mount
/// namespaces of its own. The real files are neither read nor changed, and the
/// module under test needs no hook for it.
fn replace_files(command: &mut Command, files: &[(&Path, &'static CStr)]) {
    let files: Vec<_> = files
        .iter()
        .map(|(file, target)| (CString::new(file.as_os_str().as_bytes()).unwrap(), *target))
        .collect();
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let uid_map = format!("{uid} {uid} 1");
    let gid_map = format!("{gid} {gid} 1");

    fn write_proc(path: &CStr, data: &[u8]) -> io::Result<()> {
        unsafe {
            let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
            if fd < 0 || libc::write(fd, data.as_ptr().cast(), data.len()) != data.len() as isize {
                return Err(io::Error::last_os_error());
            }
            libc::close(fd);
        }
        Ok(())
    }

    // SAFETY: the closure only makes system calls and does not allocate.
    unsafe {
        command.pre_exec(move || {
            if libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) != 0 {
                return Err(io::Error::last_os_error());
            }
            write_proc(c"/proc/self/setgroups", b"deny")?;
            write_proc(c"/proc/self/uid_map", uid_map.as_bytes())?;
            write_proc(c"/proc/self/gid_map", gid_map.as_bytes())?;
            for (file, target) in &files {
                let mounted = libc::mount(
                    file.as_ptr(),
                    target.as_ptr(),
                    ptr::null(),
                    libc::MS_BIND,
                    ptr::null(),
                );
                if mounted != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

/// Some systems forbid unprivileged user namespaces, or lack the target. The
/// unit tests in decide.rs still cover the decision on /etc/shadow there.
fn can_replace(target: &'static CStr) -> bool {
    let mut command = Command::new("true");
    replace_files(&mut command, &[(Path::new("/dev/null"), target)]);
    let _guard = SCRIPTS_AND_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
    match command.status() {
        Ok(status) => status.success(),
        Err(error) => {
            eprintln!("SKIPPED: cannot replace {target:?} in a namespace: {error}");
            false
        }
    }
}

struct Case<'a> {
    name: &'a str,
    password: &'a str,
    /// Shell run by the fake face-auth, after it has written `helper-ran`.
    helper: &'a str,
    timeout: u64,
    module: PathBuf,
    preauth: &'a str,
    host_env: &'a [(&'a str, &'a str)],
    /// Contents of /etc/shadow, with USER for the test account. `None` leaves
    /// the real one, which the tests have no permission to read.
    shadow: Option<&'a str>,
    /// Whether the test account has a stored password.
    stored: bool,
    /// Shell run by the fake systemd-creds, after it has written `decrypt-ran`
    /// and `decrypt-args`. Empty means that the program does not exist.
    decrypt: &'a str,
    /// Collects what is sent to the system log, which then never sees it.
    capture_syslog: bool,
}

struct Outcome {
    dir: TempDir,
    auth: c_int,
    setcred: c_int,
    elapsed: Duration,
    sigchld_ignored: bool,
    /// Empty unless `capture_syslog` was set.
    syslog: String,
}

impl Outcome {
    fn wrote(&self, marker: &str) -> bool {
        self.dir.0.join(marker).exists()
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.dir.0.join(file)).unwrap()
    }
}

impl<'a> Case<'a> {
    fn new(name: &'a str, password: &'a str, helper: &'a str) -> Self {
        Case {
            name,
            password,
            helper,
            timeout: 15,
            module: module_path(),
            preauth: "pam_permit.so",
            host_env: &[],
            shadow: None,
            stored: false,
            decrypt: "",
            capture_syslog: false,
        }
    }

    /// A match for an account with a stored password.
    fn stored(name: &'a str, decrypt: &'a str) -> Self {
        Case {
            stored: true,
            decrypt,
            ..Case::new(name, "", "exit 0")
        }
    }

    fn run(self) -> Outcome {
        let dir = TempDir::new(self.name);
        let root = dir.0.display();
        let confdir = dir.0.join("pam.d");
        fs::create_dir(&confdir).unwrap();

        // The installed block, with only the scratch settings added and faillock
        // replaced: it needs root-owned state.
        fs::write(
            confdir.join("authface-test"),
            format!(
                "auth requisite pam_nologin.so\n\
                 auth requisite pam_shells.so\n\
                 auth requisite {preauth}\n\
                 auth [success=1 auth_err=die default=ignore] {module} helper={root}/helper timeout={timeout} \
                 decryptor={root}/decrypt password_dir={root}/store\n\
                 auth substack system-login\n\
                 auth optional pam_exec.so expose_authtok {root}/after\n",
                preauth = self.preauth,
                module = self.module.display(),
                timeout = self.timeout,
            ),
        )
        .unwrap();
        // Like pam_faillock authfail in the real file, a failure here ends the
        // stack it is in.
        fs::write(
            confdir.join("system-login"),
            format!("auth requisite pam_exec.so expose_authtok {root}/check-password\n"),
        )
        .unwrap();

        if self.stored {
            let store = dir.0.join("store").join(account_name().to_str().unwrap());
            fs::create_dir_all(&store).unwrap();
            fs::write(store.join("password.cred"), "encrypted").unwrap();
        }

        // A file, not a pipe: a helper that survived would hold a pipe open, and
        // waiting for its end would hide the survivor.
        let log = fs::File::create(dir.0.join("log")).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["transaction_child", "--exact", "--nocapture"])
            .env(CHILD_DIR, &dir.0)
            .env(CHILD_PASSWORD, self.password)
            .envs(self.host_env.iter().copied())
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log);
        let shadow_file = dir.0.join("shadow");
        let syslog_file = dir.0.join("syslog");
        let mut replaced = Vec::new();
        if let Some(shadow) = self.shadow {
            let user = account_name();
            fs::write(&shadow_file, shadow.replace("USER", user.to_str().unwrap())).unwrap();
            replaced.push((shadow_file.as_path(), SHADOW));
        }
        let syslog = self.capture_syslog.then(|| {
            replaced.push((syslog_file.as_path(), SYSLOG));
            let socket = UnixDatagram::bind(&syslog_file).unwrap();
            socket.set_nonblocking(true).unwrap();
            socket
        });
        if !replaced.is_empty() {
            replace_files(&mut command, &replaced);
        }

        let mut child = {
            let _guard = SCRIPTS_AND_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
            write_script(
                &dir.0.join("helper"),
                &format!("cd {root}\n: > helper-ran\n{}", self.helper),
            );
            write_script(
                &dir.0.join("check-password"),
                &format!(": > {root}/password-marker\n[ \"$(tr -d '\\000')\" = secret ]"),
            );
            write_script(
                &dir.0.join("after"),
                &format!(": > {root}/after-marker\ntr -d '\\000' > {root}/after-token"),
            );
            if !self.decrypt.is_empty() {
                write_script(
                    &dir.0.join("decrypt"),
                    &format!(
                        "cd {root}\n: > decrypt-ran\nprintf %s \"$*\" > decrypt-args\n{}",
                        self.decrypt
                    ),
                );
            }
            command.spawn().unwrap()
        };
        let status = child.wait().unwrap();
        assert!(
            status.success(),
            "PAM host failed: {}",
            fs::read_to_string(dir.0.join("log")).unwrap()
        );

        // The host has exited, so all it sent is queued.
        let mut messages = String::new();
        if let Some(socket) = syslog {
            let mut buffer = [0; 4096];
            while let Ok(len) = socket.recv(&mut buffer) {
                messages.push_str(&String::from_utf8_lossy(&buffer[..len]));
                messages.push('\n');
            }
        }

        let result = fs::read_to_string(dir.0.join("result")).unwrap();
        let values: HashMap<&str, &str> =
            result.lines().filter_map(|l| l.split_once('=')).collect();
        Outcome {
            auth: values["auth"].parse().unwrap(),
            setcred: values["setcred"].parse().unwrap(),
            elapsed: Duration::from_millis(values["elapsed_ms"].parse().unwrap()),
            sigchld_ignored: values["sigchld_ignored"].parse().unwrap(),
            syslog: messages,
            dir,
        }
    }
}

#[test]
fn face_match_logs_in() {
    let out = Case::new("match", "", "exit 0").run();
    assert_eq!(out.auth, PAM_SUCCESS);
    assert!(out.wrote("helper-ran"));
    assert!(!out.wrote("password-marker"));
    assert!(out.wrote("after-marker"));
    assert_eq!(out.setcred, PAM_SUCCESS);
    assert!(!out.sigchld_ignored);
}

#[test]
fn no_match_is_rejected_without_password_check() {
    let out = Case::new("no-match", "", "exit 1").run();
    assert_eq!(out.auth, PAM_AUTH_ERR);
    assert!(out.wrote("helper-ran"));
    assert!(!out.wrote("password-marker"));
}

#[test]
fn typed_password_skips_scan() {
    let out = Case::new("typed", "secret", "exit 0").run();
    assert_eq!(out.auth, PAM_SUCCESS);
    assert!(!out.wrote("helper-ran"));
    assert!(out.wrote("password-marker"));
    assert!(out.wrote("after-marker"));
    assert_eq!(out.setcred, PAM_SUCCESS);
}

#[test]
fn wrong_password_fails() {
    let out = Case::new("wrong", "nope", "exit 0").run();
    assert_ne!(out.auth, PAM_SUCCESS);
    assert!(!out.wrote("helper-ran"));
    assert!(out.wrote("password-marker"));
    // `substack` lets later modules such as pam_kwallet5 run after a failure.
    // The login fails all the same.
    assert!(out.wrote("after-marker"));
}

#[test]
fn setup_error_reaches_password_check() {
    let out = Case::new("setup-error", "", "exit 2").run();
    assert_ne!(out.auth, PAM_SUCCESS);
    assert!(out.wrote("helper-ran"));
    assert!(out.wrote("password-marker"));
}

#[test]
fn no_verdict_is_rejected_when_the_account_has_a_password() {
    if !can_replace(SHADOW) {
        return;
    }
    for (name, helper, hash) in [
        ("exit-2", "exit 2", "$y$fake"),
        ("exit-2-locked", "exit 2", "!"),
        ("crash", "kill -9 $$", "$y$fake"),
        ("timeout", "sleep 30", "$y$fake"),
    ] {
        let shadow = format!("USER:{hash}:20000::::::\n");
        let out = Case {
            timeout: 1,
            shadow: Some(&shadow),
            ..Case::new(name, "", helper)
        }
        .run();
        assert_eq!(out.auth, PAM_AUTH_ERR, "{name}");
        assert!(out.wrote("helper-ran"), "{name}");
        assert!(!out.wrote("password-marker"), "{name}");
    }
}

#[test]
fn no_verdict_reaches_password_check_when_no_password_is_known() {
    if !can_replace(SHADOW) {
        return;
    }
    for (name, shadow) in [
        ("empty-hash", "USER::20000::::::\n"),
        ("no-entry", "someone-else:$y$fake:20000::::::\n"),
    ] {
        let out = Case {
            shadow: Some(shadow),
            ..Case::new(name, "", "exit 2")
        }
        .run();
        assert!(out.wrote("helper-ran"), "{name}");
        assert!(out.wrote("password-marker"), "{name}");
    }
}

#[test]
fn known_password_does_not_affect_typed_password_or_match() {
    if !can_replace(SHADOW) {
        return;
    }
    let shadow = Some("USER:$y$fake:20000::::::\n");
    let typed = Case {
        shadow,
        ..Case::new("typed-known", "secret", "exit 2")
    }
    .run();
    assert_eq!(typed.auth, PAM_SUCCESS);
    assert!(!typed.wrote("helper-ran"));
    assert!(typed.wrote("password-marker"));

    let matched = Case {
        shadow,
        ..Case::new("match-known", "", "exit 0")
    }
    .run();
    assert_eq!(matched.auth, PAM_SUCCESS);
    assert!(!matched.wrote("password-marker"));
}

#[test]
fn hanging_helper_is_killed() {
    // Like face-auth running getent, the helper has a child of its own.
    let out = Case {
        timeout: 1,
        ..Case::new(
            "hang",
            "",
            "echo $$ > helper-pid\nsleep 30 &\necho $! > sleep-pid\nwait",
        )
    }
    .run();
    assert_ne!(out.auth, PAM_SUCCESS);
    assert!(out.elapsed >= Duration::from_secs(1), "{:?}", out.elapsed);
    assert!(out.elapsed < Duration::from_secs(5), "{:?}", out.elapsed);
    assert!(out.wrote("password-marker"));

    let helper = PathBuf::from("/proc").join(out.read("helper-pid").trim());
    assert!(!helper.exists(), "the helper was not killed and reaped");
    // Init reaps the orphaned grandchild, which can take a moment.
    let sleeper = PathBuf::from("/proc").join(out.read("sleep-pid").trim());
    let deadline = Instant::now() + Duration::from_secs(2);
    while sleeper.exists() {
        assert!(Instant::now() < deadline, "the helper's child survived");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn ignored_sigchld_still_works() {
    let out = Case {
        host_env: &[(CHILD_IGNORE_SIGCHLD, "1")],
        ..Case::new("sigchld", "", "exit 0")
    }
    .run();
    assert_eq!(out.auth, PAM_SUCCESS);
    assert!(out.wrote("helper-ran"));
    assert!(out.sigchld_ignored);
}

#[test]
fn missing_module_keeps_passwords_working() {
    let out = Case {
        module: PathBuf::from("/nonexistent/pam_authface.so"),
        ..Case::new("missing", "secret", "exit 0")
    }
    .run();
    assert_eq!(out.auth, PAM_SUCCESS);
    assert!(out.wrote("password-marker"));
}

#[test]
fn locked_account_is_never_scanned() {
    let out = Case {
        preauth: "pam_deny.so",
        ..Case::new("locked", "", "exit 0")
    }
    .run();
    assert_ne!(out.auth, PAM_SUCCESS);
    assert!(!out.wrote("helper-ran"));
    assert!(!out.wrote("password-marker"));
}

#[test]
fn helper_environment_is_clean() {
    let out = Case {
        host_env: &[("LD_PRELOAD", ""), ("RUST_LOG", "trace")],
        ..Case::new(
            "environment",
            "",
            "env > environment\nreadlink /proc/$$/fd/* > descriptors\n\
             [ ! -e /proc/$$/fd/57 ] || : > leaked-fd",
        )
    }
    .run();
    let environment = out.read("environment");
    let has = |name: &str| {
        environment
            .lines()
            .any(|line| line.split('=').next() == Some(name))
    };
    assert!(has("PAM_USER"), "{environment}");
    assert!(!has("PAM_RHOST"), "{environment}");
    assert!(!has("LD_PRELOAD"), "{environment}");
    assert!(!has("RUST_LOG"), "{environment}");
    assert!(!has(CHILD_PASSWORD), "{environment}");

    assert!(!out.wrote("leaked-fd"), "{}", out.read("descriptors"));
    let descriptors = out.read("descriptors");
    let mut descriptors = descriptors.lines();
    assert_eq!(descriptors.next(), Some("/dev/null"));
    assert_eq!(descriptors.next(), Some("/dev/null"));
}

#[test]
fn remote_host_reaches_helper() {
    let out = Case {
        host_env: &[(CHILD_RHOST, "203.0.113.5")],
        ..Case::new("rhost", "", "printf %s \"$PAM_RHOST\" > rhost; exit 2")
    }
    .run();
    assert_eq!(out.read("rhost"), "203.0.113.5");
}

#[test]
fn match_hands_over_stored_password() {
    let out = Case::stored("handover", r#"printf %s ' s3 crët\n%s" '"#).run();
    assert_eq!(out.auth, PAM_SUCCESS);
    assert_eq!(out.read("after-token"), r#" s3 crët\n%s" "#);
    assert!(!out.wrote("password-marker"));
}

#[test]
fn decryptor_gets_the_credential_name() {
    let out = Case::stored("decrypt-args", "printf s3cret").run();
    let user = account_name().into_string().unwrap();
    let store = out.dir.0.join("store").display().to_string();
    assert_eq!(
        out.read("decrypt-args"),
        format!("decrypt --name=authface-{user} {store}/{user}/password.cred -")
    );
}

#[test]
fn nothing_stored_changes_nothing() {
    let out = Case {
        stored: false,
        ..Case::stored("nothing-stored", "printf s3cret")
    }
    .run();
    assert_eq!(out.auth, PAM_SUCCESS);
    assert!(!out.wrote("decrypt-ran"));
    assert_eq!(out.read("after-token"), "");
}

#[test]
fn stored_password_needs_a_match() {
    for (name, helper) in [("stored-exit-1", "exit 1"), ("stored-exit-2", "exit 2")] {
        let out = Case {
            helper,
            ..Case::stored(name, "printf s3cret")
        }
        .run();
        assert_ne!(out.auth, PAM_SUCCESS, "{name}");
        assert!(out.wrote("helper-ran"), "{name}");
        assert!(!out.wrote("decrypt-ran"), "{name}");
    }
}

#[test]
fn typed_password_ignores_stored_one() {
    let out = Case {
        password: "secret",
        ..Case::stored("typed-stored", "printf s3cret")
    }
    .run();
    assert_eq!(out.auth, PAM_SUCCESS);
    assert!(!out.wrote("decrypt-ran"));
    assert_eq!(out.read("after-token"), "secret");
}

#[test]
fn failed_decryption_still_logs_in() {
    for (name, decrypt) in [
        ("decrypt-fails", "exit 1"),
        ("decrypt-prints-and-fails", "printf s3cret; exit 1"),
        ("decrypt-prints-nothing", "exit 0"),
        ("decrypt-prints-512", "printf %0512d 0"),
        ("decrypt-prints-513", "printf %0513d 0"),
        ("decrypt-prints-nul", "printf 'a\\000b'"),
        ("decrypt-missing", ""),
    ] {
        let out = Case::stored(name, decrypt).run();
        assert_eq!(out.auth, PAM_SUCCESS, "{name}");
        assert_eq!(out.wrote("decrypt-ran"), !decrypt.is_empty(), "{name}");
        assert_eq!(out.read("after-token"), "", "{name}");
    }
}

#[test]
fn longest_password_is_handed_over() {
    let out = Case::stored("decrypt-prints-511", "printf %0511d 0").run();
    assert_eq!(out.auth, PAM_SUCCESS);
    assert_eq!(out.read("after-token"), "0".repeat(511));
}

#[test]
fn hanging_decryptor_is_killed() {
    let out = Case::stored(
        "decrypt-hangs",
        "echo $$ > decrypt-pid\nprintf s3cret\nsleep 60",
    )
    .run();
    assert_eq!(out.auth, PAM_SUCCESS);
    assert_eq!(out.read("after-token"), "");
    // The whole budget, reaping included. The decryptor itself gets 2.5 s of it.
    assert!(out.elapsed < Duration::from_secs(3), "{:?}", out.elapsed);
    let decryptor = PathBuf::from("/proc").join(out.read("decrypt-pid").trim());
    assert!(
        !decryptor.exists(),
        "the decryptor was not killed and reaped"
    );
}

#[test]
fn stored_password_is_not_logged() {
    if !can_replace(SYSLOG) {
        return;
    }
    let user = account_name().into_string().unwrap();
    let handed_over = Case {
        capture_syslog: true,
        ..Case::stored("not-logged", "printf s3cret")
    }
    .run();
    // Otherwise there was nothing to leak, or no log to see it in.
    assert_eq!(handed_over.read("after-token"), "s3cret");
    let expected = format!("face match for user {user}");
    assert!(
        handed_over.syslog.contains(&expected),
        "{}",
        handed_over.syslog
    );

    let failed = Case {
        capture_syslog: true,
        ..Case::stored("failure-not-logged", "printf s3cret; exit 1")
    }
    .run();
    let expected =
        format!("stored password for user {user} not used: the decryptor exited with an error");
    assert!(failed.syslog.contains(&expected), "{}", failed.syslog);

    for out in [handed_over, failed] {
        assert!(!out.syslog.contains("s3cret"), "{}", out.syslog);
        assert!(!out.read("log").contains("s3cret"));
    }
}
