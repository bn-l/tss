use std::fs;

use super::*;

/// A folder for a test, with `doomed.txt` and folder `stuff` in it, and a
/// stand-in Trash beside them.
struct Setup {
    dir: tempfile::TempDir,
}

impl Setup {
    fn new() -> Setup {
        let dir = tempfile::tempdir().expect("a temporary folder");
        fs::create_dir_all(dir.path().join("scan/stuff/inner")).expect("folders");
        fs::write(dir.path().join("scan/doomed.txt"), b"twelve bytes").expect("a file");
        fs::write(dir.path().join("scan/stuff/inner/x"), b"x").expect("a file");
        Setup { dir }
    }

    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }

    fn deleter(&self) -> Deleter {
        Deleter::new(
            Mode::Folder(self.path("trash")),
            Protect::new(Some(&self.path("home")), &self.path("scan"), &[]),
            Journal::at(self.path("journal.jsonl")),
        )
    }

    /// What the scan would have recorded of `p`, as it is now.
    fn seen(&self, p: &str) -> Target {
        seen_at(self.path(p))
    }
}

/// What the scan would have recorded of `path`, as it is now.
fn seen_at(path: PathBuf) -> Target {
    let meta = fs::symlink_metadata(&path).expect("there");
    let expect = if meta.is_dir() {
        Expect::Dir {
            inode: tss_os::identity::from_path_nofollow(&path).map_or(0, |id| fold_inode(id.inode)),
        }
    } else {
        Expect::File {
            kind: Kind::File,
            size: meta.len(),
            mtime: meta.modified().map(tss_os::time::unix_seconds).expect("a time"),
        }
    };
    Target::new(path, expect)
}

#[test]
fn an_unchanged_file_and_folder_go_to_the_trash_and_the_journal_ends_empty_of_intents() {
    // Arrange
    let s = Setup::new();
    let d = s.deleter();
    let (file, folder) = (s.seen("scan/doomed.txt"), s.seen("scan/stuff"));

    // Act
    let results = (d.delete(&file), d.delete(&folder));

    // Assert
    assert_eq!(results, (Ok(()), Ok(())));
    assert!(!s.path("scan/doomed.txt").exists() && !s.path("scan/stuff").exists());
    assert!(s.path("trash/doomed.txt").exists() && s.path("trash/stuff/inner/x").exists());
    assert!(
        Journal::at(s.path("journal.jsonl"))
            .interrupted()
            .expect("readable")
            .is_empty()
    );
}

#[test]
fn a_file_changed_since_the_scan_is_refused_and_left_alone() {
    // Arrange: the scan saw it; then it grew.
    let s = Setup::new();
    let seen = s.seen("scan/doomed.txt");
    fs::write(&seen.path, b"twelve bytes and more").expect("it changes");

    // Act
    let result = s.deleter().delete(&seen);

    // Assert
    assert_eq!(result, Err(Refused::Changed("its length changed")));
    assert!(seen.path.exists());
}

#[cfg(unix)]
#[test]
fn a_folder_replaced_by_another_of_its_name_is_refused() {
    // Arrange: the scan saw `stuff`; then another folder took its name.
    let s = Setup::new();
    let seen = s.seen("scan/stuff");
    fs::rename(s.path("scan/stuff"), s.path("scan/was-stuff")).expect("moved away");
    fs::create_dir(s.path("scan/stuff")).expect("a new one");

    // Act
    let result = s.deleter().delete(&seen);

    // Assert
    assert_eq!(result, Err(Refused::Changed("another folder has its name")));
    assert!(s.path("scan/stuff").exists());
}

#[test]
fn protected_paths_are_refused_whatever_is_asked() {
    // Arrange
    let s = Setup::new();
    fs::create_dir_all(s.path("home/.ssh")).expect("a home folder");
    fs::write(s.path("home/.ssh/id_ed25519"), b"key").expect("a key");
    let protect = Protect::new(Some(&s.path("home")), &s.path("scan"), &[s.path("scan/stuff")]);

    // Act
    let refused: Vec<Option<&str>> = [
        "home",
        "home/.ssh/id_ed25519",
        "home/.cargo/bin/tss",
        "home/.docker/config.json",
        "scan",
        "scan/stuff/inner/x",
        "scan/doomed.txt",
    ]
    .iter()
    .map(|p| protect.refuses(&s.path(p)))
    .collect();

    // Assert
    assert_eq!(
        refused,
        [
            Some("it is your home folder"),
            Some("it holds credentials"),
            Some("it holds installed programs"),
            Some("it holds credentials"),
            Some("it is the folder being scanned"),
            Some("the config file protects it"),
            None,
        ]
    );
    if cfg!(windows) {
        assert_eq!(protect.refuses(Path::new("/")), Some("it is the top of the drive"));
        assert!(protect.refuses(Path::new(r"C:\Windows\System32\cmd.exe")).is_some());
    } else {
        assert_eq!(protect.refuses(Path::new("/")), Some("it is the top of the disk"));
        assert!(protect.refuses(Path::new("/usr/bin/ls")).is_some());
    }
}

#[test]
fn an_interrupted_deletion_is_finished_if_unchanged_and_reported_if_not_and_twice_changes_nothing() {
    // Arrange: two intents written, as before a crash; one item changes
    // afterwards.
    let s = Setup::new();
    let journal = Journal::at(s.path("journal.jsonl"));
    let mode = Mode::Folder(s.path("trash"));
    let (file, folder) = (s.seen("scan/doomed.txt"), s.seen("scan/stuff"));
    journal.intend(journal::deleting(&file, &mode)).expect("written");
    journal.intend(journal::deleting(&folder, &mode)).expect("written");
    fs::write(s.path("scan/stuff/new"), b"since").expect("the folder changes inside");
    fs::write(&file.path, b"longer than twelve bytes").expect("the file changes");
    let protect = Protect::new(None, &s.path("scan"), &[]);
    // The run that wrote them has ended, as a crash ends it.
    drop(journal);

    // Act
    let first = recover(&s.path("journal.jsonl"), &protect).expect("recovered");
    let second = recover(&s.path("journal.jsonl"), &protect).expect("recovered again");

    // Assert: the folder is the same folder, so it went; the file changed.
    let results: Vec<_> = first
        .iter()
        .map(|r| (r.target.path.clone(), r.result.clone()))
        .collect();
    assert_eq!(
        results,
        [
            (file.path.clone(), Err(Refused::Changed("its length changed"))),
            (folder.path.clone(), Ok(())),
        ]
    );
    assert!(file.path.exists() && !folder.path.exists());
    assert!(second.is_empty());
}

