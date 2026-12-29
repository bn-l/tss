//! What a filter keeps of a tree, folder by folder (plan, section 5.7): a
//! separate array of sizes and counts, added up from the bottom, with
//! every core testing files at once. The tree itself is never touched.

use std::collections::HashMap;

use rayon::prelude::*;
use tss_tree::{DirId, File, Stats, Tree};

use crate::patterns::FolderPath;
use crate::{Matcher, Within};

/// Files tested together, at most: a folder of ten million files is
/// shared out across the cores like many folders.
const CHUNK: u32 = 16_384;

/// The size and count of the files a filter keeps at and below a folder,
/// and when the newest of them was modified.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sums {
    pub allocated: u64,
    pub apparent: u64,
    pub files: u64,
    /// 0 while there are no files ([`Sums::newest`]).
    newest: i64,
    /// Folded folders at or below this folder (not excluded by a folder pattern).
    pub folded: u32,
}

impl Sums {
    /// When the newest of the files was modified, in seconds since 1970:
    /// none if there are none.
    pub fn newest(&self) -> Option<i64> {
        (self.files > 0).then_some(self.newest)
    }

    pub(crate) fn add(&mut self, other: Sums) {
        self.newest = self.newest().max(other.newest()).unwrap_or_default();
        self.allocated = self.allocated.saturating_add(other.allocated);
        self.apparent = self.apparent.saturating_add(other.apparent);
        self.files += other.files;
        self.folded = self.folded.saturating_add(other.folded);
    }

    pub(crate) fn count(&mut self, f: &Stats) {
        self.add(Sums {
            allocated: f.allocated,
            apparent: f.apparent,
            files: 1,
            newest: f.mtime,
            folded: 0,
        });
    }

    /// `self` with `then` taken out and `now` put in: a folder's sums
    /// changing, felt by every folder above it. Exact, as every sum above
    /// holds the one taken out. But which file is the newest once that one
    /// was taken out they can't say: `again` works it out.
    fn moved(self, then: Sums, now: Sums, again: impl FnOnce() -> Option<i64>) -> Sums {
        let newest = if now.newest() >= self.newest() {
            now.newest()
        } else if now.newest() < then.newest() && then.newest() == self.newest() {
            again()
        } else {
            self.newest()
        };
        Sums {
            allocated: self.allocated.wrapping_sub(then.allocated).wrapping_add(now.allocated),
            apparent: self.apparent.wrapping_sub(then.apparent).wrapping_add(now.apparent),
            files: self.files.wrapping_sub(then.files).wrapping_add(now.files),
            newest: newest.unwrap_or_default(),
            folded: self.folded.wrapping_sub(then.folded).wrapping_add(now.folded),
        }
    }
}

/// Folders of a tree changed since a view of it was worked out
/// ([`Filtered::follow`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    /// Folders whose own files changed, or folders in them came or went.
    pub folders: Vec<DirId>,
    /// Folders new, or scanned again, with everything below them.
    pub below: Vec<DirId>,
}

impl Changed {
    pub fn is_empty(&self) -> bool {
        self.folders.is_empty() && self.below.is_empty()
    }
}

/// A filter's view of a tree: what it keeps of each folder, as the tree
/// stood when [`Filtered::new`] read it, and as [`Filtered::follow`] has
/// brought it up to date since. Folders made since keep nothing until then.
#[derive(Debug)]
pub struct Filtered {
    matcher: Matcher,
    /// What it keeps of each folder's own files, by folder id.
    own: Vec<Sums>,
    /// What it keeps at and below each folder, by folder id.
    sums: Vec<Sums>,
    /// Folders whose sums were worked out, over this view's life: what it
    /// has cost, for the tests that check a change costs in proportion.
    worked_out: u64,
}

impl Filtered {
    /// What `matcher` keeps of `tree`.
    pub fn new(tree: &Tree, matcher: Matcher) -> Filtered {
        Filtered::unless(tree, matcher, || false).expect("never told to stop")
    }

