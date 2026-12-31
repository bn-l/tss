//! Reading a directory in batches with macOS's `getattrlistbulk(2)` (plan,
//! section 4.2).
//!
//! One call fills a buffer with records for many entries at once: each
//! entry's name, type, sizes, times and flags, so no entry costs a call of
//! its own. [`read`] makes the call on an open directory, and [`Directory`]
//! opens one by path and reads it. [`records`] parses a filled buffer.
//! [`clone_id`] asks the same of one open file, for its clone id, and
//! [`added`] and [`added_in`] ask when items were put in their folder.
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
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::path::Path;

/// From `<sys/attr.h>`; the libc crate doesn't have it.
const ATTR_CMN_ERROR: u32 = 0x2000_0000;
/// From `<sys/attr.h>`: the fork attributes are the extended common ones.
const FSOPT_ATTR_CMN_EXTENDED: u64 = 0x20;
/// From `<sys/attr.h>`: an autofs trigger mount point (`DIR_MNTSTATUS_TRIGGER`).
const DIR_MNTSTATUS_TRIGGER: u32 = 0x0000_0002;

/// BSD flags, from `<sys/stat.h>`: stored compressed; a cloud placeholder
/// whose data isn't on this disk; a firmlink.
pub const UF_COMPRESSED: u32 = libc::UF_COMPRESSED;
pub const SF_DATALESS: u32 = 0x4000_0000;
pub const SF_FIRMLINK: u32 = 0x0080_0000;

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
/// The common attributes a record may hold: the bulk read's, and
/// [`added`]'s.
const COMMON_ANY: u32 = COMMON | libc::ATTR_CMN_ADDEDTIME;
/// A directory's own sizes aren't asked for: on APFS, asking for either
/// made the large fixture's scan about 15% slower, though APFS always
/// reports 0 blocks for a directory. The macOS backend stats directories.
const DIR: u32 = libc::ATTR_DIR_MOUNTSTATUS;
const FILE: u32 = libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_ALLOCSIZE | libc::ATTR_FILE_DATALENGTH;
const EXTENDED: u32 = libc::ATTR_CMNEXT_PRIVATESIZE;
/// The extended attributes a record may hold: the bulk read's, and
/// [`clone_id`]'s.
const EXTENDED_ANY: u32 = EXTENDED | libc::ATTR_CMNEXT_CLONEID;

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
    /// When it was created in its directory or moved there, in seconds and
    /// nanoseconds since 1970.
    pub added: Option<(i64, i64)>,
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
    /// The id of the file's data on its volume: pure clones of each other
    /// have the same (APFS).
    pub clone_id: Option<u64>,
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
    if common & !COMMON_ANY != 0 || vol != 0 || dir & !DIR != 0 || file & !FILE != 0 || extended & !EXTENDED_ANY != 0 {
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
    if has(common, libc::ATTR_CMN_ADDEDTIME) {
        e.added = Some((f.i64("added time")?, f.i64("added time")?));
    }
    if has(dir, libc::ATTR_DIR_MOUNTSTATUS) {
        let status = f.u32("mount status")?;
        e.mount_point = status & (libc::DIR_MNTSTATUS_MNTPOINT | DIR_MNTSTATUS_TRIGGER) != 0;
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
    if has(extended, libc::ATTR_CMNEXT_CLONEID) {
        e.clone_id = Some(u64::from_ne_bytes(f.bytes::<8>("clone id")?));
    }
    Ok((e, len))
}

/// What each batch asks the kernel for.
#[derive(Clone, Copy)]
pub struct Request {
    attrs: libc::attrlist,
    options: u64,
}

impl Request {
    /// Every attribute tss reads. With `private_size`, also each file's
    /// private size, which makes the call about three times slower
    /// (`docs/spikes/getattrlistbulk.md`).
    pub const fn new(private_size: bool) -> Request {
        Request {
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
        }
    }

    /// Each entry's name, and when it was put in the directory.
    const fn added() -> Request {
        Request {
            attrs: libc::attrlist {
                bitmapcount: libc::ATTR_BIT_MAP_COUNT,
                reserved: 0,
                commonattr: libc::ATTR_CMN_RETURNED_ATTRS
                    | libc::ATTR_CMN_NAME
                    | ATTR_CMN_ERROR
                    | libc::ATTR_CMN_ADDEDTIME,
                volattr: 0,
                dirattr: 0,
                fileattr: 0,
                forkattr: 0,
            },
            options: 0,
        }
    }
}

/// Reads the next batch of the open directory `dir`'s entries into `buf`,
/// from where the last read through the same open file stopped. `None`
/// once the directory is done.
pub fn read<'b>(dir: BorrowedFd<'_>, request: &Request, buf: &'b mut [u8]) -> io::Result<Option<Records<'b>>> {
    // The kernel takes the list through a mutable pointer, though it only
    // reads it.
    let mut attrs = request.attrs;
    loop {
        // SAFETY: `dir` is an open file for the whole call; `attrs` is a
        // filled-in attrlist; `buf` is valid for writes of exactly the
        // length passed. The kernel writes nothing else.
        let n = unsafe {
            libc::getattrlistbulk(
                dir.as_raw_fd(),
                (&raw mut attrs).cast(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                request.options,
            )
        };
        match n {
            0 => return Ok(None),
            n if n > 0 => return Ok(Some(records(buf, n as usize))),
            _ => {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(err);
                }
            }
        }
    }
}

/// Whether the open `file` is stored compressed by the file system
/// (`UF_COMPRESSED`): its bytes on disk aren't what reading it gives.
pub fn compressed(file: &std::fs::File) -> bool {
    use std::os::macos::fs::MetadataExt;
    file.metadata().is_ok_and(|m| m.st_flags() & libc::UF_COMPRESSED != 0)
}

/// The id of the open `file`'s data on its volume, where the file system
/// has one (APFS): files that are pure clones of each other have the same,
/// so their bytes are stored once (`getattrlist(2)`). Unlike the private
/// size, it isn't fooled by blocks a snapshot holds. A clone changed through
/// a memory map keeps the id it shared until the changed pages are written
/// out, reading as other bytes meanwhile; they are written out first
/// (`fsync(2)`, a moment's work for a file with none), so a file's id is
/// that of the bytes it reads as.
///
/// # Errors
///
/// If the call fails, or returns what can't be parsed.
pub fn clone_id(file: BorrowedFd<'_>) -> io::Result<Option<u64>> {
    rustix::fs::fsync(file)?;
    let mut attrs = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: libc::ATTR_CMNEXT_CLONEID,
    };
    let mut buf = [0u8; 64];
    // SAFETY: `file` is open for the whole call; `attrs` is a filled-in
    // attrlist; `buf` is valid for writes of exactly the length passed.
    let r = unsafe {
        libc::fgetattrlist(
            file.as_raw_fd(),
            (&raw mut attrs).cast(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            FSOPT_ATTR_CMN_EXTENDED as u32,
        )
    };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    let (entry, _) = record(&buf, 0).map_err(invalid)?;
    Ok(entry.clone_id)
}

/// What [`stored`] says of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stored {
    pub file_id: Option<u64>,
    pub regular: bool,
    /// Stored compressed (`UF_COMPRESSED`): its bytes on disk aren't what
    /// reading it gives.
    pub compressed: bool,
    pub len: Option<u64>,
    /// The id of its data on its volume ([`clone_id`]).
    pub clone_id: Option<u64>,
}

