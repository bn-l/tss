//! Duplicate folders (plan, section 9.2, step 5): folders holding the same
//! files, found after the file pass from the files' hashes, without
//! reading anything more than the small files inside folders still in the
//! running. "The same" means the same multiset of file contents, as in
//! rmlint: names and layout aside. Only the topmost of a nested set is
//! reported, and its files aren't listed again.
//!
//! A folder's hash adds up its files' hashes, as 256-bit numbers, so it is
//! worked out bottom-up in one pass whatever order the files come in; the
//! file count and total file-only length go into it too. With the same layout
//! asked for (`--duplicates-same-layout`), a second sum goes in: of each file's
//! hash with its name, and each subfolder's with its name, so folders match
//! only with the same names at the same paths.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use tss_scan::names;
use tss_tree::{DirFlags, DirId, FileFlags, FileKind, Tree};

use crate::{Candidate, Group};

/// Folders with the same contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderGroup {
    pub dirs: Vec<DirId>,
    /// Freeable bytes on disk of one of them (excluding bytes shared with hard
    /// links outside the folder).
    pub allocated: u64,
    /// Files in each.
    pub files: u64,
}

impl FolderGroup {
    /// Each folder as a copy: its path, sizes and newest time, for choosing
    /// the original and listing them, and which stored copy of its bytes it
    /// is, as far as `stored` tells ([`folder_data`]).
    pub fn copies(&self, tree: &Tree, stored: &StoredAs) -> Vec<Candidate> {
        self.dirs
            .iter()
            .map(|&dir| {
                let t = tree.totals(dir);
                Candidate {
                    dir,
                    name: tree.name(dir).to_vec(),
                    path: std::path::PathBuf::from(tss_scan::names::to_os(&tree.path(dir))),
                    size: t.apparent,
                    allocated: t.allocated.saturating_sub(tree.shared(dir)),
                    mtime: t.newest,
                    data: folder_data(tree, dir, stored),
                    other_names: false,
                }
            })
            .collect()
    }
}

/// Which stored copy of its bytes each file found to be a copy is
/// ([`Candidate::data`]), by folder and name: what the file pass learned of
/// clones, for telling folders of clones apart ([`folder_data`]).
#[derive(Clone, Debug, Default)]
pub struct StoredAs(HashMap<DirId, HashMap<Vec<u8>, (u64, u64)>>);

impl StoredAs {
    /// What `groups`' copies say of themselves.
    pub fn of<'a>(groups: impl IntoIterator<Item = &'a Group>) -> StoredAs {
        let mut out = StoredAs::default();
        for m in groups.into_iter().flat_map(|g| &g.members) {
            if let Some(data) = m.data {
                out.0.entry(m.dir).or_default().insert(m.name.clone(), data);
            }
        }
        out
    }

    fn get(&self, dir: DirId, name: &[u8]) -> Option<(u64, u64)> {
        self.0.get(&dir)?.get(name).copied()
    }
}

/// Which stored copy of its bytes folder `dir` is: the same for two
/// folders whose files are each a clone of one of the other's, so that
/// removing one frees nothing. None unless `stored` knows every file below
/// it that takes space: a folder only partly made of clones counts whole.
pub fn folder_data(tree: &Tree, dir: DirId, stored: &StoredAs) -> Option<(u64, u64)> {
    let mut all = Vec::new();
    let mut stack = vec![dir];
    while let Some(d) = stack.pop() {
        for f in tree.files_at(d, 0..tree.file_count(d) as u32) {
            if f.allocated > 0 {
                all.push(stored.get(d, &f.name)?);
            }
        }
        stack.extend(tree.children(d));
    }
    if all.is_empty() {
        return None;
    }
    all.sort_unstable();
    let mut h = blake3::Hasher::new();
    for (a, b) in all {
        h.update(&a.to_le_bytes());
        h.update(&b.to_le_bytes());
    }
    let bytes = h.finalize();
    let half = |at: usize| u64::from_le_bytes(bytes.as_bytes()[at..at + 8].try_into().expect("eight bytes"));
    Some((half(0), half(8)))
}

