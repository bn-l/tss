use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use tss_fakefs::memfs::MemFs;
use tss_fakefs::{EntryId, PlantedKind, Shape, Tree as Sim};
use tss_ingest::{Engine, Keep};
use tss_scan::{DirStatus, EntryBatch, EntryFlags, EntryKind, RawEntry, Scan, ScanOptions};
use tss_tree::Tree;

use super::*;
use crate::fakefs::FakeSource;

/// A backend reporting no file longer than [`CAP`]: generated files claim
/// real sizes, gigabytes of mostly zeros, too many to hash in a test.
struct Capped(MemFs);

impl Capped {
    fn cap(batch: &mut tss_scan::EntryBatch) {
        for e in batch
            .entries_mut()
            .iter_mut()
            .filter(|e| e.kind == tss_scan::EntryKind::File)
        {
            e.apparent = e.apparent.min(CAP);
            e.allocated = e.allocated.min(CAP);
        }
    }
}

impl tss_scan::Backend for Capped {
    type Dir = <MemFs as tss_scan::Backend>::Dir;
    type Listing = <MemFs as tss_scan::Backend>::Listing;

    fn open_root(&self, path: &Path) -> io::Result<(Self::Dir, tss_scan::RawEntry)> {
        self.0.open_root(path)
    }

    fn open_child(&self, parent: &Self::Dir, child: tss_scan::Child<'_>) -> io::Result<Self::Dir> {
        self.0.open_child(parent, child)
    }

    fn follow(&self, dir: &Self::Dir, name: &[u8]) -> io::Result<tss_scan::RawEntry> {
        self.0.follow(dir, name)
    }

    fn list(&self, dir: &Self::Dir) -> io::Result<Self::Listing> {
        self.0.list(dir)
    }

    fn read_batch(&self, dir: &Self::Dir, l: &mut Self::Listing, out: &mut tss_scan::EntryBatch) -> io::Result<bool> {
        let more = self.0.read_batch(dir, l, out)?;
        Capped::cap(out);
        Ok(more)
    }

    fn stat_batch(&self, dir: &Self::Dir, batch: &mut tss_scan::EntryBatch) -> io::Result<()> {
        self.0.stat_batch(dir, batch)?;
        Capped::cap(batch);
        Ok(())
    }
}

fn scanned(sim: &Arc<Sim>) -> Engine {
    let scan = Scan::new(
        Capped(MemFs::new(Arc::clone(sim))),
        PathBuf::from("/"),
        ScanOptions::default(),
    );
    let mut engine = Engine::new(b"home", Keep::Tree);
    tss_fakefs::run_scan(&scan, 2, 1, |m| engine.apply(m));
    engine.wait_sorted();
    engine
}

/// No file is longer than this here: see [`Capped`].
const CAP: u64 = 4 << 20;

/// Every group of copies at or below the root, files and folders, among
/// files of at most [`CAP`] bytes.
fn find<S: Source>(tree: &Tree, source: &S, min_size: u64) -> (Vec<Group>, Vec<FolderGroup>, usize) {
    let (groups, folders, same_file, _) = find_hashed(tree, source, min_size);
    (groups, folders, same_file)
}

/// As [`find`], with every file's hash.
fn find_hashed<S: Source>(
    tree: &Tree,
    source: &S,
    min_size: u64,
) -> (Vec<Group>, Vec<FolderGroup>, usize, folders::Hashes) {
    let sizes = size_groups(tree, tss_tree::DirId::ROOT, min_size);
    let (mut groups, mut same_file) = (Vec::new(), 0);
    let read = AtomicU64::new(0);
    let mut buf = Vec::new();
    for g in sizes.groups {
        let l = lockstep(source, g, &mut buf, &read, &|| true, None, Compare::default());
        groups.extend(l.groups);
        same_file += l.same_file;
    }
    let running = folders::running(tree, tss_tree::DirId::ROOT, &groups, min_size);
    let mut hashes = folders::Hashes::default();
    for g in &groups {
        for m in &g.members {
            hashes.insert(m.dir, m.name.clone(), g.hash);
        }
    }
    let mut to_read = running.to_read(min_size);
    while let Some(job) = to_read.next_job(tree) {
        for c in job {
            if let Ok(h) = whole(source, &c, &mut buf, &read, None) {
                hashes.insert(c.dir, c.name, h);
            }
        }
    }
    let found = folder_groups(tree, &running.folders, &hashes, false, &StoredAs::of(&groups));
    (groups, found, same_file, hashes)
}

/// `path`'s names joined by `/`, as the tests write paths, on any system.
fn slashed(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[test]
fn every_planted_copy_is_found_and_nothing_else_is_matched() {
    let mut total = 0;
    for seed in 0..6 {
        // Arrange
        let sim = Arc::new(tss_fakefs::generate(&Shape::new(seed, 4_000)));
        let engine = scanned(&sim);
        let tree = engine.tree().expect("a tree");
        let source = FakeSource::new(Arc::clone(&sim), b"home").capped(CAP);

        // Act
        let (groups, folder_groups, _) = find(tree, &source, 1);

        // Assert: within a group, every file has the same contents.
        for g in &groups {
            let first = source.file(&g.members[0].path).expect("a file");
            for m in &g.members {
                let f = source.file(&m.path).expect("a file");
                assert_eq!((f.1, &f.2), (first.1, &first.2), "seed {seed}: {}", m.path.display());
            }
        }
        // Each planted file's copies are together in one group, as are a
        // planted folder's, or a folder holding them.
        let mut checked = 0;
        let group_of = |path: &PathBuf| groups.iter().position(|g| g.members.iter().any(|m| &m.path == path));
        let folder_of = |d: tss_tree::DirId| {
            folder_groups
                .iter()
                .position(|g| g.dirs.iter().any(|&x| tree.is_within(d, x)))
        };
        let dir_at = |e: EntryId| -> Option<tss_tree::DirId> {
            let path = sim.path(e);
            let mut at = tss_tree::DirId::ROOT;
            for part in path.split(|&b| b == b'/').filter(|p| !p.is_empty()) {
                at = tree.children(at).find(|&c| tree.name(c) == part)?;
            }
            Some(at)
        };
        // Every file of an entry, itself or below it.
        let sizes = |e: EntryId| -> Vec<u64> {
            let mut out = Vec::new();
            let mut stack = vec![e];
            while let Some(x) = stack.pop() {
                stack.extend(sim.children(x));
                out.extend(sim.file(x).map(|f| f.size));
            }
            out
        };
        for planted in sim.planted() {
            let hidden = planted.members.iter().any(|&m| sim.is_hidden_by_unreadable(m));
            let all: Vec<u64> = planted.members.iter().flat_map(|&m| sizes(m)).collect();
            if hidden || all.is_empty() || all.contains(&0) {
                continue;
            }
            checked += 1;
            match planted.kind {
                PlantedKind::File => {
                    let paths: Vec<PathBuf> = planted
                        .members
                        .iter()
                        .map(|&m| PathBuf::from(format!("home/{}", String::from_utf8_lossy(&sim.path(m)))))
                        .collect();
                    let found: Vec<Option<usize>> = paths.iter().map(group_of).collect();
                    assert!(
                        found[0].is_some() && found.iter().all(|f| *f == found[0]),
                        "seed {seed}: {paths:?}"
                    );
                }
                PlantedKind::Folder => {
                    let dirs: Vec<tss_tree::DirId> = planted.members.iter().filter_map(|&m| dir_at(m)).collect();
                    let found: Vec<Option<usize>> = dirs.iter().map(|&d| folder_of(d)).collect();
                    let why: Vec<String> = dirs
                        .iter()
                        .map(|&d| {
                            let mut stack = vec![d];
                            let mut lines = vec![format!(
                                "{} {:?}",
                                String::from_utf8_lossy(&tree.path(d)),
                                tree.flags(d)
                            )];
                            while let Some(x) = stack.pop() {
                                stack.extend(tree.children(x));
                                for f in tree.files(x) {
                                    let grouped = groups
                                        .iter()
                                        .any(|g| g.members.iter().any(|m| m.dir == x && *m.name == *f.name));
                                    lines.push(format!(
                                        "  {:?} {} {} grouped={grouped}",
                                        f.kind,
                                        String::from_utf8_lossy(&f.name),
                                        f.apparent
                                    ));
                                }
                            }
                            lines.join("\n")
                        })
                        .collect();
                    let groups_with: Vec<&FolderGroup> = folder_groups
                        .iter()
                        .filter(|g| {
                            dirs.iter()
                                .any(|&d| g.dirs.iter().any(|&x| tree.is_within(d, x) || tree.is_within(x, d)))
                        })
                        .collect();
                    assert!(
                        found[0].is_some() && found.iter().all(|f| *f == found[0]),
                        "seed {seed}: folders {dirs:?} groups near {groups_with:?}\n{}",
                        why.join("\n")
                    );
                }
            }
        }
        total += checked;
    }
    assert!(total >= 10, "only {total} planted copies were small enough to check");
}

#[test]
fn no_file_is_read_more_than_once() {
    // Arrange
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(3, 4_000)));
    let engine = scanned(&sim);
    let source = FakeSource::new(Arc::clone(&sim), b"home").capped(CAP);

    // Act
    find(engine.tree().expect("a tree"), &source, 1);

    // Assert: no file's bytes were read more than its length, though some
    // were in several groups' running (the small files inside folders),
    // but for its end, checked once its first block agreed with another's.
    let read = source.read();
    assert!(!read.is_empty());
    for (&id, &bytes) in read.iter() {
        let size = sim.file(id).expect("a file").size.min(CAP);
        assert!(
            bytes <= size + END as u64,
            "{} read {bytes} of {size} bytes",
            String::from_utf8_lossy(&sim.path(id))
        );
    }
}

/// Files' contents given outright, by path.
struct Bytes(HashMap<PathBuf, Vec<u8>>);

impl Source for Bytes {
    type File = (Vec<u8>, u64);

    fn open(&self, path: &Path) -> io::Result<Opened<Self::File>> {
        let bytes = self
            .0
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let inode = self.0.keys().position(|p| p == path).unwrap_or(0) as u128;
        let len = Some(bytes.len() as u64);
        Ok(Opened {
            file: (bytes, 0),
            identity: Identity { device: 1, inode },
            len,
            stamp: None,
        })
    }

    fn read_at(&self, (bytes, _): &mut Self::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let from = (offset as usize).min(bytes.len());
        let n = buf.len().min(bytes.len() - from);
        buf[..n].copy_from_slice(&bytes[from..from + n]);
        Ok(n)
    }
}

fn candidate(name: &str, size: u64) -> Candidate {
    Candidate {
        dir: tss_tree::DirId::ROOT,
        name: name.as_bytes().to_vec(),
        path: PathBuf::from(name),
        size,
        allocated: size,
        mtime: 0,
        data: None,
        other_names: false,
    }
}

#[test]
fn files_differing_only_in_their_last_byte_or_in_the_middle_are_not_copies() {
    // Arrange: 3 MiB files, two the same, one with its last byte changed,
    // one with a byte in the middle changed.
    let size = 3 << 20;
    let base = vec![7u8; size];
    let mut last = base.clone();
    last[size - 1] = 8;
    let mut middle = base.clone();
    middle[size / 2] = 8;
    let source = Bytes(HashMap::from([
        (PathBuf::from("a"), base.clone()),
        (PathBuf::from("b"), base),
        (PathBuf::from("last"), last),
        (PathBuf::from("middle"), middle),
    ]));
    let candidates = ["a", "b", "last", "middle"].map(|n| candidate(n, size as u64)).to_vec();

    // Act
    let l = lockstep(
        &source,
        candidates,
        &mut Vec::new(),
        &AtomicU64::new(0),
        &|| true,
        None,
        Compare::default(),
    );

    // Assert
    let names: Vec<Vec<&str>> = l
        .groups
        .iter()
        .map(|g| g.members.iter().map(|m| m.path.to_str().expect("a name")).collect())
        .collect();
    assert_eq!(names, [vec!["a", "b"]]);
}

#[test]
fn files_differing_only_near_their_end_cost_their_first_block_and_end_not_their_whole_except_on_a_spinning_disk() {
    // Arrange: 8 MiB files: two the same, and a pair differing only 100
    // bytes from their end, as files with a trailer written last do.
    let size = 8usize << 20;
    let base: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    let mut late = base.clone();
    late[size - 100] ^= 1;
    let source = Bytes(HashMap::from([
        (PathBuf::from("a"), base.clone()),
        (PathBuf::from("b"), base.clone()),
        (PathBuf::from("c"), base),
        (PathBuf::from("late"), late),
    ]));
    let read = |names: &[&str], compare: Compare| {
        let read = AtomicU64::new(0);
        let candidates = names.iter().map(|n| candidate(n, size as u64)).collect();
        let l = lockstep(&source, candidates, &mut Vec::new(), &read, &|| true, None, compare);
        (l.groups.len(), read.into_inner())
    };
    let spinning = Compare {
        spinning: true,
        ..Compare::default()
    };
    let (block, end, size) = (crate::lockstep::FIRST_BLOCK as u64, END as u64, size as u64);

    // Act
    let apart = read(&["c", "late"], Compare::default());
    let copies = read(&["a", "b"], Compare::default());
    let apart_spinning = read(&["c", "late"], spinning);

    // Assert: told apart by their ends after the first block; copies read
    // whole and their ends once more; on a spinning disk, where reading the
    // end costs a seek, these files are too small for it, and read whole.
    assert_eq!(apart, (0, 2 * (block + end)));
    assert_eq!(copies, (1, 2 * (size + end)));
    assert_eq!(apart_spinning, (0, 2 * size));
}

#[test]
fn two_names_of_one_file_are_not_copies() {
    // Arrange: the same path twice, as two names of one file are one inode.
    let source = Bytes(HashMap::from([(PathBuf::from("a"), vec![1u8; 2 << 20])]));

    // Act
    let l = lockstep(
        &source,
        vec![candidate("a", 2 << 20), candidate("a", 2 << 20)],
        &mut Vec::new(),
        &AtomicU64::new(0),
        &|| true,
        None,
        Compare::default(),
    );

    // Assert
    assert!(l.groups.is_empty());
    assert_eq!(l.same_file, 1);
}

#[test]
fn the_original_is_in_a_reference_folder_then_as_the_leading_criterion_says() {
    // Arrange
    let at = |path: &str, mtime: i64| Candidate {
        mtime,
        path: PathBuf::from(path),
        name: Path::new(path).file_name().expect("a name").as_encoded_bytes().to_vec(),
        ..candidate("x", 1)
    };
    let members = [
        at("a/b/c/old-long-name.jpg", 100),
        at("a/new.jpg", 300),
        at("a/b/mid-name.jpg", 200),
    ];

    // Act
    let pick = |references: &[PathBuf], first| Choosing::new(references, first).choose(&members, false).original;
    let picks = [
        pick(&[], First::Oldest),
        pick(&[], First::Shallowest),
        pick(&[], First::ShortestName),
        pick(&[PathBuf::from("a/b")], First::Shallowest),
    ];

    // Assert
    assert_eq!(picks, [0, 1, 1, 2]);
    assert_eq!(First::Oldest.next().next().next(), First::Oldest);
}

#[cfg(unix)]
mod safely;

mod again;

mod replacing {
    use std::fs;

    use tss_delete::{Journal, Protect};

    use super::*;
    use crate::replace::{self, Ended, How, Recovered, Refused, Replacer};

    /// Two copies on disk, `original` and `copy`, as the finder saw them.
    pub(super) fn pair(dir: &Path) -> (Candidate, Candidate) {
        let bytes: Vec<u8> = (0..(1u32 << 20)).map(|i| (i % 251) as u8).collect();
        let at = |name: &str| {
            let path = dir.join(name);
            fs::write(&path, &bytes).expect("a file");
            seen(&path)
        };
        (at("original"), at("copy"))
    }

    /// The file at `path` as the finder sees it now.
    pub(super) fn seen(path: &Path) -> Candidate {
        let meta = fs::metadata(path).expect("its attributes");
        Candidate {
            dir: tss_tree::DirId::ROOT,
            name: path.file_name().expect("a name").as_encoded_bytes().to_vec(),
            size: meta.len(),
            allocated: meta.len(),
            mtime: meta
                .modified()
                .expect("a time")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("after 1970")
                .as_secs() as i64,
            path: path.to_owned(),
            data: None,
            other_names: false,
        }
    }

    /// A replacer for files in `dir`, its journal beside them.
    pub(super) fn replacer(dir: &Path) -> Replacer {
        Replacer::new(
            Protect::new(None, &dir.join("scan-root"), &[dir.join("kept")]),
            Journal::at(dir.join("journal.jsonl")),
        )
    }

