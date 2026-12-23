# Match the face, not the room

Status: approved 2026-12-23 (option B)

## Intent

Get as close to Windows Hello's security as this camera allows, without typing a
password often. An occasional failed scan is acceptable.

authFace shrinks the **whole picture** to 112x112 and gives that to the
recogniser, so the room is part of what is matched. In a test on 2026-12-23,
pictures with the user's face covered still scored a median of 0.85 against
pictures from the same recording; the pass mark is 0.60. Another person at the
same desk may therefore be accepted. That has not been tested directly.

## Behaviour

1. Find the largest face and its eyes, nose and mouth corners.
2. Rotate, scale and crop so those points land where the recogniser expects them.
3. Compare only that crop. No face or unusable points: keep scanning.

- Enrolment, unlock and the GUI test use the same steps.
- Faces saved by older versions are refused, and the password is asked for, until
  the user enrols again. The message says to run `sudo face-enroll`.

## Goals

- The room has no influence on the result.
- The user still passes in normal light, dim light, at different distances, and
  with glasses (after `--improve` if needed).
- A scan attempt takes about as long as today.

## Non-goals

- Liveness, trusted camera and scan limit. They are the next project.
- Refusing faces that are turned away. Reconsider together with liveness.

## Approaches

Best match against five normal-light frames, 22 lit frames per recording:

| | Normal | Dim | Glasses | Moving closer and back |
|---|---|---|---|---|
| A. Crop to the box of today's detector | 0.97 | 0.90 | 0.79 | 0.81 |
| **B. Straighten using landmarks (recommended)** | 0.98 | 0.96 | 0.84 | 0.92 |

Values are medians. B's lowest were 0.92, 0.91, 0.73 and 0.49; the 0.49 was the
first, overexposed frame at close range.

- **A** needs no new model, but matches worse in every changed condition.
- **B** needs a landmark detector. `det_500m.onnx` is in the InsightFace package
  that `deploy.sh` already downloads. It replaces the current detector.
- Using the network to ignore backgrounds by retraining it was ruled out: it needs
  far more data than one user can record.

## Decisions for the builder

- Detection and cropping use the frame **without** contrast equalisation, which
  scored the same or better in B on every recording's median.
- Pin the SHA-256 of `det_500m.onnx`, as for the other models.
- **The Rust runtime (tract 0.21.10) silently returns wrong scores for this model
  as shipped**: 1.00 for everything, fakes included. Its two `Resize` steps must be
  given a fixed 2x scale. With that change its scores agreed with ONNX Runtime.
  Make the change while loading, so that the pinned file stays the original.
- Refuse to authenticate if the detector reports a face in a blank picture. This
  guards against that fault coming back with a runtime update.
- Raise the version number of the saved-face file.
- Keep the pass mark at 0.60 until other people have been tested.

## Checks before it counts as done

- Automatic tests: changing the room around a face does not change the crop; a
  saved face from the old version is refused; the blank-picture guard works;
  known landmarks give the known crop.
- Scan time measured before and after.
- On the laptop: the user passes in the four conditions above.
- **At least one other person, at the same desk, is refused.** Without this the
  main claim is unproven, and the pass mark is a guess.

## Rollout

Face unlock stays on in its current form until the new version is installed.
Enrol again right after installing; the password works throughout.
