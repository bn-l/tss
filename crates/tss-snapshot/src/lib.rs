//! Snapshots (plan, section 10.1): a scanned tree written to a file, and
//! read back. [`cache`] keeps one for each folder scanned, so the next look
//! at it opens at once (section 10.2).
//!
//! A snapshot file is:
//!
//! 1. a magic number, the container's version, and the version of the
//!    tree's layout ([`tss_tree::snapshot::LAYOUT`]): another layout is a
//!    file refused, not misread;
//! 2. a [`Header`], as JSON, after its length and with its checksum;
//! 3. the tree's sections ([`Sections`]) in frames of up to [`FRAME`]
//!    bytes, each compressed with zstd and checksummed (CRC32C);
//! 4. a footer counting the frames and each section's bytes.
//!
//! It is written to a temporary name beside it, mode 0600, synced, then
//! renamed into place, so a crash leaves the snapshot before intact.
//! Frames are compressed and decompressed on every core. Reading treats the
//! file as hostile: every length is checked before anything is made of it,
//! and the tree itself is checked as it is rebuilt.

pub mod cache;
pub mod ncdu;

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use rayon::prelude::*;
use serde_json::{Value as Json, json};
use tracing::{debug, info};
use tss_strings::{STRINGS, fill};
use tss_tree::Tree;
pub use tss_tree::snapshot::Sections;

const MAGIC: &[u8; 8] = b"tsssnap\0";
const END: &[u8; 8] = b"tssend\0\0";
/// The container's version: this file's layout, not the tree's.
const CONTAINER: u32 = 1;
/// Bytes of a section a frame holds, at most.
pub const FRAME: usize = 4 << 20;
/// The longest header read.
const HEADER_MAX: usize = 1 << 20;
const SECTIONS: usize = 5;
/// Maximum total decompressed section bytes accepted from a snapshot file,
/// defeating zstd decompression bombs before allocation.
#[cfg(target_pointer_width = "64")]
const MAX_SNAPSHOT_RAW: usize = 4usize << 30;
#[cfg(not(target_pointer_width = "64"))]
const MAX_SNAPSHOT_RAW: usize = 512usize << 20;

/// What a snapshot says of itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// The tss that wrote it.
    pub tss: String,
    /// The scanned folder's path, as bytes.
    pub root: Vec<u8>,
    /// A hash of the settings that change what a scan finds.
    pub options: u64,
    /// When the scan started and ended, in seconds since 1970.
    pub started: i64,
    pub ended: i64,
    /// The OS's change cursor, taken before the scan started (or once replay
    /// finished): on macOS an FSEvents event id, to replay what changed since.
    pub cursor: Option<u64>,
    /// The volume's change-history UUID (on macOS from `FSEventsCopyUUIDForDevice`).
    pub volume_id: Option<String>,
    /// Root allocated bytes, allowing a fallback full scan to estimate progress
    /// from the snapshot header alone without decompressing its frames.
    pub allocated: Option<u64>,
}

impl Header {
    fn to_json(&self) -> Json {
        json!({
            "tss": self.tss,
            "root": hex(&self.root),
            "options": self.options,
            "started": self.started,
            "ended": self.ended,
            "cursor": self.cursor,
            "volume_id": self.volume_id,
            "allocated": self.allocated,
            // Names as the bytes the OS gives: Windows' as WTF-8.
            "names": if cfg!(windows) { "wtf-8" } else { "bytes" },
        })
    }

    fn from_json(j: &Json) -> Option<Header> {
        let names = if cfg!(windows) { "wtf-8" } else { "bytes" };
        (j["names"].as_str()? == names).then_some(())?;
        Some(Header {
            tss: j["tss"].as_str()?.to_owned(),
            root: unhex(j["root"].as_str()?)?,
            options: j["options"].as_u64()?,
            started: j["started"].as_i64()?,
            ended: j["ended"].as_i64()?,
            cursor: j["cursor"].as_u64(),
            volume_id: j["volume_id"].as_str().map(str::to_owned),
            allocated: j["allocated"].as_u64(),
        })
    }
}

