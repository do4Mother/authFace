# Trusted camera and scan limit

Status: approved 2026-12-23 (option A), before being written down

## Intent

Bring face unlock closer to Windows Hello's security, without more password typing
in normal use. Two known gaps:

- **A fake camera.** Any USB device that calls itself "IR" and sends grey pictures
  is accepted. Windows Hello was beaten this way (CVE-2021-34466). This is from
  reading the code; it was not tried.
- **Unlimited tries.** A face that does not match can try again forever. KDE even
  starts the next scan by itself.

## Behaviour

**Trusted camera**

- Only a camera that the computer's firmware describes as built in is used.
- A camera on a pluggable port, a virtual one, or one the firmware says nothing
  about is skipped, for enrolment too.
- `allow_external_camera = true` in `/etc/face-auth.toml` lifts this. A user's own
  settings cannot.

**Scan limit**

- A scan counts as failed as soon as one picture of a face does not match, and
  stops counting if a later one does. A scan that sees no face does not count.
- After 5 failed scans in a row, faces are refused until 10 minutes after the last
  failure. The camera stays off. The password works throughout.
- A match, 10 minutes without a failure, or a restart clears the count.
- It is one count per account, shared by the lock screen, login and `sudo`.

## Goals

- No way of ending a scan early avoids the count.
- If the count cannot be read or written, the face is refused, never accepted.
- No noticeable change to a normal unlock.

## Non-goals

- Liveness. It is the next project and needs an infrared print to test.
- Someone who opens the laptop and replaces the camera inside.
- Counting face failures as wrong passwords. That would lock the password too.

## Approaches

Ending the pause:

- **A. After 10 minutes (chosen).** One rule everywhere, and the password setup is
  not touched. Costs: 5 more tries every 10 minutes, and the face can stay off for a
  few minutes after a password unlock.
- **B. After a password unlock.** Closer to Windows Hello, but it means changing how
  password logins work, where a mistake can lock the user out.

Recognising a built-in camera:

- **By its USB port (chosen).** The kernel reports what the firmware says about each
  port of the computer: `hardwired` or `hotplug`. What is plugged in cannot change it.
  Every port on the way to the camera must be `hardwired`, because an internal hub
  can also lead to a socket on the outside.
- **By name, maker or serial number.** A fake camera can copy all of these.
- **By the camera's own `removable` flag.** For a camera behind a USB hub it comes
  from the hub, which can lie.

## Known effects

- Computers whose firmware does not describe its ports need the setting, even for a
  built-in camera. The error message says so.
- If other people often sit in view while the screen is locked, face unlock may be
  paused when the user returns.
- Rebooting clears the count, as it does for `pam_faillock`.
