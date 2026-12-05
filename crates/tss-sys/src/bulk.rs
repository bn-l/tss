//! Reading a directory in batches with macOS's `getattrlistbulk(2)` (plan,
//! section 4.2).
//!
//! One call fills a buffer with records for many entries at once: each
//! entry's name, type, sizes, times and flags, so no entry costs a call of
//! its own. [`Directory`] makes the calls. [`records`] parses a filled buffer.
//! The records are packed, of varying length, and each holds only the
//! attributes its returned-attributes mask lists, so the parser reads every
//! field through bounds checks and returns an error, never a panic, for a
//! record that doesn't fit.
//!
//! The layout, from `getattrlist(2)` and `getattrlistbulk(2)`: a record is a
//! `u32` length, the returned-attributes mask, the entry's error if any, then
//! the common, directory, file and extended attributes in the order of their
//! bits, each aligned to 4 bytes, 64-bit ones included. A name is a reference
//! to bytes later in the record.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;

/// From `<sys/attr.h>`; the libc crate doesn't have it.
const ATTR_CMN_ERROR: u32 = 0x2000_0000;
/// From `<sys/attr.h>`: the fork attributes are the extended common ones.
const FSOPT_ATTR_CMN_EXTENDED: u64 = 0x20;

/// Object types, from `<sys/vnode.h>`.
const VREG: u32 = 1;
const VDIR: u32 = 2;
const VLNK: u32 = 5;

const COMMON: u32 = libc::ATTR_CMN_RETURNED_ATTRS
    | libc::ATTR_CMN_NAME
    | ATTR_CMN_ERROR
    | libc::ATTR_CMN_DEVID
    | libc::ATTR_CMN_OBJTYPE
    | libc::ATTR_CMN_MODTIME
    | libc::ATTR_CMN_FLAGS
    | libc::ATTR_CMN_FILEID;
const DIR: u32 = libc::ATTR_DIR_MOUNTSTATUS;
const FILE: u32 = libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_ALLOCSIZE | libc::ATTR_FILE_DATALENGTH;
const EXTENDED: u32 = libc::ATTR_CMNEXT_PRIVATESIZE;

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    /// A FIFO, socket or device.
    Other,
}

/// One directory entry, as the kernel returned it. An attribute the kernel
/// didn't return is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry<'a> {
    /// The name's bytes, without the terminating NUL.
    pub name: &'a [u8],
    /// The error the kernel met on this entry; its other attributes may be
    /// missing then.
    pub error: Option<u32>,
    pub kind: Option<Kind>,
    pub device: Option<i32>,
    pub file_id: Option<u64>,
    /// Seconds and nanoseconds since 1970.
    pub mtime: Option<(i64, i64)>,
    /// BSD flags, such as `UF_COMPRESSED`, `SF_DATALESS` and `SF_FIRMLINK`.
    pub flags: Option<u32>,
    /// A directory with another file system mounted on it.
    pub mount_point: bool,
    pub links: Option<u32>,
    /// Bytes on disk.
    pub allocated: Option<u64>,
    /// Length in bytes, as programs see it.
    pub size: Option<u64>,
    /// Bytes only this file holds, outside clones and snapshots (APFS).
    pub private_size: Option<u64>,
}

/// A record that doesn't fit the buffer, or lists attributes that weren't
/// asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Malformed {
    /// Offset of the record in the buffer.
    pub record: usize,
    pub what: &'static str,
}

/// The records of one batch.
pub struct Records<'a> {
    buf: &'a [u8],
    left: usize,
    at: usize,
}

/// Parses the `count` records `getattrlistbulk` put at the start of `buf`.
/// Iteration stops after the first malformed record.
pub fn records(buf: &[u8], count: usize) -> Records<'_> {
    Records {
        buf,
        left: count,
        at: 0,
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Result<Entry<'a>, Malformed>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        let at = self.at;
        let result = record(self.buf, at);
        match &result {
            Ok((_, len)) => self.at += len,
            Err(_) => self.left = 0,
        }
        Some(result.map(|(entry, _)| entry))
    }
}

/// Reads fields one after another from one record.
struct Fields<'a> {
    rec: &'a [u8],
    pos: usize,
    start: usize,
}

impl<'a> Fields<'a> {
    fn bytes<const N: usize>(&mut self, what: &'static str) -> Result<[u8; N], Malformed> {
        let field = self.rec.get(self.pos..self.pos + N).ok_or(Malformed {
            record: self.start,
            what,
        })?;
        self.pos += N;
        Ok(field.try_into().expect("the slice is N bytes"))
    }

    fn u32(&mut self, what: &'static str) -> Result<u32, Malformed> {
        self.bytes::<4>(what).map(u32::from_ne_bytes)
    }

    fn i32(&mut self, what: &'static str) -> Result<i32, Malformed> {
        self.bytes::<4>(what).map(i32::from_ne_bytes)
    }

    fn i64(&mut self, what: &'static str) -> Result<i64, Malformed> {
        self.bytes::<8>(what).map(i64::from_ne_bytes)
    }

    /// An `off_t` that can't be negative.
    fn size(&mut self, what: &'static str) -> Result<u64, Malformed> {
        let v = self.i64(what)?;
        u64::try_from(v).map_err(|_| Malformed {
            record: self.start,
            what,
        })
    }