#[test]
fn a_journal_whose_last_line_a_crash_cut_off_still_keeps_every_record_written_after_it() {
    // Arrange: an intent written, then the start of another cut off by a
    // crash, no newline after it; then the next run calls the first off,
    // and asks to delete the other file.
    let s = Setup::new();
    let path = s.path("journal.jsonl");
    let journal = Journal::at(path.clone());
    let mode = Mode::Folder(s.path("trash"));
    let file = s.seen("scan/doomed.txt");
    let id = journal.intend(journal::deleting(&file, &mode)).expect("written");
    let mut f = fs::OpenOptions::new().append(true).open(&path).expect("the journal");
    std::io::Write::write_all(&mut f, br#"{"intent":12,"path":"/some"#).expect("a torn line");
    drop(f);
    let protect = Protect::new(None, &s.path("scan"), &[]);

    // Act
    journal.cancelled(&[id]).expect("written");
    let left = journal.interrupted().expect("read");
    let recovered = recover(&path, &protect).expect("recovered");

    // Assert: the call-off kept, so recovery leaves the file alone.
    assert!(left.is_empty(), "called off, yet unfinished: {left:?}");
    assert!(recovered.is_empty(), "{recovered:?}");
    assert_eq!(fs::read(&file.path).expect("still there"), b"twelve bytes");
}

#[cfg(unix)]
#[test]
fn with_its_journal_unwritable_nothing_is_deleted_and_each_item_says_why() {
    use std::os::unix::fs::PermissionsExt;
    // Root may write anywhere: nothing to see.
    if tss_os::user::uid() == 0 {
        return;
    }

    // Arrange: the journal's folder made read-only.
    let s = Setup::new();
    fs::create_dir_all(s.path("state")).expect("a folder");
    fs::set_permissions(s.path("state"), fs::Permissions::from_mode(0o500)).expect("read-only");
    let deleter = Deleter::new(
        Mode::Folder(s.path("trash")),
        Protect::new(None, &s.path("scan"), &[]),
        Journal::at(s.path("state/journal.jsonl")),
    );
    let asked = [
        (s.seen("scan/doomed.txt"), Way::Trash),
        (s.seen("scan/stuff"), Way::ForGood),
    ];

    // Act
    let mut results = Vec::new();
    deleter.delete_all(&asked, &Progress::default(), || {}, |i, r| results.push((i, r)));
    fs::set_permissions(s.path("state"), fs::Permissions::from_mode(0o700)).expect("writable");

    // Assert
    assert_eq!(results.len(), 2, "{results:?}");
    assert!(
        results.iter().all(|(_, r)| matches!(r, Err(Refused::Failed(_)))),
        "{results:?}"
    );
    assert!(s.path("scan/doomed.txt").exists() && s.path("scan/stuff/inner/x").exists());
}

#[test]
fn two_runs_of_tss_deleting_the_same_items_at_once_each_item_goes_once_and_nothing_is_left_unfinished() {
    // Arrange: 40 files; two deleters sharing the journal and the Trash,
    // as two runs of tss do, each asked for all of them, in turn opposite
    // orders.
    let s = Setup::new();
    for i in 0..40 {
        fs::write(s.path(&format!("scan/f{i:02}")), format!("file {i}")).expect("a file");
    }
    let targets: Vec<(Target, Way)> = (0..40)
        .map(|i| (s.seen(&format!("scan/f{i:02}")), Way::Trash))
        .collect();
    let reversed: Vec<(Target, Way)> = targets.iter().rev().cloned().collect();

    // Act
    let run = |asked: &[(Target, Way)]| {
        let mut results = Vec::new();
        s.deleter()
            .delete_all(asked, &Progress::default(), || {}, |i, r| results.push((i, r)));
        results
    };
    let (one, two) = std::thread::scope(|scope| {
        let one = scope.spawn(|| run(&targets));
        let two = scope.spawn(|| run(&reversed));
        (one.join().expect("ran"), two.join().expect("ran"))
    });

    // Assert: every file in the Trash once, whole; each said gone by one run
    // and refused by the other, or by both if a check of one found it gone;
    // the journal with nothing left to finish.
    let mut trashed: Vec<String> = fs::read_dir(s.path("trash"))
        .expect("the Trash")
        .map(|e| fs::read_to_string(e.expect("an entry").path()).expect("a file"))
        .collect();
    trashed.sort();
    let want: Vec<String> = (0..40).map(|i| format!("file {i}")).collect();
    let mut want_sorted = want.clone();
    want_sorted.sort();
    assert_eq!(trashed, want_sorted);
    let gone = one.iter().chain(&two).filter(|(_, r)| r.is_ok()).count();
    assert_eq!(gone, 40, "{one:?} {two:?}");
    assert!(
        Journal::at(s.path("journal.jsonl"))
            .interrupted()
            .expect("read")
            .is_empty()
    );
}

#[test]
fn items_of_the_longest_name_a_folder_allows_go_to_the_trash_beside_each_other_none_lost() {
    // Arrange: three files of one 255-byte name, in three folders.
    let s = Setup::new();
    let name = "n".repeat(255);
    for d in ["a", "b", "c"] {
        fs::create_dir_all(s.path(&format!("scan/{d}"))).expect("a folder");
        fs::write(s.path(&format!("scan/{d}/{name}")), d).expect("a file");
    }
    let asked: Vec<(Target, Way)> = ["a", "b", "c"]
        .iter()
        .map(|d| (s.seen(&format!("scan/{d}/{name}")), Way::Trash))
        .collect();

    // Act
    let mut results = Vec::new();
    s.deleter()
        .delete_all(&asked, &Progress::default(), || {}, |i, r| results.push((i, r)));

    // Assert
    assert!(results.iter().all(|(_, r)| r.is_ok()), "{results:?}");
    let mut held: Vec<String> = fs::read_dir(s.path("trash"))
        .expect("the Trash")
        .map(|e| fs::read_to_string(e.expect("an entry").path()).expect("a file"))
        .collect();
    held.sort();
    assert_eq!(held, ["a", "b", "c"]);
}

#[test]
fn protect_refuses_ancestors_of_protected_folders() {
    // Arrange
    let s = Setup::new();
    let protect = Protect::new(Some(&s.path("home")), &s.path("scan"), &[s.path("docs/taxes")]);

    // Act & Assert: each system's own folders, and one the config names.
    assert!(
        protect.refuses(&s.path("home/.cargo")).is_some(),
        "~/.cargo contains ~/.cargo/bin"
    );
    if cfg!(windows) {
        assert!(protect.refuses(Path::new(r"C:\")).is_some(), r"C:\ contains C:\Windows");
    } else {
        assert!(
            protect.refuses(&s.path("home/Library")).is_some(),
            "~/Library contains Keychains / Mobile Documents / CloudStorage"
        );
        assert!(
            protect.refuses(Path::new("/usr")).is_some(),
            "/usr contains /usr/bin and /usr/lib"
        );
        assert!(
            protect.refuses(Path::new("/private")).is_some(),
            "/private contains /private/etc"
        );
    }
    assert!(
        protect.refuses(&s.path("docs")).is_some(),
        "docs contains config-protected docs/taxes"
    );
}

#[cfg(unix)]
#[test]
fn protect_refuses_symlink_trailing_slash_dotdot_and_symlinked_protected_tree() {
    use std::os::unix::fs::symlink;

    // Arrange
    let s = Setup::new();
    fs::create_dir_all(s.path("real_ssh")).expect("real_ssh");
    fs::write(s.path("real_ssh/id_ed25519"), b"secret").expect("key");
    fs::create_dir_all(s.path("home")).expect("home");
    symlink(s.path("real_ssh"), s.path("home/.ssh")).expect("symlinked .ssh");
    symlink(s.path("home/.ssh"), s.path("scan/link_to_ssh")).expect("link to ssh");
    fs::create_dir_all(s.path("scan/sub")).expect("sub");
    let protect = Protect::new(Some(&s.path("home")), &s.path("scan"), &[]);

    // Act & Assert
    // Deleting the symlink itself (no trailing slash) is allowed.
    assert!(protect.refuses(&s.path("scan/link_to_ssh")).is_none());
    // Trailing slash follows the symlink to the protected folder: must be refused.
    let mut with_slash = s.path("scan/link_to_ssh").into_os_string();
    with_slash.push("/");
    assert!(
        protect.refuses(Path::new(&with_slash)).is_some(),
        "symlink with trailing slash targets protected folder"
    );
    // Child through symlink must be refused.
    assert!(protect.refuses(&s.path("scan/link_to_ssh/id_ed25519")).is_some());
    // `..` resolving to scan root must be refused.
    assert!(protect.refuses(&s.path("scan/sub/..")).is_some());
    // Real canonical target of a symlinked ~/.ssh must be refused.
    assert!(protect.refuses(&s.path("real_ssh/id_ed25519")).is_some());
}

#[cfg(unix)]
#[test]
fn a_path_leading_out_of_the_folder_a_link_leads_to_is_told_by_where_the_system_finds_it() {
    use std::os::unix::fs::symlink;

    // Arrange: a folder in ~/.ssh with a link to it in the scanned folder:
    // up from the link is ~/.ssh, not the scanned folder.
    let s = Setup::new();
    fs::create_dir_all(s.path("home/.ssh/keys")).expect("folders");
    fs::write(s.path("home/.ssh/id_ed25519"), b"secret").expect("a key");
    symlink(s.path("home/.ssh/keys"), s.path("scan/link")).expect("a link");
    fs::write(s.path("scan/id_ed25519"), b"not one").expect("a file");
    let protect = Protect::new(Some(&s.path("home")), &s.path("scan"), &[]);
    let key = s.path("scan/link/../id_ed25519");
    let gone = s.path("scan/link/../nothing/../id_ed25519");
    let beside = s.path("scan/stuff/../id_ed25519");
    assert_eq!(fs::read(&key).expect("the key"), b"secret");

    // Act
    let refused = [&key, &gone, &beside].map(|p| protect.refuses(p).is_some());
    let deleted = s.deleter().delete(&seen_at(key.clone()));

    // Assert: one through a folder that isn't there is taken as written
    // from the last that is.
    assert_eq!(refused, [true, true, false]);
    assert!(matches!(deleted, Err(Refused::Protected(_))), "{deleted:?}");
    assert_eq!(fs::read(&key).expect("still there"), b"secret");
    assert_eq!(
        journal_path(&key),
        fs::canonicalize(&key).expect("its real path"),
        "the journal names the file that was asked about"
    );
}

#[test]
fn an_item_whose_identity_cant_be_read_any_more_isnt_taken_for_the_one_captured() {
    // Arrange
    let s = Setup::new();
    let target = s.seen("scan/doomed.txt").capture().expect("as seen");
    let exact = target.exact.expect("captured");
    let now = FileIdentity {
        device: exact.device,
        inode: exact.inode,
    };
    let other = FileIdentity {
        inode: exact.inode + 1,
        ..now
    };

    // Act
    let taken = [Some(now), Some(other), None].map(|now| exact.is(now));

    // Assert
    assert_eq!(taken, [true, false, false]);
}

#[cfg(unix)]
#[test]
fn every_protected_folder_is_refused_however_its_path_is_spelt_and_an_ordinary_file_never_is() {
    // Arrange: a home with credentials and a keychain, the scanned folder,
    // a folder the config protects, and a sibling folder to step through.
    let s = Setup::new();
    for d in [
        "home/.ssh",
        "home/.gnupg",
        "home/Library/Keychains",
        "home/sib",
        "scan/sib",
    ] {
        fs::create_dir_all(s.path(d)).expect("a folder");
    }
    fs::write(s.path("home/notes.txt"), b"notes").expect("a file");
    let protect = Protect::new(Some(&s.path("home")), &s.path("scan"), &[s.path("scan/stuff")]);
    let spellings = |p: &Path| -> Vec<PathBuf> {
        let whole = p.to_string_lossy().into_owned();
        let mut out: Vec<String> = ["", "/", "//", "/.", "/./"]
            .iter()
            .map(|end| format!("{whole}{end}"))
            .collect();
        if let (Some(parent), Some(name)) = (p.parent(), p.file_name()) {
            let (parent, name) = (parent.to_string_lossy(), name.to_string_lossy());
            out.extend([
                format!("{parent}//{name}"),
                format!("{parent}/./{name}"),
                format!("{parent}/sib/../{name}"),
                format!("{parent}/{name}/../{name}"),
            ]);
        }
        out.into_iter().map(PathBuf::from).collect()
    };

    // Act
    let protected = [
        "/",
        "/usr",
        "/usr/bin",
        &*s.path("home").to_string_lossy(),
        &*s.path("home/.ssh").to_string_lossy(),
        &*s.path("home/.gnupg").to_string_lossy(),
        &*s.path("home/Library/Keychains").to_string_lossy(),
        &*s.path("scan").to_string_lossy(),
        &*s.path("scan/stuff").to_string_lossy(),
    ]
    .map(|p| spellings(Path::new(p)));
    let ordinary = ["home/notes.txt", "scan/doomed.txt"].map(|p| spellings(&s.path(p)));

    // Assert
    let allowed: Vec<&PathBuf> = protected
        .iter()
        .flatten()
        .filter(|p| protect.refuses(p).is_none())
        .collect();
    assert!(allowed.is_empty(), "protected, yet not refused: {allowed:?}");
    let refused: Vec<(&PathBuf, &str)> = ordinary
        .iter()
        .flatten()
        .filter(|p| !p.ends_with(".") && !p.to_string_lossy().ends_with('/'))
        .filter_map(|p| Some((p, protect.refuses(p)?)))
        .collect();
    assert!(refused.is_empty(), "ordinary, yet refused: {refused:?}");
}

#[cfg(target_os = "macos")]
#[test]
fn protect_is_case_insensitive_and_covers_private_var_tmp_on_macos() {
    // Arrange
    let s = Setup::new();
    let protect = Protect::new(Some(&s.path("home")), &s.path("scan"), &[]);

    // Act & Assert
    assert!(protect.refuses(&s.path("home/.SSH")).is_some());
    assert!(protect.refuses(&s.path("home/.SSH/id_ed25519")).is_some());
    assert!(protect.refuses(Path::new("/private/tmp")).is_some());
    assert!(protect.refuses(Path::new("/private/var")).is_some());
}

#[test]
fn failed_deletion_closes_journal_intent_so_recover_does_not_delete_it() {
    // Arrange: trash destination is a regular file so Mode::Folder fails cleanly.
    let s = Setup::new();
    fs::write(s.path("not-a-dir"), b"blocker").expect("blocker");
    let journal_path = s.path("journal.jsonl");
    let protect = Protect::new(Some(&s.path("home")), &s.path("scan"), &[]);
    let deleter = Deleter::new(
        Mode::Folder(s.path("not-a-dir")),
        protect.clone(),
        Journal::at(journal_path.clone()),
    );
    let file = s.seen("scan/doomed.txt");

    // Act
    let err = deleter.delete(&file).expect_err("must fail");
    assert!(matches!(err, Refused::Failed(_)));
    // Later, blocker is gone and recover runs: the previously failed file MUST NOT be deleted.
    fs::remove_file(s.path("not-a-dir")).expect("remove blocker");
    let recovered = recover(&journal_path, &protect).expect("recover");

    // Assert
    assert!(recovered.is_empty(), "failed delete must not stay open in journal");
    assert!(file.path.exists(), "file must still exist after recover");
}

#[cfg(unix)]
#[test]
fn recover_reports_failed_not_gone_for_unreadable_parent() {
    use std::os::unix::fs::PermissionsExt;

    // Arrange
    let s = Setup::new();
    let secret_dir = s.path("scan/locked");
    fs::create_dir_all(&secret_dir).expect("locked dir");
    let file_path = secret_dir.join("file.txt");
    fs::write(&file_path, b"hello").expect("file");
    let target = s.seen("scan/locked/file.txt");
    let journal_path = s.path("journal.jsonl");
    let journal = Journal::at(journal_path.clone());
    journal
        .intend(journal::deleting(&target, &Mode::Folder(s.path("trash"))))
        .expect("intent");
    drop(journal);

    // Lock the parent directory so stat fails with PermissionDenied.
    fs::set_permissions(&secret_dir, fs::Permissions::from_mode(0o000)).expect("chmod 000");
    // Skip assertion only if running as root where mode 000 still allows search.
    let is_unreadable = fs::symlink_metadata(&file_path).is_err();
    let protect = Protect::new(None, &s.path("scan"), &[]);

    // Act
    let recovered = recover(&journal_path, &protect).expect("recover");

    // Restore permissions before assertions so TempDir cleans up cleanly.
    fs::set_permissions(&secret_dir, fs::Permissions::from_mode(0o700)).expect("chmod 700");

    // Assert
    if is_unreadable {
        assert_eq!(recovered.len(), 1);
        assert!(
            matches!(recovered[0].result, Err(Refused::Failed(_))),
            "expected Refused::Failed, got {:?}",
            recovered[0].result
        );
    }
}

#[test]
fn check_catches_modified_pre_1970_file() {
    use std::time::{Duration, UNIX_EPOCH};

    // Arrange
    let s = Setup::new();
    let path = s.path("scan/doomed.txt");
    let old_time = UNIX_EPOCH - Duration::from_secs(86_400);
    let newer_old_time = UNIX_EPOCH - Duration::from_secs(43_200);
    if fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open")
        .set_modified(old_time)
        .is_err()
    {
        return;
    }
    let target = Target::new(
        path.clone(),
        Expect::File {
            kind: Kind::File,
            size: 12,
            mtime: -86_400,
        },
    );
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open")
        .set_modified(newer_old_time)
        .expect("set_modified");

    // Act
    let result = s.deleter().delete(&target);

    // Assert
    assert_eq!(result, Err(Refused::Changed("it was modified")));
    assert!(path.exists());
}

#[cfg(unix)]
#[test]
fn journal_refuses_symlink_and_leaves_target_untouched() {
    use std::os::unix::fs::symlink;

    // Arrange
    let s = Setup::new();
    let victim = s.path("victim.txt");
    fs::write(&victim, b"precious").expect("victim");
    let link = s.path("journal.jsonl");
    symlink(&victim, &link).expect("symlink");
    let journal = Journal::at(link);

    // Act
    let res = journal.intend(serde_json::json!({ "kind": "test" }));

    // Assert
    assert!(res.is_err(), "symlink journal must be refused");
    assert_eq!(fs::read(&victim).expect("victim"), b"precious");
}

#[test]
fn recover_refuses_relative_path_planted_in_journal() {
    // Arrange
    let s = Setup::new();
    let journal_path = s.path("journal.jsonl");
    let mode = Mode::Folder(s.path("trash"));
    let raw = serde_json::json!({
        "intent": 1,
        "path": hex(Path::new("relative_decoy.txt")),
        "kind": "file",
        "expect": { "kind": "file", "size": 5, "mtime": 0 },
        "mode": { "folder": hex(&s.path("trash")) },
    });
    fs::write(&journal_path, format!("{raw}\n")).expect("write journal");
    let protect = Protect::new(None, &s.path("scan"), &[]);

    // Act
    let recovered = recover(&journal_path, &protect).expect("recover");

    // Assert
    assert_eq!(recovered.len(), 1);
    assert!(
        matches!(recovered[0].result, Err(Refused::Failed(_))),
        "relative path in journal must be refused, got {:?}",
        recovered[0].result
    );
    let _ = mode;
}

#[cfg(unix)]
#[test]
fn folder_mode_does_not_overwrite_broken_symlink_in_trash() {
    use std::os::unix::fs::symlink;

    // Arrange
    let s = Setup::new();
    fs::create_dir_all(s.path("trash")).expect("trash");
    let broken = s.path("trash/doomed.txt");
    symlink(s.path("does-not-exist"), &broken).expect("broken symlink");
    let file = s.seen("scan/doomed.txt");

    // Act
    s.deleter().delete(&file).expect("delete");

    // Assert: the broken symlink must still be a symlink pointing to does-not-exist!
    assert!(
        fs::symlink_metadata(&broken)
            .expect("broken link still there")
            .file_type()
            .is_symlink(),
        "broken symlink in trash was overwritten!"
    );
    assert!(!file.path.exists());
}

#[test]
fn journal_concurrent_appends_stay_valid_jsonl_and_deleting_stores_absolute_paths() {
    use std::sync::Arc;

    // Arrange
    let s = Setup::new();
    let journal = Arc::new(Journal::at(s.path("concurrent.jsonl")));

    // Act
    let handles: Vec<_> = (0..8)
        .map(|t| {
            let j = Arc::clone(&journal);
            std::thread::spawn(move || {
                for i in 0..20u64 {
                    let id = j.intend(serde_json::json!({ "worker": t, "seq": i })).expect("intend");
                    j.done(id).expect("done");
                }
            })
        })
        .collect();
    for h in handles {
        h.join().expect("thread");
    }

    // Assert
    let content = fs::read_to_string(s.path("concurrent.jsonl")).expect("read");
    let lines: Vec<_> = content.lines().collect();
    assert_eq!(lines.len(), 8 * 20 * 2);
    for line in lines {
        serde_json::from_str::<serde_json::Value>(line).expect("valid JSON line");
    }
    assert!(journal.interrupted().expect("interrupted").is_empty());

    // Relative paths are always absolutized when creating a deleting record.
    let rel = Target::new(
        PathBuf::from("rel_dir/file.txt"),
        Expect::File {
            kind: Kind::File,
            size: 1,
            mtime: 0,
        },
    );
    let rec = journal::deleting(&rel, &Mode::Folder(PathBuf::from("rel_trash")));
    let (decoded, mode) = journal::read_deleting(&rec).expect("decoded");
    assert!(decoded.path.is_absolute());
    assert!(matches!(mode, Mode::Folder(f) if f.is_absolute()));
}

#[test]
fn same_second_same_size_rewrite_is_caught_by_exact_snapshot() {
    // Arrange: capture exact disk identity + sub-second timestamps at dialog open time.
    let s = Setup::new();
    let seen = s.seen("scan/doomed.txt");
    let captured = seen.capture().expect("capture");
    assert!(captured.exact.is_some());

    // Rewrite with the exact same 12-byte length via atomic swap (changes inode & ctime
    // even on coarse-timestamp filesystems).
    let tmp = s.path("scan/doomed.tmp");
    fs::write(&tmp, b"DIFFERENT12!").expect("write tmp");
    fs::rename(&tmp, &captured.path).expect("swap");

    // Act
    let result = s.deleter().delete(&captured);

    // Assert
    assert!(
        matches!(result, Err(Refused::Changed(_))),
        "same-second same-size swap must be refused, got {result:?}"
    );
    assert_eq!(fs::read(&captured.path).expect("still intact"), b"DIFFERENT12!");
}

#[test]
fn permanent_mode_never_removes_directory_when_file_was_expected() {
    // Arrange
    let s = Setup::new();
    let dir_path = s.path("scan/stuff");
    let file_expect = Expect::File {
        kind: Kind::File,
        size: 0,
        mtime: 0,
    };

    // Act: call `act` directly to simulate TOCTOU replacement of file by directory.
    let result = act(&dir_path, &file_expect, &Mode::Permanent, &Progress::default());

    // Assert
    assert_eq!(result, Err(Refused::Changed("it is another kind of file")));
    assert!(s.path("scan/stuff/inner/x").exists());
}

#[test]
fn a_batch_cut_short_by_a_crash_is_finished_by_recover_without_redoing_what_was_done() {
    // Arrange: three files to trash in one batch, the run dying as the
    // second is about to go.
    let s = Setup::new();
    for name in ["a.txt", "b.txt"] {
        fs::write(s.path("scan").join(name), b"more bytes").expect("a file");
    }
    let items: Vec<(Target, Way)> = ["scan/doomed.txt", "scan/a.txt", "scan/b.txt"]
        .iter()
        .map(|p| (s.seen(p), Way::Trash))
        .collect();
    let deleter = s.deleter();
    let mut calls = 0;
    let mut results = Vec::new();

    // Act: the crash, then recovery on the next start.
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        deleter.delete_all(
            &items,
            &Progress::default(),
            || {
                calls += 1;
                assert!(calls < 2, "the crash");
            },
            |i, r| results.push((i, r)),
        );
    }));
    let after_crash: Vec<bool> = items.iter().map(|(t, _)| t.path.exists()).collect();
    drop(deleter);
    let protect = Protect::new(Some(&s.path("home")), &s.path("scan"), &[]);
    let recovered = recover(&s.path("journal.jsonl"), &protect).expect("recover");

    // Assert: the first went before the crash, and only the other two were
    // left to recover, which finished them.
    assert!(crashed.is_err());
    assert_eq!(results, [(0, Ok(()))]);
    assert_eq!(after_crash, [false, true, true]);
    let finished: Vec<(PathBuf, bool)> = recovered
        .iter()
        .map(|r| (r.target.path.clone(), r.result.is_ok()))
        .collect();
    assert_eq!(finished, [(s.path("scan/a.txt"), true), (s.path("scan/b.txt"), true)]);
    assert!(items.iter().all(|(t, _)| !t.path.exists()));
    for name in ["doomed.txt", "a.txt", "b.txt"] {
        assert!(s.path("trash").join(name).exists(), "{name} in the trash");
    }
}

#[test]
fn a_batch_takes_each_item_its_own_way_and_says_each_result_in_order() {
    // Arrange: one file to the trash, one for good, one changed since.
    let s = Setup::new();
    fs::write(s.path("scan/gone-for-good.txt"), b"bye").expect("a file");
    fs::write(s.path("scan/changed.txt"), b"before").expect("a file");
    let changed = s.seen("scan/changed.txt");
    fs::write(&changed.path, b"after, longer").expect("changed");
    let items = vec![
        (s.seen("scan/doomed.txt"), Way::Trash),
        (s.seen("scan/gone-for-good.txt"), Way::ForGood),
        (changed, Way::Trash),
    ];
    let mut results = Vec::new();

    // Act
    s.deleter()
        .delete_all(&items, &Progress::default(), || {}, |i, r| results.push((i, r)));

    // Assert
    results.sort_by_key(|(i, _)| *i);
    assert_eq!(
        results,
        [
            (0, Ok(())),
            (1, Ok(())),
            (2, Err(Refused::Changed("its length changed")))
        ]
    );
    assert!(s.path("trash/doomed.txt").exists());
    assert!(!s.path("scan/gone-for-good.txt").exists() && !s.path("trash/gone-for-good.txt").exists());
    assert!(s.path("scan/changed.txt").exists());
}

#[test]
fn a_batch_stopped_part_way_finishes_the_item_in_hand_and_leaves_recover_nothing_to_do() {
    // Arrange: four files in one batch, stopped as the first is done.
    let s = Setup::new();
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(s.path("scan").join(name), b"more bytes").expect("a file");
    }
    let items: Vec<(Target, Way)> = ["scan/doomed.txt", "scan/a.txt", "scan/b.txt", "scan/c.txt"]
        .iter()
        .map(|p| (s.seen(p), Way::ForGood))
        .collect();
    let progress = Progress::default();
    let mut results = Vec::new();

    // Act: stopped once the first is done; then a recovery, as `--recover`.
    s.deleter().delete_all(
        &items,
        &progress,
        || {},
        |i, r| {
            results.push((i, r));
            progress.stop.store(true, Ordering::Relaxed);
        },
    );
    let protect = Protect::new(Some(&s.path("home")), &s.path("scan"), &[]);
    let recovered = recover(&s.path("journal.jsonl"), &protect).expect("recover");

    // Assert: the first gone, the rest there, and none for recovery to
    // delete after all; the journal emptied.
    assert_eq!(results, [(0, Ok(()))]);
    let there: Vec<bool> = items.iter().map(|(t, _)| t.path.exists()).collect();
    assert_eq!(there, [false, true, true, true]);
    assert!(recovered.is_empty(), "{recovered:?}");
    assert!(items[1..].iter().all(|(t, _)| t.path.exists()));
}

