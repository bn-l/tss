//! Nothing tss says is cut off with no way to read it: what a window can't
//! hold scrolls, an arrow saying there is more, and a line cut short ends in
//! `…`. Read off the screen, in windows of every size, as a user would.

use crossterm::event::{Event, KeyCode, KeyModifiers, MouseEvent, MouseEventKind};
use proptest::prelude::*;
use ratatui::buffer::Buffer;
use tss_scan::DirId;
use tss_strings::STRINGS;

use super::*;
use crate::delete::{Asking, Changes};
use crate::testing::{
    boxed, boxes, frame, into_trash, key, on_disk, scanned, screen_rows, squashed, unshown, until, window,
};

/// The interface over a folder in `dir` holding `names`, each a small file.
fn over(dir: &tempfile::TempDir, names: &[String]) -> App {
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    for name in names {
        std::fs::write(root.join(name), vec![7u8; 5_000]).expect("a file");
    }
    let mut app = App::new(on_disk(&root).0, Options::default());
    frame(&mut app);
    app
}

/// Deleting that only changes what is in memory, as in --demo.
fn in_memory() -> Changes {
    Changes {
        deleter: None,
        replacer: None,
        between: None,
    }
}

fn wheel(app: &mut App, down: bool, column: u16, row: u16) {
    app.handle(&Event::Mouse(MouseEvent {
        kind: if down {
            MouseEventKind::ScrollDown
        } else {
            MouseEventKind::ScrollUp
        },
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }));
}

/// Whether an arrow on screen says there is more above, and below.
fn arrows(buf: &Buffer) -> (bool, bool) {
    let screen = screen_rows(buf).concat();
    (screen.contains('▲'), screen.contains('▼'))
}

/// Thirteen notes such as the Smart tab leaves items out with.
fn left_out() -> Vec<String> {
    (0..13)
        .map(|i| {
            format!(
                "/Users/me/Library/Developer/Xcode/DerivedData/a-project-with-quite-a-long-name-{i}-cobinbqamvyxyzefghijkl \
                 is left out: Xcode is running"
            )
        })
        .collect()
}

