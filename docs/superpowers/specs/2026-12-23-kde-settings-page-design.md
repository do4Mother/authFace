# Face Unlock page in KDE System Settings

Status: approved 2026-12-23, changed after the camera test (see "What the camera test showed")

## Intent

Register a face from KDE's System Settings, with a guide that has the user turn their
head. Today it takes a terminal, or an app made for GNOME, and saves five pictures
from about the same angle.

## What the user sees

Reading this as: a settings page for the owner of the laptop, in KDE's own style with
one guided moment like face registration on iOS, dial ENERGY 1 / RHYTHM 1 / MOTION 2.
The direction is the user's own wish: head movement "like iOS".

### The page: System Settings > Security & Privacy > Face Unlock

```
 Face Unlock

   Your face is registered.               [ Register again ]
   Glasses or a new look                  [ Add another look ]
   Check that it recognises you           [ Test ]
```

Before the first time there is one line, "No face is registered. You unlock with your
password.", and one button, "Register your face".

### Registering

A window of its own over the settings, with one thing to look at:

```
                  | | | | |
              \ \           / /
            -     .-------.     -
           -     /         \     -
           -    |  camera   |    -        ticks round the picture
           -     \ picture /     -        turn green where the head
            -     '-------'     -         has already pointed
              / /           \ \
                  | | | | |

        Move your head slowly in a circle

        [ Cancel ]        I cannot move my head
```

1. **Find the face.** The camera picture sits in a rounded square, with corner marks.
   "Place your face in the frame." Once one face is there and large enough, the square
   draws together into a circle and the ticks grow out of its edge.
2. **Look straight** for a moment, until the straight pictures are taken.
3. **Move the head in a circle.** The ticks on the side where the head points become
   longer and green. Any order works. The picture is mirrored, so turning right lights
   the right side.
4. **Done.** The ticks join into a closed ring, a tick mark is drawn in the middle, and
   the text says "Your face is registered". One button: "Done".

"I cannot move my head" registers 19 straight pictures instead.

If a direction will not fill, "Finish" appears once 5 of the 8 are done. Spare straight
pictures then make up the 19.

### Motion, and what each one is for

| Movement | Purpose | Length |
|---|---|---|
| Square becomes circle | Says: face found, now it starts | 400 ms |
| Tick grows and turns green | Shows which directions are done | 250 ms, one after the other |
| Ticks towards the head stretch a little | Shows at once that movement is seen | follows the head |
| Circle dims, text changes | Something is wrong, and what | 150 ms |
| Ring closes, tick mark is drawn | Finished | 500 ms, once |

- Nothing loops. When nothing happens, nothing moves.
- The lengths follow KDE's animation speed. With animations switched off, states change
  at once and the page works the same.
- The camera gives about 5 usable pictures a second, because every other one is dark.
  The picture is less smooth than on a phone. The ticks are drawn at full speed and
  glide between pictures.

### Look, and why

- **Colours, font and buttons come from the KDE theme,** light or dark, because the page
  is one of many in System Settings.
- **Green only in the ring and the final tick mark,** the theme's own "positive" colour,
  because progress is the one thing to watch.
- **No shadows, glow, blur or cards.** The ring is the only special element.
- **Only the movement follows iOS.** No Apple name, icon, sound or picture is used. The
  page's icon is one that KDE's icon theme already has.

### For everyone

- Everything works with the keyboard. Escape cancels, the focus is always visible.
- Finished ticks are longer as well as green, so colour is not needed to tell.
- A screen reader gets each instruction, and progress such as "3 of 8 directions".
- Text has a contrast of at least 4.5 to 1, ticks 3 to 1, in light and dark.
- The window fits small screens and large fonts; the ring shrinks before the text does.

### When something is wrong

The camera picture dims, and the text says what to do:

| Situation | Text |
|---|---|
| Starting | Starting the camera |
| No face | Place your face in the frame |
| Too far away | Move closer |
| Too dark or too bright | The camera cannot see your face clearly. Try other light. |
| Two faces | Only one person can be in view |
| Turned too far | Turn back a little |
| Stopped moving for 8 seconds | Keep moving your head until the ring is full |
| Not the same face | This does not look like the same face. Start again. |
| Camera in use | Another program is using the camera. Close it and try again. |
| No camera | No built-in infrared camera was found. |
| Password prompt cancelled | Nothing was changed. |
| Not finished after 90 seconds | This took too long. Your saved face was not changed. |

