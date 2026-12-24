//! What the search has found, kept by the folders it lies in, so following
//! the tree's changes costs what each change touches, never what was found
//! in all (PLAN_responsive-interface.md, section 3.1). On the 9 Dec run of
//! `/` the search found 58,000 groups, and each of the 11,744 folders the
//! watch read again walked every one of them, and every hash read: 400 s of
//! the interface thread in all, 2.8 s at worst.
//!
//! File groups are kept by their hash and folder groups by a number, in
//! maps a list being built shares at no cost; beside them, for each folder,
//! the file groups with a copy in it and the folder group it is a copy in.
//! A change to a folder looks up that folder, and the folders above it for
//! the folder groups holding it; a folder gone looks up those below it,
//! walking them or the folders found, whichever are fewer.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tss_duplicates::folders::Hashes;
use tss_duplicates::{Candidate, FolderGroup, Group};
use tss_scan::DirId;
use tss_tree::{FileKind, Tree};

use crate::model;

/// A folder group's number: kept as the group loses folders.
pub type FolderId = u32;

/// File groups by their hash.
pub type Files = imbl::HashMap<blake3::Hash, Arc<Group>>;

/// Folder groups by their number.
pub type Folders = imbl::HashMap<FolderId, Arc<FolderGroup>>;

/// A change that takes things off what was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Folder `dir`, in `parent`, gone, with everything in it: deleted, or
    /// gone from its parent's listing.
    Gone { dir: DirId, parent: Option<DirId> },
    /// A file deleted: its folder, and its name's hash ([`model::name_hash`]).
    File { dir: DirId, name: u64 },
    /// A folder read again: what was found in it, and the folders holding
    /// it, are no longer known to be copies.
    Changed(DirId),
    /// Replaced with hard links: files by folder and name, folders by id.
    /// They are no longer copies.
    Unlist {
        files: Vec<(DirId, Vec<u8>)>,
        folders: Vec<DirId>,
    },
}

/// What a change took off: copies of files from their groups, and folders
/// from theirs. The list takes the same off its lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Taken {
    /// Each copy by its group's hash, its folder and its name.
    pub files: Vec<(blake3::Hash, DirId, Vec<u8>)>,
    pub folders: Vec<DirId>,
}

impl Taken {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.folders.is_empty()
    }
}

/// Folder groups as matched on a worker, numbered and found from their
/// folders there, with the hashes they were matched by.
#[derive(Debug, Default)]
pub struct Matched {
    folders: Folders,
    folder_at: HashMap<DirId, FolderId>,
    hashes: Hashes,
}

impl Matched {
    pub fn new(groups: Vec<FolderGroup>, hashes: Hashes) -> Matched {
        let mut m = Matched {
            hashes,
            ..Matched::default()
        };
        for (id, g) in (0..).zip(groups) {
            m.folder_at.extend(g.dirs.iter().map(|&d| (d, id)));
            m.folders.insert(id, Arc::new(g));
        }
        m
    }
}

/// What a file is, how long, and when last modified: the same, it is taken
/// to be as it was. What acts on a copy checks it again first.
type AsIs = (FileKind, u64, i64);

fn as_is(c: &Candidate) -> AsIs {
    (FileKind::File, c.size, c.mtime)
}

/// Each file in folder `dir`, by name.
fn files_in(tree: &Tree, dir: DirId) -> HashMap<Vec<u8>, AsIs> {
    tree.files_at(dir, 0..tree.file_count(dir) as u32)
        .map(|f| (f.name.to_vec(), (f.kind, f.apparent, f.mtime)))
        .collect()
}

/// Whether folder `a` of the tree `was` and `b` of `now` hold the same
/// files, by name, length and time, and folders that do, all the way down.
fn alike(was: &Tree, a: DirId, now: &Tree, b: DirId) -> bool {
    let mut left = vec![(a, b)];
    while let Some((a, b)) = left.pop() {
        if files_in(was, a) != files_in(now, b) {
            return false;
        }
        let mut theirs: HashMap<&[u8], DirId> = now.children(b).map(|c| (now.name(c), c)).collect();
        for c in was.children(a) {
            let Some(d) = theirs.remove(was.name(c)) else {
                return false;
            };
            left.push((c, d));
        }
        if !theirs.is_empty() {
            return false;
        }
    }
    true
}

/// Groups of copies found, of files and of folders, each found from the
/// folders it lies in.
#[derive(Clone, Debug, Default)]
pub struct Results {
    files: Files,
    folders: Folders,
    /// Every file's hash read so far: with a worker while it matches
    /// folders ([`Results::take_hashes`]).
    pub hashes: Hashes,
    /// Each folder holding a copy of a file: the hashes of their groups.
    /// A group gone may still be named here, until the folder is looked up.
    file_at: HashMap<DirId, Vec<blake3::Hash>>,
    /// Each folder that is one of a group of copies: the group's number.
    folder_at: HashMap<DirId, FolderId>,
    /// What following changes has looked at: folders, groups and hashes.
    /// What a change cost, for the tests.
    pub examined: u64,
}

