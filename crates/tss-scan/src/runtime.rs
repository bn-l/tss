//! The threaded runtime: every worker on a thread of its own, plus a
//! watchdog thread. No thread is ever waited for (plan, section 4.6), so a
//! call stuck in a hung mount can't stop tss quitting.

use std::io;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;

use crate::{Backend, Message, Scan, Step, Watchdog, Worker};

/// How often the watchdog looks at the workers.
const TICK: Duration = Duration::from_millis(250);

/// How long an idle worker sleeps between looks for work, once yielding a
/// few times has found none.
const IDLE: Duration = Duration::from_micros(200);

/// The scan threads to use when the user doesn't say (plan, section 4.5):
/// every core up to 8 on macOS, where more made scans slower, and up to 16
/// elsewhere, as ncdu does.
pub fn default_threads() -> usize {
    let cores = thread::available_parallelism().map_or(1, |n| n.get());
    cores.min(if cfg!(target_os = "macos") { 8 } else { 16 })
}

/// Starts `threads` workers on `scan`, and a watchdog that reports calls
/// lasting `stall_timeout` or longer. Every message goes to `send`. The
/// threads end once the scan is done, or once `send`'s receiver is gone.
pub fn start<B>(scan: Arc<Scan<B>>, threads: usize, stall_timeout: Duration, send: Sender<Message>) -> io::Result<()>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    let start = Instant::now();
    for i in 0..threads.max(1) {
        let worker = scan.worker(i as u64 + 1);
        let (scan, send) = (Arc::clone(&scan), send.clone());
        thread::Builder::new()
            .name(format!("tss-scan-{i}"))
            .spawn(move || work(&scan, worker, &send))?;
    }
    let dog = Watchdog::new(stall_timeout);
    thread::Builder::new()
        .name("tss-watchdog".into())
        .spawn(move || watch(&scan, dog, &send, start))?;
    Ok(())
}

fn work<B: Backend>(scan: &Scan<B>, mut worker: Worker<B>, send: &Sender<Message>) {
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
/// every stall it reported is reported as over.
fn watch<B: Backend>(scan: &Scan<B>, mut dog: Watchdog, send: &Sender<Message>, start: Instant) {
    loop {
        // Read before checking: once the scan is done, every call has
        // returned, and this check sees it.
        let done = scan.is_done();
        for m in dog.check(&scan.slots(), start.elapsed()) {
            if send.send(m).is_err() {
                return;
            }
        }
        if done {
            return;
        }
        thread::sleep(TICK);
    }
}