    /// What `matcher` keeps of `tree`, every core testing files at once;
    /// none if `stop` says to stop part way.
    pub fn unless(tree: &Tree, matcher: Matcher, stop: impl Fn() -> bool + Sync) -> Option<Filtered> {
        let (order, parents) = top_down(tree, tree.root());
        let within = within(tree, &matcher, &order, &parents, Within::default());
        // Each folder's files, in pieces of at most CHUNK; none from a
        // folder an Exclude folder pattern takes out. Read for their names,
        // folders go in the order the tree stores their files, so each core
        // reads a run of blocks of names, each once; those being listed go
        // last.
        let folders: Vec<usize> = if matcher.needs_names() {
            let mut at = vec![usize::MAX; tree.dir_capacity()];
            for (i, &d) in order.iter().enumerate() {
                at[d.index()] = i;
            }
            let mut stored = vec![false; order.len()];
            let mut folders: Vec<usize> = tree
                .in_storage_order()
                .map(|d| at[d.index()])
                .filter(|&i| i != usize::MAX)
                .inspect(|&i| stored[i] = true)
                .collect();
            folders.extend((0..order.len()).filter(|&i| !stored[i]));
            folders
        } else {
            (0..order.len()).collect()
        };
        let pieces: Vec<(usize, u32, u32)> = folders
            .into_iter()
            .filter(|&i| !within[i].excluded)
            .flat_map(|i| {
                let n = tree.file_count(order[i]) as u32;
                (0..n).step_by(CHUNK as usize).map(move |s| (i, s, (s + CHUNK).min(n)))
            })
            .collect();
        let needs_paths = matcher.needs_paths();
        let found: Vec<(usize, Sums)> = pieces
            .par_iter()
            .map(|&(i, start, end)| {
                if stop() {
                    return (i, Sums::default());
                }
                let path = needs_paths.then(|| FolderPath::of(&path_below_root(tree, order[i])));
                let kept = files_kept(tree, &matcher, order[i], start..end, within[i], path.as_ref());
                (i, kept)
            })
            .collect();
        if stop() {
            return None;
        }
        let mut own = vec![Sums::default(); order.len()];
        for (i, s) in found {
            own[i].add(s);
        }
        let mut filtered = Filtered {
            matcher,
            own: Vec::new(),
            sums: Vec::new(),
            worked_out: 0,
        };
        filtered.put(tree, &order, &parents, &within, own);
        Some(filtered)
    }

    /// What `matcher` keeps of `tree`, worked out on the calling thread
    /// alone, if `tree` holds no more than `most` entries: for a small tree,
    /// where waiting on the other cores could take longer than the work.
    pub fn at_once(tree: &Tree, matcher: Matcher, most: u64) -> Option<Filtered> {
        let mut filtered = Filtered {
            matcher,
            own: Vec::new(),
            sums: Vec::new(),
            worked_out: 0,
        };
        let everything = Changed {
            folders: Vec::new(),
            below: vec![tree.root()],
        };
        filtered.follow(tree, &everything, most).then_some(filtered)
    }

    /// Puts in the folders of `order`, a subtree top down with each one's
    /// parent's place in `parents`, their own files' sums `own`: each
    /// folder's sums added up from the bottom.
    fn put(&mut self, tree: &Tree, order: &[DirId], parents: &[u32], within: &[Within], mut own: Vec<Sums>) {
        for (i, &d) in order.iter().enumerate() {
            if !within[i].excluded && tree.flags(d).contains(tss_tree::DirFlags::FOLDED) {
                own[i].folded = 1;
            }
        }
        // Children come after their parents, so going backwards each
        // folder is complete before it is added to its parent.
        let mut sums = own.clone();
        for i in (1..order.len()).rev() {
            let s = sums[i];
            sums[parents[i] as usize].add(s);
        }
        self.grow(tree);
        for (i, &d) in order.iter().enumerate() {
            self.own[d.index()] = own[i];
            self.sums[d.index()] = sums[i];
        }
        self.worked_out += order.len() as u64;
    }

    /// Room for every folder `tree` has room for.
    fn grow(&mut self, tree: &Tree) {
        let n = tree.dir_capacity().max(self.sums.len());
        self.own.resize(n, Sums::default());
        self.sums.resize(n, Sums::default());
    }

