//! Figures worked out from everything below one folder, on a worker
//! (PLAN_responsive-interface.md, 3.6): the ncdu tab's largest files and the
//! info panel's bytes by type; and when the open folder's items were added
//! to it, which the disk says. Never inside a frame: a frame shows the last
//! one worked out. Each is kept until the engine's feed says something below
//! its folder changed, then worked out again, paced ([`Pace`]); what a
//! change may have left wrong in it, such as rows naming files that moved
//! or went, is put right at once.

use std::time::Duration;

use tss_ingest::{Change, Cursor};
use tss_scan::DirId;
use tss_tree::Tree;

use crate::background::{Cancel, Pace, Pass, Polled, Running};

/// What a figure is worked out for: a folder, and a stamp of anything else
/// it depends on, such as the filter.
pub type For = (DirId, u64);

/// A figure worked out from everything below one folder.
#[derive(Debug)]
pub struct Below<T> {
    of: Option<For>,
    /// The figure, and where in the engine's feed it is up to date to.
    value: Option<(T, Cursor)>,
    running: Option<Running<T>>,
    /// Something below the folder changed since it was worked out.
    stale: bool,
    /// The last begun was while the first scan of everything ran: it is of
    /// part of the tree, and nothing says what came after it.
    partial: bool,
    pace: Pace,
}

impl<T> Default for Below<T> {
    fn default() -> Below<T> {
        Below {
            of: None,
            value: None,
            running: None,
            stale: false,
            partial: false,
            pace: Pace::default(),
        }
    }
}

impl<T: Send + 'static> Below<T> {
    /// The figure as last worked out, if it is for `of`.
    pub fn get(&self, of: For) -> Option<&T> {
        self.value.as_ref().filter(|_| self.of == Some(of)).map(|(v, _)| v)
    }

    /// Whether it is being worked out, or is to be.
    pub fn working(&self) -> bool {
        self.running.is_some() || self.stale
    }

    /// When, from `now`, the loop must look again to work it out anew: it is
    /// out of date, and waits for its pace. A job running wakes the loop
    /// itself as it ends.
    pub fn wake_in(&self, now: f64) -> Option<f64> {
        (self.stale && self.running.is_none() && self.value.is_some()).then(|| self.pace.due_in(now).max(0.0))
    }

    /// Brings the figure for `of` up to date with the tree; none wanted,
    /// it is dropped. A new one is worked out by the job `work` makes: at
    /// once for a figure not yet worked out, else paced, and while a scan
    /// runs, whose folders change unrecorded, as the pace allows, and once
    /// more when it has ended. `mend` puts right, at once, what a change
    /// below the folder may have left wrong, which the change's own frame
    /// shows. True when a new figure came in, or the one there is no longer
    /// for its folder.
    pub fn refresh<J>(
        &mut self,
        pass: &mut Pass<'_>,
        name: &'static str,
        of: Option<For>,
        work: impl FnOnce() -> J,
        mut mend: impl FnMut(&mut T, &Tree, Change),
    ) -> bool
    where
        J: FnOnce(&Tree, &Cancel) -> Option<T> + Send + 'static,
    {
        let mut changed = false;
        if of != self.of {
            // None wanted, there is nothing to work out: it isn't working,
            // so nothing waits on it, nor spins for it.
            *self = Below {
                of,
                stale: of.is_some(),
                ..Below::default()
            };
            changed = true;
        }
        let Some((dir, _)) = of else {
            return changed;
        };
        if let Some(job) = &self.running {
            match job.poll() {
                Polled::Done(v) => {
                    self.value = Some((v, job.cursor));
                    self.running = None;
                    self.pace.ended(pass.now);
                    changed = true;
                }
                Polled::GaveUp => self.running = None,
                Polled::Running => {}
            }
        }
        let engine = &*pass.engine;
        if let (Some((v, cursor)), Some(tree)) = (&mut self.value, engine.tree()) {
            match engine.changes_since(*cursor) {
                Some(changes) => {
                    for change in changes.filter(|&c| within(tree, dir, c)) {
                        mend(v, tree, change);
                        self.stale = true;
                    }
                    *cursor = engine.feed_now();
                }
                // Another engine's tree took its place: what it names is
                // another tree's.
                None => {
                    self.value = None;
                    self.stale = true;
                    changed = true;
                }
            }
        }
        self.stale |= pass.scanning || self.partial;
        if self.stale && self.running.is_none() && (self.value.is_none() || self.pace.due(pass.now)) {
            self.pace.started(pass.now);
            self.running = pass.start(name, work());
            // Before the scan has opened its first folder there is no tree
            // to start on: it is still to be worked out.
            self.stale = self.running.is_none();
            self.partial = pass.scanning;
        }
        changed
    }
}

impl<T> Below<T> {
    /// It is to be worked out again, what it is worked out from having
    /// changed: the one there is stays until then.
    pub fn redo(&mut self) {
        self.stale = self.of.is_some();
    }

    /// Gives the first figure up to `patience` to come in, if it is being
    /// worked out: one worked out in a moment is then in the frame about to
    /// be drawn, not the one after. True if it came.
    pub fn await_first(&mut self, now: f64, patience: Duration) -> bool {
        let Some(job) = self.running.as_ref().filter(|_| self.value.is_none()) else {
            return false;
        };
        let Polled::Done(v) = job.poll_within(patience) else {
            return false;
        };
        self.value = Some((v, job.cursor));
        self.running = None;
        self.pace.ended(now);
        true
    }
}

/// Whether `change` is at or below folder `dir` of `tree`.
fn within(tree: &Tree, dir: DirId, change: Change) -> bool {
    let at = match change {
        Change::Removed { dir: gone, parent } => {
            if gone == dir {
                return true;
            }
            parent
        }
        Change::Scanning(d) | Change::Scanned(d) | Change::Listed(d) | Change::Folded(d) | Change::Files(d) => d,
    };
    tree.is_live(at) && std::iter::successors(Some(at), |&d| tree.parent(d)).any(|d| d == dir)
}
