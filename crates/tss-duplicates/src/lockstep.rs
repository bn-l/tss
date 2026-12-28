//! Lockstep hashing (plan, section 9.2, step 3, as rmlint does it): a size
//! group's files are read block by block, all together, and the group
//! splits the moment its files differ. Two 10 GB files that differ at byte
//! 70 MB cost about 140 MB of reading, not 20 GB, and identical files are
//! read exactly once, with no second pass to confirm them.
//!
//! With a [`HashCache`], what was learned of each file is remembered: the
//! hash of its bytes to the end of each block, as far as it was read, and
//! its whole hash if it was read to the end. A file learned of before is
//! told apart by that and not read, so a second look reads no more than the
//! first, and a third, with nothing changed, reads nothing
//! (PLAN_responsive-interface.md, 6.1).

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use rayon::prelude::*;
use tracing::{debug, warn};
use tss_strings::{STRINGS, fill};

use crate::cache::{HashCache, Key, Learned, PREFIXES, Prefix, prefix};
use crate::source::replaced;
use crate::{Candidate, Group, Identity, Opened, Source};

/// The first block read of each file; each after is twice the one before,
/// up to [`LAST_BLOCK`].
pub const FIRST_BLOCK: usize = 64 << 10;
/// Read ahead while the block before is hashed, 4 MiB blocks were as quick
/// as 16 MiB, in half the memory, and split groups sooner
/// (PLAN_responsive-interface.md, 6.3).
pub const LAST_BLOCK: usize = 4 << 20;

/// After the first block, each file's last bytes, this many, are read and a
/// group splits by them, as fclones checks a suffix: files that differ only
/// near their end are told apart without reading them whole. Copies read
/// these bytes twice.
pub const END: usize = 4 << 10;

/// The end is checked only where at least this much is left to read past
/// the first block: a smaller rest is about as cheap to read as to check.
const END_FROM: u64 = 256 << 10;

/// On a spinning disk reading a file's end costs a seek, as long as reading
/// half a megabyte, so the end is checked only where this much is left.
const END_FROM_SPINNING: u64 = 64 << 20;

/// How a size group's files are compared.
#[derive(Clone, Copy, Debug, Default)]
pub struct Compare {
    /// Files agree only if their bytes do too, not only their hashes
    /// (`--duplicates-paranoid`), and nothing remembered stands in for
    /// reading.
    pub paranoid: bool,
    /// The files are on a spinning disk ([`END_FROM_SPINNING`]).
    pub spinning: bool,
}

/// Blocks at least this long are read ahead on a thread of their own while
/// the one before is hashed: reading and hashing a big file each take about
/// as long, and one waiting on the other wasted half of each.
const READ_AHEAD: usize = 1 << 20;

/// Comparing bytes as well (`--duplicates-paranoid`, as rmlint's paranoid
/// mode), each of a set's kinds of block is kept while the set is read:
/// blocks shrink so that takes no more than this.
pub const PARANOID_MEMORY: usize = 64 << 20;

/// A group's files are read together, a block each at once, in as much
/// memory as this a group: so a group of big files keeps several cores
/// busy reading and hashing, not one. Groups are hashed one a core at
/// most, so this was 16 MiB with eight readers; with more readers queued,
/// every core is on a group, and a quarter of that was as quick.
pub const READ_MEMORY: usize = 4 << 20;

/// At most this many groups are read ahead at once ([`Ahead`]), each
/// holding up to three of the largest blocks: on a machine of many cores,
/// as many as eight readers did. The others read each block in its turn,
/// which, with that many reading, keeps the disk busy as well.
const AHEAD_MOST: usize = 8;

/// Readers reading ahead now, across every finder.
static AHEAD: AtomicUsize = AtomicUsize::new(0);

/// One of the [`AHEAD_MOST`] places to read ahead, given back as it drops.
struct AheadSlot;

impl AheadSlot {
    fn take() -> Option<AheadSlot> {
        AHEAD
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < AHEAD_MOST).then_some(n + 1)
            })
            .ok()
            .map(|_| AheadSlot)
    }
}

