//! What the interface reads of the tree: a folder's children as the tabs
//! show them, folders and files alike.
//!
//! A file is known by its folder and a hash of its name. Its place among its
//! folder's files changes when the folder closes and its files are sorted,
//! and again after a rescan; its name doesn't. So the selection and marks
//! keep following it (plan, section 5.3).

use tss_filter::{FileClass, Filtered, InDir};
use tss_scan::DirId;
use tss_tree::{DirFlags, File, FileFlags, FileKind, Name, Tree};

/// Something on screen: a folder, or a file by its folder and name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Item {
    Dir(DirId),
    File { dir: DirId, name: u64 },
}

impl Item {
    pub fn file(dir: DirId, name: &[u8]) -> Item {
        Item::File {
            dir,
            name: name_hash(name),
        }
    }

    /// The folder it is, or is in.
    pub fn folder(self) -> DirId {
        match self {
            Item::Dir(d) | Item::File { dir: d, .. } => d,
        }
    }
}

/// The order every tab's list is in, set by `s`, `n`, `C`, `M` and `A`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Order {
    pub by: tss_config::NcduSort,
    pub reverse: bool,
}

/// What a line is put in order by.
pub struct Keyed<'a> {
    pub size: u64,
    pub name: &'a [u8],
    pub items: u64,
    pub modified: i64,
    /// When it was put in its folder, in nanoseconds since 1970: none where
    /// the disk doesn't say, or while it is asked.
    pub added: Option<i64>,
}

impl Order {
    /// `a` against `b`: the largest, the most items and the newest first,
    /// names A to Z; the other way round reversed. Ties go by name. By date
    /// added, what has none is last either way.
    pub fn cmp(self, a: &Keyed<'_>, b: &Keyed<'_>) -> std::cmp::Ordering {
        use tss_config::NcduSort;
        if self.by == NcduSort::Added && a.added.is_some() != b.added.is_some() {
            return b.added.cmp(&a.added);
        }
        let o = match self.by {
            NcduSort::Size => b.size.cmp(&a.size),
            NcduSort::Name => a.name.cmp(b.name),
            NcduSort::Items => b.items.cmp(&a.items),
            NcduSort::Modified => b.modified.cmp(&a.modified),
            NcduSort::Added => b.added.cmp(&a.added),
        };
        let o = if self.reverse { o.reverse() } else { o };
        o.then_with(|| a.name.cmp(b.name))
    }
}

impl Entry<'_> {
    /// What it is put in order by, `added` being when it was put in its
    /// folder, which the tree doesn't know.
    pub fn keyed(&self, added: Option<i64>) -> Keyed<'_> {
        Keyed {
            size: self.allocated,
            name: &self.name,
            items: self.items,
            modified: self.mtime,
            added,
        }
    }
}

/// Whether there are `items` and every one is among `marks`: a group's
/// line is drawn marked then, as Space on it marks just those.
pub fn all_marked(mut items: impl Iterator<Item = Item>, marks: &std::collections::BTreeSet<Item>) -> bool {
    let mut any = false;
    !marks.is_empty()
        && items.all(|i| {
            any = true;
            marks.contains(&i)
        })
        && any
}

/// FNV-1a: quick on short names, and spread well enough that two names in
/// one folder never meet in practice. Only the interface's identities use
/// it; nothing is ever decided by it alone.
pub fn name_hash(name: &[u8]) -> u64 {
    tss_os::fs::fnv1a64(name)
}

/// What an entry is, as the interface draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    Symlink,
    /// A FIFO, socket or device.
    Other,
}

impl From<FileKind> for Kind {
    fn from(kind: FileKind) -> Kind {
        match kind {
            FileKind::File => Kind::File,
            FileKind::Symlink => Kind::Symlink,
            FileKind::Other => Kind::Other,
        }
    }
}

