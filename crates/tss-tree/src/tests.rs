use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use tss_fakefs::memfs::MemFs;
use tss_fakefs::{EntryId, Kind, Shape, run_scan};
use tss_scan::{DirIds, EntryKind, Message, Scan, ScanOptions};

use super::*;

/// Scans `sim` into a tree with the real workers on the in-memory file
/// system, in an order drawn from `seed`. Returns the tree and each
/// generated folder's id in it.
pub(crate) fn scan(sim: &tss_fakefs::Tree, seed: u64) -> (Tree, HashMap<EntryId, DirId>) {
    let (mut tree, ids) = scan_kept(sim, seed);
    tree.finish();
    (tree, ids)
}

/// As [`scan`], but the tree as the scan left it, nothing worked out afresh.
fn scan_kept(sim: &tss_fakefs::Tree, seed: u64) -> (Tree, HashMap<EntryId, DirId>) {
    let scan = Scan::new(
        MemFs::new(Arc::new(sim.clone())),
        PathBuf::from("/"),
        ScanOptions::default(),
    );
    let mut tree = None;
    let mut entry: HashMap<DirId, EntryId> = HashMap::from([(DirId::ROOT, EntryId::ROOT)]);
    run_scan(&scan, 1 + (seed % 4) as usize, seed, |m| match m {
        Message::Root { entry, .. } => tree = Some(Tree::new(b"root", &entry)),
        Message::Chunk { dir, batch, subdirs } => {
            for ((name, _), &id) in batch.dirs().zip(&subdirs) {
                let child = sim.children(entry[&dir]).iter().find(|&&c| &*sim.entry(c).name == name);
                entry.insert(id, *child.expect("a generated name"));
            }
            tree.as_mut()
                .expect("the root came first")
                .apply_chunk(dir, &batch, &subdirs);
        }
        Message::Close { dir, status } => tree.as_mut().expect("the root came first").close_dir(dir, status),
        Message::Stalled { .. } | Message::Resumed { .. } | Message::Total { .. } => {}
    });
    let tree = tree.expect("the root opened");
    (tree, entry.into_iter().map(|(d, e)| (e, d)).collect())
}

/// What a folder's totals must be, from the generated tree itself: every
/// visible entry below it, each file's size once however many names it has
/// there.
fn expected(sim: &tss_fakefs::Tree, dir: EntryId) -> (u64, u64, u64) {
    let (mut allocated, mut apparent, mut items) = (0u64, 0u64, 0u64);
    let mut inodes: HashSet<EntryId> = HashSet::new();
    let mut stack = vec![dir];
    while let Some(d) = stack.pop() {
        if matches!(&sim.entry(d).kind, Kind::Dir(x) if x.unreadable) {
            continue;
        }
        for &c in sim.children(d) {
            items += 1;
            match &sim.entry(c).kind {
                Kind::Dir(_) => stack.push(c),
                Kind::File(f) => {
                    if inodes.insert(c) {
                        allocated += f.allocated();
                        apparent += f.size;
                    }
                }
                Kind::HardLink(to) => {
                    let f = sim.file(*to).expect("a file");
                    if inodes.insert(*to) {
                        allocated += f.allocated();
                        apparent += f.size;
                    }
                }
                Kind::Symlink(t) => apparent += t.len() as u64,
            }
        }
    }
    (allocated, apparent, items)
}

#[test]
fn every_folders_totals_match_the_generated_tree_whatever_order_the_chunks_come_in() {
    for seed in 0..6 {
        // Arrange
        let sim = tss_fakefs::generate(&Shape::new(seed, 6_000));

        // Act
        let (tree, of) = scan(&sim, seed);

        // Assert
        for (&sim_dir, &dir) in &of {
            if sim.is_hidden_by_unreadable(sim_dir) {
                continue;
            }
            let t = tree.totals(dir);
            assert_eq!(
                (t.allocated, t.apparent, t.items),
                expected(&sim, sim_dir),
                "seed {seed}, {}",
                sim.path(sim_dir).escape_ascii()
            );
        }
    }
}

#[test]
fn a_finished_scan_has_every_folder_listed_and_none_still_scanning() {
    // Arrange
    let sim = tss_fakefs::generate(&Shape::new(3, 5_000));

    // Act
    let (tree, of) = scan(&sim, 3);

    // Assert
    for &dir in of.values() {
        let f = tree.flags(dir);
        assert!(
            f.contains(DirFlags::LISTED) && !f.contains(DirFlags::SCANNING),
            "{dir:?}: {f:?}"
        );
    }
}

#[test]
fn files_come_out_largest_first_with_their_names() {
    // Arrange
    let sim = tss_fakefs::generate(&Shape::new(4, 4_000));
    let (tree, of) = scan(&sim, 4);

    for (&sim_dir, &dir) in &of {
        // Act
        let files = tree.files(dir);

        // Assert
        assert!(
            files.windows(2).all(|w| w[0].allocated >= w[1].allocated),
            "{dir:?} isn't sorted"
        );
        if sim.is_hidden_by_unreadable(sim_dir) || matches!(&sim.entry(sim_dir).kind, Kind::Dir(d) if d.unreadable) {
            continue;
        }
        let mut got: Vec<&[u8]> = files.iter().map(|f| &*f.name).collect();
        let mut want: Vec<&[u8]> = sim
            .children(sim_dir)
            .iter()
            .filter(|&&c| !matches!(sim.entry(c).kind, Kind::Dir(_)))
            .map(|&c| &*sim.entry(c).name)
            .collect();
        got.sort();
        want.sort();
        assert_eq!(got, want);
    }
}

#[test]
fn unreadable_folders_flag_every_folder_above_them() {
    // Arrange
    let sim = tss_fakefs::generate(&Shape::new(5, 5_000));

    // Act
    let (tree, _) = scan(&sim, 5);

    // Assert
    let locked: Vec<DirId> = tree.errors().map(|(d, ..)| d).collect();
    assert!(locked.len() >= 2, "the generator plants unreadable folders");
    for d in locked {
        assert!(tree.flags(d).contains(DirFlags::UNREADABLE));
        let mut at = tree.parent(d);
        while let Some(a) = at {
            assert!(tree.flags(a).contains(DirFlags::ERROR_BELOW), "{a:?} above {d:?}");
            at = tree.parent(a);
        }
    }
}

#[test]
fn a_file_seen_through_two_folders_is_shared_by_each_and_not_by_their_common_parent() {
    // Arrange: one file, a name in each of two sibling folders.
    let file = |links| RawEntry {
        kind: EntryKind::File,
        flags: EntryFlags::STATTED,
        allocated: 8192,
        apparent: 8000,
        inode: 77,
        links,
        device: 1,
        ..RawEntry::default()
    };
    let dir = RawEntry {
        kind: EntryKind::Dir,
        flags: EntryFlags::STATTED,
        device: 1,
        ..RawEntry::default()
    };
    let ids = DirIds::default();
    let mut tree = Tree::new(b"root", &dir);
    let (a, b) = (ids.next(), ids.next());
    let mut top = EntryBatch::default();
    top.push(b"a", dir);
    top.push(b"b", dir);

    // Act
    tree.apply_chunk(DirId::ROOT, &top, &[a, b]);
    for d in [a, b] {
        let mut batch = EntryBatch::default();
        batch.push(b"same.bin", file(2));
        tree.apply_chunk(d, &batch, &[]);
        tree.close_dir(d, DirStatus::Listed);
    }
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    tree.finish();

    // Assert: each folder holds it, the root counts it once, and only the
    // folders share it with a name outside them.
    assert_eq!(tree.totals(a).allocated, 8192);
    assert_eq!(tree.totals(b).allocated, 8192);
    assert_eq!(tree.totals(DirId::ROOT).allocated, 8192);
    assert_eq!(
        (tree.shared(a), tree.shared(b), tree.shared(DirId::ROOT)),
        (8192, 8192, 0)
    );
}

