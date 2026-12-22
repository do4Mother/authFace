# KWallet Unlock Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** After a face login, open KWallet with the login password, stored encrypted with this laptop's TPM.

**Architecture:** A root-only script, `face-wallet`, checks the typed password and encrypts it with `systemd-creds`. After a face match, the existing PAM module decrypts it and sets it as the PAM password, so the unmodified `pam_kwallet5` sees it as if typed.

**Tech Stack:** Rust (`pam-authface`, `libc` only), bash, `systemd-creds`, `unix_chkpwd`, Linux-PAM.

**Spec:** `docs/superpowers/specs/2026-12-22-kwallet-unlock-design.md`

## Global Constraints

- A problem with the stored password never blocks a login or delays it by more than 3 seconds.
- The password is never on disk unencrypted, in a log, in an argument list or in the environment.
- File: `/var/lib/face-auth/<user>/password.cred`, root:root 0600, directory 0700.
- Credential name: `authface-<user>`. Encryption: `--with-key=host+tpm2 --tpm2-pcrs=7`.
- Only a face match uses the stored copy. A typed password and `sudo` never do.
- No new crate dependencies, and no change to the PAM block that `pam/login-manager.sh` writes.
- `uninstall.sh` always deletes stored passwords, with or without `--purge`.
- Tests never touch the real `/etc`, `/var/lib`, TPM or password. No task runs `sudo`.
- Work on branch `feat/kwallet-unlock`, created from `feat/kde-login`.

## Review Focus

1. A password with spaces at either end, `%`, `\`, quotes or non-ASCII letters: stored and handed over byte for byte (Tasks 1 and 2).
2. The login password was changed later: login works, the wallet asks, and `status` cannot detect it, so the docs say to run `store` again (Tasks 1 and 3).
3. Reinstalling or enrolling again: the stored password survives (Task 3).
4. `store` interrupted or failing halfway: an earlier stored password stays intact and no partial file remains (Task 2).
5. A user name that is not a plain file name, such as `../x`: refused by the script and ignored by the module (Tasks 1 and 2).

---

### Task 1: The PAM module hands over the stored password

**Files:**
- Create: `crates/pam-authface/src/stored.rs`
- Modify: `crates/pam-authface/src/helper.rs`, `src/decide.rs`, `src/lib.rs`
- Test: `crates/pam-authface/tests/stack.rs`

**Interfaces:**
- Produces: `helper::capture(command: &mut Command, timeout: Duration) -> Option<Secret>`: stdout of a command that exits 0 in time.
- Produces: `helper::Secret`: a fixed buffer, wiped with `explicit_bzero` on drop, no `Debug`, `as_c_str(&self) -> &CStr`.
- Produces: `stored::password(opts: &Options, user: &str) -> Result<Option<Secret>, &'static str>`: `Ok(None)` if nothing is stored, `Err` with a reason that can be logged.
- `Options` gains `decryptor: PathBuf` (`/usr/bin/systemd-creds`) and `password_dir: PathBuf` (`/var/lib/face-auth`), set by module arguments of the same names. Like `helper=`, only absolute paths are accepted.

- [ ] **Step 1: Extend the test harness.** In `Case::run`, pass `decryptor={root}/decrypt password_dir={root}/store` and change the last line to `auth optional pam_exec.so expose_authtok {root}/after`, whose script saves its input, without NUL bytes, as `after-token`. Add `Case` fields `stored: bool` (creates `store/<user>/password.cred`) and `decrypt: &str` (body of the fake decryptor, which first writes `decrypt-ran` and its arguments to `decrypt-args`).

- [ ] **Step 2: Write the failing tests**

