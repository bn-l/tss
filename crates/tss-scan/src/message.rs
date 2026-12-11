//! What the scanner tells the engine (plan, section 3.1).

use std::time::Duration;

use tss_strings::STRINGS;

use crate::{DirId, EntryBatch, RawEntry, Total};

/// What a scan was doing when a directory failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Open,
    List,
    Stat,
}

impl Operation {
    /// What the scan was doing, in words, to go before a path.
    pub fn doing(self) -> &'static str {
        let w = &STRINGS.errors;
        match self {
            Operation::Open => w.opening,
            Operation::List => w.listing,
            Operation::Stat => w.reading_details,
        }
    }
}

/// The error code of a [`DirStatus::Unreadable`], in words.
pub fn error_text(code: i32) -> String {
    match code {
        -1 => STRINGS.errors.scanner_crashed.to_owned(),
        code => std::io::Error::from_raw_os_error(code).to_string(),
    }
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
    /// Matched an exclusion pattern, or is a pseudo file system the scan
    /// leaves out, so not entered.
    Excluded,
    /// A firmlink's target on the data volume, so not entered: its files
    /// are counted through the firmlink (macOS).
    Firmlink,
}

/// One message from the scan.
#[derive(Clone, Debug)]
pub enum Message {
    /// The root's own attributes, before anything from inside it. `dir`
    /// is [`DirId::ROOT`], or for a rescan the id its new root was given.
    Root { dir: DirId, entry: RawEntry },
    /// Entries read from `dir`. `subdirs` holds the ids given to its
    /// subdirectories, one for each directory entry that didn't vanish, in
    /// the order they appear in `batch`.
    Chunk {
        dir: DirId,
        batch: EntryBatch,
        subdirs: Vec<DirId>,
    },
    /// `dir`'s listing ended. It comes after every chunk of `dir`.
    Close { dir: DirId, status: DirStatus },
    /// A worker has been inside one call on `dir` since `since`, counted
    /// from the start of the scan, for longer than the stall timeout.
    Stalled { dir: DirId, since: Duration },
    /// The call reported stalled on `dir` returned.
    Resumed { dir: DirId },
    /// A total to show progress against, found while the scan runs.
    Total { total: Total },
}