    #[cfg(unix)]
    fn inode(path: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).expect("a file").ino()
    }

    /// Every name in `dir` but the journal's.
    pub(super) fn left(dir: &Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .expect("the folder")
            .map(|e| e.expect("an entry").file_name())
            .filter(|n| n != "journal.jsonl")
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_hard_link_makes_both_paths_one_file_with_the_same_bytes() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (original, copy) = pair(dir.path());
        let before = fs::read(&copy.path).expect("the copy");

        // Act
        replacer(dir.path())
            .replace(&copy, &original, How::Link)
            .expect("replaced");

        // Assert
        #[cfg(unix)]
        assert_eq!(inode(&copy.path), inode(&original.path));
        assert_eq!(fs::read(&copy.path).expect("the copy"), before);
        assert_eq!(left(dir.path()), ["copy", "original"], "no temporary file left");
        assert_eq!(
            replace::recover(&dir.path().join("journal.jsonl")).expect("read"),
            [],
            "finished"
        );
    }

    #[test]
    fn a_clone_keeps_two_files_the_copy_keeping_its_bytes_and_dates_or_is_refused_where_there_are_none() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (original, copy) = pair(dir.path());
        let before = fs::metadata(&copy.path).expect("the copy").modified().expect("a time");

        // Act
        let result = replacer(dir.path()).replace(&copy, &original, How::Clone);

        // Assert: APFS, btrfs and XFS clone; elsewhere it says so.
        match result {
            Ok(()) => {
                #[cfg(unix)]
                assert_ne!(inode(&copy.path), inode(&original.path));
                assert_eq!(
                    fs::read(&copy.path).expect("the copy"),
                    fs::read(&original.path).expect("the original")
                );
                assert_eq!(
                    fs::metadata(&copy.path).expect("the copy").modified().expect("a time"),
                    before
                );
            }
            #[cfg(target_os = "macos")]
            Err(Refused::NoClones) => panic!("APFS clones"),
            #[cfg(not(target_os = "macos"))]
            Err(Refused::NoClones) => {}
            Err(e) => panic!("{e}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_clone_takes_the_copys_permissions_and_extended_attributes_not_the_originals() {
        use std::os::unix::fs::PermissionsExt;

        // Arrange: each with its own mode and its own value of one
        // attribute; the original has another the copy lacks.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (original, copy) = pair(dir.path());
        match xattr::set(&original.path, "user.tss.test", b"original") {
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                eprintln!("skipped: this file system has no extended attributes");
                return;
            }
            set => set.expect("an attribute"),
        }
        xattr::set(&original.path, "user.tss.only", b"original").expect("an attribute");
        xattr::set(&copy.path, "user.tss.test", b"copy").expect("an attribute");
        fs::set_permissions(&original.path, fs::Permissions::from_mode(0o444)).expect("a mode");
        fs::set_permissions(&copy.path, fs::Permissions::from_mode(0o640)).expect("a mode");
        let (original, copy) = (seen(&original.path), seen(&copy.path));

        // Act
        let result = replacer(dir.path()).replace(&copy, &original, How::Clone);

        // Assert
        if matches!(result, Err(Refused::NoClones)) {
            return;
        }
        result.expect("replaced");
        let mode = fs::metadata(&copy.path).expect("the copy").permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        assert_eq!(
            xattr::get(&copy.path, "user.tss.test").expect("read"),
            Some(b"copy".to_vec())
        );
        assert_eq!(xattr::get(&copy.path, "user.tss.only").expect("read"), None);
        assert_eq!(
            xattr::get(&original.path, "user.tss.test").expect("read"),
            Some(b"original".to_vec()),
            "the original is untouched"
        );
    }

    #[test]
    fn a_copy_changed_since_it_was_read_is_left_alone() {
        // Arrange: the copy rewritten after the finder saw it, as long as
        // before but different.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (original, copy) = pair(dir.path());
        let mut bytes = fs::read(&copy.path).expect("the copy");
        bytes[500] ^= 0xff;
        fs::write(&copy.path, &bytes).expect("rewritten");
        fs::File::options()
            .write(true)
            .open(&copy.path)
            .and_then(|f| f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(copy.mtime as u64)))
            .expect("its old time back");

        // Act
        let result = replacer(dir.path()).replace(&copy, &original, How::Link);

        // Assert: refused, by the bytes, and nothing changed.
        assert!(matches!(result, Err(Refused::Changed(_))), "{result:?}");
        assert_eq!(fs::read(&copy.path).expect("the copy"), bytes);
        assert_eq!(left(dir.path()), ["copy", "original"]);
    }

    #[test]
    fn a_protected_copy_is_left_alone() {
        // Arrange: the copy in a folder the config protects.
        let dir = tempfile::tempdir().expect("a temporary folder");
        fs::create_dir(dir.path().join("kept")).expect("a folder");
        let (original, _) = pair(dir.path());
        fs::copy(&original.path, dir.path().join("kept/copy")).expect("a copy");
        let copy = seen(&dir.path().join("kept/copy"));

        // Act
        let result = replacer(dir.path()).replace(&copy, &original, How::Link);

        // Assert
        assert!(matches!(result, Err(Refused::Protected(_))), "{result:?}");
        #[cfg(unix)]
        assert_ne!(inode(&copy.path), inode(&original.path));
    }

    #[test]
    fn a_replacement_cut_off_at_each_step_is_recovered_once_leaving_the_copy_whole() {
        for step in [
            "intent written",
            "new file made",
            "swapped with the copy",
            "the old copy removed",
        ] {
            // Arrange: a crash after `step`, as the journal and the folder
            // are left.
            let dir = tempfile::tempdir().expect("a temporary folder");
            let (original, copy) = pair(dir.path());
            let bytes = fs::read(&copy.path).expect("the copy");
            let temp = replace::beside(&copy.path);
            let journal = dir.path().join("journal.jsonl");
            Journal::at(journal.clone())
                .intend(replace::intent(&copy, &original, &temp, How::Link))
                .expect("written");
            if step != "intent written" {
                fs::hard_link(&original.path, &temp).expect("the new file");
            }
            if step == "the old copy removed" {
                fs::rename(&temp, &copy.path).expect("renamed");
            } else if step == "swapped with the copy" {
                assert!(
                    tss_os::fs::swap(&temp, &copy.path).expect("swapped") || cfg!(windows),
                    "this disk swaps"
                );
            }

            // Act
            let first = replace::recover(&journal).expect("recovered");
            let second = replace::recover(&journal).expect("recovered");

            // Assert: no temporary file; the copy whole, replaced or not.
            let ended = if step == "new file made" || (cfg!(windows) && step == "swapped with the copy") {
                Ended::Undone
            } else {
                Ended::Done
            };
            assert_eq!(
                first,
                [Recovered {
                    copy: copy.path.clone(),
                    ended
                }],
                "{step}"
            );
            assert_eq!(second, [], "{step}: twice changes nothing more");
            assert_eq!(left(dir.path()), ["copy", "original"], "{step}");
            assert_eq!(fs::read(&copy.path).expect("the copy"), bytes, "{step}");
            assert_eq!(fs::read(&original.path).expect("the original"), bytes, "{step}");
        }
    }
}

#[test]
fn folders_pair_up_file_by_file_only_when_every_file_is_at_the_same_path() {
    // Arrange: x/ and y/ alike; z/ holds the same contents, one file under
    // another name.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    let big: Vec<u8> = (0..(2u32 << 20)).map(|i| (i % 253) as u8).collect();
    for (d, name) in [("x", "a.dat"), ("y", "a.dat"), ("z", "renamed.dat")] {
        std::fs::create_dir_all(root.join(d).join("sub")).expect("a folder");
        std::fs::write(root.join(d).join(name), &big).expect("a file");
        std::fs::write(root.join(d).join("sub/b.txt"), b"small and the same").expect("a file");
        std::fs::write(root.join(d).join("sub/empty"), b"").expect("a file");
    }
    let scan = Scan::new(native(), root.clone(), ScanOptions::default());
    let mut engine = Engine::new(&names::to_bytes(root.as_os_str()), Keep::Tree);
    tss_fakefs::run_scan(&scan, 1, 1, |m| engine.apply(m));
    engine.wait_sorted();
    let tree = engine.tree().expect("a tree");
    let (_, groups, _, hashes) = find_hashed(tree, &Disk, MIN_SIZE);
    let dir_of = |name: &[u8]| {
        tree.children(tss_tree::DirId::ROOT)
            .find(|&c| tree.name(c) == name)
            .expect("a folder")
    };
    let (x, y, z) = (dir_of(b"x"), dir_of(b"y"), dir_of(b"z"));

    // Act
    let alike = folders::pairs(tree, y, x, &hashes);
    let renamed = folders::pairs(tree, z, x, &hashes);
    let only = folders::only_in(tree, z, x);

    // Assert: one group of three; y pairs with x path by path, the empty
    // file left out; z doesn't, and has one name x lacks.
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(groups[0].dirs.len(), 3);
    let alike: Vec<(String, String)> = alike
        .expect("the same layout")
        .iter()
        .map(|(c, o)| {
            let rel = |p: &Path, top: &str| slashed(p.strip_prefix(root.join(top)).expect("below"));
            (rel(&c.path, "y"), rel(&o.path, "x"))
        })
        .collect();
    let mut alike = alike;
    alike.sort();
    assert_eq!(
        alike,
        [
            ("a.dat".into(), "a.dat".into()),
            ("sub/b.txt".into(), "sub/b.txt".into())
        ]
    );
    assert_eq!(renamed, None);
    assert_eq!(only, [b"renamed.dat".to_vec()]);
}

mod caching {
    use std::fs;
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::cache::HashCache;

    /// The file at `path` as the finder sees it now.
    fn seen(path: &Path) -> Candidate {
        let meta = fs::metadata(path).expect("its attributes");
        Candidate {
            dir: tss_tree::DirId::ROOT,
            name: path.file_name().expect("a name").as_encoded_bytes().to_vec(),
            size: meta.len(),
            allocated: meta.len(),
            mtime: meta
                .modified()
                .expect("a time")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("after 1970")
                .as_secs() as i64,
            path: path.to_owned(),
            data: None,
            other_names: false,
        }
    }

    /// One look for copies among `paths`, with the cache in `file`: the
    /// groups' sorted names, and the bytes read.
    fn look(paths: &[PathBuf], file: &Path) -> (Vec<Vec<String>>, u64) {
        look_with(paths, file, false)
    }

    /// As [`look`], comparing bytes too if `paranoid`.
    fn look_with(paths: &[PathBuf], file: &Path, paranoid: bool) -> (Vec<Vec<String>>, u64) {
        let cache = HashCache::at(file.to_owned());
        let read = AtomicU64::new(0);
        let candidates = paths.iter().map(|p| seen(p)).collect();
        let l = lockstep(
            &Disk,
            candidates,
            &mut Vec::new(),
            &read,
            &|| true,
            Some(&cache),
            Compare {
                paranoid,
                ..Compare::default()
            },
        );
        cache.save().expect("saved");
        let mut groups: Vec<Vec<String>> = l
            .groups
            .iter()
            .map(|g| {
                let mut names: Vec<String> = g
                    .members
                    .iter()
                    .map(|m| String::from_utf8_lossy(&m.name).into_owned())
                    .collect();
                names.sort();
                names
            })
            .collect();
        groups.sort();
        (groups, read.load(Ordering::Relaxed))
    }

    #[test]
    fn an_empty_file_looked_at_alone_then_beside_another_is_its_copy() {
        // Arrange: an empty file and another name of it, then a second
        // empty file; one cache throughout.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (a, b, c) = (dir.path().join("a"), dir.path().join("b"), dir.path().join("c"));
        fs::write(&a, b"").expect("a");
        fs::hard_link(&a, &b).expect("b");
        fs::write(&c, b"").expect("c");
        let file = dir.path().join("cache");

        // Act: the two names alone, so the file is set apart, remembered;
        // then beside the other.
        let alone = look(&[a.clone(), b.clone()], &file);
        let beside = look(&[a, b, c], &file);

        // Assert
        assert_eq!(alone, (vec![], 0));
        assert_eq!(beside, (vec![vec!["a".to_owned(), "c".to_owned()]], 0));
    }

    #[test]
    fn a_second_look_reads_nothing_of_copies_it_has_seen_and_finds_them_again() {
        // Arrange: a.bin and b.bin the same; c.bin as long, differing.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let size = 3usize << 20;
        let bytes: Vec<u8> = (0..size).map(|i| (i % 249) as u8).collect();
        let mut other = bytes.clone();
        other[size - 1] ^= 1;
        let paths: Vec<PathBuf> = ["a.bin", "b.bin", "c.bin"].iter().map(|n| dir.path().join(n)).collect();
        fs::write(&paths[0], &bytes).expect("a file");
        fs::write(&paths[1], &bytes).expect("a file");
        fs::write(&paths[2], &other).expect("a file");
        let file = dir.path().join("cache/hashes.bin");

        // Act
        let first = look(&paths[..2], &file);
        let second = look(&paths[..2], &file);
        let with_c = look(&paths, &file);

        let paranoid = look_with(&paths[..2], &file, true);

        // Assert: the copies read once, and their ends checked, then not at
        // all; c.bin, never seen, read to its first block and its end, by
        // which it is told apart from theirs, remembered. Paranoid, nothing
        // remembered stands in for reading.
        let ab = vec![vec!["a.bin".to_owned(), "b.bin".to_owned()]];
        assert_eq!(first, (ab.clone(), 2 * (size + END) as u64));
        assert_eq!(second, (ab.clone(), 0));
        assert_eq!(with_c, (ab.clone(), (crate::lockstep::FIRST_BLOCK + END) as u64));
        assert_eq!(paranoid, (ab, 2 * (size + END) as u64));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&file).expect("the cache").permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn a_second_look_at_files_of_one_size_reads_no_more_than_the_first_and_a_third_reads_nothing() {
        // Arrange: 200 files of one size, each its own but for 10 pairs of
        // copies, as raw photos or database segments are.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let size = 300usize << 10;
        let paths: Vec<PathBuf> = (0..200).map(|i| dir.path().join(format!("f{i:03}.raw"))).collect();
        for (i, p) in paths.iter().enumerate() {
            let seed = if i < 20 { i / 2 } else { i } as u8;
            let bytes: Vec<u8> = (0..size)
                .map(|b| (b as u8).wrapping_mul(7).wrapping_add(seed))
                .collect();
            fs::write(p, bytes).expect("a file");
        }
        let file = dir.path().join("hashes.bin");

        // Act
        let first = look(&paths, &file);
        let second = look(&paths, &file);
        let third = look(&paths, &file);

        // Assert
        assert_eq!(first.0.len(), 10, "the ten pairs");
        assert_eq!((second.0.clone(), third.0.clone()), (first.0.clone(), first.0.clone()));
        assert!(second.1 <= first.1, "run 2 read {} bytes, run 1 {}", second.1, first.1);
        assert_eq!(third.1, 0, "run 3 read {} bytes", third.1);
    }

    #[test]
    fn a_second_look_at_files_told_apart_by_their_end_reads_nothing() {
        // Arrange: a.bin and b.bin of one size, differing in their last
        // byte, so the first look tells them apart by their ends.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let size = 3usize << 20;
        let a: Vec<u8> = (0..size).map(|i| (i % 247) as u8).collect();
        let mut b = a.clone();
        b[size - 1] ^= 1;
        let paths: Vec<PathBuf> = ["a.bin", "b.bin"].iter().map(|n| dir.path().join(n)).collect();
        fs::write(&paths[0], &a).expect("a file");
        fs::write(&paths[1], &b).expect("a file");
        let file = dir.path().join("hashes.bin");
        let first = look(&paths, &file);

        // Act
        let second = look(&paths, &file);

        // Assert: the first look reads their first blocks and ends; the
        // second knows both, so reads nothing.
        let (block, end) = (crate::lockstep::FIRST_BLOCK as u64, END as u64);
        assert_eq!(first, (Vec::new(), 2 * (block + end)));
        assert_eq!(second, (Vec::new(), 0));
    }

    #[test]
    fn a_new_copy_of_a_file_set_apart_before_is_found_reading_that_one_again_from_the_start() {
        // Arrange: a.bin and b.bin, of one size, differing in their first
        // block, looked at; then c.bin, a copy of a.bin, comes.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let size = 1usize << 20;
        let a: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let mut b = a.clone();
        b[0] ^= 1;
        let paths: Vec<PathBuf> = ["a.bin", "b.bin", "c.bin"].iter().map(|n| dir.path().join(n)).collect();
        fs::write(&paths[0], &a).expect("a file");
        fs::write(&paths[1], &b).expect("a file");
        let file = dir.path().join("hashes.bin");
        let first = look(&paths[..2], &file);
        fs::write(&paths[2], &a).expect("a copy");

        // Act
        let second = look(&paths, &file);

        // Assert: a.bin and c.bin read whole, and their ends checked; b.bin
        // not at all.
        assert!(first.0.is_empty());
        let ac = vec![vec!["a.bin".to_owned(), "c.bin".to_owned()]];
        assert_eq!(second, (ac, 2 * (size + END) as u64));
    }

    #[test]
    fn a_file_rewritten_in_place_with_its_time_put_back_is_read_again() {
        // Arrange: a.bin and b.bin the same, remembered; then b.bin
        // rewritten as long and as old, different by one byte.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let size = 2usize << 20;
        let bytes = vec![5u8; size];
        let paths: Vec<PathBuf> = ["a.bin", "b.bin"].iter().map(|n| dir.path().join(n)).collect();
        for p in &paths {
            fs::write(p, &bytes).expect("a file");
        }
        let file = dir.path().join("hashes.bin");
        let first = look(&paths, &file);
        let modified = fs::metadata(&paths[1]).expect("b.bin").modified().expect("a time");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut changed = bytes.clone();
        changed[size / 2] = 6;
        fs::write(&paths[1], &changed).expect("rewritten");
        fs::File::options()
            .write(true)
            .open(&paths[1])
            .and_then(|f| f.set_modified(modified))
            .expect("its time back");

        // Act
        let second = look(&paths, &file);

        // Assert: the change time gave it away: only b.bin read again, as
        // far as the block holding the changed byte, where a.bin, told by
        // what was learned of it, differs.
        assert_eq!(first.0.len(), 1);
        assert!(second.0.is_empty());
        assert!(
            second.1 > size as u64 / 2 && second.1 <= size as u64,
            "read {} of {size} bytes",
            second.1
        );
    }

    /// The disk, counting the files opened and looked at, and the bytes read.
    #[derive(Default)]
    struct Counting {
        opens: AtomicU64,
        looks: AtomicU64,
        read: AtomicU64,
    }

    impl Source for Counting {
        type File = fs::File;
        const OPENS_AT_ONCE: usize = Disk::OPENS_AT_ONCE;
        const LOOKS_AT_ONCE: usize = Disk::LOOKS_AT_ONCE;

        fn open(&self, path: &Path) -> io::Result<Opened<fs::File>> {
            self.opens.fetch_add(1, Ordering::Relaxed);
            Disk.open(path)
        }

        fn look(&self, path: &Path) -> io::Result<Option<crate::Looked>> {
            self.looks.fetch_add(1, Ordering::Relaxed);
            Disk.look(path)
        }

        fn read_at(&self, file: &mut fs::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            let n = Disk.read_at(file, offset, buf)?;
            self.read.fetch_add(n as u64, Ordering::Relaxed);
            Ok(n)
        }

        fn data(&self, file: &fs::File, identity: Identity) -> Option<(u64, u64)> {
            Disk.data(file, identity)
        }

        fn data_at(&self, path: &Path, identity: Identity, len: u64) -> Option<io::Result<Option<(u64, u64)>>> {
            let asked = Disk.data_at(path, identity, len);
            if asked.is_some() {
                self.looks.fetch_add(1, Ordering::Relaxed);
            }
            asked
        }
    }

    /// Groups of copies, each copy by name, with which stored copy of its
    /// bytes it is.
    type Copies = Vec<Vec<(String, Option<(u64, u64)>)>>;

    /// The files of one size at `paths` hashed in lockstep by readers, as a
    /// size group is, remembering what was learned in `file`: the copies
    /// found; and how many files were opened, and how many looked at.
    fn hash_group(paths: &[PathBuf], file: &Path) -> (Copies, u64, u64, u64) {
        let source = Arc::new(Counting::default());
        let reading = Reading {
            cache: Some(Arc::new(HashCache::at(file.to_owned()))),
            ..Reading::default()
        };
        let mut finder = Finder::start(Arc::clone(&source), 2, reading).expect("readers");
        finder.give(Job::Group(paths.iter().map(|p| seen(p)).collect()));
        let Some(Found::Group { result, .. }) = finder.wait_found() else {
            panic!("the size group hashed");
        };
        assert!(result.failed.is_empty(), "{:?}", result.failed);
        finder.save_cache().expect("saving").join().expect("saved");
        let mut groups: Copies = result
            .groups
            .into_iter()
            .map(|g| {
                let mut names: Vec<_> = g
                    .members
                    .into_iter()
                    .map(|c| (String::from_utf8_lossy(&c.name).into_owned(), c.data))
                    .collect();
                names.sort();
                names
            })
            .collect();
        groups.sort();
        let counted = |n: &AtomicU64| n.load(Ordering::Relaxed);
        (
            groups,
            counted(&source.opens),
            counted(&source.looks),
            counted(&source.read),
        )
    }

