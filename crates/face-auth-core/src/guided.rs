//! Registers a face while the user turns the head.
//!
//! [`Guide`] decides from one picture after the other what is missing and what is
//! saved. [`run`] connects it to a camera and to whoever shows the progress.

use crate::align::Landmarks;
use crate::capture::IrFrame;
use crate::detector::Face;
use crate::liveness::nose_position;
use crate::storage::MAX_EMBEDDINGS;
use crate::verify::cosine_similarity;
use anyhow::Result;
use std::time::Duration;

/// How many pictures are saved. In a comparison on the reference laptop, 19 matched
/// clearly better than 5.
pub const PICTURES: usize = 19;
/// From each of the eight directions.
const PER_DIRECTION: usize = 2;
/// Straight pictures before the head has to move.
const STRAIGHT_FIRST: usize = 6;
/// With this many directions the user may finish early.
const ENOUGH_DIRECTIONS: usize = 5;

/// How far the nose moves for a direction to count, in the units of
/// [`nose_position`]. Comfortable turns on the reference laptop reached 0.75 to the
/// right, 0.55 to the left, 0.33 up and 0.18 down.
const SIDEWAYS: f32 = 0.12;
const UP: f32 = 0.08;
const DOWN: f32 = 0.06;
/// Times the limit above. Pictures from further round are not saved.
const FAR: f32 = 5.0;
/// Times the limit above. There the page shows the head as fully turned.
const FULLY_TURNED: f32 = 1.5;
/// The nose of somebody looking at the camera is about in the middle.
const STRAIGHT_NOSE: f32 = 0.15;

/// This many pictures of somebody else in a row end it. One can be a bad picture.
const STRANGER_LIMIT: usize = 5;
/// This many failures of the camera in a row end it.
const CAMERA_FAILURES: usize = 3;
const HINT_AFTER: Duration = Duration::from_secs(8);
pub const TIME_LIMIT: Duration = Duration::from_secs(90);

/// What is on a picture.
#[derive(Debug, Clone, PartialEq)]
pub enum Seen {
    /// Too dark or too bright.
    Unclear,
    Nothing,
    Several,
    /// A face that is too far away.
    Small,
    Face { embedding: Vec<f32>, landmarks: Landmarks },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Find,
    Straight,
    Circle,
}

/// Something the user can put right. It goes on after that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Unclear,
    NoFace,
    SeveralFaces,
    TooFar,
    TurnedTooFar,
    /// Turned away while straight pictures are taken.
    NotStraight,
    KeepMoving,
}

/// Why nothing was saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    SomeoneElse,
    NotTheSavedFace,
    TooManyLooks,
    TookTooLong,
    Cancelled,
}

/// What to show.
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub stage: Stage,
    pub problem: Option<Problem>,
    /// Where the head points in a mirror, right and down positive, at most 1 long.
    pub x: f32,
    pub y: f32,
    /// Clockwise from the top, in a mirror.
    pub done: [bool; 8],
    pub can_finish: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    Continue,
    /// Everything to be saved for the user, in place of what is there.
    Finished(Vec<Vec<f32>>),
    Failed(Failure),
}

pub struct Guide {
    /// The registered face, if this adds another look to it.
    saved: Option<Vec<Vec<f32>>>,
    threshold: f32,
    straight_only: bool,
    straight: Vec<Vec<f32>>,
    /// Of the first straight pictures.
    noses: Vec<[f32; 2]>,
    turned: [Vec<Vec<f32>>; 8],
    strangers: usize,
    last_progress: Duration,
    state: State,
}