#[test]
fn journals_opened_at_the_same_moment_each_write_down_intents_without_waiting_on_the_other() {
    // Arrange: pairs of journals on one file, each pair opened at once, as
    // two runs' deletes are on one machine, or two threads' in a test.
    let s = Setup::new();
    let path = s.path("journal.jsonl");

    for _ in 0..50 {
        let (one, two) = (Journal::at(path.clone()), Journal::at(path.clone()));
        let (done, finished) = std::sync::mpsc::channel();

        // Act
        std::thread::spawn(move || {
            let ids = (
                one.intend(serde_json::json!({ "path": "00" })).expect("one's intent"),
                two.intend(serde_json::json!({ "path": "01" })).expect("two's intent"),
            );
            let _ = done.send(ids);
        });

        // Assert: neither waits for the other, and their intents are told
        // apart.
        let ids = finished.recv_timeout(std::time::Duration::from_secs(5));
        assert!(ids.is_ok(), "a journal waited for another opened with it");
        let (a, b) = ids.expect("both written");
        assert_ne!(a, b);
    }
}

#[test]
fn a_journal_left_full_of_what_was_all_finished_is_emptied_by_the_next_run() {
    // Arrange: a run ended once everything was done, but before it emptied
    // its journal, as one killed just then: 15 MB of it was read at every
    // start for weeks.
    let s = Setup::new();
    let path = s.path("journal.jsonl");
    let earlier = Journal::at(path.clone());
    for name in ["scan/doomed.txt", "scan/stuff"] {
        let target = s.seen(name);
        let id = earlier
            .intend(journal::deleting(&target, &Mode::Folder(s.path("trash"))))
            .expect("the intent");
        earlier.done(id).expect("its end");
    }
    drop(earlier);
    let left = fs::metadata(&path).expect("the journal").len();

    // Act
    let said = s.deleter().unfinished();

    // Assert
    assert!(left > 0);
    assert_eq!(said, Some(0));
    assert_eq!(fs::metadata(&path).expect("the journal").len(), 0);
}

