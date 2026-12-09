//! Remembering hashes between runs (plan, section 9.4), so a second look
//! for duplicates reads only what changed.
//!
//! A file's hash is kept under its device, inode, length, and modification
//! and change times to the nanosecond. The inode keeps it valid across
//! renames and moves, as in fclones; the change time catches a file
//! rewritten in place with its modification time put back. A file rewritten
//! within one timestamp tick, or held open by a database, can still keep a
//! stale hash (fclones documents this), which is why every action compares
//! the bytes again first (section 9.6).
//!
//! What is remembered of a file is what lockstep hashing learned of it
//! (PLAN_responsive-interface.md, 6.1): the hash of its bytes to the end of
//! each of lockstep's blocks in turn, as far as it was read, and its whole
//! hash if it was read to the end. Lockstep's blocks are the same from run
//! to run, so a file set apart early is told apart again without reading
//! it, and a second look reads no more than the first.
//!
//! The file is the entries one after another behind a magic number: each
//! its key, the day it was last used, whether a whole hash follows and how
//! many hashes of its first bytes, then those. It is written whole to a
//! temporary name and renamed, mode 0600, via `tss_os::fs::write_atomic`.
//! An entry unused for [`KEEP_DAYS`] is dropped. It loads on first use, on a
//! reader thread, and saves when last dropped or asked.
//!
//! Held in memory, a cache of a few million files takes a GB or more, so
//! the interface keeps it only while a search holds it ([`HashStore`]): it
//! is saved and let go when the last search holding it lets it go, and
//! read again by the next.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use tracing::{info, warn};

use crate::Identity;

/// The file's first bytes, and the version of its layout: the hashes of
/// files' first bytes too. An older cache is dropped and built again.
const MAGIC: &[u8; 8] = b"tsshash3";
/// Device (8), inode (16), length (8), two times (32), day (4), whether a
/// whole hash follows (1), how many prefixes do (1).
const HEAD: usize = 8 + 16 + 8 + 16 * 2 + 4 + 2;
/// A prefix's hash is kept to 16 bytes: it is only compared with another
/// file's of the same length, never trusted alone.
pub type Prefix = [u8; 16];
/// Prefixes remembered of a file at most: lockstep's first eight blocks,
/// nearly 16 MiB, past which few files are still told apart.
pub const PREFIXES: usize = 8;
/// Entries unused this many days are dropped.
pub const KEEP_DAYS: u32 = 90;

/// When a file last changed, in nanoseconds since 1970: its modification
/// time and its change time (which any write or attribute change moves).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stamp {
    pub modified: i128,
    pub changed: i128,
}

/// What a remembered hash is filed under.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub identity: Identity,
    pub size: u64,
    pub stamp: Stamp,
}

/// What lockstep hashing learned of a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Learned {
    /// The hashes of its first bytes, to the end of each of lockstep's
    /// blocks in turn, as far as it was read: [`PREFIXES`] at most.
    pub prefixes: Vec<Prefix>,
    /// Its whole contents' hash, if it was read to the end.
    pub whole: Option<blake3::Hash>,
}

impl Learned {
    /// What `other`, learned since of the same file, adds.
    fn merge(&mut self, other: Learned) {
        if other.prefixes.len() > self.prefixes.len() {
            self.prefixes = other.prefixes;
        }
        self.whole = other.whole.or(self.whole);
    }
}

/// A hash cut to a [`Prefix`].
pub fn prefix(hash: &blake3::Hash) -> Prefix {
    hash.as_bytes()[..16].try_into().expect("16 bytes")
}

type Entries = HashMap<Key, (Learned, u32)>;

/// Hashes remembered between runs.
#[derive(Debug)]
pub struct HashCache {
    path: PathBuf,
    entries: OnceLock<Mutex<Entries>>,
    dirty: AtomicBool,
    /// Files looked up and found, and not.
    hits: AtomicU64,
    misses: AtomicU64,
    /// The caches of this file alive, its own among them.
    alive: Arc<Alive>,
}

/// How many caches of one file are alive: one let go may still be saving
/// as the next is read, which must wait for it.
#[derive(Debug, Default)]
struct Alive {
    count: Mutex<usize>,
    changed: Condvar,
}

