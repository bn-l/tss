use std::collections::BTreeMap;
use std::os::unix::fs::symlink;
use std::process::Command;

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

/// What the tree takes from an entry, but its device: this backend gives
/// mount ids, the portable one device numbers.
fn kept(e: &RawEntry) -> (EntryKind, i32, u64, u64, u64, i64, Option<u32>) {
    let links = (e.kind != EntryKind::Dir).then_some(e.links);
    (e.kind, e.error, e.allocated, e.apparent, e.inode, e.mtime, links)
}

/// Mounts a file system of `kind` on `at`. False, saying the test is
/// skipped, where mounting isn't allowed: it needs root in a privileged
/// container, as `just test-linux` runs.
fn mount(kind: &str, at: &Path) -> bool {
    let allowed = rustix::process::geteuid().is_root()
        && Command::new("mount")
            .args(["-t", kind, kind])
            .arg(at)
            .status()
            .is_ok_and(|s| s.success());
    if !allowed {
        eprintln!("skipped: mounting {kind} isn't allowed here; `just test-linux` runs privileged");
    }
    allowed
}

#[test]
fn every_kind_of_entry_reads_as_the_portable_backend_reads_it() {
    // Arrange
    let tmp = tempfile::tempdir().expect("temporary folder");
    let root = tmp.path();
    std::fs::write(root.join("data.bin"), vec![1u8; 90_000]).expect("file");
    std::fs::hard_link(root.join("data.bin"), root.join("again.bin")).expect("hard link");
    std::fs::write(root.join("empty"), b"").expect("file");
    std::fs::File::create(root.join("sparse.img"))
        .and_then(|f| f.set_len(1 << 30))
        .expect("sparse file");
    std::fs::create_dir(root.join("sub")).expect("folder");
    symlink("sub", root.join("link")).expect("link");
    let fifo = Command::new("mkfifo").arg(root.join("pipe")).status();
    assert!(fifo.expect("mkfifo runs").success());
    let _socket = std::os::unix::net::UnixListener::bind(root.join("sock")).expect("a socket");
    std::fs::write(root.join("naïve \x1b[31m.txt"), b"hi").expect("file");

    // Act
    let (native, _) = read_all(&Getdents::default(), root);
    let (portable, _) = read_all(&Portable, root);

    // Assert: the same, and every entry on the root's mount.
    let (_, top) = Getdents::default().open_root(root).expect("open");
    assert_eq!(native.len(), 9);
    assert_eq!(native.keys().collect::<Vec<_>>(), portable.keys().collect::<Vec<_>>());
    for (name, e) in &native {
        assert!(e.flags.contains(EntryFlags::STATTED), "{}", name.escape_ascii());
        assert_eq!(kept(e), kept(&portable[name]), "{}", name.escape_ascii());
        assert_eq!(e.device, top.device, "{}", name.escape_ascii());
        assert!(!e.flags.contains(EntryFlags::MOUNT_POINT), "{}", name.escape_ascii());
    }
}

#[test]
fn a_directory_bigger_than_one_buffer_is_read_over_several_batches_each_entry_once() {
    // Arrange: more names than 32 KiB of directory entries holds.
    let tmp = tempfile::tempdir().expect("temporary folder");
    for i in 0..3_000 {
        std::fs::write(tmp.path().join(format!("a-rather-long-file-name-{i:04}")), b"").expect("file");
    }

    // Act
    let (entries, batches) = read_all(&Getdents::default(), tmp.path());

    // Assert
    assert_eq!(entries.len(), 3_000);
    assert!(batches > 1, "one buffer held every entry");
}

#[test]
fn an_entry_deleted_between_listing_and_stat_is_counted_as_vanished() {
    // Arrange
    let tmp = tempfile::tempdir().expect("temporary folder");
    std::fs::write(tmp.path().join("stays"), b"x").expect("file");
    std::fs::write(tmp.path().join("goes"), b"x").expect("file");
    let backend = Getdents::default();
    let (dir, _) = backend.open_root(tmp.path()).expect("open");
    let mut batch = EntryBatch::default();
    while backend.read_batch(&dir, &mut (), &mut batch).expect("read") {}

    // Act
    std::fs::remove_file(tmp.path().join("goes")).expect("delete");
    backend.stat_batch(&dir, &mut batch).expect("stat");

    // Assert
    let gone: Vec<&[u8]> = batch.iter().filter(|(_, e)| e.vanished()).map(|(n, _)| n).collect();
    assert_eq!(gone, [b"goes"]);
}

#[test]
fn a_child_is_opened_through_its_parent_and_never_through_a_link() {
    // Arrange
    let tmp = tempfile::tempdir().expect("temporary folder");
    std::fs::create_dir_all(tmp.path().join("a/b")).expect("folders");
    symlink("a", tmp.path().join("to-a")).expect("link");
    let backend = Getdents::default();
    let (root, entry) = backend.open_root(tmp.path()).expect("open");

    // Act
    let a = backend.open_child(
        &root,
        Child {
            name: b"a",
            device: entry.device,
            link: false,
        },
    );
    let through_link = backend.open_child(
        &root,
        Child {
            name: b"to-a",
            device: entry.device,
            link: false,
        },
    );

    // Assert
    assert!(
        a.and_then(|a| backend.open_child(
            &a,
            Child {
                name: b"b",
                device: entry.device,
                link: false
            }
        ))
        .is_ok()
    );
    assert!(through_link.is_err(), "a link was followed");
}

