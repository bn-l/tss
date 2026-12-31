use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;

use super::*;

/// Packs one record the way `getattrlist(2)` describes: the length, the mask,
/// then each returned attribute 4-byte aligned, and the name after them.
#[derive(Clone, Debug, Default)]
struct Record {
    error: Option<u32>,
    name: Option<Vec<u8>>,
    device: Option<i32>,
    kind: Option<u32>,
    mtime: Option<(i64, i64)>,
    added: Option<(i64, i64)>,
    flags: Option<u32>,
    file_id: Option<u64>,
    mount_status: Option<u32>,
    links: Option<u32>,
    allocated: Option<i64>,
    size: Option<i64>,
    private_size: Option<i64>,
    clone_id: Option<u64>,
}

impl Record {
    fn pack(&self) -> Vec<u8> {
        let mut mask = [libc::ATTR_CMN_RETURNED_ATTRS, 0, 0, 0, 0];
        let mut fields = Vec::new();
        let mut name_at = None;
        fn put(fields: &mut Vec<u8>, mask: &mut [u32; 5], set: usize, bit: u32, bytes: &[u8]) {
            mask[set] |= bit;
            fields.extend_from_slice(bytes);
        }
        if let Some(e) = self.error {
            put(&mut fields, &mut mask, 0, ATTR_CMN_ERROR, &e.to_ne_bytes());
        }
        if self.name.is_some() {
            name_at = Some(fields.len());
            put(&mut fields, &mut mask, 0, libc::ATTR_CMN_NAME, &[0; 8]);
        }
        if let Some(d) = self.device {
            put(&mut fields, &mut mask, 0, libc::ATTR_CMN_DEVID, &d.to_ne_bytes());
        }
        if let Some(k) = self.kind {
            put(&mut fields, &mut mask, 0, libc::ATTR_CMN_OBJTYPE, &k.to_ne_bytes());
        }
        if let Some((s, ns)) = self.mtime {
            put(
                &mut fields,
                &mut mask,
                0,
                libc::ATTR_CMN_MODTIME,
                &[s.to_ne_bytes(), ns.to_ne_bytes()].concat(),
            );
        }
        if let Some(fl) = self.flags {
            put(&mut fields, &mut mask, 0, libc::ATTR_CMN_FLAGS, &fl.to_ne_bytes());
        }
        if let Some(id) = self.file_id {
            put(&mut fields, &mut mask, 0, libc::ATTR_CMN_FILEID, &id.to_ne_bytes());
        }
        if let Some((s, ns)) = self.added {
            put(
                &mut fields,
                &mut mask,
                0,
                libc::ATTR_CMN_ADDEDTIME,
                &[s.to_ne_bytes(), ns.to_ne_bytes()].concat(),
            );
        }
        if let Some(m) = self.mount_status {
            put(&mut fields, &mut mask, 2, libc::ATTR_DIR_MOUNTSTATUS, &m.to_ne_bytes());
        }
        if let Some(l) = self.links {
            put(&mut fields, &mut mask, 3, libc::ATTR_FILE_LINKCOUNT, &l.to_ne_bytes());
        }
        if let Some(a) = self.allocated {
            put(&mut fields, &mut mask, 3, libc::ATTR_FILE_ALLOCSIZE, &a.to_ne_bytes());
        }
        if let Some(s) = self.size {
            put(&mut fields, &mut mask, 3, libc::ATTR_FILE_DATALENGTH, &s.to_ne_bytes());
        }
        if let Some(p) = self.private_size {
            put(
                &mut fields,
                &mut mask,
                4,
                libc::ATTR_CMNEXT_PRIVATESIZE,
                &p.to_ne_bytes(),
            );
        }
        if let Some(c) = self.clone_id {
            put(&mut fields, &mut mask, 4, libc::ATTR_CMNEXT_CLONEID, &c.to_ne_bytes());
        }
        let header = 4 + 20;
        let mut rec: Vec<u8> = 0u32.to_ne_bytes().to_vec();
        for m in mask {
            rec.extend_from_slice(&m.to_ne_bytes());
        }
        rec.extend_from_slice(&fields);
        if let (Some(at), Some(name)) = (name_at, &self.name) {
            // The name follows the fixed fields, NUL-terminated; its
            // reference holds the offset from the reference itself.
            let reference = header + at;
            let offset = (rec.len() - reference) as i32;
            rec[reference..reference + 4].copy_from_slice(&offset.to_ne_bytes());
            rec[reference + 4..reference + 8].copy_from_slice(&(name.len() as u32 + 1).to_ne_bytes());
            rec.extend_from_slice(name);
            rec.push(0);
        }
        // Each record starts 8-byte aligned, so its length covers the padding.
        rec.resize(rec.len().next_multiple_of(8), 0);
        let len = rec.len() as u32;
        rec[..4].copy_from_slice(&len.to_ne_bytes());
        rec
    }
}

