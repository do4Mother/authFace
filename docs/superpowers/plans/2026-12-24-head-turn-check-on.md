# Head turn check (`liveness = "on"`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the setting `liveness = "on"`, which lets the user in only when the face matches and the head has turned.

**Architecture:** A picture now gets one of three judgements instead of matched or not: stranger, matching but unproven, or proven. `scan_pictures` ends only at a proven one, may run longer while an unproven face is in view, and `Attempt` counts failures from the same judgements. With `"off"` and `"log"` every matching picture is proven, so they behave as today. Every caller gets an `Outcome` instead of a yes or no.

**Tech Stack:** Rust workspace (`face-auth-core`, `face-auth`, `face-enroll`, `face-auth-gtk`), QML/JS for the KDE page. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-24-head-turn-check-on-design.md`

## Global Constraints

- Work on branch `feat/head-turn-check`. No push and no merge without the user.
- `"off"` and `"log"` let in exactly those who are let in today, and count as today.
- Any fault in the check ends in "ask for the password".
- The pass mark stays 0.18 (`PASS_MARK`) and the step limit 0.15 (`MAX_STEP`).
- Window: 5 seconds as configured, up to 8 seconds from the start while a matching face is in view. A configured window longer than 8 seconds is not extended.
- An unproven face counts as a failure 3 seconds after the first matching picture of the scan. One scan counts at most once. With `"on"`, only a proven picture clears the count.
- `/etc/face-auth.toml` on the laptop stays at `liveness = "log"`. Only the user switches it on.
- The README must say that a bent photo and quickly switched photos can pass, and that no real infrared print was tried. Never call the check photo-proof.
- Numbers only in the log, no pictures.

## Review Focus

1. `sudo` and login with `"on"`: they call `authenticate_scan`, which today forces the check off. They must be held to the rule. (Task 3)
2. The user's photo shown between tries with a wrong face: it must not clear the count. (Tasks 1 and 3)
3. A photo of the user, then somebody else's turning head: refused. (Task 3)
4. A camera that goes silent after the face was seen: the scan still ends at 8 seconds, or the lock screen service is killed. (Task 3)
5. The face is lost for a moment during a real turn: the scan goes on and can still pass. (Task 3)

---

### Task 1: Count unproven faces

**Files:**
- Modify and test: `crates/face-auth-core/src/limit.rs`

**Interfaces:**
- Produces: `pub const UNPROVEN_LIMIT: Duration` (3 seconds) and
  `Attempt::unproven(&mut self, watched: Duration, now: impl FnOnce() -> Result<u64>) -> Result<()>`,
  where `watched` is the time since the first matching picture of the scan. `Attempt::judged` keeps its signature; its `matched` now means "let in".

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn an_unproven_face_counts_once_after_three_seconds() {
    let dir = Dir::new("unproven");
    let limit = dir.limit("anna");
    let mut attempt = Attempt::start(Some(&limit), at(100)).unwrap();
    attempt.unproven(Duration::from_millis(2999), at(100)).unwrap();
    assert_eq!(fs::read_to_string(dir.file("anna")).unwrap(), "");
    for millis in [3000, 4000, 8000] {
        attempt.unproven(Duration::from_millis(millis), at(100)).unwrap();
    }
    attempt.judged(false, at(100)).unwrap();
    assert_eq!(limit.failed(at(100)).unwrap(), 2);
}

#[test]
fn an_unproven_face_does_not_clear_the_count() {
    let dir = Dir::new("photo");
    let limit = dir.limit("anna");
    limit.failed(at(100)).unwrap();
    let mut attempt = Attempt::start(Some(&limit), at(100)).unwrap();
    attempt.unproven(Duration::ZERO, at(100)).unwrap();
    assert_eq!(limit.failed(at(100)).unwrap(), 2);
}
```