impl Alive {
    fn count(&self) -> MutexGuard<'_, usize> {
        self.count.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits, until `until` at most, while more than `others` are alive.
    fn wait_for(&self, others: usize, until: Instant) {
        let mut count = self.count();
        while *count > others {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            count = self
                .changed
                .wait_timeout(count, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl HashCache {
    /// The cache kept in the file at `path`, read when first used.
    pub fn at(path: PathBuf) -> HashCache {
        HashCache::counted_in(path, Arc::default())
    }

    /// The cache kept in the file at `path`, one of those `alive` counts.
    fn counted_in(path: PathBuf, alive: Arc<Alive>) -> HashCache {
        *alive.count() += 1;
        HashCache {
            path,
            entries: OnceLock::new(),
            dirty: AtomicBool::new(false),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            alive,
        }
    }

    fn entries(&self) -> MutexGuard<'_, Entries> {
        self.entries
            .get_or_init(|| Mutex::new(self.load()))
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Files looked up so far that were remembered, and that weren't.
    pub fn lookups(&self) -> (u64, u64) {
        (self.hits.load(Ordering::Relaxed), self.misses.load(Ordering::Relaxed))
    }

    /// How many files it remembers, and about how many bytes its table
    /// takes, if it has been read.
    pub fn in_memory(&self) -> Option<(usize, usize)> {
        let entries = self.entries.get()?.lock().unwrap_or_else(PoisonError::into_inner);
        Some((
            entries.len(),
            entries.capacity() * (size_of::<(Key, (Learned, u32))>() + 1),
        ))
    }

    /// What the file holds; nothing if it is missing or not one of ours.
    /// A cache of it let go and still saving is waited for, a while.
    fn load(&self) -> Entries {
        self.alive.wait_for(1, Instant::now() + SAVE_WAIT);
        let began = std::time::Instant::now();
        let bytes = match fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return HashMap::new(),
            Err(e) => {
                warn!(path = %self.path.display(), "can't read the hash cache, so starting without it: {e}");
                return HashMap::new();
            }
        };
        let Some(records) = bytes.strip_prefix(MAGIC.as_slice()) else {
            warn!(path = %self.path.display(), "the hash cache isn't one tss wrote, so starting without it");
            return HashMap::new();
        };
        let mut out = HashMap::new();
        let mut rest = records;
        while !rest.is_empty() {
            let Some((key, entry, after)) = decode(rest) else {
                warn!(path = %self.path.display(), "the hash cache ends part way through an entry; keeping those before it");
                break;
            };
            out.insert(key, entry);
            rest = after;
        }
        // The file is read whole, then decoded: both held at once, a peak
        // the memory log should be able to tell apart.
        info!(
            entries = out.len(),
            file_mb = bytes.len() / 1_000_000,
            seconds = began.elapsed().as_secs_f64(),
            "hash cache loaded"
        );
        out
    }

    /// What was learned of the file `key` names, if it hasn't changed.
    pub fn learned(&self, key: &Key) -> Option<Learned> {
        let mut entries = self.entries();
        let Some((learned, used)) = entries.get_mut(key) else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        self.hits.fetch_add(1, Ordering::Relaxed);
        let today = today();
        if *used != today {
            *used = today;
            self.dirty.store(true, Ordering::Relaxed);
        }
        Some(learned.clone())
    }

    /// The whole hash remembered for the file `key` names, if it hasn't
    /// changed.
    pub fn get(&self, key: &Key) -> Option<blake3::Hash> {
        self.learned(key)?.whole
    }

    /// Remembers `learned` of the file `key` names, beside what was.
    pub fn learn(&self, key: Key, learned: Learned) {
        self.entries()
            .entry(key)
            .and_modify(|(old, used)| {
                old.merge(learned.clone());
                *used = today();
            })
            .or_insert_with(|| (learned, today()));
        self.dirty.store(true, Ordering::Relaxed);
    }

    /// Remembers the whole hash of the file `key` names.
    pub fn put(&self, key: Key, hash: blake3::Hash) {
        self.learn(
            key,
            Learned {
                prefixes: Vec::new(),
                whole: Some(hash),
            },
        );
    }

    /// Writes what changed to the file, leaving out what has gone unused.
    ///
    /// # Errors
    ///
    /// If the file can't be written.
    pub fn save(&self) -> io::Result<()> {
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return Ok(());
        }
        let began = std::time::Instant::now();
        let oldest = today().saturating_sub(KEEP_DAYS);
        let mut out = MAGIC.to_vec();
        let entries = self.entries();
        for (key, (learned, used)) in entries.iter().filter(|(_, (_, used))| *used >= oldest) {
            encode(&mut out, key, learned, *used);
        }
        let held = entries.len();
        drop(entries);
        if let Err(e) = tss_os::fs::write_atomic(&self.path, |w| w.write_all(&out)) {
            self.dirty.store(true, Ordering::Relaxed);
            return Err(e);
        }
        info!(
            entries = held,
            file_mb = out.len() / 1_000_000,
            seconds = began.elapsed().as_secs_f64(),
            "hash cache saved"
        );
        Ok(())
    }
}

impl Drop for HashCache {
    fn drop(&mut self) {
        if let Err(e) = self.save() {
            warn!(path = %self.path.display(), "can't save the hash cache: {e}");
        }
        *self.alive.count() -= 1;
        self.alive.changed.notify_all();
    }
}

/// A cache let go is waited for this long at most, to finish saving.
const SAVE_WAIT: Duration = Duration::from_secs(10);

/// The hash cache as the interface keeps it: in memory only while a search
/// holds it, and shared by the searches holding it at once.
#[derive(Debug)]
pub struct HashStore {
    path: PathBuf,
    alive: Arc<Alive>,
    held: Mutex<Weak<HashCache>>,
}

impl HashStore {
    /// The cache kept in the file at `path`, none of it held yet.
    pub fn at(path: PathBuf) -> HashStore {
        HashStore {
            path,
            alive: Arc::default(),
            held: Mutex::new(Weak::new()),
        }
    }

    /// The cache, for a search: the one a search holds now, or one read
    /// from the file when first used. Saved, and let go, when the last
    /// holding it lets it go.
    pub fn hold(&self) -> Arc<HashCache> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cache) = held.upgrade() {
            return cache;
        }
        let cache = Arc::new(HashCache::counted_in(self.path.clone(), Arc::clone(&self.alive)));
        *held = Arc::downgrade(&cache);
        cache
    }

