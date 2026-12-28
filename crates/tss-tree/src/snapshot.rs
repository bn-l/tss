//! A finished tree as bytes, and back (plan, section 10.1): what a snapshot
//! holds. `tss-snapshot` wraps the sections in a file of its own, compressed
//! and checksummed; this module knows only the tree.
//!
//! Only the folders reachable from the root are written, renumbered
//! breadth first, so every folder's parent comes before it. The files are
//! written as the tree holds them, the whole arena, and their names as its
//! packed blocks (`names.rs`), so writing copies and reading checks, and
//! neither compresses a name: each folder says where its files start. What
//! can be worked out isn't written: which folders are a folder's children,
//! and what the hard links share. So a file read back can't make those
//! disagree with each other.
//!
//! **Every file read back is treated as hostile.** Each index is checked to
//! be in range, no two folders' files to overlap, each name a folder's file
//! has to be a single name, each record to decode, and each folder's totals
//! against what is in it: its item count exactly, and
//! its sizes to leave its own size at least zero once its folders, its
//! files and the hard links it shares are taken off. Anything wrong is an
//! [`Invalid`], never a panic.

use std::collections::HashMap;

use tss_scan::{DirId, Operation};

use crate::chunked::Chunked;
use crate::names::Names;
use crate::records::{DirFlags, DirRec, FileFlags, FileRec, NONE};
use crate::{Big, Link, LinkKey, Tree};

/// The version of the sections' layout, records included: a snapshot of
/// another is refused, not misread.
pub const LAYOUT: u32 = 3;

/// A folder's bytes in its section: parent, file count and newest time,
/// four bytes each; totals and inode, eight; device and flags, two; where
/// its files start, four.
const DIR_BYTES: usize = 3 * 4 + 4 * 8 + 2 * 2 + 4;

/// The longest single component name: accommodates Windows 255 UTF-16 units
/// encoded as WTF-8 (up to 765 bytes) while bounding hostile inputs.
const NAME_MAX: usize = 1024;

/// Maximum folder nesting depth accepted when reading a snapshot, preventing
/// quadratic ancestor walks on crafted chains.
const MAX_DEPTH: u32 = 32_768;

/// The flags a finished folder may carry.
const FINISHED: u16 = DirFlags::UNREADABLE.bits()
    | DirFlags::ERROR_BELOW.bits()
    | DirFlags::LISTED.bits()
    | DirFlags::OTHER_FS.bits()
    | DirFlags::EXCLUDED.bits()
    | DirFlags::FIRMLINK.bits()
    | DirFlags::FOLDED.bits();

/// A tree as byte sections, each for compressing on its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sections {
    /// Each folder: parent, file count, newest time, totals, inode, device
    /// and flags.
    pub dirs: Vec<u8>,
    /// Each folder's name, the root's its path.
    pub dir_names: Vec<u8>,
    /// Every file record of the arena, in its order.
    pub files: Vec<u8>,
    /// Their names, as the tree's packed blocks.
    pub file_names: Vec<u8>,
    /// Devices, oversized files, hard links, errors, and the count of
    /// entries that vanished during the scan.
    pub rest: Vec<u8>,
}

