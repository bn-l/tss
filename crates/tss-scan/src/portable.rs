//! The portable backend (plan, section 4.4): `cap-std`, which opens and lists
//! directories relative to an open handle as `openat` does, so a tree
//! thousands of levels deep never meets a path length limit. It runs on every
//! platform, and is the reference the native backends are checked against.

use std::io;
use std::path::Path;

use cap_fs_ext::DirExt;
use cap_std::fs::{Dir, Metadata, ReadDir};

use crate::{Backend, EntryBatch, EntryFlags, EntryKind, RawEntry};

/// Entries read per batch.
const BATCH: usize = 1024;

/// The portable backend. It returns sizes with the names, so `stat_batch`
/// has nothing to do.
#[derive(Clone, Copy, Debug, Default)]
pub struct Portable;

impl Backend for Portable {
    type Dir = Dir;
    type Listing = ReadDir;

    fn open_root(&self, path: &Path) -> io::Result<(Dir, RawEntry)> {
        let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
        let meta = dir.dir_metadata()?;
        Ok((dir, raw(&meta)))
    }

    fn open_child(&self, parent: &Dir, name: &[u8]) -> io::Result<Dir> {
        parent.open_dir_nofollow(names::to_os(name))
    }

    fn list(&self, dir: &Dir) -> io::Result<ReadDir> {
        dir.entries()
    }

    fn read_batch(&self, listing: &mut ReadDir, out: &mut EntryBatch) -> io::Result<bool> {
        for _ in 0..BATCH {
            let Some(entry) = listing.next() else {
                return Ok(false);
            };
            let entry = entry?;
            let file_name = entry.file_name();
            let name = names::to_bytes(&file_name);
            match entry.metadata() {
                Ok(meta) => out.push(&name, raw(&meta)),
                // Vanished, or unreadable: the entry is kept with its error,
                // so it is counted rather than silently lost (section 4.6).
                Err(e) => out.push(
                    &name,
                    RawEntry {
                        kind: entry.file_type().map_or(EntryKind::Other, |t| kind(&t)),
                        error: e.raw_os_error().unwrap_or(-1),
                        ..RawEntry::default()
                    },
                ),
            }
        }
        Ok(true)
    }

    fn stat_batch(&self, _dir: &Dir, _batch: &mut EntryBatch) -> io::Result<()> {
        Ok(())
    }
}

fn kind(t: &cap_std::fs::FileType) -> EntryKind {
    if t.is_dir() {
        EntryKind::Dir
    } else if t.is_file() {
        EntryKind::File
    } else if t.is_symlink() {
        EntryKind::Symlink
    } else {
        EntryKind::Other
    }
}

#[cfg(unix)]
fn raw(meta: &Metadata) -> RawEntry {
    use cap_std::fs::MetadataExt;
    RawEntry {
        kind: kind(&meta.file_type()),
        flags: EntryFlags::STATTED,
        links: u32::try_from(meta.nlink()).unwrap_or(u32::MAX),
        mtime: meta.mtime(),
        allocated: meta.blocks().saturating_mul(512),
        apparent: meta.len(),
        inode: meta.ino(),
        device: meta.dev(),
        ..RawEntry::default()
    }
}

/// Windows' standard library gives no allocated size, file id or link count
/// on stable Rust, so until the native backend (phase 8) the allocated size
/// is the length rounded up to 4 KiB, and every file is its only link.
#[cfg(windows)]
fn raw(meta: &Metadata) -> RawEntry {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.into_std().duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    RawEntry {
        kind: kind(&meta.file_type()),
        flags: EntryFlags::STATTED,
        links: 1,
        mtime,
        allocated: meta.len().div_ceil(4096) * 4096,
        apparent: meta.len(),
        ..RawEntry::default()
    }
}

/// Names as raw bytes (section 3.3): a Unix name's own bytes; on Windows,
/// its UTF-16 code units, little-endian.
mod names {
    use std::borrow::Cow;
    use std::ffi::{OsStr, OsString};

    #[cfg(unix)]
    pub fn to_bytes(name: &OsStr) -> Cow<'_, [u8]> {
        use std::os::unix::ffi::OsStrExt;
        Cow::Borrowed(name.as_bytes())
    }

    #[cfg(unix)]
    pub fn to_os(name: &[u8]) -> OsString {
        use std::os::unix::ffi::OsStrExt;
        OsStr::from_bytes(name).to_os_string()
    }

    #[cfg(windows)]
    pub fn to_bytes(name: &OsStr) -> Cow<'_, [u8]> {
        use std::os::windows::ffi::OsStrExt;
        Cow::Owned(name.encode_wide().flat_map(u16::to_le_bytes).collect())
    }

    #[cfg(windows)]
    pub fn to_os(name: &[u8]) -> OsString {
        use std::os::windows::ffi::OsStringExt;
        let units: Vec<u16> = name.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        OsString::from_wide(&units)
    }
}

#[cfg(test)]
mod tests;
