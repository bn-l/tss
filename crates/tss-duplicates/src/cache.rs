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
//! Of a file's entries, only the one under its latest times is written: a
//! file changed since, or an inode another file's now, leaves the older
//! filed under times its file has moved past, never to be looked up again.
//! An entry unused for [`KEEP_DAYS`] is dropped, as one of a file gone is. It loads on first use, on a
//! reader thread, and saves when last dropped or asked.
//!
//! Held in memory, a cache of a few million files takes a GB or more, so
//! the interface keeps it only while a search holds it ([`HashStore`]): it
//! is saved and let go when the last search holding it lets it go, and
//! read again by the next.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use tracing::{info, warn};

use crate::Identity;

/// The file's first bytes, and the version of its layout: the hashes of
/// files' first bytes and last bytes too. A cache of the version before,
/// [`BEFORE_ENDS`], reads as one whose entries learned no last bytes; an
/// older one is dropped and built again.
const MAGIC: &[u8; 8] = b"tsshash4";
const BEFORE_ENDS: &[u8; 8] = b"tsshash3";
/// Device (8), inode (16), length (8), two times (32), day (4), which
/// hashes follow ([`WHOLE`], [`END`]) (1), how many prefixes do (1).
const HEAD: usize = 8 + 16 + 8 + 16 * 2 + 4 + 2;
/// An entry's whole hash follows its head.
const WHOLE: u8 = 1;
/// Its last bytes' hash follows its prefixes.
const END: u8 = 2;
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
    /// The hash of its last bytes, lockstep's [`crate::lockstep::END`], if
    /// they were read to tell it apart from files of its size: told apart
    /// by them once, it is again without being read.
    pub end: Option<Prefix>,
}

impl Learned {
    /// What `other`, learned since of the same file, adds.
    fn merge(&mut self, other: Learned) {
        if other.prefixes.len() > self.prefixes.len() {
            self.prefixes = other.prefixes;
        }
        self.whole = other.whole.or(self.whole);
        self.end = other.end.or(self.end);
    }
}

/// A hash cut to a [`Prefix`].
pub fn prefix(hash: &blake3::Hash) -> Prefix {
    hash.as_bytes()[..16].try_into().expect("16 bytes")
}

/// What a search learned of files: new ones, and more of those read from
/// the file.
type Learning = HashMap<Key, (Learned, u32)>;

/// Hashes remembered between runs.
#[derive(Debug)]
pub struct HashCache {
    path: PathBuf,
    store: OnceLock<Store>,
    dirty: AtomicBool,
    /// Files looked up and found, and not.
    hits: AtomicU64,
    misses: AtomicU64,
    /// The caches of this file alive, its own among them.
    alive: Arc<Alive>,
}

/// The cache in memory. What the file held is one sorted array of packed
/// entries, looked up without a lock: a map of 3.9 million took 1.1 GB on
/// `/` (10 Dec), most of it room the table kept free. What a search learns
/// goes into a small map beside it.
#[derive(Debug, Default)]
struct Store {
    packed: Vec<Packed>,
    /// Each packed entry's prefixes, apart: few files have any.
    prefixes: Vec<Prefix>,
    learning: Mutex<Learning>,
}

/// One file read from the cache, packed: what it is filed under, the day
/// it was last used, and its whole hash if known.
#[derive(Debug)]
struct Packed {
    key: PackedKey,
    whole: [u8; 32],
    has_whole: bool,
    /// Its last bytes' hash follows its prefixes in [`Store::prefixes`].
    has_end: bool,
    /// Its prefixes in [`Store::prefixes`]: where they start, how many.
    prefixes_at: u32,
    prefix_count: u8,
    used: AtomicU32,
    /// Learned more of since: what is known of it is in the map.
    newer: AtomicBool,
}

/// A [`Key`] in 40 bytes: an inode of 64 bits, as Unix has, and times in
/// nanoseconds to 2262. A key that doesn't fit stays in the map.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct PackedKey {
    device: u64,
    inode: u64,
    size: u64,
    modified: i64,
    changed: i64,
}

