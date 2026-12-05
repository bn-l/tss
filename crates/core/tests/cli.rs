//! End-to-end tests (plan, section 12.2): each builds a tree in a temporary
//! folder, runs the real `tss` on it the way a user would, and checks what
//! comes out: stdout, stderr, the exit code and the log.
#![cfg(unix)]

use std::ffi::OsStr;
use std::fs::{self, File, Permissions};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cap_std::ambient_authority;
use cap_std::fs::Dir;
use serde_json::Value as Json;

/// A temporary folder for one test: the tree to scan in `tree/`, and tss's
/// own files beside it, so a test never touches the user's.
struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Sandbox {
        let dir = tempfile::tempdir().expect("a temporary folder");
        fs::create_dir(dir.path().join("tree")).expect("the tree's folder");
        Sandbox { dir }
    }

    fn tree(&self) -> PathBuf {
        self.dir.path().join("tree")
    }

    fn state(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Runs `tss` with `args`, its config, cache, log and trash inside the
    /// sandbox, and no progress on stderr.
    fn tss<I, S>(&self, args: I) -> Output
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Command::new(env!("CARGO_BIN_EXE_tss"))
            .args(["--progress", "none"])
            .args(args)
            .env("TSS_CONFIG_PATH", self.state("config.json"))
            .env("TSS_CACHE_DIR", self.state("cache"))
            .env("TSS_LOG", self.state("tss.log"))
            .env("TSS_TRASH_DIR", self.state("trash"))
            .output()
            .expect("tss runs")
    }

    fn log(&self) -> String {
        fs::read_to_string(self.state("tss.log")).unwrap_or_default()
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("stdout is UTF-8")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn json(out: &Output) -> Json {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)))
}

/// Every `"path"` anywhere in `json`.
fn paths(json: &Json, out: &mut Vec<String>) {
    match json {
        Json::Object(o) => {
            if let Some(Json::String(p)) = o.get("path") {
                out.push(p.clone());
            }
            o.values().for_each(|v| paths(v, out));
        }
        Json::Array(a) => a.iter().for_each(|v| paths(v, out)),
        _ => {}
    }
}

fn os(bytes: &[u8]) -> &OsStr {
    OsStr::from_bytes(bytes)
}

#[test]
fn every_odd_name_comes_out_escaped_and_no_raw_control_character_reaches_the_terminal() {
    // Arrange: a folder named after each odd name, holding a file of the
    // same name. APFS refuses names that aren't UTF-8; Linux takes them.
    let s = Sandbox::new();
    let mut names: Vec<(Vec<u8>, String)> = vec![
        (b"evil\x1b[31mred".to_vec(), r"evil\x1b[31mred".into()),
        (b"two\nlines".to_vec(), r"two\nlines".into()),
        (b"tab\there".to_vec(), r"tab\there".into()),
        ("gnp.\u{202e}exe".into(), r"gnp.\u{202e}exe".into()),
        ("zero\u{200d}width".into(), r"zero\u{200d}width".into()),
        ("日本語 😀".into(), "日本語 😀".into()),
        (b"-n".to_vec(), "-n".into()),
        (b"--help".to_vec(), "--help".into()),
        (b"back\\slash".to_vec(), r"back\\slash".into()),
        (vec![b'a'; 255], "a".repeat(255)),
    ];
    if cfg!(target_os = "linux") {
        names.push((b"not-utf8-\xff\xfe".to_vec(), r"not-utf8-\xff\xfe".into()));
    }
    for (name, _) in &names {
        let folder = s.tree().join(os(name));
        fs::create_dir(&folder).expect("make the folder");
        fs::write(folder.join(os(name)), b"x").expect("make the file");
    }
    let tree = s.tree();

    // Act
    let text = s.tss([
        OsStr::new("-n"),
        OsStr::new("-d1"),
        OsStr::new("-t100"),
        tree.as_os_str(),
    ]);
    let as_json = s.tss([
        OsStr::new("-n"),
        OsStr::new("-d1"),
        OsStr::new("-t100"),
        OsStr::new("--format=json"),
        tree.as_os_str(),
    ]);

    // Assert
    assert!(text.status.success(), "{}", stderr(&text));
    let out = stdout(&text);
    let raw: Vec<char> = out.chars().filter(|&c| c.is_control() && c != '\n').collect();
    assert!(raw.is_empty(), "raw control characters {raw:?} in:\n{out}");
    let mut found = Vec::new();
    paths(&json(&as_json), &mut found);
    for (_, escaped) in &names {
        assert!(
            out.contains(&format!("/{escaped}\n")),
            "the folder {escaped} in:\n{out}"
        );
        assert!(
            out.contains(&format!("/{escaped}/{escaped}\n")),
            "the file {escaped} in:\n{out}"
        );
        assert!(
            found.iter().any(|p| p.ends_with(&format!("/{escaped}"))),
            "{escaped} in the JSON"
        );
    }
}

