//! The scanned tree (plan, section 5): a few large arrays, not one object per
//! file.
//!
//! Files are 16-byte records in one arena, a directory's files contiguous and
//! sorted largest first once the directory closes; until then they collect in
//! a staging buffer. Directories are 72-byte records linked as first child
//! and next sibling. Totals are kept current as chunks arrive, once per chunk
//! for each ancestor, and a file with several names counts once.
//!
//! Only the engine writes to a tree. It applies the scanner's messages with
//! [`Tree::apply_chunk`] and [`Tree::close_dir`].

mod names;
mod records;

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

pub use records::{DirFlags, FileFlags, FileKind};
pub use tss_scan::DirId;
use tss_scan::{EntryBatch, EntryFlags, EntryKind, RawEntry};

use names::Names;
use records::{DirRec, FileRec, NONE};

/// `ENOENT`: the entry went between being listed and being read.
const VANISHED: i32 = 2;

/// Sizes and counts of a directory and everything below it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub allocated: u64,
    pub apparent: u64,
    /// Entries below it, files and directories.
    pub items: u64,
    /// Newest modification time at or below it.
    pub newest: i64,
}

/// What a scan did when it tried to read a directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Open,
    List,
}

/// How a directory's listing ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirStatus {
    /// Read to the end.
    Listed,
    /// Couldn't be read, or reading failed part way.
    Unreadable { error: i32, operation: Operation },
    /// On another file system, so not entered.
    OtherFs,
    /// Matched an exclusion pattern, so not entered.
    Excluded,
}

/// A file, as views see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct File<'a> {
    pub name: &'a [u8],
    pub kind: FileKind,
    pub flags: FileFlags,
    pub allocated: u64,
    pub apparent: u64,
    pub mtime: i64,
}

/// Values a file record had no room for.
#[derive(Clone, Copy, Debug)]
struct Big {
    allocated: u64,
    apparent: u64,
    mtime: i64,
}

/// A directory's files while it is still being listed, in arrival order.
#[derive(Debug, Default)]
struct Staging {
    names: Vec<u8>,
    spans: Vec<(u32, u16)>,
    recs: Vec<FileRec>,
    big: HashMap<u32, Big>,
}

impl Staging {
    fn name(&self, i: usize) -> &[u8] {
        let (at, len) = self.spans[i];
        &self.names[at as usize..at as usize + usize::from(len)]
    }

    fn sizes(&self, i: usize) -> (u64, u64, i64) {
        match self.big.get(&(i as u32)) {
            Some(b) => (b.allocated, b.apparent, b.mtime),
            None => (self.recs[i].allocated(), self.recs[i].apparent(), self.recs[i].mtime()),
        }
    }

    fn memory(&self) -> usize {
        self.names.capacity() + self.spans.capacity() * 8 + self.recs.capacity() * 16 + self.big.capacity() * 40
    }
}

/// A file with several names: where its names have been seen so far.
#[derive(Debug)]
struct Link {
    allocated: u64,
    /// How many names the file has in all, as `stat` says.
    nlink: u32,
    dirs: Vec<DirId>,
}

/// A scanned tree.
#[derive(Debug)]
pub struct Tree {
    dirs: Vec<DirRec>,
    files: Vec<FileRec>,
    file_names: Names,
    dir_names: Names,
    big: HashMap<u32, Big>,
    staging: HashMap<DirId, Staging>,
    /// For each directory whose subtree isn't finished: its own listing, if
    /// still open, plus its unfinished subdirectories.
    pending: HashMap<DirId, u32>,
    links: HashMap<(u16, u64), Link>,
    devices: Vec<u64>,
    errors: BTreeMap<DirId, (i32, Operation)>,
    /// (first file, directory) for every directory with files, in close
    /// order, which is also the order of their files in the arena.
    close_order: Vec<(u32, DirId)>,
    shared: HashMap<DirId, u64>,
    vanished: u64,
}

impl Tree {
    /// A tree holding only its root, `name`, whose own attributes are `root`.
    pub fn new(name: &[u8], root: &RawEntry) -> Tree {
        let mut tree = Tree {
            dirs: Vec::new(),
            files: Vec::new(),
            file_names: Names::default(),
            dir_names: Names::default(),
            big: HashMap::new(),
            staging: HashMap::new(),
            pending: HashMap::new(),
            links: HashMap::new(),
            devices: Vec::new(),
            errors: BTreeMap::new(),
            close_order: Vec::new(),
            shared: HashMap::new(),
            vanished: 0,
        };
        tree.make_dir(DirId::ROOT, NONE, name, root);
        tree
    }