impl Guide {
    /// With `saved`, a look is added to that face. Without, a new one is registered.
    pub fn new(saved: Option<Vec<Vec<f32>>>, threshold: f32) -> std::result::Result<Self, Failure> {
        let already = saved.as_ref().map_or(0, Vec::len);
        if already + PICTURES > MAX_EMBEDDINGS as usize {
            return Err(Failure::TooManyLooks);
        }
        Ok(Self {
            saved,
            threshold,
            straight_only: false,
            straight: Vec::new(),
            noses: Vec::new(),
            turned: Default::default(),
            strangers: 0,
            last_progress: Duration::ZERO,
            state: State {
                stage: Stage::Find,
                problem: None,
                x: 0.0,
                y: 0.0,
                done: [false; 8],
                can_finish: false,
            },
        })
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// Takes in a picture made `at` this time since the start.
    pub fn picture(&mut self, seen: Seen, at: Duration) -> Next {
        if at >= TIME_LIMIT {
            return Next::Failed(Failure::TookTooLong);
        }
        self.state.problem = None;
        let (embedding, landmarks) = match seen {
            Seen::Unclear => return self.problem(Problem::Unclear),
            Seen::Nothing => return self.problem(Problem::NoFace),
            Seen::Several => return self.problem(Problem::SeveralFaces),
            Seen::Small => return self.problem(Problem::TooFar),
            Seen::Face { embedding, landmarks } => (embedding, landmarks),
        };
        let Some(nose) = nose_position(&landmarks) else {
            return self.problem(Problem::NoFace);
        };
        if !embedding.iter().all(|v| v.is_finite()) {
            return Next::Continue;
        }
        if self.state.stage == Stage::Find {
            self.state.stage = Stage::Straight;
        }
        match self.state.stage {
            Stage::Circle => self.circle(embedding, nose, at),
            _ => self.look_straight(embedding, nose, at),
        }
    }

    /// The user cannot move the head.
    pub fn straight_only(&mut self) {
        self.straight_only = true;
        self.turned = Default::default();
        self.state.done = [false; 8];
        self.state.can_finish = false;
        (self.state.x, self.state.y) = (0.0, 0.0);
        if self.state.stage == Stage::Circle {
            self.state.stage = Stage::Straight;
        }
    }

    /// The user is content with the directions so far.
    pub fn finish(&mut self) -> Next {
        if self.state.can_finish {
            self.finished()
        } else {
            Next::Continue
        }
    }

    fn problem(&mut self, problem: Problem) -> Next {
        self.state.problem = Some(problem);
        Next::Continue
    }

    fn look_straight(&mut self, embedding: Vec<f32>, nose: [f32; 2], at: Duration) -> Next {
        // Somebody who cannot move the head may not be able to look straight either.
        if !self.straight_only && nose[0].abs() > STRAIGHT_NOSE {
            return self.problem(Problem::NotStraight);
        }
        let is_saved = self.saved.as_ref().is_none_or(|saved| self.matches(saved, &embedding));
        if !is_saved {
            return self.stranger(Failure::NotTheSavedFace);
        }
        if !self.straight.is_empty() && !self.matches(&self.straight, &embedding) {
            return self.stranger(Failure::SomeoneElse);
        }
        self.strangers = 0;
        self.keep_straight(embedding);
        if self.noses.len() < STRAIGHT_FIRST {
            self.noses.push(nose);
        }
        if self.straight_only {
            if self.straight.len() >= PICTURES {
                return self.finished();
            }
        } else if self.straight.len() >= STRAIGHT_FIRST {
            self.state.stage = Stage::Circle;
            self.last_progress = at;
        }
        Next::Continue
    }

    fn circle(&mut self, embedding: Vec<f32>, nose: [f32; 2], at: Duration) -> Next {
        let centre = [0, 1].map(|axis| median(self.noses.iter().map(|n| n[axis])));
        // The camera sees the user the other way round than a mirror does.
        let x = -(nose[0] - centre[0]) / SIDEWAYS;
        let y = nose[1] - centre[1];
        let y = y / if y < 0.0 { UP } else { DOWN };
        let turn = x.hypot(y);

        if turn > FAR {
            return self.problem(Problem::TurnedTooFar);
        }
        if !self.matches(&self.straight, &embedding) {
            // From the side even the right face may not match. It is not saved either way.
            if turn > FULLY_TURNED {
                return self.problem(Problem::TurnedTooFar);
            }
            return self.stranger(Failure::SomeoneElse);
        }
        self.strangers = 0;
        let shown = FULLY_TURNED.max(turn);
        (self.state.x, self.state.y) = (x / shown, y / shown);

        if turn < 1.0 {
            self.keep_straight(embedding);
        } else {
            let direction = (x.atan2(-y).to_degrees() / 45.0).round() as i32;
            let direction = direction.rem_euclid(8) as usize;
            let pictures = &mut self.turned[direction];
            if pictures.len() < PER_DIRECTION {
                pictures.push(embedding);
                self.last_progress = at;
            }
            self.state.done[direction] = pictures.len() == PER_DIRECTION;
        }

        let done = self.state.done.iter().filter(|done| **done).count();
        self.state.can_finish = done >= ENOUGH_DIRECTIONS;
        if done == self.state.done.len() {
            return self.finished();
        }
        if at.saturating_sub(self.last_progress) >= HINT_AFTER {
            return self.problem(Problem::KeepMoving);
        }
        Next::Continue
    }

    fn matches(&self, known: &[Vec<f32>], embedding: &[f32]) -> bool {
        known.iter().any(|k| {
            k.len() == embedding.len() && cosine_similarity(k, embedding) >= self.threshold
        })
    }

    fn stranger(&mut self, failure: Failure) -> Next {
        self.strangers += 1;
        if self.strangers >= STRANGER_LIMIT {
            Next::Failed(failure)
        } else {
            Next::Continue
        }
    }

    fn keep_straight(&mut self, embedding: Vec<f32>) {
        if self.straight.len() < PICTURES {
            self.straight.push(embedding);
        }
    }

    fn finished(&mut self) -> Next {
        let turned: Vec<_> = self.turned.iter().flatten().cloned().collect();
        // Spread over the whole time, since neighbours are almost the same.
        let wanted = (PICTURES - turned.len()).min(self.straight.len());
        let straight = (0..wanted).map(|i| self.straight[i * self.straight.len() / wanted].clone());
        let mut all = self.saved.clone().unwrap_or_default();
        all.extend(straight);
        all.extend(turned);
        Next::Finished(all)
    }
}

/// Faces narrower than this share of the picture's height are too far away.
const SMALLEST_FACE: f32 = 0.17;

/// Side and left edge of the middle of the picture, the part that is shown.
fn shown_square(width: u32, height: u32) -> (u32, u32) {
    let side = width.min(height);
    (side, (width - side) / 2)
}

/// What to make of the faces found in a picture of this size. `Ok` is the one face
/// to go on with.
pub(crate) fn only_face(faces: Vec<Face>, width: u32, height: u32) -> std::result::Result<Face, Seen> {
    let mut faces = faces.into_iter();
    let face = match (faces.next(), faces.next()) {
        (None, _) => return Err(Seen::Nothing),
        (Some(_), Some(_)) => return Err(Seen::Several),
        (Some(face), None) => face,
    };
    let [left, _, right, _] = face.bbox;
    let (side, start) = shown_square(width, height);
    let middle = (left + right) / 2.0;
    if middle < start as f32 || middle > (start + side) as f32 {
        return Err(Seen::Nothing);
    }
    if right - left < SMALLEST_FACE * height as f32 {
        return Err(Seen::Small);
    }
    Ok(face)
}

/// The middle of the picture as a mirror shows it, `size` pixels wide and high, one
/// byte for each.
pub fn mirrored(frame: &IrFrame, size: u32) -> Vec<u8> {
    let (side, start) = shown_square(frame.width, frame.height);
    let top = (frame.height - side) / 2;
    let edge = |i: u32| i * side / size;
    let mut picture = Vec::with_capacity((size * size) as usize);
    for y in 0..size {
        for x in (0..size).rev() {
            let (rows, columns) = (edge(y)..edge(y + 1).max(edge(y) + 1), edge(x)..edge(x + 1).max(edge(x) + 1));
            let count = (rows.len() * columns.len()) as u32;
            let sum: u32 = rows
                .flat_map(|row| columns.clone().map(move |column| (row, column)))
                .map(|(row, column)| ((top + row) * frame.width + start + column) as usize)
                .map(|i| frame.data.get(i).map_or(0, |v| u32::from(*v >> 8)))
                .sum();
            picture.push((sum / count.max(1)) as u8);
        }
    }
    picture
}

fn median(values: impl Iterator<Item = f32>) -> f32 {
    let mut values: Vec<f32> = values.collect();
    values.sort_by(f32::total_cmp);
    values.get(values.len() / 2).copied().unwrap_or(0.0)
}

/// What the user asks for while it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    StraightOnly,
    Finish,
}