#[test]
fn another_runs_delete_under_way_is_neither_said_unfinished_nor_recovered_until_that_run_has_ended() {
    // Arrange: another tss, sharing the journal, mid-delete: its intent
    // written, its item not yet gone.
    let s = Setup::new();
    let journal = s.path("journal.jsonl");
    let protect = Protect::new(Some(&s.path("home")), &s.path("scan"), &[]);
    let other = Journal::at(journal.clone());
    let doomed = s.seen("scan/doomed.txt");
    let theirs = other
        .intend(journal::deleting(&doomed, &Mode::Folder(s.path("trash"))))
        .expect("their intent");

    // Act: this tss starts, and is asked to recover; then the other ends
    // without finishing, as a crash ends it, and recovery is asked again.
    let said = s.deleter().unfinished();
    let while_it_ran = recover(&journal, &protect).expect("recovered");
    let kept = fs::read_to_string(&journal).unwrap_or_default();
    drop(other);
    let once_it_ended = recover(&journal, &protect).expect("recovered");

    // Assert: left to it while it ran, its intent kept; finished once it
    // had ended.
    assert_eq!(said, Some(0));
    assert!(while_it_ran.is_empty(), "{while_it_ran:?}");
    assert!(kept.contains(&format!("\"intent\":{theirs}")), "{kept}");
    assert!(
        matches!(&once_it_ended[..], [Recovered { result: Ok(()), .. }]),
        "{once_it_ended:?}"
    );
    assert!(!s.path("scan/doomed.txt").exists());
}

#[test]
fn the_journal_is_emptied_once_nothing_in_it_is_unfinished_and_never_loses_another_runs_intent() {
    // Arrange: another tss, sharing the journal, mid-delete: its intent
    // written, its item not yet gone.
    let s = Setup::new();
    let journal = s.path("journal.jsonl");
    let other = Journal::at(journal.clone());
    let theirs = other.intend(serde_json::json!({ "path": "00" })).expect("their intent");
    let ours = [(s.seen("scan/doomed.txt"), Way::Trash)];

    // Act: a delete of ours while theirs is unfinished; theirs ends; then
    // another of ours.
    s.deleter().delete_all(&ours, &Progress::default(), || {}, |_, _| {});
    let while_theirs_ran = fs::read_to_string(&journal).expect("readable");
    other.done(theirs).expect("their end");
    fs::write(s.path("scan/later.txt"), b"later").expect("a file");
    let later = [(s.seen("scan/later.txt"), Way::Trash)];
    s.deleter().delete_all(&later, &Progress::default(), || {}, |_, _| {});
    let size_after = fs::metadata(&journal).expect("the journal").len();

    // Assert: their intent kept while it ran; once it ended, all emptied.
    let records: Vec<serde_json::Value> = while_theirs_ran
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .collect();
    let ended: Vec<u64> = records
        .iter()
        .filter_map(|r| ["done", "failed", "cancelled"].iter().find_map(|e| r[e].as_u64()))
        .collect();
    let unended: Vec<u64> = records
        .iter()
        .filter_map(|r| r["intent"].as_u64())
        .filter(|id| !ended.contains(id))
        .collect();
    assert_eq!(unended, [theirs], "{while_theirs_ran}");
    assert_eq!(size_after, 0);
}

/// How long moving an item to the real Trash takes, asking Finder as the
/// `trash` crate does by default, and through `NSFileManager` as tss now
/// does. It puts 20 small folders in your Trash, named for this.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "a measurement that fills your Trash: cargo test -p tss-delete trash_speed -- --ignored --nocapture"]
fn trash_speed() {
    use trash::macos::{DeleteMethod, TrashContextExtMacos};
    const ITEMS: usize = 5;
    let dir = tempfile::tempdir().expect("a temporary folder");
    let time = |method: DeleteMethod, label: &str| {
        let paths: Vec<PathBuf> = (0..ITEMS)
            .map(|i| {
                let p = dir.path().join(format!("tss-trash-timing-{label}-{i}"));
                fs::create_dir_all(p.join("inside")).expect("a folder");
                fs::write(p.join("inside/f"), b"x").expect("a file");
                p
            })
            .collect();
        let mut ctx = trash::TrashContext::default();
        ctx.set_delete_method(method);
        let mut each = Vec::new();
        for p in &paths {
            let began = std::time::Instant::now();
            // Finder answers only programs allowed to control it.
            ctx.delete(p).map_err(|e| e.to_string())?;
            each.push(began.elapsed().as_secs_f64() * 1e3);
        }
        println!("{label}: each item {each:.1?} ms");
        Ok::<f64, String>(each.iter().sum::<f64>() / each.len() as f64)
    };
    let finder = time(DeleteMethod::Finder, "finder");
    let manager = time(DeleteMethod::NsFileManager, "nsfilemanager").expect("trashed");
    println!("to the Trash, an item: Finder {finder:.1?} ms, NSFileManager {manager:.2} ms");
}

/// Every way to write the path of folder `name`, in `s`'s folder.
fn written(s: &Setup, name: &str) -> Vec<PathBuf> {
    #[allow(unused_mut, reason = "Windows has the first two alone")]
    let mut ways = vec![s.path(name), s.path("scan").join("..").join(name)];
    #[cfg(unix)]
    {
        // From the folder the tests run in, as `tss .` and `tss ../x` are.
        let here = std::env::current_dir()
            .and_then(fs::canonicalize)
            .expect("where the tests run");
        let whole = fs::canonicalize(s.dir.path()).expect("its real path");
        let up: PathBuf = here.components().skip(1).map(|_| "..").collect();
        ways.push(up.join(whole.strip_prefix("/").expect("a whole path")).join(name));
        // Through a link to the folder it is in.
        std::os::unix::fs::symlink(s.dir.path(), s.path("link")).expect("a link");
        ways.push(s.path("link").join(name));
    }
    #[cfg(target_os = "macos")]
    ways.push(s.path(&name.to_uppercase()));
    ways
}

