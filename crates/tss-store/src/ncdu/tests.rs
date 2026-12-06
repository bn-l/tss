use std::path::PathBuf;
use std::sync::Arc;

use proptest::prelude::*;
use tss_scan::{Message, Scan, ScanOptions};
use tss_sim::memfs::MemFs;
use tss_sim::{Kind, Shape, run_scan};
use tss_tree::Totals;

use super::*;

fn scanned(seed: u64, entries: u64) -> Tree {
    let sim = Arc::new(tss_sim::generate(&Shape::new(seed, entries)));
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

/// A folder as a view reads it, by path: totals, shared bytes, whether it
/// was read, and its files' names, sizes and times.
type Folder = (Vec<u8>, Totals, u64, bool, Vec<(Vec<u8>, u64, u64, i64)>);

fn seen(tree: &Tree) -> Vec<Folder> {
    let mut out = Vec::new();
    let mut stack = vec![DirId::ROOT];
    while let Some(d) = stack.pop() {
        stack.extend(tree.children(d));
        let mut files: Vec<_> = tree
            .files(d)
            .iter()
            .map(|f| (f.name.to_vec(), f.allocated, f.apparent, f.mtime))
            .collect();
        files.sort();
        let read = !tree.flags(d).contains(DirFlags::UNREADABLE);
        out.push((tree.path(d), tree.totals(d), tree.shared(d), read, files));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn exported(tree: &Tree) -> Vec<u8> {
    let mut out = Vec::new();
    export(tree, &mut out, 1_800_000_000).expect("written");
    out
}

#[test]
fn a_tree_exported_and_imported_is_the_same_tree_hard_links_and_all() {
    let mut linked = 0;
    for seed in 0..6 {
        // Arrange
        let sim = tss_sim::generate(&Shape::new(seed, 3_000));
        linked += sim
            .ids()
            .filter(|&e| matches!(sim.entry(e).kind, Kind::HardLink(_)))
            .count();
        let tree = scanned(seed, 3_000);

        // Act
        let json = exported(&tree);
        let back = import(json.as_slice(), None).unwrap_or_else(|e| {
            let at = match e {
                Error::Ncdu { at, .. } => at as usize,
                _ => 0,
            };
            let around = String::from_utf8_lossy(&json[at.saturating_sub(120)..(at + 40).min(json.len())]).into_owned();
            panic!("seed {seed}: {e}: {around}")
        });

        // Assert
        assert_eq!(seen(&back), seen(&tree), "seed {seed}");
    }
    assert!(linked > 0, "the seeds had hard links");
}

#[test]
fn ncdus_own_example_imports() {
    // Arrange: the example from ncdu's description of the format.
    let example = br#"[
      1,
      0,
      { "progname" : "ncdu", "progver" : "1.9", "timestamp" : 1354477149 },
      [
        { "name" : "/media/harddrive", "dsize" : 4096, "asize" : 422, "dev" : 39123423, "ino" : 29342345 },
        { "name" : "SomeFile", "dsize" : 32768, "asize" : 32414, "ino" : 91245479284 },
        [ { "name" : "EmptyDir", "dsize" : 4096, "asize" : 10, "ino" : 3924 } ]
      ]
    ]"#;

    // Act
    let tree = import(example.as_slice(), None).expect("imported");

    // Assert
    assert_eq!(tree.path(DirId::ROOT), b"/media/harddrive");
    let t = tree.totals(DirId::ROOT);
    assert_eq!(
        (t.allocated, t.apparent, t.items),
        (4096 + 32768 + 4096, 422 + 32414 + 10, 2)
    );
    let empty = tree.children(DirId::ROOT).next().expect("EmptyDir");
    assert_eq!(tree.name(empty), b"EmptyDir");
    assert_eq!(*tree.files(DirId::ROOT)[0].name, *b"SomeFile");
}

#[test]
fn names_that_arent_utf8_or_hold_quotes_backslashes_or_control_characters_come_back_as_they_were() {
    // Arrange: a root holding files of awkward names.
    let names: [&[u8]; 4] = [b"\xff\xfe not utf-8", b"say \"hi\"", b"back\\slash", b"two\nlines\x01"];
    let root = RawEntry {
        kind: EntryKind::Dir,
        ..RawEntry::default()
    };
    let mut tree = Tree::new(b"/r", &root);
    let mut batch = EntryBatch::default();
    for n in names {
        batch.push(
            n,
            RawEntry {
                flags: EntryFlags::STATTED,
                apparent: 5,
                allocated: 4096,
                links: 1,
                ..RawEntry::default()
            },
        );
    }
    tree.apply_chunk(DirId::ROOT, &batch, &[]);
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    tree.finish();

    // Act
    let back = import(exported(&tree).as_slice(), None).expect("imported");

    // Assert
    let mut got: Vec<Vec<u8>> = back.files(DirId::ROOT).iter().map(|f| f.name.to_vec()).collect();
    let mut want: Vec<Vec<u8>> = names.iter().map(|n| n.to_vec()).collect();
    got.sort();
    want.sort();
    assert_eq!(got, want);
}

#[test]
fn a_file_nested_twenty_thousand_deep_is_read_without_running_out_of_stack() {
    // Arrange
    let depth = 20_000;
    let mut json = br#"[1,2,{},[{"name":"/r"}"#.to_vec();
    for _ in 0..depth {
        json.extend_from_slice(br#",[{"name":"d","asize":1}"#);
    }
    json.extend(std::iter::repeat_n(b']', depth));
    json.extend_from_slice(b"]]");

    // Act
    let tree = import(json.as_slice(), None).expect("imported");

    // Assert
    assert_eq!(tree.totals(DirId::ROOT).items, depth as u64);
}

#[test]
fn a_name_that_would_lead_out_of_its_folder_is_refused() {
    for name in ["..", "a/b", "."] {
        // Arrange
        let json = format!(r#"[1,2,{{}},[{{"name":"/r"}},{{"name":"{name}"}}]]"#);

        // Act
        let got = import(json.as_bytes(), None);

        // Assert
        assert!(matches!(got, Err(Error::Ncdu { .. })), "{name}: {got:?}");
    }
}

/// A small tree's export.
fn small() -> Vec<u8> {
    exported(&scanned(2, 400))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn any_damage_to_an_export_is_refused_or_read_but_never_panics(
        at in any::<prop::sample::Index>(),
        byte in any::<u8>(),
        cut in any::<bool>(),
    ) {
        let mut json = small();
        let i = at.index(json.len());
        if cut {
            json.truncate(i);
        } else {
            json[i] = byte;
        }
        let _ = import(json.as_slice(), None);
    }
}
