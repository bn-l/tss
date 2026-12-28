use std::path::PathBuf;
use std::sync::Arc;

use tss_fakefs::memfs::{EACCES, Fault, Faults, MemFs};
use tss_fakefs::{Kind, Shape, run_scan};
use tss_scan::{Backend, Scan, ScanOptions};

use super::*;

/// Scans `fs` on one thread into an engine keeping `keep`.
fn scan(fs: impl Backend, keep: Keep, seed: u64) -> Engine {
    let scan = Scan::new(fs, PathBuf::from("/"), ScanOptions::default());
    let mut engine = Engine::new(b"top", keep);
    run_scan(&scan, 1 + (seed % 4) as usize, seed, |m| engine.apply(m));
    engine
}

#[test]
fn once_the_scan_is_over_no_spare_batch_waits_in_the_pool() {
    // Arrange: a tree of many folders, so the workers fill many batches
    // and the engine hands each back.
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(7, 4_000)));
    let scan = Scan::new(MemFs::new(sim), PathBuf::from("/"), ScanOptions::default());
    let mut engine = Engine::new(b"top", Keep::Tree);
    engine.give_batches_back(scan.batches());
    let mut waited = 0;

    // Act
    run_scan(&scan, 4, 7, |m| {
        engine.apply(m);
        waited = waited.max(scan.batches().waiting());
    });

    // Assert: batches were kept for reuse while it ran, and none after.
    assert!(engine.is_finished());
    assert!(waited > 0, "the pool was never used");
    assert_eq!(scan.batches().waiting(), 0);
}

#[test]
fn a_tree_with_a_folder_sorted_aside_reads_back_from_its_snapshot_the_same() {
    // Arrange: a folder big enough to be sorted on a thread of its own,
    // which leaves a hole of nameless records before its files.
    let mut shape = Shape::new(9, 3_000);
    shape.wide = Some(SORT_ASIDE as u64 + 1_000);
    let sim = Arc::new(tss_fakefs::generate(&shape));
    let scan = Scan::new(MemFs::new(sim), PathBuf::from("/"), ScanOptions::default());
    let mut engine = Engine::new(b"top", Keep::Tree);
    run_scan(&scan, 2, 9, |m| engine.apply(m));
    engine.wait_sorted();
    let tree = engine.tree().expect("a tree");

    // Act
    let back = Tree::from_sections(&tree.to_sections().expect("finished")).unwrap_or_else(|e| panic!("{e}"));

    // Assert
    let mut again = Engine::loaded(b"top", back);
    again.wait_sorted();
    assert_eq!(by_path(&again), by_path(&engine));
}

#[test]
fn keeping_only_totals_gives_the_trees_totals_and_errors_whatever_the_order() {
    for seed in 0..12 {
        // Arrange
        let sim = Arc::new(tss_fakefs::generate(&Shape::new(seed, 4_000)));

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
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(7, 3_000)));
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
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(8, 6_000)));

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

#[test]
fn a_big_folder_is_sorted_aside_and_reads_meanwhile_as_one_being_listed() {
    // Arrange: a folder of more files than are sorted where they close.
    let shape = Shape {
        wide: Some(SORT_ASIDE as u64 + 5_000),
        ..Shape::new(2, 3_000)
    };
    let sim = Arc::new(tss_fakefs::generate(&shape));
    let inline = {
        let scan = Scan::new(MemFs::new(Arc::clone(&sim)), PathBuf::from("/"), ScanOptions::default());
        let mut tree: Option<Tree> = None;
        run_scan(&scan, 2, 2, |m| match m {
            Message::Root { entry, .. } => tree = Some(Tree::new(b"top", &entry)),
            Message::Chunk { dir, batch, subdirs } => tree.as_mut().expect("a root").apply_chunk(dir, &batch, &subdirs),
            Message::Close { dir, status } => tree.as_mut().expect("a root").close_dir(dir, status),
            _ => {}
        });
        let mut tree = tree.expect("a root");
        tree.finish();
        tree
    };

    // Act
    let mut engine = scan(MemFs::new(Arc::clone(&sim)), Keep::Tree, 2);
    let before = engine.is_finished();
    let tree = engine.tree().expect("a tree");
    let wide = std::iter::successors(Some(vec![DirId::ROOT]), |level| {
        let next: Vec<DirId> = level.iter().flat_map(|&d| tree.children(d)).collect();
        (!next.is_empty()).then_some(next)
    })
    .flatten()
    .max_by_key(|&d| tree.file_count(d))
    .expect("the wide folder");
    let while_sorting = (
        tree.flags(wide).contains(tss_tree::DirFlags::LISTED),
        tree.files(wide).len(),
    );
    engine.wait_sorted();

    // Assert
    assert!(!before, "the scan isn't over until the folder is in");
    assert_eq!(while_sorting, (false, SORT_ASIDE + 5_000));
    assert!(engine.is_finished());
    let tree = engine.tree().expect("a tree");
    assert!(tree.flags(wide).contains(tss_tree::DirFlags::LISTED));
    let sizes: Vec<u64> = tree.files(wide).iter().map(|f| f.allocated).collect();
    assert!(sizes.windows(2).all(|w| w[0] >= w[1]), "largest first");
    assert_eq!(tree.totals(DirId::ROOT), inline.totals(DirId::ROOT));
    let names = |t: &Tree, d: DirId| t.files(d).iter().map(|f| f.name.to_vec()).collect::<Vec<_>>();
    let inline_wide = std::iter::successors(Some(vec![DirId::ROOT]), |level| {
        let next: Vec<DirId> = level.iter().flat_map(|&d| inline.children(d)).collect();
        (!next.is_empty()).then_some(next)
    })
    .flatten()
    .max_by_key(|&d| inline.file_count(d))
    .expect("the wide folder");
    assert_eq!(names(tree, wide), names(&inline, inline_wide));
}

