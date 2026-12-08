//! Background jobs (PLAN_responsive-interface.md, section 2.3): work that
//! must read the whole tree runs on rayon's threads against a shared clone
//! of it ([`tss_tree::Tree::share`]), never on the interface thread.
//!
//! A job's result comes back with where the engine's feed of changes was as
//! it started ([`Running::cursor`]): whoever started it brings it up to date
//! with the changes since, or starts it again. Each kind of job is held in
//! one place, so starting a newer one drops the older, and a dropped job is
//! told to stop ([`Cancel`]); the loop is woken as a result arrives.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::{Receiver, TryRecvError};
use tss_engine::Cursor;
use tss_scan::queue::Waker;
use tss_tree::Tree;

/// Whether a job has been told to stop: checked in its loops.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// A job running on a clone of the tree, for a result of type `T`.
#[derive(Debug)]
pub struct Running<T> {
    result: Receiver<T>,
    cancel: Cancel,
    /// Where the engine's feed was as the job's clone of the tree was taken.
    pub cursor: Cursor,
}

/// What has become of a job.
#[derive(Debug, PartialEq, Eq)]
pub enum Polled<T> {
    Done(T),
    Running,
    /// It ended without a result: told to stop, or it found nothing to give.
    GaveUp,
}

impl<T> Running<T> {
    /// What has become of the job: its result is given once.
    pub fn poll(&self) -> Polled<T> {
        match self.result.try_recv() {
            Ok(out) => Polled::Done(out),
            Err(TryRecvError::Empty) => Polled::Running,
            Err(TryRecvError::Disconnected) => Polled::GaveUp,
        }
    }
}

impl<T> Drop for Running<T> {
    /// A job nobody holds any longer is told to stop.
    fn drop(&mut self) {
        self.cancel.0.store(true, Ordering::Relaxed);
    }
}

/// Starts `job` on `tree`, a clone of the engine's taken at `cursor`, on
/// rayon's threads. Its result, if it gives one, wakes `waker`.
pub fn start<T: Send + 'static>(
    tree: Tree,
    cursor: Cursor,
    waker: Option<Waker>,
    job: impl FnOnce(&Tree, &Cancel) -> Option<T> + Send + 'static,
) -> Running<T> {
    let (send, result) = crossbeam_channel::bounded(1);
    let cancel = Cancel::default();
    let told = cancel.clone();
    rayon::spawn(move || {
        let out = job(&tree, &told);
        // The clone goes before the result does, so the engine's tree,
        // once it has the result, writes without copying what it shared.
        drop(tree);
        if let Some(out) = out
            && !told.is_cancelled()
            && send.send(out).is_ok()
            && let Some(w) = waker
        {
            w.wake();
        }
    });
    Running { result, cancel, cursor }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn tree() -> (Tree, Cursor) {
        let mut engine = crate::testing::scanned(3, 2_000);
        let cursor = engine.feed_now();
        (engine.share_tree().expect("a tree"), cursor)
    }

    /// Polls `job` until it has become something other than running.
    fn settled<T>(job: &Running<T>) -> Polled<T> {
        let start = Instant::now();
        loop {
            match job.poll() {
                Polled::Running if start.elapsed() < Duration::from_secs(10) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                other => return other,
            }
        }
    }

    #[test]
    fn a_job_reads_its_clone_of_the_tree_and_gives_its_result_once() {
        // Arrange
        let (tree, cursor) = tree();
        let items = tree.totals(tss_scan::DirId::ROOT).items;

        // Act
        let job = start(tree, cursor, None, |t, _| Some(t.totals(tss_scan::DirId::ROOT).items));

        // Assert
        assert_eq!(settled(&job), Polled::Done(items));
        assert_eq!(job.poll(), Polled::GaveUp, "given once");
        assert_eq!(job.cursor, cursor);
    }

    #[test]
    fn a_job_dropped_is_told_to_stop_and_gives_nothing() {
        // Arrange: a job that waits until it is told to stop.
        let (tree, cursor) = tree();
        let (told, heard) = crossbeam_channel::bounded(1);
        let job = start(tree, cursor, None, move |_, cancel: &Cancel| {
            while !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            told.send(()).expect("the test listens");
            Some(())
        });

        // Act
        drop(job);

        // Assert
        assert!(heard.recv_timeout(Duration::from_secs(10)).is_ok(), "the job stopped");
    }
}
