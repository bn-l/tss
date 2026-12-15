//! Where a file's data lies on disk, and sharing one file's data with
//! another, on Linux (plan, sections 9.5 and 9.6).
//!
//! - [`physical`] lists a file's extents' physical addresses
//!   (`FS_IOC_FIEMAP`). Two files whose extents are at the same addresses
//!   store their bytes once: they are clones. FIEMAP's shared flag alone
//!   can't say that, since the other owner may be a snapshot.
//! - [`exclusive`] counts a file's data that nothing else shares, which
//!   deleting it alone would free (`--exclusive-size`, section 5.5).
//! - [`dedupe`] makes one file share another's data (`FIDEDUPERANGE`): the
//!   kernel compares the ranges and shares them in one locked step, so no
//!   write can slip in between, and the file keeps its inode and
//!   attributes. btrfs and XFS do it; elsewhere it is refused.

use std::io;
use std::ops::ControlFlow;
use std::os::fd::{AsRawFd, BorrowedFd};

use linux_raw_sys::general::FILE_DEDUPE_RANGE_DIFFERS;
use linux_raw_sys::ioctl::{
    FIDEDUPERANGE, FIEMAP_EXTENT_DATA_INLINE, FIEMAP_EXTENT_DELALLOC, FIEMAP_EXTENT_ENCODED, FIEMAP_EXTENT_LAST,
    FIEMAP_EXTENT_NOT_ALIGNED, FIEMAP_EXTENT_SHARED, FIEMAP_EXTENT_UNKNOWN, FIEMAP_FLAG_SYNC, FS_IOC_FIEMAP,
};

/// `struct fiemap_extent`, from `<linux/fiemap.h>`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Extent {
    logical: u64,
    physical: u64,
    length: u64,
    reserved64: [u64; 2],
    flags: u32,
    reserved: [u32; 3],
}

/// Extents asked for per call.
const BATCH: usize = 64;

/// `struct fiemap`, from `<linux/fiemap.h>`, with room for [`BATCH`]
/// extents after it, as the kernel expects them.
#[repr(C)]
struct Fiemap {
    start: u64,
    length: u64,
    flags: u32,
    mapped: u32,
    count: u32,
    reserved: u32,
    extents: [Extent; BATCH],
}

/// An extent of a file's data: its logical offset in the file, where on the
/// device it starts, and how long it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Physical {
    pub logical: u64,
    pub at: u64,
    pub len: u64,
}

/// The physical extents of the open `file`'s data, in order; none if any is
/// at no settled address (not yet written, inline, encoded/compressed, or
/// packed with others), which can't be compared safely by physical offset.
/// A clone changed since it was written out still maps to the extents it
/// shared, on XFS at least, reading as other bytes meanwhile: the file is
/// written out first (`FIEMAP_FLAG_SYNC`), so its extents are those of the
/// bytes it reads as.
///
/// # Errors
///
/// If the file system doesn't map extents (`EOPNOTSUPP`), or the call fails.
pub fn physical(file: BorrowedFd<'_>) -> io::Result<Option<Vec<Physical>>> {
    let unsettled = FIEMAP_EXTENT_UNKNOWN
        | FIEMAP_EXTENT_DELALLOC
        | FIEMAP_EXTENT_ENCODED
        | FIEMAP_EXTENT_DATA_INLINE
        | FIEMAP_EXTENT_NOT_ALIGNED;
    let mut out = Vec::new();
    let whole = extents(file, FIEMAP_FLAG_SYNC, |e| {
        if e.flags & unsettled != 0 {
            return ControlFlow::Break(());
        }
        out.push(Physical {
            logical: e.logical,
            at: e.physical,
            len: e.length,
        });
        ControlFlow::Continue(())
    })?;
    Ok(whole.then_some(out))
}