    /// Brings the view up to date with `changed`, the folders of `tree`
    /// changed since it was: each folder's own files are tested again, or a
    /// new folder's whole subtree, and the sums above each are moved by the
    /// difference, so the work is in proportion to what changed. False,
    /// changing nothing, if that would test more than `most` entries: then
    /// the view is to be worked out afresh, away from whoever is waiting.
    pub fn follow(&mut self, tree: &Tree, changed: &Changed, most: u64) -> bool {
        // Each folder still in the tree once, a subtree over its own files;
        // deepest first, so a folder's sums take in those below it already
        // brought up to date.
        let mut work: HashMap<DirId, bool> = HashMap::new();
        for &d in changed.folders.iter().filter(|&&d| tree.is_live(d)) {
            work.entry(d).or_insert(false);
        }
        for &d in changed.below.iter().filter(|&&d| tree.is_live(d)) {
            work.insert(d, true);
        }
        let cost: u64 = work
            .iter()
            .map(|(&d, &below)| match below {
                true => tree.totals(d).items,
                false => tree.file_count(d) as u64,
            })
            .sum();
        if cost > most {
            return false;
        }
        let mut work: Vec<(usize, DirId, bool)> = work
            .into_iter()
            .map(|(d, below)| (ancestors(tree, d).count(), d, below))
            .collect();
        work.sort_unstable_by(|a, b| b.cmp(a));
        self.grow(tree);
        for (_, d, below) in work {
            let then = self.sums[d.index()];
            let within = self.within(tree, d);
            if below {
                let (order, parents) = top_down(tree, d);
                let within = within_alone(tree, &self.matcher, &order, &parents, within);
                let own = order
                    .iter()
                    .zip(&within)
                    .map(|(&f, &w)| self.own_files(tree, f, w))
                    .collect();
                self.put(tree, &order, &parents, &within, own);
            } else {
                let mut own = self.own_files(tree, d, within);
                if !within.excluded && tree.flags(d).contains(tss_tree::DirFlags::FOLDED) {
                    own.folded = 1;
                }
                self.own[d.index()] = own;
                self.sums[d.index()] = self.with_folders(tree, d);
                self.worked_out += 1;
            }
            let now = self.sums[d.index()];
            for a in ancestors(tree, d).skip(1) {
                let above = self.sums[a.index()].moved(then, now, || self.with_folders(tree, a).newest());
                self.sums[a.index()] = above;
            }
        }
        true
    }

    /// `dir`'s own files' sums and those of its folders, as they stand, added
    /// up.
    fn with_folders(&self, tree: &Tree, dir: DirId) -> Sums {
        tree.children(dir).fold(self.own[dir.index()], |mut s, c| {
            s.add(self.sums(c));
            s
        })
    }

    /// What the folders above `dir`, and `dir` itself, say of its files.
    fn within(&self, tree: &Tree, dir: DirId) -> Within {
        if !self.matcher.has_folders() {
            return Within::default();
        }
        let mut chain: Vec<DirId> = ancestors(tree, dir).collect();
        chain.pop(); // The root's name is the path scanned, not a folder's name.
        chain.iter().rev().fold(Within::default(), |w, &d| {
            w.and(self.matcher.folder(tree.name(d), || path_below_root(tree, d)))
        })
    }

    /// What the filter keeps of `dir`'s own files, `within` saying what the
    /// folders above it do.
    fn own_files(&self, tree: &Tree, dir: DirId, within: Within) -> Sums {
        if within.excluded {
            return Sums::default();
        }
        let path = self
            .matcher
            .needs_paths()
            .then(|| FolderPath::of(&path_below_root(tree, dir)));
        let n = tree.file_count(dir) as u32;
        files_kept(tree, &self.matcher, dir, 0..n, within, path.as_ref())
    }

    /// Folders whose sums were worked out, over this view's life.
    pub fn worked_out(&self) -> u64 {
        self.worked_out
    }

    /// What the filter keeps at and below `dir`.
    pub fn sums(&self, dir: DirId) -> Sums {
        self.sums.get(dir.index()).copied().unwrap_or_default()
    }

    /// The filter's test for `dir`'s files.
    pub fn in_dir(&self, tree: &Tree, dir: DirId) -> InDir<'_> {
        self.matcher.in_dir(tree, dir)
    }

    /// The filter, compiled: for work on another thread.
    pub fn matcher(&self) -> &Matcher {
        &self.matcher
    }
}