#[test]
fn a_file_with_many_names_counts_once_in_every_folder_that_holds_any() {
    // Arrange: one file with six names: two in `a`, two in `a/c`, one in
    // `b`, and one outside the scan. The names in `a/c` are the third and
    // fourth seen, so only the table of later names knows the first.
    let file = RawEntry {
        kind: EntryKind::File,
        flags: EntryFlags::STATTED,
        allocated: 8192,
        apparent: 8000,
        inode: 77,
        links: 6,
        device: 1,
        ..RawEntry::default()
    };
    let dir = RawEntry {
        kind: EntryKind::Dir,
        flags: EntryFlags::STATTED,
        device: 1,
        ..RawEntry::default()
    };
    let chunk = |entries: &[(&[u8], RawEntry)]| {
        let mut batch = EntryBatch::default();
        for (name, e) in entries {
            batch.push(name, *e);
        }
        batch
    };
    let ids = DirIds::default();
    let mut tree = Tree::new(b"root", &dir);
    let (a, b, c) = (ids.next(), ids.next(), ids.next());

    // Act
    tree.apply_chunk(DirId::ROOT, &chunk(&[(b"a", dir), (b"b", dir)]), &[a, b]);
    tree.apply_chunk(a, &chunk(&[(b"c", dir), (b"one", file), (b"two", file)]), &[c]);
    tree.apply_chunk(c, &chunk(&[(b"three", file), (b"five", file)]), &[]);
    tree.apply_chunk(b, &chunk(&[(b"four", file)]), &[]);
    for d in [c, a, b, DirId::ROOT] {
        tree.close_dir(d, DirStatus::Listed);
    }
    tree.finish();

    // Assert: every folder holding a name counts the file once, and each
    // shares it, since a name lies outside every one of them.
    for (d, name) in [(a, "a"), (b, "b"), (c, "c"), (DirId::ROOT, "root")] {
        assert_eq!(
            (tree.totals(d).allocated, tree.totals(d).apparent, tree.shared(d)),
            (8192, 8000, 8192),
            "{name}"
        );
    }
}

#[test]
fn a_file_too_big_for_its_record_keeps_its_real_size() {
    // Arrange: 300 TiB apparent, past the record's 256 TiB.
    let huge = 300u64 << 40;
    let dir = RawEntry {
        kind: EntryKind::Dir,
        ..RawEntry::default()
    };
    let mut tree = Tree::new(b"root", &dir);
    let mut batch = EntryBatch::default();
    batch.push(
        b"sparse.img",
        RawEntry {
            kind: EntryKind::File,
            flags: EntryFlags::STATTED,
            apparent: huge,
            allocated: 4096,
            mtime: -5,
            links: 1,
            ..RawEntry::default()
        },
    );

    // Act
    tree.apply_chunk(DirId::ROOT, &batch, &[]);
    tree.close_dir(DirId::ROOT, DirStatus::Listed);

    // Assert
    let f = tree.files(DirId::ROOT).swap_remove(0);
    assert_eq!((f.apparent, f.allocated, f.mtime), (huge, 4096, -5));
    assert!(f.flags.contains(FileFlags::OVERFLOW));
    assert_eq!(tree.totals(DirId::ROOT).apparent, huge);
}

#[test]
fn every_arena_file_is_found_in_its_folder_through_the_close_order() {
    // Arrange
    let sim = tss_fakefs::generate(&Shape::new(6, 4_000));
    let (tree, of) = scan(&sim, 6);

    // Act and assert
    for &dir in of.values() {
        let r = &tree.dirs[dir.index()];
        for i in r.files_start..r.files_start + r.files_len {
            assert_eq!(tree.dir_of_file(i), Some(dir));
        }
    }
}

#[test]
fn a_folder_being_listed_gives_its_largest_files_as_it_will_once_it_closes() {
    // Arrange: 20,000 files of sizes in a scrambled order, many of them
    // equal, in chunks of 1,000; more than the folder keeps at hand.
    let dir = RawEntry {
        kind: EntryKind::Dir,
        ..RawEntry::default()
    };
    let mut tree = Tree::new(b"root", &dir);
    let mut total = 0;
    for chunk in 0..20u64 {
        let mut batch = EntryBatch::default();
        for i in 0..1_000u64 {
            let n = chunk * 1_000 + i;
            let allocated = (n * 7_919 % 20_011) / 7 * 512;
            total += allocated;
            let file = RawEntry {
                kind: EntryKind::File,
                flags: EntryFlags::STATTED,
                allocated,
                apparent: allocated,
                links: 1,
                ..RawEntry::default()
            };
            batch.push(format!("f{n}").as_bytes(), file);
        }
        tree.apply_chunk(DirId::ROOT, &batch, &[]);
    }
    let names = |tree: &Tree, places: &[u32]| -> Vec<Vec<u8>> {
        places
            .iter()
            .map(|&p| tree.file(DirId::ROOT, p).name.to_vec())
            .collect()
    };

    // Act
    let staged: Vec<_> = [0, 1, 5_000, 8_192]
        .map(|k| names(&tree, &tree.largest_files(DirId::ROOT, k)))
        .into();
    let staged_bytes = tree.files_allocated(DirId::ROOT);
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    let closed: Vec<_> = [0, 1, 5_000, 8_192]
        .map(|k| names(&tree, &tree.largest_files(DirId::ROOT, k)))
        .into();

    // Assert: the same files in the same order, the first `k` of the sorted
    // folder, and the same bytes.
    assert_eq!(staged, closed);
    let sorted: Vec<Vec<u8>> = tree
        .files(DirId::ROOT)
        .iter()
        .take(8_192)
        .map(|f| f.name.to_vec())
        .collect();
    assert_eq!(closed[3], sorted);
    assert_eq!((staged_bytes, tree.files_allocated(DirId::ROOT)), (total, total));
    assert_eq!(tree.file_count(DirId::ROOT), 20_000);
}

/// Every folder's totals, sharing and error flags, by path.
pub(crate) fn by_path(tree: &Tree) -> HashMap<Vec<u8>, (Totals, u64, bool, bool)> {
    let mut out = HashMap::new();
    let mut stack = vec![DirId::ROOT];
    while let Some(d) = stack.pop() {
        let f = tree.flags(d);
        out.insert(
            tree.path(d),
            (
                tree.totals(d),
                tree.shared(d),
                f.contains(DirFlags::UNREADABLE),
                f.contains(DirFlags::ERROR_BELOW),
            ),
        );
        stack.extend(tree.children(d));
    }
    out
}

