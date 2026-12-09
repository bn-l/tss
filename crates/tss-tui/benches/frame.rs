//! What a whole frame of the ncdu tab costs at 250×70 cells on a tree of a
//! million entries, after a key, the list's rows already worked out.
//!
//!   cargo bench -p tss-tui --bench frame

use std::path::PathBuf;
use std::sync::Arc;

use divan::Bencher;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_fakefs::memfs::MemFs;
use tss_fakefs::{Shape, run_scan};
use tss_ingest::{Engine, Keep};
use tss_scan::{Scan, ScanOptions};
use tss_tui::{App, Options, Tab};

fn main() {
    divan::main();
}

const AREA: Rect = Rect::new(0, 0, 250, 70);

/// A whole frame of the ncdu tab after a key: bars, list and all.
#[divan::bench(sample_count = 30)]
fn whole_frame(bencher: Bencher) {
    let mut app = App::new(
        scanned(),
        Options {
            tab: Tab::Ncdu,
            ..Options::default()
        },
    );
    let mut buf = Buffer::empty(AREA);
    tss_tui::frame::render(&mut app, &mut buf, AREA);
    bencher.bench_local(|| {
        app.dirty = true;
        tss_tui::frame::render(&mut app, &mut buf, AREA);
    });
}

/// A generated tree of about a million entries, scanned whole.
fn scanned() -> Engine {
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(1, 1_000_000)));
    let scan = Scan::new(MemFs::new(sim), PathBuf::from("/"), ScanOptions::default());
    let mut engine = Engine::new(b"home", Keep::Tree);
    run_scan(&scan, 4, 1, |m| engine.apply(m));
    engine.wait_sorted();
    engine
}
