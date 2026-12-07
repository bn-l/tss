//! The watchdog (plan, section 4.6): notices a worker stuck inside one
//! backend call, such as a read from a hung network mount, so a scan never
//! hangs silently. It keeps no clock: whoever runs it passes the time, which
//! is real in the threaded runtime and virtual in the simulator.

use std::sync::Arc;
use std::time::Duration;

use crate::{DirId, Message, Slot};

/// A call seen in progress.
#[derive(Clone, Copy, Debug)]
struct Seen {
    count: u32,
    dir: DirId,
    /// When the watchdog first saw it, counted from the start of the scan.
    since: Duration,
    reported: bool,
}

/// Watches the workers' slots for calls that take too long.
#[derive(Debug)]
pub struct Watchdog {
    timeout: Duration,
    /// By slot: the call last seen in progress.
    seen: Vec<Option<Seen>>,
}

impl Watchdog {
    /// A watchdog that reports calls lasting `timeout` or longer.
    pub fn new(timeout: Duration) -> Watchdog {
        Watchdog {
            timeout,
            seen: Vec::new(),
        }
    }

    /// Looks at every worker at `now`, counted from the start of the scan.
    /// Returns a [`Message::Stalled`] for each call that has just reached
    /// the timeout, and a [`Message::Resumed`] for each stalled call that
    /// has since returned.
    pub fn check(&mut self, slots: &[Arc<Slot>], now: Duration) -> Vec<Message> {
        self.seen.resize(slots.len(), None);
        let mut out = Vec::new();
        for (seen, slot) in self.seen.iter_mut().zip(slots) {
            let call = slot.call();
            match (seen.as_mut(), call) {
                (Some(s), Some((count, _))) if s.count == count => {
                    if !s.reported && now.saturating_sub(s.since) >= self.timeout {
                        s.reported = true;
                        out.push(Message::Stalled {
                            dir: s.dir,
                            since: s.since,
                        });
                    }
                    continue;
                }
                (Some(s), _) if s.reported => out.push(Message::Resumed { dir: s.dir }),
                _ => {}
            }
            *seen = call.map(|(count, dir)| Seen {
                count,
                dir,
                since: now,
                reported: false,
            });
        }
        out
    }

    /// The calls reported stuck and still in progress at `now` that began
    /// `after` or longer ago: to give up on.
    pub fn overdue(&self, now: Duration, after: Duration) -> Vec<DirId> {
        self.seen
            .iter()
            .flatten()
            .filter(|s| s.reported && now.saturating_sub(s.since) >= after)
            .map(|s| s.dir)
            .collect()
    }

    /// Each `(slot_index, call_count, dir)` reported stuck and overdue that has
    /// not yet been abandoned.
    pub fn overdue_slots(&self, slots: &[Arc<Slot>], now: Duration, after: Duration) -> Vec<(usize, u32, DirId)> {
        self.seen
            .iter()
            .enumerate()
            .filter_map(|(idx, seen)| {
                let s = (*seen)?;
                let slot = slots.get(idx)?;
                (s.reported && now.saturating_sub(s.since) >= after && !slot.is_abandoned())
                    .then_some((idx, s.count, s.dir))
            })
            .collect()
    }
}