#[test]
fn a_folder_taken_out_and_scanned_again_leaves_every_folder_as_a_fresh_scan_has_it() {
    let mut linked = 0;
    for seed in 0..16 {
        // Arrange: a scanned tree, and the root's largest readable folder,
        // which files with other names elsewhere may have names in.
        let sim = tss_fakefs::generate(&Shape::new(seed, 2_000));
        linked += sim
            .ids()
            .filter(|&e| matches!(sim.entry(e).kind, Kind::HardLink(_)))
            .count();
        let (mut tree, of) = scan(&sim, seed);
        let target = sim
            .children(EntryId::ROOT)
            .iter()
            .copied()
            .filter(|&c| matches!(&sim.entry(c).kind, Kind::Dir(d) if !d.unreadable))
            .max_by_key(|&c| tree.totals(of[&c]).items)
            .expect("a folder at the top");
        let dir = of[&target];
        let parent = tree.parent(dir).expect("below the root");
        let name = tree.name(dir).to_vec();

        // Act: out, then scanned again under ids no folder has.
        tree.detach(dir);
        let ids = Arc::new(DirIds::starting_at(DirId(tree.dir_capacity() as u32)));
        let fresh = ids.next();
        let rescan = Scan::under(
            MemFs::new(Arc::new(sim.clone())).rooted_at(target),
            PathBuf::from("/again"),
            ScanOptions::default(),
            ids,
            fresh,
        );
        run_scan(&rescan, 2, seed, |m| match m {
            Message::Root { dir, entry } => tree.attach(parent, dir, &name, &entry),
            Message::Chunk { dir, batch, subdirs } => tree.apply_chunk(dir, &batch, &subdirs),
            Message::Close { dir, status } => tree.close_dir(dir, status),
            Message::Stalled { .. } | Message::Resumed { .. } | Message::Total { .. } => {}
        });
        tree.finish();

        // Assert
        let (whole, _) = scan(&sim, seed + 100);
        let (again, fresh_scan) = (by_path(&tree), by_path(&whole));
        assert_eq!(again.len(), fresh_scan.len(), "seed {seed}: folders");
        for (path, want) in &fresh_scan {
            assert_eq!(again.get(path), Some(want), "seed {seed}: {}", path.escape_ascii());
        }
        assert!(
            !tree.flags(DirId::ROOT).contains(DirFlags::SCANNING),
            "seed {seed}: still scanning"
        );
    }
    assert!(linked > 0, "no seed had a file with several names");
}

#[test]
fn a_folder_taken_out_takes_its_size_items_and_errors_with_it() {
    // Arrange
    let sim = tss_fakefs::generate(&Shape::new(21, 2_000));
    let (mut tree, of) = scan(&sim, 21);
    let before = tree.totals(DirId::ROOT);
    let target = sim
        .ids()
        .find(|&e| matches!(&sim.entry(e).kind, Kind::Dir(d) if d.unreadable) && !sim.is_hidden_by_unreadable(e))
        .expect("an unreadable folder");
    let top = std::iter::successors(Some(target), |&e| sim.entry(e).parent)
        .find(|&e| sim.entry(e).parent == Some(EntryId::ROOT))
        .expect("its folder at the top");
    let dir = of[&top];
    let gone = tree.totals(dir);

    // Act
    tree.detach(dir);

    // Assert
    let after = tree.totals(DirId::ROOT);
    assert_eq!(after.items, before.items - gone.items - 1);
    // Files with a name outside stay counted, so it may lose less.
    assert!(after.allocated >= before.allocated - gone.allocated && after.allocated <= before.allocated);
    assert!(tree.children(DirId::ROOT).all(|c| c != dir));
    assert!(tree.errors().all(|(d, ..)| !tree.is_within(d, dir)));
}

#[test]
fn files_taken_out_of_a_folder_leave_the_rest_in_order_and_every_total_less_their_sizes() {
    // Arrange
    let sim = tss_fakefs::generate(&Shape::new(22, 2_000));
    let (mut tree, of) = scan(&sim, 22);
    let (&_, &dir) = of
        .iter()
        .filter(|&(_, &d)| tree.file_count(d) >= 5)
        .find(|&(_, &d)| tree.files(d).iter().all(|f| !f.flags.contains(FileFlags::HARD_LINKED)))
        .expect("a folder of five files or more, none with other names");
    let files = tree.files(dir);
    let names_before: Vec<Vec<u8>> = files.iter().map(|f| f.name.to_vec()).collect();
    let (one, three) = (&files[1], &files[3]);
    let gone = one.allocated + three.allocated;
    let above: Vec<(DirId, Totals)> = std::iter::successors(Some(dir), |&d| tree.parent(d))
        .map(|d| (d, tree.totals(d)))
        .collect();

    // Act
    let removed = tree.remove_files(dir, &[1, 3]);

    // Assert: the others, in their order; every folder above smaller by
    // their sizes and two items; the moved files still found by the index.
    assert!(removed);
    let after: Vec<Vec<u8>> = tree.files(dir).iter().map(|f| f.name.to_vec()).collect();
    let mut want = names_before.clone();
    want.remove(3);
    want.remove(1);
    assert_eq!(after, want);
    for (d, before) in above {
        let now = tree.totals(d);
        assert_eq!(
            (now.allocated, now.items),
            (before.allocated - gone, before.items - 2),
            "{d:?}"
        );
    }
    let r = tree.dirs[dir.index()];
    for i in r.files_start..r.files_start + r.files_len {
        assert_eq!(tree.dir_of_file(i), Some(dir));
    }
}

/// A file as a view reads it: its name, sizes and time.
pub(crate) type Read = (Vec<u8>, u64, u64, i64);

