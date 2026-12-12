//! The in-memory file system (plan, section 12.1): a generated [`Tree`]
//! served through the scanner's backend interface, so the real workers,
//! scheduler and engine run on it without a disk, in tests, in the simulator
//! and in demo mode.
//!
//! [`Faults`] make parts of it fail the ways real disks do,
//! [`MemFs::mount`] puts a folder on a file system of its own,
//! [`MemFs::names_first`] makes it list names before their sizes, as Linux
//! does, so the workers' stat tasks run, and [`Growth`] makes files grow
//! while it is read, as logs and caches do.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tss_scan::{Backend, Child, EntryBatch, EntryFlags, EntryKind, RawEntry};

use crate::tree::{EntryId, Kind, Tree};

/// Entries one batch holds, as a backend's buffer would.
pub const BATCH: usize = 256;

// Each failure under the code the OS gives it, so it is shown as a real
// one is: Unix's errno, or on Windows its error code.
#[cfg(not(windows))]
pub const ENOENT: i32 = 2;
#[cfg(not(windows))]
pub const EIO: i32 = 5;
#[cfg(not(windows))]
pub const EINVAL: i32 = 22;
#[cfg(not(windows))]
pub const EACCES: i32 = 13;
#[cfg(not(windows))]
pub const ENOTDIR: i32 = 20;
/// `ERROR_FILE_NOT_FOUND`.
#[cfg(windows)]
pub const ENOENT: i32 = 2;
/// `ERROR_IO_DEVICE`.
#[cfg(windows)]
pub const EIO: i32 = 1117;
/// `ERROR_INVALID_PARAMETER`.
#[cfg(windows)]
pub const EINVAL: i32 = 87;
/// `ERROR_ACCESS_DENIED`.
#[cfg(windows)]
pub const EACCES: i32 = 5;
/// `ERROR_DIRECTORY`.
#[cfg(windows)]
pub const ENOTDIR: i32 = 267;

/// The device of every entry outside a mounted folder.
pub const DEVICE: u64 = 1;

/// A way for one entry to fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Opening the folder is refused (`EACCES`).
    DenyOpen,
    /// Listing the folder fails with an I/O error after this many entries.
    FailAfter(usize),
    /// The entry is gone by the time it is read (`ENOENT`).
    Vanish,
    /// Opening the folder panics, as a bug in a backend would.
    PanicOnOpen,
    /// Opening the folder never returns, as on a hung network mount.
    HangOnOpen,
    /// Listing the folder never returns after this many entries.
    HangAfter(usize),
}

/// Never returns: the thread waits for good, as one stuck in a hung mount.
fn hang() -> ! {
    loop {
        std::thread::park();
    }
}

/// Faults by entry.
#[derive(Clone, Debug, Default)]
pub struct Faults(HashMap<EntryId, Fault>);

impl Faults {
    pub fn set(&mut self, id: EntryId, fault: Fault) {
        self.0.insert(id, fault);
    }

    fn get(&self, id: EntryId) -> Option<Fault> {
        self.0.get(&id).copied()
    }
}

/// Bytes files have grown by since the tree was generated, shared with
/// whoever grows them: every [`MemFs`] given it reports the new sizes.
#[derive(Debug, Default)]
pub struct Growth(Mutex<HashMap<EntryId, u64>>);

impl Growth {
    /// File `id` grows by `bytes`.
    pub fn grow(&self, id: EntryId, bytes: u64) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(id)
            .or_default() += bytes;
    }

    /// What file `id` has grown by.
    fn of(&self, id: EntryId) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .copied()
            .unwrap_or(0)
    }
}

/// A generated tree as a file system.
#[derive(Clone, Debug)]
pub struct MemFs {
    tree: Arc<Tree>,
    faults: Faults,
    /// Entries on a file system other than [`DEVICE`].
    devices: HashMap<EntryId, u64>,
    /// Listing gives names and kinds only; sizes come from `stat_batch`.
    names_first: bool,
    /// The folder every path opens: the tree's root, or one below it for a
    /// rescan.
    root: EntryId,
    growth: Option<Arc<Growth>>,
}

/// An open folder of a [`MemFs`]. Holds a one-shot listing cursor (matching
/// native OS directory handles, which do not rewind on a second `list()`).
#[derive(Debug)]
pub struct MemDir(pub EntryId, AtomicUsize);