#[test]
fn a_dialog_with_more_to_say_than_the_window_holds_scrolls_by_the_arrows_or_j_and_k_and_is_answered_there() {
    // Arrange: as reported: two items to delete for good, thirteen left out.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let names = ["a.bin".to_owned(), "b.bin".to_owned()];
    let mut app = into_trash(over(&dir, &names), dir.path());
    let items: Vec<Item> = names.iter().map(|n| Item::file(DirId::ROOT, n.as_bytes())).collect();
    let notes = left_out();
    let title = STRINGS.delete.title_permanent;
    let ask = |app: &mut App| {
        crate::delete::ask_for(app, items.clone(), notes.clone(), Asking::ForGood(1));
        until(
            app,
            |a| matches!(&a.overlay, Some(Overlay::Delete { summary, .. }) if summary.captured.is_some()),
        );
    };

    for (down, up) in [(KeyCode::Down, KeyCode::Up), (KeyCode::Char('j'), KeyCode::Char('k'))] {
        // Act: down to its end, and back up.
        ask(&mut app);
        let went = boxes(&mut app, (100, 20), down, title);
        let back = boxes(&mut app, (100, 20), up, title);
        key(&mut app, KeyCode::Esc);

        // Assert: each note whole on some screen, what it asks and its keys
        // on every one, and an arrow whichever way there is more.
        for note in &notes {
            assert!(
                went.iter().any(|s| s.squashed().contains(&squashed(note))),
                "{down:?} never shows {note:?} whole"
            );
        }
        let last = went.len() - 1;
        for (i, s) in went.iter().enumerate() {
            let said = s.rows.join("\n");
            assert!(
                said.contains("Delete 2 items (") && said.contains(" D  again"),
                "{said}"
            );
            assert_eq!((s.above, s.below), (i > 0, i < last), "{said}");
        }
        assert_eq!(back.last(), went.first(), "{up:?} doesn't go back to the top");
    }

    // Act: answered part way down it.
    ask(&mut app);
    window(&mut app, 100, 20);
    for code in [KeyCode::Down, KeyCode::Char('D'), KeyCode::Char('D')] {
        key(&mut app, code);
        window(&mut app, 100, 20);
    }
    let start = std::time::Instant::now();
    while crate::delete::poll(&mut app) && start.elapsed().as_secs() < 10 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    // Assert
    let left: Vec<bool> = names.iter().map(|n| dir.path().join("home").join(n).exists()).collect();
    assert_eq!(left, [false, false], "D twice more didn't delete them");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]

    #[test]
    fn in_any_window_every_item_and_note_of_a_dialog_can_be_scrolled_to_and_then_it_is_answered(
        (w, h) in (30u16..=160, 6u16..=50),
        items in 1usize..=40,
        notes in 0usize..=20,
        for_good in any::<bool>(),
    ) {
        // Arrange: items and notes of words no other shares.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let names: Vec<String> = (0..items).map(|i| format!("i{i:02}x")).collect();
        let mut app = over(&dir, &names).with_changes(in_memory());
        let notes: Vec<String> = (0..notes)
            .map(|n| (0..6).map(|k| format!("n{n}w{k}")).collect::<Vec<_>>().join(" "))
            .collect();
        let files = names.iter().map(|n| Item::file(DirId::ROOT, n.as_bytes())).collect();
        let (asking, title, answer) = if for_good {
            (Asking::ForGood(1), STRINGS.delete.title_permanent, "DD")
        } else {
            (Asking::Trash, STRINGS.delete.title, "y")
        };
        crate::delete::ask_for(&mut app, files, notes.clone(), asking);

        // Act: down to its end, then the answer.
        let seen = boxes(&mut app, (w, h), KeyCode::Down, title);
        for c in answer.chars() {
            key(&mut app, KeyCode::Char(c));
            window(&mut app, w, h);
        }

        // Assert: all of it shown; an arrow whenever there is more that
        // way, and only then; and the answer taken.
        for said in names.iter().chain(&notes) {
            prop_assert_eq!(unshown(&seen, said), Vec::<&str>::new(), "{}x{}", w, h);
        }
        let last = seen.len() - 1;
        for (i, s) in seen.iter().enumerate() {
            prop_assert_eq!((s.above, s.below), (i > 0, i < last), "{}x{}:\n{}", w, h, s.rows.join("\n"));
        }
        prop_assert!(app.overlay.is_none(), "{}x{}: read to its end, it takes no answer", w, h);
    }
}

#[test]
fn a_dialog_scrolled_to_its_end_shows_all_it_can_when_the_window_grows_and_its_top_when_opened_again() {
    // Arrange: scrolled to the end in a short window.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let names = ["a.bin".to_owned()];
    let mut app = over(&dir, &names).with_changes(in_memory());
    let title = STRINGS.delete.title;
    let ask = |app: &mut App| {
        let items = vec![Item::file(DirId::ROOT, b"a.bin")];
        crate::delete::ask_for(app, items, left_out(), Asking::Trash);
    };
    ask(&mut app);
    window(&mut app, 120, 20);
    key(&mut app, KeyCode::End);
    let short = boxed(&window(&mut app, 120, 20), title);

    // Act: the window made tall, then short; then the dialog closed and
    // opened again.
    let tall = boxed(&window(&mut app, 120, 60), title);
    window(&mut app, 120, 20);
    key(&mut app, KeyCode::End);
    window(&mut app, 120, 20);
    key(&mut app, KeyCode::Esc);
    ask(&mut app);
    let again = boxed(&window(&mut app, 120, 20), title);

    // Assert
    assert_eq!((short.above, short.below), (true, false), "{short:#?}");
    assert_eq!((tall.above, tall.below), (false, false), "{tall:#?}");
    for note in left_out() {
        assert!(
            tall.squashed().contains(&squashed(&note)),
            "{note:?} isn't whole:\n{tall:#?}"
        );
    }
    assert_eq!((again.above, again.below), (false, true), "{again:#?}");
}