    fn make_dir(&mut self, id: DirId, parent: u32, name: &[u8], e: &RawEntry) {
        if self.dirs.len() <= id.index() {
            self.dirs.resize(id.index() + 1, DirRec::EMPTY);
        }
        let device = self.device(e.device);
        let name_at = self.dir_names.push(name);
        let mut flags = DirFlags::SCANNING;
        if e.error != 0 {
            flags.insert(DirFlags::UNREADABLE);
        }
        self.dirs[id.index()] = DirRec {
            parent,
            name_at,
            newest: clamp_time(e.mtime),
            allocated: e.allocated,
            apparent: e.apparent,
            inode: e.inode,
            device,
            flags,
            version: 1,
            ..DirRec::EMPTY
        };
        self.pending.insert(id, 1);
    }

    /// The interned index of a device.
    fn device(&mut self, device: u64) -> u16 {
        match self.devices.iter().position(|&d| d == device) {
            Some(i) => i as u16,
            None => {
                self.devices.push(device);
                u16::try_from(self.devices.len() - 1).expect("fewer than 65,536 devices")
            }
        }
    }

    /// Applies one chunk of `dir`'s listing. `subdirs` holds the ids the
    /// scanner gave its subdirectories, in the order they appear in `batch`.
    ///
    /// # Panics
    ///
    /// If `dir` doesn't exist or is already listed, or `subdirs` doesn't
    /// match the directories in `batch`: the scanner broke its promises.
    pub fn apply_chunk(&mut self, dir: DirId, batch: &EntryBatch, subdirs: &[DirId]) {
        let d = dir.index();
        assert!(
            d < self.dirs.len() && self.dirs[d].parent != NONE || dir == DirId::ROOT,
            "a chunk for an unknown directory {dir:?}"
        );
        assert!(
            !self.dirs[d].flags.contains(DirFlags::LISTED),
            "a chunk for a closed directory {dir:?}"
        );
        let mut add = Totals::default();
        let mut subdirs = subdirs.iter();
        for (name, e) in batch.iter() {
            if e.error == VANISHED {
                self.vanished += 1;
                continue;
            }
            add.items += 1;
            add.newest = add.newest.max(e.mtime);
            if e.kind == EntryKind::Dir {
                let id = *subdirs.next().expect("an id for every subdirectory");
                self.make_dir(id, dir.0, name, e);
                self.dirs[id.index()].next_sibling = self.dirs[d].first_child;
                self.dirs[d].first_child = id.0;
                *self.pending.get_mut(&dir).expect("an open directory is pending") += 1;
                add.allocated += e.allocated;
                add.apparent += e.apparent;
                continue;
            }
            if e.kind == EntryKind::File && e.links > 1 && e.flags.contains(EntryFlags::STATTED) {
                if !self.another_name(dir, e) {
                    add.allocated += e.allocated;
                    add.apparent += e.apparent;
                }
            } else {
                add.allocated += e.allocated;
                add.apparent += e.apparent;
            }
            self.stage(dir, name, e);
        }
        assert!(subdirs.next().is_none(), "more ids than subdirectories");
        self.add_up(dir, add);
    }

    /// Notes a name of a file with several. Returns true if the file was
    /// seen before, after adding its size to the ancestors of `dir` that
    /// hold none of its other names.
    fn another_name(&mut self, dir: DirId, e: &RawEntry) -> bool {
        let key = (self.device(e.device), e.inode);
        let Some(link) = self.links.get(&key) else {
            self.links.insert(
                key,
                Link {
                    allocated: e.allocated,
                    nlink: e.links,
                    dirs: vec![dir],
                },
            );
            return false;
        };
        let earlier = link.dirs.clone();
        let mut at = Some(dir);
        while let Some(a) = at {
            if earlier.iter().any(|&p| self.is_within(p, a)) {
                break;
            }
            let rec = &mut self.dirs[a.index()];
            rec.allocated = rec.allocated.saturating_add(e.allocated);
            rec.apparent = rec.apparent.saturating_add(e.apparent);
            at = rec.parent();
        }
        self.links.get_mut(&key).expect("just found").dirs.push(dir);
        true
    }