#[test]
fn a_folder_whose_call_never_returns_is_given_up_on_and_a_new_worker_finishes_the_rest() {
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(5, 3_000)));
    // A folder of a dozen entries or more, some of them folders, that
    // nothing unreadable hides.
    let stuck = sim
        .ids()
        .filter(|&id| sim.entry(id).parent.is_some() && !sim.is_hidden_by_unreadable(id))
        .find(|&id| match &sim.entry(id).kind {
            Kind::Dir(d) => !d.unreadable && d.children.len() >= 12,
            _ => false,
        })
        .expect("a folder to hang");
    // One thread at first: only a new worker can finish the scan.
    for (fault, threads) in [(Fault::HangOnOpen, 1), (Fault::HangAfter(5), 1), (Fault::HangOnOpen, 3)] {
        // Arrange
        let mut faults = Faults::default();
        faults.set(stuck, fault);
        let fs = MemFs::with_faults(Arc::clone(&sim), faults);
        let scan = Arc::new(Scan::new(fs, PathBuf::from("/"), ScanOptions::default()));
        let (send, receive) = tss_scan::queue::bounded(1_024);

        // Act: the engine on a thread of its own, so a hang fails the test
        // rather than stopping it.
        tss_scan::start(Arc::clone(&scan), threads, Duration::from_millis(300), send).expect("threads");
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut engine = Engine::new(b"top", Keep::Tree);
            engine.run(&receive, Duration::from_secs(1), |_| {});
            let _ = done.send(engine);
        });
        let engine = finished
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|_| panic!("{fault:?}, {threads} threads: the scan never ended"));

        // Assert: the stuck folder is timed out, and everything else read.
        assert!(engine.is_finished());
        let path = names::join(std::iter::once(b"top".as_slice()).chain(sim.path(stuck).split(|&b| b == b'/')));
        let timed_out: Vec<&Unreadable> = engine
            .unreadable()
            .iter()
            .filter(|u| u.error == tss_os::errno::TIMED_OUT)
            .collect();
        assert_eq!(timed_out.len(), 1, "{fault:?}: {:?}", engine.unreadable());
        assert_eq!(timed_out[0].path, path);
        let tree = engine.tree().expect("a tree");
        let mut stack = vec![DirId::ROOT];
        while let Some(d) = stack.pop() {
            stack.extend(tree.children(d));
            assert!(
                !tree.flags(d).contains(tss_tree::DirFlags::SCANNING),
                "{fault:?}: {} still scanning",
                names::escape(&tree.path(d))
            );
        }
        assert!(engine.stalls().is_empty(), "a folder given up on isn't waited on");
    }
}

/// A folder's path, totals, and files' names and sizes.
type Folder = (Vec<u8>, tss_tree::Totals, Vec<(Vec<u8>, u64, u64)>);

