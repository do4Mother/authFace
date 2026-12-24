//! Tells a solid face from a flat picture of one.
//!
//! A nose sticks out, so it shifts relative to the eyes and the mouth when the
//! head turns. On a flat picture it stays where it is.
//!
//! With `liveness = "on"` nobody is let in without it. That makes photos harder to
//! use, not impossible: see [`Movement`].

use crate::align::Landmarks;
use std::time::Duration;

/// How far the nose has to move, as a share of the distance between the eyes, or
/// between eyes and mouth. Twice what a flat picture reaches when it is tilted up
/// to 45 degrees each way, 30 cm away. A picture that is also bent can reach more.
pub const PASS_MARK: f32 = 0.18;

/// Pictures come about every 130 ms.
pub(crate) const MAX_GAP: Duration = Duration::from_millis(600);
/// Between two pictures, as a share of the size of the face.
const MAX_JUMP: f32 = 0.5;
const MAX_RESIZE: f32 = 1.25;
/// Of the nose, between two pictures.
const MAX_STEP: f32 = 0.15;

/// How far the nose of one face has moved while it was watched.
///
/// Only an unbroken run of pictures counts, so that somebody else's moving head
/// does not. Swapping two photos taken from very different sides does not count
/// either, but photos with smaller steps between them can still pass, and so can one
/// photo that is bent and tilted. Both are known and accepted.
#[derive(Debug, Default)]
pub struct Movement {
    run: Vec<Sample>,
    /// A picture whose nose is somewhere else. The next one tells whether it was
    /// a mistake of the detector.
    odd: Option<Sample>,
    last_seen: Duration,
    moved: f32,
    largest_step: f32,
    passed_after: Option<Duration>,
    restarts: u32,
}

#[derive(Debug, Clone, Copy)]
struct Sample {
    /// Between the eyes, and between eyes and mouth. The same wherever, however
    /// large and at whatever angle the face is in the picture.
    nose: [f32; 2],
    middle: [f32; 2],
    size: f32,
}

impl Movement {
    /// Adds a picture of a face that matches, taken `at` this time of the scan.
    pub fn matched(&mut self, landmarks: &Landmarks, at: Duration) {
        let Some(sample) = Sample::new(landmarks) else {
            return self.interrupted();
        };
        let gap = at.saturating_sub(self.last_seen);
        self.last_seen = at;
        if let Some(last) = self.run.last() {
            if gap > MAX_GAP || !sample.follows(last) {
                self.interrupted();
            } else if sample.step(last) > MAX_STEP {
                match self.odd.take() {
                    // It stays there, so it was no mistake.
                    Some(odd) if sample.step(&odd) <= MAX_STEP => {
                        self.interrupted();
                        self.run.push(odd);
                    }
                    _ => {
                        self.odd = Some(sample);
                        return;
                    }
                }
            }
        }
        self.odd = None;
        self.run.push(sample);
        if let [.., before, last] = self.run.as_slice() {
            self.largest_step = self.largest_step.max(last.step(before));
        }
        self.moved = self.moved.max(spread(&self.run));
        if self.moved >= PASS_MARK && self.passed_after.is_none() {
            self.passed_after = Some(at);
        }
    }

    /// To be called for a picture without a face, or with one that does not match.
    pub fn interrupted(&mut self) {
        if !self.run.is_empty() {
            self.restarts += 1;
        }
        self.run.clear();
        self.odd = None;
    }

    /// The furthest in any run.
    pub fn moved(&self) -> f32 {
        self.moved
    }

    /// Of the nose, between two pictures of a run. Shows whether `MAX_STEP` could be
    /// lower without refusing real heads.
    pub fn largest_step(&self) -> f32 {
        self.largest_step
    }

    pub fn passed_after(&self) -> Option<Duration> {
        self.passed_after
    }

    pub fn restarts(&self) -> u32 {
        self.restarts
    }
}

impl Sample {
    /// `None` if the points cannot be those of a face.
    fn new(&[left_eye, right_eye, nose, left_mouth, right_mouth]: &Landmarks) -> Option<Self> {
        let minus = |a: [f32; 2], b: [f32; 2]| [a[0] - b[0], a[1] - b[1]];
        let between = |a: [f32; 2], b: [f32; 2]| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
        let cross = |a: [f32; 2], b: [f32; 2]| a[0] * b[1] - a[1] * b[0];

        let eyes = between(left_eye, right_eye);
        let mouth = between(left_mouth, right_mouth);
        let (across, down) = (minus(right_eye, left_eye), minus(mouth, eyes));
        let nose = minus(nose, eyes);
        let area = cross(across, down);
        let sample = Self {
            nose: [cross(nose, down) / area, cross(across, nose) / area],
            middle: between(eyes, mouth),
            size: area.sqrt(),
        };
        let numbers = [sample.nose[0], sample.nose[1], sample.middle[0], sample.middle[1]];
        (area >= 1.0 && area.is_finite() && numbers.iter().all(|n| n.is_finite())).then_some(sample)
    }