    fn stage(&mut self, dir: DirId, name: &[u8], e: &RawEntry) {
        let mut flags = FileFlags::default();
        if e.links > 1 {
            flags.insert(FileFlags::HARD_LINKED);
        }
        if e.flags.contains(EntryFlags::COMPRESSED) {
            flags.insert(FileFlags::COMPRESSED);
        }
        if e.flags.contains(EntryFlags::DATALESS) {
            flags.insert(FileFlags::DATALESS);
        }
        if e.error != 0 {
            flags.insert(FileFlags::ERROR);
        }
        let rec = FileRec::new(FileKind::from_entry(e.kind), flags, e.allocated, e.apparent, e.mtime);
        let staging = self.staging.entry(dir).or_default();
        if rec.flags().contains(FileFlags::OVERFLOW) {
            let big = Big {
                allocated: e.allocated,
                apparent: e.apparent,
                mtime: e.mtime,
            };
            staging.big.insert(staging.recs.len() as u32, big);
        }
        let at = u32::try_from(staging.names.len()).expect("less than 4 GiB of names in one directory");
        staging.names.extend_from_slice(name);
        staging.spans.push((at, name.len() as u16));
        staging.recs.push(rec);
    }

    /// Adds `add` to `dir` and every directory above it.
    fn add_up(&mut self, dir: DirId, add: Totals) {
        let newest = clamp_time(add.newest);
        let mut at = Some(dir);
        while let Some(a) = at {
            let rec = &mut self.dirs[a.index()];
            rec.allocated = rec.allocated.saturating_add(add.allocated);
            rec.apparent = rec.apparent.saturating_add(add.apparent);
            rec.items = rec.items.saturating_add(add.items);
            rec.newest = rec.newest.max(newest);
            rec.version = rec.version.wrapping_add(1);
            at = rec.parent();
        }
    }

    /// Ends `dir`'s listing: its files go into the arena, largest first.
    ///
    /// # Panics
    ///
    /// If `dir` doesn't exist or was closed before.
    pub fn close_dir(&mut self, dir: DirId, status: DirStatus) {
        let d = dir.index();
        assert!(!self.dirs[d].flags.contains(DirFlags::LISTED), "{dir:?} closed twice");
        if let Some(staging) = self.staging.remove(&dir) {
            let mut order: Vec<usize> = (0..staging.recs.len()).collect();
            order.sort_by_key(|&i| Reverse(staging.sizes(i)));
            let start = u32::try_from(self.files.len()).expect("fewer than 2^32 files");
            for &i in &order {
                if let Some(big) = staging.big.get(&(i as u32)) {
                    self.big.insert(self.files.len() as u32, *big);
                }
                self.files.push(staging.recs[i]);
                self.file_names.push(staging.name(i));
            }
            let rec = &mut self.dirs[d];
            rec.files_start = start;
            rec.files_len = order.len() as u32;
            self.close_order.push((start, dir));
        }
        let rec = &mut self.dirs[d];
        rec.flags.insert(DirFlags::LISTED);
        rec.version = rec.version.wrapping_add(1);
        match status {
            DirStatus::Listed => {}
            DirStatus::Unreadable { error, operation } => {
                rec.flags.insert(DirFlags::UNREADABLE);
                self.errors.insert(dir, (error, operation));
                self.flag_above(dir, DirFlags::ERROR_BELOW);
            }
            DirStatus::OtherFs => rec.flags.insert(DirFlags::OTHER_FS),
            DirStatus::Excluded => rec.flags.insert(DirFlags::EXCLUDED),
        }
        self.settle(dir);
    }

    /// One piece of `dir`'s subtree is finished; when none is left, so is
    /// the subtree, which settles its parent in turn.
    fn settle(&mut self, dir: DirId) {
        let mut at = Some(dir);
        while let Some(a) = at {
            let left = self.pending.get_mut(&a).expect("an unfinished directory is pending");
            *left -= 1;
            if *left > 0 {
                return;
            }
            self.pending.remove(&a);
            let rec = &mut self.dirs[a.index()];
            rec.flags.remove(DirFlags::SCANNING);
            at = rec.parent();
        }
    }

    fn flag_above(&mut self, dir: DirId, flag: DirFlags) {
        let mut at = self.dirs[dir.index()].parent();
        while let Some(a) = at {
            let rec = &mut self.dirs[a.index()];
            rec.flags.insert(flag);
            at = rec.parent();
        }
    }

    /// After the scan: how much of each directory is shared with names
    /// outside it, for files with several names (plan, section 5.5).
    pub fn finish(&mut self) {
        self.shared.clear();
        for link in self.links.values() {
            let mut held: HashMap<DirId, u32> = HashMap::new();
            for &d in &link.dirs {
                let mut at = Some(d);
                while let Some(a) = at {
                    *held.entry(a).or_default() += 1;
                    at = self.dirs[a.index()].parent();
                }
            }
            for (dir, count) in held {
                if count < link.nlink {
                    *self.shared.entry(dir).or_default() += link.allocated;
                }
            }
        }
    }

