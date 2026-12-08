use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use tss_duplicates::{Disk, Reading};

use super::*;
use crate::app::{Options, Tab};

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 140,
    height: 40,
};

/// Bytes that differ from file to file: `seed` sets them.
fn bytes(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn scan(root: &Path) -> tss_engine::Engine {
    let scan = tss_scan::Scan::new(
        tss_scan::portable::Portable,
        root.to_owned(),
        tss_scan::ScanOptions::default(),
    );
    let mut engine = tss_engine::Engine::new(&names::to_bytes(root.as_os_str()), tss_engine::Keep::Tree);
    tss_sim::run_scan(&scan, 1, 1, |m| engine.apply(m));
    engine.wait_sorted();
    engine
}

fn text(buf: &Buffer) -> String {
    buf.content().iter().map(|c| c.symbol()).collect()
}

#[test]
fn the_tab_finds_copied_files_and_folders_on_disk_lists_folders_first_and_frees_what_they_waste() {
    // Arrange: a.bin and b.bin the same; x/ and y/ the same, a big file and
    // a small one each; c.bin like a.bin but for one byte.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for d in ["x", "y"] {
        std::fs::create_dir_all(root.join(d)).expect("a folder");
        std::fs::write(root.join(d).join("big.dat"), bytes(3, 3 << 20)).expect("a file");
        std::fs::write(root.join(d).join("note.txt"), b"the same small note").expect("a file");
    }
    std::fs::write(root.join("a.bin"), bytes(1, 2 << 20)).expect("a file");
    std::fs::write(root.join("b.bin"), bytes(1, 2 << 20)).expect("a file");
    let mut other = bytes(1, 2 << 20);
    other[1 << 20] ^= 1;
    std::fs::write(root.join("c.bin"), other).expect("a file");
    let mut app = App::new(
        scan(&root),
        Options {
            tab: Tab::Duplicates,
            ..Options::default()
        },
    )
    .with_finder(Box::new(|| Finder::start(Arc::new(Disk), 2, Reading::default())));

    // Act: frames, as the loop draws them, until the readers are done.
    let start = Instant::now();
    let mut buf = Buffer::empty(AREA);
    while app.dupes.as_ref().is_none_or(|d| !d.settled()) && start.elapsed() < Duration::from_secs(20) {
        crate::frame::render(&mut app, &mut buf, AREA);
        std::thread::sleep(Duration::from_millis(10));
    }
    crate::frame::render(&mut app, &mut buf, AREA);
    let closed = text(&buf);
    app.handle(&Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    crate::frame::render(&mut app, &mut buf, AREA);
    let open = text(&buf);

    // Assert
    let tree = app.tree().expect("a tree");
    let d = app.dupes.as_ref().expect("the tab");
    let groups = d.list.clone();
    let kinds: Vec<(bool, Vec<String>)> = groups
        .iter()
        .map(|l| {
            let mut names: Vec<String> = l
                .copies
                .iter()
                .map(|c| String::from_utf8_lossy(&c.name).into_owned())
                .collect();
            names.sort();
            (l.folder, names)
        })
        .collect();
    assert_eq!(
        kinds,
        [
            (true, vec!["x".to_owned(), "y".to_owned()]),
            (false, vec!["a.bin".to_owned(), "b.bin".to_owned()])
        ],
        "folders first, and the folders' files not listed again"
    );
    let x = tree.children(DirId::ROOT).find(|&c| tree.name(c) == b"x").expect("x");
    let a = std::fs::metadata(root.join("a.bin")).expect("a.bin");
    #[cfg(unix)]
    let a_allocated = {
        use std::os::unix::fs::MetadataExt;
        a.blocks() * 512
    };
    #[cfg(not(unix))]
    let a_allocated = a.len();
    let total = tree.totals(x).allocated + a_allocated;
    assert_eq!(tab_figure(&app), Some(text::size(total)));
    assert!(closed.contains("folder ×2") && closed.contains("file ×2"), "{closed}");
    assert!(open.contains('★'), "{open}");
}

#[test]
fn with_a_finished_search_ten_frames_on_either_tab_build_the_list_once_at_most() {
    // Arrange: a.bin and its copy b.bin, the search finished.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    std::fs::write(root.join("a.bin"), bytes(1, 2 << 20)).expect("a file");
    std::fs::write(root.join("b.bin"), bytes(1, 2 << 20)).expect("a file");
    let mut app = App::new(
        scan(&root),
        Options {
            tab: Tab::Duplicates,
            ..Options::default()
        },
    )
    .with_finder(Box::new(|| Finder::start(Arc::new(Disk), 2, Reading::default())));
    let mut buf = Buffer::empty(AREA);
    let start = Instant::now();
    while app.dupes.as_ref().is_none_or(|d| !d.settled()) && start.elapsed() < Duration::from_secs(20) {
        crate::frame::render(&mut app, &mut buf, AREA);
        std::thread::sleep(Duration::from_millis(10));
    }
    crate::frame::render(&mut app, &mut buf, AREA);
    assert!(text(&buf).contains("file ×2"), "the search found the copy");
    let before = app.dupes.as_ref().expect("the tab").builds;

    // Act: five frames on the Duplicates tab, five on the ncdu tab, whose
    // tab bar shows what it found.
    for tab in [Tab::Duplicates, Tab::Ncdu] {
        app.tab = tab;
        for _ in 0..5 {
            app.dirty = true;
            crate::frame::render(&mut app, &mut buf, AREA);
        }
    }

    // Assert
    let built = app.dupes.as_ref().expect("the tab").builds - before;
    assert!(built <= 1, "the list was built {built} times for ten frames");
}

#[test]
fn r_makes_the_chosen_copys_folder_hold_originals_and_o_changes_what_comes_first_both_saved() {
    // Arrange: a.bin, older, and its copy keep/b.bin.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(root.join("keep")).expect("a folder");
    std::fs::write(root.join("a.bin"), bytes(5, 2 << 20)).expect("a file");
    std::fs::write(root.join("keep/b.bin"), bytes(5, 2 << 20)).expect("a file");
    std::fs::File::open(root.join("a.bin"))
        .and_then(|f| f.set_modified(std::time::SystemTime::now() - Duration::from_secs(86_400)))
        .expect("older");
    let config = dir.path().join("config.json");
    let mut app = App::new(
        scan(&root),
        Options {
            tab: Tab::Duplicates,
            config: Some(config.clone()),
            ..Options::default()
        },
    )
    .with_finder(Box::new(|| Finder::start(Arc::new(Disk), 1, Reading::default())));
    let mut buf = Buffer::empty(AREA);
    let start = Instant::now();
    while app.dupes.as_ref().is_none_or(|d| !d.settled()) && start.elapsed() < Duration::from_secs(20) {
        crate::frame::render(&mut app, &mut buf, AREA);
        std::thread::sleep(Duration::from_millis(10));
    }
    let original = |app: &App| {
        let listed = &app.dupes.as_ref().expect("the tab").list;
        String::from_utf8_lossy(&listed[0].copies[listed[0].original].name).into_owned()
    };
    let press = |app: &mut App, code| {
        app.handle(&Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
        rest(app);
    };
    let before = original(&app);

    // Act: open the group, choose keep/b.bin, press R; then O.
    press(&mut app, KeyCode::Enter);
    let d = app.dupes.as_ref().expect("the tab");
    let b_row = d
        .rows
        .iter()
        .position(|r| matches!(r, Row::Copy(0, c) if d.list[0].copies[*c].name == b"b.bin"))
        .expect("b.bin's row");
    app.dupes.as_mut().expect("the tab").cursor = b_row;
    press(&mut app, KeyCode::Char('R'));
    let after = original(&app);
    press(&mut app, KeyCode::Char('O'));

    // Assert
    assert_eq!((before.as_str(), after.as_str()), ("a.bin", "b.bin"));
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&config).expect("saved")).expect("JSON");
    let keep = root.join("keep").to_string_lossy().into_owned();
    assert_eq!(saved["duplicates"]["reference"], serde_json::json!([keep]));
    assert_eq!(saved["duplicates"]["original"], "shallowest");
}