impl MemDir {
    fn new(id: EntryId) -> MemDir {
        MemDir(id, AtomicUsize::new(0))
    }
}

/// The position in a folder's listing.
#[derive(Clone, Copy, Debug)]
pub struct MemListing {
    dir: EntryId,
    next: usize,
}

impl MemFs {
    pub fn new(tree: Arc<Tree>) -> MemFs {
        MemFs::with_faults(tree, Faults::default())
    }

    pub fn with_faults(tree: Arc<Tree>, faults: Faults) -> MemFs {
        MemFs {
            tree,
            faults,
            devices: HashMap::new(),
            names_first: false,
            root: EntryId::ROOT,
            growth: None,
        }
    }

    /// Reports files' sizes as `growth` has grown them.
    pub fn growing(mut self, growth: Arc<Growth>) -> MemFs {
        self.growth = Some(growth);
        self
    }

    /// Opens folder `dir` for every path, as a rescan of it would.
    pub fn rooted_at(mut self, dir: EntryId) -> MemFs {
        self.root = dir;
        self
    }

    /// Lists names and kinds only, leaving sizes to `stat_batch`, as the
    /// Linux backend does.
    pub fn names_first(mut self) -> MemFs {
        self.names_first = true;
        self
    }

    /// Mounts another file system on folder `dir`: it and everything below
    /// it report a device of their own.
    pub fn mount(mut self, dir: EntryId) -> MemFs {
        let device = DEVICE + 1 + self.devices.values().max().map_or(0, |d| d - DEVICE);
        let mut stack = vec![dir];
        while let Some(id) = stack.pop() {
            self.devices.insert(id, device);
            stack.extend_from_slice(self.tree.children(id));
        }
        self
    }

    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// The entry `name` in folder `dir`.
    fn child(&self, dir: EntryId, name: &[u8]) -> Option<EntryId> {
        self.tree
            .children(dir)
            .iter()
            .copied()
            .find(|&c| &*self.tree.entry(c).name == name)
    }

    /// What reading an entry gives, with its sizes: a vanished entry fails.
    fn read(&self, id: EntryId) -> RawEntry {
        let e = self.stat(id);
        match self.faults.get(id) {
            Some(Fault::Vanish) => RawEntry::failed(e.kind, &error(ENOENT)),
            _ => e,
        }
    }

    /// What `stat` reports for an entry: a hard link reports the file it
    /// names, a folder reports no size of its own.
    pub fn stat(&self, id: EntryId) -> RawEntry {
        let entry = self.tree.entry(id);
        let base = RawEntry {
            flags: EntryFlags::STATTED,
            mtime: entry.mtime,
            device: self.devices.get(&id).copied().unwrap_or(DEVICE),
            inode: id.index() as u64,
            links: 1,
            ..RawEntry::default()
        };
        match &entry.kind {
            Kind::Dir(_) => RawEntry {
                kind: EntryKind::Dir,
                ..base
            },
            Kind::File(_) | Kind::HardLink(_) => {
                let inode = match entry.kind {
                    Kind::HardLink(to) => to,
                    _ => id,
                };
                let file = self.tree.file(inode).expect("a file");
                let grown = self.growth.as_ref().map_or(0, |g| g.of(inode));
                let mut flags = base.flags;
                match file.storage {
                    crate::Storage::Compressed => flags.insert(EntryFlags::COMPRESSED),
                    crate::Storage::Dataless => flags.insert(EntryFlags::DATALESS),
                    _ => {}
                }
                // A file is one (device, inode) whatever name reaches it. A
                // mount can't split a file's names on a real disk, but one
                // here can, so every name reports the device its file is on.
                RawEntry {
                    kind: EntryKind::File,
                    flags,
                    allocated: file.allocated() + crate::tree::blocks(grown),
                    apparent: file.size + grown,
                    links: file.links,
                    inode: inode.index() as u64,
                    device: self.devices.get(&inode).copied().unwrap_or(DEVICE),
                    mtime: self.tree.entry(inode).mtime,
                    ..base
                }
            }
            Kind::Symlink(target) => RawEntry {
                kind: EntryKind::Symlink,
                apparent: target.len() as u64,
                ..base
            },
        }
    }
}

fn error(code: i32) -> io::Error {
    io::Error::from_raw_os_error(code)
}

impl Backend for MemFs {
    type Dir = MemDir;
    type Listing = MemListing;

