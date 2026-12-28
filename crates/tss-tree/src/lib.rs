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

mod chunked;
pub mod count;
mod fold;
mod names;
mod part;
mod records;
pub mod snapshot;

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;

pub use fold::Compacted;
pub use names::Name;
pub use records::{DirFlags, FileFlags, FileKind};
pub use tss_scan::{DirId, DirStatus, Operation};
use tss_scan::{EntryBatch, EntryFlags, RawEntry};

use chunked::Chunked;
use names::Names;
use records::{DirRec, FileRec, NONE};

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

/// A file's record without its name: what walks that never show a name
/// read ([`Tree::stats_at`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
    pub kind: FileKind,
    pub flags: FileFlags,
    pub allocated: u64,
    pub apparent: u64,
    pub mtime: i64,
}

/// A file, as views see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File<'a> {
    pub name: Name<'a>,
    pub kind: FileKind,
    pub flags: FileFlags,
    pub allocated: u64,
    pub apparent: u64,
    pub mtime: i64,
}

impl File<'_> {
    /// The file's record, without its name.
    pub fn stats(&self) -> Stats {
        Stats {
            kind: self.kind,
            flags: self.flags,
            allocated: self.allocated,
            apparent: self.apparent,
            mtime: self.mtime,
        }
    }
}

/// Files' values their records had no room for, by place.
type BigMap = imbl::HashMap<u32, Big>;

/// Values a file record had no room for.
#[derive(Clone, Copy, Debug)]
struct Big {
    allocated: u64,
    apparent: u64,
    mtime: i64,
}

/// How many of a folder's largest files, while it is being listed, it
/// keeps track of: more than any screen can show at once.
const TOP: usize = 8_192;

/// How files are ordered once their folder closes: largest on disk first,
/// then largest in length, then newest; the first to arrive among equals.
type Order = (Reverse<(u64, u64, i64)>, u32);

/// A folder's files from its listing, staged as [`Tree::relist_aside`]
/// stages them, but away from the tree: on the thread the listing was read
/// on, so reading a wide folder again costs the thread holding the tree
/// what only the tree can say, not a record for each of its files.
#[derive(Debug)]
pub struct Staged {
    staging: Staging,
    /// Its folders, by name, as listed.
    dirs: Vec<(Vec<u8>, RawEntry)>,
    /// Its files of several names, as listed, in order.
    linked: Vec<(Vec<u8>, RawEntry)>,
    /// Each of those, by device and inode, marked as [`Marks`] says.
    marks: HashMap<(u64, u64), Marks>,
    /// What its files of one name hold, and how many files it has in all,
    /// and the newest.
    plain: Totals,
    /// Entries in the listing.
    entries: usize,
}

/// What a listing holds of a file of several names: how many names it has
/// there, their hashes summed and xored (an order-free mark of the set),
/// its sizes, and how many names it has in all.
type Marks = (u32, u64, u64, u64, u64, u32);

impl Staged {
    /// What `batch`, a folder's whole listing, comes to.
    pub fn of(batch: &EntryBatch) -> Staged {
        let mut s = Staged {
            staging: Staging::default(),
            dirs: Vec::new(),
            linked: Vec::new(),
            marks: HashMap::new(),
            plain: Totals::default(),
            entries: batch.len(),
        };
        for (name, e) in batch.iter() {
            if e.vanished() {
                continue;
            }
            if e.is_dir() {
                s.dirs.push((name.to_vec(), *e));
                continue;
            }
            s.plain.items += 1;
            s.plain.newest = s.plain.newest.max(e.mtime);
            if e.has_other_names() {
                let hash = tss_os::fs::fnv1a64(name);
                let m = s
                    .marks
                    .entry((e.device, e.inode))
                    .or_insert((0, 0, 0, e.allocated, e.apparent, e.links));
                (m.0, m.1, m.2) = (m.0 + 1, m.1.wrapping_add(hash), m.2 ^ hash);
                s.linked.push((name.to_vec(), *e));
            } else {
                s.plain.allocated = s.plain.allocated.saturating_add(e.allocated);
                s.plain.apparent = s.plain.apparent.saturating_add(e.apparent);
            }
            s.staging.push(name, e);
        }
        s
    }

    /// How many entries the listing held.
    pub fn entries(&self) -> usize {
        self.entries
    }
}

/// A directory's files while it is still being listed, in arrival order.
#[derive(Debug, Default, Clone)]
struct Staging {
    names: Names,
    /// Where each name is in `names`, so moving the files into the arena
    /// finds each at once, in any order (PLAN_responsive-interface.md,
    /// 3.10).
    places: Vec<(u32, u16)>,
    /// 4,096 records, 64 KiB, to a chunk: a directory being listed reserves
    /// little, and moving a wide one into the arena frees it as it goes.
    recs: Chunked<FileRec, 4_096>,
    big: BigMap,
    /// Bytes on disk of its files so far.
    allocated: u64,
    /// Once it has more than [`TOP`] files, the largest [`TOP`], the
    /// smallest of them on top, so the interface can show a folder of ten
    /// million files while it is listed without sorting them every frame
    /// (plan, section 5.3).
    top: Option<BinaryHeap<Order>>,
}

impl Staging {
    /// Adds file `name`, `e`, after those staged.
    fn push(&mut self, name: &[u8], e: &RawEntry) {
        let mut flags = FileFlags::default();
        if e.has_other_names() {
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
        if rec.flags().contains(FileFlags::OVERFLOW) {
            let big = Big {
                allocated: e.allocated,
                apparent: e.apparent,
                mtime: e.mtime,
            };
            self.big.insert(self.recs.len() as u32, big);
        }
        let (_, place) = self.names.push_placed(name);
        self.places.push(place);
        self.recs.push(rec);
        self.noted();
    }

    /// Where file `i` goes once the folder closes.
    fn order(&self, i: usize) -> Order {
        (Reverse(self.sizes(i)), i as u32)
    }

    /// Notes the file just staged.
    fn noted(&mut self) {
        let i = self.recs.len() - 1;
        self.allocated = self.allocated.saturating_add(self.sizes(i).0);
        let order = self.order(i);
        match &mut self.top {
            Some(top) => {
                if order < *top.peek().expect("a full heap") {
                    top.pop();
                    top.push(order);
                }
            }
            None if self.recs.len() == TOP => self.top = Some((0..TOP).map(|i| self.order(i)).collect()),
            None => {}
        }
    }

    /// The places of its `k` largest files, largest first.
    fn largest(&self, k: usize) -> Vec<u32> {
        let mut found: Vec<Order> = match &self.top {
            Some(top) if k <= TOP => top.iter().copied().collect(),
            _ => (0..self.recs.len()).map(|i| self.order(i)).collect(),
        };
        if k < found.len() {
            found.select_nth_unstable(k);
            found.truncate(k);
        }
        found.sort_unstable();
        found.into_iter().map(|(_, i)| i).collect()
    }

    fn name(&self, i: usize) -> &[u8] {
        self.names.plain_at(self.places[i])
    }

    /// The order its files go in once the folder closes: largest first,
    /// each key worked out once, not at every comparison.
    fn sorted(&self) -> Vec<u32> {
        let mut keys: Vec<Order> = (0..self.recs.len()).map(|i| self.order(i)).collect();
        keys.sort_unstable();
        keys.into_iter().map(|(_, i)| i).collect()
    }

    fn sizes(&self, i: usize) -> (u64, u64, i64) {
        sizes(&self.recs[i], &self.big, i as u32)
    }

    fn memory(&self) -> usize {
        self.names.memory()
            + self.recs.memory()
            + self.big.len() * 40
            + self.places.capacity() * std::mem::size_of::<(u32, u16)>()
    }
}

/// Where a directory's files are: staged while it is listed, in the arena
/// from this record on once it is.
#[derive(Clone, Copy)]
enum Held<'a> {
    Staged(&'a Staging),
    Listed(u32),
}

/// A folder's files on their way into the arena, to be sorted on another
/// thread: see [`Tree::begin_close`].
#[derive(Debug)]
pub struct Sorting {
    dir: DirId,
    staging: Arc<Staging>,
}

/// A folder's files sorted, largest first, for [`Tree::end_close`].
#[derive(Debug)]
pub struct Sorted {
    dir: DirId,
    recs: Chunked<FileRec, ARENA_CHUNK>,
    names: Names,
    /// By place among the folder's files.
    big: BigMap,
}

impl Sorted {
    /// The folder the files are of.
    pub fn dir(&self) -> DirId {
        self.dir
    }
}

impl Sorting {
    pub fn dir(&self) -> DirId {
        self.dir
    }

