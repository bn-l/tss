//! What the scanner tells the engine (plan, section 3.1).

use crate::{DirId, EntryBatch, RawEntry};

/// What a scan was doing when a directory failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Open,
    List,
    Stat,
}

/// How a directory's listing ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirStatus {
    /// Read to the end.
    Listed,
    /// Couldn't be read, or reading failed part way. `error` is the OS's
    /// error code, or -1 when the backend panicked.
    Unreadable { error: i32, operation: Operation },
    /// On another file system, so not entered.
    OtherFs,
    /// Matched an exclusion pattern, so not entered.
    Excluded,
}

/// One message from a worker.
#[derive(Debug)]
pub enum Message {
    /// The root's own attributes, before anything from inside it.
    Root { entry: RawEntry },
    /// Entries read from `dir`. `subdirs` holds the ids given to its
    /// subdirectories, in the order they appear in `batch`.
    Chunk {
        dir: DirId,
        generation: u32,
        batch: EntryBatch,
        subdirs: Vec<DirId>,
    },
    /// `dir`'s listing ended. It comes after every chunk of `dir`.
    Close {
        dir: DirId,
        generation: u32,
        status: DirStatus,
    },
}
