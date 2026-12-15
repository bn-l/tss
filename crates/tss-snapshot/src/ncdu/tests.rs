use std::path::PathBuf;
use std::sync::Arc;

use proptest::prelude::*;
use tss_fakefs::memfs::MemFs;
use tss_fakefs::{Kind, Shape, run_scan};
use tss_scan::{Message, Scan, ScanOptions};
use tss_tree::Totals;

use super::*;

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
        let sim = tss_fakefs::generate(&Shape::new(seed, 3_000));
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
fn what_ncdu_left_out_comes_in_as_a_folder_not_read_and_says_why() {
    // Arrange: ncdu writes what it didn't go into, a disk mounted there or
    // what a pattern excluded, as an entry of its own, a file's.
    let export = br#"[1,2,{"progname":"ncdu"},
      [{"name":"/home","asize":0,"dsize":4096},
        {"name":"mnt","excluded":"otherfs"},
        {"name":"skipped","excluded":"pattern"},
        {"name":"kept","asize":10,"dsize":4096}]]"#;

    // Act
    let tree = import(export.as_slice(), None).expect("imported");

    // Assert: two folders not read, each as tss marks one it didn't go
    // into, and the file.
    let mut folders: Vec<(Vec<u8>, bool, bool)> = tree
        .children(DirId::ROOT)
        .map(|d| {
            let f = tree.flags(d);
            (
                tree.name(d).to_vec(),
                f.contains(DirFlags::OTHER_FS),
                f.contains(DirFlags::EXCLUDED),
            )
        })
        .collect();
    folders.sort();
    assert_eq!(
        folders,
        [(b"mnt".to_vec(), true, false), (b"skipped".to_vec(), false, true)]
    );
    let files: Vec<Vec<u8>> = tree.files(DirId::ROOT).iter().map(|f| f.name.to_vec()).collect();
    assert_eq!(files, [b"kept".to_vec()]);
}

#[test]
fn names_that_arent_utf8_or_hold_quotes_backslashes_or_control_characters_come_back_as_they_were() {
    // Arrange: a root holding files of awkward names. On Windows `\\` is a
    // separator, so a name holding one isn't one name there, and is refused.
    let names: Vec<&[u8]> = [
        &b"\xff\xfe not utf-8"[..],
        b"say \"hi\"",
        b"back\\slash",
        b"two\nlines\x01",
    ]
    .into_iter()
    .filter(|n| !(cfg!(windows) && n.contains(&b'\\')))
    .collect();
    let root = RawEntry {
        kind: EntryKind::Dir,
        ..RawEntry::default()
    };
    let mut tree = Tree::new(b"/r", &root);
    let mut batch = EntryBatch::default();
    for &n in &names {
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

#[test]
fn ncdu_export_import_preserves_distinct_equal_size_hard_link_groups() {
    // Arrange: two distinct hard-link groups in the SAME folder with identical
    // apparent size (8192), one sparse (allocated=0) and one dense (allocated=8192).
    let root = tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        ..tss_scan::RawEntry::default()
    };
    let mut tree = Tree::new(b"root", &root);
    let mut batch = tss_scan::EntryBatch::default();
    for (name, ino, alloc) in [
        (b"dense_a".as_slice(), 100u64, 8192u64),
        (b"dense_b".as_slice(), 100u64, 8192u64),
        (b"sparse_a".as_slice(), 200u64, 0u64),
        (b"sparse_b".as_slice(), 200u64, 0u64),
    ] {
        batch.push(
            name,
            tss_scan::RawEntry {
                kind: tss_scan::EntryKind::File,
                flags: tss_scan::EntryFlags::STATTED,
                links: 2,
                mtime: 10,
                allocated: alloc,
                apparent: 8192,
                inode: ino,
                device: 1,
                error: 0,
            },
        );
    }
    tree.apply_chunk(DirId::ROOT, &batch, &[]);
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    tree.finish();
    assert_eq!(tree.totals(DirId::ROOT).allocated, 8192);

    // Act: export to ncdu JSON and import back.
    let bytes = exported(&tree);
    let back = import(bytes.as_slice(), None).expect("import");

    // Assert: total allocation must stay 8192 AND exact per-filename hard-link
    // grouping must survive (dense_a/dense_b share one inode; sparse_a/sparse_b share another).
    assert_eq!(
        back.totals(DirId::ROOT).allocated,
        8192,
        "equal-size hard-link groups swapped inodes on ncdu roundtrip: {}",
        String::from_utf8_lossy(&bytes)
    );
    let text = String::from_utf8(bytes).expect("utf-8");
    let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
    let entries = parsed[3].as_array().expect("root array");
    let ino_of = |name: &str| {
        entries
            .iter()
            .find(|e| e["name"].as_str() == Some(name))
            .and_then(|e| e["ino"].as_u64())
            .expect("entry with ino")
    };
    assert_eq!(ino_of("dense_a"), ino_of("dense_b"));
    assert_eq!(ino_of("sparse_a"), ino_of("sparse_b"));
    assert_ne!(ino_of("dense_a"), ino_of("sparse_a"));
}

#[test]
fn ncdu_export_preserves_bytes_of_hard_links_inside_folded_folders() {
    // Arrange: a folder containing two hard-linked names of the same file, then fold it.
    let dir_entry = |inode: u64| tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        flags: tss_scan::EntryFlags::STATTED,
        inode,
        device: 1,
        allocated: 4096,
        apparent: 64,
        ..tss_scan::RawEntry::default()
    };
    let mut tree = Tree::new(b"/root", &dir_entry(1));
    let mut root_b = tss_scan::EntryBatch::default();
    root_b.push(b"folded", dir_entry(2));
    tree.apply_chunk(DirId::ROOT, &root_b, &[DirId(1)]);
    let mut sub_b = tss_scan::EntryBatch::default();
    for name in [b"a".as_slice(), b"b".as_slice()] {
        sub_b.push(
            name,
            tss_scan::RawEntry {
                kind: tss_scan::EntryKind::File,
                flags: tss_scan::EntryFlags::STATTED,
                links: 2,
                allocated: 16_384,
                apparent: 16_000,
                inode: 55,
                device: 1,
                ..tss_scan::RawEntry::default()
            },
        );
    }
    tree.apply_chunk(DirId(1), &sub_b, &[]);
    tree.close_dir(DirId(1), DirStatus::Listed);
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    tree.finish();
    assert!(tree.fold(DirId(1)));
    let want_alloc = tree.totals(DirId::ROOT).allocated;

    // Act
    let bytes = exported(&tree);
    let back = import(bytes.as_slice(), None).expect("import");

    // Assert: folded hard-linked file's 16_384 bytes were not lost on export.
    assert_eq!(back.totals(DirId::ROOT).allocated, want_alloc);
}

