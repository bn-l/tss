//! Background jobs (PLAN_responsive-interface.md, section 2.3): work that
//! must read the whole tree runs on rayon's threads against a shared clone
//! of it ([`tss_tree::Tree::share`]), never on the interface thread.
//!
//! A job's result comes back with where the engine's feed of changes was as
//! it started ([`Running::cursor`]): whoever started it brings it up to date
//! with the changes since, or starts it again. Each kind of job is held in
//! one place, so starting a newer one drops the older, and a dropped job is
//! told to stop ([`Cancel`]); the loop is woken as a result arrives.
//!
//! Each kind of job has a name, for the log: a run taking long is logged as
//! it ends, and each kind's runs are summed for [`log`].

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tracing::{info, warn};

use crossbeam_channel::{Receiver, RecvTimeoutError, TryRecvError};
use tss_ingest::{Cursor, Engine};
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

    /// The same, giving a job that takes only a moment up to `patience` to
    /// end.
    pub fn poll_within(&self, patience: Duration) -> Polled<T> {
        match self.result.recv_timeout(patience) {
            Ok(out) => Polled::Done(out),
            Err(RecvTimeoutError::Timeout) => Polled::Running,
            Err(RecvTimeoutError::Disconnected) => Polled::GaveUp,
        }
    }
}

impl<T> Drop for Running<T> {
    /// A job nobody holds any longer is told to stop.
    fn drop(&mut self) {
        self.cancel.0.store(true, Ordering::Relaxed);
    }
}

/// Jobs running now, each holding a clone of the tree: what the engine's
/// writes may have to copy the tree's chunks for, for the log.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// How many jobs are running now, each on a clone of the tree.
pub fn running() -> usize {
    RUNNING.load(Ordering::Relaxed)
}

/// A run at least this long is logged as it ends, at most every
/// [`LONG_EVERY`] for each kind.
const LONG: Duration = Duration::from_secs(2);
const LONG_EVERY: Duration = Duration::from_secs(30);

/// One kind of job's runs since they were last logged.
struct Ran {
    name: &'static str,
    count: u64,
    total: Duration,
    longest: Duration,
    /// Runs told to stop, or that found nothing to give.
    gave_up: u64,
    long_logged: Option<Instant>,
}

static RAN: Mutex<Vec<Ran>> = Mutex::new(Vec::new());

/// Notes that a run of job `name` took `took`.
fn ran(name: &'static str, took: Duration, gave_up: bool) {
    let mut all = RAN.lock().unwrap_or_else(PoisonError::into_inner);
    let i = all.iter().position(|r| r.name == name).unwrap_or_else(|| {
        all.push(Ran {
            name,
            count: 0,
            total: Duration::ZERO,
            longest: Duration::ZERO,
            gave_up: 0,
            long_logged: None,
        });
        all.len() - 1
    });
    let r = &mut all[i];
    r.count += 1;
    r.total += took;
    r.longest = r.longest.max(took);
    r.gave_up += u64::from(gave_up);
    if took >= LONG && r.long_logged.is_none_or(|at| at.elapsed() >= LONG_EVERY) {
        r.long_logged = Some(Instant::now());
        info!(
            job = name,
            seconds = took.as_secs_f64(),
            gave_up,
            "a background job ran long"
        );
    }
}

/// Logs each kind of job's runs since last logged: how many, their time in
/// all and the longest; and counts afresh.
pub fn log() {
    let all = std::mem::take(&mut *RAN.lock().unwrap_or_else(PoisonError::into_inner));
    for r in all {
        info!(
            job = r.name,
            count = r.count,
            total_s = r.total.as_secs_f64(),
            longest_s = r.longest.as_secs_f64(),
            gave_up = r.gave_up,
            "background jobs"
        );
    }
}

/// Starts `job`, named `name`, on `tree`, a clone of the engine's taken at
/// `cursor`, on rayon's threads. Its result, if it gives one, wakes
/// `waker`; if it panics, it gives none.
pub fn start<T: Send + 'static>(
    name: &'static str,
    tree: Tree,
    cursor: Cursor,
    waker: Option<Waker>,
    job: impl FnOnce(&Tree, &Cancel) -> Option<T> + Send + 'static,
) -> Running<T> {
    let (send, result) = crossbeam_channel::bounded(1);
    let cancel = Cancel::default();
    let told = cancel.clone();
    RUNNING.fetch_add(1, Ordering::Relaxed);
    rayon::spawn(move || {
        let began = Instant::now();
        // A job that panics gives nothing: the panic hook has logged it, and
        // left to rayon, which has nowhere to send it, it would abort tss
        // with the terminal still taken.
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&tree, &told))).unwrap_or(None);
        // The clone goes before the result does, so the engine's tree,
        // once it has the result, writes without copying what it shared.
        drop(tree);
        RUNNING.fetch_sub(1, Ordering::Relaxed);
        ran(name, began.elapsed(), out.is_none() || told.is_cancelled());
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

