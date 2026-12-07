//! Lockstep hashing (plan, section 9.2, step 3, as rmlint does it): a size
//! group's files are read block by block, all together, and the group
//! splits the moment its files differ. Two 10 GB files that differ at byte
//! 70 MB cost about 140 MB of reading, not 20 GB, and identical files are
//! read exactly once, with no second pass to confirm them.
//!
//! With a [`HashCache`], files whose hash is remembered aren't read at all.
//! If some of a group's are, the rest are read whole, as only a whole
//! file's hash can be compared with a remembered one; whole hashes reached
//! are remembered.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rayon::prelude::*;
use tracing::warn;

use crate::cache::{HashCache, Key};
use crate::{Candidate, Group, Identity, Opened, Source};

/// The first block read of each file; each after is twice the one before,
/// up to [`LAST_BLOCK`].
pub const FIRST_BLOCK: usize = 64 << 10;
pub const LAST_BLOCK: usize = 16 << 20;

/// Comparing bytes as well (`--duplicates-paranoid`, as rmlint's paranoid
/// mode), each of a set's kinds of block is kept while the set is read:
/// blocks shrink so that takes no more than this.
pub const PARANOID_MEMORY: usize = 64 << 20;

/// A group's files are read together, a block each at once, in as much
/// memory as this a reader: so a group of big files keeps several cores
/// busy reading and hashing, not one.
pub const READ_MEMORY: usize = 16 << 20;

/// Maximum open file handles one lockstep group holds simultaneously. With up
/// to 8 reader threads (`order::readers()`), `8 * 24 = 192` stays safely below
/// default `RLIMIT_NOFILE = 256` on macOS while keeping normal size groups open
/// without reopening.
const MAX_OPEN_PER_GROUP: usize = 24;

/// What hashing one size group came to.
#[derive(Debug, Default)]
pub struct Lockstep {
    /// The copies found: two files or more each.
    pub groups: Vec<Group>,
    /// Names dropped as another name of a file already in the group.
    pub same_file: usize,
    /// Files that couldn't be opened or read, or changed length meanwhile.
    pub failed: Vec<(PathBuf, io::Error)>,
}

/// A file being read.
struct Member<F> {
    candidate: Candidate,
    /// Kept open for normal-sized groups (`<= MAX_OPEN_PER_GROUP`); `None` in
    /// huge groups (or 0-byte groups) so handles are opened per chunk and
    /// immediately released.
    file: Option<F>,
    identity: Identity,
    /// True when the source reported an exact file length on open, so we also
    /// verify 0 bytes exist past `size` before accepting or caching a hash.
    known_len: bool,
    hasher: blake3::Hasher,
    /// What its hash is remembered under.
    key: Option<Key>,
}

/// Blocks at least this long are hashed across every core.
const PARALLEL: usize = 1 << 20;

/// Adds `bytes` to `hasher`: a large block across the threads of the pool
/// the reader runs in, so a size group of big files, read by one reader,
/// doesn't wait on one core.
fn feed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    if bytes.len() >= PARALLEL {
        hasher.update_rayon(bytes);
    } else {
        hasher.update(bytes);
    }
}

/// Files that agree so far: if paranoid, with the block they agree on.
type Kind<F> = (Vec<u8>, Vec<Member<F>>);

/// What `opened`, of `size` bytes, is remembered under, if anything.
fn key_of<F>(opened: &Opened<F>, size: u64) -> Option<Key> {
    Some(Key {
        identity: opened.identity,
        size,
        stamp: opened.stamp?,
    })
}

fn length_changed(actual: u64, expected: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("file length changed ({actual} bytes where {expected} were)"),
    )
}

fn file_grew(expected: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("file grew past {expected} bytes while reading"),
    )
}

fn reopen_member<S: Source>(source: &S, m: &Member<S::File>, size: u64) -> io::Result<S::File> {
    let opened = source.open(&m.candidate.path)?;
    if opened.identity != m.identity {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file was replaced while reading",
        ));
    }
    if let Some(actual) = opened.len
        && actual != size
    {
        return Err(length_changed(actual, size));
    }
    Ok(opened.file)
}

