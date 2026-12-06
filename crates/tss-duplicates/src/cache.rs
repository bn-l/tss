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
//! The file is the entries one after another, 92 bytes each, behind a magic
//! number: written whole to a temporary name and renamed, mode 0600, like
//! the scan cache. An entry unused for [`KEEP_DAYS`] is dropped. It loads
//! on first use, on a reader thread, and saves when last dropped or asked.
//!
//! Only whole files' hashes are kept. rmlint also keeps how far lockstep
//! got with files that split off early; a BLAKE3 hasher's state can't be
//! written down to go on from, so those are read again.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use tracing::{debug, warn};

use crate::Identity;

/// The file's first bytes, and the version of its layout.
const MAGIC: &[u8; 8] = b"tsshash1";
/// Device, inode, length, two times, the hash, the day last used.
const RECORD: usize = 8 * 3 + 16 * 2 + 32 + 4;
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

/// Hashes remembered between runs.
#[derive(Debug)]
pub struct HashCache {
    path: PathBuf,
    entries: OnceLock<Mutex<HashMap<Key, (blake3::Hash, u32)>>>,
    dirty: AtomicBool,
}

impl HashCache {
    /// The cache kept in the file at `path`, read when first used.
    pub fn at(path: PathBuf) -> HashCache {
        HashCache {
            path,
            entries: OnceLock::new(),
            dirty: AtomicBool::new(false),
        }
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<Key, (blake3::Hash, u32)>> {
        self.entries
            .get_or_init(|| Mutex::new(self.load()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// What the file holds; nothing if it is missing or not one of ours.
    fn load(&self) -> HashMap<Key, (blake3::Hash, u32)> {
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
        let out: HashMap<_, _> = records.as_chunks::<RECORD>().0.iter().map(decode).collect();
        debug!(entries = out.len(), "hash cache loaded");
        out
    }

    /// The hash remembered for the file `key` names, if it hasn't changed.
    pub fn get(&self, key: &Key) -> Option<blake3::Hash> {
        let mut entries = self.entries();
        let (hash, used) = entries.get_mut(key)?;
        let today = today();
        if *used != today {
            *used = today;
            self.dirty.store(true, Ordering::Relaxed);
        }
        Some(*hash)
    }

    pub fn put(&self, key: Key, hash: blake3::Hash) {
        self.entries().insert(key, (hash, today()));
        self.dirty.store(true, Ordering::Relaxed);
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
        let oldest = today().saturating_sub(KEEP_DAYS);
        let mut out = MAGIC.to_vec();
        for (key, (hash, used)) in self.entries().iter().filter(|(_, (_, used))| *used >= oldest) {
            encode(&mut out, key, hash, *used);
        }
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let temp = self.path.with_extension(format!("tmp-{}", std::process::id()));
        let mut file = fs::OpenOptions::new();
        file.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
        let written = file
            .open(&temp)
            .and_then(|mut f| f.write_all(&out).and_then(|()| f.sync_all()));
        if let Err(e) = written.and_then(|()| fs::rename(&temp, &self.path)) {
            let _ = fs::remove_file(&temp);
            self.dirty.store(true, Ordering::Relaxed);
            return Err(e);
        }
        debug!(bytes = out.len(), "hash cache saved");
        Ok(())
    }
}

impl Drop for HashCache {
    fn drop(&mut self) {
        if let Err(e) = self.save() {
            warn!(path = %self.path.display(), "can't save the hash cache: {e}");
        }
    }
}

/// Days since 1970.
fn today() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| (d.as_secs() / 86_400) as u32)
}

fn encode(out: &mut Vec<u8>, key: &Key, hash: &blake3::Hash, used: u32) {
    out.extend_from_slice(&key.identity.device.to_le_bytes());
    out.extend_from_slice(&key.identity.inode.to_le_bytes());
    out.extend_from_slice(&key.size.to_le_bytes());
    out.extend_from_slice(&key.stamp.modified.to_le_bytes());
    out.extend_from_slice(&key.stamp.changed.to_le_bytes());
    out.extend_from_slice(hash.as_bytes());
    out.extend_from_slice(&used.to_le_bytes());
}

fn decode(r: &[u8; RECORD]) -> (Key, (blake3::Hash, u32)) {
    let u64_at = |i: usize| u64::from_le_bytes(r[i..i + 8].try_into().expect("8 bytes"));
    let i128_at = |i: usize| i128::from_le_bytes(r[i..i + 16].try_into().expect("16 bytes"));
    let key = Key {
        identity: Identity {
            device: u64_at(0),
            inode: u64_at(8),
        },
        size: u64_at(16),
        stamp: Stamp {
            modified: i128_at(24),
            changed: i128_at(40),
        },
    };
    let hash = blake3::Hash::from_bytes(r[56..88].try_into().expect("32 bytes"));
    let used = u32::from_le_bytes(r[88..92].try_into().expect("4 bytes"));
    (key, (hash, used))
}
