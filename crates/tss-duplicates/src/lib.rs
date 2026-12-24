//! The Duplicates tab's engine (plan, section 9): identical files and
//! folders below a folder, and what removing the extra copies would free.
//! It is the only part of tss that reads files' contents.
//!
//! The finder narrows candidates step by step:
//!
//! 1. [`size_groups`]: files of the same size, from the scan, at no cost,
//!    and an upper bound on the waste from sizes alone.
//! 2. [`lockstep`]: each group read block by block, all its files
//!    together, splitting the moment they differ, so identical files are
//!    read once and different ones only as far as they agree. Another name
//!    of a file already in the group (a hard link) is dropped as it opens.
//! 3. [`folders`]: folders whose files are all duplicates of another
//!    folder's, found from the files' hashes.
//!
//! [`original`] chooses which copy of each group is the one to keep.

pub mod cache;
#[cfg(any(test, feature = "fakefs"))]
pub mod fakefs;
pub mod folders;
mod lockstep;
pub mod order;
mod original;
pub mod replace;
mod runner;
mod source;
mod stats;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

pub use cache::{HashCache, HashStore};
pub use folders::{FolderGroup, StoredAs, folder_groups};
pub use lockstep::{Compare, END, Lockstep, PARANOID_MEMORY, lockstep, whole};
pub use original::{First, is_referenced, is_referenced_path, original, removable};
pub use runner::{Finder, Found, Job, Reading};
pub use source::{Disk, Identity, Looked, Opened, Source};
pub use stats::{Mix, Stats};
use tss_scan::names;
use tss_tree::{DirId, FileFlags, FileKind, Tree};

/// Files smaller than this aren't candidates by default (plan, section
/// 11.1): their waste is small, and reading many small files is slow. Nor
/// are folders whose files add up to less ([`folders::running`]).
pub const MIN_SIZE: u64 = 1 << 20;

/// Jobs of small files given out ahead, for each reader, while folders are
/// checked: enough that no reader waits for the next, few enough that the
/// files listed at once stay few.
pub const AHEAD: usize = 2;

/// A file the finder considers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub dir: DirId,
    pub name: Vec<u8>,
    pub path: PathBuf,
    /// Its length, which copies share.
    pub size: u64,
    /// Bytes on disk: what removing it frees.
    pub allocated: u64,
    /// Seconds since 1970.
    pub mtime: i64,
    /// Which stored copy of its bytes it is, where the file system says:
    /// the device, and the data's id on it (APFS's clone id). Files with
    /// the same share their bytes on disk, as clones, so they count once.
    pub data: Option<(u64, u64)>,
    /// A file with other names (hard links), which go on holding its bytes:
    /// removing this one frees nothing.
    pub other_names: bool,
}

/// Copies of one file: the same length and contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub size: u64,
    pub hash: blake3::Hash,
    pub members: Vec<Candidate>,
}

impl Group {
    /// What removing every copy but one frees: see [`waste`].
    pub fn waste(&self) -> u64 {
        waste(&self.members)
    }

    /// Its copies are clones already, all sharing one stored copy of their
    /// bytes: removing them frees nothing.
    pub fn clones(&self) -> bool {
        clones(&self.members)
    }
}

/// What removing every copy but one of `copies` frees: each stored copy of
/// their bytes on disk once, clones sharing one, less the largest, which
/// stays. One with other names frees nothing, so where there is such a one
/// it is what stays ([`original`]), and all the rest is freed.
pub fn waste(copies: &[Candidate]) -> u64 {
    waste_held(copies, |_| None)
}

/// As [`waste`], where `held` returns `Some((folder_group_idx, member_idx))`
/// when a copy sits inside one of a listed folder group's member folders.
///
/// Removing a folder group's extra folders keeps one member folder per group
/// (preserving any intra-folder duplicate copies inside that kept folder) while
/// unifying clone `data` identities across kept and outside copies.
pub fn waste_held(copies: &[Candidate], held: impl Fn(&Candidate) -> Option<(usize, usize)>) -> u64 {
    let mut outside_data: HashSet<(u64, u64)> = HashSet::new();
    let mut group_members: HashMap<usize, HashMap<usize, Vec<usize>>> = HashMap::new();
    let mut outside_indices = Vec::new();

    for (i, c) in copies.iter().enumerate() {
        match held(c) {
            Some((g, m)) => group_members.entry(g).or_default().entry(m).or_default().push(i),
            None => {
                if let Some(d) = c.data {
                    outside_data.insert(d);
                }
                outside_indices.push(i);
            }
        }
    }

    // For each folder group, keep one representative member folder (preferring
    // one whose copies already share clone data with an outside copy so shared
    // clones are never double-counted, tie-broken by lowest member index).
    let mut kept_indices = outside_indices;
    for members in group_members.into_values() {
        let chosen = members
            .iter()
            .max_by_key(|&(&m, idxs)| {
                let shared = idxs
                    .iter()
                    .filter(|&&i| copies[i].data.is_some_and(|d| outside_data.contains(&d)))
                    .count();
                (shared, std::cmp::Reverse(m))
            })
            .map(|(_, idxs)| idxs);
        if let Some(idxs) = chosen {
            kept_indices.extend_from_slice(idxs);
        }
    }

    #[derive(PartialEq, Eq, Hash)]
    enum Stored {
        Data((u64, u64)),
        Own(usize),
    }
    let mut stored: HashMap<Stored, u64> = HashMap::new();
    // Held by other names, whatever is removed here.
    let mut held_on: HashSet<Stored> = HashSet::new();
    for i in kept_indices {
        let c = &copies[i];
        let key = || match c.data {
            Some(d) => Stored::Data(d),
            None => Stored::Own(i),
        };
        if c.other_names {
            held_on.insert(key());
        }
        let size = stored.entry(key()).or_default();
        *size = (*size).max(c.allocated);
    }
    let one_stays = held_on.is_empty();
    let freeable = || stored.iter().filter(|(k, _)| !held_on.contains(k)).map(|(_, &v)| v);
    let total = freeable().fold(0u64, u64::saturating_add);
    let max = freeable().max().filter(|_| one_stays).unwrap_or(0);
    total.saturating_sub(max)
}