/// What the file at `path` is, and which stored copy of its bytes, without
/// opening it and not following a symlink (`getattrlist(2)`): one call
/// where opening it to ask [`clone_id`] costs the kernel several.
///
/// # Errors
///
/// If the call fails, or returns what can't be parsed.
pub fn stored(path: &Path) -> io::Result<Stored> {
    let wanted = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS
            | libc::ATTR_CMN_OBJTYPE
            | libc::ATTR_CMN_FLAGS
            | libc::ATTR_CMN_FILEID,
        volattr: 0,
        dirattr: 0,
        fileattr: libc::ATTR_FILE_DATALENGTH,
        forkattr: libc::ATTR_CMNEXT_CLONEID,
    };
    attributes(path, wanted, FSOPT_ATTR_CMN_EXTENDED as u32, |e| Stored {
        file_id: e.file_id,
        regular: e.kind == Some(Kind::File),
        compressed: e.flags.is_some_and(|f| f & libc::UF_COMPRESSED != 0),
        len: e.size,
        clone_id: e.clone_id,
    })
}

/// What `read` makes of the attributes `wanted` of the item at `path`,
/// asked for in one call that neither opens it nor follows a symlink
/// (`getattrlist(2)`). They must fit in 124 bytes.
fn attributes<T>(
    path: &Path,
    mut wanted: libc::attrlist,
    options: u32,
    read: impl FnOnce(Entry<'_>) -> T,
) -> io::Result<T> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a path with a NUL in it"))?;
    let mut buf = [0u8; 128];
    // SAFETY: `path` is NUL-terminated and outlives the call; `wanted` is a
    // filled-in attrlist; `buf` is valid for writes of exactly the length
    // passed.
    let r = unsafe {
        libc::getattrlist(
            path.as_ptr(),
            (&raw mut wanted).cast(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            libc::FSOPT_NOFOLLOW | options,
        )
    };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    let (entry, _) = record(&buf, 0).map_err(invalid)?;
    Ok(read(entry))
}

/// A record that can't be parsed, as the error of the call that gave it.
fn invalid(m: Malformed) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.what)
}