/// Every folder's totals and files, by path: what a view of the tree reads.
fn by_path(engine: &Engine) -> Vec<Folder> {
    let tree = engine.tree().expect("a tree");
    let mut out = Vec::new();
    let mut stack = vec![DirId::ROOT];
    while let Some(d) = stack.pop() {
        stack.extend(tree.children(d));
        let mut files: Vec<_> = tree
            .files(d)
            .iter()
            .map(|f| (f.name.to_vec(), f.allocated, f.apparent))
            .collect();
        files.sort();
        let mut t = tree.totals(d);
        // A folder's own time moves as entries come and go; that's for a
        // scan to see, not a listing.
        t.newest = 0;
        out.push((tree.path(d), t, files));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// A scan of the real folder `root`.
fn real(root: &std::path::Path) -> Engine {
    real_with(root, ScanOptions::default())
}

/// The system's own calls, as tss scans by. On Windows it is a struct of no
/// fields, which clippy won't have made by its name's `default`.
fn native() -> tss_scan::Native {
    Default::default()
}

/// A scan of the real folder `root` as tss scans one, by the system's own
/// calls.
fn native_with(root: &std::path::Path, options: ScanOptions) -> Engine {
    let scan = Scan::new(native(), root.to_owned(), options);
    let mut engine = Engine::new(&tss_scan::names::to_bytes(root.as_os_str()), Keep::Tree);
    run_scan(&scan, 2, 1, |m| engine.apply(m));
    engine.wait_sorted();
    engine
}

fn real_with(root: &std::path::Path, options: ScanOptions) -> Engine {
    let scan = Scan::new(tss_scan::portable::Portable, root.to_owned(), options);
    let mut engine = Engine::new(&tss_scan::names::to_bytes(root.as_os_str()), Keep::Tree);
    run_scan(&scan, 2, 1, |m| engine.apply(m));
    engine.wait_sorted();
    engine
}

#[cfg(unix)]
#[test]
fn a_folder_deeper_than_a_whole_path_may_be_long_is_listed_and_scanned_again_as_a_fresh_scan_has_it() {
    // Arrange: folders of 200-byte names, 24 deep, a file in the deepest:
    // its path is longer than either system lets one path be.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().canonicalize().expect("its path").join("tree");
    // Made a folder at a time, each inside the one above, as a whole path
    // that long can't be given.
    std::fs::create_dir(&root).expect("the top");
    let mut at = cap_std::fs::Dir::open_ambient_dir(&root, cap_std::ambient_authority()).expect("the top");
    let name = "n".repeat(200);
    for _ in 0..24 {
        at.create_dir(&name).expect("a folder");
        at = at.open_dir(&name).expect("into it");
    }
    at.write("a.bin", vec![1u8; 30_000]).expect("a file");
    let mut engine = native_with(&root, ScanOptions::default());
    let deep = {
        let tree = engine.tree().expect("a tree");
        tree.top_down(DirId::ROOT)
            .into_iter()
            .max_by_key(|&d| tree.path(d).len())
            .expect("the deepest")
    };
    let ids = Arc::new(tss_scan::DirIds::starting_at(DirId(
        engine.tree().expect("a tree").dir_capacity() as u32,
    )));

    // Act: listed again, then scanned again.
    let path = PathBuf::from(tss_scan::names::to_os(&engine.tree().expect("a tree").path(deep)));
    let listed = tss_scan::listing(&tss_scan::Native::default(), &path);
    let fresh = ids.next();
    let path = engine.rescan(deep, fresh).expect("taken out");
    let rescan = Scan::under(
        tss_scan::Native::default(),
        PathBuf::from(tss_scan::names::to_os(&path)),
        ScanOptions::default(),
        Arc::clone(&ids),
        fresh,
    );
    run_scan(&rescan, 1, 1, |m| engine.apply(m));
    engine.wait_sorted();

    // Assert
    assert!(path.len() > 4_800, "{}", path.len());
    assert!(listed.is_ok_and(|(_, batch)| batch.len() == 1));
    assert_eq!(by_path(&engine), by_path(&native_with(&root, ScanOptions::default())));
}

#[cfg(unix)]
#[test]
fn following_links_a_scan_of_a_path_through_a_link_knows_the_folders_really_above_its_top() {
    // Arrange: `a/b/tree`, reached as `alias/tree` too, `alias` leading to
    // `a/b`; in `tree/sub`, `up`, a link to `a`, above the top either way.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let base = dir.path().canonicalize().expect("its path");
    std::fs::create_dir_all(base.join("a/b/tree/sub")).expect("folders");
    std::fs::write(base.join("a/b/tree/sub/f.bin"), vec![1u8; 40_000]).expect("a file");
    std::fs::write(base.join("a/other.bin"), vec![2u8; 400_000]).expect("a file");
    std::os::unix::fs::symlink(base.join("a/b"), base.join("alias")).expect("a link");
    std::os::unix::fs::symlink(base.join("a"), base.join("a/b/tree/sub/up")).expect("a link");
    let follow = ScanOptions {
        follow_symlinks: true,
        ..ScanOptions::default()
    };

    // Act
    let through = native_with(&base.join("alias/tree"), follow.clone());
    let direct = native_with(&base.join("a/b/tree"), follow);

    // Assert
    let total = |e: &Engine| e.tree().expect("a tree").totals(DirId::ROOT);
    assert_eq!(total(&through), total(&direct));
}

/// A link at `at` to folder `to`: false, having made none, where Windows
/// lets only an administrator make one.
fn link_to_folder(to: &std::path::Path, at: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(to, at).expect("a link");
        true
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(to, at).is_ok()
    }
}

#[test]
fn following_links_a_folder_scanned_again_follows_none_back_up_to_a_folder_above_it() {
    // Arrange: links followed (-L); in `real/sub`, `up`, a link back to
    // the top, which a scan of the whole tree knows for a loop.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().canonicalize().expect("its path").join("tree");
    std::fs::create_dir_all(root.join("real/sub")).expect("folders");
    std::fs::write(root.join("real/sub/a.bin"), vec![1u8; 40_000]).expect("a file");
    std::fs::write(root.join("big.bin"), vec![2u8; 400_000]).expect("a file");
    if !link_to_folder(&root, &root.join("real/sub/up")) {
        eprintln!("no links may be made here, so nothing is tested");
        return;
    }
    let follow = ScanOptions {
        follow_symlinks: true,
        ..ScanOptions::default()
    };
    let mut engine = native_with(&root, follow.clone());
    let real = {
        let tree = engine.tree().expect("a tree");
        tree.children(DirId::ROOT)
            .find(|&c| tree.name(c) == b"real")
            .expect("real")
    };
    let ids = Arc::new(tss_scan::DirIds::starting_at(DirId(
        engine.tree().expect("a tree").dir_capacity() as u32,
    )));

    // Act: `real` scanned again.
    let fresh = ids.next();
    let path = engine.rescan(real, fresh).expect("taken out");
    let rescan = Scan::under(
        native(),
        PathBuf::from(tss_scan::names::to_os(&path)),
        follow.clone(),
        Arc::clone(&ids),
        fresh,
    );
    run_scan(&rescan, 1, 1, |m| engine.apply(m));
    engine.wait_sorted();

    // Assert: as a scan of the whole tree has it.
    assert_eq!(by_path(&engine), by_path(&native_with(&root, follow)));
}

#[test]
fn a_folder_listed_again_after_changes_comes_out_as_a_fresh_scan_has_it_and_keeps_its_id() {
    // Arrange: a scanned tree; then in a/, a file gone, a file new, a
    // folder gone and a folder new; at the top, a file new.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("tree");
    for d in ["a/old", "b"] {
        std::fs::create_dir_all(root.join(d)).expect("a folder");
    }
    for (f, len) in [
        ("a/x.bin", 10_000),
        ("a/y.bin", 20_000),
        ("a/old/z.bin", 30_000),
        ("b/w.bin", 5_000),
    ] {
        std::fs::write(root.join(f), vec![1u8; len]).expect("a file");
    }
    let mut engine = real(&root);
    let a = {
        let tree = engine.tree().expect("a tree");
        tree.children(DirId::ROOT).find(|&c| tree.name(c) == b"a").expect("a")
    };
    std::fs::remove_file(root.join("a/y.bin")).expect("removed");
    std::fs::write(root.join("a/n.bin"), vec![2u8; 70_000]).expect("a file");
    std::fs::remove_dir_all(root.join("a/old")).expect("removed");
    std::fs::create_dir_all(root.join("a/new")).expect("a folder");
    std::fs::write(root.join("a/new/q.bin"), vec![3u8; 40_000]).expect("a file");
    std::fs::write(root.join("top.bin"), vec![4u8; 8_000]).expect("a file");
    let ids = Arc::new(tss_scan::DirIds::starting_at(DirId(
        engine.tree().expect("a tree").dir_capacity() as u32,
    )));

    // Act: each changed folder listed again; the new folder scanned in.
    for (dir, path) in [(a, root.join("a")), (DirId::ROOT, root.clone())] {
        let (own, batch) = tss_scan::listing(&tss_scan::portable::Portable, &path).expect("listed");
        let relisted = engine
            .relist(dir, &own, &batch)
            .expect("a tree")
            .expect("no hard links");
        for (name, _) in relisted.new {
            let fresh = ids.next();
            let at = engine.graft(dir, &name, fresh).expect("grafted");
            let scan = Scan::under(
                tss_scan::portable::Portable,
                PathBuf::from(tss_scan::names::to_os(&at)),
                ScanOptions::default(),
                Arc::clone(&ids),
                fresh,
            );
            run_scan(&scan, 1, 1, |m| engine.apply(m));
        }
    }
    engine.wait_sorted();

    // Assert: as a fresh scan has it, a/ still a/, and finished.
    assert!(engine.is_finished());
    let (got, want) = (by_path(&engine), by_path(&real(&root)));
    let show = |v: &[Folder]| -> Vec<String> {
        v.iter()
            .map(|(p, t, f)| {
                let at = p.iter().rposition(|&b| b == b'/').map_or(0, |i| i + 1);
                format!(
                    "{} {:?} {}",
                    String::from_utf8_lossy(&p[at..]),
                    (t.allocated, t.apparent, t.items),
                    f.len()
                )
            })
            .collect()
    };
    assert_eq!(show(&got), show(&want));
    assert_eq!(got, want);
    let tree = engine.tree().expect("a tree");
    assert_eq!(tree.name(a), b"a");
    assert!(tree.is_within(a, DirId::ROOT), "a/ kept its id");
}

#[test]
fn a_small_memory_limit_folds_to_stay_within_it_and_every_total_stays_exact() {
    let mut folded = 0;
    for seed in 0..4 {
        // Arrange: a generated tree, with wide folders and files with
        // several names across folders, and what it takes kept whole.
        let mut shape = Shape::new(seed, 20_000);
        shape.wide = Some(3_000);
        let sim = Arc::new(tss_fakefs::generate(&shape));
        let whole = scan(MemFs::new(Arc::clone(&sim)), Keep::Tree, seed);
        let need = whole.tree().expect("a tree").memory() as u64;
        let limit = need / 2;

        // Act: the same scan within half of it, weighing as it goes.
        let fs = MemFs::new(Arc::clone(&sim));
        let scan_it = Scan::new(fs, PathBuf::from("/"), ScanOptions::default());
        let mut engine = Engine::new(b"top", Keep::Tree).with_limit(Some(limit));
        let (mut peak, mut grown) = (0usize, 0usize);
        run_scan(&scan_it, 1 + (seed % 4) as usize, seed, |m| {
            engine.apply(m);
            let tree = engine.tree().expect("a tree");
            if tree.memory() > peak {
                peak = tree.memory();
                // The file arena's last growth, when it doubled to this.
                let parts = tree.memory_parts();
                grown = parts.iter().find(|p| p.0 == "file records").map_or(0, |p| p.1 / 2);
            }
        });
        engine.wait_sorted();

        // Assert: within the limit, give or take the wide folder being
        // listed and one growth of the file arena, which doubles until it
        // fills its first chunk and can outrun a weighing; every folder left
        // with the totals of the whole scan.
        let tree = engine.tree().expect("a tree");
        let wide = 3_000 * 48;
        assert!(
            peak as u64 <= limit + wide + grown as u64,
            "seed {seed}: peak {peak}, limit {limit}"
        );
        let want = whole.tree().expect("a tree");
        let mut stack = vec![(DirId::ROOT, DirId::ROOT)];
        while let Some((d, w)) = stack.pop() {
            assert_eq!(
                tree.totals(d),
                want.totals(w),
                "seed {seed}: {}",
                tree.path(d).escape_ascii()
            );
            for c in tree.children(d) {
                let other = want
                    .children(w)
                    .find(|&x| want.name(x) == tree.name(c))
                    .expect("the same folder");
                stack.push((c, other));
            }
            folded += usize::from(tree.flags(d).contains(tss_tree::DirFlags::FOLDED));
        }
    }
    assert!(folded > 0, "the limit made it fold");
}

#[test]
fn driven_by_an_interface_the_engine_weighs_and_compacts_aside_and_folds_in_steps_every_total_exact() {
    // Arrange: a generated tree, what it takes kept whole, and an engine
    // within half of it that wakes someone for work done aside.
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(2, 60_000)));
    let whole = scan(MemFs::new(Arc::clone(&sim)), Keep::Tree, 2);
    let limit = whole.tree().expect("a tree").memory() as u64 / 2;
    let (_send, queue) = tss_scan::queue::bounded(8);
    let mut engine = Engine::new(b"top", Keep::Tree).with_limit(Some(limit));
    engine.interactive(queue.waker());
    let cursor = engine.feed_now();

    // Act: the scan, taking in what was done aside after each message, as
    // the interface's loop does, then until nothing is left aside.
    let scan_it = Scan::new(MemFs::new(Arc::clone(&sim)), PathBuf::from("/"), ScanOptions::default());
    let mut steps = 0;
    run_scan(&scan_it, 2, 2, |m| {
        engine.apply(m);
        steps += usize::from(engine.take_aside());
    });
    let start = Instant::now();
    while engine.working_aside() {
        assert!(start.elapsed() < Duration::from_secs(30), "the work aside ended");
        std::thread::sleep(Duration::from_millis(1));
        steps += usize::from(engine.take_aside());
    }

    // Assert: folded, a step at a time, each recorded, within the limit
    // however the work aside kept up; and every folder left with the
    // totals of the whole scan.
    let tree = engine.tree().expect("a tree");
    let want = whole.tree().expect("a tree");
    let folds = engine
        .changes_since(cursor)
        .map_or(0, |c| c.filter(|c| matches!(c, Change::Folded(_))).count());
    assert!(folds > 0 && steps > 0, "{folds} folds in {steps} steps");
    assert!((tree.memory() as u64) <= limit, "{} against {limit}", tree.memory());
    assert_eq!(tree.dead_files(), tree.dead_files_counted());
    let mut stack = vec![(DirId::ROOT, DirId::ROOT)];
    while let Some((d, w)) = stack.pop() {
        assert_eq!(tree.totals(d), want.totals(w), "{}", tree.path(d).escape_ascii());
        for c in tree.children(d) {
            let other = want
                .children(w)
                .find(|&x| want.name(x) == tree.name(c))
                .expect("the same folder");
            stack.push((c, other));
        }
    }
}

