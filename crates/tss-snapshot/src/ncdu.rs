//! ncdu's JSON export format (plan, section 10.3;
//! <https://dev.yorhel.nl/ncdu/jsonfmt>), out and in. gdu and dfdu read and
//! write it too, so tss opens their exports as well.
//!
//! Both stream. [`export`] writes the tree folder by folder, its names as
//! the bytes the OS gave, as ncdu does, so a name that isn't UTF-8 survives
//! (the file is then not strictly JSON, as ncdu's isn't). A folder's
//! `mtime` is the newest time at or below it, which is what tss keeps. [`import`] reads
//! with a parser of its own, a token at a time, keeping one batch of
//! entries and the folders open above the one being read: so an export of
//! millions of files never sits in memory whole, names come back as the
//! bytes they were, and however deep a hostile file nests, it can't run
//! out of stack. What it reads goes into the tree as a scan's entries do,
//! so totals and hard links are counted as a scan counts them.

use std::collections::HashMap;
use std::io::{self, BufRead, Write};

use tss_scan::{DirId, DirStatus, EntryBatch, EntryFlags, EntryKind, Operation, RawEntry};
use tss_tree::{DirFlags, FileFlags, FileKind, Tree};

use crate::Error;

/// Writes `tree` as ncdu writes an export, made at `now`, seconds since
/// 1970.
///
/// # Errors
///
/// If `out` can't be written to.
pub fn export(tree: &Tree, out: &mut impl Write, now: i64) -> io::Result<()> {
    let mut own = tree.own_sizes();
    // Each folder's names of files with several, to give each such file its
    // inode: paired by exact filename hash (plus sizes), falling back when
    // hashes were cleared by folding. For hard links whose names all lie
    // inside folded folders (which emit no file entries), add their sizes back
    // once to their first folded holder so their bytes are not lost on export.
    let mut links: HashMap<DirId, Vec<Slot>> = HashMap::new();
    for l in tree.hard_links() {
        let all_folded = !l.dirs.is_empty() && l.dirs.iter().all(|&d| tree.flags(d).contains(DirFlags::FOLDED));
        if all_folded {
            let holder = &mut own[l.dirs[0].index()];
            holder.0 = holder.0.saturating_add(l.allocated);
            holder.1 = holder.1.saturating_add(l.apparent);
            continue;
        }
        for (&d, &name_hash) in l.dirs.iter().zip(&l.name_hashes) {
            links.entry(d).or_default().push(Slot {
                device: l.device,
                inode: l.inode,
                nlink: l.nlink,
                allocated: l.allocated,
                apparent: l.apparent,
                name_hash,
                taken: false,
            });
        }
    }
    write!(
        out,
        r#"[1,2,{{"progname":"tss","progver":"{}","timestamp":{now}}}"#,
        env!("CARGO_PKG_VERSION")
    )?;
    // Depth first, without recursion: a tree may be thousands deep. Each
    // folder is opened, its children written, then it is closed.
    let mut steps: Vec<Option<(DirId, Option<u64>)>> = vec![Some((DirId::ROOT, None))];
    while let Some(step) = steps.pop() {
        let Some((d, parent_dev)) = step else {
            out.write_all(b"]")?;
            continue;
        };
        out.write_all(b",[")?;
        let dev = tree.dir_device(d);
        let (dsize, asize) = own[d.index()];
        let name = if d == DirId::ROOT {
            tree.path(d)
        } else {
            tree.name(d).to_vec()
        };
        out.write_all(b"{\"name\":")?;
        string(out, &name)?;
        write!(out, r#","asize":{asize},"dsize":{dsize}"#)?;
        if parent_dev != Some(dev) {
            write!(out, r#","dev":{dev}"#)?;
        }
        write!(out, r#","ino":{}"#, tree.inode(d))?;
        // tss keeps a folder's newest time at or below it, not its own.
        write!(out, r#","mtime":{}"#, tree.totals(d).newest)?;
        let flags = tree.flags(d);
        if flags.contains(DirFlags::UNREADABLE) {
            out.write_all(br#","read_error":true"#)?;
        }
        for (flag, why) in [
            (DirFlags::OTHER_FS, "otherfs"),
            (DirFlags::EXCLUDED, "pattern"),
            (DirFlags::FIRMLINK, "frmlink"),
        ] {
            if flags.contains(flag) {
                write!(out, r#","excluded":"{why}""#)?;
            }
        }
        out.write_all(b"}")?;
        let mut here = links.remove(&d).unwrap_or_default();
        for f in tree.files(d) {
            out.write_all(b",{\"name\":")?;
            string(out, &f.name)?;
            write!(out, r#","asize":{},"dsize":{}"#, f.apparent, f.allocated)?;
            if f.mtime >= 0 {
                write!(out, r#","mtime":{}"#, f.mtime)?;
            }
            if f.kind != FileKind::File {
                out.write_all(br#","notreg":true"#)?;
            }
            if f.flags.contains(FileFlags::ERROR) {
                out.write_all(br#","read_error":true"#)?;
            }
            if f.flags.contains(FileFlags::HARD_LINKED) {
                let hash = tss_os::fs::fnv1a64(&f.name);
                let found = here
                    .iter()
                    .position(|l| {
                        !l.taken && l.name_hash == hash && l.apparent == f.apparent && l.allocated == f.allocated
                    })
                    .or_else(|| {
                        here.iter().position(|l| {
                            !l.taken && l.name_hash == 0 && l.apparent == f.apparent && l.allocated == f.allocated
                        })
                    })
                    .or_else(|| here.iter().position(|l| !l.taken && l.name_hash == hash))
                    .or_else(|| here.iter().position(|l| !l.taken && l.apparent == f.apparent));
                if let Some(idx) = found {
                    let l = &mut here[idx];
                    l.taken = true;
                    if l.device != dev {
                        write!(out, r#","dev":{}"#, l.device)?;
                    }
                    write!(out, r#","ino":{},"hlnkc":true,"nlink":{}"#, l.inode, l.nlink)?;
                }
            }
            out.write_all(b"}")?;
        }
        steps.push(None);
        let children: Vec<DirId> = tree.children(d).collect();
        steps.extend(children.into_iter().rev().map(|c| Some((c, Some(dev)))));
    }
    out.write_all(b"]\n")
}

/// A name of a file with several, in a folder, for [`export`] to give to
/// one of its files.
struct Slot {
    device: u64,
    inode: u64,
    nlink: u32,
    allocated: u64,
    apparent: u64,
    name_hash: u64,
    taken: bool,
}

/// `bytes` as a JSON string, as ncdu writes it: quotes, backslashes and
/// control characters escaped, every other byte as it is.
fn string(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    out.write_all(b"\"")?;
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'"' || b == b'\\' || b < 0x20 {
            out.write_all(&bytes[start..i])?;
            match b {
                b'"' => out.write_all(b"\\\"")?,
                b'\\' => out.write_all(b"\\\\")?,
                b'\n' => out.write_all(b"\\n")?,
                b'\t' => out.write_all(b"\\t")?,
                _ => write!(out, "\\u{b:04x}")?,
            }
            start = i + 1;
        }
    }
    out.write_all(&bytes[start..])?;
    out.write_all(b"\"")
}

/// The longest name read, as ncdu's format allows.
const NAME_MAX: usize = 32_768;
/// Maximum folder nesting depth accepted on import.
const MAX_DEPTH: usize = 32_768;
/// Entries applied to the tree at once.
const BATCH: usize = 4_096;

/// The tree an ncdu export from `input` describes, its root named `root`
/// if given, else as the export names it.
///
/// # Errors
///
/// If `input` can't be read or isn't an ncdu export.
pub fn import(input: impl BufRead, root: Option<&[u8]>) -> Result<Tree, Error> {
    let mut p = Parser { input, at: 0 };
    p.expect(b'[')?;
    if p.unsigned()? != 1 {
        return Err(p.bad("a major version other than 1"));
    }
    p.expect(b',')?;
    p.unsigned()?;
    p.expect(b',')?;
    p.skip_value()?;
    p.expect(b',')?;
    p.expect(b'[')?;
    p.expect(b'{')?;
    let info = p.info()?;
    let name = root.map_or(info.name.clone(), <[u8]>::to_vec);
    if name.is_empty() {
        return Err(p.bad("a root without a name"));
    }
    let mut tree = Tree::new(&name, &info.entry(EntryKind::Dir, 0));
    let mut next = 1u32;
    let mut open = vec![Open::new(DirId::ROOT, &info)];
    loop {
        match p.token()? {
            b',' => match p.token()? {
                b'{' => {
                    let info = p.info()?;
                    if !tss_scan::names::is_valid_single_name(&info.name, NAME_MAX) {
                        return Err(p.bad("a name that isn't one name"));
                    }
                    let top = open.last_mut().expect("a folder is open");
                    if info.excluded.is_some() {
                        // What ncdu didn't go into, a disk mounted there or
                        // what a pattern excluded, it writes as an entry of
                        // its own: a folder not read, as tss keeps one.
                        let id = DirId(next);
                        next = next.checked_add(1).ok_or_else(|| p.bad("too many folders"))?;
                        let entry = info.entry(EntryKind::Dir, top.dev);
                        tree.try_device(entry.device).ok_or_else(|| p.bad("too many devices"))?;
                        top.batch.push(&info.name, entry);
                        top.subdirs.push(id);
                        top.flush(&mut tree);
                        tree.close_dir(id, Open::new(id, &info).status);
                        continue;
                    }
                    let kind = if info.notreg { EntryKind::Other } else { EntryKind::File };
                    let entry = info.entry(kind, top.dev);
                    tree.try_device(entry.device).ok_or_else(|| p.bad("too many devices"))?;
                    top.batch.push(&info.name, entry);
                    if top.batch.len() >= BATCH {
                        top.flush(&mut tree);
                    }
                }
                b'[' => {
                    p.expect(b'{')?;
                    let info = p.info()?;
                    if !tss_scan::names::is_valid_single_name(&info.name, NAME_MAX) {
                        return Err(p.bad("a name that isn't one name"));
                    }
                    if open.len() >= MAX_DEPTH {
                        return Err(p.bad("folders nested too deeply"));
                    }
                    let id = DirId(next);
                    next = next.checked_add(1).ok_or_else(|| p.bad("too many folders"))?;
                    let top = open.last_mut().expect("a folder is open");
                    let entry = info.entry(EntryKind::Dir, top.dev);
                    tree.try_device(entry.device).ok_or_else(|| p.bad("too many devices"))?;
                    top.batch.push(&info.name, entry);
                    top.subdirs.push(id);
                    // The folder is made in its parent's entries; its own
                    // come after.
                    top.flush(&mut tree);
                    let dev = info.dev.unwrap_or(top.dev);
                    open.push(Open {
                        dev,
                        ..Open::new(id, &info)
                    });
                }
                _ => return Err(p.bad("an entry that is neither a file nor a folder")),
            },
            b']' => {
                let mut top = open.pop().expect("a folder is open");
                top.flush(&mut tree);
                tree.close_dir(top.dir, top.status);
                if open.is_empty() {
                    break;
                }
            }
            _ => return Err(p.bad("something other than , or ] after an entry")),
        }
    }
    p.expect(b']')?;
    p.ws()?;
    if p.peek()?.is_some() {
        return Err(p.bad("more after the export's end"));
    }
    tree.finish();
    Ok(tree)
}

/// A folder being read, and its entries not yet in the tree.
struct Open {
    dir: DirId,
    dev: u64,
    status: DirStatus,
    batch: EntryBatch,
    subdirs: Vec<DirId>,
}

impl Open {
    fn new(dir: DirId, info: &Info) -> Open {
        let status = match info.excluded.as_deref() {
            Some(b"otherfs" | b"othfs") => DirStatus::OtherFs,
            Some(b"frmlink") => DirStatus::Firmlink,
            Some(_) => DirStatus::Excluded,
            None if info.read_error => DirStatus::Unreadable {
                error: tss_os::errno::ACCESS,
                operation: Operation::List,
            },
            None => DirStatus::Listed,
        };
        Open {
            dir,
            dev: info.dev.unwrap_or(0),
            status,
            batch: EntryBatch::default(),
            subdirs: Vec::new(),
        }
    }

    fn flush(&mut self, tree: &mut Tree) {
        if !self.batch.is_empty() {
            tree.apply_chunk(self.dir, &self.batch, &self.subdirs);
            self.batch.clear();
            self.subdirs.clear();
        }
    }
}

/// An entry's info block.
#[derive(Debug, Default)]
struct Info {
    name: Vec<u8>,
    asize: u64,
    dsize: u64,
    dev: Option<u64>,
    ino: u64,
    nlink: u64,
    hlnkc: bool,
    read_error: bool,
    notreg: bool,
    excluded: Option<Vec<u8>>,
    mtime: Option<i64>,
}

impl Info {
    /// The entry it describes, as a scan reads one, of `kind`, on the
    /// device `dev` unless it says another.
    fn entry(&self, kind: EntryKind, dev: u64) -> RawEntry {
        let links = if self.nlink > 1 || self.hlnkc {
            self.nlink.clamp(2, u64::from(u32::MAX)) as u32
        } else {
            1
        };
        RawEntry {
            kind,
            flags: EntryFlags::STATTED,
            error: if self.read_error && kind != EntryKind::Dir {
                tss_os::errno::ACCESS
            } else {
                0
            },
            links,
            mtime: self.mtime.unwrap_or(0),
            allocated: self.dsize,
            apparent: self.asize,
            inode: self.ino,
            device: self.dev.unwrap_or(dev),
        }
    }
}

/// Reads JSON a token at a time, counting bytes for errors.
struct Parser<R> {
    input: R,
    at: u64,
}

impl<R: BufRead> Parser<R> {
    fn bad(&self, what: &'static str) -> Error {
        Error::Ncdu { what, at: self.at }
    }

    fn peek(&mut self) -> Result<Option<u8>, Error> {
        Ok(self.input.fill_buf()?.first().copied())
    }

    fn bump(&mut self) {
        self.input.consume(1);
        self.at += 1;
    }

    fn next(&mut self) -> Result<u8, Error> {
        let b = self.peek()?.ok_or_else(|| self.bad("the file ends early"))?;
        self.bump();
        Ok(b)
    }

    fn ws(&mut self) -> Result<(), Error> {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek()? {
            self.bump();
        }
        Ok(())
    }

    /// The next byte that isn't white space.
    fn token(&mut self) -> Result<u8, Error> {
        self.ws()?;
        self.next()
    }

    fn expect(&mut self, want: u8) -> Result<(), Error> {
        if self.token()? == want {
            Ok(())
        } else {
            Err(self.bad("an unexpected character"))
        }
    }

    /// A number: its integer part, whether it was negative. Fractions are
    /// dropped, as ncdu drops them.
    fn number(&mut self) -> Result<(u64, bool), Error> {
        self.ws()?;
        let negative = self.peek()? == Some(b'-');
        if negative {
            self.bump();
        }
        let mut n: u64 = 0;
        let mut digits = 0;
        while let Some(b @ b'0'..=b'9') = self.peek()? {
            n = n
                .checked_mul(10)
                .and_then(|n| n.checked_add(u64::from(b - b'0')))
                .ok_or_else(|| self.bad("a number too large"))?;
            digits += 1;
            self.bump();
        }
        if digits == 0 {
            return Err(self.bad("a number expected"));
        }
        if self.peek()? == Some(b'.') {
            self.bump();
            while let Some(b'0'..=b'9') = self.peek()? {
                self.bump();
            }
        }
        if let Some(b'e' | b'E') = self.peek()? {
            return Err(self.bad("a number with an exponent"));
        }
        Ok((n, negative))
    }

    /// A non-negative integer field (rejects leading `-`).
    fn unsigned(&mut self) -> Result<u64, Error> {
        let (n, negative) = self.number()?;
        if negative {
            return Err(self.bad("a negative number where one can't be"));
        }
        Ok(n)
    }

    /// A string's bytes, after its opening quote: escapes undone, every
    /// other byte as it is, UTF-8 or not.
    fn string(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        loop {
            match self.next()? {
                b'"' => return Ok(()),
                b'\\' => match self.next()? {
                    b'"' => out.push(b'"'),
                    b'\\' => out.push(b'\\'),
                    b'/' => out.push(b'/'),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'u' => {
                        let mut c = self.hex4()?;
                        if (0xd800..0xdc00).contains(&c) {
                            // A surrogate pair, as older writers made.
                            if self.next()? != b'\\' || self.next()? != b'u' {
                                return Err(self.bad("half a surrogate pair"));
                            }
                            let low = self.hex4()?;
                            if !(0xdc00..0xe000).contains(&low) {
                                return Err(self.bad("half a surrogate pair"));
                            }
                            c = 0x10000 + ((c - 0xd800) << 10) + (low - 0xdc00);
                        }
                        let ch = char::from_u32(c).ok_or_else(|| self.bad("an escape that isn't a character"))?;
                        out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                    }
                    _ => return Err(self.bad("an unknown escape")),
                },
                b => out.push(b),
            }
            if out.len() > NAME_MAX {
                return Err(self.bad("a string too long"));
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, Error> {
        let mut c = 0;
        for _ in 0..4 {
            let d = char::from(self.next()?)
                .to_digit(16)
                .ok_or_else(|| self.bad("a bad \\u escape"))?;
            c = c * 16 + d;
        }
        Ok(c)
    }

    /// A literal: true, false or null; true if it is true.
    fn literal(&mut self) -> Result<bool, Error> {
        let (word, value): (&[u8], bool) = match self.peek()? {
            Some(b't') => (b"true", true),
            Some(b'f') => (b"false", false),
            Some(b'n') => (b"null", false),
            _ => return Err(self.bad("a value expected")),
        };
        for &w in word {
            if self.next()? != w {
                return Err(self.bad("a misspelt literal"));
            }
        }
        Ok(value)
    }

    /// Skips one value, however nested, without recursion.
    fn skip_value(&mut self) -> Result<(), Error> {
        let mut depth = 0usize;
        loop {
            self.ws()?;
            match self.peek()? {
                Some(b'[' | b'{') => {
                    self.bump();
                    depth += 1;
                    continue;
                }
                Some(b']' | b'}') if depth > 0 => {
                    self.bump();
                    depth -= 1;
                }
                Some(b',' | b':') if depth > 0 => {
                    self.bump();
                    continue;
                }
                Some(b'"') => {
                    self.bump();
                    self.string(&mut Vec::new())?;
                }
                Some(b'-' | b'0'..=b'9') => {
                    self.number()?;
                }
                _ => {
                    self.literal()?;
                }
            }
            if depth == 0 {
                return Ok(());
            }
        }
    }

    /// An info block, after its opening brace.
    fn info(&mut self) -> Result<Info, Error> {
        let mut info = Info {
            nlink: 1,
            ..Info::default()
        };
        let mut has_name = false;
        let mut key = Vec::new();
        loop {
            if self.token()? != b'"' {
                return Err(self.bad("a key expected"));
            }
            key.clear();
            self.string(&mut key)?;
            self.expect(b':')?;
            self.ws()?;
            match key.as_slice() {
                b"name" => {
                    if has_name {
                        return Err(self.bad("a duplicate name key"));
                    }
                    has_name = true;
                    self.expect(b'"')?;
                    self.string(&mut info.name)?;
                }
                b"asize" => info.asize = self.unsigned()?,
                b"dsize" => info.dsize = self.unsigned()?,
                b"dev" => info.dev = Some(self.unsigned()?),
                b"ino" => info.ino = self.unsigned()?,
                b"nlink" => info.nlink = self.unsigned()?,
                b"mtime" => {
                    let (n, negative) = self.number()?;
                    info.mtime = i64::try_from(n).ok().map(|n| if negative { -n } else { n });
                }
                b"hlnkc" => info.hlnkc = self.literal()?,
                b"read_error" => info.read_error = self.literal()?,
                b"notreg" => info.notreg = self.literal()?,
                b"excluded" => {
                    self.expect(b'"')?;
                    let mut why = Vec::new();
                    self.string(&mut why)?;
                    info.excluded = Some(why);
                }
                _ => self.skip_value()?,
            }
            match self.token()? {
                b',' => {}
                b'}' => break,
                _ => return Err(self.bad("something other than , or } in an entry")),
            }
        }
        let name = &info.name;
        if name.is_empty() || name.contains(&0) {
            return Err(self.bad("an entry with no name, or a NUL in it"));
        }
        Ok(info)
    }
}

#[cfg(test)]
mod tests;
