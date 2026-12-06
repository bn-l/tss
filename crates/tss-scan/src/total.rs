//! A total to show progress against before a scan ends (plan, section 4.7).
//!
//! When the root is a whole volume, the volume's used space is the total.
//! Otherwise tss estimates the bytes below the root with Knuth's random-path
//! method ("Estimating the efficiency of backtrack programs", 1975), as
//! Huang et al. applied it to file systems (FAST 2011): walk from the root
//! to a folder with no subfolders, choosing each step at random; weight each
//! folder's bytes by how many choices led to it; and average the walks. The
//! average is unbiased, and its spread gives an error margin. It estimates
//! bytes only: file counts come from the scan itself. (US patent 9244975
//! claims estimating the number of files this way.)

use std::path::Path;
use std::time::{Duration, Instant};

use crate::{Backend, Child, EntryBatch};

/// A total for a scan, before it ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Total {
    /// The used space of the volume the root is the top of. It counts what
    /// a scan can't see too, such as snapshots, so it can be a little high.
    Volume(u64),
    /// Knuth's estimate, give or take `error` bytes, 95 times in 100.
    Estimate { bytes: u64, error: u64 },
}

impl Total {
    pub fn bytes(self) -> u64 {
        match self {
            Total::Volume(b) | Total::Estimate { bytes: b, .. } => b,
        }
    }
}

/// Entries read from one folder during a walk. A walk through a folder of
/// ten million files would take as long as scanning it, so past this the
/// folder counts as what was read, which makes the estimate low there.
const LISTING_CAP: usize = 20_000;

/// Walks at most; the estimate settles well before this.
const MOST_WALKS: usize = 2_000;

/// The used space of the volume `path` is the top of, or `None` when it
/// isn't the top of one.
#[cfg(unix)]
pub fn volume(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let here = std::fs::metadata(path).ok()?;
    let above = std::fs::metadata(path.join("..")).ok()?;
    // The top of a volume is on another device than its parent, or, for
    // `/`, is its own parent.
    let top = here.dev() != above.dev() || here.ino() == above.ino();
    if !top {
        return None;
    }
    let v = rustix::fs::statvfs(path).ok()?;
    Some(v.f_blocks.saturating_sub(v.f_bfree).saturating_mul(v.f_frsize))
}

/// Windows' volumes come with the native backend, in phase 8.
#[cfg(not(unix))]
pub fn volume(_path: &Path) -> Option<u64> {
    None
}

/// Estimates the bytes below `root`, walking for at most `budget`. `seed`
/// chooses the paths. `None` if the root can't be read or no walk finished.
pub fn estimate<B: Backend>(backend: &B, root: &Path, budget: Duration, seed: u64) -> Option<Total> {
    let start = Instant::now();
    let (top, entry) = backend.open_root(root).ok()?;
    let mut random = seed | 1;
    let mut walks: Vec<f64> = Vec::new();
    let mut batch = EntryBatch::default();
    while walks.len() < MOST_WALKS && start.elapsed() < budget {
        let (mut sum, mut weight) = (0.0, 1.0);
        let mut here: Option<B::Dir> = None;
        loop {
            let dir = here.as_ref().unwrap_or(&top);
            let Some((bytes, subdirs)) = list(backend, dir, &mut batch) else {
                break;
            };
            sum += weight * bytes as f64;
            if subdirs.is_empty() {
                break;
            }
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            let next = &subdirs[(random % subdirs.len() as u64) as usize];
            weight *= subdirs.len() as f64;
            // A folder that won't open adds nothing below it, as in a scan.
            let child = Child {
                name: &next.name,
                device: next.device,
                link: false,
            };
            match backend.open_child(dir, child) {
                Ok(next) => here = Some(next),
                Err(_) => break,
            }
        }
        walks.push(sum);
    }
    if walks.is_empty() {
        return None;
    }
    let n = walks.len() as f64;
    let mean = walks.iter().sum::<f64>() / n;
    let spread = (walks.iter().map(|w| (w - mean).powi(2)).sum::<f64>() / (n - 1.0).max(1.0)).sqrt();
    Some(Total::Estimate {
        bytes: entry.allocated + mean as u64,
        error: (1.96 * spread / n.sqrt()) as u64,
    })
}

/// A subfolder a walk can go into.
struct Subdir {
    name: Box<[u8]>,
    /// The device its entry reported.
    device: u64,
}

/// Lists `dir`: the bytes of every entry in it, and the subfolders that
/// could be read.
fn list<B: Backend>(backend: &B, dir: &B::Dir, batch: &mut EntryBatch) -> Option<(u64, Vec<Subdir>)> {
    let mut listing = backend.list(dir).ok()?;
    let (mut bytes, mut subdirs, mut read) = (0u64, Vec::new(), 0);
    loop {
        batch.clear();
        let more = backend.read_batch(dir, &mut listing, batch).unwrap_or(false);
        if batch
            .entries()
            .iter()
            .any(|e| e.error == 0 && !e.flags.contains(crate::EntryFlags::STATTED))
        {
            backend.stat_batch(dir, batch).ok()?;
        }
        for (name, e) in batch.iter().filter(|(_, e)| e.error == 0) {
            bytes = bytes.saturating_add(e.allocated);
            if e.is_dir() {
                subdirs.push(Subdir {
                    name: name.into(),
                    device: e.device,
                });
            }
        }
        read += batch.len();
        if !more || read >= LISTING_CAP {
            return Some((bytes, subdirs));
        }
    }
}