#[test]
fn however_far_folding_falls_behind_a_scan_once_it_ends_the_tree_is_brought_within_the_limit() {
    // Arrange: as above, but the interface busy all through the scan:
    // nothing done aside is taken in until it has ended, the most a loop
    // under load could fall behind.
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(2, 60_000)));
    let whole = scan(MemFs::new(Arc::clone(&sim)), Keep::Tree, 2);
    let limit = whole.tree().expect("a tree").memory() as u64 / 2;
    let (_send, queue) = tss_scan::queue::bounded(8);
    let mut engine = Engine::new(b"top", Keep::Tree).with_limit(Some(limit));
    engine.interactive(queue.waker());

    // Act
    let scan_it = Scan::new(MemFs::new(Arc::clone(&sim)), PathBuf::from("/"), ScanOptions::default());
    run_scan(&scan_it, 2, 2, |m| engine.apply(m));
    let start = Instant::now();
    while engine.working_aside() {
        assert!(start.elapsed() < Duration::from_secs(30), "the work aside ended");
        std::thread::sleep(Duration::from_millis(1));
        engine.take_aside();
    }

    // Assert: within the limit, every total as the whole scan's.
    let tree = engine.tree().expect("a tree");
    assert!((tree.memory() as u64) <= limit, "{} against {limit}", tree.memory());
    assert!(!engine.over_limit());
    assert_eq!(
        tree.totals(DirId::ROOT),
        whole.tree().expect("a tree").totals(DirId::ROOT)
    );
}

