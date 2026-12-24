//! The threaded runtime: every worker on a thread of its own, plus a
//! watchdog thread. No thread is ever waited for (plan, section 4.6), so a
//! call stuck in a hung mount can't stop tss quitting. A call stuck for the
//! stall timeout is reported; at [`GIVE_UP`] times that, its folder is given
//! up on, and a new worker takes the stuck one's place, at most as many in
//! all as the scan has threads, so a hung mount can't multiply them. The
//! watchdog also logs the scan's progress ([`crate::report`]).

use std::io;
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
const GIVE_UP: u32 = 3;

/// How long an idle worker sleeps between looks for work, once yielding a
/// few times has found none.
const IDLE: Duration = Duration::from_micros(200);

/// The scan threads to use when the user doesn't say: as `threads_for`
/// says for this machine's cores.
///
/// A spinning disk gets as many. A scan's reads are small, of folders and
/// inode tables, and a disk with many waiting orders them into fewer
/// seeks; a scan again, of what the cache holds, waits on no disk at all.
/// Nor can a spinning disk be told reliably: a cloud machine's virtual
/// disk often claims to spin. One of GitHub's runners did, and one thread
/// scanned ten million entries in 174 s where twelve took 34 s (13 Dec).
pub fn default_threads() -> usize {
    let cores = thread::available_parallelism().map_or(1, |n| n.get());
    threads_for(cores, cfg!(target_os = "macos"))
}

/// The scan threads for a machine of `cores`, the fastest measured: more
/// than the cores, as a thread spends much of its time waiting on the
/// kernel or the disk, and another can run meanwhile. The interface's
/// thread goes first whatever runs ([`tss_os::priority`]), so the scan
/// takes all the processor it can use.
///
/// On GitHub's runners (13 Dec), macOS on 3 cores was fastest at 16
/// threads, of 2 to 16, on the large fixture warm and cold: 4.34 s and
/// 6.10 s, against 8.38 s and 10.21 s at 3. Linux on 4 was fastest at 8 to
/// 16 there, and on ten million entries 16 beat 8 by 3–6%, level with
/// diskus, which runs three a core. So 16 on macOS, and elsewhere three a
/// core, at least 4 and at most 48.
fn threads_for(cores: usize, macos: bool) -> usize {
    if macos { 16 } else { (3 * cores).clamp(4, 48) }
}

/// Starts `threads` workers on `scan`, or as many as the machine gives, and
/// a watchdog that reports calls lasting `stall_timeout` or longer. Every
/// message goes to `send`. The threads end once the scan is done, or once
/// `send`'s receiver is gone.
///
/// # Errors
///
/// If not one worker can start: nothing was read, and nothing sent.
pub fn start<B>(scan: Arc<Scan<B>>, threads: usize, stall_timeout: Duration, send: Sender) -> io::Result<()>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    let start = Instant::now();
    let threads = as_many(threads, |i| spawn(&scan, &send, format!("tss-scan-{i}"), i as u64 + 1))?;
    let dog = Watchdog::new(stall_timeout);
    let watched = thread::Builder::new()
        .name("tss-watchdog".into())
        .spawn(move || watch(&scan, dog, &send, start, threads, stall_timeout));
    if let Err(e) = watched {
        // Its workers are reading: it goes on without.
        warn!("can't start the scan's watchdog, so a stuck folder won't be noticed: {e}");
    }
    Ok(())
}

/// Starts `wanted` threads with `start`, at least one, or as many as can
/// be: how many. An error only if the first can't, as once one has started
/// the scan is under way.
fn as_many(wanted: usize, mut start: impl FnMut(usize) -> io::Result<()>) -> io::Result<usize> {
    start(0)?;
    for i in 1..wanted {
        if let Err(e) = start(i) {
            warn!(wanted, started = i, "can't start every scan thread: {e}");
            return Ok(i);
        }
    }
    Ok(wanted.max(1))
}

/// Starts a worker on `scan` on a thread called `name`.
fn spawn<B>(scan: &Arc<Scan<B>>, send: &Sender, name: String, seed: u64) -> io::Result<()>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    let worker = scan.worker(seed);
    let (reads, send) = (Arc::clone(scan), send.clone());
    let started = thread::Builder::new()
        .name(name)
        .spawn(move || work(&reads, worker, &send));
    if started.is_err() {
        scan.worker_never_ran();
    }
    started.map(drop)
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
    use super::{as_many, threads_for};

    #[test]
    fn a_mac_scans_with_sixteen_threads_elsewhere_three_a_core_from_four_to_forty_eight() {
        // Act and assert: Macs small and large; one core, GitHub's Linux
        // runner, and a big server.
        assert_eq!(threads_for(3, true), 16);
        assert_eq!(threads_for(24, true), 16);
        assert_eq!(threads_for(1, false), 4);
        assert_eq!(threads_for(4, false), 12);
        assert_eq!(threads_for(64, false), 48);
    }

    #[test]
    fn a_scan_goes_on_with_the_threads_it_got_and_fails_only_with_none() {
        // Arrange: a machine that gives so many threads and no more.
        let gives = |most: usize| {
            move |i: usize| {
                if i < most {
                    Ok(())
                } else {
                    Err(std::io::ErrorKind::WouldBlock.into())
                }
            }
        };

        // Act and assert: all, some, none; and one where none were asked for.
        assert_eq!(as_many(4, gives(9)).expect("started"), 4);
        assert_eq!(as_many(4, gives(3)).expect("started"), 3);
        assert_eq!(as_many(4, gives(1)).expect("started"), 1);
        assert!(as_many(4, gives(0)).is_err());
        assert_eq!(as_many(0, gives(9)).expect("started"), 1);
    }
}
