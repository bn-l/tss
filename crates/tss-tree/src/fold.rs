//! The memory limit (plan, section 5.6): folding finished subtrees to their
//! folder's record, and compacting what that leaves.
//!
//! A folded folder keeps its totals, item count, newest time and error
//! flags, so every total stays exact; only browsing inside it is lost until
//! it is scanned again. Its files and everything below it leave the tree.
//! A file with several names, one of them inside, is still counted once:
//! its names inside now name the folded folder, so a name met later is
//! counted where the scan would have counted it.
//!
//! Folding leaves holes in the file arena and the file names. Compacting
//! moves each folder's files down over them and frees the rest; folders
//! keep their ids, and their files keep their order.

use std::collections::HashSet;

use tss_scan::DirId;

use crate::chunked::Chunked;
use crate::names::Names;
use crate::records::{DirFlags, FileFlags, FileRec, NONE};
use crate::{ARENA_CHUNK, BigMap, Tree};

/// A tree's file arena compacted, worked out from a clone of it on another
/// thread ([`Tree::compacted`]), to be taken in by the tree it came from
/// ([`Tree::put_compacted`]) (PLAN_responsive-interface.md, 3.7).
#[derive(Debug)]
pub struct Compacted {
    files: Chunked<FileRec, ARENA_CHUNK>,
    names: Names,
    big: BigMap,
    order: Chunked<(u32, DirId), 131_072>,
    /// Each folder moved: where its files were, and where they are now.
    moved: Vec<(DirId, u32, u32)>,
    /// How much of the close order it covers: a folder placed after that
    /// was placed since it was worked out.
    covered: usize,
}

impl Compacted {
    /// An arena of no files, to copy folders' files into.
    pub(crate) fn empty() -> Compacted {
        Compacted {
            files: Chunked::default(),
            names: Names::packed(),
            big: BigMap::new(),
            order: Chunked::default(),
            moved: Vec::new(),
            covered: 0,
        }
    }

    /// The copied files' records, names and oversized values.
    pub(crate) fn into_arena(self) -> (Chunked<FileRec, ARENA_CHUNK>, Names, BigMap) {
        (self.files, self.names, self.big)
    }

    /// Adds the `len` files from `start` of `tree`'s arena to the end:
    /// where they now start.
    pub(crate) fn copy(&mut self, tree: &Tree, start: u32, len: u32) -> u32 {
        let at = u32::try_from(self.files.len()).expect("fewer than 2^32 files");
        for (place, name) in (start..start + len).zip(tree.file_names.from(start)) {
            let rec = tree.files[place as usize];
            self.files.push(rec);
            self.names.push(&name);
            // Only a file too big for its record has values aside.
            if rec.flags().contains(FileFlags::OVERFLOW)
                && let Some(b) = tree.big.get(&place)
            {
                self.big.insert(at + (place - start), *b);
            }
        }
        at
    }
}

impl Tree {
    /// Folds finished folder `dir` to its record: false, changing nothing,
    /// if it is the root, isn't finished, or is folded already, or the files
    /// of a folder in it are being sorted elsewhere.
    pub fn fold(&mut self, dir: DirId) -> bool {
        let flags = self.dirs[dir.index()].flags;
        let open = flags.contains(DirFlags::SCANNING) || !flags.contains(DirFlags::LISTED);
        let sorting = self.closing.keys().any(|&d| self.is_live(d) && self.is_within(d, dir));
        if dir == DirId::ROOT || open || flags.contains(DirFlags::FOLDED) || sorting {
            return false;
        }
        let mut below = Vec::new();
        let mut stack: Vec<DirId> = self.children(dir).collect();
        while let Some(d) = stack.pop() {
            stack.extend(self.children(d));
            below.push(d);
        }
        let inside: HashSet<DirId> = below.iter().copied().chain([dir]).collect();
        // Names inside name the folded folder now; their file records are
        // gone, so their name hashes are cleared to 0. Only the files named
        // inside are touched, each weighed again around the change.
        let everywhere: Vec<DirId> = inside.iter().copied().collect();
        let keys = self.named_in_any(&everywhere);
        for &key in &keys {
            self.weigh_link(key, false);
            if let Some(link) = self.links.get_mut(&key) {
                for (slot, hash) in link.dirs.iter_mut().zip(&mut link.name_hashes) {
                    if *slot != NONE && inside.contains(&DirId(*slot)) {
                        *slot = dir.0;
                        *hash = 0;
                    }
                }
            }
            if let Some(names) = self.more_names.get_mut(&key) {
                for (d, hash) in names.iter_mut() {
                    if inside.contains(d) {
                        *d = dir;
                        *hash = 0;
                    }
                }
            }
            self.rehold(key);
            self.weigh_link(key, true);
        }
        for d in &below {
            self.named_in.remove(d);
        }
        for key in keys {
            self.index_name(dir, key);
        }
        let gone: HashSet<DirId> = below.iter().copied().collect();
        let errors: Vec<DirId> = self.errors.keys().filter(|d| gone.contains(d)).copied().collect();
        for d in errors {
            self.errors.remove(&d);
        }
        for d in below {
            self.set_live(d, false);
            let r = &mut self.dirs[d.index()];
            self.live_files -= u64::from(r.files_len);
            r.parent = NONE;
            r.first_child = NONE;
            r.next_sibling = NONE;
            r.files_len = 0;
        }
        let r = &mut self.dirs[dir.index()];
        self.live_files -= u64::from(r.files_len);
        r.first_child = NONE;
        r.files_len = 0;
        r.flags.insert(DirFlags::FOLDED);
        let mut at = Some(dir);
        while let Some(a) = at {
            let r = &mut self.dirs[a.index()];
            r.version = r.version.wrapping_add(1);
            at = r.parent();
        }
        true
    }