#[test]
fn late_root_message_does_not_wipe_tree_and_stale_stall_in_totals_mode_does_not_panic() {
    // Arrange: a finished tree engine.
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(21, 200)));
    let mut engine = scan(MemFs::new(Arc::clone(&sim)), Keep::Tree, 1);
    let before = engine.tree().expect("tree").totals(DirId::ROOT);

    // Act: deliver an unexpected/late Message::Root for another dir id.
    engine.apply(Message::Root {
        dir: DirId(999),
        entry: tss_scan::RawEntry::default(),
    });

    // Assert: existing tree is intact, not wiped!
    assert_eq!(engine.tree().expect("tree intact").totals(DirId::ROOT), before);

    // Act: in Keep::Totals mode, Stalled/Resumed for an already-closed/unknown dir must not panic.
    let mut totals_engine = scan(MemFs::new(Arc::clone(&sim)), Keep::Totals, 1);
    totals_engine.apply(Message::Stalled {
        dir: DirId(999),
        since: Duration::from_secs(1),
    });
    let _ = totals_engine.stalls();
    totals_engine.apply(Message::Resumed { dir: DirId(999) });
}

#[test]
fn pending_graft_protects_parent_and_cancel_graft_unwinds_cleanly() {
    // Arrange: a finished tree with one child folder.
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(9, 100)));
    let mut engine = scan(MemFs::new(Arc::clone(&sim)), Keep::Tree, 1);
    let child = engine
        .tree()
        .expect("tree")
        .children(DirId::ROOT)
        .next()
        .expect("child");
    let fresh = DirId(engine.tree().expect("tree").dir_capacity() as u32 + 10);

    // Act 1: rescan detaches child and marks parent (ROOT) as SCANNING before Message::Root arrives.
    let _path = engine.rescan(child, fresh).expect("rescan");
    assert!(!engine.is_finished());
    assert!(
        engine
            .tree()
            .expect("tree")
            .flags(DirId::ROOT)
            .contains(tss_tree::DirFlags::SCANNING),
        "parent must be protected as SCANNING while graft is pending"
    );

    // Act 2: cancelling the failed graft unwinds open count and SCANNING flag.
    engine.cancel_graft(fresh);
    assert!(engine.is_finished());
    assert!(
        !engine
            .tree()
            .expect("tree")
            .flags(DirId::ROOT)
            .contains(tss_tree::DirFlags::SCANNING),
        "cancel_graft must release parent pending reservation"
    );
}