| Test | Setup | Assertions |
|---|---|---|
| `match_hands_over_stored_password` | match, stored, prints `' s3 crët\n%s" '` literally (backslash and `n`, no newline) | auth 0; `after-token` is exactly those bytes; `password-marker` absent |
| `decryptor_gets_the_credential_name` | same | `decrypt-args` is `decrypt --name=authface-<user> <store>/<user>/password.cred -` |
| `nothing_stored_changes_nothing` | match, not stored | auth 0; `decrypt-ran` absent; `after-token` empty |
| `stored_password_needs_a_match` | helper exits 1, then 2; stored | `decrypt-ran` absent both times |
| `typed_password_ignores_stored_one` | password `secret`, stored | auth 0; `decrypt-ran` absent; `after-token` is `secret` |
| `failed_decryption_still_logs_in` | decryptor: exit 1; prints then exit 1; prints nothing; prints 513 bytes; prints `a\0b`; is missing | each: auth 0, `after-token` empty |
| `longest_password_is_handed_over` | prints 511 bytes | `after-token` has 511 bytes |
| `hanging_decryptor_is_killed` | writes its pid, prints, `sleep 60` | auth 0, `after-token` empty, elapsed under 5 s, process gone |
| `stored_password_is_not_logged` | match, stored, prints `s3cret` | `log` does not contain `s3cret` |

- [ ] **Step 3: Run them to verify they fail**

Run: `cargo test -p pam-authface --test stack`
Expected: the new tests that need a handover or `decrypt-ran` fail; the 15 existing ones pass.

