use tss_scan::{DirStatus, EntryBatch, EntryFlags, EntryKind, RawEntry};

use super::*;

fn entry(kind: EntryKind, allocated: u64) -> RawEntry {
    RawEntry {
        kind,
        flags: EntryFlags::STATTED,
        allocated,
        apparent: allocated,
        links: 1,
        ..RawEntry::default()
    }
}

/// A root holding folder `sub` of 20 blocks and files `f0`..`f19`, file
/// `fN` taking N blocks of 512 bytes, the unit sizes on disk are kept in;
/// still being listed unless `closed`.
fn tree(closed: bool) -> Tree {
    let mut tree = Tree::new(b"root", &entry(EntryKind::Dir, 0));
    let mut batch = EntryBatch::default();
    batch.push(b"sub", entry(EntryKind::Dir, 0));
    for n in 0..20 {
        batch.push(format!("f{n}").as_bytes(), entry(EntryKind::File, n * 512));
    }
    let sub = DirId(1);
    tree.apply_chunk(DirId::ROOT, &batch, &[sub]);
    let mut inside = EntryBatch::default();
    inside.push(b"big.bin", entry(EntryKind::File, 20 * 512));
    tree.apply_chunk(sub, &inside, &[]);
    tree.close_dir(sub, DirStatus::Listed);
    if closed {
        tree.close_dir(DirId::ROOT, DirStatus::Listed);
    }
    tree
}

#[test]
fn the_largest_children_come_first_folders_and_files_alike_and_the_rest_adds_up() {
    for closed in [false, true] {
        // Arrange
        let tree = tree(closed);

        // Act
        let (shown, rest) = View::new(&tree, None, 0).largest(DirId::ROOT, 3);

        // Assert
        let names: Vec<&[u8]> = shown.iter().map(|e| &*e.name).collect();
        assert_eq!(names, [&b"sub"[..], b"f19", b"f18"], "closed: {closed}");
        assert_eq!(rest.count, 18);
        assert_eq!(rest.allocated, (0..18).map(|n| n * 512).sum::<u64>());
    }
}

#[test]
fn asking_for_more_than_there_are_leaves_no_rest() {
    // Arrange
    let tree = tree(true);

    // Act
    let (shown, rest) = View::new(&tree, None, 0).largest(DirId::ROOT, 100);

    // Assert
    assert_eq!(shown.len(), 21);
    assert_eq!(rest, Rest::default());
}

#[test]
fn a_file_keeps_its_item_when_its_folder_closes_and_its_files_are_sorted() {
    // Arrange
    let open = tree(false);
    let item = Item::file(DirId::ROOT, b"f7");

    // Act
    let before = super::entry(&open, item).map(|e| (e.name.to_vec(), e.allocated));
    let after = super::entry(&tree(true), item).map(|e| (e.name.to_vec(), e.allocated));

    // Assert
    assert_eq!(before, Some((b"f7".to_vec(), 7 * 512)));
    assert_eq!(before, after);
    assert_eq!(super::entry(&open, Item::file(DirId::ROOT, b"gone")), None);
}

#[test]
fn every_child_is_listed_once() {
    // Arrange
    let tree = tree(true);

    // Act
    let mut names: Vec<Vec<u8>> = View::new(&tree, None, 0)
        .all(DirId::ROOT)
        .iter()
        .map(|e| e.name.to_vec())
        .collect();

    // Assert
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 21);
}

#[test]
fn the_resolver_finds_what_walking_from_the_top_finds_for_every_folder_new_paths_and_ones_outside() {
    // Arrange: a generated tree, every folder's path twice over, so the
    // second time goes through folders looked through before; paths below
    // each, new to the tree, one and three deep; and two outside its top.
    let engine = crate::testing::scanned(5, 4_000);
    let tree = engine.tree().expect("a tree");
    let path_of = |d: DirId| std::path::PathBuf::from(tss_scan::names::to_os(&tree.path(d)));
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    for _ in 0..2 {
        for d in tree.top_down(DirId::ROOT) {
            paths.push(path_of(d));
            paths.push(path_of(d).join("new"));
            paths.push(path_of(d).join("new/deeper/still"));
        }
    }
    paths.push(std::path::PathBuf::from("/elsewhere/entirely"));
    paths.push(std::path::PathBuf::from("relative/path"));
    let walked = |p: &std::path::Path| p.ancestors().find_map(|a| dir_at(tree, a));

    // Act
    let mut resolver = Resolver::new(tree);
    let found: Vec<Option<DirId>> = paths.iter().map(|p| resolver.nearest(p)).collect();

    // Assert
    let want: Vec<Option<DirId>> = paths.iter().map(|p| walked(p)).collect();
    assert!(want.iter().filter(|w| w.is_some()).count() > 300, "folders to find");
    assert_eq!(found, want);
}

/// What a filter of `include` keeps of `tree`.
fn only(tree: &Tree, include: &str) -> Filtered {
    let filter = tss_filter::Filter {
        include: include.into(),
        ..tss_filter::Filter::default()
    };
    Filtered::new(tree, filter.compile(0).expect("a pattern"))
}

#[test]
fn filtered_a_big_folder_s_largest_files_are_its_largest_while_it_is_sorted_again() {
    // Arrange: a folder read again, its files smallest first, not sorted
    // yet: listed all the same.
    let mut tree = tree(true);
    let mut again = EntryBatch::default();
    again.push(b"sub", entry(EntryKind::Dir, 0));
    for n in 0..20 {
        again.push(format!("f{n}").as_bytes(), entry(EntryKind::File, n * 512));
    }
    let own = entry(EntryKind::Dir, 0);
    let (_, sorting) = tree
        .relist_aside(DirId::ROOT, &own, tss_tree::Staged::of(&again), 1)
        .expect("read again");
    assert!(sorting.is_some() && tree.flags(DirId::ROOT).contains(DirFlags::LISTED));
    let kept = only(&tree, "f?");

    // Act
    let places = View::new(&tree, Some(&kept), 1).largest_files(DirId::ROOT, 3);

    // Assert
    let names: Vec<Vec<u8>> = places
        .iter()
        .map(|&p| tree.file(DirId::ROOT, p).name.to_vec())
        .collect();
    assert_eq!(names, [b"f9", b"f8", b"f7"]);
}

#[test]
fn filtered_a_folder_s_date_is_that_of_the_newest_file_kept_in_it() {
    // Arrange: an old photo beside a new log.
    let at = |kind, mtime| RawEntry {
        mtime,
        ..entry(kind, 512)
    };
    let mut tree = Tree::new(b"root", &at(EntryKind::Dir, 1));
    let sub = DirId(1);
    let mut batch = EntryBatch::default();
    batch.push(b"sub", at(EntryKind::Dir, 1));
    tree.apply_chunk(DirId::ROOT, &batch, &[sub]);
    let mut inside = EntryBatch::default();
    inside.push(b"old.jpg", at(EntryKind::File, 1_000));
    inside.push(b"new.log", at(EntryKind::File, 9_000));
    tree.apply_chunk(sub, &inside, &[]);
    for d in [sub, DirId::ROOT] {
        tree.close_dir(d, DirStatus::Listed);
    }
    let kept = only(&tree, "*.jpg");

    // Act
    let all = View::new(&tree, None, 0).dir_entry(sub).mtime;
    let photos = View::new(&tree, Some(&kept), 1).dir_entry(sub).mtime;

    // Assert
    assert_eq!((all, photos), (9_000, 1_000));
}
