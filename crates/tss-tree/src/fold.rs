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

use std::collections::{HashMap, HashSet};

use tss_scan::DirId;

use crate::Tree;
use crate::chunked::Chunked;
use crate::names::Names;
use crate::records::{DirFlags, NONE};

impl Tree {
    /// Folds finished folder `dir` to its record: false, changing nothing,
    /// if it is the root, isn't finished, or is folded already.
    pub fn fold(&mut self, dir: DirId) -> bool {
        let flags = self.dirs[dir.index()].flags;
        let open = flags.contains(DirFlags::SCANNING) || !flags.contains(DirFlags::LISTED);
        if dir == DirId::ROOT || open || flags.contains(DirFlags::FOLDED) || self.closing.contains_key(&dir) {
            return false;
        }
        let mut below = Vec::new();
        let mut stack: Vec<DirId> = self.children(dir).collect();
        while let Some(d) = stack.pop() {
            stack.extend(self.children(d));
            below.push(d);
        }
        let inside: HashSet<DirId> = below.iter().copied().chain([dir]).collect();
        // Names inside name the folded folder now; their file records are gone,
        // so clear their name hashes to 0.
        for link in self.links.values_mut() {
            for (slot, hash) in link.dirs.iter_mut().zip(&mut link.name_hashes) {
                if *slot != NONE && inside.contains(&DirId(*slot)) {
                    *slot = dir.0;
                    *hash = 0;
                }
            }
        }
        for names in self.more_names.values_mut() {
            for (d, hash) in names.iter_mut() {
                if inside.contains(d) {
                    *d = dir;
                    *hash = 0;
                }
            }
        }
        let gone: HashSet<DirId> = below.iter().copied().collect();
        self.errors.retain(|d, _| !gone.contains(d));
        self.shared.retain(|d, _| !gone.contains(d));
        for d in below {
            self.set_live(d, false);
            let r = &mut self.dirs[d.index()];
            r.parent = NONE;
            r.first_child = NONE;
            r.next_sibling = NONE;
            r.files_len = 0;
        }
        let r = &mut self.dirs[dir.index()];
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
        let mut live = 0usize;
        let mut stack = vec![DirId::ROOT];
        while let Some(d) = stack.pop() {
            stack.extend(self.children(d));
            live += self.dirs[d.index()].files_len as usize;
        }
        self.files.len().saturating_sub(live)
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
        let mut big = HashMap::new();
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
        self.files = files;
        self.file_names = names;
        self.big = big;
        self.close_order = order;
        true
    }
}
