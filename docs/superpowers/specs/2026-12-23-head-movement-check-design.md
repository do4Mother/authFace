# Head movement check

Status: approved 2026-12-23, log-only stage

## Intent

Refuse a flat picture of the user, above all a printed infrared photo. Windows Hello
was beaten by one in 2017. The user wants security close to Windows Hello, accepts a
failed scan now and then, but does not want to type the password often.

## How it works

A nose sticks out. When a head turns, the nose shifts relative to the eyes and the
mouth. On a flat picture it stays where it is, apart from a small perspective error.

For every picture the detector already finds the eyes, nose and mouth corners. The
**nose position** is where the nose lies between the eyes (sideways) and between eyes
and mouth (up and down), so moving, resizing or rotating the face in the picture does
not change it. The check passes once the nose position has moved further than the
**pass mark** within one scan.

First measurement, one person, 13 seconds, sitting normally: sideways spread 0.26. The
same face as a simulated flat photo, tilted up to 25 degrees: 0.044. Not measured:
other people, how soon the movement comes, bent photos, a real print.

## Behaviour

- The user is let in when the face matches **and** the check has passed. The order
  does not matter, and nothing needs to be enrolled again.
- Someone who sits still turns their head slightly. The KDE lock screen cannot show
  this hint, because its wording is fixed.
- Only an unbroken run of pictures counts. Every one must match the user. A picture
  without a face or with another face, a gap in time, or a sudden jump starts the run
  again. Otherwise someone could move their own head, or swap two photos taken from
  different sides.
- One odd picture is not enough to pass, because the detector can be wrong once.
- While a matching face is in view, a scan may go on to 8 seconds instead of 5.
- A matching face without movement gives "no match", and the log says why.
- Such a scan counts towards the 5 failed scans once the face has been in view for
  3 seconds, even if it is cancelled then. The count is cleared only by a full pass.

## Setting

`liveness` in `/etc/face-auth.toml`:

| Value | Effect |
|---|---|
| `"off"` (default) | As today |
| `"log"` | Unlocks as today. The log also says whether the check would have passed, after how long, and how far the nose moved. No pictures |
| `"on"` | The check is required |

A user's own settings can only make this stricter. An unknown value is an error, which
means password only.

## Steps

1. Build the check with `"log"` and use it for normal unlocking. No separate test is
   needed.
   Unlocks end at the first match, too soon to measure. So at the lock screen the
   camera stays on for up to 5 seconds after the unlock, 8 in all.
2. After about 20 unlocks, set the pass mark. It must be at least twice what any
   simulated flat photo reaches, 30 cm away or further and tilted up to 45 degrees.
   That is 0.18. Measuring ends at the mark, so a higher one needs new measurements.
3. Switch to `"on"` only if at least 18 of the 20 would have passed within 8 seconds,
   and the user agrees. If not, stop and reconsider: no lower pass mark to make it fit.
4. Try a real infrared print when there is one. Until then the README says that the
   check has not been tried against one.

## Goals

- A flat photo of the user is refused, held still or tilted.
- Any fault in the check ends in "ask for the password".
- `"off"` and `"log"` let in exactly those who are let in today.

## Non-goals

- 3D masks, and replacing the camera inside the laptop.
- Several photos from slightly different sides, shown in turn. They can still pass in
  the log-only stage. **This must be solved, or accepted by the user, before `"on"`.**
- A photo that is bent and tilted. By calculation, bent as if round a cylinder of
  8 cm radius and tilted up to 45 degrees each way, it reaches 0.28, as much as a real
  head turned by 15 degrees. A mark that stops it would stop the user too.
- Finding out why some scans take 5 seconds. The log from step 1 may show it.

## Approaches

- **A. Head movement (chosen).** Uses what the detector already finds, and can be
  tested without a printer. Costs: some movement, and possibly slower unlocks.
- **B. Also the normal camera.** Looks for skin colour. Fails in the dark, and a colour
  print may pass.
- **C. A ready-made anti-spoofing model.** Trained for other cameras, with no way to
  tell here whether it works.
- **Infrared light on and off.** Stops screens, which already show no face on this
  camera. Paper reflects the light as skin does.

## Known effects

- `sudo` and login also need the movement when the check is `"on"`.
- An 8 second scan must fit the time limits of the lock screen service (15 s) and the
  login module (15 s). The plan checks each limit, including the wait for an earlier
  scan.
