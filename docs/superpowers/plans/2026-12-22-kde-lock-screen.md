# KDE Lock Screen Face Unlock Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The KDE lock screen scans for the user's face by itself and unlocks on a match.

**Architecture:** KDE runs a PAM service, `kde-face`, as the user. It calls `face-auth --ask`, which connects to a systemd socket; systemd starts a sandboxed root `face-auth --serve` for that connection, which scans for the connecting user and answers with one byte.

**Tech Stack:** Rust (std, `libc`), systemd socket activation, Linux-PAM (`pam_exec`), bash.

**Spec:** `docs/superpowers/specs/2026-12-22-kde-lock-screen-design.md`

## Global Constraints

- Password unlock never becomes slower or stops working. The `kde` PAM file is never touched.
- Only an explicit match byte unlocks. Every other outcome is a failure.
- The scanned account comes only from `SO_PEERCRED`. The server reads nothing from the client.
- The server refuses unless that user owns the active, local session on `seat0`.
- Every way of ending a scan runs normal cleanup, so the infrared light is restored. No `process::exit` while a camera is open.
- Limits: server 15 s (systemd), client 20 s, pause after "no verdict" 5 s.
- No new crate dependencies. PAM mode and `--verify` keep their behaviour and exit codes.
- Tests never touch the real `/etc`, `/run`, systemd, camera or lock screen. No task runs `sudo`.
- Never build in `target/` while `tests/deploy-test.sh` runs.
- Work on branch `feat/kde-lock-screen`, created from `feat/kwallet-unlock`.

## Review Focus

1. The password unlocks during a scan: the scan ends and the light goes off, also if the lock screen process is killed (Tasks 1 and 2).
2. No camera or no enrolled face: no scan loop every second and no message on the lock screen (Task 2).
3. Two scans overlap after a quick retry: the second waits for the camera instead of failing at once (Task 1).
4. Another user is logged in but switched away, or connected over SSH: refused (Task 1).
5. Reinstalling with a `kde-face` file somebody else wrote: left alone and reported (Task 3).

---

### Task 1: The root side, `face-auth --serve`

**Files:**
- Create: `crates/face-auth/src/serve.rs`, `crates/face-auth/src/protocol.rs`
- Modify: `crates/face-auth/src/main.rs`, `crates/face-auth-core/src/lib.rs`, `crates/face-auth-core/src/user.rs`

**Interfaces:**
- Produces `protocol::Verdict { Match, NoMatch, NoVerdict }` with `to_byte(self) -> u8` (`b'Y'`, `b'N'`, `b'E'`) and `from_byte(u8) -> Option<Verdict>`; `protocol::SOCKET: &str = "/run/face-auth.sock"`.
- Produces `FaceAuth::authenticate_scan_until(&mut self, user: &str, duration_ms: u64, interval_ms: u64, stop: &dyn Fn() -> bool) -> Result<Option<bool>>`: `Ok(None)` when stopped. `authenticate_scan` becomes a wrapper whose `stop` is always false.
- Produces `user::lookup_uid(uid: u32) -> Result<UserInfo>`: through `getent passwd <uid>`; the returned uid must equal the argument and the name must pass `validate_username`.
- Produces `serve::answer(conn: &UnixStream, active: &dyn Fn(u32) -> bool, scan: &mut dyn FnMut(u32, &dyn Fn() -> bool) -> Verdict)`.
- Produces `serve::owns_active_session(session: &str, uid: u32) -> bool`, given the output of `loginctl show-session <id> -p User -p Remote -p Class -p State`.

- [ ] **Step 1: Write the failing tests** in `serve.rs`, `protocol.rs` and `user.rs`