#[test]
fn prolonged_relist_churn_under_memory_limit_compacts_dead_records_and_stays_bounded() {
    // Arrange: a root folder with 500 files under a 256 KiB memory limit.
    let dir_entry = tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        flags: tss_scan::EntryFlags::STATTED,
        inode: 1,
        device: 1,
        ..tss_scan::RawEntry::default()
    };
    let mut batch = tss_scan::EntryBatch::default();
    for i in 0..500u64 {
        batch.push(
            format!("file_{i:04}.txt").as_bytes(),
            tss_scan::RawEntry {
                kind: tss_scan::EntryKind::File,
                flags: tss_scan::EntryFlags::STATTED,
                links: 1,
                allocated: 4096,
                apparent: 4000,
                inode: i + 10,
                device: 1,
                ..tss_scan::RawEntry::default()
            },
        );
    }
    let limit = 512 * 1024;
    let mut engine = Engine::new(b"/root", Keep::Tree).with_limit(Some(limit));
    engine.apply(Message::Root {
        dir: DirId::ROOT,
        entry: dir_entry,
    });
    engine.apply(Message::Chunk {
        dir: DirId::ROOT,
        batch: batch.clone(),
        subdirs: Vec::new(),
    });
    engine.apply(Message::Close {
        dir: DirId::ROOT,
        status: DirStatus::Listed,
    });

    // Act: relist 200 times (100,000 file records if dead holes weren't compacted!).
    for _ in 0..200 {
        assert!(engine.relist(DirId::ROOT, &dir_entry, &batch).expect("ok").is_some());
    }

    // Assert: dead arena records were compacted and memory stayed well within limit.
    let tree = engine.tree().expect("tree");
    assert!(
        (tree.memory() as u64) <= limit,
        "relist churn leaked past limit: {} > {}",
        tree.memory(),
        limit
    );
    assert!(!engine.over_limit());
}

#[test]
fn reading_one_changed_folder_again_visits_records_in_proportion_to_it_not_to_the_trees_hard_links() {
    // Arrange: 10,000 files with a name in each of two folders, a hundred to
    // a folder, and a folder of ten plain files, which changes.
    let dir = |inode| tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        flags: tss_scan::EntryFlags::STATTED,
        inode,
        device: 1,
        ..tss_scan::RawEntry::default()
    };
    let file = |inode, links, allocated| tss_scan::RawEntry {
        kind: tss_scan::EntryKind::File,
        flags: tss_scan::EntryFlags::STATTED,
        inode,
        links,
        device: 1,
        allocated,
        apparent: allocated,
        ..tss_scan::RawEntry::default()
    };
    let ids = tss_scan::DirIds::default();
    let mut tree = tss_tree::Tree::new(b"root", &dir(1));
    let mut top = tss_scan::EntryBatch::default();
    let mut folders = Vec::new();
    for i in 0..200u64 {
        top.push(format!("linked{i}").as_bytes(), dir(1_000 + i));
        folders.push(ids.next());
    }
    top.push(b"plain", dir(5));
    let plain = ids.next();
    folders.push(plain);
    tree.apply_chunk(DirId::ROOT, &top, &folders);
    for (i, &d) in folders[..200].iter().enumerate() {
        // Folders i and i + 100 name the same hundred files.
        let first = 100_000 + (i as u64 % 100) * 100;
        let mut batch = tss_scan::EntryBatch::default();
        for f in 0..100 {
            batch.push(format!("f{f}").as_bytes(), file(first + f, 2, 4096));
        }
        tree.apply_chunk(d, &batch, &[]);
        tree.close_dir(d, tss_tree::DirStatus::Listed);
    }
    let listing = |grown: u64| {
        let mut batch = tss_scan::EntryBatch::default();
        for f in 0..10u64 {
            batch.push(
                format!("p{f}").as_bytes(),
                file(10 + f, 1, 4096 + if f == 0 { grown } else { 0 }),
            );
        }
        batch
    };
    tree.apply_chunk(plain, &listing(0), &[]);
    tree.close_dir(plain, tss_tree::DirStatus::Listed);
    tree.close_dir(DirId::ROOT, tss_tree::DirStatus::Listed);
    tree.finish();
    assert_eq!(tree.hard_links().len(), 10_000);
    let mut engine = Engine::loaded(b"root", tree);

    // Act: one of the plain files grows, and its folder is read again.
    tss_tree::count::reset();
    engine
        .relist(plain, &dir(5), &listing(1 << 20))
        .expect("a tree")
        .expect("read again");
    let visits = tss_tree::count::visits();

    // Assert: the folder holds ten records and no hard links.
    let tree = engine.tree().expect("a tree");
    assert_eq!(tree.totals(plain).allocated, 10 * 4096 + (1 << 20));
    assert!(visits <= 100, "{visits} records visited to read ten again");
}

