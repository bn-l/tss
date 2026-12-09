//! Times the Smart tab's matching on a folder: the tree scanned first, then
//! every rule matched against it whole, as the tab's worker does, a few
//! times. The folder stands for the home folder, so a fixture shaped like
//! one meets the rules for places in it too.
//!
//!   cargo run --release -p tss-smart --example matching -- PATH [RUNS]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tss_ingest::{Engine, Keep, Kept};
use tss_scan::{Native, Scan, ScanOptions, names};
use tss_smart::{Os, Places, RULES, Rules};

#[allow(
    clippy::default_constructed_unit_structs,
    reason = "the native backend is a unit struct on macOS but keeps state on Linux"
)]
fn main() {
    let mut args = std::env::args_os().skip(1);
    let path = std::fs::canonicalize(PathBuf::from(args.next().expect("usage: matching PATH [RUNS]")))
        .expect("the folder is there");
    let runs: usize = args.next().map_or(3, |r| {
        r.to_str().and_then(|r| r.parse().ok()).expect("RUNS is a number")
    });
    let root = names::to_bytes(path.as_os_str()).into_owned();
    let scan = Arc::new(Scan::new(Native::default(), path.clone(), ScanOptions::default()));
    let (send, receive) = tss_scan::queue::bounded(16 * 1024);
    let batches = scan.batches();
    tss_scan::start(scan, tss_scan::default_threads(&path), Duration::from_secs(10), send).expect("threads start");
    let mut engine = Engine::new(&root, Keep::Tree);
    engine.give_batches_back(batches);
    engine.run(&receive, Duration::from_secs(1), |_| {});
    let entries = engine.progress().entries;
    let finished = engine.finish().expect("the scan finished");
    let Kept::Tree(tree) = &finished.kept else {
        unreachable!("kept the tree")
    };
    let places = Places::on(Os::here(), Some(path.to_string_lossy().into_owned()), Vec::new());
    let rules = Rules::new(RULES, Os::here(), &places);
    for run in 1..=runs {
        let began = Instant::now();
        let found = rules.find(tree, &path, &|| false).expect("not stopped");
        let matched = began.elapsed();
        let running = tss_os::processes::running();
        let listed = began.elapsed() - matched;
        let asking: Vec<&std::path::Path> = found
            .iter()
            .filter(|f| f.rule.guard.not_vcs_tracked)
            .map(|f| f.path.as_path())
            .collect();
        let asked = asking.len();
        let tracked = tss_smart::tracked_by_git(&asking, &|| false).expect("not stopped");
        for f in &found {
            tss_smart::Checks::of(f, &running, |p| tracked.contains(p));
        }
        let checked = began.elapsed() - matched - listed;
        println!(
            "run {run}: {} matches in {:.3} s, {entries} entries, {} rules; programs listed in {:.3} s; \
             git asked about {asked} in {:.3} s",
            found.len(),
            matched.as_secs_f64(),
            rules.len(),
            listed.as_secs_f64(),
            checked.as_secs_f64(),
        );
    }
}