impl Drop for AheadSlot {
    fn drop(&mut self) {
        AHEAD.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Maximum open file handles one lockstep group holds simultaneously, so
/// normal size groups stay open without reopening; [`crate::order::readers`]
/// keeps the readers' handles in all within the open-file limit.
pub(crate) const MAX_OPEN_PER_GROUP: usize = 24;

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

/// A file of a size group: read, or told apart by what was learned of it
/// on an earlier run (PLAN_responsive-interface.md, 6.1), until that runs
/// out.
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
    /// What was learned of it before; none, it is read from the start.
    learned: Option<Learned>,
    /// It is being read, not told apart by what was learned of it.
    reading: bool,
    /// The hashes of its first bytes, to each block's end, as it is read.
    prefixes: Vec<Prefix>,
    /// The hash of its last [`END`] bytes, if read this run.
    end: Option<Prefix>,
    /// Which stored copy of its bytes it is ([`Candidate::data`]), read as
    /// it is opened.
    data: Option<(u64, u64)>,
    /// Only looked at: told apart by what was learned of it, it was never
    /// opened, and which stored copy it is is asked once it is, or at the
    /// end if it is a copy.
    looked: bool,
    /// Its clones: files storing the same bytes, so of the same contents,
    /// which take its result without being read (PLAN_responsive-
    /// interface.md, 6.4).
    clones: Vec<Member<F>>,
}

/// How many files a set of `members` stands for, each with its clones.
fn files<F>(members: &[Member<F>]) -> usize {
    members.iter().map(|m| 1 + m.clones.len()).sum()
}

impl<F> Member<F> {
    /// Starts reading it, what was learned of it run out: its first `upto`
    /// bytes, `file`'s, read again through `block` into a hash of its own,
    /// which it takes, with the prefixes learned, only once they all are. A
    /// read failing part way leaves it as it was, to be read from the start
    /// again, not on from where the failure left its hash.
    fn start_reading<S: Source<File = F>>(
        &mut self,
        source: &S,
        file: &mut F,
        upto: u64,
        block: &mut [u8],
        read: &AtomicU64,
    ) -> io::Result<()> {
        let mut hasher = blake3::Hasher::new();
        catch_up(source, file, &mut hasher, upto, block, read)?;
        self.hasher = hasher;
        self.prefixes = self.learned.as_ref().map(|l| l.prefixes.clone()).unwrap_or_default();
        self.reading = true;
        Ok(())
    }

    /// The hash of its last [`END`] bytes: read this run, or learned before.
    fn end(&self) -> Option<Prefix> {
        self.end.or_else(|| self.learned.as_ref()?.end)
    }

    /// It isn't read, its whole hash being known from what was learned.
    fn known_whole(&self) -> bool {
        !self.reading && self.learned.as_ref().is_some_and(|l| l.whole.is_some())
    }

    /// Whether what was learned of it tells what it agrees by at the end of
    /// block `round`, the file's last if `last`.
    fn knows(&self, round: usize, last: bool) -> bool {
        self.learned.as_ref().is_some_and(|l| match last {
            true => l.whole.is_some(),
            false => l.prefixes.get(round).is_some(),
        })
    }

    /// What it agrees with others by at the end of block `round`: the hash
    /// of everything read, whole at the file's end.
    fn agrees_by(&self, round: usize, last: bool) -> Agree {
        match (&self.learned, self.reading, last) {
            (_, true, true) => Agree::Whole(self.hasher.finalize()),
            (_, true, false) => Agree::Prefix(prefix(&self.hasher.finalize())),
            (Some(l), false, true) => Agree::Whole(l.whole.expect("known")),
            (Some(l), false, false) => Agree::Prefix(l.prefixes[round]),
            (None, false, _) => unreachable!("a member not read was learned of"),
        }
    }
}

/// What files agree by, block by block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Agree {
    Prefix(Prefix),
    Whole(blake3::Hash),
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

/// Logs that a possible copy at `path` couldn't be read, or changed: what
/// happened at warn, and its path only at debug, so the log names no file
/// unless asked to.
pub(crate) fn not_read(path: &std::path::Path, what: &str, e: Option<&dyn std::fmt::Display>) {
    match e {
        Some(e) => warn!("{what}: {e}"),
        None => warn!("{what}"),
    }
    debug!(path = %path.display(), "{what}");
}

fn length_changed(actual: u64, expected: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        fill(
            STRINGS.duplicates.length_changed,
            &[("actual", &actual), ("expected", &expected)],
        ),
    )
}

fn file_grew(expected: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        fill(STRINGS.duplicates.grew, &[("expected", &expected)]),
    )
}