/// Why sections couldn't be read back as a tree.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{}", tss_strings::fill(tss_strings::STRINGS.snapshot.invalid, &[("what", .0)]))]
pub struct Invalid(pub &'static str);

impl Tree {
    /// Whether [`Tree::to_sections`] can give it as it stands: nothing in it
    /// is being scanned, or read again and still to be put in.
    pub fn is_whole(&self) -> bool {
        !self.dirs[0].flags.contains(DirFlags::SCANNING) && self.staging.is_empty()
    }

    /// The tree as sections; none while it is still being scanned.
    pub fn to_sections(&self) -> Option<Sections> {
        if !self.is_whole() {
            return None;
        }
        let top = DirId::ROOT;
        // Reachable folders, breadth first, and each one's new number.
        let order = self.top_down(top);
        if order.is_empty() {
            return None;
        }
        let mut new = vec![NONE; self.dirs.len()];
        for (i, &d) in order.iter().enumerate() {
            new[d.index()] = i as u32;
        }
        // The arena is written as it is, holes and all, unless a quarter or
        // more of it is holes, as in a tree opened from the saved scan of a
        // folder above it ([`Sections::part`]): then the folders' files are
        // copied into an arena of their own, in the order they lie in this
        // one, so each block of names is decompressed once. Folder by
        // folder, a block was decompressed again for most folders, as
        // folders far apart in the tree lie side by side in the arena.
        let part = (self.dead_files() * 4 >= self.files.len().max(1)).then(|| {
            let mut placed: Vec<usize> = (0..order.len())
                .filter(|&i| self.dirs[order[i].index()].files_len > 0)
                .collect();
            placed.sort_unstable_by_key(|&i| self.dirs[order[i].index()].files_start);
            let mut arena = crate::fold::Compacted::empty();
            let mut starts = vec![0; order.len()];
            for i in placed {
                let r = &self.dirs[order[i].index()];
                starts[i] = arena.copy(self, r.files_start, r.files_len);
            }
            (arena.into_arena(), starts)
        });
        let (files, file_names, big_map) = match &part {
            Some(((files, names, big), _)) => (files, names, big),
            None => (&self.files, &self.file_names, &self.big),
        };
        let root_name = self.path(top);
        let name_of = |d: DirId| {
            if d == top {
                &root_name[..]
            } else {
                self.dir_names.plain(self.dirs[d.index()].name_at)
            }
        };
        // Each section sized exactly first: grown as it filled, it held up
        // to twice its bytes, and while moving, its old copy too.
        let dir_names: usize = order.iter().map(|&d| named(name_of(d))).sum();
        let mut s = Sections {
            dirs: Vec::with_capacity(4 + order.len() * DIR_BYTES),
            dir_names: Vec::with_capacity(dir_names),
            files: Vec::with_capacity(files.len() * 16),
            file_names: file_names.snapshot(),
            rest: Vec::new(),
        };
        put_u32(&mut s.dirs, order.len() as u32);
        for (i, &d) in order.iter().enumerate() {
            let r = &self.dirs[d.index()];
            let parent = if d == top {
                NONE
            } else {
                r.parent().map_or(NONE, |p| new[p.index()])
            };
            let start = part.as_ref().map_or(r.files_start, |(_, starts)| starts[i]);
            put_u32(&mut s.dirs, parent);
            put_u32(&mut s.dirs, r.files_len);
            put_u32(&mut s.dirs, r.newest);
            put_u64(&mut s.dirs, r.allocated);
            put_u64(&mut s.dirs, r.apparent);
            put_u64(&mut s.dirs, r.items);
            put_u64(&mut s.dirs, r.inode);
            s.dirs.extend_from_slice(&r.device.to_le_bytes());
            s.dirs.extend_from_slice(&r.flags.bits().to_le_bytes());
            put_u32(&mut s.dirs, if r.files_len == 0 { 0 } else { start });
            put_name(&mut s.dir_names, name_of(d));
        }
        for place in 0..files.len() {
            let (lo, hi) = files[place].to_raw();
            put_u64(&mut s.files, lo);
            put_u64(&mut s.files, hi);
        }
        let mut big: Vec<(&u32, &Big)> = big_map.iter().collect();
        big.sort_unstable_by_key(|b| b.0);
        let rest = &mut s.rest;
        put_u32(rest, self.devices.len() as u32);
        for &d in &self.devices {
            put_u64(rest, d);
        }
        put_u32(rest, big.len() as u32);
        for (&at, b) in big {
            put_u32(rest, at);
            put_u64(rest, b.allocated);
            put_u64(rest, b.apparent);
            put_u64(rest, b.mtime as u64);
        }
        let links: Vec<_> = self
            .links
            .iter()
            .map(|(key, link)| {
                let entries: Vec<(u32, u64)> = self
                    .link_entries(key, link)
                    .map(|(d, h)| (new[d.index()], h))
                    .filter(|&(d, _)| d != NONE)
                    .collect();
                (key, link, entries)
            })
            .filter(|(_, _, entries)| !entries.is_empty())
            .collect();
        put_u32(rest, links.len() as u32);
        for ((device, inode), link, entries) in links {
            rest.extend_from_slice(&device.to_le_bytes());
            put_u64(rest, *inode);
            put_u64(rest, link.allocated);
            put_u64(rest, link.apparent);
            put_u32(rest, link.nlink);
            put_u32(rest, entries.len() as u32);
            for (d, h) in entries {
                put_u32(rest, d);
                put_u64(rest, h);
            }
        }
        let errors: Vec<_> = self.errors.iter().filter(|(d, _)| new[d.index()] != NONE).collect();
        put_u32(rest, errors.len() as u32);
        for (d, (code, op)) in errors {
            put_u32(rest, new[d.index()]);
            put_u32(rest, *code as u32);
            rest.push(match op {
                Operation::Open => 0,
                Operation::List => 1,
                Operation::Stat => 2,
            });
        }
        put_u64(rest, self.vanished);
        Some(s)
    }

    /// The tree `s` holds, once every part of it is checked.
    ///
    /// # Errors
    ///
    /// The first thing found wrong.
    pub fn from_sections(s: &Sections) -> Result<Tree, Invalid> {
        let mut rest = Reader(&s.rest);
        let devices = read_devices(&mut rest)?;
        let (dirs, dir_names) = read_folders(s, devices.len())?;
        let n = dirs.len();

        // Files: the arena's records, and each folder's place in it, no two
        // folders' files overlapping.
        if !s.files.len().is_multiple_of(16) {
            return Err(Invalid("the files don't match the folders' counts"));
        }
        let start = (s.files.len() / 16) as u64;
        if start >= u64::from(NONE) {
            return Err(Invalid("too many files"));
        }
        let mut ranges: Vec<(u32, u32, DirId)> = (0..n)
            .filter(|&i| dirs[i].files_len > 0)
            .map(|i| (dirs[i].files_start, dirs[i].files_len, DirId(i as u32)))
            .collect();
        ranges.sort_unstable();
        let mut end = 0u64;
        let mut live = vec![0u64; (start as usize).div_ceil(64)];
        for &(from, len, _) in &ranges {
            let to = u64::from(from) + u64::from(len);
            if u64::from(from) < end || to > start {
                return Err(Invalid("the files don't match the folders' counts"));
            }
            end = to;
            (from..to as u32).for_each(|p| live[p as usize / 64] |= 1 << (p % 64));
        }
        let mut files: Chunked<FileRec, { crate::ARENA_CHUNK }> = Chunked::default();
        let mut r = Reader(&s.files);
        let mut overflowing = 0usize;
        for _ in 0..start {
            let rec = FileRec::from_raw(r.u64()?, r.u64()?).ok_or(Invalid("a file record that doesn't decode"))?;
            overflowing += usize::from(rec.flags().contains(FileFlags::OVERFLOW));
            files.push(rec);
        }
        // Their names: a folder's files must each have one name; the
        // arena's holes, never shown, may have any.
        let file_names = Names::from_snapshot(&s.file_names, |i, name| {
            if u64::from(i) >= start {
                return Err(Invalid("the files don't match the folders' counts"));
            }
            if live[i as usize / 64] & (1 << (i % 64)) == 0 {
                return if name.len() > NAME_MAX {
                    Err(Invalid("a name that isn't one name"))
                } else {
                    Ok(())
                };
            }
            single_name(name)
        })?;
        if u64::from(file_names.len()) != start {
            return Err(Invalid("the files don't match the folders' counts"));
        }

        // Oversized files' values.
        let mut big = HashMap::new();
        for _ in 0..rest.count(28)? {
            let at = rest.u32()?;
            let b = Big {
                allocated: rest.u64()?,
                apparent: rest.u64()?,
                mtime: rest.u64()? as i64,
            };
            let ok = (at as u64) < start && files[at as usize].flags().contains(FileFlags::OVERFLOW);
            if !ok || big.insert(at, b).is_some() {
                return Err(Invalid("an oversized file's values for another file"));
            }
        }
        if big.len() != overflowing {
            return Err(Invalid("an oversized file without its values"));
        }

        // Hard links.
        let mut links = HashMap::new();
        let mut more_names: HashMap<LinkKey, Vec<(DirId, u64)>> = HashMap::new();
        for _ in 0..rest.count(46)? {
            let key = (rest.u16()?, rest.u64()?);
            let link = Link {
                allocated: rest.u64()?,
                apparent: rest.u64()?,
                name_hashes: [0; 2],
                nlink: rest.u32()?,
                dirs: [NONE; 2],
            };
            let entries: Vec<(u32, u64)> = (0..rest.count(12)?)
                .map(|_| Ok((rest.u32()?, rest.u64()?)))
                .collect::<Result<_, _>>()?;
            if usize::from(key.0) >= devices.len()
                || entries.is_empty()
                || entries.iter().any(|&(d, _)| d as usize >= n)
            {
                return Err(Invalid("a hard link on an unknown device or in an unknown folder"));
            }
            let link = Link {
                dirs: [entries[0].0, entries.get(1).map_or(NONE, |e| e.0)],
                name_hashes: [entries[0].1, entries.get(1).map_or(0, |e| e.1)],
                ..link
            };
            if entries.len() > 2 {
                more_names.insert(key, entries[2..].iter().map(|&(d, h)| (DirId(d), h)).collect());
            }
            if links.insert(key, link).is_some() {
                return Err(Invalid("a hard link twice"));
            }
        }

        // Errors.
        let mut errors = std::collections::BTreeMap::new();
        for _ in 0..rest.count(9)? {
            let dir = rest.u32()?;
            let code = rest.u32()? as i32;
            let op = match rest.u8()? {
                0 => Operation::Open,
                1 => Operation::List,
                2 => Operation::Stat,
                _ => return Err(Invalid("an unknown operation")),
            };
            if dir as usize >= n {
                return Err(Invalid("an error in an unknown folder"));
            }
            errors.insert(DirId(dir), (code, op));
        }
        let vanished = rest.u64()?;
        rest.end()?;

        let mut close_order = Chunked::default();
        for (from, _, d) in ranges {
            close_order.push((from, d));
        }
        let mut tree = Tree::with_folders(dirs, dir_names, devices);
        tree.files = files;
        tree.file_names = file_names;
        tree.big = big.into();
        tree.links = links.into();
        tree.more_names = more_names.into();
        tree.errors = errors.into();
        tree.close_order = close_order;
        tree.vanished = vanished;
        tree.live_files = tree.files.len() as u64 - tree.dead_files_counted() as u64;
        tree.keep_own_sizes();
        tree.check_totals()?;
        tree.finish();
        Ok(tree)
    }

    /// The folders of the tree `s` holds, each with its totals, and none of
    /// their files: what a saved scan shows while its files are read in.
    /// The folders are checked as [`Tree::from_sections`] checks them, and
    /// numbered as it numbers them.
    ///
    /// # Errors
    ///
    /// The first thing found wrong with the folders.
    pub fn outline(s: &Sections) -> Result<Tree, Invalid> {
        let devices = read_devices(&mut Reader(&s.rest))?;
        let (mut dirs, dir_names) = read_folders(s, devices.len())?;
        for i in 0..dirs.len() {
            dirs[i].files_len = 0;
            dirs[i].files_start = 0;
        }
        let mut tree = Tree::with_folders(dirs, dir_names, devices);
        tree.keep_own_sizes();
        tree.finish();
        Ok(tree)
    }

    /// A finished tree of the folders `dirs`, named by `dir_names`, on
    /// `devices`, holding nothing else yet.
    fn with_folders(dirs: Chunked<DirRec, 16_384>, dir_names: Names, devices: Vec<u64>) -> Tree {
        let n = dirs.len();
        let mut live = vec![u64::MAX; n.div_ceil(64)];
        if !n.is_multiple_of(64) {
            *live.last_mut().expect("non-empty") = (1u64 << (n % 64)) - 1;
        }
        let device_map = if devices.len() > 16 {
            devices.iter().enumerate().map(|(i, &d)| (d, i as u16)).collect()
        } else {
            HashMap::new()
        };
        Tree {
            dirs,
            live,
            files: Chunked::default(),
            file_names: Names::packed(),
            dir_names,
            big: Default::default(),
            staging: HashMap::new(),
            closing: HashMap::new(),
            pending: HashMap::new(),
            links: Default::default(),
            more_names: Default::default(),
            devices,
            device_map,
            errors: Default::default(),
            close_order: Chunked::default(),
            shared: imbl::HashMap::new(),
            named_in: imbl::HashMap::new(),
            held: imbl::HashMap::new(),
            most_names: 0,
            vanished: 0,
            own: Chunked::default(),
            live_files: 0,
            met: Default::default(),
        }
    }

    /// Each folder's own sizes, kept: what is left of its totals once its
    /// folders and what it shares are taken off.
    fn keep_own_sizes(&mut self) {
        for (i, own) in self.own_sizes().into_iter().enumerate() {
            self.keep_own(DirId(i as u32), own);
        }
    }

    /// Checks every folder's totals against what is in it: its items
    /// exactly; its sizes to leave its own at least zero.
    fn check_totals(&self) -> Result<(), Invalid> {
        let own = self.own();
        for (i, (allocated, apparent)) in own.into_iter().enumerate() {
            let d = DirId(i as u32);
            let r = &self.dirs[i];
            let mut items = u128::from(r.files_len);
            let mut newest = 0u32;
            for c in self.children(d) {
                let cr = &self.dirs[c.index()];
                items += 1 + u128::from(cr.items);
                newest = newest.max(cr.newest);
            }
            for f in self.stats_at(d, 0..r.files_len) {
                newest = newest.max(crate::clamp_time(f.mtime));
            }
            // A folded folder keeps its count, not what it counted.
            let folded = r.flags.contains(DirFlags::FOLDED) && r.files_len == 0 && r.first_child == NONE;
            if items != u128::from(r.items) && !folded {
                return Err(Invalid("a folder's item count disagrees with what is in it"));
            }
            if allocated < 0 || apparent < 0 {
                return Err(Invalid("a folder's sizes are less than what is in it"));
            }
            if r.newest < newest {
                return Err(Invalid("a folder older than what is in it"));
            }
        }
        Ok(())
    }
}

/// Refuses anything but one name: empty, `.`, `..`, too long, or holding a
/// separator or NUL would put the tree's paths somewhere else.
/// The devices the rest section starts with, read off `rest`.
fn read_devices(rest: &mut Reader<'_>) -> Result<Vec<u64>, Invalid> {
    let devices: Vec<u64> = (0..rest.count(8)?).map(|_| rest.u64()).collect::<Result<_, _>>()?;
    if devices.len() > usize::from(u16::MAX) + 1 {
        return Err(Invalid("too many devices"));
    }
    Ok(devices)
}

/// The folders `s` holds, each after its parent and linked to its
/// children, on one of `devices` devices, and their names: each checked.
fn read_folders(s: &Sections, devices: usize) -> Result<(Chunked<DirRec, 16_384>, Names), Invalid> {
    let mut r = Reader(&s.dirs);
    let n = r.count(DIR_BYTES)?;
    if n == 0 || n >= NONE as usize {
        return Err(Invalid("no root, or too many folders"));
    }
    let mut dirs: Chunked<DirRec, 16_384> = Chunked::default();
    let mut depths: Vec<u32> = Vec::with_capacity(n);
    let mut dir_names = Names::default();
    let mut names = Reader(&s.dir_names);
    for i in 0..n {
        let parent = r.u32()?;
        if (i == 0) != (parent == NONE) || (i > 0 && parent as usize >= i) {
            return Err(Invalid("a folder before its parent"));
        }
        let depth = if i == 0 { 0 } else { depths[parent as usize] + 1 };
        if depth > MAX_DEPTH {
            return Err(Invalid("folders nested too deeply"));
        }
        depths.push(depth);
        let rec = DirRec {
            parent,
            files_len: r.u32()?,
            name_at: i as u32,
            newest: r.u32()?,
            allocated: r.u64()?,
            apparent: r.u64()?,
            items: r.u64()?,
            inode: r.u64()?,
            device: r.u16()?,
            flags: DirFlags::from_bits(r.u16()?),
            files_start: r.u32()?,
            version: 1,
            ..DirRec::EMPTY
        };
        if rec.flags.bits() & !FINISHED != 0 || !rec.flags.contains(DirFlags::LISTED) {
            return Err(Invalid("a folder not finished, or with unknown flags"));
        }
        if rec.flags.contains(DirFlags::FOLDED) && (i == 0 || rec.files_len > 0) {
            return Err(Invalid("a folder folded while holding contents or at the root"));
        }
        if usize::from(rec.device) >= devices {
            return Err(Invalid("a folder on an unknown device"));
        }
        let name = names.bytes()?;
        if i > 0 {
            single_name(name)?;
        } else if name.is_empty() || name.len() > crate::names::MAX_NAME_LEN {
            return Err(Invalid("the root's path"));
        }
        dir_names.push(name);
        dirs.push(rec);
    }
    r.end()?;
    names.end()?;
    // Each folder's children, worked out from the parents.
    for i in (1..n).rev() {
        let p = dirs[i].parent as usize;
        if dirs[p].flags.contains(DirFlags::FOLDED) {
            return Err(Invalid("a folder folded while holding contents or at the root"));
        }
        dirs[i].next_sibling = dirs[p].first_child;
        dirs[p].first_child = i as u32;
    }
    Ok((dirs, dir_names))
}

impl Sections {
    /// The part of the tree these sections hold from the folder at `below`,
    /// the names of the folders down to it from the root, as the sections of
    /// a tree of its own with that folder at its root, named `name`: what a
    /// scan of that folder finds, so it can open from the saved scan of a
    /// folder above it without that tree being built. Its folders are
    /// numbered breadth first, as [`Tree::to_sections`] numbers them. The
    /// arena, files and names, is kept whole, so nothing is copied or
    /// compressed again: the rest of the tree's files are holes in it, which
    /// a snapshot written of the part leaves out.
    ///
    /// None if no folder is there, or it wasn't read whole: folded,
    /// unreadable, or not entered.
    ///
    /// # Errors
    ///
    /// What is found wrong with the folders, the hard links or the errors
    /// on the way; reading the part back checks the rest, as it checks any
    /// snapshot.
    pub fn part<'a>(self, below: impl IntoIterator<Item = &'a [u8]>, name: &[u8]) -> Result<Option<Sections>, Invalid> {
        // Each folder's record and name, as written; each one's children,
        // in the order reading them back links them.
        let mut r = Reader(&self.dirs);
        let n = r.count(DIR_BYTES)?;
        if n == 0 || n >= NONE as usize {
            return Err(Invalid("no root, or too many folders"));
        }
        let records = r.take(n * DIR_BYTES)?;
        r.end()?;
        let record = |i: usize| &records[i * DIR_BYTES..(i + 1) * DIR_BYTES];
        let u32_at = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"));
        let mut names = Reader(&self.dir_names);
        let names: Vec<&[u8]> = (0..n).map(|_| names.bytes()).collect::<Result<_, _>>()?;
        let (mut first, mut next) = (vec![NONE; n], vec![NONE; n]);
        for i in (1..n).rev() {
            let p = u32_at(record(i), 0) as usize;
            if p >= i {
                return Err(Invalid("a folder before its parent"));
            }
            next[i] = first[p];
            first[p] = i as u32;
        }
        let children = |d: usize| {
            std::iter::successors(Some(first[d]).filter(|&c| c != NONE), |&c| {
                Some(next[c as usize]).filter(|&c| c != NONE)
            })
        };
        let mut top = 0usize;
        for step in below {
            match children(top).find(|&c| names[c as usize] == step) {
                Some(c) => top = c as usize,
                None => return Ok(None),
            }
        }
        // As `Tree::sections_from` refuses a folder not read whole.
        let unread =
            DirFlags::FOLDED | DirFlags::UNREADABLE | DirFlags::OTHER_FS | DirFlags::EXCLUDED | DirFlags::FIRMLINK;
        let flags = DirFlags::from_bits(u16::from_le_bytes([record(top)[46], record(top)[47]]));
        if top != 0 && flags.intersects(unread) {
            return Ok(None);
        }

        // The part's folders, breadth first, each one's new number.
        let mut order = vec![top as u32];
        let mut at = 0;
        while let Some(&d) = order.get(at) {
            order.extend(children(d as usize));
            at += 1;
        }
        let mut new = vec![NONE; n];
        for (i, &d) in order.iter().enumerate() {
            new[d as usize] = i as u32;
        }
        let mut dirs = Vec::with_capacity(4 + order.len() * DIR_BYTES);
        let mut dir_names =
            Vec::with_capacity(named(name) + order.iter().map(|&d| named(names[d as usize])).sum::<usize>());
        put_u32(&mut dirs, order.len() as u32);
        for &d in &order {
            let rec = record(d as usize);
            let parent = if d as usize == top {
                NONE
            } else {
                new[u32_at(rec, 0) as usize]
            };
            put_u32(&mut dirs, parent);
            dirs.extend_from_slice(&rec[4..]);
            put_name(&mut dir_names, if d as usize == top { name } else { names[d as usize] });
        }

        // The rest: the devices and oversized files' values as they are, as
        // the arena is; the hard links and errors of the part's folders.
        let mut rest = Reader(&self.rest);
        let mut out = Vec::with_capacity(self.rest.len());
        let devices = rest.count(8)?;
        out.extend_from_slice(&self.rest[..4 + devices * 8]);
        rest.take(devices * 8)?;
        let big = rest.count(28)?;
        put_u32(&mut out, big as u32);
        out.extend_from_slice(rest.take(big * 28)?);
        let links = rest.count(46)?;
        let mut kept = Vec::new();
        let mut linked = 0u32;
        for _ in 0..links {
            // Its device, inode, sizes and name count; then its names.
            let head = rest.take(30)?;
            let entries = rest.count(12)?;
            let mut part = Vec::new();
            for _ in 0..entries {
                let (dir, hash) = (rest.u32()?, rest.u64()?);
                match new.get(dir as usize) {
                    None => return Err(Invalid("a hard link on an unknown device or in an unknown folder")),
                    Some(&d) if d != NONE => part.push((d, hash)),
                    Some(_) => {}
                }
            }
            if !part.is_empty() {
                linked += 1;
                kept.extend_from_slice(head);
                put_u32(&mut kept, part.len() as u32);
                for (d, h) in part {
                    put_u32(&mut kept, d);
                    put_u64(&mut kept, h);
                }
            }
        }
        put_u32(&mut out, linked);
        out.extend_from_slice(&kept);
        let errors = rest.count(9)?;
        let mut kept = Vec::new();
        for _ in 0..errors {
            let error = rest.take(9)?;
            match new.get(u32_at(error, 0) as usize) {
                None => return Err(Invalid("an error in an unknown folder")),
                Some(&d) if d != NONE => {
                    put_u32(&mut kept, d);
                    kept.extend_from_slice(&error[4..]);
                }
                Some(_) => {}
            }
        }
        put_u32(&mut out, (kept.len() / 9) as u32);
        out.extend_from_slice(&kept);
        rest.u64()?;
        rest.end()?;
        // Entries that went mid-scan were counted for the whole scan.
        put_u64(&mut out, 0);
        Ok(Some(Sections {
            dirs,
            dir_names,
            files: self.files,
            file_names: self.file_names,
            rest: out,
        }))
    }
}