/// Everything a view reads of the tree: each folder's path, totals, flags
/// and files in order.
pub(crate) fn readable(tree: &Tree) -> Vec<(Vec<u8>, Totals, DirFlags, Vec<Read>)> {
    let mut out = Vec::new();
    let mut stack = vec![DirId::ROOT];
    while let Some(d) = stack.pop() {
        let mut kids: Vec<DirId> = tree.children(d).collect();
        kids.sort_by_key(|&k| tree.name(k).to_vec());
        stack.extend(kids);
        let files = tree
            .files(d)
            .iter()
            .map(|f| (f.name.to_vec(), f.allocated, f.apparent, f.mtime))
            .collect();
        out.push((tree.path(d), tree.totals(d), tree.flags(d), files));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn folders_sorted_elsewhere_and_put_in_later_read_exactly_as_folders_closed_at_once() {
    for seed in 0..8 {
        // Arrange: the same scan twice; in the second, every folder's files
        // are sorted aside and put in at a random later message.
        let sim = tss_fakefs::generate(&Shape::new(seed, 4_000));
        let (inline, _) = scan(&sim, seed);
        let scan = Scan::new(
            MemFs::new(Arc::new(sim.clone())),
            PathBuf::from("/"),
            ScanOptions::default(),
        );
        let mut tree: Option<Tree> = None;
        let mut sorting: Vec<Sorting> = Vec::new();
        let mut rng = tss_fakefs::Rng::new(seed);

        // Act
        run_scan(&scan, 1 + (seed % 4) as usize, seed, |m| {
            let t = tree.get_or_insert_with(|| match &m {
                Message::Root { entry, .. } => Tree::new(b"root", entry),
                _ => panic!("the root comes first"),
            });
            match m {
                Message::Chunk { dir, batch, subdirs } => t.apply_chunk(dir, &batch, &subdirs),
                Message::Close { dir, status } => sorting.extend(t.begin_close(dir, status, 20)),
                _ => {}
            }
            // A sort finishes now and then, in no particular order; while
            // one runs, its folder still reads as being listed.
            while !sorting.is_empty() && rng.chance(0.4) {
                let s = sorting.swap_remove(rng.range(0, sorting.len() as u64) as usize);
                assert!(!t.flags(s.dir()).contains(DirFlags::LISTED));
                assert_eq!(t.file_count(s.dir()), t.files(s.dir()).len());
                t.end_close(s.sort());
            }
        });
        let mut tree = tree.expect("the root opened");
        for s in sorting {
            tree.end_close(s.sort());
        }
        tree.finish();

        // Assert
        assert_eq!(readable(&tree), readable(&inline), "seed {seed}");
        for dir in std::iter::successors(Some(vec![DirId::ROOT]), |level| {
            let next: Vec<DirId> = level.iter().flat_map(|&d| tree.children(d)).collect();
            (!next.is_empty()).then_some(next)
        })
        .flatten()
        {
            let r = &tree.dirs[dir.index()];
            for i in r.files_start..r.files_start + r.files_len {
                assert_eq!(tree.dir_of_file(i), Some(dir), "seed {seed}: file {i}");
            }
        }
    }
}

#[test]
fn a_folders_own_size_alone_is_what_the_whole_tree_s_reckoning_gives_hard_links_and_all() {
    let mut linked = 0;
    for seed in 0..8 {
        // Arrange
        let sim = tss_fakefs::generate(&Shape::new(seed, 2_000));
        linked += sim
            .ids()
            .filter(|&e| matches!(sim.entry(e).kind, Kind::HardLink(_)))
            .count();
        let (tree, _) = scan(&sim, seed);

        // Act
        let all = tree.own_sizes();

        // Assert
        let mut stack = vec![DirId::ROOT];
        while let Some(d) = stack.pop() {
            stack.extend(tree.children(d));
            assert_eq!(
                (tree.own_of(d), tree.own_counted(d)),
                (all[d.index()], all[d.index()]),
                "seed {seed}: {}",
                tree.path(d).escape_ascii()
            );
        }
    }
    assert!(linked > 0, "the seeds had hard links");
}

/// Scans `sim` as [`scan`] does, folding, as each folder closes, one
/// finished folder of every `every` that close, and compacting now and then.
fn scan_folding(sim: &tss_fakefs::Tree, seed: u64, every: usize) -> (Tree, usize) {
    let scan = Scan::new(
        MemFs::new(Arc::new(sim.clone())),
        PathBuf::from("/"),
        ScanOptions::default(),
    );
    let mut tree: Option<Tree> = None;
    let (mut closed, mut folded) = (0usize, 0usize);
    let mut finished: Vec<DirId> = Vec::new();
    run_scan(&scan, 1 + (seed % 4) as usize, seed, |m| match m {
        Message::Root { entry, .. } => tree = Some(Tree::new(b"root", &entry)),
        Message::Chunk { dir, batch, subdirs } => tree.as_mut().expect("the root").apply_chunk(dir, &batch, &subdirs),
        Message::Close { dir, status } => {
            let t = tree.as_mut().expect("the root");
            t.close_dir(dir, status);
            finished.push(dir);
            closed += 1;
            if closed.is_multiple_of(every) {
                // The oldest folder that is finished, whole.
                if let Some(i) = finished
                    .iter()
                    .position(|&d| !t.flags(d).contains(DirFlags::SCANNING) && d != DirId::ROOT)
                    && t.fold(finished.remove(i))
                {
                    folded += 1;
                }
                if folded.is_multiple_of(5) {
                    t.compact();
                }
            }
        }
        Message::Stalled { .. } | Message::Resumed { .. } | Message::Total { .. } => {}
    });
    let mut tree = tree.expect("the root opened");
    tree.finish();
    (tree, folded)
}

#[test]
fn folding_during_the_scan_keeps_every_total_exact_hard_links_across_folders_and_all() {
    let (mut linked, mut folded) = (0, 0);
    for seed in 0..10 {
        // Arrange
        let sim = tss_fakefs::generate(&Shape::new(seed, 3_000));
        linked += sim
            .ids()
            .filter(|&e| matches!(sim.entry(e).kind, Kind::HardLink(_)))
            .count();
        let (whole, _) = scan(&sim, seed);

        // Act
        let (tree, n) = scan_folding(&sim, seed, 7);
        folded += n;

        // Assert: every folder still there, folded or not, has the totals
        // of the scan that kept everything; and those not folded, its files.
        let want = by_path(&whole);
        let mut stack = vec![DirId::ROOT];
        while let Some(d) = stack.pop() {
            stack.extend(tree.children(d));
            let path = tree.path(d);
            let w = &want[&path];
            assert_eq!(tree.totals(d), w.0, "seed {seed}: {}", path.escape_ascii());
            if !tree.flags(d).contains(DirFlags::FOLDED) {
                let names = |t: &Tree, x: DirId| -> Vec<Vec<u8>> {
                    let mut n: Vec<Vec<u8>> = t.files(x).iter().map(|f| f.name.to_vec()).collect();
                    n.sort();
                    n
                };
                let in_whole = whole.children(DirId::ROOT).count() > 0;
                assert!(in_whole);
                let original = {
                    let mut at = DirId::ROOT;
                    for part in path.split(|&b| b == tss_scan::names::SEPARATOR[0]).skip(1) {
                        at = whole
                            .children(at)
                            .find(|&c| whole.name(c) == part)
                            .expect("in the whole scan");
                    }
                    at
                };
                assert_eq!(
                    names(&tree, d),
                    names(&whole, original),
                    "seed {seed}: {}",
                    path.escape_ascii()
                );
            }
        }
    }
    assert!(linked > 0 && folded > 20, "{linked} hard links, {folded} folds");
}

#[test]
fn compacting_after_folding_frees_memory_and_leaves_every_folders_files_as_they_were() {
    // Arrange: a scanned tree, a third of the root's folders folded.
    let sim = tss_fakefs::generate(&Shape::new(3, 20_000));
    let (mut tree, _) = scan(&sim, 3);
    let before = tree.memory();
    let tops: Vec<DirId> = tree.children(DirId::ROOT).collect();
    for &d in tops.iter().step_by(3) {
        tree.fold(d);
    }
    let kept = readable(&tree);
    let dead = tree.dead_files();

    // Act
    let compacted = tree.compact();

    // Assert
    assert!(compacted);
    assert!(dead > 0, "folding left records behind");
    assert_eq!(tree.dead_files(), 0);
    assert!(tree.memory() < before, "{} then {}", before, tree.memory());
    assert_eq!(readable(&tree), kept);
}

#[test]
fn an_arena_compacted_on_a_clone_taken_in_after_changes_leaves_every_folders_files_as_they_are_and_frees_the_rest() {
    // Arrange: a scanned tree, a third of the root's folders folded, and
    // its arena compacted on a clone.
    let sim = tss_fakefs::generate(&Shape::new(5, 20_000));
    let (mut tree, ids) = scan(&sim, 5);
    let entry_of: HashMap<DirId, EntryId> = ids.iter().map(|(&e, &d)| (d, e)).collect();
    let tops: Vec<DirId> = tree.children(DirId::ROOT).collect();
    for &d in tops.iter().step_by(3) {
        tree.fold(d);
    }
    let arena = tree.file_arena_len();
    let compacted = tree.share().compacted().expect("nothing being sorted");

    // Act: folders read again, a file and a folder taken out, another
    // folded, then the compacted arena taken in.
    let folders = tree.top_down(DirId::ROOT);
    for &d in folders.iter().skip(1).step_by(7) {
        if tree.is_live(d) && !tree.flags(d).contains(DirFlags::FOLDED) {
            let fs = MemFs::new(Arc::new(sim.clone())).rooted_at(entry_of[&d]);
            let (own, batch) = tss_scan::listing(&fs, std::path::Path::new("x")).expect("listed");
            tree.relist(d, &own, &batch).expect("read again");
        }
    }
    let one_name = |tree: &Tree, d: DirId| {
        tree.files(d)
            .iter()
            .position(|f| !f.flags.contains(FileFlags::HARD_LINKED))
    };
    let (d, place) = folders
        .iter()
        .find_map(|&d| Some((d, one_name(&tree, d)? as u32)))
        .expect("a file of one name");
    assert!(tree.remove_files(d, &[place]));
    let live: Vec<DirId> = tree.top_down(DirId::ROOT).into_iter().skip(1).collect();
    tree.detach(live[live.len() / 2]);
    let unfolded = tree.top_down(DirId::ROOT).into_iter().skip(1).find(|&d| tree.fold(d));
    let before = readable(&tree);
    let taken = tree.put_compacted(compacted);

    // Assert
    assert!(taken && unfolded.is_some());
    assert_eq!(readable(&tree), before);
    assert_eq!(tree.dead_files(), tree.dead_files_counted());
    assert!(tree.file_arena_len() < arena, "{arena} then {}", tree.file_arena_len());
}

#[test]
fn a_folder_read_again_as_its_own_entry_grows_and_shrinks_keeps_its_own_size_and_moves_every_total_above() {
    // Arrange: a folder with hard-linked files below its parent, and its
    // listing.
    let sim = tss_fakefs::generate(&Shape::new(9, 12_000));
    let (mut tree, ids) = scan(&sim, 9);
    let entry_of: HashMap<DirId, EntryId> = ids.iter().map(|(&e, &d)| (d, e)).collect();
    let dir = tree
        .hard_links()
        .iter()
        .flat_map(|l| l.dirs.clone())
        .find(|&d| d != DirId::ROOT && tree.parent(d) != Some(DirId::ROOT))
        .expect("a folder holding a name of a file with several");
    let fs = MemFs::new(Arc::new(sim.clone())).rooted_at(entry_of[&dir]);
    let (mut own, batch) = tss_scan::listing(&fs, std::path::Path::new("x")).expect("listed");
    let before = tree.totals(DirId::ROOT).allocated;

    // Act and assert: its own entry read again bigger, then smaller.
    for size in [own.allocated + 40_960, own.allocated + 4_096] {
        own.allocated = size;
        tree.relist(dir, &own, &batch).expect("read again");
        assert_eq!(tree.own_of(dir), tree.own_counted(dir), "kept as worked out");
        assert_eq!(tree.own_of(dir).0, size);
    }
    assert_eq!(tree.totals(DirId::ROOT).allocated, before + 4_096);
}

#[test]
fn relist_rejects_special_dirs_detects_replaced_inode_and_handles_root_hard_links() {
    // Arrange: root with hard-linked files + subdirs of every special state.
    let dir_entry = |inode: u64| RawEntry {
        kind: tss_scan::EntryKind::Dir,
        flags: tss_scan::EntryFlags::STATTED,
        inode,
        device: 1,
        allocated: 4096,
        apparent: 64,
        ..RawEntry::default()
    };
    let file_entry = |inode: u64, links: u32, alloc: u64| RawEntry {
        kind: tss_scan::EntryKind::File,
        flags: tss_scan::EntryFlags::STATTED,
        links,
        inode,
        device: 1,
        allocated: alloc,
        apparent: alloc,
        mtime: 100,
        ..RawEntry::default()
    };

    let mut tree = Tree::new(b"root", &dir_entry(1));
    let mut root_batch = EntryBatch::default();
    root_batch.push(b"hl_root", file_entry(500, 2, 8192));
    root_batch.push(b"sub_normal", dir_entry(10));
    root_batch.push(b"sub_folded", dir_entry(11));
    root_batch.push(b"sub_otherfs", dir_entry(12));
    root_batch.push(b"sub_excluded", dir_entry(13));
    root_batch.push(b"sub_firmlink", dir_entry(14));
    root_batch.push(b"sub_unreadable", dir_entry(15));
    let sub_ids = [DirId(1), DirId(2), DirId(3), DirId(4), DirId(5), DirId(6)];
    tree.apply_chunk(DirId::ROOT, &root_batch, &sub_ids);

    // Put the second hard link inside sub_normal, and a file inside sub_folded.
    let mut normal_batch = EntryBatch::default();
    normal_batch.push(b"hl_sub", file_entry(500, 2, 8192));
    tree.apply_chunk(DirId(1), &normal_batch, &[]);
    tree.close_dir(DirId(1), DirStatus::Listed);

    let mut folded_batch = EntryBatch::default();
    folded_batch.push(b"inner", file_entry(501, 1, 4096));
    tree.apply_chunk(DirId(2), &folded_batch, &[]);
    tree.close_dir(DirId(2), DirStatus::Listed);
    tree.close_dir(DirId(3), DirStatus::OtherFs);
    tree.close_dir(DirId(4), DirStatus::Excluded);
    tree.close_dir(DirId(5), DirStatus::Firmlink);
    tree.close_dir(
        DirId(6),
        DirStatus::Unreadable {
            error: 13,
            operation: Operation::Open,
        },
    );
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    tree.finish();
    assert!(tree.fold(DirId(2)));

    // Act & Assert 1: special dirs must be rejected by relist.
    let empty = EntryBatch::default();
    for blocked in [DirId(2), DirId(3), DirId(4), DirId(5), DirId(6)] {
        assert!(
            tree.relist(blocked, &dir_entry(11), &empty).is_none(),
            "relist must reject special dir {blocked:?}"
        );
    }

    // Act & Assert 2: relist DirId::ROOT removing hl_root, replacing sub_normal's inode,
    // and keeping the other subdirs.
    let mut new_root_batch = EntryBatch::default();
    new_root_batch.push(b"plain", file_entry(600, 1, 4096));
    new_root_batch.push(b"sub_normal", dir_entry(999)); // different inode!
    new_root_batch.push(b"sub_folded", dir_entry(11));
    new_root_batch.push(b"sub_otherfs", dir_entry(12));
    new_root_batch.push(b"sub_excluded", dir_entry(13));
    new_root_batch.push(b"sub_firmlink", dir_entry(14));
    new_root_batch.push(b"sub_unreadable", dir_entry(15));
    let relisted = tree
        .relist(DirId::ROOT, &dir_entry(1), &new_root_batch)
        .expect("relist on ROOT with hard links must succeed");
    assert_eq!(relisted.gone, vec![DirId(1)]);
    assert_eq!(relisted.new.len(), 1);
    assert_eq!(relisted.new[0].0, b"sub_normal");
    // hl_sub is still inside DirId(1), so ROOT still includes 8192 for hl_sub + 4096 for plain!
    // After detaching DirId(1), hl_sub disappears cleanly too.
    tree.detach(DirId(1));
    tree.finish();
    // Remaining: 7 dirs' own (root + 5 remaining subdirs = 6 * 4096) + plain (4096) + sub_folded/inner (4096) = 32768.
    assert_eq!(tree.totals(DirId::ROOT).allocated, 6 * 4096 + 4096 + 4096);
    assert!(tree.hard_links().is_empty());
    assert!(!tree.is_live(DirId(1)));
    // Snapshot roundtrip verifies check_totals() passes with zero negative own_sizes!
    let s = tree.to_sections().expect("sections");
    let _ = Tree::from_sections(&s).expect("valid tree after root hard-link relist");
}

#[test]
fn remove_files_deduplicates_places_and_detached_dirs_leave_storage_order_and_dir_of_file() {
    // Arrange
    let dir_entry = |inode: u64| RawEntry {
        kind: tss_scan::EntryKind::Dir,
        flags: tss_scan::EntryFlags::STATTED,
        inode,
        device: 1,
        ..RawEntry::default()
    };
    let file_entry = |inode: u64, alloc: u64| RawEntry {
        kind: tss_scan::EntryKind::File,
        flags: tss_scan::EntryFlags::STATTED,
        links: 1,
        inode,
        device: 1,
        allocated: alloc,
        apparent: alloc,
        ..RawEntry::default()
    };
    let mut tree = Tree::new(b"root", &dir_entry(1));
    let mut b = EntryBatch::default();
    b.push(b"a", file_entry(2, 4096));
    b.push(b"b", file_entry(3, 8192));
    b.push(b"sub", dir_entry(4));
    tree.apply_chunk(DirId::ROOT, &b, &[DirId(1)]);
    let mut sb = EntryBatch::default();
    sb.push(b"c", file_entry(5, 4096));
    tree.apply_chunk(DirId(1), &sb, &[]);
    tree.close_dir(DirId(1), DirStatus::Listed);
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    tree.finish();

    // Act: pass duplicate index [0, 0] (place 0 is the 8192-byte file b).
    assert!(tree.remove_files(DirId::ROOT, &[0, 0]));
    assert_eq!(tree.file_count(DirId::ROOT), 1);
    assert_eq!(tree.totals(DirId::ROOT).allocated, 4096 + 4096);

    // Detach DirId(1) and verify dir_of_file / in_storage_order no longer return it.
    let sub_arena_idx = 0u32; // DirId(1) closed first so its file is at arena index 0.
    assert_eq!(tree.dir_of_file(sub_arena_idx), Some(DirId(1)));
    tree.detach(DirId(1));
    assert_eq!(tree.dir_of_file(sub_arena_idx), None);
    assert!(!tree.in_storage_order().any(|d| d == DirId(1)));
}

#[test]
fn a_clone_stays_as_it_was_while_the_tree_it_came_from_changes() {
    // Arrange: a scanned tree, and a clone of it.
    let sim = tss_fakefs::generate(&tss_fakefs::Shape::new(3, 6_000));
    let (mut tree, _) = scan(&sim, 3);
    let clone = tree.share();
    let before = by_path(&clone);
    let folder = tree
        .top_down(DirId::ROOT)
        .into_iter()
        .find(|&d| d != DirId::ROOT && tree.file_count(d) > 0 && tree.children(d).next().is_none())
        .expect("a folder of files");
    let names: Vec<Vec<u8>> = tree.files(folder).iter().map(|f| f.name.to_vec()).collect();

    // Act: the tree loses the folder, and folds another.
    tree.detach(folder);
    tree.finish();
    let other = tree
        .top_down(DirId::ROOT)
        .into_iter()
        .find(|&d| d != DirId::ROOT && tree.children(d).next().is_some())
        .expect("a folder of folders");
    assert!(tree.fold(other));
    tree.compact();

    // Assert: the clone still has every folder, file and name it had.
    assert_eq!(by_path(&clone), before);
    let kept: Vec<Vec<u8>> = clone.files(folder).iter().map(|f| f.name.to_vec()).collect();
    assert_eq!(kept, names);
    assert!(clone.is_live(folder) && !tree.is_live(folder));
}

#[test]
fn a_tree_can_go_to_another_thread_and_be_read_there() {
    // Arrange
    const fn send_and_sync<T: Send + Sync>() {}
    send_and_sync::<Tree>();
    let sim = tss_fakefs::generate(&tss_fakefs::Shape::new(4, 3_000));
    let (mut tree, _) = scan(&sim, 4);
    let here = by_path(&tree);

    // Act
    let there = std::thread::spawn({
        let clone = tree.share();
        move || by_path(&clone)
    })
    .join()
    .expect("read on another thread");

    // Assert
    assert_eq!(there, here);
}

#[test]
fn what_each_folder_shares_and_the_records_none_holds_stay_as_a_fresh_count_gives_through_folders_read_again_taken_out_and_folded()
 {
    // Arrange: a tree with files named in several folders.
    let sim = tss_fakefs::generate(&Shape::new(9, 12_000));
    let (mut tree, ids) = scan(&sim, 9);
    let entry_of: HashMap<DirId, EntryId> = ids.iter().map(|(&e, &d)| (d, e)).collect();
    let mut holding: Vec<DirId> = tree.hard_links().iter().flat_map(|l| l.dirs.clone()).collect();
    holding.sort_unstable();
    holding.dedup();
    holding.retain(|&d| d != DirId::ROOT);
    assert!(holding.len() >= 4, "the generated tree has files with several names");
    let check = |tree: &mut Tree, what: &str| {
        let mut fresh = tree.share();
        fresh.finish();
        for d in tree.top_down(DirId::ROOT) {
            assert_eq!(tree.shared(d), fresh.shared(d), "{d:?} after {what}");
        }
        assert_eq!(tree.held, fresh.held, "each file's names in each folder after {what}");
        assert_eq!(
            tree.dead_files(),
            tree.dead_files_counted(),
            "records none holds after {what}"
        );
    };

    // Act and assert, a change at a time: each folder holding a name read
    // again as it is, then some taken out, and one folded.
    for &d in &holding {
        if !tree.is_live(d) {
            continue;
        }
        let fs = MemFs::new(Arc::new(sim.clone())).rooted_at(entry_of[&d]);
        let (own, batch) = tss_scan::listing(&fs, std::path::Path::new("x")).expect("listed");
        tree.relist(d, &own, &batch).expect("read again");
        check(&mut tree, "reading a folder again");
    }
    for &d in holding.iter().step_by(3) {
        if tree.is_live(d) && tree.parent(d).is_some() {
            tree.detach(d);
            check(&mut tree, "taking a folder out");
        }
    }
    let with_files = tree
        .top_down(DirId::ROOT)
        .into_iter()
        .find(|&d| tree.files(d).iter().any(|f| !f.flags.contains(FileFlags::HARD_LINKED)))
        .expect("a folder with a file of one name");
    let place = tree
        .files(with_files)
        .iter()
        .position(|f| !f.flags.contains(FileFlags::HARD_LINKED))
        .expect("one") as u32;
    assert!(tree.remove_files(with_files, &[place]));
    check(&mut tree, "taking a file out");
    let folded = holding
        .iter()
        .filter_map(|&d| tree.parent(d))
        .find(|&p| p != DirId::ROOT && tree.is_live(p))
        .expect("a folder above a name");
    assert!(tree.fold(folded));
    check(&mut tree, "folding");
}

#[test]
fn what_each_folder_shares_is_kept_through_a_scan_as_a_fresh_count_gives() {
    for seed in 0..6 {
        // Arrange
        let sim = tss_fakefs::generate(&Shape::new(seed, 6_000));

        // Act: the tree as the scan built it, name by name.
        let (mut tree, _) = scan_kept(&sim, seed);
        let mut fresh = tree.share();
        fresh.finish();

        // Assert
        for d in tree.top_down(DirId::ROOT) {
            assert_eq!(tree.shared(d), fresh.shared(d), "seed {seed}: {d:?}");
        }
        assert_eq!(tree.held, fresh.held, "seed {seed}");
        assert_eq!(tree.hard_linked(), fresh.hard_linked(), "seed {seed}");
    }
}

#[test]
fn files_of_many_names_some_in_one_folder_keep_every_total_and_share_exact_through_reading_again_taking_out_and_folding()
 {
    // Arrange: `l` has 40 names: 10 in a/a1/a11, 10 in a/a2, 10 in b/b1, 5
    // in a and 5 in the root; `m` has 3, in a/a1/a11, a/a2 and b/b1. Each
    // folder has a file of one name too.
    let dir = RawEntry {
        kind: EntryKind::Dir,
        flags: EntryFlags::STATTED,
        device: 1,
        ..RawEntry::default()
    };
    let linked = |inode: u64, links: u32, allocated: u64| RawEntry {
        kind: EntryKind::File,
        flags: EntryFlags::STATTED,
        allocated,
        apparent: allocated,
        inode,
        links,
        device: 1,
        ..RawEntry::default()
    };
    let (l, m, plain) = (linked(1, 40, 1 << 20), linked(2, 3, 1 << 12), linked(0, 1, 100));
    let listing = |folders: &[&str], l_names: usize, m_name: bool, own: u64| {
        let mut batch = EntryBatch::default();
        for f in folders {
            batch.push(f.as_bytes(), dir);
        }
        for i in 0..l_names {
            batch.push(format!("l{i}").as_bytes(), l);
        }
        if m_name {
            batch.push(b"m", m);
        }
        batch.push(
            b"plain",
            RawEntry {
                inode: 100 + own,
                ..plain
            },
        );
        batch
    };
    let ids = DirIds::default();
    let mut tree = Tree::new(b"root", &dir);
    let [a, b, a1, a2, b1, a11] = std::array::from_fn(|_| ids.next());
    tree.apply_chunk(DirId::ROOT, &listing(&["a", "b"], 5, false, 0), &[a, b]);
    tree.apply_chunk(a, &listing(&["a1", "a2"], 5, false, 1), &[a1, a2]);
    tree.apply_chunk(b, &listing(&["b1"], 0, false, 2), &[b1]);
    tree.apply_chunk(a1, &listing(&["a11"], 0, false, 3), &[a11]);
    tree.apply_chunk(a2, &listing(&[], 10, true, 4), &[]);
    tree.apply_chunk(b1, &listing(&[], 10, true, 5), &[]);
    tree.apply_chunk(a11, &listing(&[], 10, true, 6), &[]);
    for d in [a11, a1, a2, b1, a, b, DirId::ROOT] {
        tree.close_dir(d, DirStatus::Listed);
    }
    // What a folder holds, worked out from its files and the names seen:
    // each file once, however many of its names are below.
    let reckoned = |tree: &Tree, d: DirId| -> u64 {
        let below = tree.top_down(d);
        let plain: u64 = below
            .iter()
            .flat_map(|&x| tree.files(x))
            .filter(|f| !f.flags.contains(FileFlags::HARD_LINKED))
            .map(|f| f.allocated)
            .sum();
        let linked: u64 = tree
            .hard_links()
            .iter()
            .filter(|h| h.dirs.iter().any(|&n| below.contains(&n)))
            .map(|h| h.allocated)
            .sum();
        plain + linked
    };
    let check = |tree: &mut Tree, what: &str, totals: bool| {
        let mut fresh = tree.share();
        fresh.finish();
        for d in tree.top_down(DirId::ROOT) {
            if totals {
                assert_eq!(tree.totals(d).allocated, reckoned(tree, d), "{d:?} after {what}");
            }
            assert_eq!(tree.shared(d), fresh.shared(d), "{d:?} after {what}");
        }
        assert_eq!(tree.held, fresh.held, "each file's names in each folder after {what}");
    };
    check(&mut tree, "the scan", true);
    assert_eq!(tree.held.len(), 2, "both files' names are counted");

    // Act and assert, a change at a time: a/a1/a11 read again with half
    // its names of `l` and none of `m`; then a/a2 taken out, which leaves
    // `m` one name; then `a` folded.
    tree.relist(a11, &dir, &listing(&[], 5, false, 6)).expect("read again");
    check(&mut tree, "reading a folder again", true);
    tree.detach(a2);
    check(&mut tree, "taking a folder out", true);
    assert_eq!(tree.held.len(), 1, "`m` has one name left: too few to count");
    let before = tree.totals(DirId::ROOT);
    assert!(tree.fold(a));
    check(&mut tree, "folding", false);
    assert_eq!(tree.totals(DirId::ROOT), before);
}

#[test]
fn a_folder_isnt_folded_while_the_files_of_one_in_it_are_sorted_aside_and_one_taken_out_takes_them_with_it() {
    // Arrange: root/a/w, w holding three files, read again and handed out
    // to be sorted.
    let dir = |inode| RawEntry {
        kind: EntryKind::Dir,
        flags: EntryFlags::STATTED,
        inode,
        device: 1,
        ..RawEntry::default()
    };
    let mut files = EntryBatch::default();
    for i in 1..=3u64 {
        files.push(
            format!("f{i}").as_bytes(),
            RawEntry {
                kind: EntryKind::File,
                flags: EntryFlags::STATTED,
                allocated: i * 4096,
                apparent: i * 4096,
                inode: 10 + i,
                links: 1,
                device: 1,
                ..RawEntry::default()
            },
        );
    }
    let (a, w) = (DirId(1), DirId(2));
    let mut tree = Tree::new(b"root", &dir(1));
    for (holder, name, inode, id) in [(DirId::ROOT, "a", 2, a), (a, "w", 3, w)] {
        let mut batch = EntryBatch::default();
        batch.push(name.as_bytes(), dir(inode));
        tree.apply_chunk(holder, &batch, &[id]);
    }
    tree.apply_chunk(w, &files, &[]);
    for d in [w, a, DirId::ROOT] {
        tree.close_dir(d, DirStatus::Listed);
    }
    let read_again = |tree: &mut Tree| {
        let (_, sorting) = tree
            .relist_aside(w, &dir(3), Staged::of(&files), 1)
            .expect("read again");
        sorting.expect("to be sorted aside")
    };

    // Act: `a` folded before the files are in, and after.
    let sorting = read_again(&mut tree);
    let folded_early = tree.fold(a);
    let whole_early = (tree.is_whole(), tree.to_sections().is_some());
    tree.end_close(sorting.sort());
    let whole = (tree.is_whole(), tree.to_sections().is_some());
    let totals = (tree.totals(DirId::ROOT), tree.dead_files(), tree.dead_files_counted());

    // Assert: nor can it be saved until they are in.
    assert!(!folded_early);
    assert_eq!((whole_early, whole), ((false, false), (true, true)));
    assert_eq!((totals.0.items, totals.1), (5, totals.2));
    assert_eq!(tree.file_count(w), 3);

    // Act: `a` taken out before the files are in.
    let sorting = read_again(&mut tree);
    tree.detach(a);
    tree.end_close(sorting.sort());

    // Assert: none of them counted, nor kept.
    assert_eq!(tree.totals(DirId::ROOT).items, 0);
    assert_eq!(tree.dead_files(), tree.dead_files_counted());
    assert!(tree.compact());
    assert_eq!(tree.dead_files(), 0);
}

#[test]
fn files_of_several_names_taken_to_look_for_the_rest_of_them_and_given_back_are_there_to_take_again() {
    // Arrange: a scanned tree with hard links in it.
    let sim = tss_fakefs::generate(&Shape::new(5, 3_000));
    let (mut tree, _) = scan(&sim, 5);
    let scanned = tree.met().len();
    assert!(scanned > 0, "no hard links, so this tests nothing");

    // Act
    let taken = tree.take_met();
    let left = tree.met().len();
    tree.give_back_met(taken);

    // Assert
    assert_eq!((left, tree.met().len()), (0, scanned));
}

#[test]
fn a_file_named_in_thousands_of_folders_costs_each_name_the_folders_above_it_not_every_name_before_it() {
    // Arrange: one file with 2,000 names, one in each of 2,000 folders, 100
    // under each of 20 under `t`; the scan has named every folder.
    const NAMES: usize = 2_000;
    let file = RawEntry {
        kind: EntryKind::File,
        flags: EntryFlags::STATTED,
        allocated: 4096,
        apparent: 4000,
        inode: 7,
        links: NAMES as u32,
        device: 1,
        ..RawEntry::default()
    };
    let dir = RawEntry {
        kind: EntryKind::Dir,
        flags: EntryFlags::STATTED,
        device: 1,
        ..RawEntry::default()
    };
    let folders = |n: usize, prefix: &str| {
        let mut batch = EntryBatch::default();
        for i in 0..n {
            batch.push(format!("{prefix}{i}").as_bytes(), dir);
        }
        batch
    };
    let ids = DirIds::default();
    let mut tree = Tree::new(b"root", &dir);
    let t = ids.next();
    tree.apply_chunk(DirId::ROOT, &folders(1, "t"), &[t]);
    let groups: Vec<DirId> = (0..20).map(|_| ids.next()).collect();
    tree.apply_chunk(t, &folders(20, "g"), &groups);
    let mut holding = Vec::new();
    for &g in &groups {
        let inside: Vec<DirId> = (0..NAMES / 20).map(|_| ids.next()).collect();
        tree.apply_chunk(g, &folders(NAMES / 20, "f"), &inside);
        holding.extend(inside);
    }

    // Act: the names arrive a folder at a time, as a scan brings them.
    count::reset();
    for &f in &holding {
        let mut batch = EntryBatch::default();
        batch.push(b"same", file);
        tree.apply_chunk(f, &batch, &[]);
        tree.close_dir(f, DirStatus::Listed);
    }
    let visits = count::visits();
    for d in groups.iter().chain([&t, &DirId::ROOT]) {
        tree.close_dir(*d, DirStatus::Listed);
    }

    // Assert: each name cost about the four folders at and above it; every
    // folder counts the file once; and what each shares is what a fresh
    // count gives: all but `t` and the root, which hold every name.
    assert!(
        visits <= (NAMES * 16) as u64,
        "{visits} records visited for {NAMES} names"
    );
    let mut fresh = tree.share();
    fresh.finish();
    for d in tree.top_down(DirId::ROOT) {
        assert_eq!(
            (tree.totals(d).allocated, tree.totals(d).apparent),
            (4096, 4000),
            "{d:?}"
        );
        assert_eq!(tree.shared(d), fresh.shared(d), "{d:?}");
    }
    assert_eq!(
        (tree.shared(t), tree.shared(DirId::ROOT), tree.shared(groups[0])),
        (0, 0, 4096)
    );
    assert_eq!(tree.held, fresh.held);
    assert_eq!(tree.hard_linked(), (1, NAMES));
}

#[test]
fn a_folder_of_files_with_other_names_read_again_with_a_few_changed_costs_those_and_keeps_every_total_exact() {
    // Arrange: `w` holds 2,000 files each with a second name in `t`, and
    // 50 files of one name; the listing read again has one name renamed,
    // one gone, one file new with another name, a second name here for
    // one, and a file of one name grown.
    const TWINS: u64 = 2_000;
    let dir = RawEntry {
        kind: EntryKind::Dir,
        flags: EntryFlags::STATTED,
        device: 1,
        ..RawEntry::default()
    };
    let file = |inode: u64, links: u32, size: u64| RawEntry {
        kind: EntryKind::File,
        flags: EntryFlags::STATTED,
        allocated: size,
        apparent: size,
        inode,
        links,
        device: 1,
        ..RawEntry::default()
    };
    let twins = |skip: &[u64]| {
        let mut batch = EntryBatch::default();
        for i in (0..TWINS).filter(|i| !skip.contains(i)) {
            batch.push(format!("twin-{i}").as_bytes(), file(1_000 + i, 2, 4_096));
        }
        batch
    };
    let mut before = twins(&[]);
    for i in 0..50 {
        before.push(format!("one-{i}").as_bytes(), file(9_000 + i, 1, 512));
    }
    let mut after = twins(&[6, 7]);
    after.push(b"renamed-6", file(1_006, 2, 4_096));
    after.push(b"twin-5-again", file(1_005, 2, 4_096));
    after.push(b"new-twin", file(50_000, 2, 8_192));
    for i in 0..50 {
        after.push(
            format!("one-{i}").as_bytes(),
            file(9_000 + i, 1, if i == 3 { 9_999 } else { 512 }),
        );
    }
    let build = |w_listing: &EntryBatch| {
        let ids = DirIds::default();
        let mut tree = Tree::new(b"root", &dir);
        let (t, w) = (ids.next(), ids.next());
        let mut top = EntryBatch::default();
        top.push(b"t", dir);
        top.push(b"w", dir);
        tree.apply_chunk(DirId::ROOT, &top, &[t, w]);
        tree.apply_chunk(t, &twins(&[]), &[]);
        tree.close_dir(t, DirStatus::Listed);
        tree.apply_chunk(w, w_listing, &[]);
        tree.close_dir(w, DirStatus::Listed);
        tree.close_dir(DirId::ROOT, DirStatus::Listed);
        tree.finish();
        (tree, w)
    };
    let (mut tree, w) = build(&before);

    // Act
    count::reset();
    tree.relist(w, &dir, &after).expect("read again");
    let visits = count::visits();

    // Assert: the work was the folder's names looked up once, and the few
    // changed; every total, share and count of names is a fresh build's.
    assert!(visits <= TWINS + 200, "{visits} records visited");
    let (fresh, _) = build(&after);
    for d in fresh.top_down(DirId::ROOT) {
        assert_eq!(tree.totals(d), fresh.totals(d), "{d:?}");
        assert_eq!(tree.shared(d), fresh.shared(d), "{d:?}");
    }
    assert_eq!(tree.held, fresh.held);
    assert_eq!(tree.hard_linked(), fresh.hard_linked());
}

#[test]
fn folders_read_again_changed_then_as_they_were_leave_every_file_total_and_name_as_scanned() {
    // Arrange: a generated tree with hard links; listings of every third
    // folder as they are, and each changed: files grown, some gone, and a
    // new one, every other new one with a second name.
    let sim = tss_fakefs::generate(&Shape::new(9, 12_000));
    let (mut tree, ids) = scan(&sim, 9);
    let entry_of: HashMap<DirId, EntryId> = ids.iter().map(|(&e, &d)| (d, e)).collect();
    // Each folder's files in any order: one read again keeps its listing's.
    let contents = |t: &Tree| {
        let mut all = readable(t);
        for folder in &mut all {
            folder.3.sort();
        }
        all
    };
    // Each file of several names, its names' folders in any order: one
    // taken out and put back comes last.
    let links = |t: &Tree| {
        let mut links = t.hard_links();
        links.sort_by_key(|l| (l.device, l.inode));
        for l in &mut links {
            let mut names: Vec<(DirId, u64)> = l.dirs.iter().copied().zip(l.name_hashes.iter().copied()).collect();
            names.sort_unstable();
            (l.dirs, l.name_hashes) = names.into_iter().unzip();
        }
        links
    };
    let flags = |t: &Tree| -> Vec<Vec<(Vec<u8>, String)>> {
        t.top_down(DirId::ROOT)
            .into_iter()
            .map(|d| {
                let mut files: Vec<_> = t
                    .files(d)
                    .iter()
                    .map(|f| (f.name.to_vec(), format!("{:?}", f.flags)))
                    .collect();
                files.sort();
                files
            })
            .collect()
    };
    let scanned = (contents(&tree), links(&tree), flags(&tree));
    let mut listings = Vec::new();
    for (k, &d) in tree.top_down(DirId::ROOT).iter().enumerate().step_by(3) {
        let fs = MemFs::new(Arc::new(sim.clone())).rooted_at(entry_of[&d]);
        let (own, listed) = tss_scan::listing(&fs, std::path::Path::new("x")).expect("listed");
        let mut changed = EntryBatch::default();
        for (i, (name, e)) in listed.iter().enumerate() {
            let mut e = *e;
            if i % 7 == 3 && !e.is_dir() {
                continue;
            }
            if i % 5 == 1 && !e.is_dir() {
                e.allocated += 4_096;
                e.apparent += 1_000;
            }
            changed.push(name, e);
        }
        let new = RawEntry {
            kind: EntryKind::File,
            flags: tss_scan::EntryFlags::STATTED,
            inode: 9_000_000 + k as u64,
            links: 1 + (k % 2) as u32,
            device: own.device,
            allocated: 8_192,
            apparent: 5_000,
            // Older than anything scanned: a folder's newest change only goes
            // forward, and taking the file out again leaves it.
            mtime: 1_000_000_000,
            ..RawEntry::default()
        };
        changed.push(format!("new-{k}").as_bytes(), new);
        listings.push((d, own, listed, changed));
    }

    // Act: each read again changed, then each as it was.
    let mut read = 0;
    for (d, own, _, changed) in &listings {
        read += usize::from(tree.relist(*d, own, changed).is_some());
    }
    let changed = contents(&tree);
    for (d, own, listed, _) in &listings {
        tree.relist(*d, own, listed).expect("read again");
    }

    // Assert: changed in between, and then every folder's files and totals,
    // and every file of several names, as scanned.
    assert!(read > 100, "{read} folders read again");
    assert_ne!(changed, scanned.0);
    assert_eq!(contents(&tree), scanned.0);
    assert_eq!(links(&tree), scanned.1);
    assert_eq!(flags(&tree), scanned.2);
}