#[test]
fn every_item_a_dialog_would_delete_is_listed_however_many_there_are() {
    // Arrange: three hundred files marked.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let names: Vec<String> = (0..300).map(|i| format!("item-{i:03}.bin")).collect();
    let mut app = over(&dir, &names).with_changes(in_memory());
    app.marks
        .extend(names.iter().map(|n| Item::file(DirId::ROOT, n.as_bytes())));
    let title = STRINGS.delete.title;

    // Act
    key(&mut app, KeyCode::Char('d'));
    let paged = boxes(&mut app, (80, 24), KeyCode::PageDown, title);
    key(&mut app, KeyCode::Home);
    let top = boxed(&window(&mut app, 80, 24), title);
    key(&mut app, KeyCode::Char('G'));
    let end = boxed(&window(&mut app, 80, 24), title);

    // Assert
    for name in &names {
        assert_eq!(unshown(&paged, name), Vec::<&str>::new());
    }
    assert_eq!(Some(&top), paged.first(), "Home didn't go to the top");
    assert_eq!(Some(&end), paged.last(), "G didn't go to the end");
}

#[test]
fn the_info_panel_scrolls_to_all_it_shows_in_a_tall_window_and_starts_at_the_top_for_another_item() {
    // Arrange: the panel open on a folder of many types, all of it in.
    let mut app = App::new(scanned(11, 4_000), Options::default());
    frame(&mut app);
    key(&mut app, KeyCode::Char('i'));
    until(&mut app, |a| {
        crate::info::by_type_of(a.info_item(), a.info).is_some_and(|d| a.info_breakdown.get((d, 0)).is_some())
    });
    let title = STRINGS.info.title;
    let tall = boxed(&window(&mut app, 100, 80), title);

    // Act: in a short window, down it, back up; down again, then the item
    // below chosen.
    let went = boxes(&mut app, (100, 14), KeyCode::Char(']'), title);
    let back = boxes(&mut app, (100, 14), KeyCode::Char('['), title);
    boxes(&mut app, (100, 14), KeyCode::Char(']'), title);
    key(&mut app, KeyCode::Down);
    let next = boxed(&window(&mut app, 100, 14), title);

    // Assert
    assert!(!tall.above && !tall.below, "80 rows don't hold it: {tall:#?}");
    for row in tall.rows.iter().filter(|r| !r.trim().is_empty()) {
        assert!(went.iter().any(|s| s.rows.contains(row)), "never shown: {row:?}");
    }
    let last = went.len() - 1;
    for (i, s) in went.iter().enumerate() {
        assert_eq!((s.above, s.below), (i > 0, i < last), "{s:#?}");
    }
    assert_eq!(back.last(), went.first(), "[ doesn't go back to the top");
    assert!(!next.above, "another item's panel starts part way down: {next:#?}");
}

#[test]
fn a_name_too_long_for_its_row_is_whole_in_the_info_panel() {
    // Arrange: a name of 200 letters, no two stretches of it alike.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let name: String = (0..50).map(|i| format!("-{i:03}")).collect();
    let mut app = over(&dir, std::slice::from_ref(&name));

    // Act
    key(&mut app, KeyCode::Char('i'));
    let panel = boxed(&window(&mut app, 100, 40), STRINGS.info.title);

    // Assert: whole, on its own and in its path.
    assert_eq!(panel.squashed().matches(&name).count(), 2, "{panel:#?}");
}

#[test]
fn in_any_window_the_row_the_cursor_is_on_shows_in_the_filter_and_the_options() {
    let (f, o) = (&STRINGS.filter, &STRINGS.options);
    let drawers = [
        ('f', vec![f.file_type, f.include, f.exclude, f.bigger, f.older]),
        ('o', vec![o.theme, o.ncdu_bars]),
    ];
    for (open, rows) in drawers {
        for (w, h) in (6u16..=30).flat_map(|h| [(30, h), (48, h), (80, h)]) {
            // Arrange
            let mut app = App::new(scanned(3, 200), Options::default());
            window(&mut app, w, h);
            key(&mut app, KeyCode::Char(open));

            for row in &rows {
                // Act
                let screen = screen_rows(&window(&mut app, w, h));
                key(&mut app, KeyCode::Down);

                // Assert
                assert!(
                    screen.iter().any(|r| r.contains('❯') && r.contains(row)),
                    "{w}x{h}: the cursor is on {row:?}, which doesn't show:\n{}",
                    screen.join("\n")
                );
            }
        }
    }
}

