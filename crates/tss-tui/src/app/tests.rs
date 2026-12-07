use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use tss_scan::DirId;

use super::*;
use crate::frame;
use crate::ncdu::Row;
use crate::strings::STRINGS;
use crate::testing::scanned;
use crate::theme::Look;
use crate::theme::{Palette, TreeColours};
use tss_filter::FileClass;

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 140,
    height: 40,
};

fn app(options: Options) -> App {
    App::new(scanned(11, 4_000), options)
}

/// Draws a frame, as the loop does after input, so the regions and the
/// map are what the user sees.
fn frame(app: &mut App) -> Buffer {
    let mut buf = Buffer::empty(AREA);
    frame::render(app, &mut buf, AREA);
    buf
}

fn press(app: &mut App, code: KeyCode) {
    app.handle(&Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    frame(app);
}

fn text(buf: &Buffer) -> String {
    buf.content().iter().map(|c| c.symbol()).collect()
}

#[test]
fn the_number_keys_switch_tabs_and_every_tab_keeps_the_folder_and_the_choice() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);
    press(&mut app, KeyCode::Down);
    let chosen = app.selected;

    // Act
    press(&mut app, KeyCode::Char('2'));
    let ncdu = (app.tab, app.cwd, app.selected);
    press(&mut app, KeyCode::Char('1'));

    // Assert
    assert!(chosen.is_some());
    assert_eq!(ncdu, (Tab::Ncdu, DirId::ROOT, chosen));
    assert_eq!((app.tab, app.selected), (Tab::Tree, chosen));
}

#[test]
fn enter_opens_the_chosen_folder_and_backspace_comes_back_to_it() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);
    let folder = app
        .map
        .tiles()
        .iter()
        .find_map(|t| match t.node() {
            Some(Item::Dir(d)) if t.depth == 1 => Some(d),
            _ => None,
        })
        .expect("a folder on the map");
    app.selected = Some(Item::Dir(folder));

    // Act
    press(&mut app, KeyCode::Enter);
    let inside = app.cwd;
    press(&mut app, KeyCode::Backspace);

    // Assert: back where it was, the folder left still chosen.
    assert_eq!(inside, folder);
    assert_eq!((app.cwd, app.selected), (DirId::ROOT, Some(Item::Dir(folder))));
}

#[test]
fn going_up_from_the_top_says_so_and_stays() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);

    // Act
    press(&mut app, KeyCode::Backspace);

    // Assert
    assert_eq!(app.cwd, DirId::ROOT);
    assert_eq!(app.message(), Some(app.words.message.at_top));
    assert!(text(&frame(&mut app)).contains(app.words.message.at_top));
}

#[test]
fn the_history_keys_go_back_and_forward_through_the_folders_opened() {
    // Arrange: two folders deep.
    let mut app = app(Options::default());
    let tree = app.tree().expect("a tree");
    let a = tree
        .children(DirId::ROOT)
        .find(|&d| tree.children(d).next().is_some())
        .expect("a folder with folders");
    let b = tree.children(a).next().expect("a folder inside");
    app.open(a, None);
    app.open(b, None);

    // Act
    press(&mut app, KeyCode::Char('['));
    let back = app.cwd;
    press(&mut app, KeyCode::Char('['));
    let top = app.cwd;
    press(&mut app, KeyCode::Char(']'));

    // Assert
    assert_eq!((back, top, app.cwd), (a, DirId::ROOT, a));
}

#[test]
fn the_ncdu_list_sorts_by_size_then_by_name_and_reverses_on_a_second_press() {
    // Arrange
    let mut app = app(Options {
        tab: Tab::Ncdu,
        ..Options::default()
    });
    frame(&mut app);
    let rows = |app: &App| -> Vec<(Vec<u8>, u64)> {
        let view = app.view().expect("a tree");
        app.list
            .rows(view, app.cwd, 1e9)
            .iter()
            .map(|r: &Row| {
                let e = r.entry(view);
                (e.name.to_vec(), e.allocated)
            })
            .collect()
    };
    let by_size = rows(&app);

    // Act
    press(&mut app, KeyCode::Char('n'));
    let by_name: Vec<Vec<u8>> = rows(&app).into_iter().map(|r| r.0).collect();
    press(&mut app, KeyCode::Char('n'));
    let reversed: Vec<Vec<u8>> = rows(&app).into_iter().map(|r| r.0).collect();

    // Assert
    assert!(by_size.windows(2).all(|w| w[0].1 >= w[1].1), "not largest first");
    let by_size: Vec<Vec<u8>> = by_size.into_iter().map(|r| r.0).collect();
    let mut sorted = by_name.clone();
    sorted.sort();
    assert_eq!(by_name, sorted);
    assert_eq!(reversed, by_name.iter().rev().cloned().collect::<Vec<_>>());
    assert_ne!(by_size, by_name);
}

#[test]
fn the_largest_files_list_holds_files_from_every_level_largest_first() {
    // Arrange
    let mut app = app(Options {
        tab: Tab::Ncdu,
        ..Options::default()
    });
    frame(&mut app);

    // Act
    press(&mut app, KeyCode::Char('F'));

    // Assert
    let view = app.view().expect("a tree");
    let tree = view.tree;
    let rows = app.list.rows(view, DirId::ROOT, 1e9);
    let sizes: Vec<u64> = rows.iter().map(|r| r.entry(view).allocated).collect();
    assert!(!rows.is_empty() && rows.iter().all(|r| matches!(r, Row::File { .. })));
    assert!(sizes.windows(2).all(|w| w[0] >= w[1]), "not largest first");
    let deepest = rows
        .iter()
        .map(|r| match r {
            Row::File { dir, .. } => std::iter::successors(Some(*dir), |&d| tree.parent(d)).count(),
            Row::Dir(_) => 0,
        })
        .max();
    assert!(deepest > Some(2), "only files near the top");
    let biggest_anywhere = (0..tree.dir_capacity() as u32)
        .map(DirId)
        .flat_map(|d| tree.files(d).into_iter().map(|f| f.allocated).collect::<Vec<_>>())
        .max();
    assert_eq!(sizes.first().copied(), biggest_anywhere);
}

#[test]
fn the_help_opens_scrolls_and_closes() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);

    // Act
    press(&mut app, KeyCode::Char('?'));
    let shown = text(&frame(&mut app));
    press(&mut app, KeyCode::Down);
    let scrolled = app.overlay.clone();
    press(&mut app, KeyCode::Esc);

    // Assert
    assert!(shown.contains(app.words.help.title), "no help on screen");
    assert_eq!(scrolled, Some(Overlay::Help { scroll: 1 }));
    assert_eq!(app.overlay, None);
}

#[test]
fn without_colour_there_is_no_tree_tab_and_tss_opens_on_ncdu() {
    // Arrange, act
    let mut app = app(Options {
        terminal: Terminal {
            palette: Palette::None,
            ascii: false,
        },
        ..Options::default()
    });
    let screen = text(&frame(&mut app));

    // Assert
    assert_eq!(app.tab, Tab::Ncdu);
    assert!(screen.contains("1 ncdu") && screen.contains("2 Duplicates"), "{screen}");
    assert!(!screen.contains("Tree"));
}