- [ ] **Step 2:** Run `cargo test -p face-auth-core limit::`. Expected: does not compile, no method `unproven`.
- [ ] **Step 3:** Implement `unproven`, sharing the "count once" part with `judged`. Without a limit it does nothing.
- [ ] **Step 4:** Run it again. Expected: all pass.
- [ ] **Step 5:** Commit: `feat: count a face that matches but does not turn`

### Task 2: Log the largest step of the nose

**Files:**
- Modify and test: `crates/face-auth-core/src/liveness.rs`, `crates/face-auth-core/src/lib.rs` (`Measurement`), `crates/face-auth/src/serve.rs` (`measurement_line`)

**Interfaces:**
- Produces: `Movement::largest_step(&self) -> f32`, the largest nose step between two pictures next to each other in any run; `Measurement.largest_step: f32`.

- [ ] **Step 1: Write the failing tests.** In `liveness.rs`:

```rust
#[test]
fn the_largest_step_is_kept() {
    let mut movement = Movement::default();
    // Sideways, as shares of the distance between the eyes.
    for (i, x) in [0.0, 0.02, 0.10, 0.11].into_iter().enumerate() {
        let mut face = TEMPLATE;
        face[2][0] += x * (TEMPLATE[1][0] - TEMPLATE[0][0]);
        movement.matched(&face, PICTURE * i as u32);
    }
    assert!((movement.largest_step() - 0.08).abs() < 0.005, "{movement:?}");
    movement.interrupted();
    assert!((movement.largest_step() - 0.08).abs() < 0.005);
}
```

In `serve.rs`, extend the existing test of `measurement_line`: with `largest_step: 0.07` the line contains `largest step 0.07`.

- [ ] **Step 2:** Run `cargo test -p face-auth-core liveness::` and `cargo test -p face-auth measurement`. Expected: neither compiles.
- [ ] **Step 3:** Implement. A step refused by `MAX_STEP` is not part of a run and is left out. In the log line it comes right after `nose moved … of …`.
- [ ] **Step 4:** Run both again. Expected: all pass.
- [ ] **Step 5:** Commit: `feat: log the largest step of the nose`

### Task 3: Decide by the head turn

The setting is still refused by `validate`, so nothing changes for users yet.

**Files:**
- Modify and test: `crates/face-auth-core/src/lib.rs`
- Modify: `crates/face-auth/src/main.rs`, `crates/face-auth/src/serve.rs`, `crates/face-enroll/src/bin/face-setup/main.rs` (callers)

**Interfaces:**
- Consumes: `Attempt::unproven`, `Attempt::judged`.
- Produces:

```rust
/// How a scan ended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Outcome {
    Match,
    NoMatch,
    /// The face matched, but the head did not turn enough.
    NotTurned { moved: f32 },
    /// `stop` ended it.
    Stopped,
}
// authenticate_scan(..)          -> Result<Outcome>
// authenticate_scan_until(..)    -> Result<Outcome>
// authenticate_scan_measured(..) -> Result<(Outcome, Option<Measurement>)>

/// What a picture of a face shows. Private.
enum Judged { Stranger, Unproven, Proven }

/// How long a scan may last. Private. Equal unless the check is on.
struct Window { usual: Duration, longest: Duration }
impl Window { fn new(duration_ms: u64, liveness: Liveness) -> Self }

/// For callers that cannot measure after a match: `Log` becomes `Off`. Private.
fn without_measuring(liveness: Liveness) -> Liveness
```

`scan_pictures` and `scan_and_measure` take a `Window` in place of `duration_ms`. `judge` returns `Result<Option<Judged>>`.

Rules that the signatures do not show:

