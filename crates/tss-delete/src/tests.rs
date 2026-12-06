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
        let path = self.path(p);
        let meta = fs::symlink_metadata(&path).expect("there");
        let expect = if meta.is_dir() {
            Expect::Dir {
                inode: identity(&meta).unwrap_or(0),
            }
        } else {
            Expect::File {
                kind: Kind::File,
                size: meta.len(),
                mtime: meta
                    .modified()
                    .expect("a time")
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("after 1970")
                    .as_secs() as i64,
            }
        };
        Target { path, expect }
    }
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
            Some("it is the folder being scanned"),
            Some("the config file protects it"),
            None,
        ]
    );
    assert_eq!(protect.refuses(Path::new("/")), Some("it is the top of the disk"));
    assert!(protect.refuses(Path::new("/usr/bin/ls")).is_some());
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