impl Kind {
    /// The class that colours an entry of this kind named `name`: a folder's
    /// own, a file's by its name.
    pub fn class(self, name: &[u8]) -> FileClass {
        match self {
            Kind::Dir => FileClass::Folder,
            Kind::File => FileClass::from_name(name),
            Kind::Symlink | Kind::Other => FileClass::Other,
        }
    }
}

/// Facts about an entry that change how it is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Flags(u16);

impl Flags {
    /// This folder couldn't be read, or reading it failed part way.
    pub const UNREADABLE: Flags = Flags(1);
    /// Something below this folder couldn't be read.
    pub const ERROR_BELOW: Flags = Flags(1 << 1);
    /// A file with more than one name, counted once.
    pub const HARD_LINKED: Flags = Flags(1 << 2);
    /// Stored compressed by the file system.
    pub const COMPRESSED: Flags = Flags(1 << 3);
    /// A cloud placeholder with no data on this disk.
    pub const DATALESS: Flags = Flags(1 << 4);
    /// Still being scanned.
    pub const SCANNING: Flags = Flags(1 << 5);
    /// On another file system, not entered.
    pub const OTHER_FS: Flags = Flags(1 << 6);
    /// Excluded by a pattern, or a pseudo file system, not entered.
    pub const EXCLUDED: Flags = Flags(1 << 7);
    /// A firmlink's target, counted through the firmlink.
    pub const FIRMLINK: Flags = Flags(1 << 8);
    /// A file whose details couldn't be read.
    pub const ERROR: Flags = Flags(1 << 9);
    /// Folded by the memory limit: opening it scans it again.
    pub const FOLDED: Flags = Flags(1 << 10);

    pub const fn contains(self, other: Flags) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: Flags) {
        self.0 |= other.0;
    }

    fn of_dir(f: DirFlags) -> Flags {
        let mut out = Flags::default();
        for (from, to) in [
            (DirFlags::UNREADABLE, Flags::UNREADABLE),
            (DirFlags::ERROR_BELOW, Flags::ERROR_BELOW),
            (DirFlags::SCANNING, Flags::SCANNING),
            (DirFlags::OTHER_FS, Flags::OTHER_FS),
            (DirFlags::EXCLUDED, Flags::EXCLUDED),
            (DirFlags::FIRMLINK, Flags::FIRMLINK),
            (DirFlags::FOLDED, Flags::FOLDED),
        ] {
            if f.contains(from) {
                out.insert(to);
            }
        }
        out
    }

    fn of_file(f: FileFlags) -> Flags {
        let mut out = Flags::default();
        for (from, to) in [
            (FileFlags::HARD_LINKED, Flags::HARD_LINKED),
            (FileFlags::COMPRESSED, Flags::COMPRESSED),
            (FileFlags::DATALESS, Flags::DATALESS),
            (FileFlags::ERROR, Flags::ERROR),
        ] {
            if f.contains(from) {
                out.insert(to);
            }
        }
        out
    }
}

/// One child of a folder, as both tabs show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry<'t> {
    pub item: Item,
    pub name: Name<'t>,
    pub kind: Kind,
    /// Bytes on disk: a folder's everything below it.
    pub allocated: u64,
    pub apparent: u64,
    /// Entries below a folder; 1 for anything else.
    pub items: u64,
    /// Seconds since 1970; a folder's newest below it.
    pub mtime: i64,
    pub flags: Flags,
}

impl Entry<'_> {
    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }

    /// The class that colours it.
    pub fn class(&self) -> FileClass {
        self.kind.class(&self.name)
    }
}

/// Folder `dir` as an entry.
pub fn dir_entry(tree: &Tree, dir: DirId) -> Entry<'_> {
    let t = tree.totals(dir);
    Entry {
        item: Item::Dir(dir),
        name: tree.name(dir).into(),
        kind: Kind::Dir,
        allocated: t.allocated,
        apparent: t.apparent,
        items: t.items,
        mtime: t.newest,
        flags: Flags::of_dir(tree.flags(dir)),
    }
}