/// Why a snapshot couldn't be read.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{}", STRINGS.snapshot.not_snapshot)]
    NotSnapshot,
    #[error("{}", STRINGS.snapshot.version)]
    Version,
    #[error("{}", fill(STRINGS.snapshot.damaged, &[("what", .0)]))]
    Damaged(&'static str),
    #[error(transparent)]
    Invalid(#[from] tss_tree::snapshot::Invalid),
    #[error("{}", fill(STRINGS.snapshot.not_ncdu, &[("what", .what), ("at", .at)]))]
    Ncdu { what: &'static str, at: u64 },
}

/// Writes `tree` to a snapshot at `path`, as `header` says.
///
/// # Errors
///
/// If the tree is still being scanned, or the file can't be written.
pub fn save(path: &Path, header: &Header, tree: &Tree) -> io::Result<()> {
    let sections = tree
        .to_sections()
        .ok_or_else(|| io::Error::other("the scan hasn't finished"))?;
    write(path, header, &sections)
}

/// Writes `sections` to a snapshot at `path`, as `header` says: under a
/// temporary name, synced, then renamed into place.
///
/// # Errors
///
/// If the file can't be written.
pub fn write(path: &Path, header: &Header, sections: &Sections) -> io::Result<()> {
    let began = std::time::Instant::now();
    let bytes = tss_os::fs::write_atomic(path, |out| encode_to(out, header, sections))?;
    debug!(path = %path.display(), "snapshot written");
    info!(bytes, seconds = began.elapsed().as_secs_f64(), "snapshot written");
    Ok(())
}

/// The bytes of a snapshot of `sections`, as `header` says.
///
/// # Errors
///
/// If a frame can't be compressed.
pub fn encode(header: &Header, sections: &Sections) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    encode_to(&mut out, header, sections)?;
    Ok(out)
}

/// The sections, in the order a snapshot holds them.
fn parts(sections: &Sections) -> [&[u8]; SECTIONS] {
    [
        &sections.dirs,
        &sections.dir_names,
        &sections.files,
        &sections.file_names,
        &sections.rest,
    ]
}

/// Writes a snapshot of `sections` to `out` a frame at a time, as each is
/// compressed: so it holds one frame's output beyond the sections, where
/// compressing them all on every core held them all, twice.
fn encode_to(out: &mut impl Write, header: &Header, sections: &Sections) -> io::Result<()> {
    let parts = parts(sections);
    out.write_all(MAGIC)?;
    out.write_all(&CONTAINER.to_le_bytes())?;
    out.write_all(&tss_tree::snapshot::LAYOUT.to_le_bytes())?;
    let head = serde_json::to_vec(&header.to_json()).map_err(io::Error::other)?;
    out.write_all(&(head.len() as u32).to_le_bytes())?;
    out.write_all(&head)?;
    out.write_all(&crc32c::crc32c(&head).to_le_bytes())?;
    let mut zstd = zstd::bulk::Compressor::new(1)?;
    let mut packed = Vec::with_capacity(zstd::compress_bound(FRAME));
    let mut frames = 0u32;
    for (section, part) in parts.iter().enumerate() {
        for raw in part.chunks(FRAME) {
            zstd.compress_to_buffer(raw, &mut packed)?;
            out.write_all(&[section as u8])?;
            out.write_all(&(raw.len() as u32).to_le_bytes())?;
            out.write_all(&(packed.len() as u32).to_le_bytes())?;
            out.write_all(&crc32c::crc32c(&packed).to_le_bytes())?;
            out.write_all(&packed)?;
            frames += 1;
        }
    }
    out.write_all(END)?;
    out.write_all(&frames.to_le_bytes())?;
    for part in parts {
        out.write_all(&(part.len() as u64).to_le_bytes())?;
    }
    Ok(())
}

/// Reads only the snapshot's [`Header`] from `path`, without reading or
/// decompressing the tree's frames.
///
/// # Errors
///
/// If the file can't be read, isn't a snapshot this tss reads, or its header
/// is damaged.
pub fn read_header(path: &Path) -> Result<Header, Error> {
    let mut file = fs::File::open(path)?;
    let mut prefix = [0u8; 20];
    match file.read_exact(&mut prefix) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Err(Error::NotSnapshot),
        Err(e) => return Err(Error::Io(e)),
    }
    if &prefix[..8] != MAGIC {
        return Err(Error::NotSnapshot);
    }
    let container = u32::from_le_bytes(prefix[8..12].try_into().expect("4 bytes"));
    let layout = u32::from_le_bytes(prefix[12..16].try_into().expect("4 bytes"));
    if container != CONTAINER || layout != tss_tree::snapshot::LAYOUT {
        return Err(Error::Version);
    }
    let head_len = u32::from_le_bytes(prefix[16..20].try_into().expect("4 bytes")) as usize;
    if head_len > HEADER_MAX {
        return Err(Error::Damaged("a header too long"));
    }
    let mut buf = vec![0u8; head_len + 4];
    match file.read_exact(&mut buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(Error::Damaged("the file ends early"));
        }
        Err(e) => return Err(Error::Io(e)),
    }
    let crc = u32::from_le_bytes(buf[head_len..].try_into().expect("4 bytes"));
    parse_header_bytes(&buf[..head_len], crc)
}

