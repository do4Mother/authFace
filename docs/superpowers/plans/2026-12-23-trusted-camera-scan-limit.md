# Trusted Camera and Scan Limit Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Use only the built-in camera, and pause face unlock for 10 minutes after 5 failed scans.

**Architecture:** A `trust` module reads from sysfs whether an open camera is on a hardwired port. A `limit` module keeps one small locked file per account in `/run/face-auth`. Both are enforced inside `FaceAuth`, so that the lock screen, login and `sudo` cannot differ.

**Tech Stack:** Rust, `libc`, sysfs.

**Spec:** `docs/superpowers/specs/2026-12-23-trusted-camera-scan-limit-design.md`

## Global Constraints

- 5 failed scans in a row; 10 minutes (600 s) from the last failure.
- Any fault ends in "ask for the password", never in a match.
- A pause gives exit code 2 or `NoVerdict`, never a failed password.
- `allow_external_camera` counts only from `/etc/face-auth.toml` during a login.
- No new crate dependencies. No change to PAM files or systemd units.
- Tests never touch the real `/run/face-auth`, `/etc` or camera.
- Work on branch `feat/trusted-camera`, created from `main`. Commit the spec and this plan first.

## Review Focus

1. A scan cancelled right after the first non-matching picture, again and again: every one counts (Task 2).
2. A camera behind an external hub that calls it "fixed": refused (Task 1).
3. A fake camera with a lower `/dev/video` number than the real one: skipped, and the built-in one is still used (Task 1).
4. The clock is changed during a pause: no effect (Task 2).
5. A damaged count file: refused with a message that says how to clear it, not refused forever without a reason (Task 2).

---

### Task 1: Use only a built-in camera

**Files:**
- Create: `crates/face-auth-core/src/trust.rs`
- Modify: `crates/face-auth-core/src/{lib,capture,config,error}.rs`, `config/face-auth.toml.example`, `README.md`, `CHANGELOG.md`
- Modify callers: `crates/face-auth-gtk/src/main.rs`, `crates/face-auth-core/examples/{bench,detect-camera}.rs`

**Interfaces:**
- Produces: `trust::is_built_in(device: &Path) -> bool`, for the canonical sysfs directory of a video device's parent.
- Produces: `Camera::is_built_in(&self) -> bool`: looks up its own open descriptor (`fstat`, then `/sys/dev/char/<major>:<minor>/device`), not its path.
- Produces: `FaceAuthConfig.allow_external_camera: Option<bool>`, `allow_external_camera(&self) -> bool` (default false).
- Produces: `FaceAuthConfig::open_camera(&self) -> Result<Camera>`: the only way `FaceAuth` opens a camera.
- Changes: `enumerate_ir_cameras(allow_external: bool)`, `detect_ir_camera(allow_external: bool)`, `is_ir_capture_device(path: &str, allow_external: bool)`.
- Produces: `FaceAuthError::ExternalCamera { device: String }`: `<device> is not a built-in camera; to use it anyway, set allow_external_camera = true in /etc/face-auth.toml`.
- `FaceAuthError::NoCamera` becomes `no built-in infrared camera found; to use an external one, set allow_external_camera = true in /etc/face-auth.toml`.

**The rule:** walk up from the device to the USB device directly below a root hub (its parent directory is named `usb` and digits). Built in means that the `port/connect_type` of this device **and of every USB device between it and the camera** is `hardwired`. No such USB device, no such file, or any other value: not built in.

- [ ] **Step 1: Write the failing tests** in `trust.rs`, on a directory tree in a temporary folder.

| Test | Device path below the tree; `connect_type` | Built in |
|---|---|---|
| `hardwired_port` | `pci0/usb1/1-1/1-1:1.2`; `hardwired` | yes |
| `behind_an_internal_hub` | `pci0/usb1/1-2/1-2.3/1-2.3:1.0`; both hardwired | yes |
| `socket_on_an_internal_hub` | the same; `1-2` hardwired, `1-2.3` anything else | no |
| `pluggable_port` | `hotplug` | no |
| `external_hub_cannot_vouch` | `usb3/3-1/3-1.2/3-1.2:1.0`; `3-1` hotplug, `3-1.2` hardwired and `removable` = `fixed` | no |
| `unknown_or_missing` | `unknown`, `not used`, empty, no file | no |
| `virtual_camera` | `virtual/video4linux/video9` | no |

- [ ] **Step 2: Write the failing tests** in `config.rs`: `external_cameras_are_off_by_default`, and `user_overlay_cannot_allow_external_cameras` (an overlay with `Some(true)` leaves the system value at false).

- [ ] **Step 3:** Run `cargo test --release -p face-auth-core`. Expected: does not compile.

- [ ] **Step 4: Implement.** `open_camera` uses the configured device, or else the first one detected, and returns `NoCamera` if there is none, instead of falling back to `/dev/video0`. It checks `is_built_in` on the opened camera, also when `/etc` names the device, because device numbers can change. Remove `authenticate_once` and `capture_ir_frame` if nothing calls them. `detect-camera` prints `built in: yes` or `no` for each device.

- [ ] **Step 5:** Run the tests again, `CARGO_TARGET_DIR=target/gtk cargo check -p face-auth-gtk`, and `cargo run --release -p face-auth-core --example detect-camera`. Expected: all pass; on the reference laptop `/dev/video2` is `built in: yes`.

- [ ] **Step 6:** Run `grep -rn 'Camera::open(' crates --include='*.rs'`. Expected: only `capture.rs`, `config.rs`, the GUI preview and examples.

