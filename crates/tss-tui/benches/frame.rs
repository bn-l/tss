//! What a frame costs at 250×70 cells on a tree of a million entries (plan,
//! sections 6.3 and 12.8): laying the map out, painting it, and the whole
//! frame. The budget is under 1 ms to lay out and under 3 ms to paint.
//!
//!   cargo bench -p tss-tui --bench frame

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use divan::Bencher;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_engine::{Engine, Keep};
use tss_scan::{DirId, Scan, ScanOptions};
use tss_sim::memfs::MemFs;
use tss_sim::{Shape, run_scan};
use tss_tui::model::View;
use tss_tui::strings::STRINGS;
use tss_tui::theme::{Look, Terminal, Theme};
use tss_tui::treemap::{MapSettings, PaintCtx, Treemap};
use tss_tui::{App, Options, Tab};

fn main() {
    divan::main();
}

const AREA: Rect = Rect::new(0, 0, 250, 70);
/// The map's part of the frame: all but the bars at the top and foot.
const MAP: Rect = Rect::new(0, 2, 250, 67);

/// A generated tree of about a million entries, scanned whole.
static ENGINE: LazyLock<Engine> = LazyLock::new(|| {
    let sim = Arc::new(tss_sim::generate(&Shape::new(1, 1_000_000)));
    let scan = Scan::new(MemFs::new(sim), PathBuf::from("/"), ScanOptions::default());
    let mut engine = Engine::new(b"home", Keep::Tree);
    run_scan(&scan, 4, 1, |m| engine.apply(m));
    engine.wait_sorted();
    engine
});

fn tree() -> &'static tss_tree::Tree {
    ENGINE.tree().expect("a tree")
}

/// Laying the map out afresh: the screen alternates between two heights,
/// so no layout is ever reused.
#[divan::bench(sample_count = 30)]
fn layout(bencher: Bencher) {
    let view = View::new(tree(), None, 0);
    let mut map = Treemap::new();
    let mut tall = false;
    bencher.bench_local(|| {
        tall = !tall;
        let cells = Rect {
            height: MAP.height - u16::from(tall),
            ..MAP
        };
        map.update(
            view,
            DirId::ROOT,
            cells,
            MapSettings::default(),
            &HashSet::new(),
            0.0,
            false,
        );
    });
}

/// The first layout of a folder, as on opening it.
#[divan::bench(sample_count = 30)]
fn first_layout(bencher: Bencher) {
    let view = View::new(tree(), None, 0);
    bencher.bench_local(|| {
        let mut map = Treemap::new();
        map.update(
            view,
            DirId::ROOT,
            MAP,
            MapSettings::default(),
            &HashSet::new(),
            0.0,
            false,
        );
        map
    });
}

/// The same in Type colouring, every closed folder's colour worked out too.
#[divan::bench(sample_count = 30)]
fn first_layout_type_colours(bencher: Bencher) {
    let view = View::new(tree(), None, 0);
    let settings = MapSettings {
        folder_colours: true,
        ..MapSettings::default()
    };
    bencher.bench_local(|| {
        let mut map = Treemap::new();
        map.update(view, DirId::ROOT, MAP, settings, &HashSet::new(), 0.0, false);
        map
    });
}

/// Painting a map already laid out, nothing moving.
#[divan::bench(sample_count = 30)]
fn paint(bencher: Bencher) {
    let tree = tree();
    let mut map = Treemap::new();
    map.update(
        View::new(tree, None, 0),
        DirId::ROOT,
        MAP,
        MapSettings::default(),
        &HashSet::new(),
        0.0,
        false,
    );
    let theme = Theme::new(Look::default(), Terminal::default());
    let marks = BTreeSet::new();
    let ctx = PaintCtx {
        theme: &theme,
        words: &STRINGS,
        selected: None,
        hover: None,
        now: 10.0,
        lit: None,
        marks: &marks,
    };
    let mut buf = Buffer::empty(AREA);
    bencher.bench_local(|| map.render(&mut buf, tree, &ctx));
}

/// A whole frame of the Tree tab after a key: bars, map and all, the
/// layout reused.
#[divan::bench(sample_count = 30)]
fn whole_frame(bencher: Bencher) {
    let mut app = App::new(
        scanned_copy(),
        Options {
            tab: Tab::Tree,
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

/// An engine of its own for the app, which owns one.
fn scanned_copy() -> Engine {
    let sim = Arc::new(tss_sim::generate(&Shape::new(1, 1_000_000)));
    let scan = Scan::new(MemFs::new(sim), PathBuf::from("/"), ScanOptions::default());
    let mut engine = Engine::new(b"home", Keep::Tree);
    run_scan(&scan, 4, 1, |m| engine.apply(m));
    engine.wait_sorted();
    engine
}
