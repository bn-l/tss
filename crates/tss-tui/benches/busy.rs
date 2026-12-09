//! The busy-tree benchmark (PLAN_responsive-interface.md, section 0.2): how
//! quickly the interface answers on a large tree that never stops changing,
//! after its scan, as `tss /` does. The real loop, engine, rescans and
//! Duplicates readers run on a generated tree in memory; nothing is read
//! from or written to disk, and frames are drawn into a buffer.
//!
//! Five folders change a second (`TSS_BUSY_FOLDERS`), each with a file in it grown, through the
//! watch's manual feed, and a key is pressed every 50 ms on the ncdu, Smart
//! and Duplicates tabs. The Smart tab's rules are on, the generated tree its
//! home folder, so its worker matches the whole tree again as it changes. It runs twice: once with the Duplicates search finished
//! before it starts, and once with the search reading all through it.
//!
//!   just bench-busy
//!
//! `TSS_BUSY_ENTRIES` (10,000,000), `TSS_BUSY_SECONDS` (30) and
//! `TSS_BUSY_FOLDERS` (5) change the tree's size, how long each run lasts
//! and how many folders change a second: `/` on a Mac in use sees 20 to 40.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use tss_fakefs::memfs::{Growth, MemFs};
use tss_fakefs::{EntryId, Kind, Rng, Shape, Tree as Sim};
use tss_ingest::{Engine, Keep};
use tss_scan::{Scan, ScanOptions, names, queue};
use tss_smart::{Os, Places, RULES, Rules};
use tss_tui::jobs::{self, Summary};
use tss_tui::rescan::{ScanRescanner, ScanSetup};
use tss_tui::run::{Headless, run_on};
use tss_tui::{App, Options, Tab};
use tss_watch::{Changes, Reach, Watch};

/// The scanned folder's name.
const ROOT: &str = "home";
const AREA: Rect = Rect::new(0, 0, 250, 70);
const THREADS: usize = 8;
const KEY_EVERY: Duration = Duration::from_millis(50);
/// The default memory limit, as on `tss /`.
const LIMIT: u64 = 1 << 30;

/// The keys pressed in turn: down the list, into a folder and out, and over
/// to the Smart and Duplicates tabs and back.
const KEYS: &[KeyCode] = &[
    KeyCode::Down,
    KeyCode::Down,
    KeyCode::Right,
    KeyCode::Down,
    KeyCode::Left,
    KeyCode::Char('2'),
    KeyCode::Down,
    KeyCode::Up,
    KeyCode::Char('3'),
    KeyCode::Down,
    KeyCode::Down,
    KeyCode::Up,
    KeyCode::Char('1'),
];

fn main() {
    let entries = setting("TSS_BUSY_ENTRIES", 10_000_000);
    let seconds = setting("TSS_BUSY_SECONDS", 30);
    let made = Instant::now();
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(1, entries)));
    println!(
        "{} entries generated in {:.1} s; {seconds} s a run, at {}×{}",
        sim.len(),
        made.elapsed().as_secs_f64(),
        AREA.width,
        AREA.height
    );
    for searched in [true, false] {
        let what = if searched {
            "the Duplicates search finished before"
        } else {
            "the Duplicates search reading throughout"
        };
        println!("\n## {what}\n");
        let (wall, frames, all, cpu) = one_run(&sim, searched, Duration::from_secs(seconds));
        report(wall, frames, &all);
        if let Some((cpu, system)) = cpu {
            println!(
                "\nthe process's CPU: {:.1} s in {:.1} s, {:.1} s of it in the kernel",
                cpu.as_secs_f64(),
                wall.as_secs_f64(),
                system.as_secs_f64()
            );
        }
    }
}