/// The tab on `root`, able to change files, read to the end.
fn settled(root: &Path, trash: &Path) -> App {
    let deleter = tss_delete::Deleter::new(
        tss_delete::Mode::Folder(trash.to_owned()),
        tss_delete::Protect::new(None, root, &[]),
        tss_delete::Journal::at(trash.with_extension("journal")),
    );
    let mut app = App::new(
        scan(root),
        Options {
            tab: Tab::Duplicates,
            ..Options::default()
        },
    )
    .with_finder(Box::new(|| Finder::start(Arc::new(Disk), 2, Reading::default())))
    .with_changes(crate::delete::Changes {
        deleter: Some(Arc::new(deleter)),
        replacer: Some(Arc::new(tss_duplicates::replace::Replacer::new(
            tss_delete::Protect::new(None, root, &[]),
            tss_delete::Journal::at(trash.with_extension("replacing")),
        ))),
        permanent: false,
    });
    let start = Instant::now();
    while app.dupes.as_ref().is_none_or(|d| !d.settled()) && start.elapsed() < Duration::from_secs(20) {
        crate::frame::render(&mut app, &mut Buffer::empty(AREA), AREA);
        std::thread::sleep(Duration::from_millis(10));
    }
    app
}

fn press(app: &mut App, code: KeyCode) -> String {
    app.handle(&Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    rest(app)
}

/// Frames, as the loop draws them, until the tab's list is built as it
/// now stands; the last one.
fn rest(app: &mut App) -> String {
    let mut buf = Buffer::empty(AREA);
    let start = Instant::now();
    loop {
        crate::frame::render(app, &mut buf, AREA);
        if app.dupes.as_ref().is_none_or(Dupes::settled) || start.elapsed() > Duration::from_secs(20) {
            return text(&buf);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits for the replacing thread, as the loop does.
fn replaced(app: &mut App) -> String {
    let start = Instant::now();
    while replacing::poll(app) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
    rest(app)
}

/// Puts the cursor on the line `pick` chooses.
fn choose(app: &mut App, pick: impl Fn(&Row, &[Listed]) -> bool) {
    let d = app.dupes.as_ref().expect("the tab");
    let at = d.rows.iter().position(|r| pick(r, &d.list)).expect("the line");
    app.dupes.as_mut().expect("the tab").cursor = at;
}

/// How many copies' rows show: those of the groups opened.
fn copies_shown(app: &App) -> usize {
    let d = app.dupes.as_ref().expect("the tab");
    d.rows.iter().filter(|r| matches!(r, Row::Copy(..))).count()
}

fn names_of(app: &App) -> Vec<Vec<String>> {
    app.dupes
        .as_ref()
        .expect("the tab")
        .list
        .iter()
        .map(|l| {
            let mut names: Vec<String> = l
                .copies
                .iter()
                .map(|c| String::from_utf8_lossy(&c.name).into_owned())
                .collect();
            names.sort();
            names
        })
        .collect()
}

#[cfg(unix)]
fn inode(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).expect("a file").ino()
}

/// Sets `paths` below `root` a day back, so they are the originals.
fn older(root: &Path, paths: &[&str]) {
    let day_ago = std::time::SystemTime::now() - Duration::from_secs(86_400);
    for p in paths {
        std::fs::File::open(root.join(p))
            .and_then(|f| f.set_modified(day_ago))
            .expect("a day back");
    }
}

#[test]
fn shift_l_and_c_on_a_group_replace_its_copies_after_the_dialog_and_the_tab_shows_what_they_became() {
    // Arrange: a.bin and its copy b.bin; c.bin and its copy d.bin. The
    // older of each is the original.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    for (name, seed, len) in [
        ("a.bin", 1, 2 << 20),
        ("b.bin", 1, 2 << 20),
        ("c.bin", 2, 3 << 20),
        ("d.bin", 2, 3 << 20),
    ] {
        std::fs::write(root.join(name), bytes(seed, len)).expect("a file");
    }
    older(&root, &["a.bin", "c.bin"]);
    let mut app = settled(&root, &dir.path().join("trash"));
    let group_of = |name: &'static str| move |r: &Row, listed: &[Listed]| matches!(r, Row::Group(g) if listed[*g].copies.iter().any(|c| c.name == name.as_bytes()));

    // Act: l on a.bin's group, which only opens it, as → does; then L on
    // it, and c on c.bin's.
    choose(&mut app, group_of("a.bin"));
    press(&mut app, KeyCode::Char('l'));
    let opened = (app.overlay.is_none(), copies_shown(&app));
    choose(&mut app, group_of("a.bin"));
    let link_dialog = press(&mut app, KeyCode::Char('L'));
    press(&mut app, KeyCode::Char('y'));
    let after_link = replaced(&mut app);
    choose(&mut app, group_of("c.bin"));
    let clone_dialog = press(&mut app, KeyCode::Char('c'));
    press(&mut app, KeyCode::Char('y'));
    let after_clone = replaced(&mut app);

    // Assert: l opened the group, two copies shown, and asked nothing; b.bin
    // is a.bin now, and off the list; d.bin a clone of c.bin where the disk
    // clones, listed as freeing nothing.
    assert_eq!(opened, (true, 2));
    assert!(
        link_dialog.contains("Replace with hard links") && link_dialog.contains("Replace 1 file"),
        "{link_dialog}"
    );
    assert!(clone_dialog.contains("Replace with clones"), "{clone_dialog}");
    #[cfg(unix)]
    assert_eq!(inode(&root.join("b.bin")), inode(&root.join("a.bin")));
    assert_eq!(std::fs::read(root.join("b.bin")).expect("b.bin"), bytes(1, 2 << 20));
    assert!(after_link.contains("with hard links"), "{after_link}");
    assert_eq!(names_of(&app), [vec!["c.bin".to_owned(), "d.bin".to_owned()]]);
    assert_eq!(std::fs::read(root.join("d.bin")).expect("d.bin"), bytes(2, 3 << 20));
    // APFS clones; elsewhere the file system may not.
    assert!(
        !cfg!(target_os = "macos") || after_clone.contains("with clones"),
        "{after_clone}"
    );
    if after_clone.contains("with clones") {
        #[cfg(unix)]
        assert_ne!(inode(&root.join("d.bin")), inode(&root.join("c.bin")));
        assert!(after_clone.contains("already clones, frees nothing"), "{after_clone}");
        assert_eq!(tab_figure(&app).as_deref(), Some("0 B"));
    } else {
        assert!(after_clone.contains("can't clone"), "{after_clone}");
    }
}

#[test]
fn folders_are_replaced_file_by_file_only_when_laid_out_alike_and_deleting_one_names_what_only_it_has() {
    // Arrange: x/ the original; y/ alike; z/ the same contents, one file
    // under another name.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for (d, name) in [("x", "a.dat"), ("y", "a.dat"), ("z", "renamed.dat")] {
        std::fs::create_dir_all(root.join(d).join("sub")).expect("a folder");
        std::fs::write(root.join(d).join(name), bytes(7, 2 << 20)).expect("a file");
        std::fs::write(root.join(d).join("sub/b.txt"), b"small and the same").expect("a file");
    }
    older(&root, &["x/a.dat", "x/sub/b.txt", "x/sub", "x"]);
    let mut app = settled(&root, &dir.path().join("trash"));
    let copy_named = |name: &'static str| move |r: &Row, listed: &[Listed]| matches!(r, Row::Copy(g, c) if listed[*g].copies[*c].name == name.as_bytes());

    // Act: c on the group, which z spoils; then on y alone; then d on z.
    choose(&mut app, |r, _| *r == Row::Group(0));
    let on_group = press(&mut app, KeyCode::Char('c'));
    press(&mut app, KeyCode::Enter);
    choose(&mut app, copy_named("y"));
    let dialog = press(&mut app, KeyCode::Char('c'));
    press(&mut app, KeyCode::Char('y'));
    let after = replaced(&mut app);
    choose(&mut app, copy_named("z"));
    let delete_dialog = press(&mut app, KeyCode::Char('d'));
    press(&mut app, KeyCode::Char('n'));

    // Assert
    assert!(on_group.contains("aren't all at the same paths"), "{on_group}");
    assert!(dialog.contains("Replace 2 files"), "{dialog}");
    assert!(
        after.contains("replaced 2 files with clones") || after.contains("can't clone"),
        "{after}"
    );
    for f in ["a.dat", "sub/b.txt"] {
        assert_eq!(
            std::fs::read(root.join("y").join(f)).expect("y's file"),
            std::fs::read(root.join("x").join(f)).expect("x's file")
        );
    }
    assert!(
        delete_dialog.contains("Move to Trash") && delete_dialog.contains("renamed.dat"),
        "{delete_dialog}"
    );
    assert!(root.join("z/renamed.dat").exists(), "n keeps it");
}

#[test]
fn going_into_a_folder_below_the_one_searched_shows_its_own_copies_without_searching_again() {
    // Arrange: x/a.bin and x/b.bin, copies inside x; c.bin and y/d.bin,
    // copies across folders. The search at the top finds both.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for d in ["x", "y"] {
        std::fs::create_dir_all(root.join(d)).expect("a folder");
    }
    for (f, seed) in [("x/a.bin", 1), ("x/b.bin", 1), ("c.bin", 2), ("y/d.bin", 2)] {
        std::fs::write(root.join(f), bytes(seed, 2 << 20)).expect("a file");
    }
    let mut app = App::new(
        scan(&root),
        Options {
            tab: Tab::Duplicates,
            ..Options::default()
        },
    )
    .with_finder(Box::new(|| Finder::start(Arc::new(Disk), 2, Reading::default())));
    rest(&mut app);
    let searched = names_of(&app);
    let tree = app.tree().expect("a tree");
    let child = |name: &[u8]| tree.children(DirId::ROOT).find(|&c| tree.name(c) == name).expect("a folder");
    let (x, y) = (child(b"x"), child(b"y"));

    // Act: into x, then into y.
    app.open(x, None);
    let in_x = rest(&mut app);
    let x_names = names_of(&app);
    app.open(y, None);
    rest(&mut app);
    let y_names = names_of(&app);

    // Assert: the same search throughout, each folder showing the groups
    // with two copies inside it.
    assert_eq!(searched.len(), 2, "{searched:?}");
    assert_eq!(x_names, [vec!["a.bin".to_owned(), "b.bin".to_owned()]]);
    assert!(y_names.is_empty(), "{y_names:?}");
    let d = app.dupes.as_ref().expect("the tab");
    assert_eq!(d.top, DirId::ROOT, "not searched again");
    assert!(in_x.contains("file ×2"), "{in_x}");
}
