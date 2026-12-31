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
use tss_strings::STRINGS;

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

    // Act: the largest file, then every level's folder.
    let out = s.tss([OsStr::new("-t1"), OsStr::new("--format=json"), tree.as_os_str()]);
    let depth = DEPTH.to_string();
    let levels = s.tss([
        OsStr::new("-d"),
        OsStr::new(&depth),
        OsStr::new("--format=json"),
        tree.as_os_str(),
    ]);

    // Assert
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(levels.status.success(), "{}", stderr(&levels));
    // Read as text: a JSON reader stops at 128 levels of nesting.
    let printed = stdout(&levels);
    assert_eq!(printed.matches("\"path\":").count(), DEPTH + 1, "every level's folder");
    assert!(
        printed.contains(&format!("{}\",", "/d".repeat(DEPTH))),
        "down to the bottom folder"
    );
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

#[test]
fn flags_that_cant_go_together_are_refused_before_anything_is_read_and_the_rest_print_what_they_should() {
    // Arrange
    let s = Sandbox::new();
    fs::write(s.tree().join("a.bin"), vec![1u8; 2_000]).expect("a file");
    let tree = s.tree();
    let run = |args: &[&str]| s.tss(args.iter().map(OsStr::new).chain([tree.as_os_str()]));
    let exported = s.state("out.json");
    let exported_arg = exported.to_string_lossy().into_owned();

    // Act
    let refused = [
        run(&["--duplicates", "--format", "csv"]),
        run(&["-s", "--format", "folded"]),
        run(&["-o", "out.txt"]),
        run(&["--format", "ncdu-json", "--include", "*.bin"]),
    ];
    let recover = s.tss(["--read-only", "--recover"]);
    let summary = run(&["-s", "--format", "csv"]);
    let written = run(&["--format", "json", "-o", &exported_arg]);
    let every = run(&["-t", "18446744073709551615", "--format", "json"]);

    // Assert: each refusal says why, and nothing was read or printed.
    for out in &refused {
        assert_eq!(out.status.code(), Some(2), "{}", stderr(out));
        assert!(stdout(out).is_empty(), "{}", stdout(out));
        assert!(!stderr(out).is_empty());
    }
    assert!(!s.log().contains("the scan finished"), "{}", s.log());
    assert_eq!(recover.status.code(), Some(2));
    assert!(stderr(&recover).contains("--read-only"), "{}", stderr(&recover));
    let row = stdout(&summary).lines().nth(1).map(str::to_owned).unwrap_or_default();
    assert!(
        row.ends_with(&*tree.to_string_lossy()),
        "the summary names its folder: {row}"
    );
    assert!(
        written.status.success() && stdout(&written).is_empty(),
        "{}",
        stdout(&written)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&exported).expect("written").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the export is its owner's alone");
    }
    assert!(every.status.success(), "{}", stderr(&every));
    assert_eq!(json(&every)[0]["largest_files"].as_array().map(Vec::len), Some(1));
}

/// A memory file system mounted over a folder, and unmounted with it.
#[cfg(target_os = "linux")]
struct Tmpfs(PathBuf);

#[cfg(target_os = "linux")]
impl Tmpfs {
    /// Mounts a tmpfs with room for `inodes` entries at `at`; `None`, saying
    /// so, where mounting isn't allowed. `just test-linux` runs privileged.
    fn mount(at: &Path, inodes: u64) -> Option<Tmpfs> {
        let mounted = Command::new("mount")
            .args(["-t", "tmpfs", "-o", &format!("size=1g,nr_inodes={inodes}"), "tmpfs"])
            .arg(at)
            .output()
            .is_ok_and(|o| o.status.success());
        if !mounted {
            eprintln!("skipped: mounting a tmpfs isn't allowed here; `just test-linux` runs privileged");
        }
        mounted.then(|| Tmpfs(at.to_owned()))
    }
}

#[cfg(target_os = "linux")]
impl Drop for Tmpfs {
    fn drop(&mut self) {
        let _ = Command::new("umount").arg(&self.0).status();
    }
}

/// A folder of a million files, which the scan splits into blocks for every
/// worker to stat (plan, section 12.2). It runs on a tmpfs, in the Linux
/// container only: a million files on the Mac's disk would be written there
/// for nothing.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_of_a_million_files_is_read_whole() {
    // Arrange: every 1,000th file holds its own number of bytes.
    const FILES: u64 = 1_000_000;
    let s = Sandbox::new();
    let tree = s.tree();
    let Some(_tmpfs) = Tmpfs::mount(&tree, FILES + 1_000) else {
        return;
    };
    let wide = tree.join("wide");
    fs::create_dir(&wide).expect("the folder");
    let mut bytes = 0;
    for i in 0..FILES {
        let size = if i % 1_000 == 0 { i } else { 0 };
        fs::write(wide.join(format!("f{i:07}")), vec![b'x'; size as usize]).expect("a file");
        bytes += size;
    }

    // Act
    let out = s.tss([OsStr::new("-d1"), OsStr::new("--format=json"), tree.as_os_str()]);

    // Assert: every file, and every byte, the folder's own included.
    assert!(out.status.success(), "{}", stderr(&out));
    let folder = json(&out)[0]["folders"][0].clone();
    assert!(
        folder["path"].as_str().is_some_and(|p| p.ends_with("/wide")),
        "{folder}"
    );
    let own = fs::symlink_metadata(&wide).expect("the folder").len();
    assert_eq!(
        (&folder["items"], &folder["apparent"]),
        (&Json::from(FILES), &Json::from(bytes + own))
    );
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

/// The paths of every folder in a scan's JSON, at any depth.
fn folder_paths(json: &Json, out: &mut Vec<String>) {
    for f in json["folders"].as_array().into_iter().flatten() {
        out.push(f["path"].as_str().expect("a path").to_owned());
        folder_paths(f, out);
    }
}