    /// Sorts the files in the order [`Tree::close_dir`] gives them, into
    /// chunks the arena takes whole.
    pub fn sort(self) -> Sorted {
        let s = &*self.staging;
        let order = s.sorted();
        let mut sorted = Sorted {
            dir: self.dir,
            recs: Chunked::default(),
            // Packed here, on the sorting thread, so the engine's only
            // moves the blocks in.
            names: Names::packed(),
            big: BigMap::new(),
        };
        for (place, &i) in (0u32..).zip(&order) {
            let rec = s.recs[i as usize];
            if rec.flags().contains(FileFlags::OVERFLOW)
                && let Some(b) = s.big.get(&i)
            {
                sorted.big.insert(place, *b);
            }
            sorted.recs.push(rec);
            sorted.names.push(s.name(i as usize));
        }
        sorted
    }
}

/// Records in one chunk of the file arena.
const ARENA_CHUNK: usize = 65_536;

/// A folder's own size too big to keep in [`Tree::own_of`]'s table.
const OWN_UNKNOWN: u32 = u32::MAX;

/// A file with several names: where its names have been seen so far.
///
/// Nearly every such file has two names, so the directories and filename
/// hashes of the first two are kept here, with no allocation of their own; any
/// more are in [`Tree::more_names`].
#[derive(Debug, Clone)]
struct Link {
    allocated: u64,
    /// Its length, to count it again where a name remains after the folder
    /// holding another is taken out.
    apparent: u64,
    /// FNV-1a 64-bit hashes of the first two filenames seen (0 when folded).
    name_hashes: [u64; 2],
    /// How many names the file has in all, as `stat` says.
    nlink: u32,
    /// The directories of the first two names seen, as directory ids; the
    /// second is `NONE` until a second name is seen.
    dirs: [u32; 2],
}

/// What [`Tree::relist`] found of a folder's folders.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Relisted {
    /// Folders the listing no longer holds.
    pub gone: Vec<DirId>,
    /// Folders it holds that the tree doesn't, by name, as listed.
    pub new: Vec<(Vec<u8>, RawEntry)>,
}

/// A file with several names, as [`Tree::hard_links`] lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardLink {
    pub device: u64,
    pub inode: u64,
    pub allocated: u64,
    pub apparent: u64,
    pub nlink: u32,
    /// The folder of each name seen.
    pub dirs: Vec<DirId>,
    /// FNV-1a 64-bit hash of each name seen (matching `dirs` 1-to-1; 0 when folded).
    pub name_hashes: Vec<u64>,
}

/// Hard links are keyed by (device index, inode).
type LinkKey = (u16, u64);
/// One observed name of a hard-linked file: its directory and FNV-1a name hash.
type LinkEntry = (DirId, u64);

/// A file with more names than this has them counted in every folder at or
/// above one ([`Tree::held`]), so a name more costs the folders above it,
/// not a walk up from every name the file already has: that made a file of
/// thousands of names hold the interface up for seconds. With fewer, the
/// walks are short, and the common file of two names needs no table. Tests
/// count from a file's third name, so every test with such files has the
/// counts take part.
const MANY: usize = if cfg!(test) { 2 } else { 16 };

const _: () = assert!(size_of::<(LinkKey, Link)>() == 64);

/// A scanned tree. [`Tree::share`] gives a clone that shares its records,
/// names and maps until one of the two writes to them, so a clone of a tree
/// of millions of entries, for a worker to read whole, costs little
/// (PLAN_responsive-interface.md, section 2.1).
#[derive(Debug)]
pub struct Tree {
    /// Indexed by directory id: 16,384 records, about 1 MiB, to a chunk.
    dirs: Chunked<DirRec, 16_384>,
    /// Bitset of directories currently attached to the tree (not detached or
    /// folded away), indexed by directory id.
    live: Vec<u64>,
    /// 65,536 records, 1 MiB, to a chunk.
    files: Chunked<FileRec, ARENA_CHUNK>,
    file_names: Names,
    dir_names: Names,
    big: BigMap,
    /// Shared only while a closed folder's files are sorted elsewhere
    /// ([`Tree::begin_close`]); the tree reads them meanwhile.
    staging: HashMap<DirId, Arc<Staging>>,
    /// Folders whose files are being sorted elsewhere, with how their
    /// listing ended; none for a folder read again, listed already.
    closing: HashMap<DirId, Option<DirStatus>>,
    /// For each directory whose subtree isn't finished: its own listing, if
    /// still open, plus its unfinished subdirectories.
    pending: HashMap<DirId, u32>,
    links: imbl::HashMap<LinkKey, Link>,
    /// The (directory, name_hash) pairs of a hard-linked file's third and later names.
    more_names: imbl::HashMap<LinkKey, Vec<(DirId, u64)>>,
    devices: Vec<u64>,
    /// Reverse lookup for `devices`, populated once `devices.len() > 16`.
    device_map: HashMap<u64, u16>,
    errors: imbl::OrdMap<DirId, (i32, Operation)>,
    /// (first file, directory) for every directory with files, in close
    /// order, which is also the order of their files in the arena. 131,072
    /// pairs, 1 MiB, to a chunk.
    close_order: Chunked<(u32, DirId), 131_072>,
    /// For each folder, how much of it is shared with names outside it:
    /// kept up to date as each file's names change (PLAN_responsive-
    /// interface.md, section 3.2), so no change works it out again for the
    /// whole tree.
    shared: imbl::HashMap<DirId, u64>,
    /// For each folder, the files with several names that have a name in
    /// it: what a change to the folder must weigh again.
    named_in: imbl::HashMap<DirId, Vec<LinkKey>>,
    /// For each file with more than [`MANY`] names: how many of them are at
    /// or below each folder holding one.
    held: imbl::HashMap<LinkKey, imbl::HashMap<DirId, u32>>,
    /// The most names any one file has had, for the log.
    most_names: usize,
    vanished: u64,
    /// Each folder's own sizes, allocated and apparent, as its own entry was
    /// last read, by folder id: what reading it again takes off, found at
    /// once. One too big to keep here is [`OWN_UNKNOWN`] and worked out.
    own: Chunked<(u32, u32), 16_384>,
    /// File records the folders in the tree hold: the rest of the arena is
    /// what compacting would free. Kept as ranges come and go, so no change
    /// counts it again for the whole tree.
    live_files: u64,
    /// Files of several names met for the first time since last taken
    /// ([`Tree::take_met`]).
    met: Met,
}

/// Files of several names the tree met for the first time, each with the
/// modification time its name gave: [`Tree::maybe_other_names`] looks for
/// their other names among the files it holds with one.
#[derive(Clone, Debug, Default)]
pub struct Met(imbl::Vector<(LinkKey, i64)>);

impl Met {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
}

/// A file the tree holds with one name that may be another name of a file
/// met with several ([`Tree::maybe_other_names`]): where it is, and the
/// inode it has if it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaybeName {
    pub dir: DirId,
    pub name: Vec<u8>,
    pub inode: u64,
}

impl Tree {
    /// A tree holding only its root, `name`, whose own attributes are `root`.
    pub fn new(name: &[u8], root: &RawEntry) -> Tree {
        let mut tree = Tree {
            dirs: Chunked::default(),
            live: Vec::new(),
            files: Chunked::default(),
            file_names: Names::packed(),
            dir_names: Names::default(),
            big: BigMap::new(),
            staging: HashMap::new(),
            closing: HashMap::new(),
            pending: HashMap::new(),
            links: imbl::HashMap::new(),
            more_names: imbl::HashMap::new(),
            devices: Vec::new(),
            device_map: HashMap::new(),
            errors: imbl::OrdMap::new(),
            close_order: Chunked::default(),
            shared: imbl::HashMap::new(),
            named_in: imbl::HashMap::new(),
            held: imbl::HashMap::new(),
            most_names: 0,
            vanished: 0,
            own: Chunked::default(),
            live_files: 0,
            met: Met::default(),
        };
        tree.make_dir(DirId::ROOT, NONE, name, root);
        tree
    }

    /// The same tree, for a worker to read whole while this one goes on
    /// changing: it shares this tree's chunks of records, blocks of names
    /// and maps, each copied only when one of the two writes to it.
    pub fn share(&mut self) -> Tree {
        Tree {
            dirs: self.dirs.share(),
            live: self.live.clone(),
            files: self.files.share(),
            file_names: self.file_names.share(),
            dir_names: self.dir_names.share(),
            big: self.big.clone(),
            staging: self.staging.clone(),
            closing: self.closing.clone(),
            pending: self.pending.clone(),
            links: self.links.clone(),
            more_names: self.more_names.clone(),
            devices: self.devices.clone(),
            device_map: self.device_map.clone(),
            errors: self.errors.clone(),
            close_order: self.close_order.share(),
            shared: self.shared.clone(),
            named_in: self.named_in.clone(),
            held: self.held.clone(),
            most_names: self.most_names,
            vanished: self.vanished,
            own: self.own.share(),
            live_files: self.live_files,
            met: self.met.clone(),
        }
    }

    /// Compresses its files' full blocks of names on a thread of its own
    /// from now on (PLAN_responsive-interface.md, 3.10).
    ///
    /// # Errors
    ///
    /// If the thread can't start: then they are compressed here, as before.
    pub fn pack_names_aside(&mut self) -> std::io::Result<()> {
        self.file_names.pack_aside()
    }

    pub(crate) fn set_live(&mut self, dir: DirId, alive: bool) {
        let i = dir.index();
        let word = i / 64;
        if alive {
            if self.live.len() <= word {
                self.live.resize(word + 1, 0);
            }
            self.live[word] |= 1u64 << (i % 64);
        } else if let Some(w) = self.live.get_mut(word) {
            *w &= !(1u64 << (i % 64));
        }
    }

