//! The portable backend (plan, section 4.4): `cap-std`, which opens and lists
//! directories relative to an open handle as `openat` does, so a tree
//! thousands of levels deep never meets a path length limit. It runs on every
//! platform, and is the reference the native backends are checked against.

use std::io;
use std::path::Path;

use cap_fs_ext::DirExt;
use cap_std::fs::{Dir, Metadata, ReadDir};

use crate::{Backend, Child, EntryBatch, EntryFlags, EntryKind, RawEntry, names};

/// Entries read per batch.
const BATCH: usize = 1024;

/// The portable backend. It returns sizes with the names, so `stat_batch`
/// has nothing to do.
#[derive(Clone, Copy, Debug, Default)]
pub struct Portable;

impl Portable {
    /// Sizes stay as the OS gives them: this backend can't tell what a
    /// file shares with another (Windows' block clones on ReFS among them),
    /// so `--exclusive-size` changes nothing here.
    #[must_use]
    pub fn exclusive_size(self, _on: bool) -> Portable {
        self
    }
}

impl Backend for Portable {
    type Dir = Dir;
    type Listing = ReadDir;

    fn open_root(&self, path: &Path) -> io::Result<(Dir, RawEntry)> {
        let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
        let meta = dir.dir_metadata()?;
        Ok((dir, raw(&meta)))
    }

    fn open_child(&self, parent: &Dir, child: Child<'_>) -> io::Result<Dir> {
        let name = names::to_os(child.name);
        if child.link {
            parent.open_dir(name)
        } else {
            parent.open_dir_nofollow(name)
        }
    }

    /// Follows a link only within the scanned folder: `cap-std` refuses
    /// one that leads out of it.
    fn follow(&self, dir: &Dir, name: &[u8]) -> io::Result<RawEntry> {
        Ok(raw(&dir.metadata(names::to_os(name))?))
    }

    fn list(&self, dir: &Dir) -> io::Result<ReadDir> {
        dir.entries()
    }

    fn read_batch(&self, _dir: &Dir, listing: &mut ReadDir, out: &mut EntryBatch) -> io::Result<bool> {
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
                    RawEntry::failed(entry.file_type().map_or(EntryKind::Other, |t| kind(&t)), &e),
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
/// is the length rounded up to 4 KiB, and every file is its only link. A
/// folder is none of its own, as the native backend has it.
#[cfg(windows)]
fn raw(meta: &Metadata) -> RawEntry {
    let len = if meta.is_dir() { 0 } else { meta.len() };
    // Before 1970 too, as the other backends give it.
    let mtime = meta.modified().map_or(0, |t| tss_os::time::unix_seconds(t.into_std()));
    RawEntry {
        kind: kind(&meta.file_type()),
        flags: EntryFlags::STATTED,
        links: 1,
        mtime,
        allocated: len.div_ceil(4096) * 4096,
        apparent: len,
        ..RawEntry::default()
    }
}

/// The tests check what the backend reads against Unix's own metadata;
/// Windows' checks come with its native backend (phase 8).
#[cfg(all(test, unix))]
mod tests;