#[test]
fn the_feed_records_a_rescan_and_a_relist_as_they_happen() {
    // Arrange: a scanned tree, and a folder in it with folders of its own.
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(5, 3_000)));
    let mut engine = scan(MemFs::new(Arc::clone(&sim)), Keep::Tree, 5);
    let start = engine.feed_now();
    let (dir, parent) = {
        let tree = engine.tree().expect("a tree");
        let dir = tree
            .top_down(DirId::ROOT)
            .into_iter()
            .find(|&d| d != DirId::ROOT && tree.children(d).next().is_some())
            .expect("a folder of folders");
        (dir, tree.parent(dir).expect("below the top"))
    };
    let ids = Arc::new(tss_scan::DirIds::starting_at(DirId(
        engine.tree().expect("a tree").dir_capacity() as u32,
    )));

    // Act: the folder scanned again, then its parent listed again.
    let fresh = ids.next();
    let path = engine.rescan(dir, fresh).expect("taken out");
    let entry = sim
        .find(
            tss_scan::names::to_os(&path)
                .to_string_lossy()
                .trim_start_matches("top"),
        )
        .expect("in the tree");
    let rescan = Scan::under(
        MemFs::new(Arc::clone(&sim)).rooted_at(entry),
        PathBuf::from(tss_scan::names::to_os(&path)),
        ScanOptions::default(),
        Arc::clone(&ids),
        fresh,
    );
    run_scan(&rescan, 1, 5, |m| engine.apply(m));
    let parent_at = sim
        .find(
            tss_scan::names::to_os(&engine.tree().expect("a tree").path(parent))
                .to_string_lossy()
                .trim_start_matches("top"),
        )
        .expect("in the tree");
    let (own, batch) = tss_scan::listing(
        &MemFs::new(Arc::clone(&sim)).rooted_at(parent_at),
        std::path::Path::new("x"),
    )
    .expect("listed");
    engine
        .relist(parent, &own, &batch)
        .expect("a tree")
        .expect("listed again");

    // Assert
    let changes: Vec<Change> = engine.changes_since(start).expect("kept").collect();
    assert_eq!(
        changes,
        [
            Change::Removed { dir, parent },
            Change::Scanning(fresh),
            Change::Scanned(fresh),
            Change::Listed(parent),
        ]
    );
}

/// Folder `inode`'s own attributes.
fn a_dir(inode: u64) -> tss_scan::RawEntry {
    tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        flags: tss_scan::EntryFlags::STATTED,
        inode,
        device: 1,
        ..tss_scan::RawEntry::default()
    }
}

/// The listing of a folder of more files than are sorted in place, `f3`
/// bigger by `bump`.
fn wide_listing(bump: u64) -> tss_scan::EntryBatch {
    let mut batch = tss_scan::EntryBatch::default();
    for f in 0..(RELIST_ASIDE as u64 + 10) {
        let size = 512 * ((f * 7_919) % 1_000 + 1) + if f == 3 { bump } else { 0 };
        batch.push(
            format!("f{f}").as_bytes(),
            tss_scan::RawEntry {
                kind: tss_scan::EntryKind::File,
                flags: tss_scan::EntryFlags::STATTED,
                inode: 10 + f,
                links: 1,
                device: 1,
                allocated: size,
                apparent: size,
                ..tss_scan::RawEntry::default()
            },
        );
    }
    batch
}

/// An engine over `root/above/wide`, finished, `wide` then read again with
/// `f3` past every other, its files being sorted aside; and the ids of
/// `above` and `wide`.
fn sorting_aside() -> (Engine, DirId, DirId) {
    let ids = tss_scan::DirIds::default();
    let mut tree = tss_tree::Tree::new(b"root", &a_dir(1));
    let (above, wide) = (ids.next(), ids.next());
    for (holder, name, inode, id) in [(DirId::ROOT, "above", 2, above), (above, "wide", 3, wide)] {
        let mut batch = tss_scan::EntryBatch::default();
        batch.push(name.as_bytes(), a_dir(inode));
        tree.apply_chunk(holder, &batch, &[id]);
    }
    tree.apply_chunk(wide, &wide_listing(0), &[]);
    for d in [wide, above, DirId::ROOT] {
        tree.close_dir(d, tss_tree::DirStatus::Listed);
    }
    let mut engine = Engine::loaded(b"root", tree);
    engine
        .relist(wide, &a_dir(3), &wide_listing(1 << 30))
        .expect("a tree")
        .expect("read again");
    (engine, above, wide)
}

#[test]
fn a_very_wide_folder_read_again_has_its_files_sorted_aside_and_put_in_largest_first() {
    // Arrange, and act: a folder of more files than are sorted in place,
    // read again, one file grown past every other.
    let (mut engine, _, wide) = sorting_aside();
    let aside = !engine.is_finished();
    let sorting = engine.feed_now();
    engine.wait_sorted();

    // Assert: sorted aside, then in, the grown file first; and the folder
    // said to be listed again once they are, as their places in it moved.
    assert!(aside, "the folder's files were sorted aside");
    let since: Vec<Change> = engine.changes_since(sorting).expect("kept").collect();
    assert_eq!(since, [Change::Listed(wide)]);
    let tree = engine.tree().expect("a tree");
    let files = tree.files(wide);
    assert_eq!(files.len(), RELIST_ASIDE + 10);
    assert_eq!(&*files[0].name, b"f3");
    assert!(
        files.windows(2).all(|w| w[0].allocated >= w[1].allocated),
        "largest first"
    );
}

#[test]
fn a_file_deleted_while_its_wide_folder_is_sorted_aside_never_panics_and_is_taken_out_once_it_is() {
    // Arrange
    let (mut engine, _, wide) = sorting_aside();
    let f3 = |engine: &Engine| {
        let files = engine.tree().expect("a tree").files(wide);
        files.iter().position(|f| &*f.name == b"f3").expect("f3") as u32
    };

    // Act: taken out by its place while they are sorted, then once they are.
    let place = f3(&engine);
    let while_sorting = engine.forget_files(wide, &[place]);
    engine.wait_sorted();
    let place = f3(&engine);
    let after = engine.forget_files(wide, &[place]);

    // Assert
    assert_eq!((while_sorting, after), (false, true));
    let tree = engine.tree().expect("a tree");
    let files = tree.files(wide);
    assert_eq!(files.len(), RELIST_ASIDE + 9);
    assert!(files.iter().all(|f| &*f.name != b"f3"));
    assert_eq!(
        tree.totals(DirId::ROOT).allocated,
        files.iter().map(|f| f.allocated).sum::<u64>()
    );
}

