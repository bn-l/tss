use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use tss_duplicates::folders::ToRead;
use tss_duplicates::{Disk, Group, Reading};

use super::results::Matched;
use super::*;
use crate::app::{Options, Tab};
use crate::testing::{screen_rows, spinning};
use tss_strings::STRINGS;

mod again;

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
    scan_with(root, tss_scan::ScanOptions::default())
}

fn scan_with(root: &Path, options: tss_scan::ScanOptions) -> tss_ingest::Engine {
    let scan = tss_scan::Scan::new(tss_scan::portable::Portable, root.to_owned(), options);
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

/// What `path` and everything in it take on disk, as `du` counts it: each
/// entry's blocks, a folder's own too.
fn du(path: &Path) -> u64 {
    let meta = std::fs::symlink_metadata(path).expect("there");
    #[cfg(unix)]
    let own = {
        use std::os::unix::fs::MetadataExt;
        meta.blocks() * 512
    };
    #[cfg(not(unix))]
    let own = meta.len();
    let inside: u64 = if meta.is_dir() {
        std::fs::read_dir(path)
            .expect("a folder")
            .map(|e| du(&e.expect("an entry").path()))
            .sum()
    } else {
        0
    };
    own + inside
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
    // What a copy of each wastes, measured on disk as `du` does.
    let total = du(&root.join("x")) + du(&root.join("a.bin"));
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
    // Saved as it is let go: waited for as tss does before it exits.
    store.settle(Duration::from_secs(5));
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
    tss_os::fs::set_modified(
        &root.join("a.bin"),
        std::time::SystemTime::now() - Duration::from_secs(86_400),
    )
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
    settled_with(
        app,
        root,
        trash,
        Box::new(|| Finder::start(Arc::new(Disk), 2, Reading::default())),
    )
}

/// The same, its searches' readers started by `finder`.
fn settled_with(app: App, root: &Path, trash: &Path, finder: crate::duplicates::StartFinder) -> App {
    let deleter = tss_delete::Deleter::new(
        tss_delete::Mode::Folder(trash.to_owned()),
        tss_delete::Protect::new(None, root, &[]),
        tss_delete::Journal::at(trash.with_extension("journal")),
    );
    let mut app = app.with_finder(finder).with_changes(crate::delete::Changes {
        deleter: Some(Arc::new(deleter)),
        replacer: Some(Arc::new(tss_duplicates::replace::Replacer::new(
            tss_delete::Protect::new(None, root, &[]),
            tss_delete::Journal::at(trash.with_extension("replacing")),
        ))),
        between: None,
    });
    let start = Instant::now();
    while app.dupes.as_ref().is_none_or(|d| !d.settled()) && start.elapsed() < Duration::from_secs(20) {
        pass(&mut app, &mut Buffer::empty(AREA));
        std::thread::sleep(Duration::from_millis(10));
    }
    app
}

#[cfg(unix)]
#[test]
fn a_folder_reached_through_a_link_is_never_a_copy_of_the_folder_it_leads_into() {
    // Arrange: deep/er/A, three small files coming to more than a folder
    // must hold to be looked at; `a`, a link to it, followed as -L does;
    // and `other`, a true copy of A.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().canonicalize().expect("its path").join("home");
    for folder in ["deep/er/A", "other"] {
        std::fs::create_dir_all(root.join(folder)).expect("a folder");
        for (seed, name) in [(1, "f1"), (2, "f2"), (3, "f3")] {
            std::fs::write(root.join(folder).join(name), bytes(seed, 400 << 10)).expect("a file");
        }
    }
    std::os::unix::fs::symlink("deep/er/A", root.join("a")).expect("a link");
    let followed = scan_with(
        &root,
        tss_scan::ScanOptions {
            follow_symlinks: true,
            ..tss_scan::ScanOptions::default()
        },
    );
    let opened = App::new(
        followed,
        Options {
            tab: Tab::Duplicates,
            ..Options::default()
        },
    );

    // Act
    let mut app = settled_over(opened, &root, &dir.path().join("trash"));
    let shown = rest(&mut app);

    // Assert: `deep` and `other` are copies; `a` is `deep`'s own A, and
    // deleting `deep` for being its copy would delete it.
    assert_eq!(names_of(&app), [["deep", "other"]], "{shown}");
}

#[test]
fn g_and_capital_g_go_to_the_ends_of_the_list_and_ctrl_d_and_ctrl_u_move_half_what_shows() {
    // Arrange: more groups of copies than the list shows at once, the
    // last group the smallest, so listed last; files this small searched.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    for i in 0..60u8 {
        let data = bytes(i, 20_000 - usize::from(i) * 100);
        for copy in ["a", "b"] {
            std::fs::write(root.join(format!("{copy}{i:02}.bin")), &data).expect("a file");
        }
    }
    let options = Options {
        tab: Tab::Duplicates,
        duplicates: Settings {
            min_size: 4 << 10,
            ..Settings::default()
        },
        ..Options::default()
    };
    let mut app = settled_over(App::new(scan(&root), options), &root, &dir.path().join("trash"));
    rest(&mut app);
    let rows = app.dupes.as_ref().expect("the tab").rows.len();
    let cursor = |app: &App| app.dupes.as_ref().expect("the tab").cursor;
    let ctrl = |app: &mut App, c: char| {
        app.handle(&Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)));
        rest(app)
    };

    // Act
    let at_bottom = press(&mut app, KeyCode::Char('G'));
    let bottom = cursor(&app);
    press(&mut app, KeyCode::Char('g'));
    let top = cursor(&app);
    ctrl(&mut app, 'd');
    let half = cursor(&app);
    press(&mut app, KeyCode::PageDown);
    let and_a_page = cursor(&app);
    ctrl(&mut app, 'u');
    let back_half = cursor(&app);
    press(&mut app, KeyCode::End);
    let end = cursor(&app);
    press(&mut app, KeyCode::Home);
    let home = cursor(&app);
    press(&mut app, KeyCode::PageUp);

    // Assert: a page is what shows, half a page half of it.
    assert!(rows >= 60, "{rows} rows");
    assert_eq!((bottom, end), (rows - 1, rows - 1));
    assert!(at_bottom.contains("a59.bin"), "the last group shows:\n{at_bottom}");
    assert_eq!((top, home, cursor(&app)), (0, 0, 0));
    let page = and_a_page - half;
    assert!(page > 10, "a page of {page} rows");
    assert_eq!(half, page / 2);
    assert_eq!(back_half, and_a_page - page / 2);
}

#[test]
fn s_n_capital_c_and_capital_m_sort_the_groups_as_on_the_ncdu_tab_and_again_reverse_them() {
    // Arrange: `big`, freeing the most, the oldest; `many`, four copies,
    // the newest; `mid`, between in age, freeing the least.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    for (name, copies, size, days, seed) in [
        ("big", 2, 40_000, 90, 1),
        ("many", 4, 8_000, 10, 2),
        ("mid", 2, 20_000, 50, 3),
    ] {
        let then = std::time::SystemTime::now() - Duration::from_secs(days * 86_400);
        for c in 0..copies {
            let path = root.join(format!("{name}{c}.bin"));
            std::fs::write(&path, bytes(seed, size)).expect("a file");
            tss_os::fs::set_modified(&path, then).expect("set back");
        }
    }
    let options = Options {
        tab: Tab::Duplicates,
        duplicates: Settings {
            min_size: 4 << 10,
            ..Settings::default()
        },
        ..Options::default()
    };
    let mut app = settled_over(App::new(scan(&root), options), &root, &dir.path().join("trash"));
    rest(&mut app);
    // Each group by its copies' names: `big0.bin` and `big1.bin` are `big`.
    let groups = |app: &App| -> Vec<String> {
        names_of(app)
            .into_iter()
            .map(|names| names[0].chars().take_while(char::is_ascii_alphabetic).collect())
            .collect()
    };

    // Act
    let as_it_opens = groups(&app);
    let mut after = Vec::new();
    for key in ['n', 'n', 'M', 'C', 's', 's'] {
        press(&mut app, KeyCode::Char(key));
        after.push((key, groups(&app)));
    }
    // A copy of `big`, made first, moved out and back: the last put there.
    let (big, out) = (root.join("big1.bin"), dir.path().join("out"));
    std::fs::rename(&big, &out).expect("moved out");
    std::fs::rename(&out, &big).expect("moved back");
    let added = ['n', 'A', 'A'].map(|key| {
        press(&mut app, KeyCode::Char(key));
        groups(&app)
    });

    // Assert
    assert_eq!(as_it_opens, ["big", "many", "mid"], "what each frees, the most first");
    assert_eq!(
        after,
        [
            ('n', vec!["big", "many", "mid"]),
            ('n', vec!["mid", "many", "big"]),
            ('M', vec!["many", "mid", "big"]),
            ('C', vec!["many", "big", "mid"]),
            ('s', vec!["big", "many", "mid"]),
            ('s', vec!["mid", "many", "big"]),
        ]
        .map(|(k, v)| (k, v.into_iter().map(str::to_owned).collect::<Vec<_>>()))
    );
    // Where the OS keeps no such date `A` is no key: they stay by name.
    let by_added = if tss_os::added::KEPT {
        [["big", "mid", "many"], ["many", "mid", "big"]]
    } else {
        [["big", "many", "mid"]; 2]
    };
    assert_eq!(added[1..], by_added, "the group with the copy last added first");
}

#[test]
fn as_the_chosen_group_goes_down_a_list_that_fits_the_list_stays_whole_on_screen() {
    // Arrange: six groups, the second chosen.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    let names: Vec<String> = (1..=6).map(|i| format!("group-{i}")).collect();
    for (i, name) in names.iter().enumerate() {
        for copy in ["", " copy"] {
            let content = bytes(i as u8, 2_000_000 + 100_000 * i);
            std::fs::write(root.join(format!("{name}{copy}.bin")), content).expect("a file");
        }
    }
    let mut app = settled(&root, &dir.path().join("trash"));
    rest(&mut app);
    press(&mut app, KeyCode::Down);
    let chosen = app.dupes.as_ref().and_then(Dupes::chosen_item);

    // Act: sorted the other way, the second is the last but one.
    press(&mut app, KeyCode::Char('s'));
    let screen = rest(&mut app);

    // Assert
    let missing: Vec<&String> = names.iter().filter(|n| !screen.contains(n.as_str())).collect();
    assert!(missing.is_empty(), "{missing:?} scrolled out of sight:\n{screen}");
    assert!(!screen.contains('▲'), "{screen}");
    assert_eq!(
        app.dupes.as_ref().and_then(Dupes::chosen_item),
        chosen,
        "the cursor moved"
    );
}

