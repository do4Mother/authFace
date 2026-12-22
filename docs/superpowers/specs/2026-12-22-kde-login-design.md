# KDE face login, step 1: camera fix and login screen

Status: approved 2026-12-22

## Intent

Make face unlock on KDE feel as close to Windows Hello as Linux allows. The
whole effort has four steps, each with its own design:

1. **This document:** camera detection, plus Plasma Login Manager and SDDM login
2. KWallet unlock using a TPM-sealed login password
3. KDE lock screen, scanning on its own (`kde-face`)
4. NPU test, then an optional NPU build with CPU fallback

Reference machine: Ryzen AI 9 365, CachyOS, Plasma 6.8.4, Plasma Login Manager.

## Behaviour

| At the login screen | Result |
|---|---|
| Enter on an empty password, face matches | Logged in |
| Enter on an empty password, no match | Rejected; try again or type the password. Not counted as a wrong password |
| Password typed | Checked immediately, with no face scan |
| Enter on an empty password, but no camera, no enrolled face, or authFace error | Rejected; type the password. Not counted as a wrong password. An account without a password, or whose hash cannot be read, goes to the password check instead |

Until step 2, KWallet still asks for its password after a face login.

## Goals

- Password login must never become slower or stop working.
- The IR camera is found without manual configuration.
- The installer and uninstaller handle both login managers.

## Non-goals

- Scanning before Enter is pressed. The Plasma greeter's interface is compiled
  into its binary and no setting for this was found, so it would need a patched
  greeter. Revisit after step 3.
- Liveness or depth detection. An IR match remains easier to spoof than
  Windows Hello.

## Approaches

- **A. Existing `pam_exec` line.** Smallest change, but every typed password
  waits for a scan of up to 5 seconds, and a failed scan falls through to an
  empty-password check that faillock counts as a wrong password.
- **B. Small PAM module that runs `face-auth` (chosen, builder's call).** It sees
  whether a password was typed, so it can skip the scan and report failures
  correctly. Step 2 needs a module anyway, to pass the password to KWallet.
- **C. Patched greeter.** Closest to Hello, but must be rebuilt for each
  Plasma update.

## Design

**Camera.** V4L2 names hold at most 31 characters, so "Integrated Camera:
Integrated IR" arrives as "...Integrated I". When a name is exactly 31 bytes,
also accept a last word that is a prefix of "ir" or "infrared". The device must
still open as GREY. Accepting any GREY device was rejected because it could let
an ordinary webcam be used for authentication.

**PAM module.** New crate `pam-authface`, built as a glibc shared library.
Capture and matching stay in the static `face-auth` binary, run as a child
process with a clean environment and a hard timeout.

- Password typed: keep it for the next module and return "ignore".
- Empty password: run `face-auth`. Return success on a match and an
  authentication failure on no match.
- No verdict (setup error, timeout or crash): look up the account's shadow
  entry. If its hash is not empty, return an authentication failure, because the
  empty password cannot succeed and faillock would count it. If the hash is
  empty or unreadable, or there is no entry, return "ignore", so that accounts
  without a password still work. *(Amended after the final review: "ignore" on
  every setup error let three empty Enters lock the account.)*
- `face-auth` gets distinct exit codes for "no match" and "setup error". Both
  stay non-zero, so existing `pam_exec` lines keep working.

**PAM files.** For each login manager installed, create
`/etc/pam.d/plasmalogin` or `/etc/pam.d/sddm` from the vendor file in
`/usr/lib/pam.d`, or back up and edit an existing `/etc` file. The face line
goes before the password stack, and:

- account-lock, valid-shell and nologin checks still run before a face match
- a match skips only the password stack, so the KWallet lines still run
- if the file does not have the expected layout, leave it alone and warn

A copy in `/etc` hides later vendor updates; the installer says so. Uninstall
removes files it created and restores ones it edited.

## Testing

- Unit tests: truncated camera names, including "Integrated C" being rejected;
  every module outcome; generated PAM files.
- PAM stack tests against a temporary service, before touching the real login:
  match, no match, typed password, missing camera, hang, and locked account.
- Real login test with a root shell open on another TTY as a way back in.

## Left to the builder

Exact PAM control flags, timeout value, and crate internals.