impl Matcher {
    /// The filter's test for `dir`'s files.
    pub fn in_dir(&self, tree: &Tree, dir: DirId) -> InDir<'_> {
        let mut chain: Vec<DirId> = ancestors(tree, dir).collect();
        chain.pop(); // The root's name is the path scanned, not a folder's name.
        chain.reverse();
        let mut within = Within::default();
        if self.has_folders() {
            for (k, &d) in chain.iter().enumerate() {
                let path = || join_names(tree, &chain[..=k]);
                within = within.and(self.folder(tree.name(d), path));
            }
        }
        InDir {
            matcher: self,
            within,
            path: self.needs_paths().then(|| FolderPath::of(&join_names(tree, &chain))),
        }
    }
}

/// A filter's test for the files of one folder.
#[derive(Debug)]
pub struct InDir<'a> {
    matcher: &'a Matcher,
    within: Within,
    path: Option<FolderPath>,
}

impl InDir<'_> {
    /// Whether the filter keeps `file`.
    pub fn keeps(&self, file: &File<'_>) -> bool {
        self.matcher.keeps(self.within, self.path.as_ref(), file)
    }
}

/// What `matcher` keeps of the files at `places` in folder `dir`, at
/// `path` below the root where it needs paths.
fn files_kept(
    tree: &Tree,
    matcher: &Matcher,
    dir: DirId,
    places: std::ops::Range<u32>,
    within: Within,
    path: Option<&FolderPath>,
) -> Sums {
    let mut s = Sums::default();
    if matcher.needs_names() {
        tree.for_each_file(dir, places, |f, name| {
            if matcher.keeps_stats(within, &f) && matcher.keeps_name(within, path, f.kind, name) {
                s.count(&f);
            }
        });
    } else {
        for f in tree.stats_at(dir, places) {
            if matcher.keeps_stats(within, &f) && matcher.keeps_name(within, path, f.kind, b"") {
                s.count(&f);
            }
        }
    }
    s
}

/// `dir` and every folder above it, up to the root.
pub(crate) fn ancestors(tree: &Tree, dir: DirId) -> impl Iterator<Item = DirId> + '_ {
    std::iter::successors(Some(dir), |&d| tree.parent(d))
}

/// Every folder of `tree` reached from `top`, each after its parent, with
/// the place of its parent in the same list.
fn top_down(tree: &Tree, top: DirId) -> (Vec<DirId>, Vec<u32>) {
    let mut order = vec![top];
    let mut parents = vec![0];
    let mut i = 0;
    while i < order.len() {
        let d = order[i];
        for c in tree.children(d) {
            order.push(c);
            parents.push(i as u32);
        }
        i += 1;
    }
    (order, parents)
}

/// What the folders above each in `order` say of the files below them,
/// `top` what is said of the first; every core at once.
fn within(tree: &Tree, matcher: &Matcher, order: &[DirId], parents: &[u32], top: Within) -> Vec<Within> {
    if !matcher.has_folders() {
        return vec![top; order.len()];
    }
    let mut out: Vec<Within> = order
        .par_iter()
        .enumerate()
        .map(|(i, &d)| match i {
            0 => top,
            _ => matcher.folder(tree.name(d), || path_below_root(tree, d)),
        })
        .collect();
    for i in 1..order.len() {
        out[i] = out[parents[i] as usize].and(out[i]);
    }
    out
}

/// As [`within`], on the calling thread alone: for a few folders, where
/// waiting on the other cores could take longer than the work.
fn within_alone(tree: &Tree, matcher: &Matcher, order: &[DirId], parents: &[u32], top: Within) -> Vec<Within> {
    let mut out = vec![top; order.len()];
    if matcher.has_folders() {
        for i in 1..order.len() {
            let d = order[i];
            out[i] = out[parents[i] as usize].and(matcher.folder(tree.name(d), || path_below_root(tree, d)));
        }
    }
    out
}

/// `dir`'s path below the root, names joined by `/`; empty at the root.
fn path_below_root(tree: &Tree, dir: DirId) -> Vec<u8> {
    let mut chain: Vec<DirId> = ancestors(tree, dir).collect();
    chain.pop();
    chain.reverse();
    join_names(tree, &chain)
}

fn join_names(tree: &Tree, chain: &[DirId]) -> Vec<u8> {
    chain
        .iter()
        .fold(Vec::new(), |path, &d| crate::patterns::join(&path, tree.name(d)))
}
