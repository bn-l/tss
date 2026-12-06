//! How many readers, and in what order (plan, section 9.3). On an SSD
//! several readers in any order are fastest: one a core, up to eight, which
//! measured fastest against fclones (`BENCHMARKS.md`). On a spinning disk
//! they would make its head jump between them, and tools differ by up to
//! seven times there for it. So on a spinning disk one reader goes through
//! the size groups in the order their files' data lies on the disk, from
//! FIEMAP on Linux, as rmlint does.
//!
//! Whether a disk spins, only Linux says simply, in sysfs. Elsewhere, and
//! for a device sysfs doesn't describe (a btrfs volume, a network share),
//! it is taken not to. So is a virtual disk: virtio and Xen disks say they
//! spin unless the host says otherwise, and most sit on SSDs, as Docker's
//! does on a Mac; whatever is under them, the host schedules.

use std::path::Path;

use crate::Candidate;

/// Readers for an SSD: one a core, up to eight.
pub fn readers() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get().min(8))
}

/// True when `path` is on a spinning disk, as far as can be told.
pub fn spinning(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        let dev = meta.dev();
        spinning_in(Path::new("/sys"), rustix::fs::major(dev), rustix::fs::minor(dev)).unwrap_or(false)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }
}

/// Disks that are virtual, or not disks: what they say of spinning isn't
/// believed.
const VIRTUAL: [&str; 6] = ["vd", "xvd", "nbd", "rbd", "loop", "zram"];

/// What the sysfs at `sys` says of block device `major`:`minor`: whether it
/// spins; for a partition, whether its disk does. None if it doesn't say.
pub fn spinning_in(sys: &Path, major: u32, minor: u32) -> Option<bool> {
    let device = std::fs::canonicalize(sys.join(format!("dev/block/{major}:{minor}"))).ok()?;
    // A partition has no queue of its own: its disk, the folder above, has.
    let disk = [device.as_path(), device.parent()?]
        .into_iter()
        .find(|d| d.join("queue/rotational").exists())?;
    let name = disk.file_name()?.to_string_lossy();
    if VIRTUAL.iter().any(|v| name.starts_with(v)) {
        return Some(false);
    }
    let rotational = std::fs::read_to_string(disk.join("queue/rotational")).ok()?;
    Some(rotational.trim() == "1")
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
        let file = std::fs::File::open(path).ok()?;
        let extents = tss_sys::extents::physical(std::os::fd::AsFd::as_fd(&file)).ok()??;
        extents.first().map(|e| e.at)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        None
    }
}