#[test]
fn a_click_on_a_tile_chooses_it_and_a_double_click_opens_it() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);
    let (d, rect) = app
        .map
        .tiles()
        .iter()
        .find_map(|t| match t.node() {
            Some(Item::Dir(d)) if t.depth == 1 && t.rect.w > 6 && t.rect.h > 8 => Some((d, t.rect)),
            _ => None,
        })
        .expect("a folder big enough to click");
    let map = app.regions.map.expect("the map's place");
    let (col, row) = (map.x + rect.x as u16 + 2, map.y + rect.y as u16 / 2 + 3);
    let click = |app: &mut App| {
        app.handle(&Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        }));
    };

    // Act
    click(&mut app);
    let chosen = app.selected.map(Item::folder);
    click(&mut app);

    // Assert: the folder, or something in it, chosen; then opened.
    let tree = app.tree().expect("a tree");
    assert!(
        chosen.is_some_and(|c| tree.is_within(c, d)),
        "{chosen:?} isn't in {d:?}"
    );
    assert!(tree.is_within(app.cwd, d), "the double click opened {:?}", app.cwd);
}

#[test]
fn simple_mode_moves_off_the_tree_and_draws_without_colour() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);

    // Act
    app.set_look(Look {
        mode: Mode::Simple,
        tree: TreeColours::Purple,
        ..Look::default()
    });
    let buf = frame(&mut app);

    // Assert
    assert_eq!(app.tab, Tab::Ncdu);
    assert!(
        buf.content()
            .iter()
            .all(|c| matches!(c.bg, ratatui::style::Color::Reset))
    );
}

/// The config file a test's interface saves its changes to.
fn saved(dir: &tempfile::TempDir) -> serde_json::Value {
    let bytes = std::fs::read(dir.path().join("config.json")).expect("a saved config file");
    serde_json::from_slice(&bytes).expect("JSON")
}

#[test]
fn the_options_change_the_look_at_once_save_it_and_let_the_tab_keys_through() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let mut app = app(Options {
        config: Some(dir.path().join("config.json")),
        ..Options::default()
    });
    frame(&mut app);
    let purple = app.theme.clone();

    // Act: open, go to the tree's colours, take the next choice, switch to
    // ncdu and back, close.
    press(&mut app, KeyCode::Char('o'));
    let shown = text(&frame(&mut app));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Right);
    let changed = app.theme.clone();
    press(&mut app, KeyCode::Char('2'));
    let tab_with_options = (app.tab, app.overlay.clone());
    press(&mut app, KeyCode::Esc);

    // Assert
    assert!(shown.contains(app.words.options.title), "no options on screen");
    assert_eq!(app.look.tree, TreeColours::Type);
    assert_ne!(changed.classes, purple.classes, "the tree's colours didn't change");
    assert_eq!(tab_with_options, (Tab::Ncdu, Some(Overlay::Options { row: 1 })));
    assert_eq!(app.overlay, None);
    assert_eq!(saved(&dir)["tree"]["colors"], "type");
}

#[test]
fn the_maps_detail_and_the_lists_sort_and_columns_are_saved_as_they_change() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let mut app = app(Options {
        config: Some(dir.path().join("config.json")),
        ..Options::default()
    });
    frame(&mut app);

    // Act
    press(&mut app, KeyCode::Char('+'));
    press(&mut app, KeyCode::Char('2'));
    press(&mut app, KeyCode::Char('n'));
    press(&mut app, KeyCode::Char('c'));
    press(&mut app, KeyCode::Char('e'));

    // Assert
    let json = saved(&dir);
    assert_eq!(json["tree"]["detail"], 4);
    assert_eq!(json["ncdu"]["sort"], "name");
    assert_eq!(json["ncdu"]["reverse"], false);
    assert_eq!(json["ncdu"]["show-items"], true);
    assert_eq!(json["ncdu"]["hidden"], "hide");
}

#[test]
fn without_colour_there_is_nothing_to_set_so_o_does_nothing() {
    // Arrange
    let mut app = app(Options {
        terminal: Terminal {
            palette: Palette::None,
            ascii: false,
        },
        ..Options::default()
    });
    frame(&mut app);

    // Act
    press(&mut app, KeyCode::Char('o'));

    // Assert
    assert_eq!(app.overlay, None);
}

#[test]
fn the_errors_list_every_unreadable_folder_under_its_errors_name() {
    // Arrange: the generated tree has folders nobody may open.
    let mut app = app(Options::default());
    frame(&mut app);
    let unreadable = app.engine.unreadable().len();
    assert!(unreadable > 0, "the generated tree has unreadable folders");

    // Act
    press(&mut app, KeyCode::Char('!'));
    let screen = text(&frame(&mut app));
    let listed = crate::errors::problems(&app);
    press(&mut app, KeyCode::Esc);

    // Assert
    assert!(
        screen.contains("EACCES") && screen.contains("permission denied"),
        "{screen}"
    );
    assert_eq!(listed.len(), unreadable);
    assert!(listed.iter().all(|p| p.group == crate::errors::Group::Error(13)));
    assert_eq!(app.overlay, None);
}

#[test]
fn space_marks_items_y_copies_their_paths_esc_clears_them_and_b_asks_for_a_shell() {
    // Arrange
    let mut app = app(Options {
        tab: Tab::Ncdu,
        ..Options::default()
    });
    frame(&mut app);

    // Act: mark the first two rows, copy, clear; then a shell.
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char(' '));
    let marked = app.marks.len();
    let screen = text(&frame(&mut app));
    press(&mut app, KeyCode::Char('y'));
    let copied = std::mem::take(&mut app.requests);
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('b'));

    // Assert
    assert_eq!(marked, 2);
    assert_eq!(screen.matches('●').count(), 2, "{screen}");
    let [Request::Copy(text)] = copied.as_slice() else {
        panic!("{copied:?}");
    };
    assert_eq!(text.lines().count(), 2);
    assert!(text.lines().all(|l| l.starts_with("home/")), "{text}");
    assert!(app.marks.is_empty());
    assert_eq!(app.requests, [Request::Shell(PathBuf::from("home"))]);
}

#[test]
fn r_scans_the_chosen_folder_again_and_it_comes_back_whole() {
    // Arrange
    let (engine, sim, ids) = crate::testing::scan(12, 4_000);
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: ids.into(),
        sent: std::sync::Arc::clone(&sent),
        focused: std::sync::Arc::default(),
    };
    let mut app = App::new(
        engine,
        Options {
            tab: Tab::Ncdu,
            ..Options::default()
        },
    )
    .with_rescanner(Box::new(rescanner));
    frame(&mut app);
    let tree = app.tree().expect("a tree");
    let folder = tree
        .children(DirId::ROOT)
        .max_by_key(|&d| tree.totals(d).items)
        .expect("a folder at the top");
    let (name, before, root_before) = (
        tree.name(folder).to_vec(),
        tree.totals(folder),
        tree.totals(DirId::ROOT),
    );
    app.selected = Some(Item::Dir(folder));

    // Act: r, then its messages applied as the loop would.
    press(&mut app, KeyCode::Char('r'));
    let gone = app.tree().expect("a tree").children(DirId::ROOT).all(|d| d != folder);
    let scanning = app.scanning();
    for m in sent.lock().expect("the messages").drain(..) {
        app.engine.apply(m);
    }

    // Assert: gone while it was scanned, back whole under a new id.
    let tree = app.tree().expect("a tree");
    let again = tree
        .children(DirId::ROOT)
        .find(|&d| tree.name(d) == name.as_slice())
        .expect("back");
    assert!(gone && scanning);
    assert_ne!(again, folder);
    assert_eq!(tree.totals(again), before);
    assert_eq!(tree.totals(DirId::ROOT), root_before);
    assert!(!app.scanning());
}

