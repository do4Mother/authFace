//! What goes to and from the settings page, through standard output and input.
//!
//! Lines of text. `picture <size>` is followed by size x size bytes of grey.

use anyhow::Result;
use face_auth_core::capture::IrFrame;
use face_auth_core::guided::{mirrored, Ask, Failure, Problem, Screen, Stage, State};
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

const PICTURE_SIZE: u32 = 240;

enum Word {
    Ask(Ask),
    Save,
}

pub struct Page<W> {
    out: W,
    words: mpsc::Receiver<Word>,
    stop: Stopper,
}

/// Says that it is over, from another thread.
#[derive(Clone, Default)]
pub struct Stopper {
    gone: Arc<AtomicBool>,
    locked: Arc<AtomicBool>,
}

impl Stopper {
    pub fn is_gone(&self) -> bool {
        self.gone.load(Ordering::SeqCst)
    }

    /// The screen is locked.
    pub fn locked(&self) {
        self.locked.store(true, Ordering::SeqCst);
        self.gone.store(true, Ordering::SeqCst);
    }
}

impl<W: Write> Page<W> {
    /// Listens to `input` until it ends, which means that the page is gone.
    pub fn new(out: W, input: impl BufRead + Send + 'static) -> Self {
        let stop = Stopper::default();
        let (sender, words) = mpsc::channel();
        let ended = stop.gone.clone();
        std::thread::spawn(move || {
            for line in input.lines() {
                let word = match line.as_deref() {
                    Ok("straight-only") => Word::Ask(Ask::StraightOnly),
                    Ok("finish") => Word::Ask(Ask::Finish),
                    Ok("save") => Word::Save,
                    _ => break,
                };
                if sender.send(word).is_err() {
                    break;
                }
            }
            ended.store(true, Ordering::SeqCst);
        });
        Self { out, words, stop }
    }

    pub fn stopper(&self) -> Stopper {
        self.stop.clone()
    }

    pub fn why_gone(&self) -> &'static str {
        if self.stop.locked.load(Ordering::SeqCst) {
            "screen-locked"
        } else {
            failure(Failure::Cancelled)
        }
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
            Some(Problem::NotStraight) => "not-straight",
            Some(Problem::KeepMoving) => "keep-moving",
        };
        let done: String = state.done.iter().map(|done| if *done { '1' } else { '0' }).collect();
        let finish = u8::from(state.can_finish);
        self.line(&format!("state {stage} {problem} {:.3} {:.3} {done} {finish}", state.x, state.y))
    }

    fn asked(&mut self) -> Option<Ask> {
        // A "save" that was not asked for counts for nothing.
        self.words.try_iter().find_map(|word| match word {
            Word::Ask(ask) => Some(ask),
            Word::Save => None,
        })
    }

    fn gone(&self) -> bool {
        self.stop.is_gone()
    }

    fn may_save(&mut self) -> bool {
        // What was said before the question is no answer to it.
        self.words.try_iter().for_each(drop);
        if self.gone() || self.line("saving").is_err() {
            return false;
        }
        loop {
            match self.words.recv_timeout(Duration::from_millis(100)) {
                Ok(Word::Save) => return !self.stop.locked.load(Ordering::SeqCst),
                Ok(Word::Ask(_)) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return false,
                Err(mpsc::RecvTimeoutError::Timeout) if self.gone() => return false,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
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

    /// Input whose words come only after a while.
    struct Slow(Option<&'static [u8]>, Duration);
    impl std::io::Read for Slow {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(self.1);
            let words = self.0.take().unwrap_or(b"");
            out[..words.len()].copy_from_slice(words);
            Ok(words.len())
        }
    }

    #[test]
    fn saves_only_if_the_page_agrees_after_being_asked() {
        let later = Duration::from_millis(200);
        let ask = |words, wait| {
            let mut page = Page::new(Vec::new(), std::io::BufReader::new(Slow(Some(words), wait)));
            (page.may_save(), page.why_gone())
        };
        assert_eq!(ask(b"save\n", later), (true, "cancelled"));
        assert_eq!(ask(b"finish\nsave\n", later), (true, "cancelled"));
        assert_eq!(ask(b"finish\n", later), (false, "cancelled"));
        assert_eq!(ask(b"", later), (false, "cancelled"));
        // Said too early, by a page that is still there.
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"save\n").unwrap();
        let mut page = Page::new(Vec::new(), std::io::BufReader::new(reader));
        std::thread::sleep(later);
        std::thread::spawn(move || {
            std::thread::sleep(later);
            drop(writer);
        });
        assert!(!page.may_save());

        let slow = Slow(Some(b"save\n"), later);
        let mut page = Page::new(Vec::new(), std::io::BufReader::new(slow));
        page.stopper().locked();
        assert!(page.gone() && !page.may_save());
        assert_eq!(page.why_gone(), "screen-locked");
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