#[test]
fn the_choice_in_force_shows_in_the_options_however_narrow_the_window() {
    // Arrange
    let choices = STRINGS.options.ncdu_bars_choices;
    for w in [30, 36, 42, 80] {
        let mut app = App::new(scanned(3, 200), Options::default());
        window(&mut app, w, 30);
        key(&mut app, KeyCode::Char('o'));
        key(&mut app, KeyCode::Down);

        for _ in choices {
            // Act: the next one chosen.
            key(&mut app, KeyCode::Right);
            let at = tss_config::NcduBars::ALL
                .iter()
                .position(|&b| b == app.look.ncdu)
                .expect("a choice");
            let screen = screen_rows(&window(&mut app, w, 30)).join("\n");

            // Assert
            assert!(
                screen.contains(choices[at]),
                "{w} columns: {:?} doesn't show:\n{screen}",
                choices[at]
            );
        }
    }
}

/// An engine over a folder holding folders `names`, none of which may be
/// read.
fn unreadable(names: &[String]) -> tss_ingest::Engine {
    use tss_scan::{DirStatus, EntryBatch, EntryFlags, EntryKind, Message, Operation, RawEntry};
    let folder = RawEntry {
        kind: EntryKind::Dir,
        flags: EntryFlags::STATTED,
        ..RawEntry::default()
    };
    let mut engine = tss_ingest::Engine::new(b"/Users/me", tss_ingest::Keep::Tree);
    let ids = tss_scan::DirIds::default();
    let mut batch = EntryBatch::default();
    let subdirs: Vec<DirId> = names
        .iter()
        .map(|name| {
            batch.push(name.as_bytes(), folder);
            ids.next()
        })
        .collect();
    engine.apply(Message::Root {
        dir: DirId::ROOT,
        entry: folder,
    });
    engine.apply(Message::Chunk {
        dir: DirId::ROOT,
        batch,
        subdirs: subdirs.clone(),
    });
    engine.apply(Message::Close {
        dir: DirId::ROOT,
        status: DirStatus::Listed,
    });
    for dir in subdirs {
        engine.apply(Message::Close {
            dir,
            status: DirStatus::Unreadable {
                error: 1,
                operation: Operation::Open,
            },
        });
    }
    engine
}

#[test]
fn the_errors_say_there_are_more_go_a_page_and_to_the_end_at_a_key_and_show_the_chosen_ones_path_whole() {
    // Arrange: more than a window holds, each path wider than its column.
    let names: Vec<String> = (0..80)
        .map(|i| format!("folder {i:02} with quite a long name that nobody may read, tss included"))
        .collect();
    let mut app = App::new(unreadable(&names), Options::default());
    window(&mut app, 80, 24);
    let title = STRINGS.errors.title;

    // Act
    key(&mut app, KeyCode::Char('!'));
    let first = boxed(&window(&mut app, 80, 24), title);
    key(&mut app, KeyCode::PageDown);
    window(&mut app, 80, 24);
    let paged = match app.overlay {
        Some(Overlay::Errors { row }) => row,
        ref other => panic!("{other:?}"),
    };
    key(&mut app, KeyCode::End);
    let end = boxed(&window(&mut app, 80, 24), title);

    // Assert
    assert_eq!((first.above, first.below), (false, true), "{first:#?}");
    assert!(first.squashed().contains(&squashed(&names[0])), "{first:#?}");
    assert!(paged >= 5, "Page Down went {paged} rows down");
    assert_eq!((end.above, end.below), (true, false), "{end:#?}");
    assert!(end.squashed().contains(&squashed(&names[79])), "{end:#?}");
}

