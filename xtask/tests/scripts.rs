//! The rule that scripts run disk tools only on the fixture (plan, section 2.2).
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Scripts that run no disk tool, so the rule doesn't apply. Every other
/// script in `scripts/` is held to it, so a new one is checked unless it is
/// added here on purpose.
const NO_DISK_TOOL: &[&str] = &["html_to_text.py", "session-text.py"];

fn scripts() -> Vec<PathBuf> {
    let dir = xtask::repo_root().join("scripts");
    let mut out: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("scripts/")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.is_file())
        .filter(|p| !NO_DISK_TOOL.contains(&p.file_name().and_then(|n| n.to_str()).unwrap_or("")))
        .collect();
    out.sort();
    out
}

#[test]
fn every_script_that_runs_a_disk_tool_refuses_a_path_outside_the_fixture() {
    // Arrange: an empty folder, so nothing is read even if a script runs.
    let outside = tempfile::tempdir().expect("temporary folder");
    let scripts = scripts();
    assert!(!scripts.is_empty(), "scripts/ holds the fixture scripts");

    for script in scripts {
        // Act
        let out = Command::new(&script)
            .arg(outside.path())
            .output()
            .expect("the script runs");

        // Assert: refused by the guard, before anything ran.
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{} wasn't refused: {err}", script.display());
        assert!(err.starts_with("refusing to run"), "{}: {err}", script.display());
    }
}

/// A copy of the repo's guard in a made-up repo, so the guard can be tried
/// on fixture folders of the test's making.
struct Repo {
    tmp: tempfile::TempDir,
}

impl Repo {
    fn new(marked: bool) -> Repo {
        let tmp = tempfile::tempdir().expect("temporary folder");
        let lib = tmp.path().join("scripts/lib");
        fs::create_dir_all(&lib).expect("scripts/lib");
        fs::copy(
            xtask::repo_root().join("scripts/lib/fixture-guard.sh"),
            lib.join("fixture-guard.sh"),
        )
        .expect("copy");
        fs::create_dir_all(tmp.path().join("fixtures/small/a")).expect("a fixture");
        if marked {
            fs::write(tmp.path().join("fixtures/.tss-fixture"), "").expect("marker");
        }
        Repo { tmp }
    }

    fn root(&self) -> &Path {
        self.tmp.path()
    }

    /// Runs the guard on `path`, from the repo's root.
    fn guard(&self, path: &str) -> Output {
        Command::new("bash")
            .current_dir(self.root())
            .args([
                "-c",
                r#"source scripts/lib/fixture-guard.sh && require_fixture "$1""#,
                "guard",
                path,
            ])
            .output()
            .expect("bash runs")
    }
}

fn accepted(out: &Output) -> bool {
    out.status.success()
}

#[test]
fn the_guard_accepts_a_path_inside_a_marked_fixture_folder_and_says_where_it_leads() {
    // Arrange
    let repo = Repo::new(true);

    // Act
    let out = repo.guard("fixtures/small/a");

    // Assert
    assert!(accepted(&out), "{}", String::from_utf8_lossy(&out.stderr));
    let printed = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let want = repo.root().join("fixtures/small/a").canonicalize().expect("exists");
    assert_eq!(Path::new(&printed), want);
}

#[test]
fn the_guard_refuses_every_way_out_of_the_fixture_folder() {
    // Arrange
    let repo = Repo::new(true);
    let elsewhere = tempfile::tempdir().expect("temporary folder");
    symlink(elsewhere.path(), repo.root().join("fixtures/small/escape")).expect("a link out");
    symlink("no-such-target", repo.root().join("fixtures/small/dangling")).expect("a link to nothing");
    let outside = elsewhere.path().to_string_lossy().into_owned();

    for path in [
        outside.as_str(),
        "fixtures",
        "fixtures/",
        "fixtures/small/../..",
        "fixtures/small/escape",
        "fixtures/small/dangling",
        "fixtures/small/no-such-folder",
        "",
    ] {
        // Act
        let out = repo.guard(path);

        // Assert
        assert!(!accepted(&out), "{path:?} was accepted");
        assert_eq!(out.status.code(), Some(2), "{path:?}");
    }
}

#[test]
fn without_the_marker_the_guard_refuses_even_the_fixture_folder() {
    // Arrange
    let repo = Repo::new(false);

    // Act
    let out = repo.guard("fixtures/small/a");

    // Assert
    assert!(!accepted(&out));
    assert!(String::from_utf8_lossy(&out.stderr).contains("marker"));
}
