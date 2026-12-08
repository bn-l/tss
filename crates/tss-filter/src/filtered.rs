//! What a filter keeps of a tree, folder by folder (plan, section 5.7): a
//! separate array of sizes and counts, added up from the bottom, with
//! every core testing files at once. The tree itself is never touched.

use rayon::prelude::*;
use tss_tree::{DirId, File, Stats, Tree};

use crate::{Matcher, Within};

/// Files tested together, at most: a folder of ten million files is
/// shared out across the cores like many folders.
const CHUNK: u32 = 16_384;

/// The size and count of the files a filter keeps at and below a folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sums {
    pub allocated: u64,
    pub apparent: u64,
    pub files: u64,
    /// Folded folders at or below this folder (not excluded by a folder pattern).
    pub folded: u32,
}

impl Sums {
    pub(crate) fn add(&mut self, other: Sums) {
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
            folded: 0,
        });
    }
}

/// A filter's view of a tree: what it keeps of each folder, as the tree
/// stood when [`Filtered::new`] read it. Folders made since keep nothing
/// until it is made again.
#[derive(Debug)]
pub struct Filtered {
    matcher: Matcher,
    /// By folder id.
    sums: Vec<Sums>,
    /// Folders whose sums were worked out, over this view's life: what it
    /// has cost, for the tests that check a change costs in proportion.
    worked_out: u64,
}

impl Filtered {
    /// What `matcher` keeps of `tree`.
    pub fn new(tree: &Tree, matcher: Matcher) -> Filtered {
        let (order, parents) = top_down(tree);
        let within = within(tree, &matcher, &order, &parents);
        // Each folder's files, in pieces of at most CHUNK; none from a
        // folder an Exclude folder pattern takes out. Read for their names,
        // folders go in the order the tree stores their files, so each core
        // reads a run of blocks of names, each once; those being listed go
        // last.
        let needs_names = matcher.needs_names();
        let folders: Vec<usize> = if needs_names {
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
                let d = order[i];
                let path = needs_paths.then(|| path_below_root(tree, d));
                let mut s = Sums::default();
                if needs_names {
                    tree.for_each_file(d, start..end, |f, name| {
                        if matcher.keeps_stats(within[i], &f)
                            && matcher.keeps_name(within[i], path.as_deref(), f.kind, name)
                        {
                            s.count(&f);
                        }
                    });
                } else {
                    for f in tree.stats_at(d, start..end) {
                        if matcher.keeps_stats(within[i], &f)
                            && matcher.keeps_name(within[i], path.as_deref(), f.kind, b"")
                        {
                            s.count(&f);
                        }
                    }
                }
                (i, s)
            })
            .collect();
        let mut sums = vec![Sums::default(); order.len()];
        for (i, s) in found {
            sums[i].add(s);
        }
        for (i, &d) in order.iter().enumerate() {
            if !within[i].excluded && tree.flags(d).contains(tss_tree::DirFlags::FOLDED) {
                sums[i].folded = 1;
            }
        }
        // Children come after their parents, so going backwards each
        // folder is complete before it is added to its parent.
        for i in (1..order.len()).rev() {
            let s = sums[i];
            sums[parents[i] as usize].add(s);
        }
        let mut by_id = vec![Sums::default(); tree.dir_capacity()];
        for (i, &d) in order.iter().enumerate() {
            by_id[d.index()] = sums[i];
        }
        Filtered {
            matcher,
            sums: by_id,
            worked_out: order.len() as u64,
        }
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
        let mut chain: Vec<DirId> = std::iter::successors(Some(dir), |&d| tree.parent(d)).collect();
        chain.pop(); // The root's name is the path scanned, not a folder's name.
        chain.reverse();
        let mut within = Within::default();
        if self.matcher.has_folders() {
            for (k, &d) in chain.iter().enumerate() {
                let path = || join_names(tree, &chain[..=k]);
                within = within.and(self.matcher.folder(tree.name(d), path));
            }
        }
        InDir {
            matcher: &self.matcher,
            within,
            path: self.matcher.needs_paths().then(|| join_names(tree, &chain)),
        }
    }
}

/// A filter's test for the files of one folder.
#[derive(Debug)]
pub struct InDir<'a> {
    matcher: &'a Matcher,
    within: Within,
    path: Option<Vec<u8>>,
}

impl InDir<'_> {
    /// Whether the filter keeps `file`.
    pub fn keeps(&self, file: &File<'_>) -> bool {
        self.matcher.keeps(self.within, self.path.as_deref(), file)
    }
}

/// Every folder of `tree` reached from its root, each after its parent,
/// with the place of its parent in the same list.
fn top_down(tree: &Tree) -> (Vec<DirId>, Vec<u32>) {
    let mut order = vec![tree.root()];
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

/// What the folders above each in `order` say of the files below them.
fn within(tree: &Tree, matcher: &Matcher, order: &[DirId], parents: &[u32]) -> Vec<Within> {
    if !matcher.has_folders() {
        return vec![Within::default(); order.len()];
    }
    let mut out: Vec<Within> = order
        .par_iter()
        .enumerate()
        .map(|(i, &d)| match i {
            0 => Within::default(),
            _ => matcher.folder(tree.name(d), || path_below_root(tree, d)),
        })
        .collect();
    for i in 1..order.len() {
        out[i] = out[parents[i] as usize].and(out[i]);
    }
    out
}

/// `dir`'s path below the root, names joined by `/`; empty at the root.
fn path_below_root(tree: &Tree, dir: DirId) -> Vec<u8> {
    let mut chain: Vec<DirId> = std::iter::successors(Some(dir), |&d| tree.parent(d)).collect();
    chain.pop();
    chain.reverse();
    join_names(tree, &chain)
}

fn join_names(tree: &Tree, chain: &[DirId]) -> Vec<u8> {
    chain
        .iter()
        .fold(Vec::new(), |path, &d| crate::patterns::join(&path, tree.name(d)))
}