/// Opens `m` again, or for the first time if it was only looked at: then
/// which stored copy it is is asked too.
fn reopen_member<S: Source>(source: &S, m: &mut Member<S::File>, size: u64) -> io::Result<S::File> {
    let opened = source.open(&m.candidate.path)?;
    if opened.identity != m.identity {
        return Err(replaced());
    }
    if let Some(actual) = opened.len
        && actual != size
    {
        return Err(length_changed(actual, size));
    }
    if std::mem::take(&mut m.looked) {
        m.data = source.data(&opened.file, m.identity);
    }
    Ok(opened.file)
}

/// The member for `candidate`, of `size` bytes, if it can be told apart by
/// what `cache` remembers of it without opening it: it is only looked at.
/// `None` if it must be opened; an error if it can't be looked at.
fn looked_at<S: Source>(
    source: &S,
    candidate: &Candidate,
    size: u64,
    cache: &HashCache,
) -> io::Result<Option<(Key, Learned)>> {
    let Some(looked) = source.look(&candidate.path)? else {
        return Ok(None);
    };
    if looked.len != size {
        return Err(length_changed(looked.len, size));
    }
    let key = Key {
        identity: looked.identity,
        size,
        stamp: looked.stamp,
    };
    Ok(cache.learned(&key).map(|learned| (key, learned)))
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

/// `m`, if `got` is all `len` bytes asked of it; else it goes to `failed`,
/// and the log says why.
fn read_all<F>(
    m: Member<F>,
    got: io::Result<usize>,
    len: usize,
    failed: &mut Vec<(PathBuf, io::Error)>,
) -> Option<Member<F>> {
    let e = match got {
        Ok(n) if n == len => return Some(m),
        Ok(n) => {
            let e = io::Error::new(
                io::ErrorKind::UnexpectedEof,
                fill(STRINGS.duplicates.short_read, &[("got", &n), ("expected", &len)]),
            );
            not_read(&m.candidate.path, "a possible duplicate changed length", Some(&e));
            e
        }
        Err(e) => {
            not_read(&m.candidate.path, "can't read a possible duplicate", Some(&e));
            e
        }
    };
    failed.push((m.candidate.path, e));
    None
}

/// Splits each of `sets`, files of `size` bytes read to `offset`, by their
/// last [`END`] bytes' hash, where enough is left to be worth it: learned
/// before, or read now. A file alone, which is set apart next anyway, is
/// left as it is, as is a set holding a file whose whole hash was learned
/// and its end not: that file would be opened only to read its end, and
/// isn't read at all otherwise. Files that can't be read go to `failed`.
#[allow(clippy::too_many_arguments)]
fn split_by_end<S: Source>(
    source: &S,
    sets: Vec<Vec<Member<S::File>>>,
    size: u64,
    offset: u64,
    compare: Compare,
    keep_open: bool,
    buf: &mut Vec<u8>,
    read: &AtomicU64,
    failed: &mut Vec<(PathBuf, io::Error)>,
) -> Vec<Vec<Member<S::File>>> {
    let from = if compare.spinning { END_FROM_SPINNING } else { END_FROM };
    if size.saturating_sub(offset) < from {
        return sets;
    }
    let mut out = Vec::with_capacity(sets.len());
    for mut set in sets {
        if files(&set) < 2 || set.iter().any(|m| m.known_whole() && m.end().is_none()) {
            out.push(set);
            continue;
        }
        buf.resize(set.len() * END, 0);
        let got: Vec<io::Result<usize>> = set
            .par_iter_mut()
            .zip(buf.par_chunks_mut(END))
            .map(|(m, end)| {
                if m.end().is_some() {
                    return Ok(END);
                }
                if m.file.is_none() {
                    m.file = Some(reopen_member(source, m, size)?);
                }
                let n = source.read_at(m.file.as_mut().expect("opened above"), size - END as u64, end)?;
                if n == END {
                    read.fetch_add(END as u64, Ordering::Relaxed);
                    m.end = Some(prefix(&blake3::hash(end)));
                }
                if !keep_open {
                    m.file = None;
                }
                Ok(n)
            })
            .collect();
        let mut by_end: HashMap<Prefix, Vec<Member<S::File>>> = HashMap::new();
        for (m, got) in set.into_iter().zip(got) {
            if let Some(m) = read_all(m, got, END, failed) {
                by_end.entry(m.end().expect("learned or read")).or_default().push(m);
            }
        }
        out.extend(by_end.into_values());
    }
    out
}

/// Hashes `candidates`, files of one size, in lockstep, reading through
/// `buf` and adding every byte read to `read`, remembering in `cache` what
/// was learned of each. A file learned of before is told apart by that, and
/// read only if it still agrees with another past what was learned: then
/// from the start, as a hash can't be resumed. Such a file is looked at,
/// not opened, where the source can: opening costs the OS several times as
/// much, and on `/` (10 Dec) opening files remembered took the stage 13.7 s. Before each block `go` is
/// asked whether to go on, and may wait (a pause); if it says no, nothing is
/// found. After the first block, files are split by their last bytes
/// ([`END`]). `compare` says whether bytes are compared as well as hashes,
/// and whether the disk spins.
pub fn lockstep<S: Source>(
    source: &S,
    candidates: Vec<Candidate>,
    buf: &mut Vec<u8>,
    read: &AtomicU64,
    go: &(dyn Fn() -> bool + Sync),
    cache: Option<&HashCache>,
    compare: Compare,
) -> Lockstep {
    let Compare { paranoid, .. } = compare;
    let mut out = Lockstep::default();
    let Some(size) = candidates.first().map(|c| c.size) else {
        return out;
    };
    let cache = cache.filter(|_| !paranoid);
    let mut keep_open = size > 0 && candidates.len() <= MAX_OPEN_PER_GROUP;
    let mut seen: HashSet<Identity> = HashSet::new();
    let mut members = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let known = match cache.map(|c| looked_at(source, &candidate, size, c)) {
            Some(Ok(known)) => known,
            Some(Err(e)) => {
                let what = if e.kind() == io::ErrorKind::InvalidData {
                    "a possible duplicate changed length"
                } else {
                    "can't look at a possible duplicate"
                };
                not_read(&candidate.path, what, Some(&e));
                out.failed.push((candidate.path, e));
                continue;
            }
            None => None,
        };
        if let Some((key, learned)) = known {
            if !seen.insert(key.identity) {
                out.same_file += 1;
                continue;
            }
            members.push(Member {
                candidate,
                file: None,
                identity: key.identity,
                known_len: true,
                hasher: blake3::Hasher::new(),
                key: Some(key),
                learned: Some(learned),
                // An empty file is read as it is opened: there is nothing
                // to read, and its hash is that of nothing, whatever was
                // learned of it.
                reading: size == 0,
                prefixes: Vec::new(),
                end: None,
                data: None,
                looked: true,
                clones: Vec::new(),
            });
            continue;
        }
        match source.open(&candidate.path) {
            Ok(opened) => {
                if let Some(actual) = opened.len
                    && actual != size
                {
                    let e = length_changed(actual, size);
                    not_read(&candidate.path, "a possible duplicate changed length", Some(&e));
                    out.failed.push((candidate.path, e));
                    continue;
                }
                if !seen.insert(opened.identity) {
                    out.same_file += 1;
                    continue;
                }
                let key = key_of(&opened, size);
                let learned = key.zip(cache).and_then(|(k, c)| c.learned(&k));
                let data = source.data(&opened.file, opened.identity);
                members.push(Member {
                    candidate,
                    file: keep_open.then_some(opened.file),
                    identity: opened.identity,
                    known_len: opened.len.is_some(),
                    hasher: blake3::Hasher::new(),
                    key,
                    reading: size == 0 || learned.is_none(),
                    learned,
                    prefixes: Vec::new(),
                    end: None,
                    data,
                    looked: false,
                    clones: Vec::new(),
                });
            }
            Err(e) => {
                not_read(&candidate.path, "can't open a possible duplicate", Some(&e));
                out.failed.push((candidate.path, e));
            }
        }
    }
    // A big file's next block is read on a thread of its own while the one
    // before is hashed, once there is one.
    std::thread::scope(|scope| {
        let mut ahead: Option<Ahead<'_, '_, S>> = None;
        // One of each family of clones is read; paranoid, every file is.
        let members = if paranoid { members } else { families(members) };
        let mut sets = vec![members];
        // Sets settled by the whole hashes learned of every member.
        let mut settled: Vec<Vec<Member<S::File>>> = Vec::new();
        let (mut offset, mut block, mut round) = (0u64, FIRST_BLOCK, 0usize);
        loop {
            // A file set apart: what was learned of it is remembered.
            let (apart, together): (Vec<_>, Vec<_>) = sets.into_iter().partition(|s| files(s) < 2);
            sets = together;
            for m in apart.into_iter().flatten() {
                remember(cache, m, None);
            }
            if sets.is_empty() || offset >= size {
                break;
            }
            if !go() {
                return out;
            }
            let (known, unknown): (Vec<_>, Vec<_>) = sets.into_iter().partition(|s| s.iter().all(Member::known_whole));
            settled.extend(known);
            sets = unknown;
            if sets.is_empty() {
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
            let last = offset + len as u64 == size;
            // The files are read together, each into its own part of `buf`, as
            // many at once as fit in READ_MEMORY and within MAX_OPEN_PER_GROUP.
            let together = (READ_MEMORY / len).clamp(1, MAX_OPEN_PER_GROUP);
            let mut next = Vec::with_capacity(sets.len());
            for set in sets {
                // The files that still agree, by the hash of everything read;
                // if paranoid, split again by this block's bytes.
                let mut agreeing: HashMap<Agree, Vec<Kind<S::File>>> = HashMap::new();
                let (mut to_read, told): (Vec<_>, Vec<_>) =
                    set.into_iter().partition(|m| m.reading || !m.knows(round, last));
                for m in told {
                    let by = m.agrees_by(round, last);
                    agreeing.entry(by).or_default().push((Vec::new(), vec![m]));
                }
                // Once reading ahead, on to the end: a last block shorter than
                // the threshold may be read already. A reader finding no place
                // free to read ahead asks again next round.
                if ahead.is_none() && len >= READ_AHEAD && !paranoid {
                    ahead = Ahead::start(scope, source);
                }
                if let Some(ahead) = ahead.as_mut() {
                    let then = (!last).then(|| {
                        let at = offset + len as u64;
                        (
                            at,
                            (block * 2)
                                .min(LAST_BLOCK)
                                .min(usize::try_from(size - at).unwrap_or(usize::MAX)),
                        )
                    });
                    let got = ahead.round(source, &mut to_read, offset, len, then, size, keep_open, read);
                    for (m, got) in to_read.drain(..).zip(got) {
                        let Some(mut m) = read_all(m, got, len, &mut out.failed) else {
                            continue;
                        };
                        let by = m.agrees_by(round, last);
                        if let Agree::Prefix(p) = by
                            && m.prefixes.len() == round
                            && round < PREFIXES
                        {
                            m.prefixes.push(p);
                        }
                        agreeing.entry(by).or_default().push((Vec::new(), vec![m]));
                    }
                }
                while !to_read.is_empty() {
                    let mut now: Vec<Member<S::File>> = to_read.drain(..together.min(to_read.len())).collect();
                    buf.resize(now.len() * len, 0);
                    let got: Vec<io::Result<usize>> = now
                        .par_iter_mut()
                        .zip(buf.par_chunks_mut(len))
                        .map(|(m, block)| {
                            let mut file = match m.file.take() {
                                Some(f) => f,
                                None => reopen_member(source, m, size)?,
                            };
                            // What was learned of it ran out: read from the start.
                            if !m.reading {
                                m.start_reading(source, &mut file, offset, block, read)?;
                            }
                            let n = source.read_at(&mut file, offset, block)?;
                            if n == len {
                                read.fetch_add(len as u64, Ordering::Relaxed);
                                feed(&mut m.hasher, block);
                            }
                            if keep_open {
                                m.file = Some(file);
                            }
                            Ok(n)
                        })
                        .collect();
                    for ((m, block), got) in now.into_iter().zip(buf.chunks(len)).zip(got) {
                        let Some(mut m) = read_all(m, got, len, &mut out.failed) else {
                            continue;
                        };
                        let by = m.agrees_by(round, last);
                        if let Agree::Prefix(p) = by
                            && m.prefixes.len() == round
                            && round < PREFIXES
                        {
                            m.prefixes.push(p);
                        }
                        let kinds = agreeing.entry(by).or_default();
                        match kinds
                            .iter_mut()
                            .find(|(bytes, _)| !paranoid || bytes.as_slice() == block)
                        {
                            Some((_, members)) => members.push(m),
                            None => {
                                if !kinds.is_empty() {
                                    not_read(&m.candidate.path, "a BLAKE3 hash matched different bytes", None);
                                }
                                kinds.push((if paranoid { block.to_vec() } else { Vec::new() }, vec![m]));
                            }
                        }
                    }
                }
                // Those learned of and those read that agree by one hash are one
                // kind; paranoid, only those read are ever there.
                next.extend(
                    agreeing
                        .into_values()
                        .map(|kinds| kinds.into_iter().flat_map(|(_, m)| m).collect()),
                );
            }
            sets = next;
            offset += len as u64;
            block = (block * 2).min(LAST_BLOCK);
            round += 1;
            if round == 1 {
                sets = split_by_end(
                    source,
                    sets,
                    size,
                    offset,
                    compare,
                    keep_open,
                    buf,
                    read,
                    &mut out.failed,
                );
            }
        }
        // Sets read to the end agree by their whole hash; those settled by what
        // was learned are split by it.
        let mut whole: Vec<(blake3::Hash, Vec<Member<S::File>>)> = sets
            .into_iter()
            .map(|set| {
                let hash = match set[0].agrees_by(round.saturating_sub(1), true) {
                    Agree::Whole(h) => h,
                    Agree::Prefix(_) => unreachable!("a set read to the end agrees by its whole hash"),
                };
                (hash, set)
            })
            .collect();
        for set in settled {
            let mut by_hash: HashMap<blake3::Hash, Vec<Member<S::File>>> = HashMap::new();
            for m in set {
                let hash = m.learned.as_ref().and_then(|l| l.whole).expect("settled by it");
                by_hash.entry(hash).or_default().push(m);
            }
            whole.extend(by_hash.into_iter().filter(|(_, s)| files(s) >= 2));
        }
        for (hash, set) in whole {
            let mut verified = Vec::with_capacity(set.len());
            let mut kept = Vec::with_capacity(set.len());
            for mut m in set {
                // Never opened: which stored copy it is, and that it is still
                // the file looked at, asked by its path where the source can;
                // else it is opened to ask, as one closed is opened again.
                let asked = m
                    .looked
                    .then(|| source.data_at(&m.candidate.path, m.identity, size))
                    .flatten();
                let mut file = match (asked, m.file.take()) {
                    (Some(Ok(data)), _) => {
                        m.data = data;
                        None
                    }
                    (Some(Err(e)), _) => {
                        not_read(&m.candidate.path, "a possible duplicate changed", Some(&e));
                        out.failed.push((m.candidate.path, e));
                        continue;
                    }
                    (None, Some(f)) => Some(f),
                    (None, None) => match reopen_member(source, &mut m, size) {
                        Ok(f) => Some(f),
                        Err(e) => {
                            not_read(&m.candidate.path, "a possible duplicate changed", Some(&e));
                            out.failed.push((m.candidate.path, e));
                            continue;
                        }
                    },
                };
                if m.reading
                    && let Some(file) = file.as_mut()
                    && let Err(e) = verify_eof(source, file, size, m.known_len)
                {
                    not_read(&m.candidate.path, "a possible duplicate changed length", Some(&e));
                    out.failed.push((m.candidate.path, e));
                    continue;
                }
                verified.push(Candidate {
                    data: m.data,
                    ..m.candidate.clone()
                });
                verified.extend(m.clones.iter().map(|c| Candidate {
                    data: c.data,
                    ..c.candidate.clone()
                }));
                kept.push(m);
            }
            if verified.len() >= 2 {
                for m in kept {
                    remember(cache, m, Some(hash));
                }
                out.groups.push(Group {
                    size,
                    hash,
                    members: verified,
                });
            }
        }
        out
    })
}

/// A block asked of the read-ahead thread: whose, the file to read it from,
/// where, and the buffer to read it into.
struct Ask<F> {
    who: Identity,
    file: F,
    offset: u64,
    buf: Vec<u8>,
}

/// A block read, with the file and buffer given back.
struct Got<F> {
    who: Identity,
    file: F,
    offset: u64,
    buf: Vec<u8>,
    read: io::Result<usize>,
}

/// The thread reading a big file's next block while the one before is
/// hashed, so the disk and the cores are both kept busy
/// (PLAN_responsive-interface.md, 6.3): the hashing pool only hashes.
struct Ahead<'scope, 'env, S: Source> {
    ask: std::sync::mpsc::Sender<Ask<S::File>>,
    got: std::sync::mpsc::Receiver<Got<S::File>>,
    /// The block being read: whose, where, and how long.
    flying: Option<(Identity, u64, usize)>,
    /// Buffers read into before, to read into again.
    spare: Vec<Vec<u8>>,
    /// Blocks read ahead for a file that came in another turn than read
    /// for, by whose: kept for its turn, or for its file.
    back: HashMap<Identity, Got<S::File>>,
    _slot: AheadSlot,
    _scope: std::marker::PhantomData<&'scope std::thread::Scope<'scope, 'env>>,
}

impl<'scope, 'env, S: Source> Ahead<'scope, 'env, S> {
    /// The thread, started; none while [`AHEAD_MOST`] readers read ahead.
    fn start(scope: &'scope std::thread::Scope<'scope, 'env>, source: &'env S) -> Option<Ahead<'scope, 'env, S>> {
        let slot = AheadSlot::take()?;
        let (ask, asked) = std::sync::mpsc::channel::<Ask<S::File>>();
        let (give, got) = std::sync::mpsc::channel();
        scope.spawn(move || {
            for Ask {
                who,
                mut file,
                offset,
                mut buf,
            } in asked
            {
                let read = source.read_at(&mut file, offset, &mut buf);
                if give
                    .send(Got {
                        who,
                        file,
                        offset,
                        buf,
                        read,
                    })
                    .is_err()
                {
                    return;
                }
            }
        });
        Some(Ahead {
            ask,
            got,
            flying: None,
            spare: Vec::new(),
            back: HashMap::new(),
            _slot: slot,
            _scope: std::marker::PhantomData,
        })
    }

    /// Asks for block `offset..offset + len` of `m`, opening it again if it
    /// isn't open, and reading it from the start first if what was learned
    /// of it has run out. A block still being read is kept for its turn
    /// first, so only one is ever asked for at a time.
    fn ask(
        &mut self,
        source: &S,
        m: &mut Member<S::File>,
        offset: u64,
        len: usize,
        size: u64,
        read: &AtomicU64,
    ) -> io::Result<()> {
        if self.flying.is_some() {
            let g = self.take()?;
            self.back.insert(g.who, g);
        }
        let back = self.back.remove(&m.identity).map(|g| {
            self.spare.push(g.buf);
            g.file
        });
        let mut file = match m.file.take().or(back) {
            Some(f) => f,
            None => reopen_member(source, m, size)?,
        };
        let mut buf = self.spare.pop().unwrap_or_default();
        buf.resize(len, 0);
        if !m.reading {
            m.start_reading(source, &mut file, offset, &mut buf, read)?;
        }
        let who = m.identity;
        self.ask
            .send(Ask { who, file, offset, buf })
            .map_err(|_| io::Error::other("the read-ahead thread is gone"))?;
        self.flying = Some((who, offset, len));
        Ok(())
    }

    /// The block being read, once it is.
    fn take(&mut self) -> io::Result<Got<S::File>> {
        self.flying = None;
        self.got
            .recv()
            .map_err(|_| io::Error::other("the read-ahead thread is gone"))
    }

    /// Reads block `offset..offset + len` of each of `members` in turn, and
    /// adds it to its hash: the next member's read while one's is hashed,
    /// and while the last's is, the first's block `then`, where the next
    /// round's starts and how long it is. Each member's result, in order.
    /// Unless files are to be kept open (`keep_open`), each is closed once
    /// its block is read, so only that one and the next are open at once.
    #[expect(
        clippy::too_many_arguments,
        reason = "one round of lockstep's reading, as the loop has it"
    )]
    fn round(
        &mut self,
        source: &S,
        members: &mut [Member<S::File>],
        offset: u64,
        len: usize,
        then: Option<(u64, usize)>,
        size: u64,
        keep_open: bool,
        read: &AtomicU64,
    ) -> Vec<io::Result<usize>> {
        let mut out: Vec<io::Result<usize>> = Vec::with_capacity(members.len());
        for i in 0..members.len() {
            let who = members[i].identity;
            let kept = self
                .back
                .remove(&who)
                .filter(|g| g.offset == offset && g.buf.len() == len);
            if kept.is_none()
                && self.flying != Some((who, offset, len))
                && let Err(e) = self.ask(source, &mut members[i], offset, len, size, read)
            {
                out.push(Err(e));
                continue;
            }
            let g = match kept.map_or_else(|| self.take(), Ok) {
                Ok(g) => g,
                Err(e) => {
                    out.push(Err(e));
                    continue;
                }
            };
            members[i].file = keep_open.then_some(g.file);
            // The next block asked for before this one is hashed: not the
            // first's, if it failed its turn, as it is read no further.
            let next = if i + 1 < members.len() {
                Some((i + 1, offset, len))
            } else {
                then.filter(|_| out.first().unwrap_or(&g.read).is_ok())
                    .map(|(at, next_len)| (0, at, next_len))
            };
            // One that can't be asked for is asked again, and the error
            // kept, in its turn.
            if let Some((j, at, next_len)) = next
                && self.ask(source, &mut members[j], at, next_len, size, read).is_err()
            {
                self.flying = None;
            }
            let m = &mut members[i];
            out.push(g.read.inspect(|&n| {
                if n == len {
                    read.fetch_add(len as u64, Ordering::Relaxed);
                    feed(&mut m.hasher, &g.buf[..len]);
                }
            }));
            self.spare.push(g.buf);
        }
        out
    }
}

