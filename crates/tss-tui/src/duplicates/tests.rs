use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use tss_duplicates::{Disk, Reading};

use super::*;
use crate::app::{Options, Tab};
use crate::strings::STRINGS;
use crate::testing::{screen_rows, spinning};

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

fn scan(root: &Path) -> tss_ingest::Engine {
    let scan = tss_scan::Scan::new(
        tss_scan::portable::Portable,
        root.to_owned(),
        tss_scan::ScanOptions::default(),
    );
    let mut engine = tss_ingest::Engine::new(&names::to_bytes(root.as_os_str()), tss_ingest::Keep::Tree);
    tss_fakefs::run_scan(&scan, 1, 1, |m| engine.apply(m));
    engine.wait_sorted();
    engine
}

/// One pass of the loop: its tick, then a frame into `buf`.
fn pass(app: &mut App, buf: &mut Buffer) {
    app.tick();
    crate::frame::render(app, buf, AREA);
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

    // Act: passes of the loop until the readers are done.
    let start = Instant::now();
    let mut buf = Buffer::empty(AREA);
    while app.dupes.as_ref().is_none_or(|d| !d.settled()) && start.elapsed() < Duration::from_secs(20) {
        pass(&mut app, &mut buf);
        std::thread::sleep(Duration::from_millis(10));
    }
    pass(&mut app, &mut buf);
    let closed = text(&buf);
    app.handle(&Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    pass(&mut app, &mut buf);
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
    assert_eq!(tab_figure(&app), Some(format!("✔ {}", text::size(total))));
    assert!(closed.contains("folder ×2") && closed.contains("file ×2"), "{closed}");
    assert!(open.contains('★'), "{open}");
}

#[test]
fn once_the_search_is_done_its_hash_cache_is_saved_and_let_go_not_kept_in_memory() {
    // Arrange: copies of a big file, and two folders alike with a small
    // file each, read in the folder stage; the hash cache in a store, as
    // the app keeps it.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for d in ["x", "y"] {
        std::fs::create_dir_all(root.join(d)).expect("a folder");
        std::fs::write(root.join(d).join("big.dat"), bytes(3, 3 << 20)).expect("a file");
        std::fs::write(root.join(d).join("note.txt"), b"the same small note").expect("a file");
    }
    std::fs::write(root.join("a.bin"), bytes(1, 2 << 20)).expect("a file");
    std::fs::write(root.join("b.bin"), bytes(1, 2 << 20)).expect("a file");
    let file = dir.path().join("hashes.bin");
    let store = Arc::new(tss_duplicates::HashStore::at(file.clone()));
    let held = Arc::clone(&store);
    let mut app = App::new(
        scan(&root),
        Options {
            tab: Tab::Duplicates,
            ..Options::default()
        },
    )
    .with_finder(Box::new(move || {
        Finder::start(
            Arc::new(Disk),
            2,
            Reading {
                cache: Some(held.hold()),
                ..Reading::default()
            },
        )
    }));

    // Act: passes of the loop until the search is done, noting whether the
    // cache was held meanwhile; then a moment for the readers to stop.
    let start = Instant::now();
    let mut buf = Buffer::empty(AREA);
    let mut held_while_searching = false;
    while app.dupes.as_ref().is_none_or(|d| !d.settled()) && start.elapsed() < Duration::from_secs(20) {
        pass(&mut app, &mut buf);
        held_while_searching |= store.held();
        std::thread::sleep(Duration::from_millis(10));
    }
    let done = Instant::now();
    while store.held() && done.elapsed() < Duration::from_secs(2) {
        pass(&mut app, &mut buf);
        std::thread::sleep(Duration::from_millis(10));
    }

    // Assert: held while it ran; let go once done, though the tab stays
    // open; and what it learned saved.
    assert!(app.dupes.as_ref().is_some_and(Dupes::settled));
    assert!(held_while_searching);
    assert!(!store.held(), "the cache is still held after the search");
    assert!(std::fs::metadata(&file).is_ok_and(|m| m.len() > 8), "saved");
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
        pass(&mut app, &mut buf);
        std::thread::sleep(Duration::from_millis(10));
    }
    pass(&mut app, &mut buf);
    assert!(text(&buf).contains("file ×2"), "the search found the copy");
    let before = app.dupes.as_ref().expect("the tab").builds;

    // Act: five frames on the Duplicates tab, five on the ncdu tab, whose
    // tab bar shows what it found.
    for tab in [Tab::Duplicates, Tab::Ncdu] {
        app.tab = tab;
        for _ in 0..5 {
            app.dirty = true;
            pass(&mut app, &mut buf);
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
        pass(&mut app, &mut buf);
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
    app.flush_settings();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&config).expect("saved")).expect("JSON");
    let keep = root.join("keep").to_string_lossy().into_owned();
    assert_eq!(saved["duplicates"]["reference"], serde_json::json!([keep]));
    assert_eq!(saved["duplicates"]["original"], "shallowest");
}