#[test]
fn r_on_the_top_folder_scans_everything_again_behind_the_tree_then_takes_its_place_where_you_were() {
    // Arrange: inside a folder at the top.
    let (engine, sim, ids) = crate::testing::scan(13, 2_000);
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: ids.into(),
        sent: std::sync::Arc::default(),
        focused: std::sync::Arc::default(),
    };
    let mut app = App::new(engine, Options::default()).with_rescanner(Box::new(rescanner));
    frame(&mut app);
    let tree = app.tree().expect("a tree");
    let folder = tree
        .children(DirId::ROOT)
        .max_by_key(|&d| tree.totals(d).items)
        .expect("a folder at the top");
    let (path, totals) = (tree.path(folder), tree.totals(DirId::ROOT));
    app.open(folder, None);

    // Act: r on the top folder; its scan ends, as the loop would find.
    app.rescan(DirId::ROOT);
    let behind = app.incoming.is_some();
    app.scan_finished();

    // Assert: the fresh tree took the old one's place, the view still in
    // the same folder.
    let tree = app.tree().expect("a tree");
    assert!(behind, "scanned behind the tree on screen");
    assert!(app.incoming.is_none());
    assert_eq!(tree.path(app.cwd), path);
    assert_eq!(tree.totals(DirId::ROOT), totals);
}

/// A real folder with a file three levels down, scanned, its watch fed by
/// the test: the interface over it, the watch's feed, and the file.
fn watched_on_disk(
    dir: &std::path::Path,
) -> (
    App,
    tss_watch::WatchFeed,
    std::path::PathBuf,
    std::sync::Arc<std::sync::Mutex<Vec<tss_scan::Message>>>,
) {
    let root = dir.join("home");
    let deep = root.join("a/b/c");
    std::fs::create_dir_all(&deep).expect("folders");
    std::fs::write(deep.join("f.bin"), vec![1u8; 1_000]).expect("a file");
    std::fs::write(root.join("top.bin"), vec![2u8; 1_000]).expect("a file");
    let (engine, ids) = crate::testing::on_disk(&root);
    let sent = std::sync::Arc::default();
    let rescanner = crate::testing::DiskRescanner {
        root: root.clone(),
        ids: ids.into(),
        sent: std::sync::Arc::clone(&sent),
    };
    let (watch, feed) = tss_watch::Watch::manual(&root, tss_watch::Reach::Whole);
    let app = App::new(engine, Options::default())
        .with_rescanner(Box::new(rescanner))
        .with_watch(watch);
    (app, feed, deep.join("f.bin"), sent)
}

/// Takes in what the watch has seen once it has stopped coming, and
/// applies what that scans, as the loop does.
fn settle_changes(app: &mut App, sent: &std::sync::Mutex<Vec<tss_scan::Message>>) {
    app.watch_tick();
    app.now += 1.0;
    app.watch_tick();
    for m in sent.lock().expect("the messages").drain(..) {
        app.scanning_engine().apply(m);
    }
    app.scan_finished();
}

#[test]
fn when_the_os_loses_track_of_changes_a_file_grown_deep_down_is_found_by_scanning_everything_again() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, feed, file, sent) = watched_on_disk(dir.path());
    let before = app.tree().expect("a tree").totals(DirId::ROOT).apparent;

    // Act: the file grows, and the OS says only that it lost track.
    std::fs::write(&file, vec![1u8; 100_000]).expect("grown");
    feed.send(tss_watch::Changes {
        rescan_all: true,
        ..tss_watch::Changes::default()
    });
    settle_changes(&mut app, &sent);

    // Assert
    let after = app.tree().expect("a tree").totals(DirId::ROOT).apparent;
    assert_eq!(after, before + 99_000);
    assert!(!app.scanning());
}

#[test]
fn catching_up_reads_what_changed_holds_off_changes_and_saving_until_the_replay_ends_then_saves_where_it_reached() {
    // Arrange: a snapshot's tree, up to date to cursor 10, catching up;
    // each save asked for kept.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (app, feed, _, sent) = watched_on_disk(dir.path());
    let saved = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let saves = std::rc::Rc::clone(&saved);
    let mut app = app
        .catching_up(0, 10, false)
        .on_finished(Box::new(move |_, settled| saves.borrow_mut().push(settled)));
    let before = app.tree().expect("a tree").totals(DirId::ROOT).apparent;
    let root = dir.path().join("home");

    // Act: a change the replay names, up to cursor 20.
    std::fs::write(root.join("top.bin"), vec![2u8; 5_000]).expect("grown");
    feed.send(tss_watch::Changes {
        dirs: [root.clone()].into(),
        cursor: Some(20),
        ..tss_watch::Changes::default()
    });
    settle_changes(&mut app, &sent);
    let midway = (app.catch_up(), app.mutating(), saved.borrow().len());
    // The replay ends at cursor 25.
    feed.send(tss_watch::Changes {
        history_done: true,
        cursor: Some(25),
        ..tss_watch::Changes::default()
    });
    settle_changes(&mut app, &sent);

    // Assert: read in, but not saved nor open to changes until caught up;
    // then saved as up to date to where the replay reached.
    let after = app.tree().expect("a tree").totals(DirId::ROOT).apparent;
    assert_eq!(after, before + 4_000);
    let (catching, mutating, saves_midway) = midway;
    assert!(catching.is_some_and(|c| c.folders == 1), "{catching:?}");
    assert!(mutating && saves_midway == 0);
    assert_eq!(app.catch_up(), None);
    assert!(!app.mutating());
    assert_eq!(
        saved.borrow().last(),
        Some(&Settled {
            quitting: false,
            cursor: Some(25)
        })
    );
}

#[test]
fn while_a_delete_dialog_asks_a_click_behind_it_does_nothing_and_a_change_on_disk_waits_for_it() {
    // Arrange: the dialog open on the top file.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (app, feed, _, sent) = watched_on_disk(dir.path());
    let mut app = app.with_changes(crate::delete::Changes {
        deleter: None,
        replacer: None,
        permanent: false,
    });
    frame(&mut app);
    let tree = app.tree().expect("a tree");
    let place = (0..tree.file_count(DirId::ROOT) as u32)
        .find(|&p| tree.file(DirId::ROOT, p).name.as_ref() == b"top.bin")
        .expect("top.bin");
    app.selected = Some(model::file_entry(DirId::ROOT, &tree.file(DirId::ROOT, place)).item);
    press(&mut app, KeyCode::Char('d'));
    frame(&mut app);
    let (asked, tab, before) = (
        app.overlay.clone(),
        app.tab,
        app.tree().expect("a tree").totals(DirId::ROOT),
    );
    let &(x, _, _) = app.regions.tabs.get(1).expect("a second tab");

    // Act: a click on the second tab, and the file grown on disk.
    app.handle(&Event::Mouse(crossterm::event::MouseEvent {
        kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: x + 1,
        row: 0,
        modifiers: KeyModifiers::NONE,
    }));
    std::fs::write(dir.path().join("home/top.bin"), vec![2u8; 50_000]).expect("grown");
    feed.send(tss_watch::Changes {
        dirs: [dir.path().join("home")].into(),
        ..tss_watch::Changes::default()
    });
    settle_changes(&mut app, &sent);
    let held = app.tree().expect("a tree").totals(DirId::ROOT);
    press(&mut app, KeyCode::Esc);
    settle_changes(&mut app, &sent);

    // Assert: the dialog and the tab as they were, the tree too until the
    // dialog closed; then the change came in.
    assert!(matches!(asked, Some(Overlay::Delete { .. })));
    assert_eq!(app.tab, tab);
    assert_eq!(held, before);
    let after = app.tree().expect("a tree").totals(DirId::ROOT);
    assert_eq!(after.apparent, before.apparent + 49_000);
}

