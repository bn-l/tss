//! Directory ids. A worker gives each subdirectory its id when it first lists
//! it, and sends the id with the chunk that names the subdirectory; the
//! engine makes the directory's record at that id. Chunks arrive in order,
//! so a directory's record exists before anything from inside it arrives.

use std::sync::atomic::{AtomicU32, Ordering};

/// A directory of the scan. The root is 0. Ids are never reused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DirId(pub u32);

impl DirId {
    pub const ROOT: DirId = DirId(0);

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Hands out directory ids, from any thread.
#[derive(Debug)]
pub struct DirIds(AtomicU32);

impl Default for DirIds {
    fn default() -> Self {
        DirIds(AtomicU32::new(1))
    }
}

impl DirIds {
    /// Ids from `next` on, past every id a tree already has.
    pub fn starting_at(next: DirId) -> DirIds {
        DirIds(AtomicU32::new(next.0))
    }

    /// A new id, never handed out before.
    ///
    /// # Panics
    ///
    /// After 4,294,967,295 directories.
    pub fn next(&self) -> DirId {
        let id = self.0.fetch_add(1, Ordering::Relaxed);
        assert!(id != u32::MAX, "more than 2^32 directories");
        DirId(id)
    }

    /// How many ids have been handed out, the root's included.
    pub fn count(&self) -> u32 {
        self.0.load(Ordering::Relaxed)
    }
}