#[test]
fn a_tree_thousands_of_levels_deep_is_scanned_to_the_bottom() {
    // Arrange: far past PATH_MAX, made relative to an open handle. APFS
    // makes each level cost more the deeper it is, so 5,000 levels take
    // over a minute there: macOS gets 1,000, still twice its PATH_MAX of
    // 1,024 bytes in levels alone, and Linux gets 5,000.
    const DEPTH: usize = if cfg!(target_os = "macos") { 1_000 } else { 5_000 };
    let s = Sandbox::new();
    let top = Dir::open_ambient_dir(s.tree(), ambient_authority()).expect("open the tree");
    let mut dir = top.open_dir(".").expect("open the tree");
    for _ in 0..DEPTH {
        dir.create_dir("d").expect("make a level");
        dir = dir.open_dir("d").expect("open a level");
    }
    dir.write("bottom.txt", b"found").expect("the file at the bottom");
    drop(dir);
    let tree = s.tree();

    // Act
    let out = s.tss([OsStr::new("-t1"), OsStr::new("--format=json"), tree.as_os_str()]);

    // Assert
    assert!(out.status.success(), "{}", stderr(&out));
    let scan = &json(&out)[0];
    assert_eq!(scan["items"], DEPTH as u64 + 1, "every level and the file");
    let bottom = scan["largest_files"][0]["path"].as_str().expect("the bottom file");
    assert!(
        bottom.ends_with(&format!("{}/bottom.txt", "/d".repeat(DEPTH))),
        "{}",
        &bottom[..80]
    );
    remove_deep(&top);
}

/// Removes the chain of `d` folders under `top` from the top down, with one
/// handle open at a time, where a recursive delete would hold one per level.
fn remove_deep(top: &Dir) {
    loop {
        let first = top.open_dir("d").expect("open the first level");
        if !first.exists("d") {
            first.remove_file("bottom.txt").expect("remove the file");
            drop(first);
            top.remove_dir("d").expect("remove the last level");
            return;
        }
        first.rename("d", top, "next").expect("lift the second level");
        drop(first);
        top.remove_dir("d").expect("remove the emptied level");
        top.rename("next", top, "d").expect("rename it into place");
    }
}

#[test]
fn a_file_with_names_in_two_folders_counts_once_above_them_and_as_shared_in_each() {
    // Arrange: one file named in a/ and b/, and a third time outside the tree.
    let s = Sandbox::new();
    let tree = s.tree();
    fs::create_dir(tree.join("a")).expect("a");
    fs::create_dir(tree.join("b")).expect("b");
    fs::write(tree.join("a/f"), vec![7u8; 20_000]).expect("the file");
    fs::hard_link(tree.join("a/f"), tree.join("b/g")).expect("a second name");
    fs::hard_link(tree.join("a/f"), s.state("outside")).expect("a third name");
    let size = |p: &Path| fs::symlink_metadata(p).expect("stat").blocks() * 512;
    let file = size(&tree.join("a/f"));

    // Act
    let out = s.tss([OsStr::new("-d1"), OsStr::new("--format=json"), tree.as_os_str()]);

    // Assert
    assert!(out.status.success(), "{}", stderr(&out));
    let root = &json(&out)[0];
    let folder = |name: &str| {
        root["folders"]
            .as_array()
            .expect("folders")
            .iter()
            .find(|f| f["path"].as_str().is_some_and(|p| p.ends_with(&format!("/{name}"))))
            .cloned()
            .expect("the folder")
    };
    let (a, b) = (folder("a"), folder("b"));
    assert_eq!(a["allocated"], size(&tree.join("a")) + file);
    assert_eq!(b["allocated"], size(&tree.join("b")) + file);
    let whole = size(&tree) + size(&tree.join("a")) + size(&tree.join("b")) + file;
    assert_eq!(root["allocated"], whole, "the file counts once above both folders");
    assert_eq!((&a["shared"], &b["shared"]), (&Json::from(file), &Json::from(file)));
    assert_eq!(root["shared"], file, "the third name is outside the tree");
}

