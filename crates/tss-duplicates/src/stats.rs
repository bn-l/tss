//! What the readers have done, counted as they go, for the log: how many
//! files they opened or looked at and blocks they read, how long those
//! calls took, how long they waited for a turn to make them, and how long
//! they spent on jobs in all. Set side by side these say what holds a
//! search back: readers waiting on the disk spend most of their time in
//! reads; readers short of work spend little time on jobs at all. Nothing
//! here names a file.
//!
//! The readers open files [`Source::OPENS_AT_ONCE`] at a time at most, and
//! look at them [`Source::LOOKS_AT_ONCE`] at a time ([`Gate`]): where
//! these contend inside the OS, more at once gets through fewer.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::{Candidate, Identity, Looked, Opened, Source};

/// The readers' counts, shared with the finder that reports them.
#[derive(Debug)]
pub(crate) struct Calls {
    opens: AtomicU64,
    open_ns: AtomicU64,
    looks: AtomicU64,
    look_ns: AtomicU64,
    /// Time spent waiting for a turn to open, and to look.
    open_wait_ns: AtomicU64,
    look_wait_ns: AtomicU64,
    reads: AtomicU64,
    read_ns: AtomicU64,
    /// Time readers spent on jobs they finished, each reader's added up.
    busy_ns: AtomicU64,
    /// When each reader's job in hand began, in nanoseconds after `epoch`
    /// and one more; 0 while it has none. A job of minutes is counted as it
    /// goes, not all at once as it ends, which would say more readers were
    /// busy in those few seconds than there are.
    started: Box<[AtomicU64]>,
    epoch: Instant,
    pub jobs: AtomicU64,
}

/// A reader busy on a job until this is dropped ([`Calls::busy`]).
pub(crate) struct Busy<'a> {
    calls: &'a Calls,
    reader: usize,
    began: Instant,
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        add_since(&self.calls.busy_ns, self.began);
        self.calls.started[self.reader].store(0, Ordering::Relaxed);
    }
}

/// Adds the time since `began` to `total`, in nanoseconds.
pub(crate) fn add_since(total: &AtomicU64, began: Instant) {
    let ns = u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX);
    total.fetch_add(ns, Ordering::Relaxed);
}

/// Lets so many callers through at once at most, the rest waiting their
/// turn.
#[derive(Debug)]
pub(crate) struct Gate {
    free: Mutex<usize>,
    freed: Condvar,
}

/// A turn through a [`Gate`], until dropped.
pub(crate) struct Turn<'a>(&'a Gate);

impl Gate {
    pub(crate) fn new(at_once: usize) -> Gate {
        Gate {
            free: Mutex::new(at_once),
            freed: Condvar::new(),
        }
    }

    fn free(&self) -> MutexGuard<'_, usize> {
        self.free.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for a turn.
    pub(crate) fn enter(&self) -> Turn<'_> {
        let mut free = self.free();
        while *free == 0 {
            free = self.freed.wait(free).unwrap_or_else(PoisonError::into_inner);
        }
        *free -= 1;
        Turn(self)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        *self.0.free() += 1;
        self.0.freed.notify_one();
    }
}

/// A source whose opens, looks and reads are timed into [`Calls`], and
/// whose opens and looks are each let through so many at a time.
#[derive(Debug)]
pub(crate) struct Timed<S> {
    pub source: Arc<S>,
    pub calls: Arc<Calls>,
    /// None where the source allows as many at once as there are readers.
    pub opens: Option<Gate>,
    pub looks: Option<Gate>,
}

impl<S: Source> Timed<S> {
    /// `source`, timed into `calls`, for `readers` readers.
    pub(crate) fn new(source: Arc<S>, calls: Arc<Calls>, readers: usize) -> Timed<S> {
        Timed {
            source,
            calls,
            opens: (S::OPENS_AT_ONCE < readers).then(|| Gate::new(S::OPENS_AT_ONCE.max(1))),
            looks: (S::LOOKS_AT_ONCE < readers).then(|| Gate::new(S::LOOKS_AT_ONCE.max(1))),
        }
    }
}

/// A turn through `gate`, if there is one, once one is free; the wait
/// added to `waited`.
fn turn<'a>(gate: Option<&'a Gate>, waited: &AtomicU64) -> Option<Turn<'a>> {
    let gate = gate?;
    let began = Instant::now();
    let turn = gate.enter();
    add_since(waited, began);
    Some(turn)
}