/// When the item at `path` was put in its folder, in seconds and
/// nanoseconds since 1970, a symlink not followed; none if its file system
/// doesn't say.
///
/// # Errors
///
/// If the call fails, or returns what can't be parsed.
pub fn added(path: &Path) -> io::Result<Option<(i64, i64)>> {
    let wanted = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS | libc::ATTR_CMN_ADDEDTIME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    attributes(path, wanted, 0, |e| e.added)
}

/// Bytes one call of [`added_in`] may fill: some hundreds of entries.
const ADDED_BUFFER: usize = 64 << 10;

/// Gives `each` the name of every entry of folder `dir`, and when it was
/// put there; an entry whose file system doesn't say is left out.
///
/// # Errors
///
/// If `dir` isn't a folder that can be read, or a record can't be parsed.
pub fn added_in(dir: &Path, mut each: impl FnMut(&[u8], (i64, i64))) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags};
    // Only a folder: opening a pipe that took its place would wait for a
    // writer.
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let open = rustix::fs::open(dir, flags, Mode::empty())?;
    let request = Request::added();
    let mut buf = vec![0; ADDED_BUFFER];
    while let Some(batch) = read(open.as_fd(), &request, &mut buf)? {
        for entry in batch {
            let e = entry.map_err(invalid)?;
            if let Some(added) = e.added {
                each(e.name, added);
            }
        }
    }
    Ok(())
}

/// A directory opened by path and read in batches, for measuring tools and
/// tests.
pub struct Directory {
    file: File,
    request: Request,
    buf: Vec<u8>,
}

impl Directory {
    /// Opens `path` for reading in batches of up to `buffer` bytes. With
    /// `private_size`, also asks for each file's private size.
    pub fn open(path: &Path, buffer: usize, private_size: bool) -> io::Result<Directory> {
        Ok(Directory {
            file: File::open(path)?,
            request: Request::new(private_size),
            buf: vec![0; buffer],
        })
    }

    /// Reads the next batch of entries; `None` once the directory is done.
    pub fn next_batch(&mut self) -> io::Result<Option<Records<'_>>> {
        read(self.file.as_fd(), &self.request, &mut self.buf)
    }
}

#[cfg(test)]
mod tests;