#[test]
fn y_copies_every_copy_of_the_chosen_group_or_the_chosen_copy_and_capital_y_the_folders_holding_them() {
    // Arrange: a.bin, and its copy in sub/.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(root.join("sub")).expect("a folder");
    std::fs::write(root.join("a.bin"), bytes(1, 2 << 20)).expect("a file");
    std::fs::write(root.join("sub/b.bin"), bytes(1, 2 << 20)).expect("a file");
    let mut app = settled(&root, &dir.path().join("trash"));
    rest(&mut app);

    // Act: on the group's line; then on its last copy.
    press(&mut app, KeyCode::Char('y'));
    press(&mut app, KeyCode::Char('Y'));
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char('y'));

    // Assert
    let copied: Vec<Vec<String>> = app
        .requests
        .iter()
        .map(|r| match r {
            crate::app::Request::Copy(text) => {
                let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
                lines.sort();
                lines
            }
            other => panic!("{other:?}"),
        })
        .collect();
    // Each path as the system writes it, name by name.
    let path = |rel: &str| {
        rel.split('/')
            .fold(root.clone(), |p, name| p.join(name))
            .to_string_lossy()
            .into_owned()
    };
    assert_eq!(copied.len(), 3, "{copied:?}");
    assert_eq!(copied[0], [path("a.bin"), path("sub/b.bin")]);
    assert_eq!(
        copied[1],
        [path(""), path("sub")].map(|p| p.trim_end_matches(std::path::MAIN_SEPARATOR).to_owned())
    );
    assert_eq!(copied[2].len(), 1);
    assert!(copied[0].contains(&copied[2][0]), "{copied:?}");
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
    let mut last = start;
    loop {
        // The interface's clock moves as the loop's does: the list is built
        // again at most twice a second by it.
        app.now += last.elapsed().as_secs_f64();
        last = Instant::now();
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

/// Whether the file system holding `dir` clones files. A test of what `c`
/// shows while cloning is skipped, saying so, where it doesn't (ext4,
/// NTFS): there `c` only says it can't.
fn clones_here(dir: &Path) -> bool {
    let (probe, clone) = (dir.join(".probe"), dir.join(".probe-clone"));
    std::fs::write(&probe, b"probe").expect("a probe file");
    let clones = reflink_copy::reflink(&probe, &clone).is_ok();
    for p in [probe, clone] {
        let _ = std::fs::remove_file(p);
    }
    if !clones {
        eprintln!("skipped: {} can't clone files", dir.display());
    }
    clones
}

/// Sets `paths` below `root` a day back, so they are the originals.
fn older(root: &Path, paths: &[&str]) {
    let day_ago = std::time::SystemTime::now() - Duration::from_secs(86_400);
    for p in paths {
        tss_os::fs::set_modified(&root.join(p), day_ago).expect("a day back");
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
fn files_modified_before_1970_or_far_ahead_are_ordered_by_when_on_every_tab_the_oldest_the_original() {
    // Arrange: three copies, modified in 1960, yesterday and 2200.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    let epoch = std::time::SystemTime::UNIX_EPOCH;
    let times = [
        ("ancient.bin", epoch - Duration::from_secs(315_619_200)),
        ("middle.bin", std::time::SystemTime::now() - Duration::from_secs(86_400)),
        ("future.bin", epoch + Duration::from_secs(7_258_118_400)),
    ];
    for (name, at) in times {
        std::fs::write(root.join(name), bytes(3, 1 << 20)).expect("a file");
        tss_os::fs::set_modified(&root.join(name), at).expect("its time");
    }
    let mut app = settled(&root, &dir.path().join("trash"));

    // Act: the group opened; then ncdu, its modified column shown and the
    // list sorted by it; then every tab drawn narrow.
    press(&mut app, KeyCode::Enter);
    let mut buf = Buffer::empty(AREA);
    pass(&mut app, &mut buf);
    let opened = screen_rows(&buf);
    for k in [KeyCode::Char('1'), KeyCode::Char('m'), KeyCode::Char('M')] {
        press(&mut app, k);
    }
    let sorted = rest(&mut app);
    for k in ['1', '2', '3'] {
        press(&mut app, KeyCode::Char(k));
        for w in [20, 60] {
            let area = Rect::new(0, 0, w, 12);
            crate::frame::render(&mut app, &mut Buffer::empty(area), area);
        }
    }

    // Assert: the 1960 copy the original; the 2200 one said to be ahead,
    // not of today; the list in order of time, one way or the other.
    let copies: Vec<&String> = opened
        .iter()
        .filter(|r| r.contains(".bin") && !r.contains('▾'))
        .collect();
    let starred: Vec<&&String> = copies.iter().filter(|r| r.contains('★')).collect();
    assert!(
        starred.len() == 1 && starred[0].contains("ancient.bin"),
        "{starred:?}\n{}",
        opened.join("\n")
    );
    let future = copies.iter().find(|r| r.contains("future.bin")).expect("listed");
    assert!(!future.contains("today") && future.contains("in "), "{future}");
    let at = |name: &str| sorted.find(name).unwrap_or_else(|| panic!("{name} listed:\n{sorted}"));
    let order = [at("ancient.bin"), at("middle.bin"), at("future.bin")];
    assert!(
        order.is_sorted() || order.iter().rev().is_sorted(),
        "not in order of time:\n{sorted}"
    );
}

#[test]
fn once_c_has_cloned_a_copy_tss_shows_every_folder_as_a_fresh_scan_of_the_disk_does() {
    // Arrange: a.bin, a day old, the original; its copy in sub/, and sub/
    // and the top folder, an hour old, so the clone renamed into sub/
    // leaves it newer than anything the scan saw.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(root.join("sub")).expect("a folder");
    std::fs::write(root.join("a.bin"), bytes(1, 2 << 20)).expect("a file");
    std::fs::write(root.join("sub/b.bin"), bytes(1, 2 << 20)).expect("a file");
    let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3_600);
    for p in ["sub/b.bin", "sub", ""] {
        tss_os::fs::set_modified(&root.join(p), hour_ago).expect("an hour back");
    }
    older(&root, &["a.bin"]);
    let mut app = settled(&root, &dir.path().join("trash"));

    // Act
    choose(&mut app, |r, _| matches!(r, Row::Group(_)));
    press(&mut app, KeyCode::Char('c'));
    press(&mut app, KeyCode::Char('y'));
    let said = replaced(&mut app);

    // Assert: where the disk clones (APFS does); elsewhere nothing was
    // replaced.
    assert!(!cfg!(target_os = "macos") || said.contains("with clones"), "{said}");
    if !said.contains("with clones") {
        return;
    }
    let (fresh, _) = crate::testing::on_disk(&root);
    assert_eq!(
        app.tree().map(crate::testing::folders_of),
        fresh.tree().map(crate::testing::folders_of)
    );
}

#[test]
fn a_copy_cloned_while_everything_is_scanned_again_behind_the_tree_shows_as_a_fresh_scan_has_it_once_that_takes_its_place()
 {
    replaced_behind('c', "with clones");
}

#[test]
fn a_copy_hard_linked_while_everything_is_scanned_again_behind_the_tree_counts_once_that_scan_takes_its_place() {
    replaced_behind('L', "with hard links");
}

/// The copy replaced by `key`, as said by `with`, while everything is
/// scanned again behind the tree: once that scan has taken the tree's
/// place, tss shows every folder as a fresh scan of the disk does.
fn replaced_behind(key: char, with: &str) {
    // Arrange: as above, a.bin and its copy in sub/, sub/ an hour old; the
    // search settled. Then the OS loses track of changes, so everything is
    // scanned again behind the tree, reading sub/ as it still is.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(root.join("sub")).expect("a folder");
    std::fs::write(root.join("a.bin"), bytes(1, 2 << 20)).expect("a file");
    std::fs::write(root.join("sub/b.bin"), bytes(1, 2 << 20)).expect("a file");
    let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3_600);
    for p in ["sub/b.bin", "sub", ""] {
        tss_os::fs::set_modified(&root.join(p), hour_ago).expect("an hour back");
    }
    older(&root, &["a.bin"]);
    let (engine, ids) = crate::testing::on_disk(&root);
    let sent: Arc<std::sync::Mutex<Vec<tss_scan::Message>>> = Arc::default();
    let (watch, feed) = tss_watch::Watch::manual(&root, tss_watch::Reach::Whole);
    let app = App::new(
        engine,
        Options {
            tab: Tab::Duplicates,
            ..Options::default()
        },
    )
    .with_rescanner(Box::new(crate::testing::DiskRescanner {
        root: root.clone(),
        ids: ids.into(),
        sent: Arc::clone(&sent),
    }))
    .with_watch(watch);
    let mut app = settled_over(app, &root, &dir.path().join("trash"));
    feed.send(tss_watch::Changes {
        rescan_all: true,
        ..tss_watch::Changes::default()
    });
    app.watch_tick();
    app.now += 1.0;
    app.watch_tick();
    let behind = app.incoming.is_some();

    // Act: the copy replaced; then the loop goes on until the fresh scan
    // has taken the tree's place, and what changed behind it is read in.
    choose(&mut app, |r, _| matches!(r, Row::Group(_)));
    press(&mut app, KeyCode::Char(key));
    press(&mut app, KeyCode::Char('y'));
    let said = replaced(&mut app);
    for _ in 0..6 {
        app.watch_tick();
        for m in sent.lock().expect("the messages").drain(..) {
            app.scanning_engine().apply(m);
        }
        app.scan_finished();
        crate::testing::until(&mut app, |a| a.incoming.is_none());
        app.now += 1.0;
    }

    // Assert: where the disk does it (APFS clones), sub/ as the disk has
    // it, newer than the scan behind the tree read it.
    assert!(behind, "everything wasn't being scanned again");
    assert!(!cfg!(target_os = "macos") || said.contains(with), "{said}");
    if !said.contains(with) {
        return;
    }
    let (fresh, _) = crate::testing::on_disk(&root);
    assert_eq!(
        app.tree().map(crate::testing::folders_of),
        fresh.tree().map(crate::testing::folders_of)
    );
}

#[test]
fn a_clone_confirmed_while_a_delete_runs_waits_its_turn_then_replaces_the_copy() {
    // Arrange: a.bin and its copy in sub/, the search settled; junk/x.bin
    // being moved to the Trash, held until let go.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(root.join("sub")).expect("a folder");
    std::fs::create_dir_all(root.join("junk")).expect("a folder");
    std::fs::write(root.join("a.bin"), bytes(1, 2 << 20)).expect("a file");
    std::fs::write(root.join("sub/b.bin"), bytes(1, 2 << 20)).expect("a file");
    std::fs::write(root.join("junk/x.bin"), bytes(9, 30_000)).expect("a file");
    older(&root, &["a.bin"]);
    let mut app = settled(&root, &dir.path().join("trash"));
    let hold = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let held = Arc::clone(&hold);
    app.changes = app.changes.take().map(|c| crate::delete::Changes {
        between: Some(Arc::new(move || {
            while held.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
        })),
        ..c
    });
    let junk = crate::model::dir_at(app.tree().expect("a tree"), &root.join("junk")).expect("junk");
    crate::delete::ask_for(
        &mut app,
        vec![Item::Dir(junk)],
        Vec::new(),
        crate::delete::Asking::Trash,
    );
    crate::testing::until_asking(&mut app);
    press(&mut app, KeyCode::Char('y'));

    // Act: c on the group, confirmed while the delete is held; then both
    // let go.
    choose(&mut app, |r, _| matches!(r, Row::Group(_)));
    press(&mut app, KeyCode::Char('c'));
    press(&mut app, KeyCode::Char('y'));
    let (queued, said) = (app.queued.len(), app.message().unwrap_or_default().to_owned());
    hold.store(false, std::sync::atomic::Ordering::Relaxed);
    let start = Instant::now();
    while (crate::delete::poll(&mut app) || app.deleting.is_some()) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let replacing = app.replacing.is_some();
    let done = replaced(&mut app);

    // Assert: it waited, then ran once the delete was done; where the disk
    // clones (APFS does), the copy is a clone, and the tree as the disk is.
    assert_eq!(queued, 1, "{said}");
    assert!(said.contains("queued"), "{said}");
    assert!(replacing, "the clone never started once the delete was done");
    assert!(!root.join("junk").exists());
    assert!(!cfg!(target_os = "macos") || done.contains("with clones"), "{done}");
    if done.contains("with clones") {
        let (fresh, _) = crate::testing::on_disk(&root);
        assert_eq!(
            app.tree().map(crate::testing::folders_of),
            fresh.tree().map(crate::testing::folders_of)
        );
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
    assert_eq!((d.top, d.search.stage), (DirId::ROOT, Stage::Done), "searched again");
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

#[test]
fn in_a_short_window_the_replace_dialog_scrolls_to_all_it_says_and_the_list_shows_its_chosen_row() {
    // Arrange: a copy to replace.
    use crate::testing::{boxes, key, unshown, window};
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    for f in ["a.bin", "b.bin"] {
        std::fs::write(root.join(f), bytes(3, 2 << 20)).expect("a file");
    }
    let mut app = settled(&root, &dir.path().join("trash"));

    // Act: the list in every short window; then the dialog, to its end, and
    // answered.
    let lists: Vec<(u16, Vec<String>)> = (6..=12).map(|h| (h, screen_rows(&window(&mut app, 80, h)))).collect();
    key(&mut app, KeyCode::Char('L'));
    let asked = boxes(&mut app, (50, 12), KeyCode::Down, STRINGS.replace.title_link);
    key(&mut app, KeyCode::Char('y'));

    // Assert
    for (h, rows) in lists {
        assert!(rows.iter().any(|r| r.contains(".bin")), "80x{h}:\n{}", rows.join("\n"));
    }
    for said in [STRINGS.replace.about_link, STRINGS.replace.checked] {
        assert_eq!(unshown(&asked, said), Vec::<&str>::new());
    }
    assert!(asked[0].below && !asked[asked.len() - 1].below, "{asked:#?}");
    assert!(app.replacing.is_some(), "y didn't answer it");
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
    let said = tss_strings::fill(app.words.duplicates.failed, &[("count", &1)]);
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
        other_names: false,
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
fn a_folder_read_again_keeps_the_copies_in_it_as_they_were_and_takes_off_one_changed() {
    // Arrange: the group of x.bin in a, a/b and c, each as the scan saw it;
    // then a/b's rewritten, a byte longer, and a/b read again.
    let (dir, engine, [a, b, _]) = nested();
    let root = dir.path().join("home");
    let tree = engine.tree().expect("a tree");
    let mtime = |d: DirId| {
        let files = tree.files(d);
        files.iter().find(|f| *f.name == *b"x.bin").expect("x.bin").mtime
    };
    let (a_at, b_at) = (mtime(a), mtime(b));
    // The group as found, its folders' ids those of `in_tree`.
    let found = |in_tree: &Tree, [a, b]: [DirId; 2]| {
        let mut r = Results::default();
        r.add_groups(vec![Group {
            size: 4_096,
            hash: blake3::hash(b"x.bin"),
            members: vec![
                Candidate {
                    mtime: a_at,
                    ..copy_in(in_tree, a)
                },
                Candidate {
                    mtime: b_at,
                    ..copy_in(in_tree, b)
                },
            ],
        }]);
        r
    };
    let mut before = found(tree, [a, b]);
    std::fs::write(root.join("a/b/x.bin"), bytes(9, 4_097)).expect("rewritten");
    let rescanned = scan(&root);
    let now = rescanned.tree().expect("a tree");
    let a2 = now.children(DirId::ROOT).find(|&c| now.name(c) == b"a").expect("a");
    let b2 = now.children(a2).find(|&c| now.name(c) == b"b").expect("a/b");
    let mut after = found(now, [a2, b2]);

    // Act: a/b read again, first as it was, then once x.bin there changed.
    let same = before.apply(tree, &Edit::Changed(b));
    let other = after.apply(now, &Edit::Changed(b2));

    // Assert
    assert!(same.files.is_empty(), "{same:?}");
    assert_eq!(other.files.len(), 1, "{other:?}");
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
        added: None,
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
    let mut touched = take_off(&mut list, &lines, &taken, &Choosing::default());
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
                    // The first folder's copies were found before their
                    // files were last written: read again, they aren't as
                    // found.
                    mtime: f.mtime - i64::from(dir == holding[0]),
                    data: None,
                    other_names: false,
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
    d.search.results.add_groups(groups);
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
    let hashes = d.search.results.take_hashes();
    d.search.results.put_matched(Matched::new(folders, hashes));
    d.search.stage = Stage::Done;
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
    let (files, folders) = d.search.results.counts();
    assert!(files + folders > 2_000, "{} groups found", files + folders);
    let (examined, builds) = (d.search.results.examined, d.builds);

    // Act: the twenty read again, a pass of the loop after each.
    for &dir in free.iter().take(20) {
        read_again(&mut app, &rescanner, dir);
        app.tick();
    }
    let d = app.dupes.as_ref().expect("the tab");
    let (looked, built) = (d.search.results.examined - examined, d.builds - builds);
    read_again(&mut app, &rescanner, holding[0]);
    app.tick();

    // Assert: each change looked at what lies in its folder and above it,
    // and no more; nothing changed, so nothing was weighed again. The
    // folder holding copies changed since they were found took them off
    // the list at once.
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
    d.search.finder = Some(Finder::start(Arc::new(source), 32, Reading::default()).expect("readers"));
    d.search.small = ToRead::of(dirs, small);
    d.search.small_total = files;
    d.search.stage = Stage::Folders;
    app.dupes = Some(d);

    // Act: passes of the tab, the readers given time between to catch up
    // as when the loop is idle, each pass timed, until every file is read.
    let mut passes = Vec::new();
    while app.dupes.as_ref().is_some_and(|d| d.search.stage == Stage::Folders) && passes.len() < 10_000 {
        std::thread::sleep(Duration::from_millis(20));
        // The time it runs for, where the OS tells: a busy machine takes the
        // thread off its core part way.
        let (began, ran) = (Instant::now(), tss_os::usage::thread_cpu());
        poll(&mut app);
        let took = tss_os::usage::thread_cpu()
            .zip(ran)
            .map_or_else(|| began.elapsed(), |(now, then)| now.saturating_sub(then));
        let behind = app.dupes.as_ref().is_some_and(Dupes::behind);
        passes.push((took, behind, app.wake_in()));
    }

    // Assert: every file read, each pass about the budget, and while it
    // was behind, the loop came straight back.
    let d = app.dupes.as_ref().expect("the tab");
    assert!(files > 20_000, "{files} files");
    assert_eq!(d.search.small_read, files);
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
fn right_and_l_on_a_copy_show_it_in_its_folder_on_the_ncdu_tab_and_the_list_is_as_it_was_on_going_back() {
    for key in [KeyCode::Right, KeyCode::Char('l')] {
        // Arrange: two copies, in two folders; the cursor on the second.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        for name in ["one/a.bin", "two/a.bin"] {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("folders");
            std::fs::write(path, bytes(1, 2 << 20)).expect("a file");
        }
        std::fs::write(root.join("two/other.bin"), bytes(2, 1 << 20)).expect("another file");
        let mut app = settled(&root, &dir.path().join("trash"));
        choose(&mut app, |r, _| *r == Row::Group(0));
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        let copy = under_cursor(&app);
        let row = |app: &App| app.dupes.as_ref().map(|d| (d.cursor, copies_shown(app)));
        let before = row(&app);

        // Act
        press(&mut app, key);
        let shown = (app.tab, app.cwd, app.selected);
        press(&mut app, KeyCode::Char('3'));

        // Assert
        assert_eq!(copy.len(), 1, "one copy under the cursor");
        assert_eq!(shown, (Tab::Ncdu, copy[0].folder(), Some(copy[0])), "{key:?}");
        assert_eq!((app.tab, row(&app)), (Tab::Duplicates, before), "{key:?}");
    }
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
        let stage = d.search.stage;
        if stage == Stage::Folders {
            most_out = most_out.max(d.search.out);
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

/// Two builds of a program, each copied into folders of made-up names, one
/// file a folder, the same size: as the 10 Dec run of `/` found, where the
/// tab then showed one group mixing the two after a big delete, a scan of
/// everything taking the tree's place, a second search and a clone.
mod replay {
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::*;

    const A: [&str; 4] = ["Sync3", "Analytics2", "Monitors6", "Helpers4"];
    const B: [&str; 4] = ["Telemetry8", "Index8", "Background2", "Services5"];

    /// `to` as a copy of `from`: a clone where the disk clones, as the
    /// program made its copies, else a plain copy.
    fn copy(from: &Path, to: &Path) {
        let cloned = cfg!(target_os = "macos")
            && std::process::Command::new("cp")
                .arg("-c")
                .arg(from)
                .arg(to)
                .status()
                .is_ok_and(|s| s.success());
        if !cloned {
            std::fs::copy(from, to).expect("a copy");
        }
    }

    /// The tree at `root`: the two builds' folders in `cache`, a folder of
    /// many small files to delete, and two folders alike to clone.
    fn fixture(root: &Path) {
        let cache = root.join("cache");
        for (names, seed) in [(A, 1), (B, 2)] {
            let first = cache.join(names[0]);
            std::fs::create_dir_all(&first).expect("a folder");
            std::fs::write(first.join("w"), bytes(seed, 3 << 20)).expect("a build");
            for name in &names[1..] {
                std::fs::create_dir_all(cache.join(name)).expect("a folder");
                copy(&first.join("w"), &cache.join(name).join("w"));
            }
        }
        for d in 0..20u32 {
            let at = root.join("big").join(format!("d{d:02}"));
            std::fs::create_dir_all(&at).expect("a folder");
            for f in 0..20u32 {
                let seed = ((d * 20 + f) % 250) as u8;
                std::fs::write(at.join(format!("f{f:02}")), bytes(seed, 4_000)).expect("a file");
            }
        }
        for folder in ["photos", "photos-copy"] {
            std::fs::create_dir_all(root.join(folder)).expect("a folder");
            for (i, seed) in [7, 8, 9].into_iter().enumerate() {
                std::fs::write(root.join(folder).join(format!("p{i}.jpg")), bytes(seed, 2 << 20)).expect("a photo");
            }
        }
        older(root, &["photos/p0.jpg", "photos/p1.jpg", "photos/p2.jpg"]);
    }

    /// Every folder group listed, by its folders' names, with its original's.
    fn folder_groups(app: &App) -> Vec<(HashSet<String>, String)> {
        let Some(d) = app.dupes.as_ref() else {
            return Vec::new();
        };
        d.list
            .iter()
            .filter(|l| l.folder && l.copies.len() >= 2)
            .map(|l| {
                let name = |c: &Candidate| String::from_utf8_lossy(&c.name).into_owned();
                (l.copies.iter().map(name).collect(), name(&l.copies[l.original]))
            })
            .collect()
    }

    /// Fails, naming `step`, if a group listed mixes the two builds, lacks
    /// a folder of its build, or has an original from the other.
    fn check(app: &App, step: &str) {
        let groups = folder_groups(app);
        for (names, original) in &groups {
            let a = names.iter().filter(|n| A.contains(&n.as_str())).count();
            let b = names.iter().filter(|n| B.contains(&n.as_str())).count();
            assert!(a == 0 || b == 0, "{step}: a group mixes the builds: {names:?}");
            let build: &[&str] = if a > 0 { &A } else { &B };
            if a > 0 || b > 0 {
                assert_eq!(names.len(), 4, "{step}: a build's group lost folders: {names:?}");
                assert!(
                    build.contains(&original.as_str()),
                    "{step}: original {original} of {names:?}"
                );
            }
        }
        let builds = groups
            .iter()
            .filter(|(n, _)| n.iter().any(|x| A.contains(&x.as_str()) || B.contains(&x.as_str())))
            .count();
        assert_eq!(builds, 2, "{step}: both builds listed: {groups:?}");
    }

    /// Passes of the loop until the tab has settled after a new search.
    fn searched(app: &mut App) {
        let start = Instant::now();
        let mut buf = Buffer::empty(AREA);
        loop {
            pass(app, &mut buf);
            if app.dupes.as_ref().is_some_and(Dupes::settled) || start.elapsed() > Duration::from_secs(30) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// What the watch has seen, taken in as the loop does, the folders it
    /// scans applied, and a scan of everything let take the tree's place.
    fn take_changes(app: &mut App, sent: &Mutex<Vec<tss_scan::Message>>) {
        app.watch_tick();
        app.now += 1.0;
        app.watch_tick();
        app.watch_tick();
        for m in sent.lock().expect("the messages").drain(..) {
            app.scanning_engine().apply(m);
        }
        app.scan_finished();
        let start = Instant::now();
        while app.incoming.is_some() && start.elapsed() < Duration::from_secs(30) {
            pass(app, &mut Buffer::empty(AREA));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Fails, naming `step`, if a folder group listed holds folders whose
    /// files differ on disk: the one thing a group of copies must not do.
    fn alike_on_disk(app: &App, root: &Path, step: &str) {
        for (names, _) in folder_groups(app) {
            let contents: HashSet<Vec<u8>> = names
                .iter()
                .filter_map(|n| std::fs::read(root.join("cache").join(n).join("w")).ok())
                .collect();
            assert!(contents.len() <= 1, "{step}: a group of folders that differ: {names:?}");
        }
    }

    #[test]
    fn a_folder_whose_contents_changed_unseen_leaves_its_group_when_the_folder_holding_it_is_scanned_again() {
        // Arrange: the interface over the tree, its watch fed by the test.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        fixture(&root);
        let (engine, ids) = crate::testing::on_disk(&root);
        let sent: Arc<Mutex<Vec<tss_scan::Message>>> = Arc::default();
        let rescanner = crate::testing::DiskRescanner {
            root: root.clone(),
            ids: ids.into(),
            sent: Arc::clone(&sent),
        };
        let (watch, feed) = tss_watch::Watch::manual(&root, tss_watch::Reach::Whole);
        let app = App::new(
            engine,
            Options {
                tab: Tab::Duplicates,
                ..Options::default()
            },
        )
        .with_rescanner(Box::new(rescanner))
        .with_watch(watch);
        let mut app = settled_over(app, &root, &dir.path().join("trash"));
        alike_on_disk(&app, &root, "the search");

        // Act: one of build A's folders now holds build B, as long, and the
        // OS says only that something below the cache folder changed.
        std::fs::write(root.join("cache").join(A[1]).join("w"), bytes(2, 3 << 20)).expect("rewritten");
        feed.send(tss_watch::Changes {
            subtrees: [root.join("cache")].into_iter().collect::<HashSet<PathBuf>>(),
            ..tss_watch::Changes::default()
        });
        take_changes(&mut app, &sent);
        rest(&mut app);

        // Assert
        alike_on_disk(&app, &root, "the cache folder scanned again");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn folders_of_clones_are_listed_as_clones_freeing_nothing() {
        // Arrange: build A's four folders, each file a clone of the first.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        fixture(&root);

        // Act
        let mut app = settled(&root, &dir.path().join("trash"));
        let screen = rest(&mut app);

        // Assert: the group of A's folders frees nothing, and says why.
        let d = app.dupes.as_ref().expect("the tab");
        let a = d
            .list
            .iter()
            .find(|l| l.folder && l.copies.iter().any(|c| c.name == A[0].as_bytes()))
            .expect("build A's folders listed");
        assert_eq!((a.clones, a.waste), (true, 0), "{screen}");
    }

    #[test]
    fn groups_of_two_builds_never_mix_through_a_big_delete_a_scan_of_everything_a_second_search_and_a_clone() {
        // Arrange: the interface over the tree, its watch fed by the test.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        fixture(&root);
        let (engine, ids) = crate::testing::on_disk(&root);
        let sent: Arc<Mutex<Vec<tss_scan::Message>>> = Arc::default();
        let rescanner = crate::testing::DiskRescanner {
            root: root.clone(),
            ids: ids.into(),
            sent: Arc::clone(&sent),
        };
        let (watch, feed) = tss_watch::Watch::manual(&root, tss_watch::Reach::Whole);
        let app = App::new(
            engine,
            Options {
                tab: Tab::Duplicates,
                ..Options::default()
            },
        )
        .with_rescanner(Box::new(rescanner))
        .with_watch(watch);
        // Hashes remembered from search to search, as the app does.
        let store = Arc::new(tss_duplicates::HashStore::at(dir.path().join("hashes.bin")));
        let finder: crate::duplicates::StartFinder = Box::new(move || {
            let reading = Reading {
                cache: Some(store.hold()),
                ..Reading::default()
            };
            Finder::start(Arc::new(Disk), 2, reading)
        });
        let mut app = settled_with(app, &root, &dir.path().join("trash"), finder);
        check(&app, "the first search");

        // Act and assert, step by step.
        // A big delete elsewhere, through the dialog.
        let big = model::dir_at(app.tree().expect("a tree"), &root.join("big")).expect("big");
        crate::delete::ask_for(&mut app, vec![Item::Dir(big)], Vec::new(), crate::delete::Asking::Trash);
        let start = Instant::now();
        while app.overlay.is_some() && start.elapsed() < Duration::from_secs(10) {
            press(&mut app, KeyCode::Char('y'));
            std::thread::sleep(Duration::from_millis(5));
        }
        let start = Instant::now();
        while crate::delete::poll(&mut app) && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        rest(&mut app);
        assert!(
            model::dir_at(app.tree().expect("a tree"), &root.join("big")).is_none(),
            "deleted"
        );
        check(&app, "the delete");
        // The OS loses track, and everything is scanned again.
        let first = app.dupes.as_ref().and_then(|d| d.search.began);
        feed.send(tss_watch::Changes {
            rescan_all: true,
            ..tss_watch::Changes::default()
        });
        take_changes(&mut app, &sent);
        // A second search, of the fresh tree.
        searched(&mut app);
        let second = app.dupes.as_ref().and_then(|d| d.search.began);
        assert!(second.is_some() && second != first, "a second search ran");
        check(&app, "the second search");
        // The photos cloned, and the watch sees their folder change.
        choose(
            &mut app,
            |r, listed| matches!(r, Row::Group(g) if listed[*g].copies.iter().any(|c| c.name == b"photos-copy")),
        );
        press(&mut app, KeyCode::Char('c'));
        press(&mut app, KeyCode::Char('y'));
        let said = replaced(&mut app);
        assert!(said.contains("with clones") || said.contains("can't clone"), "{said}");
        check(&app, "the clone");
        feed.send(tss_watch::Changes {
            dirs: [root.join("photos-copy")].into_iter().collect::<HashSet<PathBuf>>(),
            ..tss_watch::Changes::default()
        });
        take_changes(&mut app, &sent);
        rest(&mut app);
        check(&app, "the clone's changes read");
    }
}

/// Deleting and replacing on screen while they run, held part way by the
/// test, and what they did after.
mod progress_shown {
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, Sender, channel};

    use super::*;

    /// A hook that lets one item through for each permit `Sender` sends.
    fn gate() -> (Sender<()>, crate::delete::Between) {
        let (permit, permits): (Sender<()>, Receiver<()>) = channel();
        let permits = Mutex::new(permits);
        let between: crate::delete::Between = Arc::new(move || {
            let _ = permits.lock().expect("the permits").recv();
        });
        (permit, between)
    }

    /// Frames until one contains `wanted`; that frame, or the last.
    fn until_shows(app: &mut App, wanted: &str) -> String {
        let mut buf = Buffer::empty(AREA);
        let start = Instant::now();
        loop {
            crate::delete::poll(app);
            replacing::poll(app);
            pass(app, &mut buf);
            let screen = text(&buf);
            if screen.contains(wanted) || start.elapsed() > Duration::from_secs(10) {
                return screen;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The frame after `seconds` more have passed.
    fn later(app: &mut App, seconds: f64) -> String {
        app.now += seconds;
        let mut buf = Buffer::empty(AREA);
        pass(app, &mut buf);
        text(&buf)
    }

    #[test]
    fn a_delete_shows_how_far_it_has_got_and_what_it_did_until_a_key_is_pressed() {
        // Arrange: six folders to delete, the deleting thread held.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        for i in 0..6 {
            std::fs::create_dir_all(root.join(format!("junk{i}"))).expect("a folder");
            std::fs::write(root.join(format!("junk{i}/f")), bytes(i, 9_000)).expect("a file");
        }
        let mut app = settled(&root, &dir.path().join("trash"));
        let (permit, between) = gate();
        if let Some(c) = app.changes.as_mut() {
            c.between = Some(between);
        }
        let tree = app.tree().expect("a tree");
        let items: Vec<Item> = (0..6)
            .filter_map(|i| model::dir_at(tree, &root.join(format!("junk{i}"))).map(Item::Dir))
            .collect();

        // Act: asked and confirmed; three let through, then the rest.
        crate::delete::ask_for(&mut app, items, Vec::new(), crate::delete::Asking::Trash);
        let start = Instant::now();
        while app.overlay.is_some() && start.elapsed() < Duration::from_secs(10) {
            press(&mut app, KeyCode::Char('y'));
            std::thread::sleep(Duration::from_millis(5));
        }
        let at_start = until_shows(&mut app, "0 of 6");
        for _ in 0..3 {
            permit.send(()).expect("a permit");
        }
        let part_way = until_shows(&mut app, "3 of 6");
        for _ in 0..3 {
            permit.send(()).expect("a permit");
        }
        let done = until_shows(&mut app, "moved 6 items");
        let much_later = later(&mut app, 60.0);
        press(&mut app, KeyCode::Down);
        let after_a_key = later(&mut app, 0.0);

        // Assert
        assert!(at_start.contains("trashing · 0 of 6"), "{at_start}");
        assert!(part_way.contains("trashing · 3 of 6"), "{part_way}");
        assert!(done.contains("✔ moved 6 items"), "{done}");
        assert!(much_later.contains("✔ moved 6 items"), "{much_later}");
        assert!(!after_a_key.contains("moved 6 items"), "{after_a_key}");
    }

    /// Opens the `D` dialog for `items` and presses `D` until the delete
    /// starts, each press once the dialog has been drawn.
    fn delete_for_good(app: &mut App, items: Vec<Item>) {
        crate::delete::ask_for(app, items, Vec::new(), crate::delete::Asking::ForGood(1));
        let start = Instant::now();
        while app.overlay.is_some() && app.deleting.is_none() && start.elapsed() < Duration::from_secs(10) {
            press(app, KeyCode::Char('D'));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn one_big_folder_deleted_for_good_shows_its_bytes_going_while_it_is_still_0_of_1() {
        // Arrange: one folder, the deleting thread held before it.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        std::fs::create_dir_all(root.join("target")).expect("a folder");
        for i in 0..4 {
            std::fs::write(root.join(format!("target/f{i}")), bytes(i, 1 << 20)).expect("a file");
        }
        let mut app = settled(&root, &dir.path().join("trash"));
        let (permit, between) = gate();
        if let Some(c) = app.changes.as_mut() {
            c.between = Some(between);
        }
        let tree = app.tree().expect("a tree");
        let folder = model::dir_at(tree, &root.join("target")).expect("the folder");
        let total = model::entry(tree, Item::Dir(folder)).expect("there").allocated;

        // Act: started; half its bytes gone, as the thread counts them
        // file by file; then let through.
        delete_for_good(&mut app, vec![Item::Dir(folder)]);
        let at_start = until_shows(&mut app, "deleting · 0 of 1");
        app.deleting
            .as_ref()
            .expect("deleting")
            .progress
            .freed
            .store(total / 2, std::sync::atomic::Ordering::Relaxed);
        let half_way = later(&mut app, 0.0);
        permit.send(()).expect("a permit");
        let done = until_shows(&mut app, "deleted 1 item");

        // Assert
        let half = format!("deleting · 0 of 1 · {} of {}", text::size(total / 2), text::size(total));
        assert!(at_start.contains("deleting · 0 of 1 · 0 B"), "{at_start}");
        assert!(half_way.contains(&half), "{half}: {half_way}");
        assert!(done.contains("✔ deleted 1 item"), "{done}");
        assert!(!root.join("target").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_deleted_for_good_only_in_part_says_so_and_what_it_freed() {
        use std::os::unix::fs::PermissionsExt;
        // Root may delete anything: nothing to see.
        if tss_os::user::uid() == 0 {
            return;
        }

        // Arrange: a folder holding one no one may read, a file in that.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        let locked = root.join("junk/locked");
        std::fs::create_dir_all(&locked).expect("folders");
        std::fs::write(root.join("junk/a.bin"), bytes(1, 1 << 20)).expect("a file");
        std::fs::write(locked.join("c.bin"), bytes(2, 1 << 20)).expect("a file");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("locked");
        let goes = {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(root.join("junk/a.bin")).expect("there").blocks() * 512
        };
        let mut app = settled(&root, &dir.path().join("trash"));
        let junk = model::dir_at(app.tree().expect("a tree"), &root.join("junk")).expect("the folder");

        // Act
        delete_for_good(&mut app, vec![Item::Dir(junk)]);
        let done = until_shows(&mut app, "partly deleted 1 folder");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).expect("unlocked");

        // Assert: what could go went, and the outcome says how much.
        let said = format!("✔ partly deleted 1 folder ({} freed)", text::size(goes));
        assert!(done.contains(&said), "{said}: {done}");
        assert!(!root.join("junk/a.bin").exists());
        assert!(locked.join("c.bin").exists());
    }

    #[test]
    fn a_clone_shows_how_far_it_has_got_and_what_it_did_until_a_key_is_pressed() {
        // Arrange: a folder and its copy of four files, the replacing
        // thread held.
        let dir = tempfile::tempdir().expect("a temporary folder");
        if !clones_here(dir.path()) {
            return;
        }
        let root = dir.path().join("home");
        for folder in ["photos", "photos-copy"] {
            std::fs::create_dir_all(root.join(folder)).expect("a folder");
            for i in 0..4 {
                std::fs::write(root.join(folder).join(format!("p{i}.jpg")), bytes(i, 2 << 20)).expect("a photo");
            }
        }
        older(
            &root,
            &["photos/p0.jpg", "photos/p1.jpg", "photos/p2.jpg", "photos/p3.jpg"],
        );
        let mut app = settled(&root, &dir.path().join("trash"));
        let (permit, between) = gate();
        if let Some(c) = app.changes.as_mut() {
            c.between = Some(between);
        }

        // Act: c on the group, confirmed; two let through, then the rest.
        choose(&mut app, |r, listed| matches!(r, Row::Group(g) if listed[*g].folder));
        press(&mut app, KeyCode::Char('c'));
        press(&mut app, KeyCode::Char('y'));
        let at_start = until_shows(&mut app, "0 of 4 files");
        for _ in 0..2 {
            permit.send(()).expect("a permit");
        }
        let part_way = until_shows(&mut app, "2 of 4 files");
        for _ in 0..2 {
            permit.send(()).expect("a permit");
        }
        let done = until_shows(&mut app, "✔ replaced");
        let much_later = later(&mut app, 60.0);
        press(&mut app, KeyCode::Down);
        let after_a_key = later(&mut app, 0.0);

        // Assert
        assert!(at_start.contains("cloning · 0 of 4 files"), "{at_start}");
        assert!(part_way.contains("cloning · 2 of 4 files"), "{part_way}");
        assert!(done.contains("✔ replaced"), "{done}");
        assert!(much_later.contains("✔ replaced"), "{much_later}");
        assert!(!after_a_key.contains("✔ replaced"), "{after_a_key}");
    }
}

#[cfg(unix)]
#[test]
fn copies_replaced_on_several_threads_each_become_their_own_original_once() {
    // Arrange: a folder of ten files and five copies of it: fifty pairs,
    // each original shared by five copies.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    let folders: Vec<String> = std::iter::once("orig".to_owned())
        .chain((0..5).map(|i| format!("copy{i}")))
        .collect();
    for folder in &folders {
        std::fs::create_dir_all(root.join(folder)).expect("a folder");
        for f in 0..10 {
            std::fs::write(root.join(folder).join(format!("f{f}")), bytes(f, (1 << 20) + 1_000)).expect("a file");
        }
    }
    let originals: Vec<String> = (0..10).map(|f| format!("orig/f{f}")).collect();
    older(&root, &originals.iter().map(String::as_str).collect::<Vec<_>>());
    let mut app = settled(&root, &dir.path().join("trash"));

    // Act: L on the folders' group, confirmed.
    choose(&mut app, |r, listed| matches!(r, Row::Group(g) if listed[*g].folder));
    press(&mut app, KeyCode::Char('L'));
    press(&mut app, KeyCode::Char('y'));
    let said = replaced(&mut app);

    // Assert: every copy is now its original, and each was done once.
    assert!(app.job().is_some_and(|j| j.contains("replaced 50 files")), "{said}");
    for folder in &folders[1..] {
        for f in 0..10 {
            let copy = root.join(folder).join(format!("f{f}"));
            assert_eq!(
                inode(&copy),
                inode(&root.join(format!("orig/f{f}"))),
                "{}",
                copy.display()
            );
        }
    }
    let left_over = std::fs::read_dir(root.join("copy0"))
        .expect("the folder")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
        .count();
    assert_eq!(left_over, 0, "no temporary file left");
}

#[test]
fn shift_d_on_a_group_deletes_its_copies_for_good_on_its_third_press_and_keeps_the_original() {
    // Arrange: a.bin and its copy b.bin; a.bin, older, the original.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    for name in ["a.bin", "b.bin"] {
        std::fs::write(root.join(name), bytes(3, 2 << 20)).expect("a file");
    }
    older(&root, &["a.bin"]);
    let trash = dir.path().join("trash");
    let mut app = settled(&root, &trash);

    // Act: D on the group, then twice more.
    choose(&mut app, |r, _| matches!(r, Row::Group(_)));
    let dialog = press(&mut app, KeyCode::Char('D'));
    crate::testing::until_asking(&mut app);
    press(&mut app, KeyCode::Char('D'));
    press(&mut app, KeyCode::Char('D'));
    let start = Instant::now();
    while crate::delete::poll(&mut app) && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }

    // Assert: the copy gone for good, the original kept.
    assert!(dialog.contains("Delete for good"), "{dialog}");
    assert!(root.join("a.bin").exists());
    assert!(!root.join("b.bin").exists() && !trash.join("b.bin").exists());
}

/// A copy goes only while its original still holds its bytes: the search's
/// groups can be out of date, as when the disk changes where tss isn't
/// watching, and deleting the last copy of something must never follow.
/// Here the disk changes after the search, which the tab can't see.
mod original_checked {
    use std::io::Write;

    use super::*;

    /// `d` on the chosen line, then `y`, and the delete waited for.
    fn trash_chosen(app: &mut App) {
        press(app, KeyCode::Char('d'));
        crate::testing::until_asking(app);
        press(app, KeyCode::Char('y'));
        wait(app);
    }

    /// `D` on the chosen line, twice more, and the delete waited for.
    fn delete_chosen(app: &mut App) {
        press(app, KeyCode::Char('D'));
        crate::testing::until_asking(app);
        press(app, KeyCode::Char('D'));
        crate::testing::until_asking(app);
        press(app, KeyCode::Char('D'));
        wait(app);
    }

    fn wait(app: &mut App) {
        let start = Instant::now();
        while crate::delete::poll(app) && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// What the status bar said last, besides the outcome.
    fn said(app: &App) -> String {
        app.message().unwrap_or_default().to_owned()
    }

    /// Writes other bytes over `path`, its length and modification time as
    /// they were: a change only its bytes show.
    fn change_without_a_trace(path: &Path, seed: u8) {
        let meta = std::fs::metadata(path).expect("the file");
        let mut f = std::fs::OpenOptions::new().write(true).open(path).expect("open");
        f.write_all(&bytes(seed, meta.len() as usize)).expect("written");
        f.set_modified(meta.modified().expect("a time")).expect("its time back");
    }

    /// x/ the original, y/ alike, z/ the same contents, one file renamed.
    fn three_folders(root: &Path) {
        for (d, name) in [("x", "a.dat"), ("y", "a.dat"), ("z", "renamed.dat")] {
            std::fs::create_dir_all(root.join(d).join("sub")).expect("a folder");
            std::fs::write(root.join(d).join(name), bytes(7, 2 << 20)).expect("a file");
            std::fs::write(root.join(d).join("sub/b.txt"), b"small and the same").expect("a file");
        }
        older(root, &["x/a.dat", "x/sub/b.txt", "x/sub", "x"]);
    }

    fn copy_named(name: &'static str) -> impl Fn(&Row, &[Listed]) -> bool {
        move |r, listed| matches!(r, Row::Copy(g, c) if listed[*g].copies[*c].name == name.as_bytes())
    }

    /// a.bin, older, the original of b.bin, found; then a.bin deleted. The
    /// folder holding them, the Trash, and the tab.
    fn orphaned() -> (tempfile::TempDir, PathBuf, PathBuf, App) {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
        std::fs::create_dir_all(&root).expect("a folder");
        for name in ["a.bin", "b.bin"] {
            std::fs::write(root.join(name), bytes(3, 2 << 20)).expect("a file");
        }
        older(&root, &["a.bin"]);
        let app = settled(&root, &trash);
        std::fs::remove_file(root.join("a.bin")).expect("the original deleted");
        (dir, root, trash, app)
    }

    #[test]
    fn a_copy_whose_original_is_gone_is_not_moved_to_the_trash_and_says_why() {
        // Arrange
        let (_dir, root, trash, mut app) = orphaned();

        // Act
        choose(&mut app, |r, _| matches!(r, Row::Group(_)));
        trash_chosen(&mut app);

        // Assert: the last copy where it was.
        assert!(root.join("b.bin").exists(), "{}", said(&app));
        assert!(!trash.join("b.bin").exists());
        assert!(said(&app).contains("its original is gone"), "{}", said(&app));
    }

    #[test]
    fn a_copy_whose_original_is_gone_is_not_deleted_for_good_and_says_why() {
        // Arrange
        let (_dir, root, _trash, mut app) = orphaned();

        // Act
        choose(&mut app, |r, _| matches!(r, Row::Group(_)));
        delete_chosen(&mut app);

        // Assert
        assert!(root.join("b.bin").exists(), "{}", said(&app));
        assert!(said(&app).contains("its original is gone"), "{}", said(&app));
    }

    #[test]
    fn deleting_for_good_compares_the_bytes_so_an_original_changed_without_a_trace_keeps_its_copy() {
        // Arrange: a.bin the original of b.bin; then other bytes written
        // over a.bin, its length and time as they were.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
        std::fs::create_dir_all(&root).expect("a folder");
        for name in ["a.bin", "b.bin"] {
            std::fs::write(root.join(name), bytes(3, 2 << 20)).expect("a file");
        }
        older(&root, &["a.bin"]);
        let mut app = settled(&root, &trash);
        change_without_a_trace(&root.join("a.bin"), 9);

        // Act
        choose(&mut app, |r, _| matches!(r, Row::Group(_)));
        delete_chosen(&mut app);

        // Assert: b.bin, now the only one of its bytes, kept.
        assert_eq!(
            std::fs::read(root.join("b.bin")).ok(),
            Some(bytes(3, 2 << 20)),
            "{}",
            said(&app)
        );
        assert!(said(&app).contains("differs from its original"), "{}", said(&app));
    }

    #[test]
    fn trashing_a_folder_copy_is_refused_once_a_file_of_its_original_is_gone() {
        // Arrange: x/, y/ and z/ alike; then x/a.dat deleted.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
        three_folders(&root);
        let mut app = settled(&root, &trash);
        std::fs::remove_file(root.join("x/a.dat")).expect("deleted");

        // Act: d on the group: y and z.
        choose(&mut app, |r, _| *r == Row::Group(0));
        trash_chosen(&mut app);

        // Assert
        for kept in ["y/a.dat", "z/renamed.dat"] {
            assert!(root.join(kept).exists(), "{kept}: {}", said(&app));
        }
        assert!(!trash.join("y").exists() && !trash.join("z").exists());
        assert!(said(&app).contains("its original is gone"), "{}", said(&app));
    }

    #[test]
    fn folder_copies_are_kept_when_a_file_of_their_original_changed_without_a_trace() {
        // Arrange: x/, y/ and z/ alike; then x/a.dat changed, its length
        // and time as they were.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
        three_folders(&root);
        let mut app = settled(&root, &trash);
        change_without_a_trace(&root.join("x/a.dat"), 9);

        // Act: D on the group: y and z.
        choose(&mut app, |r, _| *r == Row::Group(0));
        delete_chosen(&mut app);

        // Assert: neither touched, not even in part.
        for kept in ["y/a.dat", "y/sub/b.txt", "z/renamed.dat", "z/sub/b.txt"] {
            assert!(root.join(kept).exists(), "{kept}: {}", said(&app));
        }
        assert!(said(&app).contains("differs from its original"), "{}", said(&app));
    }

    #[test]
    fn a_folder_copy_waits_while_a_file_in_its_original_is_being_deleted_and_can_go_once_that_is_called_off() {
        for key in ['d', 'D', 'L'] {
            // Arrange: x/, y/ and z/ alike; and a file deep in x, the
            // original, being deleted.
            let dir = tempfile::tempdir().expect("a temporary folder");
            let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
            three_folders(&root);
            let mut app = settled(&root, &trash);
            press(&mut app, KeyCode::Enter);
            let sub = crate::model::dir_at(app.tree().expect("a tree"), &root.join("x/sub")).expect("x/sub");
            let hold = crate::testing::hold_jobs(&mut app);
            crate::delete::ask_for(
                &mut app,
                vec![Item::file(sub, b"b.txt")],
                Vec::new(),
                crate::delete::Asking::Trash,
            );
            crate::testing::until_asking(&mut app);
            press(&mut app, KeyCode::Char('y'));
            assert!(app.job_running(), "never started");

            // Act
            choose(&mut app, copy_named("y"));
            press(&mut app, KeyCode::Char(key));
            let asked = matches!(
                app.overlay,
                Some(crate::app::Overlay::Delete { .. } | crate::app::Overlay::Replace(_))
            );
            let told = matches!(app.overlay, Some(crate::app::Overlay::Queue { taken: true, .. }));
            hold.store(false, std::sync::atomic::Ordering::Relaxed);
            wait(&mut app);

            // Assert
            assert!(!asked && told, "{key}: asked {asked}, told {told}: {}", said(&app));
        }
    }

    #[test]
    fn a_folder_copy_whose_files_cant_all_be_matched_with_its_originals_is_left_out_and_says_so() {
        // Arrange: x/, y/ and z/ alike; then the hashes of y/sub's files
        // forgotten, so y/sub/b.txt can't be matched.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
        three_folders(&root);
        let mut app = settled(&root, &trash);
        let tree = app.tree().expect("a tree");
        let y = tree.children(DirId::ROOT).find(|&c| tree.name(c) == b"y").expect("y");
        let y_sub = tree.children(y).next().expect("y/sub");
        app.dupes.as_mut().expect("the tab").search.results.hashes.forget(y_sub);

        // Act: d on y alone; then on the group, y and z.
        press(&mut app, KeyCode::Enter);
        choose(&mut app, copy_named("y"));
        press(&mut app, KeyCode::Char('d'));
        let on_y = (app.overlay.is_some(), said(&app));
        choose(&mut app, |r, _| *r == Row::Group(0));
        press(&mut app, KeyCode::Char('d'));
        crate::testing::until_asking(&mut app);
        let dialog = text(&crate::testing::frame(&mut app));

        // Assert: y alone opens nothing and says why; the group's dialog
        // has z alone, and says y was left out.
        assert!(!on_y.0, "a dialog opened for y");
        assert!(on_y.1.contains("couldn't be matched"), "{}", on_y.1);
        let Some(crate::app::Overlay::Delete { summary, .. }) = &app.overlay else {
            panic!("no dialog: {dialog}");
        };
        assert_eq!(summary.items, [Item::Dir(tree_dir(&app, "z"))]);
        assert!(dialog.contains("left out: 1 folder"), "{dialog}");
    }

    fn tree_dir(app: &App, name: &str) -> DirId {
        let tree = app.tree().expect("a tree");
        tree.children(DirId::ROOT)
            .find(|&c| tree.name(c) == name.as_bytes())
            .expect("the folder")
    }

    #[test]
    fn a_folder_copy_given_a_file_since_the_search_is_kept_and_one_laid_out_otherwise_still_goes() {
        // Arrange: x/, y/ and z/ alike; then a file written into y.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
        three_folders(&root);
        let mut app = settled(&root, &trash);
        std::fs::write(root.join("y/new.txt"), b"written after the search").expect("a file");

        // Act: D on y; then D on z, whose file is under another name.
        press(&mut app, KeyCode::Enter);
        choose(&mut app, copy_named("y"));
        delete_chosen(&mut app);
        let after_y = said(&app);
        choose(&mut app, copy_named("z"));
        delete_chosen(&mut app);

        // Assert: y whole, with the file only it has; z gone; x untouched.
        for kept in ["y/new.txt", "y/a.dat", "y/sub/b.txt", "x/a.dat", "x/sub/b.txt"] {
            assert!(root.join(kept).exists(), "{kept}: {after_y}");
        }
        assert!(after_y.contains("holds a file its original lacks"), "{after_y}");
        assert!(!root.join("z").exists(), "{}", said(&app));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_folder_copy_with_an_icon_like_its_original_s_goes_and_one_with_another_is_kept() {
        // Arrange: x/, y/ and z/ alike, each with the file a folder's own
        // icon is kept in, which holds nothing but a resource fork: z's
        // another.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
        three_folders(&root);
        for (folder, icon) in [("x", "an icon"), ("y", "an icon"), ("z", "another")] {
            let file = root.join(folder).join("Icon\r");
            std::fs::write(&file, b"").expect("a file");
            std::fs::write(file.join("..namedfork/rsrc"), icon).expect("a fork");
        }
        older(&root, &["x/Icon\r", "x"]);
        let mut app = settled(&root, &trash);

        // Act: D on y; then D on z.
        press(&mut app, KeyCode::Enter);
        choose(&mut app, copy_named("y"));
        delete_chosen(&mut app);
        let after_y = said(&app);
        choose(&mut app, copy_named("z"));
        delete_chosen(&mut app);

        // Assert
        assert!(!root.join("y").exists(), "{after_y}");
        assert!(said(&app).contains("differs from its original"), "{}", said(&app));
        let kept = std::fs::read(root.join("z/Icon\r/..namedfork/rsrc")).expect("z's icon");
        assert_eq!(kept, b"another");
        assert!(root.join("x/a.dat").exists());
    }
}

/// Copies marked with Space, across groups.
mod marking {
    use ratatui::style::Color;

    use super::*;
    use crate::theme::ColourScheme;

    /// Three groups of two files each, the first of each older, the
    /// original: (a, b), (c, d), (e, f).
    fn three_groups(root: &Path) {
        std::fs::create_dir_all(root).expect("a folder");
        for (pair, seed, len) in [
            (["a.bin", "b.bin"], 1, 2 << 20),
            (["c.bin", "d.bin"], 2, 3 << 20),
            (["e.bin", "f.bin"], 3, 4 << 20),
        ] {
            for name in pair {
                std::fs::write(root.join(name), bytes(seed, len)).expect("a file");
            }
        }
        older(root, &["a.bin", "c.bin", "e.bin"]);
    }

    fn group_of(name: &'static str) -> impl Fn(&Row, &[Listed]) -> bool {
        move |r, listed| matches!(r, Row::Group(g) if listed[*g].copies.iter().any(|c| c.name == name.as_bytes()))
    }

    /// A frame, read as lines of text.
    struct Seen(Buffer);

    impl Seen {
        fn of(app: &mut App) -> Seen {
            Seen(crate::testing::frame(app))
        }

        /// The line showing `what`, and where on it `what` begins.
        fn find(&self, what: &str) -> (u16, u16) {
            (0..AREA.height)
                .find_map(|y| {
                    let line: Vec<&str> = (0..AREA.width).map(|x| self.0[(x, y)].symbol()).collect();
                    let at = line.concat().find(what)?;
                    let x = line
                        .iter()
                        .scan(0, |n, s| {
                            *n += s.len();
                            Some(*n)
                        })
                        .position(|n| n > at)?;
                    Some((y, x as u16))
                })
                .unwrap_or_else(|| panic!("{what} not on screen"))
        }

        /// The ground of the line showing `what`.
        fn ground(&self, what: &str) -> Color {
            let (y, _) = self.find(what);
            self.0[(AREA.width - 2, y)].bg
        }

        /// The colour `what` is written in, and the ground under it.
        fn ink(&self, what: &str) -> (Color, Color) {
            let (y, x) = self.find(what);
            (self.0[(x, y)].fg, self.0[(x, y)].bg)
        }
    }

    /// The WCAG contrast ratio of two colours: 1 for one on itself, 21 for
    /// black on white; 4.5 is enough for text to read easily.
    fn contrast(a: Color, b: Color) -> f64 {
        let luminance = |c: Color| {
            let Color::Rgb(r, g, b) = c else {
                panic!("{c:?} isn't RGB")
            };
            let linear = |v: u8| {
                let v = f64::from(v) / 255.0;
                if v <= 0.039_28 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        };
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn a_group_looks_marked_once_every_copy_that_may_go_is_and_a_marked_copy_as_on_ncdu_and_readable() {
        for scheme in [ColourScheme::Dark, ColourScheme::Light] {
            // Arrange: a.bin, older, the original of b.bin and c.bin. Light
            // in the colours a real terminal gave on 11 Dec.
            let dir = tempfile::tempdir().expect("a temporary folder");
            let root = dir.path().join("home");
            std::fs::create_dir_all(&root).expect("a folder");
            for name in ["a.bin", "b.bin", "c.bin"] {
                std::fs::write(root.join(name), bytes(4, 2 << 20)).expect("a file");
            }
            older(&root, &["a.bin"]);
            let mut app = App::new(
                scan(&root),
                Options {
                    tab: Tab::Duplicates,
                    look: crate::theme::Look {
                        scheme,
                        ..crate::theme::Look::default()
                    },
                    ..Options::default()
                },
            );
            app.colours_answered(Some(crate::theme::Colours {
                text: crate::color::Rgb(44, 35, 46),
                background: crate::color::Rgb(248, 239, 231),
            }));
            let mut app = settled_over(app, &root, &dir.path().join("trash"));
            press(&mut app, KeyCode::Enter);
            let copy = |name: &'static str| move |r: &Row, listed: &[Listed]| matches!(r, Row::Copy(g, c) if listed[*g].copies[*c].name == name.as_bytes());

            // Act: b marked, the cursor on the original; then c too; then
            // the ncdu tab, its cursor on a.bin.
            choose(&mut app, copy("b.bin"));
            press(&mut app, KeyCode::Char(' '));
            choose(&mut app, copy("a.bin"));
            let partly = Seen::of(&mut app);
            choose(&mut app, copy("c.bin"));
            press(&mut app, KeyCode::Char(' '));
            choose(&mut app, copy("a.bin"));
            let whole = Seen::of(&mut app);
            app.tab = Tab::Ncdu;
            app.selected = Some(Item::file(DirId::ROOT, b"a.bin"));
            let ncdu = Seen::of(&mut app);

            // Assert
            let group = "file ×3";
            assert_ne!(
                partly.ground(group),
                partly.ground("b.bin"),
                "{scheme:?}: marked with c not"
            );
            assert_eq!(
                whole.ground(group),
                whole.ground("b.bin"),
                "{scheme:?}: unmarked with all marked"
            );
            assert_eq!(whole.ground("c.bin"), whole.ground("b.bin"), "{scheme:?}");
            assert_eq!(
                whole.ground("b.bin"),
                ncdu.ground("b.bin"),
                "{scheme:?}: unlike on ncdu"
            );
            for what in ["b.bin", group] {
                let (ink, ground) = whole.ink(what);
                let ratio = contrast(ink, ground);
                assert!(
                    ratio >= 4.5,
                    "{scheme:?}: {what} marked is hard to read: {ratio:.1} to 1"
                );
            }
        }
    }

    #[test]
    fn copies_marked_in_several_groups_go_to_the_trash_together_and_the_rest_stay() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
        three_groups(&root);
        let mut app = settled(&root, &trash);

        // Act: Space on two groups' lines, then d.
        choose(&mut app, group_of("a.bin"));
        press(&mut app, KeyCode::Char(' '));
        choose(&mut app, group_of("c.bin"));
        press(&mut app, KeyCode::Char(' '));
        let marked = app.marks.len();
        press(&mut app, KeyCode::Char('d'));
        crate::testing::until_asking(&mut app);
        let dialog = text(&crate::testing::frame(&mut app));
        press(&mut app, KeyCode::Char('y'));
        let start = Instant::now();
        while crate::delete::poll(&mut app) && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }

        // Assert: the two copies marked, in one dialog, gone; the originals
        // and the third group untouched.
        assert_eq!(marked, 2);
        assert!(dialog.contains("Move 2 items"), "{dialog}");
        assert!(trash.join("b.bin").exists() && trash.join("d.bin").exists());
        for kept in ["a.bin", "c.bin", "e.bin", "f.bin"] {
            assert!(root.join(kept).exists(), "{kept}");
        }
    }

    #[test]
    fn with_marked_copies_going_a_key_on_another_group_asks_about_that_group() {
        for (going, then) in [('D', 'D'), ('c', 'c'), ('D', 'L'), ('c', 'd')] {
            // Arrange: two groups' copies marked and being deleted or
            // cloned, held at the first.
            let dir = tempfile::tempdir().expect("a temporary folder");
            let root = dir.path().join("home");
            three_groups(&root);
            let mut app = settled(&root, &dir.path().join("trash"));
            let hold = crate::testing::hold_jobs(&mut app);
            for name in ["a.bin", "c.bin"] {
                choose(&mut app, group_of(name));
                press(&mut app, KeyCode::Char(' '));
            }
            if going == 'D' {
                crate::testing::delete_for_good(&mut app);
            } else {
                press(&mut app, KeyCode::Char('c'));
                press(&mut app, KeyCode::Char('y'));
            }
            assert!(app.job_running(), "{going} never started");

            // Act
            choose(&mut app, group_of("e.bin"));
            press(&mut app, KeyCode::Char(then));
            let deletes = crate::testing::asked_about(&mut app);
            let asked = match &app.overlay {
                Some(crate::app::Overlay::Replace(plan)) => {
                    let names = plan.pairs.iter().map(|(copy, _)| copy.name.to_vec());
                    names.collect::<Vec<_>>()
                }
                _ => {
                    let tree = app.tree().expect("a tree");
                    let entry = |i: &Item| crate::model::entry(tree, *i).expect("there").name.to_vec();
                    deletes.iter().flatten().map(entry).collect()
                }
            };
            let shown = text(&crate::testing::frame(&mut app));
            hold.store(false, std::sync::atomic::Ordering::Relaxed);

            // Assert: the third group's copy, and only it.
            assert_eq!(asked, [b"f.bin".to_vec()], "{going} then {then}: {shown}");
        }
    }

    #[test]
    fn copies_marked_in_several_groups_are_cloned_in_one_go() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        three_groups(&root);
        let mut app = settled(&root, &dir.path().join("trash"));

        // Act: two groups marked, then c.
        choose(&mut app, group_of("a.bin"));
        press(&mut app, KeyCode::Char(' '));
        choose(&mut app, group_of("e.bin"));
        press(&mut app, KeyCode::Char(' '));
        let dialog = press(&mut app, KeyCode::Char('c'));
        press(&mut app, KeyCode::Char('y'));
        replaced(&mut app);

        // Assert: one dialog for both; each copy still its contents.
        assert!(dialog.contains("Replace 2 files"), "{dialog}");
        assert_eq!(std::fs::read(root.join("b.bin")).expect("b.bin"), bytes(1, 2 << 20));
        assert_eq!(std::fs::read(root.join("f.bin")).expect("f.bin"), bytes(3, 4 << 20));
        let said = app.job().unwrap_or_default();
        assert!(
            said.contains("replaced 2 files") || said.contains("2 refused"),
            "{said}"
        );
    }

    #[test]
    fn c_on_copies_that_are_clones_already_says_so_not_that_they_are_the_original() {
        // Arrange: a.bin and b.bin, one a clone of the other.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        std::fs::create_dir_all(&root).expect("a folder");
        if !clones_here(&root) {
            return;
        }
        std::fs::write(root.join("a.bin"), bytes(1, 2 << 20)).expect("a file");
        reflink_copy::reflink(root.join("a.bin"), root.join("b.bin")).expect("a clone");
        let mut app = settled(&root, &dir.path().join("trash"));
        choose(&mut app, group_of("b.bin"));

        // Act
        press(&mut app, KeyCode::Char('c'));

        // Assert
        assert!(app.overlay.is_none());
        assert_eq!(app.message(), Some(STRINGS.duplicates.clones_already));
    }

    #[test]
    fn an_original_cannot_be_marked_and_marks_hold_when_the_list_is_built_again() {
        // Arrange: a.bin's group opened.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
        three_groups(&root);
        let mut app = settled(&root, &trash);
        choose(&mut app, group_of("a.bin"));
        press(&mut app, KeyCode::Enter);

        // Act: Space on the original's line; Space on the copy's; the list
        // built again by changing how originals are chosen, and back.
        choose(
            &mut app,
            |r, listed| matches!(r, Row::Copy(g, c) if listed[*g].copies[*c].name == b"a.bin"),
        );
        let on_original = press(&mut app, KeyCode::Char(' '));
        let after_original = app.marks.len();
        choose(
            &mut app,
            |r, listed| matches!(r, Row::Copy(g, c) if listed[*g].copies[*c].name == b"b.bin"),
        );
        press(&mut app, KeyCode::Char(' '));
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('O'));
        }
        press(&mut app, KeyCode::Char('d'));
        crate::testing::until_asking(&mut app);
        let dialog = text(&crate::testing::frame(&mut app));

        // Assert
        assert_eq!(after_original, 0);
        assert!(on_original.contains("is the original"), "{on_original}");
        assert!(dialog.contains("Move 1 item") && dialog.contains("b.bin"), "{dialog}");
    }
}

#[test]
fn the_info_panel_tells_of_the_copy_chosen_here_and_on_a_groups_line_of_its_original() {
    // Arrange: a.bin, older, the original of a.bin and b.bin; the group
    // opened; and another file chosen on the ncdu tab.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
    std::fs::create_dir_all(&root).expect("a folder");
    for name in ["a.bin", "b.bin"] {
        std::fs::write(root.join(name), bytes(5, 2 << 20)).expect("a file");
    }
    std::fs::write(root.join("elsewhere.txt"), b"not a copy").expect("a file");
    older(&root, &["a.bin"]);
    let mut app = settled(&root, &trash);
    app.selected = Some(Item::file(DirId::ROOT, b"elsewhere.txt"));
    app.info = true;
    // The panel: the right of the screen, 44 columns wide.
    let panel = |app: &mut App| {
        let rows = screen_rows(&crate::testing::frame(app));
        let right = |row: &String| {
            let width = row.chars().count();
            row.chars().skip(width - 44).collect::<String>()
        };
        rows.iter().map(right).collect::<Vec<_>>().join("\n")
    };

    // Act
    choose(&mut app, |r, _| matches!(r, Row::Group(_)));
    let on_group = panel(&mut app);
    app.handle(&Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    choose(
        &mut app,
        |r, listed| matches!(r, Row::Copy(g, c) if listed[*g].copies[*c].name == b"b.bin"),
    );
    let on_copy = panel(&mut app);

    // Assert
    let names = |panel: &str| ["a.bin", "b.bin", "elsewhere.txt"].map(|n| panel.contains(n));
    assert_eq!(names(&on_group), [true, false, false], "{on_group}");
    assert_eq!(names(&on_copy), [false, true, false], "{on_copy}");
}

#[test]
fn shift_k_makes_the_chosen_copy_the_original_so_marks_and_d_leave_it_and_take_the_other() {
    // Arrange: a.bin, older, the original of a.bin and b.bin; the group
    // opened.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
    std::fs::create_dir_all(&root).expect("a folder");
    for name in ["a.bin", "b.bin"] {
        std::fs::write(root.join(name), bytes(5, 2 << 20)).expect("a file");
    }
    older(&root, &["a.bin"]);
    let mut app = settled(&root, &trash);
    choose(&mut app, |r, _| matches!(r, Row::Group(_)));
    press(&mut app, KeyCode::Enter);
    let copy_line = |name: &'static [u8]| move |r: &Row, listed: &[Listed]| matches!(r, Row::Copy(g, c) if listed[*g].copies[*c].name == name);

    // Act: K on b.bin; Space on it; d on the group.
    choose(&mut app, copy_line(b"b.bin"));
    let kept = press(&mut app, KeyCode::Char('K'));
    let original = {
        let d = app.dupes.as_ref().expect("the tab");
        let l = &d.list[0];
        String::from_utf8_lossy(&l.copies[l.original].name).into_owned()
    };
    choose(&mut app, copy_line(b"b.bin"));
    press(&mut app, KeyCode::Char(' '));
    let marked = app.marks.len();
    choose(&mut app, |r, _| matches!(r, Row::Group(_)));
    press(&mut app, KeyCode::Char('d'));
    crate::testing::until_asking(&mut app);
    press(&mut app, KeyCode::Char('y'));
    let start = Instant::now();
    while crate::delete::poll(&mut app) && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }

    // Assert: b.bin the original, unmarkable; a.bin the one that went.
    assert!(kept.contains("b.bin is its group's original now"), "{kept}");
    assert_eq!(original, "b.bin");
    assert_eq!(marked, 0);
    assert!(root.join("b.bin").exists());
    assert!(!root.join("a.bin").exists() && trash.join("a.bin").exists());
}

#[test]
fn a_second_search_answers_from_what_the_first_remembered_reading_nothing_and_says_so() {
    // Arrange: copies of a big file, two folders alike with a small file
    // each, and a file like the big ones but for its last byte; searched
    // once with the hash cache in a store, as the app keeps it.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for d in ["x", "y"] {
        std::fs::create_dir_all(root.join(d)).expect("a folder");
        std::fs::write(root.join(d).join("note.txt"), b"the same small note").expect("a file");
    }
    std::fs::write(root.join("a.bin"), bytes(1, 2 << 20)).expect("a file");
    std::fs::write(root.join("b.bin"), bytes(1, 2 << 20)).expect("a file");
    let mut other = bytes(1, 2 << 20);
    *other.last_mut().expect("bytes") ^= 1;
    std::fs::write(root.join("c.bin"), other).expect("a file");
    let store = Arc::new(tss_duplicates::HashStore::at(dir.path().join("hashes.bin")));
    let search = || {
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
        let start = Instant::now();
        let mut buf = Buffer::empty(AREA);
        while (app.dupes.as_ref().is_none_or(|d| !d.done()) || store.held())
            && start.elapsed() < Duration::from_secs(20)
        {
            pass(&mut app, &mut buf);
            std::thread::sleep(Duration::from_millis(10));
        }
        pass(&mut app, &mut buf);
        (app, text(&buf))
    };
    let (first, first_said) = search();

    // Act
    let (second, second_said) = search();

    // Assert: the same found; the first read the files, the second read
    // nothing and said how many it knew.
    let read = |app: &App| app.dupes.as_ref().expect("the tab").search.read;
    assert_eq!(copies_shown(&second), copies_shown(&first));
    assert!(read(&first) > 0);
    assert_eq!(read(&second), 0);
    assert!(!first_said.contains("remembered"), "{first_said}");
    assert!(second_said.contains("files remembered"), "{second_said}");
}

/// The interface on the Duplicates tab over `root`, its search run to its
/// end.
fn searched(root: &Path) -> App {
    let mut app = App::new(
        scan(root),
        Options {
            tab: Tab::Duplicates,
            ..Options::default()
        },
    )
    .with_finder(Box::new(|| Finder::start(Arc::new(Disk), 2, Reading::default())));
    let start = Instant::now();
    let mut buf = Buffer::empty(AREA);
    while app.dupes.as_ref().is_none_or(|d| !d.done()) && start.elapsed() < Duration::from_secs(20) {
        pass(&mut app, &mut buf);
        std::thread::sleep(Duration::from_millis(10));
    }
    pass(&mut app, &mut buf);
    app
}

/// `key` pressed, then the status bar of the frame after it.
fn said(app: &mut App, key: KeyCode) -> String {
    app.handle(&Event::Key(KeyEvent::new(key, KeyModifiers::NONE)));
    let mut buf = Buffer::empty(AREA);
    pass(app, &mut buf);
    screen_rows(&buf).pop().unwrap_or_default()
}

#[test]
fn duplicates_keys_say_what_they_did_or_why_they_couldnt() {
    // Arrange: a.bin and b.bin alike, side by side at the top; folders x
    // and y alike, each holding only big.dat.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for d in ["x", "y"] {
        std::fs::create_dir_all(root.join(d)).expect("a folder");
        std::fs::write(root.join(d).join("big.dat"), bytes(3, 3 << 20)).expect("a file");
    }
    std::fs::write(root.join("a.bin"), bytes(1, 2 << 20)).expect("a file");
    std::fs::write(root.join("b.bin"), bytes(1, 2 << 20)).expect("a file");
    let mut app = searched(&root);
    let w = &STRINGS.duplicates;
    let group_of = |app: &App, name: &str| {
        let d = app.dupes.as_ref().expect("the tab");
        let g = d
            .list
            .iter()
            .position(|l| l.copies.iter().any(|c| c.name == name.as_bytes()));
        d.rows.iter().position(|r| *r == Row::Group(g.expect("its group")))
    };
    let mut wrong = Vec::new();
    let mut check = |what: &str, bar: String, says: &str| {
        if !bar.contains(says) {
            wrong.push(format!("{what}: wanted {says:?}, the bar says {:?}", bar.trim_end()));
        }
    };

    // Act, assert: p, the search done.
    check("p once done", said(&mut app, KeyCode::Char('p')), w.not_reading);

    // r on the group of x and y, folders alike: both of them.
    let at = group_of(&app, "x").expect("its line");
    app.dupes.as_mut().expect("the tab").cursor = at;
    let many = tss_strings::fill(STRINGS.message.rescanning_many, &[("count", &2)]);
    check("r on a group in two folders", said(&mut app, KeyCode::Char('r')), &many);

    // R on a.bin's group: the top folder holds originals, so neither copy
    // may go, and Space on the group says so.
    let mut app = searched(&root);
    let at = group_of(&app, "a.bin").expect("its line");
    app.dupes.as_mut().expect("the tab").cursor = at;
    said(&mut app, KeyCode::Char('R'));
    let mut buf = Buffer::empty(AREA);
    while app.dupes.as_ref().is_some_and(|d| !d.settled()) {
        pass(&mut app, &mut buf);
        std::thread::sleep(Duration::from_millis(5));
    }
    let at = group_of(&app, "a.bin").expect("its line");
    app.dupes.as_mut().expect("the tab").cursor = at;
    check(
        "Space on a group of originals",
        said(&mut app, KeyCode::Char(' ')),
        w.nothing_markable,
    );

    // c and d with no copies listed.
    let alone = tempfile::tempdir().expect("a temporary folder");
    let lonely = alone.path().join("home");
    std::fs::create_dir_all(&lonely).expect("a folder");
    std::fs::write(lonely.join("one.bin"), bytes(5, 2 << 20)).expect("a file");
    let mut app = searched(&lonely);
    check("c with none listed", said(&mut app, KeyCode::Char('c')), w.none_here);
    check("d with none listed", said(&mut app, KeyCode::Char('d')), w.none_here);

    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn with_no_file_to_read_the_tab_says_why_not_that_there_are_no_duplicates() {
    // Arrange: two files alike in size, and so maybe copies; opened from a
    // file, as -f does, with no readers; and with readers that can't start.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    std::fs::write(root.join("a.bin"), bytes(1, 2 << 20)).expect("a file");
    std::fs::write(root.join("b.bin"), bytes(1, 2 << 20)).expect("a file");
    let opened = App::new(
        scan(&root),
        Options {
            tab: Tab::Duplicates,
            view_only: true,
            ..Options::default()
        },
    );
    let failing = App::new(
        scan(&root),
        Options {
            tab: Tab::Duplicates,
            ..Options::default()
        },
    )
    .with_finder(Box::new(|| Err(std::io::Error::other("no threads left"))));
    let w = &STRINGS.duplicates;
    let cant = tss_strings::fill(w.cant_read, &[("error", &"no threads left")]);

    for (mut app, why) in [(opened, w.opened_from_file.to_owned()), (failing, cant)] {
        // Act: passes of the loop until the tab has settled.
        let start = Instant::now();
        let mut buf = Buffer::empty(AREA);
        while app.dupes.as_ref().is_none_or(|d| !d.done()) && start.elapsed() < Duration::from_secs(20) {
            pass(&mut app, &mut buf);
            std::thread::sleep(Duration::from_millis(5));
        }
        pass(&mut app, &mut buf);
        let rows = screen_rows(&buf);

        // Assert: why, and what sizes alone tell; nothing saying the search
        // was done, or found none.
        let shown = rows.join("\n");
        // What the copies beyond the first take: one of the two.
        let bound = tss_strings::fill(w.sizes_only, &[("size", &crate::text::size(2 << 20))]);
        assert!(shown.contains(&why), "{shown}");
        assert!(shown.contains(&bound), "{shown}");
        assert!(!shown.contains(w.none), "{shown}");
        assert!(!rows[0].contains(STRINGS.status.done_mark), "the tab bar: {}", rows[0]);
    }
}