    /// True when `dir` is currently attached to the tree (not detached, folded
    /// away, or out of range).
    pub fn is_live(&self, dir: DirId) -> bool {
        let i = dir.index();
        i < self.dirs.len() && self.live.get(i / 64).is_some_and(|w| w & (1u64 << (i % 64)) != 0)
    }

    fn make_dir(&mut self, id: DirId, parent: u32, name: &[u8], e: &RawEntry) {
        self.dirs.grow_to(id.index() + 1, DirRec::EMPTY);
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
        self.set_live(id, true);
        self.pending.insert(id, 1);
        self.keep_own(id, (e.allocated, e.apparent));
    }

    /// Keeps `dir`'s own sizes.
    fn keep_own(&mut self, dir: DirId, (allocated, apparent): (u64, u64)) {
        let small = |v: u64| u32::try_from(v).unwrap_or(OWN_UNKNOWN);
        self.own.grow_to(dir.index() + 1, (0, 0));
        self.own[dir.index()] = (small(allocated), small(apparent));
    }

    /// The interned index of a device, or `None` if 65,536 distinct devices
    /// have already been recorded.
    pub fn try_device(&mut self, device: u64) -> Option<u16> {
        if let Some(i) = self.known_device(device) {
            return Some(i);
        }
        let idx = u16::try_from(self.devices.len()).ok()?;
        self.devices.push(device);
        if self.devices.len() == 17 {
            self.device_map = self.devices.iter().enumerate().map(|(i, &d)| (d, i as u16)).collect();
        } else if self.devices.len() > 17 {
            self.device_map.insert(device, idx);
        }
        Some(idx)
    }

    /// The interned index of a device already recorded.
    fn known_device(&self, device: u64) -> Option<u16> {
        if self.devices.len() <= 16 {
            self.devices.iter().position(|&d| d == device).map(|i| i as u16)
        } else {
            self.device_map.get(&device).copied()
        }
    }

    /// The interned index of a device.
    fn device(&mut self, device: u64) -> u16 {
        self.try_device(device).expect("fewer than 65,536 devices")
    }