    /// The disk, a file named `slow` waiting to be read until let go.
    struct Slow {
        reading: Arc<std::sync::atomic::AtomicBool>,
        go: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Source for Slow {
        type File = (fs::File, bool);

        fn open(&self, path: &Path) -> io::Result<Opened<(fs::File, bool)>> {
            let slow = path.ends_with("slow");
            Disk.open(path).map(|o| Opened {
                file: (o.file, slow),
                identity: o.identity,
                len: o.len,
                stamp: o.stamp,
            })
        }

        fn read_at(&self, file: &mut (fs::File, bool), offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            if file.1 {
                self.reading.store(true, Ordering::Relaxed);
                while !self.go.load(Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            Disk.read_at(&mut file.0, offset, buf)
        }
    }

    #[test]
    fn a_search_stopped_while_a_file_is_still_being_read_saves_what_it_learned_once_not_twice() {
        // Arrange: one file hashed, another still being read, slowly. Saved
        // at once and again after, the second of two writes of 565 MB was
        // cut off by quitting (28 Dec), and what it left never removed.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let paths: Vec<PathBuf> = ["quick", "slow"].iter().map(|n| dir.path().join(n)).collect();
        for p in &paths {
            fs::write(p, vec![7u8; 9_000]).expect("a file");
        }
        let store = crate::HashStore::at(dir.path().join("hashes.bin"));
        let source = Slow {
            reading: Arc::default(),
            go: Arc::default(),
        };
        let (reading, go) = (Arc::clone(&source.reading), Arc::clone(&source.go));
        let how = Reading {
            cache: Some(store.hold()),
            ..Reading::default()
        };
        let mut finder = Finder::start(Arc::new(source), 1, how).expect("a reader");
        finder.give_whole(vec![seen(&paths[0])]);
        assert!(finder.wait_found().is_some(), "the quick one hashed");
        finder.give_whole(vec![seen(&paths[1])]);
        while !reading.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        // Act: the search is let go; then the file's read ends.
        drop(finder);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let early = dir.path().join("hashes.bin").exists();
        go.store(true, Ordering::Relaxed);
        store.settle(std::time::Duration::from_secs(10));

        // Assert: written once nobody could learn more, with what it knew.
        assert!(!early, "saved while a file was still being read");
        let (_, _, _, read) = hash_whole(&paths[..1], &dir.path().join("hashes.bin"));
        assert_eq!(read, 0, "the quick one's hash was not remembered");
    }

    #[test]
    fn saving_the_hashes_removes_what_a_write_cut_off_long_ago_left_beside_them_and_nothing_else() {
        // Arrange: beside the hashes, what a write cut off two hours ago
        // left, one another tss may still be writing, and a file of the
        // user's as old.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(7_200);
        for (name, old) in [(".tss-tmp-old", true), (".tss-tmp-new", false), ("mine.bin", true)] {
            let path = dir.path().join(name);
            fs::write(&path, b"part of it").expect("a file");
            if old {
                tss_os::fs::set_modified(&path, two_hours_ago).expect("its time");
            }
        }
        let quick = dir.path().join("quick");
        fs::write(&quick, vec![7u8; 9_000]).expect("a file");

        // Act
        hash_whole(&[quick], &dir.path().join("hashes.bin"));

        // Assert
        let there = |name: &str| dir.path().join(name).exists();
        assert_eq!(
            (there(".tss-tmp-old"), there(".tss-tmp-new"), there("mine.bin")),
            (false, true, true)
        );
        assert!(there("hashes.bin"));
    }

    #[test]
    fn a_size_groups_files_whose_hashes_are_remembered_are_looked_at_not_opened_and_clones_still_known() {
        // Arrange: four files of one size: an original, a copy, a clone of
        // it where the disk clones (APFS), else another copy, and one
        // differing from the first block, hashed once (the user's 10 Dec
        // run of `/`: opening files whose hashes were remembered took the
        // size groups' stage 13.7 s).
        let dir = tempfile::tempdir().expect("a temporary folder");
        let at = |name: &str| dir.path().join(name);
        fs::write(at("a.bin"), vec![7u8; 3 << 20]).expect("a file");
        fs::write(at("b.bin"), vec![7u8; 3 << 20]).expect("a copy");
        let cloned = cfg!(target_os = "macos")
            && std::process::Command::new("cp")
                .args(["-c"])
                .arg(at("a.bin"))
                .arg(at("c.bin"))
                .status()
                .is_ok_and(|s| s.success());
        if !cloned {
            fs::copy(at("a.bin"), at("c.bin")).expect("a copy");
        }
        fs::write(at("d.bin"), vec![8u8; 3 << 20]).expect("another file");
        let paths: Vec<PathBuf> = ["a.bin", "b.bin", "c.bin", "d.bin"].iter().map(|n| at(n)).collect();
        // Written out first: ext4 places a file's data only when it is
        // written out, and until then can't say where it lies, so the two
        // looks would see it differently.
        for path in &paths {
            fs::OpenOptions::new()
                .write(true)
                .open(path)
                .and_then(|f| f.sync_all())
                .expect("written out");
        }
        let file = dir.path().join("hashes.bin");
        let (first, first_opens, _, _) = hash_group(&paths, &file);

        // Act
        let (second, opens, looks, read) = hash_group(&paths, &file);

        // Assert: the same copies, each as the same stored copy of its
        // bytes; every file opened the first time, and the second, each
        // looked at instead, and nothing read. Where the source can't say
        // which stored copy a file is without opening it, only the copies are
        // opened, to ask; on Windows, which says nothing of a file without
        // opening it, each is.
        assert_eq!(second, first);
        let names: Vec<&str> = first[0].iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["a.bin", "b.bin", "c.bin"]);
        if cloned {
            let data = |i: usize| first[0][i].1;
            assert!(
                data(0).is_some() && data(0) == data(2) && data(0) != data(1),
                "{first:?}"
            );
        }
        assert_eq!(first_opens, 4);
        assert_eq!(read, 0);
        if cfg!(target_os = "macos") {
            assert_eq!((opens, looks), (0, 4 + 3));
        } else if cfg!(windows) {
            assert_eq!(opens, 4);
        } else {
            assert!(opens <= 3, "{opens} opened");
        }
    }

    /// The small files at `paths` hashed whole by readers, as a folder's are,
    /// remembering hashes in `file`: each one's hash, and how many files
    /// were opened and how many looked at.
    fn hash_whole(paths: &[PathBuf], file: &Path) -> (HashMap<PathBuf, blake3::Hash>, u64, u64, u64) {
        let source = Arc::new(Counting::default());
        let reading = Reading {
            cache: Some(Arc::new(HashCache::at(file.to_owned()))),
            ..Reading::default()
        };
        let mut finder = Finder::start(Arc::clone(&source), 4, reading).expect("readers");
        let jobs = finder.give_whole(paths.iter().map(|p| seen(p)).collect());
        let mut hashes = HashMap::new();
        for _ in 0..jobs {
            let Some(Found::Hashed { hashed, failed }) = finder.wait_found() else {
                panic!("small files hashed");
            };
            assert!(failed.is_empty(), "{failed:?}");
            hashes.extend(hashed.into_iter().map(|(c, h)| (c.path, h)));
        }
        finder.save_cache().expect("saving").join().expect("saved");
        let counted = |n: &AtomicU64| n.load(Ordering::Relaxed);
        (
            hashes,
            counted(&source.opens),
            counted(&source.looks),
            counted(&source.read),
        )
    }

    #[test]
    fn a_small_file_whose_hash_is_remembered_is_not_opened_again_unless_it_changed() {
        // Arrange: 300 small files, half of them pairs of copies, hashed
        // once; then one rewritten.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let paths: Vec<PathBuf> = (0..300).map(|i| dir.path().join(format!("f{i:03}.txt"))).collect();
        for (i, p) in paths.iter().enumerate() {
            let seed = if i < 150 { i / 2 } else { i };
            fs::write(p, format!("file {seed} ").repeat(100)).expect("a file");
        }
        let file = dir.path().join("hashes.bin");
        let (first, first_opens, _, _) = hash_whole(&paths, &file);
        // f007 held "file 3 " a hundred times: as long, other bytes.
        fs::write(&paths[7], "file 9 ".repeat(100)).expect("rewritten as long");

        // Act
        let (second, opens, looks, read) = hash_whole(&paths, &file);

        // Assert: every file read the first time; the second, each looked
        // at, and only the one rewritten opened and read, its hash a new
        // one. Windows says nothing of a file without opening it, so there
        // each is opened, and still only that one read.
        assert_eq!(first_opens, 300);
        if cfg!(windows) {
            assert_eq!(opens, 300);
        } else {
            assert_eq!((opens, looks), (1, 300));
        }
        assert_eq!(read, "file 9 ".len() as u64 * 100);
        let changed = &paths[7];
        assert_ne!(second[changed], first[changed]);
        for p in paths.iter().filter(|&p| p != changed) {
            assert_eq!(second[p], first[p], "{}", p.display());
        }
        assert_eq!(first[&paths[0]], first[&paths[1]], "a pair of copies");
    }

    /// A key for file number `i`, and its hash.
    fn remembered(i: u64) -> (crate::cache::Key, blake3::Hash) {
        let key = crate::cache::Key {
            identity: Identity {
                device: 1,
                inode: u128::from(i),
            },
            size: 100,
            stamp: crate::cache::Stamp {
                modified: i128::from(i),
                changed: i128::from(i),
            },
        };
        (key, blake3::hash(&i.to_le_bytes()))
    }

    #[test]
    fn the_stores_cache_is_shared_while_held_then_saved_and_let_go_and_read_again_after_its_save() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let file = dir.path().join("hashes.bin");
        let store = Arc::new(crate::HashStore::at(file.clone()));
        let (key, hash) = remembered(0);

        // Act: two searches hold it, one learns a hash, both let go.
        let (a, b) = (store.hold(), store.hold());
        let shared = Arc::ptr_eq(&a, &b);
        a.put(key, hash);
        drop(a);
        let held_by_one = store.held();
        drop(b);

        // Assert: one cache for both, kept while one held it; saved and let
        // go once neither did.
        assert!(shared && held_by_one);
        assert!(!store.held());
        assert_eq!(HashCache::at(file.clone()).get(&key), Some(hash));

        // Act: a search learns many hashes and lets go on a thread of its
        // own, the save taking a while; the next search starts meanwhile.
        let c = store.hold();
        for i in 1..=200_000 {
            let (k, h) = remembered(i);
            c.put(k, h);
        }
        let going = std::thread::spawn(move || drop(c));
        while store.held() {
            std::hint::spin_loop();
        }
        let next = store.hold();
        let (last, last_hash) = remembered(200_000);

        // Assert: it waited for the save, and read every hash learned.
        assert_eq!(next.get(&last), Some(last_hash));
        assert_eq!(next.in_memory().map(|(n, _)| n), Some(200_001));
        going.join().expect("let go");
        drop(next);
        store.settle(std::time::Duration::from_secs(10));
        assert!(!store.held());
    }

    /// What is learned of file number `i` of the round trip: most a whole
    /// hash, one in ten only prefixes, one in ten both and its last bytes,
    /// one in ten prefixes and its last bytes.
    fn learned_of(i: u64) -> crate::cache::Learned {
        let prefixes = |n: u64| {
            (0..n)
                .map(|b| crate::cache::prefix(&blake3::hash(&[i, b].map(u64::to_le_bytes).concat())))
                .collect()
        };
        let whole = Some(remembered(i).1);
        let end = Some(crate::cache::prefix(&blake3::hash(&i.to_be_bytes())));
        match i % 10 {
            0 => crate::cache::Learned {
                prefixes: prefixes(3),
                whole: None,
                end: None,
            },
            1 => crate::cache::Learned {
                prefixes: prefixes(2),
                whole,
                end,
            },
            2 => crate::cache::Learned {
                prefixes: prefixes(1),
                whole: None,
                end,
            },
            _ => crate::cache::Learned {
                prefixes: Vec::new(),
                whole,
                end: None,
            },
        }
    }

    #[test]
    fn a_cache_from_before_last_bytes_were_kept_reads_back_whole_knowing_none() {
        // Arrange: whole hashes and prefixes alone, saved, then labelled as
        // the version before, which wrote them so.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let file = dir.path().join("hashes.bin");
        let before = |i: u64| crate::cache::Learned {
            end: None,
            ..learned_of(i)
        };
        let first = HashCache::at(file.clone());
        for i in 0..1_000 {
            first.learn(remembered(i).0, before(i));
        }
        first.save().expect("saved");
        drop(first);
        let mut bytes = std::fs::read(&file).expect("saved");
        bytes[..8].copy_from_slice(b"tsshash3");
        std::fs::write(&file, bytes).expect("written");

        // Act
        let cache = HashCache::at(file);

        // Assert
        assert!((0..1_000).all(|i| cache.learned(&remembered(i).0) == Some(before(i))));
    }

    #[test]
    fn remembered_files_read_back_exactly_after_learning_more_and_take_far_less_room_than_a_table() {
        // Arrange: a cache of 300,000 files, saved.
        const FILES: u64 = 300_000;
        let dir = tempfile::tempdir().expect("a temporary folder");
        let file = dir.path().join("hashes.bin");
        let first = HashCache::at(file.clone());
        for i in 0..FILES {
            first.learn(remembered(i).0, learned_of(i));
        }
        first.save().expect("saved");
        drop(first);

        // Act: read back; more learned of a file in a thousand, and of a
        // thousand new ones; saved, and read back again.
        let cache = HashCache::at(file.clone());
        let read_back = (0..FILES).all(|i| cache.learned(&remembered(i).0) == Some(learned_of(i)));
        let (entries, bytes) = cache.in_memory().expect("read");
        let more = |i: u64| crate::cache::Learned {
            prefixes: learned_of(i ^ 1).prefixes,
            whole: Some(blake3::hash(&i.to_be_bytes())),
            end: None,
        };
        for i in (0..FILES).step_by(1_000).chain(FILES..FILES + 1_000) {
            cache.learn(remembered(i).0, more(i));
        }
        let learned_now = cache.learned(&remembered(2_000).0);
        cache.save().expect("saved");
        drop(cache);
        let again = HashCache::at(file);

        // Assert: exactly what went in, each time; under 120 bytes a file,
        // where a table of them took about 290.
        assert!(read_back);
        assert_eq!(
            learned_now.and_then(|l| l.whole),
            more(2_000).whole,
            "what was learned since, at once"
        );
        assert_eq!(entries, FILES as usize);
        assert!(bytes / entries < 120, "{} bytes a file", bytes / entries);
        for i in 0..FILES + 1_000 {
            let want = match (i % 1_000 == 0 || i >= FILES, i < FILES) {
                (true, true) => {
                    let mut l = learned_of(i);
                    let m = more(i);
                    if m.prefixes.len() > l.prefixes.len() {
                        l.prefixes = m.prefixes;
                    }
                    l.whole = m.whole;
                    l
                }
                (true, false) => more(i),
                (false, _) => learned_of(i),
            };
            assert_eq!(again.learned(&remembered(i).0), Some(want), "file {i}");
        }
        assert_eq!(
            again.get(&remembered(FILES + 5).0),
            Some(more(FILES + 5).whole.expect("whole"))
        );
    }

    /// File `i`'s key once changed `n` times since [`remembered`]: its
    /// change time later each time, as a write moves it.
    fn changed(i: u64, n: i128) -> crate::cache::Key {
        let mut key = remembered(i).0;
        key.stamp.changed += n * 1_000_000;
        key.stamp.modified += n * 1_000_000;
        key
    }

    #[test]
    fn a_file_changed_since_it_was_remembered_leaves_only_what_it_holds_now_once_saved() {
        // Arrange: files 0 to 9 remembered and saved.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let file = dir.path().join("hashes.bin");
        let first = HashCache::at(file.clone());
        for i in 0..10 {
            first.learn(remembered(i).0, learned_of(i));
        }
        first.save().expect("saved");
        drop(first);

        // Act: 0 to 4 changed and read again, 0 twice over; 5 gone, its
        // inode another file's now; 6 to 9 as they were. Saved, read back.
        let cache = HashCache::at(file.clone());
        for i in 0..5 {
            cache.learn(changed(i, 1), learned_of(i + 100));
        }
        cache.learn(changed(0, 2), learned_of(200));
        cache.learn(changed(5, 1), learned_of(300));
        cache.save().expect("saved");
        drop(cache);
        let again = HashCache::at(file);

        // Assert: what each file holds now, and nothing of what it held.
        for i in 0..6 {
            assert_eq!(again.learned(&remembered(i).0), None, "file {i} as it was");
        }
        assert_eq!(again.learned(&changed(0, 1)), None, "file 0 as it was between");
        assert_eq!(again.learned(&changed(0, 2)), Some(learned_of(200)));
        for i in 1..5 {
            assert_eq!(again.learned(&changed(i, 1)), Some(learned_of(i + 100)), "file {i}");
        }
        assert_eq!(again.learned(&changed(5, 1)), Some(learned_of(300)));
        for i in 6..10 {
            assert_eq!(again.learned(&remembered(i).0), Some(learned_of(i)), "file {i}");
        }
        assert_eq!(again.in_memory().map(|(entries, _)| entries), Some(10));
    }

    #[test]
    fn a_cache_file_tss_did_not_write_is_set_aside_not_trusted() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let paths: Vec<PathBuf> = ["a.bin", "b.bin"].iter().map(|n| dir.path().join(n)).collect();
        for p in &paths {
            fs::write(p, vec![1u8; 1 << 20]).expect("a file");
        }
        let file = dir.path().join("hashes.bin");
        fs::write(&file, b"not a cache at all, just some bytes".repeat(10)).expect("junk");

        // Act
        let found = look(&paths, &file);

        // Assert: read as if new, and the file now one tss reads.
        assert_eq!(
            found,
            (
                vec![vec!["a.bin".to_owned(), "b.bin".to_owned()]],
                2 * ((1 << 20) + END as u64)
            )
        );
        assert_eq!(look(&paths, &file).1, 0);
    }
}

/// Copies made as clones before tss looked count once (plan, section 9.5):
/// APFS says which files are pure clones of each other.
#[cfg(target_os = "macos")]
#[test]
fn clones_made_before_are_counted_once_and_a_group_of_only_clones_frees_nothing() {
    // Arrange: a.bin, b.bin cloned from it, and c.bin copied byte by byte.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let at = |name: &str| dir.path().join(name);
    std::fs::write(at("a.bin"), vec![3u8; 2 << 20]).expect("a file");
    for (flag, name) in [("-c", "b.bin"), ("-X", "c.bin")] {
        let ok = std::process::Command::new("cp")
            .args([
                flag,
                at("a.bin").to_str().expect("UTF-8"),
                at(name).to_str().expect("UTF-8"),
            ])
            .status()
            .expect("cp runs")
            .success();
        assert!(ok);
    }
    let candidate = |name: &str| {
        let meta = std::fs::metadata(at(name)).expect("a file");
        Candidate {
            path: at(name),
            size: meta.len(),
            allocated: std::os::unix::fs::MetadataExt::blocks(&meta) * 512,
            ..candidate(name, 0)
        }
    };
    let find = |names: &[&str]| {
        let l = lockstep(
            &Disk,
            names.iter().map(|n| candidate(n)).collect(),
            &mut Vec::new(),
            &AtomicU64::new(0),
            &|| true,
            None,
            Compare::default(),
        );
        assert_eq!(l.groups.len(), 1, "{names:?}");
        l.groups.into_iter().next().expect("a group")
    };

    // Act
    let all = find(&["a.bin", "b.bin", "c.bin"]);
    let clones = find(&["a.bin", "b.bin"]);

    // Assert: a.bin and b.bin are stored once, so only c.bin is waste.
    let size = all.members[0].allocated;
    assert_eq!((all.waste(), all.clones()), (size, false));
    assert_eq!((clones.waste(), clones.clones()), (0, true));
}

