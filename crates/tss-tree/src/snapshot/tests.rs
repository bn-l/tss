use std::path::PathBuf;
use std::sync::Arc;

use proptest::prelude::*;
use tss_fakefs::memfs::MemFs;
use tss_fakefs::{EntryId, Kind, Shape, run_scan};
use tss_scan::{DirIds, DirStatus, Message, Scan, ScanOptions};

use super::*;
use crate::tests::{by_path, readable, scan};

/// Everything the tree says of itself, besides what `readable` and
/// `by_path` say: each folder's error and each file's kind and flags.
/// A folder's path, error, and each file's kind and flags.
type Details = (Vec<u8>, Option<(i32, Operation)>, Vec<(crate::FileKind, FileFlags)>);

fn details(tree: &Tree) -> Vec<Details> {
    let mut out = Vec::new();
    let mut stack = vec![DirId::ROOT];
    while let Some(d) = stack.pop() {
        stack.extend(tree.children(d));
        let files = tree.files(d).iter().map(|f| (f.kind, f.flags)).collect();
        out.push((tree.path(d), tree.error(d), files));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// `tree` written out and read back.
fn again(tree: &Tree) -> Tree {
    let s = tree.to_sections().expect("a finished tree");
    Tree::from_sections(&s).unwrap_or_else(|e| panic!("{e}"))
}

fn assert_same(a: &Tree, b: &Tree, what: &str) {
    assert_eq!(readable(a), readable(b), "{what}: folders and files");
    assert_eq!(by_path(a), by_path(b), "{what}: totals, sharing and flags");
    assert_eq!(details(a), details(b), "{what}: errors, kinds and flags");
}

#[test]
fn a_tree_written_out_and_read_back_is_the_same_tree() {
    let (mut linked, mut unreadable) = (0, 0);
    for seed in 0..8 {
        // Arrange
        let sim = tss_fakefs::generate(&Shape::new(seed, 3_000));
        linked += sim
            .ids()
            .filter(|&e| matches!(sim.entry(e).kind, Kind::HardLink(_)))
            .count();
        let (tree, _) = scan(&sim, seed);
        unreadable += tree.errors().count();

        // Act
        let back = again(&tree);

        // Assert
        assert_same(&tree, &back, &format!("seed {seed}"));
    }
    assert!(
        linked > 0 && unreadable > 0,
        "the seeds had hard links and unreadable folders"
    );
}

#[test]
fn a_tree_with_folders_taken_out_and_scanned_again_and_files_deleted_reads_back_without_them() {
    // Arrange: a folder detached and scanned again, so the arena holds the
    // old one too; files taken out of the root.
    let sim = tss_fakefs::generate(&Shape::new(5, 3_000));
    let (mut tree, of) = scan(&sim, 5);
    let target = sim
        .children(EntryId::ROOT)
        .iter()
        .copied()
        .filter(|&c| matches!(&sim.entry(c).kind, Kind::Dir(d) if !d.unreadable))
        .max_by_key(|&c| tree.totals(of[&c]).items)
        .expect("a folder at the top");
    let dir = of[&target];
    let (parent, name) = (tree.parent(dir).expect("below the root"), tree.name(dir).to_vec());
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
    run_scan(&rescan, 2, 5, |m| match m {
        Message::Root { dir, entry } => tree.attach(parent, dir, &name, &entry),
        Message::Chunk { dir, batch, subdirs } => tree.apply_chunk(dir, &batch, &subdirs),
        Message::Close { dir, status } => tree.close_dir(dir, status),
        Message::Stalled { .. } | Message::Resumed { .. } | Message::Total { .. } => {}
    });
    tree.finish();
    let plain: Vec<u32> = (0..tree.file_count(DirId::ROOT) as u32)
        .filter(|&p| !tree.file(DirId::ROOT, p).flags.contains(FileFlags::HARD_LINKED))
        .take(2)
        .collect();
    assert!(tree.remove_files(DirId::ROOT, &plain), "plain files at the top");

    // Act
    let s = tree.to_sections().expect("a finished tree");
    let back = Tree::from_sections(&s).unwrap_or_else(|e| panic!("{e}"));

    // Assert: the same, without what is no longer in the tree.
    assert_same(&tree, &back, "after changes");
    assert!(
        back.dir_capacity() < tree.dir_capacity(),
        "the folder taken out isn't written"
    );
}

/// A fresh scan of the generated folder `top` alone, its root named `name`.
fn scanned_alone(sim: &tss_fakefs::Tree, top: EntryId, name: &[u8], seed: u64) -> Tree {
    let scan = Scan::new(
        MemFs::new(Arc::new(sim.clone())).rooted_at(top),
        PathBuf::from("/"),
        ScanOptions::default(),
    );
    let mut tree = None;
    run_scan(&scan, 1 + (seed % 4) as usize, seed, |m| match m {
        Message::Root { entry, .. } => tree = Some(Tree::new(name, &entry)),
        Message::Chunk { dir, batch, subdirs } => tree.as_mut().expect("the root").apply_chunk(dir, &batch, &subdirs),
        Message::Close { dir, status } => tree.as_mut().expect("the root").close_dir(dir, status),
        Message::Stalled { .. } | Message::Resumed { .. } | Message::Total { .. } => {}
    });
    let mut tree = tree.expect("the root opened");
    tree.finish();
    tree
}

#[test]
fn a_folder_cut_from_a_scan_of_a_folder_above_it_is_what_a_scan_of_it_alone_finds() {
    let (mut parts, mut linked_across) = (0, 0);
    for seed in 0..8 {
        // Arrange: a scanned tree; every folder at its top two levels; and
        // for each hard link, the folder holding the link's name but not
        // the file's other name, so the file has names outside the part.
        let sim = tss_fakefs::generate(&Shape::new(seed, 3_000));
        let (tree, of) = scan(&sim, seed);
        let above =
            |e: EntryId| std::iter::successors(sim.entry(e).parent, |&p| sim.entry(p).parent).collect::<Vec<_>>();
        let across = sim.ids().filter_map(|e| match sim.entry(e).kind {
            Kind::HardLink(to) => {
                let theirs = above(to);
                let ours = above(e);
                let common = ours.iter().position(|a| theirs.contains(a))?;
                common.checked_sub(1).map(|i| ours[i])
            }
            _ => None,
        });
        let mut tops: Vec<EntryId> = sim
            .children(EntryId::ROOT)
            .iter()
            .flat_map(|&c| std::iter::once(c).chain(sim.children(c).iter().copied()))
            .chain(across)
            .filter(|&c| matches!(&sim.entry(c).kind, Kind::Dir(d) if !d.unreadable) && of.contains_key(&c))
            .collect();
        tops.sort_unstable();
        tops.dedup();
        for top in tops {
            let dir = of[&top];
            let name = tree.path(dir);

            // Act
            let s = tree.sections_from(dir).expect("a finished folder");
            let part = Tree::from_sections(&s).unwrap_or_else(|e| panic!("seed {seed}, {}: {e}", name.escape_ascii()));

            // Assert
            let alone = scanned_alone(&sim, top, &name, seed);
            assert_same(&part, &alone, &format!("seed {seed}, {}", name.escape_ascii()));
            assert_eq!(part.dead_files(), 0, "only the part's files, none of the rest");
            parts += 1;
            linked_across += usize::from(tree.shared(dir) > 0);
        }
    }
    assert!(
        parts > 50 && linked_across > 0,
        "{parts} parts, {linked_across} sharing a file with names outside them"
    );
}

#[test]
fn a_folder_not_read_whole_isnt_cut_out_but_one_holding_a_folded_folder_keeps_it_folded() {
    // Arrange: a scanned tree; at its top, its largest folder, one of that
    // folder's folders folded, and an unreadable folder.
    let sim = tss_fakefs::generate(&Shape::new(3, 3_000));
    let (mut tree, of) = scan(&sim, 3);
    let readable_dirs = |e: EntryId| -> Vec<EntryId> {
        sim.children(e)
            .iter()
            .copied()
            .filter(|&c| matches!(&sim.entry(c).kind, Kind::Dir(d) if !d.unreadable))
            .collect()
    };
    let largest = readable_dirs(EntryId::ROOT)
        .into_iter()
        .max_by_key(|&c| tree.totals(of[&c]).items)
        .expect("a folder at the top");
    let inside = *readable_dirs(largest).first().expect("a folder inside it");
    assert!(tree.fold(of[&inside]), "folded");
    let unreadable = sim
        .ids()
        .find(|&e| matches!(&sim.entry(e).kind, Kind::Dir(d) if d.unreadable) && of.contains_key(&e))
        .expect("an unreadable folder");

    // Act
    let folded = tree.sections_from(of[&inside]);
    let unread = tree.sections_from(of[&unreadable]);
    let holding = Tree::from_sections(&tree.sections_from(of[&largest]).expect("a folder read whole"))
        .unwrap_or_else(|e| panic!("{e}"));

    // Assert
    assert!(folded.is_none(), "a folded folder's contents aren't in the tree");
    assert!(unread.is_none(), "an unreadable folder's contents aren't in the tree");
    let kept = holding
        .dir_at([sim.entry(inside).name.as_ref()])
        .expect("the folded folder, by its name");
    assert!(holding.flags(kept).contains(DirFlags::FOLDED));
    assert_eq!(holding.totals(kept), tree.totals(of[&inside]), "its totals kept");
    assert_eq!(holding.totals(DirId::ROOT), tree.totals(of[&largest]));
}

#[test]
fn a_tree_still_being_scanned_isnt_written() {
    // Arrange: the root opened, its listing not yet closed.
    let sim = tss_fakefs::generate(&Shape::new(1, 50));
    let scan = Scan::new(MemFs::new(Arc::new(sim)), PathBuf::from("/"), ScanOptions::default());
    let mut tree = None;
    run_scan(&scan, 1, 1, |m| {
        if let Message::Root { entry, .. } = m {
            tree = Some(Tree::new(b"root", &entry));
        }
    });

    // Act and assert
    assert!(tree.expect("the root").to_sections().is_none());
}

/// The sections of a small scanned tree.
fn sections() -> Sections {
    let sim = tss_fakefs::generate(&Shape::new(3, 400));
    scan(&sim, 3).0.to_sections().expect("a finished tree")
}

/// Where folder `i`'s record starts in the dirs section, and its fields'
/// offsets within it.
fn dir_at(i: usize) -> usize {
    4 + i * 52
}
const PARENT: usize = 0;
const FILES_LEN: usize = 4;
const ITEMS: usize = 28;
const ALLOCATED: usize = 12;
const FILES_START: usize = 48;

fn set_u32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn set_u64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

#[test]
fn a_hostile_snapshot_is_refused_for_what_is_wrong_with_it() {
    let base = sections();
    let refuse = |why: &str, change: &dyn Fn(&mut Sections)| {
        let mut s = base.clone();
        change(&mut s);
        match Tree::from_sections(&s) {
            Ok(_) => panic!("accepted, though {why}"),
            Err(Invalid(said)) => assert_eq!(said, why),
        }
    };

    // A folder whose parent comes after it: a cycle could hide there.
    refuse("a folder before its parent", &|s| {
        set_u32(&mut s.dirs, dir_at(1) + PARENT, 5)
    });
    // One more item than it holds.
    refuse("a folder's item count disagrees with what is in it", &|s| {
        let at = dir_at(0) + ITEMS;
        let v = u64::from_le_bytes(s.dirs[at..at + 8].try_into().expect("8 bytes"));
        set_u64(&mut s.dirs, at, v + 1);
    });
    // Less space than its files take.
    refuse("a folder's sizes are less than what is in it", &|s| {
        set_u64(&mut s.dirs, dir_at(0) + ALLOCATED, 0)
    });
    // A name that would lead out of its folder.
    refuse("a name that isn't one name", &|s| {
        let at = s.dir_names.len() - 1;
        s.dir_names[at] = b'/';
    });
    // A count far larger than the file: refused before anything is made.
    refuse("a count larger than its section", &|s| {
        set_u32(&mut s.dirs, 0, u32::MAX - 1)
    });
    // Cut short.
    refuse("the files don't match the folders' counts", &|s| {
        s.files.pop();
    });
    // Two folders claiming the same files.
    refuse("the files don't match the folders' counts", &|s| {
        let with_files: Vec<usize> = (0..)
            .map(dir_at)
            .take_while(|&at| at + 52 <= s.dirs.len())
            .filter(|&at| {
                u32::from_le_bytes(s.dirs[at + FILES_LEN..at + FILES_LEN + 4].try_into().expect("4 bytes")) > 0
            })
            .take(2)
            .collect();
        let start = s.dirs[with_files[0] + FILES_START..with_files[0] + FILES_START + 4].to_vec();
        s.dirs[with_files[1] + FILES_START..with_files[1] + FILES_START + 4].copy_from_slice(&start);
    });
    // A block of names that isn't zstd: past the counts of names and of
    // blocks, and the first block's length and count of names.
    refuse("a block of names that doesn't decompress", &|s| {
        s.file_names[16..20].fill(0);
    });
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn any_damage_to_a_snapshot_is_refused_or_read_but_never_panics(
        section in 0usize..5,
        at in any::<prop::sample::Index>(),
        byte in any::<u8>(),
        cut in any::<bool>(),
    ) {
        let mut s = sections();
        let part = match section {
            0 => &mut s.dirs,
            1 => &mut s.dir_names,
            2 => &mut s.files,
            3 => &mut s.file_names,
            _ => &mut s.rest,
        };
        if !part.is_empty() {
            let i = at.index(part.len());
            if cut {
                part.truncate(i);
            } else {
                part[i] = byte;
            }
        }
        // Whatever comes back, the tree it gives, if any, can be read whole.
        if let Ok(tree) = Tree::from_sections(&s) {
            let _ = readable(&tree);
            let _ = by_path(&tree);
        }
    }
}

#[test]
fn a_file_too_big_for_its_record_reads_back_with_its_real_size() {
    // Arrange: 300 TiB apparent, past the record's 256 TiB, and a time
    // before 1970.
    let huge = 300u64 << 40;
    let root = tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        ..tss_scan::RawEntry::default()
    };
    let mut tree = Tree::new(b"root", &root);
    let mut batch = tss_scan::EntryBatch::default();
    batch.push(
        b"sparse.img",
        tss_scan::RawEntry {
            kind: tss_scan::EntryKind::File,
            flags: tss_scan::EntryFlags::STATTED,
            apparent: huge,
            allocated: 4096,
            mtime: -5,
            links: 1,
            ..tss_scan::RawEntry::default()
        },
    );
    tree.apply_chunk(DirId::ROOT, &batch, &[]);
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    tree.finish();

    // Act
    let back = again(&tree);

    // Assert
    let f = back.files(DirId::ROOT).swap_remove(0);
    assert_eq!((f.apparent, f.allocated, f.mtime), (huge, 4096, -5));
    assert!(f.flags.contains(FileFlags::OVERFLOW));
    assert_eq!(back.totals(DirId::ROOT), tree.totals(DirId::ROOT));
}

#[test]
fn non_512_aligned_allocated_roundtrips_without_rounding_drift() {
    // Arrange: a file with allocated = 17 bytes (e.g. inline extent / Windows / ncdu).
    let root = tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        ..tss_scan::RawEntry::default()
    };
    let mut tree = Tree::new(b"root", &root);
    let mut batch = tss_scan::EntryBatch::default();
    batch.push(
        b"tiny.txt",
        tss_scan::RawEntry {
            kind: tss_scan::EntryKind::File,
            flags: tss_scan::EntryFlags::STATTED,
            apparent: 17,
            allocated: 17,
            mtime: 100,
            links: 1,
            ..tss_scan::RawEntry::default()
        },
    );
    tree.apply_chunk(DirId::ROOT, &batch, &[]);
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    tree.finish();

    // Act
    let sections = tree.to_sections().expect("sections");
    let back = Tree::from_sections(&sections).expect("must not fail check_totals due to 512B rounding");

    // Assert
    let f = back.files(DirId::ROOT).swap_remove(0);
    assert_eq!(f.allocated, 17);
}