| Test | Setup | Assertions |
|---|---|---|
| `scans_the_connecting_user` | socket pair; client writes `root\n0\n` | `scan` gets the test's own uid; client reads exactly `Y` |
| `refuses_without_active_session` | `active` returns false | `scan` never called; client reads `E` |
| `stops_when_client_leaves` | client dropped during `scan` | `stop()` turns true within 200 ms; no panic, no SIGPIPE |
| `stops_on_sigterm` | stop flag set | `stop()` is true |
| `active_session_rules` | `User=1000 Remote=no Class=user State=active`, one per line | true for 1000; false for uid 1001, `Remote=yes`, `Class=greeter`, `State=online`, a missing field, empty output |
| `unknown_bytes_are_not_verdicts` | all 256 bytes | only `Y`, `N`, `E` parse |
| `uid_lookup` | own uid; 4294967294 | own name; error |

- [ ] **Step 2: Run** `cargo test -p face-auth -p face-auth-core`. Expected: compile errors for the missing items.
- [ ] **Step 3: Implement.**
  - `stop` is: SIGTERM received (handler sets an `AtomicBool`), or `poll` on the connection reports `POLLHUP`/`POLLRDHUP`/`POLLERR`. The core checks it before each frame and after a capture error.
  - Order: install the SIGTERM handler, read the peer uid, check the session (`/usr/bin/loginctl show-seat seat0 -p ActiveSession --value`, then `show-session`), take the lock, load configuration with `load_for_auth`, scan, close the camera, then answer.
  - Lock: `flock` on `/run/face-auth/scan.lock`, tried every 100 ms for up to 6 s, giving up when `stop()` is true.
  - The connection is standard input. If it is not a Unix socket, or the process is not root, exit 2 before anything else.
  - Exactly one line per request on stderr, for the journal: `face match for user X`, `no face match for user X`, `scan for user X stopped`, or `no face verdict for user X: <reason>`. Do not write the GNOME status file.
- [ ] **Step 4: Run** the same tests plus `cargo test -p pam-authface`. Expected: all pass, with `tests/exit_codes.rs` unchanged.
- [ ] **Step 5: Commit** `feat: scan for the lock screen in a root service`

### Task 2: The user side, `face-auth --ask`

**Files:**
- Create: `crates/face-auth/src/ask.rs`, `crates/face-auth/tests/ask.rs`
- Modify: `crates/face-auth/src/main.rs`

**Interfaces:**
- Consumes `protocol::{Verdict, SOCKET}`.
- Produces `ask::ask(socket: &Path, timeout: Duration) -> Verdict` and `ask::exit_code(Verdict) -> i32`: 0, 1, 2.
- Produces the command `face-auth --ask`, with no further arguments and no environment settings.

- [ ] **Step 1: Write the failing tests**, with a listener in a temporary directory

| Test | Server does | `ask` returns |
|---|---|---|
| `match_is_a_match` | sends `Y`, closes | `Match` |
| `no_match` | sends `N` | `NoMatch` |
| `everything_else_is_no_verdict` | closes at once; sends `E`; `y`; `\0`; `YN`; no socket file; a file without a listener | `NoVerdict` each time |
| `silent_server_times_out` | accepts, sends nothing; timeout 300 ms | `NoVerdict` in under 1 s |
| `exit_codes` | none | 0, 1, 2 |
| `client_dies_with_its_parent` | a parent process starts the client, then gets SIGKILL | the server sees the connection close within 1 s |

- [ ] **Step 2: Run** `cargo test -p face-auth`. Expected: compile errors for `ask`.
- [ ] **Step 3: Implement.** Read until end of file, at most 2 bytes; only a lone `Y` is a match. The timeout covers the whole exchange. At start call `prctl(PR_SET_PDEATHSIG, SIGTERM)`, then exit 2 if the parent is already gone. On `NoVerdict`, `main` sleeps 5 s before exiting 2. Print nothing.
- [ ] **Step 4: Run** `cargo test -p face-auth`. Expected: pass.
- [ ] **Step 5: Commit** `feat: let the lock screen ask for a face scan`

### Task 3: Units, PAM file, installer and docs

**Files:**
- Create: `systemd/face-auth.socket`, `systemd/face-auth@.service`, `pam/kde-face`, `pam/lock-screen.sh`, `tests/lock-screen-test.sh`
- Modify: `deploy.sh`, `uninstall.sh`, `tests/deploy-test.sh`, `README.md`, `CHANGELOG.md`