/// Clones on file systems that have them, in the Linux container (`just
/// test-linux` runs privileged, so it can mount images).
#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::process::Command;

    use tss_delete::{Journal, Protect};

    use super::*;
    use crate::replace::{How, Refused, Replacer};

    /// A file system of `kind` in an image file, mounted at `at`, and
    /// unmounted with it.
    struct Mounted(PathBuf);

    impl Mounted {
        /// `None`, saying so, where the tools or mounting aren't there.
        fn new(kind: &str, image: &Path, at: &Path) -> Option<Mounted> {
            // Sparse: it takes the disk space only of what is written.
            fs::File::create(image)
                .and_then(|f| f.set_len(512 << 20))
                .expect("an image");
            fs::create_dir_all(at).expect("a mount point");
            let made = match kind {
                "xfs" => Command::new("mkfs.xfs")
                    .args(["-q", "-m", "reflink=1"])
                    .arg(image)
                    .status(),
                _ => Command::new("mkfs.btrfs").arg("-q").arg(image).status(),
            };
            let mounted = made.is_ok_and(|s| s.success())
                && Command::new("mount")
                    .args(["-o", "loop"])
                    .arg(image)
                    .arg(at)
                    .status()
                    .is_ok_and(|s| s.success());
            if !mounted {
                eprintln!("skipped: can't make and mount a {kind} image here; `just test-linux` can");
            }
            mounted.then(|| Mounted(at.to_owned()))
        }
    }

    impl Drop for Mounted {
        fn drop(&mut self) {
            let _ = Command::new("umount").arg(&self.0).status();
        }
    }

    fn seen(path: &Path) -> Candidate {
        let meta = fs::metadata(path).expect("a file");
        Candidate {
            path: path.to_owned(),
            size: meta.len(),
            allocated: meta.blocks() * 512,
            mtime: meta.mtime(),
            ..candidate("x", 0)
        }
    }

    /// What `path`'s data is, as the finder sees it.
    fn data(path: &Path) -> Option<(u64, u64)> {
        let opened = Disk.open(path).expect("opened");
        Disk.data(&opened.file, opened.identity)
    }

    #[test]
    fn on_btrfs_and_xfs_clones_are_known_by_where_their_data_lies_and_c_shares_a_copys_data_in_place() {
        for kind in ["xfs", "btrfs"] {
            // Arrange: a.bin; b.bin written the same; c.bin a reflink of
            // a.bin; d.bin as long, one byte different. All synced, so
            // their data has its place on disk.
            let dir = tempfile::tempdir().expect("a temporary folder");
            let root = dir.path().join("mnt");
            let Some(_mounted) = Mounted::new(kind, &dir.path().join("image"), &root) else {
                continue;
            };
            let bytes: Vec<u8> = (0..(8u32 << 20)).map(|i| (i % 241) as u8).collect();
            let at = |n: &str| root.join(n);
            for n in ["a.bin", "b.bin"] {
                fs::write(at(n), &bytes).expect("a file");
            }
            let mut other = bytes.clone();
            other[5 << 20] ^= 1;
            fs::write(at("d.bin"), &other).expect("a file");
            let ok = Command::new("cp")
                .args(["--reflink=always"])
                .args([at("a.bin"), at("c.bin")])
                .status()
                .expect("cp runs")
                .success();
            assert!(ok, "{kind}: a reflink");
            Command::new("sync").status().expect("sync runs");
            let b_before = fs::metadata(at("b.bin")).expect("b.bin");
            let free = || {
                Command::new("sync").status().expect("sync runs");
                let v = rustix::fs::statvfs(&root).expect("the file system's sizes");
                v.f_bavail * v.f_frsize
            };
            let free_before = free();
            let replacer = Replacer::new(Protect::new(None, &root, &[]), Journal::at(dir.path().join("journal")));

            // Act
            let group = lockstep(
                &Disk,
                ["a.bin", "b.bin", "c.bin"].iter().map(|n| seen(&at(n))).collect(),
                &mut Vec::new(),
                &AtomicU64::new(0),
                &|| true,
                None,
                Compare::default(),
            );
            let only_clones = lockstep(
                &Disk,
                ["a.bin", "c.bin"].iter().map(|n| seen(&at(n))).collect(),
                &mut Vec::new(),
                &AtomicU64::new(0),
                &|| true,
                None,
                Compare::default(),
            );
            let shared = replacer.replace(&seen(&at("b.bin")), &seen(&at("a.bin")), How::Clone);
            let freed = free().saturating_sub(free_before);
            let differs = replacer.replace(&seen(&at("d.bin")), &seen(&at("a.bin")), How::Clone);

            // Assert: a.bin and c.bin stored once; b.bin made to share in
            // place, keeping its inode and time; d.bin refused, unchanged.
            assert_eq!(group.groups.len(), 1, "{kind}");
            let g = &group.groups[0];
            let size = g.members[0].allocated;
            assert_eq!((g.waste(), g.clones()), (size, false), "{kind}: {:?}", g.members);
            let oc = &only_clones.groups[0];
            assert_eq!(
                (oc.waste(), oc.clones()),
                (0, true),
                "{kind}: a.bin and its reflink free nothing"
            );
            shared.unwrap_or_else(|e| panic!("{kind}: {e}"));
            // Most of b.bin's 8 MiB comes back; file systems keep a little
            // in their own books.
            assert!(freed >= 6 << 20, "{kind}: freed {freed} bytes");
            let b_after = fs::metadata(at("b.bin")).expect("b.bin");
            assert_eq!(b_after.ino(), b_before.ino(), "{kind}");
            assert_eq!(b_after.modified().ok(), b_before.modified().ok(), "{kind}");
            Command::new("sync").status().expect("sync runs");
            assert_eq!(
                data(&at("b.bin")),
                data(&at("a.bin")),
                "{kind}: b.bin shares a.bin's data"
            );
            assert!(data(&at("a.bin")).is_some(), "{kind}");
            assert!(matches!(differs, Err(Refused::Changed(_))), "{kind}: {differs:?}");
            assert_eq!(fs::read(at("d.bin")).expect("d.bin"), other, "{kind}");
            assert_eq!(fs::read(at("b.bin")).expect("b.bin"), bytes, "{kind}");
        }
    }

    #[test]
    fn copies_made_to_share_in_place_are_each_waited_before_and_none_is_begun_once_told_to_stop() {
        // Arrange: three copies of a file, on a disk that shares data in
        // place, and whoever waits saying stop before the third.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("mnt");
        let Some(_mounted) = Mounted::new("xfs", &dir.path().join("image"), &root) else {
            return;
        };
        let bytes: Vec<u8> = (0..(2u32 << 20)).map(|i| (i % 241) as u8).collect();
        let at = |n: &str| root.join(n);
        let copies = ["b.bin", "c.bin", "d.bin"];
        for n in ["a.bin"].iter().chain(&copies) {
            fs::write(at(n), &bytes).expect("a file");
        }
        Command::new("sync").status().expect("sync runs");
        let pairs = copies.map(|n| (seen(&at(n)), seen(&at("a.bin"))));
        let replacer = Replacer::new(Protect::new(None, &root, &[]), Journal::at(dir.path().join("journal")));
        let (told, waits) = (std::cell::RefCell::default(), std::cell::RefCell::default());
        let stop = std::sync::atomic::AtomicBool::new(false);
        let mut wait = || {
            let mut waits: std::cell::RefMut<'_, Vec<usize>> = waits.borrow_mut();
            let told: std::cell::Ref<'_, Vec<(usize, bool)>> = told.borrow();
            waits.push(told.len());
            stop.store(waits.len() == 3, std::sync::atomic::Ordering::Relaxed);
        };

        // Act
        replacer.replace_all(&pairs, How::Clone, &stop, Some(&mut wait), |i, result| {
            told.borrow_mut().push((i, result.is_ok()));
        });

        // Assert: before each, what came of those before was told already.
        assert_eq!(*waits.borrow(), [0, 1, 2]);
        assert_eq!(*told.borrow(), [(0, true), (1, true)]);
        Command::new("sync").status().expect("sync runs");
        let shares = copies.map(|n| data(&at(n)) == data(&at("a.bin")));
        assert_eq!(shares, [true, true, false]);
    }

    #[test]
    fn on_btrfs_and_xfs_a_clone_written_to_and_not_yet_written_out_is_never_taken_for_its_original() {
        use std::os::unix::fs::FileExt;

        for kind in ["xfs", "btrfs"] {
            // Arrange: c.bin a reflink of a.bin, both on disk; then one byte
            // of c.bin changed in place, the change still only in memory.
            let dir = tempfile::tempdir().expect("a temporary folder");
            let root = dir.path().join("mnt");
            let Some(_mounted) = Mounted::new(kind, &dir.path().join("image"), &root) else {
                continue;
            };
            let bytes: Vec<u8> = (0..(8u32 << 20)).map(|i| (i % 241) as u8).collect();
            let at = |n: &str| root.join(n);
            fs::write(at("a.bin"), &bytes).expect("a file");
            let ok = Command::new("cp")
                .args(["--reflink=always"])
                .args([at("a.bin"), at("c.bin")])
                .status()
                .expect("cp runs")
                .success();
            assert!(ok, "{kind}: a reflink");
            Command::new("sync").status().expect("sync runs");
            fs::OpenOptions::new()
                .write(true)
                .open(at("c.bin"))
                .and_then(|f| f.write_all_at(&[bytes[5 << 20] ^ 1], 5 << 20))
                .expect("c.bin changed");

            // Act
            let found = lockstep(
                &Disk,
                ["a.bin", "c.bin"].iter().map(|n| seen(&at(n))).collect(),
                &mut Vec::new(),
                &AtomicU64::new(0),
                &|| true,
                None,
                Compare::default(),
            );

            // Assert
            assert!(found.groups.is_empty(), "{kind}: {:?}", found.groups);
        }
    }

    #[test]
    fn reading_for_duplicates_leaves_nothing_of_the_file_in_the_page_cache() {
        // Arrange: on an XFS image, whose pages are cached as on any disk
        // (the container's own overlay hides them from fincore), a file
        // written, synced, and read once, so its pages are cached and clean.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("mnt");
        let Some(_mounted) = Mounted::new("xfs", &dir.path().join("image"), &root) else {
            return;
        };
        let path = root.join("big.bin");
        let f = fs::File::create(&path).expect("a file");
        std::io::Write::write_all(&mut &f, &vec![9u8; 16 << 20]).expect("written");
        f.sync_all().expect("synced");
        fs::read(&path).expect("read once");
        let resident = || -> Option<u64> {
            let out = Command::new("fincore")
                .args(["--bytes", "--noheadings", "--output", "RES"])
                .arg(&path)
                .output()
                .ok()?;
            String::from_utf8(out.stdout).ok()?.trim().parse().ok()
        };
        let Some(before) = resident() else {
            eprintln!("skipped: no fincore here");
            return;
        };

        // Act: read it whole, as the finder does.
        whole(&Disk, &seen(&path), &mut Vec::new(), &AtomicU64::new(0), None).expect("read");

        // Assert
        let after = resident().expect("fincore");
        assert!(before > 0, "the written file was cached to begin with");
        assert_eq!(after, 0, "{before} bytes were cached before reading");
    }

    #[test]
    fn non_root_user_can_share_a_copys_data_via_fideduperange() {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::process::CommandExt;

        // Re-entry path when spawned as uid 65534 (nobody) below.
        if let Ok(root_str) = std::env::var("TSS_NON_ROOT_DEDUPE_DIR") {
            let root = PathBuf::from(root_str);
            let replacer = Replacer::new(Protect::new(None, &root, &[]), Journal::at(root.join("journal.jsonl")));
            replacer
                .replace(&seen(&root.join("b.bin")), &seen(&root.join("a.bin")), How::Clone)
                .expect("non-root FIDEDUPERANGE must succeed");
            return;
        }

        // Arrange: mount XFS and chown to nobody (65534:65534), then invoke this
        // test binary as uid 65534 to exercise non-root FMODE_WRITE check.
        let dir = tempfile::tempdir().expect("tempdir");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).expect("chmod dir");
        let root = dir.path().join("mnt");
        let Some(_mounted) = Mounted::new("xfs", &dir.path().join("image"), &root) else {
            return;
        };
        let bytes: Vec<u8> = (0..(2u32 << 20)).map(|i| (i % 239) as u8).collect();
        fs::write(root.join("a.bin"), &bytes).expect("a");
        fs::write(root.join("b.bin"), &bytes).expect("b");
        for p in [&root, &root.join("a.bin"), &root.join("b.bin")] {
            let _ = std::os::unix::fs::chown(p, Some(65534), Some(65534));
        }

        // Act
        let status = Command::new(std::env::current_exe().expect("test exe"))
            .args([
                "--exact",
                "tests::linux::non_root_user_can_share_a_copys_data_via_fideduperange",
                "--nocapture",
            ])
            .env("TSS_NON_ROOT_DEDUPE_DIR", &root)
            .uid(65534)
            .gid(65534)
            .status()
            .expect("spawn non-root helper");

        // Assert
        assert!(status.success(), "non-root FIDEDUPERANGE failed with {status}");
        Command::new("sync").status().expect("sync");
        assert_eq!(data(&root.join("a.bin")), data(&root.join("b.bin")));
    }
}

#[test]
fn with_the_same_layout_asked_for_folders_match_only_with_the_same_names_and_a_matching_inner_pair_still_shows() {
    // Arrange: x/ and y/ alike; z/ the same contents, a file renamed. p/
    // and q/ differ only in a top file's name; their inner/ folders alike.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    let big: Vec<u8> = (0..(2u32 << 20)).map(|i| (i % 251) as u8).collect();
    let inner: Vec<u8> = (0..(3u32 << 20)).map(|i| (i % 239) as u8).collect();
    // Big enough to be looked at: a folder under the least size isn't.
    let sub: Vec<u8> = (0..(3u32 << 19)).map(|i| (i % 233) as u8).collect();
    for (d, name) in [("x", "a.dat"), ("y", "a.dat"), ("z", "renamed.dat")] {
        std::fs::create_dir_all(root.join(d).join("sub")).expect("a folder");
        std::fs::write(root.join(d).join(name), &big).expect("a file");
        std::fs::write(root.join(d).join("sub/b.txt"), &sub).expect("a file");
    }
    for (d, name) in [("p", "one.txt"), ("q", "two.txt")] {
        std::fs::create_dir_all(root.join(d).join("inner")).expect("a folder");
        std::fs::write(root.join(d).join(name), b"the same small file").expect("a file");
        std::fs::write(root.join(d).join("inner/c.dat"), &inner).expect("a file");
    }
    let scan = Scan::new(native(), root.clone(), ScanOptions::default());
    let mut engine = Engine::new(&names::to_bytes(root.as_os_str()), Keep::Tree);
    tss_fakefs::run_scan(&scan, 1, 1, |m| engine.apply(m));
    engine.wait_sorted();
    let tree = engine.tree().expect("a tree");
    let (groups, _, _, hashes) = find_hashed(tree, &Disk, MIN_SIZE);
    let running = folders::running(tree, tss_tree::DirId::ROOT, &groups, MIN_SIZE);
    let paths = |found: Vec<FolderGroup>| -> Vec<Vec<String>> {
        let mut out: Vec<Vec<String>> = found
            .iter()
            .map(|g| {
                let mut dirs: Vec<String> = g
                    .dirs
                    .iter()
                    .map(|&d| {
                        let p = PathBuf::from(names::to_os(&tree.path(d)));
                        slashed(p.strip_prefix(&root).expect("below"))
                    })
                    .collect();
                dirs.sort();
                dirs
            })
            .collect();
        out.sort();
        out
    };

    // Act
    let any = paths(folder_groups(
        tree,
        &running.folders,
        &hashes,
        false,
        &StoredAs::default(),
    ));
    let same = paths(folder_groups(
        tree,
        &running.folders,
        &hashes,
        true,
        &StoredAs::default(),
    ));

    // Assert
    let strings =
        |v: &[&[&str]]| -> Vec<Vec<String>> { v.iter().map(|g| g.iter().map(|s| s.to_string()).collect()).collect() };
    assert_eq!(any, strings(&[&["p", "q"], &["x", "y", "z"]]));
    // z/sub is a copy of x/sub that removing y doesn't free.
    assert_eq!(
        same,
        strings(&[&["p/inner", "q/inner"], &["x", "y"], &["x/sub", "y/sub", "z/sub"]])
    );
}

/// On Linux, whose disks leave a hole where a file is made longer; a Mac's
/// writes the zeros out.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_group_is_as_big_as_the_biggest_of_its_folders_whichever_of_them_leaves_holes_in_its_file() {
    use std::os::unix::fs::{FileExt, MetadataExt};
    for holed in ["x", "y"] {
        // Arrange: two copies of a folder, the zeros its file ends in kept
        // as a hole in one of them, which so takes less.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        let mut whole: Vec<u8> = (0..(2u32 << 20)).map(|i| (i % 251) as u8).collect();
        let written = whole.clone();
        whole.resize(8 << 20, 0);
        for d in ["x", "y"] {
            std::fs::create_dir_all(root.join(d)).expect("a folder");
            let file = std::fs::File::create(root.join(d).join("a.dat")).expect("a file");
            let bytes = if d == holed { &written } else { &whole };
            file.write_all_at(bytes, 0).expect("written");
            file.set_len(whole.len() as u64).expect("its length");
            file.sync_all().expect("on the disk");
        }
        let on_disk = |d: &str| std::fs::metadata(root.join(d).join("a.dat")).expect("there").blocks() * 512;
        let (x, y) = (on_disk("x"), on_disk("y"));
        assert!(x.abs_diff(y) > 1 << 20, "no holes here: {x} and {y}");
        let scan = Scan::new(native(), root.clone(), ScanOptions::default());
        let mut engine = Engine::new(&names::to_bytes(root.as_os_str()), Keep::Tree);
        tss_fakefs::run_scan(&scan, 1, 1, |m| engine.apply(m));
        engine.wait_sorted();

        // Act
        let (_, folders, _) = find(engine.tree().expect("a tree"), &Disk, MIN_SIZE);

        // Assert
        let sizes: Vec<u64> = folders.iter().map(|g| g.allocated).collect();
        assert_eq!(sizes.len(), 1, "{folders:?}");
        assert!(sizes[0] >= x.max(y), "{holed} holed: {sizes:?}, files of {x} and {y}");
    }
}

/// Files of zeros, as many and as long as asked, reading none of it from
/// anywhere, and noting the longest read.
struct Zeros {
    longest: std::sync::atomic::AtomicUsize,
}

impl Source for Zeros {
    type File = ();

    fn open(&self, path: &Path) -> io::Result<Opened<()>> {
        let inode = path.to_str().and_then(|p| p.parse().ok()).unwrap_or(0);
        Ok(Opened {
            file: (),
            identity: Identity { device: 1, inode },
            len: None,
            stamp: None,
        })
    }