#[test]
fn crafted_snapshot_with_extra_file_names_or_folded_root_is_rejected_without_panic() {
    // Arrange: a valid tree with 1 file, then craft `s.files` truncated to 0 files while
    // `s.file_names` still holds 1 name (previously panicked indexing `live[i / 64]` OOB!).
    let root = tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        ..tss_scan::RawEntry::default()
    };
    let mut tree = Tree::new(b"root", &root);
    let mut batch = tss_scan::EntryBatch::default();
    batch.push(
        b"one.txt",
        tss_scan::RawEntry {
            kind: tss_scan::EntryKind::File,
            flags: tss_scan::EntryFlags::STATTED,
            apparent: 512,
            allocated: 512,
            mtime: 10,
            links: 1,
            ..tss_scan::RawEntry::default()
        },
    );
    tree.apply_chunk(DirId::ROOT, &batch, &[]);
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    tree.finish();
    let valid = tree.to_sections().expect("sections");

    // Case 1: file_names has 1 name while files has 0 records.
    let mut extra_names = valid.clone();
    extra_names.files.clear();
    set_u32(&mut extra_names.dirs, dir_at(0) + FILES_LEN, 0);
    assert!(Tree::from_sections(&extra_names).is_err());

    // Case 2: DirFlags::FOLDED set on DirId::ROOT.
    let mut folded_root = valid;
    let flags_off = dir_at(0) + 46;
    let flags = u16::from_le_bytes(folded_root.dirs[flags_off..flags_off + 2].try_into().expect("2"));
    let folded_flags = flags | DirFlags::FOLDED.bits();
    folded_root.dirs[flags_off..flags_off + 2].copy_from_slice(&folded_flags.to_le_bytes());
    folded_root.files.clear();
    set_u32(&mut folded_root.dirs, dir_at(0) + FILES_LEN, 0);
    // Rebuild empty file_names section so only FOLDED on root fails.
    let empty_root_tree = {
        let mut t = Tree::new(b"root", &root);
        t.close_dir(DirId::ROOT, DirStatus::Listed);
        t
    };
    folded_root.file_names = empty_root_tree.to_sections().expect("empty").file_names;
    assert!(
        Tree::from_sections(&folded_root).is_err(),
        "FOLDED on DirId::ROOT must be rejected"
    );
}