#[test]
fn a_folder_whose_subfolders_the_os_lost_track_of_is_read_again_whole() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, feed, file, sent) = watched_on_disk(dir.path());
    let before = app.tree().expect("a tree").totals(DirId::ROOT).apparent;
    let a = dir.path().join("home/a");

    // Act: the file three levels down grows; the OS names only `a`, as
    // macOS does when it can't say which folder below changed.
    std::fs::write(&file, vec![1u8; 50_000]).expect("grown");
    feed.send(tss_watch::Changes {
        subtrees: [a].into(),
        ..tss_watch::Changes::default()
    });
    settle_changes(&mut app, &sent);

    // Assert
    let after = app.tree().expect("a tree").totals(DirId::ROOT).apparent;
    assert_eq!(after, before + 49_000);
    assert!(!app.scanning());
}

/// An engine holding a scan of the real folder `root`.
fn real_scan(root: &std::path::Path) -> tss_engine::Engine {
    let scan = tss_scan::Scan::new(
        tss_scan::portable::Portable,
        root.to_owned(),
        tss_scan::ScanOptions::default(),
    );
    let mut engine = tss_engine::Engine::new(&tss_scan::names::to_bytes(root.as_os_str()), tss_engine::Keep::Tree);
    tss_sim::run_scan(&scan, 1, 1, |m| engine.apply(m));
    assert!(engine.is_finished());
    engine
}

#[test]
fn d_and_y_move_the_marked_file_and_folder_to_the_trash_and_the_tree_is_left_as_a_new_scan_sees_it() {
    // Arrange: a real folder, a stand-in Trash beside it.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(root.join("folder/inner")).expect("folders");
    std::fs::write(root.join("a.bin"), vec![1u8; 20_000]).expect("a file");
    std::fs::write(root.join("keep.bin"), vec![2u8; 9_000]).expect("a file");
    std::fs::write(root.join("folder/inner/x"), vec![3u8; 7_000]).expect("a file");
    // All of it an hour old, so deleting makes the folder newer than
    // anything the scan saw, whatever second the test runs in.
    let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3_600);
    for p in ["a.bin", "keep.bin", "folder/inner/x", "folder/inner", "folder", ""] {
        std::fs::File::open(root.join(p))
            .and_then(|f| f.set_modified(hour_ago))
            .expect("an hour back");
    }
    let deleter = tss_delete::Deleter::new(
        tss_delete::Mode::Folder(dir.path().join("trash")),
        tss_delete::Protect::new(None, &root, &[]),
        tss_delete::Journal::at(dir.path().join("journal.jsonl")),
    );
    let mut app = App::new(
        real_scan(&root),
        Options {
            tab: Tab::Ncdu,
            ..Options::default()
        },
    )
    .with_changes(crate::delete::Changes {
        deleter: Some(std::sync::Arc::new(deleter)),
        replacer: None,
        permanent: false,
    });
    frame(&mut app);
    let tree = app.tree().expect("a tree");
    let folder = tree.children(DirId::ROOT).next().expect("the folder");
    app.marks.insert(Item::file(DirId::ROOT, b"a.bin"));
    app.marks.insert(Item::Dir(folder));

    // Act
    press(&mut app, KeyCode::Char('d'));
    let dialog = text(&frame(&mut app));
    press(&mut app, KeyCode::Char('y'));
    let start = std::time::Instant::now();
    while crate::delete::poll(&mut app) && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // Assert: on disk, in the Trash; in the tree, gone, every total as a
    // fresh scan of what is left has it.
    assert!(dialog.contains("Move 2 items"), "{dialog}");
    assert!(!root.join("a.bin").exists() && !root.join("folder").exists());
    assert!(dir.path().join("trash/a.bin").exists() && dir.path().join("trash/folder/inner/x").exists());
    let tree = app.tree().expect("a tree");
    let fresh = real_scan(&root);
    assert_eq!(
        tree.totals(DirId::ROOT),
        fresh.tree().expect("a tree").totals(DirId::ROOT)
    );
    assert_eq!(tree.children(DirId::ROOT).count(), 0);
    assert!(app.marks.is_empty());
    assert!(
        app.message().is_some_and(|m| m.starts_with("moved 2 items")),
        "{:?}",
        app.message()
    );
}

#[test]
fn read_only_refuses_to_delete_and_says_so() {
    // Arrange
    let mut app = app(Options {
        read_only: true,
        ..Options::default()
    });
    frame(&mut app);

    // Act
    press(&mut app, KeyCode::Char('d'));

    // Assert
    assert_eq!(app.overlay, None);
    assert_eq!(app.message(), Some(app.words.delete.read_only));
}

/// The commonest extension among the tree's files, upper-cased, so a
/// pattern made of it keeps a fair share and checks that case doesn't
/// matter.
fn common_extension(tree: &Tree) -> String {
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut stack = vec![DirId::ROOT];
    while let Some(d) = stack.pop() {
        stack.extend(tree.children(d));
        for f in tree.files(d) {
            let name = String::from_utf8_lossy(&f.name);
            if let Some((_, ext)) = name.rsplit_once('.')
                && !ext.is_empty()
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
            {
                *counts.entry(ext.to_ascii_lowercase()).or_default() += 1;
            }
        }
    }
    let (ext, _) = counts
        .into_iter()
        .max_by_key(|&(ref e, n)| (n, e.clone()))
        .expect("some extension");
    ext.to_ascii_uppercase()
}

/// Bytes on disk below `dir` of files whose names end in `.ext`, whatever
/// the case, worked out from the tree file by file.
fn ending_in(tree: &Tree, dir: DirId, ext: &str) -> u64 {
    let suffix = format!(".{}", ext.to_ascii_lowercase());
    let mut stack = vec![dir];
    let mut sum = 0;
    while let Some(d) = stack.pop() {
        stack.extend(tree.children(d));
        sum += tree
            .files(d)
            .iter()
            .filter(|f| String::from_utf8_lossy(&f.name).to_ascii_lowercase().ends_with(&suffix))
            .map(|f| f.allocated)
            .sum::<u64>();
    }
    sum
}

fn type_text(app: &mut App, s: &str) {
    for c in s.chars() {
        press(app, KeyCode::Char(c));
    }
}

