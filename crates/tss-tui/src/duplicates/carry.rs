//! What the tab lists, kept on screen while its search is run again
//! ([`Last`]), and carried onto a fresh scan's tree as that takes the old
//! one's place ([`Carry`]): on the worker that matches the two trees'
//! folders, so the list is ready with them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tss_duplicates::Candidate;
use tss_scan::DirId;
use tss_tree::Tree;

use super::results::Results;
use super::{Built, ListInput, build};
use crate::background::{Cancel, free};

/// What the last search found, listed while the search is run again: until
/// the new one has looked again at every size in it, or, with folders in
/// it, which are matched last, is done. The files' hashes stay behind, so
/// its folders can't be acted on.
pub struct Last {
    pub results: Results,
    /// The sizes of its groups the new search has yet to look at.
    sizes: HashSet<u64>,
}

impl Last {
    /// `results`, to be listed until looked at again; none if it found
    /// nothing.
    pub fn of(mut results: Results) -> Option<Last> {
        free(results.take_hashes());
        let sizes: HashSet<u64> = results.files().values().map(|g| g.size).collect();
        (results.counts() != (0, 0)).then_some(Last { results, sizes })
    }

    /// The new search looks at files of these `groups`' sizes, and no
    /// others: where a size of the last isn't among them, no copies are.
    pub fn only_sizes(&mut self, groups: &[Vec<Candidate>]) {
        let sizes: HashSet<u64> = groups.iter().filter_map(|g| g.first()).map(|c| c.size).collect();
        self.sizes.retain(|s| sizes.contains(s));
    }

    /// The new search has looked at the files of `size`.
    pub fn looked_at(&mut self, size: u64) {
        self.sizes.remove(&size);
    }

    /// The new search has found all of it that is still there.
    pub fn caught_up(&self) -> bool {
        self.sizes.is_empty() && self.results.counts().1 == 0
    }
}

/// What the tab lists, handed to the worker that matches a fresh scan's
/// folders to the tree's.
pub struct Carry {
    pub input: ListInput,
    /// The folder searched.
    pub top: DirId,
    /// How often something had been taken off it ([`super::Dupes`]).
    pub taken: u64,
}

/// The same on the fresh tree, less what is no longer there as it was; and
/// the list built from it, of the folder shown.
pub struct Carried {
    pub results: Results,
    pub(super) list: Built,
    pub view: DirId,
    pub taken: u64,
}

impl Carry {
    /// It on `now`, the folders of `was` there as `to` has them; none if
    /// the folder searched isn't, or told to stop.
    pub fn onto(self, was: &Tree, now: &Tree, to: &HashMap<DirId, DirId>, cancel: &Cancel) -> Option<Carried> {
        let view = *to.get(&self.input.view).or_else(|| to.get(&self.top))?;
        let results = Results::onto(&self.input.files, &self.input.folders, was, now, to);
        let input = ListInput {
            files: results.files(),
            folders: results.folders(),
            view,
            // Its folders have other ids there.
            added: Arc::default(),
            ..self.input
        };
        Some(Carried {
            list: build(now, &input, cancel)?,
            results,
            view,
            taken: self.taken,
        })
    }
}
