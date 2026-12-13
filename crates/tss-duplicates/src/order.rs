//! How many readers, and in what order (plan, section 9.3). On an SSD
//! many readers in any order are fastest. Each reads one small file at a
//! time, which costs a few system calls and one read, most of it spent
//! waiting on the disk; an SSD answers most reads at once only with dozens
//! waiting. With one reader a core, up to eight, a search of `/` on 9 Dec
//! read about 300 MB/s through its many small files, its CPU 40% busy.
//! Size groups are hashed one a core at most whatever the readers
//! ([`crate::Finder`]): there the cores, not the disk's wait, set the pace.
//!
//! On a spinning disk readers would make its head jump between them, and
//! tools differ by up to seven times there for it. So on a spinning disk
//! one reader goes through the size groups in the order their files' data
//! lies on the disk, from FIEMAP on Linux, as rmlint does.

use std::path::Path;

use crate::Candidate;
use crate::lockstep::MAX_OPEN_PER_GROUP;

/// Readers for an SSD: about as many reads waiting as an SSD answers at
/// once.
pub const SSD_READERS: usize = 32;

/// Readers for an SSD: [`SSD_READERS`], fewer if the open-file limit is
/// low. They may take a quarter of it, each holding a size group's files
/// open, a file it reads ahead, and a small file.
pub fn readers() -> usize {
    let each = (MAX_OPEN_PER_GROUP + 2) as u64;
    let by_limit = tss_scan::open_file_limit().map_or(SSD_READERS as u64, |n| n / 4 / each);
    usize::try_from(by_limit).unwrap_or(SSD_READERS).clamp(1, SSD_READERS)
}

/// True when `path` is on a spinning disk, as far as can be told.
pub fn spinning(path: &Path) -> bool {
    let spins = tss_os::disk::is_rotational(path);
    if spins {
        tracing::info!(?path, "the disk spins: one reader, in the order the data lies on it");
    }
    spins
}

/// What the sysfs at `sys` says of block device `major`:`minor`: whether it
/// spins; for a partition, whether its disk does. None if it doesn't say.
pub fn spinning_in(sys: &Path, major: u32, minor: u32) -> Option<bool> {
    tss_os::disk::rotational_in(sys, major, minor)
}

/// Puts `groups` in the order their first file's data lies on its disk,
/// those that can't be placed last.
pub fn by_place(groups: &mut [Vec<Candidate>]) {
    groups.sort_by_cached_key(|g| g.first().and_then(|c| place(&c.path)).unwrap_or(u64::MAX));
}

/// Where the file at `path`'s data starts on its disk.
fn place(path: &Path) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let file = tss_os::fs::open_read_nofollow_nonblock(path).ok()?;
        let extents = tss_os::extents::physical(std::os::fd::AsFd::as_fd(&file)).ok()??;
        extents.first().map(|e| e.at)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        None
    }
}