impl PackedKey {
    fn of(key: &Key) -> Option<PackedKey> {
        Some(PackedKey {
            device: key.identity.device,
            inode: u64::try_from(key.identity.inode).ok()?,
            size: key.size,
            modified: i64::try_from(key.stamp.modified).ok()?,
            changed: i64::try_from(key.stamp.changed).ok()?,
        })
    }

    fn key(self) -> Key {
        Key {
            identity: Identity {
                device: self.device,
                inode: u128::from(self.inode),
            },
            size: self.size,
            stamp: Stamp {
                modified: i128::from(self.modified),
                changed: i128::from(self.changed),
            },
        }
    }
}

impl Store {
    fn learning(&self) -> MutexGuard<'_, Learning> {
        self.learning.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The packed entry `key` names, if the file held it.
    fn packed(&self, key: &Key) -> Option<&Packed> {
        let k = PackedKey::of(key)?;
        self.packed
            .binary_search_by(|p| p.key.cmp(&k))
            .ok()
            .map(|i| &self.packed[i])
    }

    fn prefixes_of(&self, p: &Packed) -> &[Prefix] {
        let at = p.prefixes_at as usize;
        &self.prefixes[at..at + usize::from(p.prefix_count)]
    }

    /// Its last bytes' hash, if learned.
    fn end_of(&self, p: &Packed) -> Option<Prefix> {
        p.has_end
            .then(|| self.prefixes[p.prefixes_at as usize + usize::from(p.prefix_count)])
    }

    fn learned_of(&self, p: &Packed) -> Learned {
        Learned {
            prefixes: self.prefixes_of(p).to_vec(),
            whole: p.has_whole.then(|| blake3::Hash::from_bytes(p.whole)),
            end: self.end_of(p),
        }
    }
}

/// An entry to save: one the file held, or one learned since, under its
/// key, with the day it was last used.
enum Entry<'a> {
    Packed(&'a Packed),
    Learned(&'a Key, &'a Learned, u32),
}

