use std::os::unix::fs::{MetadataExt, symlink};

use super::*;
use crate::Child;

/// Every entry of `dir`, by name.
fn read_all(dir: &Dir) -> Vec<(Vec<u8>, RawEntry)> {
    let mut listing = Portable.list(dir).expect("list");
    let mut batch = EntryBatch::default();
    while Portable.read_batch(dir, &mut listing, &mut batch).expect("read") {}
    let mut out: Vec<(Vec<u8>, RawEntry)> = batch.iter().map(|(n, e)| (n.to_vec(), *e)).collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn entries_read_the_same_as_std_fs_says() {
    // Arrange
    let tmp = tempfile::tempdir().expect("temporary folder");
    let root = tmp.path();
    std::fs::write(root.join("data.bin"), vec![1u8; 9_000]).expect("file");
    std::fs::hard_link(root.join("data.bin"), root.join("again.bin")).expect("hard link");
    std::fs::create_dir(root.join("sub")).expect("folder");
    symlink("sub", root.join("link")).expect("link");

    // Act
    let (dir, root_entry) = Portable.open_root(root).expect("open");
    let entries = read_all(&dir);

    // Assert
    assert_eq!(root_entry.kind, EntryKind::Dir);
    let names: Vec<&[u8]> = entries.iter().map(|(n, _)| n.as_slice()).collect();
    assert_eq!(names, [b"again.bin".as_slice(), b"data.bin", b"link", b"sub"]);
    for (name, e) in &entries {
        let meta = std::fs::symlink_metadata(root.join(std::str::from_utf8(name).expect("ASCII"))).expect("stat");
        assert!(e.flags.contains(EntryFlags::STATTED));
        assert_eq!((e.apparent, e.allocated), (meta.len(), meta.blocks() * 512));
        assert_eq!(
            (e.inode, e.links, e.mtime),
            (meta.ino(), meta.nlink() as u32, meta.mtime())
        );
        assert_eq!(e.device, meta.dev());
    }
    let kinds: Vec<EntryKind> = entries.iter().map(|(_, e)| e.kind).collect();
    assert_eq!(
        kinds,
        [EntryKind::File, EntryKind::File, EntryKind::Symlink, EntryKind::Dir]
    );
}

/// Levels deep: 18 bytes each, so a 5,400-byte path, past `PATH_MAX` on
/// Linux (4,096) and macOS (1,024). The end-to-end test goes 5,000 deep
/// (plan, section 12.2); APFS takes half a minute to make that.
const DEPTH: usize = 300;

#[test]
fn a_tree_deeper_than_any_path_can_name_is_read_to_the_bottom() {
    // Arrange: made relative to each level's handle.
    let tmp = tempfile::tempdir().expect("temporary folder");
    let mut dir = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority()).expect("open");
    for _ in 0..DEPTH {
        dir.create_dir("deeper-and-deeper").expect("make a level");
        dir = dir.open_dir("deeper-and-deeper").expect("open a level");
    }
    dir.write("bottom.txt", b"here").expect("the last file");

    // Act: down through the backend, one level at a time.
    let (mut at, _) = Portable.open_root(tmp.path()).expect("open");
    let mut depth = 0;
    loop {
        let entries = read_all(&at);
        match entries.as_slice() {
            [(name, e)] if e.kind == EntryKind::Dir => {
                at = Portable
                    .open_child(
                        &at,
                        Child {
                            name,
                            device: 0,
                            link: false,
                        },
                    )
                    .expect("open the next level");
                depth += 1;
            }
            other => {
                // Assert
                assert_eq!(depth, DEPTH);
                assert_eq!(other.len(), 1);
                assert_eq!(other[0].0, b"bottom.txt");
                break;
            }
        }
    }
}

#[test]
fn a_link_to_a_folder_is_never_opened_as_one() {
    // Arrange
    let tmp = tempfile::tempdir().expect("temporary folder");
    std::fs::create_dir(tmp.path().join("real")).expect("folder");
    symlink("real", tmp.path().join("link")).expect("link");
    let (dir, _) = Portable.open_root(tmp.path()).expect("open");

    // Act
    let through_link = Portable.open_child(
        &dir,
        Child {
            name: b"link",
            device: 0,
            link: false,
        },
    );

    // Assert
    assert!(through_link.is_err(), "opened a folder through a link");
    assert!(
        Portable
            .open_child(
                &dir,
                Child {
                    name: b"real",
                    device: 0,
                    link: false
                }
            )
            .is_ok()
    );
}

#[test]
fn odd_names_go_in_and_come_back_as_the_same_bytes() {
    // Arrange: what this file system takes (APFS refuses invalid UTF-8).
    let tmp = tempfile::tempdir().expect("temporary folder");
    let mut odd: Vec<&[u8]> = vec![b"line\nbreak", b"\x1b[31mred", "日本語".as_bytes(), b"-dash"];
    if cfg!(target_os = "linux") {
        odd.push(b"invalid-\xff\xfe");
    }
    let dir = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority()).expect("open");
    for name in &odd {
        dir.create_dir(names::to_os(name)).expect("make a folder");
    }

    // Act
    let (root, _) = Portable.open_root(tmp.path()).expect("open");
    let listed = read_all(&root);

    // Assert: listed as they were made, and each opens by its listed bytes.
    let mut want: Vec<&[u8]> = odd.clone();
    want.sort();
    assert_eq!(listed.iter().map(|(n, _)| n.as_slice()).collect::<Vec<_>>(), want);
    for (name, _) in &listed {
        assert!(
            Portable
                .open_child(
                    &root,
                    Child {
                        name,
                        device: 0,
                        link: false
                    }
                )
                .is_ok(),
            "{}",
            name.escape_ascii()
        );
    }
}