fn single_name(name: &[u8]) -> Result<(), Invalid> {
    if tss_scan::names::is_valid_single_name(name, NAME_MAX) {
        Ok(())
    } else {
        Err(Invalid("a name that isn't one name"))
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// The bytes [`put_name`] writes for `name`.
fn named(name: &[u8]) -> usize {
    let mut len = name.len() >> 7;
    let mut head = 1;
    while len > 0 {
        head += 1;
        len >>= 7;
    }
    head + name.len()
}

/// A name after its length, as a LEB128 number.
fn put_name(out: &mut Vec<u8>, name: &[u8]) {
    let mut len = name.len();
    while len >= 0x80 {
        out.push((len as u8) | 0x80);
        len >>= 7;
    }
    out.push(len as u8);
    out.extend_from_slice(name);
}

/// Reads values off the front of a section, every read checked.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Invalid> {
        if self.0.len() < n {
            return Err(Invalid("a section ends early"));
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, Invalid> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, Invalid> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().expect("2 bytes")))
    }

    fn u32(&mut self) -> Result<u32, Invalid> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }

    fn u64(&mut self) -> Result<u64, Invalid> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8 bytes")))
    }

    /// A count of things at least `each` bytes long, which the rest of the
    /// section must have room for: so a hostile count can't ask for more
    /// memory than the file holds.
    fn count(&mut self, each: usize) -> Result<usize, Invalid> {
        let n = self.u32()? as usize;
        if n.saturating_mul(each) > self.0.len() {
            return Err(Invalid("a count larger than its section"));
        }
        Ok(n)
    }

    /// A name, after its LEB128 length.
    fn bytes(&mut self) -> Result<&'a [u8], Invalid> {
        let mut len = 0usize;
        for shift in (0..).step_by(7).take(3) {
            let b = self.u8()?;
            len |= usize::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return self.take(len);
            }
        }
        Err(Invalid("a name's length too long"))
    }

    fn end(&self) -> Result<(), Invalid> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Invalid("a section has more than it says"))
        }
    }
}

#[cfg(test)]
mod tests;