    /// Whether this can be the same face one picture after `last`.
    fn follows(&self, last: &Sample) -> bool {
        let resize = self.size / last.size;
        distance(self.middle, last.middle) <= MAX_JUMP * last.size
            && (1.0 / MAX_RESIZE..=MAX_RESIZE).contains(&resize)
    }

    fn step(&self, last: &Sample) -> f32 {
        distance(self.nose, last.nose)
    }
}

/// Where the nose is relative to the eyes and the mouth: sideways from the middle,
/// as a share of the distance between the eyes, and downwards from the eyes, as a
/// share of the distance to the mouth. As the camera sees it, not mirrored.
pub(crate) fn nose_position(landmarks: &Landmarks) -> Option<[f32; 2]> {
    Sample::new(landmarks).map(|sample| sample.nose)
}

fn distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// How far the nose moved, sideways or up and down, whichever is more. Leaves out
/// the outermost picture at each end, because the detector can be wrong once.
fn spread(run: &[Sample]) -> f32 {
    let along = |axis: usize| {
        let mut values: Vec<f32> = run.iter().map(|sample| sample.nose[axis]).collect();
        values.sort_by(f32::total_cmp);
        match values.as_slice() {
            [_, low, .., high, _] => high - low,
            _ => 0.0,
        }
    };
    along(0).max(along(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::align::TEMPLATE;

    const PICTURE: Duration = Duration::from_millis(130);

    /// Millimetres on a face, with z towards the camera.
    type Shape = [[f32; 3]; 5];

    /// The recogniser's average face, with 63 mm between the eyes.
    fn shape(depth: impl Fn(usize, f32, f32) -> [f32; 3]) -> Shape {
        let scale = 63.0 / (TEMPLATE[1][0] - TEMPLATE[0][0]);
        std::array::from_fn(|i| {
            depth(i, (TEMPLATE[i][0] - 56.0) * scale, (TEMPLATE[i][1] - 72.0) * scale)
        })
    }

    fn flat() -> Shape {
        shape(|_, x, y| [x, y, 0.0])
    }

    fn solid() -> Shape {
        shape(|i, x, y| [x, y, if i == 2 { 25.0 } else { 0.0 }])
    }

    /// Paper rolled round an upright cylinder, towards the camera if positive.
    fn bent(radius: f32) -> Shape {
        shape(|_, x, y| {
            let angle = x / radius;
            [radius * angle.sin(), y, radius * (angle.cos() - 1.0)]
        })
    }

    /// As a camera sees it that is `distance` millimetres away.
    fn seen(shape: &Shape, yaw: f32, pitch: f32, distance: f32) -> Landmarks {
        let ((sy, cy), (sp, cp)) = (yaw.to_radians().sin_cos(), pitch.to_radians().sin_cos());
        shape.map(|[x, y, z]| {
            let (x, z) = (x * cy + z * sy, z * cy - x * sy);
            let (y, z) = (y * cp - z * sp, y * sp + z * cp);
            let scale = 768.0 / (distance - z);
            [320.0 + x * scale, 180.0 + y * scale]
        })
    }

    /// Turns the shape slowly from one side to the other, `limit` degrees each.
    fn turned(shape: &Shape, limit: f32, distance: f32) -> Movement {
        let mut movement = Movement::default();
        let steps = 40;
        for (i, k) in (0..=steps).chain((0..steps).rev()).enumerate() {
            let angle = (k as f32 / steps as f32 * 2.0 - 1.0) * limit;
            // Sideways on the way there, up and down as well on the way back.
            let pitch = if i > steps { angle } else { limit };
            movement.matched(&seen(shape, angle, pitch, distance), PICTURE * i as u32);
        }
        movement
    }

    #[test]
    fn a_turning_head_passes() {
        for distance in [300.0, 500.0, 800.0] {
            let movement = turned(&solid(), 15.0, distance);
            assert!(movement.passed_after().is_some(), "{distance}: {movement:?}");
            assert_eq!(movement.restarts(), 0, "{distance}");
        }
    }

    #[test]
    fn a_head_that_is_still_does_not_pass() {
        assert_eq!(turned(&solid(), 2.0, 500.0).passed_after(), None);
    }

    #[test]
    fn moving_a_flat_picture_shows_nothing() {
        let mut movement = Movement::default();
        for i in 0..60 {
            let (sin, cos) = (i as f32 * 0.01).sin_cos();
            let size = 1.0 + i as f32 * 0.01;
            let face = seen(&flat(), 0.0, 0.0, 600.0).map(|[x, y]| {
                let (x, y) = ((x - 320.0) * size, (y - 180.0) * size);
                [x * cos - y * sin + 200.0 + i as f32, x * sin + y * cos + 180.0]
            });
            movement.matched(&face, PICTURE * i);
        }
        assert!(movement.moved() < 0.001, "{movement:?}");
        assert_eq!(movement.restarts(), 0);
    }

    /// The pass mark is twice what a tilted flat picture reaches.
    #[test]
    fn a_tilted_flat_picture_stays_below_half_the_pass_mark() {
        for distance in [300.0, 500.0, 800.0] {
            let moved = turned(&flat(), 45.0, distance).moved();
            assert!(moved <= PASS_MARK / 2.0, "{distance}: {moved}");
        }
    }

    #[test]
    fn a_slightly_bent_picture_does_not_pass() {
        for radius in [150.0, -150.0] {
            let movement = turned(&bent(radius), 25.0, 500.0);
            assert_eq!(movement.passed_after(), None, "{radius}: {movement:?}");
        }
    }

    /// Not wanted, but true: a reminder for whoever wants to rely on this.
    #[test]
    fn a_strongly_bent_and_tilted_picture_can_pass() {
        assert!(turned(&bent(60.0), 45.0, 500.0).passed_after().is_some());
    }

    #[test]
    fn two_photos_swapped_do_not_pass() {
        let sides = [-20.0, 20.0].map(|yaw| seen(&solid(), yaw, 0.0, 500.0));
        for each in [1, 2, 5] {
            let mut movement = Movement::default();
            for i in 0..60 {
                movement.matched(&sides[i / each % 2], PICTURE * i as u32);
            }
            assert_eq!(movement.passed_after(), None, "{each}: {movement:?}");
        }
    }

    /// Not wanted, but true, see [`Movement`].
    #[test]
    fn swapping_similar_photos_can_pass() {
        let sides = [-18.0, 0.0, 18.0, 0.0].map(|yaw| seen(&solid(), yaw, 0.0, 500.0));
        let mut movement = Movement::default();
        for i in 0..60 {
            movement.matched(&sides[i % 4], PICTURE * i as u32);
        }
        assert!(movement.passed_after().is_some());
    }

    /// Shows a head turned to one side, then `between`, then to the other.
    fn interrupted(between: impl Fn(&mut Movement, Duration)) -> Movement {
        let mut movement = Movement::default();
        let half = |movement: &mut Movement, from: f32, start: Duration| {
            for i in 0..10 {
                let face = seen(&solid(), from + i as f32, 0.0, 500.0);
                movement.matched(&face, start + PICTURE * i);
            }
        };
        half(&mut movement, -10.0, Duration::ZERO);
        between(&mut movement, PICTURE * 10);
        half(&mut movement, 0.0, PICTURE * 11);
        half(&mut movement, 10.0, PICTURE * 21);
        movement
    }

    #[test]
    fn an_unbroken_run_is_needed() {
        let whole = interrupted(|_, _| {});
        assert!(whole.passed_after().is_some(), "{whole:?}");
        let broken = interrupted(|movement, _| movement.interrupted());
        assert!(broken.moved() < whole.moved() * 0.8, "{broken:?}");
        assert_eq!(broken.restarts(), 1);
    }

    #[test]
    fn a_gap_in_time_starts_again() {
        let mut movement = Movement::default();
        let sides = [0.0, 5.0, 10.0, 15.0, 20.0].map(|yaw| seen(&solid(), yaw, 0.0, 500.0));
        for (i, face) in sides.iter().enumerate() {
            movement.matched(face, Duration::from_secs(i as u64));
        }
        assert_eq!(movement.moved(), 0.0);
        assert_eq!(movement.restarts(), 4);
    }

    #[test]
    fn another_place_in_the_picture_starts_again() {
        let mut movement = Movement::default();
        let face = seen(&solid(), 0.0, 0.0, 500.0);
        movement.matched(&face, Duration::ZERO);
        movement.matched(&face.map(|[x, y]| [x + 100.0, y]), PICTURE);
        assert_eq!(movement.restarts(), 1);
    }

    #[test]
    fn one_odd_picture_changes_nothing() {
        for wrong in [8.0, 30.0] {
            let mut movement = Movement::default();
            for i in 0..20 {
                let mut face = seen(&solid(), 0.0, 0.0, 500.0);
                if i == 10 {
                    face[2][0] += wrong;
                }
                movement.matched(&face, PICTURE * i);
            }
            assert!(movement.moved() < 0.001, "{wrong}: {movement:?}");
            assert_eq!(movement.restarts(), 0, "{wrong}");
        }
    }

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

    #[test]
    fn impossible_faces_are_harmless() {
        let mut movement = Movement::default();
        for face in [[[0.0; 2]; 5], [[f32::NAN; 2]; 5], [[f32::INFINITY; 2]; 5]] {
            movement.matched(&face, Duration::ZERO);
        }
        assert_eq!((movement.moved(), movement.passed_after()), (0.0, None));
    }
}