/// Whoever shows the progress to the user.
pub trait Screen {
    fn picture(&mut self, picture: &IrFrame) -> Result<()>;
    fn state(&mut self, state: &State) -> Result<()>;
    fn asked(&mut self) -> Option<Ask>;
    /// Nobody is watching any more, or the user cancelled.
    fn gone(&self) -> bool;
    /// Asks once more, before saving. After a yes it is too late to cancel.
    fn may_save(&mut self) -> bool;
}

/// A picture, or an error once the given check says to stop.
type Capture<'a> = &'a mut dyn FnMut(&dyn Fn() -> bool) -> Result<IrFrame>;

/// Goes on until the guide has finished or failed. Saves nothing itself, but when it
/// has finished, the user can no longer cancel.
pub fn run(
    mut guide: Guide,
    screen: &mut dyn Screen,
    capture: Capture<'_>,
    look: &mut dyn FnMut(&IrFrame) -> Result<Seen>,
    elapsed: &dyn Fn() -> Duration,
) -> Result<Next> {
    let mut failures = 0;
    let next = loop {
        while let Some(ask) = screen.asked() {
            match ask {
                Ask::StraightOnly => guide.straight_only(),
                Ask::Finish => {
                    let next = guide.finish();
                    if next != Next::Continue {
                        return Ok(confirmed(next, screen));
                    }
                }
            }
        }
        let frame = match capture(&|| screen.gone()) {
            Err(_) if screen.gone() => break Next::Failed(Failure::Cancelled),
            Err(e) => {
                failures += 1;
                if failures >= CAMERA_FAILURES {
                    return Err(e);
                }
                tracing::warn!("capture failed: {e:#}");
                continue;
            }
            Ok(frame) => frame,
        };
        failures = 0;
        screen.picture(&frame)?;
        let next = guide.picture(look(&frame)?, elapsed());
        screen.state(guide.state())?;
        if screen.gone() {
            break Next::Failed(Failure::Cancelled);
        }
        if next != Next::Continue {
            break next;
        }
    };
    Ok(confirmed(next, screen))
}