/// Folders that could still have a copy, and where the files that must be
/// hashed to know are: the files below the minimum size, which the file
/// pass didn't read, of every folder at or below one of them. Those files
/// are listed a job at a time ([`ToRead`]), each when the readers are
/// ready for it: on `/`, 4.8 million listed at once, with their paths,
/// came to about a gigabyte.
#[derive(Debug, Default)]
pub struct Running {
    pub folders: Vec<DirId>,
    /// The folders whose small files are read.
    pub read: Vec<DirId>,
    /// How many small files they hold, and their sizes.
    pub small: usize,
    pub mix: crate::Mix,
}

impl Running {
    /// Its small files, to give the readers a job at a time.
    pub fn to_read(&self, min_size: u64) -> ToRead {
        ToRead::of(self.read.iter().copied(), min_size)
    }
}

/// What can be told of a folder's files from the tree alone, without
/// reading any: how many there are at and below it, their bytes, whether
/// it could be a copy at all, and a fingerprint of them. Folders that are
/// copies have equal ones. Count and bytes alone matched 29,027 folders on
/// `/` (10 Dec), of which 2,595 were copies, and every small file of each
/// was read to find that out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Sig {
    files: u64,
    bytes: u64,
    possible: bool,
    /// Two sums, wrapping, over every file at and below the folder, of a
    /// mix of its size and, for a file at least the least size, of its
    /// contents' hash: the same whatever order the files come in, and
    /// whatever folders below hold them.
    mark: [u64; 2],
}

impl Sig {
    fn add_file(&mut self, size: u64, content: Option<u64>) {
        let v = size ^ content.map_or(0, |c| c.rotate_left(17));
        self.files += 1;
        self.bytes = self.bytes.saturating_add(size);
        self.mark[0] = self.mark[0].wrapping_add(mix(v));
        self.mark[1] = self.mark[1].wrapping_add(mix(v ^ 0x9e37_79b9_7f4a_7c15));
    }

    /// A folder inside it, `inner`.
    fn add(&mut self, inner: Sig) {
        self.files += inner.files;
        self.bytes = self.bytes.saturating_add(inner.bytes);
        self.possible &= inner.possible;
        self.mark[0] = self.mark[0].wrapping_add(inner.mark[0]);
        self.mark[1] = self.mark[1].wrapping_add(inner.mark[1]);
    }
}