#[test]
fn ncdu_import_rejects_negative_unsigned_fields_and_maps_read_error_to_access() {
    // Arrange & Act: negative asize must be rejected.
    let neg = br#"[1,2,{},[{"name":"/root"},{"name":"f","asize":-5,"dsize":0}]]"#;
    assert!(import(neg.as_slice(), None).is_err(), "negative asize must be rejected");

    // Duplicate name key must be rejected.
    let dup = br#"[1,2,{},[{"name":"/root"},{"name":"a","name":"b","asize":1,"dsize":0}]]"#;
    assert!(
        import(dup.as_slice(), None).is_err(),
        "duplicate name key must be rejected"
    );

    // read_error:true must not report -1 ("scanner crashed").
    let err_dir = br#"[1,2,{},[{"name":"/root"},[{"name":"locked","read_error":true}]]]"#;
    let tree = import(err_dir.as_slice(), None).expect("valid ncdu");
    let (_, code, _) = tree.errors().next().expect("recorded error");
    assert_ne!(code, -1, "ncdu read_error must not use -1 (scanner crashed)");
    assert_eq!(code, tss_os::errno::ACCESS);

    // Excessive nesting depth (> MAX_DEPTH) must return Error::Ncdu, not OOM/hang.
    let too_deep = super::MAX_DEPTH + 5;
    let mut json = Vec::with_capacity(too_deep * 20);
    json.extend_from_slice(br#"[1,2,{},[{"name":"/r"}"#);
    for _ in 0..too_deep {
        json.extend_from_slice(br#",[{"name":"d"}"#);
    }
    json.extend(std::iter::repeat_n(b']', too_deep));
    json.extend_from_slice(b"]]");
    assert!(matches!(import(json.as_slice(), None), Err(Error::Ncdu { .. })));

    // > 65,536 distinct devices must return Error::Ncdu, not panic.
    let mut many_devs = Vec::with_capacity(70_000 * 32);
    many_devs.extend_from_slice(br#"[1,2,{},[{"name":"/r","dev":0}"#);
    for d in 1u64..=65_537 {
        use std::io::Write;
        write!(many_devs, r#",{{"name":"f{d}","dev":{d}}}"#).expect("write");
    }
    many_devs.extend_from_slice(b"]]");
    assert!(matches!(import(many_devs.as_slice(), None), Err(Error::Ncdu { .. })));
}