- `authenticate_scan_until` passes `without_measuring(self.config.liveness())`, not `Liveness::Off`.
- With `On`, a matching picture is `Proven` once `Movement::passed_after()` is set, otherwise `Unproven`. With `Off` and `Log` it is always `Proven`.
- `scan_pictures` remembers when the first `Unproven` picture came, and calls `attempt.unproven` with the time since then at the top of every round, before it looks at `stop` and the time. Where a failed capture returns `Ok(None)` today because of `stop`, it goes back to the top instead, so that a cancelled scan counts too. An error from `unproven` ends the scan with that error.
- After `usual`, a round goes on only if the last judged picture was `Unproven` and `longest` is not over.
- With `On`, the capture is also told to stop once `longest` is over.
- At the end without a proven picture: `NotTurned` if any picture was `Unproven`, otherwise as today.
- `on_match` and the measurement happen only with `Log`.

- [ ] **Step 1: Write the failing tests.** Give `scan_of_a_head` a `Window` and a `limit: Option<&ScanLimit>`, let the existing tests pass 200 ms for both times, and compare with `Outcome`. For `On`, use 200 ms and 400 ms. New tests, each asserting what is listed:

| Test | Asserts |
|---|---|
| `on_lets_in_a_turning_head` | `Match`, more than 1 picture, `on_match` not called, no `Measurement` |
| `on_refuses_a_still_face` | the nose stays: `NotTurned { moved }` with `moved < 0.01`; took at least 400 ms and less than 1 s |
| `on_refuses_a_stranger_who_turns` | `NoMatch`, and less than 400 ms |
| `on_does_not_mix_a_photo_with_another_head` | still matching pictures, then a stranger who turns: `NotTurned`, never `Match` |
| `on_survives_a_lost_face` | no face in picture 3, then turning: `Match` |
| `on_ends_soon_after_the_face_is_gone` | matching until 150 ms, then no face: over before 350 ms, `NotTurned` |
| `on_ends_with_a_silent_camera` | one matching picture, then a capture that waits for its `stop`: over before 1 s |
| `a_photo_does_not_clear_the_count` | one failure in the file, then a still matching face: `limit.failed(..)` returns 2 |
| `a_turned_head_clears_the_count` | the same with a turning head: `limit.failed(..)` returns 1 |
| `a_photo_that_is_taken_away_counts` | `Window` of 5 s, still face, `stop` after 3.2 s: `Stopped`, `limit.failed(..)` returns 2 |
| `off_and_log_clear_at_the_first_match` | for both, still face: `Match` at the first picture, `limit.failed(..)` returns 1 |

```rust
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

/// `sudo` and login end here.
#[test]
fn only_measuring_is_left_out() {
    assert_eq!(without_measuring(Liveness::On), Liveness::On);
    assert_eq!(without_measuring(Liveness::Log), Liveness::Off);
    assert_eq!(without_measuring(Liveness::Off), Liveness::Off);
}
```

- [ ] **Step 2:** Run `cargo test -p face-auth-core --lib`. Expected: does not compile.
- [ ] **Step 3:** Implement in `lib.rs`.
- [ ] **Step 4:** Adapt the callers so that they behave as before. `NotTurned` is treated as no match for now, except in `serve.rs`: there `ScanResult` becomes `Result<Outcome, String>`, `NotTurned` gives `Verdict::NoMatch`, and `journal_line` gives exactly:
  `no face match for user anna: the face matched, but the head did not turn enough (nose moved 0.09 of 0.18)`.
  Add that line and the verdict to the tests of `journal_line` and `verdict`.
- [ ] **Step 5:** Run `cargo test --workspace`. Expected: all pass, as many ignored as before (5).
- [ ] **Step 6:** Check that the tests bite. Change each of these alone, see at least one test fail, and restore it: `without_measuring` returns `Off` for `On`; `Unproven` clears the count; the capture ignores `longest`; `attempt.unproven` is never called.
- [ ] **Step 7:** Commit: `feat: let a scan require a turned head`

### Task 4: Say why, wherever a face is tested

**Files:**
- Modify: `crates/face-auth/src/main.rs`, `crates/face-enroll/src/bin/face-setup/main.rs`, `crates/face-auth-gtk/src/main.rs`, `kde/ui/texts.js`
- Test: `crates/face-auth-gtk/src/main.rs`, `kde/tests/tst_page.qml`