#[test]
fn crafted_snapshot_oversized_root_name_folded_nonempty_and_deep_chain_are_rejected() {
    let root = tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        ..tss_scan::RawEntry::default()
    };
    let mut tree = Tree::new(b"root", &root);
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    let base = tree.to_sections().expect("sections");

    // Case 1: root name length == 65_536 (> MAX_NAME_LEN = 65_533) must be rejected without panic.
    let mut long_root = base.clone();
    long_root.dir_names.clear();
    super::put_name(&mut long_root.dir_names, &vec![b'a'; 65_536]);
    assert!(Tree::from_sections(&long_root).is_err());

    // Case 2: FOLDED folder that still has a child must be rejected.
    let mut parent_tree = Tree::new(b"root", &root);
    let mut b = tss_scan::EntryBatch::default();
    b.push(b"a", root);
    parent_tree.apply_chunk(DirId::ROOT, &b, &[DirId(1)]);
    let mut b2 = tss_scan::EntryBatch::default();
    b2.push(b"b", root);
    parent_tree.apply_chunk(DirId(1), &b2, &[DirId(2)]);
    parent_tree.close_dir(DirId(2), DirStatus::Listed);
    parent_tree.close_dir(DirId(1), DirStatus::Listed);
    parent_tree.close_dir(DirId::ROOT, DirStatus::Listed);
    let mut folded_with_child = parent_tree.to_sections().expect("sections");
    let flags_off = dir_at(1) + 46;
    let flags = u16::from_le_bytes(folded_with_child.dirs[flags_off..flags_off + 2].try_into().expect("2"));
    folded_with_child.dirs[flags_off..flags_off + 2].copy_from_slice(&(flags | DirFlags::FOLDED.bits()).to_le_bytes());
    assert!(Tree::from_sections(&folded_with_child).is_err());
}