/// Frees `what`, too big to free on the interface's thread, on one of its
/// own.
pub fn free(what: impl Send + 'static) {
    let freeing = std::thread::Builder::new()
        .name("tss-free".into())
        .spawn(move || drop(what));
    if let Err(e) = freeing {
        warn!("can't free memory on a thread of its own, so it was freed here: {e}");
    }
}

/// What a figure worked out from the tree is brought up to date with, on
/// each pass of the loop.
pub struct Pass<'a> {
    pub engine: &'a mut Engine,
    /// Wakes the loop as a job's result comes in.
    pub waker: Option<Waker>,
    /// The interface's seconds.
    pub now: f64,
    /// The first scan of everything runs, whose folders change unrecorded
    /// until it ends. A folder scanned or read again later comes as
    /// changes in the engine's feed, and a fresh scan of everything as
    /// another engine taking the tree's place.
    pub scanning: bool,
}

impl Pass<'_> {
    /// Starts `job`, named `name`, on a clone of the tree, as [`start_on`]
    /// does.
    pub fn start<T: Send + 'static>(
        &mut self,
        name: &'static str,
        job: impl FnOnce(&Tree, &Cancel) -> Option<T> + Send + 'static,
    ) -> Option<Running<T>> {
        start_on(name, self.engine, self.waker.clone(), job)
    }
}

/// How often a figure worked out again as the tree changes may be: at most
/// every half second, and with at most a tenth of the time, so a job that
/// takes long runs seldom.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pace {
    /// When it last started, in the interface's seconds, and how long that
    /// took.
    at: f64,
    cost: f64,
}

impl Pace {
    const SHARE: f64 = 0.1;
    const EVERY_SECS: f64 = 0.5;

    /// Whether it may start again at `now`.
    pub fn due(&self, now: f64) -> bool {
        self.due_in(now) <= 0.0
    }

    /// How long from `now` until it may start again.
    pub fn due_in(&self, now: f64) -> f64 {
        (self.cost / Pace::SHARE).max(Pace::EVERY_SECS) - (now - self.at)
    }

    pub fn started(&mut self, now: f64) {
        self.at = now;
    }

    /// It ended at `now`, or took `took` seconds where that is known
    /// better.
    pub fn ended(&mut self, now: f64) {
        self.cost = now - self.at;
    }

    pub fn took(&mut self, took: f64) {
        self.cost = took;
    }
}

/// Starts `job`, named `name`, on a clone of `engine`'s tree, as [`start`]
/// does; none if the engine keeps no tree.
pub fn start_on<T: Send + 'static>(
    name: &'static str,
    engine: &mut Engine,
    waker: Option<Waker>,
    job: impl FnOnce(&Tree, &Cancel) -> Option<T> + Send + 'static,
) -> Option<Running<T>> {
    let cursor = engine.feed_now();
    let tree = engine.share_tree()?;
    Some(start(name, tree, cursor, waker, job))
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
        let job = start("items", tree, cursor, None, |t, _| {
            Some(t.totals(tss_scan::DirId::ROOT).items)
        });

        // Assert
        assert_eq!(settled(&job), Polled::Done(items));
        // Once its thread has ended, which may be a moment after.
        assert_eq!(settled(&job), Polled::GaveUp, "given once");
        assert_eq!(job.cursor, cursor);
    }

    #[test]
    fn each_run_is_counted_under_its_jobs_name_for_the_log_and_one_given_up_as_such() {
        // Arrange
        let ((one, cursor), (two, _)) = (tree(), tree());
        let runs = || {
            let all = RAN.lock().unwrap_or_else(PoisonError::into_inner);
            all.iter().find(|r| r.name == "counted").map(|r| (r.count, r.gave_up))
        };

        // Act: one run with a result, one with none.
        let gives = start("counted", one, cursor, None, |_, _| Some(1));
        let gives_none = start("counted", two, cursor, None, |_, _| -> Option<u8> { None });

        // Assert
        assert_eq!(settled(&gives), Polled::Done(1));
        assert_eq!(settled(&gives_none), Polled::GaveUp);
        assert_eq!(runs(), Some((2, 1)));
    }

    #[test]
    fn a_job_that_panics_gives_nothing_and_takes_nothing_else_down() {
        // Arrange
        let (tree, cursor) = tree();

        // Act
        let job = start("panics", tree, cursor, None, |_, _| -> Option<u64> {
            panic!("a bug in a job")
        });

        // Assert: the interface goes on; the job is over, with no result.
        assert_eq!(settled(&job), Polled::GaveUp);
    }

    #[test]
    fn a_job_dropped_is_told_to_stop_and_gives_nothing() {
        // Arrange: a job that waits until it is told to stop.
        let (tree, cursor) = tree();
        let (told, heard) = crossbeam_channel::bounded(1);
        let job = start("waits", tree, cursor, None, move |_, cancel: &Cancel| {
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