**Interfaces:**
- Consumes `face-auth --serve` and `face-auth --ask`.
- Produces `pam/lock-screen.sh install|remove`. Exit codes, as in `login-manager.sh`: 0 done, 1 failed, 3 nothing to do, 4 left alone because the file is not ours.

`systemd/face-auth.socket`:

```ini
[Unit]
Description=Face scans for the KDE lock screen

[Socket]
ListenStream=/run/face-auth.sock
SocketMode=0666
Accept=yes
MaxConnections=8
MaxConnectionsPerSource=2

[Install]
WantedBy=sockets.target
```

`systemd/face-auth@.service`:

```ini
[Unit]
Description=Face scan for the KDE lock screen
CollectMode=inactive-or-failed

[Service]
ExecStart=/usr/local/bin/face-auth --serve
StandardInput=socket
StandardOutput=journal
StandardError=journal
RuntimeMaxSec=15
TimeoutStopSec=3
RuntimeDirectory=face-auth
RuntimeDirectoryMode=0700
RuntimeDirectoryPreserve=yes
CapabilityBoundingSet=CAP_DAC_READ_SEARCH
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=read-only
PrivateTmp=yes
PrivateNetwork=yes
RestrictAddressFamilies=AF_UNIX
DevicePolicy=closed
DeviceAllow=char-video4linux rw
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictNamespaces=yes
RestrictRealtime=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
SystemCallArchitectures=native
```

`pam/kde-face`:

```
#%PAM-1.0
# authface-created: face unlock for the KDE lock screen. Delete this file to turn it off.
auth      required   pam_shells.so
auth      requisite  pam_nologin.so
auth      requisite  pam_faillock.so preauth
auth      required   pam_exec.so quiet /usr/local/bin/face-auth --ask
account   include    kde
password  required   pam_deny.so
session   include    kde
```

- [ ] **Step 1: Write the failing tests.** In the namespace, also cover `/usr/lib` with an overlay, for a fake `kscreenlocker_greet`, and use a fake `systemctl` that logs its arguments and can be told to fail.

| Test | Assertions |
|---|---|
| `installs_in_order` | both units in `/etc/systemd/system`; log shows `daemon-reload`, then `enable --now face-auth.socket`; at that moment `kde-face` does not exist yet; afterwards it equals `pam/kde-face`, root 0644 |
| `reinstall_changes_nothing` | second run: same snapshot, exit 0 |
| `skips_without_support` | no greeter; greeter without the text `kde-face`; no `kde` PAM file; no working `systemctl`; `selinuxenabled` succeeds: exit 3, nothing written |
| `leaves_foreign_file` | `kde-face` without our marker, or a symlink, or one in `/usr/lib/pam.d`: exit 4, unchanged, deploy prints a warning and succeeds |
| `socket_failure_means_no_pam_file` | `enable` fails: exit 1, `kde-face` absent, deploy warns that password unlock is unchanged |
| `remove_order` | `kde-face` gone before `disable --now`; units gone; `daemon-reload` last |
| `remove_leaves_foreign_file` | file unchanged, units removed, exit 4 |
| `gui_uninstall_keeps_it` | `uninstall.sh --gui` touches nothing |
| `kde_file_untouched` | checksum of `kde` equal after install and uninstall |
| `units_are_valid` | `systemd-analyze verify` on copies whose `ExecStart` exists reports nothing |