/// The tab on `root`, able to change files, read to the end.
fn settled(root: &Path, trash: &Path) -> App {
    settled_over(
        App::new(
            scan(root),
            Options {
                tab: Tab::Duplicates,
                ..Options::default()
            },
        ),
        root,
        trash,
    )
}

/// The same, over `app`, the interface over the tree at `root`.
fn settled_over(app: App, root: &Path, trash: &Path) -> App {
    let deleter = tss_delete::Deleter::new(
        tss_delete::Mode::Folder(trash.to_owned()),
        tss_delete::Protect::new(None, root, &[]),
        tss_delete::Journal::at(trash.with_extension("journal")),
    );
    let mut app = app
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
        pass(&mut app, &mut Buffer::empty(AREA));
        std::thread::sleep(Duration::from_millis(10));
    }
    app
}

fn press(app: &mut App, code: KeyCode) -> String {
    app.handle(&Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    rest(app)
}

/// Passes of the loop, each a tick and a frame, until the tab's list is
/// built as it now stands; the last frame.
fn rest(app: &mut App) -> String {
    let mut buf = Buffer::empty(AREA);
    let start = Instant::now();
    loop {
        pass(app, &mut buf);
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
        assert_eq!(tab_figure(&app).as_deref(), Some("✔ 0 B"));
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
    let child = |name: &[u8]| {
        tree.children(DirId::ROOT)
            .find(|&c| tree.name(c) == name)
            .expect("a folder")
    };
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

#[test]
fn the_tab_follows_the_filter_listing_only_the_copies_it_keeps_without_searching_again() {
    // Arrange: x/ and y/ the same, big.dat in each; a.bin and b.bin copies;
    // p.mkv and q.mkv copies. Searched with no filter first.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for d in ["x", "y"] {
        std::fs::create_dir_all(root.join(d)).expect("a folder");
        std::fs::write(root.join(d).join("big.dat"), bytes(3, 3 << 20)).expect("a file");
    }
    for (f, seed) in [("a.bin", 1), ("b.bin", 1), ("p.mkv", 4), ("q.mkv", 4)] {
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
    let unfiltered = names_of(&app);
    let only = |include: &str| tss_filter::Filter {
        include: include.to_owned(),
        ..tss_filter::Filter::default()
    };

    // Act
    app.set_filter(only("*.bin"));
    let bins_screen = rest(&mut app);
    let bins = names_of(&app);
    let bins_figure = tab_figure(&app);
    app.set_filter(only("*.dat"));
    rest(&mut app);
    let dats = (
        names_of(&app),
        app.dupes.as_ref().expect("the tab").list.iter().any(|l| l.folder),
    );
    app.set_filter(tss_filter::Filter {
        exclude: "b.bin".to_owned(),
        ..only("*.bin")
    });
    rest(&mut app);
    let one_kept = names_of(&app);
    app.set_filter(tss_filter::Filter::default());
    rest(&mut app);
    let cleared = names_of(&app);

    // Assert
    let names = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(unfiltered.len(), 3, "the folders and two file groups: {unfiltered:?}");
    assert_eq!(bins, [names(&["a.bin", "b.bin"])]);
    assert!(
        !bins_screen.contains(".mkv") && !bins_screen.contains("folder ×2"),
        "{bins_screen}"
    );
    let a = app.tree().map(|t| {
        let a = t.files_at(DirId::ROOT, 0..t.file_count(DirId::ROOT) as u32);
        a.into_iter().find(|f| &*f.name == b"a.bin").expect("a.bin").allocated
    });
    assert_eq!(
        bins_figure,
        a.map(|a| format!("✔ {}", text::size(a))),
        "the figure is what the filtered list frees"
    );
    assert_eq!(
        dats,
        (vec![names(&["big.dat", "big.dat"])], false),
        "the folders listed by their files"
    );
    assert!(
        one_kept.is_empty(),
        "a group with one copy kept is no group: {one_kept:?}"
    );
    assert_eq!(cleared, unfiltered);
    let d = app.dupes.as_ref().expect("the tab");
    assert_eq!((d.top, d.stage), (DirId::ROOT, Stage::Done), "searched again");
}

#[test]
fn the_tab_draws_into_any_width_without_panicking() {
    // Arrange: a group found and opened, so there are rows to draw.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    for f in ["a.bin", "b.bin"] {
        std::fs::write(root.join(f), bytes(3, 2 << 20)).expect("a file");
    }
    let mut app = settled(&root, &dir.path().join("trash"));
    press(&mut app, KeyCode::Enter);
    let mut buf = Buffer::empty(AREA);

    // Act, assert: each width from nothing to a few columns, at either side.
    for width in 0..24 {
        for x in [0, AREA.width - width] {
            draw(&mut app, &mut buf, Rect::new(x, 2, width, 20));
        }
    }
}

#[cfg(unix)]
#[test]
fn the_header_says_how_many_files_could_not_be_read() {
    // Arrange: two copies, and a third file their size nobody may read;
    // nobody but root, whom permissions don't stop.
    use std::os::unix::fs::PermissionsExt;
    if tss_os::user::is_root() {
        eprintln!("skipped: root reads any file, so none is unreadable here");
        return;
    }
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    for f in ["a.bin", "b.bin"] {
        std::fs::write(root.join(f), bytes(5, 2 << 20)).expect("a file");
    }
    std::fs::write(root.join("locked.bin"), bytes(6, 2 << 20)).expect("a file");
    std::fs::set_permissions(root.join("locked.bin"), std::fs::Permissions::from_mode(0o000)).expect("locked");

    // Act
    let mut app = settled(&root, &dir.path().join("trash"));
    let mut buf = Buffer::empty(AREA);
    pass(&mut app, &mut buf);
    std::fs::set_permissions(root.join("locked.bin"), std::fs::Permissions::from_mode(0o600)).expect("unlocked");

    // Assert
    let head = text(&buf);
    let said = strings::fill(app.words.duplicates.failed, &[("count", &1)]);
    assert!(head.contains(&said), "{head}");
}

/// A tree on disk: `a/x.bin`, `a/b/x.bin` and `c/x.bin`, scanned; and the
/// folders `a`, `a/b` and `c` by name.
fn nested() -> (tempfile::TempDir, tss_ingest::Engine, [DirId; 3]) {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for f in ["a/x.bin", "a/b/x.bin", "c/x.bin"] {
        std::fs::create_dir_all(root.join(f).parent().expect("a folder")).expect("folders");
        std::fs::write(root.join(f), bytes(9, 4_096)).expect("a file");
    }
    let engine = scan(&root);
    let tree = engine.tree().expect("a tree");
    let child = |d: DirId, n: &str| {
        tree.children(d)
            .find(|&c| tree.name(c) == n.as_bytes())
            .expect("the folder")
    };
    let a = child(DirId::ROOT, "a");
    let ids = [a, child(a, "b"), child(DirId::ROOT, "c")];
    (dir, engine, ids)
}

/// `x.bin` in folder `dir`, as the finder lists it.
fn copy_in(tree: &Tree, dir: DirId) -> Candidate {
    Candidate {
        dir,
        name: b"x.bin".to_vec(),
        path: PathBuf::from(names::to_os(&names::join([tree.path(dir).as_slice(), b"x.bin"]))),
        size: 4_096,
        allocated: 4_096,
        mtime: 0,
        data: None,
    }
}

/// A folder no edit here touches, not in the tree: the other copy of
/// each folder probed.
const FAR: DirId = DirId(9_999);

/// What `edit` takes off: of a group with a copy in each of `a`, `a/b`
/// and `c`, which copies; of folder groups pairing each of them with a
/// folder nothing touches, which folders.
fn taken_by(tree: &Tree, dirs: [DirId; 3], edit: &Edit) -> ([bool; 3], [bool; 3]) {
    let hash = blake3::hash(b"x.bin");
    let probe = |d: DirId| {
        let mut r = Results::default();
        r.add_groups(vec![Group {
            size: 4_096,
            hash,
            members: dirs.iter().map(|&x| copy_in(tree, x)).collect(),
        }]);
        let pair = FolderGroup {
            dirs: vec![d, FAR],
            allocated: 4_096,
            files: 1,
        };
        let hashes = r.take_hashes();
        r.put_matched(Matched::new(vec![pair], hashes));
        r.apply(tree, edit)
    };
    let taken = probe(dirs[0]);
    let files = dirs.map(|d| taken.files.contains(&(hash, d, b"x.bin".to_vec())));
    let folders = dirs.map(|d| probe(d).folders.contains(&d));
    (files, folders)
}

#[test]
fn a_delete_or_a_change_takes_off_exactly_the_copies_and_folders_it_makes_uncertain() {
    // Arrange: the same edits on the tree as it is, and, for a folder
    // gone, on the tree it has already left, as the tab hears of it.
    let (_dir, mut engine, [a, b, c]) = nested();
    let edits = [
        (
            "folder a deleted",
            Edit::Gone {
                dir: a,
                parent: Some(DirId::ROOT),
            },
        ),
        (
            "folder a/b deleted",
            Edit::Gone {
                dir: b,
                parent: Some(a),
            },
        ),
        (
            "a/b/x.bin deleted",
            Edit::File {
                dir: b,
                name: model::name_hash(b"x.bin"),
            },
        ),
        ("a/b read again", Edit::Changed(b)),
    ];
    let expected = [
        ("folder a deleted", [true, true, false], [true, true, false]),
        ("folder a/b deleted", [false, true, false], [true, true, false]),
        ("a/b/x.bin deleted", [false, true, false], [true, true, false]),
        ("a/b read again", [false, true, false], [true, true, false]),
    ];

    // Act: which of the files in a, a/b and c go, and which of the
    // folders a, a/b and c, as copies of others.
    let tree = engine.tree().expect("a tree");
    let in_place: Vec<(&str, [bool; 3], [bool; 3])> = edits
        .iter()
        .map(|(what, e)| {
            let (files, folders) = taken_by(tree, [a, b, c], e);
            (*what, files, folders)
        })
        .collect();
    engine.forget(a).expect("a out of the tree");
    let tree = engine.tree().expect("a tree");
    let after = taken_by(tree, [a, b, c], &edits[0].1);

    // Assert: a folder goes with anything inside it, and with anything it
    // is inside; c, untouched, stays.
    assert_eq!(in_place, expected);
    assert_eq!(after, (expected[0].1, expected[0].2), "a, once out of the tree");
}

#[test]
fn a_group_left_with_one_copy_leaves_the_list_and_one_left_with_more_is_weighed_again() {
    // Arrange: two groups of three: one in a, a/b and c; one in a/b and two
    // copies of it elsewhere in c.
    let (_dir, engine, [a, b, c]) = nested();
    let tree = engine.tree().expect("a tree");
    let (one, two) = (blake3::hash(b"one"), blake3::hash(b"two"));
    let listed = |hash, copies: Vec<Candidate>| Listed {
        key: Key::Files(hash),
        folder: false,
        original: 0,
        removable: vec![1, 2],
        waste: tss_duplicates::waste(&copies),
        size: 4_096,
        clones: false,
        copies,
    };
    let in_c = |name: &str| Candidate {
        name: name.as_bytes().to_vec(),
        path: PathBuf::from(names::to_os(&names::join([tree.path(c).as_slice(), name.as_bytes()]))),
        ..copy_in(tree, c)
    };
    let mut list = vec![
        listed(one, vec![copy_in(tree, a), copy_in(tree, b), copy_in(tree, c)]),
        listed(two, vec![copy_in(tree, b), in_c("y.bin"), in_c("z.bin")]),
    ];
    let lines = Lines::of(&list);
    let x = b"x.bin".to_vec();
    let taken = Taken {
        files: vec![(one, a, x.clone()), (one, b, x.clone()), (two, b, x)],
        folders: Vec::new(),
    };

    // Act: folder a deleted, with a/b inside it.
    let mut touched = take_off(&mut list, &lines, &taken, &[], First::default());
    touched.sort_unstable();

    // Assert: the first group, left with c's copy alone, is no longer
    // shown; the second keeps two, and wastes one copy's bytes.
    assert_eq!(touched, [(0, 8_192, true), (1, 8_192, true)]);
    assert_eq!(rows(&HashSet::new(), &list), [Row::Group(1)]);
    assert_eq!(list[1].copies.len(), 2);
    assert_eq!(list[1].waste, 4_096);
}

#[cfg(unix)]
#[test]
fn hard_linking_a_copy_reads_both_its_folder_and_its_original_s_again_so_the_link_counts_once() {
    // Arrange: x/a.bin, the original, and its copy y/a.bin; the interface
    // able to scan folders again.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for d in ["x", "y"] {
        std::fs::create_dir_all(root.join(d)).expect("a folder");
        std::fs::write(root.join(d).join("a.bin"), bytes(4, 2 << 20)).expect("a file");
    }
    older(&root, &["x/a.bin"]);
    let (engine, ids) = crate::testing::on_disk(&root);
    let sent = Arc::default();
    let rescanner = crate::testing::DiskRescanner {
        root: root.clone(),
        ids: ids.into(),
        sent: Arc::clone(&sent),
    };
    let app = App::new(
        engine,
        Options {
            tab: Tab::Duplicates,
            ..Options::default()
        },
    )
    .with_rescanner(Box::new(rescanner));
    let mut app = settled_over(app, &root, &dir.path().join("trash"));

    // Act: L on the group, confirmed; then what was scanned again, applied.
    choose(&mut app, |r, _| *r == Row::Group(0));
    press(&mut app, KeyCode::Char('L'));
    press(&mut app, KeyCode::Char('y'));
    // The tab settles only once the folders read again are back.
    let start = Instant::now();
    while replacing::poll(&mut app) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
    for m in sent.lock().expect("the messages").drain(..) {
        app.scanning_engine().apply(m);
    }
    app.scan_finished();
    rest(&mut app);

    // Assert: one file with two names, counted once, as a fresh scan has it.
    assert_eq!(inode(&root.join("x/a.bin")), inode(&root.join("y/a.bin")));
    let fresh = scan(&root);
    assert_eq!(
        app.tree().expect("a tree").totals(DirId::ROOT),
        fresh.tree().expect("a tree").totals(DirId::ROOT)
    );
}

/// The tab on a generated tree, its search done, holding a copy of every
/// file in about half the folders with files, two by two, and every two of
/// those folders as copies of each other: a result many times what the
/// busy benchmark finds. The other folders, and every folder above them,
/// hold no copies. Returns the interface, what can read the tree's folders
/// again, and the two kinds of folder.
fn found_in_half() -> (App, crate::testing::SimRescanner, Vec<DirId>, Vec<DirId>) {
    let (engine, sim, ids) = crate::testing::scan(7, 20_000);
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: std::sync::Mutex::new(ids),
        sent: Arc::default(),
        focused: Arc::default(),
    };
    let mut app = App::new(engine, Options::default());
    let tree = app.tree().expect("a tree");
    let with_files: Vec<DirId> = tree
        .top_down(DirId::ROOT)
        .into_iter()
        .filter(|&d| d != DirId::ROOT && tree.file_count(d) > 0)
        .collect();
    // Every other folder at the top holds copies, all through: so no folder
    // above one holding none is a copy either.
    let tops: Vec<DirId> = tree.children(DirId::ROOT).collect();
    let holds = |d: DirId| {
        let top = std::iter::successors(Some(d), |&x| tree.parent(x))
            .take_while(|&x| x != DirId::ROOT)
            .last();
        tops.iter().position(|&t| Some(t) == top).is_some_and(|i| i % 2 == 0)
    };
    let (holding, free): (Vec<DirId>, Vec<DirId>) = with_files.into_iter().partition(|&d| holds(d));
    assert!(free.len() >= 20, "{} folders holding nothing", free.len());
    let files: Vec<Candidate> = holding
        .iter()
        .flat_map(|&dir| {
            let folder = tree.path(dir);
            tree.files(dir)
                .iter()
                .map(|f| Candidate {
                    dir,
                    name: f.name.to_vec(),
                    path: PathBuf::from(names::to_os(&names::join([folder.as_slice(), &f.name]))),
                    size: f.apparent,
                    allocated: f.allocated,
                    mtime: f.mtime,
                    data: None,
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let mut d = Dupes::new(DirId::ROOT, &Settings::default(), app.engine.feed_now());
    let groups = files
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
        .map(|(k, pair)| Group {
            size: pair[0].size,
            hash: blake3::hash(&(k as u64).to_le_bytes()),
            members: pair.to_vec(),
        })
        .collect();
    d.results.add_groups(groups);
    let folders = holding
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| FolderGroup {
            dirs: pair.to_vec(),
            allocated: tree.totals(pair[0]).allocated,
            files: 1,
        })
        .collect();
    let hashes = d.results.take_hashes();
    d.results.put_matched(Matched::new(folders, hashes));
    d.stage = Stage::Done;
    d.relist();
    app.dupes = Some(d);
    crate::testing::until(&mut app, |a| a.dupes.as_ref().is_some_and(Dupes::settled));
    (app, rescanner, holding, free)
}

/// Folder `dir` read again, as the watch reads one that changed.
fn read_again(app: &mut App, rescanner: &crate::testing::SimRescanner, dir: DirId) {
    let path = PathBuf::from(names::to_os(&app.tree().expect("a tree").path(dir)));
    let (own, batch) = rescanner.listing(&path).expect("its listing");
    app.engine
        .relist(dir, &own, &batch)
        .expect("a tree")
        .expect("read again");
}

/// The folders of the copies the list shows.
fn listed_in(d: &Dupes) -> HashSet<DirId> {
    d.rows
        .iter()
        .filter_map(|r| match r {
            Row::Group(g) => Some(*g),
            Row::Copy(..) => None,
        })
        .flat_map(|g| d.list[g].copies.iter().map(|c| c.dir))
        .collect()
}

#[test]
fn a_folder_read_again_costs_the_tab_only_what_it_holds_however_much_was_found() {
    // Arrange: thousands of groups found; twenty folders holding no copy,
    // and one holding some, about to be read again, as the watch reads
    // folders that changed (the user's 9 Dec run of `/`: 11,744 of them
    // held the interface up for 400 s in all).
    let (mut app, rescanner, holding, free) = found_in_half();
    let d = app.dupes.as_ref().expect("the tab");
    let (files, folders) = d.results.counts();
    assert!(files + folders > 2_000, "{} groups found", files + folders);
    let (examined, builds) = (d.results.examined, d.builds);

    // Act: the twenty read again, a pass of the loop after each.
    for &dir in free.iter().take(20) {
        read_again(&mut app, &rescanner, dir);
        app.tick();
    }
    let d = app.dupes.as_ref().expect("the tab");
    let (looked, built) = (d.results.examined - examined, d.builds - builds);
    read_again(&mut app, &rescanner, holding[0]);
    app.tick();

    // Assert: each change looked at what lies in its folder and above it,
    // and no more; nothing changed, so nothing was weighed again. The
    // folder holding copies took them off the list at once.
    assert!(
        looked <= 20 * 64,
        "{looked} things looked at for 20 folders holding nothing"
    );
    assert_eq!(
        built, 0,
        "the list was built again for changes that took nothing off it"
    );
    let d = app.dupes.as_ref().expect("the tab");
    assert!(
        !listed_in(d).contains(&holding[0]),
        "a copy in the folder read again is still listed"
    );
    assert!(listed_in(d).contains(&holding[2]), "copies elsewhere stay listed");
    // The lines, total and count kept as they went are those of the list.
    assert_eq!(d.rows, rows(&d.open, &d.list));
    assert_eq!(d.low, d.list.iter().map(shown_waste).sum::<u64>());
    assert_eq!(d.shown, d.rows.iter().filter(|r| matches!(r, Row::Group(_))).count());
}

#[test]
fn a_change_after_the_search_is_done_keeps_the_tab_saying_done_while_its_list_is_built_again() {
    // Arrange: a finished search, its list built, on the tab; a folder
    // holding copies about to be read again, as the watch reads one that
    // changed (the user's 10 Dec run of `/`: after the search was done, the
    // tab's figure and header flickered back to searching 63 times).
    let (mut app, rescanner, holding, _) = found_in_half();
    app.tab = Tab::Duplicates;
    let mut buf = Buffer::empty(AREA);
    pass(&mut app, &mut buf);
    let mut frames = vec![screen_rows(&buf)];
    let builds = app.dupes.as_ref().expect("the tab").builds;

    // Act: the folder read again, then passes of the loop until the list
    // is built again as it now stands, each frame kept.
    read_again(&mut app, &rescanner, holding[0]);
    let start = Instant::now();
    loop {
        pass(&mut app, &mut buf);
        frames.push(screen_rows(&buf));
        let d = app.dupes.as_ref().expect("the tab");
        if (d.builds > builds && d.settled()) || start.elapsed() > Duration::from_secs(20) {
            break;
        }
        app.now += 0.1;
        std::thread::sleep(Duration::from_millis(5));
    }

    // Assert: built again, and every frame meanwhile said done: the tick
    // and one figure by the tab's name, no spinner, and done in the header.
    assert!(
        app.dupes.as_ref().expect("the tab").builds > builds,
        "the list was built again"
    );
    for rows in &frames {
        let bar = &rows[0];
        assert!(bar.contains('✔') && !spinning(bar) && !bar.contains('–'), "{bar}");
        assert!(rows.iter().any(|r| r.contains("✔ done")), "{}", rows.join("\n"));
    }
}

#[test]
fn the_folder_stage_takes_in_and_hands_out_a_slice_at_a_time_the_loop_coming_straight_back_while_behind() {
    // Arrange: the tab in its folder stage over every folder of a generated
    // tree, each file small, with 32 readers on the generated files (the
    // user's 10 Dec run of `/`: at 100,000 small files a second, taking in
    // what was read and handing out more held the interface up to 60 ms).
    let (engine, sim, _) = crate::testing::scan(5, 60_000);
    let mut app = App::new(engine, Options::default());
    let tree = app.tree().expect("a tree");
    let dirs: Vec<DirId> = tree
        .top_down(DirId::ROOT)
        .into_iter()
        .filter(|&d| tree.file_count(d) > 0)
        .collect();
    // Files under 64 KiB are small, as files under the least size are; a
    // cloud placeholder isn't read.
    let small = 64 << 10;
    let files: usize = dirs
        .iter()
        .map(|&d| {
            tree.files(d)
                .iter()
                .filter(|f| f.apparent < small && !f.flags.contains(tss_tree::FileFlags::DATALESS))
                .count()
        })
        .sum();
    let settings = Settings {
        min_size: small,
        ..Settings::default()
    };
    let mut d = Dupes::new(DirId::ROOT, &settings, app.engine.feed_now());
    let source = tss_duplicates::fakefs::FakeSource::new(sim, b"home");
    d.finder = Some(Finder::start(Arc::new(source), 32, Reading::default()).expect("readers"));
    d.small = ToRead::of(dirs, small);
    d.small_total = files;
    d.stage = Stage::Folders;
    app.dupes = Some(d);

    // Act: passes of the tab, the readers given time between to catch up
    // as when the loop is idle, each pass timed, until every file is read.
    let mut passes = Vec::new();
    while app.dupes.as_ref().is_some_and(|d| d.stage == Stage::Folders) && passes.len() < 10_000 {
        std::thread::sleep(Duration::from_millis(20));
        let began = Instant::now();
        poll(&mut app);
        let took = began.elapsed();
        let behind = app.dupes.as_ref().is_some_and(Dupes::behind);
        passes.push((took, behind, app.wake_in()));
    }

    // Assert: every file read, each pass about the budget, and while it
    // was behind, the loop came straight back.
    let d = app.dupes.as_ref().expect("the tab");
    assert!(files > 20_000, "{files} files");
    assert_eq!(d.small_read, files);
    let mut took: Vec<Duration> = passes.iter().map(|p| p.0).collect();
    took.sort_unstable();
    let middle = took[took.len() / 2];
    assert!(middle < crate::jobs::BUDGET * 2, "the middle pass took {middle:?}");
    assert!(passes.iter().any(|p| p.1), "never behind: the budget was never reached");
    assert!(
        passes.iter().filter(|p| p.1).all(|p| p.2 == Some(0.0)),
        "the loop slept while behind"
    );
}

#[test]
fn a_folder_scanned_again_holding_nothing_found_leaves_the_tab_and_its_list_as_they_were() {
    // Arrange: a finished search, its list built, on the tab; a folder
    // holding no copies, about to be scanned again (the user's 10 Dec run
    // of `/`: an empty folder scanned again every few seconds made the tab
    // say it was updating and build its list afresh each time).
    let (app, rescanner, _, free) = found_in_half();
    let sent = Arc::clone(&rescanner.sent);
    let mut app = app.with_rescanner(Box::new(rescanner));
    app.tab = Tab::Duplicates;
    let mut buf = Buffer::empty(AREA);
    pass(&mut app, &mut buf);
    let d = app.dupes.as_ref().expect("the tab");
    let (builds, rows_before) = (d.builds, d.rows.clone());

    // Act: it is scanned again, its scan's messages applied as the loop
    // would, with passes of the loop between and after.
    app.rescan(free[0]);
    pass(&mut app, &mut buf);
    let mut frames = vec![screen_rows(&buf)];
    let messages: Vec<tss_scan::Message> = sent.lock().expect("the messages").drain(..).collect();
    for m in messages {
        app.scanning_engine().apply(m);
    }
    app.scan_finished();
    for _ in 0..5 {
        app.now += 1.0;
        pass(&mut app, &mut buf);
        frames.push(screen_rows(&buf));
    }

    // Assert: done all the while, never updating, and its list as it was,
    // not built again.
    let d = app.dupes.as_ref().expect("the tab");
    assert_eq!((d.builds, &d.rows), (builds, &rows_before));
    for rows in &frames {
        let all = rows.join("\n");
        assert!(!all.contains(STRINGS.duplicates.updating), "{all}");
        assert!(rows[0].contains('✔'), "{}", rows[0]);
    }
}

#[test]
fn left_and_h_close_a_group_from_its_line_or_a_copys_and_right_and_l_only_open_it() {
    // Arrange: a.bin and its copy b.bin, the search done; the cursor on
    // their group, closed.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    for name in ["a.bin", "b.bin"] {
        std::fs::write(root.join(name), bytes(1, 2 << 20)).expect("a file");
    }
    let mut app = settled(&root, &dir.path().join("trash"));
    choose(&mut app, |r, _| *r == Row::Group(0));
    let on_group = |app: &App| {
        app.dupes
            .as_ref()
            .is_some_and(|d| d.rows.get(d.cursor) == Some(&Row::Group(0)))
    };

    // Act: → twice, ↓ onto a copy, ←; then l, and h on the group's line.
    let mut seen = Vec::new();
    for key in [
        KeyCode::Right,
        KeyCode::Right,
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Char('l'),
        KeyCode::Char('h'),
    ] {
        press(&mut app, key);
        seen.push((copies_shown(&app), on_group(&app)));
    }

    // Assert: → opened it and left it open; ← from a copy closed it, the
    // cursor back on its line; l opened it, h on its line closed it.
    assert_eq!(
        seen,
        [(2, true), (2, true), (2, false), (0, true), (2, true), (0, true)]
    );
}

#[test]
fn while_the_search_runs_the_tab_and_its_name_say_so_with_a_spinner_and_how_far_it_has_got() {
    // Arrange: x/ and y/ alike, a big file and 1,500 small notes each, so
    // checking the folders takes a while too, and more jobs than are given
    // out at once.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for d in ["x", "y"] {
        std::fs::create_dir_all(root.join(d)).expect("a folder");
        std::fs::write(root.join(d).join("big.dat"), bytes(3, 3 << 20)).expect("a file");
        for i in 0..1_500 {
            std::fs::write(root.join(d).join(format!("note{i}.txt")), bytes(i as u8, 100)).expect("a file");
        }
    }
    let mut app = App::new(
        scan(&root),
        Options {
            tab: Tab::Duplicates,
            ..Options::default()
        },
    )
    .with_finder(Box::new(|| Finder::start(Arc::new(Disk), 2, Reading::default())));

    // Act: passes of the loop until the search is done and listed, each
    // frame's tab bar and the line under the tab's figures kept, with the
    // stage it was drawn in.
    let start = Instant::now();
    let mut buf = Buffer::empty(AREA);
    let mut frames: Vec<(Stage, String, String)> = Vec::new();
    let mut most_out = 0;
    loop {
        pass(&mut app, &mut buf);
        let d = app.dupes.as_ref().expect("the tab");
        let stage = d.stage;
        if stage == Stage::Folders {
            most_out = most_out.max(d.out);
        }
        let shown = screen_rows(&buf);
        let head = shown
            .iter()
            .position(|r| r.contains("in duplicates") || r.contains("could be duplicates"))
            .expect("the tab's figures");
        frames.push((stage, shown[0].clone(), shown[head + 1].clone()));
        if app.dupes.as_ref().is_some_and(Dupes::settled) || start.elapsed() > Duration::from_secs(20) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    // Assert: busy, a spinner by the tab's name and how far it has got in
    // place of the keys; the folders checked, how many small files read;
    // done, the keys and no spinner.
    let busy: Vec<&(Stage, String, String)> = frames.iter().filter(|f| f.0 != Stage::Done).collect();
    assert!(!busy.is_empty(), "the search was seen running");
    for (stage, bar, line) in &busy {
        assert!(spinning(bar), "{stage:?}: {bar}");
        assert!(!line.contains("open a group"), "{stage:?}: {line}");
    }
    let checking: Vec<&String> = frames.iter().filter(|f| f.0 == Stage::Folders).map(|f| &f.2).collect();
    assert!(!checking.is_empty(), "the folders were seen being checked");
    // Their 3,000 small files, six jobs, given out at most four at a time.
    assert!(
        (1..=tss_duplicates::AHEAD * 2).contains(&most_out),
        "{most_out} jobs out at once"
    );
    for line in checking {
        assert!(line.contains("small files read"), "{line}");
    }
    let (stage, bar, line) = frames.last().expect("a frame");
    assert_eq!(*stage, Stage::Done);
    assert!(!spinning(bar), "{bar}");
    assert!(line.contains("open a group"), "{line}");
}
