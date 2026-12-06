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
