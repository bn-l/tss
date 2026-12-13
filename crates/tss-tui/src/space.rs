//! The room left on the volume of the folder on screen, for the status bar
//! (plan, section 8.1). It is asked on a thread of its own, as the call
//! blocks for as long as the volume does: every few seconds, drawn or not,
//! at once when the folder on screen is on another volume, and after a
//! delete or replacement. An answer asks for a frame only if the figure
//! shown changes, so a tss left idle draws nothing.

use std::path::PathBuf;

use crossbeam_channel::{Receiver, TryRecvError};
use tracing::warn;
use tss_scan::queue::Waker;

use crate::text;

/// Asked again at most this often, in seconds.
const ASK_EVERY: f64 = 5.0;

/// The room left on a volume, as last asked.
#[derive(Debug)]
pub struct Space {
    /// The last answer: the volume's device, and its bytes free.
    free: Option<(u64, Option<u64>)>,
    /// When it was last asked, in the interface's seconds, and for which
    /// device; and the answer still to come.
    asked: (f64, u64),
    coming: Option<Receiver<(u64, Option<u64>)>>,
    /// To be asked again at the next frame: something was deleted.
    stale: bool,
}

impl Default for Space {
    fn default() -> Space {
        Space {
            free: None,
            asked: (f64::NEG_INFINITY, 0),
            coming: None,
            stale: false,
        }
    }
}

impl Space {
    /// Bytes free on the volume of device `device`, if known.
    pub fn free(&self, device: u64) -> Option<u64> {
        self.free.and_then(|(d, free)| (d == device).then_some(free).flatten())
    }

    /// Asks again at the next frame: something was deleted or replaced.
    pub fn refresh(&mut self) {
        self.stale = true;
    }

    /// When, from `now`, the loop must wake to ask again: the space left
    /// changes with nothing drawn, as other programs write and APFS frees
    /// what a delete gave back. None while an answer is coming, which
    /// wakes the loop itself, or before the first ask.
    pub fn wake_in(&self, now: f64) -> Option<f64> {
        (self.coming.is_none() && self.asked.0.is_finite()).then(|| (self.asked.0 + ASK_EVERY - now).max(0.0))
    }

    /// When it was last asked, in the interface's seconds.
    #[cfg(test)]
    pub fn asked_at(&self) -> f64 {
        self.asked.0
    }

    /// For a pass of the loop at `now` with a folder on `device` on screen,
    /// at `path`: asks how much room its volume has, if the last answer is
    /// old, for another volume, or stale; `waker` wakes the loop with the
    /// answer.
    pub fn ask(&mut self, now: f64, device: u64, path: impl FnOnce() -> PathBuf, waker: Option<Waker>) {
        let due = self.stale || now - self.asked.0 >= ASK_EVERY || self.asked.1 != device;
        if self.coming.is_some() || !due {
            return;
        }
        let path = path();
        let (send, answer) = crossbeam_channel::bounded(1);
        let asked = std::thread::Builder::new()
            .name("tss-free-space".into())
            .spawn(move || {
                let _ = send.send((device, tss_os::space::free(&path)));
                if let Some(w) = waker {
                    w.wake();
                }
            });
        match asked {
            Ok(_) => self.coming = Some(answer),
            Err(e) => warn!("can't ask how much room the volume has: {e}"),
        }
        (self.asked, self.stale) = ((now, device), false);
    }

    /// Takes in an answer come. True if the figure shown changed.
    pub fn take(&mut self) -> bool {
        let Some(coming) = &self.coming else {
            return false;
        };
        let answer = match coming.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => (self.asked.1, None),
        };
        self.coming = None;
        let shown = |a: Option<(u64, Option<u64>)>| a.map(|(d, free)| (d, free.map(text::size)));
        let changed = shown(self.free) != shown(Some(answer));
        self.free = Some(answer);
        changed
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// Waits for `space`'s answer; whether the figure shown changed.
    fn answered(space: &mut Space) -> bool {
        let start = Instant::now();
        while space.coming.is_some() && start.elapsed() < Duration::from_secs(10) {
            if space.take() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }

    #[test]
    fn the_room_left_is_asked_off_the_loop_again_only_when_old_moved_or_stale() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let here = || dir.path().to_path_buf();
        let mut space = Space::default();

        // Act and assert: the first frame asks, and the answer shows.
        space.ask(0.0, 7, here, None);
        assert!(answered(&mut space), "the first answer shows");
        assert!(space.free(7).is_some_and(|b| b > 0));
        assert_eq!(space.free(8), None, "another volume's room isn't known");

        // A frame soon after asks nothing; one on another volume, a stale
        // one or a late one does.
        space.ask(1.0, 7, here, None);
        assert!(space.coming.is_none(), "asked again a second later");
        space.ask(1.5, 8, here, None);
        assert!(space.coming.is_some(), "the folder on screen is on another volume");
        answered(&mut space);
        space.refresh();
        space.ask(2.0, 8, here, None);
        assert!(space.coming.is_some(), "something was deleted");
        answered(&mut space);
        space.ask(7.5, 8, here, None);
        assert!(space.coming.is_some(), "the answer is old");
    }
}
