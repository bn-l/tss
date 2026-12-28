use std::collections::BTreeMap;
use std::os::unix::fs::symlink;

use super::*;
use crate::Child;
use crate::portable::Portable;

/// Every entry of the directory at `path` as `backend` reads it, by name,
/// and how many batches it took.
fn read_all<B: Backend>(backend: &B, path: &Path) -> (BTreeMap<Vec<u8>, RawEntry>, usize) {
    let (dir, _) = backend.open_root(path).expect("open");
    let mut listing = backend.list(&dir).expect("list");
    let (mut entries, mut batches) = (BTreeMap::new(), 0);
    loop {
        let mut batch = EntryBatch::default();
        let more = backend.read_batch(&dir, &mut listing, &mut batch).expect("read");
        backend.stat_batch(&dir, &mut batch).expect("stat");
        batches += usize::from(!batch.is_empty());
        for (name, e) in batch.iter() {
            let first = entries.insert(name.to_vec(), *e).is_none();
            assert!(first, "{} read twice", name.escape_ascii());
        }
        if !more {
            return (entries, batches);
        }
    }
}

/// What the tree takes from an entry. The two backends differ, by design,
/// in what else they report: only this one reads the compressed and
/// dataless flags and marks mount points, and neither tree nor scan reads a
/// directory's link count.
fn kept(e: &RawEntry) -> (EntryKind, i32, u64, u64, u64, u64, i64, Option<u32>) {
    let links = (e.kind != EntryKind::Dir).then_some(e.links);
    (
        e.kind,
        e.error,
        e.allocated,
        e.apparent,
        e.inode,
        e.device,
        e.mtime,
        links,
    )
}

#[test]
fn every_kind_of_entry_reads_as_the_portable_backend_reads_it() {
    // Arrange: a file, a second name for it, an empty file, a sparse file,
    // a folder, a link, a FIFO, a socket and a name that isn't ASCII.
    let tmp = tempfile::tempdir().expect("temporary folder");
    let root = tmp.path();
    std::fs::write(root.join("data.bin"), vec![1u8; 90_000]).expect("file");
    std::fs::hard_link(root.join("data.bin"), root.join("again.bin")).expect("hard link");
    std::fs::write(root.join("empty"), b"").expect("file");
    std::fs::File::create(root.join("sparse.img"))
        .and_then(|f| f.set_len(1 << 30))
        .expect("sparse file");
    std::fs::create_dir(root.join("sub")).expect("folder");
    std::fs::write(root.join("sub/inside"), b"x").expect("file");
    symlink("sub", root.join("link")).expect("link");
    let fifo = std::process::Command::new("mkfifo").arg(root.join("pipe")).status();
    assert!(fifo.expect("mkfifo runs").success());
    let _socket = std::os::unix::net::UnixListener::bind(root.join("sock")).expect("a socket");
    std::fs::write(root.join("naïve résumé.txt"), b"hi").expect("file");

    // Act
    let (native, _) = read_all(&Bulk::default(), root);
    let (portable, _) = read_all(&Portable, root);

    // Assert
    assert_eq!(native.len(), 9);
    assert_eq!(native.keys().collect::<Vec<_>>(), portable.keys().collect::<Vec<_>>());
    for (name, e) in &native {
        assert!(e.flags.contains(EntryFlags::STATTED), "{}", name.escape_ascii());
        assert_eq!(kept(e), kept(&portable[name]), "{}", name.escape_ascii());
    }
}

#[test]
fn the_root_reads_as_the_portable_backend_reads_it() {
    // Arrange
    let tmp = tempfile::tempdir().expect("temporary folder");

    // Act
    let (_, native) = Bulk::default().open_root(tmp.path()).expect("open");
    let (_, portable) = Portable.open_root(tmp.path()).expect("open");

    // Assert
    assert_eq!(kept(&native), kept(&portable));
}

#[test]
fn a_directory_too_big_for_one_call_is_read_over_several_batches_each_entry_once() {
    // Arrange: more entries than one call's buffer holds.
    let tmp = tempfile::tempdir().expect("temporary folder");
    for i in 0..3_000 {
        std::fs::write(tmp.path().join(format!("file-{i:04}")), b"").expect("file");
    }

    // Act
    let (entries, batches) = read_all(&Bulk::default(), tmp.path());

    // Assert
    assert_eq!(entries.len(), 3_000);
    assert!(batches > 1, "one call held every entry");
}

#[test]
fn a_child_is_opened_through_its_parent_and_never_through_a_link() {
    // Arrange
    let tmp = tempfile::tempdir().expect("temporary folder");
    std::fs::create_dir_all(tmp.path().join("a/b")).expect("folders");
    std::fs::write(tmp.path().join("a/b/deep.txt"), b"x").expect("file");
    symlink("a", tmp.path().join("to-a")).expect("link");
    let bulk = Bulk::default();
    let (root, _) = bulk.open_root(tmp.path()).expect("open");

    // Act
    let a = bulk
        .open_child(
            &root,
            Child {
                name: b"a",
                device: 0,
                link: false,
            },
        )
        .expect("a");
    let b = bulk
        .open_child(
            &a,
            Child {
                name: b"b",
                device: 0,
                link: false,
            },
        )
        .expect("b");
    let through_link = bulk.open_child(
        &root,
        Child {
            name: b"to-a",
            device: 0,
            link: false,
        },
    );

    // Assert
    let mut listing = bulk.list(&b).expect("list");
    let mut batch = EntryBatch::default();
    while bulk.read_batch(&b, &mut listing, &mut batch).expect("read") {}
    assert_eq!(batch.iter().map(|(n, _)| n).collect::<Vec<_>>(), [b"deep.txt"]);
    assert!(through_link.is_err(), "a link was followed");
}

