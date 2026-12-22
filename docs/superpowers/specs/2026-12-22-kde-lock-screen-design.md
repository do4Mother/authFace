# KDE face unlock, step 3: lock screen

Status: approved 2026-12-22. Changed the same day, also approved: KDE's fingerprint
slot instead of `kde-face`, see "Which KDE method".

## Intent

Unlocking the screen is what people do many times a day, so it should feel like
Windows Hello: wake the screen, look at it, and it opens. The user types their
password once at login, which also opens KWallet, and uses their face for the
lock screen and `sudo`.

Reference machine: CachyOS, Plasma 6.8.4, kscreenlocker 6.8.4, systemd 262.

## Behaviour

| On the lock screen | Result |
|---|---|
| Key press or mouse movement shows the password box | A scan starts by itself |
| Face matches | The screen unlocks |
| No match | KDE starts another scan while the password box is showing |
| Password typed at any time | Works as before; a running scan does not delay it |
| Password box fades out, or the screen is unlocked by password | The scan stops and the camera and its infrared light go off |
| No enrolled face, no camera, or an authFace error | Password only, no error on the lock screen, reason in the journal |
| The hint under the password box | KDE's own text, "(or scan your fingerprint on the reader)", although it is the face that is scanned |
| Account locked after too many wrong passwords | The face is refused too, as KDE does for fingerprints |

A failed scan never counts as a wrong password.

Known and accepted: moving the mouse right after locking, while still in front
of the camera, unlocks the screen again. As with `sudo` and login, someone who
fools the camera gets in.

## Goals

- Typing the password must never become slower or stop working.
- Face data stays readable by root only.
- No authFace process runs while nobody is unlocking.

## Non-goals

- A scan animation or text on the KDE lock screen (possible later).
- GNOME, Sway, and SELinux systems: unchanged.
- Liveness detection, NPU.

## Approaches

- **A. Socket-activated root service (chosen by the user).** Only a small
  request crosses from the user to root. More parts to build.
- **B. Setuid scanner.** Simpler, but camera and model code would start as root
  in an environment the caller controls.
- **C. Face data readable by the user.** Rejected: any program of the user could
  copy or replace it.

## Which KDE method

The first version used KDE's `kde-face` service. The final review and the source
of kscreenlocker 6.8.4 showed that this cannot give the behaviour above:

- `kde-face` is off unless `[Authenticators] Face=true` is set, and it is a
  button that replaces the password box instead of running beside it. KDE
  remembers it, so the next lock starts without the password box.
- Only `kde-fingerprint` runs beside the password. It starts when the password
  box shows, KDE restarts it about once a second after a failure, and a typed
  password ends it.

The user chose the fingerprint slot, knowing that the hint names a fingerprint
and that a fingerprint reader cannot be used for unlocking at the same time.
KDE gives up on the method for the rest of that lock after more than three
failures less than 2 seconds apart, which the 5 second wait below avoids.

## Design

KDE's lock screen runs the PAM service `kde-fingerprint` as the user. A file in
`/etc/pam.d` takes precedence over the one KDE ships in `/usr/lib/pam.d`.

    lock screen -> PAM kde-fingerprint -> face-auth --ask (user)
                                        | /run/face-auth.sock
                                   face-auth --serve      (root, one per request)

**Service.** `face-auth.socket` (`Accept=yes`, mode 0666) starts one
`face-auth@.service` per connection, which exits after its answer.

- The account is the user id the kernel reports for the connection
  (`SO_PEERCRED`). The client sends nothing, so it cannot ask for another user.
- It refuses unless that user owns the active, local session on `seat0`, so
  someone connected over SSH cannot use the camera this way.
- It uses the same configuration rules, threshold and scan window as the login
  path, and answers with one byte: match, no match, or no verdict.
- It ends the scan when the client disconnects or systemd stops it, going
  through normal cleanup so that the infrared light is restored.
- Only one scan runs at a time, connections are limited per user, and systemd
  ends the service after 15 seconds.
- The unit is sandboxed: no network, read-only system, no new privileges, only
  camera devices.

**Client.** `face-auth --ask` exits 0 only on an explicit match. No service, a
closed connection, a timeout or an unknown answer all count as failure. After
"no verdict" it waits 5 seconds before exiting, so that a missing camera does
not make KDE restart the scan every second.

**PAM.** `/etc/pam.d/kde-fingerprint` contains `pam_shells`, `pam_nologin`,
`pam_faillock preauth`, then `face-auth --ask` through `pam_exec`, all required
to succeed. Its other sections follow KDE's own `kde` file. The `kde` file that
handles the password is not touched.

**Installer.** `deploy.sh` installs this only where the KDE lock screen has the
fingerprint slot and systemd is running. The PAM file goes in last, after the
socket is active. It refuses, with a message, if fingerprint software (`fprintd`
or its PAM module) is installed, or if `/etc/pam.d/kde-fingerprint` exists and
authFace did not create it. KDE's file in `/usr/lib/pam.d` is never touched, so
removing ours restores it. `uninstall.sh` removes the PAM file first, then the
units. `sudo rm /etc/pam.d/kde-fingerprint` turns the feature off at once.

## Testing

- Automated: user id taken from the connection, refusal without a local active
  session, every client failure ends in "not unlocked", scan stops on
  disconnect, 5 second wait, PAM stack results, installer and uninstaller in the
  existing sandbox.
- On the laptop, first with `kscreenlocker_greet --testing`, which shows the
  lock screen without locking the session, then with a real lock: face, covered
  camera, typed password, password during a scan, light off afterwards, resume
  from suspend.

Read in KDE's source but not yet seen on the laptop: that Plasma 6.8.4 closes the
lock screen without another key press after a match, and that it ends a running
scan when a password unlocks first. Both are checked first on the laptop. If either fails, the design comes
back to the user before anything is worked around.

## Builder's calls

One binary with new modes instead of a second program; the names above; the 5
and 15 second limits; the active-session rule; no indicator in this step.
