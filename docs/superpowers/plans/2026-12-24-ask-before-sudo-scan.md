# Ask before a sudo scan Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `sudo` shows a notification with Allow and Decline, and the camera starts only after Allow.

**Architecture:** A new module in `face-auth`, `consent.rs`, builds the question and waits for the answer from `notify-send`, which runs as the user. `main.rs` calls it for `sudo` between `FaceAuth::for_login`, which does not open the camera, and the scan. The installer turns off sudo's 5-minute memory.

**Tech Stack:** Rust (`face-auth`, `face-auth-core`), `libc`, bash. No new dependencies. `notify-send` from libnotify at run time.

**Spec:** `docs/superpowers/specs/2026-12-24-ask-before-sudo-scan-design.md`

## Global Constraints

- Work on branch `feat/ask-before-sudo`. No push, merge or install on the laptop without the user.
- Every fault ends in "ask for the password": exit 2, no camera.
- Only the output `allow` (one trailing newline permitted) together with exit 0 allows. `notify-send` also exits 0 when it is closed or cancelled.
- Time limit: 20 seconds. Stop the child with `SIGINT`: libnotify 0.8.9 then removes the notification, and with `SIGTERM` it does not (tried on Plasma 6.8.4). `SIGKILL` if it is still there after 1 second.
- Only `PAM_SERVICE` values `sudo` and `sudo-i` ask. Everything else behaves as before.
- No question and no answer counts as a failed scan.
- Never claim protection against malware in the user's account.

## Review Focus

1. A command with `\n`, `<b>` or a leading `-`: shown as typed, not interpreted. `notify-send` expands backslashes in the body. (Task 1)
2. A very long command that hides its end: start and end both stay visible. (Task 1)
3. Ctrl+C in the terminal while it asks: the question goes away, and a later click starts nothing. (Task 1)
4. No registered face, or face unlock paused: straight to the password, no pointless question. (Task 2)
5. The administrator already has their own `face-auth-timeout` file: it is kept. (Task 3)

---

### Task 1: The question and its answer

**Files:**
- Create: `crates/face-auth/src/consent.rs`, with unit tests in the file
- Modify: `crates/face-auth/src/main.rs` (`mod consent;`), `crates/face-auth-core/src/user.rs` (add `pub gid: u32` to `UserInfo`, from field 3 of the passwd line; also the constructor in its tests)

**Interfaces:**
- Produces:
  - `pub fn needed(service: Option<&str>) -> bool`
  - `pub fn ask(user: &UserInfo) -> Result<(), String>`: `Ok` only for Allow; otherwise the reason, for the log
- Internal, for the tests:
  - `fn describe(args: &[u8]) -> Option<String>`: the bytes of `/proc/<pid>/cmdline` to readable text, `None` if empty
  - `fn body(command: Option<&str>, from: &[String]) -> String`: escaped for `notify-send`
  - `fn wait(command: &mut Command, limit: Duration, gone: &dyn Fn() -> bool) -> Result<(), String>`

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn only_sudo_asks() {
    assert!(needed(Some("sudo")) && needed(Some("sudo-i")));
    for service in [None, Some(""), Some("sudo2"), Some("gdm-password"), Some("swaylock")] {
        assert!(!needed(service), "{service:?}");
    }
}

#[test]
fn the_command_is_readable() {
    assert_eq!(describe(b"sudo\0pacman\0-Syu\0").unwrap(), "sudo pacman -Syu");
    assert_eq!(describe(b"sudo\0a\nb\x1b\0").unwrap(), "sudo a b");
    // Reverses the text after it.
    assert_eq!(describe("sudo\0a\u{202e}b\0".as_bytes()).unwrap(), "sudo ab");
    assert_eq!(describe(b""), None);
}

#[test]
fn a_long_command_keeps_its_start_and_end() {
    let long = format!("sudo\0start{}end\0", "x".repeat(5000));
    let text = describe(long.as_bytes()).unwrap();
    assert!(text.starts_with("sudo start") && text.ends_with("end"));
    assert!(text.contains(" […] ") && text.chars().count() <= 200, "{text}");
}

#[test]
fn nothing_in_the_command_is_interpreted() {
    let text = body(Some(r"sudo a\nb <b> & c"), &["konsole".into(), "fi<sh".into()]);
    assert_eq!(text, "sudo a\\\\nb &lt;b&gt; &amp; c\nfrom: konsole › fi&lt;sh");
    assert!(body(None, &[]).contains("unknown command"));
}