#[test]
fn a_wide_folder_taken_out_or_read_again_while_its_files_are_sorted_aside_leaves_the_tree_sound() {
    for (case, whole) in [("itself", false), ("with the folder above", true)] {
        for scanned_again in [false, true] {
            // Arrange
            let (mut engine, above, wide) = sorting_aside();
            let dir = if whole { above } else { wide };

            // Act: deleted, or scanned again, before its files are in.
            let fresh = DirId(engine.tree().expect("a tree").dir_capacity() as u32);
            if scanned_again {
                engine.rescan(dir, fresh).expect("taken out");
            } else {
                engine.forget(dir).expect("taken out");
            }
            engine.wait_sorted();

            // Assert: what it held is counted nowhere, and its files are to
            // be freed.
            let tree = engine.tree().expect("a tree");
            let case = format!("{case}, scanned again {scanned_again}");
            assert_eq!(tree.dead_files(), tree.dead_files_counted(), "{case}");
            assert_eq!(tree.totals(DirId::ROOT).items, u64::from(!whole), "{case}");
            if !scanned_again {
                assert!(engine.is_finished(), "{case}");
            }
        }
    }
    // Arrange: read again once more before its files are in.
    let (mut engine, _, wide) = sorting_aside();

    // Act
    let again = engine.relist(wide, &a_dir(3), &wide_listing(0)).expect("a tree");
    engine.wait_sorted();

    // Assert: read, not to be scanned whole.
    assert!(again.is_some());
    let tree = engine.tree().expect("a tree");
    assert_eq!(tree.file_count(wide), RELIST_ASIDE + 10);
    assert_eq!(tree.dead_files(), tree.dead_files_counted());
}

#[cfg(unix)]
#[test]
fn a_folder_gone_before_its_scan_again_opens_still_ends_that_scan_and_says_so() {
    // Arrange: a scanned tree, a/ and b/ in it; a folder new in it, noted
    // to scan in, as a folder read again finds one; then both it and b/,
    // to scan again, gone before their scans open, as a folder made and
    // removed at once is, or one deleted just after a change in it is seen.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("tree");
    for f in ["a/x.bin", "b/y.bin"] {
        std::fs::create_dir_all(root.join(f).parent().expect("a folder")).expect("a folder");
        std::fs::write(root.join(f), vec![1u8; 9_000]).expect("a file");
    }
    let ids = |engine: &Engine| {
        Arc::new(tss_scan::DirIds::starting_at(DirId(
            engine.tree().expect("a tree").dir_capacity() as u32,
        )))
    };
    let scan_again = |engine: &mut Engine, ids: &Arc<tss_scan::DirIds>, path: Vec<u8>, fresh: DirId| {
        let rescan = Scan::under(
            tss_scan::Native::default(),
            PathBuf::from(tss_scan::names::to_os(&path)),
            ScanOptions::default(),
            Arc::clone(ids),
            fresh,
        );
        run_scan(&rescan, 1, 1, |m| engine.apply(m));
        engine.wait_sorted();
    };
    let mut wrong = Vec::new();

    for case in ["a new folder", "a folder the tree has"] {
        let mut engine = native_with(&root, ScanOptions::default());
        let _ = engine.take_finish();
        let ids = ids(&engine);
        let fresh = ids.next();
        let path = if case == "a new folder" {
            std::fs::create_dir(root.join("new")).expect("a folder");
            let path = engine.graft(DirId::ROOT, b"new", fresh).expect("noted");
            std::fs::remove_dir(root.join("new")).expect("gone");
            path
        } else {
            let b = {
                let tree = engine.tree().expect("a tree");
                tree.children(DirId::ROOT).find(|&c| tree.name(c) == b"b").expect("b")
            };
            let path = engine.rescan(b, fresh).expect("taken out");
            std::fs::remove_dir_all(root.join("b")).expect("gone");
            path
        };

        // Act
        scan_again(&mut engine, &ids, path, fresh);

        // Assert: the scan ended, and is said to have, once; the tree, once
        // the folder above is read again, as the watch has it read, what a
        // scan of the disk has.
        let finished = (engine.is_finished(), engine.take_finish(), engine.take_finish());
        if finished != (true, Some(Finish::Below), None) {
            wrong.push(format!("{case}: finished, its end, again: {finished:?}"));
        }
        let (own, batch) = tss_scan::listing(&tss_scan::Native::default(), &root).expect("listed");
        engine.relist(DirId::ROOT, &own, &batch).expect("a tree");
        if by_path(&engine) != by_path(&native_with(&root, ScanOptions::default())) {
            let shown = |f: &[Folder]| -> Vec<String> {
                f.iter()
                    .map(|(p, t, files)| format!("{} {t:?} {}", String::from_utf8_lossy(p), files.len()))
                    .collect()
            };
            let (tree, disk) = (
                shown(&by_path(&engine)),
                shown(&by_path(&native_with(&root, ScanOptions::default()))),
            );
            let differ: Vec<_> = tree.iter().filter(|t| !disk.contains(t)).collect();
            wrong.push(format!("{case}: the tree has {differ:#?}, the disk {disk:#?}"));
        }
        if case == "a folder the tree has" {
            std::fs::create_dir_all(root.join("b")).expect("b again");
            std::fs::write(root.join("b/y.bin"), vec![1u8; 9_000]).expect("a file");
        }
    }

    // Assert
    assert!(wrong.is_empty(), "{wrong:#?}");
}