/// Bytes of the open `file`'s data no other file or snapshot shares, so
/// deleting it alone would free them (`--exclusive-size`): its extents the
/// kernel doesn't mark shared. A compressed extent counts at its length in
/// the file, so callers cap it at what the file takes. Asked of every file
/// a scan meets, so nothing is written out first: a clone changed since
/// counts as shared until it is.
///
/// # Errors
///
/// If the file system doesn't map extents (`EOPNOTSUPP`), or the call fails.
pub fn exclusive(file: BorrowedFd<'_>) -> io::Result<u64> {
    let mut own = 0u64;
    extents(file, 0, |e| {
        if e.flags & FIEMAP_EXTENT_SHARED == 0 {
            own = own.saturating_add(e.length);
        }
        ControlFlow::Continue(())
    })?;
    Ok(own)
}

/// Calls `each` with each of the open `file`'s extents, in order, until it
/// breaks, mapping them with FIEMAP's `flags`. True if it saw them all.
fn extents(file: BorrowedFd<'_>, flags: u32, mut each: impl FnMut(&Extent) -> ControlFlow<()>) -> io::Result<bool> {
    let mut start = 0u64;
    loop {
        let mut map = Fiemap {
            start,
            length: u64::MAX - start,
            flags,
            mapped: 0,
            count: BATCH as u32,
            reserved: 0,
            extents: [Extent::default(); BATCH],
        };
        // SAFETY: `file` is open for the whole call; `map` is a `struct
        // fiemap` followed by room for `count` extents, which is all the
        // kernel writes.
        let r = unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_FIEMAP as libc::Ioctl, &raw mut map) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        let got = &map.extents[..(map.mapped as usize).min(BATCH)];
        for e in got {
            if each(e).is_break() {
                return Ok(false);
            }
        }
        match got.last() {
            Some(last) if last.flags & FIEMAP_EXTENT_LAST == 0 => {
                let Some(next) = last.logical.checked_add(last.length).filter(|&n| n > start) else {
                    return Ok(true);
                };
                start = next;
            }
            _ => return Ok(true),
        }
    }
}

/// `struct file_dedupe_range` with one `file_dedupe_range_info` after it,
/// from `<linux/fs.h>`.
#[repr(C)]
struct DedupeRange {
    src_offset: u64,
    src_length: u64,
    dest_count: u16,
    reserved1: u16,
    reserved2: u32,
    dest_fd: i64,
    dest_offset: u64,
    bytes_deduped: u64,
    status: i32,
    reserved: u32,
}

/// Bytes shared per call: btrfs once took no more.
const STEP: u64 = 16 << 20;

/// What [`dedupe`] came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deduped {
    /// Every byte is shared.
    All,
    /// The files differ from this offset on; what came before is shared.
    Differs(u64),
}

/// Makes the first `len` bytes of `copy` share `original`'s data, where the
/// two hold the same bytes; the kernel compares as it goes.
///
/// # Errors
///
/// If the file system can't share data (`EOPNOTSUPP`, `EXDEV`, `ENOTTY`),
/// `copy` may not be changed by this user (`EPERM`), or the call fails.
pub fn dedupe(original: BorrowedFd<'_>, copy: BorrowedFd<'_>, len: u64) -> io::Result<Deduped> {
    let mut offset = 0u64;
    while offset < len {
        let mut range = DedupeRange {
            src_offset: offset,
            src_length: STEP.min(len - offset),
            dest_count: 1,
            reserved1: 0,
            reserved2: 0,
            dest_fd: i64::from(copy.as_raw_fd()),
            dest_offset: offset,
            bytes_deduped: 0,
            status: 0,
            reserved: 0,
        };
        // SAFETY: both files are open for the whole call; `range` is a
        // `struct file_dedupe_range` with the one `file_dedupe_range_info`
        // its `dest_count` says, which is all the kernel reads and writes.
        let r = unsafe { libc::ioctl(original.as_raw_fd(), FIDEDUPERANGE as libc::Ioctl, &raw mut range) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        match range.status {
            s if s < 0 => return Err(io::Error::from_raw_os_error(-s)),
            s if s as u32 == FILE_DEDUPE_RANGE_DIFFERS => return Ok(Deduped::Differs(offset)),
            _ if range.bytes_deduped == 0 => {
                return Err(io::Error::other("the kernel shared nothing"));
            }
            _ => offset += range.bytes_deduped,
        }
    }
    Ok(Deduped::All)
}