#[test]
fn a_firmlinks_target_is_marked_where_it_sits_and_its_firmlink_is_not() {
    // Arrange: a stand-in for `/`, holding a "Users" of its own, and for the
    // data volume beside it, holding the targets of two firmlinks. A third
    // firmlink's target doesn't exist, as on a Mac that isn't Apple's own.
    let tmp = tempfile::tempdir().expect("temporary folder");
    let (root, data) = (tmp.path().join("root"), tmp.path().join("data"));
    for folder in [
        "root/Users",
        "data/Users/me",
        "data/System/Library/Caches",
        "data/System/Library/Fonts",
    ] {
        std::fs::create_dir_all(tmp.path().join(folder)).expect("folder");
    }
    let list = "/Users\tUsers\n/System/Library/Caches\tSystem/Library/Caches\n/AppleInternal\tAppleInternal\n";
    let bulk = Bulk {
        firmlinked: Arc::new(OnceLock::from(targets(list, &data))),
        ..Bulk::default()
    };

    // Act
    let marked = |path: &Path| {
        let (entries, _) = read_all(&bulk, path);
        entries
            .into_iter()
            .filter(|(_, e)| e.flags.contains(EntryFlags::FIRMLINKED))
            .map(|(name, _)| String::from_utf8(name).expect("ASCII"))
            .collect::<Vec<_>>()
    };

    // Assert
    assert_eq!(marked(&data), ["Users"]);
    assert_eq!(marked(&data.join("System/Library")), ["Caches"]);
    assert!(marked(&root).is_empty(), "a firmlink's own folder was marked");
    assert!(marked(&data.join("Users")).is_empty());
    assert_eq!(
        bulk.firmlinked.get().map(|t| t.values().map(Vec::len).sum::<usize>()),
        Some(2)
    );
}

#[test]
fn a_scan_that_doesnt_start_at_the_root_marks_nothing() {
    // Arrange
    let tmp = tempfile::tempdir().expect("temporary folder");
    std::fs::create_dir_all(tmp.path().join("System/Volumes/Data/Users")).expect("folders");
    let bulk = Bulk::default();

    // Act
    let (entries, _) = read_all(&bulk, tmp.path());

    // Assert
    assert!(bulk.firmlinked.get().is_none());
    assert!(entries.values().all(|e| !e.flags.contains(EntryFlags::FIRMLINKED)));
}

#[test]
fn a_backend_reading_below_a_scan_of_the_root_marks_the_firmlinks_targets_as_that_scan_does() {
    // Arrange: one for a folder of the data volume scanned again, the
    // scan's top `/`; and one whose scan's top is elsewhere.
    let data = Path::new(DATA_VOLUME);
    if !data.join("Users").is_dir() || !Path::new(FIRMLINKS).is_file() {
        eprintln!("no data volume of its own here, so nothing is tested");
        return;
    }
    let below_root = Bulk::default().below(Path::new("/"));
    let below_home = Bulk::default().below(&std::env::temp_dir());

    // Act
    let marked = |bulk: &Bulk| {
        let (entries, _) = read_all(bulk, data);
        entries
            .get(b"Users".as_slice())
            .is_some_and(|e| e.flags.contains(EntryFlags::FIRMLINKED))
    };

    // Assert
    assert!(marked(&below_root));
    assert!(!marked(&below_home));
}

#[test]
fn an_entry_read_by_itself_is_a_mount_point_where_a_disk_is_and_keeps_its_kind_when_it_cant_be_read() {
    // Arrange: a folder with a disk mounted in it, a plain folder and a
    // file beside that.
    let tmp = tempfile::tempdir().expect("temporary folder");
    let (image, at) = (tmp.path().join("disk.dmg"), tmp.path().join("disk"));
    std::fs::create_dir(&at).expect("a folder");
    std::fs::create_dir(tmp.path().join("plain")).expect("a folder");
    std::fs::write(tmp.path().join("file"), b"bytes").expect("a file");
    let hdiutil = |args: &[&std::ffi::OsStr]| {
        std::process::Command::new("hdiutil")
            .args(args)
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    let word = std::ffi::OsStr::new;
    assert!(hdiutil(&[
        word("create"),
        word("-size"),
        word("4m"),
        word("-fs"),
        word("HFS+"),
        word("-layout"),
        word("NONE"),
        image.as_os_str(),
    ]));
    assert!(hdiutil(&[
        word("attach"),
        word("-nobrowse"),
        word("-mountpoint"),
        at.as_os_str(),
        image.as_os_str(),
    ]));
    let (dir, _) = Bulk::default().open_root(tmp.path()).expect("open");

    // Act
    let marked = [b"disk".as_slice(), b"plain", b"file"]
        .map(|name| stat_instead(&dir, name, None).flags.contains(EntryFlags::MOUNT_POINT));
    let gone = [Some(Kind::Dir), Some(Kind::Symlink), None].map(|said| stat_instead(&dir, b"gone", said).kind);
    hdiutil(&[word("detach"), word("-force"), at.as_os_str()]);

    // Assert
    assert_eq!(marked, [true, false, false]);
    assert_eq!(gone, [EntryKind::Dir, EntryKind::Symlink, EntryKind::Other]);
}