fn a_file() -> Record {
    Record {
        name: Some(b"holiday.mkv".to_vec()),
        device: Some(16_777_230),
        kind: Some(VREG),
        mtime: Some((1_796_000_000, 123_456_789)),
        flags: Some(0x20),
        file_id: Some(9_876_543_210),
        links: Some(1),
        allocated: Some(8192),
        size: Some(5000),
        ..Record::default()
    }
}

#[test]
fn a_file_record_gives_back_every_attribute() {
    // Arrange
    let buf = a_file().pack();

    // Act
    let got: Vec<_> = records(&buf, 1).collect();

    // Assert
    assert_eq!(
        got,
        [Ok(Entry {
            name: b"holiday.mkv",
            error: None,
            kind: Some(Kind::File),
            device: Some(16_777_230),
            file_id: Some(9_876_543_210),
            mtime: Some((1_796_000_000, 123_456_789)),
            added: None,
            flags: Some(0x20),
            mount_point: false,
            links: Some(1),
            allocated: Some(8192),
            size: Some(5000),
            private_size: None,
            clone_id: None,
        })]
    );
}

#[test]
fn records_follow_one_another_by_their_lengths() {
    // Arrange: a file, a mount point, and a link, each its own length.
    let dir = Record {
        name: Some("naïve folder".into()),
        kind: Some(VDIR),
        mount_status: Some(libc::DIR_MNTSTATUS_MNTPOINT),
        ..Record::default()
    };
    let link = Record {
        name: Some(b"l".to_vec()),
        kind: Some(VLNK),
        private_size: Some(0),
        ..Record::default()
    };
    let buf = [a_file().pack(), dir.pack(), link.pack()].concat();

    // Act
    let got: Vec<Entry<'_>> = records(&buf, 3).collect::<Result<_, _>>().expect("all three parse");

    // Assert
    let names: Vec<&[u8]> = got.iter().map(|e| e.name).collect();
    assert_eq!(names, [b"holiday.mkv".as_slice(), "naïve folder".as_bytes(), b"l"]);
    let kinds: Vec<Option<Kind>> = got.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [Some(Kind::File), Some(Kind::Dir), Some(Kind::Symlink)]);
    assert_eq!(
        got.iter().map(|e| e.mount_point).collect::<Vec<_>>(),
        [false, true, false]
    );
    assert_eq!(
        got.iter().map(|e| e.private_size).collect::<Vec<_>>(),
        [None, None, Some(0)]
    );
}

#[test]
fn an_entry_the_kernel_couldnt_read_carries_its_error_and_name() {
    // Arrange
    let buf = Record {
        error: Some(libc::EACCES as u32),
        name: Some(b"locked".to_vec()),
        ..Record::default()
    }
    .pack();

    // Act
    let got = records(&buf, 1).next().expect("one record").expect("it parses");

    // Assert
    assert_eq!(
        (got.name, got.error, got.kind),
        (b"locked".as_slice(), Some(libc::EACCES as u32), None)
    );
}

#[test]
fn broken_records_are_errors_not_panics() {
    // Arrange
    let good = a_file().pack();
    let mut too_long = good.clone();
    too_long[..4].copy_from_slice(&(good.len() as u32 + 8).to_ne_bytes());
    let mut too_short = good.clone();
    too_short[..4].copy_from_slice(&8u32.to_ne_bytes());
    let mut name_outside = good.clone();
    // The name reference is the first field after the mask.
    name_outside[24..28].copy_from_slice(&1_000i32.to_ne_bytes());
    let mut name_before = good.clone();
    name_before[24..28].copy_from_slice(&(-1_000i32).to_ne_bytes());
    let mut unasked = good.clone();
    unasked[4..8].copy_from_slice(&(COMMON | libc::ATTR_CMN_CRTIME).to_ne_bytes());
    let mut negative_size = good.clone();
    let size_at = good.len() - 8 - (b"holiday.mkv".len() + 1).next_multiple_of(8);
    negative_size[size_at..size_at + 8].copy_from_slice(&(-5i64).to_ne_bytes());

    for (what, buf) in [
        ("length past the buffer", too_long),
        ("length too short", too_short),
        ("name after the record", name_outside),
        ("name before the record", name_before),
        ("an attribute nobody asked for", unasked),
        ("a negative size", negative_size),
        ("no bytes at all", Vec::new()),
    ] {
        // Act
        let got: Vec<_> = records(&buf, 2).collect();

        // Assert: one error, then nothing.
        assert!(matches!(got.as_slice(), [Err(_)]), "{what}: {got:?}");
    }
}

