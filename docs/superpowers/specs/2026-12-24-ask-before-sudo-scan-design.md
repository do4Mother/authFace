# Ask before a sudo scan

Status: approved by the user on 2026-12-24.

## Why

A face scan is quick and silent. A program that runs `sudo` while the user sits at
the computer could get root without the user noticing. `sudo` must therefore ask
first, and scan only after the user allows it.

## What the user sees

    Face unlock
    Allow sudo?
    sudo pacman -Syu
    from: konsole › fish
                 [ Allow ]  [ Decline ]

| Answer | Result |
|---|---|
| Allow | The camera starts, and the scan works as it does today, head turn included |
| Decline, or the notification is closed | Password prompt, no scan |
| No answer in 20 seconds | The notification goes away. Password prompt, no scan |
| The question cannot be shown (text console, no `notify-send`, no session) | Password prompt, no scan |

It asks at every `sudo`. sudo's own memory of about 5 minutes is turned off, for
passwords as well as faces.

## Not included

- The lock screen, login managers, GDM and swaylock. They work as before.
- Protection from malware that already runs in the user's account. It could fake
  the click or replace the notification service. This is for requests that the user
  did not notice.
- A setting to turn the question off.

## Approaches

1. **A notification with buttons. Picked by the user.** It does not take the
   keyboard, so typing elsewhere should not approve it. Easier to miss than a
   window, but then nothing is allowed. Needs a mouse click.
2. A window in the middle of the screen. Hard to miss, but it interrupts, and a
   stray Enter could press a button.
3. A question in the terminal. Simplest, but a program that controls the terminal
   could answer it, and the user may not be looking at that terminal.

## How

- `face-auth` asks when `PAM_SERVICE` is `sudo` or `sudo-i`, after its existing
  checks (account, remote session, settings, pause after failed scans) and before it
  opens the camera. Without a registered face it does not ask. The PAM line stays
  the same.
- It runs `/usr/bin/notify-send` with two actions and critical urgency. The child
  runs as the user, never as root, with a cleared environment and that user's
  session bus.
- Only the exact answer for Allow allows. Any other output, error or exit does not.
- `face-auth` enforces the 20 seconds itself and closes the notification.
- `sudo` blocks SIGINT while it checks who is there. `notify-send` must not inherit
  that, or it cannot take its notification back. Ctrl+C is noticed because it stays
  pending in `sudo`; it ends the question, also if Allow comes right after it.
- It asks only if a Wayland or X11 desktop is listening. A text console has a session
  bus too, and `notify-send` would wait there for the whole 20 seconds.
- The command comes from the command line of the `sudo` process that started the
  check. Control characters are removed, markup is escaped, and a long command is
  shortened with a visible mark. If it cannot be read, the notification says so.
- The "from" line is only a hint: programs can choose their own names.
- An unanswered or declined question does not count towards the limit on failed
  scans.
- `deploy.sh` installs `/etc/sudoers.d/face-auth-timeout` with
  `Defaults timestamp_timeout=0`. It checks the file with `visudo` before it is put
  in place. `uninstall.sh` removes it. A file of that name with other contents is
  the administrator's: both scripts leave it alone and say so. The README describes
  both.

## Accepted

After a mistyped password, `sudo` starts its whole check again, so the question
appears again.

## Tests

- Automatic, with a pretend `notify-send`: each row of the table above, unexpected
  output, that no scan starts without Allow, that other services do not ask, and
  commands with markup, control characters or great length.
- By hand on Plasma: Allow, Decline, closing it, waiting 20 seconds, Ctrl+C in the
  terminal, Do Not Disturb, a fullscreen window, and two `sudo` at once.