/// A file of folder `dir` as an entry.
pub fn file_entry<'t>(dir: DirId, f: &File<'t>) -> Entry<'t> {
    Entry {
        item: Item::file(dir, &f.name),
        name: f.name.clone(),
        kind: f.kind.into(),
        allocated: f.allocated,
        apparent: f.apparent,
        items: 1,
        mtime: f.mtime,
        flags: Flags::of_file(f.flags),
    }
}

/// The entry `item` names, if it is still live in the tree.
pub fn entry(tree: &Tree, item: Item) -> Option<Entry<'_>> {
    match item {
        Item::Dir(d) => tree.is_live(d).then(|| dir_entry(tree, d)),
        Item::File { dir, name } => tree.is_live(dir).then(|| {
            tree.files_at(dir, 0..tree.file_count(dir) as u32)
                .find(|f| name_hash(&f.name) == name)
                .map(|f| file_entry(dir, &f))
        })?,
    }
}

/// What a folder's children came to beyond the ones asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rest {
    pub count: u64,
    pub allocated: u64,
}

/// How many of a folder's largest files a filter looks through while the
/// folder is being listed: the tree keeps that many at hand (plan, section
/// 5.3), so a folder of ten million files costs no more filtered.
const STAGED_LOOK: usize = 8_192;

/// The tree as the tabs show it: all of it, or what the filter keeps (plan,
/// section 5.7). Filtered, a folder's sizes, count and newest change are of
/// what the filter keeps below it, a folder it keeps nothing of isn't shown,
/// and nor is a file it doesn't keep.
#[derive(Clone, Copy)]
pub struct View<'t> {
    pub tree: &'t Tree,
    filter: Option<&'t Filtered>,
    stamp: u64,
}

