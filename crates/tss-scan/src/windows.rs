//! The native Windows backend (plan, section 4.4): each folder listed a
//! 64 KiB buffer at a time, every entry's sizes, times and file id with its
//! name (`tss_os::windir`), so no file is asked about on its own. Folders
//! are opened relative to their parent's handle. Symbolic links, junctions
//! and mount points are never gone through unless links are followed
//! (`-L`). It first runs in phase 9; until then it is built and linted.
//!
//! What it can't tell: a file's other names. A listing carries no count of
//! a file's hard links, and asking each file would cost the call per file
//! this backend avoids, so every file counts as its only name, as the
//! portable backend counts them.

use std::cell::RefCell;
use std::io;
use std::os::windows::io::{AsHandle, OwnedHandle};
use std::path::Path;

use tss_os::windir::{self, Entry, Own, ReadMode};

use crate::names;
use crate::{Backend, Child, EntryBatch, EntryFlags, EntryKind, RawEntry};

/// Bytes one call may fill, as the plan sets.
const BUFFER: usize = 64 << 10;

/// On a network share, fewer entries a call, which WinDirStat 2.8 found
/// faster there; phase 9 measures it.
const REMOTE_BUFFER: usize = 16 << 10;

thread_local! {
    /// Each worker thread's buffer for the kernel to fill, in `u64`s so the
    /// records are aligned. A batch's entries are copied out before the
    /// next call.
    static FILLED: RefCell<Vec<u64>> = RefCell::new(vec![0; BUFFER / 8]);
}

/// The native Windows backend.
#[derive(Debug, Default)]
pub struct DirInfo;

impl DirInfo {
    /// Sizes stay as listed: what a file shares with another (ReFS's
    /// block clones) isn't read on Windows yet, so `--exclusive-size`
    /// changes nothing here.
    #[must_use]
    pub fn exclusive_size(self, _on: bool) -> DirInfo {
        self
    }
}

/// An open folder.
#[derive(Debug)]
pub struct Dir {
    handle: OwnedHandle,
    /// Its volume's serial number: every entry listed is on it, as mount
    /// points are never gone through.
    device: u64,
    /// On a network share.
    remote: bool,
}

impl Backend for DirInfo {
    type Dir = Dir;
    /// Directory-info layout accepted by this volume (`IdExtd` → `IdBoth` → `Full`).
    type Listing = ReadMode;

    fn open_root(&self, path: &Path) -> io::Result<(Dir, RawEntry)> {
        let handle = windir::open_root(path)?;
        let own = windir::own(handle.as_handle())?;
        let remote = windir::remote(handle.as_handle());
        let dir = Dir {
            handle,
            device: own.volume,
            remote,
        };
        Ok((dir, from_own(&own)))
    }

    fn open_child(&self, parent: &Dir, child: Child<'_>) -> io::Result<Dir> {
        let wide = names::wtf8_to_utf16le(child.name);
        let handle = windir::open_in(parent.handle.as_handle(), &wide, true, child.link)?;
        // A link being followed may lead to another volume.
        let device = if child.link {
            windir::own(handle.as_handle())?.volume
        } else {
            parent.device
        };
        Ok(Dir {
            handle,
            device,
            remote: parent.remote,
        })
    }

    fn follow(&self, dir: &Dir, name: &[u8]) -> io::Result<RawEntry> {
        let wide = names::wtf8_to_utf16le(name);
        let handle = windir::open_in(dir.handle.as_handle(), &wide, false, true)?;
        Ok(from_own(&windir::own(handle.as_handle())?))
    }

    fn list(&self, _dir: &Dir) -> io::Result<ReadMode> {
        Ok(ReadMode::default())
    }

    fn read_batch(&self, dir: &Dir, listing: &mut ReadMode, out: &mut EntryBatch) -> io::Result<bool> {
        FILLED.with_borrow_mut(|buf| {
            let words = if dir.remote { REMOTE_BUFFER } else { BUFFER } / 8;
            let Some(entries) = windir::read(dir.handle.as_handle(), &mut buf[..words], listing)? else {
                return Ok(false);
            };
            for e in entries {
                let e = e.map_err(|m| {
                    let what = format!("a malformed directory record at byte {}: {}", m.at, m.what);
                    io::Error::new(io::ErrorKind::InvalidData, what)
                })?;
                if e.name != windir::DOT && e.name != windir::DOT_DOT {
                    let wtf8 = names::utf16le_to_wtf8(e.name);
                    out.push(&wtf8, raw(&e, dir.device));
                }
            }
            Ok(true)
        })
    }

    fn stat_batch(&self, _dir: &Dir, _batch: &mut EntryBatch) -> io::Result<()> {
        Ok(())
    }
}

/// What a listing says of an entry, on the volume `device`.
fn raw(e: &Entry<'_>, device: u64) -> RawEntry {
    let kind = if e.is_link() {
        EntryKind::Symlink
    } else if e.is_dir() {
        EntryKind::Dir
    } else {
        EntryKind::File
    };
    let (allocated, apparent) = sizes(e.attributes, e.allocated, e.size);
    RawEntry {
        kind,
        flags: EntryFlags::STATTED | flags(e.attributes),
        error: 0,
        links: 1,
        mtime: e.modified,
        allocated,
        apparent,
        // NTFS's ids fit in 64 bits; ReFS's 128 are folded to fit.
        inode: (e.file_id as u64) ^ ((e.file_id >> 64) as u64),
        device,
    }
}

/// What an open file says of itself: the scan's root, or what a followed
/// link leads to.
fn from_own(own: &Own) -> RawEntry {
    let (allocated, apparent) = sizes(own.attributes, own.allocated, own.size);
    RawEntry {
        kind: if own.attributes & windir::DIRECTORY != 0 {
            EntryKind::Dir
        } else {
            EntryKind::File
        },
        flags: EntryFlags::STATTED | flags(own.attributes),
        error: 0,
        links: own.links,
        mtime: own.modified,
        allocated,
        apparent,
        inode: (own.file_id as u64) ^ ((own.file_id >> 64) as u64),
        device: own.volume,
    }
}

/// What an entry counts, allocated and apparent: a folder, nothing of its
/// own. Its parent's listing gives it no size, while asked itself it gives
/// the room its entries' index takes, so one read again after a change
/// would count more than the scan had it.
fn sizes(attributes: u32, allocated: u64, size: u64) -> (u64, u64) {
    if attributes & windir::DIRECTORY != 0 {
        (0, 0)
    } else {
        (allocated, size)
    }
}

fn flags(attributes: u32) -> EntryFlags {
    let mut out = EntryFlags::default();
    if attributes & windir::COMPRESSED != 0 {
        out.insert(EntryFlags::COMPRESSED);
    }
    if windir::is_dataless(attributes) {
        out.insert(EntryFlags::DATALESS);
    }
    out
}
