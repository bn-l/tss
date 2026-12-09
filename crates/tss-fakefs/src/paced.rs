//! A backend read no faster than a set number of entries a second, as a
//! slow disk would be: demo mode's `--rate` (plan, section 11.1), so the
//! interface can be watched filling in.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tss_scan::{Backend, Child, EntryBatch, RawEntry};

/// `B`, its listings held to `rate` entries a second across every worker.
#[derive(Debug)]
pub struct Paced<B> {
    inner: B,
    /// Entries a second; 0 reads as fast as `B` can.
    rate: u64,
    start: Instant,
    read: AtomicU64,
}

impl<B> Paced<B> {
    pub fn new(inner: B, rate: u64) -> Paced<B> {
        Paced {
            inner,
            rate,
            start: Instant::now(),
            read: AtomicU64::new(0),
        }
    }

    /// Waits, after `n` more entries were read, until reading them all at
    /// `rate` would have taken this long.
    fn pace(&self, n: u64) {
        if self.rate == 0 || n == 0 {
            return;
        }
        let read = self.read.fetch_add(n, Ordering::Relaxed) + n;
        let due = Duration::from_secs_f64(read as f64 / self.rate as f64);
        if let Some(wait) = due.checked_sub(self.start.elapsed()) {
            std::thread::sleep(wait);
        }
    }
}

impl<B: Backend> Backend for Paced<B> {
    type Dir = B::Dir;
    type Listing = B::Listing;

    fn open_root(&self, path: &Path) -> io::Result<(B::Dir, RawEntry)> {
        self.inner.open_root(path)
    }

    fn open_child(&self, parent: &B::Dir, child: Child<'_>) -> io::Result<B::Dir> {
        self.inner.open_child(parent, child)
    }

    fn follow(&self, dir: &B::Dir, name: &[u8]) -> io::Result<RawEntry> {
        self.inner.follow(dir, name)
    }

    fn list(&self, dir: &B::Dir) -> io::Result<B::Listing> {
        self.inner.list(dir)
    }

    fn read_batch(&self, dir: &B::Dir, listing: &mut B::Listing, out: &mut EntryBatch) -> io::Result<bool> {
        let before = out.len();
        let more = self.inner.read_batch(dir, listing, out)?;
        self.pace(out.len().saturating_sub(before) as u64);
        Ok(more)
    }

    fn stat_batch(&self, dir: &B::Dir, batch: &mut EntryBatch) -> io::Result<()> {
        self.inner.stat_batch(dir, batch)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use tss_scan::{Scan, ScanOptions};

    use super::*;
    use crate::memfs::MemFs;
    use crate::{Shape, generate, run_scan};

    #[test]
    fn a_scan_takes_as_long_as_its_rate_says_and_reads_everything() {
        // Arrange: about 3,000 entries at 20,000 a second: 0.15 s.
        let sim = Arc::new(generate(&Shape::new(4, 3_000)));
        let fast = Scan::new(MemFs::new(Arc::clone(&sim)), PathBuf::from("/"), ScanOptions::default());
        let paced = Scan::new(
            Paced::new(MemFs::new(Arc::clone(&sim)), 20_000),
            PathBuf::from("/"),
            ScanOptions::default(),
        );
        let count = |m: &tss_scan::Message| match m {
            tss_scan::Message::Chunk { batch, .. } => batch.len(),
            _ => 0,
        };

        // Act
        let mut all = 0;
        run_scan(&fast, 2, 1, |m| all += count(&m));
        let start = Instant::now();
        let mut read = 0;
        run_scan(&paced, 2, 1, |m| read += count(&m));
        let took = start.elapsed().as_secs_f64();

        // Assert
        let want = all as f64 / 20_000.0;
        assert_eq!(read, all);
        assert!(
            took >= want * 0.9 && took < want * 3.0 + 0.2,
            "took {took:.3} s, want {want:.3} s"
        );
    }
}
