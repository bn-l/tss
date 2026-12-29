//! What each key shows: what it did, that there was nothing for it to act
//! on, or why it couldn't act. Each is read off the frame drawn after it,
//! as the user would read it.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_scan::DirId;
use tss_strings::{STRINGS, fill};

use super::*;
use crate::testing::{AREA, frame, press, scanned, screen_rows};
use crate::theme::Palette;

fn app(options: Options) -> App {
    let mut app = App::new(scanned(11, 4_000), options);
    frame(&mut app);
    app
}

/// The status bar of the frame drawn after `keys`, one pass of the loop
/// after each.
fn said(app: &mut App, keys: &[KeyCode]) -> String {
    for &k in keys {
        press(app, k);
    }
    status(&frame(app))
}

fn status(buf: &Buffer) -> String {
    screen_rows(buf).pop().unwrap_or_default()
}

/// A frame `width` columns wide, after one pass of the loop.
fn frame_of_width(app: &mut App, width: u16) -> Buffer {
    app.tick();
    let area = Rect { width, ..AREA };
    let mut buf = Buffer::empty(area);
    crate::frame::render(app, &mut buf, area);
    buf
}

/// A filter nothing gets through: the list is empty.
fn nothing_shows(app: &mut App) {
    app.set_filter(tss_filter::Filter {
        larger_than: u64::MAX,
        ..tss_filter::Filter::default()
    });
    frame(app);
}

/// The same, and deleting allowed, in memory, as in --demo.
fn nothing_shows_with_changes(app: &mut App) {
    app.changes = Some(crate::delete::Changes {
        deleter: None,
        replacer: None,
        between: None,
    });
    nothing_shows(app);
}

fn as_it_opens(_: &mut App) {}