impl Entry<'_> {
    /// The file it is of: its device and inode.
    fn file(&self) -> (u64, u128) {
        match self {
            Entry::Packed(p) => (p.key.device, u128::from(p.key.inode)),
            Entry::Learned(key, ..) => (key.identity.device, key.identity.inode),
        }
    }

    /// When its file last changed, as it was filed: change time first,
    /// which every write moves on.
    fn times(&self) -> (i128, i128) {
        match self {
            Entry::Packed(p) => (i128::from(p.key.changed), i128::from(p.key.modified)),
            Entry::Learned(key, ..) => (key.stamp.changed, key.stamp.modified),
        }
    }

    fn encode(&self, store: &Store, w: &mut impl Write) -> io::Result<()> {
        match self {
            Entry::Packed(p) => {
                let end = store.end_of(p);
                let whole = p.has_whole.then_some(&p.whole);
                let used = p.used.load(Ordering::Relaxed);
                encode(w, &p.key.key(), whole, store.prefixes_of(p), end.as_ref(), used)
            }
            Entry::Learned(key, learned, used) => {
                let whole = learned.whole.as_ref().map(blake3::Hash::as_bytes);
                encode(w, key, whole, &learned.prefixes, learned.end.as_ref(), *used)
            }
        }
    }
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
            store: OnceLock::new(),
            dirty: AtomicBool::new(false),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            alive,
        }
    }

    fn store(&self) -> &Store {
        self.store.get_or_init(|| self.load())
    }

    /// Files looked up so far that were remembered, and that weren't.
    pub fn lookups(&self) -> (u64, u64) {
        (self.hits.load(Ordering::Relaxed), self.misses.load(Ordering::Relaxed))
    }

    /// How many files it remembers, and about how many bytes it takes, if
    /// it has been read.
    pub fn in_memory(&self) -> Option<(usize, usize)> {
        let store = self.store.get()?;
        let learning = store.learning();
        Some((
            store.packed.len() + learning.len(),
            store.packed.capacity() * size_of::<Packed>()
                + store.prefixes.capacity() * size_of::<Prefix>()
                + learning.capacity() * (size_of::<(Key, (Learned, u32))>() + 1),
        ))
    }

    /// What the file holds, read a buffer at a time; nothing if it is
    /// missing or not one of ours. A cache of it let go and still saving is
    /// waited for, a while.
    fn load(&self) -> Store {
        self.alive.wait_for(1, Instant::now() + SAVE_WAIT);
        let began = std::time::Instant::now();
        let file = match fs::File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Store::default(),
            Err(e) => {
                warn!(path = %self.path.display(), "can't read the hash cache, so starting without it: {e}");
                return Store::default();
            }
        };
        let len = file.metadata().map_or(0, |m| m.len());
        let mut r = io::BufReader::with_capacity(1 << 16, file);
        let mut magic = [0u8; MAGIC.len()];
        if r.read_exact(&mut magic).is_err() || (magic != *MAGIC && magic != *BEFORE_ENDS) {
            warn!(path = %self.path.display(), "the hash cache isn't one tss wrote, so starting without it");
            return Store::default();
        }
        // Most entries hold a whole hash and no prefixes: room for that
        // many, so the array isn't grown, and copied, as it fills.
        let likely = usize::try_from(len / (HEAD + 32) as u64).unwrap_or(0);
        let mut store = Store {
            packed: Vec::with_capacity(likely + likely / 32),
            ..Store::default()
        };
        loop {
            match read_entry(&mut r) {
                Ok(Some((key, learned, used))) => store.put_read(key, learned, used),
                Ok(None) => break,
                Err(e) => {
                    warn!(path = %self.path.display(), "the hash cache ends part way through an entry; keeping those before it: {e}");
                    break;
                }
            }
        }
        store.packed.sort_unstable_by_key(|p| p.key);
        store.packed.dedup_by(|a, b| a.key == b.key);
        info!(
            entries = store.packed.len() + store.learning().len(),
            file_mb = len / 1_000_000,
            memory_mb = (store.packed.capacity() * size_of::<Packed>()
                + store.prefixes.capacity() * size_of::<Prefix>())
                / 1_000_000,
            seconds = began.elapsed().as_secs_f64(),
            "hash cache loaded"
        );
        store
    }

    /// What was learned of the file `key` names, if it hasn't changed.
    pub fn learned(&self, key: &Key) -> Option<Learned> {
        self.find(key, Store::learned_of, Learned::clone)
    }

    /// The whole hash remembered for the file `key` names, if it hasn't
    /// changed.
    pub fn get(&self, key: &Key) -> Option<blake3::Hash> {
        self.find(
            key,
            |_, p| p.has_whole.then(|| blake3::Hash::from_bytes(p.whole)),
            |l| l.whole,
        )
        .flatten()
    }

    /// What is known of the file `key` names, as `packed` or `learning` says
    /// of what is there; noting it used today.
    fn find<T>(
        &self,
        key: &Key,
        packed: impl FnOnce(&Store, &Packed) -> T,
        learning: impl FnOnce(&Learned) -> T,
    ) -> Option<T> {
        let store = self.store();
        let today = today();
        if let Some(p) = store.packed(key)
            && !p.newer.load(Ordering::Acquire)
        {
            if p.used.swap(today, Ordering::Relaxed) != today {
                self.dirty.store(true, Ordering::Relaxed);
            }
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Some(packed(store, p));
        }
        let mut map = store.learning();
        let Some((learned, used)) = map.get_mut(key) else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        if *used != today {
            *used = today;
            self.dirty.store(true, Ordering::Relaxed);
        }
        self.hits.fetch_add(1, Ordering::Relaxed);
        Some(learning(learned))
    }

    /// Remembers `learned` of the file `key` names, beside what was.
    pub fn learn(&self, key: Key, learned: Learned) {
        let store = self.store();
        let mut map = store.learning();
        match map.get_mut(&key) {
            Some((old, used)) => {
                old.merge(learned);
                *used = today();
            }
            None => {
                // What the file held of it, from now on looked up here.
                let mut merged = store.packed(&key).map_or_else(Learned::default, |p| {
                    p.newer.store(true, Ordering::Release);
                    store.learned_of(p)
                });
                merged.merge(learned);
                map.insert(key, (merged, today()));
            }
        }
        self.dirty.store(true, Ordering::Relaxed);
    }

    /// Remembers the whole hash of the file `key` names.
    pub fn put(&self, key: Key, hash: blake3::Hash) {
        self.learn(
            key,
            Learned {
                whole: Some(hash),
                ..Learned::default()
            },
        );
    }

    /// Writes what changed to the file, a buffer at a time, leaving out what
    /// has gone unused.
    ///
    /// # Errors
    ///
    /// If the file can't be written.
    pub fn save(&self) -> io::Result<()> {
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return Ok(());
        }
        let Some(store) = self.store.get() else {
            return Ok(());
        };
        let began = std::time::Instant::now();
        let oldest = today().saturating_sub(KEEP_DAYS);
        // What is learned meanwhile waits: a search saves as it ends.
        let map = store.learning();
        let (mut held, mut stale) = (0, 0);
        // The entries, file by file: those the file held are in order of
        // their keys, device and inode first; those learned, put in it.
        let mut packed = store
            .packed
            .iter()
            .filter(|p| !p.newer.load(Ordering::Acquire) && p.used.load(Ordering::Relaxed) >= oldest)
            .map(Entry::Packed)
            .peekable();
        let mut learned: Vec<Entry> = map
            .iter()
            .filter(|(_, (_, used))| *used >= oldest)
            .map(|(key, (learned, used))| Entry::Learned(key, learned, *used))
            .collect();
        learned.sort_unstable_by_key(Entry::file);
        let mut learned = learned.into_iter().peekable();
        let written = tss_os::fs::write_atomic(&self.path, |w| {
            w.write_all(MAGIC)?;
            loop {
                let file = match (packed.peek(), learned.peek()) {
                    (None, None) => break,
                    (Some(e), None) | (None, Some(e)) => e.file(),
                    (Some(a), Some(b)) => a.file().min(b.file()),
                };
                // Of the file's entries, the one under its latest times.
                let mut newest: Option<Entry> = None;
                while let Some(e) = packed
                    .next_if(|e| e.file() == file)
                    .or_else(|| learned.next_if(|e| e.file() == file))
                {
                    stale += usize::from(newest.is_some());
                    newest = Some(match newest {
                        Some(was) if was.times() >= e.times() => was,
                        _ => e,
                    });
                }
                if let Some(e) = newest {
                    e.encode(store, w)?;
                    held += 1;
                }
            }
            Ok(())
        });
        drop(map);
        let written = match written {
            Ok(bytes) => bytes,
            Err(e) => {
                self.dirty.store(true, Ordering::Relaxed);
                return Err(e);
            }
        };
        info!(
            entries = held,
            stale,
            file_mb = written / 1_000_000,
            seconds = began.elapsed().as_secs_f64(),
            "hash cache saved"
        );
        let dir = self.path.parent().unwrap_or(std::path::Path::new("."));
        match tss_os::fs::remove_cut_off(dir, |name| name.starts_with(tss_os::fs::UNFINISHED)) {
            Ok(0) => {}
            Ok(bytes) => info!(
                bytes,
                "removed what a write cut off part way left beside the hash cache"
            ),
            Err(e) => warn!("can't remove what a write cut off part way left beside the hash cache: {e}"),
        }
        Ok(())
    }
}

