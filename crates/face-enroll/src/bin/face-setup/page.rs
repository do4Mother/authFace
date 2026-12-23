//! What goes to and from the settings page, through standard output and input.
//!
//! Lines of text. `picture <size>` is followed by size x size bytes of grey.

use anyhow::Result;
use face_auth_core::capture::IrFrame;
use face_auth_core::guided::{mirrored, Ask, Failure, Problem, Screen, Stage, State};
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

const PICTURE_SIZE: u32 = 240;

pub struct Page<W> {
    out: W,
    asks: mpsc::Receiver<Ask>,
    gone: Arc<AtomicBool>,
}

impl<W: Write> Page<W> {
    /// Listens to `input` until it ends, which means that the page is gone.
    pub fn new(out: W, input: impl BufRead + Send + 'static) -> Self {
        let gone = Arc::new(AtomicBool::new(false));
        let (sender, asks) = mpsc::channel();
        let ended = gone.clone();
        std::thread::spawn(move || {
            for line in input.lines() {
                let ask = match line.as_deref() {
                    Ok("straight-only") => Ask::StraightOnly,
                    Ok("finish") => Ask::Finish,
                    _ => break,
                };
                if sender.send(ask).is_err() {
                    break;
                }
            }
            ended.store(true, Ordering::Relaxed);
        });
        Self { out, asks, gone }
    }

    pub fn gone_flag(&self) -> Arc<AtomicBool> {
        self.gone.clone()
    }

    pub fn line(&mut self, line: &str) -> Result<()> {
        writeln!(self.out, "{line}")?;
        Ok(self.out.flush()?)
    }
}

impl<W: Write> Screen for Page<W> {
    fn picture(&mut self, picture: &IrFrame) -> Result<()> {
        writeln!(self.out, "picture {PICTURE_SIZE}")?;
        self.out.write_all(&mirrored(picture, PICTURE_SIZE))?;
        Ok(self.out.flush()?)
    }

    fn state(&mut self, state: &State) -> Result<()> {
        let stage = match state.stage {
            Stage::Find => "find",
            Stage::Straight => "straight",
            Stage::Circle => "circle",
        };
        let problem = match state.problem {
            None => "-",
            Some(Problem::Unclear) => "unclear",
            Some(Problem::NoFace) => "no-face",
            Some(Problem::SeveralFaces) => "several-faces",
            Some(Problem::TooFar) => "too-far",
            Some(Problem::TurnedTooFar) => "turned-too-far",
            Some(Problem::KeepMoving) => "keep-moving",
        };
        let done: String = state.done.iter().map(|done| if *done { '1' } else { '0' }).collect();
        let finish = u8::from(state.can_finish);
        self.line(&format!("state {stage} {problem} {:.3} {:.3} {done} {finish}", state.x, state.y))
    }

    fn asked(&mut self) -> Option<Ask> {
        self.asks.try_recv().ok()
    }

    fn gone(&self) -> bool {
        self.gone.load(Ordering::Relaxed)
    }
}

pub fn failure(failure: Failure) -> &'static str {
    match failure {
        Failure::SomeoneElse => "someone-else",
        Failure::NotTheSavedFace => "not-the-saved-face",
        Failure::TooManyLooks => "too-many-looks",
        Failure::TookTooLong => "took-too-long",
        Failure::Cancelled => "cancelled",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn writes_pictures_and_states() {
        let mut page = Page::new(Vec::new(), std::io::empty());
        page.picture(&IrFrame { data: vec![7 * 257; 640 * 400], width: 640, height: 400 }).unwrap();
        let state = State {
            stage: Stage::Circle,
            problem: Some(Problem::KeepMoving),
            x: 0.5,
            y: -1.0,
            done: [true, false, false, false, false, false, false, true],
            can_finish: true,
        };
        page.state(&state).unwrap();
        let head = b"picture 240\n";
        assert!(page.out.starts_with(head));
        let rest = &page.out[head.len()..];
        assert!(rest[..240 * 240].iter().all(|v| *v == 7));
        assert_eq!(&rest[240 * 240..], b"state circle keep-moving 0.500 -1.000 10000001 1\n");
    }

    #[test]
    fn hears_the_page_and_notices_when_it_ends() {
        for (input, asks) in [
            ("straight-only\nfinish\n", vec![Ask::StraightOnly, Ask::Finish]),
            ("finish\ncancel\nfinish\n", vec![Ask::Finish]),
            ("", vec![]),
        ] {
            let mut page = Page::new(Vec::new(), input.as_bytes());
            let start = Instant::now();
            while !page.gone() && start.elapsed() < Duration::from_secs(5) {
                std::thread::yield_now();
            }
            assert!(page.gone(), "{input:?}");
            assert_eq!(std::iter::from_fn(|| page.asked()).collect::<Vec<_>>(), asks);
        }
    }
}
