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

use tracing::{debug, info};
use tss_ingest::{Change, Cursor};
use tss_smart::{Changed, Found};
use tss_tree::Tree;

use super::Matches;
use crate::background::{Cancel, Pace, Pass, Polled, Running};

/// Worked out whole again at least this often, in seconds.
pub const WHOLE_EVERY: f64 = 3_600.0;

/// Why the matches are next worked out whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Whole {
    /// None are worked out yet.
    First,
    /// The first scan of everything runs.
    Scanning,
    /// More changed than the engine's feed keeps between two looks.
    LostTrack,
    /// It is [`WHOLE_EVERY`] since the last.
    Hourly,
    /// The last job gave up, and what it was to take in with it.
    GaveUp,
    /// A fresh scan's tree took the place of the one they were of.
    Replaced,
}

/// A job working the matches out.
#[derive(Debug)]
struct Job {
    job: Running<Matches>,
    /// Why it works them out whole; none, only where the tree changed.
    whole: Option<Whole>,
}

/// The matches, and what is under way to keep them up to date.
#[derive(Debug, Default)]
pub struct Kept {
    /// The matches, and where in the engine's feed they are up to date to.
    value: Option<(Matches, Cursor)>,
    running: Option<Job>,
    /// What changed since the last job began, for the next.
    changed: Changed,
    /// The next is to be worked out whole, and why.
    whole: Option<Whole>,
    /// When last worked out whole, in the interface's seconds.
    whole_at: Option<f64>,
    /// How often each kind may run: one whole takes far longer.
    paces: [Pace; 2],
    /// The last whole match asked for began while the first scan of
    /// everything ran: it is of part of the tree, and once the scan is over
    /// they are worked out whole again, at once.
    partial: bool,
}

impl Kept {
    pub fn get(&self) -> Option<&Matches> {
        self.value.as_ref().map(|(m, _)| m)
    }

    /// Whether they are the whole tree's, its first scan over: what the tab
    /// says is done. Matching only what changed, or the hourly match, leaves
    /// them so; matching whole for any other reason doesn't.
    pub fn done(&self) -> bool {
        let redoing = |why: Option<Whole>| why.is_some_and(|w| w != Whole::Hourly);
        self.value.is_some() && !redoing(self.whole) && !self.running.as_ref().is_some_and(|j| redoing(j.whole))
    }

    /// What they wait for, to say why a test found them not done.
    #[cfg(test)]
    pub fn waiting_for(&self) -> String {
        format!(
            "matched {}, whole next {:?}, running {:?}",
            self.value.is_some(),
            self.whole,
            self.running.as_ref().map(|j| j.whole)
        )
    }

    /// Whether a job is working them out whole.
    #[cfg(test)]
    pub fn matching_whole(&self) -> bool {
        self.running.as_ref().is_some_and(|j| j.whole.is_some())
    }

    /// Whether they are up to date with the tree as last looked at: nothing
    /// under way, nor waiting to be.
    #[cfg(test)]
    pub fn settled(&self) -> bool {
        self.value.is_some() && self.running.is_none() && self.whole.is_none() && self.changed.is_empty()
    }

    /// When, from `now`, the loop must look again to work them out: what
    /// changed waits for its pace, and the whole for its time. A job
    /// running wakes the loop itself as it ends.
    pub fn wake_in(&self, now: f64) -> Option<f64> {
        if self.value.is_none() || self.running.is_some() {
            return None;
        }
        let waiting = self.whole.is_some() || !self.changed.is_empty();
        let paced = waiting.then(|| self.paces[usize::from(self.whole.is_some())].due_in(now).max(0.0));
        let whole = self.whole_at.map(|at| (at + WHOLE_EVERY - now).max(0.0));
        paced.into_iter().chain(whole).reduce(f64::min)
    }

    /// A fresh scan's tree, its feed at `now`, took the place of the one
    /// they are of: `follow` has them name its folders, and they stay until
    /// worked out whole again, at once. A job under way is of the old tree,
    /// so it stops.
    pub fn tree_replaced(&mut self, now: Cursor, follow: impl FnOnce(&mut Matches)) {
        *self = match self.value.take() {
            Some((mut m, _)) => {
                follow(&mut m);
                Kept {
                    value: Some((m, now)),
                    whole: Some(Whole::Replaced),
                    ..Kept::default()
                }
            }
            None => Kept::default(),
        };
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
        if let Some(Job { job, whole }) = &self.running {
            let whole = whole.is_some();
            match job.poll() {
                Polled::Done(m) => {
                    debug!(
                        whole,
                        decided = m.decided,
                        matches = m.items.len(),
                        "the Smart tab's matches worked out"
                    );
                    self.value = Some((m, job.cursor));
                    self.paces[usize::from(whole)].ended(pass.now);
                    self.running = None;
                    changed = true;
                }
                // What it was to take in is lost with it.
                Polled::GaveUp => {
                    self.running = None;
                    self.whole.get_or_insert(Whole::GaveUp);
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
                // More changed than the feed keeps: still this tree's, shown
                // until worked out whole again.
                None if engine.same_tree(*cursor) => {
                    self.whole.get_or_insert(Whole::LostTrack);
                    *cursor = engine.feed_now();
                }
                // The tree tss opened on took the place of the empty one.
                None => {
                    self.value = None;
                    changed = true;
                }
            }
        }
        // The first scan's folders change unrecorded until it ends; then
        // what was matched of part of the tree is matched whole once more.
        let why = if self.value.is_none() {
            // A job under way brings the first: none is queued behind it,
            // to leave the tab spinning once it is in, then match it all
            // again for nothing.
            self.running.is_none().then_some(Whole::First)
        } else if pass.scanning || self.partial {
            Some(Whole::Scanning)
        } else if self.whole_at.is_none_or(|at| pass.now - at >= WHOLE_EVERY) {
            Some(Whole::Hourly)
        } else {
            None
        };
        if let Some(why) = why {
            self.whole.get_or_insert(why);
        }
        let waiting = self.whole.is_some() || !self.changed.is_empty();
        // The scan over, the tab waits for nothing but the tree's match.
        let scanned = self.whole == Some(Whole::Scanning) && !pass.scanning;
        let due = self.value.is_none() || scanned || self.paces[usize::from(self.whole.is_some())].due(pass.now);
        if self.running.is_none() && waiting && due {
            let why = self.whole.take();
            let whole = why.is_some();
            let changed = std::mem::take(&mut self.changed);
            let since = match (&self.value, whole) {
                (Some((m, _)), false) => Some((Arc::clone(&m.found), changed)),
                _ => None,
            };
            if let Some(why) = why {
                self.whole_at = Some(pass.now);
                self.partial = pass.scanning;
                // Expected at first and while everything is scanned; else
                // it says why a change didn't cost only what it touched.
                if matches!(why, Whole::LostTrack | Whole::Hourly | Whole::GaveUp | Whole::Replaced) {
                    info!(?why, "the Smart tab's matches worked out whole again");
                }
            }
            self.paces[usize::from(whole)].started(pass.now);
            let name = if whole {
                "smart: matching"
            } else {
                "smart: matching changes"
            };
            self.running = pass.start(name, work(since)).map(|job| Job { job, whole: why });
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
