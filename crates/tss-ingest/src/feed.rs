//! One feed of the tree's changes (PLAN_responsive-interface.md, section
//! 2.2): every change the engine makes to the tree is recorded here, with a
//! sequence number, and whatever keeps a figure derived from the tree
//! updates it from the changes since it last looked, in proportion to them,
//! instead of being told by each place that changes the tree.
//!
//! The feed keeps the last [`KEPT`] changes. A reader that has fallen
//! further behind, or holds a cursor of another engine's (a fresh scan took
//! the tree's place), is told so, and works its figure out afresh.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

use tss_scan::DirId;

/// A change to the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// A scan of folder `0` and everything below it began: the first scan's
    /// of the root, or a rescan's or a new folder's, its root just put in.
    /// Until [`Change::Scanned`], anything below it may change, unrecorded.
    Scanning(DirId),
    /// The scan of folder `0` finished: everything below it is in.
    Scanned(DirId),
    /// Folder `0`'s listing was read again in place: its files may have
    /// changed, and folders in it gone ([`Change::Removed`]) or come
    /// ([`Change::Scanning`]).
    Listed(DirId),
    /// Folder `dir` and everything below it left the tree: deleted, gone
    /// from its parent's listing, or taken out to be scanned again.
    Removed { dir: DirId, parent: DirId },
    /// Folder `0` was folded to its totals by the memory limit: what was
    /// below it is no longer in the tree.
    Folded(DirId),
    /// Files of folder `0` were taken out (deleted), or its own size
    /// changed.
    Files(DirId),
}

/// Where a reader of the feed has got to: which engine's feed, and how far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    epoch: u64,
    seq: u64,
}

/// The changes the feed keeps: enough for every reader that keeps up, a few
/// a frame, and a little memory.
pub const KEPT: usize = 4_096;

/// Numbers for feeds, each its own.
static EPOCHS: AtomicU64 = AtomicU64::new(1);

/// The changes made to one engine's tree.
#[derive(Debug)]
pub(crate) struct Feed {
    epoch: u64,
    /// The sequence number of the first change kept.
    first: u64,
    kept: VecDeque<Change>,
}

impl Default for Feed {
    fn default() -> Feed {
        Feed {
            epoch: EPOCHS.fetch_add(1, Ordering::Relaxed),
            first: 0,
            kept: VecDeque::new(),
        }
    }
}

impl Feed {
    pub fn record(&mut self, change: Change) {
        if self.kept.len() == KEPT {
            self.kept.pop_front();
            self.first += 1;
        }
        self.kept.push_back(change);
    }

    /// Where the feed is now: a reader starting here sees only changes to
    /// come.
    pub fn now(&self) -> Cursor {
        Cursor {
            epoch: self.epoch,
            seq: self.first + self.kept.len() as u64,
        }
    }

    /// Whether `cursor` is of this feed.
    pub fn same(&self, cursor: Cursor) -> bool {
        cursor.epoch == self.epoch
    }

    /// The changes since `cursor`, in order; none if they are no longer all
    /// kept, or `cursor` is another feed's: then the reader starts afresh.
    pub fn since(&self, cursor: Cursor) -> Option<impl ExactSizeIterator<Item = Change> + '_> {
        if cursor.epoch != self.epoch || cursor.seq < self.first {
            return None;
        }
        let skip = usize::try_from(cursor.seq - self.first).ok()?.min(self.kept.len());
        Some(self.kept.iter().skip(skip).copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_gets_the_changes_since_its_cursor_and_is_told_when_it_fell_too_far_behind() {
        // Arrange
        let mut feed = Feed::default();
        feed.record(Change::Listed(DirId(1)));
        let early = feed.now();
        feed.record(Change::Folded(DirId(2)));
        feed.record(Change::Files(DirId(3)));
        let behind = feed.now();

        // Act
        let since_early: Vec<Change> = feed.since(early).expect("kept").collect();
        let since_now = feed.since(feed.now()).expect("kept").count();
        for i in 0..=KEPT {
            feed.record(Change::Listed(DirId(i as u32)));
        }

        // Assert
        assert_eq!(since_early, [Change::Folded(DirId(2)), Change::Files(DirId(3))]);
        assert_eq!(since_now, 0);
        assert!(feed.since(behind).is_none(), "a change it missed is no longer kept");
        assert!(Feed::default().since(early).is_none(), "another engine's cursor");
    }
}
