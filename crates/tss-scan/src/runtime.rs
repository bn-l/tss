//! The threaded runtime: every worker on a thread of its own, plus a
//! watchdog thread. No thread is ever waited for (plan, section 4.6), so a
//! call stuck in a hung mount can't stop tss quitting. A call stuck for the
//! stall timeout is reported; at [`GIVE_UP`] times that, its folder is given
//! up on, and a new worker takes the stuck one's place, at most as many in
//! all as the scan has threads, so a hung mount can't multiply them. The
//! watchdog also logs the scan's progress ([`crate::report`]).

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use tracing::{error, warn};

use crate::queue::Sender;
use crate::report::Report;
use crate::{Backend, Scan, Step, Watchdog, Worker};

/// How often the watchdog looks at the workers.
const TICK: Duration = Duration::from_millis(250);

/// A folder whose call has been stuck this many stall timeouts is given up
/// on: 30 s at the default of 10.
pub const GIVE_UP: u32 = 3;

/// How long an idle worker sleeps between looks for work, once yielding a
/// few times has found none.
const IDLE: Duration = Duration::from_micros(200);

/// The scan threads to use on `root` when the user doesn't say (plan,
/// section 4.5): one on a spinning disk, where more would make the head
/// seek between them; otherwise as [`threads_for`] says.
pub fn default_threads(root: &Path) -> usize {
    #[cfg(target_os = "linux")]
    if crate::linux::spins(root) {
        return 1;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = root;
    let cores = thread::available_parallelism().map_or(1, |n| n.get());
    threads_for(cores, tss_os::cpu::performance_cores(), cfg!(target_os = "macos"))
}

/// The scan threads for a machine of `cores`, `performance` of them
/// performance cores where it says so. On macOS, the performance cores
/// and two more, up to 8 (PLAN_responsive-interface.md, 7.1): the scan
/// waits on the kernel, which past that only spins, and 8 threads were up
/// to 47% slower than 4 on a Mac of 4 performance cores, using twice the
/// processor. Where the count is missing, as on an Intel Mac, every core
/// up to 8; elsewhere every core up to 16, as ncdu does.
pub fn threads_for(cores: usize, performance: Option<usize>, macos: bool) -> usize {
    match (macos, performance) {
        (true, Some(p)) => (p + 2).min(cores).min(8),
        (true, None) => cores.min(8),
        (false, _) => cores.min(16),
    }
}

/// Starts `threads` workers on `scan`, and a watchdog that reports calls
/// lasting `stall_timeout` or longer. Every message goes to `send`. The
/// threads end once the scan is done, or once `send`'s receiver is gone.
pub fn start<B>(scan: Arc<Scan<B>>, threads: usize, stall_timeout: Duration, send: Sender) -> io::Result<()>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    let start = Instant::now();
    let threads = threads.max(1);
    for i in 0..threads {
        spawn(&scan, &send, format!("tss-scan-{i}"), i as u64 + 1)?;
    }
    let dog = Watchdog::new(stall_timeout);
    thread::Builder::new()
        .name("tss-watchdog".into())
        .spawn(move || watch(&scan, dog, &send, start, threads, stall_timeout))?;
    Ok(())
}

/// Starts a worker on `scan` on a thread called `name`.
fn spawn<B>(scan: &Arc<Scan<B>>, send: &Sender, name: String, seed: u64) -> io::Result<()>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    let worker = scan.worker(seed);
    let (scan, send) = (Arc::clone(scan), send.clone());
    thread::Builder::new()
        .name(name)
        .spawn(move || work(&scan, worker, &send))?;
    Ok(())
}

fn work<B: Backend>(scan: &Scan<B>, mut worker: Worker<B>, send: &Sender) {
    if scan.options().background {
        tss_os::priority::background_this_thread();
    }
    let mut idle = 0u32;
    loop {
        let mut gone = false;
        let step = worker.step(scan, &mut |m| gone |= send.send(m).is_err());
        if gone {
            return;
        }
        match step {
            Step::Worked => idle = 0,
            Step::Idle if idle < 64 => {
                idle += 1;
                thread::yield_now();
            }
            Step::Idle => thread::sleep(IDLE),
            Step::Done => return,
        }
    }
}

/// Checks the workers every tick until the scan is done, then once more, so
/// every stall it reported is reported as over. Each worker stuck for
/// [`GIVE_UP`] stall timeouts is abandoned, its folder given up on, and a new
/// worker takes the stuck one's place, until `threads` have been replaced.
fn watch<B>(
    scan: &Arc<Scan<B>>,
    mut dog: Watchdog,
    send: &Sender,
    start: Instant,
    threads: usize,
    stall_timeout: Duration,
) where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    let mut replaced = 0;
    let give_up_after = stall_timeout.saturating_mul(GIVE_UP);
    let mut report = Report::new(threads, send.load());
    loop {
        // Read before checking: once the scan is done, every call has
        // returned, and this final check emits any remaining `Resumed`.
        let done = scan.is_done();
        let slots = scan.slots();
        let now = start.elapsed();
        report.tick(scan.standing(), &slots, send.load());
        for m in dog.check(&slots, now) {
            scan.note_stall(&m);
            if send.send(m).is_err() {
                return;
            }
        }
        for (slot_idx, count, dir) in dog.overdue_slots(&slots, now, give_up_after) {
            let slot = &slots[slot_idx];
            let operation = slot.operation();
            let mut gone = false;
            if !scan.abandon_slot(slot, count, dir, operation, &mut |m| gone |= send.send(m).is_err()) {
                continue;
            }
            if gone {
                return;
            }
            if replaced < threads {
                replaced += 1;
                warn!(
                    ?dir,
                    replaced, "gave up on a stuck folder; a new worker takes the stuck one's place"
                );
                if let Err(e) = spawn(scan, send, format!("tss-scan-r{replaced}"), 1_000 + replaced as u64) {
                    error!("can't start a worker in the stuck one's place: {e}");
                }
            } else {
                warn!(?dir, "gave up on a stuck folder; no more workers replace stuck ones");
            }
        }
        // Only exit after a check pass that began with `done == true` so any
        // stall that finished during the previous iteration gets its `Resumed`.
        if done {
            report.end(scan.standing(), &slots, send.load(), scan.peak_handles());
            return;
        }
        thread::sleep(TICK);
    }
}

#[cfg(test)]
mod tests {
    use super::threads_for;

    #[test]
    fn a_mac_scans_with_its_performance_cores_and_two_more_up_to_eight_elsewhere_every_core_up_to_sixteen() {
        // Act and assert: this Mac (4 + 6 cores), a bigger one, one that
        // doesn't say, a small one, and Linux.
        assert_eq!(threads_for(10, Some(4), true), 6);
        assert_eq!(threads_for(16, Some(12), true), 8);
        assert_eq!(threads_for(12, None, true), 8);
        assert_eq!(threads_for(2, Some(2), true), 2);
        assert_eq!(threads_for(32, None, false), 16);
        assert_eq!(threads_for(4, None, false), 4);
    }
}
