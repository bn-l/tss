//! Writing generated trees to disk, in temporary folders.
#![cfg(unix)]

use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use tss_fakefs::{Content, EntryId, Kind, Shape, Storage, Tree, listing};
use xtask::Size;
use xtask::fixture::{self, Data, remove_written, write};

/// A tree written into a fresh temporary folder, deleted again on drop.
struct Written {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

impl Written {
    fn new(tree: &Tree) -> Written {
        let tmp = tempfile::tempdir().expect("temporary folder");
        let root = tmp.path().join("tree");
        write(tree, &root, Data::Bytes).expect("the tree is written");
        Written { _tmp: tmp, root }
    }

    fn path(&self, tree: &Tree, id: EntryId) -> PathBuf {
        self.root.join(std::ffi::OsStr::from_bytes(&tree.path(id)))
    }
}

impl Drop for Written {
    fn drop(&mut self) {
        // Unreadable folders would stop the temporary folder being deleted.
        remove_written(&self.root).expect("the written tree is deleted");
    }
}

fn small(seed: u64) -> Tree {
    tss_fakefs::generate(&Size::Small.shape(seed))
}

fn quick(seed: u64) -> Tree {
    tss_fakefs::generate(&Shape {
        names: tss_fakefs::NameRules::native(),
        ..Shape::new(seed, 4_000)
    })
}

fn find(tree: &Tree, test: impl Fn(&tss_fakefs::Entry) -> bool) -> EntryId {
    tree.ids().find(|&id| test(tree.entry(id))).expect("the tree has one")
}

#[test]
fn the_same_seed_writes_the_same_fixture_every_time() {
    // Arrange: the small fixture itself, twice.
    let tree = small(1);

    // Act
    let (a, b) = (Written::new(&tree), Written::new(&small(1)));
    let (listed_a, listed_b) = (
        xtask::disk::list(&a.root).expect("list"),
        xtask::disk::list(&b.root).expect("list"),
    );

    // Assert: identical, and exactly the tree generated.
    assert_eq!(listed_a.len(), listed_b.len());
    assert!(listed_a == listed_b, "two writes of one seed differ");
    fixture::check(&tree, &a.root).expect("the disk holds the generated tree");
}

#[test]
fn files_on_disk_hold_exactly_the_generated_bytes() {
    // Arrange
    let tree = quick(2);
    let w = Written::new(&tree);
    let tag = find(&tree, |e| &*e.name == b"CACHEDIR.TAG");
    let big = find(
        &tree,
        |e| matches!(&e.kind, Kind::File(f) if f.size > 100 << 20 && f.storage == Storage::Full),
    );
    let small = find(
        &tree,
        |e| matches!(&e.kind, Kind::File(f) if (1..100).contains(&f.size)),
    );

    for id in [tag, big, small] {
        let f = tree.file(id).expect("a file");
        let mut file = fs::File::open(w.path(&tree, id)).expect("open");

        // Act: the start, across the end of the header, and the very end.
        let mut start = vec![0; 8_192.min(f.size as usize)];
        file.read_exact(&mut start).expect("read the start");
        let mut want = vec![0; start.len()];
        f.content.read_at(f.size, 0, &mut want);

        // Assert
        assert_eq!(start, want, "{}", tree.path(id).escape_ascii());
        let mut rest = Vec::new();
        if f.size <= 1 << 20 {
            file.read_to_end(&mut rest).expect("read the rest");
            assert!(rest.iter().all(|&b| b == 0), "zeros after the header");
            assert_eq!(start.len() + rest.len(), f.size as usize);
        }
    }
    assert!(
        matches!(&tree.file(tag).expect("a file").content, Content::Text(t) if t.starts_with(b"Signature: 8a477f597d28d172789f06886806bc55"))
    );
}

#[test]
fn large_files_are_holes_so_the_fixture_takes_little_disk() {
    // Arrange
    let tree = quick(3);
    let w = Written::new(&tree);

    // Act: what the files claim and what the disk gives them.
    let mut files: Vec<(u64, u64, String)> = Vec::new();
    for line in xtask::disk::list(&w.root).expect("list") {
        let meta = fs::symlink_metadata(w.root.join(std::ffi::OsStr::from_bytes(&line.path))).expect("stat");
        if meta.is_file() {
            files.push((meta.blocks() * 512, meta.len(), line.path.escape_ascii().to_string()));
        }
    }
    let apparent: u64 = files.iter().map(|f| f.1).sum();
    let allocated: u64 = files.iter().map(|f| f.0).sum();

    // Assert
    assert!(apparent > 50 << 30, "the tree claims tens of gigabytes: {apparent}");
    files.sort_unstable_by(|a, b| b.cmp(a));
    assert!(
        allocated * 100 < apparent,
        "{allocated} bytes allocated for {apparent} claimed; most allocated: {:?}",
        &files[..3]
    );
}

#[test]
fn planted_cases_survive_on_disk() {
    // Arrange
    let tree = quick(4);
    let w = Written::new(&tree);
    let link = find(&tree, |e| matches!(e.kind, Kind::HardLink(_)));
    let Kind::HardLink(original) = tree.entry(link).kind else {
        unreachable!()
    };
    let locked = find(&tree, |e| matches!(&e.kind, Kind::Dir(d) if d.unreadable));
    let download = find(&tree, |e| matches!(&e.kind, Kind::File(f) if f.origin.is_some()));
    let stat = |id: EntryId| fs::symlink_metadata(w.path(&tree, id)).expect("stat");

    // Act
    let (a, b) = (stat(link), stat(original));
    let locked_meta = stat(locked);
    let origin = if cfg!(target_os = "macos") {
        xattr::get(w.path(&tree, download), "com.apple.metadata:kMDItemWhereFroms")
    } else {
        xattr::get(w.path(&tree, download), "user.xdg.origin.url")
    };

    // Assert: a hard link is the same file; a locked folder is mode 000; a
    // download says where it came from, if the file system keeps attributes.
    assert_eq!((a.dev(), a.ino()), (b.dev(), b.ino()), "a hard link is the same file");
    assert!(a.nlink() >= 2);
    assert_eq!(locked_meta.permissions().mode() & 0o777, 0, "locked");
    match origin {
        Ok(Some(value)) => assert!(
            value.windows(9).any(|w| w == b"downloads"),
            "the origin is the download's URL"
        ),
        Ok(None) => panic!("the download has no origin"),
        Err(e) => assert!(
            e.raw_os_error()
                .is_some_and(|c| c == libc::ENOTSUP || c == libc::EOPNOTSUPP),
            "reading the origin failed: {e}"
        ),
    }
}

#[test]
fn removing_refuses_anything_outside_the_fixture_folder() {
    // Arrange
    let tmp = tempfile::tempdir().expect("temporary folder");
    let precious = tmp.path().join("precious");
    fs::create_dir(&precious).expect("a folder");

    // Act
    let err = fixture::remove(&precious).expect_err("refused");

    // Assert
    assert!(err.to_string().contains("isn't inside"), "{err}");
    assert!(precious.exists(), "nothing was deleted");
    assert!(!Path::new(&fixture::folder()).starts_with(tmp.path()));
}

#[test]
fn the_expected_listing_leaves_out_what_is_inside_unreadable_folders() {
    // Arrange
    let tree = quick(5);
    let locked = find(&tree, |e| matches!(&e.kind, Kind::Dir(d) if d.unreadable));
    let inside = tree.children(locked)[0];

    // Act
    let lines = listing::expected(&tree);

    // Assert
    assert!(lines.iter().any(|l| l.path == tree.path(locked)));
    assert!(!lines.iter().any(|l| l.path == tree.path(inside)));
}
