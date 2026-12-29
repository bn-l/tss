//! Replacing a copy while the world goes on: programs with it open, files
//! mapped, other names, and what a file carries besides its bytes. What is
//! checked is what is on disk after, whatever tss said it did.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::AtomicBool;

use super::replacing::{left, pair, replacer, seen};
use crate::Candidate;
use crate::replace::{self, Ended, How, Moment, Refused};

const SAVED: &[u8] = b"SAVED BY A PROGRAM";

/// Linux makes a clone in place, the kernel comparing: the copy stays the
/// file it was, so nothing here can part a program from it.
fn in_place(how: How) -> bool {
    cfg!(target_os = "linux") && how == How::Clone
}

/// Whether this disk clones at all, asked of `result`.
fn no_clones(result: &Result<(), Refused>) -> bool {
    matches!(result, Err(Refused::NoClones))
}

fn holds_at(path: &Path, at: u64, bytes: &[u8]) -> bool {
    let mut got = vec![0; bytes.len()];
    File::open(path)
        .and_then(|f| f.read_exact_at(&mut got, at))
        .is_ok_and(|()| got == bytes)
}

fn inode(path: &Path) -> u64 {
    fs::symlink_metadata(path).expect("there").ino()
}

/// Another program holding a file: told to by a line, it writes [`SAVED`]
/// at byte 100, then says so.
struct Program {
    child: Child,
    tell: ChildStdin,
    said: std::io::Lines<BufReader<std::process::ChildStdout>>,
}

