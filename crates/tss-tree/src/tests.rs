use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use tss_scan::{Backend, DirIds};
use tss_sim::memfs::{MemDir, MemFs, MemListing};
use tss_sim::{EntryId, Kind, Rng, Shape};

use super::*;

/// Scans `sim` through the in-memory file system into a tree, the way
/// workers would: every open folder reads its next batch in a random
/// interleaving drawn from `seed`, and a folder that won't open or list
/// closes with its error.
fn scan(sim: &tss_sim::Tree, seed: u64) -> (Tree, HashMap<EntryId, DirId>) {
    let fs = MemFs::new(Arc::new(sim.clone()));
    let ids = DirIds::default();
    let (root, root_entry) = fs.open_root(Path::new("/")).expect("the root opens");
    let mut tree = Tree::new(b"root", &root_entry);
    let mut of: HashMap<EntryId, DirId> = HashMap::from([(EntryId::ROOT, DirId::ROOT)]);
    let mut open: Vec<(DirId, MemDir, MemListing)> = vec![(DirId::ROOT, root, fs.list(&root).expect("list"))];
    let mut r = Rng::new(seed);
    while !open.is_empty() {
        let pick = r.range(0, open.len() as u64) as usize;
        let (dir, mem, listing) = &mut open[pick];
        let (dir, mem) = (*dir, *mem);
        let mut batch = EntryBatch::default();
        let read = fs.read_batch(listing, &mut batch);
        let mut subdirs = Vec::new();
        let mut refused = Vec::new();
        let mut opened = Vec::new();
        for (name, e) in batch.iter() {
            if e.kind == EntryKind::Dir {
                let id = ids.next();
                subdirs.push(id);
                match fs.open_child(&mem, name) {
                    Ok(child) => {
                        of.insert(child.0, id);
                        opened.push((id, child));
                    }
                    Err(err) => refused.push((id, err.raw_os_error().unwrap_or(-1))),
                }
            }
        }
        tree.apply_chunk(dir, &batch, &subdirs);
        for (id, error) in refused {
            tree.close_dir(
                id,
                DirStatus::Unreadable {
                    error,
                    operation: Operation::Open,
                },
            );
        }
        for (id, child) in opened {
            open.push((id, child, fs.list(&child).expect("list")));
        }
        match read {
            Ok(true) => {}
            Ok(false) => {
                tree.close_dir(dir, DirStatus::Listed);
                open.swap_remove(open.iter().position(|o| o.0 == dir).expect("still open"));
            }
            Err(err) => {
                let error = err.raw_os_error().unwrap_or(-1);
                tree.close_dir(
                    dir,
                    DirStatus::Unreadable {
                        error,
                        operation: Operation::List,
                    },
                );
                open.swap_remove(open.iter().position(|o| o.0 == dir).expect("still open"));
            }
        }
    }
    tree.finish();
    (tree, of)
}

/// What a folder's totals must be, from the generated tree itself: every
/// visible entry below it, each file's size once however many names it has
/// there.
fn expected(sim: &tss_sim::Tree, dir: EntryId) -> (u64, u64, u64) {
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
        let sim = tss_sim::generate(&Shape::new(seed, 6_000));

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
    let sim = tss_sim::generate(&Shape::new(3, 5_000));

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
    let sim = tss_sim::generate(&Shape::new(4, 4_000));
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
        let mut got: Vec<&[u8]> = files.iter().map(|f| f.name).collect();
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
    let sim = tss_sim::generate(&Shape::new(5, 5_000));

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
    let f = tree.files(DirId::ROOT)[0];
    assert_eq!((f.apparent, f.allocated, f.mtime), (huge, 4096, -5));
    assert!(f.flags.contains(FileFlags::OVERFLOW));
    assert_eq!(tree.totals(DirId::ROOT).apparent, huge);
}

#[test]
fn every_arena_file_is_found_in_its_folder_through_the_close_order() {
    // Arrange
    let sim = tss_sim::generate(&Shape::new(6, 4_000));
    let (tree, of) = scan(&sim, 6);

    // Act and assert
    for &dir in of.values() {
        let r = &tree.dirs[dir.index()];
        for i in r.files_start..r.files_start + r.files_len {
            assert_eq!(tree.dir_of_file(i), Some(dir));
        }
    }
}