/// Remembers in `cache` what reading `m` this run learned of it and of its
/// clones, which hold the same bytes, `whole` its hash if it was read to
/// the end.
fn remember<F>(cache: Option<&HashCache>, m: Member<F>, whole: Option<blake3::Hash>) {
    // Its last bytes read alone, it is remembered for those: what was
    // learned of it before stays.
    let (Some(cache), true) = (cache, m.reading || m.end.is_some()) else {
        return;
    };
    let learned = Learned {
        prefixes: m.prefixes,
        whole,
        end: m.end,
    };
    for key in std::iter::once(m.key).chain(m.clones.iter().map(|c| c.key)).flatten() {
        cache.learn(key, learned.clone());
    }
}

/// `members` with each family of clones, files sharing their stored
/// bytes, as the first of them, the rest its clones.
fn families<F>(members: Vec<Member<F>>) -> Vec<Member<F>> {
    let mut first: HashMap<(u64, u64), usize> = HashMap::new();
    let mut out: Vec<Member<F>> = Vec::with_capacity(members.len());
    for m in members {
        match m.data.and_then(|d| first.get(&d).copied()) {
            Some(i) => out[i].clones.push(m),
            None => {
                if let Some(d) = m.data {
                    first.insert(d, out.len());
                }
                out.push(m);
            }
        }
    }
    out
}

