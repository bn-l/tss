//! Running a scan's workers on one thread, in a seeded random order, the way
//! threads might interleave, so a test can try many orders and replay any
//! of them from its seed.

use tss_scan::{Backend, Message, Scan, Step, Worker};

use crate::Rng;

/// Steps after which a scan is taken to have hung.
const LIMIT: u64 = 100_000_000;

/// Runs `scan` to the end with `workers` workers on this thread, stepping
/// one picked at random from `seed` each time. Every message goes to
/// `send`, in the order the workers sent them.
///
/// # Panics
///
/// If the scan hasn't ended after a hundred million steps.
pub fn run_scan<B: Backend>(scan: &Scan<B>, workers: usize, seed: u64, mut send: impl FnMut(Message)) {
    let mut crew: Vec<Worker<B>> = (0..workers.max(1)).map(|i| scan.worker(seed ^ i as u64)).collect();
    let mut rng = Rng::new(seed);
    for _ in 0..LIMIT {
        if crew.is_empty() {
            return;
        }
        let i = rng.range(0, crew.len() as u64) as usize;
        if crew[i].step(scan, &mut send) == Step::Done {
            crew.swap_remove(i);
        }
    }
    panic!("seed {seed}: the scan was still running after {LIMIT} steps");
}