    /// The bytes an `attrreference_t` at the current position points to.
    fn reference(&mut self, what: &'static str) -> Result<&'a [u8], Malformed> {
        let here = self.pos;
        let offset = self.i32(what)?;
        let len = self.u32(what)?;
        let bad = Malformed {
            record: self.start,
            what,
        };
        let from = here.checked_add_signed(offset as isize).ok_or(bad.clone())?;
        let to = from.checked_add(len as usize).ok_or(bad.clone())?;
        self.rec.get(from..to).ok_or(bad)
    }
}

/// Parses the record at `at`, returning it and its length.
fn record(buf: &[u8], at: usize) -> Result<(Entry<'_>, usize), Malformed> {
    let bad = |what| Malformed { record: at, what };
    let len = buf
        .get(at..at + 4)
        .map(|b| u32::from_ne_bytes(b.try_into().expect("4 bytes")) as usize)
        .ok_or(bad("length past the end of the buffer"))?;
    if len < 24 {
        return Err(bad("record shorter than its length and mask"));
    }
    let rec = buf.get(at..at + len).ok_or(bad("record past the end of the buffer"))?;
    let mut f = Fields { rec, pos: 4, start: at };
    let mask = [
        f.u32("mask")?,
        f.u32("mask")?,
        f.u32("mask")?,
        f.u32("mask")?,
        f.u32("mask")?,
    ];
    let [common, vol, dir, file, extended] = mask;
    if common & !COMMON != 0 || vol != 0 || dir & !DIR != 0 || file & !FILE != 0 || extended & !EXTENDED != 0 {
        return Err(bad("an attribute that wasn't asked for"));
    }
    let has = |set: u32, bit: u32| set & bit != 0;
    let mut e = Entry::default();
    if has(common, ATTR_CMN_ERROR) {
        e.error = Some(f.u32("error")?).filter(|&code| code != 0);
    }
    if has(common, libc::ATTR_CMN_NAME) {
        let name = f.reference("name")?;
        e.name = name.strip_suffix(b"\0").unwrap_or(name);
    }
    if has(common, libc::ATTR_CMN_DEVID) {
        e.device = Some(f.i32("device")?);
    }
    if has(common, libc::ATTR_CMN_OBJTYPE) {
        e.kind = Some(match f.u32("type")? {
            VREG => Kind::File,
            VDIR => Kind::Dir,
            VLNK => Kind::Symlink,
            _ => Kind::Other,
        });
    }
    if has(common, libc::ATTR_CMN_MODTIME) {
        e.mtime = Some((f.i64("modification time")?, f.i64("modification time")?));
    }
    if has(common, libc::ATTR_CMN_FLAGS) {
        e.flags = Some(f.u32("flags")?);
    }
    if has(common, libc::ATTR_CMN_FILEID) {
        e.file_id = Some(u64::from_ne_bytes(f.bytes::<8>("file id")?));
    }
    if has(dir, libc::ATTR_DIR_MOUNTSTATUS) {
        e.mount_point = f.u32("mount status")? & libc::DIR_MNTSTATUS_MNTPOINT != 0;
    }
    if has(file, libc::ATTR_FILE_LINKCOUNT) {
        e.links = Some(f.u32("link count")?);
    }
    if has(file, libc::ATTR_FILE_ALLOCSIZE) {
        e.allocated = Some(f.size("allocated size")?);
    }
    if has(file, libc::ATTR_FILE_DATALENGTH) {
        e.size = Some(f.size("length")?);
    }
    if has(extended, libc::ATTR_CMNEXT_PRIVATESIZE) {
        e.private_size = Some(f.size("private size")?);
    }
    Ok((e, len))
}

/// A directory being read in batches.
pub struct Directory {
    file: File,
    attrs: libc::attrlist,
    options: u64,
    buf: Vec<u8>,
}

impl Directory {
    /// Opens `path` for reading in batches of up to `buffer` bytes. With
    /// `private_size`, also asks for each file's private size.
    pub fn open(path: &Path, buffer: usize, private_size: bool) -> io::Result<Directory> {
        Ok(Directory {
            file: File::open(path)?,
            attrs: libc::attrlist {
                bitmapcount: libc::ATTR_BIT_MAP_COUNT,
                reserved: 0,
                commonattr: COMMON,
                volattr: 0,
                dirattr: DIR,
                fileattr: FILE,
                forkattr: if private_size { EXTENDED } else { 0 },
            },
            options: if private_size { FSOPT_ATTR_CMN_EXTENDED } else { 0 },
            buf: vec![0; buffer],
        })
    }

    /// Reads the next batch of entries; `None` once the directory is done.
    pub fn next_batch(&mut self) -> io::Result<Option<Records<'_>>> {
        loop {
            // SAFETY: `self.file` is an open directory for the whole call;
            // `self.attrs` is a filled-in attrlist, which the kernel only
            // reads; `self.buf` is valid for writes of exactly the length
            // passed. The kernel writes nothing else.
            let n = unsafe {
                libc::getattrlistbulk(
                    self.file.as_raw_fd(),
                    (&raw mut self.attrs).cast(),
                    self.buf.as_mut_ptr().cast(),
                    self.buf.len(),
                    self.options,
                )
            };
            match n {
                0 => return Ok(None),
                n if n > 0 => return Ok(Some(records(&self.buf, n as usize))),
                _ => {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::Interrupted {
                        return Err(err);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