/// Fuzzing on the stable compiler (plan, section 12.6): random bytes rarely
/// get past a record's length and mask, so the properties also build valid
/// records of every shape and then damage them.
mod properties {
    use proptest::collection::vec;
    use proptest::option::of;
    use proptest::prelude::*;

    use super::*;

    prop_compose! {
        fn any_record()(
            error in of(1u32..200),
            name in of(vec(1u8..=255, 1..300)),
            device in of(any::<i32>()),
            kind in of(0u32..8),
            mtime in of((any::<i64>(), 0i64..1_000_000_000)),
            added in of((any::<i64>(), 0i64..1_000_000_000)),
            flags in of(any::<u32>()),
            file_id in of(any::<u64>()),
            mount_status in of(any::<u32>()),
            links in of(any::<u32>()),
            allocated in of(0..i64::MAX),
            size in of(0..i64::MAX),
            private_size in of(0..i64::MAX),
            clone_id in of(any::<u64>()),
        ) -> Record {
            Record { error, name, device, kind, mtime, added, flags, file_id, mount_status, links, allocated, size, private_size, clone_id }
        }
    }

    /// What the parser should make of `r`.
    fn expected(r: &Record) -> Entry<'_> {
        let unsigned = |v: Option<i64>| v.map(|v| v as u64);
        Entry {
            name: r.name.as_deref().unwrap_or_default(),
            error: r.error,
            kind: r.kind.map(|k| match k {
                VREG => Kind::File,
                VDIR => Kind::Dir,
                VLNK => Kind::Symlink,
                _ => Kind::Other,
            }),
            device: r.device,
            file_id: r.file_id,
            mtime: r.mtime,
            added: r.added,
            flags: r.flags,
            mount_point: r
                .mount_status
                .is_some_and(|m| m & (libc::DIR_MNTSTATUS_MNTPOINT | DIR_MNTSTATUS_TRIGGER) != 0),
            links: r.links,
            allocated: unsigned(r.allocated),
            size: unsigned(r.size),
            private_size: unsigned(r.private_size),
            clone_id: r.clone_id,
        }
    }

    proptest! {
        #[test]
        fn any_bytes_parse_or_fail_without_panicking(buf in vec(any::<u8>(), 0..512), count in 0usize..8) {
            // Act and assert: whatever the bytes, the parser returns.
            for entry in records(&buf, count) {
                let _ = entry;
            }
        }

        #[test]
        fn well_formed_records_of_any_shape_parse_back_exactly(batch in vec(any_record(), 1..20)) {
            // Arrange
            let buf: Vec<u8> = batch.iter().flat_map(Record::pack).collect();

            // Act
            let got: Vec<_> = records(&buf, batch.len()).collect();

            // Assert
            let want: Vec<_> = batch.iter().map(|r| Ok(expected(r))).collect();
            prop_assert_eq!(got, want);
        }

        #[test]
        fn damaged_records_fail_cleanly_and_never_point_outside_the_buffer(
            batch in vec(any_record(), 1..8),
            damage in vec((any::<prop::sample::Index>(), any::<u8>()), 1..16),
            cut in any::<prop::sample::Index>(),
            extra in 0usize..4,
        ) {
            // Arrange: some bytes overwritten, the end cut off, and more
            // records claimed than there are.
            let mut buf: Vec<u8> = batch.iter().flat_map(Record::pack).collect();
            for (at, byte) in &damage {
                let i = at.index(buf.len());
                buf[i] = *byte;
            }
            buf.truncate(cut.index(buf.len() + 1));

            // Act
            let got: Vec<_> = records(&buf, batch.len() + extra).collect();

            // Assert: every name lies inside the buffer, and nothing follows
            // an error.
            let inside = buf.as_ptr_range();
            for entry in got.iter().flatten() {
                let name = entry.name.as_ptr_range();
                prop_assert!(entry.name.is_empty() || (inside.start <= name.start && name.end <= inside.end));
            }
            if let Some(first) = got.iter().position(Result::is_err) {
                prop_assert_eq!(first, got.len() - 1, "records after an error");
            }
        }
    }
}