#[test]
fn what_is_in_the_trash_is_told_however_its_path_is_written() {
    // Arrange
    let s = Setup::new();
    fs::create_dir_all(s.path("trash/a")).expect("a folder in the Trash");
    fs::write(s.path("trash/a/b"), b"b").expect("a file");
    fs::write(s.path("trash-not"), b"no").expect("a file beside it");
    let d = s.deleter();
    let at = |p: PathBuf| d.places([p.as_path()])[0];

    // Act and assert
    for trash in written(&s, "trash") {
        assert_eq!(at(trash.clone()), Place::Itself, "{trash:?}");
        assert_eq!(at(trash.join("a")), Place::Inside, "{trash:?}");
        assert_eq!(at(trash.join("a").join("b")), Place::Inside, "{trash:?}");
    }
    for beside in ["scan/doomed.txt", "scan", "trash-not", "", "nowhere/x"] {
        assert_eq!(at(s.path(beside)), Place::Outside, "{beside}");
    }
    let all = [s.path("trash/a"), s.path("scan"), s.path("trash")];
    assert_eq!(
        d.places(all.iter().map(PathBuf::as_path)),
        [Place::Inside, Place::Outside, Place::Itself],
        "each in its own place"
    );
}

#[test]
#[cfg(unix)]
fn a_link_to_the_trash_isn_t_in_it_and_what_is_reached_through_the_link_is() {
    // Arrange
    let s = Setup::new();
    fs::create_dir_all(s.path("trash")).expect("the Trash");
    fs::write(s.path("trash/old"), b"old").expect("a file in it");
    std::os::unix::fs::symlink(s.path("trash"), s.path("scan/to-trash")).expect("a link");

    // Act
    let (link, through) = (s.path("scan/to-trash"), s.path("scan/to-trash/old"));
    let places = s.deleter().places([link.as_path(), through.as_path()]);

    // Assert: the link itself is only a link, which can go to the Trash.
    assert_eq!(places, [Place::Outside, Place::Inside]);
}

/// The top of a disk to look for a Trash at: one mounted at `vol` for the
/// test, which goes with what is returned beside it; without the right to,
/// one there already.
#[cfg(unix)]
fn top_of_a_disk(s: &Setup) -> Option<(PathBuf, Option<Mounted>)> {
    match Mounted::at(&s.path("vol"), &s.path("disk.dmg"), None) {
        Some(disk) => Some((s.path("vol"), Some(disk))),
        None => {
            let shared = PathBuf::from("/dev/shm");
            tss_os::identity::is_mount_top(&shared).then_some((shared, None))
        }
    }
}

#[cfg(windows)]
fn top_of_a_disk(s: &Setup) -> Option<(PathBuf, Option<()>)> {
    let top = s.path("").ancestors().last().expect("its drive").to_owned();
    Some((top, None))
}

#[test]
fn each_disk_s_own_trash_is_known_at_its_top_and_a_folder_of_that_name_elsewhere_is_a_folder() {
    // Arrange: a deleter that uses the system's Trash; it only looks. The
    // names a disk's Trash goes by, at the top of one and in a folder, as a
    // backup of a disk has them.
    let s = Setup::new();
    let d = Deleter::new(
        Mode::Trash,
        Protect::new(None, &s.path("scan"), &[]),
        Journal::at(s.path("journal.jsonl")),
    );
    #[cfg(unix)]
    let uid = tss_os::user::uid();
    #[cfg(target_os = "macos")]
    let (trashes, not) = (
        vec![format!(".Trashes/{uid}")],
        vec![".Trashes", ".Trashes/99999999", ".Trashes/99999999/x"],
    );
    #[cfg(all(unix, not(target_os = "macos")))]
    let (trashes, not) = (
        vec![format!(".Trash-{uid}"), format!(".Trash/{uid}")],
        vec![".Trash", ".Trash/99999999/x", "data/x"],
    );
    #[cfg(windows)]
    let (trashes, not) = (
        vec!["$RECYCLE.BIN/S-1-5-21-1".to_owned()],
        vec!["$RECYCLE.BIN", "data/S-1-5-21-1/x"],
    );
    let at = |p: &Path| d.places([p])[0];
    let backup = s.path("scan/backup of a disk");

    // Act and assert
    for trash in &trashes {
        let trash = backup.join(trash);
        fs::create_dir_all(trash.join("files")).expect("a folder of that name");
        assert_eq!(at(&trash), Place::Outside, "{trash:?}");
        assert_eq!(at(&trash.join("files").join("x")), Place::Outside, "{trash:?}");
    }
    let (top, _disk) = top_of_a_disk(&s).expect("the top of a disk");
    for trash in &trashes {
        let trash = top.join(trash);
        assert_eq!(at(&trash), Place::Itself, "{trash:?}");
        assert_eq!(at(&trash.join("files").join("x")), Place::Inside, "{trash:?}");
    }
    for beside in not {
        assert_eq!(at(&top.join(beside)), Place::Outside, "{beside}");
    }
}

#[cfg(windows)]
#[test]
fn a_junction_is_deleted_as_the_link_it_is_alone_and_in_a_folder_and_what_it_leads_to_stays() {
    // Arrange: a folder outside, and junctions to it: one alone for each
    // way of deleting, and one in a folder deleted for good.
    let s = Setup::new();
    fs::create_dir_all(s.path("outside")).expect("a folder");
    fs::write(s.path("outside/keep.txt"), b"not to be deleted").expect("a file");
    let junction = |at: &str| {
        // `mklink` takes `/` for the start of a switch.
        let native = |p: &str| s.path(p).to_string_lossy().replace('/', "\\");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &native(at), &native("outside")])
            .stdout(std::process::Stdio::null())
            .status()
            .expect("cmd runs");
        assert!(made.success(), "{at}");
    };
    for at in ["scan/to-trash", "scan/for-good", "scan/stuff/inner/link"] {
        junction(at);
    }
    // As a scan records one: a link.
    let link = |at: &str| {
        let path = s.path(at);
        let meta = fs::symlink_metadata(&path).expect("there");
        Target::new(
            path,
            Expect::File {
                kind: Kind::Symlink,
                size: meta.len(),
                mtime: meta.modified().map(tss_os::time::unix_seconds).expect("a time"),
            },
        )
    };
    let asked = [
        (link("scan/to-trash"), Way::Trash),
        (link("scan/for-good"), Way::ForGood),
        (s.seen("scan/stuff"), Way::ForGood),
    ];

    // Act
    let mut results = Vec::new();
    s.deleter()
        .delete_all(&asked, &Progress::default(), || {}, |_, r| results.push(r));

    // Assert
    assert_eq!(results, [Ok(()), Ok(()), Ok(())]);
    for gone in ["scan/to-trash", "scan/for-good", "scan/stuff"] {
        assert!(fs::symlink_metadata(s.path(gone)).is_err(), "{gone}");
    }
    assert_eq!(
        fs::read(s.path("outside/keep.txt")).expect("still there"),
        b"not to be deleted"
    );
}

/// What the stand-in for the folder deleted for good holds: files nested
/// three deep, an empty folder, and a link to a folder outside, which must
/// survive.
fn doomed_tree(s: &Setup) -> u64 {
    let base = s.path("scan/stuff");
    let mut written = 0;
    for (rel, len) in [
        ("a.bin", 40_000),
        ("inner/b.bin", 9_000),
        ("inner/deeper/c.bin", 70_000),
    ] {
        let path = base.join(rel);
        fs::create_dir_all(path.parent().expect("a folder")).expect("folders");
        fs::write(&path, vec![7u8; len]).expect("a file");
        written += allocated(&fs::symlink_metadata(&path).expect("there"));
    }
    fs::create_dir_all(base.join("empty")).expect("a folder");
    fs::create_dir_all(s.path("outside")).expect("a folder");
    fs::write(s.path("outside/keep.txt"), b"not to be deleted").expect("a file");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(s.path("outside"), base.join("inner/link")).expect("a link");
        written += allocated(&fs::symlink_metadata(base.join("inner/link")).expect("there"));
    }
    written + allocated(&fs::symlink_metadata(base.join("inner/x")).expect("there"))
}

#[test]
fn a_folder_deleted_for_good_goes_file_by_file_counting_each_and_follows_no_link_out() {
    // Arrange
    let s = Setup::new();
    let files = doomed_tree(&s);
    let target = s.seen("scan/stuff");
    let progress = Progress::default();

    // Act
    let mut results = Vec::new();
    s.deleter()
        .delete_all(&[(target, Way::ForGood)], &progress, || {}, |i, r| results.push((i, r)));

    // Assert: all gone, every file counted, the folder the link led to
    // untouched.
    assert_eq!(results, [(0, Ok(()))]);
    assert!(!s.path("scan/stuff").exists());
    assert_eq!(progress.freed.load(Ordering::Relaxed), files);
    assert_eq!(
        fs::read(s.path("outside/keep.txt")).expect("still there"),
        b"not to be deleted"
    );
}

/// A disk mounted at a folder until dropped: a small disk image on a Mac;
/// on Linux, as root only, a tmpfs or, `bind`, another folder shown there.
#[cfg(unix)]
struct Mounted {
    at: PathBuf,
}