impl<S: Source + Send> Source for Timed<S> {
    type File = S::File;

    fn open(&self, path: &Path) -> io::Result<Opened<S::File>> {
        let _turn = turn(self.opens.as_ref(), &self.calls.open_wait_ns);
        let began = Instant::now();
        let opened = self.source.open(path);
        self.calls.opens.fetch_add(1, Ordering::Relaxed);
        add_since(&self.calls.open_ns, began);
        opened
    }

    fn look(&self, path: &Path) -> io::Result<Option<Looked>> {
        let _turn = turn(self.looks.as_ref(), &self.calls.look_wait_ns);
        let began = Instant::now();
        let looked = self.source.look(path);
        self.calls.looks.fetch_add(1, Ordering::Relaxed);
        add_since(&self.calls.look_ns, began);
        looked
    }

    fn read_at(&self, file: &mut S::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let began = Instant::now();
        let read = self.source.read_at(file, offset, buf);
        self.calls.reads.fetch_add(1, Ordering::Relaxed);
        add_since(&self.calls.read_ns, began);
        read
    }

    fn data(&self, file: &S::File, identity: Identity) -> Option<(u64, u64)> {
        self.source.data(file, identity)
    }

    /// Asked of the file's attributes, so held back and counted as a look.
    fn data_at(&self, path: &Path, identity: Identity, len: u64) -> Option<io::Result<Option<(u64, u64)>>> {
        let _turn = turn(self.looks.as_ref(), &self.calls.look_wait_ns);
        let began = Instant::now();
        let asked = self.source.data_at(path, identity, len);
        if asked.is_some() {
            self.calls.looks.fetch_add(1, Ordering::Relaxed);
            add_since(&self.calls.look_ns, began);
        }
        asked
    }
}

/// What the readers have done so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub readers: usize,
    /// Bytes read.
    pub read: u64,
    /// Files opened, and the time those opens took in all.
    pub opens: u64,
    pub open_time: Duration,
    /// Files looked at without opening, and the time that took in all.
    pub looks: u64,
    pub look_time: Duration,
    /// The time readers waited for a turn to open, and to look, in all.
    pub waited_to_open: Duration,
    pub waited_to_look: Duration,
    /// Files whose hash, or what was learned of them, was remembered, and
    /// files looked up and not.
    pub cache_hits: u64,
    pub cache_misses: u64,
    /// Blocks read, and the time those reads took in all.
    pub reads: u64,
    pub read_time: Duration,
    /// The time readers spent on jobs, each reader's added up.
    pub busy: Duration,
    /// Jobs done, and waiting.
    pub jobs: u64,
    pub queued: usize,
}

impl Calls {
    /// The counts of `readers` readers, none yet.
    pub(crate) fn new(readers: usize) -> Calls {
        Calls {
            opens: AtomicU64::new(0),
            open_ns: AtomicU64::new(0),
            looks: AtomicU64::new(0),
            look_ns: AtomicU64::new(0),
            open_wait_ns: AtomicU64::new(0),
            look_wait_ns: AtomicU64::new(0),
            reads: AtomicU64::new(0),
            read_ns: AtomicU64::new(0),
            busy_ns: AtomicU64::new(0),
            started: (0..readers).map(|_| AtomicU64::new(0)).collect(),
            epoch: Instant::now(),
            jobs: AtomicU64::new(0),
        }
    }

