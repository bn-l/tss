//! Measures a scan's heap exactly: every byte allocated, at its peak and at
//! the end, counted by `tss-sys`'s counting allocator. Resident memory as
//! the OS reports it moves with things outside tss, such as memory pressure
//! from other programs; this doesn't (plan, section 12.8).
//!
//!   cargo run --release -p tss-engine --example heap -- PATH [THREADS]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tss_engine::{Engine, Keep, Kept};
use tss_scan::{Native, Scan, ScanOptions, names};
use tss_sys::alloc;

#[global_allocator]
static ALLOCATOR: alloc::Counting = alloc::Counting;

fn mib(bytes: usize) -> f64 {
    bytes as f64 / (1 << 20) as f64
}

#[allow(
    clippy::default_constructed_unit_structs,
    reason = "the native backend is a unit struct on macOS but keeps state on Linux"
)]
fn main() {
    let mut args = std::env::args_os().skip(1);
    let path = PathBuf::from(args.next().expect("usage: heap PATH [THREADS]"));
    let threads = args.next().map_or_else(
        || tss_scan::default_threads(&path),
        |t| t.to_str().and_then(|t| t.parse().ok()).expect("THREADS is a number"),
    );
    let root = names::to_bytes(path.as_os_str()).into_owned();
    let scan = Arc::new(Scan::new(Native::default(), path, ScanOptions::default()));
    let (send, receive) = tss_scan::queue::bounded(16 * 1024);
    let batches = scan.batches();
    tss_scan::start(scan, threads, Duration::from_secs(10), send).expect("threads start");
    let mut engine = Engine::new(&root, Keep::Tree);
    engine.give_batches_back(batches);
    engine.run(&receive, Duration::from_secs(1), |_| {});
    let entries = engine.progress().entries;
    let finished = engine.finish().expect("the scan finished");
    let Kept::Tree(tree) = &finished.kept else {
        unreachable!("kept the tree")
    };
    println!(
        "{entries} entries: heap peak {:.1} MiB, at the end {:.1} MiB, tree {:.1} MiB",
        mib(alloc::peak()),
        mib(alloc::now()),
        mib(tree.memory())
    );
    for (part, bytes) in tree.memory_parts() {
        println!(
            "  {part}: {:.1} MiB, {:.1} bytes an entry",
            mib(bytes),
            bytes as f64 / entries as f64
        );
    }
}