#[test]
fn a_path_wider_than_the_window_keeps_the_open_folders_name_and_each_name_left_opens_its_folder() {
    // Arrange: six folders deep, each name long.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let names: Vec<String> = (0..6).map(|i| format!("a-rather-long-folder-{i}")).collect();
    let deep: std::path::PathBuf = names.iter().collect();
    std::fs::create_dir_all(dir.path().join(&deep)).expect("folders");
    let mut app = App::new(on_disk(dir.path()).0, Options::default());
    let tree = app.tree().expect("a tree");
    let cwd = model::dir_at(tree, &dir.path().join(&deep)).expect("in the tree");
    app.open(cwd, None);

    for w in [30, 60, 100] {
        // Act
        let row = screen_rows(&window(&mut app, w, 20)).swap_remove(1);

        // Assert: the open folder's name last, the ones left out a `…`;
        // each part, clicked, is the folder it names.
        assert!(row.trim_end().ends_with(&names[5]), "{w} columns: {row:?}");
        assert!(row.contains('…'), "{w} columns: {row:?}");
        let tree = app.tree().expect("a tree");
        let letters: Vec<char> = row.chars().collect();
        for &(a, b, d) in &app.regions.crumbs {
            let said: String = letters[usize::from(a)..usize::from(b)].iter().collect();
            let name = String::from_utf8_lossy(tree.name(d)).into_owned();
            assert!(
                said == name || said.contains('…'),
                "{w} columns: {said:?} opens {name:?}"
            );
        }
        assert_eq!(app.regions.crumbs.last().map(|c| c.2), Some(cwd));
    }
}

#[test]
fn what_the_status_bar_has_no_room_for_is_said_whole_above_it() {
    // Arrange: why an item wasn't deleted, longer than a window is wide.
    let mut app = App::new(scanned(3, 200), Options::default());
    window(&mut app, 80, 24);
    let why = format!(
        "not deleted: {}: it has changed since it was read, so tss left it alone",
        (0..30).map(|i| format!("-{i:03}")).collect::<String>()
    );

    // Act
    app.say(why.clone());
    let said = squashed(&screen_rows(&window(&mut app, 80, 24)).concat());
    app.say("short");
    let short = screen_rows(&window(&mut app, 80, 24)).pop().expect("a status bar");

    // Assert
    assert!(said.contains(&squashed(&why)), "{said}");
    assert!(short.contains("short"), "{short}");
}

#[test]
fn how_a_delete_ended_is_whole_on_the_status_bar_where_it_fits() {
    // Arrange
    let mut app = App::new(scanned(3, 200), Options::default());
    let ended = "moved 3 items (1.20 GiB) to the Trash · deleted 2 items (3.40 GiB) · 3 refused";

    // Act
    app.say_done(ended);
    let bar = screen_rows(&window(&mut app, 100, 24)).pop().expect("a status bar");

    // Assert
    assert!(bar.contains(ended), "{bar}");
}

#[test]
fn the_wheel_moves_the_list_scrolls_a_dialog_without_answering_it_and_scrolls_the_info_panel_under_it() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let names: Vec<String> = (0..60).map(|i| format!("item-{i:02}.bin")).collect();
    let mut app = over(&dir, &names).with_changes(in_memory());
    let chosen = |app: &App| app.selected;
    window(&mut app, 100, 14);
    let first = chosen(&app);

    // Act: over the list, down and up.
    wheel(&mut app, true, 10, 8);
    window(&mut app, 100, 14);
    let down = chosen(&app);
    wheel(&mut app, false, 10, 8);
    window(&mut app, 100, 14);
    let up = chosen(&app);

    // Over the info panel.
    key(&mut app, KeyCode::Char('i'));
    let panel = boxed(&window(&mut app, 100, 10), STRINGS.info.title);
    wheel(&mut app, true, 95, 5);
    let scrolled = boxed(&window(&mut app, 100, 10), STRINGS.info.title);
    let still = chosen(&app);

    // Over a dialog.
    crate::delete::ask_for(&mut app, first.into_iter().collect(), left_out(), Asking::Trash);
    let before = window(&mut app, 100, 14);
    for _ in 0..50 {
        wheel(&mut app, true, 50, 8);
        window(&mut app, 100, 14);
    }
    let after = boxed(&window(&mut app, 100, 14), STRINGS.delete.title);

    // Assert
    assert!(
        first.is_some() && down != first && up == first,
        "{first:?}, {down:?}, {up:?}"
    );
    assert_ne!(panel.rows, scrolled.rows, "the panel didn't scroll");
    assert_eq!(still, first, "the wheel over the panel moved the list");
    assert!(boxed(&before, STRINGS.delete.title).below);
    assert!(after.above && !after.below, "{after:#?}");
    assert!(matches!(app.overlay, Some(Overlay::Delete { .. })) && app.deleting.is_none());
}

