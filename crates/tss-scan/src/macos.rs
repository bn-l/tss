//! The macOS backend (plan, section 4.2): `getattrlistbulk`, which fills a
//! buffer with many entries' names, sizes and flags in one call, so no file
//! costs a call of its own. Directories are opened relative to their
//! parent's handle, as the portable backend does, so depth never meets a
//! path length limit.
//!
//! A directory's own sizes come from `fstatat` instead: asking
//! `getattrlistbulk` for them cost more than a `stat` of every directory
//! (`tss-os`'s `bulk`), and they count, since `du` counts them.
//!
//! **Firmlinks.** Since macOS 10.15, `/` is a read-only system volume, and
//! the folders people write to, such as `/Users`, are firmlinks into the
//! data volume mounted at `/System/Volumes/Data`. A scan of `/` meets each
//! of those folders twice, through its firmlink and at its own place, with
//! the same device and inode both times. `/usr/share/firmlinks` lists them,
//! a line each: the firmlink's path, a tab, and the target's path inside
//! the data volume. When the scan starts at `/`, the targets are marked
//! [`EntryFlags::FIRMLINKED`] at their own place, so their files are counted
//! once, under the paths people know (plan, section 4.2). A target is told
//! from its firmlink by the folder holding it, which differs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat};
use tracing::info;
use tss_os::bulk::{self, Kind, Request, SF_DATALESS, UF_COMPRESSED};

use crate::{Backend, Child, EntryBatch, EntryFlags, EntryKind, RawEntry};

/// Bytes one call may fill: the size Healey found fastest. Phase 2 found
/// sizes from 32 to 256 KiB within a few percent of each other
/// (`docs/spikes/getattrlistbulk.md`).
const BUFFER: usize = 128 << 10;

/// What every call asks for. Clone-aware sizes stay out unless asked for
/// (`--exclusive-size`): asking for them made the call three times slower
/// (plan, section 4.8).
const REQUEST: Request = Request::new(false);
const EXCLUSIVE: Request = Request::new(true);

thread_local! {
    /// Each worker thread's buffer for the kernel to fill. A batch's
    /// records are copied out before the call returns, so one buffer serves
    /// every directory a thread reads.
    static FILLED: RefCell<Vec<u8>> = RefCell::new(vec![0; BUFFER]);
}

/// Set once the kernel has left out an attribute, so the fallback to
/// `stat` is logged once rather than for every entry.
static FELL_BACK: AtomicBool = AtomicBool::new(false);

/// Entries read with `stat` instead, the kernel having left something out:
/// one call each, where `getattrlistbulk` reads hundreds in one.
static STAT_INSTEAD: AtomicU64 = AtomicU64::new(0);

/// How many entries have been read with `stat` instead, for the log.
pub(crate) fn stats_instead() -> u64 {
    STAT_INSTEAD.load(Ordering::Relaxed)
}

/// The list of firmlinks, and where the data volume they lead into is.
const FIRMLINKS: &str = "/usr/share/firmlinks";
const DATA_VOLUME: &str = "/System/Volumes/Data";

/// Firmlinks' targets: for each folder holding one or more, by its device
/// and inode, their names.
type Targets = HashMap<(u64, u64), Vec<Box<[u8]>>>;

/// The macOS backend. It returns sizes with the names, so `stat_batch` has
/// nothing to do.
#[derive(Clone, Debug, Default)]
pub struct Bulk {
    /// Set when the scan starts at `/`, or reads below it. Its clones share
    /// it: they are read once, however many folders are read again.
    firmlinked: Arc<OnceLock<Targets>>,
    /// Each file's size on disk is what it alone holds.
    exclusive: bool,
}

impl Bulk {
    /// With `on`, each file's size on disk is what deleting it alone would
    /// free, its private size, so clones' shared data and what snapshots
    /// hold aren't counted (`--exclusive-size`, plan, section 5.5). A
    /// compressed file keeps its size: APFS says 0 for its private size.
    #[must_use]
    pub fn exclusive_size(self, on: bool) -> Bulk {
        Bulk { exclusive: on, ..self }
    }

    /// For reading folders below `top`, the top of the whole scan: below
    /// `/`, the firmlinks' targets are marked wherever it reads them, as a
    /// scan of `/` marks them, so a folder of the data volume scanned
    /// again doesn't count them a second time.
    #[must_use]
    pub fn below(self, top: &Path) -> Bulk {
        if std::fs::canonicalize(top).is_ok_and(|p| p == Path::new("/")) {
            self.know_firmlinks();
        }
        self
    }

    /// Reads where the firmlinks lead, once.
    fn know_firmlinks(&self) {
        self.firmlinked.get_or_init(|| {
            let list = std::fs::read_to_string(FIRMLINKS).unwrap_or_default();
            let found = targets(&list, Path::new(DATA_VOLUME));
            info!(
                targets = found.values().map(Vec::len).sum::<usize>(),
                "scanning /: the firmlinks' targets on the data volume are counted through their firmlinks"
            );
            found
        });
    }
}