#[cfg(unix)]
impl Mounted {
    /// Mounts a disk at `at`, made empty, `bind` the folder to show there
    /// on Linux; None where this system can't, said on stderr.
    fn at(at: &Path, image: &Path, bind: Option<&Path>) -> Option<Mounted> {
        fs::create_dir_all(at).expect("the folder to mount at");
        let run = |cmd: &str, args: &[&std::ffi::OsStr]| {
            std::process::Command::new(cmd)
                .args(args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        let ok = if cfg!(target_os = "macos") {
            let _ = bind;
            run(
                "hdiutil",
                &[
                    "create", "-size", "4m", "-fs", "HFS+", "-volname", "tsstest", "-layout", "NONE",
                ]
                .map(std::ffi::OsStr::new)
                .into_iter()
                .chain([image.as_os_str()])
                .collect::<Vec<_>>(),
            ) && run(
                "hdiutil",
                &[
                    "attach".as_ref(),
                    "-nobrowse".as_ref(),
                    "-mountpoint".as_ref(),
                    at.as_os_str(),
                    image.as_os_str(),
                ],
            )
        } else if tss_os::user::uid() == 0 {
            match bind {
                Some(from) => run("mount", &["--bind".as_ref(), from.as_os_str(), at.as_os_str()]),
                None => run(
                    "mount",
                    &["-t".as_ref(), "tmpfs".as_ref(), "tmpfs".as_ref(), at.as_os_str()],
                ),
            }
        } else {
            false
        };
        if !ok {
            eprintln!("can't mount a disk here, so nothing is tested");
        }
        ok.then(|| Mounted { at: at.to_owned() })
    }
}

#[cfg(unix)]
impl Drop for Mounted {
    fn drop(&mut self) {
        let (cmd, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
            ("hdiutil", &["detach", "-force"])
        } else {
            ("umount", &["-l"])
        };
        let _ = std::process::Command::new(cmd)
            .args(args)
            .arg(&self.at)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[cfg(unix)]
#[test]
fn a_folder_deleted_for_good_goes_whole_with_read_only_folders_of_yours_in_it_and_one_that_stays_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    // Root may write anywhere: nothing to see.
    if tss_os::user::uid() == 0 {
        return;
    }

    // Arrange: in `stuff`, folders no one may write to (555), holding a
    // file and each other, as a downloaded site or a module cache has them.
    // In `kept`, one such holding a file, and a folder no one may read.
    let s = Setup::new();
    let mode = |p: &str, m: u32| fs::set_permissions(s.path(p), fs::Permissions::from_mode(m)).expect("its mode");
    fs::create_dir_all(s.path("scan/stuff/inner/deep")).expect("a folder");
    fs::write(s.path("scan/stuff/inner/deep/f"), b"f").expect("a file");
    fs::create_dir_all(s.path("scan/kept/ro/unreadable")).expect("folders");
    fs::write(s.path("scan/kept/ro/f"), b"f").expect("a file");
    for p in ["scan/stuff/inner/deep", "scan/stuff/inner", "scan/kept/ro"] {
        mode(p, 0o555);
    }
    mode("scan/kept/ro/unreadable", 0o000);
    let asked = [
        (s.seen("scan/stuff"), Way::ForGood),
        (s.seen("scan/kept"), Way::ForGood),
    ];

    // Act
    let mut results = Vec::new();
    s.deleter()
        .delete_all(&asked, &Progress::default(), || {}, |i, r| results.push((i, r)));
    let mode_of = |p: &str| fs::metadata(s.path(p)).map(|m| m.permissions().mode() & 0o7777);
    let ro_mode = mode_of("scan/kept/ro");
    let unreadable_mode = mode_of("scan/kept/ro/unreadable");
    for p in [
        "scan/kept/ro",
        "scan/kept/ro/unreadable",
        "scan/stuff/inner",
        "scan/stuff/inner/deep",
    ] {
        let _ = fs::set_permissions(s.path(p), fs::Permissions::from_mode(0o700));
    }

    // Assert: `stuff` gone; of `kept`, what could go went, and the folder
    // holding what stays is as read-only as it was.
    assert!(
        matches!(&results[..], [(0, Ok(_)), (1, Err(Refused::Partly { .. }))]),
        "{results:?}"
    );
    assert!(!s.path("scan/stuff").exists());
    assert!(!s.path("scan/kept/ro/f").exists());
    assert!(s.path("scan/kept/ro/unreadable").exists());
    assert_eq!(ro_mode.ok(), Some(0o555));
    assert_eq!(
        unreadable_mode.ok(),
        Some(0o000),
        "one no one may read is left as it was"
    );
}

#[cfg(unix)]
#[test]
fn a_folder_deleted_for_good_leaves_a_disk_mounted_inside_it_and_everything_on_that_disk() {
    // Arrange: a disk mounted in `stuff`, a file on it.
    let s = Setup::new();
    let Some(_disk) = Mounted::at(&s.path("scan/stuff/inner/mnt"), &s.path("disk.dmg"), None) else {
        return;
    };
    fs::write(s.path("scan/stuff/inner/mnt/precious.txt"), b"on another disk").expect("a file on the disk");
    let target = s.seen("scan/stuff");

    // Act
    let mut results = Vec::new();
    s.deleter().delete_all(
        &[(target, Way::ForGood)],
        &Progress::default(),
        || {},
        |i, r| results.push((i, r)),
    );

    // Assert: what is on the disk stays and tss says why; what is beside
    // it goes.
    assert_eq!(
        fs::read(s.path("scan/stuff/inner/mnt/precious.txt")).expect("still there"),
        b"on another disk"
    );
    assert!(
        matches!(&results[..], [(0, Err(Refused::Partly { why, .. }))] if why.contains("mnt") && why.contains("file system")),
        "{results:?}"
    );
    assert!(!s.path("scan/stuff/inner/x").exists());
}

#[cfg(unix)]
#[test]
fn a_disk_mounted_at_a_folder_is_never_deleted_whole_either_way() {
    // Arrange: a disk mounted at `stuff/mnt`, a file and a folder on it.
    let s = Setup::new();
    let Some(_disk) = Mounted::at(&s.path("scan/stuff/mnt"), &s.path("disk.dmg"), None) else {
        return;
    };
    fs::create_dir_all(s.path("scan/stuff/mnt/sub")).expect("a folder on the disk");
    fs::write(s.path("scan/stuff/mnt/precious.txt"), b"on another disk").expect("a file on the disk");
    let target = s.seen("scan/stuff/mnt");

    // Act
    let mut results = Vec::new();
    for way in [Way::ForGood, Way::Trash] {
        s.deleter().delete_all(
            &[(target.clone(), way)],
            &Progress::default(),
            || {},
            |_, r| results.push(r),
        );
    }

    // Assert
    assert!(
        results.iter().all(|r| matches!(r, Err(Refused::Protected(_)))),
        "{results:?}"
    );
    assert_eq!(
        fs::read(s.path("scan/stuff/mnt/precious.txt")).expect("still there"),
        b"on another disk"
    );
    assert!(s.path("scan/stuff/mnt/sub").is_dir());
}

#[cfg(target_os = "linux")]
#[test]
fn a_folder_deleted_for_good_leaves_another_folder_bound_inside_it_on_the_same_disk() {
    // Arrange: `outside` shown inside `stuff` as well, on the same disk.
    let s = Setup::new();
    fs::create_dir_all(s.path("outside")).expect("a folder");
    fs::write(s.path("outside/keep.txt"), b"not to be deleted").expect("a file");
    let Some(_bound) = Mounted::at(
        &s.path("scan/stuff/inner/mnt"),
        &s.path("unused"),
        Some(&s.path("outside")),
    ) else {
        return;
    };
    let target = s.seen("scan/stuff");

    // Act
    let mut results = Vec::new();
    s.deleter().delete_all(
        &[(target, Way::ForGood)],
        &Progress::default(),
        || {},
        |i, r| results.push((i, r)),
    );

    // Assert
    assert_eq!(
        fs::read(s.path("outside/keep.txt")).expect("still there"),
        b"not to be deleted"
    );
    assert!(
        matches!(&results[..], [(0, Err(Refused::Partly { .. }))]),
        "{results:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_folder_only_partly_deletable_says_what_it_freed_and_why_the_rest_stayed() {
    use std::os::unix::fs::PermissionsExt;
    // Root may delete anything: nothing to see.
    if tss_os::user::uid() == 0 {
        return;
    }

    // Arrange: one folder inside that no one may read, so what is in it
    // can't be reached; a file in it. (One only read-only, the user's own,
    // is made writable and goes.)
    let s = Setup::new();
    let files = doomed_tree(&s);
    let locked = s.path("scan/stuff/inner/deeper");
    let kept = allocated(&fs::symlink_metadata(locked.join("c.bin")).expect("there"));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("locked");
    let target = s.seen("scan/stuff");
    let progress = Progress::default();

    // Act
    let mut results = Vec::new();
    s.deleter()
        .delete_all(&[(target, Way::ForGood)], &progress, || {}, |i, r| results.push((i, r)));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).expect("unlocked");

    // Assert: everything else went, and the result says how much and why.
    let [(0, Err(Refused::Partly { freed, why }))] = results.as_slice() else {
        panic!("{results:?}");
    };
    assert_eq!(*freed, files - kept);
    assert_eq!(progress.freed.load(Ordering::Relaxed), files - kept);
    // One file couldn't go; the folders holding it aren't counted again.
    assert!(why.starts_with("Permission denied"), "{why}");
    assert!(locked.join("c.bin").exists());
    assert!(!s.path("scan/stuff/a.bin").exists() && !s.path("scan/stuff/inner/b.bin").exists());
}

#[test]
fn a_folder_deleted_for_good_while_another_program_writes_into_it_ends_gone_or_says_why_and_touches_nothing_beside_it()
{
    // Arrange: 30 folders of 20 files; outside, a file to keep; a program,
    // a thread here, adding a file and taking one away, folder after
    // folder, until told to stop, as a build writing into it does.
    use std::sync::atomic::{AtomicBool, AtomicU64};
    let s = Setup::new();
    let base = s.path("scan/stuff");
    for d in 0..30 {
        fs::create_dir_all(base.join(format!("d{d}"))).expect("a folder");
        for f in 0..20 {
            fs::write(base.join(format!("d{d}/f{f}")), [1u8; 2_000]).expect("a file");
        }
    }
    fs::create_dir_all(s.path("outside")).expect("a folder");
    fs::write(s.path("outside/keep.txt"), b"not to be deleted").expect("a file");
    fs::write(s.path("one"), [1u8; 3_000]).expect("a file");
    let one = allocated(&fs::symlink_metadata(s.path("one")).expect("there"));
    let before: u64 = walk_allocated(&base);
    let target = s.seen("scan/stuff");
    let (stop, written, taken) = (AtomicBool::new(false), AtomicU64::new(0), AtomicU64::new(0));
    let progress = Progress::default();

    // Act
    let (results, took) = std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut i = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let at = base.join(format!("d{}", i % 30));
                if fs::write(at.join(format!("new{i}")), [2u8; 3_000]).is_ok() {
                    written.fetch_add(1, Ordering::Relaxed);
                }
                if i >= 7 && fs::remove_file(base.join(format!("d{}/new{}", (i - 7) % 30, i - 7))).is_ok() {
                    taken.fetch_add(1, Ordering::Relaxed);
                }
                i += 1;
            }
        });
        let started = std::time::Instant::now();
        let mut results = Vec::new();
        s.deleter()
            .delete_all(&[(target, Way::ForGood)], &progress, || {}, |i, r| results.push((i, r)));
        let took = started.elapsed();
        stop.store(true, Ordering::Relaxed);
        (results, took)
    });

    // Assert: done in good time; the folder gone, or what stayed said and
    // why; never more said freed than tss could have deleted: what was
    // there, what the program wrote and didn't take away itself, and the
    // folders grown; nothing beside it touched.
    assert!(took < std::time::Duration::from_secs(20), "took {took:?}");
    let freed = progress.freed.load(Ordering::Relaxed);
    match results.as_slice() {
        [(0, Ok(()))] => assert!(!base.exists(), "said deleted, yet there"),
        [(0, Err(Refused::Partly { freed: said, why }))] => {
            assert!(base.exists() && !why.is_empty() && *said == freed, "{why}");
        }
        other => panic!("{other:?}"),
    }
    // A folder gaining entries may grow by a block or so: tss counts it
    // as it is when it goes.
    let grown = 31 * 4 * one;
    let most = before + grown + (written.load(Ordering::Relaxed) - taken.load(Ordering::Relaxed)) * one;
    assert!(freed > 0 && freed <= most, "freed {freed} of at most {most}");
    assert_eq!(
        fs::read(s.path("outside/keep.txt")).expect("kept"),
        b"not to be deleted"
    );
    assert_eq!(fs::read(s.path("scan/doomed.txt")).expect("kept"), b"twelve bytes");
}