/// Feeds `hasher` `file`'s first `upto` bytes, read through `block`: a file
/// whose learned hashes ran out, read again from the start.
fn catch_up<S: Source>(
    source: &S,
    file: &mut S::File,
    hasher: &mut blake3::Hasher,
    upto: u64,
    block: &mut [u8],
    read: &AtomicU64,
) -> io::Result<()> {
    let mut at = 0u64;
    while at < upto {
        let len = block.len().min(usize::try_from(upto - at).unwrap_or(usize::MAX));
        let n = source.read_at(file, at, &mut block[..len])?;
        if n < len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                fill(STRINGS.duplicates.short_read, &[("got", &n), ("expected", &len)]),
            ));
        }
        read.fetch_add(len as u64, Ordering::Relaxed);
        feed(hasher, &block[..len]);
        at += len as u64;
    }
    Ok(())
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
                fill(STRINGS.duplicates.short_read, &[("got", &n), ("expected", &len)]),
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
/// A file whose hash is remembered is only looked at, where the source can,
/// not opened: most of a second search's small files are, and opening them
/// all cost most of its time.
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
    let looked = match cache {
        Some(cache) => match source.look(&c.path)? {
            Some(l) if l.len != c.size => return Err(length_changed(l.len, c.size)),
            Some(l) => {
                let key = Key {
                    identity: l.identity,
                    size: c.size,
                    stamp: l.stamp,
                };
                if let Some(hash) = cache.get(&key) {
                    return Ok(Some(hash));
                }
                true
            }
            None => false,
        },
        None => false,
    };
    let mut opened = source.open(&c.path)?;
    if let Some(actual) = opened.len
        && actual != c.size
    {
        return Err(length_changed(actual, c.size));
    }
    // What was read is filed under what the open file says, which a change
    // since the look moves on.
    let key = key_of(&opened, c.size);
    if !looked && let Some(hash) = key.zip(cache).and_then(|(k, cache)| cache.get(&k)) {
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