impl Backend for Bulk {
    type Dir = OwnedFd;
    /// Where in [`Targets`] the folder is, if a firmlink leads into it:
    /// asked once a folder, not once a batch. Nothing else is kept, as
    /// `getattrlistbulk` reads on from the handle's own offset, which only
    /// the worker listing the directory moves.
    type Listing = Option<(u64, u64)>;

    fn open_root(&self, path: &Path) -> io::Result<(OwnedFd, RawEntry)> {
        let dir = crate::backend::open_dir(path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC)?;
        let entry = from_stat(&rustix::fs::fstat(&dir)?);
        if std::fs::canonicalize(path).is_ok_and(|p| p == Path::new("/")) {
            self.know_firmlinks();
        }
        Ok((dir, entry))
    }

    fn open_child(&self, parent: &OwnedFd, child: Child<'_>) -> io::Result<OwnedFd> {
        let mut flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        if !child.link {
            flags |= OFlags::NOFOLLOW;
        }
        let open = || rustix::fs::openat(parent, child.name, flags, Mode::empty());
        Ok(crate::backend::uninterrupted(open)?)
    }

    fn follow(&self, dir: &OwnedFd, name: &[u8]) -> io::Result<RawEntry> {
        Ok(from_stat(&rustix::fs::statat(dir, name, AtFlags::empty())?))
    }

    fn list(&self, dir: &OwnedFd) -> io::Result<Self::Listing> {
        let Some(targets) = self.firmlinked.get().filter(|t| !t.is_empty()) else {
            return Ok(None);
        };
        let folder = rustix::fs::fstat(dir).ok().map(|st| (dev(st.st_dev), st.st_ino));
        Ok(folder.filter(|f| targets.contains_key(f)))
    }

    fn read_batch(&self, dir: &OwnedFd, listing: &mut Self::Listing, out: &mut EntryBatch) -> io::Result<bool> {
        let firmlinked = self.firmlinks_in(*listing);
        FILLED.with_borrow_mut(|buf| {
            let request = if self.exclusive { &EXCLUSIVE } else { &REQUEST };
            let Some(records) = bulk::read(dir.as_fd(), request, buf)? else {
                return Ok(false);
            };
            for record in records {
                let e = record.map_err(|m| {
                    let what = format!("a malformed getattrlistbulk record at byte {}: {}", m.record, m.what);
                    io::Error::new(io::ErrorKind::InvalidData, what)
                })?;
                let mut entry = match raw(&e, self.exclusive) {
                    Some(entry)
                        if entry.kind == EntryKind::Dir
                            && entry.error == 0
                            && !entry.flags.contains(EntryFlags::MOUNT_POINT) =>
                    {
                        own_sizes(dir, e.name, entry)
                    }
                    Some(entry) => entry,
                    None => stat_instead(dir, e.name, e.kind),
                };
                if entry.kind == EntryKind::Dir && firmlinked.iter().any(|name| **name == *e.name) {
                    entry.flags.insert(EntryFlags::FIRMLINKED);
                }
                out.push(e.name, entry);
            }
            Ok(true)
        })
    }

    fn stat_batch(&self, _dir: &OwnedFd, _batch: &mut EntryBatch) -> io::Result<()> {
        Ok(())
    }
}

impl Bulk {
    /// The names of the firmlinks' targets that `folder` holds: none, unless
    /// the scan started at `/`.
    fn firmlinks_in(&self, folder: Option<(u64, u64)>) -> &[Box<[u8]>] {
        folder
            .and_then(|f| self.firmlinked.get()?.get(&f))
            .map_or(&[], Vec::as_slice)
    }
}

/// The firmlinks' targets that `list`, in the form of `/usr/share/firmlinks`,
/// names inside the data volume at `data`, by the folder holding each.
/// Targets that don't exist are left out: the list names some only Apple's
/// own machines have.
fn targets(list: &str, data: &Path) -> Targets {
    let mut found = Targets::new();
    for line in list.lines() {
        let Some((_, target)) = line.split_once('\t') else {
            continue;
        };
        let target = Path::new(target.trim());
        let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
            continue;
        };
        let held = data.join(target);
        if !held.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            continue;
        }
        if let Ok(holder) = std::fs::metadata(data.join(parent)) {
            found
                .entry((holder.dev(), holder.ino()))
                .or_default()
                .push(name.as_bytes().into());
        }
    }
    found
}