    fn read_at(&self, _: &mut (), _: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.longest.fetch_max(buf.len(), std::sync::atomic::Ordering::Relaxed);
        buf.fill(0);
        Ok(buf.len())
    }
}

#[test]
fn comparing_bytes_too_keeps_a_wide_groups_blocks_small_enough_to_cap_memory() {
    // Arrange: 200 files of 2 MiB, all the same.
    let files = || (0..200).map(|i| candidate(&i.to_string(), 2 << 20)).collect::<Vec<_>>();
    let run = |paranoid: bool| {
        let source = Zeros {
            longest: std::sync::atomic::AtomicUsize::new(0),
        };
        let l = lockstep(
            &source,
            files(),
            &mut Vec::new(),
            &AtomicU64::new(0),
            &|| true,
            None,
            Compare {
                paranoid,
                ..Compare::default()
            },
        );
        (
            l.groups.len(),
            l.groups.first().map_or(0, |g| g.members.len()),
            source.longest.into_inner(),
        )
    };

    // Act
    let (hashed, compared) = (run(false), run(true));

    // Assert: the same one group of 200 either way; comparing, no block
    // longer than the cap shared among them.
    assert_eq!((hashed.0, hashed.1), (1, 200));
    assert_eq!((compared.0, compared.1), (1, 200));
    assert_eq!(hashed.2, 1 << 20, "blocks double to 1 MiB");
    assert!(compared.2 <= PARANOID_MEMORY / 200, "{} bytes a block", compared.2);
}

#[test]
fn a_copy_inside_a_copied_folder_counts_once_with_its_folder_and_a_group_held_by_one_folder_group_is_not_listed() {
    // Arrange: x/ and y/ alike, each holding big.dat; z.bin a third copy
    // of big.dat outside them; x/inner and y/inner alike, inside them.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    let big: Vec<u8> = (0..(2u32 << 20)).map(|i| (i % 233) as u8).collect();
    let inner: Vec<u8> = (0..(3u32 << 20)).map(|i| (i % 227) as u8).collect();
    for d in ["x", "y"] {
        std::fs::create_dir_all(root.join(d).join("inner")).expect("a folder");
        std::fs::write(root.join(d).join("big.dat"), &big).expect("a file");
        std::fs::write(root.join(d).join("inner/c.dat"), &inner).expect("a file");
    }
    std::fs::write(root.join("z.bin"), &big).expect("a file");
    let scan = Scan::new(native(), root.clone(), ScanOptions::default());
    let mut engine = Engine::new(&names::to_bytes(root.as_os_str()), Keep::Tree);
    tss_fakefs::run_scan(&scan, 1, 1, |m| engine.apply(m));
    engine.wait_sorted();
    let tree = engine.tree().expect("a tree");
    let mut finder = Finder::start(Arc::new(Disk), 2, Reading::default()).expect("readers");

    // Act
    let report = crate::find(tree, tss_tree::DirId::ROOT, MIN_SIZE, false, &mut finder);

    // Assert: one folder group, x and y; big.dat's group listed, freeing
    // one copy, not two, as y's goes with y; inner's group not listed.
    let held = Held::new(tree, &report.folders);
    assert_eq!(report.folders.len(), 1);
    assert_eq!(report.folders[0].dirs.len(), 2);
    assert_eq!(report.files.len(), 1, "{:?}", report.files);
    let g = &report.files[0];
    assert_eq!(g.members.len(), 3);
    let one = g.members.iter().map(|m| m.allocated).max().expect("a copy");
    assert_eq!(held.files(&g.members), one);
    assert_eq!(g.waste(), 2 * one, "on its own, it would free two");
}

#[cfg(unix)]
#[test]
fn a_disk_spins_as_sysfs_says_a_partition_as_its_disk_does_and_a_virtual_or_unknown_one_doesnt() {
    // Arrange: sysfs as Linux lays it out. 8:0 a spinning disk, sda, and
    // 8:1 its partition; 259:0 an SSD; 254:1 a partition of a virtio disk
    // that says it spins, as Docker's VM's does; 0:42 described by nothing.
    let sys = tempfile::tempdir().expect("a temporary folder");
    let at = |p: &str| sys.path().join(p);
    for (disk, rotational) in [("sda", "1\n"), ("nvme0n1", "0\n"), ("vda", "1\n")] {
        std::fs::create_dir_all(at(&format!("devices/pci/{disk}/queue"))).expect("a folder");
        std::fs::write(at(&format!("devices/pci/{disk}/queue/rotational")), rotational).expect("a file");
    }
    std::fs::create_dir_all(at("devices/pci/sda/sda1")).expect("a folder");
    std::fs::create_dir_all(at("devices/pci/vda/vda1")).expect("a folder");
    std::fs::create_dir_all(at("dev/block")).expect("a folder");
    for (link, to) in [
        ("8:0", "sda"),
        ("8:1", "sda/sda1"),
        ("259:0", "nvme0n1"),
        ("254:1", "vda/vda1"),
    ] {
        std::os::unix::fs::symlink(format!("../../devices/pci/{to}"), at(&format!("dev/block/{link}")))
            .expect("a link");
    }

    // Act
    let said = [(8, 0), (8, 1), (259, 0), (254, 1), (0, 42)]
        .map(|(major, minor)| order::spinning_in(sys.path(), major, minor));

    // Assert
    assert_eq!(said, [Some(true), Some(true), Some(false), Some(false), None]);
}

#[test]
fn a_folded_folders_files_are_left_out_and_counted_as_left_out() {
    // Arrange: a tree with candidates, and a folder holding some folded, as
    // the memory limit folds one.
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(2, 4_000)));
    let tss_ingest::Kept::Tree(mut tree) = scanned(&sim).finish().expect("finished").kept else {
        unreachable!("kept the tree")
    };
    let before = size_groups(&tree, tss_tree::DirId::ROOT, 1);
    let holding = |tree: &Tree, top: tss_tree::DirId| {
        before
            .groups
            .iter()
            .flatten()
            .filter(|c| tree.is_within(c.dir, top))
            .count()
    };
    let folder = tree
        .children(tss_tree::DirId::ROOT)
        .max_by_key(|&d| holding(&tree, d))
        .expect("a folder at the top");
    let inside = holding(&tree, folder);
    assert!(inside > 0, "the folder holds candidates");
    assert!(tree.fold(folder));

    // Act
    let after = size_groups(&tree, tss_tree::DirId::ROOT, 1);

    // Assert
    assert_eq!(before.folded, 0);
    assert_eq!(after.folded, 1);
    assert!(after.groups.iter().flatten().all(|c| c.dir != folder));
    assert!(
        after.candidates <= before.candidates - inside,
        "{} of {}",
        after.candidates,
        before.candidates
    );
}

#[test]
fn layout_independent_folders_match_despite_different_subdir_count() {
    // Arrange: dir_a/file.bin (0 subdirs) vs dir_b/sub/file.bin (1 subdir whose
    // own directory metadata adds bytes to tree.totals(dir_b).apparent).
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("home");
    let big: Vec<u8> = (0..(2u32 << 20)).map(|i| (i % 247) as u8).collect();
    std::fs::create_dir_all(root.join("dir_a")).expect("dir_a");
    std::fs::create_dir_all(root.join("dir_b/sub/deep")).expect("dir_b/sub/deep");
    std::fs::write(root.join("dir_a/file.bin"), &big).expect("a file");
    std::fs::write(root.join("dir_b/sub/deep/file.bin"), &big).expect("b file");
    let scan = Scan::new(native(), root.clone(), ScanOptions::default());
    let mut engine = Engine::new(&names::to_bytes(root.as_os_str()), Keep::Tree);
    tss_fakefs::run_scan(&scan, 1, 1, |m| engine.apply(m));
    engine.wait_sorted();
    let tree = engine.tree().expect("a tree");

    // Act
    let (_, found, _, _) = find_hashed(tree, &Disk, MIN_SIZE);

    // Assert
    assert_eq!(
        found.len(),
        1,
        "layout-independent duplicate folders with different subdir counts must match: {found:?}"
    );
    assert_eq!(found[0].dirs.len(), 2);
}

#[test]
fn folders_running_excludes_excluded_other_fs_firmlink_folded_and_dataless() {
    use tss_scan::{DirStatus, EntryBatch, EntryFlags, EntryKind, RawEntry};
    use tss_tree::DirId;

    let make_file = |_name: &[u8], flags: EntryFlags| -> RawEntry {
        RawEntry {
            kind: EntryKind::File,
            flags: EntryFlags::STATTED | flags,
            error: 0,
            links: 1,
            mtime: 100,
            allocated: 2 << 20,
            apparent: 2 << 20,
            inode: 10,
            device: 1,
        }
    };

    let dir_raw = |inode: u64| RawEntry {
        kind: EntryKind::Dir,
        flags: EntryFlags::STATTED,
        error: 0,
        links: 2,
        mtime: 100,
        allocated: 0,
        apparent: 0,
        inode,
        device: 1,
    };

    // Arrange: folder `clean` has a 2 MiB file; `with_excluded` has the same file plus an
    // EXCLUDED child folder; `with_dataless` has the same file plus a DATALESS small file.
    let mut tree = Tree::new(b"root", &dir_raw(1));
    let (clean, with_excluded, with_dataless, ex) = (DirId(1), DirId(2), DirId(3), DirId(4));
    let mut root_batch = EntryBatch::default();
    root_batch.push(b"clean", dir_raw(2));
    root_batch.push(b"with_excluded", dir_raw(3));
    root_batch.push(b"with_dataless", dir_raw(4));
    tree.apply_chunk(DirId::ROOT, &root_batch, &[clean, with_excluded, with_dataless]);

    let mut b_clean = EntryBatch::default();
    b_clean.push(b"f.bin", make_file(b"f.bin", EntryFlags::default()));
    tree.apply_chunk(clean, &b_clean, &[]);
    tree.close_dir(clean, DirStatus::Listed);

    let mut b_ex = EntryBatch::default();
    b_ex.push(b"f.bin", make_file(b"f.bin", EntryFlags::default()));
    b_ex.push(b"ignored", dir_raw(5));
    tree.apply_chunk(with_excluded, &b_ex, &[ex]);
    tree.close_dir(ex, DirStatus::Excluded);
    tree.close_dir(with_excluded, DirStatus::Listed);

    let mut b_dl = EntryBatch::default();
    b_dl.push(b"f.bin", make_file(b"f.bin", EntryFlags::default()));
    b_dl.push(
        b"cloud.txt",
        RawEntry {
            kind: EntryKind::File,
            flags: EntryFlags::STATTED | EntryFlags::DATALESS,
            error: 0,
            links: 1,
            mtime: 100,
            allocated: 0,
            apparent: 100,
            inode: 11,
            device: 1,
        },
    );
    tree.apply_chunk(with_dataless, &b_dl, &[]);
    tree.close_dir(with_dataless, DirStatus::Listed);
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    tree.finish();

    let groups = vec![Group {
        size: 2 << 20,
        hash: blake3::hash(b"same"),
        members: [clean, with_excluded, with_dataless]
            .into_iter()
            .map(|d| Candidate {
                dir: d,
                name: b"f.bin".to_vec(),
                path: PathBuf::from("f.bin"),
                size: 2 << 20,
                allocated: 2 << 20,
                mtime: 100,
                data: None,
                other_names: false,
            })
            .collect(),
    }];

    // Act
    let running = folders::running(&tree, DirId::ROOT, &groups, MIN_SIZE);

    // Assert: neither `with_excluded` nor `with_dataless` may be considered a duplicate folder.
    assert!(
        !running.folders.contains(&with_excluded),
        "folder with EXCLUDED child must not be in running"
    );
    assert!(
        !running.folders.contains(&with_dataless),
        "folder with DATALESS file must not be in running"
    );
    assert_eq!(running.small, 0, "DATALESS small file must not be queued for hashing");
}

#[test]
fn grown_file_after_scan_is_rejected_and_does_not_match_or_poison_cache() {
    // Arrange: two 2 MiB files scanned at 2 MiB, then b.bin grows by 5 bytes.
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = vec![7u8; 2 << 20];
    let a_path = dir.path().join("a.bin");
    let b_path = dir.path().join("b.bin");
    std::fs::write(&a_path, &bytes).expect("a");
    std::fs::write(&b_path, &bytes).expect("b");
    let make_cand = |p: &Path| Candidate {
        path: p.to_owned(),
        name: p.file_name().expect("name").as_encoded_bytes().to_vec(),
        size: bytes.len() as u64,
        allocated: bytes.len() as u64,
        ..candidate("x", 0)
    };
    let cands = vec![make_cand(&a_path), make_cand(&b_path)];
    // Grow b.bin after scanning!
    let mut grown = bytes.clone();
    grown.extend_from_slice(b"EXTRA");
    std::fs::write(&b_path, &grown).expect("grow b");
    let cache = HashCache::at(dir.path().join("hashes.bin"));

    // Act
    let result = lockstep(
        &Disk,
        cands,
        &mut Vec::new(),
        &AtomicU64::new(0),
        &|| true,
        Some(&cache),
        Compare::default(),
    );

    // Assert
    assert!(result.groups.is_empty(), "grown file must not match unchanged file");
    assert_eq!(result.failed.len(), 1, "grown file must be recorded as failed");
}

#[test]
fn intra_folder_duplicates_inside_kept_folder_are_still_reported() {
    // Arrange: x/ and y/ are duplicate folders, AND each contains TWO copies (a.bin, b.bin)
    // of the same 2 MiB file. Deleting y/ leaves both x/a.bin and x/b.bin behind!
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("home");
    let big: Vec<u8> = (0..(2u32 << 20)).map(|i| (i % 229) as u8).collect();
    for d in ["x", "y"] {
        std::fs::create_dir_all(root.join(d)).expect("dir");
        std::fs::write(root.join(d).join("a.bin"), &big).expect("a");
        std::fs::write(root.join(d).join("b.bin"), &big).expect("b");
    }
    let scan = Scan::new(native(), root.clone(), ScanOptions::default());
    let mut engine = Engine::new(&names::to_bytes(root.as_os_str()), Keep::Tree);
    tss_fakefs::run_scan(&scan, 1, 1, |m| engine.apply(m));
    engine.wait_sorted();
    let tree = engine.tree().expect("a tree");
    let mut finder = Finder::start(Arc::new(Disk), 2, Reading::default()).expect("finder");

    // Act
    let report = crate::find(tree, tss_tree::DirId::ROOT, MIN_SIZE, false, &mut finder);

    // Assert
    assert_eq!(report.folders.len(), 1);
    assert_eq!(
        report.files.len(),
        1,
        "intra-folder duplicate inside kept folder x must still be reported"
    );
    let held = Held::new(tree, &report.folders);
    assert!(held.files(&report.files[0].members) > 0);
}

#[test]
fn replace_never_deletes_pre_existing_file_at_beside_path() {
    use tss_delete::{Journal, Protect};

    // Arrange
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = vec![11u8; 4096];
    let orig_path = dir.path().join("original");
    let copy_path = dir.path().join("copy");
    std::fs::write(&orig_path, &bytes).expect("orig");
    std::fs::write(&copy_path, &bytes).expect("copy");
    let bystander = replace::beside(&copy_path);
    std::fs::write(&bystander, b"DO NOT DELETE").expect("bystander");

    let seen = |p: &Path| {
        let m = std::fs::metadata(p).expect("meta");
        Candidate {
            dir: tss_tree::DirId::ROOT,
            name: p.file_name().expect("name").as_encoded_bytes().to_vec(),
            size: m.len(),
            allocated: m.len(),
            mtime: tss_os::time::unix_seconds(m.modified().expect("time")),
            path: p.to_owned(),
            data: None,
            other_names: false,
        }
    };
    let replacer = replace::Replacer::new(
        Protect::new(None, &dir.path().join("root"), &[]),
        Journal::at(dir.path().join("journal.jsonl")),
    );

    // Act
    replacer
        .replace(&seen(&copy_path), &seen(&orig_path), replace::How::Link)
        .expect("replace should pick another free name and succeed");

    // Assert
    assert_eq!(
        std::fs::read(&bystander).expect("bystander must still exist"),
        b"DO NOT DELETE"
    );
}

/// Runs `program` with `args`, which must succeed.
#[cfg(target_os = "macos")]
fn run(program: &str, args: &[&std::ffi::OsStr]) -> String {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .expect("it runs");
    assert!(
        out.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[cfg(target_os = "macos")]
#[test]
fn a_clone_of_a_locked_original_takes_the_copys_own_lock_list_flags_and_creation_date() {
    use std::ffi::OsStr;
    use tss_delete::{Journal, Protect};

    // Arrange: an original locked against change (uchg); a copy of it,
    // hidden, that a list denies everyone the writing of, made a moment
    // before.
    /// Unlocks all in its folder as the test ends, however it ends, so the
    /// folder can go.
    struct Unlock<'a>(&'a Path);
    impl Drop for Unlock<'_> {
        fn drop(&mut self) {
            for args in [["-R", "nouchg"], ["-R", "nohidden"]] {
                let _ = std::process::Command::new("chflags").args(args).arg(self.0).status();
            }
            let _ = std::process::Command::new("chmod")
                .args(["-R", "-N"])
                .arg(self.0)
                .status();
        }
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let _unlock = Unlock(dir.path());
    let bytes = vec![42u8; 64 << 10];
    let (orig_path, copy_path) = (dir.path().join("original"), dir.path().join("copy"));
    std::fs::write(&copy_path, &bytes).expect("copy");
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(&orig_path, &bytes).expect("orig");
    run(
        "chmod",
        &[
            OsStr::new("+a"),
            OsStr::new("everyone allow read"),
            orig_path.as_os_str(),
        ],
    );
    run(
        "chmod",
        &[
            OsStr::new("+a"),
            OsStr::new("everyone deny write"),
            copy_path.as_os_str(),
        ],
    );
    run("chflags", &[OsStr::new("hidden"), copy_path.as_os_str()]);
    run("chflags", &[OsStr::new("uchg"), orig_path.as_os_str()]);
    let seen = |p: &Path| {
        let m = std::fs::metadata(p).expect("meta");
        Candidate {
            dir: tss_tree::DirId::ROOT,
            name: p.file_name().expect("name").as_encoded_bytes().to_vec(),
            size: m.len(),
            allocated: m.len(),
            mtime: tss_os::time::unix_seconds(m.modified().expect("time")),
            path: p.to_owned(),
            data: None,
            other_names: false,
        }
    };
    let made = std::fs::metadata(&copy_path)
        .expect("meta")
        .created()
        .expect("its creation date");
    let (lock_list, flags) = (
        run("ls", &[OsStr::new("-le"), copy_path.as_os_str()]),
        run("ls", &[OsStr::new("-lO"), copy_path.as_os_str()]),
    );
    let journal = dir.path().join("journal.jsonl");
    let replacer = replace::Replacer::new(
        Protect::new(None, &dir.path().join("root"), &[]),
        Journal::at(journal.clone()),
    );

    // Act
    let result = replacer.replace(&seen(&copy_path), &seen(&orig_path), replace::How::Clone);
    let left: Vec<String> = std::fs::read_dir(dir.path())
        .expect("the folder")
        .map(|e| e.expect("an entry").file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with('.'))
        .collect();
    let recovered = replace::recover(&journal);

    // Assert: the copy, now a clone, is as it was in all but where its
    // bytes are kept; nothing left beside it, nor for --recover.
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(left, Vec::<String>::new());
    assert!(matches!(&recovered, Ok(r) if r.is_empty()), "{recovered:?}");
    let after = |args: &str| run("ls", &[OsStr::new(args), copy_path.as_os_str()]);
    let lines = |text: String| text.lines().skip(1).map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(lines(after("-le")), lines(lock_list), "its lock list");
    assert!(
        after("-lO").contains("hidden") && !after("-lO").contains("uchg"),
        "{}",
        after("-lO")
    );
    assert!(flags.contains("hidden"), "{flags}");
    assert_eq!(
        std::fs::metadata(&copy_path).expect("meta").created().expect("date"),
        made
    );
}

#[cfg(unix)]
#[test]
fn a_copy_is_never_hard_linked_to_an_original_that_runs_as_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    use tss_delete::{Journal, Protect};

    // Arrange: an original set to run as its owner (setuid), its copy not.
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = vec![42u8; 4096];
    let (orig_path, copy_path) = (dir.path().join("original"), dir.path().join("copy"));
    std::fs::write(&orig_path, &bytes).expect("orig");
    std::fs::write(&copy_path, &bytes).expect("copy");
    std::fs::set_permissions(&orig_path, std::fs::Permissions::from_mode(0o4755)).expect("setuid");
    std::fs::set_permissions(&copy_path, std::fs::Permissions::from_mode(0o755)).expect("0755");
    let seen = |p: &Path| {
        let m = std::fs::metadata(p).expect("meta");
        Candidate {
            dir: tss_tree::DirId::ROOT,
            name: p.file_name().expect("name").as_encoded_bytes().to_vec(),
            size: m.len(),
            allocated: m.len(),
            mtime: tss_os::time::unix_seconds(m.modified().expect("time")),
            path: p.to_owned(),
            data: None,
            other_names: false,
        }
    };
    let replacer = replace::Replacer::new(
        Protect::new(None, &dir.path().join("root"), &[]),
        Journal::at(dir.path().join("journal.jsonl")),
    );

    // Act
    let result = replacer.replace(&seen(&copy_path), &seen(&orig_path), replace::How::Link);

    // Assert: refused, and the copy runs as whoever runs it, as before.
    assert!(matches!(result, Err(replace::Refused::Permissions)), "{result:?}");
    let mode = std::fs::metadata(&copy_path).expect("meta").permissions().mode();
    assert_eq!(mode & 0o7777, 0o755);
}