impl<'t> View<'t> {
    /// `tree` through `filter`, whose `stamp` changes whenever what it
    /// keeps may have.
    pub fn new(tree: &'t Tree, filter: Option<&'t Filtered>, stamp: u64) -> View<'t> {
        View { tree, filter, stamp }
    }

    /// Changes whenever what the filter keeps may have, for caches.
    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    pub fn is_filtered(&self) -> bool {
        self.filter.is_some()
    }

    /// `e`'s sizes can't be known through the filter: a folder folded by
    /// the memory limit, whose files the filter can't see until it is
    /// opened, which scans it again (plan, section 5.6). It still shows.
    pub fn size_unknown(&self, e: &Entry<'_>) -> bool {
        self.filter.is_some() && e.flags.contains(Flags::FOLDED)
    }

    /// Whether filtered, folder `dir` shows: the filter keeps something
    /// below it, or can't tell, as it (or a descendant) is folded.
    fn keeps(f: &Filtered, tree: &Tree, dir: DirId) -> bool {
        let s = f.sums(dir);
        s.files > 0 || s.folded > 0 || tree.flags(dir).contains(DirFlags::FOLDED)
    }

    /// Folder `dir` as an entry, as the tabs show it.
    pub fn dir_entry(&self, dir: DirId) -> Entry<'t> {
        let mut e = dir_entry(self.tree, dir);
        if let Some(f) = self.filter {
            let s = f.sums(dir);
            (e.allocated, e.apparent, e.items) = (s.allocated, s.apparent, s.files);
            // It keeps nothing of one that still shows only because it is
            // folded, and what it might isn't known: the newest there then.
            e.mtime = s.newest().unwrap_or(e.mtime);
        }
        e
    }

    /// Bytes on disk at and below `dir` that show: [`View::dir_entry`]'s,
    /// without reading the folder's name.
    pub fn allocated(&self, dir: DirId) -> u64 {
        match self.filter {
            Some(f) => f.sums(dir).allocated,
            None => self.tree.totals(dir).allocated,
        }
    }

    /// `dir`'s folders that show.
    pub fn children(&self, dir: DirId) -> impl Iterator<Item = DirId> + 't {
        let (filter, tree) = (self.filter, self.tree);
        tree.children(dir)
            .filter(move |&d| filter.is_none_or(|f| View::keeps(f, tree, d)))
    }

    /// `dir`'s files that show, with their places, in the tree's order:
    /// read in one pass, their names one after another.
    pub fn file_entries(&self, dir: DirId) -> Vec<(u32, Entry<'t>)> {
        let tree = self.tree;
        let test = self.filter.map(|f| f.in_dir(tree, dir));
        (0..)
            .zip(tree.files_at(dir, 0..tree.file_count(dir) as u32))
            .filter(|(_, f)| test.as_ref().is_none_or(|t| t.keeps(f)))
            .map(|(place, f)| (place, file_entry(dir, &f)))
            .collect()
    }

    /// The places of the `k` largest of `dir`'s files that show, largest
    /// first.
    pub fn largest_files(&self, dir: DirId, k: usize) -> Vec<u32> {
        let test = self.filter.map(|f| f.in_dir(self.tree, dir));
        largest_files(self.tree, test.as_ref(), dir, k)
    }

    /// Whether `item` shows: it is in the tree and, filtered, kept.
    pub fn shows(&self, item: Item) -> bool {
        match (self.filter, item) {
            (_, item) if entry(self.tree, item).is_none() => false,
            (None, _) => true,
            (Some(f), Item::Dir(d)) => View::keeps(f, self.tree, d),
            (Some(f), Item::File { dir, name }) => {
                let test = f.in_dir(self.tree, dir);
                self.tree
                    .files_at(dir, 0..self.tree.file_count(dir) as u32)
                    .any(|file| name_hash(&file.name) == name && test.keeps(&file))
            }
        }
    }

    /// Up to `most` of `dir`'s children that show, by size on disk,
    /// largest first, and what the others come to. A folder of ten million
    /// files costs what one of a hundred does: its files are asked for only
    /// as far as `most`.
    pub fn largest(&self, dir: DirId, most: usize) -> (Vec<Entry<'t>>, Rest) {
        let tree = self.tree;
        let mut out: Vec<Entry<'t>> = self.children(dir).map(|d| self.dir_entry(d)).collect();
        let dirs = out.len();
        let (count, everything) = match self.filter {
            None => (
                (dirs + tree.file_count(dir)) as u64,
                out.iter()
                    .map(|e| e.allocated)
                    .fold(tree.files_allocated(dir), u64::saturating_add),
            ),
            Some(f) => {
                let s = f.sums(dir);
                let in_folders: u64 = out.iter().map(|e| e.items).sum();
                (dirs as u64 + s.files.saturating_sub(in_folders), s.allocated)
            }
        };
        out.extend(
            self.largest_files(dir, most)
                .into_iter()
                .map(|place| file_entry(dir, &tree.file(dir, place))),
        );
        out.sort_by_key(|e| (std::cmp::Reverse(e.allocated), e.item));
        let kept = out.len().min(most);
        let shown: u64 = out[..kept].iter().map(|e| e.allocated).sum();
        out.truncate(kept);
        let count = count.saturating_sub(kept as u64);
        let rest = Rest {
            count,
            allocated: if count == 0 {
                0
            } else {
                everything.saturating_sub(shown)
            },
        };
        (out, rest)
    }

    /// Every child of `dir` that shows, folders and files, in no particular
    /// order.
    pub fn all(&self, dir: DirId) -> Vec<Entry<'t>> {
        let files = self.file_entries(dir);
        self.children(dir)
            .map(|d| self.dir_entry(d))
            .chain(files.into_iter().map(|(_, e)| e))
            .collect()
    }
}