    /// Every path opens the tree's root, or the folder it is rooted at,
    /// refused as opening it as a child would be.
    fn open_root(&self, _path: &Path) -> io::Result<(MemDir, RawEntry)> {
        match (&self.tree.entry(self.root).kind, self.faults.get(self.root)) {
            (_, Some(Fault::PanicOnOpen)) => panic!("opening root panics, as planted"),
            (_, Some(Fault::HangOnOpen)) => hang(),
            (_, Some(Fault::DenyOpen)) => Err(error(EACCES)),
            (_, Some(Fault::Vanish)) => Err(error(ENOENT)),
            (Kind::Dir(d), _) if d.unreadable => Err(error(EACCES)),
            (Kind::Dir(_), _) => Ok((MemDir::new(self.root), self.stat(self.root))),
            _ => Err(error(ENOTDIR)),
        }
    }

    fn open_child(&self, parent: &MemDir, child: Child<'_>) -> io::Result<MemDir> {
        let name = child.name;
        let child = self.child(parent.0, name).ok_or_else(|| error(ENOENT))?;
        match (&self.tree.entry(child).kind, self.faults.get(child)) {
            (_, Some(Fault::PanicOnOpen)) => panic!("opening {} panics, as planted", name.escape_ascii()),
            (_, Some(Fault::HangOnOpen)) => hang(),
            (_, Some(Fault::DenyOpen)) => Err(error(EACCES)),
            (_, Some(Fault::Vanish)) => Err(error(ENOENT)),
            (Kind::Dir(d), _) if d.unreadable => Err(error(EACCES)),
            (Kind::Dir(_), _) => Ok(MemDir::new(child)),
            _ => Err(error(ENOTDIR)),
        }
    }

    /// Links aren't followed here: the generated tree's targets are names
    /// for show.
    fn follow(&self, _dir: &MemDir, _name: &[u8]) -> io::Result<RawEntry> {
        Err(error(EINVAL))
    }

    fn list(&self, dir: &MemDir) -> io::Result<MemListing> {
        Ok(MemListing {
            dir: dir.0,
            next: dir.1.load(Ordering::Acquire),
        })
    }

    fn read_batch(&self, dir: &MemDir, listing: &mut MemListing, out: &mut EntryBatch) -> io::Result<bool> {
        let children = self.tree.children(listing.dir);
        let end = children.len().min(listing.next + BATCH);
        for (at, &child) in children.iter().enumerate().take(end).skip(listing.next) {
            if self.faults.get(listing.dir) == Some(Fault::FailAfter(at)) {
                listing.next = at;
                dir.1.store(at, Ordering::Release);
                return Err(error(EIO));
            }
            if self.faults.get(listing.dir) == Some(Fault::HangAfter(at)) && at > listing.next {
                // What was read before it hung still goes.
                listing.next = at;
                dir.1.store(at, Ordering::Release);
                return Ok(true);
            }
            if self.faults.get(listing.dir) == Some(Fault::HangAfter(at)) {
                hang();
            }
            let e = if self.names_first {
                // Its id goes where `getdents64` puts the inode, so
                // `stat_batch` finds it without searching a wide folder.
                RawEntry {
                    kind: self.stat(child).kind,
                    inode: child.index() as u64,
                    ..RawEntry::default()
                }
            } else {
                self.read(child)
            };
            out.push(&self.tree.entry(child).name, e);
        }
        listing.next = end;
        dir.1.store(end, Ordering::Release);
        if self.faults.get(listing.dir) == Some(Fault::FailAfter(end)) && end < children.len() {
            return Err(error(EIO));
        }
        Ok(end < children.len())
    }

    fn stat_batch(&self, dir: &MemDir, batch: &mut EntryBatch) -> io::Result<()> {
        let statted: Vec<(usize, RawEntry)> = batch
            .iter()
            .enumerate()
            .filter(|(_, (_, e))| e.error == 0 && !e.flags.contains(EntryFlags::STATTED))
            .map(|(i, (name, e))| {
                let child = EntryId::from_index(e.inode as usize);
                assert!(
                    self.tree.entry(child).name.as_ref() == name && self.tree.entry(child).parent == Some(dir.0),
                    "{} wasn't listed in this folder",
                    name.escape_ascii()
                );
                (i, self.read(child))
            })
            .collect();
        for (i, e) in statted {
            batch.entries_mut()[i] = e;
        }
        Ok(())
    }
}