impl Store {
    /// An entry read from the file: packed, or in the map if its key won't
    /// pack.
    fn put_read(&mut self, key: Key, learned: Learned, used: u32) {
        let Some(k) = PackedKey::of(&key) else {
            self.learning
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key, (learned, used));
            return;
        };
        let prefixes_at = u32::try_from(self.prefixes.len()).expect("fewer than 2^32 prefixes");
        let prefix_count = u8::try_from(learned.prefixes.len().min(PREFIXES)).expect("PREFIXES fits a byte");
        self.prefixes
            .extend_from_slice(&learned.prefixes[..usize::from(prefix_count)]);
        self.prefixes.extend(learned.end);
        self.packed.push(Packed {
            key: k,
            whole: learned.whole.map_or([0; 32], |h| *h.as_bytes()),
            has_whole: learned.whole.is_some(),
            has_end: learned.end.is_some(),
            prefixes_at,
            prefix_count,
            used: AtomicU32::new(used),
            newer: AtomicBool::new(false),
        });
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

/// Writes one entry: its key, the day it was last used, which hashes follow
/// and how many prefixes do, then those: its whole hash, its prefixes, its
/// last bytes' hash.
fn encode(
    w: &mut impl Write,
    key: &Key,
    whole: Option<&[u8; 32]>,
    prefixes: &[Prefix],
    end: Option<&Prefix>,
    used: u32,
) -> io::Result<()> {
    let prefixes = &prefixes[..prefixes.len().min(PREFIXES)];
    let mut head = [0u8; HEAD];
    head[0..8].copy_from_slice(&key.identity.device.to_le_bytes());
    head[8..24].copy_from_slice(&key.identity.inode.to_le_bytes());
    head[24..32].copy_from_slice(&key.size.to_le_bytes());
    head[32..48].copy_from_slice(&key.stamp.modified.to_le_bytes());
    head[48..64].copy_from_slice(&key.stamp.changed.to_le_bytes());
    head[64..68].copy_from_slice(&used.to_le_bytes());
    head[68] = if whole.is_some() { WHOLE } else { 0 } | if end.is_some() { END } else { 0 };
    head[69] = prefixes.len() as u8;
    w.write_all(&head)?;
    if let Some(whole) = whole {
        w.write_all(whole)?;
    }
    for p in prefixes.iter().chain(end) {
        w.write_all(p)?;
    }
    Ok(())
}

/// The next entry `r` holds; none at its end. An error if it ends part way
/// through one, or one says more than it may.
fn read_entry(r: &mut impl Read) -> io::Result<Option<(Key, Learned, u32)>> {
    let mut head = [0u8; HEAD];
    let mut got = 0;
    while got < HEAD {
        match r.read(&mut head[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let u64_at = |i: usize| u64::from_le_bytes(head[i..i + 8].try_into().expect("8 bytes"));
    let u128_at = |i: usize| u128::from_le_bytes(head[i..i + 16].try_into().expect("16 bytes"));
    let i128_at = |i: usize| i128::from_le_bytes(head[i..i + 16].try_into().expect("16 bytes"));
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
    let used = u32::from_le_bytes(head[64..68].try_into().expect("4 bytes"));
    let (follow, count) = (head[68], usize::from(head[69]));
    if follow & !(WHOLE | END) != 0 || count > PREFIXES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "an entry says more than it may",
        ));
    }
    let whole = if follow & WHOLE != 0 {
        let mut w = [0u8; 32];
        r.read_exact(&mut w)?;
        Some(blake3::Hash::from_bytes(w))
    } else {
        None
    };
    let mut prefixes = vec![[0u8; 16]; count];
    for p in &mut prefixes {
        r.read_exact(p)?;
    }
    let end = if follow & END != 0 {
        let mut e = [0u8; 16];
        r.read_exact(&mut e)?;
        Some(e)
    } else {
        None
    };
    Ok(Some((key, Learned { prefixes, whole, end }, used)))
}