- [ ] **Step 7:** Document the setting in the example file, the README (configuration, troubleshooting for the error text, known limitations) and the CHANGELOG. Commit `feat: use only a built-in camera`.

### Task 2: Pause after 5 failed scans

**Files:**
- Create: `crates/face-auth-core/src/limit.rs`
- Modify: `crates/face-auth-core/src/{lib,error}.rs`, `crates/face-auth/src/{main,serve}.rs`, `README.md`, `CHANGELOG.md`

**Interfaces:**
- Produces: `pub const LIMIT_DIR: &str = "/run/face-auth"`, `MAX_FAILURES: u32 = 5`, `PAUSE_SECS: u64 = 600`.
- Produces: `ScanLimit::new(dir: &Path, user: &str) -> Result<ScanLimit>`: checks the user name with `validate_username`, creates `dir` as 0700 if it is missing, and uses the file `<dir>/<user>.failures`, mode 0600, opened with `O_NOFOLLOW`.
- Produces: `check(&self, now: u64) -> Result<()>`, `failed(&self, now: u64) -> Result<u32>` (the new count), `clear(&self) -> Result<()>`.
- Produces: `limit::now() -> Result<u64>`: seconds from `CLOCK_BOOTTIME`, which runs on during sleep and cannot be set.
- Produces: `Attempt::new(limit: Option<&ScanLimit>)` and `Attempt::judged(&mut self, matched: bool, now: u64) -> Result<()>`: the first non-match calls `failed`, further ones do nothing, a match calls `clear`.
- Produces: `FaceAuth::for_login(config: FaceAuthConfig, user: &str) -> Result<Self>`: checks the limit **before** loading the models, and applies it to every scan. `FaceAuth::new` stays unlimited, for enrolment and `--verify`, which need root anyway.
- Produces: `FaceAuthError::Paused { minutes: u64 }`: `face unlock is paused after 5 failed scans; use the password, or wait <minutes> min` (rounded up). `FaceAuthError::DamagedLimit { path }`: `cannot read <path>; use the password, and delete that file with sudo`.

**File contents:** `<count> <time of last failure>\n`. Every read and change holds `flock` on the file. A record at least 600 s old counts as 0. An empty or missing file is 0. Anything else that does not parse, or a time in the future, is `DamagedLimit`.

- [ ] **Step 1: Write the failing tests** in `limit.rs`.

| Test | Assertions |
|---|---|
| `fifth_failure_pauses` | 4 times `failed(100)`: `check(100)` ok; the 5th returns 5 and `check(100)` is `Paused { minutes: 10 }` |
| `pause_ends_after_ten_minutes` | 5 failures at 100: `check(699)` is `Paused { minutes: 1 }`, `check(700)` ok, and `failed(700)` returns 1 |
| `old_failures_are_forgotten` | 4 at 100, 1 at 700: returns 1 |
| `match_clears_the_count` | 4 failures, `clear`, `failed`: returns 1 |
| `accounts_are_separate` | 5 for `anna`: `check` for `ben` ok |
| `a_scan_counts_once` | one `Attempt`, `judged(false)` 10 times: count 1 |
| `a_cancelled_scan_counts` | 5 `Attempt`s, each dropped after one `judged(false)`: paused |
| `a_late_match_is_not_a_failure` | `judged(false)`, then `judged(true)`: count 0 |
| `simultaneous_scans_all_count` | 8 threads, each with its own `ScanLimit`, one failure each: the next returns 9 |
| `damaged_files_are_refused` | `x`, `5`, `-1 3`, `1 2 3`, and a time after `now`: `DamagedLimit`, and the text names the path |
| `links_are_not_followed` | the file is a symlink: error, target unchanged |
| `unwritable_directory_is_an_error` | `dir` is a file: `new` or `failed` fails |

- [ ] **Step 2:** Run `cargo test --release -p face-auth-core limit`. Expected: does not compile.

- [ ] **Step 3: Implement `limit.rs`,** then use it in `lib.rs`: call `judged` for every compared picture, before the result is returned. An error from `judged(false)` ends the scan with that error. An error from `judged(true)` is logged and the match stands.

- [ ] **Step 4:** Use `FaceAuth::for_login` in `main.rs` (PAM mode) and `serve.rs`. `--verify` keeps `new`. Add a test in `lib.rs`, `a_paused_account_is_refused_before_loading_models`: a private constructor that takes the limit directory, with model paths that do not exist, returns `Paused`.

- [ ] **Step 5:** Run `cargo test --release --workspace --exclude face-auth-gtk`, and in parallel the four scripts in `tests/`. Expected: all pass.

- [ ] **Step 6:** Document it in the README (the KDE table, exit codes, known limitations, how to clear it: `sudo rm /run/face-auth/<user>.failures`) and the CHANGELOG. Commit `feat: pause face unlock after five failed scans`.

### Task 3: Prove it on the laptop, with the user

Installing needs the user's go-ahead.

- [ ] **Step 1:** Install. The user unlocks once: accepted. No new enrolment is needed.
- [ ] **Step 2:** Another person looks at the lock screen, without pressing Enter, until scans stop. Expected in the log: 5 scans without a match, then `paused`, with no scan running.
- [ ] **Step 3:** The user looks at the camera: refused. The password unlocks at once.
- [ ] **Step 4:** After 10 minutes, or after the `rm` command, the user's face unlocks again.
- [ ] **Step 5:** If a USB webcam is at hand, plug it in and unlock: the built-in camera is still used. Otherwise state in the CHANGELOG that no external camera was tried.
- [ ] **Step 6:** Put the results in the CHANGELOG, including what was not tested.