    /// Applies one chunk of `dir`'s listing. `subdirs` holds the ids the
    /// scanner gave its subdirectories, one for each directory entry that
    /// didn't vanish, in the order they appear in `batch`.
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
            if e.vanished() {
                self.vanished += 1;
                continue;
            }
            add.items += 1;
            add.newest = add.newest.max(e.mtime);
            if e.is_dir() {
                let id = *subdirs.next().expect("an id for every subdirectory");
                self.make_dir(id, dir.0, name, e);
                self.dirs[id.index()].next_sibling = self.dirs[d].first_child;
                self.dirs[d].first_child = id.0;
                *self.pending.get_mut(&dir).expect("an open directory is pending") += 1;
                add.allocated = add.allocated.saturating_add(e.allocated);
                add.apparent = add.apparent.saturating_add(e.apparent);
                continue;
            }
            if !(e.has_other_names() && self.another_name(dir, name, e)) {
                add.allocated = add.allocated.saturating_add(e.allocated);
                add.apparent = add.apparent.saturating_add(e.apparent);
            }
            self.stage(dir, name, e);
        }
        assert!(subdirs.next().is_none(), "more ids than subdirectories");
        self.add_up(dir, add);
    }

    /// Notes a name of a file with several. Returns true if the file was
    /// seen before, after adding its size to the ancestors of `dir` that
    /// hold none of its other names.
    fn another_name(&mut self, dir: DirId, name: &[u8], e: &RawEntry) -> bool {
        let key = (self.device(e.device), e.inode);
        let hash = tss_os::fs::fnv1a64(name);
        self.index_name(dir, key);
        let Some(link) = self.links.get(&key) else {
            let link = Link {
                allocated: e.allocated,
                apparent: e.apparent,
                name_hashes: [hash, 0],
                nlink: e.links,
                dirs: [dir.0, NONE],
            };
            self.links.insert(key, link);
            self.most_names = self.most_names.max(1);
            self.weigh_link(key, true);
            self.met.0.push_back((key, e.mtime));
            return false;
        };
        if (link.allocated, link.apparent, link.nlink) != (e.allocated, e.apparent, e.links) {
            self.resize_link(key, e);
        }
        let link = &self.links[&key];
        let (allocated, apparent, nlink) = (link.allocated, link.apparent, link.nlink);
        if let Some(held) = self.held.get_mut(&key) {
            // Every folder at or above `dir` holds a name more: one that held
            // none counts the file's size from now on, and one may start or
            // stop sharing it with folders outside.
            let mut at = Some(dir);
            while let Some(a) = at {
                count::visit(1);
                let had = held.get(&a).copied().unwrap_or(0);
                held.insert(a, had + 1);
                let rec = &mut self.dirs[a.index()];
                if had == 0 {
                    rec.allocated = rec.allocated.saturating_add(allocated);
                    rec.apparent = rec.apparent.saturating_add(apparent);
                }
                at = rec.parent();
                let (was, now) = (had > 0 && had < nlink, had + 1 < nlink);
                if was != now {
                    share(&mut self.shared, a, allocated, now);
                }
            }
        } else {
            self.weigh_link(key, false);
            // The lowest directory at or above `dir` that already holds one
            // of the file's names: its size is counted there and above.
            let stop = self.lowest_holding(&key, dir);
            let mut at = Some(dir);
            while at != stop {
                let a = at.expect("stop is an ancestor of dir, or nothing");
                let rec = &mut self.dirs[a.index()];
                rec.allocated = rec.allocated.saturating_add(allocated);
                rec.apparent = rec.apparent.saturating_add(apparent);
                at = rec.parent();
            }
        }
        let link = self.links.get_mut(&key).expect("just found");
        if link.dirs[1] == NONE {
            link.dirs[1] = dir.0;
            link.name_hashes[1] = hash;
        } else {
            self.more_names.entry(key).or_default().push((dir, hash));
        }
        let names = self.name_count(&key);
        self.most_names = self.most_names.max(names);
        if !self.held.contains_key(&key) {
            if names > MANY {
                self.rehold(key);
            }
            self.weigh_link(key, true);
        }
        true
    }

    /// File `key` is now as `e`, one of its names read again, says: grown,
    /// shrunk, or with more or fewer names. Every folder at or above a name
    /// it has counts it once, so each takes the difference, and when it was
    /// written, whichever name it was written through.
    fn resize_link(&mut self, key: LinkKey, e: &RawEntry) {
        self.weigh_link(key, false);
        let link = &self.links[&key];
        let (allocated, apparent) = (
            i128::from(e.allocated) - i128::from(link.allocated),
            i128::from(e.apparent) - i128::from(link.apparent),
        );
        let mut counting: Vec<DirId> = match self.held.get(&key) {
            Some(held) => held.iter().filter(|&(_, &n)| n > 0).map(|(&d, _)| d).collect(),
            None => self
                .names_of(&key, link)
                .flat_map(|d| std::iter::successors(Some(d), |&a| self.parent(a)))
                .collect(),
        };
        counting.sort_unstable();
        counting.dedup();
        let moved = |size: u64, by: i128| u64::try_from((i128::from(size) + by).max(0)).unwrap_or(u64::MAX);
        for a in counting {
            count::visit(1);
            let rec = &mut self.dirs[a.index()];
            rec.allocated = moved(rec.allocated, allocated);
            rec.apparent = moved(rec.apparent, apparent);
            rec.newest = rec.newest.max(clamp_time(e.mtime));
            rec.version = rec.version.wrapping_add(1);
        }
        let link = self.links.get_mut(&key).expect("a file with several names");
        (link.allocated, link.apparent, link.nlink) = (e.allocated, e.apparent, e.links);
        self.weigh_link(key, true);
    }

    /// How many names of file `key` have been seen.
    fn name_count(&self, key: &LinkKey) -> usize {
        self.links.get(key).map_or(0, |link| {
            1 + usize::from(link.dirs[1] != NONE) + self.more_names.get(key).map_or(0, Vec::len)
        })
    }

    /// The lowest of `from` and the folders above it that holds a name of
    /// file `key`, as its names are now; none if no folder does.
    fn lowest_holding(&self, key: &LinkKey, from: DirId) -> Option<DirId> {
        let mut up = std::iter::successors(Some(from), |&a| self.parent(a));
        if let Some(held) = self.held.get(key) {
            return up.find(|a| {
                count::visit(1);
                held.contains_key(a)
            });
        }
        let link = self.links.get(key)?;
        up.find(|&a| {
            self.names_of(key, link).any(|p| {
                count::visit(1);
                self.is_within(p, a)
            })
        })
    }

    /// Counts file `key`'s names afresh in every folder at or above one, if
    /// it has more than [`MANY`]; with fewer, or none, drops the counts.
    fn rehold(&mut self, key: LinkKey) {
        let Some(link) = self.links.get(&key).filter(|_| self.name_count(&key) > MANY) else {
            self.held.remove(&key);
            return;
        };
        let mut held: HashMap<DirId, u32> = HashMap::new();
        for d in self.names_of(&key, link) {
            let mut at = Some(d);
            while let Some(a) = at {
                count::visit(1);
                *held.entry(a).or_default() += 1;
                at = self.dirs[a.index()].parent();
            }
        }
        self.held.insert(key, held.into_iter().collect());
    }

    /// Makes `names` file `key`'s names, the first of them at least, and
    /// counts them afresh.
    fn rename_link(&mut self, key: LinkKey, names: &[LinkEntry]) {
        let link = self.links.get_mut(&key).expect("a file with several names");
        link.dirs = [names[0].0.0, names.get(1).map_or(NONE, |e| e.0.0)];
        link.name_hashes = [names[0].1, names.get(1).map_or(0, |e| e.1)];
        if names.len() > 2 {
            self.more_names.insert(key, names[2..].to_vec());
        } else {
            self.more_names.remove(&key);
        }
        self.rehold(key);
    }

    /// Forgets file `key`, no name of it left.
    fn forget_link(&mut self, key: LinkKey) {
        self.links.remove(&key);
        self.more_names.remove(&key);
        self.held.remove(&key);
    }

    /// Adds file `key`'s size to, or takes it from (`add` false), every
    /// folder holding some of its names but not all: what deleting such a
    /// folder wouldn't free (plan, section 5.5). Taken off before its names
    /// change and put back after, it keeps [`Tree::shared`] up to date with
    /// work in proportion to the file's names.
    pub(crate) fn weigh_link(&mut self, key: LinkKey, add: bool) {
        let Some(link) = self.links.get(&key) else {
            return;
        };
        let (nlink, allocated) = (link.nlink, link.allocated);
        let sharing: Vec<DirId> = match self.held.get(&key) {
            Some(held) => held
                .iter()
                .filter(|&(_, &count)| {
                    count::visit(1);
                    count < nlink
                })
                .map(|(&dir, _)| dir)
                .collect(),
            None => {
                // Every folder holding a name, once for each name it holds:
                // most files have two names, so sorting a few ids beats
                // hashing them.
                let mut above: Vec<DirId> = Vec::new();
                for d in self.names_of(&key, link) {
                    let mut at = Some(d);
                    while let Some(a) = at {
                        count::visit(1);
                        above.push(a);
                        at = self.dirs[a.index()].parent();
                    }
                }
                above.sort_unstable();
                above
                    .chunk_by(|a, b| a == b)
                    .filter(|run| (run.len() as u32) < nlink)
                    .map(|run| run[0])
                    .collect()
            }
        };
        for dir in sharing {
            share(&mut self.shared, dir, allocated, add);
        }
    }

    /// Notes that file `key` has a name in `dir`. A file with two names in
    /// one folder is noted twice: [`Tree::named_in_any`] reads each once,
    /// where looking first made a folder of many such files quadratic.
    pub(crate) fn index_name(&mut self, dir: DirId, key: LinkKey) {
        self.named_in.entry(dir).or_default().push(key);
    }

    /// The files with several names that have a name in one of `dirs`.
    pub(crate) fn named_in_any(&self, dirs: &[DirId]) -> Vec<LinkKey> {
        let mut keys: Vec<LinkKey> = dirs
            .iter()
            .filter_map(|d| self.named_in.get(d))
            .flatten()
            .copied()
            .collect();
        keys.sort_unstable();
        keys.dedup();
        count::visit(keys.len());
        keys
    }

    /// The `(dir, name_hash)` entries seen so far of the file `link`, keyed
    /// by `key`.
    pub(crate) fn link_entries<'a>(&'a self, key: &LinkKey, link: &'a Link) -> impl Iterator<Item = (DirId, u64)> + 'a {
        let more = self.more_names.get(key).map_or(&[][..], Vec::as_slice);
        link.dirs
            .iter()
            .zip(&link.name_hashes)
            .filter(|&(&d, _)| d != NONE)
            .map(|(&d, &h)| (DirId(d), h))
            .chain(more.iter().copied())
    }

    /// The directories of the names seen so far of the file `link`, keyed
    /// by `key`.
    fn names_of<'a>(&'a self, key: &LinkKey, link: &'a Link) -> impl Iterator<Item = DirId> + 'a {
        self.link_entries(key, link).map(|(d, _)| d)
    }

    fn stage(&mut self, dir: DirId, name: &[u8], e: &RawEntry) {
        // Copied first if a clone of the tree shares it.
        Arc::make_mut(self.staging.entry(dir).or_default()).push(name, e);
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

    /// Takes `dir`, a folder whose scan has finished, and everything below
    /// it out of the tree, for a rescan to put back (plan, section 8.7):
    /// its sizes come off every folder above it, and its errors with it. A
    /// file it holds a name of that has a name outside stays counted
    /// wherever one is.
    ///
    /// # Panics
    ///
    /// If `dir` is the root, or is still being scanned.
    pub fn detach(&mut self, dir: DirId) {
        let parent = self.parent(dir).expect("the root stays");
        assert!(
            !self.flags(dir).contains(DirFlags::SCANNING),
            "{dir:?} is still being scanned"
        );
        let descendants = self.top_down(dir);
        let t = self.totals(dir);
        let gone = Totals {
            allocated: t.allocated,
            apparent: t.apparent,
            items: t.items + 1,
            newest: 0,
        };
        self.take_up(parent, gone);
        // Out of its parent's list of folders.
        let next = self.dirs[dir.index()].next_sibling;
        if self.dirs[parent.index()].first_child == dir.0 {
            self.dirs[parent.index()].first_child = next;
        } else {
            let mut at = DirId(self.dirs[parent.index()].first_child);
            while self.dirs[at.index()].next_sibling != dir.0 {
                at = DirId(self.dirs[at.index()].next_sibling);
            }
            self.dirs[at.index()].next_sibling = next;
        }
        self.forget_names(dir, parent, &descendants);
        let errors: Vec<DirId> = self
            .errors
            .keys()
            .copied()
            .filter(|&e| self.is_within(e, dir))
            .collect();
        for e in errors {
            self.errors.remove(&e);
        }
        for d in descendants {
            self.live_files -= u64::from(self.dirs[d.index()].files_len);
            self.set_live(d, false);
        }
        let rec = &mut self.dirs[dir.index()];
        rec.parent = NONE;
        rec.next_sibling = NONE;
        // Whether anything is still unreadable below each folder above.
        let mut at = Some(parent);
        while let Some(a) = at {
            let below = self
                .children(a)
                .any(|c| self.flags(c).contains(DirFlags::UNREADABLE) || self.flags(c).contains(DirFlags::ERROR_BELOW));
            let rec = &mut self.dirs[a.index()];
            if below {
                rec.flags.insert(DirFlags::ERROR_BELOW);
            } else {
                rec.flags.remove(DirFlags::ERROR_BELOW);
            }
            at = rec.parent();
        }
    }

    /// Forgets the names of files with several names that `dir` holds. A
    /// file still named outside it is counted again from the lowest folder
    /// above `parent` that holds such a name: taking `dir`'s totals off took
    /// it from there too.
    fn forget_names(&mut self, dir: DirId, parent: DirId, descendants: &[DirId]) {
        for key in self.named_in_any(descendants) {
            self.weigh_link(key, false);
            let link = &self.links[&key];
            let (inside, outside): (Vec<LinkEntry>, Vec<LinkEntry>) = self
                .link_entries(&key, link)
                .partition(|&(d, _)| self.is_within(d, dir));
            if inside.is_empty() {
                self.weigh_link(key, true);
                continue;
            }
            if outside.is_empty() {
                self.forget_link(key);
                continue;
            }
            let (allocated, apparent) = (link.allocated, link.apparent);
            self.rename_link(key, &outside);
            let mut at = self.lowest_holding(&key, parent);
            while let Some(a) = at {
                let rec = &mut self.dirs[a.index()];
                rec.allocated = rec.allocated.saturating_add(allocated);
                rec.apparent = rec.apparent.saturating_add(apparent);
                at = rec.parent();
            }
            self.weigh_link(key, true);
        }
        for d in descendants {
            self.named_in.remove(d);
        }
    }

    /// Removes only the hard-link entries directly inside `dir` (keeping any in
    /// its subdirectories or outside `dir`), subtracting each link's size from
    /// `dir` and its ancestors up to the lowest ancestor still holding a name.
    fn forget_direct_links(&mut self, dir: DirId, unchanged: &HashSet<LinkKey>) {
        for key in self.named_in_any(&[dir]) {
            if unchanged.contains(&key) {
                continue;
            }
            self.weigh_link(key, false);
            let link = &self.links[&key];
            let (here, kept): (Vec<LinkEntry>, Vec<LinkEntry>) =
                self.link_entries(&key, link).partition(|&(d, _)| d == dir);
            if here.is_empty() {
                self.weigh_link(key, true);
                continue;
            }
            let (allocated, apparent) = (link.allocated, link.apparent);
            if kept.is_empty() {
                self.forget_link(key);
            } else {
                self.rename_link(key, &kept);
            }
            let stop = self.lowest_holding(&key, dir);
            let mut at = Some(dir);
            while at != stop {
                let a = at.expect("stop is an ancestor of dir, or nothing");
                let rec = &mut self.dirs[a.index()];
                rec.allocated = rec.allocated.saturating_sub(allocated);
                rec.apparent = rec.apparent.saturating_sub(apparent);
                at = rec.parent();
            }
            if !kept.is_empty() {
                self.weigh_link(key, true);
            }
        }
        // The names here of files unchanged stay indexed, as they stay.
        match self.named_in.get_mut(&dir) {
            Some(keys) if !unchanged.is_empty() => keys.retain(|k| unchanged.contains(k)),
            _ => {
                self.named_in.remove(&dir);
            }
        }
    }

    /// The files of several names that `batch`, folder `dir`'s listing read
    /// again, holds as the tree does: each with the same names here, the
    /// same sizes, and as many names in all. What they count here and above
    /// stands as it is, so reading the folder again neither takes them out
    /// nor puts them back: its cost follows what changed, not what it holds.
    /// On `/` (9 Dec), one folder of hundreds of thousands of them, read
    /// again every few seconds, held the interface up a second each time.
    fn unchanged_links(&self, dir: DirId, marks: &HashMap<(u64, u64), Marks>) -> HashSet<LinkKey> {
        let Some(keys) = self.named_in.get(&dir) else {
            return HashSet::new();
        };
        let mut unchanged = HashSet::new();
        for &key in keys {
            let listed = marks.get(&(self.devices[usize::from(key.0)], key.1));
            let (Some(link), Some(&(count, sum, xor, allocated, apparent, nlink))) = (self.links.get(&key), listed)
            else {
                continue;
            };
            if (link.allocated, link.apparent, link.nlink) != (allocated, apparent, nlink) {
                continue;
            }
            let here = self
                .link_entries(&key, link)
                .filter(|&(d, _)| d == dir)
                .fold((0, 0u64, 0u64), |(n, s, x), (_, h)| (n + 1, s.wrapping_add(h), x ^ h));
            if here == (count, sum, xor) {
                unchanged.insert(key);
            }
        }
        unchanged
    }

    /// Marks `parent` and its ancestors as having one more unfinished piece so
    /// a pending graft cannot be folded, detached, or relisted before its root
    /// opens.
    pub fn reserve_pending(&mut self, parent: DirId) {
        let mut at = parent;
        loop {
            if let Some(left) = self.pending.get_mut(&at) {
                *left += 1;
                break;
            }
            self.pending.insert(at, 1);
            self.dirs[at.index()].flags.insert(DirFlags::SCANNING);
            match self.parent(at) {
                Some(p) => at = p,
                None => break,
            }
        }
    }

    /// Releases one reservation acquired by [`Tree::reserve_pending`].
    pub fn release_pending(&mut self, parent: DirId) {
        self.settle(parent);
    }

    /// Attaches `dir` to `parent` using a reservation previously acquired with
    /// [`Tree::reserve_pending`].
    pub fn attach_reserved(&mut self, parent: DirId, dir: DirId, name: &[u8], root: &RawEntry) {
        self.make_dir(dir, parent.0, name, root);
        self.dirs[dir.index()].next_sibling = self.dirs[parent.index()].first_child;
        self.dirs[parent.index()].first_child = dir.0;
        let own = Totals {
            allocated: root.allocated,
            apparent: root.apparent,
            items: 1,
            newest: root.mtime,
        };
        self.add_up(parent, own);
    }

    /// Puts `dir`, a rescan's root named `name` with attributes `root`,
    /// into `parent`, to be scanned like any folder: `parent` and the
    /// folders above it are being scanned again until it finishes.
    pub fn attach(&mut self, parent: DirId, dir: DirId, name: &[u8], root: &RawEntry) {
        self.reserve_pending(parent);
        self.attach_reserved(parent, dir, name, root);
    }

    /// Whether folder `dir` is being listed, or its files, read again, are
    /// being sorted on another thread ([`Tree::relist_aside`]): their places
    /// in it change as that ends.
    pub fn being_listed(&self, dir: DirId) -> bool {
        self.staging.contains_key(&dir) || self.closing.contains_key(&dir)
    }

    /// Takes the files at `places` out of `dir`, a listed folder, their
    /// sizes off every folder above (plan, section 8.6). The folder's other
    /// files move to the end of the arena, in the same order, and its old
    /// range is left as a hole for compaction. Returns false, changing
    /// nothing, if any of them has other names: which folders still count
    /// it then takes a scan to tell.
    ///
    /// # Panics
    ///
    /// If `dir` is still being listed, or has no file at one of `places`.
    pub fn remove_files(&mut self, dir: DirId, places: &[u32]) -> bool {
        assert!(!self.staging.contains_key(&dir), "{dir:?} is still being listed");
        let mut places = places.to_vec();
        places.sort_unstable();
        places.dedup();
        let files: Vec<File<'_>> = places.iter().map(|&p| self.file(dir, p)).collect();
        if files.iter().any(|f| f.flags.contains(FileFlags::HARD_LINKED)) {
            return false;
        }
        let gone = files.iter().fold(Totals::default(), |t, f| Totals {
            allocated: t.allocated.saturating_add(f.allocated),
            apparent: t.apparent.saturating_add(f.apparent),
            items: t.items + 1,
            newest: 0,
        });
        let r = self.dirs[dir.index()];
        let start = u32::try_from(self.files.len()).expect("fewer than 2^32 files");
        let mut kept = 0;
        for place in (0..r.files_len).filter(|p| places.binary_search(p).is_err()) {
            let from = r.files_start + place;
            let rec = self.files[from as usize];
            if let Some(big) = self.big.get(&from).copied() {
                self.big.insert(start + kept, big);
            }
            let name = self.file_names.get(from).to_vec();
            self.file_names.push(&name);
            self.files.push(rec);
            kept += 1;
        }
        let rec = &mut self.dirs[dir.index()];
        self.live_files = self.live_files - u64::from(rec.files_len) + u64::from(kept);
        rec.files_start = start;
        rec.files_len = kept;
        if kept > 0 {
            self.close_order.push((start, dir));
        }
        self.take_up(dir, gone);
        true
    }

    /// Puts in `batch`, folder `dir`'s whole listing read again, and `own`,
    /// its own attributes, in place of what it held (plan, section 10.4):
    /// its files replaced (including hard-linked files), and its totals
    /// and those above moved by the difference. Folders the listing still
    /// holds with the same inode stay as they are; those it doesn't, and those
    /// it holds that the tree doesn't (or whose inode changed), are returned,
    /// to take out and to scan. The folder keeps its id, so whatever shows it
    /// stays where it is.
    ///
    /// None, changing nothing, if the folder isn't live, is still being
    /// scanned, is folded/excluded/unreadable/other-fs/firmlink, or isn't listed.
    pub fn relist(&mut self, dir: DirId, own: &RawEntry, batch: &EntryBatch) -> Option<Relisted> {
        self.relist_aside(dir, own, Staged::of(batch), usize::MAX)
            .map(|(relisted, _)| relisted)
    }

    /// As [`Tree::relist`], but with `at_least` files or more, the folder's
    /// files are handed back to be sorted on another thread, as a big
    /// folder's are when its listing ends ([`Tree::begin_close`]), and put
    /// in with [`Tree::end_close`]; meanwhile they read as being listed.
    /// The listing comes `staged`, made ready away from the tree: here only
    /// its folders and its files of several names are looked at one by one.
    pub fn relist_aside(
        &mut self,
        dir: DirId,
        own: &RawEntry,
        staged: Staged,
        at_least: usize,
    ) -> Option<(Relisted, Option<Sorting>)> {
        if !self.is_live(dir) {
            return None;
        }
        let r = self.dirs[dir.index()];
        let blocked = DirFlags::SCANNING.bits()
            | DirFlags::FOLDED.bits()
            | DirFlags::OTHER_FS.bits()
            | DirFlags::EXCLUDED.bits()
            | DirFlags::FIRMLINK.bits()
            | DirFlags::UNREADABLE.bits();
        if r.flags.bits() & blocked != 0
            || !r.flags.contains(DirFlags::LISTED)
            || self.staging.contains_key(&dir)
            || self.closing.contains_key(&dir)
        {
            return None;
        }
        // Before anything is staged or modified, record `dir`'s own metadata
        // sizes and the totals of its previous direct files.
        let then = self.own_of(dir);
        let gone_files = self.stats_at(dir, 0..r.files_len).fold(Totals::default(), |t, f| {
            if f.flags.contains(FileFlags::HARD_LINKED) {
                Totals {
                    items: t.items + 1,
                    ..t
                }
            } else {
                Totals {
                    allocated: t.allocated.saturating_add(f.allocated),
                    apparent: t.apparent.saturating_add(f.apparent),
                    items: t.items + 1,
                    newest: 0,
                }
            }
        });
        let mut kept: HashMap<Vec<u8>, DirId> = self.children(dir).map(|c| (self.name(c).to_vec(), c)).collect();
        let Staged {
            staging,
            dirs,
            linked,
            marks,
            plain,
            ..
        } = staged;
        let unchanged = self.unchanged_links(dir, &marks);
        self.take_up(dir, gone_files);
        self.forget_direct_links(dir, &unchanged);
        self.live_files -= u64::from(self.dirs[dir.index()].files_len);
        self.dirs[dir.index()].files_len = 0;

        let mut out = Relisted::default();
        for (name, e) in dirs {
            match kept.remove(&name) {
                Some(child) if self.dirs[child.index()].inode == e.inode => {}
                Some(child) => {
                    out.gone.push(child);
                    out.new.push((name, e));
                }
                None => out.new.push((name, e)),
            }
        }
        // Its files of one name each are counted as staged; one of several
        // names, unchanged, was never taken out.
        let mut add = plain;
        for (name, e) in &linked {
            let counted = self
                .known_device(e.device)
                .is_some_and(|d| unchanged.contains(&(d, e.inode)))
                || self.another_name(dir, name, e);
            if !counted {
                add.allocated = add.allocated.saturating_add(e.allocated);
                add.apparent = add.apparent.saturating_add(e.apparent);
            }
        }
        if staging.recs.len() > 0 {
            self.staging.insert(dir, Arc::new(staging));
        }
        out.gone.extend(kept.into_values());
        let mut sorting = None;
        if let Some(staging) = self.staging.get(&dir).filter(|s| s.recs.len() >= at_least.max(1)) {
            sorting = Some(Sorting {
                dir,
                staging: Arc::clone(staging),
            });
            self.closing.insert(dir, None);
        } else if let Some(staging) = self.staging.remove(&dir) {
            // A clone may share them: it keeps its own.
            let staging = Arc::unwrap_or_clone(staging);
            let start = u32::try_from(self.files.len()).expect("fewer than 2^32 files");
            let len = self.add_files(staging);
            self.placed(dir, start, len);
        }
        self.add_up(dir, add);
        // Its own sizes move as entries come and go.
        self.resize(dir, then, (own.allocated, own.apparent), own.mtime);
        Some((out, sorting))
    }

    /// `dir`'s own sizes went from `then` to `now`, as a folder's do when
    /// entries leave it, and it was modified at `modified`, in seconds since
    /// 1970: the difference goes to it and every folder above, and so does
    /// the time, newer than anything left in it.
    pub fn resize(&mut self, dir: DirId, then: (u64, u64), now: (u64, u64), modified: i64) {
        self.keep_own(dir, now);
        let modified = clamp_time(modified);
        let mut at = Some(dir);
        while let Some(a) = at {
            let rec = &mut self.dirs[a.index()];
            rec.allocated = rec.allocated.saturating_sub(then.0).saturating_add(now.0);
            rec.apparent = rec.apparent.saturating_sub(then.1).saturating_add(now.1);
            rec.newest = rec.newest.max(modified);
            rec.version = rec.version.wrapping_add(1);
            at = rec.parent();
        }
    }

    /// Takes `gone` off `dir` and every directory above it.
    fn take_up(&mut self, dir: DirId, gone: Totals) {
        let mut at = Some(dir);
        while let Some(a) = at {
            let rec = &mut self.dirs[a.index()];
            rec.allocated = rec.allocated.saturating_sub(gone.allocated);
            rec.apparent = rec.apparent.saturating_sub(gone.apparent);
            rec.items = rec.items.saturating_sub(gone.items);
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
        assert!(
            !self.dirs[d].flags.contains(DirFlags::LISTED) && !self.closing.contains_key(&dir),
            "{dir:?} closed twice"
        );
        if let Some(staging) = self.staging.remove(&dir) {
            // A clone may share them: it keeps its own.
            let staging = Arc::unwrap_or_clone(staging);
            let start = u32::try_from(self.files.len()).expect("fewer than 2^32 files");
            let len = self.add_files(staging);
            self.placed(dir, start, len);
        }
        self.listed(dir, status);
    }

    /// Ends `dir`'s listing as [`Tree::close_dir`] does, except that a
    /// folder of at least `at_least` files has them sorted elsewhere: what
    /// to sort is returned, for [`Sorting::sort`] on another thread and then
    /// [`Tree::end_close`]. Meanwhile the folder reads as one being listed.
    /// A folder of ten million files takes seconds to sort, which the
    /// interface mustn't wait for (plan, section 6.1).
    ///
    /// # Panics
    ///
    /// As [`Tree::close_dir`].
    pub fn begin_close(&mut self, dir: DirId, status: DirStatus, at_least: usize) -> Option<Sorting> {
        let Some(staging) = self.staging.get(&dir).filter(|s| s.recs.len() >= at_least.max(1)) else {
            self.close_dir(dir, status);
            return None;
        };
        let staging = Arc::clone(staging);
        assert!(
            !self.dirs[dir.index()].flags.contains(DirFlags::LISTED)
                && self.closing.insert(dir, Some(status)).is_none(),
            "{dir:?} closed twice"
        );
        Some(Sorting { dir, staging })
    }

    /// Puts files sorted by [`Sorting::sort`] into the arena and ends their
    /// folder's listing. The arena first runs on to a chunk's end, so the
    /// sorted records and names move in whole chunks, costing nothing per
    /// file; the gap is a hole, as [`Tree::remove_files`] leaves. Those of a
    /// folder taken out of the tree meanwhile go with it.
    ///
    /// # Panics
    ///
    /// If the folder isn't being closed by [`Tree::begin_close`].
    pub fn end_close(&mut self, sorted: Sorted) {
        let dir = sorted.dir;
        let status = self
            .closing
            .remove(&dir)
            .unwrap_or_else(|| panic!("{dir:?} isn't being closed"));
        self.staging.remove(&dir);
        if !self.is_live(dir) {
            return;
        }
        let gap = (ARENA_CHUNK - self.files.len() % ARENA_CHUNK) % ARENA_CHUNK;
        let hole = FileRec::new(FileKind::Other, FileFlags::default(), 0, 0, 0);
        for _ in 0..gap {
            self.files.push(hole);
            self.file_names.push(b"");
        }
        let start = u32::try_from(self.files.len()).expect("fewer than 2^32 files");
        let len = u32::try_from(sorted.recs.len()).expect("fewer than 2^32 files in one directory");
        self.files.append_chunks(sorted.recs);
        self.file_names.append(sorted.names);
        self.big
            .extend(sorted.big.into_iter().map(|(place, b)| (start + place, b)));
        self.placed(dir, start, len);
        // A folder read again was listed already.
        if let Some(status) = status {
            self.listed(dir, status);
        }
    }

    /// `dir`'s files are the `len` from `start` in the arena.
    fn placed(&mut self, dir: DirId, start: u32, len: u32) {
        let rec = &mut self.dirs[dir.index()];
        self.live_files = self.live_files - u64::from(rec.files_len) + u64::from(len);
        rec.files_start = start;
        rec.files_len = len;
        self.close_order.push((start, dir));
    }

    /// `dir`'s listing has ended, as `status` says.
    fn listed(&mut self, dir: DirId, status: DirStatus) {
        let rec = &mut self.dirs[dir.index()];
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
            DirStatus::Firmlink => rec.flags.insert(DirFlags::FIRMLINK),
        }
        self.settle(dir);
    }

    /// Appends a closed directory's staged files to the arena, largest
    /// first, and returns how many there were. Names vary in length, so they
    /// are copied in the new order; the records are sorted where they are
    /// and then moved a chunk at a time. A wide directory's records are
    /// then never held twice, and its staged names are freed before the
    /// records move.
    fn add_files(&mut self, staging: Staging) -> u32 {
        let count = u32::try_from(staging.recs.len()).expect("fewer than 2^32 files in one directory");
        let mut order = staging.sorted();
        let start = self.files.len();
        for (place, &i) in order.iter().enumerate() {
            if let Some(big) = staging.big.get(&i) {
                self.big.insert((start + place) as u32, *big);
            }
            self.file_names.push(staging.name(i as usize));
        }
        let Staging {
            names,
            places,
            mut recs,
            big,
            top,
            ..
        } = staging;
        drop((names, places, big, top));
        recs.permute(&mut order);
        self.files.append(recs);
        count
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

    /// How much of each directory is shared with names outside it, for
    /// files with several names (plan, section 5.5), and where each such
    /// file's names are, worked out afresh from the files: for a tree read
    /// back from a file. A tree kept as it changes keeps both up to date
    /// itself; working them out again gives the same.
    pub fn finish(&mut self) {
        self.named_in.clear();
        let keys: Vec<(LinkKey, Vec<DirId>)> = self
            .links
            .iter()
            .map(|(key, link)| (*key, self.names_of(key, link).collect()))
            .collect();
        self.held.clear();
        self.most_names = 0;
        for (key, dirs) in keys {
            self.most_names = self.most_names.max(dirs.len());
            for d in dirs {
                self.index_name(d, key);
            }
            self.rehold(key);
        }
        self.shared.clear();
        for (key, link) in &self.links {
            let mut held: HashMap<DirId, u32> = HashMap::new();
            for d in self.names_of(key, link) {
                let mut at = Some(d);
                while let Some(a) = at {
                    count::visit(1);
                    *held.entry(a).or_default() += 1;
                    at = self.dirs[a.index()].parent();
                }
            }
            for (dir, count) in held {
                if count < link.nlink {
                    let entry = self.shared.entry(dir).or_default();
                    *entry = entry.saturating_add(link.allocated);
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
            if a.index() >= self.dirs.len() {
                return false;
            }
            at = self.dirs[a.index()].parent();
        }
        false
    }

    /// Every folder at and below `top`, breadth first, each after its parent.
    pub fn top_down(&self, top: DirId) -> Vec<DirId> {
        if !self.is_live(top) {
            return Vec::new();
        }
        let mut order = vec![top];
        let mut i = 0;
        while i < order.len() {
            let d = order[i];
            order.extend(self.children(d));
            i += 1;
        }
        order
    }

    /// Total records currently held in the file arena (live + holes).
    pub fn file_arena_len(&self) -> usize {
        self.files.len()
    }

    pub fn root(&self) -> DirId {
        DirId::ROOT
    }

    /// Each folder's own sizes, allocated and apparent, by id: its totals
    /// less its folders', its files' and, once in every folder at or above
    /// one of its names, each hard-linked file's. The tree doesn't keep
    /// them apart; an export wants them (ncdu's `dsize` and `asize`).
    pub fn own_sizes(&self) -> Vec<(u64, u64)> {
        self.own()
            .into_iter()
            .map(|(a, b)| (u64::try_from(a).unwrap_or(0), u64::try_from(b).unwrap_or(0)))
            .collect()
    }

    /// As [`Tree::own_sizes`], unclamped: a tree read back is refused if
    /// any is less than zero.
    pub(crate) fn own(&self) -> Vec<(i128, i128)> {
        let n = self.dirs.len();
        let mut own: Vec<(i128, i128)> = (0..n)
            .map(|i| (i128::from(self.dirs[i].allocated), i128::from(self.dirs[i].apparent)))
            .collect();
        // What each hard-linked file adds to a folder beyond its children's
        // totals: its size once in every folder at or above one of its
        // names, which its children holding names have counted already.
        let mut seen = vec![u32::MAX; n];
        for (i, (key, link)) in self.links.iter().enumerate() {
            let mark = i as u32;
            for d in self.names_of(key, link) {
                let mut at = Some(d);
                while let Some(a) = at {
                    if seen[a.index()] == mark {
                        break;
                    }
                    seen[a.index()] = mark;
                    own[a.index()].0 -= i128::from(link.allocated);
                    own[a.index()].1 -= i128::from(link.apparent);
                    if let Some(p) = self.parent(a) {
                        own[p.index()].0 += i128::from(link.allocated);
                        own[p.index()].1 += i128::from(link.apparent);
                    }
                    at = self.parent(a);
                }
            }
        }
        for (i, o) in own.iter_mut().enumerate() {
            let d = DirId(i as u32);
            for c in self.children(d) {
                o.0 -= i128::from(self.dirs[c.index()].allocated);
                o.1 -= i128::from(self.dirs[c.index()].apparent);
            }
            for f in self.stats_at(d, 0..self.dirs[i].files_len) {
                if !f.flags.contains(FileFlags::HARD_LINKED) {
                    o.0 -= i128::from(f.allocated);
                    o.1 -= i128::from(f.apparent);
                }
            }
        }
        own
    }

    /// Folder `dir`'s own sizes, as [`Tree::own_sizes`] gives every
    /// folder's, for one: as kept, or worked out where they were too big
    /// to keep.
    pub fn own_of(&self, dir: DirId) -> (u64, u64) {
        match self.own.get(dir.index()) {
            Some((a, b)) if a < OWN_UNKNOWN && b < OWN_UNKNOWN => (u64::from(a), u64::from(b)),
            _ => self.own_counted(dir),
        }
    }

    /// Folder `dir`'s own sizes worked out from the tree: its hard links'
    /// share found by walking up from the names of every one in the tree.
    pub fn own_counted(&self, dir: DirId) -> (u64, u64) {
        let r = &self.dirs[dir.index()];
        let (mut allocated, mut apparent) = (i128::from(r.allocated), i128::from(r.apparent));
        for c in self.children(dir) {
            allocated -= i128::from(self.dirs[c.index()].allocated);
            apparent -= i128::from(self.dirs[c.index()].apparent);
        }
        // Its files, in the arena or still being listed.
        for f in self.stats_at(dir, 0..self.file_count(dir) as u32) {
            if !f.flags.contains(FileFlags::HARD_LINKED) {
                allocated -= i128::from(f.allocated);
                apparent -= i128::from(f.apparent);
            }
        }
        // A hard-linked file counts once here if a name is at or below,
        // where each child holding a name has counted it too.
        for (key, link) in &self.links {
            let mut here = false;
            let mut children = Vec::new();
            for name in self.names_of(key, link) {
                let mut below = None;
                let mut at = Some(name);
                while let Some(a) = at {
                    if a == dir {
                        here = true;
                        children.extend(below);
                        break;
                    }
                    below = Some(a);
                    at = self.parent(a);
                }
            }
            if here {
                children.sort_unstable();
                children.dedup();
                let extra = 1 - children.len() as i128;
                allocated -= i128::from(link.allocated) * extra;
                apparent -= i128::from(link.apparent) * extra;
            }
        }
        (
            u64::try_from(allocated).unwrap_or(0),
            u64::try_from(apparent).unwrap_or(0),
        )
    }

    /// Every file with several names: its device and inode, its sizes, how
    /// many names it has, and the folders (and name hashes) of those seen.
    pub fn hard_links(&self) -> Vec<HardLink> {
        self.links
            .iter()
            .map(|(key, link)| {
                let (dirs, name_hashes): (Vec<DirId>, Vec<u64>) = self.link_entries(key, link).unzip();
                HardLink {
                    device: self.devices[usize::from(key.0)],
                    inode: key.1,
                    allocated: link.allocated,
                    apparent: link.apparent,
                    nlink: link.nlink,
                    dirs,
                    name_hashes,
                }
            })
            .collect()
    }

    /// The files of several names that folder `dir` holds, each name by its
    /// hash ([`HardLink::name_hashes`]): two names here or elsewhere with the
    /// same value are one file.
    pub fn links_in(&self, dir: DirId) -> HashMap<u64, (u64, u64)> {
        let keys = self.named_in.get(&dir).map_or(&[][..], Vec::as_slice);
        keys.iter()
            .filter_map(|key| Some((key, self.links.get(key)?)))
            .flat_map(|(key, link)| {
                let file = (self.devices[usize::from(key.0)], key.1);
                self.link_entries(key, link)
                    .filter(move |&(d, _)| d == dir)
                    .map(move |(_, name)| (name, file))
            })
            .collect()
    }

    /// Gives back what [`Tree::take_met`] took, for the next to ask.
    pub fn give_back_met(&mut self, met: Met) {
        let since = std::mem::replace(&mut self.met, met);
        self.met.0.append(since.0);
    }

    /// How many files have several names, and the most names any one has
    /// had: for the log.
    pub fn hard_linked(&self) -> (usize, usize) {
        (self.links.len(), self.most_names)
    }

    /// The files of several names met for the first time since last
    /// taken.
    pub fn met(&self) -> &Met {
        &self.met
    }

    /// The files of several names met for the first time since last
    /// asked, as folders were scanned or read.
    pub fn take_met(&mut self) -> Met {
        std::mem::take(&mut self.met)
    }

    /// Of the files in `met` whose names the tree hasn't all seen, the
    /// files it holds with one name that may be another of their names.
    /// A hard link made after the scan (`ln`, `cp -al`, `rsync
    /// --link-dest`) gives a file read with one name a second, in a folder
    /// of its own; the OS says only that folder changed, so the first name
    /// stays a file of one name, counted in full besides. Such a file is
    /// in a folder on the same device, with the same sizes and
    /// modification time, its inode being the same: whether it is, only
    /// the disk says. One walk for all of `met`; none if `stop` says to.
    pub fn maybe_other_names(&self, met: &Met, stop: &dyn Fn() -> bool) -> Option<Vec<MaybeName>> {
        let mut wanted: HashMap<(u16, u64, u64, i64), Vec<u64>> = HashMap::new();
        for &(key, mtime) in &met.0 {
            // Every name of it gone since, or every one seen by now.
            let Some(link) = self.links.get(&key) else {
                continue;
            };
            if self.name_count(&key) >= link.nlink as usize {
                continue;
            }
            wanted
                .entry((key.0, link.allocated, link.apparent, mtime))
                .or_default()
                .push(key.1);
        }
        let mut out = Vec::new();
        if wanted.is_empty() {
            return Some(out);
        }
        let devices: HashSet<u16> = wanted.keys().map(|w| w.0).collect();
        for i in 0..self.dirs.len() {
            if i % 1024 == 0 && stop() {
                return None;
            }
            let dir = DirId(u32::try_from(i).expect("a folder id"));
            let r = self.dirs[i];
            if !self.is_live(dir)
                || !r.flags.contains(DirFlags::LISTED)
                || !devices.contains(&r.device)
                || self.staging.contains_key(&dir)
            {
                continue;
            }
            for (place, s) in (0..r.files_len).zip(self.stats_at(dir, 0..r.files_len)) {
                if s.flags.contains(FileFlags::HARD_LINKED) {
                    continue;
                }
                if let Some(inodes) = wanted.get(&(r.device, s.allocated, s.apparent, s.mtime)) {
                    let name = self.file(dir, place).name.to_vec();
                    out.extend(inodes.iter().map(|&inode| MaybeName {
                        dir,
                        name: name.clone(),
                        inode,
                    }));
                }
            }
        }
        Some(out)
    }

    /// The device folder `dir` is on.
    pub fn dir_device(&self, dir: DirId) -> u64 {
        self.devices[usize::from(self.dirs[dir.index()].device)]
    }

    /// Names the root `name`: the path the tree is opened as.
    pub fn rename_root(&mut self, name: &[u8]) {
        if self.name(DirId::ROOT) != name {
            self.dirs[0].name_at = self.dir_names.push(name);
        }
    }

    pub fn parent(&self, dir: DirId) -> Option<DirId> {
        self.dirs[dir.index()].parent()
    }

    pub fn name(&self, dir: DirId) -> &[u8] {
        self.dir_names.plain(self.dirs[dir.index()].name_at)
    }

    /// `dir`'s path: the root's name, then each directory's down to `dir`.
    pub fn path(&self, dir: DirId) -> Vec<u8> {
        let mut chain: Vec<DirId> = std::iter::successors(Some(dir), |&d| self.parent(d)).collect();
        chain.reverse();
        tss_scan::names::join(chain.into_iter().map(|d| self.name(d)))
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
        self.files_at(dir, 0..self.file_count(dir) as u32).collect()
    }

    /// How many files `dir` holds so far.
    pub fn file_count(&self, dir: DirId) -> usize {
        match self.staging.get(&dir) {
            Some(s) => s.recs.len(),
            None => self.dirs[dir.index()].files_len as usize,
        }
    }

    /// The file at `place` among `dir`'s files, in the order [`Tree::files`]
    /// gives them.
    ///
    /// # Panics
    ///
    /// If `dir` has no file at `place`.
    pub fn file(&self, dir: DirId, place: u32) -> File<'_> {
        self.files_at(dir, place..place + 1)
            .next()
            .unwrap_or_else(|| panic!("{dir:?} has no file {place}"))
    }

    /// `dir`'s files at `places`, in the order [`Tree::files`] gives them:
    /// quicker than [`Tree::file`] for each, since their names are read one
    /// after another.
    ///
    /// # Panics
    ///
    /// If `dir` has no file at one of `places`.
    pub fn files_at(&self, dir: DirId, places: std::ops::Range<u32>) -> impl Iterator<Item = File<'_>> + '_ {
        let held = self.held(dir, &places);
        let names = match held {
            Held::Staged(s) => s.names.from(places.start),
            Held::Listed(start) => self.file_names.from(start + places.start),
        };
        self.stats_at(dir, places).zip(names).map(|(stats, name)| File {
            name,
            kind: stats.kind,
            flags: stats.flags,
            allocated: stats.allocated,
            apparent: stats.apparent,
            mtime: stats.mtime,
        })
    }

    /// Calls `each` with each of `dir`'s files at `places`, its record and
    /// its name, in the order [`Tree::files_at`] gives them: quicker for a
    /// walk over many files, as each name is lent, not shared out.
    ///
    /// # Panics
    ///
    /// If `dir` has no file at one of `places`.
    pub fn for_each_file(&self, dir: DirId, places: std::ops::Range<u32>, mut each: impl FnMut(Stats, &[u8])) {
        let mut names = match self.held(dir, &places) {
            Held::Staged(s) => s.names.from(places.start),
            Held::Listed(start) => self.file_names.from(start + places.start),
        };
        for stats in self.stats_at(dir, places) {
            each(stats, names.next_lent().expect("a name for every file"));
        }
    }

    /// As [`Tree::files_at`], without the names: for walks that never read
    /// one, which then read no block of names (`names.rs`).
    ///
    /// # Panics
    ///
    /// If `dir` has no file at one of `places`.
    pub fn stats_at(&self, dir: DirId, places: std::ops::Range<u32>) -> impl Iterator<Item = Stats> + '_ {
        let held = self.held(dir, &places);
        places.map(move |place| {
            let (rec, (allocated, apparent, mtime)) = match held {
                Held::Staged(s) => (&s.recs[place as usize], s.sizes(place as usize)),
                Held::Listed(start) => {
                    let i = start + place;
                    let rec = &self.files[i as usize];
                    (rec, sizes(rec, &self.big, i))
                }
            };
            Stats {
                kind: rec.kind(),
                flags: rec.flags(),
                allocated,
                apparent,
                mtime,
            }
        })
    }

    /// Where `dir`'s files are held: staged while it is being listed, else
    /// in the arena.
    fn held(&self, dir: DirId, places: &std::ops::Range<u32>) -> Held<'_> {
        match self.staging.get(&dir) {
            Some(s) => Held::Staged(s.as_ref()),
            None => {
                let r = &self.dirs[dir.index()];
                assert!(places.end <= r.files_len, "{dir:?} has no file {}", places.end - 1);
                Held::Listed(r.files_start)
            }
        }
    }

    /// The listed folders holding files, in the order their files are
    /// stored: a walk reading their names in this order reads each block of
    /// names once, where one in any other order may read a block for each.
    pub fn in_storage_order(&self) -> impl Iterator<Item = DirId> + '_ {
        (0..self.close_order.len()).filter_map(|i| {
            let (start, d) = self.close_order[i];
            if !self.is_live(d) {
                return None;
            }
            let r = &self.dirs[d.index()];
            (r.files_len > 0 && r.files_start == start && !self.staging.contains_key(&d)).then_some(d)
        })
    }

    /// The places of `dir`'s `k` largest files by size on disk, largest
    /// first. A listed directory's files are in that order already; one
    /// still being listed keeps its largest at hand (plan, section 5.3).
    pub fn largest_files(&self, dir: DirId, k: usize) -> Vec<u32> {
        match self.staging.get(&dir) {
            Some(s) => s.largest(k),
            None => (0..self.dirs[dir.index()]
                .files_len
                .min(u32::try_from(k).unwrap_or(u32::MAX)))
                .collect(),
        }
    }

    /// Bytes on disk of `dir`'s own files, together. Quick while it is
    /// being listed; once listed, it adds them up.
    pub fn files_allocated(&self, dir: DirId) -> u64 {
        if let Some(s) = self.staging.get(&dir) {
            return s.allocated;
        }
        // The records alone: their names aren't needed.
        let r = &self.dirs[dir.index()];
        (r.files_start..r.files_start + r.files_len)
            .map(|i| sizes(&self.files[i as usize], &self.big, i).0)
            .fold(0, u64::saturating_add)
    }

    /// The directory holding arena file `index`, found in the close order.
    pub fn dir_of_file(&self, index: u32) -> Option<DirId> {
        let at = self
            .close_order
            .partition_point(|&(start, _)| start <= index)
            .checked_sub(1)?;
        let (start, dir) = self.close_order[at];
        if !self.is_live(dir) {
            return None;
        }
        let r = &self.dirs[dir.index()];
        (r.files_start == start && index >= r.files_start && index < r.files_start + r.files_len).then_some(dir)
    }

    /// Bytes the tree holds, spare capacity included (plan, section 5.6).
    pub fn memory(&self) -> usize {
        self.memory_parts().iter().map(|p| p.1).sum()
    }

    /// [`Tree::memory`], part by part: what holds it.
    pub fn memory_parts(&self) -> [(&'static str, usize); 7] {
        [
            ("folder records", self.dirs.memory() + self.own.memory()),
            ("file records", self.files.memory()),
            ("file names", self.file_names.memory()),
            ("folder names", self.dir_names.memory()),
            (
                "folders being listed",
                self.staging.values().map(|s| s.memory()).sum::<usize>(),
            ),
            ("close order", self.close_order.memory()),
            (
                "hard links and side tables",
                self.links.len() * size_of::<(LinkKey, Link)>()
                    + self
                        .more_names
                        .values()
                        .map(|m| m.capacity() * size_of::<(DirId, u64)>() + 48)
                        .sum::<usize>()
                    // A count of a file's names in a folder, with its share
                    // of the map's nodes.
                    + self.held.values().map(|h| h.len() * 32 + 48).sum::<usize>()
                    + self.live.capacity() * 8
                    + self.device_map.capacity() * 16
                    + (self.big.len() + self.pending.capacity() + self.shared.len()) * 48,
            ),
        ]
    }
}

/// Adds `allocated` to what folder `dir` shares with names outside it, or
/// takes it off (`add` false), in `shared` ([`Tree::shared`]).
fn share(shared: &mut imbl::HashMap<DirId, u64>, dir: DirId, allocated: u64, add: bool) {
    if add {
        let entry = shared.entry(dir).or_default();
        *entry = entry.saturating_add(allocated);
    } else if let Some(entry) = shared.get_mut(&dir) {
        *entry = entry.saturating_sub(allocated);
        if *entry == 0 {
            shared.remove(&dir);
        }
    }
}

/// A record's sizes: in it, or in `big`, at `i`, when it had no room.
fn sizes(rec: &FileRec, big: &BigMap, i: u32) -> (u64, u64, i64) {
    match rec.flags().contains(FileFlags::OVERFLOW).then(|| big.get(&i)).flatten() {
        Some(b) => (b.allocated, b.apparent, b.mtime),
        None => (rec.allocated(), rec.apparent(), rec.mtime()),
    }
}

/// A time as a directory record holds it: seconds from 1970 to 2106.
fn clamp_time(t: i64) -> u32 {
    t.clamp(0, i64::from(u32::MAX)) as u32
}

#[cfg(test)]
mod tests;