#[test]
fn a_pattern_typed_in_the_filter_shows_only_what_it_keeps_on_both_tabs_and_in_the_breadcrumb() {
    // Arrange
    let mut app = app(Options {
        tab: Tab::Ncdu,
        ..Options::default()
    });
    frame(&mut app);
    let ext = common_extension(app.tree().expect("a tree"));
    let pattern = format!("*.{ext}");

    // Act: f, down to Include, type the pattern, close.
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Down);
    type_text(&mut app, &pattern);
    press(&mut app, KeyCode::Esc);
    let list = frame(&mut app);
    press(&mut app, KeyCode::Char('1'));
    frame(&mut app);

    // Assert: the filter holds, and every number shown is the files it
    // keeps, counted here file by file.
    let tree = app.tree().expect("a tree");
    let want = ending_in(tree, DirId::ROOT, &ext);
    assert!(want > 0 && want < tree.totals(DirId::ROOT).allocated, "a fair test");
    assert_eq!(app.filter.conditions().include, pattern);
    assert_eq!(app.overlay, None);
    let view = app.view().expect("a tree");
    let rows = app.list.rows(view, DirId::ROOT, 1e9);
    assert!(!rows.is_empty());
    for r in rows.iter() {
        let e = r.entry(view);
        match r {
            Row::Dir(d) => assert_eq!(e.allocated, ending_in(tree, *d, &ext), "{:?}", e.name),
            Row::File { .. } => assert!(
                String::from_utf8_lossy(&e.name)
                    .to_ascii_uppercase()
                    .ends_with(&format!(".{ext}")),
                "{:?} shows",
                e.name
            ),
        }
    }
    let crumb: String = (0..AREA.width).map(|x| list[(x, 1)].symbol()).collect();
    assert!(crumb.contains(&format!("filter: {pattern}")), "{crumb}");
    assert!(crumb.contains(&crate::text::size(want)), "{crumb}");
    assert_eq!(app.tab, Tab::Tree);
    for t in app.map.tiles() {
        match t.node() {
            Some(Item::File { dir, name }) => {
                let f = tree
                    .files(dir)
                    .into_iter()
                    .find(|f| crate::model::name_hash(&f.name) == name);
                let f = f.expect("a file of the tree");
                assert!(
                    String::from_utf8_lossy(&f.name)
                        .to_ascii_uppercase()
                        .ends_with(&format!(".{ext}"))
                );
            }
            Some(Item::Dir(d)) => assert!(ending_in(tree, d, &ext) > 0, "an empty folder on the map"),
            None => {}
        }
    }
}

#[test]
fn the_type_steps_with_the_arrows_backspace_sets_it_back_and_the_tab_keys_switch_tabs() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);

    // Act
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Right);
    let first = app.filter.conditions().class;
    press(&mut app, KeyCode::Right);
    let second = app.filter.conditions().class;
    press(&mut app, KeyCode::Char('2'));
    let tab = app.tab;
    press(&mut app, KeyCode::Backspace);
    let cleared = app.filter.conditions().class;
    press(&mut app, KeyCode::Left);
    let still = app.filter.conditions().class;
    press(&mut app, KeyCode::Char('q'));

    // Assert
    assert_eq!((first, second), (Some(FileClass::Video), Some(FileClass::Image)));
    assert_eq!(tab, Tab::Ncdu, "the drawer lets the tab keys through");
    assert_eq!((cleared, still), (None, None));
    assert_eq!(app.overlay, None);
    assert!(app.filter.filtered().is_none(), "nothing set, nothing filtered");
}

#[test]
fn on_a_typed_row_letters_and_digits_are_typed_and_not_taken_as_keys() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);

    // Act
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    type_text(&mut app, "q2f j");
    press(&mut app, KeyCode::Backspace);

    // Assert
    assert_eq!(app.filter.conditions().exclude, "q2f ");
    assert_eq!(
        (app.tab, app.overlay.clone()),
        (Tab::Tree, Some(Overlay::Filter { row: 2 }))
    );
}

#[test]
fn a_pattern_that_doesnt_compile_is_drawn_as_an_error_and_left_out_until_it_does() {
    // Arrange
    let mut app = app(Options {
        tab: Tab::Ncdu,
        ..Options::default()
    });
    frame(&mut app);
    let everything = app.list.rows(app.view().expect("a tree"), DirId::ROOT, 1e9).len();

    // Act
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Down);
    type_text(&mut app, "[ab");
    let half = frame(&mut app);
    let while_bad = app.list.rows(app.view().expect("a tree"), DirId::ROOT, 1e9).len();
    type_text(&mut app, "c]*");

    // Assert: half typed, it filters nothing and shows in the error colour.
    assert!(app.filter.filtered().is_some());
    assert_eq!(while_bad, everything);
    let error = app.theme.error.to_color();
    let red =
        (0..AREA.height).any(|y| (0..AREA.width).any(|x| half[(x, y)].symbol() == "[" && half[(x, y)].fg == error));
    assert!(red, "the bad pattern isn't drawn as an error");
}

#[test]
fn a_chosen_file_the_filter_hides_gives_way_to_the_folder_above_it() {
    // Arrange: a file deep down chosen.
    let mut app = app(Options::default());
    frame(&mut app);
    let tree = app.tree().expect("a tree");
    let (dir, name) = std::iter::successors(Some(vec![DirId::ROOT]), |level| {
        let next: Vec<DirId> = level.iter().flat_map(|&d| tree.children(d)).collect();
        (!next.is_empty()).then_some(next)
    })
    .flatten()
    .filter(|&d| tree.parent(d).is_some())
    .find_map(|d| tree.files(d).first().map(|f| (d, f.name.to_vec())))
    .expect("a file below the top");
    app.selected = Some(Item::file(dir, &name));

    // Act: a type the file isn't.
    let mut c = tss_filter::Filter::default();
    let class = FileClass::from_name(&name);
    c.class = FileClass::FILES
        .into_iter()
        .find(|&k| k != class && k != FileClass::Other);
    app.set_filter(c);

    // Assert: the nearest folder above that still shows, or none.
    let view = app.view().expect("a tree");
    match app.selected {
        Some(Item::Dir(d)) => {
            assert!(view.shows(Item::Dir(d)));
            assert!(app.tree().expect("a tree").is_within(dir, d));
        }
        None => {}
        other => panic!("{other:?} still chosen"),
    }
}

#[test]
fn with_a_filter_on_deleting_a_folder_warns_that_it_holds_files_the_filter_hides() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(root.join("folder")).expect("a folder");
    std::fs::write(root.join("folder/shown.bin"), vec![1u8; 9_000]).expect("a file");
    std::fs::write(root.join("folder/hidden.txt"), vec![2u8; 9_000]).expect("a file");
    let deleter = tss_delete::Deleter::new(
        tss_delete::Mode::Folder(dir.path().join("trash")),
        tss_delete::Protect::new(None, &root, &[]),
        tss_delete::Journal::at(dir.path().join("journal.jsonl")),
    );
    let mut app = App::new(
        real_scan(&root),
        Options {
            tab: Tab::Ncdu,
            filter: tss_filter::Filter {
                include: "*.bin".into(),
                ..tss_filter::Filter::default()
            },
            ..Options::default()
        },
    )
    .with_changes(crate::delete::Changes {
        deleter: Some(std::sync::Arc::new(deleter)),
        replacer: None,
        permanent: false,
    });
    frame(&mut app);
    let folder = app
        .tree()
        .and_then(|t| t.children(DirId::ROOT).next())
        .expect("the folder");
    app.selected = Some(Item::Dir(folder));

    // Act
    press(&mut app, KeyCode::Char('d'));
    let dialog = text(&frame(&mut app));
    press(&mut app, KeyCode::Esc);

    // Assert
    assert!(dialog.contains("A filter is on"), "{dialog}");
    assert!(root.join("folder/hidden.txt").exists());
}