/// The places of the `k` largest of `dir`'s files that `test` keeps,
/// largest first.
pub fn largest_files(tree: &Tree, test: Option<&InDir<'_>>, dir: DirId, k: usize) -> Vec<u32> {
    let Some(test) = test else {
        return tree.largest_files(dir, k);
    };
    // A big folder read again keeps its flag while its files are sorted
    // anew: they are in the order they were read until then.
    if !tree.being_listed(dir) {
        // Largest first already: the first k it keeps.
        let all = 0..tree.file_count(dir) as u32;
        all.clone()
            .zip(tree.files_at(dir, all))
            .filter(|(_, file)| test.keeps(file))
            .map(|(p, _)| p)
            .take(k)
            .collect()
    } else {
        let mut kept: Vec<u32> = tree
            .largest_files(dir, k.max(STAGED_LOOK))
            .into_iter()
            .filter(|&p| test.keeps(&tree.file(dir, p)))
            .collect();
        kept.truncate(k);
        kept
    }
}

#[cfg(test)]
mod tests;

/// Each folder of `was` that `now`, a fresh scan of the same folder, has
/// too, by name, with its id there: what a view of one needs to follow
/// onto the other.
pub fn same_folders(was: &Tree, now: &Tree) -> std::collections::HashMap<DirId, DirId> {
    let mut to = std::collections::HashMap::from([(DirId::ROOT, DirId::ROOT)]);
    let mut pairs = vec![(DirId::ROOT, DirId::ROOT)];
    while let Some((a, b)) = pairs.pop() {
        let theirs: std::collections::HashMap<&[u8], DirId> = now.children(b).map(|c| (now.name(c), c)).collect();
        for c in was.children(a) {
            if let Some(&d) = theirs.get(was.name(c)) {
                to.insert(c, d);
                pairs.push((c, d));
            }
        }
    }
    to
}

/// The folder at `path` in `tree`, found from the root by name.
pub fn dir_at(tree: &Tree, path: &std::path::Path) -> Option<DirId> {
    let root = std::path::PathBuf::from(tss_scan::names::to_os(&tree.path(DirId::ROOT)));
    path.strip_prefix(&root)
        .ok()?
        .components()
        .try_fold(DirId::ROOT, |at, part| {
            let name = tss_scan::names::to_bytes(part.as_os_str());
            tree.children(at).find(|&c| tree.name(c) == &*name)
        })
}

/// Paths turned into folders of a tree, many at a time, as the watch's
/// changes come. The second time a path goes through a folder, its
/// folders are put in a map by name, so the paths through one wide folder
/// look through it about once, not once each; a folder only one path goes
/// through is looked through once, as before. A path new to the tree is
/// walked once, not again from the top for every folder above it.
pub struct Resolver<'t> {
    tree: &'t Tree,
    root: std::path::PathBuf,
    /// Each folder gone through: its folders by name, from the second time.
    named: std::collections::HashMap<DirId, Option<std::collections::HashMap<&'t [u8], DirId>>>,
}

impl<'t> Resolver<'t> {
    pub fn new(tree: &'t Tree) -> Resolver<'t> {
        Resolver {
            tree,
            root: std::path::PathBuf::from(tss_scan::names::to_os(&tree.path(DirId::ROOT))),
            named: std::collections::HashMap::new(),
        }
    }

    /// The folder at `path`, or the nearest above it the tree has; none if
    /// `path` is outside the tree's top folder.
    pub fn nearest(&mut self, path: &std::path::Path) -> Option<DirId> {
        let tree = self.tree;
        let mut at = DirId::ROOT;
        for part in path.strip_prefix(&self.root).ok()?.components() {
            let name = tss_scan::names::to_bytes(part.as_os_str());
            let child = match self.named.get_mut(&at) {
                None => {
                    self.named.insert(at, None);
                    tree.children(at).find(|&c| tree.name(c) == &*name)
                }
                Some(named) => named
                    .get_or_insert_with(|| {
                        let mut named = std::collections::HashMap::new();
                        for c in tree.children(at) {
                            named.entry(tree.name(c)).or_insert(c);
                        }
                        named
                    })
                    .get(&*name)
                    .copied(),
            };
            match child {
                Some(child) => at = child,
                None => break,
            }
        }
        Some(at)
    }
}
