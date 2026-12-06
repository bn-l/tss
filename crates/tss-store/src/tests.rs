use std::path::PathBuf;
use std::sync::Arc;

use proptest::prelude::*;
use tss_scan::{Message, Scan, ScanOptions};
use tss_sim::memfs::MemFs;
use tss_sim::{Shape, run_scan};
use tss_tree::{DirFlags, DirId, Totals, Tree};

use super::*;
use crate::cache::Cache;

/// A generated tree of about `entries` entries, scanned.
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

/// A file: name, sizes, time.
type Seen = (Vec<u8>, u64, u64, i64);

/// Everything a view reads of `tree`, folder by folder, by path.
/// A folder's path, totals, flags, shared bytes and files.
type Folder = (Vec<u8>, Totals, DirFlags, u64, Vec<Seen>);

fn seen(tree: &Tree) -> Vec<Folder> {
    let mut out = Vec::new();
    let mut stack = vec![DirId::ROOT];
    while let Some(d) = stack.pop() {
        stack.extend(tree.children(d));
        let files = tree
            .files(d)
            .iter()
            .map(|f| (f.name.to_vec(), f.allocated, f.apparent, f.mtime))
            .collect();
        out.push((tree.path(d), tree.totals(d), tree.flags(d), tree.shared(d), files));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn header() -> Header {
    Header {
        tss: "0.1.0".into(),
        root: b"/home/someone".to_vec(),
        options: 42,
        started: 1_800_000_000,
        ended: 1_800_000_009,
        cursor: Some(77),
    }
}

#[test]
fn a_snapshot_reads_back_as_the_tree_and_header_written() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let file = dir.path().join("home.tss");
    let tree = scanned(7, 20_000);

    // Act
    save(&file, &header(), &tree).expect("written");
    let (back_header, back) = load(&file).expect("read back");

    // Assert
    assert_eq!(back_header, header());
    assert_eq!(seen(&back), seen(&tree));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&file).expect("the file").permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn a_crash_while_writing_leaves_the_snapshot_before_it_whole() {
    // Arrange: a snapshot, then what a write cut off by a crash leaves: its
    // temporary file, half written.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let file = dir.path().join("home.tss");
    let tree = scanned(3, 5_000);
    save(&file, &header(), &tree).expect("written");
    let whole = fs::read(&file).expect("the snapshot");
    fs::write(dir.path().join(".home.tss.tmp-99999"), &whole[..whole.len() / 2]).expect("a torn write");

    // Act
    let back = load(&file);

    // Assert
    assert_eq!(seen(&back.expect("still reads").1), seen(&tree));
}

/// A small snapshot's bytes.
fn small() -> Vec<u8> {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let file = dir.path().join("small.tss");
    save(&file, &header(), &scanned(2, 600)).expect("written");
    fs::read(&file).expect("the snapshot")
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    #[test]
    fn any_byte_changed_or_the_file_cut_short_is_refused_never_misread(
        at in any::<prop::sample::Index>(),
        flip in 1u8..=255,
        cut in any::<bool>(),
    ) {
        let mut bytes = small();
        let i = at.index(bytes.len());
        if cut {
            bytes.truncate(i);
        } else {
            bytes[i] ^= flip;
        }
        prop_assert!(decode(&bytes).is_err());
    }
}

#[test]
fn the_cache_gives_back_a_folders_snapshot_only_for_that_folder_and_settings_and_keeps_within_its_size() {
    // Arrange: a cache room for about one snapshot.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let cache_dir = dir.path().join("cache");
    let tree = scanned(4, 3_000);
    let one = {
        let probe = Cache::at(dir.path().join("probe"), u64::MAX);
        probe.save(&header(), &tree).expect("saved");
        fs::metadata(probe.file(&header().root, 42))
            .expect("the snapshot")
            .len()
    };
    let cache = Cache::at(cache_dir.clone(), one + one / 2);
    let other = Header {
        root: b"/home/someone/else".to_vec(),
        ..header()
    };

    // Act
    cache.save(&header(), &tree).expect("saved");
    let hit = cache.load(&header().root, 42);
    let other_settings = cache.load(&header().root, 43);
    std::thread::sleep(std::time::Duration::from_millis(20));
    cache.save(&other, &tree).expect("saved");
    let first_after = cache.load(&header().root, 42);
    let second = cache.load(&other.root, 42);

    // Assert: a hit, then none for other settings; saving a second pushed
    // the first, the older, out.
    assert!(hit.is_some_and(|(_, t)| seen(&t) == seen(&tree)));
    assert!(other_settings.is_none());
    assert!(first_after.is_none(), "the older snapshot went");
    assert!(second.is_some());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&cache_dir).expect("the cache").permissions().mode() & 0o777,
            0o700
        );
    }
}

#[test]
fn a_snapshot_filed_under_another_folders_name_is_set_aside() {
    // Arrange: a snapshot of one folder put where another's would be.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let cache = Cache::at(dir.path().to_owned(), u64::MAX);
    let tree = scanned(4, 500);
    cache.save(&header(), &tree).expect("saved");
    let theirs = b"/somewhere/else";
    fs::copy(cache.file(&header().root, 42), cache.file(theirs, 42)).expect("copied");

    // Act and assert
    assert!(cache.load(theirs, 42).is_none());
}
