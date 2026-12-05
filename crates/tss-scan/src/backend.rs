//! The interface every OS backend implements (plan, section 4.1).

use std::io;
use std::path::Path;

use crate::{EntryBatch, RawEntry};

/// Reads one directory at a time, in batches, relative to an open directory
/// handle. Full paths are never passed to the kernel past the root, so no
/// path length limit applies however deep the tree.
///
/// The open directory and the position in its listing are separate types, so
/// one worker can go on listing a wide directory while others stat the
/// entries it has handed off, through the same shared handle.
pub trait Backend: Send + Sync {
    /// An open directory. The workers that stat its entries share it.
    type Dir: Send + Sync;
    /// The position in a directory's listing, owned by one worker.
    type Listing: Send;

    /// Opens the scan's root, and reads its own attributes.
    fn open_root(&self, path: &Path) -> io::Result<(Self::Dir, RawEntry)>;
    /// Opens the directory `name` inside `parent`, never following a link.
    fn open_child(&self, parent: &Self::Dir, name: &[u8]) -> io::Result<Self::Dir>;
    /// Starts listing a directory.
    fn list(&self, dir: &Self::Dir) -> io::Result<Self::Listing>;
    /// Appends up to one buffer of entries to `out`. Returns false at the end.
    fn read_batch(&self, listing: &mut Self::Listing, out: &mut EntryBatch) -> io::Result<bool>;
    /// Fills sizes for entries that `read_batch` returned without them.
    /// Linux needs this; the other backends return sizes from `read_batch`.
    fn stat_batch(&self, dir: &Self::Dir, batch: &mut EntryBatch) -> io::Result<()>;
}