/// Verifies that no bytes exist past `size` (for sources that know file length).
fn verify_eof<S: Source>(source: &S, file: &mut S::File, size: u64, known_len: bool) -> io::Result<()> {
    if !known_len {
        return Ok(());
    }
    let mut extra = [0u8; 1];
    if source.read_at(file, size, &mut extra)? > 0 {
        return Err(file_grew(size));
    }
    Ok(())
}

/// Hashes `candidates`, files of one size, in lockstep, reading through
/// `buf` and adding every byte read to `read`, remembering whole hashes in
/// `cache`. Before each block `go` is asked whether to go on, and may wait
/// (a pause); if it says no, nothing is found. If `paranoid`, files agree
/// only if their bytes do too, not only their hashes, and no remembered
/// hash stands in for reading.
pub fn lockstep<S: Source>(
    source: &S,
    candidates: Vec<Candidate>,
    buf: &mut Vec<u8>,
    read: &AtomicU64,
    go: &(dyn Fn() -> bool + Sync),
    cache: Option<&HashCache>,
    paranoid: bool,
) -> Lockstep {
    let mut out = Lockstep::default();
    let Some(size) = candidates.first().map(|c| c.size) else {
        return out;
    };
    let mut keep_open = size > 0 && candidates.len() <= MAX_OPEN_PER_GROUP;
    let mut seen: HashSet<Identity> = HashSet::new();
    let mut members = Vec::with_capacity(candidates.len());
    let mut known: Vec<(Candidate, blake3::Hash)> = Vec::new();
    for mut candidate in candidates {
        match source.open(&candidate.path) {
            Ok(opened) => {
                if let Some(actual) = opened.len
                    && actual != size
                {
                    let e = length_changed(actual, size);
                    warn!(path = %candidate.path.display(), "a possible duplicate changed length: {e}");
                    out.failed.push((candidate.path, e));
                    continue;
                }
                if !seen.insert(opened.identity) {
                    out.same_file += 1;
                    continue;
                }
                let key = key_of(&opened, size);
                match key.zip(cache.filter(|_| !paranoid)).and_then(|(k, c)| c.get(&k)) {
                    Some(hash) => {
                        candidate.data = source.data(&opened.file, opened.identity);
                        known.push((candidate, hash));
                    }
                    None => members.push(Member {
                        candidate,
                        file: keep_open.then_some(opened.file),
                        identity: opened.identity,
                        known_len: opened.len.is_some(),
                        hasher: blake3::Hasher::new(),
                        key,
                    }),
                }
            }
            Err(e) => {
                warn!(path = %candidate.path.display(), "can't open a possible duplicate: {e}");
                out.failed.push((candidate.path, e));
            }
        }
    }
    if !known.is_empty() {
        let (groups, failed) = settle(source, known, members, buf, read, go, cache);
        out.groups = groups;
        out.failed.extend(failed);
        return out;
    }
    let mut sets = vec![members];
    let (mut offset, mut block) = (0u64, FIRST_BLOCK);
    loop {
        sets.retain(|s| s.len() >= 2);
        if sets.is_empty() || offset >= size {
            break;
        }
        if !go() {
            sets.clear();
            break;
        }
        let total_remaining: usize = sets.iter().map(Vec::len).sum();
        if !keep_open && total_remaining <= MAX_OPEN_PER_GROUP {
            keep_open = true;
        }
        let widest = sets.iter().map(Vec::len).max().unwrap_or(1);
        let block_now = if paranoid {
            block.min((PARANOID_MEMORY / widest).max(4096))
        } else {
            block
        };
        let len = block_now.min(usize::try_from(size - offset).unwrap_or(usize::MAX));
        // The files are read together, each into its own part of `buf`, as
        // many at once as fit in READ_MEMORY and within MAX_OPEN_PER_GROUP.
        let together = (READ_MEMORY / len).clamp(1, MAX_OPEN_PER_GROUP);
        let mut next = Vec::with_capacity(sets.len());
        for mut set in sets {
            // The files that still agree, by the hash of everything read;
            // if paranoid, split again by this block's bytes.
            let mut agreeing: HashMap<blake3::Hash, Vec<Kind<S::File>>> = HashMap::new();
            while !set.is_empty() {
                let mut now: Vec<Member<S::File>> = set.drain(..together.min(set.len())).collect();
                buf.resize(now.len() * len, 0);
                let got: Vec<io::Result<usize>> = now
                    .par_iter_mut()
                    .zip(buf.par_chunks_mut(len))
                    .map(|(m, block)| {
                        if m.file.is_none() {
                            m.file = Some(reopen_member(source, m, size)?);
                        }
                        let file = m.file.as_mut().expect("opened above");
                        let n = source.read_at(file, offset, block)?;
                        if n == len {
                            read.fetch_add(len as u64, Ordering::Relaxed);
                            feed(&mut m.hasher, block);
                        }
                        if !keep_open {
                            m.file = None;
                        }
                        Ok(n)
                    })
                    .collect();
                for ((m, block), got) in now.into_iter().zip(buf.chunks(len)).zip(got) {
                    match got {
                        Ok(n) if n == len => {
                            let kinds = agreeing.entry(m.hasher.finalize()).or_default();
                            match kinds
                                .iter_mut()
                                .find(|(bytes, _)| !paranoid || bytes.as_slice() == block)
                            {
                                Some((_, members)) => members.push(m),
                                None => {
                                    if !kinds.is_empty() {
                                        warn!(path = %m.candidate.path.display(), "a BLAKE3 hash matched different bytes");
                                    }
                                    kinds.push((if paranoid { block.to_vec() } else { Vec::new() }, vec![m]));
                                }
                            }
                        }
                        Ok(n) => {
                            let e = io::Error::new(io::ErrorKind::UnexpectedEof, format!("{n} bytes where {len} were"));
                            warn!(path = %m.candidate.path.display(), "a possible duplicate changed length: {e}");
                            out.failed.push((m.candidate.path, e));
                        }
                        Err(e) => {
                            warn!(path = %m.candidate.path.display(), "can't read a possible duplicate: {e}");
                            out.failed.push((m.candidate.path, e));
                        }
                    }
                }
            }
            next.extend(agreeing.into_values().flatten().map(|(_, members)| members));
        }
        sets = next;
        offset += len as u64;
        block = (block * 2).min(LAST_BLOCK);
    }
    let mut groups = Vec::with_capacity(sets.len());
    for set in sets {
        let hash = set[0].hasher.finalize();
        let mut verified = Vec::with_capacity(set.len());
        let mut keys_to_cache = Vec::with_capacity(set.len());
        for mut m in set {
            let mut file = match m.file.take() {
                Some(f) => f,
                None => match reopen_member(source, &m, size) {
                    Ok(f) => f,
                    Err(e) => {
                        warn!(path = %m.candidate.path.display(), "a possible duplicate changed: {e}");
                        out.failed.push((m.candidate.path, e));
                        continue;
                    }
                },
            };
            if let Err(e) = verify_eof(source, &mut file, size, m.known_len) {
                warn!(path = %m.candidate.path.display(), "a possible duplicate changed length: {e}");
                out.failed.push((m.candidate.path, e));
                continue;
            }
            if let Some(key) = m.key {
                keys_to_cache.push(key);
            }
            let data = source.data(&file, m.identity);
            verified.push(Candidate { data, ..m.candidate });
        }
        if verified.len() >= 2 {
            if let Some(cache) = cache {
                for key in keys_to_cache {
                    cache.put(key, hash);
                }
            }
            groups.push(Group {
                size,
                hash,
                members: verified,
            });
        }
    }
    out.groups = groups;
    out
}