/// One run: a scan of `sim` to its end, the search finished first if
/// `searched`, then the interface for `length` under the load. Returns how
/// long the interface ran, its frames, its jobs, and the CPU time the
/// process took meanwhile, and of it the kernel's.
fn one_run(
    sim: &Arc<Sim>,
    searched: bool,
    length: Duration,
) -> (Duration, u64, Vec<Summary>, Option<(Duration, Duration)>) {
    let growth = Arc::new(Growth::default());
    let fs = MemFs::new(Arc::clone(sim)).growing(Arc::clone(&growth));
    let started = Instant::now();
    let (engine, rescanner, receive) = scanned(sim, fs);
    println!("scanned in {:.1} s", started.elapsed().as_secs_f64());
    let (watch, feed) = Watch::manual(Path::new(ROOT), Reach::Whole);
    let source = Arc::new(tss_duplicates::fakefs::FakeSource::new(
        Arc::clone(sim),
        ROOT.as_bytes(),
    ));
    let places = Places::on(Os::here(), Some(ROOT.to_owned()), Vec::new());
    let rules = Arc::new(Rules::new(RULES, Os::here(), &places));
    let matching = Instant::now();
    let found = rules
        .find(engine.tree().expect("a tree"), Path::new(ROOT), &|| false)
        .expect("not stopped");
    println!(
        "the cleanup rules matched {} in {:.2} s",
        found.len(),
        matching.elapsed().as_secs_f64()
    );
    let options = Options {
        smart: Some(rules),
        ..Options::default()
    };
    let mut app = App::new(engine, options)
        .with_rescanner(Box::new(rescanner))
        .with_watch(watch)
        .with_finder(Box::new(move || {
            tss_duplicates::Finder::start(
                Arc::clone(&source),
                tss_duplicates::order::readers(),
                tss_duplicates::Reading {
                    // As the interface's tab reads (PLAN_responsive-interface.md, 6.2).
                    priority: tss_os::priority::Priority::Utility,
                    ..tss_duplicates::Reading::default()
                },
            )
        }));
    if searched {
        let searching = Instant::now();
        app.switch_tab(2);
        while app.dupes.as_ref().is_none_or(tss_tui::duplicates::Dupes::busy) {
            tss_tui::duplicates::poll(&mut app);
            std::thread::sleep(Duration::from_millis(20));
        }
        app.switch_tab(0);
        println!("searched for duplicates in {:.1} s", searching.elapsed().as_secs_f64());
    }
    assert_eq!(app.tab, Tab::Ncdu);

    let (send, events) = crossbeam_channel::unbounded();
    let done = Arc::new(AtomicBool::new(false));
    // Each key wakes the loop, as the thread reading the keyboard does.
    let waker = receive.waker();
    let typist = {
        let done = Arc::clone(&done);
        std::thread::spawn(move || {
            let begun = Instant::now();
            for code in KEYS.iter().cycle() {
                if begun.elapsed() >= length {
                    break;
                }
                let key = Event::Key(KeyEvent::new(*code, KeyModifiers::NONE));
                if send.send((Instant::now(), key)).is_err() {
                    return;
                }
                waker.wake();
                std::thread::sleep(KEY_EVERY);
            }
            done.store(true, Ordering::Release);
            let quit = Event::Key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
            let _ = send.send((Instant::now(), quit));
            waker.wake();
        })
    };
    let changer = {
        let (sim, done) = (Arc::clone(sim), Arc::clone(&done));
        std::thread::spawn(move || {
            let files = files_by_folder(&sim);
            let mut rng = Rng::new(7);
            while !done.load(Ordering::Acquire) {
                let mut changes = Changes::default();
                for _ in 0..setting("TSS_BUSY_FOLDERS", 5) {
                    let (dir, file) = files[rng.range(0, files.len() as u64) as usize];
                    growth.grow(file, 64 << 10);
                    let path = names::join([ROOT.as_bytes(), &sim.path(dir)]);
                    changes.dirs.insert(PathBuf::from(names::to_os(&path)));
                }
                feed.send(changes);
                std::thread::sleep(Duration::from_secs(1));
            }
        })
    };

    let _ = jobs::take();
    let mut surface = Headless::new(AREA);
    let running = Instant::now();
    let before = tss_os::usage::now();
    run_on(app, receive, &events, &mut surface).expect("the interface ran");
    let wall = running.elapsed();
    let cpu = tss_os::usage::now()
        .zip(before)
        .map(|(u, w)| (u.cpu.saturating_sub(w.cpu), u.system.saturating_sub(w.system)));
    typist.join().expect("the keys");
    changer.join().expect("the changes");
    (wall, surface.drawn.len() as u64, jobs::take(), cpu)
}