/// What everything below `at` takes on disk, the folders too.
fn walk_allocated(at: &Path) -> u64 {
    fs::read_dir(at)
        .expect("a folder")
        .filter_map(Result::ok)
        .map(|e| {
            let meta = fs::symlink_metadata(e.path()).expect("there");
            allocated(&meta) + if meta.is_dir() { walk_allocated(&e.path()) } else { 0 }
        })
        .sum()
}

#[test]
fn a_folder_being_deleted_for_good_stops_part_way_when_asked() {
    // Arrange: asked to stop before the first entry goes.
    let s = Setup::new();
    doomed_tree(&s);
    let progress = Progress::default();
    progress.stop.store(true, Ordering::Relaxed);

    // Act
    let result = remove::folder(&s.path("scan/stuff"), 0, &progress);

    // Assert
    assert_eq!(
        result,
        Err(Refused::Partly {
            freed: 0,
            why: "stopped part way".into()
        })
    );
    assert!(s.path("scan/stuff/a.bin").exists());
}

#[test]
fn a_folder_put_in_the_place_of_the_one_checked_is_not_deleted() {
    // Arrange: the folder seen, then another under its name.
    let s = Setup::new();
    let seen = s.seen("scan/stuff");
    fs::rename(s.path("scan/stuff"), s.path("scan/was-stuff")).expect("moved away");
    fs::create_dir_all(s.path("scan/stuff")).expect("another folder");
    fs::write(s.path("scan/stuff/new.txt"), b"someone else's").expect("a file");
    let Expect::Dir { inode } = seen.expect else {
        panic!("a folder");
    };

    // Act
    let result = remove::folder(&seen.path, inode, &Progress::default());

    // Assert
    assert_eq!(result, Err(Refused::Changed("another folder has its name")));
    assert!(s.path("scan/stuff/new.txt").exists());
}

/// Two files alike, `scan/one.bin` and `scan/two.bin`, each a copy backed
/// by the other, as seen.
fn each_backing_the_other(s: &Setup) -> (Target, Target) {
    for name in ["one.bin", "two.bin"] {
        fs::write(s.path("scan").join(name), [7u8; 4096]).expect("a file");
    }
    let backed_by = |copy: &str, original: &str| Target {
        backing: Some(Backing {
            files: vec![(PathBuf::new(), s.seen(original))],
            ..Backing::default()
        }),
        ..s.seen(copy)
    };
    (
        backed_by("scan/one.bin", "scan/two.bin"),
        backed_by("scan/two.bin", "scan/one.bin"),
    )
}

#[test]
fn a_copy_said_to_be_backed_by_nothing_is_never_deleted_either_way() {
    // Arrange: a copy whose backing names no file of an original, as a
    // pairing gone wrong would hand over.
    let s = Setup::new();
    fs::write(s.path("scan/copy.bin"), [7u8; 4096]).expect("a file");
    let copy = Target {
        backing: Some(Backing::default()),
        ..s.seen("scan/copy.bin")
    };

    // Act
    let mut results = Vec::new();
    for way in [Way::Trash, Way::ForGood] {
        s.deleter().delete_all(
            &[(copy.clone(), way)],
            &Progress::default(),
            || {},
            |_, r| results.push(r),
        );
    }

    // Assert
    assert!(
        results.iter().all(|r| matches!(r, Err(Refused::Unbacked(_)))),
        "{results:?}"
    );
    assert!(s.path("scan/copy.bin").exists());
}

#[cfg(unix)]
#[test]
fn a_copy_whose_original_is_inside_it_reached_through_a_link_is_never_deleted_either_way() {
    // Arrange: deep/er/A holding three files, and `a` a link to it, as
    // following links (-L) shows one folder twice; `deep` said to be a
    // copy of `a`, file by file; and A's f1 a copy of the f1 seen in `a`.
    let s = Setup::new();
    let real = s.path("scan/deep/er/A");
    fs::create_dir_all(&real).expect("folders");
    for f in ["f1", "f2", "f3"] {
        fs::write(real.join(f), f.repeat(1000)).expect("a file");
    }
    std::os::unix::fs::symlink("deep/er/A", s.path("scan/a")).expect("a link");
    let folder = Target {
        backing: Some(Backing {
            files: ["f1", "f2", "f3"]
                .map(|f| (Path::new("er/A").join(f), s.seen(&format!("scan/a/{f}"))))
                .into(),
            ..Backing::default()
        }),
        ..s.seen("scan/deep")
    };
    let file = Target {
        backing: Some(Backing {
            files: vec![(PathBuf::new(), s.seen("scan/a/f1"))],
            ..Backing::default()
        }),
        ..s.seen("scan/deep/er/A/f1")
    };

    // Act
    let mut results = Vec::new();
    for way in [Way::Trash, Way::ForGood] {
        s.deleter().delete_all(
            &[(folder.clone(), way), (file.clone(), way)],
            &Progress::default(),
            || {},
            |_, r| results.push(r),
        );
    }

    // Assert
    assert!(
        results.len() == 4 && results.iter().all(|r| matches!(r, Err(Refused::Unbacked(_)))),
        "{results:?}"
    );
    for f in ["f1", "f2", "f3"] {
        assert_eq!(fs::read(real.join(f)).expect("still there"), f.repeat(1000).as_bytes());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_copy_that_is_its_original_mounted_elsewhere_too_or_holds_it_is_never_deleted_either_way() {
    // Arrange: deep/er/A holding a file, shown at `a` too by a bind mount;
    // `deep` said to be a copy of `a`, and the file of itself seen there.
    let s = Setup::new();
    let real = s.path("scan/deep/er/A");
    fs::create_dir_all(&real).expect("folders");
    fs::write(real.join("f1"), b"the only bytes").expect("a file");
    let Some(_bound) = Mounted::at(&s.path("scan/a"), &s.path("unused"), Some(&real)) else {
        return;
    };
    let backed_by_a = |place: &str, copy: &str| Target {
        backing: Some(Backing {
            files: vec![(PathBuf::from(place), s.seen("scan/a/f1"))],
            ..Backing::default()
        }),
        ..s.seen(copy)
    };
    let copies = [
        backed_by_a("er/A/f1", "scan/deep"),
        backed_by_a("", "scan/deep/er/A/f1"),
    ];

    for way in [Way::Trash, Way::ForGood] {
        // Act
        let mut results = Vec::new();
        s.deleter().delete_all(
            &copies.clone().map(|c| (c, way)),
            &Progress::default(),
            || {},
            |_, r| results.push(r),
        );

        // Assert
        assert!(
            matches!(&results[..], [Err(Refused::Unbacked(_)), Err(Refused::Unbacked(_))]),
            "{way:?}: {results:?}"
        );
        assert_eq!(fs::read(real.join("f1")).expect("still there"), b"the only bytes");
    }
}

#[test]
fn of_two_copies_each_holding_the_others_bytes_one_goes_and_the_last_stays_either_way() {
    for way in [Way::Trash, Way::ForGood] {
        // Arrange
        let s = Setup::new();
        let (one, two) = each_backing_the_other(&s);
        let mut results = Vec::new();

        // Act: both in one batch.
        s.deleter().delete_all(
            &[(one, way), (two, way)],
            &Progress::default(),
            || {},
            |i, r| {
                results.push((i, r));
            },
        );

        // Assert: the first went; the second's original with it, so it stayed.
        assert_eq!(
            results,
            [(0, Ok(())), (1, Err(Refused::Unbacked("its original is gone")))],
            "{way:?}"
        );
        assert!(!s.path("scan/one.bin").exists() && s.path("scan/two.bin").exists());
    }
}

#[test]
fn a_copy_is_compared_byte_for_byte_only_when_deleted_for_good() {
    // Arrange: one.bin backed by two.bin, which then gets other bytes, its
    // length and time as they were.
    let s = Setup::new();
    let (one, _) = each_backing_the_other(&s);
    let two = s.path("scan/two.bin");
    let then = fs::metadata(&two).and_then(|m| m.modified()).expect("a time");
    fs::write(&two, [8u8; 4096]).expect("other bytes");
    fs::File::options()
        .write(true)
        .open(&two)
        .and_then(|f| f.set_modified(then))
        .expect("its time back");

    // Act
    let for_good = s.deleter().delete_as(&one, Way::ForGood);
    let to_trash = s.deleter().delete_as(&one, Way::Trash);

    // Assert: for good, its bytes tell it from its original, and it stays;
    // to the Trash, where it can be got back, its original's name, length
    // and time are as the search saw them, so it goes.
    assert_eq!(for_good, Err(Refused::Unbacked("it differs from its original")));
    assert_eq!(to_trash, Ok(()));
    assert!(s.path("trash/one.bin").exists());
}

#[test]
fn a_copy_cut_short_by_a_crash_is_left_by_recover_as_what_held_its_bytes_was_not_written_down() {
    // Arrange: a copy's intent written, as before a crash; and a plain
    // file's.
    let s = Setup::new();
    let (one, _) = each_backing_the_other(&s);
    let plain = s.seen("scan/doomed.txt");
    let journal = Journal::at(s.path("journal.jsonl"));
    let mode = Mode::Permanent;
    journal.intend(journal::deleting(&one, &mode)).expect("written");
    journal.intend(journal::deleting(&plain, &mode)).expect("written");
    drop(journal);

    // Act
    let recovered = recover(&s.path("journal.jsonl"), &Protect::new(None, &s.path("scan"), &[])).expect("recovered");

    // Assert
    let results: Vec<_> = recovered.into_iter().map(|r| r.result).collect();
    assert_eq!(
        results,
        [
            Err(Refused::Unbacked("a copy, whose original recovery can't check")),
            Ok(())
        ]
    );
    assert!(one.path.exists() && !plain.path.exists());
}

#[test]
fn a_stop_while_copies_are_compared_leaves_every_one_of_them_and_nothing_for_recover() {
    // Arrange: asked to stop before anything is compared.
    let s = Setup::new();
    let (one, two) = each_backing_the_other(&s);
    let progress = Progress::default();
    progress.stop.store(true, Ordering::Relaxed);
    let mut said = 0;

    // Act
    s.deleter().delete_all(
        &[(one, Way::ForGood), (two, Way::ForGood)],
        &progress,
        || {},
        |_, _| {
            said += 1;
        },
    );

    // Assert
    assert_eq!(said, 0);
    assert!(s.path("scan/one.bin").exists() && s.path("scan/two.bin").exists());
    assert!(
        Journal::at(s.path("journal.jsonl"))
            .interrupted()
            .expect("readable")
            .is_empty()
    );
}

/// How long deleting a folder for good takes, file by file as tss does,
/// against the standard library's `remove_dir_all`, on two trees alike of
/// 20,000 small files in 200 folders.
#[test]
#[ignore = "a measurement: cargo test --release -p tss-delete folder_delete_speed -- --ignored --nocapture"]
fn folder_delete_speed() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = |name: &str| {
        let top = dir.path().join(name);
        for f in 0..200 {
            let folder = top.join(format!("d{f}"));
            fs::create_dir_all(&folder).expect("a folder");
            for i in 0..100 {
                fs::write(folder.join(format!("f{i}")), [1u8; 100]).expect("a file");
            }
        }
        top
    };
    // Each first in turn, so neither has the disk's cache to itself.
    let (mut file_by_file, mut at_once) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
    for round in 0..2 {
        let (ours, std) = (tree(&format!("ours{round}")), tree(&format!("std{round}")));
        let mut time_ours = || {
            let began = std::time::Instant::now();
            remove::folder(&ours, 0, &Progress::default()).expect("deleted");
            file_by_file += began.elapsed();
        };
        let mut time_std = || {
            let began = std::time::Instant::now();
            fs::remove_dir_all(&std).expect("deleted");
            at_once += began.elapsed();
        };
        if round == 0 {
            time_ours();
            time_std();
        } else {
            time_std();
            time_ours();
        }
    }
    let (file_by_file, at_once) = (file_by_file / 2, at_once / 2);
    println!("20,000 files: file by file {file_by_file:.2?}; remove_dir_all {at_once:.2?}");
}

/// The user the Linux Trash test trashes as: not root, who may write
/// anywhere, so meets a disk with no Trash it may use.
#[cfg(target_os = "linux")]
const A_USER: u32 = 1000;

/// Set in the test's own run as [`A_USER`]: the folder root set up.
#[cfg(target_os = "linux")]
const TRASHING_IN: &str = "TSS_TEST_TRASHING_IN";

/// Changes the owner of `path` and everything below it to [`A_USER`].
#[cfg(target_os = "linux")]
fn give_to_a_user(path: &Path) {
    std::os::unix::fs::lchown(path, Some(A_USER), Some(A_USER)).expect("its owner changed");
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        for e in fs::read_dir(path).expect("a folder").flatten() {
            give_to_a_user(&e.path());
        }
    }
}