    /// Reader `reader` is busy on a job from now until what this gives is
    /// dropped.
    pub(crate) fn busy(&self, reader: usize) -> Busy<'_> {
        let began = Instant::now();
        let at = u64::try_from(began.duration_since(self.epoch).as_nanos()).unwrap_or(u64::MAX - 1);
        self.started[reader].store(at + 1, Ordering::Relaxed);
        Busy {
            calls: self,
            reader,
            began,
        }
    }

    /// The counts now, of `readers` readers, with `read` bytes read,
    /// `queued` jobs waiting, and the hash cache's hits and misses so far.
    pub(crate) fn stats(
        &self,
        readers: usize,
        read: u64,
        queued: usize,
        (cache_hits, cache_misses): (u64, u64),
    ) -> Stats {
        let time = |ns: &AtomicU64| Duration::from_nanos(ns.load(Ordering::Relaxed));
        // Finished jobs first: one finishing meanwhile is missed this once,
        // never counted twice.
        let finished = time(&self.busy_ns);
        let now = u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let in_hand: u64 = self
            .started
            .iter()
            .map(|s| s.load(Ordering::Relaxed))
            .filter(|&s| s != 0)
            .map(|s| now.saturating_sub(s - 1))
            .sum();
        Stats {
            readers,
            read,
            opens: self.opens.load(Ordering::Relaxed),
            open_time: time(&self.open_ns),
            looks: self.looks.load(Ordering::Relaxed),
            look_time: time(&self.look_ns),
            waited_to_open: time(&self.open_wait_ns),
            waited_to_look: time(&self.look_wait_ns),
            cache_hits,
            cache_misses,
            reads: self.reads.load(Ordering::Relaxed),
            read_time: time(&self.read_ns),
            busy: finished + Duration::from_nanos(in_hand),
            jobs: self.jobs.load(Ordering::Relaxed),
            queued,
        }
    }
}

/// How many files there are of each size, and their bytes: the mix the
/// readers face, for the log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mix([(u64, u64); Mix::CLASSES.len()]);

impl Mix {
    /// Each class's upper bound and name; the last takes the rest.
    const CLASSES: [(u64, &'static str); 6] = [
        (64 << 10, "<64K"),
        (1 << 20, "<1M"),
        (16 << 20, "<16M"),
        (256 << 20, "<256M"),
        (4 << 30, "<4G"),
        (u64::MAX, "4G+"),
    ];

    pub fn of<'a>(files: impl IntoIterator<Item = &'a Candidate>) -> Mix {
        let mut mix = Mix::default();
        for c in files {
            mix.add(c.size);
        }
        mix
    }

    /// One more file, of `size` bytes.
    pub fn add(&mut self, size: u64) {
        let class = Mix::CLASSES
            .iter()
            .position(|&(below, _)| size < below)
            .unwrap_or(Mix::CLASSES.len() - 1);
        self.0[class].0 += 1;
        self.0[class].1 += size;
    }
}

/// Each class with files: its name, how many, and their bytes in MiB, as
/// `<64K 1200/31M`.
impl fmt::Display for Mix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for (&(count, bytes), (_, name)) in self.0.iter().zip(Mix::CLASSES) {
            if count == 0 {
                continue;
            }
            if !first {
                f.write_str(" ")?;
            }
            first = false;
            write!(f, "{name} {count}/{}M", bytes >> 20)?;
        }
        if first {
            f.write_str("none")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_in_hand_counts_as_busy_as_it_goes_and_once_when_it_ends() {
        // Arrange
        let calls = Calls::new(2);
        let busy = |c: &Calls| c.stats(2, 0, 0, (0, 0)).busy;

        // Act: a job in hand for a while; then it ends.
        let began = Instant::now();
        let job = calls.busy(1);
        std::thread::sleep(Duration::from_millis(30));
        let during = busy(&calls);
        drop(job);
        let (after, took) = (busy(&calls), began.elapsed());
        std::thread::sleep(Duration::from_millis(30));
        let later = busy(&calls);

        // Assert: counted while in hand, then the same once it ended, and
        // no more while no reader is busy.
        assert!(during >= Duration::from_millis(30), "{during:?}");
        assert!(after >= during && after <= took, "{after:?} of {took:?}");
        assert_eq!(later, after);
    }

    #[test]
    fn the_mix_puts_each_file_in_its_size_class_and_says_only_those_with_files() {
        // Arrange
        let file = |size: u64| Candidate {
            dir: tss_tree::DirId::ROOT,
            name: Vec::new(),
            path: std::path::PathBuf::new(),
            size,
            allocated: size,
            mtime: 0,
            data: None,
            other_names: false,
        };
        let files = [
            file(0),
            file((64 << 10) - 1),
            file(64 << 10),
            file(3 << 20),
            file(5 << 30),
        ];

        // Act
        let said = Mix::of(&files).to_string();

        // Assert
        assert_eq!(said, "<64K 2/0M <1M 1/0M <16M 1/3M 4G+ 1/5120M");
        assert_eq!(Mix::of(&[]).to_string(), "none");
    }
}