    /// File records no folder in the tree holds any more: what compacting
    /// would free, beside their names.
    pub fn dead_files(&self) -> usize {
        self.files.len() - self.live_files as usize
    }

    /// [`Tree::dead_files`], counted afresh from every folder in the tree:
    /// for the tests that check the count kept.
    pub fn dead_files_counted(&self) -> usize {
        let mut live = 0usize;
        let mut stack = vec![DirId::ROOT];
        while let Some(d) = stack.pop() {
            stack.extend(self.children(d));
            live += self.dirs[d.index()].files_len as usize;
        }
        self.files.len().saturating_sub(live)
    }

    /// The file arena compacted, as [`Tree::compact`] would leave it, worked
    /// out without changing the tree: on a clone, on another thread, for
    /// the tree it came from to take in. None while a folder's files are
    /// being sorted elsewhere.
    pub fn compacted(&self) -> Option<Compacted> {
        if !self.closing.is_empty() {
            return None;
        }
        let mut out = Compacted {
            covered: self.close_order.len(),
            ..Compacted::empty()
        };
        for i in 0..self.close_order.len() {
            let (start, d) = self.close_order[i];
            let r = self.dirs[d.index()];
            if !self.is_live(d) || r.files_len == 0 || r.files_start != start {
                continue;
            }
            let at = out.copy(self, start, r.files_len);
            out.order.push((at, d));
            out.moved.push((d, start, at));
        }
        Some(out)
    }

    /// Takes in `c`, this tree's arena compacted on a clone of it: each
    /// folder whose files haven't moved since points into it, and the files
    /// of each folder placed since are copied onto its end, so the work here
    /// is in proportion to what changed. False, changing nothing, while a
    /// folder's files are being sorted elsewhere.
    pub fn put_compacted(&mut self, mut c: Compacted) -> bool {
        if !self.closing.is_empty() {
            return false;
        }
        c.names.take_packer(&mut self.file_names);
        // A folder placed since starts past the arena as it was, so none of
        // its old places.
        for &(d, was, now) in &c.moved {
            let r = &mut self.dirs[d.index()];
            if r.files_start == was {
                r.files_start = now;
            }
        }
        for i in c.covered..self.close_order.len() {
            let (start, d) = self.close_order[i];
            let r = self.dirs[d.index()];
            if self.is_live(d) && r.files_len > 0 && r.files_start == start {
                let at = c.copy(self, start, r.files_len);
                c.order.push((at, d));
                self.dirs[d.index()].files_start = at;
            }
        }
        self.files = c.files;
        self.file_names = c.names;
        self.big = c.big;
        self.close_order = c.order;
        true
    }

    /// Moves every folder's files down over the holes folding and folders
    /// scanned again left, freeing each old chunk and name block as soon as
    /// its records are moved so compaction stays close to the memory limit.
    /// False, doing nothing, while a folder's files are being sorted elsewhere,
    /// as they will need the arena as it is.
    pub fn compact(&mut self) -> bool {
        if !self.closing.is_empty() {
            return false;
        }
        let mut old_files = std::mem::take(&mut self.files);
        let mut old_names = std::mem::replace(&mut self.file_names, Names::packed());
        let old_big = std::mem::take(&mut self.big);
        let old_order = std::mem::take(&mut self.close_order);

        let mut files = Chunked::default();
        let mut names = Names::packed();
        let mut big = crate::BigMap::new();
        let mut order = Chunked::default();
        for i in 0..old_order.len() {
            let (start, d) = old_order[i];
            if !self.is_live(d) {
                continue;
            }
            let r = self.dirs[d.index()];
            if r.files_len == 0 || r.files_start != start {
                continue;
            }
            let at = u32::try_from(files.len()).expect("fewer than 2^32 files");
            let end = start + r.files_len;
            let mut cur = start;
            while cur < end {
                let chunk_end = cur.saturating_add(crate::ARENA_CHUNK as u32).min(end);
                for (place, name) in (cur..chunk_end).zip(old_names.from(cur)) {
                    files.push(old_files[place as usize]);
                    names.push(&name);
                    if let Some(b) = old_big.get(&place) {
                        big.insert(at + (place - start), *b);
                    }
                }
                old_files.drop_chunks_before(chunk_end as usize);
                old_names.drop_blocks_before(chunk_end);
                cur = chunk_end;
            }
            self.dirs[d.index()].files_start = at;
            order.push((at, d));
        }
        names.take_packer(&mut old_names);
        self.files = files;
        self.file_names = names;
        self.big = big;
        self.close_order = order;
        true
    }
}
