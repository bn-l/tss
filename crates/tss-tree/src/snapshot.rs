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
    /// The tree as sections; none while it is still being scanned.
    pub fn to_sections(&self) -> Option<Sections> {
        self.sections_from(DirId::ROOT)
    }

    /// The part of the tree from folder `top` down, as the sections of a
    /// tree of its own with `top` at its root, named by its path: what a
    /// scan of that folder finds, so it can open from a scan of a folder
    /// above it. None while the tree is being scanned, or if `top` isn't in
    /// it or was folded, its contents gone. Reading the sections back
    /// checks the part as it checks any snapshot.
    pub fn sections_from(&self, top: DirId) -> Option<Sections> {
        if self.dirs[0].flags.contains(DirFlags::SCANNING) || !self.staging.is_empty() {
            return None;
        }
        // A folder not read whole is no scan of it: folded, unreadable, or
        // not entered, as another file system or a firmlink's target.
        let unread =
            DirFlags::FOLDED | DirFlags::UNREADABLE | DirFlags::OTHER_FS | DirFlags::EXCLUDED | DirFlags::FIRMLINK;
        if top.index() >= self.dirs.len() || (top != DirId::ROOT && self.dirs[top.index()].flags.intersects(unread)) {
            return None;
        }
        // Reachable folders, breadth first, and each one's new number.
        let order = self.top_down(top);
        if order.is_empty() {
            return None;
        }
        let mut new = vec![NONE; self.dirs.len()];
        for (i, &d) in order.iter().enumerate() {
            new[d.index()] = i as u32;
        }
        // The whole tree's arena is written as it is. A part's folders'
        // files are copied into an arena of their own, so the part holds
        // nothing of the rest of the tree.
        let part = (top != DirId::ROOT).then(|| {
            let mut arena = crate::fold::Compacted::empty();
            let starts: Vec<u32> = order
                .iter()
                .map(|&d| {
                    let r = &self.dirs[d.index()];
                    if r.files_len == 0 {
                        0
                    } else {
                        arena.copy(self, r.files_start, r.files_len)
                    }
                })
                .collect();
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
        // Entries that went mid-scan were counted for the whole scan, not
        // by folder.
        put_u64(rest, if top == DirId::ROOT { self.vanished } else { 0 });
        Some(s)
    }

    /// The tree `s` holds, once every part of it is checked.
    ///
    /// # Errors
    ///
    /// The first thing found wrong.
    pub fn from_sections(s: &Sections) -> Result<Tree, Invalid> {
        let mut rest = Reader(&s.rest);
        let devices: Vec<u64> = (0..rest.count(8)?).map(|_| rest.u64()).collect::<Result<_, _>>()?;
        if devices.len() > usize::from(u16::MAX) + 1 {
            return Err(Invalid("too many devices"));
        }

        // Folders: each after its parent.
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
            if usize::from(rec.device) >= devices.len() {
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
        let mut dir_live = vec![u64::MAX; n.div_ceil(64)];
        if !n.is_multiple_of(64) {
            *dir_live.last_mut().expect("non-empty") = (1u64 << (n % 64)) - 1;
        }
        let device_map = if devices.len() > 16 {
            devices.iter().enumerate().map(|(i, &d)| (d, i as u16)).collect()
        } else {
            HashMap::new()
        };
        let mut tree = Tree {
            dirs,
            live: dir_live,
            files,
            file_names,
            dir_names,
            big: big.into(),
            staging: HashMap::new(),
            closing: HashMap::new(),
            pending: HashMap::new(),
            links: links.into(),
            more_names: more_names.into(),
            devices,
            device_map,
            errors: errors.into(),
            close_order,
            shared: imbl::HashMap::new(),
            named_in: imbl::HashMap::new(),
            held: imbl::HashMap::new(),
            most_names: 0,
            vanished,
            own: Chunked::default(),
            live_files: 0,
        };
        tree.live_files = tree.files.len() as u64 - tree.dead_files_counted() as u64;
        for (i, (allocated, apparent)) in tree.own_sizes().into_iter().enumerate() {
            tree.keep_own(DirId(i as u32), (allocated, apparent));
        }
        tree.check_totals()?;
        tree.finish();
        Ok(tree)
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