#[cfg(unix)]
#[test]
fn replace_hard_link_refuses_wider_permissions_on_original() {
    use std::os::unix::fs::PermissionsExt;
    use tss_delete::{Journal, Protect};

    // Arrange: copy is private (0600), original is world-readable (0644).
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = vec![42u8; 4096];
    let orig_path = dir.path().join("original");
    let copy_path = dir.path().join("copy");
    std::fs::write(&orig_path, &bytes).expect("orig");
    std::fs::write(&copy_path, &bytes).expect("copy");
    std::fs::set_permissions(&orig_path, std::fs::Permissions::from_mode(0o644)).expect("0644");
    std::fs::set_permissions(&copy_path, std::fs::Permissions::from_mode(0o600)).expect("0600");

    let seen = |p: &Path| {
        let m = std::fs::metadata(p).expect("meta");
        Candidate {
            dir: tss_tree::DirId::ROOT,
            name: p.file_name().expect("name").as_encoded_bytes().to_vec(),
            size: m.len(),
            allocated: m.len(),
            mtime: tss_os::time::unix_seconds(m.modified().expect("time")),
            path: p.to_owned(),
            data: None,
            other_names: false,
        }
    };
    let replacer = replace::Replacer::new(
        Protect::new(None, &dir.path().join("root"), &[]),
        Journal::at(dir.path().join("journal.jsonl")),
    );

    // Act
    let result = replacer.replace(&seen(&copy_path), &seen(&orig_path), replace::How::Link);

    // Assert
    assert!(
        result.is_err(),
        "hard-linking 0600 copy to 0644 original must be refused"
    );
}

#[cfg(unix)]
#[test]
fn a_batch_of_replacements_stopped_part_way_leaves_the_rest_as_they_were_and_nothing_for_recover() {
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tss_delete::{Journal, Protect};

    // Arrange: an original and three copies of it, to be hard-linked in one
    // batch, stopped as the first is done.
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("root");
    std::fs::create_dir_all(&root).expect("root");
    let bytes = vec![42u8; 4096];
    let original = root.join("original");
    std::fs::write(&original, &bytes).expect("original");
    let copies: Vec<PathBuf> = (0..3).map(|i| root.join(format!("copy{i}"))).collect();
    for c in &copies {
        std::fs::write(c, &bytes).expect("a copy");
    }
    let seen = |p: &Path| {
        let m = std::fs::metadata(p).expect("meta");
        Candidate {
            dir: tss_tree::DirId::ROOT,
            name: p.file_name().expect("name").as_encoded_bytes().to_vec(),
            size: m.len(),
            allocated: m.len(),
            mtime: tss_os::time::unix_seconds(m.modified().expect("time")),
            path: p.to_owned(),
            data: None,
            other_names: false,
        }
    };
    let pairs: Vec<(Candidate, Candidate)> = copies.iter().map(|c| (seen(c), seen(&original))).collect();
    let inode = |p: &Path| std::fs::metadata(p).expect("there").ino();
    let before: Vec<u64> = copies.iter().map(|c| inode(c)).collect();
    let journal = dir.path().join("journal.jsonl");
    let replacer = replace::Replacer::new(
        Protect::new(None, &dir.path().join("elsewhere"), &[]),
        Journal::at(journal.clone()),
    );
    let stop = AtomicBool::new(false);
    let mut results = Vec::new();
    let mut turns = 0;

    // Act: stopped as the second's turn comes; then a recovery, as
    // `--recover`.
    replacer.replace_all(
        &pairs,
        replace::How::Link,
        &stop,
        Some(&mut || {
            turns += 1;
            stop.store(turns == 2, Ordering::Relaxed);
        }),
        |i, r| results.push((i, r.is_ok())),
    );
    let journal_size = std::fs::metadata(&journal).expect("the journal").len();
    let recovered = replace::recover(&journal).expect("recover");

    // Assert: the first is the original now, the others as they were, and
    // nothing for recovery; the journal emptied.
    assert_eq!(results, [(0, true)]);
    assert_eq!(journal_size, 0);
    assert_eq!(inode(&copies[0]), inode(&original));
    assert_eq!(inode(&copies[1]), before[1]);
    assert_eq!(inode(&copies[2]), before[2]);
    assert!(recovered.is_empty());
}

#[test]
fn finder_handles_empty_group_and_worker_panic_without_deadlock() {
    struct PanickingSource;
    impl Source for PanickingSource {
        type File = ();
        fn open(&self, _path: &Path) -> io::Result<Opened<()>> {
            panic!("simulated worker panic");
        }
        fn read_at(&self, _: &mut (), _: u64, _: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }

    // Arrange
    let mut finder = Finder::start(Arc::new(PanickingSource), 1, Reading::default()).expect("finder");

    // Act: empty group + panicking group
    finder.give(Job::Group(Vec::new()));
    finder.give(Job::Group(vec![candidate("a", 10), candidate("b", 10)]));

    // Assert: both return cleanly without hanging or crashing the receiver.
    let first = finder.wait_found();
    let second = finder.wait_found();
    assert!(first.is_some());
    assert!(second.is_some());
}

#[cfg(unix)]
#[test]
fn an_original_edited_in_place_after_it_was_compared_its_length_and_time_kept_is_never_linked_to_or_cloned() {
    use std::sync::atomic::AtomicBool;
    use tss_delete::{Journal, Protect};

    for how in [replace::How::Link, replace::How::Clone] {
        // Arrange: a pair of copies, and an original whose byte 10 another
        // program changes in place once all are compared, putting its time
        // back.
        let dir = tempfile::tempdir().expect("tempdir");
        let bytes: Vec<u8> = (0..4096u32).map(|i| i as u8).collect();
        let (orig_path, copy_path) = (dir.path().join("original"), dir.path().join("copy"));
        std::fs::write(&orig_path, &bytes).expect("orig");
        std::fs::write(&copy_path, &bytes).expect("copy");
        let seen = |p: &Path| {
            let m = std::fs::metadata(p).expect("meta");
            Candidate {
                dir: tss_tree::DirId::ROOT,
                name: p.file_name().expect("name").as_encoded_bytes().to_vec(),
                size: m.len(),
                allocated: m.len(),
                mtime: tss_os::time::unix_seconds(m.modified().expect("time")),
                path: p.to_owned(),
                data: None,
                other_names: false,
            }
        };
        let pairs = [(seen(&copy_path), seen(&orig_path))];
        let replacer = replace::Replacer::new(
            Protect::new(None, &dir.path().join("root"), &[]),
            Journal::at(dir.path().join("journal.jsonl")),
        );
        let mut edit = || {
            let then = std::fs::metadata(&orig_path).expect("meta").modified().expect("time");
            let file = std::fs::OpenOptions::new().write(true).open(&orig_path).expect("open");
            std::os::unix::fs::FileExt::write_at(&file, &[245], 10).expect("edit in place");
            file.set_modified(then).expect("time put back");
        };

        // Act
        let mut results = Vec::new();
        replacer.replace_all(&pairs, how, &AtomicBool::new(false), Some(&mut edit), |_, r| {
            results.push(r)
        });

        // Assert: the copy keeps its own bytes, whatever came of it; a link
        // is refused. (On Linux a clone is made as it is compared, by the
        // system, before the edit.)
        assert_eq!(std::fs::read(&copy_path).expect("copy"), bytes, "{how:?}: {results:?}");
        if how == replace::How::Link {
            assert!(
                matches!(&results[..], [Err(replace::Refused::Changed(_))]),
                "{results:?}"
            );
        }
    }
}

#[test]
fn replace_refuses_when_original_mutates_between_compare_and_rename() {
    use tss_delete::{Journal, Protect};

    // Arrange
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = vec![55u8; 4096];
    let orig_path = dir.path().join("original");
    let copy_path = dir.path().join("copy");
    std::fs::write(&orig_path, &bytes).expect("orig");
    std::fs::write(&copy_path, &bytes).expect("copy");
    let seen = |p: &Path| {
        let m = std::fs::metadata(p).expect("meta");
        Candidate {
            dir: tss_tree::DirId::ROOT,
            name: p.file_name().expect("name").as_encoded_bytes().to_vec(),
            size: m.len(),
            allocated: m.len(),
            mtime: tss_os::time::unix_seconds(m.modified().expect("time")),
            path: p.to_owned(),
            data: None,
            other_names: false,
        }
    };
    let replacer = replace::Replacer::new(
        Protect::new(None, &dir.path().join("root"), &[]),
        Journal::at(dir.path().join("journal.jsonl")),
    );

    // Act: mutate `original` right after `make()` and before `rename()`.
    let orig_clone = orig_path.clone();
    let result = replacer.replace_with_hook(&seen(&copy_path), &seen(&orig_path), replace::How::Link, move || {
        let mut mutated = vec![99u8; 4096];
        mutated[0] = 1;
        std::fs::write(&orig_clone, &mutated).expect("mutate original");
    });

    // Assert: replacement refused and `copy` preserved intact with original bytes.
    assert!(
        matches!(result, Err(replace::Refused::Changed(_))),
        "mutated original must be caught before rename, got {result:?}"
    );
    assert_eq!(std::fs::read(&copy_path).expect("copy intact"), bytes);
}

#[test]
fn recovery_never_acts_on_a_path_that_isnt_whole_and_says_so() {
    use tss_delete::hex;

    // Arrange
    let dir = tempfile::tempdir().expect("tempdir");
    let journal = dir.path().join("journal.jsonl");
    let raw = serde_json::json!({
        "intent": 1,
        "replace": hex(&dir.path().join("copy")),
        "original": hex(&dir.path().join("orig")),
        "temp": hex(Path::new(".relative_temp")),
        "how": "link",
    });
    std::fs::write(&journal, format!("{raw}\n")).expect("journal");

    // Act
    let recovered = replace::recover(&journal).expect("the journal is read");

    // Assert
    assert!(
        matches!(
            &recovered[..],
            [replace::Recovered {
                ended: replace::Ended::Failed(_),
                ..
            }]
        ),
        "{recovered:?}"
    );
}

#[test]
fn lockstep_handles_500_identical_files_without_hitting_fd_limit() {
    // Arrange: 500 identical 4 KiB files (exceeds default macOS RLIMIT_NOFILE=256).
    let dir = tempfile::tempdir().expect("tempdir");
    let payload = vec![0xABu8; 4096];
    let mut cands = Vec::with_capacity(500);
    for i in 0..500 {
        let p = dir.path().join(format!("f_{i:04}.bin"));
        std::fs::write(&p, &payload).expect("write");
        cands.push(Candidate {
            dir: tss_tree::DirId::ROOT,
            name: format!("f_{i:04}.bin").into_bytes(),
            path: p,
            size: payload.len() as u64,
            allocated: payload.len() as u64,
            mtime: 0,
            data: None,
            other_names: false,
        });
    }

    // Act
    let res = lockstep(
        &Disk,
        cands,
        &mut Vec::new(),
        &AtomicU64::new(0),
        &|| true,
        None,
        Compare::default(),
    );

    // Assert
    assert!(res.failed.is_empty(), "unexpected failures: {:?}", res.failed);
    assert_eq!(res.groups.len(), 1);
    assert_eq!(res.groups[0].members.len(), 500);
}

#[test]
fn original_and_removable_protect_all_copies_inside_reference_folders_across_path_forms() {
    // Arrange: two copies inside ref_dir (one referenced via `sub/..`), one outside.
    let dir = tempfile::tempdir().expect("tempdir");
    let ref_dir = dir.path().join("refs");
    let sub = ref_dir.join("sub");
    let other = dir.path().join("other");
    std::fs::create_dir_all(&sub).expect("sub");
    std::fs::create_dir_all(&other).expect("other");

    let mk = |path: PathBuf, mtime: i64| Candidate {
        path,
        mtime,
        ..candidate("x", 10)
    };
    let members = [
        mk(other.join("oldest.bin"), 10),
        mk(ref_dir.join("one.bin"), 200),
        mk(sub.join("..").join("two.bin"), 300),
    ];
    let canon_ref = std::fs::canonicalize(&ref_dir).expect("canon");

    // Act
    let choosing = Choosing::new(&[canon_ref], First::Oldest);
    let chosen = choosing.choose(&members, false);

    // Assert: kept original is inside refs, AND NEITHER copy inside refs is removable!
    assert_eq!(chosen.original, 1);
    assert_eq!(chosen.removable, vec![0]);

    // When ALL copies are inside reference folders, nothing is proposed for removal.
    let all_ref = [members[1].clone(), members[2].clone()];
    assert!(choosing.choose(&all_ref, false).removable.is_empty());
}

#[cfg(unix)]
#[test]
fn a_copy_kept_by_hand_is_the_original_unless_a_reference_folder_holds_another_and_links_are_seen_through() {
    // Arrange: a reference folder, reached by `alias` too; copies there and
    // elsewhere, the one elsewhere oldest.
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path().canonicalize().expect("its path");
    for d in ["photos/trip", "other"] {
        std::fs::create_dir_all(base.join(d)).expect("a folder");
    }
    std::os::unix::fs::symlink(base.join("photos"), base.join("alias")).expect("a link");
    std::os::unix::fs::symlink(base.join("photos/trip"), base.join("other/trip")).expect("a link");
    let mk = |path: &str, mtime: i64| Candidate {
        path: base.join(path),
        mtime,
        ..candidate("x", 10)
    };
    let kept = |path: &str| std::collections::HashSet::from([base.join(path)]);
    let photos = [base.join("photos")];
    let files = [
        mk("other/a", 1),
        mk("other/b", 2),
        mk("alias/trip/c", 3),
        mk("photos/d", 4),
    ];
    // A folder that is a link followed is where it leads.
    let folders = [mk("other", 1), mk("other/trip", 2)];

    // Act
    let choose = |references: &[PathBuf], by_hand: &str, copies: &[Candidate], folders: bool| {
        let chosen = Choosing::new(references, First::Oldest)
            .keeping(kept(by_hand))
            .choose(copies, folders);
        (chosen.original, chosen.removable)
    };

    // Assert
    assert_eq!(choose(&[], "none", &files, false), (0, vec![1, 2, 3]));
    assert_eq!(choose(&[], "other/b", &files, false), (1, vec![0, 2, 3]));
    assert_eq!(choose(&photos, "other/b", &files, false), (2, vec![0, 1]));
    assert_eq!(choose(&photos, "photos/d", &files, false), (3, vec![0, 1]));
    assert_eq!(choose(&photos, "none", &folders, true), (1, vec![0]));
}

#[cfg(unix)]
#[test]
fn choosing_among_copies_again_asks_nothing_of_the_disk() {
    // Arrange: a copy known to be in a reference folder by a link only,
    // chosen among once; then the link gone, as a disk not answering is.
    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path().canonicalize().expect("its path");
    for d in ["photos", "other"] {
        std::fs::create_dir_all(base.join(d)).expect("a folder");
    }
    std::os::unix::fs::symlink(base.join("photos"), base.join("alias")).expect("a link");
    let mk = |path: &str, mtime: i64| Candidate {
        path: base.join(path),
        mtime,
        ..candidate("x", 10)
    };
    let copies = [mk("other/a", 1), mk("alias/b", 2)];
    let choosing = Choosing::new(&[base.join("photos")], First::Oldest);
    let first = choosing.choose(&copies, false);

    // Act
    std::fs::remove_file(base.join("alias")).expect("the link gone");
    let again = choosing.choose(&copies, false);

    // Assert
    assert_eq!((first.original, &first.removable), (1, &vec![0]));
    assert_eq!(again, first);
}

#[test]
fn waste_held_unifies_clone_data_across_held_and_outside_copies() {
    // Arrange: X/a and Y/a are in duplicate folder group 0; Z/out is outside,
    // and Z/out is a clone of X/a (sharing data id (1, 99)).
    let x_a = Candidate {
        dir: tss_tree::DirId(1),
        allocated: 1000,
        data: Some((1, 99)),
        ..candidate("a", 1000)
    };
    let y_a = Candidate {
        dir: tss_tree::DirId(2),
        allocated: 1000,
        data: Some((1, 100)),
        ..candidate("a", 1000)
    };
    let z_out = Candidate {
        dir: tss_tree::DirId(3),
        allocated: 1000,
        data: Some((1, 99)),
        ..candidate("out", 1000)
    };
    let copies = [x_a, y_a, z_out];

    // Act: X is (group 0, member 0), Y is (group 0, member 1), Z is outside (None).
    let waste = waste_held(&copies, |c| match c.dir.0 {
        1 => Some((0, 0)),
        2 => Some((0, 1)),
        _ => None,
    });

    // Assert: keeping X leaves X/a and Z/out sharing data (1, 99) => 0 extra waste.
    assert_eq!(waste, 0);
}

#[cfg(unix)]
#[test]
fn find_surfaces_unreadable_candidates_in_report_failed() {
    use std::os::unix::fs::PermissionsExt;

    // Arrange: two files of the same size, one unreadable (mode 000).
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("root");
    let bytes = vec![13u8; 2 << 20];
    let ok_path = root.join("ok.bin");
    let locked_path = root.join("locked.bin");
    std::fs::write(&ok_path, &bytes).expect("ok");
    std::fs::write(&locked_path, &bytes).expect("locked");
    let scan = Scan::new(native(), root.clone(), ScanOptions::default());
    let mut engine = Engine::new(&names::to_bytes(root.as_os_str()), Keep::Tree);
    tss_fakefs::run_scan(&scan, 1, 1, |m| engine.apply(m));
    engine.wait_sorted();
    let tree = engine.tree().expect("tree");

    std::fs::set_permissions(&locked_path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let unreadable = std::fs::File::open(&locked_path).is_err();
    let mut finder = Finder::start(Arc::new(Disk), 1, Reading::default()).expect("finder");

    // Act
    let report = crate::find(tree, tss_tree::DirId::ROOT, MIN_SIZE, false, &mut finder);

    // Restore permissions for cleanup.
    std::fs::set_permissions(&locked_path, std::fs::Permissions::from_mode(0o600)).expect("restore");

    // Assert
    if unreadable {
        assert_eq!(report.failed.len(), 1, "unreadable file must surface in Report.failed");
    }
}

#[cfg(unix)]
#[test]
fn hash_cache_save_replaces_symlink_without_touching_target() {
    use std::os::unix::fs::symlink;

    // Arrange
    let dir = tempfile::tempdir().expect("tempdir");
    let victim = dir.path().join("victim.txt");
    std::fs::write(&victim, b"precious").expect("victim");
    let cache_path = dir.path().join("hashes.bin");
    symlink(&victim, &cache_path).expect("symlink");
    let cache = HashCache::at(cache_path.clone());
    cache.put(
        cache::Key {
            identity: Identity { device: 1, inode: 2 },
            size: 10,
            stamp: cache::Stamp {
                modified: 1,
                changed: 1,
            },
        },
        blake3::hash(b"hello"),
    );

    // Act
    cache.save().expect("save");

    // Assert
    assert_eq!(std::fs::read(&victim).expect("victim"), b"precious");
    assert!(
        !std::fs::symlink_metadata(&cache_path)
            .expect("meta")
            .file_type()
            .is_symlink()
    );
}

/// The native backend, as a scan on this system reads.
#[allow(
    clippy::default_constructed_unit_structs,
    reason = "the native backends keep state, but the DirInfo one on Windows is a unit struct"
)]
fn native() -> tss_scan::Native {
    tss_scan::Native::default()
}