#[test]
fn a_real_directory_reads_the_same_as_std_fs_says() {
    // Arrange: a file, a hard link to it, a folder, a link and a non-ASCII name.
    let tmp = tempfile::tempdir().expect("temporary folder");
    let dir = tmp.path();
    std::fs::write(dir.join("data.bin"), vec![7u8; 10_000]).expect("file");
    std::fs::hard_link(dir.join("data.bin"), dir.join("again.bin")).expect("hard link");
    std::fs::create_dir(dir.join("sub")).expect("folder");
    std::os::unix::fs::symlink("data.bin", dir.join("link")).expect("link");
    std::fs::write(dir.join("naïve.txt"), b"hi").expect("file");

    // Act
    let mut d = Directory::open(dir, 4096, false).expect("open");
    let mut seen = Vec::new();
    while let Some(batch) = d.next_batch().expect("read") {
        for entry in batch {
            let e = entry.expect("a well-formed record");
            seen.push((
                e.name.to_vec(),
                e.kind,
                e.size,
                e.allocated,
                e.links,
                e.file_id,
                e.mtime,
                e.device,
            ));
        }
    }

    // Assert
    seen.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(seen.len(), 5, "{seen:?}");
    for (name, kind, size, allocated, links, file_id, mtime, device) in seen {
        let meta = std::fs::symlink_metadata(dir.join(std::ffi::OsStr::from_bytes(&name))).expect("stat");
        let shown = String::from_utf8_lossy(&name);
        assert_eq!(file_id, Some(meta.ino()), "{shown}");
        assert_eq!(device, Some(meta.dev() as i32), "{shown}");
        assert_eq!(mtime, Some((meta.mtime(), meta.mtime_nsec())), "{shown}");
        match kind.expect("a type") {
            Kind::File => {
                assert_eq!(size, Some(meta.len()), "{shown}");
                assert_eq!(allocated, Some(meta.blocks() * 512), "{shown}");
                assert_eq!(links, Some(meta.nlink() as u32), "{shown}");
            }
            Kind::Dir => assert!(meta.is_dir(), "{shown}"),
            Kind::Symlink => assert!(meta.file_type().is_symlink(), "{shown}"),
            Kind::Other => panic!("{shown} isn't a FIFO or device"),
        }
    }
}

#[test]
fn a_buffer_too_small_for_every_entry_is_read_over_several_batches() {
    // Arrange: 300 entries, a buffer that holds a few dozen.
    let tmp = tempfile::tempdir().expect("temporary folder");
    for i in 0..300 {
        std::fs::write(tmp.path().join(format!("file-{i:03}")), b"x").expect("file");
    }

    // Act
    let mut d = Directory::open(tmp.path(), 4096, false).expect("open");
    let (mut batches, mut names) = (0, Vec::new());
    while let Some(batch) = d.next_batch().expect("read") {
        batches += 1;
        names.extend(batch.map(|e| e.expect("well formed").name.to_vec()));
    }

    // Assert
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 300);
    assert!(batches > 1, "one batch held everything");
}

#[test]
fn stored_says_by_path_what_opening_the_file_says_and_doesnt_follow_a_symlink() {
    // Arrange: an original, a clone of it, a copy, and a symlink to it.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let at = |name: &str| dir.path().join(name);
    std::fs::write(at("original"), vec![7u8; 1 << 20]).expect("a file");
    let path = |name: &str| at(name).to_str().expect("a UTF-8 path").to_owned();
    for args in [
        vec!["-c", &path("original"), &path("clone")],
        vec![&path("original"), &path("copy")],
    ] {
        let ok = std::process::Command::new("cp")
            .args(&args)
            .status()
            .expect("cp runs")
            .success();
        assert!(ok, "cp {args:?}");
    }
    std::os::unix::fs::symlink(at("original"), at("link")).expect("a symlink");
    let opened = |name: &str| clone_id(File::open(at(name)).expect("a file").as_fd()).expect("an answer");

    // Act
    let s = |name: &str| stored(&at(name)).expect("an answer");
    let (original, clone, copy, link) = (s("original"), s("clone"), s("copy"), s("link"));

    // Assert: the clone id opening gives, the file's id and length, and the
    // symlink itself, not what it points to.
    let ino = |name: &str| std::fs::metadata(at(name)).expect("a file").ino();
    assert_eq!(original.clone_id, opened("original"));
    assert!(original.clone_id.is_some(), "APFS has clone ids");
    assert_eq!(clone.clone_id, original.clone_id);
    assert_ne!(copy.clone_id, original.clone_id);
    assert_eq!(
        (original.file_id, original.len, original.regular, original.compressed),
        (Some(ino("original")), Some(1 << 20), true, false)
    );
    assert_eq!(clone.file_id, Some(ino("clone")));
    assert!(!link.regular, "the symlink was followed");
}