impl Program {
    /// Holds `path` mapped shared and writable, its descriptor closed, or,
    /// `mapped` false, open for writing.
    fn holding(path: &Path, mapped: bool) -> Program {
        let script = r#"
import mmap, os, sys
path, mapped = sys.argv[1], sys.argv[2] == "map"
fd = os.open(path, os.O_RDWR)
if mapped:
    held = mmap.mmap(fd, 0)
    os.close(fd)
print("ready", flush=True)
for _ in sys.stdin:
    if mapped: held[100:118] = b"SAVED BY A PROGRAM"
    else: os.pwrite(fd, b"SAVED BY A PROGRAM", 100)
    print("saved", flush=True)
"#;
        let mut child = Command::new("python3")
            .args(["-c", script])
            .arg(path)
            .arg(if mapped { "map" } else { "open" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("python3, to play another program");
        let tell = child.stdin.take().expect("its input");
        let said = BufReader::new(child.stdout.take().expect("its output")).lines();
        let mut program = Program { child, tell, said };
        assert_eq!(program.hears(), "ready");
        program
    }

    fn hears(&mut self) -> String {
        self.said.next().expect("it goes on").expect("a line")
    }

    fn saves(&mut self) {
        self.tell.write_all(b"save\n").expect("told");
        assert_eq!(self.hears(), "saved");
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn what_a_program_with_the_copy_open_or_mapped_saves_after_is_at_the_copys_path() {
    for how in [How::Clone, How::Link] {
        for mapped in [false, true] {
            // Arrange
            let dir = tempfile::tempdir().expect("a temporary folder");
            let (original, copy) = pair(dir.path());
            let mut program = Program::holding(&copy.path, mapped);

            // Act: replaced, or not; then the program saves.
            let result = replacer(dir.path()).replace(&copy, &original, how);
            program.saves();

            // Assert
            let case = format!("{how:?}, mapped {mapped}: {result:?}");
            assert!(holds_at(&copy.path, 100, SAVED), "{case}: its save is lost");
            assert!(
                !holds_at(&original.path, 100, SAVED),
                "{case}: its save went to the original"
            );
            assert!(in_place(how) || result.is_err(), "{case}");
            assert_eq!(left(dir.path()), ["copy", "original"], "{case}");
        }
    }
}

#[test]
fn a_program_that_opens_the_copy_just_before_it_is_replaced_still_saves_to_the_copys_path() {
    for how in [How::Clone, How::Link] {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (original, copy) = pair(dir.path());
        let mut opened = None;

        // Act: opened once the two are compared; saved to once tss is done.
        let path = copy.path.clone();
        let result = replacer(dir.path()).replace_with_hook(&copy, &original, how, || {
            opened = OpenOptions::new().write(true).open(&path).ok();
        });
        if let Some(file) = &opened {
            file.write_all_at(SAVED, 100).expect("saved");
        }

        // Assert
        assert!(
            in_place(how) || opened.is_some(),
            "{how:?}: never got to act: {result:?}"
        );
        assert!(
            opened.is_none() || holds_at(&copy.path, 100, SAVED),
            "{how:?}: {result:?}: its save is lost"
        );
        assert_eq!(left(dir.path()), ["copy", "original"], "{how:?}");
    }
}

#[test]
fn what_a_program_saves_to_the_new_clone_as_the_old_copy_is_put_back_is_never_lost() {
    for saved_after in [false, true] {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (original, copy) = pair(dir.path());
        let open = || OpenOptions::new().write(true).open(&copy.path).expect("open");
        let save = |file: &File| file.write_all_at(SAVED, 100).expect("saved");
        let (mut holds_it, mut opened) = (None, None);

        // Act: one program opens the copy just before it is replaced, so
        // it is put back; as it is, another opens the new file there, and
        // saves to it at once, or once tss is done.
        let result = replacer(dir.path()).replace_stepping_in(&copy, &original, How::Clone, |moment| match moment {
            Moment::Swap => holds_it = Some(open()),
            Moment::SwapBack => {
                let file = open();
                if saved_after {
                    opened = Some(file);
                } else {
                    save(&file);
                }
            }
        });
        if in_place(How::Clone) || no_clones(&result) {
            return;
        }
        opened.iter().for_each(save);

        // Assert
        let case = format!("saved after {saved_after}: {result:?}");
        assert!(holds_it.is_some() && matches!(result, Err(Refused::InUse)), "{case}");
        assert!(holds_at(&copy.path, 100, SAVED), "{case}: its save is lost");
        assert!(!holds_at(&original.path, 100, SAVED), "{case}");
    }
}

#[test]
fn why_a_copy_wasnt_replaced_is_logged_without_naming_it() {
    // Arrange: refusals whose words name a file, and others.
    let refused = [
        Refused::Changed("/home/me/secret".into()),
        Refused::Failed(std::io::Error::other("can't read /home/me/secret")),
        Refused::Failed(std::io::Error::from_raw_os_error(13)),
        Refused::InUse,
        Refused::NoClones,
    ];

    // Act
    let logged = refused.each_ref().map(Refused::logged);

    // Assert
    assert!(!logged.iter().any(|l| l.contains("secret")), "{logged:?}");
    assert!(logged[2].contains("os error 13"), "{logged:?}");
    assert_eq!(logged[3], Refused::InUse.to_string());
}

#[test]
fn an_edit_through_a_map_at_any_moment_never_costs_the_copy_its_own_bytes() {
    for how in [How::Clone, How::Link] {
        for (edited, late) in [("original", false), ("original", true), ("copy", false), ("copy", true)] {
            // Arrange
            let dir = tempfile::tempdir().expect("a temporary folder");
            let (original, copy) = pair(dir.path());
            let own = fs::read(&copy.path).expect("the copy");
            let mut program = Program::holding(&dir.path().join(edited), true);
            let pairs = [(copy.clone(), original.clone())];

            // Act: edited as the pair's turn comes, or once it is compared.
            let mut results = Vec::new();
            if late {
                results.push(replacer(dir.path()).replace_with_hook(&copy, &original, how, || program.saves()));
            } else {
                replacer(dir.path()).replace_all(
                    &pairs,
                    how,
                    &AtomicBool::new(false),
                    Some(&mut || program.saves()),
                    |_, r| results.push(r),
                );
            }
            // Refused before its turn, it never got to: it does now.
            if edited == "copy" {
                program.saves();
            }
            drop(program);

            // Assert: the copy has its own bytes, and its own edit.
            let case = format!("{how:?}, {edited} edited, late {late}: {results:?}");
            let now = fs::read(&copy.path).expect("the copy");
            let mut with_edit = own.clone();
            with_edit[100..100 + SAVED.len()].copy_from_slice(SAVED);
            let expected = if edited == "copy" { with_edit } else { own };
            assert!(now == expected, "{case}: not the bytes it should hold");
            assert_eq!(left(dir.path()), ["copy", "original"], "{case}");
        }
    }
}

#[test]
fn a_copy_with_another_name_stays_one_file_with_it_alone_and_in_a_batch_with_both() {
    for how in [How::Clone, How::Link] {
        // Arrange: the copy and the original each with a second name.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (original, copy) = pair(dir.path());
        let (copy2, original2) = (dir.path().join("copy2"), dir.path().join("original2"));
        fs::hard_link(&copy.path, &copy2).expect("another name");
        fs::hard_link(&original.path, &original2).expect("another name");
        let before = fs::read(&copy.path).expect("the copy");
        let pairs = [
            (seen(&copy.path), seen(&original.path)),
            (seen(&copy2), seen(&original2)),
        ];

        // Act
        let mut results = Vec::new();
        replacer(dir.path()).replace_all(&pairs, how, &AtomicBool::new(false), None, |_, r| results.push(r));
        if results.iter().any(no_clones) {
            continue;
        }
        fs::write(&copy2, SAVED).expect("written through its other name");

        // Assert: written through one name, read through the other.
        assert_eq!(inode(&copy.path), inode(&copy2), "{how:?}: {results:?}");
        assert_eq!(fs::read(&copy.path).expect("the copy"), SAVED, "{how:?}");
        assert_eq!(fs::read(&original.path).expect("the original"), before, "{how:?}");
        // Refused saying why, never "changed" for what tss itself did.
        if !in_place(how) {
            assert!(
                results.iter().all(|r| matches!(r, Err(Refused::OtherNames))),
                "{results:?}"
            );
        }
    }
}

/// `n` files of `len` bytes and a copy of each, `o0` and `c0` on, each with
/// bytes of its own at its start and holes after.
fn pairs_of(dir: &Path, n: usize, len: u64) -> Vec<(Candidate, Candidate)> {
    (0..n)
        .map(|i| {
            let [copy, original] = ["c", "o"].map(|kind| {
                let path = dir.join(format!("{kind}{len}-{i}"));
                let mut file = File::create(&path).expect("a file");
                file.write_all(format!("file {i} of {len}").as_bytes())
                    .expect("written");
                file.set_len(len).expect("grown");
                seen(&path)
            });
            (copy, original)
        })
        .collect()
}

#[test]
fn whoever_waits_before_a_pair_is_told_first_what_came_of_every_one_before() {
    for how in [How::Clone, How::Link] {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let pairs = pairs_of(dir.path(), 4, 100_000);
        let told = std::cell::Cell::new(0);
        let mut told_at_each = Vec::new();

        // Act
        let mut results = Vec::new();
        replacer(dir.path()).replace_all(
            &pairs,
            how,
            &AtomicBool::new(false),
            Some(&mut || told_at_each.push(told.get())),
            |_, r| {
                told.set(told.get() + 1);
                results.push(r);
            },
        );

        // Assert: Linux clones in place, before anybody waits.
        assert_eq!(results.len(), 4, "{how:?}");
        if !in_place(how) && !results.iter().any(no_clones) {
            assert!(results.iter().all(Result::is_ok), "{how:?}: {results:?}");
            assert_eq!(told_at_each, [0, 1, 2, 3], "{how:?}");
        }
    }
}

#[test]
fn a_copy_replaced_is_looked_at_a_last_time_before_a_big_one_after_it_is_begun_not_once_that_is_done() {
    // Arrange: a small copy, then one that takes a while to compare.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let mut pairs = pairs_of(dir.path(), 1, 100_000);
    pairs.extend(pairs_of(dir.path(), 1, 200 << 20));
    let big = pairs[1].0.path.clone();
    let was = inode(&big);

    // Act
    let mut told = Vec::new();
    replacer(dir.path()).replace_all(&pairs, How::Link, &AtomicBool::new(false), None, |i, r| {
        told.push((i, r.is_ok(), inode(&big) == was));
    });

    // Assert: told of the small one while the big one was still untouched.
    assert_eq!(told, [(0, true, true), (1, true, false)]);
}

#[test]
fn a_file_another_program_puts_at_the_copys_path_before_the_last_look_is_never_removed() {
    for how in [How::Clone, How::Link] {
        if in_place(how) {
            continue;
        }
        // Arrange: a small copy, then one that takes a while to compare: the
        // last look at the first comes after it.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let mut pairs = pairs_of(dir.path(), 1, 100_000);
        pairs.extend(pairs_of(dir.path(), 1, 60 << 20));
        let copy = pairs[0].0.path.clone();
        let (was, own) = (inode(&copy), fs::read(&copy).expect("the copy"));
        let theirs = dir.path().join("theirs");
        fs::write(&theirs, b"another program's new file").expect("a file");

        // Act: once the copy is replaced, a program that had it open saves
        // to it, and another puts a file of its own at its path, as an
        // editor saves.
        let folder = dir.path().to_owned();
        let at = copy.clone();
        let others = std::thread::spawn(move || {
            let began = std::time::Instant::now();
            while began.elapsed().as_secs() < 20 {
                if fs::symlink_metadata(&at).is_ok_and(|m| m.ino() != was) {
                    let old = fs::read_dir(&folder)
                        .expect("the folder")
                        .flatten()
                        .map(|e| e.path())
                        .find(|p| fs::symlink_metadata(p).is_ok_and(|m| m.ino() == was));
                    let saved = old.is_some_and(|old| {
                        let file = OpenOptions::new().write(true).open(old).expect("the old copy");
                        file.write_all_at(SAVED, 100).is_ok()
                    });
                    fs::rename(&theirs, &at).expect("put in its place");
                    return saved;
                }
            }
            false
        });
        let mut results = Vec::new();
        replacer(dir.path()).replace_all(&pairs, how, &AtomicBool::new(false), None, |i, r| results.push((i, r)));
        let saved = others.join().expect("the other programs");

        // Assert: both files are there, theirs at the path, and what the
        // copy held kept beside it, its save too.
        assert!(saved, "{how:?}: the save came too late to test anything: {results:?}");
        assert!(matches!(&results[0], (0, Err(_))), "{how:?}: {results:?}");
        assert_eq!(
            fs::read(&copy).expect("a file at the path"),
            b"another program's new file",
            "{how:?}"
        );
        let mut with_save = own;
        with_save[100..100 + SAVED.len()].copy_from_slice(SAVED);
        let kept = replace::recover(&dir.path().join("journal.jsonl")).expect("the journal");
        let Some(Ended::Kept(kept)) = kept.first().map(|r| &r.ended) else {
            panic!("{how:?}: the old copy isn't kept: {kept:?}");
        };
        assert!(fs::read(kept).expect("the old copy") == with_save, "{how:?}");
    }
}

/// What a file is besides its bytes, as the system's own tools show it.
#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq)]
struct Carried {
    mode_flags_and_list: String,
    attributes: Vec<(std::ffi::OsString, Option<Vec<u8>>)>,
    fork: Vec<u8>,
}

#[cfg(target_os = "macos")]
fn carried(path: &Path) -> Carried {
    let list = Command::new("ls").arg("-leO@").arg(path).output().expect("ls runs");
    Carried {
        mode_flags_and_list: String::from_utf8_lossy(&list.stdout).into_owned(),
        attributes: xattr::list(path)
            .expect("its attributes")
            .filter(|n| n != "com.apple.provenance" && n != "com.apple.ResourceFork")
            .map(|n| (n.clone(), xattr::get(path, &n).expect("read")))
            .collect(),
        fork: fs::read(path.join("..namedfork/rsrc")).unwrap_or_default(),
    }
}

/// Gives `copy` what a user's file may carry: a mode of its own, a tag, a
/// list of who may do what, and a resource fork of 300,000 bytes.
#[cfg(target_os = "macos")]
fn laden(copy: &Path) -> Candidate {
    fs::set_permissions(copy, fs::Permissions::from_mode(0o755)).expect("a mode");
    xattr::set(copy, "com.apple.metadata:_kMDItemUserTags", b"bplist00 red").expect("a tag");
    let fork: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
    fs::write(copy.join("..namedfork/rsrc"), fork).expect("a resource fork");
    let listed = Command::new("chmod")
        .args(["+a", "everyone allow execute"])
        .arg(copy)
        .status()
        .expect("chmod runs");
    assert!(listed.success());
    seen(copy)
}

#[cfg(target_os = "macos")]
#[test]
fn a_clone_carries_all_the_copy_did_its_whole_resource_fork_too() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (original, copy) = pair(dir.path());
    let copy = laden(&copy.path);
    let before = carried(&copy.path);

    // Act
    replacer(dir.path())
        .replace(&copy, &original, How::Clone)
        .expect("replaced");

    // Assert
    let after = carried(&copy.path);
    assert_eq!(before.fork.len(), 300_000);
    assert_eq!(after.fork.len(), before.fork.len(), "its resource fork was cut");
    assert_eq!(after, before);
}

/// A change made to a file by path, for one case of a table.
type Change = fn(&Path);

#[test]
fn a_copy_is_linked_only_to_an_original_that_carries_what_it_does() {
    // Arrange: what one of the two has and the other lacks.
    let on_either: Vec<(&str, Change)> = vec![
        ("may be run", |p| {
            fs::set_permissions(p, fs::Permissions::from_mode(0o755)).expect("a mode");
        }),
        ("an attribute", |p| {
            xattr::set(p, "user.note", b"mine").expect("an attribute");
        }),
        #[cfg(target_os = "macos")]
        ("a resource fork", |p| {
            fs::write(p.join("..namedfork/rsrc"), b"fork").expect("a fork");
        }),
        #[cfg(target_os = "macos")]
        ("a list of who may write it", |p| {
            let done = Command::new("chmod")
                .args(["+a", "everyone allow write"])
                .arg(p)
                .status();
            assert!(done.expect("chmod runs").success());
        }),
        #[cfg(target_os = "macos")]
        ("hidden", |p| {
            assert!(
                Command::new("chflags")
                    .arg("hidden")
                    .arg(p)
                    .status()
                    .expect("runs")
                    .success()
            );
        }),
    ];
    for (what, change) in on_either {
        for changed in ["original", "copy"] {
            let dir = tempfile::tempdir().expect("a temporary folder");
            pair(dir.path());
            change(&dir.path().join(changed));
            let (original, copy) = (seen(&dir.path().join("original")), seen(&dir.path().join("copy")));

            // Act
            let result = replacer(dir.path()).replace(&copy, &original, How::Link);

            // Assert
            assert!(result.is_err(), "the {changed}, {what}: linked");
            assert_ne!(inode(&copy.path), inode(&original.path), "the {changed}, {what}");
            assert_eq!(left(dir.path()), ["copy", "original"]);
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn two_downloads_of_one_file_link_though_the_system_noted_each_on_its_own() {
    // Arrange: as a browser leaves them: when, by what and from where.
    let dir = tempfile::tempdir().expect("a temporary folder");
    pair(dir.path());
    for (name, note) in [("original", "0083;65a1;Safari;AAAA"), ("copy", "0083;65b2;Safari;BBBB")] {
        let path = dir.path().join(name);
        xattr::set(&path, "com.apple.quarantine", note.as_bytes()).expect("a note");
        xattr::set(&path, "com.apple.metadata:kMDItemWhereFroms", note.as_bytes()).expect("a note");
        xattr::set(&path, "com.apple.lastuseddate#PS", note.as_bytes()).expect("a note");
    }
    let (original, copy) = (seen(&dir.path().join("original")), seen(&dir.path().join("copy")));

    // Act
    let result = replacer(dir.path()).replace(&copy, &original, How::Link);

    // Assert
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(inode(&copy.path), inode(&original.path));
}

/// The journal line of a replacement cut off: `copy` as it was, its new
/// file made at `temp`.
fn cut_off(journal: &Path, copy: &Candidate, original: &Candidate, temp: &Path) {
    tss_delete::Journal::at(journal.to_owned())
        .intend(replace::intent(copy, original, temp, How::Link))
        .expect("written");
}

#[test]
fn a_crash_after_the_swap_leaves_the_old_copy_to_go_or_to_be_kept_if_a_program_wrote_to_it_since() {
    for (written, held) in [(false, false), (true, false), (false, true)] {
        // Arrange: the new file swapped in, the old copy under the
        // temporary name; then a program that had it open wrote, or holds
        // it still.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (original, copy) = pair(dir.path());
        let own = fs::read(&copy.path).expect("the copy");
        let journal = dir.path().join("journal.jsonl");
        let temp = replace::beside(&copy.path);
        fs::hard_link(&original.path, &temp).expect("the new file");
        let mut open = OpenOptions::new().write(true).open(&copy.path).ok();
        cut_off(&journal, &copy, &original, &temp);
        assert!(tss_os::fs::swap(&temp, &copy.path).expect("swapped"), "this disk swaps");
        if written {
            open.as_ref().expect("open").write_all_at(SAVED, 100).expect("saved");
        }
        if !held {
            open = None;
        }

        // Act
        let first = replace::recover(&journal).expect("recovered");
        let second = replace::recover(&journal).expect("recovered");
        drop(open);

        // Assert: what the program wrote is somewhere, and said where.
        let kept = written || held;
        let ended = if kept { Ended::Kept(temp.clone()) } else { Ended::Done };
        assert_eq!(first.iter().map(|r| &r.ended).collect::<Vec<_>>(), [&ended]);
        assert_eq!(second, [], "twice changes nothing more");
        assert_eq!(temp.exists(), kept);
        assert!(!written || holds_at(&temp, 100, SAVED));
        assert_eq!(fs::read(&copy.path).expect("the copy"), own);
    }
}

/// A disk of another kind, in a file, there while this is held.
#[cfg(target_os = "macos")]
struct Mounted(PathBuf);

#[cfg(target_os = "macos")]
impl Mounted {
    fn new(dir: &Path, kind: &str) -> Mounted {
        let (image, at) = (dir.join("disk.dmg"), dir.join("disk"));
        let run = |args: &[&std::ffi::OsStr]| {
            let out = Command::new("hdiutil").args(args).output().expect("hdiutil runs");
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        run(&["create", "-size", "16m", "-fs", kind, "-volname", "tss-test"]
            .map(AsRef::as_ref)
            .iter()
            .copied()
            .chain([image.as_os_str()])
            .collect::<Vec<_>>());
        run(&[
            "attach".as_ref(),
            "-nobrowse".as_ref(),
            "-mountpoint".as_ref(),
            at.as_os_str(),
            image.as_os_str(),
        ]);
        Mounted(at)
    }
}

#[cfg(target_os = "macos")]
impl Drop for Mounted {
    fn drop(&mut self) {
        let _ = Command::new("hdiutil").args(["detach", "-force"]).arg(&self.0).output();
    }
}

#[cfg(target_os = "macos")]
#[test]
fn on_a_disk_that_cant_swap_a_copy_is_linked_and_one_a_program_has_open_is_left() {
    // Arrange: HFS+, as many outside disks are.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let disk = Mounted::new(dir.path(), "HFS+");
    let (original, copy) = pair(&disk.0);
    assert!(
        !tss_os::fs::swap(&original.path, &copy.path).expect("asked"),
        "it swaps"
    );
    let mut program = Program::holding(&copy.path, true);

    // Act: a clone; a link while a program has it, and once it has gone.
    let cloned = replacer(dir.path()).replace(&copy, &original, How::Clone);
    let held = replacer(dir.path()).replace(&copy, &original, How::Link);
    program.saves();
    let saved = holds_at(&copy.path, 100, SAVED);
    drop(program);
    fs::copy(&original.path, &copy.path).expect("alike again");
    let cant = replacer(dir.path()).replace(&seen(&copy.path), &original, How::Clone);
    let free = replacer(dir.path()).replace(&seen(&copy.path), &original, How::Link);

    // Assert
    assert!(no_clones(&cant), "{cant:?}");
    assert!(cloned.is_err(), "{cloned:?}");
    assert!(matches!(held, Err(Refused::InUse)), "{held:?}");
    assert!(saved, "its save is lost");
    assert!(free.is_ok(), "{free:?}");
    assert_eq!(inode(&copy.path), inode(&original.path));
}

#[test]
fn recovery_goes_on_past_a_leftover_it_cant_remove_and_tries_that_one_again_next_time() {
    // Arrange: two cut off, the first's leftover in a folder nothing can be
    // removed from.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).expect("a folder");
    let (original, copy) = pair(dir.path());
    let journal = dir.path().join("journal.jsonl");
    let leftovers: [PathBuf; 2] = [locked.join(".copy.tss-1"), dir.path().join(".copy.tss-2")];
    for temp in &leftovers {
        fs::hard_link(&original.path, temp).expect("the new file");
        cut_off(&journal, &copy, &original, temp);
    }
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).expect("locked");
    if File::create(locked.join("probe")).is_ok() {
        eprintln!("skipped: root writes in any folder");
        return;
    }

    // Act
    let _ = replace::recover(&journal);
    let there = leftovers.each_ref().map(|t| t.exists());
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("unlocked");
    let _ = replace::recover(&journal);
    let after = leftovers.each_ref().map(|t| t.exists());

    // Assert
    assert_eq!(there, [true, false], "the second waited on the first");
    assert_eq!(after, [false, false], "the first was forgotten");
}

/// What `dir` takes on disk, each file once however many names it has.
fn du(dir: &Path) -> u64 {
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![dir.to_owned()];
    let mut sum = 0;
    while let Some(at) = stack.pop() {
        let meta = fs::symlink_metadata(&at).expect("there");
        if meta.is_dir() {
            stack.extend(
                fs::read_dir(&at)
                    .expect("a folder")
                    .map(|e| e.expect("an entry").path()),
            );
        } else if seen.insert(meta.ino()) {
            sum += meta.blocks() * 512;
        }
    }
    sum
}

#[test]
fn what_removing_the_copies_is_said_to_free_is_what_it_frees_whichever_of_them_have_other_names() {
    // Arrange: groups of copies, the oldest first, each a file with as many
    // names; the names of one file in folders apart, as backups keep them.
    for names in [&[1, 1][..], &[1, 2], &[2, 1], &[2, 2], &[1, 2, 1], &[3, 1, 1]] {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        let bytes: Vec<u8> = (0..2u32 << 20).map(|i| (i % 249) as u8).collect();
        for (i, &count) in names.iter().enumerate() {
            let first = root.join(format!("d{i}-0/film"));
            for n in 0..count {
                let path = root.join(format!("d{i}-{n}/film"));
                fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
                // Folders that differ, so it is the files that are copies.
                fs::write(path.with_file_name("own"), format!("{i} {n}")).expect("a file");
                if n == 0 {
                    fs::write(&path, &bytes).expect("a file");
                } else {
                    fs::hard_link(&first, &path).expect("another name");
                }
            }
            let then = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400 * (9 - i as u64));
            tss_os::fs::set_modified(&first, then).expect("its age");
        }
        let scan = tss_scan::Scan::new(super::native(), root.clone(), tss_scan::ScanOptions::default());
        let mut engine = tss_ingest::Engine::new(&tss_scan::names::to_bytes(root.as_os_str()), tss_ingest::Keep::Tree);
        tss_fakefs::run_scan(&scan, 1, 1, |m| engine.apply(m));
        engine.wait_sorted();
        let mut finder =
            crate::Finder::start(std::sync::Arc::new(crate::Disk), 2, crate::Reading::default()).expect("readers");
        let tree = engine.tree().expect("a tree");
        let before = du(&root);

        // Act: found, and every copy that may go removed.
        let report = crate::find(tree, tss_tree::DirId::ROOT, 1 << 20, false, &mut finder);
        let mut said = 0;
        for g in &report.files {
            said += g.waste();
            for i in crate::Choosing::default().choose(&g.members, false).removable {
                fs::remove_file(&g.members[i].path).expect("removed");
            }
        }

        // Assert
        assert_eq!(
            said,
            before - du(&root),
            "files with {names:?} names: {:?}",
            report.files
        );
        let plain = names.iter().filter(|&&n| n == 1).count();
        assert_eq!(
            said > 0,
            plain > 0 && names.len() > 1,
            "{names:?}: what could be freed is offered"
        );
    }
}
