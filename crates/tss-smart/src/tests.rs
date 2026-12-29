//! The rules, the matcher and the suggestions (PLAN_responsive-interface.md,
//! 8.7). Matching is tested end to end: real folders in a temporary folder,
//! read by the real scanner into the real engine, then matched, since a few
//! conditions read the disk (a marker's first bytes, a link's target).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use globset::GlobBuilder;
use tss_fakefs::run_scan;
use tss_ingest::{Engine, Keep};
use tss_scan::portable::Portable;
use tss_scan::{Message, Scan, ScanOptions, names};
use tss_tree::{DirFlags, DirId, Tree};

use crate::*;
use tss_strings::STRINGS;

/// A valid `CACHEDIR.TAG`.
const TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n# a cache\n";

const DAY: i64 = 86_400;

/// A temporary folder to build a tree in, and its path as the scan sees it.
fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let path = dir.path().canonicalize().expect("its path");
    (dir, path)
}

/// Writes `bytes` at `rel` below `root`, making the folders above it.
fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("a folder above")).expect("make the folders");
    fs::write(path, bytes).expect("write the file");
}

/// Every message a scan of `root` sends, in order.
fn messages(root: &Path) -> Vec<Message> {
    let scan = Scan::new(Portable, root.to_owned(), ScanOptions::default());
    let mut out = Vec::new();
    run_scan(&scan, 1, 1, |m| out.push(m));
    out
}

fn engine(root: &Path) -> Engine {
    Engine::new(&names::to_bytes(root.as_os_str()), Keep::Tree)
}

/// The rules on `os`, for a home folder at `home`.
fn rules(os: Os, home: &Path) -> Rules {
    Rules::new(
        RULES,
        os,
        &Places::on(os, Some(home.to_string_lossy().into_owned()), Vec::new()),
    )
}

/// The matches in a whole scan of `root`, which is the home folder, on
/// `os`.
fn matches(root: &Path, os: Os) -> Vec<Found> {
    let mut e = engine(root);
    for m in messages(root) {
        e.apply(m);
    }
    assert!(e.is_finished(), "the scan ended");
    rules(os, root)
        .find(e.tree().expect("a tree"), root, &|| false)
        .expect("not stopped")
}

/// A match as a test names it: its rule, its path below `root`, how safe
/// it is, and why less safe than its rule says.
type Named = (&'static str, String, Safety, Option<&'static str>);

fn named(found: &[Found], root: &Path) -> Vec<Named> {
    let mut out: Vec<Named> = found
        .iter()
        .map(|f| {
            // Its names joined by `/`, as the tests write paths, on any system.
            let below: Vec<String> = f
                .path
                .strip_prefix(root)
                .expect("below the root")
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            (f.rule.id, below.join("/"), f.safety, f.degraded)
        })
        .collect();
    out.sort();
    out
}

fn rule(id: &str) -> &'static Rule {
    RULES.iter().find(|r| r.id == id).expect("a rule of that id")
}

/// The folder named `name` in folder `dir`.
fn child(tree: &Tree, dir: DirId, name: &str) -> Option<DirId> {
    tree.children(dir).find(|&c| tree.name(c) == name.as_bytes())
}

// The rules.