- [ ] **Step 4: Implement `helper::capture`.** Share spawning, `DefaultSigchld`, the process group, `env_clear` and the kill-and-reap path with `run`. Read the pipe without blocking (`poll` against the deadline), since a grandchild can hold it open. Accept 1 to 511 bytes without NUL (libpam's limit is 512 with the terminator).

- [ ] **Step 5: Implement `stored::password`** with a limit of 3 seconds. A user name that is empty, starts with `.` or contains `/` counts as nothing stored; unit test `odd_user_names_have_no_path` covers `""`, `"."`, `".."`, `"../x"` and `"a/b"`.

- [ ] **Step 6: Hand it over in `authenticate`.** Only for `Outcome::Success`: declare `pam_set_item` and set `PAM_AUTHTOK`. Any failure logs `LOG_WARNING` `stored password for user <user> not used: <reason>` and still returns `PAM_SUCCESS`. Update the module comment, and extend `argument_parsing` for the two arguments.

- [ ] **Step 7: Run all of the crate's tests**

Run: `cargo test -p pam-authface`
Expected: PASS

- [ ] **Step 8: Commit** `feat: hand the stored login password to later PAM modules`

### Task 2: The `face-wallet` command

**Files:**
- Create: `wallet/face-wallet` (bash, 0755)
- Test: `tests/face-wallet-test.sh`

**Interfaces:**
- Consumes: the file path and credential name in Global Constraints.
- Produces: `face-wallet store|remove|status [--user NAME]`. The default user is `SUDO_USER`; without one, `--user` is required. Exit codes: 0 done or usable, 1 failed, 3 nothing stored, 4 stored but cannot be opened.

- [ ] **Step 1: Write the failing tests.** Each case runs in `unshare -rm`, as in `tests/deploy-test.sh`, with scratch copies mounted over `/var/lib` and `/etc/shadow` and a stub over `/usr/bin/systemd-creds`. The stub records its arguments and environment and "encrypts" with base64. The real `unix_chkpwd` is used, against a yescrypt hash in the scratch shadow file.

| Test | Assertions |
|---|---|
| store, right password | exit 0; file 0600, directory 0700; decodes to the exact bytes, for `s3cret` and for `' s3 crët\n%s" '` |
| store, wrong or empty password | exit 1; "not the current password"; stub never ran; no file |
| store, account with a locked hash | exit 1; no file |
| encryption arguments | contain `--with-key=host+tpm2`, `--tpm2-pcrs=7`, `--name=authface-<user>`; password in neither arguments nor environment |
| encryption fails | exit 1; an earlier file is byte-identical; no temporary file left |
| encrypted copy cannot be read back | exit 1; an earlier file is byte-identical |
| store when no face is enrolled | exit 1; tells the user to run `face-enroll` first |
| remove | exit 0; file gone, `embeddings.bin` kept; a second run exits 3 |
| status | 0, 3 and 4 for usable, missing and undecryptable; never prints the password |
| not root; unknown user; `--user ../x`; unknown command | exit 1, nothing written |

- [ ] **Step 2: Run them to verify they fail**

Run: `bash tests/face-wallet-test.sh`
Expected: FAIL, `wallet/face-wallet` does not exist

- [ ] **Step 3: Implement `wallet/face-wallet`.** `set -euo pipefail`, `umask 077`, fixed `PATH=/usr/bin:/usr/sbin:/bin:/sbin`. Read with `IFS= read -rs`; the terminal's echo is restored on exit and Ctrl-C. Pass the password only through the `printf` builtin and pipes, never a here-string, which bash may write to disk. Check it with `printf '%s\0' | unix_chkpwd <user> nonull`. Encrypt to a temporary file in the same directory, decrypt it and compare, `sync`, then rename. `store` prints this before asking:

```
This stores your login password, encrypted with this computer's TPM, so that
KWallet can open after a face login.

  - Anyone with root access on this computer can recover it.
  - Without disk encryption, someone who steals the whole computer probably can too.
  - After you change your password, run this command again.

To undo: sudo face-wallet remove
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `bash tests/face-wallet-test.sh && bash -n wallet/face-wallet`
Expected: every line `ok`, exit 0

- [ ] **Step 5: Commit** `feat: add face-wallet to store the login password`

### Task 3: Installer, uninstaller and documentation

**Files:**
- Modify: `deploy.sh`, `uninstall.sh`, `README.md`, `CHANGELOG.md`, `docs/superpowers/specs/2026-12-22-kwallet-unlock-design.md`
- Test: `tests/deploy-test.sh`

**Interfaces:**
- Consumes: `wallet/face-wallet` and `password.cred` from Task 2.

- [ ] **Step 1: Write the failing tests**
  - deploy installs `/usr/local/bin/face-wallet` 0755.
  - With a login manager configured, `pam_kwallet5` mentioned in its PAM file and `systemd-analyze has-tpm2` succeeding (stub), the output contains `sudo face-wallet store`. Without either, it says `KWallet still asks for its password after a face login.`
  - deploying twice leaves an existing `password.cred` byte-identical and 0600.
  - uninstall without `--purge` deletes `password.cred` for two users and keeps `embeddings.bin`; it does so even when the module has to be kept.
  - uninstall removes `/usr/local/bin/face-wallet`.

- [ ] **Step 2: Run them to verify they fail**

Run: `bash tests/deploy-test.sh`
Expected: only the new checks fail

- [ ] **Step 3: Implement** in `deploy.sh` (beside the binaries, and the final message) and `uninstall.sh` (delete the stored passwords before the binaries; the closing note says they were removed).

- [ ] **Step 4: Update the documentation.** README: replace the KWallet limitation near line 396 with how to set it up, the three risks from the spec, what to do after a password change, firmware update or Secure Boot change, and that the wallet password must equal the login password. CHANGELOG entry. In the spec, record that the command is a script and `--user` defaults to the `sudo` user.

- [ ] **Step 5: Run every suite, in parallel, with no build running beside `deploy-test.sh`**

Run: `cargo test -p face-auth-core -p face-auth -p face-enroll -p pam-authface`, `bash tests/login-manager-test.sh`, `bash tests/face-wallet-test.sh`, `bash tests/deploy-test.sh`
Expected: all exit 0

- [ ] **Step 6: Commit** `feat: install face-wallet and document KWallet unlock`

### Task 4: Test on the laptop (with the user)

Needs a confirmed face login from step 1 first. The user runs every `sudo` command.

- [ ] **Step 1:** `sudo ./deploy.sh`, then `sudo face-wallet store`, then `sudo face-wallet status`. Expected: exit 0, "can be opened".
- [ ] **Step 2:** Log out, face login. Expected: no KWallet prompt; the journal shows `face match` and no `not used` warning.
- [ ] **Step 3:** Log out, typed password. Expected: the wallet opens as before.
- [ ] **Step 4:** `sudo face-wallet remove`, log out, face login. Expected: login works and KWallet asks. Then `store` again, if wanted.
- [ ] **Step 5:** Confirm the face scan itself did not get slower: compare the login times in the journal with and without a stored password.
