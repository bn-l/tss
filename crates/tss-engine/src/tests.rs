use std::path::PathBuf;
use std::sync::Arc;

use tss_scan::{Backend, Scan, ScanOptions};
use tss_sim::memfs::{EACCES, Fault, Faults, MemFs};
use tss_sim::{Kind, Shape, run_scan};

use super::*;

/// Scans `fs` on one thread into an engine keeping `keep`.
fn scan(fs: impl Backend, keep: Keep, seed: u64) -> Engine {
    let scan = Scan::new(fs, PathBuf::from("/"), ScanOptions::default());
    let mut engine = Engine::new(b"top", keep);
    run_scan(&scan, 1 + (seed % 4) as usize, seed, |m| engine.apply(m));
    engine
}

#[test]
fn keeping_only_totals_gives_the_trees_totals_and_errors_whatever_the_order() {
    for seed in 0..12 {
        // Arrange
        let sim = Arc::new(tss_sim::generate(&Shape::new(seed, 4_000)));

        // Act
        let tree = scan(MemFs::new(Arc::clone(&sim)), Keep::Tree, seed).finish();
        let totals = scan(MemFs::new(Arc::clone(&sim)), Keep::Totals, seed + 100).finish();

        // Assert
        let (tree, totals) = (tree.expect("a tree"), totals.expect("totals"));
        let (Kept::Tree(t), Kept::Totals(s)) = (&tree.kept, &totals.kept) else {
            panic!("seed {seed}: kept the wrong thing");
        };
        assert_eq!(t.totals(DirId::ROOT), *s, "seed {seed}");
        let paths = |f: &Finished| {
            let mut p: Vec<Vec<u8>> = f.unreadable.iter().map(|u| u.path.clone()).collect();
            p.sort();
            p
        };
        assert_eq!(paths(&tree), paths(&totals), "seed {seed}");
        assert!(!tree.unreadable.is_empty(), "the generator plants unreadable folders");
    }
}

#[test]
fn an_unreadable_folder_is_reported_by_its_full_path() {
    // Arrange
    let sim = Arc::new(tss_sim::generate(&Shape::new(7, 3_000)));
    let locked = sim
        .ids()
        .filter(|&id| matches!(&sim.entry(id).kind, Kind::Dir(d) if !d.unreadable && !d.children.is_empty()))
        .filter(|&id| !sim.is_hidden_by_unreadable(id) && sim.entry(id).parent.is_some())
        .last()
        .expect("a folder to lock");
    let mut faults = Faults::default();
    faults.set(locked, Fault::DenyOpen);

    // Act
    let finished = scan(MemFs::with_faults(Arc::clone(&sim), faults), Keep::Totals, 7)
        .finish()
        .expect("the root opened");

    // Assert
    let sim_path = sim.path(locked);
    let want = Unreadable {
        path: names::join(std::iter::once(b"top".as_slice()).chain(sim_path.split(|&b| b == b'/'))),
        error: EACCES,
        operation: Operation::Open,
    };
    assert!(
        finished.unreadable.contains(&want),
        "{want:?} in {:?}",
        finished.unreadable
    );
}

#[test]
fn keeping_only_totals_holds_no_folder_once_the_scan_is_over() {
    // Arrange
    let sim = Arc::new(tss_sim::generate(&Shape::new(8, 6_000)));

    // Act
    let engine = scan(MemFs::new(sim), Keep::Totals, 8);

    // Assert
    let Built::Totals { frontier, .. } = &engine.built else {
        panic!("kept totals");
    };
    assert!(engine.is_finished());
    assert_eq!(frontier.len(), 0);
}

#[test]
fn a_root_that_doesnt_exist_is_an_error_naming_it() {
    // Arrange
    let temp = tempfile::tempdir().expect("a temporary folder");
    let missing = temp.path().join("not-here");
    let scan = Scan::new(tss_scan::portable::Portable, missing.clone(), ScanOptions::default());
    let name = names::to_bytes(missing.as_os_str()).into_owned();
    let mut engine = Engine::new(&name, Keep::Tree);

    // Act
    run_scan(&scan, 2, 0, |m| engine.apply(m));

    // Assert
    match engine.finish() {
        Err(ScanError::Root { path, operation, .. }) => {
            assert_eq!(path, name);
            assert_eq!(operation, Operation::Open);
        }
        other => panic!("{other:?}"),
    }
}