#[test]
fn two_seconds_after_the_last_change_no_frame_is_due() {
    // Arrange: a finished scan, a change that animates, and a message.
    let mut app = app(Options::default());
    frame(&mut app);
    press(&mut app, KeyCode::Char('+'));
    app.say("something");
    let animating = app.next_frame_in().is_some();

    // Act: the virtual clock moves on, each pass ticking and drawing a
    // frame as the loop would.
    app.now += 2.0;
    app.tick();
    frame(&mut app);
    app.now += MESSAGE_SECS;
    app.tick();
    frame(&mut app);

    // Assert
    assert!(animating, "the change animates at first");
    assert!(!app.dirty, "nothing changed since the last frame");
    assert_eq!(app.next_frame_in(), None, "an idle interface draws nothing");
}

#[test]
fn r_in_the_errors_scans_the_chosen_folder_again() {
    // Arrange
    let (engine, sim, ids) = crate::testing::scan(11, 4_000);
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: ids.into(),
        sent: std::sync::Arc::clone(&sent),
        focused: std::sync::Arc::default(),
    };
    let mut app = App::new(engine, Options::default()).with_rescanner(Box::new(rescanner));
    frame(&mut app);
    press(&mut app, KeyCode::Char('!'));
    let before = crate::errors::problems(&app);
    let chosen = before[0].clone();

    // Act: r, then the scan's messages applied as the loop would.
    press(&mut app, KeyCode::Char('r'));
    let messages = sent.lock().expect("the messages").drain(..).collect::<Vec<_>>();
    for m in messages.iter().cloned() {
        app.engine.apply(m);
    }
    let after = crate::errors::problems(&app);

    // Assert: read again under a new id, still unreadable, still listed,
    // and the overlay still open.
    assert!(!messages.is_empty(), "nothing was scanned again");
    let again = after.iter().find(|p| p.path == chosen.path).expect("listed again");
    assert_ne!(again.dir, chosen.dir);
    assert_eq!(after.len(), before.len());
    assert!(matches!(app.overlay, Some(Overlay::Errors { .. })));
}

#[test]
fn a_folder_the_scan_gave_up_on_is_listed_as_timed_out_and_the_count_opens_the_errors() {
    // Arrange: a real threaded scan of a generated tree with a folder whose
    // opening never returns.
    use std::sync::Arc;
    let sim = Arc::new(tss_sim::generate(&tss_sim::Shape::new(3, 3_000)));
    let stuck = sim
        .ids()
        .find(|&id| {
            sim.entry(id).parent == Some(tss_sim::EntryId::ROOT)
                && matches!(&sim.entry(id).kind, tss_sim::Kind::Dir(d) if !d.unreadable)
        })
        .expect("a folder at the top");
    let mut faults = tss_sim::memfs::Faults::default();
    faults.set(stuck, tss_sim::memfs::Fault::HangOnOpen);
    let fs = tss_sim::memfs::MemFs::with_faults(Arc::clone(&sim), faults);
    let scan = Arc::new(tss_scan::Scan::new(
        fs,
        std::path::PathBuf::from("/"),
        tss_scan::ScanOptions::default(),
    ));
    let (send, receive) = tss_scan::queue::bounded(1_024);
    tss_scan::start(scan, 2, std::time::Duration::from_millis(200), send).expect("threads");
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut engine = tss_engine::Engine::new(b"home", tss_engine::Keep::Tree);
        engine.run(&receive, std::time::Duration::from_secs(1), |_| {});
        let _ = done.send(engine);
    });
    let engine = finished
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the scan ends");
    let mut app = App::new(engine, Options::default());
    let screen = frame(&mut app);
    let (a, b, y) = app.regions.unreadable.expect("the count on the status bar");

    // Act
    app.handle(&Event::Mouse(crossterm::event::MouseEvent {
        kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: (a + b) / 2,
        row: y,
        modifiers: KeyModifiers::NONE,
    }));
    let overlay = text(&frame(&mut app));

    // Assert
    let name = String::from_utf8_lossy(&sim.entry(stuck).name).into_owned();
    let timed_out: Vec<_> = crate::errors::problems(&app)
        .into_iter()
        .filter(|p| p.group == crate::errors::Group::TimedOut)
        .collect();
    assert_eq!(timed_out.len(), 1, "{:?}", crate::errors::problems(&app));
    assert!(timed_out[0].path.ends_with(&name) && timed_out[0].detail.contains("no answer"));
    assert!(text(&screen).contains("unreadable"));
    assert!(matches!(app.overlay, Some(Overlay::Errors { .. })));
    assert!(overlay.contains("Timed out"), "{overlay}");
}

#[test]
fn opening_a_folder_still_being_scanned_puts_it_and_whats_unread_below_it_first() {
    // Arrange: a scan a third of the way through.
    use std::sync::{Arc, Mutex};
    let sim = Arc::new(tss_sim::generate(&tss_sim::Shape::new(4, 6_000)));
    let scan = tss_scan::Scan::new(
        tss_sim::memfs::MemFs::new(Arc::clone(&sim)),
        std::path::PathBuf::from("/"),
        tss_scan::ScanOptions::default(),
    );
    let mut messages = Vec::new();
    tss_sim::run_scan(&scan, 2, 4, |m| messages.push(m));
    let mut engine = tss_engine::Engine::new(b"home", tss_engine::Keep::Tree);
    let third = messages.len() / 3;
    for m in messages.into_iter().take(third) {
        engine.apply(m);
    }
    let focused = Arc::new(Mutex::new(Vec::new()));
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: scan.ids().into(),
        sent: Arc::default(),
        focused: Arc::clone(&focused),
    };
    let mut app = App::new(engine, Options::default()).with_rescanner(Box::new(rescanner));
    frame(&mut app);
    let tree = app.tree().expect("a tree");
    let busy = tree
        .children(DirId::ROOT)
        .filter(|&d| tree.flags(d).contains(tss_tree::DirFlags::SCANNING))
        .max_by_key(|&d| tree.totals(d).items)
        .expect("a folder at the top still being scanned");

    // Act
    app.open(busy, None);
    app.open(busy, None);

    // Assert: one focus, on folders not yet listed, all at or below it.
    let asked = focused.lock().expect("the focuses").clone();
    assert_eq!(asked.len(), 1, "opening the folder on screen again asks nothing");
    let tree = app.tree().expect("a tree");
    assert!(!asked[0].is_empty());
    for &d in &asked[0] {
        assert!(tree.is_within(d, busy), "{d:?} isn't below the folder opened");
        assert!(!tree.flags(d).contains(tss_tree::DirFlags::LISTED), "{d:?} was listed");
    }
}