    /// True when `inner` is `outer` or lies below it.
    pub fn is_within(&self, inner: DirId, outer: DirId) -> bool {
        let mut at = Some(inner);
        while let Some(a) = at {
            if a == outer {
                return true;
            }
            at = self.dirs[a.index()].parent();
        }
        false
    }

    pub fn root(&self) -> DirId {
        DirId::ROOT
    }

    pub fn parent(&self, dir: DirId) -> Option<DirId> {
        self.dirs[dir.index()].parent()
    }

    pub fn name(&self, dir: DirId) -> &[u8] {
        self.dir_names.get(self.dirs[dir.index()].name_at)
    }

    pub fn totals(&self, dir: DirId) -> Totals {
        let r = &self.dirs[dir.index()];
        Totals {
            allocated: r.allocated,
            apparent: r.apparent,
            items: r.items,
            newest: i64::from(r.newest),
        }
    }

    pub fn flags(&self, dir: DirId) -> DirFlags {
        self.dirs[dir.index()].flags
    }

    pub fn version(&self, dir: DirId) -> u32 {
        self.dirs[dir.index()].version
    }

    pub fn inode(&self, dir: DirId) -> u64 {
        self.dirs[dir.index()].inode
    }

    /// The error that stopped `dir` being read, and what was being done.
    pub fn error(&self, dir: DirId) -> Option<(i32, Operation)> {
        self.errors.get(&dir).copied()
    }

    /// Every directory that couldn't be read, by id.
    pub fn errors(&self) -> impl Iterator<Item = (DirId, i32, Operation)> + '_ {
        self.errors.iter().map(|(&d, &(e, o))| (d, e, o))
    }

    /// Bytes `dir` shares with names outside it (after [`Tree::finish`]).
    pub fn shared(&self, dir: DirId) -> u64 {
        self.shared.get(&dir).copied().unwrap_or(0)
    }

    /// Entries that went between being listed and being read.
    pub fn vanished(&self) -> u64 {
        self.vanished
    }

    /// How many directory ids the tree has room for.
    pub fn dir_capacity(&self) -> usize {
        self.dirs.len()
    }

    /// `dir`'s subdirectories, newest first.
    pub fn children(&self, dir: DirId) -> impl Iterator<Item = DirId> + '_ {
        let first = self.dirs[dir.index()].first_child;
        std::iter::successors((first != NONE).then_some(DirId(first)), |c| {
            let next = self.dirs[c.index()].next_sibling;
            (next != NONE).then_some(DirId(next))
        })
    }

    /// `dir`'s files: largest first once it is listed, in arrival order
    /// while it is being listed.
    pub fn files(&self, dir: DirId) -> Vec<File<'_>> {
        if let Some(s) = self.staging.get(&dir) {
            return (0..s.recs.len())
                .map(|i| file(&s.recs[i], s.name(i), s.sizes(i)))
                .collect();
        }
        let r = &self.dirs[dir.index()];
        (r.files_start..r.files_start + r.files_len)
            .map(|i| {
                let rec = &self.files[i as usize];
                let sizes = match self.big.get(&i) {
                    Some(b) => (b.allocated, b.apparent, b.mtime),
                    None => (rec.allocated(), rec.apparent(), rec.mtime()),
                };
                file(rec, self.file_names.get(i), sizes)
            })
            .collect()
    }

    /// The directory holding arena file `index`, found in the close order.
    pub fn dir_of_file(&self, index: u32) -> Option<DirId> {
        let at = self
            .close_order
            .partition_point(|&(start, _)| start <= index)
            .checked_sub(1)?;
        let (_, dir) = self.close_order[at];
        let r = &self.dirs[dir.index()];
        (index < r.files_start + r.files_len).then_some(dir)
    }

    /// Bytes the tree holds, spare capacity included (plan, section 5.6).
    pub fn memory(&self) -> usize {
        self.dirs.capacity() * size_of::<DirRec>()
            + self.files.capacity() * size_of::<FileRec>()
            + self.file_names.memory()
            + self.dir_names.memory()
            + self.staging.values().map(Staging::memory).sum::<usize>()
            + self.close_order.capacity() * 8
            + (self.big.capacity() + self.links.capacity() + self.pending.capacity() + self.shared.capacity()) * 48
    }
}

fn file<'a>(rec: &FileRec, name: &'a [u8], (allocated, apparent, mtime): (u64, u64, i64)) -> File<'a> {
    File {
        name,
        kind: rec.kind(),
        flags: rec.flags(),
        allocated,
        apparent,
        mtime,
    }
}

/// A time as a directory record holds it: seconds from 1970 to 2106.
fn clamp_time(t: i64) -> u32 {
    t.clamp(0, i64::from(u32::MAX)) as u32
}

#[cfg(test)]
mod tests;