/// What a case is called, the interface it opens with and what is done
/// to it first, the keys pressed, and what the status bar must say.
type Case = (&'static str, Options, fn(&mut App), Vec<KeyCode>, String);

#[test]
fn every_key_that_acts_or_cant_says_so_on_the_status_bar() {
    let m = &STRINGS.message;
    let sorted = |how: &str| fill(m.sorted, &[("how", &how)]);
    let defaults = ListOptions::default();
    let no_colour = Options {
        terminal: Terminal {
            palette: Palette::None,
            ..Terminal::default()
        },
        ..Options::default()
    };
    let cases: Vec<Case> = vec![
        (
            "y with nothing listed",
            Options::default(),
            nothing_shows,
            vec![KeyCode::Char('y')],
            m.nothing_to_copy.to_owned(),
        ),
        (
            "d with nothing listed",
            Options::default(),
            nothing_shows_with_changes,
            vec![KeyCode::Char('d')],
            m.nothing_chosen.to_owned(),
        ),
        (
            "D with nothing listed",
            Options::default(),
            nothing_shows_with_changes,
            vec![KeyCode::Char('D')],
            m.nothing_chosen.to_owned(),
        ),
        (
            "Esc clearing a mark",
            Options::default(),
            as_it_opens,
            vec![KeyCode::Char(' '), KeyCode::Esc],
            fill(m.marks_cleared, &[("count", &1)]),
        ),
        (
            "Esc with nothing marked",
            Options::default(),
            as_it_opens,
            vec![KeyCode::Esc],
            m.no_marks.to_owned(),
        ),
        (
            "x with no filter",
            Options::default(),
            as_it_opens,
            vec![KeyCode::Char('x')],
            m.no_filter.to_owned(),
        ),
        (
            "n",
            Options::default(),
            as_it_opens,
            vec![KeyCode::Char('n')],
            sorted(m.by_name),
        ),
        (
            "n twice",
            Options::default(),
            as_it_opens,
            vec![KeyCode::Char('n'), KeyCode::Char('n')],
            sorted(m.by_name_reverse),
        ),
        (
            "s, sorted by size already",
            Options::default(),
            as_it_opens,
            vec![KeyCode::Char('s')],
            sorted(m.by_size_reverse),
        ),
        (
            "C",
            Options::default(),
            as_it_opens,
            vec![KeyCode::Char('C')],
            sorted(m.by_items),
        ),
        (
            "M",
            Options::default(),
            as_it_opens,
            vec![KeyCode::Char('M')],
            sorted(m.by_modified),
        ),
        (
            "t",
            Options::default(),
            as_it_opens,
            vec![KeyCode::Char('t')],
            if defaults.dirs_first {
                m.folders_mixed
            } else {
                m.folders_first
            }
            .to_owned(),
        ),
        (
            "e",
            Options::default(),
            as_it_opens,
            vec![KeyCode::Char('e')],
            if defaults.hide_hidden {
                m.hidden_shown
            } else {
                m.hidden_left_out
            }
            .to_owned(),
        ),
        (
            "n in the largest files",
            Options::default(),
            as_it_opens,
            vec![KeyCode::Char('F'), KeyCode::Char('n')],
            m.largest_by_size.to_owned(),
        ),
        (
            "2 with --show-only",
            Options {
                show_only: Some(Tab::Ncdu),
                ..Options::default()
            },
            as_it_opens,
            vec![KeyCode::Char('2')],
            m.one_tab.to_owned(),
        ),
        (
            "o without colour",
            no_colour,
            as_it_opens,
            vec![KeyCode::Char('o')],
            m.no_options.to_owned(),
        ),
    ];
    let mut wrong = Vec::new();
    for (name, options, setup, keys, says) in cases {
        // Arrange
        let mut app = app(options);
        setup(&mut app);

        // Act
        let bar = said(&mut app, &keys);

        // Assert
        if !bar.contains(&says) {
            wrong.push(format!("{name}: wanted {says:?}, the bar says {:?}", bar.trim_end()));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn y_and_ctrl_r_say_what_they_did_where_the_eye_starts_not_after_every_figure() {
    // Arrange
    let mut app = app(Options::default());

    // Act
    let copied = said(&mut app, &[KeyCode::Char('y')]);
    app.handle(&Event::Key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)));
    let revealed = status(&frame(&mut app));

    // Assert: each said before the figures after the item count, here the
    // memory tss takes.
    let first = |bar: &str, said: &str| {
        let (said_at, figure_at) = (bar.find(said), bar.find(" MEM"));
        said_at.zip(figure_at).is_some_and(|(s, f)| s < f)
    };
    let copied_said = fill(STRINGS.message.copied, &[("count", &1)]);
    assert!(first(&copied, &copied_said), "{copied:?}");
    assert!(first(&revealed, STRINGS.message.revealed), "{revealed:?}");
}

#[test]
fn a_message_said_as_a_shell_ends_shows_for_its_seconds_however_long_the_shell_ran() {
    // Arrange: `b`'s shell asked for.
    let mut app = app(Options::default());
    press(&mut app, KeyCode::Char('b'));

    // Act: the shell runs ten minutes, then the loop says it's back, as
    // it does on coming back, before its clock has moved on; then the
    // next passes of the loop.
    app.say(STRINGS.message.shell);
    app.now += 600.0;
    let back = status(&frame(&mut app));
    app.now += 2.0;
    let still = status(&frame(&mut app));
    app.now += 1.5;
    let later = status(&frame(&mut app));

    // Assert
    assert!(back.contains(STRINGS.message.shell), "{back:?}");
    assert!(still.contains(STRINGS.message.shell), "{still:?}");
    assert!(!later.contains(STRINGS.message.shell), "{later:?}");
}

#[test]
fn a_message_goes_at_the_next_key() {
    // Arrange
    let mut app = app(Options::default());
    let before = said(&mut app, &[KeyCode::Char('y')]);

    // Act: a key that says nothing of its own.
    let after = said(&mut app, &[KeyCode::Down]);

    // Assert
    let copied = fill(STRINGS.message.copied, &[("count", &1)]);
    assert!(before.contains(&copied), "{before:?}");
    assert!(!after.contains(&copied), "{after:?}");
}

#[test]
fn what_a_thread_says_after_a_key_reaches_the_status_bar() {
    // Arrange: as the thread putting paths on the macOS clipboard says
    // when it fails.
    let mut app = app(Options::default());
    let failed = fill(STRINGS.message.copy_failed, &[("error", &"pbcopy ended with 1")]);

    // Act
    app.notes().send(failed.clone()).expect("the interface listens");
    let bar = status(&frame(&mut app));

    // Assert
    assert!(bar.contains(&failed), "{bar:?}");
}

#[test]
fn i_in_a_window_too_narrow_for_the_panel_says_so_and_esc_still_clears_the_marks() {
    // Arrange: 80 columns, an item marked.
    let mut app = app(Options::default());
    press(&mut app, KeyCode::Char(' '));
    frame_of_width(&mut app, 80);

    // Act
    app.handle(&Event::Key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE)));
    let narrow = status(&frame_of_width(&mut app, 80));
    app.handle(&Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    frame_of_width(&mut app, 80);

    // Assert
    assert!(narrow.contains(STRINGS.message.info_narrow), "{narrow:?}");
    assert!(app.marks.is_empty(), "Esc closed a panel that never showed");
}

#[test]
fn r_says_which_folder_it_scans_again() {
    // Arrange: the biggest folder at the top chosen.
    let (engine, sim, ids) = crate::testing::scan(12, 4_000);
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
    let path = tss_scan::names::escape(&tree.path(folder)).into_owned();
    app.selected = Some(Item::Dir(folder));

    // Act
    let bar = said(&mut app, &[KeyCode::Char('r')]);

    // Assert
    let says = fill(STRINGS.message.rescanning, &[("path", &path)]);
    assert!(bar.contains(&says), "wanted {says:?}: {bar:?}");
}

#[test]
fn the_heading_the_list_is_sorted_by_shows_which_way() {
    // Arrange
    let mut app = app(Options::default());

    // Act: by size, then by name, then by name the other way.
    let by_size = screen_rows(&frame(&mut app))[2].clone();
    press(&mut app, KeyCode::Char('n'));
    let by_name = screen_rows(&frame(&mut app))[2].clone();
    press(&mut app, KeyCode::Char('n'));
    let by_name_back = screen_rows(&frame(&mut app))[2].clone();

    // Assert
    let (down, up) = (STRINGS.ncdu.descending, STRINGS.ncdu.ascending);
    let heading = |row: &str, name: &str, way: &str| row.contains(&format!("{name} {way}"));
    assert!(heading(&by_size, STRINGS.ncdu.size, down), "{by_size:?}");
    assert!(heading(&by_name, STRINGS.ncdu.name, up), "{by_name:?}");
    assert!(!heading(&by_name, STRINGS.ncdu.size, down), "{by_name:?}");
    assert!(heading(&by_name_back, STRINGS.ncdu.name, down), "{by_name_back:?}");
}

#[test]
fn while_the_largest_files_are_worked_out_the_list_says_so_then_lists_them() {
    // Arrange
    let mut app = app(Options::default());

    // Act: F, and the first frame, whose pass starts the worker and can't
    // yet have its answer; then passes until it has.
    app.handle(&Event::Key(KeyEvent::new(KeyCode::Char('F'), KeyModifiers::NONE)));
    let first = crate::testing::text(&frame(&mut app));
    crate::testing::until(&mut app, |a| !a.list.working());
    let done = crate::testing::text(&frame(&mut app));

    // Assert
    assert!(first.contains(STRINGS.ncdu.largest_working), "{first}");
    assert!(!done.contains(STRINGS.ncdu.largest_working), "{done}");
}

#[test]
fn a_dialog_that_cant_take_y_yet_says_why_where_y_would_be_and_y_does_nothing() {
    // Arrange: a folder on disk, a file in it chosen, deleting into a
    // stand-in Trash.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    std::fs::write(root.join("old.bin"), vec![7u8; 4_000]).expect("a file");
    let (engine, _) = crate::testing::on_disk(&root);
    let mut app = crate::testing::into_trash(App::new(engine, Options::default()), dir.path());
    frame(&mut app);
    app.selected = Some(Item::file(DirId::ROOT, b"old.bin"));

    // Act: d, and the dialog drawn before the pass that takes in what was
    // checked on disk; y then; and once it can take it, in a short window.
    app.handle(&Event::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE)));
    let mut buf = Buffer::empty(AREA);
    crate::frame::render(&mut app, &mut buf, AREA);
    let checking = crate::testing::text(&buf);
    app.handle(&Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    let still_asking = matches!(app.overlay, Some(Overlay::Delete { .. }));
    crate::testing::until_asking(&mut app);
    let ready = crate::testing::text(&frame(&mut app));
    let short = Rect { height: 8, ..AREA };
    let mut buf = Buffer::empty(short);
    crate::frame::render(&mut app, &mut buf, short);
    let cut = crate::testing::text(&buf);

    // Assert
    let words = &STRINGS.dialog;
    assert!(checking.contains(words.checking), "{checking}");
    assert!(still_asking, "y answered a dialog still checking");
    assert!(!ready.contains(words.checking) && ready.contains(" y "), "{ready}");
    assert!(
        cut.contains(" y ") && app.dialog_seen.get(),
        "{}",
        crate::testing::screen_rows(&buf).join("\n")
    );
    assert!(dir.path().join("home/old.bin").exists());
}