/// A scan of `sim` through `fs`, applied to its end, with what scans its
/// folders again and the queue it sends into.
fn scanned(sim: &Arc<Sim>, fs: MemFs) -> (Engine, ScanRescanner<MemFs>, queue::Receiver) {
    let options = ScanOptions::default();
    let scan = Arc::new(Scan::new(fs.clone(), PathBuf::from(ROOT), options.clone()));
    let (send, receive) = queue::bounded(16_384);
    let rescans = Arc::clone(sim);
    let setup = ScanSetup {
        options,
        threads: THREADS,
        stall: Duration::from_secs(10),
        backends: Arc::new(move |path: &Path| {
            let bytes = names::to_bytes(path.as_os_str());
            let inside = bytes.strip_prefix(ROOT.as_bytes()).unwrap_or(&bytes);
            let entry = rescans
                .find(inside)
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
            Ok(fs.clone().rooted_at(entry))
        }),
        path: PathBuf::from(ROOT),
        root: ROOT.as_bytes().to_vec(),
        limit: Some(LIMIT),
    };
    let rescanner = ScanRescanner::after(&scan, send.clone(), setup);
    tss_scan::start(Arc::clone(&scan), THREADS, Duration::from_secs(10), send).expect("the scan starts");
    let mut engine = Engine::new(ROOT.as_bytes(), Keep::Tree).with_limit(Some(LIMIT));
    engine.give_batches_back(scan.batches());
    engine.run(&receive, Duration::from_secs(1), |_| {});
    engine.wait_sorted();
    (engine, rescanner, receive)
}

/// Each readable folder holding a file, with one of its files.
fn files_by_folder(sim: &Sim) -> Vec<(EntryId, EntryId)> {
    sim.ids()
        .filter(|&id| matches!(sim.entry(id).kind, Kind::Dir(ref d) if !d.unreadable))
        .filter(|&id| !sim.is_hidden_by_unreadable(id))
        .filter_map(|dir| {
            let file = sim
                .children(dir)
                .iter()
                .copied()
                .find(|&c| matches!(sim.entry(c).kind, Kind::File(_)))?;
            Some((dir, file))
        })
        .collect()
}

/// Prints the run's figures: key to frame, frames a second, how busy the
/// interface thread was, and each job, the longest in all first.
fn report(wall: Duration, frames: u64, all: &[Summary]) {
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let secs = wall.as_secs_f64();
    let waiting = all
        .iter()
        .find(|s| s.name == jobs::WAITING)
        .map_or(Duration::ZERO, |s| s.total);
    if let Some(k) = all.iter().find(|s| s.name == "key to frame") {
        println!(
            "key to frame: p50 {:.1} ms, p99 {:.1} ms, max {:.1} ms ({} keys)",
            ms(k.p50),
            ms(k.p99),
            ms(k.max),
            k.count
        );
    }
    println!("frames: {:.1} a second", frames as f64 / secs);
    println!(
        "interface thread busy: {:.0}% of {secs:.1} s",
        100.0 * (1.0 - waiting.as_secs_f64() / secs).max(0.0)
    );
    println!("\n| job | count | p50 ms | p99 ms | max ms | total ms |\n|---|---|---|---|---|---|");
    for s in all.iter().filter(|s| s.name != jobs::WAITING) {
        println!(
            "| {} | {} | {:.2} | {:.2} | {:.1} | {:.0} |",
            s.name,
            s.count,
            ms(s.p50),
            ms(s.p99),
            ms(s.max),
            ms(s.total)
        );
    }
}

/// A number from the environment variable `name`, or `default`.
fn setting(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}