fn answer(script: &str) -> Result<(), String> {
    wait(Command::new("sh").args(["-c", script]), Duration::from_secs(5), &|| false)
}

#[test]
fn only_allow_allows() {
    assert!(answer("echo allow").is_ok());
    for script in ["echo decline", "true", "echo allow; exit 1", "echo allowed",
                   "echo allow; echo x", "echo ' allow'", "echo Wait cancelled", "yes"] {
        assert!(answer(script).is_err(), "{script}");
    }
    assert!(wait(&mut Command::new("/no/such/program"), Duration::from_secs(5), &|| false).is_err());
}

#[test]
fn silence_and_a_cancelled_sudo_close_the_question() {
    // Says allow when interrupted, which must not count.
    let script = "trap 'echo allow; exit 0' INT; while :; do sleep 0.05; done";
    for (limit, gone) in [(300, false), (60_000, true)] {
        let t0 = Instant::now();
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        assert!(wait(&mut command, Duration::from_millis(limit), &|| gone).is_err());
        assert!(t0.elapsed() < Duration::from_secs(3));
    }
    // Ignores the interruption, so it has to be killed.
    let t0 = Instant::now();
    let mut stubborn = Command::new("sh");
    stubborn.args(["-c", "trap '' INT; while :; do sleep 0.05; done"]);
    assert!(wait(&mut stubborn, Duration::from_millis(100), &|| false).is_err());
    assert!(t0.elapsed() < Duration::from_secs(4));
}
```

- [ ] **Step 2: Run them.** `cargo test -p face-auth consent`. Expected: does not compile, functions missing.

- [ ] **Step 3: Implement `consent.rs`**

  - `describe`: arguments joined by spaces; newlines and tabs become a space; other control characters and invisible or direction-changing characters (U+200B–U+200F, U+202A–U+202E, U+2060–U+2069, U+FEFF) are removed; lossy UTF-8. Over 200 characters, cut out the middle and put ` […] ` there.
  - `body`: escape `&`, `<`, `>`, then double every backslash. No "from" line if `from` is empty.
  - `wait`: stdin and stderr null, stdout piped. Poll every 50 ms. Read at most 64 bytes, without ever blocking past the limit, also when the child writes without end or a grandchild keeps the pipe open. Once the limit is reached or `gone()` is true, the answer is no, whatever arrives later. Always reap the child.
  - `ask`: fails if `/run/user/<uid>/bus` does not exist. Runs `/usr/bin/notify-send --app-name=Face unlock --icon=dialog-password --urgency=critical --transient --action=allow=Allow --action=decline=Decline -- "Allow sudo?" <body>`. `--transient` keeps commands out of the notification history. Cleared environment plus `DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/<uid>/bus` and `XDG_RUNTIME_DIR`; working directory `/`. Sets `gid` and `uid` of the user, unless the process already runs as that user.
  - The command is that of `getppid()`, which is `sudo`. "from" is `/proc/<pid>/comm` of up to two ancestors above it, outermost first, stopping at `systemd` or pid 1, cleaned like the command. `gone` is `getppid()` no longer being the first value.

- [ ] **Step 4: Run them again.** `cargo test -p face-auth -p face-auth-core`. Expected: all pass.
- [ ] **Step 5: Commit** `feat: add a question before a sudo scan`

### Task 2: sudo asks before the camera starts

**Files:**
- Modify: `crates/face-auth/src/main.rs`, `crates/face-auth-core/src/lib.rs`
- Test: `crates/face-auth/tests/consent.rs`

**Interfaces:**
- Consumes: `consent::needed`, `consent::ask` from Task 1
- Produces: `FaceAuth::check_registered(&self, user: &str) -> Result<()>`, which loads the user's `EmbeddingStore` and drops it

- [ ] **Step 1: Write the failing tests.** As in `tests/scan_limit.rs`: the real program as root of its own user namespace, with an empty `/run`. In addition, bind mount a pretend `/usr/bin/notify-send`, which writes its arguments to a file and then runs the script of the case, and an `/etc/face-auth.toml` with a scratch `embeddings_dir` and a camera device that does not exist. Save a made-up face for `root` with `EmbeddingStore`. Create a socket at `/run/user/0/bus`. "The scan started" means that stderr has the camera error. Skip with a message where namespaces or the installed models are missing.

| Test | `PAM_SERVICE` | Situation | Asked | Scan started |
|---|---|---|---|---|
| `allow_starts_the_scan` | `sudo` | prints `allow` | yes | yes |
| `decline_does_not` | `sudo` | prints `decline` | yes | no, exit 2 |
| `closing_it_does_not` | `sudo` | prints nothing, exit 0 | yes | no, exit 2 |
| `no_desktop_does_not` | `sudo` | no bus socket | no | no, exit 2 |
| `other_services_do_not_ask` | `swaylock` and unset | prints `decline` | no | yes |
| `no_question_without_a_face` | `sudo` | no saved face | no | no, exit 2 |
| `no_question_while_paused` | `sudo` | 5 failures | no | no, exit 2 |

  In each `sudo` case also check that the failure count file is unchanged. In `allow_starts_the_scan` also check that the arguments contain the command line of the parent process.

- [ ] **Step 2: Run them.** `cargo test -p face-auth --test consent`. Expected: the cases with "asked: yes" and the "no desktop" case fail.
- [ ] **Step 3: Implement.** In `main`, after `FaceAuth::for_login` and before `write_status(SCANNING)`: if `consent::needed(PAM_SERVICE)`, call `check_registered` (`fail_setup` on error), then `consent::ask` (`decline` on error, so nothing is printed in the terminal by default). Update the comment at the top of `main.rs`.
- [ ] **Step 4: Run everything.** `cargo test --workspace --exclude face-auth-gtk` and `cargo clippy -p face-auth -p face-auth-core`. Expected: all pass, no new warnings.
- [ ] **Step 5: Commit** `feat: ask before sudo scans a face`

### Task 3: Ask at every sudo, installer and documentation

**Files:**
- Modify: `deploy.sh`, `uninstall.sh`, `README.md`, `CHANGELOG.md`
- Test: `tests/deploy-test.sh`

**Interfaces:**
- The file is `/etc/sudoers.d/face-auth-timeout`, mode 0440, root, with exactly the line `Defaults timestamp_timeout=0`. That is also what the README told people to create by hand.

- [ ] **Step 1: Write the failing cases.** Give the tests a pretend `visudo` that fails when `$BOX/visudo-fails` exists, and cover `/etc/sudoers.d` with a scratch directory, in `assert_covered` and `real_system` too.
  - `case_sudo_asks_every_time`: installed with that content and mode; a second install changes nothing.
  - `case_sudoers_check_fails`: no file and no leftovers in `/etc/sudoers.d`, a warning, and the install still finishes.
  - `case_own_sudoers_file_is_kept`: a file with `Defaults timestamp_timeout=2` survives install and uninstall, and both say so.
  - `case_no_sudo_installed`: without `/etc/pam.d/sudo` no file is written.
  - `case_uninstall_restores_sudo_memory`: our file is gone.
  - `case_no_notify_send`: a warning that `sudo` will use the password until libnotify is installed.
- [ ] **Step 2: Run them.** `bash tests/deploy-test.sh`. Expected: the new cases fail, all others pass.
- [ ] **Step 3: Implement.** Write to a temporary file outside `/etc/sudoers.d`, check it with `visudo -cf`, then `install -m 0440`. A failure is a warning, never a broken `sudo`.
- [ ] **Step 4: Run them again,** plus `bash -n` on both scripts. Expected: all `ok`.
- [ ] **Step 5: Documentation.** README: what the notification looks like, when the password is asked instead, that every `sudo` asks, passwords included, how to get the 5 minutes back, that libnotify and a desktop session are needed, and the limit about malware. Replace the section "`sudo` does not scan every time". CHANGELOG: an entry under Security that says what has not been tried by hand.
- [ ] **Step 6: Commit** `feat: make sudo ask every time`

### After the tasks

- [ ] An independent review of the whole branch.
- [ ] The user installs with `sudo ./deploy.sh`, with a second root shell open in case `sudo` stops working, and tries on Plasma: Allow, Decline, closing it, waiting 20 seconds, Ctrl+C, Do Not Disturb, a fullscreen window, and two `sudo` at once. While it asks, `ps -o user= -C notify-send` must show the user, not root.
