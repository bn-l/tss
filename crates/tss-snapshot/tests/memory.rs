//! What saving and loading a snapshot hold beyond the tree, counted exactly
//! by a counting allocator: so this file holds this one test, alone in its
//! binary, where nothing else allocates meanwhile.

use std::path::PathBuf;
use std::sync::Arc;

use tss_fakefs::memfs::MemFs;
use tss_fakefs::{Shape, run_scan};
use tss_os::alloc;
use tss_scan::{Message, Scan, ScanOptions};
use tss_snapshot::{FRAME, Header, load, save};
use tss_tree::Tree;

#[global_allocator]
static ALLOCATOR: alloc::Counting = alloc::Counting;

/// A generated tree of about `entries` entries, scanned.
fn scanned(seed: u64, entries: u64) -> Tree {
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(seed, entries)));
    let scan = Scan::new(MemFs::new(sim), PathBuf::from("/"), ScanOptions::default());
    let mut tree = None;
    run_scan(&scan, 2, seed, |m| match m {
        Message::Root { entry, .. } => tree = Some(Tree::new(b"/home/someone", &entry)),
        Message::Chunk { dir, batch, subdirs } => tree.as_mut().expect("the root").apply_chunk(dir, &batch, &subdirs),
        Message::Close { dir, status } => tree.as_mut().expect("the root").close_dir(dir, status),
        Message::Stalled { .. } | Message::Resumed { .. } | Message::Total { .. } => {}
    });
    let mut tree = tree.expect("the root opened");
    tree.finish();
    tree
}

fn mib(bytes: usize) -> f64 {
    bytes as f64 / f64::from(1 << 20)
}

#[test]
fn saving_and_loading_a_snapshot_hold_its_sections_and_little_more() {
    // Arrange: a tree whose sections run to several frames.
    let tree = scanned(5, 900_000);
    let s = tree.to_sections().expect("finished");
    let sections = s.dirs.len() + s.dir_names.len() + s.files.len() + s.file_names.len() + s.rest.len();
    drop(s);
    assert!(sections > 4 * FRAME, "{:.1} MiB of sections", mib(sections));
    let dir = tempfile::tempdir().expect("a temporary folder");
    let file = dir.path().join("home.tss");
    let header = Header {
        tss: "0.1.0".into(),
        root: b"/home/someone".to_vec(),
        options: 0,
        started: 0,
        ended: 0,
        cursor: None,
        volume_id: None,
        allocated: None,
    };

    // Act: the most each holds at once beyond what was held before it.
    let before = alloc::now();
    alloc::reset_peak();
    save(&file, &header, &tree).expect("written");
    let saving = alloc::peak() - before;
    drop(tree);
    let before = alloc::now();
    alloc::reset_peak();
    let (_, back) = load(&file).expect("read back");
    let loading = alloc::peak() - before;
    let built = back.memory();

    // Assert: saving holds the sections and a frame being compressed;
    // loading, the sections and the tree built from them, or the file and
    // the sections, and a frame being decompressed.
    let file_len = std::fs::metadata(&file).expect("the snapshot").len() as usize;
    println!(
        "sections {:.1} MiB, file {:.1} MiB, tree {:.1} MiB: saving held {:.1} MiB, loading {:.1} MiB",
        mib(sections),
        mib(file_len),
        mib(built),
        mib(saving),
        mib(loading)
    );
    assert!(saving <= sections + 2 * FRAME, "saving held {:.1} MiB", mib(saving));
    assert!(
        loading <= sections + built.max(file_len) + 2 * FRAME,
        "loading held {:.1} MiB",
        mib(loading)
    );
}