#[test]
fn special_files_are_counted_and_never_read() {
    // Arrange: a sparse file, an empty one, a named pipe nobody writes to,
    // a socket and a symlink.
    let s = Sandbox::new();
    let tree = s.tree();
    File::create(tree.join("sparse.img"))
        .and_then(|f| f.set_len(1 << 30))
        .expect("a sparse file");
    File::create(tree.join("empty")).expect("an empty file");
    let made = Command::new("mkfifo")
        .arg(tree.join("pipe"))
        .status()
        .expect("mkfifo runs");
    assert!(made.success());
    let _socket = std::os::unix::net::UnixListener::bind(tree.join("sock")).expect("a socket");
    std::os::unix::fs::symlink("sparse.img", tree.join("link")).expect("a symlink");

    // Act
    let out = s.tss([OsStr::new("-d0"), OsStr::new("--format=json"), tree.as_os_str()]);

    // Assert: a read of the pipe would have hung the scan.
    assert!(out.status.success(), "{}", stderr(&out));
    let root = &json(&out)[0];
    assert_eq!(root["items"], 5);
    assert!(root["apparent"].as_u64().expect("a size") >= 1 << 30);
    assert!(
        root["allocated"].as_u64().expect("a size") < 1 << 20,
        "the sparse file's hole takes no space"
    );
}

/// Gives a folder its permissions back when the test ends, passing or not,
/// so the temporary folder can be deleted.
struct Unlock(PathBuf);

impl Drop for Unlock {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, Permissions::from_mode(0o755));
    }
}

#[test]
fn an_unreadable_folder_is_reported_its_totals_are_marked_and_the_exit_code_is_1() {
    // Arrange
    let s = Sandbox::new();
    let tree = s.tree();
    for (folder, file) in [("locked", "secret"), ("open", "fine")] {
        fs::create_dir(tree.join(folder)).expect("folder");
        fs::write(tree.join(folder).join(file), vec![1u8; 9_000]).expect("file");
    }
    let locked = tree.join("locked");
    fs::set_permissions(&locked, Permissions::from_mode(0o000)).expect("lock it");
    let _unlock = Unlock(locked.clone());
    if fs::read_dir(&locked).is_ok() {
        eprintln!("skipped: this user can read any folder, so none can be made unreadable");
        return;
    }

    // Act
    let out = s.tss([OsStr::new("-n"), OsStr::new("-d1"), tree.as_os_str()]);

    // Assert
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains(&format!("! opening {}: Permission denied", locked.display())),
        "{err}"
    );
    let text = stdout(&out);
    let line = |end: &str| {
        text.lines()
            .find(|l| l.ends_with(end))
            .unwrap_or_else(|| panic!("{end} in:\n{text}"))
    };
    assert!(
        line(&tree.display().to_string()).trim_start().starts_with('≥'),
        "the root's total is a lower bound"
    );
    assert!(line("/locked").trim_start().starts_with('≥'));
    assert!(
        !line("/open").trim_start().starts_with('≥'),
        "a folder read in full isn't marked"
    );
}