fn parse_header_bytes(head: &[u8], crc: u32) -> Result<Header, Error> {
    if crc != crc32c::crc32c(head) {
        return Err(Error::Damaged("the header's checksum"));
    }
    serde_json::from_slice(head)
        .ok()
        .as_ref()
        .and_then(Header::from_json)
        .ok_or(Error::Damaged("the header"))
}

/// The tree a snapshot at `path` holds, and its header.
///
/// # Errors
///
/// If the file can't be read, isn't a snapshot this tss reads, or is
/// damaged or invalid in any way.
pub fn load(path: &Path) -> Result<(Header, Tree), Error> {
    let (header, sections) = read(path)?;
    Ok((header, Tree::from_sections(&sections)?))
}

/// What a file [`open`] read was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opened {
    Snapshot(Header),
    /// An ncdu export, or gdu's or dfdu's in ncdu's format.
    Ncdu,
}

/// zstd's magic number: a compressed export.
const ZSTD: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// The tree the file at `path` holds, whatever it is: a snapshot, or an
/// ncdu export, plain or compressed with zstd, told apart by their first
/// bytes, not their names.
///
/// # Errors
///
/// If it can't be read, or is none of these, or is damaged.
pub fn open(path: &Path) -> Result<(Tree, Opened), Error> {
    let mut input = io::BufReader::new(fs::File::open(path)?);
    let head = io::BufRead::fill_buf(&mut input)?;
    if head.starts_with(MAGIC) {
        // Read on from what is open, never opened again: a pipe, as
        // /dev/stdin is, can be read only once.
        let (header, sections) = read_snapshot_from(input, MAX_SNAPSHOT_READ, 0)?;
        return Ok((Tree::from_sections(&sections)?, Opened::Snapshot(header)));
    }
    if head.starts_with(&ZSTD) {
        let unpacked = Unpacked::new(input, UNPACKED_FREELY, UNPACKED_MOST)?;
        return Ok((ncdu::import(io::BufReader::new(unpacked), None)?, Opened::Ncdu));
    }
    Ok((ncdu::import(input, None)?, Opened::Ncdu))
}

/// A compressed export unpacks to at most this many times its size, past
/// its first [`UNPACKED_FREELY`] bytes. Names and numbers shrink ten or
/// twenty times; a file that grows a thousandfold was made to fill the
/// memory of whoever opens it.
const UNPACKED_MOST: u64 = 1_000;
const UNPACKED_FREELY: u64 = 64 << 20;

/// Bytes counted as they are taken.
struct Counted<R> {
    input: R,
    taken: u64,
}

impl<R: io::BufRead> io::Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(buf)?;
        self.taken += n as u64;
        Ok(n)
    }
}

impl<R: io::BufRead> io::BufRead for Counted<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.input.fill_buf()
    }

    fn consume(&mut self, n: usize) {
        self.taken += n as u64;
        self.input.consume(n);
    }
}

/// What a zstd stream unpacks to, an error once that is far more than any
/// export holds in as few bytes.
struct Unpacked<R: io::BufRead> {
    unpacker: zstd::stream::read::Decoder<'static, Counted<R>>,
    given: u64,
    freely: u64,
    most: u64,
}

impl<R: io::BufRead> Unpacked<R> {
    /// `input` unpacked: `freely` bytes, and then `most` for each of its
    /// own.
    fn new(input: R, freely: u64, most: u64) -> io::Result<Unpacked<R>> {
        Ok(Unpacked {
            unpacker: zstd::stream::read::Decoder::with_buffer(Counted { input, taken: 0 })?,
            given: 0,
            freely,
            most,
        })
    }
}

impl<R: io::BufRead> io::Read for Unpacked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.unpacker.read(buf)?;
        self.given += n as u64;
        let packed = self.unpacker.get_ref().taken;
        if self.given > self.freely.saturating_add(packed.saturating_mul(self.most)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "it unpacks to far more than an export holds",
            ));
        }
        Ok(n)
    }
}

/// The header and sections of the snapshot at `path`, every frame checked.
///
/// # Errors
///
/// As [`load`].
pub fn read(path: &Path) -> Result<(Header, Sections), Error> {
    let file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    if len > MAX_SNAPSHOT_READ {
        return Err(Error::Damaged("a snapshot too large"));
    }
    read_snapshot_from(file, MAX_SNAPSHOT_READ, len as usize)
}

/// The most of a snapshot read from a stream: its sections at their
/// biggest, with room for the header and the frames' own bytes. A stream
/// that goes on past it, as a pipe fed forever does, is no snapshot.
const MAX_SNAPSHOT_READ: u64 = (MAX_SNAPSHOT_RAW + MAX_SNAPSHOT_RAW / 8 + HEADER_MAX) as u64;

