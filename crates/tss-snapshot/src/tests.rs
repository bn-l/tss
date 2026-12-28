use std::path::PathBuf;
use std::sync::Arc;

use proptest::prelude::*;
use tss_fakefs::memfs::MemFs;
use tss_fakefs::{Shape, run_scan};
use tss_scan::{Message, Scan, ScanOptions};
use tss_tree::{DirFlags, DirId, Totals, Tree};

use super::*;
use crate::cache::Cache;

/// A generated tree of about `entries` entries, scanned.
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
        volume_id: Some("11111111-2222-3333-4444-555555555555".into()),
        allocated: Some(123_456),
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
    let hit = cache.read(&header().root, 42);
    let other_settings = cache.read(&header().root, 43);
    std::thread::sleep(std::time::Duration::from_millis(20));
    cache.save(&other, &tree).expect("saved");
    let first_after = cache.read(&header().root, 42);
    let second = cache.read(&other.root, 42);

    // Assert: a hit, then none for other settings; saving a second pushed
    // the first, the older, out.
    assert!(hit.is_some_and(|(_, s)| Tree::from_sections(&s).is_ok_and(|t| seen(&t) == seen(&tree))));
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
    assert!(cache.read(theirs, 42).is_none());
}

#[test]
fn read_header_reads_metadata_without_decompressing_frames_and_write_replaces_symlink() {
    // Arrange
    let dir = tempfile::tempdir().expect("tempdir");
    let tree = scanned(3, 500);
    let file = dir.path().join("snap.tss");
    let h = header();
    save(&file, &h, &tree).expect("saved");

    // Truncate everything after the header + checksum to prove read_header never touches frames.
    let mut raw = fs::read(&file).expect("read");
    let head_len = u32::from_le_bytes(raw[16..20].try_into().expect("4")) as usize;
    raw.truncate(20 + head_len + 4);
    let header_only = dir.path().join("header_only.tss");
    fs::write(&header_only, &raw).expect("write truncated");

    // Act & Assert 1: read_header succeeds on header-only file while load fails.
    let got = read_header(&header_only).expect("read_header succeeds");
    assert_eq!(got, h);
    assert!(load(&header_only).is_err());

    // Act & Assert 2: write replaces symlink without touching symlink target.
    #[cfg(unix)]
    {
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, b"untouched").expect("victim");
        let link = dir.path().join("linked.tss");
        std::os::unix::fs::symlink(&victim, &link).expect("symlink");
        save(&link, &h, &tree).expect("save over symlink");
        assert_eq!(fs::read(&victim).expect("victim"), b"untouched");
        assert!(!fs::symlink_metadata(&link).expect("meta").file_type().is_symlink());
    }
}

#[test]
fn decode_rejects_zero_length_frame_and_decompression_bomb_before_allocating() {
    // Arrange: build a valid header prefix, then inject a raw == 0 frame.
    let h = header();
    let head_json = serde_json::to_vec(&h.to_json()).expect("json");
    let prefix = || {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&CONTAINER.to_le_bytes());
        out.extend_from_slice(&tss_tree::snapshot::LAYOUT.to_le_bytes());
        out.extend_from_slice(&(head_json.len() as u32).to_le_bytes());
        out.extend_from_slice(&head_json);
        out.extend_from_slice(&crc32c::crc32c(&head_json).to_le_bytes());
        out
    };

    // Case 1: raw == 0 frame.
    let mut zero_frame = prefix();
    let empty_packed = zstd::bulk::compress(b"", 1).expect("zstd");
    zero_frame.push(0); // section 0
    zero_frame.extend_from_slice(&0u32.to_le_bytes()); // raw == 0!
    zero_frame.extend_from_slice(&(empty_packed.len() as u32).to_le_bytes());
    zero_frame.extend_from_slice(&crc32c::crc32c(&empty_packed).to_le_bytes());
    zero_frame.extend_from_slice(&empty_packed);
    zero_frame.extend_from_slice(END);
    zero_frame.extend_from_slice(&1u32.to_le_bytes());
    for _ in 0..SECTIONS {
        zero_frame.extend_from_slice(&0u64.to_le_bytes());
    }
    assert!(matches!(decode(&zero_frame), Err(Error::Damaged(_))));

    // Case 2: decompression bomb claiming > MAX_SNAPSHOT_RAW using tiny compressed zero frames.
    let frame_count = (MAX_SNAPSHOT_RAW / FRAME) + 2;
    let zeros = vec![0u8; FRAME];
    let packed_zeros = zstd::bulk::compress(&zeros, 1).expect("zstd");
    let crc = crc32c::crc32c(&packed_zeros);
    let mut bomb = prefix();
    for _ in 0..frame_count {
        bomb.push(0); // section 0
        bomb.extend_from_slice(&(FRAME as u32).to_le_bytes());
        bomb.extend_from_slice(&(packed_zeros.len() as u32).to_le_bytes());
        bomb.extend_from_slice(&crc.to_le_bytes());
        bomb.extend_from_slice(&packed_zeros);
    }
    bomb.extend_from_slice(END);
    bomb.extend_from_slice(&(frame_count as u32).to_le_bytes());
    bomb.extend_from_slice(&((frame_count as u64) * (FRAME as u64)).to_le_bytes());
    for _ in 1..SECTIONS {
        bomb.extend_from_slice(&0u64.to_le_bytes());
    }
    assert!(
        matches!(decode(&bomb), Err(Error::Damaged("a snapshot too large"))),
        "decompression bomb must be rejected before allocation"
    );
}