    /// Whether a search holds the cache.
    pub fn held(&self) -> bool {
        self.held.lock().unwrap_or_else(PoisonError::into_inner).strong_count() > 0
    }

    /// Waits, `within` at most, for every search to let the cache go and
    /// for it to be saved, as tss exits; then saves it if one still holds
    /// it, as exiting would lose what it learned.
    pub fn settle(&self, within: Duration) {
        self.alive.wait_for(0, Instant::now() + within);
        let still = self.held.lock().unwrap_or_else(PoisonError::into_inner).upgrade();
        if let Some(cache) = still
            && let Err(e) = cache.save()
        {
            warn!("can't save the hash cache: {e}");
        }
    }
}

/// Days since 1970.
fn today() -> u32 {
    u32::try_from(tss_os::time::unix_now().max(0) / 86_400).unwrap_or(u32::MAX)
}

fn encode(out: &mut Vec<u8>, key: &Key, learned: &Learned, used: u32) {
    let prefixes = &learned.prefixes[..learned.prefixes.len().min(PREFIXES)];
    out.extend_from_slice(&key.identity.device.to_le_bytes());
    out.extend_from_slice(&key.identity.inode.to_le_bytes());
    out.extend_from_slice(&key.size.to_le_bytes());
    out.extend_from_slice(&key.stamp.modified.to_le_bytes());
    out.extend_from_slice(&key.stamp.changed.to_le_bytes());
    out.extend_from_slice(&used.to_le_bytes());
    out.push(u8::from(learned.whole.is_some()));
    out.push(prefixes.len() as u8);
    if let Some(whole) = &learned.whole {
        out.extend_from_slice(whole.as_bytes());
    }
    for p in prefixes {
        out.extend_from_slice(p);
    }
}

/// The entry at the start of `bytes`, and what follows it; none if it is
/// cut short or says more than it may.
fn decode(bytes: &[u8]) -> Option<(Key, (Learned, u32), &[u8])> {
    let (r, rest) = bytes.split_at_checked(HEAD)?;
    let u64_at = |i: usize| u64::from_le_bytes(r[i..i + 8].try_into().expect("8 bytes"));
    let u128_at = |i: usize| u128::from_le_bytes(r[i..i + 16].try_into().expect("16 bytes"));
    let i128_at = |i: usize| i128::from_le_bytes(r[i..i + 16].try_into().expect("16 bytes"));
    let key = Key {
        identity: Identity {
            device: u64_at(0),
            inode: u128_at(8),
        },
        size: u64_at(24),
        stamp: Stamp {
            modified: i128_at(32),
            changed: i128_at(48),
        },
    };
    let used = u32::from_le_bytes(r[64..68].try_into().expect("4 bytes"));
    let (has_whole, count) = (r[68], usize::from(r[69]));
    if has_whole > 1 || count > PREFIXES {
        return None;
    }
    let (whole, rest) = match has_whole {
        1 => {
            let (w, rest) = rest.split_at_checked(32)?;
            (Some(blake3::Hash::from_bytes(w.try_into().expect("32 bytes"))), rest)
        }
        _ => (None, rest),
    };
    let (p, rest) = rest.split_at_checked(16 * count)?;
    let prefixes = p.as_chunks::<16>().0.to_vec();
    Some((key, (Learned { prefixes, whole }, used), rest))
}