#[test]
fn a_mark_on_a_file_stays_on_it_through_its_folder_closing_a_filter_change_and_a_rescan() {
    // Arrange: a scan stopped while some folder below the top holds files
    // and is still being listed.
    use std::sync::{Arc, Mutex};
    let sim = Arc::new(tss_sim::generate(&tss_sim::Shape::new(6, 6_000)));
    let scan = tss_scan::Scan::new(
        tss_sim::memfs::MemFs::new(Arc::clone(&sim)),
        std::path::PathBuf::from("/"),
        tss_scan::ScanOptions::default(),
    );
    let mut messages = Vec::new();
    tss_sim::run_scan(&scan, 2, 6, |m| messages.push(m));
    let mut engine = tss_engine::Engine::new(b"home", tss_engine::Keep::Tree);
    let mut rest = messages.into_iter();
    let listing = loop {
        let m = rest.next().expect("a folder being listed");
        engine.apply(m);
        let tree = engine.tree().expect("a tree");
        let open = tree
            .children(DirId::ROOT)
            .find(|&d| !tree.flags(d).contains(tss_tree::DirFlags::LISTED) && tree.file_count(d) > 3);
        if let Some(d) = open {
            break d;
        }
    };
    let sent = Arc::new(Mutex::new(Vec::new()));
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: scan.ids().into(),
        sent: Arc::clone(&sent),
        focused: Arc::default(),
    };
    let mut app = App::new(engine, Options::default()).with_rescanner(Box::new(rescanner));
    let tree = app.tree().expect("a tree");
    let (folder, name) = (tree.name(listing).to_vec(), tree.file(listing, 1).name.to_vec());
    let marked = Item::file(listing, &name);
    app.marks.insert(marked);
    // Where the mark leads, by name, if to something in the tree.
    let leads_to = |app: &App| -> Vec<(Vec<u8>, Vec<u8>)> {
        let tree = app.tree().expect("a tree");
        app.marks
            .iter()
            .filter(|m| tree.is_within(m.folder(), DirId::ROOT))
            .filter_map(|&m| {
                let e = model::entry(tree, m)?;
                Some((tree.name(m.folder()).to_vec(), e.name.to_vec()))
            })
            .collect()
    };

    // Act and assert: the folder closes, its files sorted anew.
    for m in rest {
        app.engine.apply(m);
    }
    assert!(!app.scanning());
    assert_eq!(
        leads_to(&app),
        [(folder.clone(), name.clone())],
        "after the folder closed"
    );

    // A filter on and off.
    app.set_filter(tss_filter::Filter {
        include: "*.nothing-has-this".into(),
        ..tss_filter::Filter::default()
    });
    app.set_filter(tss_filter::Filter::default());
    assert_eq!(leads_to(&app), [(folder.clone(), name.clone())], "after a filter");

    // The folder scanned again: it comes back under a new id.
    app.rescan(listing);
    for m in sent.lock().expect("the messages").drain(..) {
        app.engine.apply(m);
    }
    frame(&mut app);
    assert!(!app.scanning());
    assert_eq!(leads_to(&app), [(folder, name)], "after a rescan");
}

#[test]
fn with_one_tab_shown_the_bar_holds_it_alone_and_the_number_keys_do_nothing() {
    // Arrange
    let mut app = app(Options {
        show_only: Some(Tab::Ncdu),
        ..Options::default()
    });

    // Act
    let bar: String = {
        let buf = frame(&mut app);
        (0..AREA.width).map(|x| buf[(x, 0)].symbol().to_owned()).collect()
    };
    press(&mut app, KeyCode::Char('1'));
    press(&mut app, KeyCode::Char('2'));

    // Assert
    assert_eq!(app.tabs(), [Tab::Ncdu]);
    assert_eq!(app.tab, Tab::Ncdu);
    assert!(
        bar.contains("1 ncdu") && !bar.contains("Tree") && !bar.contains("Duplicates"),
        "{bar}"
    );
}

#[test]
fn with_the_tree_alone_the_options_dont_offer_mode() {
    // Arrange
    let shown = |show_only| {
        options::Choice::shown(&app(Options {
            show_only,
            ..Options::default()
        }))
    };

    // Act
    let (alone, all) = (shown(Some(Tab::Tree)), shown(None));

    // Assert
    assert!(!alone.contains(&options::Choice::Mode));
    assert!(all.contains(&options::Choice::Mode));
}

#[test]
fn an_animation_draws_at_most_the_frames_a_second_asked_for() {
    // Arrange
    let mut app = app(Options {
        fps: 24,
        ..Options::default()
    });
    frame(&mut app);

    // Act: a change that morphs the map.
    press(&mut app, KeyCode::Char('+'));

    // Assert
    assert_eq!(app.next_frame_in(), Some(1.0 / 24.0));
}

#[test]
fn when_the_scan_ends_the_list_is_sorted_at_once_whenever_it_was_last() {
    // Arrange: the list sorted part way through a scan.
    let sim = std::sync::Arc::new(tss_sim::generate(&tss_sim::Shape::new(8, 6_000)));
    let scan = tss_scan::Scan::new(
        tss_sim::memfs::MemFs::new(sim),
        std::path::PathBuf::from("/"),
        tss_scan::ScanOptions::default(),
    );
    let mut messages = Vec::new();
    tss_sim::run_scan(&scan, 2, 8, |m| messages.push(m));
    let mut engine = tss_engine::Engine::new(b"home", tss_engine::Keep::Tree);
    let mut rest = messages.into_iter();
    for m in rest.by_ref().take(40) {
        engine.apply(m);
    }
    let mut app = App::new(
        engine,
        Options {
            tab: Tab::Ncdu,
            ..Options::default()
        },
    );
    frame(&mut app);

    // Act: the rest of the scan within the list's half second.
    for m in rest {
        app.engine.apply(m);
    }
    app.now += 0.1;
    frame(&mut app);

    // Assert
    assert!(!app.scanning());
    let view = app.view().expect("a tree");
    let sizes: Vec<u64> = app
        .list
        .rows(view, DirId::ROOT, app.now)
        .iter()
        .map(|r| r.entry(view).allocated)
        .collect();
    assert!(sizes.windows(2).all(|w| w[0] >= w[1]), "not largest first: {sizes:?}");
}

