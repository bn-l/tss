//! The in-memory file system (plan, section 12.1): a generated [`Tree`]
//! served through the scanner's backend interface, so the real workers,
//! scheduler and engine run on it without a disk, in tests, in the simulator
//! and in demo mode.
//!
//! [`Faults`] make parts of it fail the ways real disks do, and
//! [`MemFs::mount`] puts a folder on a file system of its own.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;

use tss_scan::{Backend, EntryBatch, EntryFlags, EntryKind, RawEntry};

use crate::tree::{EntryId, Kind, Tree};

/// Entries one batch holds, as a backend's buffer would.
pub const BATCH: usize = 256;

pub const ENOENT: i32 = 2;
pub const EIO: i32 = 5;
pub const EACCES: i32 = 13;
pub const ENOTDIR: i32 = 20;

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

/// A generated tree as a file system.
#[derive(Clone, Debug)]
pub struct MemFs {
    tree: Arc<Tree>,
    faults: Faults,
    /// Entries on a file system other than [`DEVICE`].
    devices: HashMap<EntryId, u64>,
}

/// An open folder of a [`MemFs`].
#[derive(Clone, Copy, Debug)]
pub struct MemDir(pub EntryId);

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
        }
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
                    allocated: file.allocated(),
                    apparent: file.size,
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

    /// Every path opens the tree's root.
    fn open_root(&self, _path: &Path) -> io::Result<(MemDir, RawEntry)> {
        Ok((MemDir(EntryId::ROOT), self.stat(EntryId::ROOT)))
    }

    fn open_child(&self, parent: &MemDir, name: &[u8]) -> io::Result<MemDir> {
        let child = self
            .tree
            .children(parent.0)
            .iter()
            .copied()
            .find(|&c| &*self.tree.entry(c).name == name)
            .ok_or_else(|| error(ENOENT))?;
        match (&self.tree.entry(child).kind, self.faults.get(child)) {
            (_, Some(Fault::PanicOnOpen)) => panic!("opening {} panics, as planted", name.escape_ascii()),
            (_, Some(Fault::DenyOpen)) => Err(error(EACCES)),
            (_, Some(Fault::Vanish)) => Err(error(ENOENT)),
            (Kind::Dir(d), _) if d.unreadable => Err(error(EACCES)),
            (Kind::Dir(_), _) => Ok(MemDir(child)),
            _ => Err(error(ENOTDIR)),
        }
    }

    fn list(&self, dir: &MemDir) -> io::Result<MemListing> {
        Ok(MemListing { dir: dir.0, next: 0 })
    }

    fn read_batch(&self, listing: &mut MemListing, out: &mut EntryBatch) -> io::Result<bool> {
        let children = self.tree.children(listing.dir);
        let end = children.len().min(listing.next + BATCH);
        for (at, &child) in children.iter().enumerate().take(end).skip(listing.next) {
            if self.faults.get(listing.dir) == Some(Fault::FailAfter(at)) {
                listing.next = at;
                return Err(error(EIO));
            }
            let mut e = self.stat(child);
            if self.faults.get(child) == Some(Fault::Vanish) {
                e = RawEntry::failed(e.kind, &error(ENOENT));
            }
            out.push(&self.tree.entry(child).name, e);
        }
        listing.next = end;
        if self.faults.get(listing.dir) == Some(Fault::FailAfter(end)) && end < children.len() {
            return Err(error(EIO));
        }
        Ok(end < children.len())
    }

    fn stat_batch(&self, _dir: &MemDir, _batch: &mut EntryBatch) -> io::Result<()> {
        Ok(())
    }
}