/// A group some of whose hashes are remembered, `known`: the rest,
/// `unknown`, are read whole, and all are grouped by hash. The copies
/// found, and the files that couldn't be read; nothing if stopped.
fn settle<S: Source>(
    source: &S,
    mut known: Vec<(Candidate, blake3::Hash)>,
    unknown: Vec<Member<S::File>>,
    buf: &mut Vec<u8>,
    read: &AtomicU64,
    go: &(dyn Fn() -> bool + Sync),
    cache: Option<&HashCache>,
) -> (Vec<Group>, Vec<(PathBuf, io::Error)>) {
    let mut failed = Vec::new();
    for mut m in unknown {
        let mut file = match m.file.take() {
            Some(f) => f,
            None => match reopen_member(source, &m, m.candidate.size) {
                Ok(f) => f,
                Err(e) => {
                    warn!(path = %m.candidate.path.display(), "can't reopen a possible duplicate: {e}");
                    failed.push((m.candidate.path, e));
                    continue;
                }
            },
        };
        match rest(source, &mut file, m.candidate.size, m.known_len, buf, read, go) {
            Ok(Some(hash)) => {
                if let Some((key, cache)) = m.key.zip(cache) {
                    cache.put(key, hash);
                }
                let data = source.data(&file, m.identity);
                known.push((Candidate { data, ..m.candidate }, hash));
            }
            Ok(None) => return (Vec::new(), failed),
            Err(e) => {
                warn!(path = %m.candidate.path.display(), "can't read a possible duplicate: {e}");
                failed.push((m.candidate.path, e));
            }
        }
    }
    let size = known[0].0.size;
    let mut by_hash: HashMap<blake3::Hash, Vec<Candidate>> = HashMap::new();
    for (c, h) in known {
        by_hash.entry(h).or_default().push(c);
    }
    let groups = by_hash
        .into_iter()
        .filter(|(_, members)| members.len() >= 2)
        .map(|(hash, members)| Group { size, hash, members })
        .collect();
    (groups, failed)
}