/// Runs this test again as [`A_USER`], to trash `item` with the home
/// Trash in `data`; what came of it, as that run says.
#[cfg(target_os = "linux")]
fn trash_as_a_user(dir: &Path, item: &str, data: &Path) -> String {
    use std::os::unix::process::CommandExt;
    let out = std::process::Command::new(std::env::current_exe().expect("the test's own program"))
        .args([
            "tests::trashing_from_a_disk_with_no_trash_the_user_may_use_refuses_rather_than_copy_it_home",
            "--exact",
            "--nocapture",
        ])
        .env(TRASHING_IN, dir.join(item))
        .env("XDG_DATA_HOME", data)
        .env("HOME", data)
        .uid(A_USER)
        .gid(A_USER)
        .output()
        .expect("the test runs as a user");
    let said = String::from_utf8_lossy(&out.stdout);
    said.lines()
        .find_map(|l| l.strip_prefix("trashed: "))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("no result: {said}{}", String::from_utf8_lossy(&out.stderr)))
}

#[cfg(target_os = "linux")]
#[test]
fn trashing_from_a_disk_with_no_trash_the_user_may_use_refuses_rather_than_copy_it_home() {
    // The run as a user: trashes the item root set up, and says how it went.
    if let Some(item) = std::env::var_os(TRASHING_IN) {
        let item = PathBuf::from(item);
        let d = Deleter::new(
            Mode::Trash,
            Protect::new(None, item.parent().expect("a folder"), &[]),
            Journal::at(PathBuf::from(std::env::var_os("XDG_DATA_HOME").expect("set")).join("journal.jsonl")),
        );
        println!("trashed: {:?}", d.delete(&seen_at(item)));
        return;
    }
    // Arrange, as root: a disk whose top only root may write, as a data
    // disk's is, with a folder of the user's on it; the user's home, and
    // so their Trash, on another.
    if tss_os::user::uid() != 0 {
        eprintln!("only root can mount a disk here, so nothing is tested");
        return;
    }
    let s = Setup::new();
    let Some(_disk) = Mounted::at(&s.path("vol"), &s.path("disk.img"), None) else {
        return;
    };
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path, m: u32| fs::set_permissions(p, fs::Permissions::from_mode(m)).expect("its mode");
    mode(s.dir.path(), 0o755);
    mode(&s.path("vol"), 0o755);
    for item in ["mine/doomed", "mine/kept"] {
        fs::create_dir_all(s.path(&format!("vol/{item}/inner"))).expect("folders");
        fs::write(s.path(&format!("vol/{item}/inner/x")), b"the user's").expect("a file");
    }
    fs::create_dir_all(s.path("data")).expect("the user's data folder");
    give_to_a_user(&s.path("vol/mine"));
    give_to_a_user(&s.path("data"));
    let home_trash = |item: &str| s.path("data/Trash/files").join(item).exists();

    // Act: trashed with no Trash on its disk; then with the disk's top open
    // to the user, who may then make one there.
    let refused = trash_as_a_user(&s.path("vol"), "mine/doomed", &s.path("data"));
    mode(&s.path("vol"), 0o1777);
    let trashed = trash_as_a_user(&s.path("vol"), "mine/kept", &s.path("data"));

    // Assert: refused, not copied into the home Trash, and still there; once
    // the disk can have a Trash, moved into it.
    assert!(
        refused.starts_with("Err(Failed("),
        "{refused}, in the home Trash: {}",
        home_trash("doomed")
    );
    assert!(s.path("vol/mine/doomed/inner/x").exists(), "{refused}");
    assert!(!home_trash("doomed"), "copied into the home Trash");
    assert_eq!(trashed, "Ok(())");
    assert!(s.path(&format!("vol/.Trash-{A_USER}/files/kept/inner/x")).exists());
    assert!(!home_trash("kept"));
}

#[cfg(target_os = "macos")]
#[test]
fn a_copy_whose_resource_fork_its_original_lacks_is_never_deleted_either_way_and_one_alike_is() {
    // Arrange: files alike but for a fork, one kind with no other bytes, as
    // old fonts have none: each alone, and in a folder.
    for (bytes, in_folder) in [(&b"alike"[..], false), (b"alike", true), (b"", true)] {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (original, copy) = (dir.path().join("original"), dir.path().join("copy"));
        for at in [&original, &copy] {
            let file = if in_folder { at.join("font") } else { at.clone() };
            fs::create_dir_all(file.parent().expect("a folder")).expect("a folder");
            fs::write(&file, bytes).expect("a file");
            fs::write(
                file.with_file_name(format!("other {}", at.display()).replace('/', ":")),
                b"",
            )
            .expect("a file");
        }
        let forked = if in_folder { copy.join("font") } else { copy.clone() };
        fs::write(forked.join("..namedfork/rsrc"), b"only here").expect("a fork");
        let seen = |p: &Path| {
            let m = fs::symlink_metadata(p).expect("there");
            let expect = if m.is_dir() {
                Expect::Dir { inode: 0 }
            } else {
                Expect::File {
                    kind: Kind::File,
                    size: m.len(),
                    mtime: tss_os::time::unix_seconds(m.modified().expect("a time")),
                }
            };
            Target::new(p.to_owned(), expect)
        };
        let place = if in_folder { "font" } else { "" };
        let held_by = if in_folder {
            original.join("font")
        } else {
            original.clone()
        };
        let target = Target {
            backing: Some(Backing {
                files: vec![(place.into(), seen(&held_by))],
                ..Backing::default()
            }),
            ..seen(&copy)
        };
        let deleter = Deleter::new(
            Mode::Folder(dir.path().join("trash")),
            Protect::new(None, &dir.path().join("root"), &[]),
            Journal::at(dir.path().join("journal.jsonl")),
        );

        for way in [Way::Trash, Way::ForGood] {
            // Act
            let mut results = Vec::new();
            deleter.delete_all(
                &[(target.clone(), way)],
                &Progress::default(),
                || {},
                |_, r| results.push(r),
            );

            // Assert
            let case = format!("{} bytes, in a folder {in_folder}, {way:?}: {results:?}", bytes.len());
            assert!(matches!(&results[..], [Err(Refused::Unbacked(_))]), "{case}");
            assert_eq!(
                fs::read(forked.join("..namedfork/rsrc")).expect("the fork"),
                b"only here",
                "{case}"
            );
        }

        // Arrange: the original given the same fork, its time put back.
        let then = fs::metadata(&held_by).and_then(|m| m.modified()).expect("a time");
        fs::write(held_by.join("..namedfork/rsrc"), b"only here").expect("a fork");
        fs::File::open(&held_by)
            .and_then(|f| f.set_modified(then))
            .expect("its time back");

        // Act
        let result = deleter.delete_as(&target, Way::Trash);

        // Assert
        assert_eq!(result, Ok(()), "{} bytes, in a folder {in_folder}", bytes.len());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_copied_folder_with_an_icon_of_its_own_goes_only_where_the_original_s_is_the_same() {
    // Arrange: folders alike, each with a file holding nothing but a
    // resource fork, as a folder's own icon is kept: the same in both,
    // another, missing, and the copy's own reached through a link.
    for (case, goes) in [("same", true), ("other", false), ("missing", false), ("own", false)] {
        for way in [Way::Trash, Way::ForGood] {
            let s = Setup::new();
            for (at, icon) in [("original", case), ("copy", "same")] {
                fs::create_dir_all(s.path("scan").join(at)).expect("a folder");
                fs::write(s.path("scan").join(at).join("photo"), b"the same bytes").expect("a file");
                let file = s.path("scan").join(at).join("Icon\r");
                match icon {
                    "missing" => {}
                    "own" => std::os::unix::fs::symlink("../copy", s.path("scan/original/copy")).expect("a link"),
                    icon => {
                        fs::write(&file, b"").expect("a file");
                        fs::write(file.join("..namedfork/rsrc"), icon).expect("a fork");
                    }
                }
            }
            let original = match case {
                "own" => s.path("scan/original/copy"),
                _ => s.path("scan/original"),
            };
            let copy = Target {
                backing: Some(Backing {
                    files: vec![("photo".into(), s.seen("scan/original/photo"))],
                    folder: Some(original),
                }),
                ..s.seen("scan/copy")
            };

            // Act
            let result = s.deleter().delete_as(&copy, way);

            // Assert
            if goes {
                assert_eq!(result, Ok(()), "{case}, {way:?}");
                assert!(!s.path("scan/copy").exists(), "{case}, {way:?}");
            } else {
                assert!(
                    matches!(result, Err(Refused::Unbacked(_))),
                    "{case}, {way:?}: {result:?}"
                );
                let fork = fs::read(s.path("scan/copy/Icon\r/..namedfork/rsrc"));
                assert_eq!(fork.expect("still there"), b"same", "{case}, {way:?}");
            }
        }
    }
}
