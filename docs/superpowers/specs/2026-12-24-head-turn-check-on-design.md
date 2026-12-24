# Head turn check: building `liveness = "on"`

Status: approved 2026-12-24
Continues `2026-12-23-head-movement-check-design.md`. Where the two differ, this one
counts.

## Intent

A flat infrared photo of the user must not unlock the computer. The user wants
security close to Windows Hello without typing the password often. They accept a small
head turn, and that the check makes photos harder to use, not impossible.

This builds the setting. **It does not switch it on.** The user decides that later.

## What the trial showed

One person, one laptop, 2026-12-23 and 24. The pass mark is 0.18.

| | Would pass | Time to pass |
|---|---|---|
| Sitting normally | 5 of 8, the others at 0.07 to 0.09 | about 4 s |
| First head turns | 6 of 7, and 3 cut short | about 2.5 s |
| Slow, small turns | 15 of 15, no restarts | 2.7 s, longest 5.0 s |

So the user has to turn their head on purpose. All head turns were made within a few
minutes. Other light, positions and days are not covered.

## Behaviour with `"on"`

- A scan succeeds only when the face matches **and** the movement has passed, in one
  unbroken run of matching pictures. This holds for the lock screen, `sudo` and login.
- The scan window stays 5 seconds. If a matching face is in view when it ends, the scan
  goes on until 8 seconds from its start, or until the face has been gone for 0.6
  seconds. A configured window longer than 8 seconds is not extended.
- A configured pause between pictures counts as 200 ms at most. Pictures further apart
  than 0.6 seconds never show a movement.
- The camera goes off as soon as the scan ends. Nothing is measured after an unlock.
- A matching face without enough movement gives "no match". The log says so, with how
  far the nose moved, so it can be told from a wrong face.
- The lock screen gives no hint, and still shows KDE's fingerprint text.
- "Test" on the settings page, in the GTK app and `face-auth --verify` follow the same
  rule. They say "face recognised, but the head did not turn enough" where that is the
  reason. They still count no failures.
- Any fault in the check ends in "ask for the password".

## Counting failed scans

Five failed scans in a row pause face unlock for 10 minutes, as today. With `"on"`:

- A wrong face counts at once, as today.
- A matching face counts once 3 seconds have gone by since the first matching picture
  of the scan without a pass, even if the scan is then cancelled.
- One scan counts at most once.
- **Only a full pass clears the count.** Today the first matching picture does. Left as
  it is, a photo would clear the count each time it is shown.

## Smoother movement

Today the nose may jump by up to 0.15 between two pictures, which is what lets a few
switched photos pass. A lower limit makes that harder, but could refuse a quick, real
turn. How large real steps are is not known, because the log does not say.

- The log line gets the largest step of the nose, in numbers only.
- `"on"` starts with today's limit. It is lowered only if at least 20 real unlocks show
  that there is room, and then in a change of its own that the user approves.

## Before switching on

1. `"on"` is built and installed, and the setting stays `"log"`.
2. The user goes on unlocking normally with a slight turn, on several days. At least 18
   of the latest 20 complete measurements must pass. INCOMPLETE ones do not count.
3. The user decides. If something goes wrong, the password always works, and `"log"` or
   `"off"` in `/etc/face-auth.toml` brings back today's behaviour at the next scan.

## Goals

- A flat photo, held still or tilted, is refused.
- `"off"` and `"log"` let in exactly those who are let in today, and count as today.

## Known gaps, accepted by the user on 2026-12-24

- **One photo that is bent and tilted** can pass: 0.28 by calculation.
- **Three or more photos from slightly different sides**, switched quickly, can pass.
- 3D masks, and replacing the camera inside the laptop.
- No real infrared print has been tried. The README must say so, and must not call the
  check photo-proof.

## Known effects

- Unlocking takes about 3 seconds instead of 1.
- Someone who forgets to turn their head in 5 scans in a row, which takes under a minute
  at the lock screen, has to type the password, and faces are refused for 10 minutes.
- Looking at the lock screen for 3 seconds without turning and then typing the password
  leaves one failed scan. A password does not clear the count.
- The lock screen service has 15 seconds: up to 6 waiting for an earlier scan, then 8.
  That leaves under a second for starting up. If it runs out, the result is "ask for the
  password". Login has 15 seconds and no such wait.

## Approaches

- **A. No hint (chosen by the user).** Smallest change, and nothing new runs in the lock
  screen. The user has to remember the turn.
- **B. Hint through KDE.** By its source, Plasma 6.8.4 replaces the fingerprint text for
  about 2 seconds if the login module sends an error message. Needs a module of our own
  and is not tried. Can be added later. Corrects the earlier design, which said that KDE
  cannot show a hint.
- **C. Change KDE's lock screen files.** Rejected: updates overwrite them, and a mistake
  could break the lock screen.
- **Asking for a random direction.** Rejected: someone with photos can read it too.

## Testing

Automated, without a camera:

- a flat face that matches is refused, still and tilted, and a solid one that turns passes
- wrong face, no face, camera error and cancelling never let anyone in
- the window ends at 5 or 8 seconds as described
- each rule under "Counting failed scans", above all that a matching photo does not clear
  the count
- `"off"` and `"log"` decide and count as before
- the tests of a face give the right reason

On the laptop, with the user: with `"on"` set for a short trial, unlock with a turn,
without one, by password during a scan, and with `sudo`.

## Builder's calls

These were not discussed with the user: the tests of a face follow the rule; the 3
seconds count from the first matching picture; the step limit stays until measured.
