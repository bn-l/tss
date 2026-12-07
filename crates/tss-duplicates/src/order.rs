//! How many readers, and in what order (plan, section 9.3). On an SSD
//! several readers in any order are fastest: one a core, up to eight, which
//! measured fastest against fclones (`BENCHMARKS.md`). On a spinning disk
//! they would make its head jump between them, and tools differ by up to
//! seven times there for it. So on a spinning disk one reader goes through
//! the size groups in the order their files' data lies on the disk, from
//! FIEMAP on Linux, as rmlint does.

use std::path::Path;

use crate::Candidate;

/// Readers for an SSD: one a core, up to eight.
pub fn readers() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get().min(8))
}

/// True when `path` is on a spinning disk, as far as can be told.
pub fn spinning(path: &Path) -> bool {
    tss_sys::disk::is_rotational(path)
}

/// What the sysfs at `sys` says of block device `major`:`minor`: whether it
/// spins; for a partition, whether its disk does. None if it doesn't say.
pub fn spinning_in(sys: &Path, major: u32, minor: u32) -> Option<bool> {
    tss_sys::disk::rotational_in(sys, major, minor)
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
        let file = tss_sys::fs::open_read_nofollow_nonblock(path).ok()?;
        let extents = tss_sys::extents::physical(std::os::fd::AsFd::as_fd(&file)).ok()??;
        extents.first().map(|e| e.at)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        None
    }
}