#[test]
fn a_root_that_doesnt_exist_exits_with_2_and_the_other_roots_are_still_printed() {
    // Arrange
    let s = Sandbox::new();
    let missing = s.state("no-such-folder");
    let tree = s.tree();

    // Act
    let out = s.tss([OsStr::new("-s"), missing.as_os_str(), tree.as_os_str()]);

    // Assert
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains(&format!("opening {}: No such file or directory", missing.display())),
        "{}",
        stderr(&out)
    );
    assert!(
        stdout(&out).trim_end().ends_with(&tree.display().to_string()),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_flag_beats_the_config_file_which_beats_the_default() {
    // Arrange
    let s = Sandbox::new();
    fs::write(s.state("config.json"), r#"{ "scan": { "threads": 3 } }"#).expect("config");
    let tree = s.tree();

    // Act
    let from_file = s.tss([tree.as_os_str()]);
    let from_flag = s.tss([OsStr::new("-j5"), tree.as_os_str()]);
    let without = s.tss([OsStr::new("--no-config"), OsStr::new("-j7"), tree.as_os_str()]);

    // Assert: the log records each scan's thread count.
    for out in [&from_file, &from_flag, &without] {
        assert!(out.status.success(), "{}", stderr(out));
    }
    let log = s.log();
    let counts: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("scan finished"))
        .filter_map(|l| l.split(" threads=").nth(1)?.split(' ').next())
        .map(str::trim)
        .collect();
    assert_eq!(counts, ["3", "5", "7"]);
}

#[test]
fn an_unknown_key_in_the_config_file_is_reported_with_the_nearest_one_and_ignored() {
    // Arrange
    let s = Sandbox::new();
    fs::write(
        s.state("config.json"),
        r#"{ "scan": { "thread": 2, "stall-timeout": "soon" }, "skan": {} }"#,
    )
    .expect("config");
    let tree = s.tree();

    // Act
    let out = s.tss([tree.as_os_str()]);

    // Assert
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains(r#""scan" has no setting "thread"; did you mean "threads"?"#),
        "{err}"
    );
    assert!(
        err.contains(r#"there's no group "skan"; did you mean "scan"?"#),
        "{err}"
    );
    assert!(err.contains(r#""stall-timeout" in "scan""#), "{err}");
}

#[test]
fn a_config_file_that_isnt_json_stops_tss_with_2() {
    // Arrange
    let s = Sandbox::new();
    fs::write(s.state("config.json"), "{ scan: threads = 2 }").expect("config");
    let tree = s.tree();

    // Act
    let out = s.tss([tree.as_os_str()]);

    // Assert
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("isn't valid JSON"), "{}", stderr(&out));
}

#[test]
fn a_tree_changing_while_it_is_scanned_never_crashes_the_scan() {
    // Arrange: a thread makes and deletes files the whole time.
    let s = Sandbox::new();
    let tree = s.tree();
    for d in 0..40 {
        let folder = tree.join(format!("f{d}"));
        fs::create_dir(&folder).expect("folder");
        for f in 0..50 {
            fs::write(folder.join(format!("{f}")), b"data").expect("file");
        }
    }
    let stop = Arc::new(AtomicBool::new(false));
    let churn = {
        let (stop, tree) = (Arc::clone(&stop), tree.clone());
        std::thread::spawn(move || {
            let mut i = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let folder = tree.join(format!("f{}", i % 40));
                let _ = fs::remove_file(folder.join(format!("{}", i % 50)));
                let _ = fs::write(folder.join(format!("new-{i}")), b"more");
                let _ = fs::remove_dir_all(tree.join(format!("g{}", i.wrapping_sub(3) % 7)));
                let _ = fs::create_dir_all(tree.join(format!("g{}/h", i % 7)));
                i += 1;
            }
        })
    };

    // Act
    let runs: Vec<Output> = (0..5)
        .map(|_| s.tss([OsStr::new("-d2"), OsStr::new("--format=json"), tree.as_os_str()]))
        .collect();
    stop.store(true, Ordering::Relaxed);
    churn.join().expect("the churn thread");

    // Assert: whatever it found, each scan ended normally with whole output.
    for out in &runs {
        assert!(matches!(out.status.code(), Some(0 | 1)), "{}", stderr(out));
        assert!(!stderr(out).contains("crashed"), "{}", stderr(out));
        json(out);
    }
}

#[test]
fn help_lists_the_scanning_settings_before_the_flags_of_one_run() {
    // Arrange
    let s = Sandbox::new();

    // Act
    let out = s.tss(["--help"]);

    // Assert
    let help = stdout(&out);
    let at = |heading: &str| help.find(heading).unwrap_or_else(|| panic!("{heading} in:\n{help}"));
    assert!(at("Scanning:") < at("Without the UI:"), "{help}");
    for flag in [
        "--one-file-system",
        "--threads",
        "--stall-timeout",
        "--summarize",
        "--no-config",
    ] {
        assert!(help.contains(flag), "{flag} in:\n{help}");
    }
}

#[test]
fn totals_match_du_on_the_fixtures() {
    // Arrange: whichever fixtures exist; `just fixture` makes them.
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let s = Sandbox::new();
    let mut checked = Vec::new();
    for size in ["small", "large"] {
        let fixture = fixtures.join(size);
        if !fixtures.join(".tss-fixture").exists() || !fixture.is_dir() {
            continue;
        }

        // Act
        let du = Command::new("du").arg("-sk").arg(&fixture).output().expect("du runs");
        let tss = s.tss([OsStr::new("-s"), OsStr::new("--format=json"), fixture.as_os_str()]);

        // Assert
        let du_kib: u64 = String::from_utf8_lossy(&du.stdout)
            .split_whitespace()
            .next()
            .and_then(|n| n.parse().ok())
            .expect("du prints a size");
        let allocated = json(&tss)[0]["allocated"].as_u64().expect("a size");
        assert_eq!(allocated / 1024, du_kib, "{size}: tss and du -sk disagree");
        checked.push(size);
    }
    if checked.is_empty() {
        eprintln!("skipped: no fixture to compare on; make one with `just fixture`");
    }
}
