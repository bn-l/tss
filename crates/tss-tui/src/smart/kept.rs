//! The Smart tab's matches kept up to date with the tree, on workers
//! (PLAN_responsive-interface.md, 8.5): worked out whole at first and while
//! a scan of everything runs, then, as the tree changes, only where it
//! changed ([`tss_smart::Rules::refind`]), so a folder read again costs
//! what it holds, not the tree. A change that takes a match away takes it
//! out at once ([`super::mend`]).
//!
//! Every [`WHOLE_EVERY`] they are worked out whole again all the same:
//! some rules hang on what no change to the tree says, a file's age and
//! whether a link's target is there.

use std::sync::Arc;

use tracing::debug;
use tss_ingest::{Change, Cursor};
use tss_smart::{Changed, Found};
use tss_tree::Tree;

use super::Matches;
use crate::background::{Cancel, Pace, Pass, Polled, Running};

/// Worked out whole again at least this often, in seconds.
pub const WHOLE_EVERY: f64 = 3_600.0;

/// The matches, and what is under way to keep them up to date.
#[derive(Debug, Default)]
pub struct Kept {
    /// The matches, and where in the engine's feed they are up to date to.
    value: Option<(Matches, Cursor)>,
    /// A job working them out, and whether whole.
    running: Option<(Running<Matches>, bool)>,
    /// What changed since the last job began, for the next.
    changed: Changed,
    /// The next is to be worked out whole.
    whole: bool,
    /// When last worked out whole, in the interface's seconds.
    whole_at: Option<f64>,
    /// How often each kind may run: one whole takes far longer.
    paces: [Pace; 2],
}

impl Kept {
    pub fn get(&self) -> Option<&Matches> {
        self.value.as_ref().map(|(m, _)| m)
    }

    /// Whether they are up to date with the tree as last looked at: nothing
    /// under way, nor waiting to be.
    #[cfg(test)]
    pub fn settled(&self) -> bool {
        self.value.is_some() && self.running.is_none() && !self.whole && self.changed.is_empty()
    }

    /// When, from `now`, the loop must look again to work them out: what
    /// changed waits for its pace, and the whole for its time. A job
    /// running wakes the loop itself as it ends.
    pub fn wake_in(&self, now: f64) -> Option<f64> {
        if self.value.is_none() || self.running.is_some() {
            return None;
        }
        let waiting = self.whole || !self.changed.is_empty();
        let paced = waiting.then(|| self.paces[usize::from(self.whole)].due_in(now).max(0.0));
        let whole = self.whole_at.map(|at| (at + WHOLE_EVERY - now).max(0.0));
        paced.into_iter().chain(whole).reduce(f64::min)
    }

    /// Brings them up to date with the tree, if `wanted`; else drops them.
    /// A job `work` makes works them out: whole, given nothing, or else
    /// from the matches before and what changed since. `mend` puts right
    /// at once what a change takes away. True when what they say changed.
    pub fn refresh<J>(
        &mut self,
        pass: &mut Pass<'_>,
        wanted: bool,
        work: impl FnOnce(Option<(Arc<Vec<Found>>, Changed)>) -> J,
        mut mend: impl FnMut(&mut Matches, &Tree, Change),
    ) -> bool
    where
        J: FnOnce(&Tree, &Cancel) -> Option<Matches> + Send + 'static,
    {
        if !wanted {
            let had = self.value.is_some();
            *self = Kept::default();
            return had;
        }
        let mut changed = false;
        if let Some((job, whole)) = &self.running {
            match job.poll() {
                Polled::Done(m) => {
                    debug!(
                        whole = *whole,
                        decided = m.decided,
                        matches = m.items.len(),
                        "the Smart tab's matches worked out"
                    );
                    self.value = Some((m, job.cursor));
                    self.paces[usize::from(*whole)].ended(pass.now);
                    self.running = None;
                    changed = true;
                }
                // What it was to take in is lost with it.
                Polled::GaveUp => {
                    self.running = None;
                    self.whole = true;
                }
                Polled::Running => {}
            }
        }
        let engine = &*pass.engine;
        if let (Some((m, cursor)), Some(tree)) = (&mut self.value, engine.tree()) {
            match engine.changes_since(*cursor) {
                Some(changes) => {
                    for change in changes {
                        mend(m, tree, change);
                        note(&mut self.changed, change);
                    }
                    *cursor = engine.feed_now();
                }
                // Another engine's tree took its place.
                None => {
                    self.value = None;
                    changed = true;
                }
            }
        }
        // A scan's folders change unrecorded until it ends.
        self.whole |=
            pass.scanning || self.value.is_none() || self.whole_at.is_none_or(|at| pass.now - at >= WHOLE_EVERY);
        let waiting = self.whole || !self.changed.is_empty();
        let due = self.value.is_none() || self.paces[usize::from(self.whole)].due(pass.now);
        if self.running.is_none() && waiting && due {
            let whole = std::mem::take(&mut self.whole);
            let changed = std::mem::take(&mut self.changed);
            let since = match (&self.value, whole) {
                (Some((m, _)), false) => Some((Arc::clone(&m.found), changed)),
                _ => None,
            };
            if whole {
                self.whole_at = Some(pass.now);
            }
            self.paces[usize::from(whole)].started(pass.now);
            let name = if whole {
                "smart: matching"
            } else {
                "smart: matching changes"
            };
            self.running = pass.start(name, work(since)).map(|job| (job, whole));
        }
        changed
    }
}

/// Notes in `changed` what `change` says changed, as the matcher counts it:
/// a folder listed again, or one gone from it, has its listing changed; a
/// folder scanned is new whole.
fn note(changed: &mut Changed, change: Change) {
    match change {
        Change::Listed(d) | Change::Files(d) | Change::Folded(d) => {
            changed.listed.insert(d);
        }
        Change::Removed { parent, .. } => {
            changed.listed.insert(parent);
        }
        Change::Scanned(d) => {
            changed.scanned.insert(d);
        }
        Change::Scanning(_) => {}
    }
}