#[test]
fn filtered_a_folded_folder_is_still_listed_its_size_unknown() {
    // Arrange: the biggest folder at the top folded, as the memory limit
    // folds one, and a filter on that keeps something elsewhere.
    let tss_engine::Kept::Tree(mut tree) = scanned(7, 3_000).finish().expect("finished").kept else {
        unreachable!("kept the tree")
    };
    let big = tree
        .children(DirId::ROOT)
        .max_by_key(|&d| tree.totals(d).allocated)
        .expect("a folder at the top");
    assert!(tree.fold(big));
    let name = String::from_utf8_lossy(tree.name(big)).into_owned();
    let ext = common_extension(&tree);
    let mut app = App::new(
        tss_engine::Engine::loaded(b"home", *tree),
        Options {
            tab: Tab::Ncdu,
            ..Options::default()
        },
    );

    // Act
    app.set_filter(tss_filter::Filter {
        include: format!("*.{ext}"),
        ..tss_filter::Filter::default()
    });
    let buf = frame(&mut app);

    // Assert: its row is there, its size `?`: what the filter keeps inside
    // it can't be known until it is opened, which scans it again.
    let row = (0..AREA.height)
        .map(|y| (0..AREA.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .find(|line| line.contains(&name))
        .unwrap_or_else(|| panic!("no row for {name}:\n{}", text(&buf)));
    assert!(row.trim_start().starts_with("? "), "{row}");
}

#[test]
fn the_status_bar_shows_the_memory_in_use_and_says_when_a_scan_went_over_its_limit() {
    // Arrange: one scan with no limit, one within far less than its tree
    // takes, so even folding everything it can leaves it over.
    let sim = std::sync::Arc::new(tss_sim::generate(&tss_sim::Shape::new(3, 3_000)));
    let scanned_within = |limit: Option<u64>| {
        let scan = tss_scan::Scan::new(
            tss_sim::memfs::MemFs::new(std::sync::Arc::clone(&sim)),
            std::path::PathBuf::from("/"),
            tss_scan::ScanOptions::default(),
        );
        let mut engine = tss_engine::Engine::new(b"home", tss_engine::Keep::Tree).with_limit(limit);
        tss_sim::run_scan(&scan, 2, 3, |m| engine.apply(m));
        App::new(engine, Options::default())
    };
    let (mut free, mut tight) = (scanned_within(None), scanned_within(Some(1_000)));

    // Act
    let (free, tight) = (text(&frame(&mut free)), text(&frame(&mut tight)));

    // Assert
    let memory = STRINGS.status.memory.split_once("{size}").expect("a size").1;
    assert!(free.contains(memory) && tight.contains(memory), "{free}");
    assert!(!free.contains(STRINGS.status.over_limit));
    assert!(tight.contains(STRINGS.status.over_limit), "{tight}");
}

#[test]
fn tree_tab_has_no_marks_esc_zooms_out_x_clears_filter_and_tab_bar_drops_summary() {
    // Arrange
    let mut app = app(Options::default());
    let first_screen = text(&frame(&mut app));

    // §1.3: "disk usage" / "squarified" summary is gone from the tab bar.
    let bar: String = {
        let buf = frame(&mut app);
        (0..AREA.width).map(|x| buf[(x, 0)].symbol().to_owned()).collect()
    };
    assert!(
        !bar.contains("disk usage") && !bar.contains("squarified"),
        "tab bar must not show disk usage / squarified: {bar}"
    );
    let _ = first_screen;

    // §1.1: Space does nothing on Tree tab.
    assert!(app.selected.is_some());
    press(&mut app, KeyCode::Char(' '));
    assert!(app.marks.is_empty(), "Space must not mark anything on the Tree tab");

    // §1.1: Esc zooms out on Tree tab, and at top folder does nothing (stays at root).
    let folder = app
        .map
        .tiles()
        .iter()
        .find_map(|t| match t.node() {
            Some(Item::Dir(d)) if t.depth == 1 => Some(d),
            _ => None,
        })
        .expect("folder on map");
    app.selected = Some(Item::Dir(folder));
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.cwd, folder);
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.cwd, DirId::ROOT, "Esc on Tree tab must go up a level");
    // With an overlay open, Esc closes ONLY the overlay (stays inside folder).
    app.open(folder, None);
    frame(&mut app);
    press(&mut app, KeyCode::Char('?'));
    assert!(app.overlay.is_some());
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.overlay, None);
    assert_eq!(app.cwd, folder, "Esc with overlay open must only close overlay");
    press(&mut app, KeyCode::Esc); // back to ROOT
    assert_eq!(app.cwd, DirId::ROOT);

    // §1.1: Marks made on ncdu tab do NOT affect d/y on Tree tab; ncdu Esc still clears marks.
    press(&mut app, KeyCode::Char('2')); // ncdu
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char(' '));
    assert_eq!(app.marks.len(), 2);
    press(&mut app, KeyCode::Char('1')); // Tree
    assert_eq!(
        app.acted_on().len(),
        1,
        "Tree tab must act only on selected item, not ncdu marks"
    );
    press(&mut app, KeyCode::Char('2')); // ncdu
    press(&mut app, KeyCode::Esc);
    assert!(app.marks.is_empty(), "Esc on ncdu tab must still clear marks");

    // §1.2: x clears all filter conditions, except on Include/Exclude where x is typed.
    app.set_filter(tss_filter::Filter {
        include: "*.rs".into(),
        larger_than: 1 << 20,
        ..tss_filter::Filter::default()
    });
    assert!(app.filter.conditions().is_active());
    press(&mut app, KeyCode::Char('x'));
    assert!(!app.filter.conditions().is_active(), "x must clear the filter");
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Down); // Include row
    press(&mut app, KeyCode::Char('x'));
    assert_eq!(app.filter.conditions().include, "x", "x on Include row must be typed");
    press(&mut app, KeyCode::Esc);
}

#[test]
fn batched_delete_confirm_before_draw_and_ncdu_rapid_delete_and_help_end_down_are_safe() {
    // Arrange: real folder with 3 files so we can test rapid delete + batched d,y.
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("dir");
    for name in ["a.bin", "b.bin", "c.bin"] {
        std::fs::write(root.join(name), vec![1u8; 8192]).expect("file");
    }
    let deleter = tss_delete::Deleter::new(
        tss_delete::Mode::Folder(dir.path().join("trash")),
        tss_delete::Protect::new(None, &root, &[]),
        tss_delete::Journal::at(dir.path().join("journal.jsonl")),
    );
    let mut app = App::new(
        real_scan(&root),
        Options {
            tab: Tab::Ncdu,
            ..Options::default()
        },
    )
    .with_changes(crate::delete::Changes {
        deleter: Some(std::sync::Arc::new(deleter)),
        replacer: None,
        permanent: false,
    });
    frame(&mut app);

    // Case 1 (Review #4): batched d then y WITHOUT a draw frame in between must NOT start deleting!
    app.handle(&Event::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE)));
    app.handle(&Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    assert!(
        app.deleting.is_none(),
        "batched d,y without draw must not confirm deletion"
    );
    assert!(matches!(app.overlay, Some(Overlay::Delete { .. })));
    press(&mut app, KeyCode::Esc);

    // Case 2 (Crit #10): deleting 2 files within 0.1s (< RESORT_SECS) must not panic in ncdu::draw.
    assert!(app.engine.forget_files(DirId::ROOT, &[0]));
    app.now += 0.05;
    frame(&mut app);
    assert!(app.engine.forget_files(DirId::ROOT, &[0]));
    app.now += 0.05;
    frame(&mut app);

    // Case 3: Help End + Down must not overflow/panic, and Up must move back immediately.
    press(&mut app, KeyCode::Char('?'));
    press(&mut app, KeyCode::End);
    press(&mut app, KeyCode::Down);
    let at_end = app.overlay.clone();
    press(&mut app, KeyCode::Up);
    assert_ne!(app.overlay, at_end, "Up after End in Help must scroll immediately");
    press(&mut app, KeyCode::Esc);

    // Case 4: ui::put must strip raw ESC sequences defensively.
    let mut buf = Buffer::empty(Rect::new(0, 0, 20, 1));
    crate::ui::put(
        &mut buf,
        0,
        0,
        "ok\x1b]52;c;YQ==\x07!",
        20,
        crate::ui::Ink::new(app.theme.text, app.theme.bg),
    );
    let rendered = text(&buf);
    assert!(!rendered.contains('\x1b') && !rendered.contains('\x07'), "{rendered:?}");
}