#[test]
fn a_clone_has_its_originals_clone_id_and_a_copy_or_a_changed_clone_has_not() {
    // Arrange: on the temporary folder's APFS volume, an original, a clone
    // of it, a byte-for-byte copy, and a clone then written to.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let at = |name: &str| dir.path().join(name);
    std::fs::write(at("original"), vec![7u8; 1 << 20]).expect("a file");
    let cp = |args: &[&str]| {
        let ok = std::process::Command::new("cp")
            .args(args)
            .status()
            .expect("cp runs")
            .success();
        assert!(ok, "cp {args:?}");
    };
    let path = |name: &str| at(name).to_str().expect("a UTF-8 path").to_owned();
    cp(&["-c", &path("original"), &path("clone")]);
    cp(&[&path("original"), &path("copy")]);
    cp(&["-c", &path("original"), &path("changed")]);
    {
        use std::io::{Seek, Write};
        let mut f = std::fs::File::options()
            .write(true)
            .open(at("changed"))
            .expect("the clone");
        f.seek(std::io::SeekFrom::Start(4096)).expect("seek");
        f.write_all(&[8u8; 4096]).expect("a block changed");
    }
    let id = |name: &str| clone_id(File::open(at(name)).expect("a file").as_fd()).expect("an answer");

    // Act
    let (original, clone, copy, changed) = (id("original"), id("clone"), id("copy"), id("changed"));

    // Assert
    assert!(original.is_some(), "APFS has clone ids");
    assert_eq!(clone, original);
    assert_ne!(copy, original);
    assert_ne!(changed, original);
}

#[test]
fn a_clone_changed_through_a_map_has_an_id_of_its_own_while_the_change_is_in_memory() {
    // Arrange: `b` a clone of `a`; a byte of `b` changed through a shared
    // map, still mapped, as a program writing a file through one leaves it:
    // the page not yet written out, `b`'s blocks on the disk still `a`'s.
    use std::os::fd::AsFd;
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    let len = 1 << 20;
    std::fs::write(&a, vec![5u8; len]).expect("a file");
    let path = |p: &std::path::Path| std::ffi::CString::new(p.as_os_str().as_bytes()).expect("no NUL");
    let (from, to) = (path(&a), path(&b));
    // SAFETY: both are NUL-terminated paths that outlive the call.
    if unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), 0) } != 0 {
        eprintln!("this volume can't clone files, so nothing is tested");
        return;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&b)
        .expect("b, to write");
    // SAFETY: maps the `len` bytes `file` holds, shared, for this test only;
    // nothing else maps it, and it is unmapped below before `file` closes.
    let map = unsafe {
        rustix::mm::mmap(
            std::ptr::null_mut(),
            len,
            rustix::mm::ProtFlags::READ | rustix::mm::ProtFlags::WRITE,
            rustix::mm::MapFlags::SHARED,
            &file,
            0,
        )
    }
    .expect("mapped");
    // SAFETY: byte 100 is inside the `len` bytes just mapped, written to.
    unsafe { map.cast::<u8>().add(100).write(9) };
    let id = |p: &std::path::Path| clone_id(std::fs::File::open(p).expect("opened").as_fd()).expect("an id");

    // Act
    let (of_a, of_b) = (id(&a), id(&b));

    // Assert: read, `b` differs from `a`; so its id must.
    assert_eq!(std::fs::read(&b).expect("read")[100], 9);
    assert!(of_a.is_some() && of_b.is_some(), "{of_a:?} {of_b:?}");
    assert_ne!(of_a, of_b, "a clone changed through a map kept the id it shared");
    // SAFETY: the map made above, of `len` bytes, not used after.
    unsafe { rustix::mm::munmap(map, len) }.expect("unmapped");
}
