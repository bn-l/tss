//! What the readers have done, counted as they go, for the log: how many
//! files they opened and blocks they read, how long those calls took, and
//! how long they spent on jobs in all. Set side by side these say what
//! holds a search back: readers waiting on the disk spend most of their
//! time in reads; readers short of work spend little time on jobs at all.
//! Nothing here names a file.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::{Candidate, Identity, Opened, Source};

/// The readers' counts, shared with the finder that reports them.
#[derive(Debug)]
pub(crate) struct Calls {
    opens: AtomicU64,
    open_ns: AtomicU64,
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

/// A source whose opens and reads are timed into [`Calls`].
#[derive(Debug)]
pub(crate) struct Timed<S> {
    pub source: Arc<S>,
    pub calls: Arc<Calls>,
}

impl<S: Source + Send> Source for Timed<S> {
    type File = S::File;

    fn open(&self, path: &Path) -> io::Result<Opened<S::File>> {
        let began = Instant::now();
        let opened = self.source.open(path);
        self.calls.opens.fetch_add(1, Ordering::Relaxed);
        add_since(&self.calls.open_ns, began);
        opened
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

    pub(crate) fn stats(&self, readers: usize, read: u64, queued: usize) -> Stats {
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
            let class = Mix::CLASSES
                .iter()
                .position(|&(below, _)| c.size < below)
                .unwrap_or(Mix::CLASSES.len() - 1);
            mix.0[class].0 += 1;
            mix.0[class].1 += c.size;
        }
        mix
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
        let busy = |c: &Calls| c.stats(2, 0, 0).busy;

        // Act: a job in hand for a while; then it ends.
        let job = calls.busy(1);
        std::thread::sleep(Duration::from_millis(30));
        let during = busy(&calls);
        drop(job);
        let after = busy(&calls);
        std::thread::sleep(Duration::from_millis(30));
        let later = busy(&calls);

        // Assert: counted while in hand, then the same once it ended, and
        // no more while no reader is busy.
        assert!(during >= Duration::from_millis(30), "{during:?}");
        assert!(
            after >= during && after < during + Duration::from_millis(20),
            "{after:?}"
        );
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