/// What a record says, or `None` if the kernel left out an attribute tss
/// needs, which some file systems do (plan, section 4.2). A directory's
/// sizes aren't asked for, so they are 0 here. With `exclusive`, a file's
/// size on disk is its private size, where the record has one.
fn raw(e: &bulk::Entry<'_>, exclusive: bool) -> Option<RawEntry> {
    let kind = kind(e.kind?);
    if let Some(code) = e.error {
        return Some(RawEntry::failed(kind, &io::Error::from_raw_os_error(code as i32)));
    }
    let mut flags = EntryFlags::STATTED | bsd(e.flags?);
    if e.mount_point {
        flags.insert(EntryFlags::MOUNT_POINT);
    }
    let (links, mut allocated, apparent) = match kind {
        // Directories' link counts aren't asked for; nothing reads them.
        EntryKind::Dir => (1, 0, 0),
        _ => (e.links?, e.allocated?, e.size?),
    };
    if exclusive
        && kind == EntryKind::File
        && !flags.contains(EntryFlags::COMPRESSED)
        && let Some(private) = e.private_size
    {
        allocated = allocated.min(private);
    }
    Some(RawEntry {
        kind,
        flags,
        error: 0,
        links,
        mtime: e.mtime?.0,
        allocated,
        apparent,
        inode: e.file_id?,
        device: dev(e.device?),
    })
}

fn kind(k: Kind) -> EntryKind {
    match k {
        Kind::File => EntryKind::File,
        Kind::Dir => EntryKind::Dir,
        Kind::Symlink => EntryKind::Symlink,
        Kind::Other => EntryKind::Other,
    }
}

/// `entry`, a directory in `dir`, with its own sizes. If they can't be
/// read, it keeps none: opening it reports what's wrong.
fn own_sizes(dir: &OwnedFd, name: &[u8], entry: RawEntry) -> RawEntry {
    match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => {
            let own = from_stat(&st);
            RawEntry {
                allocated: own.allocated,
                apparent: own.apparent,
                device: own.device,
                inode: own.inode,
                ..entry
            }
        }
        Err(_) => entry,
    }
}

/// Reads an entry of `dir` whose record left something out, with
/// `fstatat`: of kind `said`, if the record told that much. A folder on
/// another device than `dir` is where a disk is mounted. No file system
/// that leaves something out shares files' data, so there is no private
/// size to ask for.
fn stat_instead(dir: &OwnedFd, name: &[u8], said: Option<Kind>) -> RawEntry {
    STAT_INSTEAD.fetch_add(1, Ordering::Relaxed);
    if !FELL_BACK.swap(true, Ordering::Relaxed) {
        // Which kind of file system, not where: the log names no folder.
        let kind = rustix::fs::fstatfs(dir).ok().map(|fs| {
            let name: Vec<u8> = fs
                .f_fstypename
                .iter()
                .take_while(|&&c| c != 0)
                .map(|&c| c as u8)
                .collect();
            String::from_utf8_lossy(&name).into_owned()
        });
        info!(
            file_system = kind.as_deref().unwrap_or("unknown"),
            "getattrlistbulk left out attributes on this file system; reading those entries with stat instead"
        );
    }
    match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => {
            let mut entry = from_stat(&st);
            if entry.kind == EntryKind::Dir && rustix::fs::fstat(dir).is_ok_and(|d| d.st_dev != st.st_dev) {
                entry.flags.insert(EntryFlags::MOUNT_POINT);
            }
            entry
        }
        Err(e) => RawEntry::failed(said.map_or(EntryKind::Other, kind), &e.into()),
    }
}

fn from_stat(st: &Stat) -> RawEntry {
    let kind = match FileType::from_raw_mode(st.st_mode) {
        FileType::RegularFile => EntryKind::File,
        FileType::Directory => EntryKind::Dir,
        FileType::Symlink => EntryKind::Symlink,
        _ => EntryKind::Other,
    };
    RawEntry {
        kind,
        flags: EntryFlags::STATTED | bsd(st.st_flags),
        error: 0,
        links: u32::from(st.st_nlink),
        mtime: st.st_mtime,
        allocated: u64::try_from(st.st_blocks).unwrap_or(0).saturating_mul(512),
        apparent: u64::try_from(st.st_size).unwrap_or(0),
        inode: st.st_ino,
        device: dev(st.st_dev),
    }
}

/// The entry flags a file's BSD flags call for.
fn bsd(flags: u32) -> EntryFlags {
    let mut out = EntryFlags::default();
    if flags & UF_COMPRESSED != 0 {
        out.insert(EntryFlags::COMPRESSED);
    }
    if flags & SF_DATALESS != 0 {
        out.insert(EntryFlags::DATALESS);
    }
    out
}

/// A `dev_t` as tss keeps it, the same way for every backend: the portable
/// one takes it from the standard library, which widens it with its sign.
fn dev(d: i32) -> u64 {
    d as u64
}

#[cfg(test)]
mod tests;