#[test]
fn with_follow_symlinks_a_link_to_a_folder_is_entered_and_a_link_back_up_is_not() {
    // Arrange: `real` holds a file and two links that loop, one to itself
    // and one to the folder above; `link` leads to `real`.
    let s = Sandbox::new();
    let tree = s.tree();
    fs::create_dir(tree.join("real")).expect("real");
    fs::write(tree.join("real/data.bin"), vec![3u8; 30_000]).expect("a file");
    std::os::unix::fs::symlink("..", tree.join("real/up")).expect("a link up");
    std::os::unix::fs::symlink(".", tree.join("real/me")).expect("a link to itself");
    std::os::unix::fs::symlink("real", tree.join("link")).expect("a link to real");
    let scan = |follow: bool| {
        let mut args = vec![OsStr::new("-d9"), OsStr::new("--format=json")];
        if follow {
            args.push(OsStr::new("-L"));
        }
        args.push(tree.as_os_str());
        s.tss(args)
    };

    // Act
    let plain = scan(false);
    let followed = scan(true);

    // Assert: without -L, only `real` is a folder; with it, `link` is one
    // too, as big as `real`, and neither loop is entered.
    for out in [&plain, &followed] {
        assert!(out.status.success(), "{}", stderr(out));
    }
    let folders = |out: &Output| {
        let mut found = Vec::new();
        folder_paths(&json(out)[0], &mut found);
        found
    };
    let ends = |paths: &[String], tail: &str| paths.iter().filter(|p| p.ends_with(tail)).count();
    assert_eq!(ends(&folders(&plain), "/link"), 0);
    let with = folders(&followed);
    assert_eq!((ends(&with, "/real"), ends(&with, "/link")), (1, 1), "{with:?}");
    assert_eq!(
        ends(&with, "/up") + ends(&with, "/me"),
        0,
        "a loop was entered: {with:?}"
    );
    let root = &json(&followed)[0];
    let folder = |tail: &str| {
        root["folders"]
            .as_array()
            .expect("folders")
            .iter()
            .find(|f| f["path"].as_str().is_some_and(|p| p.ends_with(tail)))
            .cloned()
            .expect("the folder")
    };
    let (real, link) = (folder("/real"), folder("/link"));
    assert_eq!(
        (&link["allocated"], &link["items"]),
        (&real["allocated"], &real["items"])
    );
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
fn a_switchs_no_flag_beats_the_config_file_and_the_last_of_its_two_flags_wins() {
    // Arrange: the config file turns -L on; `link` leads to a folder.
    let s = Sandbox::new();
    fs::write(s.state("config.json"), r#"{ "scan": { "follow-symlinks": true } }"#).expect("config");
    let tree = s.tree();
    fs::create_dir(tree.join("real")).expect("real");
    std::os::unix::fs::symlink("real", tree.join("link")).expect("a link");
    let followed = |flags: &[&str]| {
        let mut args: Vec<&OsStr> = vec![OsStr::new("-d1"), OsStr::new("--format=json")];
        args.extend(flags.iter().map(OsStr::new));
        args.push(tree.as_os_str());
        let out = s.tss(args);
        assert!(out.status.success(), "{flags:?}: {}", stderr(&out));
        let mut found = Vec::new();
        folder_paths(&json(&out)[0], &mut found);
        found.iter().any(|p| p.ends_with("/link"))
    };

    // Act and assert
    assert!(followed(&[]), "the config file's setting");
    assert!(!followed(&["--no-follow-symlinks"]));
    assert!(followed(&["--no-follow-symlinks", "--follow-symlinks"]));
    assert!(!followed(&["-L", "--no-follow-symlinks"]));
}

#[test]
fn help_offers_only_the_switches_for_this_os_and_the_no_flag_of_one_on_by_default() {
    // Arrange
    let s = Sandbox::new();
    let (here, elsewhere) = if cfg!(target_os = "macos") {
        ("scan-exclude-firmlinks", "scan-exclude-kernfs")
    } else {
        ("scan-exclude-kernfs", "scan-exclude-firmlinks")
    };

    // Act
    let help = stdout(&s.tss(["--help"]));

    // Assert: a switch on by default lists its --no- flag; one off by
    // default doesn't, though it takes it.
    assert!(help.contains(&format!("--{here}")), "{help}");
    assert!(help.contains(&format!("--no-{here}")), "{help}");
    assert!(!help.contains(elsewhere), "{help}");
    assert!(help.contains("--follow-symlinks"), "{help}");
    assert!(!help.contains("--no-follow-symlinks"), "{help}");
}

#[test]
fn sorting_by_date_added_is_offered_and_taken_only_where_the_os_keeps_it() {
    // Arrange: asked for by flag, and in the config file.
    let s = Sandbox::new();
    let tree = s.tree();
    let kept = cfg!(target_os = "macos");

    // Act
    let help = stdout(&s.tss(["--help"]));
    let by_flag = s.tss([OsStr::new("--ncdu-sort"), OsStr::new("added"), tree.as_os_str()]);
    fs::write(s.state("config.json"), r#"{ "ncdu": { "sort": "added" } }"#).expect("config");
    let by_file = s.tss([tree.as_os_str()]);

    // Assert: refused as a flag elsewhere; in the file, which machines may
    // share, said and left at the default.
    assert_eq!(help.contains("size|name|items|modified|added"), kept, "{help}");
    assert_eq!(help.contains("--ncdu-show-added"), kept, "{help}");
    assert_eq!(
        by_flag.status.code(),
        Some(if kept { 0 } else { 2 }),
        "{}",
        stderr(&by_flag)
    );
    assert!(by_file.status.success(), "{}", stderr(&by_file));
    assert_eq!(
        stderr(&by_file).contains(r#""sort" in "ncdu""#),
        !kept,
        "{}",
        stderr(&by_file)
    );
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
fn a_setting_that_guards_what_may_go_written_wrong_in_the_config_file_stops_tss_saying_which() {
    // Arrange: each setting that guards what may be deleted, written in a
    // way that once turned it quietly off, the whole list with one bad
    // entry; and one relative, which meant the folder tss was started in.
    let s = Sandbox::new();
    let tree = s.tree();
    let wrong = [
        (r#"{ "changes": { "protect": ["~/work", ""] } }"#, "protect"),
        (r#"{ "changes": { "protect": ["Documents/taxes"] } }"#, "protect"),
        (r#"{ "changes": { "read-only": "true" } }"#, "read-only"),
        (r#"{ "duplicates": { "reference": ["~/originals", 3] } }"#, "reference"),
        // Put in the wrong place, or misspelt: not protecting either.
        (r#"{ "protect": ["~/work"] }"#, "protect"),
        (r#"{ "scan": { "protect": ["~/work"] } }"#, "protect"),
        (r#"{ "changes": { "protected": ["~/work"] } }"#, "protected"),
        (r#"{ "changes": { "readonly": true } }"#, "readonly"),
        (r#"{ "duplicates": { "paranoid": "yes" } }"#, "paranoid"),
        // Both misspelt and put in the wrong place.
        (r#"{ "protected": ["~/work"] }"#, "protected"),
        (r#"{ "scan": { "protected": ["~/work"] } }"#, "protected"),
        (r#"{ "chnages": { "protected": ["~/work"] } }"#, "chnages"),
        (r#"{ "CHANGES": { "PROTECT": ["~/work"] } }"#, "CHANGES"),
        // Not a group of settings at all: what it was to guard is lost.
        (r#"{ "changes": true }"#, "changes"),
        (r#"{ "changes": ["~/work"] }"#, "changes"),
        (r#"{ "changes": null }"#, "changes"),
        (r#"{ "duplicates": "paranoid" }"#, "duplicates"),
        (r#"{ "chnages": ["~/work"] }"#, "chnages"),
        (r#"{ "Changes": true }"#, "Changes"),
    ];

    for (config, key) in wrong {
        fs::write(s.state("config.json"), config).expect("config");

        // Act
        let out = s.tss([tree.as_os_str()]);

        // Assert
        let err = stderr(&out);
        assert!(!out.status.success(), "{config}: {err}");
        assert!(
            err.contains(&format!("\"{key}\"")) && !err.contains("using the default"),
            "{config}: {err}"
        );
    }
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

#[test]
fn a_filter_given_as_flags_sizes_every_folder_by_the_files_it_keeps_and_leaves_out_the_rest() {
    // Arrange: code at the top and in src/, code under node_modules/ to
    // exclude, a text file, and an old video.
    let s = Sandbox::new();
    let tree = s.tree();
    for dir in ["src", "node_modules/pkg", "media"] {
        fs::create_dir_all(tree.join(dir)).expect("a folder");
    }
    let files = [
        ("main.rs", 9_000),
        ("src/lib.RS", 30_000),
        ("node_modules/pkg/index.rs", 50_000),
        ("notes.txt", 70_000),
        ("media/old.mp4", 200_000),
    ];
    for (name, len) in files {
        fs::write(tree.join(name), vec![1u8; len]).expect("a file");
    }
    let a_year_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(400 * 86_400);
    File::options()
        .write(true)
        .open(tree.join("media/old.mp4"))
        .and_then(|f| f.set_modified(a_year_ago))
        .expect("an old video");
    let size = |name: &str| fs::symlink_metadata(tree.join(name)).expect("stat").blocks() * 512;
    let run = |flags: &[&str]| {
        let mut args: Vec<&OsStr> = vec![OsStr::new("-d1"), OsStr::new("--format=json")];
        args.extend(flags.iter().map(OsStr::new));
        args.push(tree.as_os_str());
        let out = s.tss(args);
        assert!(out.status.success(), "{}", stderr(&out));
        json(&out)[0].clone()
    };
    let folders = |root: &Json| -> Vec<String> {
        let mut out = Vec::new();
        folder_paths(&root["folders"], &mut out);
        out
    };

    // Act
    let code = run(&["--include", "*.rs", "--exclude", "node_modules/"]);
    let video = run(&["--type", "video", "--older-than", "1y"]);
    let large = run(&["--larger-than", "60K"]);
    let recent = run(&["--older-than", "2y"]);

    // Assert
    assert_eq!(code["allocated"], size("main.rs") + size("src/lib.RS"));
    assert_eq!(code["items"], 2, "files kept");
    assert_eq!(code["filtered"], true);
    assert!(
        folders(&code).iter().all(|p| p.ends_with("/src")),
        "{:?}",
        folders(&code)
    );
    assert_eq!(video["allocated"], size("media/old.mp4"));
    assert_eq!(large["allocated"], size("notes.txt") + size("media/old.mp4"));
    assert_eq!(recent["allocated"], 0, "nothing is two years old");
    assert!(folders(&recent).is_empty());
}

#[test]
fn with_a_filter_a_folder_s_newest_is_of_the_files_kept_and_what_links_share_isnt_given() {
    // Arrange: an old video beside a new text file, a folder of text alone,
    // and one whose only video is deeper down.
    let s = Sandbox::new();
    let tree = s.tree();
    for dir in ["films/deep", "text"] {
        fs::create_dir_all(tree.join(dir)).expect("a folder");
    }
    let file = |name: &str, modified: u64| {
        let path = tree.join(name);
        fs::write(&path, b"some bytes").expect("a file");
        File::options()
            .write(true)
            .open(path)
            .and_then(|f| f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(modified)))
            .expect("modified then");
    };
    file("films/deep/old.mkv", 1_000_000);
    file("films/notes.txt", 1_700_000_000);
    file("text/a.txt", 1_700_000_001);
    let run = |flags: &[&str]| {
        let mut args: Vec<&OsStr> = ["-d2", "--format=json"].map(OsStr::new).to_vec();
        args.extend(flags.iter().map(OsStr::new));
        args.push(tree.as_os_str());
        let out = s.tss(args);
        assert!(out.status.success(), "{}", stderr(&out));
        json(&out)[0].clone()
    };

    // Act
    let (all, videos, none) = (run(&[]), run(&["--type", "video"]), run(&["--type", "images"]));

    // Assert: unfiltered, the newest of all there, folders too; filtered,
    // the newest file kept, at every level, and none where none is.
    assert!(all["newest"].as_i64().is_some_and(|t| t >= 1_700_000_001), "{all}");
    assert!(all["shared"].is_u64(), "{all}");
    let mut folder = &videos;
    for _ in 0..3 {
        assert_eq!(folder["newest"], 1_000_000, "{folder}");
        assert!(folder.get("shared").is_none(), "{folder}");
        folder = &folder["folders"][0];
    }
    assert!(none["newest"].is_null() && none["items"] == 0, "{none}");
}

#[test]
fn a_filter_with_duplicates_or_a_file_to_write_is_refused_and_nothing_is_written() {
    // Arrange: neither takes a filter into account, so what they gave would
    // be of every file.
    let s = Sandbox::new();
    let tree = s.tree();
    fs::write(tree.join("a.mkv"), b"some bytes").expect("a file");
    let to = s.state("scan.tss");
    let runs: [(&[&OsStr], &str); 2] = [
        (&[OsStr::new("--duplicates")], STRINGS.cli.duplicates_unfiltered),
        (&[OsStr::new("--output"), to.as_os_str()], STRINGS.cli.output_unfiltered),
    ];

    for (what, why) in runs {
        for filter in [
            "--type=video",
            "--include=*.mkv",
            "--exclude=*.mkv",
            "--larger-than=1K",
            "--older-than=1d",
        ] {
            // Act
            let mut args = what.to_vec();
            args.extend([OsStr::new(filter), tree.as_os_str()]);
            let out = s.tss(&args);

            // Assert
            assert!(!out.status.success(), "{what:?} {filter}");
            assert!(stderr(&out).contains(why), "{what:?} {filter}: {}", stderr(&out));
            assert!(out.stdout.is_empty() && !to.exists(), "{what:?} {filter}");
        }
    }
}

#[test]
fn a_filter_pattern_that_doesnt_compile_is_refused_before_anything_is_read() {
    // Arrange
    let s = Sandbox::new();

    // Act
    let out = s.tss([
        OsStr::new("-n"),
        OsStr::new("--include"),
        OsStr::new("*.rs, [abc"),
        s.tree().as_os_str(),
    ]);
    let bad_age = s.tss([
        OsStr::new("-n"),
        OsStr::new("--older-than"),
        OsStr::new("30"),
        s.tree().as_os_str(),
    ]);
    let bad_type = s.tss([
        OsStr::new("-n"),
        OsStr::new("--type"),
        OsStr::new("films"),
        s.tree().as_os_str(),
    ]);

    // Assert
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("include pattern \"[abc\""), "{}", stderr(&out));
    assert!(out.stdout.is_empty());
    assert_eq!(bad_age.status.code(), Some(2));
    assert!(stderr(&bad_age).contains("needs a unit"), "{}", stderr(&bad_age));
    assert_eq!(bad_type.status.code(), Some(2));
    assert!(stderr(&bad_type).contains("video, images"), "{}", stderr(&bad_type));
}

#[test]
fn with_a_filter_a_summary_prints_what_it_keeps() {
    // Arrange
    let s = Sandbox::new();
    let tree = s.tree();
    fs::write(tree.join("a.mkv"), vec![1u8; 40_000]).expect("a file");
    fs::write(tree.join("b.txt"), vec![1u8; 40_000]).expect("a file");
    let mkv = fs::symlink_metadata(tree.join("a.mkv")).expect("stat").blocks() * 512;

    // Act
    let out = s.tss([
        OsStr::new("-s"),
        OsStr::new("--format=json"),
        OsStr::new("--type=video"),
        tree.as_os_str(),
    ]);

    // Assert
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json(&out)[0]["allocated"], mkv);
}

#[test]
fn duplicates_prints_copied_folders_then_files_each_original_first() {
    // Arrange: two copies of a folder, two of a file, one file unlike them.
    let s = Sandbox::new();
    let tree = s.tree();
    let content = |seed: u8| {
        (0..(2u32 << 20))
            .map(|i| (i as u8).wrapping_mul(7).wrapping_add(seed))
            .collect::<Vec<u8>>()
    };
    for d in ["photos", "backup/photos"] {
        fs::create_dir_all(tree.join(d)).expect("a folder");
        fs::write(tree.join(d).join("trip.jpg"), content(1)).expect("a file");
    }
    fs::write(tree.join("a.iso"), content(2)).expect("a file");
    fs::write(tree.join("b.iso"), content(2)).expect("a file");
    fs::write(tree.join("c.iso"), content(3)).expect("a file");

    // Act
    let out = s.tss([
        OsStr::new("--duplicates"),
        OsStr::new("--format=json"),
        tree.as_os_str(),
    ]);

    // Assert
    assert!(out.status.success(), "{}", stderr(&out));
    let report = &json(&out)[0];
    let groups = report["groups"].as_array().expect("groups");
    let kinds: Vec<(&str, usize)> = groups
        .iter()
        .map(|g| {
            (
                g["kind"].as_str().expect("a kind"),
                g["copies"].as_array().expect("copies").len(),
            )
        })
        .collect();
    assert_eq!(kinds, [("folder", 2), ("file", 2)]);
    for g in groups {
        let originals = g["copies"]
            .as_array()
            .expect("copies")
            .iter()
            .filter(|c| c["original"] == true)
            .count();
        assert_eq!(originals, 1);
    }
    let files: Vec<&str> = groups[1]["copies"]
        .as_array()
        .expect("copies")
        .iter()
        .map(|c| c["path"].as_str().expect("a path"))
        .collect();
    assert!(
        files.iter().all(|p| p.ends_with("a.iso") || p.ends_with("b.iso")),
        "{files:?}"
    );
    assert!(report["read"].as_u64().expect("bytes read") >= 4 << 20);
}

#[test]
fn duplicates_prints_each_group_s_original_first_whatever_the_folders_are_called() {
    // Arrange: three copies of a file and of a folder, the oldest, which is
    // the original, neither the first nor the last by name.
    let s = Sandbox::new();
    let tree = s.tree();
    let content = |seed: u32| {
        (0..1u32 << 20)
            .flat_map(|i| (i * 7 + seed).to_le_bytes())
            .take(3 << 20)
            .collect::<Vec<u8>>()
    };
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    for (name, seed) in [
        ("a/x", 1),
        ("m/x", 1),
        ("z/x", 1),
        ("one.iso", 2),
        ("two.iso", 2),
        ("zed.iso", 2),
    ] {
        let path = tree.join(name);
        fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
        fs::write(&path, content(seed)).expect("a file");
        if ["m/x", "two.iso"].contains(&name) {
            let file = File::options().write(true).open(&path).expect("the file");
            file.set_modified(old).expect("made old");
        }
    }
    let folder = File::open(tree.join("m")).expect("the folder");
    folder.set_modified(old).expect("made old");

    // Act
    let as_json = s.tss([
        OsStr::new("--duplicates"),
        OsStr::new("--format=json"),
        tree.as_os_str(),
    ]);
    let as_text = s.tss([OsStr::new("--duplicates"), tree.as_os_str()]);

    // Assert
    let report = &json(&as_json)[0];
    let groups = report["groups"].as_array().expect("groups");
    let firsts: Vec<(&str, bool, bool)> = groups
        .iter()
        .map(|g| {
            let first = &g["copies"][0];
            let path = first["path"].as_str().expect("a path");
            let name = path.rsplit('/').next().expect("a name");
            (name, first["original"] == true, first["kept"] == true)
        })
        .collect();
    assert_eq!(firsts, [("m", true, true), ("two.iso", true, true)]);
    for g in groups {
        let rest = &g["copies"].as_array().expect("copies")[1..];
        assert!(rest.iter().all(|c| c["original"] == false && c["kept"] == false), "{g}");
    }
    let text = stdout(&as_text);
    let starred: Vec<bool> = text
        .lines()
        .filter(|l| l.starts_with("    ") && l.contains("/tree/"))
        .map(|l| l.contains('★'))
        .collect();
    assert_eq!(starred, [true, false, false, true, false, false], "{text}");
}

#[test]
fn recover_finishes_an_interrupted_delete_and_cleans_up_an_interrupted_replacement_then_finds_nothing() {
    // Arrange: the journals as a crash leaves them. A deletion intended and
    // never done, its file still there; a copy's replacement intended, its
    // new file made beside the copy and never renamed over it.
    let s = Sandbox::new();
    let doomed = s.tree().join("doomed.txt");
    fs::write(&doomed, b"twelve bytes").expect("a file");
    let mtime = fs::metadata(&doomed).expect("the file").mtime();
    let (copy, original) = (s.tree().join("copy.bin"), s.tree().join("original.bin"));
    for f in [&copy, &original] {
        fs::write(f, vec![9u8; 100_000]).expect("a file");
    }
    let temp = s.tree().join(".copy.bin.tss-1");
    fs::hard_link(&original, &temp).expect("the new file");
    let hex = |p: &Path| -> String { p.as_os_str().as_bytes().iter().map(|b| format!("{b:02x}")).collect() };
    fs::create_dir_all(s.state("cache")).expect("the cache folder");
    let deleting = serde_json::json!({
        "intent": 1, "path": hex(&doomed), "kind": "file",
        "expect": { "kind": "file", "size": 12, "mtime": mtime },
        "mode": { "folder": hex(&s.state("trash")) },
    });
    let replacing = serde_json::json!({
        "intent": 2, "replace": hex(&copy), "original": hex(&original), "temp": hex(&temp), "how": "link",
    });
    fs::write(s.state("cache/journal.jsonl"), format!("{deleting}\n")).expect("a journal");
    fs::write(s.state("cache/replace-journal.jsonl"), format!("{replacing}\n")).expect("a journal");

    // Act
    let first = s.tss([OsStr::new("--recover"), s.tree().as_os_str()]);
    let second = s.tss([OsStr::new("--recover"), s.tree().as_os_str()]);

    // Assert: the deletion finished, into the stand-in Trash; the new file
    // gone and the copy as it was; then nothing left to do.
    let said = stdout(&first);
    assert!(first.status.success(), "{said}{}", stderr(&first));
    assert!(
        said.contains("finished deleting") && said.contains("removed the unfinished replacement"),
        "{said}"
    );
    assert!(!doomed.exists() && s.state("trash/doomed.txt").exists());
    assert!(!temp.exists());
    assert_eq!(fs::read(&copy).expect("the copy"), vec![9u8; 100_000]);
    assert_ne!(
        fs::metadata(&copy).expect("the copy").ino(),
        fs::metadata(&original).expect("the original").ino()
    );
    assert_eq!(stdout(&second), "Nothing was interrupted.\n");
}

#[test]
fn duplicates_remembers_hashes_so_a_second_look_reads_nothing_and_knows_clones() {
    // Arrange: a.iso and its copy b.iso; on APFS, also c.iso and its
    // clone d.iso.
    let s = Sandbox::new();
    let tree = s.tree();
    // Written twice: on APFS `fs::copy` clones.
    for f in ["a.iso", "b.iso"] {
        fs::write(tree.join(f), vec![4u8; 2 << 20]).expect("a file");
    }
    let apfs = cfg!(target_os = "macos");
    if apfs {
        fs::write(tree.join("c.iso"), vec![5u8; 3 << 20]).expect("a file");
        let ok = Command::new("cp")
            .arg("-c")
            .args([tree.join("c.iso"), tree.join("d.iso")])
            .status()
            .expect("cp runs")
            .success();
        assert!(ok, "a clone");
    }
    let look = || {
        let out = s.tss([
            OsStr::new("--duplicates"),
            OsStr::new("--format=json"),
            tree.as_os_str(),
        ]);
        assert!(out.status.success(), "{}", stderr(&out));
        json(&out)[0].clone()
    };

    // Act
    let (first, second) = (look(), look());

    // Assert: the second look found the same, reading nothing; the clones
    // free nothing.
    assert!(first["read"].as_u64().expect("bytes read") >= 4 << 20, "{first}");
    assert_eq!(second["read"], 0, "{second}");
    assert_eq!(first["groups"], second["groups"]);
    let mode = fs::metadata(s.state("cache/hashes.bin"))
        .expect("the hash cache")
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    let groups = second["groups"].as_array().expect("groups");
    let clones: Vec<(bool, u64)> = groups
        .iter()
        .map(|g| {
            (
                g["clones"].as_bool().expect("clones"),
                g["waste"].as_u64().expect("waste"),
            )
        })
        .collect();
    let expected: Vec<(bool, u64)> = if apfs {
        vec![(false, groups[0]["size"].as_u64().expect("a size")), (true, 0)]
    } else {
        vec![(false, groups[0]["size"].as_u64().expect("a size"))]
    };
    let mut clones = clones;
    clones.sort_by_key(|c| c.0);
    assert_eq!(clones, expected, "{second}");
}

/// The totals a printed scan's JSON gives: the root's, and each folder's
/// at depth one, by name.
fn totals(out: &Output) -> Json {
    let scan = &json(out)[0];
    serde_json::json!({
        "allocated": scan["allocated"],
        "apparent": scan["apparent"],
        "items": scan["items"],
        "folders": scan["folders"].as_array().map(|f| {
            let mut f: Vec<(String, Json, Json)> = f
                .iter()
                .map(|d| (d["path"].as_str().unwrap_or_default().rsplit('/').next().unwrap_or_default().to_owned(), d["allocated"].clone(), d["items"].clone()))
                .collect();
            f.sort_by(|a, b| a.0.cmp(&b.0));
            f
        }),
    })
}

#[test]
fn a_scan_written_with_o_reads_back_with_f_as_the_scan_itself_whatever_the_format() {
    // Arrange: a tree with folders, files and a hard link.
    let s = Sandbox::new();
    let tree = s.tree();
    for (d, n) in [("music", 3), ("video", 2), ("docs/old", 4)] {
        fs::create_dir_all(tree.join(d)).expect("a folder");
        for i in 0..n {
            fs::write(tree.join(d).join(format!("f{i}.bin")), vec![1u8; 10_000 * (i + 1)]).expect("a file");
        }
    }
    fs::hard_link(tree.join("music/f0.bin"), tree.join("video/linked.bin")).expect("a hard link");
    let direct = s.tss([OsStr::new("-n"), OsStr::new("--format=json"), tree.as_os_str()]);
    assert!(direct.status.success(), "{}", stderr(&direct));

    for name in ["scan.json", "scan.json.zst", "scan.tss"] {
        // Act
        let file = s.state(name);
        let written = s.tss([OsStr::new("-o"), file.as_os_str(), tree.as_os_str()]);
        let read = s.tss([
            OsStr::new("-f"),
            file.as_os_str(),
            OsStr::new("-n"),
            OsStr::new("--format=json"),
        ]);

        // Assert
        assert!(written.status.success(), "{name}: {}", stderr(&written));
        assert!(written.stdout.is_empty(), "{name}: -o prints nothing");
        assert!(read.status.success(), "{name}: {}", stderr(&read));
        assert_eq!(totals(&read), totals(&direct), "{name}");
    }
}

#[test]
fn ncdu_reads_tss_s_export_and_tss_reads_ncdu_s_back() {
    // Arrange: ncdu, if installed; it only reads a file here, no folder.
    let has_ncdu = Command::new("ncdu")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !has_ncdu {
        eprintln!("skipped: no ncdu here");
        return;
    }
    let s = Sandbox::new();
    let tree = s.tree();
    fs::create_dir_all(tree.join("a/b")).expect("folders");
    fs::write(tree.join("a/b/one.bin"), vec![3u8; 50_000]).expect("a file");
    fs::write(tree.join("a/two \"quoted\".bin"), vec![4u8; 20_000]).expect("a file");
    let ours = s.state("ours.json");
    let theirs = s.state("theirs.json");
    assert!(
        s.tss([OsStr::new("-o"), ours.as_os_str(), tree.as_os_str()])
            .status
            .success()
    );

    // Act: ncdu imports tss's export and exports it again; tss reads that.
    let ncdu = Command::new("ncdu")
        .arg("-f")
        .arg(&ours)
        .arg("-o")
        .arg(&theirs)
        .output()
        .expect("ncdu runs");
    let direct = s.tss([OsStr::new("-n"), OsStr::new("--format=json"), tree.as_os_str()]);
    let back = s.tss([
        OsStr::new("-f"),
        theirs.as_os_str(),
        OsStr::new("-n"),
        OsStr::new("--format=json"),
    ]);

    // Assert
    assert!(ncdu.status.success(), "ncdu: {}", String::from_utf8_lossy(&ncdu.stderr));
    assert!(back.status.success(), "{}", stderr(&back));
    assert_eq!(totals(&back), totals(&direct));
}

#[test]
fn format_ncdu_json_prints_an_export_and_refuses_what_it_can_t_hold() {
    // Arrange
    let s = Sandbox::new();
    let tree = s.tree();
    fs::write(tree.join("a.bin"), vec![1u8; 5_000]).expect("a file");

    // Act
    let out = s.tss([OsStr::new("-n"), OsStr::new("--format=ncdu-json"), tree.as_os_str()]);
    let two = s.tss([
        OsStr::new("-n"),
        OsStr::new("--format=ncdu-json"),
        tree.as_os_str(),
        tree.as_os_str(),
    ]);

    // Assert: ncdu's layout, version 1, the file in the root's array.
    assert!(out.status.success(), "{}", stderr(&out));
    let export = json(&out);
    assert_eq!(export[0], 1);
    assert_eq!(export[3][1]["name"], "a.bin");
    assert!(!two.status.success(), "two folders don't fit one export");
}

#[test]
fn csv_quotes_what_it_must_and_folded_stacks_add_up_to_the_tree() {
    // Arrange: names with a comma and a semicolon.
    let s = Sandbox::new();
    let tree = s.tree();
    fs::create_dir_all(tree.join("semi;colon")).expect("a folder");
    fs::write(tree.join("semi;colon/a,b.bin"), vec![1u8; 40_000]).expect("a file");
    fs::write(tree.join("top.bin"), vec![2u8; 9_000]).expect("a file");
    let total = json(&s.tss([OsStr::new("-n"), OsStr::new("--format=json"), tree.as_os_str()]))[0]["allocated"]
        .as_u64()
        .expect("a total");

    // Act
    let csv = stdout(&s.tss([
        OsStr::new("-n"),
        OsStr::new("-t"),
        OsStr::new("5"),
        OsStr::new("--format=csv"),
        tree.as_os_str(),
    ]));
    let folded = stdout(&s.tss([OsStr::new("-n"), OsStr::new("--format=folded"), tree.as_os_str()]));

    // Assert: a header, the file with a comma quoted; every byte of the
    // tree once in the stacks, `;` in a name shown as `:`.
    let mut lines = csv.lines();
    assert_eq!(lines.next(), Some("kind,allocated,apparent,items,path"));
    assert!(
        csv.lines().any(|l| l.starts_with("file,") && l.ends_with("a,b.bin\"")),
        "{csv}"
    );
    let counted: u64 = folded
        .lines()
        .map(|l| l.rsplit_once(' ').expect("a count").1.parse::<u64>().expect("a number"))
        .sum();
    assert_eq!(counted, total, "{folded}");
    assert!(folded.lines().any(|l| l.contains(";semi:colon;a,b.bin ")), "{folded}");
}

#[test]
fn folded_stacks_count_a_file_of_several_names_once_as_the_total_does() {
    // Arrange: a file with three names in two folders, and one of its own.
    let s = Sandbox::new();
    let tree = s.tree();
    for d in ["a", "b"] {
        fs::create_dir_all(tree.join(d)).expect("a folder");
    }
    fs::write(tree.join("a/x.bin"), vec![1u8; 40_000]).expect("a file");
    fs::hard_link(tree.join("a/x.bin"), tree.join("b/y.bin")).expect("a name");
    fs::hard_link(tree.join("a/x.bin"), tree.join("b/z.bin")).expect("a name");
    fs::write(tree.join("own.bin"), vec![2u8; 9_000]).expect("a file");
    let total = json(&s.tss([OsStr::new("-n"), OsStr::new("--format=json"), tree.as_os_str()]))[0]["allocated"]
        .as_u64()
        .expect("a total");

    // Act
    let folded = stdout(&s.tss([OsStr::new("-n"), OsStr::new("--format=folded"), tree.as_os_str()]));

    // Assert
    let counted: u64 = folded
        .lines()
        .map(|l| l.rsplit_once(' ').expect("a count").1.parse::<u64>().expect("a number"))
        .sum();
    assert_eq!(counted, total, "{folded}");
}

#[test]
fn a_csv_cell_a_spreadsheet_would_take_for_a_formula_is_written_as_text() {
    // Arrange: ncdu exports whose top folders are named as formulas, one
    // after a tab, which a spreadsheet takes for one too.
    let s = Sandbox::new();
    for (i, name) in [r#"=HYPERLINK(\"http://example.com\")"#, r#"\t=1+1"#]
        .iter()
        .enumerate()
    {
        let export = s.state(&format!("crafted{i}.json"));
        fs::write(
            &export,
            format!(r#"[1,2,{{"progname":"x"}},[{{"name":"{name}","asize":0,"dsize":0}},{{"name":"f","asize":10,"dsize":4096}}]]"#),
        )
        .expect("an export");

        // Act
        let csv = stdout(&s.tss([
            OsStr::new("-n"),
            OsStr::new("--format=csv"),
            OsStr::new("-f"),
            export.as_os_str(),
        ]));

        // Assert: no cell starts as a formula does.
        let cells: Vec<&str> = csv.lines().skip(1).filter_map(|l| l.split(',').nth(4)).collect();
        assert!(!cells.is_empty(), "{csv}");
        for cell in cells {
            let start = cell.trim_start_matches('"');
            assert!(!start.starts_with(['=', '+', '-', '@', '\t', '\r']), "{csv:?}");
        }
    }
}

#[test]
fn a_snapshot_read_from_a_pipe_opens_as_from_its_file() {
    // Arrange: a tree's snapshot.
    let s = Sandbox::new();
    let tree = s.tree();
    fs::write(tree.join("a.bin"), vec![1u8; 30_000]).expect("a file");
    let snap = s.state("snap.tss");
    let made = s.tss([OsStr::new("-o"), snap.as_os_str(), tree.as_os_str()]);
    assert!(made.status.success(), "{}", stderr(&made));

    // Act: it given on stdin, which can be read once.
    let piped = Command::new(env!("CARGO_BIN_EXE_tss"))
        .args(["--progress", "none", "-n", "--format=json", "-f", "/dev/stdin"])
        .env("TSS_CONFIG_PATH", s.state("config.json"))
        .env("TSS_CACHE_DIR", s.state("cache"))
        .env("TSS_LOG", s.state("tss.log"))
        .stdin(File::open(&snap).expect("the snapshot"))
        .output()
        .expect("tss runs");
    let from_file = s.tss([
        OsStr::new("-n"),
        OsStr::new("--format=json"),
        OsStr::new("-f"),
        snap.as_os_str(),
    ]);

    // Assert
    assert!(piped.status.success(), "{}", stderr(&piped));
    assert_eq!(totals(&piped), totals(&from_file));
}

#[test]
fn a_snapshot_write_killed_at_any_moment_leaves_the_snapshot_before_it_readable() {
    // Arrange: a tree of some thousands of entries, and its snapshot.
    let s = Sandbox::new();
    let tree = s.tree();
    for d in 0..40 {
        let folder = tree.join(format!("d{d}"));
        fs::create_dir_all(&folder).expect("a folder");
        for f in 0..60 {
            fs::write(
                folder.join(format!("file-with-a-longish-name-{f}.bin")),
                vec![1u8; 100 + f],
            )
            .expect("a file");
        }
    }
    let file = s.state("scan.tss");
    let full = std::time::Instant::now();
    assert!(
        s.tss([OsStr::new("-o"), file.as_os_str(), tree.as_os_str()])
            .status
            .success()
    );
    let takes = full.elapsed();
    let read = || {
        s.tss([
            OsStr::new("-f"),
            file.as_os_str(),
            OsStr::new("-n"),
            OsStr::new("--format=json"),
        ])
    };
    let before = read();
    assert!(before.status.success());

    // Act: writes killed at moments spread over a whole write's time.
    let mut seed: u64 = 0x2545_f491;
    let mut after = Vec::new();
    for _ in 0..12 {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let at = takes.mul_f64((seed >> 33) as f64 / (1u64 << 31) as f64);
        let mut child = Command::new(env!("CARGO_BIN_EXE_tss"))
            .args(["--progress", "none", "-o"])
            .arg(&file)
            .arg(&tree)
            .env("TSS_CACHE_DIR", s.state("cache"))
            .env("TSS_LOG", s.state("tss.log"))
            .env("TSS_CONFIG_PATH", s.state("config.json"))
            .spawn()
            .expect("tss starts");
        std::thread::sleep(at);
        let _ = child.kill();
        let _ = child.wait();
        after.push(read());
    }

    // Assert: whatever moment it died, a snapshot reads, the same tree.
    for (i, out) in after.iter().enumerate() {
        assert!(out.status.success(), "kill {i}: {}", stderr(out));
        assert_eq!(totals(out), totals(&before), "kill {i}");
    }
}

#[test]
fn a_small_memory_limit_folds_folders_and_every_total_printed_stays_the_same() {
    // Arrange: some thousands of files in folders.
    let s = Sandbox::new();
    let tree = s.tree();
    for d in 0..30 {
        let folder = tree.join(format!("d{d:02}/inner"));
        fs::create_dir_all(&folder).expect("a folder");
        for f in 0..100 {
            fs::write(
                folder.join(format!("a-rather-long-file-name-{f:03}.bin")),
                vec![1u8; 1_000 + f],
            )
            .expect("a file");
        }
    }

    // Act
    let free = s.tss([
        OsStr::new("-n"),
        OsStr::new("--format=json"),
        OsStr::new("-d"),
        OsStr::new("3"),
        tree.as_os_str(),
    ]);
    let limited = s.tss([
        OsStr::new("-n"),
        OsStr::new("--format=json"),
        OsStr::new("-d"),
        OsStr::new("3"),
        // Well under the tree's 125 KiB or so, names packed.
        OsStr::new("--memory-limit"),
        OsStr::new("80K"),
        tree.as_os_str(),
    ]);

    // Assert: the same totals, every folder's at depth one included; and
    // it did fold.
    assert!(limited.status.success(), "{}", stderr(&limited));
    assert_eq!(totals(&limited), totals(&free));
    assert!(
        s.log().contains("folded folders to keep within the memory limit"),
        "{}",
        s.log()
    );
}

#[test]
fn an_ncdu_export_of_a_tree_folded_to_its_memory_limit_keeps_every_size_and_says_what_it_lacks() {
    // Arrange: some thousands of files in folders, more than the limit
    // keeps.
    let s = Sandbox::new();
    let tree = s.tree();
    for d in 0..30 {
        let folder = tree.join(format!("d{d:02}/inner"));
        fs::create_dir_all(&folder).expect("a folder");
        for f in 0..100 {
            fs::write(
                folder.join(format!("a-rather-long-file-name-{f:03}.bin")),
                vec![1u8; 1_000 + f],
            )
            .expect("a file");
        }
    }
    let export = s.state("out.json");
    let shown = |extra: &[&OsStr]| {
        let mut args = vec![
            OsStr::new("-n"),
            OsStr::new("--format=json"),
            OsStr::new("-d"),
            OsStr::new("1"),
        ];
        args.extend(extra);
        s.tss(args)
    };

    // Act
    let written = s.tss([
        OsStr::new("--memory-limit"),
        OsStr::new("80K"),
        OsStr::new("-o"),
        export.as_os_str(),
        tree.as_os_str(),
    ]);
    let read = shown(&[OsStr::new("-f"), export.as_os_str()]);
    let scanned = shown(&[tree.as_os_str()]);

    // Assert: written, every size kept, and what is left out said.
    assert!(written.status.success(), "{}", stderr(&written));
    assert!(stderr(&written).contains("--memory-limit"), "{}", stderr(&written));
    let sizes = |out: &Output| {
        let t = totals(out);
        let folders: Vec<(Json, Json)> = t["folders"]
            .as_array()
            .expect("folders")
            .iter()
            .map(|f| (f[0].clone(), f[1].clone()))
            .collect();
        (t["allocated"].clone(), folders)
    };
    assert_eq!(sizes(&read), sizes(&scanned));
}

/// Each file's size on disk below the sandbox's tree, by name, as
/// `tss -t` lists them, with `extra` given.
fn sizes_on_disk(s: &Sandbox, extra: &[&str]) -> std::collections::HashMap<String, u64> {
    let tree = s.tree();
    let mut args: Vec<&OsStr> = vec![OsStr::new("-t100"), OsStr::new("--format=json")];
    args.extend(extra.iter().map(OsStr::new));
    args.push(tree.as_os_str());
    let out = s.tss(args);
    assert!(out.status.success(), "{}", stderr(&out));
    json(&out)[0]["largest_files"]
        .as_array()
        .expect("the largest files")
        .iter()
        .map(|f| {
            let path = f["path"].as_str().expect("a path");
            let name = path.rsplit('/').next().expect("a name").to_owned();
            (name, f["allocated"].as_u64().expect("a size"))
        })
        .collect()
}

/// In `tree`: `original`, 1 MiB that doesn't compress; `clone`, sharing
/// its data, made by the command `clone_with`; and `copy`, the same bytes
/// written out.
fn a_clone_and_a_copy(tree: &Path, clone_with: &[&str]) {
    let data: Vec<u8> = (0..1u32 << 20)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    fs::write(tree.join("original"), &data).expect("a file");
    fs::write(tree.join("copy"), &data).expect("a copy");
    let cloned = Command::new(clone_with[0])
        .args(&clone_with[1..])
        .arg(tree.join("original"))
        .arg(tree.join("clone"))
        .status()
        .expect("cp runs");
    assert!(cloned.success(), "{clone_with:?} made no clone");
}

#[cfg(target_os = "macos")]
#[test]
fn exclusive_size_leaves_out_what_clones_share_and_counts_a_compressed_file_whole() {
    // Arrange: on APFS, where the temporary folder is, a file and its clone,
    // a copy written out, and a file the file system compresses, which APFS
    // says holds nothing of its own.
    let s = Sandbox::new();
    let tree = s.tree();
    a_clone_and_a_copy(&tree, &["cp", "-c"]);
    let text: String = (0..60_000)
        .map(|i| format!("line {i} of {}\n", i * 7919 % 10_007))
        .collect();
    fs::write(s.state("plain.txt"), text).expect("a text file");
    let compressed = Command::new("ditto")
        .arg("--hfsCompression")
        .arg(s.state("plain.txt"))
        .arg(tree.join("compressed.txt"))
        .status()
        .expect("ditto runs");
    assert!(compressed.success());
    let flags = std::os::macos::fs::MetadataExt::st_flags(&fs::metadata(tree.join("compressed.txt")).expect("it"));
    assert_ne!(flags & 0x20, 0, "UF_COMPRESSED: ditto compressed it");

    // Act
    let whole = sizes_on_disk(&s, &[]);
    let own = sizes_on_disk(&s, &["--exclusive-size"]);

    // Assert: the clone and its original each hold nothing alone; the copy
    // and the compressed file count as without the flag.
    assert!(whole["original"] >= 1 << 20 && whole["clone"] >= 1 << 20, "{whole:?}");
    assert_eq!((own["original"], own["clone"]), (0, 0), "{own:?}");
    assert_eq!(own["copy"], whole["copy"]);
    assert!(whole["compressed.txt"] > 0);
    assert_eq!(own["compressed.txt"], whole["compressed.txt"]);
}

/// A file system of `kind` in a sparse image, mounted at `at`, and
/// unmounted with it.
#[cfg(target_os = "linux")]
struct Image(PathBuf);

#[cfg(target_os = "linux")]
impl Image {
    /// `None`, saying so, where the tools or mounting aren't there; `just
    /// test-linux` has both.
    fn mount(kind: &str, image: &Path, at: &Path) -> Option<Image> {
        File::create(image)
            .and_then(|f| f.set_len(512 << 20))
            .expect("an image");
        let made = Command::new(format!("mkfs.{kind}"))
            .args(if kind == "xfs" {
                &["-q", "-m", "reflink=1"][..]
            } else {
                &["-q"][..]
            })
            .arg(image)
            .status();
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
        mounted.then(|| Image(at.to_owned()))
    }
}

#[cfg(target_os = "linux")]
impl Drop for Image {
    fn drop(&mut self) {
        let _ = Command::new("umount").arg(&self.0).status();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn exclusive_size_leaves_out_what_reflinked_copies_share() {
    for kind in ["xfs", "btrfs"] {
        // Arrange: the tree on a file system that shares data between files.
        let s = Sandbox::new();
        let Some(_mounted) = Image::mount(kind, &s.state("image"), &s.tree()) else {
            continue;
        };
        a_clone_and_a_copy(&s.tree(), &["cp", "--reflink=always"]);
        // Written out, so every extent is settled.
        Command::new("sync").status().expect("sync runs");

        // Act
        let whole = sizes_on_disk(&s, &[]);
        let own = sizes_on_disk(&s, &["--exclusive-size"]);

        // Assert
        assert!(
            whole["original"] >= 1 << 20 && whole["clone"] >= 1 << 20,
            "{kind}: {whole:?}"
        );
        assert_eq!((own["original"], own["clone"]), (0, 0), "{kind}: {own:?}");
        assert_eq!(own["copy"], whole["copy"], "{kind}");
    }
}

#[test]
fn without_a_home_folder_tss_runs_when_every_path_of_its_own_is_given() {
    // Arrange: a tree, and no HOME, nor anything else naming a home folder.
    let s = Sandbox::new();
    fs::write(s.tree().join("a.bin"), vec![1u8; 10_000]).expect("a file");

    // Act
    let out = Command::new(env!("CARGO_BIN_EXE_tss"))
        .args(["--progress", "none", "-s"])
        .arg(s.tree())
        .env_remove("HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME")
        .env("TSS_CONFIG_PATH", s.state("config.json"))
        .env("TSS_CACHE_DIR", s.state("cache"))
        .env("TSS_LOG", s.state("tss.log"))
        .env("TSS_TRASH_DIR", s.state("trash"))
        .output()
        .expect("tss runs");

    // Assert
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!stdout(&out).is_empty());
}

#[test]
fn with_its_config_cache_and_log_folders_unwritable_tss_still_scans_and_says_what_it_couldnt_keep() {
    // Root may write anywhere: nothing to see.
    if tss_os::user::uid() == 0 {
        return;
    }

    // Arrange: one folder, read-only, for all of tss's own files.
    let s = Sandbox::new();
    fs::write(s.tree().join("a.bin"), vec![1u8; 9_000]).expect("a file");
    let own = s.state("locked");
    fs::create_dir(&own).expect("a folder");
    fs::set_permissions(&own, Permissions::from_mode(0o500)).expect("read-only");

    // Act
    let out = Command::new(env!("CARGO_BIN_EXE_tss"))
        .args(["--progress", "none", "-n", "-s"])
        .arg(s.tree())
        .env("TSS_CONFIG_PATH", own.join("config.json"))
        .env("TSS_CACHE_DIR", own.join("cache"))
        .env("TSS_LOG", own.join("tss.log"))
        .env("TSS_TRASH_DIR", own.join("trash"))
        .output()
        .expect("tss runs");
    fs::set_permissions(&own, Permissions::from_mode(0o700)).expect("writable");

    // Assert
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains(&*s.tree().to_string_lossy()), "{}", stdout(&out));
    assert!(stderr(&out).contains("can't write the log"), "{}", stderr(&out));
}

#[test]
fn a_config_file_that_isnt_json_stops_tss_saying_so_once_and_the_log_says_why() {
    // Arrange
    let s = Sandbox::new();
    fs::write(s.state("config.json"), "{not json").expect("a broken config file");

    // Act
    let out = s.tss([os(b"-n"), s.tree().as_os_str()]);

    // Assert: one line, naming the file and what is wrong, once; the log
    // has it too.
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(2), "{err}");
    let lines: Vec<&str> = err.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 1, "{err}");
    assert!(
        lines[0].starts_with("tss: ") && lines[0].contains("config.json isn't valid JSON"),
        "{err}"
    );
    assert_eq!(lines[0].matches("line 1 column 2").count(), 1, "{err}");
    assert!(s.log().contains("isn't valid JSON"), "{}", s.log());
}

#[test]
fn a_name_holding_a_newline_or_an_escape_leaves_every_line_of_the_log_one_whole_record() {
    // Arrange: the scan to be written to a file whose name holds a newline
    // and a line made to look like one of the log's, and an escape.
    let s = Sandbox::new();
    fs::write(s.tree().join("a.bin"), b"some bytes").expect("a file");
    let forged = "2026-01-01T00:00:00.000000Z ERROR tss: forged";
    let out_file = s.state(&format!("scan\n{forged}\r\u{1b}[2J.json"));

    // Act
    let out = s.tss([os(b"-o"), out_file.as_os_str(), s.tree().as_os_str()]);

    // Assert: the scan written, the log saying so; every line of it begins
    // as a record does, and none is the forged one or holds a control
    // character.
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(out_file.exists());
    let log = s.log();
    assert!(log.contains("the scan written"), "{log}");
    for line in log.lines() {
        assert!(
            line.starts_with(char::is_numeric),
            "a line that isn't a record: {line:?}"
        );
        assert!(!line.starts_with(forged), "a forged line: {line:?}");
        assert!(!line.chars().any(char::is_control), "{line:?}");
    }
}

#[test]
fn the_log_says_how_tss_was_started_each_flag_and_setting_and_names_no_folder() {
    // Arrange: a config file setting the least duplicate size, and a
    // protected folder, which is a path.
    let s = Sandbox::new();
    fs::write(s.tree().join("a.bin"), b"some bytes").expect("a file");
    fs::write(
        s.state("config.json"),
        r#"{"duplicates": {"min-size": "2 MiB"}, "changes": {"protect": ["/somewhere/private"]}}"#,
    )
    .expect("a config file");

    // Act: a run without the UI, with flags.
    let out = s.tss([
        os(b"-n"),
        os(b"--no-watch"),
        os(b"--log-level"),
        os(b"debug"),
        s.tree().as_os_str(),
    ]);

    // Assert: the flags given, the settings from the file and the defaults,
    // and neither the scanned folder nor the protected one.
    assert!(out.status.success(), "{}", stderr(&out));
    let log = s.log();
    let line = log
        .lines()
        .find(|l| l.contains("how tss was started"))
        .unwrap_or_else(|| panic!("no start line in {log}"));
    for want in [
        "non_interactive",
        "no_watch",
        "log_level=debug",
        "paths=(a path)",
        "duplicates.min-size=",
        r#"changes.protect=["(a path)"]"#,
        "scan.threads=",
    ] {
        assert!(line.contains(want), "{want} missing from {line}");
    }
    assert!(
        !line.contains("private") && !line.contains(&*s.tree().to_string_lossy()),
        "{line}"
    );
    assert!(!line.contains("Cli="), "only arguments, not their groups: {line}");
}

#[test]
fn the_log_names_no_file_or_folder_however_it_was_given_and_does_at_debug() {
    // Arrange: every name holds `secret`, given on the command line from
    // the folder tss runs in, so without a slash, and whole in the config
    // file.
    let s = Sandbox::new();
    let tree = s.tree();
    fs::create_dir(tree.join("secret-folder")).expect("a folder");
    for name in ["secret-a.bin", "secret-b.bin", "secret-folder/secret-c.bin"] {
        fs::write(tree.join(name), vec![7u8; 2 << 20]).expect("a file");
    }
    let folder = tree.join("secret-folder");
    let config = serde_json::json!({
        "duplicates": { "reference": [folder] },
        "changes": { "protect": [folder] },
    });
    fs::write(s.state("config.json"), config.to_string()).expect("a config file");
    let run = |level: &str, args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_tss"))
            .current_dir(&tree)
            .args(["--progress", "none", "--no-watch", "--log-level", level])
            .args(args)
            .env("TSS_CONFIG_PATH", s.state("config.json"))
            .env("TSS_CACHE_DIR", s.state("cache"))
            .env("TSS_LOG", s.state("tss.log"))
            .env("TSS_TRASH_DIR", s.state("trash"))
            .output()
            .expect("tss runs");
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
    };
    let runs: [&[&str]; 6] = [
        &["-n", "secret-folder"],
        &["-n", "--include", "secret*.bin", "--exclude", "secret-b*"],
        &["--duplicates", "--duplicates-reference", "secret-folder"],
        &["--output", "secret.tss"],
        &["-n", "--input", "secret.tss"],
        &["-n", "secret-folder", "secret-folder"],
    ];

    // Act
    for args in runs {
        run("info", args);
    }
    let log = s.log();
    run("debug", runs[0]);

    // Assert: the flags are told of all the same, and a user looking into
    // something can have the names.
    let named: Vec<&str> = log.lines().filter(|l| l.contains("secret")).collect();
    assert!(named.is_empty(), "{}", named.join("\n"));
    for want in [
        "paths=(a path)",
        "include=(a path)",
        "duplicates-reference=(a path)",
        "input=(a path)",
    ] {
        assert!(log.contains(want), "{want} missing from {log}");
    }
    assert!(s.log()[log.len()..].contains("secret-folder"), "nor at debug");
}

#[test]
fn what_goes_wrong_is_logged_without_naming_a_file_or_folder_though_the_user_is_told_which() {
    // Arrange: errors of each kind that name one, every one of them holding
    // `secret`: a folder that isn't there, a scan that can't be read or
    // written, patterns, and a config file with things wrong in it.
    let s = Sandbox::new();
    let state = s.state("secret-state");
    fs::create_dir(&state).expect("a folder");
    fs::write(state.join("secret-file"), b"no folder").expect("a file");
    let config = state.join("config.json");
    let run = |written: &str, args: &[&str]| {
        fs::write(&config, written).expect("a config file");
        let out = Command::new(env!("CARGO_BIN_EXE_tss"))
            .current_dir(&state)
            .args(["--progress", "none", "--no-watch"])
            .args(args)
            .env("TSS_CONFIG_PATH", &config)
            .env("TSS_CACHE_DIR", state.join("cache"))
            .env("TSS_LOG", s.state("tss.log"))
            .env("TSS_TRASH_DIR", state.join("trash"))
            .output()
            .expect("tss runs");
        let said = stderr(&out);
        assert!(said.contains("secret"), "{written} {args:?} says which: {said}");
        said
    };
    let whole = state.join("secret-nothing");
    let whole = whole.to_str().expect("text");

    // Act
    for args in [
        &["-n", "secret-nothing"][..],
        &["-n", whole],
        &["-n", "--input", "secret.tss"],
        &["--output", "secret-file/secret.tss", "."],
        &["-n", "--include", "secret[", "."],
    ] {
        run("{}", args);
    }
    for written in [
        r#"{ "scan": { "threads": "secret" } }"#,
        r#"{ "skan": {} }"#,
        r#"{ "changes": { "protect": ["secret"] } }"#,
        r#"{ "changes": { "protect": "secret" } }"#,
        r#"{ "duplicates": { "reference": ["~/secret", 3] } }"#,
        r#"{ "changes": true }"#,
        r#"{ "ui": { "fps": 3 }, "skan": {} }"#,
        "{ not json",
    ] {
        run(written, &["-n", "."]);
    }

    // Assert: each is logged all the same.
    let log = s.log();
    let named: Vec<&str> = log.lines().filter(|l| l.contains("secret")).collect();
    assert!(named.is_empty(), "{}", named.join("\n"));
    for want in ["\"protect\"", "no group \"skan\"", "isn't valid JSON", "\"fps\""] {
        assert!(log.contains(want), "{want} missing from {log}");
    }
    assert!(log.lines().filter(|l| l.contains(" ERROR ")).count() >= 7, "{log}");
}

#[test]
fn a_log_grown_large_is_set_aside_as_tss_starts_the_one_before_it_let_go_and_one_named_by_hand_left() {
    // Arrange: a log past what tss keeps, and one set aside before it.
    let s = Sandbox::new();
    fs::write(s.tree().join("a"), b"a").expect("a file");
    let large = "an old line\n".repeat(1_500_000);
    fs::write(s.state("tss.log"), &large).expect("a large log");
    fs::write(s.state("tss.log.1"), b"older still").expect("the one before");
    fs::write(s.state("mine.log"), &large).expect("a log named by hand");

    // Act
    let own = s.tss([s.tree()]);
    let by_hand = s.tss([
        OsStr::new("--log-file"),
        s.state("mine.log").as_os_str(),
        s.tree().as_os_str(),
    ]);

    // Assert
    assert!(own.status.success() && by_hand.status.success(), "{}", stderr(&own));
    let len = |name: &str| fs::metadata(s.state(name)).map_or(0, |m| m.len());
    assert!(len("tss.log") > 0 && len("tss.log") < 1_000_000, "{}", len("tss.log"));
    assert_eq!(len("tss.log.1"), large.len() as u64);
    assert!(len("mine.log") > large.len() as u64);
    assert!(!s.state("mine.log.1").exists());
}