**Interfaces:**
- Consumes: `Outcome::NotTurned`.
- Produces: `face-auth --verify` exits 3 and prints `face recognised, but the head did not turn enough`; `face-setup test` ends with the word `not-turned` and exit code 1.

- [ ] **Step 1: Write the failing tests.** GTK: `describe` for `Test` with exit code 3 gives `Face recognised, but the head did not turn enough`. `tst_page.qml`, next to the `no-match` case: `finishWith("not-turned")` shows `Texts.result("not-turned")`, that text is not `Texts.other`, and `page.good` is false.
- [ ] **Step 2:** Run both, at the same time. Expected: the new cases fail.

```bash
cargo test -p face-auth-gtk
B=<scratchpad>/kde-build; cmake -S kde -B "$B" -DBUILD_TESTING=ON && cmake --build "$B" --parallel \
  && QT_QPA_PLATFORM=offscreen dbus-run-session -- ctest --test-dir "$B" --output-on-failure
```

- [ ] **Step 3:** Implement. Text for `not-turned`: `This is you, but your head did not turn enough. Try again and turn it slightly from side to side.` For `sudo` and login, `fail_auth` says `face recognised for '<user>', but the head did not turn enough`, at today's level, with exit code 1. Update the comments that list the exit codes of `--verify`.
- [ ] **Step 4:** Run both again. Expected: all pass.
- [ ] **Step 5:** Commit: `feat: say when the head did not turn enough`

### Task 5: Accept the setting, and document it

**Files:**
- Modify and test: `crates/face-auth-core/src/config.rs`
- Modify: `config/face-auth.toml.example`, `README.md`, `CHANGELOG.md`, `crates/face-auth-core/src/liveness.rs` (comments that say it only measures)

- [ ] **Step 1: Change the tests.** In `liveness_setting`, `"on"` is now read as `Liveness::On`; the unknown values stay errors. In `user_overlay_cannot_change_liveness`, add the cases (`On`, user `Off`), (`On`, user `Log`) and (`None`, user `On`).
- [ ] **Step 2:** Run `cargo test -p face-auth-core config::`. Expected: `liveness_setting` fails with "not available yet".
- [ ] **Step 3:** Remove that refusal from `validate` and correct the comment of `Liveness::On`.
- [ ] **Step 4: Documentation.** The README section "Trying out the head movement check" becomes "Head turn check". It covers: the three values; that `"on"` holds for the lock screen, `sudo` and login; turn slowly and only a little; about 3 seconds instead of 1; no hint on the lock screen; how failures count, and that forgetting the turn 5 times pauses faces for 10 minutes; how to go back; and the gaps from the Global Constraints. Correct "Known limitations", the text on paused face unlock, and the example file. Add one entry to `CHANGELOG.md`. The default stays `"off"`.
- [ ] **Step 5:** Run in parallel: `cargo test --workspace`, the KDE tests from Task 4, and each of `tests/*.sh`. Expected: all pass.
- [ ] **Step 6:** Commit: `feat: accept liveness = "on"`

### Task 6: On the laptop, with the user

Needs the user: administrator password and their face. Nothing here is done for them.

- [ ] **Step 1:** Whole-branch review by a fresh reviewer, and its findings fixed.
- [ ] **Step 2:** The user installs with `sudo ./deploy.sh` and `sudo ./deploy-kde.sh`. Check: `grep '^liveness' /etc/face-auth.toml` still says `"log"`, an unlock works as before, and its log line has `largest step`.
- [ ] **Step 3:** Short trial, if the user agrees: they set `"on"`, keep a root shell open, and try in this order: a typed password; an unlock with a turn; one without (refused, and the log says why); a password during a scan; `sudo` with and without a turn; "Test" on the settings page. The camera must be off right after each unlock.
- [ ] **Step 4:** They set it back to `"log"`. The log is read again after several days of normal use. Switching on for good is the user's decision, by the rule in the spec.