/// What removing each listed group's extra copies frees beyond what the
/// listed folder groups free: a copy inside one of their folders goes with
/// it (plan, section 9.1).
pub struct Held<'a> {
    tree: &'a Tree,
    /// Each listed folder -> `(group_index, member_index_within_group)`.
    folders: HashMap<DirId, (usize, usize)>,
}

impl<'a> Held<'a> {
    pub fn new(tree: &'a Tree, groups: &[FolderGroup]) -> Held<'a> {
        let mut held = Held {
            tree,
            folders: HashMap::new(),
        };
        for (i, g) in groups.iter().enumerate() {
            held.add(i, g);
        }
        held
    }

    /// Lists folder group `g`, the `i`th.
    pub fn add(&mut self, i: usize, g: &FolderGroup) {
        self.folders
            .extend(g.dirs.iter().enumerate().map(|(m, &d)| (d, (i, m))));
    }

    /// The `(group, member)` one of whose folders is `dir` or above it.
    /// Whether `dir` is, or is inside, one of the folder groups' folders.
    pub fn holds(&self, dir: DirId) -> bool {
        self.holding(dir).is_some()
    }

    fn holding(&self, dir: DirId) -> Option<(usize, usize)> {
        std::iter::successors(Some(dir), |&d| self.tree.parent(d)).find_map(|d| self.folders.get(&d).copied())
    }

    /// What removing a file group's extra `copies` frees.
    pub fn files(&self, copies: &[Candidate]) -> u64 {
        waste_held(copies, |c| self.holding(c.dir))
    }

    /// What removing a folder group's extra `copies` frees: each held only
    /// by a folder above it.
    pub fn folders(&self, copies: &[Candidate]) -> u64 {
        waste_held(copies, |c| self.tree.parent(c.dir).and_then(|p| self.holding(p)))
    }
}

/// True when `copies`, two or more, all share one stored copy of their
/// bytes.
pub fn clones(copies: &[Candidate]) -> bool {
    copies.len() >= 2 && copies[0].data.is_some() && copies.iter().all(|c| c.data == copies[0].data)
}

/// Files of the same size: the candidates.
#[derive(Clone, Debug, Default)]
pub struct SizeGroups {
    /// Largest first, each of two files or more.
    pub groups: Vec<Vec<Candidate>>,
    /// What the copies could waste at most, from sizes alone: for each size
    /// shared by n files, (n − 1) × size.
    pub bound: u64,
    /// Bytes to read, at most, to settle every group.
    pub to_read: u64,
    pub candidates: usize,
    /// Folders folded by the memory limit, whose files are no longer in
    /// the tree, so they were left out (plan, section 5.6).
    pub folded: usize,
}

/// The files at or below `top` of at least `min_size` bytes that share
/// their size with another (plan, section 9.2, steps 1 and 2): regular
/// files only, and no cloud placeholder, which reading would download.
/// Records are read first; a name and path only for a file that may be a
/// copy.
pub fn size_groups(tree: &Tree, top: DirId, min_size: u64) -> SizeGroups {
    // Sizes first, from the records alone: most files' sizes are their own,
    // and their names, decoded and joined to a path, would be thrown away.
    let mut sized: Vec<(u64, DirId, u32)> = Vec::new();
    let mut count: HashMap<u64, u32> = HashMap::new();
    let mut folded = 0;
    let mut stack = vec![top];
    while let Some(dir) = stack.pop() {
        stack.extend(tree.children(dir));
        folded += usize::from(tree.flags(dir).contains(tss_tree::DirFlags::FOLDED));
        for (place, f) in (0..).zip(tree.stats_at(dir, 0..tree.file_count(dir) as u32)) {
            if f.kind != FileKind::File || f.apparent < min_size || f.flags.contains(FileFlags::DATALESS) {
                continue;
            }
            sized.push((f.apparent, dir, place));
            *count.entry(f.apparent).or_default() += 1;
        }
    }
    // Then names, only of files whose size another shares, folder by
    // folder in the order the tree keeps their names.
    sized.retain(|(size, _, _)| count[size] >= 2);
    sized.sort_unstable_by_key(|&(_, dir, place)| (dir, place));
    let mut by_size: HashMap<u64, Vec<Candidate>> = HashMap::new();
    let mut folder: Option<(DirId, Vec<u8>)> = None;
    for (size, dir, place) in sized {
        let f = tree.file(dir, place);
        if folder.as_ref().is_none_or(|(d, _)| *d != dir) {
            folder = Some((dir, tree.path(dir)));
        }
        let path = &folder.as_ref().expect("set just above").1;
        let name = f.name.to_vec();
        let path = PathBuf::from(names::to_os(&names::join([path.as_slice(), &name])));
        by_size.entry(size).or_default().push(Candidate {
            dir,
            name,
            path,
            size,
            allocated: f.allocated,
            mtime: f.mtime,
            data: None,
            other_names: f.flags.contains(FileFlags::HARD_LINKED),
        });
    }
    let mut out = SizeGroups {
        folded,
        ..SizeGroups::default()
    };
    for (size, group) in by_size {
        if group.len() < 2 {
            continue;
        }
        out.bound = out.bound.saturating_add((group.len() as u64 - 1).saturating_mul(size));
        out.to_read = out.to_read.saturating_add((group.len() as u64).saturating_mul(size));
        out.candidates += group.len();
        out.groups.push(group);
    }
    out.groups.sort_by_key(|g| std::cmp::Reverse((g[0].size, g.len())));
    out
}

/// Everything found below a folder: copies of folders, then of files their
/// folders don't hold, each largest waste first.
#[derive(Debug, Default)]
pub struct Report {
    pub folders: Vec<FolderGroup>,
    pub files: Vec<Group>,
    /// Which stored copy of its bytes each copy found is, from every file
    /// group, those not listed too: for telling folders of clones.
    pub stored: StoredAs,
    /// Bytes read.
    pub read: u64,
    /// Folders left out, folded by the memory limit.
    pub folded: usize,
    /// Candidate files that could not be opened or read, or changed length.
    pub failed: Vec<(PathBuf, String)>,
}

/// Finds every copy at or below `top`, waiting for `finder`'s readers:
/// files of at least `min_size` bytes, then folders, laid out alike if
/// `same_layout` (plan, section 9.2).
pub fn find(tree: &Tree, top: DirId, min_size: u64, same_layout: bool, finder: &mut Finder) -> Report {
    let mut sizes = size_groups(tree, top, min_size);
    let folded = sizes.folded;
    if finder.spinning() {
        order::by_place(&mut sizes.groups);
    }
    let jobs = sizes.groups.len();
    for g in sizes.groups {
        finder.give(Job::Group(g));
    }
    let mut groups = Vec::new();
    let mut failed = Vec::new();
    for _ in 0..jobs {
        if let Some(Found::Group { result, .. }) = finder.wait_found() {
            groups.extend(result.groups);
            failed.extend(result.failed.into_iter().map(|(p, e)| (p, e.to_string())));
        }
    }
    let running = folders::running(tree, top, &groups, min_size);
    let mut hashes = folders::Hashes::default();
    for g in &groups {
        for m in &g.members {
            hashes.insert(m.dir, m.name.clone(), g.hash);
        }
    }
    // The small files a few jobs ahead of the readers, so only those are
    // listed at once.
    let mut to_read = running.to_read(min_size);
    let mut out = 0;
    loop {
        while out < AHEAD * finder.readers()
            && let Some(job) = to_read.next_job(tree)
        {
            finder.give(Job::Whole(job));
            out += 1;
        }
        if out == 0 {
            break;
        }
        out -= 1;
        if let Some(Found::Hashed { hashed, failed: f }) = finder.wait_found() {
            for (c, h) in hashed {
                hashes.insert(c.dir, c.name, h);
            }
            failed.extend(f.into_iter().map(|(p, e)| (p, e.to_string())));
        }
    }
    let stored = StoredAs::of(&groups);
    let folders = folder_groups(tree, &running.folders, &hashes, same_layout, &stored);
    // A file group the folder groups free all of isn't listed.
    let held = Held::new(tree, &folders);
    let mut files: Vec<(u64, Group)> = groups
        .into_iter()
        .map(|g| (held.files(&g.members), g))
        .filter(|(waste, g)| *waste > 0 || g.clones())
        .collect();
    files.sort_by_cached_key(|(waste, g)| (std::cmp::Reverse((*waste, g.size)), g.members[0].path.clone()));
    let files = files.into_iter().map(|(_, g)| g).collect();
    Report {
        folders,
        files,
        stored,
        read: finder.read(),
        folded,
        failed,
    }
}

#[cfg(test)]
mod tests;
