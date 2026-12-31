//! The rule that scripts run disk tools only on the fixture (plan, section 2.2).
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Scripts that run no disk tool, so the rule doesn't apply. Every other
/// script in `scripts/` is held to it, so a new one is checked unless it is
/// added here on purpose. The RAM guard runs whatever it is given, and what
/// it is given is held to the rule on its own.
const NO_DISK_TOOL: &[&str] = &["html_to_text.py", "ram-guard.sh"];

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

/// Runs `scripts/ram-guard.sh` with `args`.
fn ram_guard(args: &[&str]) -> Output {
    Command::new(xtask::repo_root().join("scripts/ram-guard.sh"))
        .args(args)
        .output()
        .expect("the RAM guard runs")
}

#[test]
fn the_ram_guard_passes_the_commands_exit_status_through() {
    // Act: with limits no machine is past, however short of memory it is.
    let out = ram_guard(&["--floor", "0", "--swap", "999999999", "--", "sh", "-c", "exit 3"]);

    // Assert
    assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn the_ram_guard_kills_the_command_and_everything_it_started_when_memory_runs_short() {
    // Arrange: a floor no machine is above, and a command that starts a
    // child and says its process id.
    let tmp = tempfile::tempdir().expect("temporary folder");
    let pid_file = tmp.path().join("child");
    let script = format!("sleep 30 & echo $! > '{}'; wait", pid_file.display());
    let started = std::time::Instant::now();

    // Act
    let out = ram_guard(&["--floor", "99999999", "--", "sh", "-c", &script]);
    let took = started.elapsed();

    // Assert: stopped well before the command's 30 s, however loaded the
    // machine, saying why; and the child went with it.
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(42), "{err}");
    assert!(took.as_secs() < 15, "took {took:?}");
    assert!(err.contains("TRIGGER: available RAM"), "{err}");
    let pid = std::fs::read_to_string(&pid_file).expect("the child's id");
    // The shell's own kill: a system may have no kill program, and a
    // missing one must not pass for a child gone.
    let alive = || {
        std::process::Command::new("sh")
            .args(["-c", &format!("kill -0 {}", pid.trim())])
            .stderr(std::process::Stdio::null())
            .status()
            .expect("sh runs")
            .success()
    };
    // Killed, it may take a moment to be reaped.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while alive() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(!alive(), "the command's child outlived it");
}