/// The header and sections of the snapshot `input` holds, read to its end
/// but no further than `most` bytes, `likely` that many.
///
/// # Errors
///
/// As [`load`], and if it goes on past `most`.
fn read_snapshot_from(input: impl io::Read, most: u64, likely: usize) -> Result<(Header, Sections), Error> {
    let mut bytes = Vec::with_capacity(likely);
    io::Read::read_to_end(&mut io::Read::take(input, most + 1), &mut bytes)?;
    if bytes.len() as u64 > most {
        return Err(Error::Damaged("a snapshot too large"));
    }
    decode(&bytes)
}

/// The header and sections the snapshot `bytes` hold.
///
/// # Errors
///
/// As [`load`].
pub fn decode(bytes: &[u8]) -> Result<(Header, Sections), Error> {
    let mut r = Cursor(bytes);
    if r.take(8).ok() != Some(MAGIC.as_slice()) {
        return Err(Error::NotSnapshot);
    }
    if r.u32()? != CONTAINER || r.u32()? != tss_tree::snapshot::LAYOUT {
        return Err(Error::Version);
    }
    let head_len = r.u32()? as usize;
    if head_len > HEADER_MAX {
        return Err(Error::Damaged("a header too long"));
    }
    let head = r.take(head_len)?;
    let header = parse_header_bytes(head, r.u32()?)?;
    let mut frames: Vec<(usize, usize, &[u8])> = Vec::new();
    loop {
        if r.0.starts_with(END) {
            r.take(END.len())?;
            break;
        }
        let section = usize::from(r.take(1)?[0]);
        let (raw, packed) = (r.u32()? as usize, r.u32()? as usize);
        let crc = r.u32()?;
        if section >= SECTIONS || raw == 0 || raw > FRAME {
            return Err(Error::Damaged("a frame's section or length"));
        }
        let data = r.take(packed)?;
        if crc32c::crc32c(data) != crc {
            return Err(Error::Damaged("a frame's checksum"));
        }
        frames.push((section, raw, data));
    }
    if r.u32()? as usize != frames.len() {
        return Err(Error::Damaged("the footer's count of frames"));
    }
    let lengths: Vec<u64> = (0..SECTIONS).map(|_| r.u64()).collect::<Result<_, _>>()?;
    if !r.0.is_empty() {
        return Err(Error::Damaged("bytes after the footer"));
    }
    // Validate all section lengths and total decompressed size BEFORE allocating
    // so a decompression bomb is rejected without allocating gigabytes.
    let mut section_lens = [0usize; SECTIONS];
    let mut total_raw = 0usize;
    for (section, slot) in section_lens.iter_mut().enumerate() {
        let raws: Vec<usize> = frames.iter().filter(|f| f.0 == section).map(|f| f.1).collect();
        let whole = raws.iter().rev().skip(1).all(|&raw| raw == FRAME);
        let mut sum = 0usize;
        for &raw in &raws {
            sum = sum.checked_add(raw).ok_or(Error::Damaged("a section's length"))?;
        }
        if !whole || sum as u64 != lengths[section] {
            return Err(Error::Damaged("a section's length"));
        }
        total_raw = total_raw
            .checked_add(sum)
            .filter(|&t| t <= MAX_SNAPSHOT_RAW)
            .ok_or(Error::Damaged("a snapshot too large"))?;
        *slot = sum;
    }
    // Each section is its frames back to back, every one but its last
    // whole, as written: so each frame has its place in the section, and
    // is decompressed straight into it.
    let mut parts: [Vec<u8>; SECTIONS] = section_lens.map(|len| vec![0; len]);
    let mut places: [std::slice::ChunksMut<'_, u8>; SECTIONS] = parts.each_mut().map(|p| p.chunks_mut(FRAME));
    let work: Vec<(&[u8], &mut [u8])> = frames
        .iter()
        .map(|&(section, _, data)| {
            (
                data,
                places[section].next().expect("a place for every frame, counted above"),
            )
        })
        .collect();
    work.into_par_iter()
        .try_for_each(|(data, place)| match zstd::bulk::decompress_to_buffer(data, place) {
            Ok(n) if n == place.len() => Ok(()),
            Ok(_) => Err(Error::Damaged("a frame shorter than it says")),
            Err(_) => Err(Error::Damaged("a frame that doesn't decompress")),
        })?;
    let [dirs, dir_names, files, file_names, rest] = parts;
    Ok((
        header,
        Sections {
            dirs,
            dir_names,
            files,
            file_names,
            rest,
        },
    ))
}

/// Reads values off the front of a file, every read checked.
struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.0.len() < n {
            return Err(Error::Damaged("the file ends early"));
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }

    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8 bytes")))
    }
}

/// Bytes as hex, so a path that isn't UTF-8 survives JSON.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests;