#[test]
fn every_rule_is_whole_and_every_pattern_compiles_on_every_system() {
    // Arrange: every place known, as on a real machine of each system.
    let env = |os: Os| -> Vec<(String, String)> {
        match os {
            Os::Windows => ["LOCALAPPDATA", "APPDATA", "TEMP", "ProgramFiles"]
                .iter()
                .map(|k| ((*k).to_owned(), format!("C:/Users/u/{k}")))
                .collect(),
            _ => vec![("TMPDIR".to_owned(), "/tmp".to_owned())],
        }
    };
    let systems = [Os::MacOs, Os::Linux, Os::Windows];

    // Act
    let mut problems = Vec::new();
    let ids: HashSet<&str> = RULES.iter().map(|r| r.id).collect();
    for os in systems {
        let places = Places::on(os, Some("/home/u".to_owned()), env(os));
        for r in RULES.iter().filter(|r| r.platforms.contains(&os)) {
            let m = &r.matcher;
            let patterns = m.paths.on(os).iter().chain(m.exclude.on(os)).chain(r.guard.not_inside);
            for p in patterns {
                match places.fill(p) {
                    None if !p.contains("{program_files}") || os == Os::Windows => {
                        problems.push(format!("{os:?} {}: {p} names a place not known", r.id));
                    }
                    None => {}
                    Some(filled) if GlobBuilder::new(&filled).literal_separator(true).build().is_err() => {
                        problems.push(format!("{os:?} {}: {filled} doesn't compile", r.id));
                    }
                    Some(_) => {}
                }
            }
        }
    }
    for r in RULES {
        if r.verified.iter().any(|os| !r.platforms.contains(os)) {
            problems.push(format!("{}: verified where it doesn't apply", r.id));
        }
        if [r.category, r.name, r.explanation, r.lost].iter().any(|t| t.is_empty()) {
            problems.push(format!("{}: missing words", r.id));
        }
        if r.degrade
            .iter()
            .any(|d| d.safety <= r.safety || d.missing_sibling.is_empty())
        {
            problems.push(format!("{}: a degrade that makes it no less safe", r.id));
        }
        if (r.safety == Safety::Manual || r.action == Action::Report) && r.deletes() {
            problems.push(format!("{}: deletes what only its tool may clean", r.id));
        }
        if r.matcher.names.iter().any(|n| GlobBuilder::new(n).build().is_err()) {
            problems.push(format!("{}: a name pattern doesn't compile", r.id));
        }
    }

    // Assert
    assert_eq!(RULES.len(), 41, "dfdu's built-in rules");
    assert_eq!(ids.len(), RULES.len(), "each id once");
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn a_place_is_filled_from_the_environment_or_its_default_and_an_unknown_one_leaves_the_pattern_out() {
    // Arrange
    let home = Some("/home/u".to_owned());
    let set = Places::on(
        Os::Linux,
        home.clone(),
        vec![("CARGO_HOME".into(), "/opt/cargo".into())],
    );
    let unset = Places::on(Os::Linux, home, Vec::new());
    let pattern = "{env:CARGO_HOME|{home}/.cargo}/registry";

    // Act
    let (from_env, from_default) = (set.fill(pattern), unset.fill(pattern));
    let unknown = unset.fill("{local_data}/npm-cache");

    // Assert
    assert_eq!(from_env.as_deref(), Some("/opt/cargo/registry"));
    assert_eq!(from_default.as_deref(), Some("/home/u/.cargo/registry"));
    assert_eq!(unknown, None, "Linux has no local data folder");
}

// Matching.

#[test]
fn a_target_folder_beside_cargo_toml_is_one_regenerable_match_and_nothing_inside_it_is_matched() {
    // Arrange
    let (_keep, root) = folder();
    put(&root, "proj/Cargo.toml", b"[package]");
    put(&root, "proj/target/CACHEDIR.TAG", TAG);
    put(&root, "proj/target/debug/app", b"elf");
    // Inside it, what would match on its own: a tagged cache, and a
    // node_modules beside a package.json.
    put(&root, "proj/target/debug/cache/CACHEDIR.TAG", TAG);
    put(&root, "proj/target/debug/package.json", b"{}");
    put(&root, "proj/target/debug/node_modules/x/index.js", b"x");
    // Not beside a Cargo.toml: only its tag makes it a cache; and with no
    // tag, nothing.
    put(&root, "tagged/target/CACHEDIR.TAG", TAG);
    put(&root, "plain/target/out", b"o");

    // Act
    let found = matches(&root, Os::here());

    // Assert: the target folder is the Rust rule's, the higher priority,
    // not also the tag's.
    assert_eq!(
        named(&found, &root),
        [
            ("generic.cachedir-tag", "tagged/target".to_owned(), Safety::Review, None),
            ("rust.target", "proj/target".to_owned(), Safety::Regenerable, None),
        ]
    );
}

#[test]
fn node_modules_without_a_lockfile_beside_it_needs_review_and_without_package_json_is_no_match() {
    // Arrange
    let (_keep, root) = folder();
    put(&root, "locked/package.json", b"{}");
    put(&root, "locked/package-lock.json", b"{}");
    put(&root, "locked/node_modules/x/index.js", b"x");
    put(&root, "loose/package.json", b"{}");
    put(&root, "loose/node_modules/y/index.js", b"y");
    put(&root, "stray/node_modules/z/index.js", b"z");

    // Act
    let found = matches(&root, Os::here());

    // Assert
    let reason = rule("node.node_modules").degrade[0].reason;
    assert_eq!(
        named(&found, &root),
        [
            (
                "node.node_modules",
                "locked/node_modules".to_owned(),
                Safety::Regenerable,
                None
            ),
            (
                "node.node_modules",
                "loose/node_modules".to_owned(),
                Safety::Review,
                Some(reason)
            ),
        ]
    );
}

#[test]
fn a_cachedir_tag_matches_only_with_the_right_signature() {
    // Arrange
    let (_keep, root) = folder();
    put(&root, "right/CACHEDIR.TAG", TAG);
    put(
        &root,
        "wrong/CACHEDIR.TAG",
        b"Signature: 00000000000000000000000000000000\n",
    );
    put(&root, "short/CACHEDIR.TAG", b"Signature");
    put(&root, "named/cachedir.tag.txt", TAG);

    // Act
    let found = matches(&root, Os::here());

    // Assert
    assert_eq!(
        named(&found, &root),
        [("generic.cachedir-tag", "right".to_owned(), Safety::Review, None)]
    );
}

#[cfg(unix)]
#[test]
fn a_cachedir_tag_that_is_a_pipe_or_a_link_is_no_match_and_a_pipe_isnt_waited_on() {
    // Arrange: folders whose tag is a pipe nobody writes to, and a link to
    // a right one outside.
    let (_keep, root) = folder();
    put(&root, "outside/TAG", TAG);
    for f in ["pipe/blob", "link/blob"] {
        put(&root, f, b"blob");
    }
    let made = std::process::Command::new("mkfifo")
        .arg(root.join("pipe/CACHEDIR.TAG"))
        .status()
        .expect("mkfifo runs");
    assert!(made.success());
    std::os::unix::fs::symlink(root.join("outside/TAG"), root.join("link/CACHEDIR.TAG")).expect("a link");

    // Act: matched on a thread, as waiting on the pipe would never end.
    let (done, matched) = std::sync::mpsc::channel();
    let at = root.clone();
    std::thread::spawn(move || {
        let found = matches(&at, Os::here());
        done.send(found.iter().map(|f| f.path.clone()).collect::<Vec<_>>())
    });
    let found = matched.recv_timeout(std::time::Duration::from_secs(10));

    // Assert
    assert_eq!(found, Ok(Vec::new()));
}

#[test]
fn an_android_emulator_is_found_beside_its_ini_and_its_command_names_it() {
    // Arrange: two emulators, one's `.ini` gone, and the environment
    // saying nothing.
    let (_keep, root) = folder();
    for name in ["Pixel_8", "Lost"] {
        put(&root, &format!(".android/avd/{name}.avd/config.ini"), b"c");
        put(&root, &format!(".android/avd/{name}.avd/userdata.img"), &[1; 4_000]);
    }
    put(&root, ".android/avd/Pixel_8.ini", b"path=Pixel_8.avd");

    // Act
    let found = matches(&root, Os::Linux);

    // Assert
    let avds: Vec<&Found> = found.iter().filter(|f| f.rule.id == "android.avd").collect();
    let [avd] = avds[..] else {
        panic!("{:?}", named(&found, &root));
    };
    assert_eq!(avd.path, root.join(".android/avd/Pixel_8.avd"));
    assert_eq!(avd.command().as_deref(), Some("avdmanager delete avd -n Pixel_8"));
}

#[test]
fn an_emulator_whose_ending_is_in_capitals_is_named_without_it_in_its_command() {
    // Arrange: as a disk that ignores letter case matches it.
    let avd = Found {
        path: PathBuf::from("/h/.android/avd/MyPhone.AVD"),
        ..found("android.avd", 0, 0)
    };

    // Act
    let command = avd.command();

    // Assert
    assert_eq!(command.as_deref(), Some("avdmanager delete avd -n MyPhone"));
}

#[test]
fn a_word_a_shell_would_take_for_something_else_is_quoted_or_where_nothing_holds_it_not_given() {
    // Arrange
    let words = [
        "plain-1.0",
        "two words",
        "a=b",
        "%PATH%",
        "$HOME",
        "`id`",
        "it's",
        "a&b",
        "",
    ];

    // Act
    let on = |windows| words.map(|w| crate::matcher::quoted(w, windows));

    // Assert
    let some = |w: &str| Some(w.to_owned());
    assert_eq!(
        on(false),
        [
            some("plain-1.0"),
            some("'two words'"),
            some("a=b"),
            some("%PATH%"),
            some("'$HOME'"),
            some("'`id`'"),
            some(r"'it'\''s'"),
            some("'a&b'"),
            some("''"),
        ]
    );
    assert_eq!(
        on(true),
        [
            some("plain-1.0"),
            some(r#""two words""#),
            some(r#""a=b""#),
            None,
            None,
            None,
            some(r#""it's""#),
            some(r#""a&b""#),
            some(r#""""#),
        ]
    );
}

#[test]
fn no_rules_command_is_left_with_a_blank_to_fill_and_an_odd_name_in_one_is_quoted() {
    for rule in RULES.iter().filter(|r| r.native.is_some()) {
        for name in ["plain", "with space", "it's"] {
            // Arrange
            let found = Found {
                path: PathBuf::from("/h").join(name),
                ..found(rule.id, 0, 0)
            };

            // Act
            let command = found.command().expect("its tool's command");

            // Assert
            assert!(!command.contains(['{', '}']), "{}: {command}", rule.id);
            if name == "with space" && rule.native.is_some_and(|n| n.command.contains(&"{name}")) {
                let quote = if cfg!(windows) { '"' } else { '\'' };
                assert!(command.ends_with(&format!("{quote}with space{quote}")), "{command}");
            }
        }
    }
}

#[test]
fn a_rules_place_is_found_however_its_letters_are_written_where_the_system_ignores_case() {
    // Arrange: a home folder whose rules were told of it in other letters.
    let (_keep, root) = folder();
    put(&root, "Library/Caches/pip/http/a", b"a");
    put(&root, ".cache/pip/http/a", b"a");
    let other_letters = |p: &Path| PathBuf::from(p.to_string_lossy().to_uppercase());
    let mut engine = engine(&root);
    messages(&root).into_iter().for_each(|m| engine.apply(m));
    let tree = engine.tree().expect("a tree");
    let ids = |os: Os| {
        let found = rules(os, &other_letters(&root))
            .find(tree, &root, &|| false)
            .expect("not stopped");
        found.iter().map(|f| f.rule.id).collect::<HashSet<_>>()
    };

    // Act and assert
    assert!(ids(Os::MacOs).contains("pip.cache"), "{:?}", ids(Os::MacOs));
    assert_eq!(ids(Os::Linux), HashSet::new(), "there, another folder");
}

#[test]
fn caches_at_known_places_match_each_at_its_own_place_nested_ones_too() {
    // Arrange: a Mac's home folder.
    let (_keep, root) = folder();
    put(&root, "Library/Caches/pip/http/a", b"a");
    put(&root, "Library/Caches/com.example/b", b"b");
    put(&root, ".npm/_cacache/index", b"i");
    put(&root, "Documents/Caches/pip/c", b"not a known place");

    // Act
    let found = matches(&root, Os::MacOs);

    // Assert
    assert_eq!(
        named(&found, &root),
        [
            ("npm.cache", ".npm/_cacache".to_owned(), Safety::Safe, None),
            ("pip.cache", "Library/Caches/pip".to_owned(), Safety::Safe, None),
            ("sys.user-caches", "Library/Caches".to_owned(), Safety::Review, None),
        ]
    );
}

#[cfg(unix)]
#[test]
fn a_link_whose_target_is_gone_matches_and_one_whose_target_is_there_does_not() {
    // Arrange
    let (_keep, root) = folder();
    put(&root, "Documents/real.txt", b"r");
    std::os::unix::fs::symlink(root.join("Documents/real.txt"), root.join("Documents/good")).expect("a link");
    std::os::unix::fs::symlink(root.join("Documents/gone.txt"), root.join("Documents/dangling")).expect("a link");

    // Act
    let found = matches(&root, Os::here());

    // Assert
    assert_eq!(
        named(&found, &root),
        [(
            "content.broken-links",
            "Documents/dangling".to_owned(),
            Safety::Review,
            None
        )]
    );
}

/// A folder of 2,500 files, read in three chunks, holding matches whose
/// conditions are the folder's other entries.
fn wide(root: &Path) {
    for i in 0..2_500 {
        put(root, &format!("wide/f{i:04}"), b"");
    }
    put(root, "wide/Cargo.toml", b"[package]");
    put(root, "wide/target/CACHEDIR.TAG", TAG);
    put(root, "wide/package.json", b"{}");
    put(root, "wide/package-lock.json", b"{}");
    put(root, "wide/node_modules/m/index.js", b"m");
}

#[test]
fn a_wide_folder_s_matches_are_never_wrong_part_way_through_its_listing() {
    // Arrange
    let (_keep, root) = folder();
    wide(&root);
    let msgs = messages(&root);
    let whole = matches(&root, Os::here());
    let decided = |f: &Found| {
        let below = f.path.strip_prefix(&root).expect("below the root").to_owned();
        (f.rule.id, below, f.safety, f.degraded)
    };
    let right: HashSet<_> = whole.iter().map(decided).collect();
    let rules = rules(Os::here(), &root);

    // Act: matched after every message, as a scan's tree is.
    let mut e = engine(&root);
    let mut seen = Vec::new();
    for m in msgs {
        e.apply(m);
        let found = rules
            .find(e.tree().expect("a tree"), &root, &|| false)
            .expect("not stopped");
        seen.push(found.iter().map(decided).collect::<Vec<_>>());
    }

    // Assert
    assert_eq!(right.len(), 2, "target and node_modules: {right:?}");
    for (i, found) in seen.iter().enumerate() {
        for f in found {
            assert!(right.contains(f), "after message {i}: {f:?} isn't one of {right:?}");
        }
    }
    assert_eq!(seen.last().map(Vec::len), Some(2));
}

#[test]
fn nothing_in_a_folder_is_decided_until_its_listing_ends() {
    // Arrange: every message but the wide folder's last.
    let (_keep, root) = folder();
    wide(&root);
    let msgs = messages(&root);
    let mut whole = engine(&root);
    for m in msgs.clone() {
        whole.apply(m);
    }
    let tree = whole.tree().expect("a tree");
    let wide_dir = child(tree, tree.root(), "wide").expect("the wide folder");
    let (close, rest): (Vec<Message>, Vec<Message>) = msgs
        .into_iter()
        .partition(|m| matches!(m, Message::Close { dir, .. } if *dir == wide_dir));
    let rules = rules(Os::here(), &root);
    let mut e = engine(&root);
    for m in rest {
        e.apply(m);
    }
    let held = |e: &Engine| {
        let t = e.tree().expect("a tree");
        (
            t.flags(wide_dir).contains(DirFlags::LISTED),
            child(t, wide_dir, "target").is_some(),
        )
    };
    assert_eq!(held(&e), (false, true), "its folders are in, its listing not ended");

    // Act
    let before = rules
        .find(e.tree().expect("a tree"), &root, &|| false)
        .expect("not stopped");
    for m in close {
        e.apply(m);
    }
    let after = rules
        .find(e.tree().expect("a tree"), &root, &|| false)
        .expect("not stopped");

    // Assert
    assert!(before.is_empty(), "{before:?}");
    assert_eq!(after.len(), 2, "{after:?}");
}

#[test]
fn matching_stops_part_way_when_told() {
    // Arrange
    let (_keep, root) = folder();
    put(&root, "a/CACHEDIR.TAG", TAG);
    let mut e = engine(&root);
    for m in messages(&root) {
        e.apply(m);
    }

    // Act
    let found = rules(Os::here(), &root).find(e.tree().expect("a tree"), &root, &|| true);

    // Assert
    assert_eq!(found, None);
}

// Suggestions.

/// A match of `id` at `/x`, `allocated` bytes, newest change `age` days
/// ago, as safe as its rule says.
fn found(id: &str, allocated: u64, age: i64) -> Found {
    let rule = rule(id);
    Found {
        rule,
        at: At::Dir(DirId::ROOT),
        path: PathBuf::from("/x"),
        safety: rule.safety,
        degraded: None,
        allocated,
        newest: NOW - age * DAY,
        items: 1,
        scanning: false,
    }
}

const NOW: i64 = 1_800_000_000;
const GIB: u64 = 1 << 30;

#[test]
fn each_reason_a_match_is_or_isn_t_suggested() {
    // Arrange
    let clear = Checks::default();
    let tracked = Checks {
        tracked: true,
        running: None,
    };
    let running = Checks {
        tracked: false,
        running: Some("Xcode"),
    };
    let scanning = Found {
        scanning: true,
        ..found("pip.cache", GIB, 30)
    };
    let degraded = Found {
        safety: Safety::Review,
        ..found("node.node_modules", GIB, 60)
    };

    // Act
    let cases = [
        suggest(&found("pip.cache", GIB, 8), &clear, NOW),
        suggest(&found("pip.cache", GIB, 6), &clear, NOW),
        suggest(&found("pip.cache", 1, 30), &clear, NOW),
        suggest(&scanning, &clear, NOW),
        suggest(&found("xcode.derived-data", GIB, 30), &running, NOW),
        suggest(&found("node.node_modules", GIB, 60), &tracked, NOW),
        suggest(&found("node.node_modules", GIB, 29), &clear, NOW),
        suggest(&found("node.node_modules", GIB, 31), &clear, NOW),
        suggest(&degraded, &clear, NOW),
        suggest(&found("xcode.archives", GIB, 365), &clear, NOW),
        suggest(&found("docker.desktop-disk", 100 * GIB, 365), &clear, NOW),
    ];

    // Assert
    assert_eq!(
        cases,
        [
            Why::Suggested,
            Why::Recent(7),
            Why::Small(rule("pip.cache").min_size),
            Why::Scanning,
            Why::Running("Xcode"),
            Why::Tracked,
            Why::Recent(30),
            Why::Suggested,
            Why::NotSafeEnough(Safety::Review),
            Why::NotSafeEnough(Safety::Review),
            Why::NotSafeEnough(Safety::Manual),
        ]
    );
}

#[test]
fn git_is_asked_only_where_the_rule_cares_and_a_program_named_running_is_found() {
    // Arrange
    let running: HashSet<String> = ["Xcode".to_owned(), "zsh".to_owned()].into();

    // Act
    let cache = Checks::of(&found("pip.cache", GIB, 30), &running, |_| {
        panic!("pip's cache isn't asked about")
    });
    let derived = Checks::of(&found("xcode.derived-data", GIB, 30), &running, |_| false);
    let modules = Checks::of(&found("node.node_modules", GIB, 30), &HashSet::new(), |p| {
        p == Path::new("/x")
    });

    // Assert
    assert_eq!(cache, Checks::default());
    assert_eq!(derived.running, Some("Xcode"));
    assert!(modules.tracked);
}

#[test]
fn git_tracks_a_folder_holding_an_added_file_and_not_one_it_ignores_or_outside_a_repository() {
    // Arrange
    let (_keep, root) = folder();
    put(&root, "repo/kept/a.txt", b"a");
    put(&root, "repo/built/b.o", b"b");
    put(&root, "loose/c.txt", b"c");
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(root.join("repo"))
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("git runs")
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "kept/a.txt"]);

    // Act
    let paths = [root.join("repo/kept"), root.join("repo/built"), root.join("loose")];
    let asking: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let tracked = tracked_by_git(&asking, &|| false).expect("not stopped");

    // Assert
    assert_eq!(tracked, HashSet::from([root.join("repo/kept")]));
}

#[test]
fn git_is_asked_about_many_paths_in_several_repositories_at_once_and_each_answer_is_its_own() {
    // Arrange: in `outer`, 300 folders, every third holding a tracked
    // file; a tracked file; folders named as git would read a pattern and
    // its magic, the second tracked; and a repository inside it,
    // `outer/inner`, tracking its own `kept` folder, which `outer` doesn't.
    let (_keep, root) = folder();
    let git = |repo: &str, args: &[&str]| {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(root.join(repo))
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("git runs")
            .success();
        assert!(ok, "git {args:?} in {repo}");
    };
    let mut want = HashSet::new();
    let mut paths = Vec::new();
    for i in 0..300 {
        put(&root, &format!("outer/d{i}/f.txt"), b"x");
        paths.push(root.join(format!("outer/d{i}")));
        if i % 3 == 0 {
            want.insert(root.join(format!("outer/d{i}")));
        }
    }
    // Names git could read as a pattern or as magic: Windows allows
    // neither `*` nor `:` in a name, so there they can't arise.
    let odd = !cfg!(windows);
    put(&root, "outer/tracked.log", b"x");
    put(&root, "outer/a/f.txt", b"x");
    if odd {
        put(&root, "outer/[ab]*/f.txt", b"x");
        put(&root, "outer/:(odd)/f.txt", b"x");
    }
    put(&root, "outer/inner/kept/f.txt", b"x");
    git("outer", &["init", "-q"]);
    for i in (0..300).step_by(3) {
        git("outer", &["add", &format!("d{i}/f.txt")]);
    }
    git("outer", &["add", "tracked.log", "a/f.txt"]);
    if odd {
        git("outer", &["--literal-pathspecs", "add", ":(odd)/f.txt"]);
    }
    git("outer/inner", &["init", "-q"]);
    git("outer/inner", &["add", "kept/f.txt"]);
    for p in ["outer/tracked.log", "outer/inner/kept"] {
        paths.push(root.join(p));
    }
    want.insert(root.join("outer/tracked.log"));
    want.insert(root.join("outer/inner/kept"));
    if odd {
        paths.extend([root.join("outer/[ab]*"), root.join("outer/:(odd)")]);
        want.insert(root.join("outer/:(odd)"));
    }

    // Act
    let asking: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let tracked = tracked_by_git(&asking, &|| false).expect("not stopped");
    let stopped = tracked_by_git(&asking, &|| true);

    // Assert: `[ab]*` isn't taken for a pattern matching the tracked `a`,
    // nor `:(odd)` for magic git refuses, failing the call for every path.
    assert_eq!(tracked, want);
    assert_eq!(stopped, None);
}

/// Runs git in `dir` with `args`, which must succeed.
fn git_in(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("git runs")
        .success();
    assert!(ok, "git {args:?} in {}", dir.display());
}

/// A repository at `rel` below `root` with `files` added, each made first.
fn repo_with(root: &Path, rel: &str, files: &[&str]) -> PathBuf {
    let repo = root.join(rel);
    for f in files {
        put(&repo, f, b"x");
    }
    git_in(&repo, &["init", "-q"]);
    git_in(&repo, &["add", "--", "."]);
    repo
}

fn ask(paths: &[PathBuf]) -> HashSet<PathBuf> {
    let asking: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    tracked_by_git(&asking, &|| false).expect("not stopped")
}

#[cfg(unix)]
#[test]
fn asking_git_runs_no_program_that_a_repository_found_on_the_disk_names() {
    // Arrange: a repository, as an archive, a stick or a shared folder may
    // carry one, whose own settings have git run a program as it reads.
    let (_keep, root) = folder();
    let repo = repo_with(&root, "repo", &["kept/a.txt"]);
    put(&root, "repo/built/b.o", b"b");
    let ran = root.join("ran");
    git_in(
        &repo,
        &["config", "core.fsmonitor", &format!("touch '{}'; false", ran.display())],
    );

    // Act
    let tracked = ask(&[root.join("repo/kept"), root.join("repo/built")]);

    // Assert
    assert!(!ran.exists(), "asking git ran the program the repository names");
    assert_eq!(tracked, HashSet::from([root.join("repo/kept")]));
}

#[test]
fn every_path_in_a_repository_git_cannot_read_is_kept_as_if_tracked() {
    // Arrange: a repository needing a git newer than any, as a repository
    // made by a newer git, or owned by someone else, fails under this one;
    // and one beside it git reads, a path in each.
    let (_keep, root) = folder();
    let unread = repo_with(&root, "unread", &["kept/a.txt"]);
    put(&root, "unread/built/b.o", b"b");
    git_in(&unread, &["config", "core.repositoryformatversion", "1"]);
    git_in(&unread, &["config", "extensions.nosuchextension", "true"]);
    repo_with(&root, "read", &["kept/a.txt"]);
    put(&root, "read/built/b.o", b"b");

    // Act
    let tracked = ask(&[
        root.join("unread/kept"),
        root.join("unread/built"),
        root.join("read/kept"),
        root.join("read/built"),
    ]);

    // Assert: what git couldn't say is kept; what it could stands.
    assert_eq!(
        tracked,
        HashSet::from([
            root.join("unread/kept"),
            root.join("unread/built"),
            root.join("read/kept")
        ])
    );
}

#[test]
fn a_folder_named_in_decomposed_letters_is_tracked_whichever_form_git_prints_its_name_in() {
    // Arrange: `Café` written as `e` and a combining accent, as older Macs
    // wrote names; git on a Mac prints it composed.
    let (_keep, root) = folder();
    let cafe = "Cafe\u{301}";
    repo_with(&root, "repo", &[&format!("{cafe}/node_modules/x.js")]);
    put(&root, &format!("repo/{cafe}/other/y.js"), b"y");

    // Act
    let tracked = ask(&[
        root.join("repo").join(cafe).join("node_modules"),
        root.join("repo").join(cafe).join("other"),
    ]);

    // Assert
    assert_eq!(
        tracked,
        HashSet::from([root.join("repo").join(cafe).join("node_modules")])
    );
}

#[cfg(unix)]
#[test]
fn a_folder_reached_through_a_link_is_asked_about_in_the_repository_it_is_really_in() {
    // Arrange: `link` leads into a repository's `app`, the repository
    // itself above where the link leads.
    let (_keep, root) = folder();
    repo_with(&root, "real", &["app/node_modules/x.js"]);
    put(&root, "real/app/built/b.o", b"b");
    std::os::unix::fs::symlink(root.join("real/app"), root.join("link")).expect("a link");

    // Act
    let tracked = ask(&[root.join("link/node_modules"), root.join("link/built")]);

    // Assert
    assert_eq!(tracked, HashSet::from([root.join("link/node_modules")]));
}

/// A file at `rel` below `root` of `len` bytes, holding none on the disk,
/// last changed `days` ago.
fn sparse(root: &Path, rel: &str, len: u64, days: u64) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("a folder above")).expect("make the folders");
    let file = fs::File::create(&path).expect("make the file");
    file.set_len(len).expect("its length");
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(days * DAY as u64);
    file.set_modified(then).expect("its time");
}

// On Windows the rules for big files are off until checked there.
#[cfg(not(windows))]
#[test]
fn a_big_file_inside_a_repository_a_library_or_an_app_s_bundle_is_never_offered_alone() {
    // Arrange: big old files and a big video, each a working part of what
    // holds it; and, beside them, a video and an old disk image of the
    // user's own.
    let (_keep, root) = folder();
    let big = 3 << 29;
    sparse(&root, "proj/.git/objects/pack/pack-1.pack", big, 400);
    sparse(
        &root,
        "Pictures/Photos Library.photoslibrary/originals/A/clip.mov",
        big,
        1,
    );
    sparse(&root, "VMs/Windows.pvm/harddisk.hds", big, 400);
    sparse(&root, "Movies/Cut.fcpbundle/Media/clip.mov", big, 1);
    sparse(&root, "Applications/Game.app/Contents/Resources/data.pak", big, 400);
    sparse(&root, "Movies/holiday.mov", big, 1);
    sparse(&root, "old.dmg", big, 400);

    for os in [Os::MacOs, Os::Linux] {
        // Act
        let found = matches(&root, os);

        // Assert
        let large: Vec<(&str, String)> = named(&found, &root)
            .into_iter()
            .filter(|(id, ..)| id.starts_with("content.large"))
            .map(|(id, path, ..)| (id, path))
            .collect();
        assert_eq!(
            large,
            [
                ("content.large-old", "old.dmg".to_owned()),
                ("content.large-videos", "Movies/holiday.mov".to_owned())
            ],
            "{os:?}"
        );
    }
}

#[test]
fn a_dependencies_folder_holding_a_git_repository_needs_review() {
    // Arrange: a .venv holding a package installed from a clone of its
    // repository (pip install -e), with work in it; a node_modules holding
    // one whose .git is a file naming where the repository is; and, beside
    // them, plain ones.
    let (_keep, root) = folder();
    put(&root, "app/uv.lock", b"");
    put(&root, "app/.venv/pyvenv.cfg", b"home = /usr");
    put(&root, "app/.venv/src/mylib/.git/HEAD", b"ref: refs/heads/main\n");
    put(&root, "app/.venv/src/mylib/work.py", b"saved nowhere else");
    put(&root, "web/package.json", b"{}");
    put(&root, "web/package-lock.json", b"{}");
    put(&root, "web/node_modules/@scope/dep/.git", b"gitdir: /elsewhere\n");
    put(&root, "plain/uv.lock", b"");
    put(&root, "plain/.venv/pyvenv.cfg", b"home = /usr");

    // Act
    let found = matches(&root, Os::here());

    // Assert
    let reason = STRINGS.smart_rules.holds_repository;
    assert_eq!(
        named(&found, &root),
        [
            (
                "node.node_modules",
                "web/node_modules".to_owned(),
                Safety::Review,
                Some(reason)
            ),
            ("python.venv", "app/.venv".to_owned(), Safety::Review, Some(reason)),
            ("python.venv", "plain/.venv".to_owned(), Safety::Regenerable, None),
        ]
    );
}

#[test]
fn an_archive_is_taken_for_extracted_only_beside_a_folder_of_its_name_without_its_ending() {
    // Arrange: archives in Downloads, each beside a folder named as it is
    // without its ending, all of it; and two beside what only looks so.
    let (_keep, root) = folder();
    for (archive, beside) in [
        ("photos.zip", "photos"),
        ("site.tar.gz", "site"),
        ("release-1.2.zip", "release-1.2"),
        ("My.Thesis.Final.zip", "My"),
    ] {
        sparse(&root, &format!("Downloads/{archive}"), 2 << 20, 1);
        fs::create_dir_all(root.join("Downloads").join(beside)).expect("a folder");
    }
    sparse(&root, "Downloads/backup.zip", 2 << 20, 1);
    put(&root, "Downloads/backup", b"a file, not what the archive held");

    // Act
    let found = matches(&root, Os::MacOs);

    // Assert
    let extracted: Vec<String> = named(&found, &root)
        .into_iter()
        .filter(|(id, ..)| *id == "content.extracted-archives")
        .map(|(_, path, ..)| path)
        .collect();
    assert_eq!(
        extracted,
        [
            "Downloads/photos.zip",
            "Downloads/release-1.2.zip",
            "Downloads/site.tar.gz"
        ]
    );
}

#[test]
fn a_folder_holding_a_match_whose_program_runs_is_held_back_as_that_match_is() {
    // Arrange: a Mac's caches, Chrome's among them, Chrome running.
    let (_keep, root) = folder();
    put(&root, "Library/Caches/Google/Chrome/Default/Cache/data_0", b"c");
    put(&root, "Library/Caches/com.example/b", b"b");
    let running: HashSet<String> = ["Google Chrome".to_owned()].into();

    // Act
    let found = matches(&root, Os::MacOs);
    let inside = guarded_inside(&found);
    let mut checked: Vec<(&str, Option<&str>)> = found
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let within = inside.get(&i).into_iter().flatten().map(|&j| &found[j]);
            (
                f.rule.id,
                Checks::of(f, &running, |_| false).with_inside(within, &running).running,
            )
        })
        .collect();
    checked.sort();

    // Assert: deleting the caches deletes Chrome's too.
    assert_eq!(
        checked,
        [
            ("browser.chrome-cache", Some("Google Chrome")),
            ("sys.user-caches", Some("Google Chrome"))
        ]
    );
}