### The other two buttons

- **Add another look** does the same and keeps the saved pictures. The straight
  pictures have to match the saved face, otherwise it says to register again.
- **Test** scans once and says "This is you" or "Not recognised".
- All three ask for the password. Whether a face is registered is shown without it.
- Cancelling stops the camera. The saved face stays as it was until the ring is full.

## How it is built

- **`face-setup`** (Rust, runs as root) owns the camera, decides everything and saves.
  It writes its progress and a small camera picture to the page through a pipe.
  Pictures are never written to disk. It is a program of its own and not an option of
  `face-enroll`, because it takes a single word (`register`, `add`, `test` or `status`)
  and nothing else. `status` needs no password, so it must not accept a path or a user.
- **The page** (QML and a thin C++ part, as KDE requires) only shows that and starts
  the program. It runs as the user and decides nothing.
- **`pkexec`** connects them, with authFace's own rules: registering and testing ask
  for an administrator password every time. Asking whether a face is registered needs
  none, and answers only for the user who asks.
- The page is installed by a separate `deploy-kde.sh`, so face unlock itself does not
  depend on KDE development packages.

### Directions

The nose position from the head movement check says where the head points, compared
with the straight pictures of the same session. Small turns only. Upward turns need less
movement than the others, because the nose shifts less. The ring has 48 ticks in 8 directions of 6. Two pictures are saved for each
direction and three straight ones, 19 in all. Today it is 5.

## Rules for safety

- The password prompt must never accept a face. Otherwise whoever passes as the user
  could register themselves for good.
- Every turned picture must match the straight ones with the normal pass mark. So a
  second person in view, or a swap halfway, cannot get saved.
- With more than one face in view nothing is saved.
- Only the built-in camera, by the same rule as for unlocking.
- The guided mode registers only the user who started it.
- The program decides which direction is done. The page only draws it.
- The program stops when the page goes away, and after 90 seconds in any case.

## What the camera test showed

One session of 20 seconds, one light, one face, on the reference laptop. 47 pictures, most
of them with the head turned, compared with three sets saved moments earlier:

| Saved | Matched | Typical | Lowest |
|---|---|---|---|
| 5 straight, as today | 47 of 47 | 0.80 | 0.67 |
| 19 straight | 47 of 47 | 0.92 | 0.83 |
| 13 from straight and 5 directions | 47 of 47 | 0.92 | 0.77 |

- More pictures help. Head turns do not help beyond that. The circle stays because the
  user wants it, not because it recognises better.
- Turned heads are probably not what breaks the run of matching pictures.
- Up and both upper corners were never reached with one limit for all directions.

## Steps

1. A second camera run of 10 seconds for the limits of each direction.
2. `face-setup`, with tests that need no camera.
3. The password rules.
4. The page, its installer, and the documentation.
5. Try it on the laptop together: every button, cancel halfway, a second person in
   view, light and dark, keyboard only, animations switched off.

## Goals

- A new user can register without a terminal in under a minute.
- Unlocking matches at least as often as before.

## Non-goals

- Changing the pass mark, the pause or `liveness` from the page.
- Removing a face, or managing other accounts. Can follow later.
- GNOME. The existing app stays as it is and can use the guided mode later.

## Approaches

- **A. KDE settings page (chosen).** Next to the other settings, in KDE's look. Costs:
  the most work, KDE only, and it may have to be rebuilt after a large Plasma update.
- **B. Improve the existing GTK app.** Less work, also for GNOME, but a separate window
  that looks out of place in KDE.

## Known effects

- More saved angles make it slightly easier for another person to match. The pass mark
  of 0.60 has been checked against only one other person, briefly.
- Registering again changes the head movement results, so the count of 20 unlocks
  starts again afterwards.
- While registering, the lock screen and `sudo` find the camera in use.
- A photo could be registered by someone who has the password. They need no photo.