impl Results {
    /// The file groups, shared.
    pub fn files(&self) -> Files {
        self.files.clone()
    }

    /// The folder groups, shared.
    pub fn folders(&self) -> Folders {
        self.folders.clone()
    }

    /// How many groups of files, and of folders.
    pub fn counts(&self) -> (usize, usize) {
        (self.files.len(), self.folders.len())
    }

    /// Takes in file groups the readers found, and their hashes.
    pub fn add_groups(&mut self, groups: Vec<Group>) {
        for g in groups {
            for m in &g.members {
                self.hashes.insert(m.dir, m.name.clone(), g.hash);
            }
            self.add_group(g);
        }
    }

    /// Takes in one file group, found from each folder with a copy in it.
    fn add_group(&mut self, g: Group) {
        let mut dirs: Vec<DirId> = g.members.iter().map(|m| m.dir).collect();
        dirs.sort_unstable();
        dirs.dedup();
        for d in dirs {
            self.file_at.entry(d).or_default().push(g.hash);
        }
        self.files.insert(g.hash, Arc::new(g));
    }

    /// `files` and `folders`, found in the tree `was`, as `now` has them, a
    /// fresh scan of the same folder whose folders are `was`'s as `to`
    /// matches them: less each file gone, or of another length or time, and
    /// each folder with anything below it unlike, as those are no longer
    /// known to be copies. Without the files' hashes.
    pub fn onto(files: &Files, folders: &Folders, was: &Tree, now: &Tree, to: &HashMap<DirId, DirId>) -> Results {
        let mut out = Results::default();
        let mut there: HashMap<DirId, HashMap<Vec<u8>, AsIs>> = HashMap::new();
        for g in files.values() {
            let members: Vec<Candidate> = g
                .members
                .iter()
                .filter_map(|m| {
                    let dir = *to.get(&m.dir)?;
                    let files = there.entry(dir).or_insert_with(|| files_in(now, dir));
                    (files.get(&m.name) == Some(&as_is(m))).then(|| Candidate { dir, ..m.clone() })
                })
                .collect();
            if members.len() >= 2 {
                out.add_group(Group {
                    size: g.size,
                    hash: g.hash,
                    members,
                });
            }
        }
        let folders = folders
            .values()
            .map(|g| {
                let dirs = g.dirs.iter().filter_map(|&d| {
                    let n = *to.get(&d)?;
                    alike(was, d, now, n).then_some(n)
                });
                FolderGroup {
                    dirs: dirs.collect(),
                    allocated: g.allocated,
                    files: g.files,
                }
            })
            .filter(|g| g.dirs.len() >= 2)
            .collect();
        out.put_matched(Matched::new(folders, Hashes::default()));
        out
    }

    /// Takes in small files' hashes, of folders that may be copies.
    pub fn add_hashes(&mut self, hashed: Vec<(Candidate, blake3::Hash)>) {
        for (c, h) in hashed {
            self.hashes.insert(c.dir, c.name, h);
        }
    }

    /// The hashes, for a worker to match folders by; they come back with
    /// what it matched ([`Results::put_matched`]).
    pub fn take_hashes(&mut self) -> Hashes {
        std::mem::take(&mut self.hashes)
    }

    /// Takes in the folder groups matched, and the hashes back.
    pub fn put_matched(&mut self, matched: Matched) {
        self.folders = matched.folders;
        self.folder_at = matched.folder_at;
        self.hashes = matched.hashes;
    }

    /// Makes `edit`: takes off what it makes uncertain, and says what.
    pub fn apply(&mut self, tree: &Tree, edit: &Edit) -> Taken {
        let mut taken = Taken::default();
        match edit {
            Edit::Gone { dir, parent } => {
                for d in self.dirs_within(tree, *dir) {
                    self.take_files(d, |_| false, &mut taken);
                    self.take_folder(d, &mut taken);
                    self.examined += self.hashes.forget(d) as u64;
                }
                self.take_folders_from(tree, (*parent).or_else(|| tree.parent(*dir)), &mut taken);
            }
            Edit::File { dir, name } => {
                self.take_files(*dir, |c| model::name_hash(&c.name) != *name, &mut taken);
                self.take_folders_from(tree, Some(*dir), &mut taken);
            }
            Edit::Changed(dir) => {
                // A copy there as it was, its length and time the same, is
                // still a copy: a file beside it came or went, or it was
                // cloned in place, which keeps them. What acts on a copy
                // checks it again first.
                let as_was = if self.file_at.contains_key(dir) {
                    files_in(tree, *dir)
                } else {
                    HashMap::new()
                };
                self.take_files(*dir, |c| as_was.get(&c.name) == Some(&as_is(c)), &mut taken);
                self.take_folders_from(tree, Some(*dir), &mut taken);
                self.examined += self.hashes.forget(*dir) as u64;
            }
            Edit::Unlist { files, folders } => {
                for (dir, name) in files {
                    self.take_files(*dir, |c| c.name != *name, &mut taken);
                }
                for &d in folders {
                    self.take_folder(d, &mut taken);
                }
            }
        }
        taken
    }