#[test]
fn a_mount_inside_the_scan_is_marked_and_a_pseudo_file_system_is_excluded() {
    // Arrange: a memory file system, which is entered, and a proc, which
    // isn't.
    let tmp = tempfile::tempdir().expect("temporary folder");
    for dir in ["memory", "kernel", "plain"] {
        std::fs::create_dir(tmp.path().join(dir)).expect("folder");
    }
    if !mount("tmpfs", &tmp.path().join("memory")) {
        return;
    }
    assert!(mount("proc", &tmp.path().join("kernel")), "tmpfs mounted, so proc can");

    // Act
    let (entries, _) = read_all(&Getdents::default(), tmp.path());

    // Assert
    let flags = |name: &[u8]| entries[name].flags;
    assert!(flags(b"memory").contains(EntryFlags::MOUNT_POINT));
    assert!(!flags(b"memory").contains(EntryFlags::SYSTEM));
    assert!(flags(b"kernel").contains(EntryFlags::MOUNT_POINT | EntryFlags::SYSTEM));
    assert!(!flags(b"plain").contains(EntryFlags::MOUNT_POINT));
    for dir in ["memory", "kernel"] {
        let _ = Command::new("umount").arg(tmp.path().join(dir)).status();
    }
}

/// A made-up sysfs tree: each device a folder under `devices/` with its
/// queue's rotational flag, and `dev/block/MAJOR:MINOR` linking to it, as
/// the kernel lays them out.
struct Sysfs(tempfile::TempDir);

impl Sysfs {
    fn new() -> Sysfs {
        let sys = Sysfs(tempfile::tempdir().expect("temporary folder"));
        std::fs::create_dir_all(sys.0.path().join("dev/block")).expect("dev/block");
        sys
    }

    /// A disk at `path` under `devices/`, numbered `number`, and whether
    /// its queue says it spins.
    fn disk(&self, path: &str, number: &str, spins: bool) {
        let dir = self.0.path().join("devices").join(path);
        std::fs::create_dir_all(dir.join("queue")).expect("queue");
        std::fs::write(dir.join("queue/rotational"), if spins { "1\n" } else { "0\n" }).expect("flag");
        std::fs::write(dir.join("dev"), format!("{number}\n")).expect("dev");
        symlink(&dir, self.0.path().join("dev/block").join(number)).expect("link");
    }

    /// A partition of the disk at `disk`, numbered `number`.
    fn partition(&self, disk: &str, name: &str, number: &str) {
        let dir = self.0.path().join("devices").join(disk).join(name);
        std::fs::create_dir_all(&dir).expect("partition");
        std::fs::write(dir.join("partition"), "1\n").expect("partition");
        std::fs::write(dir.join("dev"), format!("{number}\n")).expect("dev");
        symlink(&dir, self.0.path().join("dev/block").join(number)).expect("link");
    }

    /// Puts the device at `beneath` under the one at `above`.
    fn stack(&self, above: &str, beneath: &str) {
        let dir = self.0.path().join("devices").join(above).join("slaves");
        std::fs::create_dir_all(&dir).expect("slaves");
        let name = Path::new(beneath).file_name().expect("a name");
        symlink(self.0.path().join("devices").join(beneath), dir.join(name)).expect("link");
    }

    fn spins(&self, major: u32, minor: u32) -> bool {
        rotational(self.0.path(), major, minor)
    }
}

#[test]
fn only_real_disks_that_say_they_spin_count_as_spinning() {
    // Arrange: a virtual machine's disk claiming to spin, as Docker's
    // does; a SATA disk that spins, seen through its partition; an NVMe
    // disk; and a mapped device on the SATA disk.
    let sys = Sysfs::new();
    sys.disk("pci0000:00/virtio2/block/vda", "254:0", true);
    sys.partition("pci0000:00/virtio2/block/vda", "vda1", "254:1");
    sys.disk("pci0000:00/ata1/host0/block/sda", "8:0", true);
    sys.partition("pci0000:00/ata1/host0/block/sda", "sda1", "8:1");
    sys.disk("pci0000:00/nvme/nvme0/block/nvme0n1", "259:0", false);
    sys.disk("virtual/block/dm-0", "253:0", false);
    sys.stack("virtual/block/dm-0", "pci0000:00/ata1/host0/block/sda/sda1");

    // Act and assert
    assert!(!sys.spins(254, 1), "a virtio disk's flag isn't trusted");
    assert!(sys.spins(8, 1), "a partition of a spinning disk spins");
    assert!(!sys.spins(259, 0), "NVMe doesn't spin");
    assert!(sys.spins(253, 0), "a mapped device on a spinning disk spins");
    assert!(!sys.spins(7, 7), "a device sysfs doesn't know doesn't spin");
}

#[test]
fn followed_symlink_to_proc_is_marked_system() {
    // Arrange
    let tmp = tempfile::tempdir().expect("tempdir");
    symlink("/proc", tmp.path().join("to_proc")).expect("symlink");
    let backend = Getdents::default();
    let (root, _) = backend.open_root(tmp.path()).expect("open");

    // Act
    let followed = backend.follow(&root, b"to_proc").expect("follow");

    // Assert
    assert!(
        followed.flags.contains(EntryFlags::SYSTEM),
        "followed symlink to /proc must be marked EntryFlags::SYSTEM"
    );
}