- [ ] **Step 2: Run** `bash tests/lock-screen-test.sh` and `bash tests/deploy-test.sh`. Expected: the new cases fail, the old ones pass.
- [ ] **Step 3: Implement.** The greeter is looked for as `kscreenlocker_greet` in `/usr/lib`, `/usr/libexec` and `/usr/lib/*/libexec`. The PAM file is written to a temporary file and renamed. `deploy.sh` calls the script after the binaries, models and configuration are in place; `uninstall.sh` calls it before deleting any program, and includes a failure in its "NOT finished" report.
- [ ] **Step 4: Docs.** README: behaviour table from the spec, the two accepted risks, how to turn it off, where to look (`journalctl -u 'face-auth@*'`), "not yet tested on a real lock screen", and the corrected line about the KDE lock screen. Also document that `sudo` remembers a scan for about 5 minutes and that `timestamp_timeout=0` makes it scan every time. CHANGELOG entry.
- [ ] **Step 5: Run** all four test scripts, then `cargo test --workspace --exclude face-auth-gtk`. Expected: pass.
- [ ] **Step 6: Commit** `feat: install face unlock for the KDE lock screen`

### Task 3b: Use KDE's fingerprint slot (added after the final review)

`kde-face` is off by default and replaces the password box; see "Which KDE method" in the spec. Tasks 1 and 2 stay as they are. Where this section and Task 3 differ, this section applies.

**Files:**
- Rename: `pam/kde-face` to `pam/kde-fingerprint` (same auth, account, password and session lines; first comment says that it scans the face, that it takes the place of KDE's fingerprint method, and that deleting the file turns it off)
- Modify: `pam/lock-screen.sh`, `deploy.sh`, `uninstall.sh`, `tests/lock-screen-test.sh`, `tests/deploy-test.sh`, `crates/face-auth/tests/ask.rs`, `README.md`, `CHANGELOG.md`

- [ ] **Step 1: Change the tests first**

| Test | Assertions |
|---|---|
| all existing cases | same behaviour with `/etc/pam.d/kde-fingerprint`; nothing named `kde-face` is ever written |
| `vendor_file_is_normal` | KDE's own `/usr/lib/pam.d/kde-fingerprint` does not block the install, is unchanged after install and uninstall, and is in effect again after uninstall |
| `foreign_file_blocks` | a `kde-fingerprint` in `/etc/pam.d` without our marker (as Fedora packages it), or a symlink: exit 4, unchanged, clear warning, deploy succeeds |
| `fingerprint_software_blocks` | `pam_fprintd.so` in a PAM module directory, or `net.reactivated.Fprint.service` in `/usr/share/dbus-1/system-services`: exit 4, nothing written, message says why; an earlier install of ours stays as it is and the message says how to free the slot |
| `skips_without_support` | the greeter does not contain `kde-fingerprint`: exit 3 with a reason |

- [ ] **Step 2: Run them.** Expected: the changed cases fail.
- [ ] **Step 3: Implement.** Search the greeter for `kde-fingerprint` the way `kde-face` is searched now.
- [ ] **Step 4: Docs.** README and CHANGELOG describe this behaviour, including the misleading hint, the fingerprint reader limit and what to do when one is added later. Also state: the session check is by user, so the same user over SSH can start a scan and learn its result, but not unlock anything; and `scan_duration_ms` above about 10 s is cut off by the 15 s limit.
- [ ] **Step 5:** In `crates/face-auth/tests/ask.rs`, print the "SKIPPED" message on every skip path.
- [ ] **Step 6: Run** the lock screen and deploy tests, and `cargo test -p face-auth`. Commit `fix: use KDE's fingerprint slot for face unlock`.

### Task 4: On the laptop, with the user

- [ ] **Step 1:** The user runs `sudo ./deploy.sh`. Check the socket is active, `face-auth --ask` exits 0 with a face in view, and time it. Then `systemd-analyze security face-auth@.service`.
- [ ] **Step 2:** `/usr/lib/kscreenlocker_greet --testing`, session not locked: does it close on a match without a key press; does a typed password end the scan and turn the light off?
- [ ] **Step 3:** If either answer is no, stop and return to the design with the user.
- [ ] **Step 4:** Real lock, with a second way in ready (another TTY, logged in): face; covered camera, then password; password during a scan; after suspend.
- [ ] **Step 5:** Check the journal: one line per scan, no errors, and no scans after the unlock. Check that the light setting reads "off".
- [ ] **Step 6:** Replace "not yet tested" in the README and commit.