#[test]
fn a_stream_that_starts_as_a_snapshot_and_never_ends_is_refused_once_bigger_than_any_snapshot() {
    // Arrange: a snapshot's first bytes, then nothing but more, as a pipe
    // fed forever gives.
    let endless = std::io::Read::chain(&MAGIC[..], std::io::repeat(7));

    // Act
    let read = read_snapshot_from(endless, 1 << 20, 0);

    // Assert
    assert!(matches!(read, Err(Error::Damaged(_))), "{read:?}");
}

#[test]
fn a_packed_export_that_unpacks_without_end_is_refused_and_an_ordinary_one_opens() {
    // Arrange: an export as ncdu packs it, and one of a few kilobytes that
    // is 256 MiB of spaces unpacked.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (ordinary, bomb) = (dir.path().join("ordinary.zst"), dir.path().join("bomb.zst"));
    let export = br#"[1,2,{"progname":"ncdu"},[{"name":"/home"},{"name":"a","asize":5,"dsize":4096}]]"#;
    fs::write(&ordinary, zstd::encode_all(&export[..], 3).expect("packed")).expect("a file");
    let mut packer = zstd::Encoder::new(fs::File::create(&bomb).expect("a file"), 1).expect("a packer");
    let (head, tail) = export.split_at(export.len() - 1);
    io::Write::write_all(&mut packer, head).expect("packed");
    let spaces = vec![b' '; 1 << 20];
    for _ in 0..256 {
        io::Write::write_all(&mut packer, &spaces).expect("packed");
    }
    io::Write::write_all(&mut packer, tail).expect("packed");
    packer.finish().expect("packed");
    assert!(fs::metadata(&bomb).expect("the file").len() < 100_000);

    // Act
    let (opened, refused) = (open(&ordinary), open(&bomb));

    // Assert
    let (tree, _) = opened.expect("an ordinary export opens");
    assert_eq!(tree.totals(DirId::ROOT).items, 1);
    let said = refused.map(|_| "opened").map_err(|e| e.to_string());
    assert!(
        said.as_ref().is_err_and(|e| e.contains("unpacks to far more")),
        "{said:?}"
    );
}

/// Its length alone says it is no snapshot tss wrote. Not on Windows, where
/// a file this long takes the space.
#[cfg(unix)]
#[test]
fn a_file_longer_than_any_snapshot_is_refused_before_any_of_it_is_read() {
    // Arrange: a snapshot, then nothing to beyond the most one can hold.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let path = dir.path().join("long.tss");
    fs::write(&path, small()).expect("a file");
    let long = fs::File::options().write(true).open(&path).expect("the file");
    long.set_len(MAX_SNAPSHOT_READ + 1).expect("made long");

    // Act
    let began = std::time::Instant::now();
    let read = read(&path);

    // Assert
    assert!(
        matches!(read, Err(Error::Damaged("a snapshot too large"))),
        "{:?}",
        read.err()
    );
    assert!(began.elapsed().as_secs() < 1, "{:?}", began.elapsed());
}