#[test]
fn a_list_longer_than_the_window_says_so_and_even_the_smallest_window_shows_the_chosen_row() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let names: Vec<String> = (0..60).map(|i| format!("item-{i:02}.bin")).collect();
    for (w, h) in (6u16..=24).flat_map(|h| [(30, h), (80, h)]) {
        let mut app = over(&dir, &names);

        // Act: at the top, and at the end.
        let top = window(&mut app, w, h);
        key(&mut app, KeyCode::End);
        let end = window(&mut app, w, h);

        // Assert
        assert_eq!((arrows(&top), arrows(&end)), ((false, true), (true, false)), "{w}x{h}");
        let item = app.selected.expect("a row chosen");
        let name = app
            .tree()
            .and_then(|t| model::entry(t, item))
            .expect("in the tree")
            .name;
        let name = String::from_utf8_lossy(&name).into_owned();
        let shown = screen_rows(&end);
        assert!(
            shown.iter().any(|r| r.contains(&name)),
            "{w}x{h}: {name} isn't on:\n{}",
            shown.join("\n")
        );
    }
}

#[test]
fn a_list_at_its_end_shows_all_of_itself_once_the_window_has_room_for_it() {
    // Arrange: at the last of twenty files, in a window with room for a few.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let names: Vec<String> = (0..20).map(|i| format!("file-{i:02}.bin")).collect();
    let mut app = over(&dir, &names);
    window(&mut app, 100, 12);
    key(&mut app, KeyCode::End);
    let short = window(&mut app, 100, 12);
    let chosen = app.selected;

    // Act: the window made taller.
    let tall = window(&mut app, 100, 40);

    // Assert
    assert_eq!((arrows(&short), arrows(&tall)), ((true, false), (false, false)));
    let rows = screen_rows(&tall);
    let missing: Vec<&String> = names.iter().filter(|n| !rows.iter().any(|r| r.contains(*n))).collect();
    assert!(missing.is_empty(), "{missing:?} aren't on:\n{}", rows.join("\n"));
    assert_eq!(app.selected, chosen, "the cursor moved");
}

proptest! {
    #[test]
    fn text_with_too_little_room_ends_in_an_ellipsis_and_never_leaves_its_room(
        s in "[a-z日本é ]{0,40}",
        room in 1u16..30,
    ) {
        // Arrange
        let mut buf = Buffer::empty(ratatui::layout::Rect::new(0, 0, 40, 1));
        let grey = crate::color::Rgb(128, 128, 128);

        // Act
        let end = crate::ui::put(&mut buf, 3, 0, &s, room, crate::ui::Ink::new(grey, grey));

        // Assert
        let cells = |from: u16, to: u16| (from..to).map(|x| buf[(x, 0)].symbol()).collect::<String>();
        let (shown, past) = (cells(3, 3 + room), cells(3 + room, 40));
        prop_assert!(end <= 3 + room);
        prop_assert_eq!(past.trim(), "", "past its room");
        if crate::text::width(s.trim_end()) > usize::from(room) {
            prop_assert!(shown.trim_end().ends_with('…'), "{:?} is cut without a word: {:?}", s, shown);
        } else {
            prop_assert_eq!(shown.trim_end(), s.trim_end());
        }
    }

    #[test]
    fn text_over_several_lines_fits_them_and_keeps_every_letter(s in "[a-zA-Z/日 ]{0,160}", w in 2usize..40) {
        // Act
        let lines = crate::text::wrap(&s, w);

        // Assert
        prop_assert!(lines.iter().all(|l| crate::text::width(l) <= w), "{:?} are wider than {}", lines, w);
        prop_assert_eq!(squashed(&lines.concat()), squashed(&s));
    }
}
