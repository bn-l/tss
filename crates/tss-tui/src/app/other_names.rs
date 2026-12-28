//! The other names of files met with several. A hard link made after the
//! scan (`ln`, `cp -al`, `rsync --link-dest`) gives a file read with one
//! name another, and the OS says only that the new name's folder changed:
//! the name read first stays a file of one name, counted in full besides,
//! and deleting its folder would seem to free what it doesn't. So once
//! nothing is being scanned or read, the files of one name that may be
//! another name of a file met since are looked for on a clone of the tree
//! ([`tss_tree::Tree::maybe_other_names`]), each checked on disk by its
//! inode, and the folders holding them read again: reading one again counts
//! such a file once, as a name of the file met.

use std::path::PathBuf;

use tracing::info;
use tss_scan::DirId;

use super::App;
use crate::background::{Pace, Polled, Running};

/// The search for other names: the one running, and how often one may.
#[derive(Debug, Default)]
pub struct OtherNames {
    running: Option<Running<Vec<DirId>>>,
    /// The files it looks for the names of: looked for again if it gives
    /// up.
    asked: tss_tree::Met,
    pace: Pace,
}

impl App {
    /// Reads again the folders the last search found other names in, and
    /// starts a search once files of several names were met and nothing is
    /// being scanned or read.
    pub(crate) fn find_other_names(&mut self) {
        if let Some(running) = &self.other_names.running {
            let dirs = match running.poll() {
                Polled::Running => return,
                Polled::Done(dirs) => dirs,
                Polled::GaveUp => {
                    self.engine.give_back_met(std::mem::take(&mut self.other_names.asked));
                    Vec::new()
                }
            };
            self.other_names.running = None;
            self.other_names.pace.ended(self.now);
            if !dirs.is_empty() {
                info!(
                    folders = dirs.len(),
                    "read again: they hold another name of a file met with several"
                );
            }
            for dir in dirs {
                self.read_again_as(dir, false);
            }
        }
        if !self.may_find_other_names() || !self.other_names.pace.due(self.now) {
            return;
        }
        let met = self.engine.take_met();
        self.other_names.asked = met.clone();
        self.other_names.pace.started(self.now);
        self.other_names.running = crate::background::start_on(
            "other names",
            &mut self.engine,
            self.waker.clone(),
            move |tree, cancel| {
                let maybe = tree.maybe_other_names(&met, &|| cancel.is_cancelled())?;
                let mut dirs: Vec<DirId> = maybe
                    .into_iter()
                    .filter(|m| {
                        let path = PathBuf::from(tss_scan::names::to_os(&tree.path(m.dir)))
                            .join(tss_scan::names::to_os(&m.name));
                        tss_os::identity::from_path_nofollow(&path).is_ok_and(|id| id.inode == u128::from(m.inode))
                    })
                    .map(|m| m.dir)
                    .collect();
                dirs.sort_unstable();
                dirs.dedup();
                Some(dirs)
            },
        );
        if self.other_names.running.is_none() {
            self.engine.give_back_met(std::mem::take(&mut self.other_names.asked));
        }
    }

    /// Files of several names were met, and the tree is still: nothing is
    /// being scanned or read, and no search for their other names runs.
    pub(crate) fn may_find_other_names(&self) -> bool {
        self.other_names.running.is_none()
            && !self.scanning()
            && self.reading.is_empty()
            && self.engine.tree().is_some_and(|t| !t.met().is_empty())
    }

    /// When a search for other names may start, if one is to.
    pub(crate) fn other_names_due(&self) -> Option<f64> {
        self.may_find_other_names()
            .then(|| self.other_names.pace.due_in(self.now).max(0.0))
    }

    /// A search for other names runs: tests wait for it to settle.
    #[cfg(test)]
    pub(crate) fn finding_other_names(&self) -> bool {
        self.other_names.running.is_some()
    }
}