/// SplitMix64's finaliser: each bit of `x` moves about half of the result's.
fn mix(x: u64) -> u64 {
    let x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// The small files of folders that may be copies, still to be read: listed
/// with their paths a job at a time, from the tree as it is then, so only
/// the jobs given out hold them. A folder of hundreds of thousands of them
/// is gone through from a place in it, never listed whole: on `/`, one of
/// 443,000 listed whole, and cut a job at a time off the front, kept 3 GB
/// in the jobs out and held the interface up for half a second.
#[derive(Debug, Default)]
pub struct ToRead {
    /// Folders not yet begun, the next last.
    dirs: Vec<DirId>,
    min_size: u64,
    /// The folder being handed out, and the place in it of the next file
    /// to look at.
    at: Option<(DirId, u32)>,
}

impl ToRead {
    /// The files below `min_size` of folders `dirs`, to hand out a folder
    /// at a time in this order.
    pub fn of(dirs: impl IntoIterator<Item = DirId>, min_size: u64) -> ToRead {
        let mut dirs: Vec<DirId> = dirs.into_iter().collect();
        dirs.reverse();
        ToRead {
            dirs,
            min_size,
            at: None,
        }
    }

    /// The next job's files, [`crate::runner::WHOLE_JOB`] or fewer, from the
    /// folders next in turn in `tree`; none once all are given out. A folder
    /// no longer in the tree is passed over.
    pub fn next_job(&mut self, tree: &Tree) -> Option<Vec<Candidate>> {
        let mut job = Vec::with_capacity(crate::runner::WHOLE_JOB);
        while job.len() < crate::runner::WHOLE_JOB {
            let (dir, from) = match self.at.take() {
                Some(at) => at,
                None => match self.dirs.pop() {
                    Some(dir) => (dir, 0),
                    None => break,
                },
            };
            if !tree.is_live(dir) {
                continue;
            }
            let count = u32::try_from(tree.file_count(dir)).expect("a folder holds fewer than 2^32 files");
            let next = self.small_files(tree, dir, from..count, &mut job);
            if next < count {
                self.at = Some((dir, next));
            }
        }
        (!job.is_empty()).then_some(job)
    }

    /// Folder `dir`'s files at `places` below the least size, with their
    /// paths, but no cloud placeholder, which reading would download: into
    /// `job` until it is full. The place after the last looked at.
    fn small_files(&self, tree: &Tree, dir: DirId, places: Range<u32>, job: &mut Vec<Candidate>) -> u32 {
        let folder = tree.path(dir);
        let mut next = places.start;
        for f in tree.files_at(dir, places) {
            if job.len() == crate::runner::WHOLE_JOB {
                break;
            }
            next += 1;
            if f.apparent < self.min_size && !f.flags.contains(FileFlags::DATALESS) {
                job.push(Candidate {
                    dir,
                    name: f.name.to_vec(),
                    path: PathBuf::from(names::to_os(&names::join([folder.as_slice(), &f.name]))),
                    size: f.apparent,
                    allocated: f.allocated,
                    mtime: f.mtime,
                    data: None,
                    other_names: f.flags.contains(FileFlags::HARD_LINKED),
                });
            }
        }
        next
    }

    /// Whether every file has been given out.
    pub fn is_empty(&self) -> bool {
        self.dirs.is_empty() && self.at.is_none()
    }

    /// Folders not yet begun, for the log.
    pub fn folders_left(&self) -> usize {
        self.dirs.len()
    }

    /// Folder `dir` was read again: if its files are being handed out, they
    /// are handed out again from the first, as its place in them means
    /// other files now. What was read of it before goes with the change.
    pub fn again(&mut self, dir: DirId) {
        if let Some((at, place)) = &mut self.at
            && *at == dir
        {
            *place = 0;
        }
    }
}

/// A file, by its folder and name.
pub type Key = (DirId, Vec<u8>);

/// Files' hashes, by folder and then by name, so what is known of one
/// folder's files is found, moved or forgotten at once when it changes,
/// whatever else is known.
#[derive(Clone, Debug, Default)]
pub struct Hashes {
    by_dir: HashMap<DirId, HashMap<Vec<u8>, blake3::Hash>>,
    len: usize,
}

impl Hashes {
    pub fn insert(&mut self, dir: DirId, name: Vec<u8>, hash: blake3::Hash) {
        if self.by_dir.entry(dir).or_default().insert(name, hash).is_none() {
            self.len += 1;
        }
    }

    pub fn get(&self, dir: DirId, name: &[u8]) -> Option<&blake3::Hash> {
        self.by_dir.get(&dir)?.get(name)
    }

    /// Forgets the hashes of folder `dir`'s files; how many there were.
    pub fn forget(&mut self, dir: DirId) -> usize {
        let gone = self.by_dir.remove(&dir).map_or(0, |files| files.len());
        self.len -= gone;
        gone
    }

    /// What is known of folder `from`'s files, now known as `to`.
    pub fn move_to(&mut self, from: DirId, to: DirId) {
        if let Some(files) = self.by_dir.remove(&from) {
            self.len -= self.by_dir.get(&to).map_or(0, HashMap::len);
            self.by_dir.insert(to, files);
        }
    }

    /// Whether anything is known of folder `dir`'s files.
    pub fn holds(&self, dir: DirId) -> bool {
        self.by_dir.contains_key(&dir)
    }

    /// The folders whose files' hashes are known.
    pub fn dirs(&self) -> impl Iterator<Item = DirId> + '_ {
        self.by_dir.keys().copied()
    }

    /// How many folders' files' hashes are known.
    pub fn folders(&self) -> usize {
        self.by_dir.len()
    }

    /// How many files' hashes are known.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Folders at or below `top` whose every file of at least `min_size` bytes
/// has a copy in `groups`, read completely, holding `min_size` bytes or
/// more, and sharing their count and length of files, and the fingerprint
/// of their files ([`Sig`]), with another such folder, not one it holds
/// alone or that holds it alone: those that could be copies. A folder
/// holding a file without a
/// copy, or an incomplete, folded, excluded, other-fs, firmlink, or
/// dataless entry, can't be. A smaller one isn't looked at, as a smaller
/// file isn't: deleting a copy frees little, and knowing means reading
/// every small file in it, which on `/` was most of the search's reads.
pub fn running<G: std::borrow::Borrow<Group>>(tree: &Tree, top: DirId, groups: &[G], min_size: u64) -> Running {
    // Each file with a copy, and a word of its contents' hash.
    let copied: HashMap<Key, u64> = groups
        .iter()
        .flat_map(|g| {
            let g = g.borrow();
            let content = words(&g.hash)[0];
            g.members.iter().map(move |m| ((m.dir, m.name.clone()), content))
        })
        .collect();
    // Children after their parents; read backwards, each folder after its
    // children.
    let order = top_down(tree, top);
    let mut sig: HashMap<DirId, Sig> = HashMap::new();
    for &d in order.iter().rev() {
        let flags = tree.flags(d);
        let possible = ![
            DirFlags::UNREADABLE,
            DirFlags::ERROR_BELOW,
            DirFlags::SCANNING,
            DirFlags::FOLDED,
            DirFlags::OTHER_FS,
            DirFlags::EXCLUDED,
            DirFlags::FIRMLINK,
        ]
        .into_iter()
        .any(|f| flags.contains(f));
        let mut s = Sig {
            possible,
            ..Sig::default()
        };
        // Sizes from the records; a name is decoded only for a file big
        // enough to need a copy, and not at all once the folder can't be one.
        for (place, f) in (0u32..).zip(tree.stats_at(d, 0..tree.file_count(d) as u32)) {
            let content = if f.apparent < min_size || !s.possible {
                None
            } else {
                copied.get(&(d, tree.file(d, place).name.to_vec())).copied()
            };
            s.possible = s.possible
                && f.kind == FileKind::File
                && !f.flags.contains(FileFlags::DATALESS)
                && (f.apparent < min_size || content.is_some());
            s.add_file(f.apparent, content);
        }
        for c in tree.children(d) {
            s.add(sig[&c]);
        }
        // An empty folder can be part of a copy, though not one itself.
        sig.insert(d, s);
    }
    let reportable = |s: &Sig| s.possible && s.files > 0 && s.bytes >= min_size;
    // A folder holding nothing but another (Mail but V10) has its
    // fingerprint, yet can't be its copy: each such chain counts once, by
    // its topmost folder, or every small file below would be read for
    // nothing.
    let topmost = |d: DirId| tree.parent(d).and_then(|p| sig.get(&p)) != Some(&sig[&d]);
    let mut shared: HashMap<Sig, usize> = HashMap::new();
    for (_, s) in sig.iter().filter(|&(&d, s)| reportable(s) && topmost(d)) {
        *shared.entry(*s).or_default() += 1;
    }
    let folders: Vec<DirId> = order
        .iter()
        .copied()
        .filter(|d| reportable(&sig[d]) && shared.get(&sig[d]).is_some_and(|&n| n >= 2))
        .collect();
    // Every folder at or below one in the running, and how many small
    // files they hold, from the records alone.
    let mut out = Running {
        folders,
        ..Running::default()
    };
    let mut seen: HashSet<DirId> = HashSet::new();
    for &f in &out.folders {
        let mut stack = vec![f];
        while let Some(d) = stack.pop() {
            if !seen.insert(d) {
                continue;
            }
            stack.extend(tree.children(d));
            out.read.push(d);
            let sizes = tree
                .stats_at(d, 0..tree.file_count(d) as u32)
                .filter(|f| f.apparent < min_size && !f.flags.contains(FileFlags::DATALESS))
                .map(|f| f.apparent);
            for size in sizes {
                out.small += 1;
                out.mix.add(size);
            }
        }
    }
    out
}

/// The folders of `running` with the same contents, given every file's
/// hash in `hashes`, and laid out alike if `same_layout`: the groups of
/// copies, largest waste first, only the topmost of a nested set. A group
/// of clones, which frees nothing, is kept unless it is inside another,
/// as groups of files that are clones are listed; `stored` tells clones.
pub fn folder_groups(
    tree: &Tree,
    running: &[DirId],
    hashes: &Hashes,
    same_layout: bool,
    stored: &StoredAs,
) -> Vec<FolderGroup> {
    let wanted: HashSet<DirId> = running.iter().copied().collect();
    // Each folder's (hash_sum, file_count, file_only_bytes), children first;
    // none if a file wasn't read, so it can't be shown to match. Using file-only
    // bytes avoids per-directory metadata (`st_size`) breaking layout-independent
    // matching when two duplicate folders have different subdirectory counts.
    let mut sums: HashMap<DirId, Option<([u64; 4], u64, u64)>> = HashMap::new();
    let mut layouts: HashMap<DirId, [u64; 4]> = HashMap::new();
    let named = |kind: &[u8], name: &[u8], h: &[u8]| {
        words(
            &blake3::Hasher::new()
                .update(kind)
                .update(&(name.len() as u64).to_le_bytes())
                .update(name)
                .update(h)
                .finalize(),
        )
    };
    let tops = running
        .iter()
        .copied()
        .filter(|d| tree.parent(*d).is_none_or(|p| !wanted.contains(&p)));
    for t in tops {
        for &d in top_down(tree, t).iter().rev() {
            let mut sum = Some(([0u64; 4], 0u64, 0u64));
            let mut layout = [0u64; 4];
            for f in tree.files_at(d, 0..tree.file_count(d) as u32) {
                let h = hashes.get(d, &f.name);
                if same_layout && let Some(h) = h {
                    layout = add(layout, named(b"f", &f.name, h.as_bytes()));
                }
                sum = sum
                    .zip(h)
                    .map(|((s, n, b), h)| (add(s, words(h)), n + 1, b.saturating_add(f.apparent)));
            }
            for c in tree.children(d) {
                sum = sum
                    .zip(sums[&c])
                    .map(|((s, n, b), (cs, cn, cb))| (add(s, cs), n + cn, b.saturating_add(cb)));
                // A folder with no files is no part of the layout.
                if same_layout && sums[&c].is_some_and(|(_, n, _)| n > 0) {
                    let bytes: Vec<u8> = layouts[&c].iter().flat_map(|w| w.to_le_bytes()).collect();
                    layout = add(layout, named(b"d", tree.name(c), &bytes));
                }
            }
            sums.insert(d, sum);
            layouts.insert(d, layout);
        }
    }
    let mut by_hash: HashMap<blake3::Hash, Vec<(DirId, u64)>> = HashMap::new();
    for &d in running {
        let Some((sum, files, file_bytes)) = sums[&d] else {
            continue;
        };
        let mut h = blake3::Hasher::new();
        for w in sum {
            h.update(&w.to_le_bytes());
        }
        h.update(&files.to_le_bytes()).update(&file_bytes.to_le_bytes());
        for w in layouts[&d] {
            h.update(&w.to_le_bytes());
        }
        by_hash.entry(h.finalize()).or_default().push((d, files));
    }
    let mut groups: Vec<FolderGroup> = by_hash
        .into_values()
        .filter_map(|mut members| {
            // A folder whose only content is another of the group isn't a
            // copy of it: each is looked up from below, once a folder above.
            let all: HashSet<DirId> = members.iter().map(|m| m.0).collect();
            members.retain(|&(d, _)| {
                !std::iter::successors(tree.parent(d), |&a| tree.parent(a)).any(|a| all.contains(&a))
            });
            one_place_each(tree, &mut members);
            (members.len() >= 2).then(|| {
                members.sort_unstable();
                // The most any takes: one that shares its files with names
                // outside it, or stores them with holes, takes less.
                let alone = |&(d, _): &(DirId, u64)| tree.totals(d).allocated.saturating_sub(tree.shared(d));
                FolderGroup {
                    allocated: members.iter().map(alone).max().unwrap_or(0),
                    files: members[0].1,
                    dirs: members.into_iter().map(|m| m.0).collect(),
                }
            })
        })
        .collect();
    // Shallowest first, each kept only if it frees something the groups
    // kept before it don't: not a group inside one group's folders.
    let depth = |d: DirId| std::iter::successors(Some(d), |&x| tree.parent(x)).count();
    groups.sort_by_cached_key(|g| (g.dirs.iter().map(|&d| depth(d)).min(), g.dirs[0]));
    let mut kept: Vec<(u64, FolderGroup)> = Vec::new();
    let mut held = crate::Held::new(tree, &[]);
    for g in groups {
        let copies = g.copies(tree, stored);
        let waste = held.folders(&copies);
        let inside = || copies.iter().any(|c| tree.parent(c.dir).is_some_and(|p| held.holds(p)));
        if waste > 0 || (crate::clones(&copies) && !inside()) {
            held.add(kept.len(), &g);
            kept.push((waste, g));
        }
    }
    kept.sort_by_key(|(waste, g)| (std::cmp::Reverse((*waste, g.files)), g.dirs[0]));
    kept.into_iter().map(|(_, g)| g).collect()
}

/// `members` less any that is, on the disk, another of them or inside one:
/// a folder reached through a link followed (`-L`), or one mounted in two
/// places, is no copy of what it is part of, and deleting that "copy" would
/// delete it too. Of two that are one, the first stays.
fn one_place_each(tree: &Tree, members: &mut Vec<(DirId, u64)>) {
    let mut placed: Vec<(PathBuf, usize)> = members
        .iter()
        .enumerate()
        .map(|(i, &(d, _))| {
            let path = PathBuf::from(names::to_os(&tree.path(d)));
            (std::fs::canonicalize(&path).unwrap_or(path), i)
        })
        .collect();
    // In order of their paths, a folder comes right after any it is in.
    placed.sort_unstable();
    let mut gone = HashSet::new();
    let mut seen = HashSet::new();
    let mut last: Option<&Path> = None;
    for (real, i) in &placed {
        let identity = tss_os::identity::from_path_nofollow(real).ok();
        if last.is_some_and(|l| real.starts_with(l)) || identity.is_some_and(|id| !seen.insert(id)) {
            gone.insert(*i);
        } else {
            last = Some(real);
        }
    }
    let mut i = 0;
    members.retain(|_| {
        i += 1;
        !gone.contains(&(i - 1))
    });
}

/// The files at or below `dir`, by their path below it.
fn layout(tree: &Tree, dir: DirId) -> BTreeMap<Vec<u8>, Candidate> {
    let mut out = BTreeMap::new();
    let mut stack = vec![(dir, Vec::new())];
    while let Some((d, below)) = stack.pop() {
        let below_this = |name: &[u8]| {
            let mut rel = below.clone();
            if !rel.is_empty() {
                rel.extend_from_slice(names::SEPARATOR);
            }
            rel.extend_from_slice(name);
            rel
        };
        let folder = tree.path(d);
        for f in tree.files_at(d, 0..tree.file_count(d) as u32) {
            out.insert(
                below_this(&f.name),
                Candidate {
                    dir: d,
                    name: f.name.to_vec(),
                    path: PathBuf::from(names::to_os(&names::join([folder.as_slice(), &f.name]))),
                    size: f.apparent,
                    allocated: f.allocated,
                    mtime: f.mtime,
                    data: None,
                    other_names: f.flags.contains(FileFlags::HARD_LINKED),
                },
            );
        }
        stack.extend(tree.children(d).map(|c| (c, below_this(tree.name(c)))));
    }
    out
}

/// Folder `copy`'s files, each with the file at its path below `original`,
/// for replacing them one by one (plan, section 9.6): none unless the two
/// hold the same files at the same paths with the same contents, by
/// `hashes`. Empty files free nothing, so they aren't paired.
pub fn pairs(tree: &Tree, copy: DirId, original: DirId, hashes: &Hashes) -> Option<Vec<(Candidate, Candidate)>> {
    let (copies, originals) = (layout(tree, copy), layout(tree, original));
    if copies.len() != originals.len() {
        return None;
    }
    let hash = |c: &Candidate| hashes.get(c.dir, &c.name);
    let mut out = Vec::new();
    for (rel, c) in copies {
        let o = originals.get(&rel)?;
        if c.size != o.size || hash(&c).is_none() || hash(&c) != hash(o) {
            return None;
        }
        if c.size > 0 {
            out.push((c, o.clone()));
        }
    }
    Some(out)
}

/// Each file below folder `copy` with any bytes, by its path below it,
/// with a file below `original` holding the same bytes, by `hashes`: the
/// one at the same path if it does, else any. None if a file has no such
/// file, or no hash: deleting `copy` then could lose bytes.
pub fn backing(tree: &Tree, copy: DirId, original: DirId, hashes: &Hashes) -> Option<Vec<(Vec<u8>, Candidate)>> {
    let originals = layout(tree, original);
    let hash = |c: &Candidate| hashes.get(c.dir, &c.name);
    let mut by_bytes: HashMap<(u64, &blake3::Hash), &Candidate> = HashMap::new();
    for o in originals.values() {
        if let Some(h) = hash(o) {
            by_bytes.entry((o.size, h)).or_insert(o);
        }
    }
    layout(tree, copy)
        .into_iter()
        .filter(|(_, c)| c.size > 0)
        .map(|(rel, c)| {
            let h = hash(&c)?;
            let here = originals.get(&rel).filter(|o| o.size == c.size && hash(o) == Some(h));
            let o = here.or_else(|| by_bytes.get(&(c.size, h)).copied())?;
            Some((rel, o.clone()))
        })
        .collect()
}

/// Paths of files below folder `copy` that nothing below `original` has:
/// names deleting `copy` loses, though no contents.
pub fn only_in(tree: &Tree, copy: DirId, original: DirId) -> Vec<Vec<u8>> {
    let originals = layout(tree, original);
    layout(tree, copy)
        .into_keys()
        .filter(|rel| !originals.contains_key(rel))
        .collect()
}

/// `top` and every folder below it, each after its parent.
fn top_down(tree: &Tree, top: DirId) -> Vec<DirId> {
    let mut out = vec![top];
    let mut i = 0;
    while i < out.len() {
        out.extend(tree.children(out[i]));
        i += 1;
    }
    out
}

/// A hash as four 64-bit words.
fn words(h: &blake3::Hash) -> [u64; 4] {
    let b = h.as_bytes();
    std::array::from_fn(|i| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().expect("8 bytes")))
}

/// 256-bit addition, wrapping.
fn add(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    let mut out = [0u64; 4];
    let mut carry = false;
    for i in 0..4 {
        let (x, c1) = a[i].overflowing_add(b[i]);
        let (y, c2) = x.overflowing_add(u64::from(carry));
        out[i] = y;
        carry = c1 || c2;
    }
    out
}
