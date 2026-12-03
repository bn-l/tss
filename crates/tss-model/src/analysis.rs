//! What the Duplicates tab shows. An engine fills it in; the tab draws it.

use crate::NodeId;

/// Whether a duplicate group is of files or of whole folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DupeKind {
    File,
    Folder,
}

/// Copies with identical content.
#[derive(Clone, Debug)]
pub struct DupeGroup {
    pub kind: DupeKind,
    pub members: Vec<NodeId>,
    /// Size of one copy.
    pub size: u64,
    /// Bytes that removing every copy but the original would free.
    pub reclaimable: u64,
    /// The copies already share their blocks, so nothing would be freed.
    pub already_clones: bool,
    /// Index into `members` of the proposed original.
    pub original: usize,
}

/// Where the duplicate search is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DupeProgress {
    /// Waiting for the scan of the current folder to finish.
    WaitingForScan,
    Hashing {
        candidates: u64,
        bytes_total: u64,
        bytes_read: u64,
    },
    Done {
        bytes_read: u64,
    },
}

/// Everything the Duplicates tab shows.
#[derive(Clone, Debug)]
pub struct DupeReport {
    pub progress: DupeProgress,
    /// From sizes alone: what duplicates could be at most.
    pub upper_bound: u64,
    /// What they are at least and at most, given the hashing so far.
    pub range: (u64, u64),
    pub groups: Vec<DupeGroup>,
}

impl Default for DupeReport {
    fn default() -> Self {
        DupeReport {
            progress: DupeProgress::WaitingForScan,
            upper_bound: 0,
            range: (0, 0),
            groups: Vec::new(),
        }
    }
}