    /// Every folder at or below `top` that something found lies in: found
    /// by walking the folders below it, or, where those outnumber the
    /// folders found, by asking of each of those. A folder taken out of the
    /// tree keeps its folders below, so either way works for one gone.
    pub fn dirs_within(&mut self, tree: &Tree, top: DirId) -> Vec<DirId> {
        let found = self.file_at.len() + self.folder_at.len() + self.hashes.folders();
        if (tree.totals(top).items as usize) < found {
            let (mut out, mut stack) = (Vec::new(), vec![top]);
            while let Some(d) = stack.pop() {
                self.examined += 1;
                stack.extend(tree.children(d));
                if self.file_at.contains_key(&d) || self.folder_at.contains_key(&d) || self.hashes.holds(d) {
                    out.push(d);
                }
            }
            return out;
        }
        self.examined += found as u64;
        let all: HashSet<DirId> = self
            .file_at
            .keys()
            .chain(self.folder_at.keys())
            .copied()
            .chain(self.hashes.dirs())
            .collect();
        all.into_iter().filter(|&d| tree.is_within(d, top)).collect()
    }

    /// Folders scanned again: each now known by its new id, or gone.
    pub fn rekey(&mut self, moved: &[(DirId, Option<DirId>)]) {
        for &(old, new) in moved.iter().filter(|(old, new)| Some(*old) != *new) {
            if let Some(hashes) = self.file_at.remove(&old) {
                for h in &hashes {
                    let Some(g) = self.files.get_mut(h) else {
                        continue;
                    };
                    let g = Arc::make_mut(g);
                    match new {
                        Some(n) => g.members.iter_mut().filter(|m| m.dir == old).for_each(|m| m.dir = n),
                        None => g.members.retain(|m| m.dir != old),
                    }
                    if g.members.len() < 2 {
                        self.files.remove(h);
                    }
                }
                if let Some(n) = new {
                    self.file_at.entry(n).or_default().extend(hashes);
                }
            }
            if let Some(id) = self.folder_at.remove(&old) {
                match new {
                    Some(n) => {
                        if let Some(g) = self.folders.get_mut(&id) {
                            Arc::make_mut(g)
                                .dirs
                                .iter_mut()
                                .filter(|d| **d == old)
                                .for_each(|d| *d = n);
                            self.folder_at.insert(n, id);
                        }
                    }
                    None => self.leave_folder_group(id, old),
                }
            }
            match new {
                Some(n) => self.hashes.move_to(old, n),
                None => {
                    self.hashes.forget(old);
                }
            }
        }
    }

    /// Takes the copies in folder `dir` that `stays` doesn't keep off
    /// their groups, and a group left with one copy off what was found.
    fn take_files(&mut self, dir: DirId, stays: impl Fn(&Candidate) -> bool, taken: &mut Taken) {
        let Some(hashes) = self.file_at.get_mut(&dir) else {
            return;
        };
        let (files, examined) = (&mut self.files, &mut self.examined);
        hashes.retain(|h| {
            *examined += 1;
            let Some(g) = files.get_mut(h) else {
                return false;
            };
            let g = Arc::make_mut(g);
            let mut here = false;
            g.members.retain(|m| {
                if m.dir != dir {
                    return true;
                }
                if stays(m) {
                    here = true;
                    return true;
                }
                taken.files.push((*h, dir, m.name.clone()));
                false
            });
            if g.members.len() < 2 {
                files.remove(h);
            }
            here
        });
        if hashes.is_empty() {
            self.file_at.remove(&dir);
        }
    }

    /// Takes folder `dir` off the group of copies it is one of.
    fn take_folder(&mut self, dir: DirId, taken: &mut Taken) {
        self.examined += 1;
        if let Some(id) = self.folder_at.remove(&dir) {
            taken.folders.push(dir);
            self.leave_folder_group(id, dir);
        }
    }

    /// Folder `dir` leaves folder group `id`; a group left with one folder
    /// goes.
    fn leave_folder_group(&mut self, id: FolderId, dir: DirId) {
        let Some(g) = self.folders.get_mut(&id) else {
            return;
        };
        let g = Arc::make_mut(g);
        g.dirs.retain(|&d| d != dir);
        if g.dirs.len() < 2 {
            for d in &g.dirs {
                self.folder_at.remove(d);
            }
            self.folders.remove(&id);
        }
    }

    /// Takes each folder from `from` up to the root off the group of copies
    /// it is one of: something inside it changed.
    fn take_folders_from(&mut self, tree: &Tree, from: Option<DirId>, taken: &mut Taken) {
        let mut at = from;
        while let Some(d) = at {
            self.take_folder(d, taken);
            at = tree.parent(d);
        }
    }
}