/// [`Bytes`], noting the priority of the thread each file is opened on.
struct Noting(Bytes, std::sync::Mutex<Vec<tss_os::priority::Priority>>);

impl Source for Noting {
    type File = <Bytes as Source>::File;

    fn open(&self, path: &Path) -> io::Result<Opened<Self::File>> {
        self.1
            .lock()
            .expect("the notes")
            .push(tss_os::priority::of_this_thread());
        self.0.open(path)
    }

    fn read_at(&self, file: &mut Self::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read_at(file, offset, buf)
    }
}

#[test]
fn the_readers_run_at_the_priority_they_are_given() {
    use tss_os::priority::Priority;

    for priority in [Priority::Normal, Priority::Utility, Priority::Background] {
        // Arrange: two files to open.
        let source = Arc::new(Noting(
            Bytes(HashMap::from([
                (PathBuf::from("a"), vec![1u8; 100]),
                (PathBuf::from("b"), vec![1u8; 100]),
            ])),
            std::sync::Mutex::default(),
        ));
        let reading = Reading {
            priority,
            ..Reading::default()
        };

        // Act
        let mut finder = Finder::start(Arc::clone(&source), 2, reading).expect("readers");
        finder.give(Job::Group(vec![candidate("a", 100), candidate("b", 100)]));
        let found = finder.wait_found();
        drop(finder);

        // Assert: Linux has no class between normal and background.
        let want = match priority {
            #[cfg(not(target_os = "macos"))]
            Priority::Utility => Priority::Normal,
            p => p,
        };
        assert!(found.is_some(), "the readers answered");
        let noted = source.1.lock().expect("the notes").clone();
        assert!(
            !noted.is_empty() && noted.iter().all(|&p| p == want),
            "{priority:?}: {noted:?}"
        );
    }
}

/// Clones on APFS (PLAN_responsive-interface.md, 6.4).
#[cfg(target_os = "macos")]
mod clones {
    use std::fs;
    use std::sync::atomic::Ordering;

    use super::*;

    /// One look for copies among `paths` on disk: the groups' sizes, and
    /// the bytes read.
    fn look(paths: &[PathBuf]) -> (Vec<usize>, u64) {
        let read = AtomicU64::new(0);
        let candidates = paths
            .iter()
            .map(|p| {
                let len = fs::metadata(p).expect("its attributes").len();
                Candidate {
                    path: p.clone(),
                    ..candidate("x", len)
                }
            })
            .collect();
        let l = lockstep(
            &Disk,
            candidates,
            &mut Vec::new(),
            &read,
            &|| true,
            None,
            Compare::default(),
        );
        (
            l.groups.iter().map(|g| g.members.len()).collect(),
            read.load(Ordering::Relaxed),
        )
    }

    #[test]
    fn a_family_of_clones_is_read_once_and_a_clone_written_to_since_is_read() {
        // Arrange: a file, three clones of it, and a plain copy.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let size = 1usize << 20;
        let bytes: Vec<u8> = (0..size).map(|i| (i % 253) as u8).collect();
        let file = dir.path().join("f.bin");
        fs::write(&file, &bytes).expect("a file");
        let clones: Vec<PathBuf> = (1..=3).map(|i| dir.path().join(format!("c{i}.bin"))).collect();
        for c in &clones {
            reflink_copy::reflink(&file, c).expect("APFS clones");
        }
        let copy = dir.path().join("copy.bin");
        fs::write(&copy, &bytes).expect("a plain copy");
        let all: Vec<PathBuf> = [file.clone()].into_iter().chain(clones.clone()).chain([copy]).collect();

        // Act: a look; then one clone written to, the same bytes again.
        let first = look(&all);
        fs::write(&clones[2], &bytes).expect("written to");
        let second = look(&all);

        // Assert: one group of five each time; the family read once beside
        // the copy, each end checked too, then the clone written to read.
        assert_eq!(first, (vec![5], 2 * (size + END) as u64));
        assert_eq!(second, (vec![5], 3 * (size + END) as u64));
    }
}

#[test]
fn reading_ahead_reads_each_block_of_a_big_file_once_in_order() {
    // Arrange: two copies of a file big enough to be read ahead, through a
    // source noting each read.
    use std::sync::Mutex;
    struct Noted(Bytes, Mutex<Vec<(PathBuf, u64, usize)>>);
    impl Source for Noted {
        type File = (PathBuf, <Bytes as Source>::File);
        fn open(&self, path: &Path) -> io::Result<Opened<Self::File>> {
            let o = self.0.open(path)?;
            Ok(Opened {
                file: (path.to_owned(), o.file),
                identity: o.identity,
                len: o.len,
                stamp: o.stamp,
            })
        }
        fn read_at(&self, file: &mut Self::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            self.1
                .lock()
                .expect("the notes")
                .push((file.0.clone(), offset, buf.len()));
            self.0.read_at(&mut file.1, offset, buf)
        }
    }
    let size = (9 << 20) + 12_345;
    let bytes: Vec<u8> = (0..size).map(|i| (i % 241) as u8).collect();
    let source = Noted(
        Bytes(HashMap::from([
            (PathBuf::from("a"), bytes.clone()),
            (PathBuf::from("b"), bytes),
        ])),
        Mutex::default(),
    );

    // Act
    let l = lockstep(
        &source,
        vec![candidate("a", size as u64), candidate("b", size as u64)],
        &mut Vec::new(),
        &AtomicU64::new(0),
        &|| true,
        None,
        Compare::default(),
    );

    // Assert: found, and each file's bytes read once, in order, then one
    // past its end to see it ends there; its last END bytes are also read
    // after its first block, to check its end.
    assert_eq!(l.groups.len(), 1);
    let notes = source.1.lock().expect("the notes").clone();
    for name in ["a", "b"] {
        let mut reads: Vec<(u64, usize)> = notes
            .iter()
            .filter(|(p, ..)| p == Path::new(name))
            .map(|&(_, at, len)| (at, len))
            .collect();
        assert_eq!(reads.remove(1), (size as u64 - END as u64, END), "{name}");
        let mut at = 0;
        for &(offset, len) in &reads[..reads.len() - 1] {
            assert_eq!(offset, at, "{name}: {reads:?}");
            at += len as u64;
        }
        assert_eq!((at, reads.last().copied()), (size as u64, Some((size as u64, 1))));
    }
}

#[test]
fn a_size_group_of_more_big_files_than_may_be_open_is_read_with_only_a_few_open_at_once() {
    // Arrange: 60 copies of a file big enough to be read ahead, through a
    // source counting the files open.
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Default)]
    struct Count {
        now: AtomicUsize,
        most: AtomicUsize,
    }
    struct Open(Arc<Count>);
    impl Drop for Open {
        fn drop(&mut self) {
            self.0.now.fetch_sub(1, Ordering::SeqCst);
        }
    }
    struct Alike {
        size: u64,
        open: Arc<Count>,
    }
    impl Source for Alike {
        type File = Open;
        fn open(&self, path: &Path) -> io::Result<Opened<Open>> {
            let now = self.open.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.open.most.fetch_max(now, Ordering::SeqCst);
            let inode = path.to_string_lossy().parse().expect("a number for a name");
            Ok(Opened {
                file: Open(Arc::clone(&self.open)),
                identity: Identity { device: 1, inode },
                len: Some(self.size),
                stamp: None,
            })
        }
        fn read_at(&self, _: &mut Open, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.size.saturating_sub(offset) as usize);
            buf[..n].fill(7);
            Ok(n)
        }
    }
    let source = Alike {
        size: 5 << 20,
        open: Arc::default(),
    };
    let files = (0..60).map(|i| candidate(&i.to_string(), source.size)).collect();

    // Act
    let l = lockstep(
        &source,
        files,
        &mut Vec::new(),
        &AtomicU64::new(0),
        &|| true,
        None,
        Compare::default(),
    );

    // Assert: all found, none left open, and never more open than a group
    // may have.
    let sizes: Vec<usize> = l.groups.iter().map(|g| g.members.len()).collect();
    assert_eq!((sizes, l.failed.len()), (vec![60], 0));
    assert_eq!(source.open.now.load(Ordering::SeqCst), 0);
    let most = source.open.most.load(Ordering::SeqCst);
    assert!(most <= crate::lockstep::MAX_OPEN_PER_GROUP, "{most} open at once");
}

#[test]
fn no_more_files_are_opened_nor_looked_at_at_once_than_the_source_allows_each() {
    // Arrange: a source letting 2 files be opened at once and 3 looked at,
    // each taking a while; 8 readers, 48 one-file jobs.
    use std::sync::atomic::{AtomicUsize, Ordering};
    /// Calls of one kind under way, and the most at once.
    #[derive(Default)]
    struct AtOnce {
        now: AtomicUsize,
        most: AtomicUsize,
    }
    impl AtOnce {
        fn hold(&self) {
            let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.now.fetch_sub(1, Ordering::SeqCst);
        }
    }
    struct Slow {
        bytes: Bytes,
        opens: AtOnce,
        looks: AtOnce,
    }
    impl Source for Slow {
        type File = <Bytes as Source>::File;
        const OPENS_AT_ONCE: usize = 2;
        const LOOKS_AT_ONCE: usize = 3;
        fn open(&self, path: &Path) -> io::Result<Opened<Self::File>> {
            self.opens.hold();
            self.bytes.open(path)
        }
        fn look(&self, _: &Path) -> io::Result<Option<crate::Looked>> {
            self.looks.hold();
            Ok(None)
        }
        fn read_at(&self, file: &mut Self::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            self.bytes.read_at(file, offset, buf)
        }
    }
    let names: Vec<String> = (0..48).map(|i| format!("s{i}")).collect();
    let source = Arc::new(Slow {
        bytes: Bytes(
            names
                .iter()
                .map(|n| (PathBuf::from(n), n.as_bytes().to_vec()))
                .collect(),
        ),
        opens: AtOnce::default(),
        looks: AtOnce::default(),
    });
    let dir = tempfile::tempdir().expect("a temporary folder");
    let reading = Reading {
        cache: Some(Arc::new(crate::HashCache::at(dir.path().join("hashes.bin")))),
        ..Reading::default()
    };
    let mut finder = Finder::start(Arc::clone(&source), 8, reading).expect("readers");

    // Act
    for n in &names {
        finder.give(Job::Whole(vec![candidate(n, n.len() as u64)]));
    }
    let hashed: usize = (0..names.len())
        .filter_map(|_| finder.wait_found())
        .map(|f| match f {
            Found::Hashed { hashed, .. } => hashed.len(),
            Found::Group { .. } => 0,
        })
        .sum();

    // Assert: every file hashed; opened two at a time at most and looked at
    // three, and as many at times: the readers did run together; the
    // others' waits counted for the log.
    assert_eq!(hashed, names.len());
    let most = |a: &AtOnce| a.most.load(Ordering::SeqCst);
    assert_eq!((most(&source.opens), most(&source.looks)), (2, 3));
    let stats = finder.stats();
    assert_eq!((stats.opens, stats.looks), (48, 48));
    assert!(
        !stats.waited_to_open.is_zero() && !stats.waited_to_look.is_zero(),
        "{stats:?}"
    );
}

#[cfg(unix)]
#[test]
fn looking_at_a_file_says_what_opening_it_does_and_like_opening_follows_no_symlink() {
    // Arrange: a file, a symlink to it, and a folder.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "some bytes").expect("a file");
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&file, &link).expect("a symlink");
    let folder = dir.path().join("folder");
    std::fs::create_dir(&folder).expect("a folder");

    // Act
    let looked = Disk.look(&file).expect("looked at").expect("Unix says");
    let opened = Disk.open(&file).expect("opened");

    // Assert: one key either way, so a hash remembered from an open is
    // found by a look; and neither takes a symlink or a folder.
    assert_eq!(
        (opened.identity, opened.len, opened.stamp),
        (looked.identity, Some(looked.len), Some(looked.stamp))
    );
    for not_a_file in [&link, &folder] {
        assert!(Disk.look(not_a_file).is_err(), "{}", not_a_file.display());
        assert!(Disk.open(not_a_file).is_err(), "{}", not_a_file.display());
    }
}

#[test]
fn the_finder_counts_every_open_read_and_job_its_readers_did_for_the_log() {
    // Arrange: two copies of a 3 MiB file and a third that differs in its
    // first block, as one size group; and two small files to hash whole.
    let size = 3usize << 20;
    let same: Vec<u8> = (0..size).map(|i| (i % 241) as u8).collect();
    let mut other = same.clone();
    other[0] ^= 1;
    let source = Bytes(HashMap::from([
        (PathBuf::from("a"), same.clone()),
        (PathBuf::from("b"), same),
        (PathBuf::from("c"), other),
        (PathBuf::from("s1"), b"small".to_vec()),
        (PathBuf::from("s2"), b"small".to_vec()),
    ]));
    let mut finder = Finder::start(Arc::new(source), 3, Reading::default()).expect("readers");

    // Act
    finder.give(Job::Group(["a", "b", "c"].map(|n| candidate(n, size as u64)).to_vec()));
    let jobs = 1 + finder.give_whole(vec![candidate("s1", 5), candidate("s2", 5)]);
    let found: Vec<Found> = (0..jobs).filter_map(|_| finder.wait_found()).collect();
    let stats = finder.stats();

    // Assert: a, b and c opened, and the small files; c read for its first
    // block only; every byte read counted, and time spent on each kind.
    assert_eq!(found.len(), jobs);
    assert_eq!(stats.readers, 3);
    assert_eq!((stats.jobs, stats.queued), (jobs as u64, 0));
    assert!(stats.opens >= 5, "{stats:?}");
    assert_eq!(stats.read, finder.read());
    assert_eq!(
        stats.read,
        2 * (size + END) as u64 + crate::lockstep::FIRST_BLOCK as u64 + 10,
        "{stats:?}"
    );
    assert!(
        stats.reads >= 2 * (size / crate::lockstep::LAST_BLOCK) as u64,
        "{stats:?}"
    );
    assert!(stats.busy >= stats.open_time && !stats.read_time.is_zero(), "{stats:?}");
}

/// A tree of folders below the root, each with small files of the sizes
/// given, numbered from `f0`; and the folders' ids. A path of several names
/// (`a/b`) is a folder that deep, the folders above it holding nothing else
/// unless named too.
fn folders_of(spec: &[(&str, &[u64])]) -> (Tree, Vec<DirId>) {
    let dir = RawEntry {
        kind: EntryKind::Dir,
        flags: EntryFlags::STATTED,
        device: 1,
        ..RawEntry::default()
    };
    let ids = tss_scan::DirIds::default();
    let mut tree = Tree::new(b"root", &dir);
    // Every folder, each after the one above it, and those in each.
    let mut paths: Vec<&str> = Vec::new();
    let mut inside: HashMap<&str, Vec<&str>> = HashMap::new();
    for (path, _) in spec {
        let ends = path.match_indices('/').map(|(i, _)| i).chain([path.len()]);
        for end in ends {
            let p = &path[..end];
            if !inside.contains_key(p) {
                let up = p.rsplit_once('/').map_or("", |(up, _)| up);
                inside.entry(up).or_default().push(p);
                inside.insert(p, Vec::new());
                paths.push(p);
            }
        }
    }
    let mut at: HashMap<&str, DirId> = HashMap::from([("", DirId::ROOT)]);
    for up in std::iter::once("").chain(paths.iter().copied()) {
        let mut batch = EntryBatch::default();
        let mut made = Vec::new();
        for &p in &inside[up] {
            batch.push(p.rsplit('/').next().unwrap_or(p).as_bytes(), dir);
            made.push(ids.next());
            at.insert(p, made[made.len() - 1]);
        }
        if !made.is_empty() {
            tree.apply_chunk(at[up], &batch, &made);
        }
    }
    let dirs: Vec<DirId> = spec.iter().map(|(path, _)| at[path]).collect();
    let mut inode = 100;
    for ((_, sizes), &d) in spec.iter().zip(&dirs) {
        let mut batch = EntryBatch::default();
        for (i, &size) in sizes.iter().enumerate() {
            inode += 1;
            let file = RawEntry {
                kind: EntryKind::File,
                flags: EntryFlags::STATTED,
                links: 1,
                allocated: size,
                apparent: size,
                inode,
                device: 1,
                ..RawEntry::default()
            };
            batch.push(format!("f{i}").as_bytes(), file);
        }
        tree.apply_chunk(d, &batch, &[]);
    }
    // Each folder closed before the one above it.
    for p in paths.iter().rev() {
        tree.close_dir(at[p], DirStatus::Listed);
    }
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    tree.finish();
    (tree, dirs)
}