fn confirmed(next: Next, screen: &mut dyn Screen) -> Next {
    if matches!(next, Next::Finished(_)) && !screen.may_save() {
        return Next::Failed(Failure::Cancelled);
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICTURE: Duration = Duration::from_millis(200);
    const ME: f32 = 0.0;
    const STRANGER: f32 = 1.2;

    /// A made-up head: who it is, and where the nose points as the camera sees it.
    fn face(who: f32, x: f32, y: f32) -> Seen {
        let landmarks = [
            [100.0, 100.0],
            [200.0, 100.0],
            [150.0 + 100.0 * x, 150.0 + 100.0 * y],
            [110.0, 200.0],
            [190.0, 200.0],
        ];
        // Turning changes the numbers a little, being someone else a lot.
        Seen::Face { embedding: vec![who.cos(), who.sin(), x, y], landmarks }
    }

    /// Where a nose has to be to point `far` times the limit in a direction, on
    /// screen, clockwise from the top.
    fn turned(direction: usize, far: f32) -> (f32, f32) {
        let angle = (direction as f32 * 45.0).to_radians();
        let (x, y) = (angle.sin() * far, -angle.cos() * far);
        (-x * SIDEWAYS, y * if y < 0.0 { UP } else { DOWN })
    }

    struct Session {
        guide: Guide,
        at: Duration,
    }

    impl Session {
        fn new() -> Self {
            Self::with(None)
        }

        fn with(saved: Option<Vec<Vec<f32>>>) -> Self {
            Self { guide: Guide::new(saved, 0.6).unwrap(), at: Duration::ZERO }
        }

        fn sees(&mut self, seen: Seen) -> Next {
            self.at += PICTURE;
            self.guide.picture(seen, self.at)
        }

        fn sees_again(&mut self, times: usize, seen: impl Fn() -> Seen) -> Next {
            let mut next = Next::Continue;
            for _ in 0..times {
                next = self.sees(seen());
                if next != Next::Continue {
                    break;
                }
            }
            next
        }

        fn looks_straight(&mut self) {
            assert_eq!(self.sees_again(STRAIGHT_FIRST, || face(ME, 0.0, 0.0)), Next::Continue);
            assert_eq!(self.guide.state().stage, Stage::Circle);
        }

        fn turns(&mut self, direction: usize) -> Next {
            let (x, y) = turned(direction, 1.5);
            self.sees_again(PER_DIRECTION, || face(ME, x, y))
        }
    }

    fn saved(next: Next) -> Vec<Vec<f32>> {
        match next {
            Next::Finished(embeddings) => embeddings,
            other => panic!("not finished: {other:?}"),
        }
    }

    #[test]
    fn a_full_circle_registers_all_directions() {
        let mut s = Session::new();
        assert_eq!(s.guide.state().stage, Stage::Find);
        s.sees(Seen::Nothing);
        assert_eq!(s.guide.state().stage, Stage::Find);
        s.looks_straight();
        for direction in 0..7 {
            assert_eq!(s.turns(direction), Next::Continue);
            let done = s.guide.state().done;
            assert!(done[direction] && done.iter().filter(|d| **d).count() == direction + 1);
        }
        assert_eq!(saved(s.turns(7)).len(), PICTURES);
    }

    #[test]
    fn the_picture_is_a_mirror() {
        let mut s = Session::new();
        s.looks_straight();
        // The nose moves to the left of the camera's picture: the user's right.
        s.sees(face(ME, -1.5 * SIDEWAYS, 0.0));
        assert!(s.guide.state().x > 0.5);
        s.sees(face(ME, -1.5 * SIDEWAYS, 0.0));
        assert_eq!(s.guide.state().done.iter().position(|d| *d), Some(2));
        s.sees(face(ME, 0.0, -1.5 * UP));
        assert!(s.guide.state().y < -0.5);
    }

    #[test]
    fn directions_are_judged_from_where_the_user_looks_straight() {
        // The camera sits above the screen, so the nose always points down a bit.
        let mut s = Session::new();
        s.sees_again(STRAIGHT_FIRST, || face(ME, 0.03, 0.06));
        assert_eq!(s.guide.state().stage, Stage::Circle);
        s.sees_again(5, || face(ME, 0.03, 0.06));
        assert_eq!(s.guide.state().done, [false; 8]);
        s.sees_again(PER_DIRECTION, || face(ME, 0.03, 0.06 - 1.5 * UP));
        assert!(s.guide.state().done[0]);
    }

    #[test]
    fn a_turned_head_is_not_taken_for_straight() {
        let mut s = Session::new();
        s.sees_again(30, || face(ME, 0.3, 0.0));
        assert_eq!(s.guide.state().stage, Stage::Straight);
        assert_eq!(s.guide.state().problem, Some(Problem::NotStraight));
    }

    #[test]
    fn who_cannot_look_straight_can_still_register() {
        let mut s = Session::new();
        s.sees_again(5, || face(ME, 0.3, 0.0));
        s.guide.straight_only();
        assert_eq!(saved(s.sees_again(PICTURES, || face(ME, 0.3, 0.0))).len(), PICTURES);
    }

    #[test]
    fn a_stranger_is_never_saved() {
        let mut s = Session::new();
        s.looks_straight();
        for direction in 0..7 {
            let (x, y) = turned(direction, 1.5);
            // Fewer in a row than what ends it.
            for _ in 0..STRANGER_LIMIT - 1 {
                assert_eq!(s.sees(face(STRANGER, x, y)), Next::Continue);
            }
            assert!(!s.guide.state().done[direction]);
            s.turns(direction);
        }
        for embedding in saved(s.turns(7)) {
            assert!(embedding[0] > 0.9, "saved a stranger: {embedding:?}");
        }
    }

    #[test]
    fn comfortable_turns_count() {
        // Measured on the reference laptop: the nose of somebody looking straight, and
        // on the way to a comfortable turn up, right, down and left.
        let rest = (-0.05, 0.02);
        for (direction, x, y) in [(0, -0.04, -0.12), (2, -0.35, 0.0), (4, -0.06, 0.18), (6, 0.45, 0.04)] {
            let mut s = Session::new();
            s.sees_again(STRAIGHT_FIRST, || face(ME, rest.0, rest.1));
            // Small movements are not a turn.
            s.sees_again(5, || face(ME, rest.0 + 0.03, rest.1 - 0.02));
            assert_eq!(s.guide.state().done, [false; 8]);
            s.sees_again(PER_DIRECTION, || face(ME, x, y));
            assert_eq!(s.guide.state().problem, None, "{direction}");
            assert_eq!(s.guide.state().done.iter().position(|d| *d), Some(direction));
        }
    }

    #[test]
    fn a_face_that_is_hard_to_recognise_from_the_side_does_not_end_it() {
        let mut s = Session::new();
        s.looks_straight();
        let (x, y) = turned(2, FAR * 0.9);
        let next = s.sees_again(3 * STRANGER_LIMIT, || face(STRANGER, x, y));
        assert_eq!(next, Next::Continue);
        assert_eq!(s.guide.state().problem, Some(Problem::TurnedTooFar));
        assert_eq!(s.guide.state().done, [false; 8]);
    }

    #[test]
    fn a_stranger_who_stays_ends_it() {
        let mut s = Session::new();
        s.looks_straight();
        let next = s.sees_again(STRANGER_LIMIT, || face(STRANGER, 0.0, 0.0));
        assert_eq!(next, Next::Failed(Failure::SomeoneElse));

        let mut s = Session::new();
        s.sees(face(ME, 0.0, 0.0));
        let next = s.sees_again(STRANGER_LIMIT, || face(STRANGER, 0.0, 0.0));
        assert_eq!(next, Next::Failed(Failure::SomeoneElse));
    }

    #[test]
    fn problems_are_named_and_pass() {
        let mut s = Session::new();
        s.looks_straight();
        for (seen, problem) in [
            (Seen::Nothing, Problem::NoFace),
            (Seen::Several, Problem::SeveralFaces),
            (Seen::Small, Problem::TooFar),
            (Seen::Unclear, Problem::Unclear),
            (face(ME, FAR * SIDEWAYS * 1.1, 0.0), Problem::TurnedTooFar),
        ] {
            s.sees(seen);
            assert_eq!(s.guide.state().problem, Some(problem));
            assert_eq!(s.guide.state().stage, Stage::Circle);
            s.sees(face(ME, 0.0, 0.0));
            assert_eq!(s.guide.state().problem, None);
        }
        assert_eq!(s.guide.state().done, [false; 8]);
    }

    #[test]
    fn a_head_that_stops_is_told_to_go_on() {
        let mut s = Session::new();
        s.looks_straight();
        s.turns(2);
        s.sees_again(30, || face(ME, 0.0, 0.0));
        assert_eq!(s.guide.state().problem, None);
        s.sees_again(15, || face(ME, 0.0, 0.0));
        assert_eq!(s.guide.state().problem, Some(Problem::KeepMoving));
        s.turns(3);
        assert_eq!(s.guide.state().problem, None);
    }

    #[test]
    fn it_can_be_finished_early_only_with_enough_directions() {
        let mut s = Session::new();
        s.looks_straight();
        for direction in 2..6 {
            s.turns(direction);
        }
        assert!(!s.guide.state().can_finish);
        assert_eq!(s.guide.finish(), Next::Continue);
        s.turns(6);
        assert!(s.guide.state().can_finish);
        s.sees_again(20, || face(ME, 0.0, 0.0));
        assert_eq!(saved(s.guide.finish()).len(), PICTURES);
    }

    #[test]
    fn straight_only_takes_as_many_straight_pictures() {
        let mut s = Session::new();
        s.looks_straight();
        s.turns(2);
        s.guide.straight_only();
        assert_eq!(s.guide.state().stage, Stage::Straight);
        assert_eq!(s.guide.state().done, [false; 8]);
        let embeddings = saved(s.sees_again(PICTURES, || face(ME, 0.0, 0.0)));
        assert_eq!(embeddings.len(), PICTURES);
        assert!(embeddings.iter().all(|e| e[2] == 0.0 && e[3] == 0.0));
    }

    #[test]
    fn it_gives_up_in_the_end() {
        let mut s = Session::new();
        s.looks_straight();
        let next = s.sees_again(1000, || face(ME, 0.0, 0.0));
        assert_eq!(next, Next::Failed(Failure::TookTooLong));
        assert!(s.at >= TIME_LIMIT && s.at < TIME_LIMIT + 2 * PICTURE);
        let mut s = Session::new();
        assert_eq!(s.sees_again(1000, || Seen::Nothing), Next::Failed(Failure::TookTooLong));
    }

    #[test]
    fn another_look_has_to_match_the_saved_face_and_keeps_it() {
        let old = vec![vec![1.0, 0.1, 0.0, 0.0]];
        let mut s = Session::with(Some(old.clone()));
        s.looks_straight();
        for direction in 0..7 {
            s.turns(direction);
        }
        let all = saved(s.turns(7));
        assert_eq!(all.len(), 1 + PICTURES);
        assert_eq!(all[0], old[0]);

        let mut s = Session::with(Some(old));
        let next = s.sees_again(STRANGER_LIMIT, || face(STRANGER, 0.0, 0.0));
        assert_eq!(next, Next::Failed(Failure::NotTheSavedFace));
    }

    #[test]
    fn another_look_needs_room() {
        let full = vec![vec![1.0, 0.0, 0.0, 0.0]; MAX_EMBEDDINGS as usize - PICTURES + 1];
        assert_eq!(Guide::new(Some(full), 0.6).err(), Some(Failure::TooManyLooks));
    }

    #[test]
    fn numbers_that_are_no_numbers_are_ignored() {
        let mut s = Session::new();
        s.looks_straight();
        let nan = Seen::Face { embedding: vec![f32::NAN; 4], landmarks: [[0.0; 2]; 5] };
        s.sees(nan);
        assert!(s.guide.state().x.is_finite());
        let Seen::Face { landmarks, .. } = face(ME, 1.5 * SIDEWAYS, 0.0) else { unreachable!() };
        s.sees_again(3, || Seen::Face { embedding: vec![f32::NAN; 4], landmarks });
        assert_eq!(s.guide.state().done, [false; 8]);
    }

    // ---- What is on a picture ----

    fn found(left: f32, width: f32) -> Face {
        Face { score: 0.9, bbox: [left, 100.0, left + width, 220.0], landmarks: [[0.0; 2]; 5] }
    }

    #[test]
    fn only_one_face_in_the_shown_part_counts() {
        let look = |faces| only_face(faces, 640, 400).map(|face| face.bbox[0]);
        assert_eq!(look(vec![found(260.0, 120.0)]), Ok(260.0));
        assert_eq!(look(vec![]), Err(Seen::Nothing));
        // Also when the second one is small, or outside of what is shown.
        assert_eq!(look(vec![found(260.0, 120.0), found(0.0, 40.0)]), Err(Seen::Several));
        assert_eq!(look(vec![found(0.0, 120.0)]), Err(Seen::Nothing));
        assert_eq!(look(vec![found(520.0, 120.0)]), Err(Seen::Nothing));
        assert_eq!(look(vec![found(300.0, 60.0)]), Err(Seen::Small));
    }

    #[test]
    fn the_shown_picture_is_the_mirrored_middle() {
        // Six wide, two high: the middle holds 3 4 above 5 6.
        let row = |a: u16, b: u16| [9, 9, a, b, 9, 9].map(|v| v * 257);
        let frame = IrFrame { data: [row(3, 4), row(5, 6)].concat(), width: 6, height: 2 };
        assert_eq!(mirrored(&frame, 2), [4, 3, 6, 5]);
        assert_eq!(mirrored(&frame, 1), [4]);
        assert_eq!(mirrored(&frame, 4).len(), 16);
        let broken = IrFrame { data: vec![], width: 6, height: 2 };
        assert_eq!(mirrored(&broken, 2), [0; 4]);
    }

    // ---- The loop round it ----

    #[derive(Default)]
    struct Page {
        asks: Vec<(usize, Ask)>,
        states: usize,
        gone_after: Option<usize>,
        refuses: bool,
        confirmed: usize,
    }

    impl Screen for Page {
        fn picture(&mut self, _: &IrFrame) -> Result<()> {
            Ok(())
        }
        fn state(&mut self, _: &State) -> Result<()> {
            self.states += 1;
            Ok(())
        }
        fn asked(&mut self) -> Option<Ask> {
            let i = self.asks.iter().position(|(after, _)| *after <= self.states)?;
            Some(self.asks.remove(i).1)
        }
        fn gone(&self) -> bool {
            self.gone_after.is_some_and(|after| self.states >= after)
        }
        fn may_save(&mut self) -> bool {
            self.confirmed += 1;
            !self.refuses
        }
    }

    fn run_with(page: &mut Page, mut look: impl FnMut(usize) -> Seen) -> Result<Next> {
        let ticks = std::cell::Cell::new(0u32);
        run(
            Guide::new(None, 0.6).unwrap(),
            page,
            &mut |_| {
                ticks.set(ticks.get() + 1);
                Ok(IrFrame { data: vec![0; 4], width: 2, height: 2 })
            },
            &mut |_| Ok(look(ticks.get() as usize)),
            &|| PICTURE * ticks.get(),
        )
    }

    #[test]
    fn the_page_can_ask_for_straight_only() {
        let mut page = Page { asks: vec![(8, Ask::StraightOnly)], ..Page::default() };
        let next = run_with(&mut page, |_| face(ME, 0.0, 0.0)).unwrap();
        assert_eq!(saved(next).len(), PICTURES);
    }

    #[test]
    fn asks_once_before_saving_and_takes_no_for_an_answer() {
        for refuses in [false, true] {
            let asks = vec![(0, Ask::StraightOnly)];
            let mut page = Page { asks, refuses, ..Page::default() };
            let next = run_with(&mut page, |_| face(ME, 0.0, 0.0)).unwrap();
            assert_eq!(next == Next::Failed(Failure::Cancelled), refuses);
            assert_eq!(page.confirmed, 1);
        }
        // Also when the user ends it early.
        let look = |i: usize| match i.checked_sub(STRAIGHT_FIRST + 1) {
            None => face(ME, 0.0, 0.0),
            Some(i) => {
                let (x, y) = turned((i / PER_DIRECTION).min(ENOUGH_DIRECTIONS - 1), 1.5);
                face(ME, x, y)
            }
        };
        let enough = STRAIGHT_FIRST + ENOUGH_DIRECTIONS * PER_DIRECTION;
        let mut page = Page { asks: vec![(enough, Ask::Finish)], refuses: true, ..Page::default() };
        assert_eq!(run_with(&mut page, look).unwrap(), Next::Failed(Failure::Cancelled));
        assert_eq!((page.states, page.confirmed), (enough, 1));
        // And never when there is nothing to save.
        let mut page = Page::default();
        run_with(&mut page, |_| Seen::Nothing).unwrap();
        assert_eq!(page.confirmed, 0);
    }

    #[test]
    fn a_hiccup_of_the_camera_does_not_end_it() {
        for (failures, ends) in [(CAMERA_FAILURES - 1, false), (CAMERA_FAILURES, true)] {
            let mut n = 0;
            let mut page = Page { asks: vec![(0, Ask::StraightOnly)], ..Page::default() };
            let result = run(
                Guide::new(None, 0.6).unwrap(),
                &mut page,
                &mut |_| {
                    n += 1;
                    // Twice, with good pictures in between.
                    anyhow::ensure!(n % 10 >= failures, "no picture");
                    Ok(IrFrame { data: vec![0; 4], width: 2, height: 2 })
                },
                &mut |_| Ok(face(ME, 0.0, 0.0)),
                &|| Duration::ZERO,
            );
            assert_eq!(result.is_err(), ends);
        }
    }

    #[test]
    fn a_page_that_goes_away_stops_it() {
        let mut page = Page { gone_after: Some(5), ..Page::default() };
        let next = run_with(&mut page, |_| face(ME, 0.0, 0.0)).unwrap();
        assert_eq!(next, Next::Failed(Failure::Cancelled));
        assert_eq!(page.states, 5);
    }

    #[test]
    fn a_page_that_goes_away_on_the_last_picture_saves_nothing() {
        let order: Vec<usize> = (0..8).flat_map(|d| [d; PER_DIRECTION]).collect();
        let last = STRAIGHT_FIRST + order.len();
        let mut page = Page { gone_after: Some(last), ..Page::default() };
        let look = |i: usize| match i.checked_sub(STRAIGHT_FIRST + 1) {
            None => face(ME, 0.0, 0.0),
            Some(i) => {
                let (x, y) = turned(order[i.min(order.len() - 1)], 1.5);
                face(ME, x, y)
            }
        };
        assert_eq!(run_with(&mut page, look).unwrap(), Next::Failed(Failure::Cancelled));
        let mut page = Page::default();
        assert_eq!(saved(run_with(&mut page, look).unwrap()).len(), PICTURES);
    }
}