/// The hash of `file`'s `size` bytes, read through `buf` in blocks, each
/// added to `read`; none if `go` says to stop.
///
/// # Errors
///
/// If it can't be read, is shorter than `size`, or grew past `size`.
fn rest<S: Source>(
    source: &S,
    file: &mut S::File,
    size: u64,
    known_len: bool,
    buf: &mut Vec<u8>,
    read: &AtomicU64,
    go: &(dyn Fn() -> bool + Sync),
) -> io::Result<Option<blake3::Hash>> {
    let mut hasher = blake3::Hasher::new();
    let (mut offset, mut block) = (0u64, FIRST_BLOCK);
    while offset < size {
        if !go() {
            return Ok(None);
        }
        let len = block.min(usize::try_from(size - offset).unwrap_or(usize::MAX));
        buf.resize(len, 0);
        let n = source.read_at(file, offset, &mut buf[..len])?;
        read.fetch_add(n as u64, Ordering::Relaxed);
        if n < len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("{n} bytes where {len} were"),
            ));
        }
        feed(&mut hasher, &buf[..len]);
        offset += len as u64;
        block = (block * 2).min(LAST_BLOCK);
    }
    if !go() {
        return Ok(None);
    }
    verify_eof(source, file, size, known_len)?;
    Ok(Some(hasher.finalize()))
}

/// The hash of `c`'s whole contents, read through `buf`, every byte added
/// to `read`, or remembered in `cache`, stopping early if `go` returns false.
pub(crate) fn whole_until<S: Source>(
    source: &S,
    c: &Candidate,
    buf: &mut Vec<u8>,
    read: &AtomicU64,
    cache: Option<&HashCache>,
    go: &(dyn Fn() -> bool + Sync),
) -> io::Result<Option<blake3::Hash>> {
    if !go() {
        return Ok(None);
    }
    let mut opened = source.open(&c.path)?;
    if let Some(actual) = opened.len
        && actual != c.size
    {
        return Err(length_changed(actual, c.size));
    }
    let key = key_of(&opened, c.size);
    if let Some(hash) = key.zip(cache).and_then(|(k, cache)| cache.get(&k)) {
        return Ok(Some(hash));
    }
    let Some(hash) = rest(source, &mut opened.file, c.size, opened.len.is_some(), buf, read, go)? else {
        return Ok(None);
    };
    if let Some((key, cache)) = key.zip(cache) {
        cache.put(key, hash);
    }
    Ok(Some(hash))
}

/// The hash of `c`'s whole contents, read through `buf`, every byte added
/// to `read`, or remembered in `cache`: for a small file inside a folder
/// that may have a copy.
///
/// # Errors
///
/// If it can't be opened or read, or isn't as long as the scan saw.
pub fn whole<S: Source>(
    source: &S,
    c: &Candidate,
    buf: &mut Vec<u8>,
    read: &AtomicU64,
    cache: Option<&HashCache>,
) -> io::Result<blake3::Hash> {
    Ok(whole_until(source, c, buf, read, cache, &|| true)?.expect("never stopped"))
}