#[test]
fn folders_whose_files_come_to_less_than_the_least_size_arent_looked_at_as_copies_nor_their_files_read() {
    // Arrange: two folders alike of 1.2 MB of small files, and two alike of
    // 300 kB, with the least size 1 MiB.
    const K: u64 = 1_000;
    let big: &[u64] = &[400 * K, 400 * K, 400 * K];
    let small: &[u64] = &[100 * K, 100 * K, 100 * K];
    let (tree, dirs) = folders_of(&[("a", big), ("b", big), ("c", small), ("d", small)]);

    // Act
    let running = folders::running(&tree, DirId::ROOT, &Vec::<Group>::new(), MIN_SIZE);

    // Assert: only the big two, and only their six files to read.
    let sorted = |mut v: Vec<DirId>| {
        v.sort();
        v
    };
    assert_eq!(sorted(running.folders), dirs[..2]);
    assert_eq!(sorted(running.read), dirs[..2]);
    assert_eq!(running.small, 6);
}

#[test]
fn the_small_files_to_read_come_out_a_job_at_a_time_each_once_with_its_path_and_none_of_a_folder_gone_since() {
    // Arrange: a folder of more small files than two jobs hold, one of a
    // few, and one taken out of the tree after the folders were found.
    let many = vec![10; crate::runner::WHOLE_JOB * 2 + 276];
    let (mut tree, dirs) = folders_of(&[("x", &many), ("y", &[10; 7]), ("z", &[10; 5])]);
    let running = folders::Running {
        read: dirs.clone(),
        ..folders::Running::default()
    };
    let mut to_read = running.to_read(MIN_SIZE);
    tree.detach(dirs[2]);

    // Act
    let mut jobs = Vec::new();
    while let Some(job) = to_read.next_job(&tree) {
        jobs.push(job);
    }

    // Assert
    assert!(to_read.is_empty());
    assert!(
        jobs.iter()
            .all(|j| !j.is_empty() && j.len() <= crate::runner::WHOLE_JOB)
    );
    let files: Vec<&Candidate> = jobs.iter().flatten().collect();
    let mut seen: Vec<(DirId, Vec<u8>)> = files.iter().map(|c| (c.dir, c.name.clone())).collect();
    seen.sort();
    seen.dedup();
    assert_eq!((files.len(), seen.len()), (many.len() + 7, many.len() + 7));
    assert!(files.iter().all(|c| c.dir != dirs[2]), "nothing of the folder gone");
    for c in &files {
        let want = names::join([tree.path(c.dir).as_slice(), &c.name]);
        assert_eq!(names::to_bytes(c.path.as_os_str()), &want[..]);
    }
}

#[test]
fn a_folder_of_a_hundred_thousand_small_files_is_handed_out_a_job_at_a_time_each_job_no_bigger_than_a_job() {
    // Arrange: one wide folder of small files, and a smaller one.
    let wide = vec![10; 100_000];
    let (tree, dirs) = folders_of(&[("wide", &wide), ("small", &[10; 9])]);
    let running = folders::Running {
        read: dirs.clone(),
        ..folders::Running::default()
    };
    let mut to_read = running.to_read(MIN_SIZE);

    // Act
    let mut jobs = Vec::new();
    while let Some(job) = to_read.next_job(&tree) {
        jobs.push(job);
    }

    // Assert: each file once; no job holds, or has room for, more than a
    // job's files, the first of the wide folder's no more than the last.
    let largest = jobs.iter().map(Vec::capacity).max().unwrap_or(0);
    assert!(
        largest <= crate::runner::WHOLE_JOB,
        "a job with room for {largest} files"
    );
    let mut seen: Vec<(DirId, Vec<u8>)> = jobs.iter().flatten().map(|c| (c.dir, c.name.clone())).collect();
    let all = seen.len();
    seen.sort();
    seen.dedup();
    assert_eq!((all, seen.len()), (wide.len() + 9, wide.len() + 9));
}

#[test]
fn a_folder_read_again_while_its_files_are_handed_out_is_handed_out_again_from_its_first() {
    // Arrange: a folder of three jobs' files, one job of it handed out.
    let files = vec![10; crate::runner::WHOLE_JOB * 3];
    let (tree, dirs) = folders_of(&[("x", &files)]);
    let running = folders::Running {
        read: dirs.clone(),
        ..folders::Running::default()
    };
    let mut to_read = running.to_read(MIN_SIZE);
    let first = to_read.next_job(&tree).expect("a first job");

    // Act: the folder is read again; the rest handed out.
    to_read.again(dirs[0]);
    let mut rest = Vec::new();
    while let Some(job) = to_read.next_job(&tree) {
        rest.extend(job);
    }

    // Assert: every file of it again, the first job's among them.
    let names =
        |cs: &[Candidate]| -> std::collections::BTreeSet<Vec<u8>> { cs.iter().map(|c| c.name.clone()).collect() };
    assert_eq!(rest.len(), files.len());
    assert!(names(&first).is_subset(&names(&rest)));
}

#[test]
fn folders_alike_only_in_count_and_bytes_are_not_in_the_running_but_copies_in_any_order_are() {
    // Arrange: `a` and `c` hold small files of the same sizes, in another
    // order; `b` as many, as many bytes, other sizes. `e` and `f` each hold
    // one big file of one size, of different contents, copied in `z`.
    const K: u64 = 1_000;
    const BIG: u64 = 2 << 20;
    let (tree, dirs) = folders_of(&[
        ("a", &[600 * K, 900 * K]),
        ("b", &[700 * K, 800 * K]),
        ("c", &[900 * K, 600 * K]),
        ("e", &[BIG]),
        ("f", &[BIG]),
        ("z", &[BIG, BIG]),
    ]);
    let copy = |dir: DirId, name: &str| Candidate {
        dir,
        name: name.as_bytes().to_vec(),
        ..candidate(name, BIG)
    };
    let groups = [
        Group {
            size: BIG,
            hash: blake3::hash(b"e's contents"),
            members: vec![copy(dirs[3], "f0"), copy(dirs[5], "f0")],
        },
        Group {
            size: BIG,
            hash: blake3::hash(b"f's contents"),
            members: vec![copy(dirs[4], "f0"), copy(dirs[5], "f1")],
        },
    ];

    // Act
    let running = folders::running(&tree, DirId::ROOT, &groups, MIN_SIZE);

    // Assert: only `a` and `c`, and only their small files to read.
    let mut folders = running.folders;
    folders.sort();
    assert_eq!(folders, [dirs[0], dirs[2]]);
    assert_eq!(running.small, 4);
}

#[test]
fn a_folder_holding_nothing_but_another_isnt_taken_for_its_copy_nor_are_their_small_files_read() {
    // Arrange: as in a home, Mail holds only V10, and Metadata only
    // CoreSpotlight, which holds only its store: each innermost folder with
    // over 1 MiB of small files, no two alike. A folder and the one it holds
    // look alike from the tree, but neither can be the other's copy.
    const K: u64 = 1_000;
    let (tree, _) = folders_of(&[
        ("Mail/V10", &[300 * K, 310 * K, 320 * K, 330 * K, 140 * K]),
        ("Metadata/CoreSpotlight/store", &[500 * K, 510 * K, 520 * K]),
    ]);

    // Act
    let running = folders::running(&tree, DirId::ROOT, &Vec::<Group>::new(), MIN_SIZE);

    // Assert: nothing may be a copy, so not one small file is read.
    assert_eq!(running.folders, []);
    assert_eq!(running.small, 0);
}

#[test]
fn copies_below_folders_holding_nothing_else_are_still_found_the_topmost_of_each_together() {
    // Arrange: A holds only X; X and B hold alike small files, 1.2 MB of
    // them.
    const K: u64 = 1_000;
    let files: &[u64] = &[400 * K, 401 * K, 402 * K];
    let (tree, dirs) = folders_of(&[("A/X", files), ("B", files)]);
    let (x, b) = (dirs[0], dirs[1]);
    let a = tree.parent(x).expect("X is in A");
    let mut hashes = folders::Hashes::default();
    for &d in &[x, b] {
        for i in 0..files.len() {
            hashes.insert(d, format!("f{i}").into_bytes(), blake3::hash(&[i as u8]));
        }
    }

    // Act
    let running = folders::running(&tree, DirId::ROOT, &Vec::<Group>::new(), MIN_SIZE);
    let groups = folders::folder_groups(&tree, &running.folders, &hashes, false, &StoredAs::default());

    // Assert: A, X and B may be copies, their three files each read once,
    // and A and B are the group.
    let mut folders = running.folders;
    folders.sort();
    let mut want = vec![a, x, b];
    want.sort();
    assert_eq!(folders, want);
    assert_eq!(running.small, 6);
    assert_eq!(groups.len(), 1);
    let mut found = groups[0].dirs.clone();
    found.sort();
    let mut tops = vec![a, b];
    tops.sort();
    assert_eq!(found, tops);
}

#[test]
fn ten_thousand_copied_sibling_folders_are_one_group_found_without_comparing_every_pair() {
    // Arrange: 10,000 folders side by side, each holding a copy of one file;
    // and a quarter as many.
    const COPIES: usize = 10_000;
    let big = [2u64 << 20];
    let copies = |n: usize| {
        let names: Vec<String> = (0..n).map(|i| format!("s{i}")).collect();
        let spec: Vec<(&str, &[u64])> = names.iter().map(|n| (n.as_str(), &big[..])).collect();
        let (tree, dirs) = folders_of(&spec);
        let mut hashes = folders::Hashes::default();
        let hash = blake3::hash(b"the one file's contents");
        for &d in &dirs {
            hashes.insert(d, b"f0".to_vec(), hash);
        }
        (tree, dirs, hashes)
    };
    let (many, quarter) = (copies(COPIES), copies(COPIES / 4));

    // Act: each grouped three times, in turn, its quickest kept: the time
    // the work takes, as near as the machine's load allows.
    let group = |(tree, dirs, hashes): &(Tree, Vec<DirId>, folders::Hashes)| {
        let began = std::time::Instant::now();
        let groups = folders::folder_groups(tree, dirs, hashes, false, &StoredAs::default());
        (groups, began.elapsed())
    };
    let mut best = [std::time::Duration::MAX; 2];
    let mut found = Vec::new();
    for _ in 0..3 {
        let (groups, took) = group(&many);
        best[0] = best[0].min(took);
        best[1] = best[1].min(group(&quarter).1);
        found = groups;
    }

    // Assert: one group of them all, found in time that grows as the
    // folders do: four times as many take about four times as long, where
    // comparing every pair, 50 million of them, would take sixteen.
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].dirs.len(), COPIES);
    let grew = best[0].as_secs_f64() / best[1].as_secs_f64().max(1e-6);
    assert!(grew < 8.0, "4x the folders took {grew:.1}x as long ({best:?})");
}

#[test]
fn a_group_of_folders_whose_files_are_clones_frees_nothing_and_says_clones_and_a_plain_copy_beside_them_counts() {
    // Arrange: x, y and z each hold one file of 2 MiB, the same contents;
    // x's and y's are clones, one stored copy of the bytes, and z's is a
    // copy of its own, as the file pass found them.
    const BIG: u64 = 2 << 20;
    let (tree, dirs) = folders_of(&[("x", &[BIG]), ("y", &[BIG]), ("z", &[BIG])]);
    let hash = blake3::hash(b"the build");
    let mut hashes = folders::Hashes::default();
    for &d in &dirs {
        hashes.insert(d, b"f0".to_vec(), hash);
    }
    let member = |d: DirId, data: (u64, u64)| Candidate {
        dir: d,
        data: Some(data),
        ..candidate("f0", BIG)
    };
    let group = |members: Vec<Candidate>| Group {
        size: BIG,
        hash,
        members,
    };
    let clones = group(vec![member(dirs[0], (7, 1)), member(dirs[1], (7, 1))]);
    let and_a_copy = group(vec![
        member(dirs[0], (7, 1)),
        member(dirs[1], (7, 1)),
        member(dirs[2], (7, 2)),
    ]);
    let weigh = |dirs: &[DirId], files: &Group| {
        let stored = StoredAs::of([files]);
        let groups = folders::folder_groups(&tree, dirs, &hashes, false, &stored);
        let copies = groups[0].copies(&tree, &stored);
        (
            groups.len(),
            Held::new(&tree, &groups).folders(&copies),
            crate::clones(&copies),
        )
    };

    // Act
    let of_clones = weigh(&dirs[..2], &clones);
    let with_copy = weigh(&dirs, &and_a_copy);

    // Assert: the clones' group is kept, freeing nothing, as clones; with
    // the plain copy beside them, that copy's bytes are what it frees.
    assert_eq!(of_clones, (1, 0, true));
    assert_eq!(with_copy, (1, BIG, false));
}

/// How long replacing small copies with clones takes a pair: one pair at a
/// time on one thread, each pair's intent written down alone, as the
/// interface did before 11 Dec; and as it does now, eight threads each
/// writing down a batch of 64 intents at once.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "a measurement: cargo test --release -p tss-duplicates replacing_speed -- --ignored --nocapture"]
fn replacing_speed() {
    use crate::replace::{How, Replacer};
    // One alone waits for its own look at who has it open; together, they
    // share them.
    const ALONE: usize = 20;
    const PAIRS: usize = 4_000;
    let dir = tempfile::tempdir().expect("a temporary folder");
    let make = |round: &str, count: usize| -> Vec<(Candidate, Candidate)> {
        let (orig, copies) = (dir.path().join(round).join("orig"), dir.path().join(round).join("copy"));
        std::fs::create_dir_all(&orig).expect("a folder");
        std::fs::create_dir_all(&copies).expect("a folder");
        (0..count)
            .map(|i| {
                let bytes = format!("file {i} ").repeat(400).into_bytes();
                let at = |d: &Path| {
                    let path = d.join(format!("f{i}"));
                    std::fs::write(&path, &bytes).expect("a file");
                    let meta = std::fs::metadata(&path).expect("there");
                    Candidate {
                        path,
                        size: meta.len(),
                        mtime: meta.modified().map(tss_os::time::unix_seconds).expect("a time"),
                        ..candidate("f", meta.len())
                    }
                };
                (at(&copies), at(&orig))
            })
            .collect()
    };
    let replacer = |round: &str| {
        Replacer::new(
            tss_delete::Protect::new(None, dir.path(), &[]),
            tss_delete::Journal::at(dir.path().join(format!("{round}.journal"))),
        )
    };

    let pairs = make("alone", ALONE);
    let r = replacer("alone");
    let began = std::time::Instant::now();
    for (copy, original) in &pairs {
        r.replace(copy, original, How::Clone).expect("replaced");
    }
    let alone = began.elapsed();

    let pairs = make("together", PAIRS);
    let r = replacer("together");
    let began = std::time::Instant::now();
    std::thread::scope(|s| {
        for share in pairs.chunks(PAIRS.div_ceil(8)) {
            let r = &r;
            s.spawn(move || {
                for batch in share.chunks(64) {
                    let go_on = std::sync::atomic::AtomicBool::new(false);
                    r.replace_all(batch, How::Clone, &go_on, None, |_, res| res.expect("replaced"));
                }
            });
        }
    });
    let together = began.elapsed();

    let each = |d: std::time::Duration, count: usize| d.as_secs_f64() * 1e3 / count as f64;
    println!(
        "{ALONE} one at a time {:.2} ms each ({alone:.2?}); {PAIRS} batched on eight threads {:.3} ms each ({together:.2?})",
        each(alone, ALONE),
        each(together, PAIRS)
    );
}

/// Reads as [`Disk`] does, but once armed, the first read of the file at
/// `path` from its start fails, once: a read error, as a bad block or a
/// network file system gives one.
struct FailsOnce {
    path: PathBuf,
    armed: std::sync::atomic::AtomicBool,
}

impl Source for FailsOnce {
    /// The file, and whether it is the one to fail.
    type File = (std::fs::File, bool);

    fn open(&self, path: &Path) -> io::Result<Opened<Self::File>> {
        let o = Disk.open(path)?;
        Ok(Opened {
            file: (o.file, path == self.path),
            identity: o.identity,
            len: o.len,
            stamp: o.stamp,
        })
    }

    fn look(&self, path: &Path) -> io::Result<Option<Looked>> {
        Disk.look(path)
    }

    fn read_at(&self, (file, failing): &mut Self::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if *failing && offset == 0 && self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(io::Error::other("a read failed"));
        }
        Disk.read_at(file, offset, buf)
    }

    fn data(&self, (file, _): &Self::File, identity: Identity) -> Option<(u64, u64)> {
        Disk.data(file, identity)
    }

    fn data_at(&self, path: &Path, identity: Identity, len: u64) -> Option<io::Result<Option<(u64, u64)>>> {
        Disk.data_at(path, identity, len)
    }
}

#[test]
fn a_read_failing_once_as_a_file_is_caught_up_while_reading_ahead_leaves_no_wrong_hash() {
    // Arrange: c1, c2 and d hold the same 3 MiB. c1 and c2 were each
    // searched before beside e, which differs from them in their fourth
    // block (448 to 960 KiB), so the cache knows their first four blocks'
    // hashes and not their whole. Searched with d, both are read from
    // their start once that runs out, at the fifth block, the first read
    // ahead: c2 while c1's block is read, and c2's first read fails.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let size: usize = 3 << 20;
    let same: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    let mut other = same.clone();
    other[500 << 10] ^= 1;
    let file = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).expect("a file");
        path
    };
    let (c1, c2, d, e) = (
        file("c1", &same),
        file("c2", &same),
        file("d", &same),
        file("e", &other),
    );
    let source = FailsOnce {
        path: c2.clone(),
        armed: std::sync::atomic::AtomicBool::new(false),
    };
    let cache = HashCache::at(dir.path().join("hashes.bin"));
    let search = |paths: &[&PathBuf]| {
        let candidates = paths
            .iter()
            .map(|p| Candidate {
                path: p.to_path_buf(),
                name: p.file_name().expect("a name").as_encoded_bytes().to_vec(),
                size: size as u64,
                allocated: size as u64,
                ..candidate("x", 0)
            })
            .collect();
        let found = lockstep(
            &source,
            candidates,
            &mut Vec::new(),
            &AtomicU64::new(0),
            &|| true,
            Some(&cache),
            Compare::default(),
        );
        let sizes: Vec<usize> = found.groups.iter().map(|g| g.members.len()).collect();
        (sizes, found.failed.len())
    };
    for c in [&c1, &c2] {
        assert_eq!(search(&[c, &e]), (vec![], 0), "e differs from them");
    }

    // Act
    source.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    let together = search(&[&c1, &c2, &d]);
    let failed_once = !source.armed.load(std::sync::atomic::Ordering::SeqCst);
    let again = search(&[&c2, &d]);

    // Assert: the three found alike, the read failing once notwithstanding,
    // none given up on; and what was learned of c2 then, its own, so it is
    // found alike again.
    assert!(failed_once, "the read failed");
    assert_eq!(together, (vec![3], 0));
    assert_eq!(again, (vec![2], 0));
}
