use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use tss_scan::DirId;

use super::*;
use crate::frame;
use crate::ncdu::Row;
use crate::testing::{AREA, boxed, folders_of, frame, into_trash, press, scanned, squashed, text, until, until_asking};
use crate::theme::{ColourScheme, Palette};
use tss_filter::FileClass;
use tss_strings::STRINGS;

fn app(options: Options) -> App {
    App::new(scanned(11, 4_000), options)
}

#[test]
fn tss_opens_on_ncdu_and_the_number_keys_switch_tabs_each_keeping_the_folder_and_the_choice() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);
    let opened_on = app.tab;
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    let chosen = app.selected;

    // Act
    press(&mut app, KeyCode::Char('2'));
    let second = (app.tab, app.cwd, app.selected);
    press(&mut app, KeyCode::Char('3'));
    let third = (app.tab, app.cwd, app.selected);
    press(&mut app, KeyCode::Char('4'));
    let fourth = app.tab;
    press(&mut app, KeyCode::Char('1'));

    // Assert: ncdu, Smart, then Duplicates; there's no fourth tab, so `4`
    // does nothing.
    assert_eq!(opened_on, Tab::Ncdu);
    assert!(chosen.is_some());
    assert_eq!(second, (Tab::Smart, DirId::ROOT, chosen));
    assert_eq!(third, (Tab::Duplicates, DirId::ROOT, chosen));
    assert_eq!(fourth, Tab::Duplicates);
    assert_eq!((app.tab, app.selected), (Tab::Ncdu, chosen));
}

#[test]
fn enter_opens_the_chosen_folder_and_backspace_comes_back_to_it() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);
    let tree = app.tree().expect("a tree");
    let folder = tree.children(DirId::ROOT).next().expect("a folder at the top");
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
    until(&mut app, |a| {
        a.view().is_some_and(|v| !a.list.rows(v, DirId::ROOT, 1e9).is_empty())
    });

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
    assert_eq!(
        scrolled,
        Some(Overlay::Help {
            scroll: 1,
            search: String::new()
        })
    );
    assert_eq!(app.overlay, None);
}

#[test]
fn without_colour_the_tabs_are_the_same_and_nothing_is_drawn_in_colour() {
    // Arrange, act
    let mut app = app(Options {
        terminal: Terminal {
            palette: Palette::None,
            ..Terminal::default()
        },
        ..Options::default()
    });
    let buf = frame(&mut app);
    let screen = text(&buf);

    // Assert
    assert_eq!(app.tab, Tab::Ncdu);
    assert!(
        screen.contains("1 ncdu") && screen.contains("2 Smart") && screen.contains("3 Duplicates"),
        "{screen}"
    );
    assert!(
        buf.content()
            .iter()
            .all(|c| matches!(c.bg, ratatui::style::Color::Reset))
    );
}

/// The config file a test's interface `app` saves its changes to, once
/// they are written.
fn saved(app: &App, dir: &tempfile::TempDir) -> serde_json::Value {
    app.flush_settings();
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

    // Act: open, take the bars' next choice, switch to Duplicates with the
    // options open, close.
    press(&mut app, KeyCode::Char('o'));
    let shown = text(&frame(&mut app));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Right);
    let changed = app.theme.clone();
    press(&mut app, KeyCode::Char('3'));
    let tab_with_options = (app.tab, app.overlay.clone());
    press(&mut app, KeyCode::Esc);

    // Assert
    assert!(shown.contains(app.words.options.title), "no options on screen");
    assert_eq!(app.look.ncdu, crate::theme::NcduBars::Type);
    assert_ne!(changed.classes, purple.classes, "the colours didn't change");
    assert_ne!(changed.accent, purple.accent, "the accent stayed purple");
    assert_eq!(tab_with_options, (Tab::Duplicates, Some(Overlay::Options { row: 1 })));
    assert_eq!(app.overlay, None);
    assert_eq!(saved(&app, &dir)["ncdu"]["bars"], "type");
}

#[test]
fn enter_closes_the_options_with_the_change_saved_and_opens_nothing_behind_them() {
    // Arrange: the list's first row is a folder, which Enter would open.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let mut app = app(Options {
        config: Some(dir.path().join("config.json")),
        ..Options::default()
    });
    frame(&mut app);
    let (cwd, selected) = (app.cwd, app.selected);

    // Act
    press(&mut app, KeyCode::Char('o'));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Enter);

    // Assert
    assert_eq!(app.overlay, None, "Enter left the options open");
    assert_eq!(
        (app.cwd, app.selected),
        (cwd, selected),
        "Enter reached the list behind"
    );
    assert_eq!(saved(&app, &dir)["ncdu"]["bars"], "type");
}

#[test]
fn esc_closes_every_drawer_dialog_and_panel_one_at_a_time_before_it_clears_the_marks() {
    // Arrange: an item marked, as Esc's last job is clearing marks; changes
    // allowed, so `d` opens its dialog.
    let mut app = app(Options::default()).with_changes(crate::delete::Changes {
        deleter: None,
        replacer: None,
        between: None,
    });
    frame(&mut app);
    press(&mut app, KeyCode::Char(' '));
    let marked = app.marks.len();

    // Act, assert: each opened, then Esc.
    let openers: [&[KeyCode]; 6] = [
        &[KeyCode::Char('?')],
        &[KeyCode::Char('o')],
        &[KeyCode::Char('f')],
        // The filter with a pattern half typed in Include.
        &[KeyCode::Char('f'), KeyCode::Down, KeyCode::Char('x')],
        &[KeyCode::Char('!')],
        &[KeyCode::Char('d')],
    ];
    for keys in openers {
        for &k in keys {
            press(&mut app, k);
        }
        assert!(app.overlay.is_some(), "{keys:?} opened nothing");
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.overlay, None, "Esc left {keys:?}'s open");
    }
    press(&mut app, KeyCode::Char('i'));
    press(&mut app, KeyCode::Esc);
    let info_closed = (!app.info, app.marks.len());
    press(&mut app, KeyCode::Esc);

    // Assert: the info panel went first, the marks only with the next Esc.
    assert_eq!(info_closed, (true, marked), "Esc didn't close the info panel alone");
    assert!(app.marks.is_empty(), "the next Esc didn't clear the marks");
}

#[test]
fn the_lists_sort_and_columns_are_saved_as_they_change() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let mut app = app(Options {
        config: Some(dir.path().join("config.json")),
        ..Options::default()
    });
    frame(&mut app);

    // Act
    press(&mut app, KeyCode::Char('n'));
    press(&mut app, KeyCode::Char('c'));
    press(&mut app, KeyCode::Char('e'));

    // Assert
    let json = saved(&app, &dir);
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
            ..Terminal::default()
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
fn choosing_light_asks_the_terminal_its_colours_once_and_auto_follows_the_answer() {
    // Arrange: Dark chosen at the start, so nothing was asked.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let mut app = app(Options {
        config: Some(dir.path().join("config.json")),
        look: Look {
            scheme: ColourScheme::Dark,
            ..Look::default()
        },
        ..Options::default()
    });
    frame(&mut app);
    let asked = |app: &App| app.requests.iter().filter(|r| matches!(r, Request::Colours)).count();
    let own = crate::theme::Colours {
        text: crate::color::Rgb(0x30, 0x30, 0x30),
        background: crate::color::Rgb(0xfa, 0xf4, 0xe6),
    };

    // Act: Light, answered; then Dark, Auto, and Light again.
    press(&mut app, KeyCode::Char('o'));
    press(&mut app, KeyCode::Right);
    let asked_first = asked(&app);
    app.colours_answered(Some(own));
    press(&mut app, KeyCode::Enter);
    let buf = frame(&mut app);
    press(&mut app, KeyCode::Char('o'));
    press(&mut app, KeyCode::Left);
    let dark = app.theme.bg;
    press(&mut app, KeyCode::Left);
    let auto = (app.look.scheme, app.theme.bg);
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right);

    // Assert
    assert_eq!((asked_first, asked(&app)), (1, 1), "asked other than once");
    let painted = buf
        .content()
        .iter()
        .filter(|c| c.bg == ratatui::style::Color::Rgb(0xfa, 0xf4, 0xe6))
        .count();
    assert!(
        painted > buf.content().len() / 2,
        "the terminal's background isn't the screen's"
    );
    assert_eq!(app.theme.bg, own.background);
    assert_ne!(dark, own.background, "Dark took the terminal's background");
    assert_eq!(
        auto,
        (ColourScheme::Auto, own.background),
        "Auto isn't Light on a light terminal"
    );
    assert_eq!(saved(&app, &dir)["ui"]["theme"], "light");
}

#[test]
fn auto_is_the_default_and_wants_the_terminals_colours_until_it_has_them() {
    // Arrange
    let mut app = app(Options::default());

    // Act
    let at_first = (app.look.scheme, app.wants_colours());
    app.colours_answered(None);

    // Assert: unanswered, Auto is Dark, and isn't asked again.
    assert_eq!(at_first, (ColourScheme::Auto, true));
    assert!(!app.wants_colours());
    assert_eq!(
        app.theme,
        Theme::new(
            Look {
                scheme: ColourScheme::Dark,
                ..Look::default()
            },
            app.terminal()
        )
    );
}

#[test]
fn with_16_colours_or_none_the_theme_isnt_offered_and_nothing_is_asked() {
    for palette in [Palette::Ansi16, Palette::None] {
        for scheme in [ColourScheme::Auto, ColourScheme::Light] {
            // Arrange
            let terminal = Terminal {
                palette,
                ..Terminal::default()
            };
            let look = Look {
                scheme,
                ..Look::default()
            };

            // Act
            let app = app(Options {
                look,
                terminal,
                ..Options::default()
            });

            // Assert
            assert!(!app.wants_colours(), "{palette:?}: wants colours it can't use");
            assert!(!crate::options::Choice::shown(&app).contains(&crate::options::Choice::Theme));
            let dark = Look {
                scheme: ColourScheme::Dark,
                ..Look::default()
            };
            assert_eq!(app.theme, Theme::new(dark, terminal), "{scheme:?} in {palette:?}");
        }
    }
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

    // Assert: named as the OS names it; Windows's codes have no names here.
    if cfg!(windows) {
        assert!(
            screen.contains("error 5") && screen.contains("Access is denied"),
            "{screen}"
        );
    } else {
        assert!(
            screen.contains("EACCES") && screen.contains("permission denied"),
            "{screen}"
        );
    }
    assert_eq!(listed.len(), unreadable);
    assert!(
        listed
            .iter()
            .all(|p| p.group == crate::errors::Group::Error(tss_os::errno::ACCESS))
    );
    assert_eq!(app.overlay, None);
}

#[test]
fn space_marks_items_y_copies_the_path_under_the_cursor_not_the_marks_esc_clears_them_and_b_asks_for_a_shell() {
    // Arrange
    let mut app = app(Options {
        tab: Tab::Ncdu,
        ..Options::default()
    });
    frame(&mut app);

    // Act: mark two rows, the cursor going on past them; copy, clear; then
    // a shell.
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char(' '));
    let marked = app.marks.clone();
    let under_cursor = app.selected.and_then(|s| app.os_path(s));
    press(&mut app, KeyCode::Char('y'));
    let copied = std::mem::take(&mut app.requests);
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('b'));

    // Assert
    assert_eq!(marked.len(), 2);
    assert!(
        app.selected.is_some_and(|s| !marked.contains(&s)),
        "the cursor is past the marks"
    );
    let under_cursor = std::path::absolute(under_cursor.expect("an item under the cursor")).expect("its whole path");
    assert_eq!(copied, [Request::Copy(under_cursor.to_string_lossy().into_owned())]);
    assert!(app.marks.is_empty());
    assert_eq!(app.requests, [Request::Shell(PathBuf::from("home"))]);
}

#[test]
fn every_tab_s_status_bar_says_how_many_items_are_marked_and_their_size_counting_what_is_inside_another_once() {
    // Arrange: two folders at the top marked, then something inside the
    // first, which goes with it.
    let mut app = app(Options {
        tab: Tab::Ncdu,
        ..Options::default()
    });
    frame(&mut app);
    let none_marked = text(&frame(&mut app));
    let tree = app.tree().expect("a tree");
    let tops: Vec<DirId> = tree.children(DirId::ROOT).take(2).collect();
    let inside = tree.children(tops[0]).next().expect("a folder inside the first");
    let size: u64 = tops.iter().map(|&d| tree.totals(d).allocated).sum();
    let said = tss_strings::fill(
        STRINGS.status.marked,
        &[("count", &2), ("size", &crate::text::size(size))],
    );

    // Act
    app.marks
        .extend(tops.iter().map(|&d| Item::Dir(d)).chain([Item::Dir(inside)]));
    let bars: Vec<String> = ['1', '2', '3']
        .into_iter()
        .map(|tab| {
            press(&mut app, KeyCode::Char(tab));
            let rows = crate::testing::screen_rows(&frame(&mut app));
            rows.last().expect("a status bar").clone()
        })
        .collect();
    press(&mut app, KeyCode::Esc);
    let cleared = text(&frame(&mut app));

    // Assert
    assert!(!none_marked.contains(&said));
    for bar in &bars {
        assert!(bar.contains(&said), "{said:?} not in\n{bar}");
    }
    assert!(!cleared.contains(&said), "Esc cleared the marks");
}

#[test]
fn capital_y_copies_the_open_folder_s_path_whatever_is_marked() {
    // Arrange: a folder open, an item in another marked.
    let mut app = app(Options {
        tab: Tab::Ncdu,
        ..Options::default()
    });
    frame(&mut app);
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Enter);
    let open = app.os_path(Item::Dir(app.cwd)).expect("the open folder's path");
    let open = std::path::absolute(open).expect("its whole path");

    // Act
    press(&mut app, KeyCode::Char('Y'));

    // Assert
    assert_ne!(app.cwd, DirId::ROOT, "no folder was opened");
    assert_eq!(app.marks.len(), 1);
    assert_eq!(app.requests, [Request::Copy(open.to_string_lossy().into_owned())]);
}

#[test]
#[cfg(unix)]
fn a_path_y_copies_whose_name_holds_a_control_character_pastes_into_a_shell_as_that_path_and_nothing_more() {
    // Arrange: names holding a newline with a command on the line after
    // it, an escape sequence, a tab; and one with a space.
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    let odd = ["evil\ntouch pwned", "\u{1b}[31mred", "tab\there"];
    std::fs::create_dir_all(&root).expect("a folder");
    for name in odd.iter().chain(&["a space"]) {
        std::fs::write(root.join(name), b"x").expect("a file");
    }
    let mut app = App::new(crate::testing::on_disk(&root).0, Options::default());
    frame(&mut app);
    let mut copy = |name: &str| {
        let item = Item::file(DirId::ROOT, name.as_bytes());
        assert!(
            model::entry(app.tree().expect("a tree"), item).is_some(),
            "{name:?} scanned"
        );
        app.selected = Some(item);
        app.requests.clear();
        press(&mut app, KeyCode::Char('y'));
        match app.requests.as_slice() {
            [Request::Copy(text)] => text.clone(),
            other => panic!("{other:?}"),
        }
    };

    // Act: each copied, then pasted into a shell as `printf`'s argument.
    let pasted: Vec<(&str, String, Vec<u8>)> = odd
        .iter()
        .map(|&name| {
            let text = copy(name);
            let out = std::process::Command::new("bash")
                .args(["-c", &format!("printf '%s\\0' {text}")])
                .current_dir(dir.path())
                .output()
                .expect("bash runs");
            (name, text, out.stdout)
        })
        .collect();
    let spaced = copy("a space");

    // Assert: what was copied holds nothing a terminal or a line editor
    // would act on; the shell takes it as the one path, and runs nothing
    // else. A name with a space is copied as it is, for a file manager or
    // an editor.
    for (name, text, out) in &pasted {
        assert!(!text.chars().any(char::is_control), "{name:?} copied as {text:?}");
        let path = root.join(name);
        assert_eq!(
            *out,
            [path.as_os_str().as_bytes(), b"\0"].concat(),
            "{name:?} pasted as {text:?}"
        );
    }
    assert!(!dir.path().join("pwned").exists(), "a line of what was pasted ran");
    assert_eq!(spaced, root.join("a space").to_string_lossy());
}

#[test]
fn what_an_earlier_run_left_unfinished_is_on_the_status_bar_until_a_key() {
    // Arrange: a journal holding an intent that never ended, as a crash
    // leaves it.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let journal = dir.path().join("journal.jsonl");
    tss_delete::Journal::at(journal.clone())
        .intend(serde_json::json!({ "path": "00" }))
        .expect("an intent");
    let changes = crate::delete::Changes {
        deleter: Some(std::sync::Arc::new(tss_delete::Deleter::new(
            tss_delete::Mode::Folder(dir.path().join("trash")),
            tss_delete::Protect::new(None, dir.path(), &[]),
            tss_delete::Journal::at(journal),
        ))),
        replacer: None,
        between: None,
    };

    // Act
    let mut app = app(Options {
        tab: Tab::Ncdu,
        ..Options::default()
    })
    .with_changes(changes);
    let at_start = text(&frame(&mut app));
    press(&mut app, KeyCode::Down);
    let after_a_key_at_once = text(&frame(&mut app));
    app.now += 60.0;
    let unread = text(&frame(&mut app));
    press(&mut app, KeyCode::Down);
    let after_a_key = text(&frame(&mut app));

    // Assert: until a key, but not one pressed before it could be read.
    let said = "left 1 item unfinished: tss --recover";
    assert!(at_start.contains(said), "{at_start}");
    assert!(after_a_key_at_once.contains(said), "{after_a_key_at_once}");
    assert!(unread.contains(said), "{unread}");
    assert!(!after_a_key.contains("tss --recover"), "{after_a_key}");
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
fn a_file_taken_out_of_a_folder_scanned_below_leaves_no_row_naming_it_however_soon_it_is_drawn() {
    // Arrange: a folder's rows drawn while a folder in it is scanned again,
    // its scan just started.
    let (engine, sim, ids) = crate::testing::scan(7, 3_000);
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: std::sync::Mutex::new(ids),
        sent: std::sync::Arc::default(),
        focused: std::sync::Arc::default(),
    };
    let sent = std::sync::Arc::clone(&rescanner.sent);
    let mut app = App::new(engine, Options::default()).with_rescanner(Box::new(rescanner));
    let tree = app.tree().expect("a tree");
    let here = tree
        .top_down(DirId::ROOT)
        .into_iter()
        .find(|&d| tree.file_count(d) > 1 && tree.children(d).next().is_some())
        .expect("a folder with files and folders");
    let folder = tree.children(here).next().expect("a folder in it");
    let files = tree.file_count(here) as u32;
    app.open(here, None);
    app.selected = Some(Item::Dir(folder));
    press(&mut app, KeyCode::Char('r'));
    let root = sent.lock().expect("the messages").remove(0);
    app.engine.apply(root);
    assert!(app.tree().expect("a tree").flags(here).contains(DirFlags::SCANNING));
    frame(&mut app);

    // Act: its last file taken out, and drawn at once.
    assert!(app.engine.forget_files(here, &[files - 1]));
    frame(&mut app);

    // Assert
    let view = app.view().expect("a tree");
    let rows = app.list.rows(view, here, app.now);
    assert!(
        rows.iter().all(|r| match *r {
            Row::File { dir, place } => place < view.tree.file_count(dir) as u32,
            Row::Dir(_) => true,
        }),
        "{rows:?}"
    );
}

/// Whether every row of the list on screen names a file the tree still
/// has where the row says.
fn rows_hold(app: &App) -> bool {
    let view = app.view().expect("a tree");
    app.list.rows(view, app.cwd, app.now).iter().all(|r| match *r {
        Row::File { dir, place } => view.tree.is_live(dir) && place < view.tree.file_count(dir) as u32,
        Row::Dir(d) => view.tree.is_live(d),
    })
}

#[test]
fn the_largest_files_listed_then_another_tab_shown_nothing_spins_and_back_on_the_list_they_are_worked_out() {
    // Arrange: the largest files below the top shown, worked out.
    let mut app = App::new(crate::testing::scanned(3, 2_000), Options::default());
    press(&mut app, KeyCode::Char('F'));
    until(&mut app, |a| !a.list.working());

    // Act: another tab, for a few frames; then the list's again.
    press(&mut app, KeyCode::Char('2'));
    for _ in 0..5 {
        app.tick();
        frame(&mut app);
        app.now += 0.5;
    }
    let elsewhere = (app.list.working(), app.next_wake());
    press(&mut app, KeyCode::Char('1'));
    until(&mut app, |a| !a.list.working());
    let rows = app.list.rows(app.view().expect("a tree"), app.cwd, app.now).len();

    // Assert: off its tab, the list isn't being worked out, nor is the
    // loop woken for a spinner; back on it, the files are listed again.
    assert!(!elsewhere.0, "still working out a list no tab shows");
    assert!(
        elsewhere.1.is_none_or(|(_, why)| why != "a spinner"),
        "{:?}",
        elsewhere.1
    );
    assert!(rows > 0, "the largest files, back on the list's tab");
}

#[test]
fn the_largest_files_list_drops_at_once_the_rows_a_fold_below_took_then_works_them_out_again() {
    // Arrange: the largest files below the top shown, and a memory limit
    // the tree is over.
    let engine = crate::testing::scanned(3, 6_000).with_limit(Some(1));
    let mut app = App::new(engine, Options::default());
    press(&mut app, KeyCode::Char('F'));
    let shown = |a: &App| a.list.rows(a.view().expect("a tree"), a.cwd, a.now).to_vec();
    until(&mut app, |a| !a.list.working());
    let before = shown(&app);

    // Act: a file taken out, so the engine weighs the tree and folds what
    // isn't on screen; drawn at once, then once worked out again.
    let taken = before.iter().any(|r| match *r {
        Row::File { dir, place } => app.engine.forget_files(dir, &[place]),
        Row::Dir(_) => false,
    });
    frame(&mut app);
    let at_once = rows_hold(&app);
    until(&mut app, |a| !a.list.working());
    let again = rows_hold(&app);

    // Assert
    let tree = app.tree().expect("a tree");
    let folded = tree
        .top_down(DirId::ROOT)
        .into_iter()
        .any(|d| tree.flags(d).contains(DirFlags::FOLDED));
    assert!(taken && folded, "a file taken out, and folders folded");
    assert!(at_once && again, "every row names a file still there");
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

    // Act: r on the top folder; its scan ends, as the loop would find, and
    // its folders are matched to the tree's.
    app.rescan(DirId::ROOT);
    let behind = app.incoming.is_some();
    app.scan_finished();
    let matching = app.incoming.is_some() && app.scanning();
    until(&mut app, |a| a.incoming.is_none());

    // Assert: the fresh tree took the old one's place once matched, the
    // view still in the same folder.
    let tree = app.tree().expect("a tree");
    assert!(behind, "scanned behind the tree on screen");
    assert!(matching, "still scanning while its folders are matched");
    assert!(!app.scanning());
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
    // The folders read again come back at the next look.
    app.watch_tick();
    for m in sent.lock().expect("the messages").drain(..) {
        app.scanning_engine().apply(m);
    }
    app.scan_finished();
    // A fresh scan of everything takes the tree's place once its folders
    // are matched, on a worker.
    until(app, |a| a.incoming.is_none());
}

#[test]
fn the_marked_items_size_follows_a_file_inside_them_growing_on_disk() {
    // Arrange: the folder `a` marked, a file three levels down in it.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, feed, file, sent) = watched_on_disk(dir.path());
    let tree = app.tree().expect("a tree");
    let a = tree.children(DirId::ROOT).find(|&d| tree.name(d) == b"a").expect("a");
    app.marks.insert(Item::Dir(a));
    let bar = |app: &mut App| {
        crate::testing::screen_rows(&frame(app))
            .last()
            .expect("a status bar")
            .clone()
    };
    let said = |app: &App| {
        let size = app.tree().expect("a tree").totals(a).allocated;
        tss_strings::fill(
            STRINGS.status.marked,
            &[("count", &1), ("size", &crate::text::size(size))],
        )
    };
    let before = (bar(&mut app), said(&app));

    // Act: the file grows, and the watch says its folder changed.
    std::fs::write(&file, vec![1u8; 300_000]).expect("grown");
    let deep = file.parent().expect("its folder").to_owned();
    told(
        &mut app,
        &feed,
        tss_watch::Changes {
            dirs: [deep].into(),
            ..tss_watch::Changes::default()
        },
    );
    settle_changes(&mut app, &sent);
    let after = (bar(&mut app), said(&app));

    // Assert
    assert_ne!(before.1, after.1, "the folder grew");
    assert!(before.0.contains(&before.1), "{:?} not in\n{}", before.1, before.0);
    assert!(after.0.contains(&after.1), "{:?} not in\n{}", after.1, after.0);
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

/// Reads the disk as [`crate::testing::DiskRescanner`] does, but holds each
/// folder's listing back until the test lets it come, as a slow folder's
/// does.
struct Holding {
    disk: crate::testing::DiskRescanner,
    held: std::sync::Arc<std::sync::Mutex<Vec<(std::path::PathBuf, Listed)>>>,
}

impl Rescanner for Holding {
    fn fresh(&self) -> DirId {
        self.disk.fresh()
    }

    fn start(&self, path: std::path::PathBuf, root: DirId) -> std::io::Result<()> {
        self.disk.start(path, root)
    }

    fn focus(&self, dirs: &[DirId]) {
        self.disk.focus(dirs);
    }

    fn list(&self, path: std::path::PathBuf, done: Listed) {
        self.held.lock().expect("the held listings").push((path, done));
    }

    fn everything(&self, estimate: Option<u64>) -> std::io::Result<Engine> {
        self.disk.everything(estimate)
    }
}

/// A real folder, scanned and watched as tss does, its listings held:
/// the interface, the watch's feed, the listings held, and what scans
/// send.
type Held = (
    App,
    tss_watch::WatchFeed,
    std::sync::Arc<std::sync::Mutex<Vec<(std::path::PathBuf, Listed)>>>,
    std::sync::Arc<std::sync::Mutex<Vec<tss_scan::Message>>>,
);

fn held_on_disk(root: &std::path::Path) -> Held {
    let (engine, ids) = crate::testing::on_disk(root);
    let sent = std::sync::Arc::default();
    let held = std::sync::Arc::default();
    let rescanner = Holding {
        disk: crate::testing::DiskRescanner {
            root: root.to_owned(),
            ids: ids.into(),
            sent: std::sync::Arc::clone(&sent),
        },
        held: std::sync::Arc::clone(&held),
    };
    let (watch, feed) = tss_watch::Watch::manual(root, tss_watch::Reach::Whole);
    let app = App::new(engine, Options::default())
        .with_rescanner(Box::new(rescanner))
        .with_watch(watch);
    (app, feed, held, sent)
}

/// The watch says `changes`, and the loop looks twice, a second apart.
fn told(app: &mut App, feed: &tss_watch::WatchFeed, changes: tss_watch::Changes) {
    feed.send(changes);
    app.watch_tick();
    app.now += 1.0;
    app.watch_tick();
}

/// Lets the held listings come, read from the disk now.
fn let_come(held: &std::sync::Mutex<Vec<(std::path::PathBuf, Listed)>>) {
    for (path, done) in held.lock().expect("the held listings").drain(..) {
        done(tss_scan::listing(&tss_scan::portable::Portable, &path));
    }
}

#[test]
fn d_on_a_folder_just_then_being_read_again_opens_the_dialog_which_waits_for_it() {
    // Arrange: a folder changes, and its listing is slow to come.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(root.join("a/b")).expect("folders");
    std::fs::write(root.join("a/b/f.bin"), vec![1u8; 1_000]).expect("a file");
    let (app, feed, held, _sent) = held_on_disk(&root);
    let mut app = into_trash(app, dir.path());
    std::fs::write(root.join("a/b/g.bin"), vec![2u8; 3_000]).expect("a new file");
    told(
        &mut app,
        &feed,
        tss_watch::Changes {
            dirs: [root.join("a/b")].into_iter().collect(),
            ..tss_watch::Changes::default()
        },
    );
    assert_eq!(
        held.lock().expect("the held listings").len(),
        1,
        "a/b's listing asked for"
    );
    let a = model::dir_at(app.tree().expect("a tree"), &root.join("a")).expect("a");
    app.selected = Some(Item::Dir(a));

    // Act: d; y before the listing comes, then once it has.
    press(&mut app, KeyCode::Char('d'));
    let asked = crate::testing::asked_about(&mut app);
    let waiting = text(&frame(&mut app));
    press(&mut app, KeyCode::Char('y'));
    let too_soon = app.deleting.is_some();
    let_come(&held);
    app.watch_tick();
    until_asking(&mut app);
    press(&mut app, KeyCode::Char('y'));
    deleted(&mut app);

    // Assert
    assert_eq!(asked, Some(vec![Item::Dir(a)]), "{waiting}");
    assert!(waiting.contains(STRINGS.dialog.settling), "{waiting}");
    assert!(!too_soon, "it began with the folder still being read");
    assert!(!root.join("a").exists());
}

#[test]
fn a_folder_read_again_coming_back_while_everything_is_scanned_again_is_dropped_not_grafted_into_the_new_tree() {
    // Arrange: a folder changes, gaining a folder, and its listing is slow
    // to come.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(root.join("a/b")).expect("folders");
    std::fs::write(root.join("a/b/f.bin"), vec![1u8; 1_000]).expect("a file");
    let (mut app, feed, held, sent) = held_on_disk(&root);
    std::fs::create_dir_all(root.join("a/new")).expect("a new folder");
    std::fs::write(root.join("a/new/g.bin"), vec![2u8; 3_000]).expect("a file in it");
    let a = vec![root.join("a")];
    told(
        &mut app,
        &feed,
        tss_watch::Changes {
            dirs: a.into_iter().collect(),
            ..tss_watch::Changes::default()
        },
    );
    assert_eq!(
        held.lock().expect("the held listings").len(),
        1,
        "a's listing asked for"
    );

    // Act: the OS loses track, so everything is scanned again; then a's
    // listing comes, and what the scans sent is applied, as the loop does.
    told(
        &mut app,
        &feed,
        tss_watch::Changes {
            rescan_all: true,
            ..tss_watch::Changes::default()
        },
    );
    assert!(app.incoming.is_some(), "everything being scanned again");
    let_come(&held);
    app.watch_tick();
    for m in sent.lock().expect("the messages").drain(..) {
        app.scanning_engine().apply(m);
    }
    app.scan_finished();
    until(&mut app, |a| a.incoming.is_none());

    // Assert: the tree is the disk as a scan of it finds it.
    let (fresh, _) = crate::testing::on_disk(&root);
    assert_eq!(
        folders_of(app.tree().expect("a tree")),
        folders_of(fresh.tree().expect("a tree"))
    );
}

#[test]
fn a_folder_read_again_coming_back_after_a_fresh_scan_took_the_trees_place_is_dropped_not_put_in_another_folder() {
    // Arrange: a folder's listing is slow to come; meanwhile everything is
    // scanned again and takes the tree's place, with a folder new at the
    // top, so the folders' ids are no longer what they were.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for d in ["m/x", "m/y", "z"] {
        std::fs::create_dir_all(root.join(d)).expect("folders");
        std::fs::write(root.join(d).join("f.bin"), vec![1u8; 1_000]).expect("a file");
    }
    let (mut app, feed, held, sent) = held_on_disk(&root);
    std::fs::write(root.join("m/x/more.bin"), vec![3u8; 5_000]).expect("a file more");
    told(
        &mut app,
        &feed,
        tss_watch::Changes {
            dirs: [root.join("m/x")].into_iter().collect(),
            ..tss_watch::Changes::default()
        },
    );
    assert_eq!(
        held.lock().expect("the held listings").len(),
        1,
        "x's listing asked for"
    );
    for new in ["a0/p", "a1/q"] {
        std::fs::create_dir_all(root.join(new)).expect("folders new at the top");
    }
    told(
        &mut app,
        &feed,
        tss_watch::Changes {
            rescan_all: true,
            ..tss_watch::Changes::default()
        },
    );
    for m in sent.lock().expect("the messages").drain(..) {
        app.scanning_engine().apply(m);
    }
    app.scan_finished();
    until(&mut app, |a| a.incoming.is_none());

    // Act: x's listing, asked for of the old tree, comes now.
    let_come(&held);
    app.watch_tick();
    for m in sent.lock().expect("the messages").drain(..) {
        app.scanning_engine().apply(m);
    }

    // Assert: the tree is still the disk as a scan of it finds it.
    let (fresh, _) = crate::testing::on_disk(&root);
    assert_eq!(
        folders_of(app.tree().expect("a tree")),
        folders_of(fresh.tree().expect("a tree"))
    );
}

#[cfg(unix)]
#[test]
fn the_info_panel_says_what_deleting_frees_and_breaks_a_folder_down_by_type_and_extension() {
    // Arrange: in media/, two videos, two text files (one named in
    // capitals), a file with no extension; sub/linked.bin hard-linked as
    // twin.bin outside sub.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for d in ["media", "sub"] {
        std::fs::create_dir_all(root.join(d)).expect("a folder");
    }
    for (name, len) in [
        ("media/a.mkv", 300_000),
        ("media/b.mkv", 200_000),
        ("media/c.txt", 20_000),
        ("media/D.TXT", 10_000),
        ("media/README", 5_000),
        ("sub/linked.bin", 100_000),
    ] {
        std::fs::write(root.join(name), vec![1u8; len]).expect("a file");
    }
    std::fs::hard_link(root.join("sub/linked.bin"), root.join("twin.bin")).expect("a hard link");
    let (engine, _) = crate::testing::on_disk(&root);
    let mut app = App::new(engine, Options::default());
    app.info = true;
    let tree = app.tree().expect("a tree");
    let child = |name: &[u8]| {
        tree.children(DirId::ROOT)
            .find(|&c| tree.name(c) == name)
            .expect("a folder")
    };
    let (media, sub) = (child(b"media"), child(b"sub"));
    let (sub_total, sub_shared) = (tree.totals(sub).allocated, tree.shared(sub));
    // The panel's lines: the right of the screen, 44 columns wide.
    let panel = |app: &mut App, item: Item| {
        app.selected = Some(item);
        until(app, |a| {
            crate::info::by_type_of(a.info_item(), a.info).is_none_or(|d| a.info_breakdown.get((d, 0)).is_some())
        });
        let buf = frame(app);
        (0..AREA.height)
            .map(|y| {
                (AREA.width - 44..AREA.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<String>>()
            .join("\n")
    };

    // Act
    let of_sub = panel(&mut app, Item::Dir(sub));
    let of_twin = panel(&mut app, Item::file(DirId::ROOT, b"twin.bin"));
    let of_media = panel(&mut app, Item::Dir(media));

    // Assert
    let w = &app.words.info;
    assert!(sub_shared > 0, "the scan saw no hard link, so this tests nothing");
    let frees = format!("{:<15}{}", w.frees, crate::text::size(sub_total - sub_shared));
    assert!(of_sub.contains(&frees), "{frees:?} not in:\n{of_sub}");
    assert!(
        of_sub.contains(w.shared) && of_sub.contains(&crate::text::size(sub_shared)),
        "{of_sub}"
    );
    assert!(of_twin.contains(w.frees_nothing), "{of_twin}");
    // The last word of the panel's line for `what`: its count of files.
    let rows = |panel: &str, what: &str| {
        let line = panel
            .lines()
            .find(|l| l.trim_start_matches(['│', ' ']).starts_with(what))
            .unwrap_or_else(|| panic!("{what:?} not in the panel:\n{panel}"));
        line.trim_end_matches(['│', ' '])
            .split_whitespace()
            .last()
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(rows(&of_media, ".mkv"), "2", "two .mkv files");
    assert_eq!(rows(&of_media, ".txt"), "2", "c.txt and D.TXT, one extension");
    assert_eq!(rows(&of_media, "video"), "2");
    assert!(!of_media.contains(".TXT") && !of_media.contains("README"), "{of_media}");
}

#[cfg(unix)]
#[test]
fn the_info_panels_bytes_by_type_count_a_file_of_several_names_once_and_each_of_its_names() {
    // Arrange: a video with three names, two in one folder and one in
    // another below it, and a video with one.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(root.join("films/again")).expect("a folder");
    std::fs::write(root.join("films/a.mkv"), vec![1u8; 300_000]).expect("a file");
    std::fs::write(root.join("films/alone.mkv"), vec![2u8; 100_000]).expect("a file");
    for name in ["films/b.mkv", "films/again/c.mov"] {
        std::fs::hard_link(root.join("films/a.mkv"), root.join(name)).expect("a hard link");
    }
    let (engine, _) = crate::testing::on_disk(&root);
    let tree = engine.tree().expect("a tree");
    let films = tree.children(DirId::ROOT).next().expect("a folder");
    let on_disk = |name: &str| {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(root.join(name)).expect("there").blocks() * 512
    };

    // Act
    let of = crate::info::breakdown(tree, films, usize::MAX, &crate::background::Cancel::default()).expect("done");

    // Assert
    let video = of.types.iter().find(|t| t.0 == FileClass::Video).expect("videos");
    assert_eq!(video.1, on_disk("films/a.mkv") + on_disk("films/alone.mkv"));
    assert_eq!((video.2, of.files), (4, 4), "each name is a file listed");
    let by_extension: u64 = of.extensions.iter().map(|e| e.1).sum();
    assert_eq!(by_extension, video.1, "{:?}", of.extensions);
}

#[test]
fn the_info_panels_breakdown_says_when_it_counted_only_part_of_a_big_folder() {
    // Arrange: a generated tree far bigger than the count read here.
    let (engine, _, _) = crate::testing::scan(11, 4_000);
    let tree = engine.tree().expect("a tree");
    let files = tree.totals(DirId::ROOT).items;

    // Act
    let some = crate::info::breakdown(tree, DirId::ROOT, 100, &crate::background::Cancel::default()).expect("done");
    let all =
        crate::info::breakdown(tree, DirId::ROOT, usize::MAX, &crate::background::Cancel::default()).expect("done");

    // Assert
    assert_eq!((some.files, some.partial), (100, true));
    assert!(
        !all.partial && all.files > 100 && all.files < files,
        "{} of {files}",
        all.files
    );
    let typed: u64 = all.types.iter().map(|t| t.2).sum();
    assert_eq!(typed, all.files, "every file counted under one type");
}

#[test]
fn the_info_panels_bytes_by_type_follow_a_file_grown_and_found_by_scanning_everything_again() {
    // Arrange: the info panel open on a folder, its bytes by type in.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, feed, file, sent) = watched_on_disk(dir.path());
    let tree = app.tree().expect("a tree");
    let folder = tree.children(DirId::ROOT).next().expect("a folder at the top");
    app.selected = Some(Item::Dir(folder));
    app.info = true;
    let total = |a: &App| -> Option<u64> {
        let of = crate::info::by_type_of(a.info_item(), a.info)?;
        Some(a.info_breakdown.get((of, 0))?.types.iter().map(|e| e.1).sum())
    };
    until(&mut app, |a| total(a).is_some());
    let before = total(&app);

    // Act: the file grows, and the OS says only that it lost track.
    std::fs::write(&file, vec![1u8; 100_000]).expect("grown");
    feed.send(tss_watch::Changes {
        rescan_all: true,
        ..tss_watch::Changes::default()
    });
    settle_changes(&mut app, &sent);
    until(&mut app, |a| total(a).is_some() && !a.info_breakdown.working());

    // Assert: on disk, a few blocks, then at least the bytes grown to.
    let (before, after) = (before.expect("worked out"), total(&app).expect("worked out"));
    assert!(before < 100_000 && after >= 100_000, "{before} then {after}");
}

#[test]
fn while_one_folder_is_scanned_again_deleting_and_r_wait_only_for_what_is_in_it() {
    // Arrange: a folder at the top scanned again, its scan just begun, and
    // another folder beside it, finished.
    let (engine, sim, ids) = crate::testing::scan(11, 4_000);
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: std::sync::Mutex::new(ids),
        sent: std::sync::Arc::default(),
        focused: std::sync::Arc::default(),
    };
    let sent = std::sync::Arc::clone(&rescanner.sent);
    let mut app = App::new(engine, Options::default())
        .with_rescanner(Box::new(rescanner))
        .with_changes(crate::delete::Changes {
            deleter: None,
            replacer: None,
            between: None,
        });
    frame(&mut app);
    let tree = app.tree().expect("a tree");
    let tops: Vec<DirId> = tree
        .children(DirId::ROOT)
        .filter(|&d| tree.children(d).next().is_some())
        .collect();
    let (scanned, beside) = (tops[0], tops[1]);
    app.rescan(scanned);
    let root = sent.lock().expect("the messages").remove(0);
    app.engine.apply(root);
    let tree = app.tree().expect("a tree");
    let again = tree
        .children(DirId::ROOT)
        .find(|&d| tree.flags(d).contains(DirFlags::SCANNING))
        .expect("the folder scanned again, back in");

    // Act
    crate::delete::ask_for(
        &mut app,
        vec![Item::Dir(beside)],
        Vec::new(),
        crate::delete::Asking::Trash,
    );
    let beside_asked = app.overlay.take().is_some();
    crate::delete::ask_for(
        &mut app,
        vec![Item::Dir(again)],
        Vec::new(),
        crate::delete::Asking::Trash,
    );
    let inside_asked = app.overlay.take().is_some();
    app.rescan(again);
    let rescanned_again = app.tree().expect("a tree").is_live(again);

    // Assert: what is beside it can go; what is in it waits, and says so.
    assert!(app.scanning(), "a scan runs");
    assert!(beside_asked, "deleting beside the scan asks");
    assert!(!inside_asked, "deleting what is being scanned waits");
    assert!(rescanned_again, "r on what is being scanned waits");
}

#[test]
fn listings_that_come_back_together_are_read_in_a_slice_at_a_time_the_loop_coming_straight_back_for_the_rest() {
    // Arrange: a generated tree, watched, every folder in it said to have
    // changed at once, and each asked to be read again: their listings all
    // back before the next pass (the user's 10 Dec run of `/`: listings come
    // back together held the interface up to 312 ms in one pass).
    let (engine, sim, ids) = crate::testing::scan(11, 20_000);
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: ids.into(),
        sent: std::sync::Arc::default(),
        focused: std::sync::Arc::default(),
    };
    let (watch, feed) = tss_watch::Watch::manual(std::path::Path::new("home"), tss_watch::Reach::Whole);
    let mut app = App::new(engine, Options::default())
        .with_rescanner(Box::new(rescanner))
        .with_watch(watch);
    frame(&mut app);
    let tree = app.tree().expect("a tree");
    let dirs: std::collections::HashSet<std::path::PathBuf> = tree
        .top_down(DirId::ROOT)
        .into_iter()
        .map(|d| std::path::PathBuf::from(tss_scan::names::to_os(&tree.path(d))))
        .collect();
    let count = dirs.len();
    feed.send(tss_watch::Changes {
        dirs,
        ..tss_watch::Changes::default()
    });
    app.watch_tick();
    app.now += 1.0;
    app.watch_tick();
    let asked = app.reading.len();

    // Act: passes of the watch, each timed, until every listing is in.
    let mut passes = Vec::new();
    while !app.reading.is_empty() && passes.len() < 10_000 {
        let due = app.wake_in();
        let began = std::time::Instant::now();
        app.watch_tick();
        passes.push((began.elapsed(), due));
    }

    // Assert: every folder read in, over several passes, each about the
    // budget; while listings wait, the loop comes straight back for them.
    assert!(
        asked > 1_000 && asked <= count,
        "{asked} of {count} asked to be read again"
    );
    assert!(app.reading.is_empty(), "{} never read in", app.reading.len());
    assert!(passes.len() > 1, "all {count} read in at one pass");
    // The middle pass: one pass's wall time may include the test being
    // put aside for others, as the whole suite runs.
    let mut took: Vec<std::time::Duration> = passes.iter().map(|p| p.0).collect();
    took.sort_unstable();
    let middle = took[took.len() / 2];
    assert!(middle < crate::jobs::BUDGET * 2, "the middle pass took {middle:?}");
    assert!(
        passes.iter().all(|p| p.1 == Some(0.0)),
        "the loop slept with listings waiting"
    );
}

#[test]
fn with_no_watch_a_scan_of_everything_asked_for_runs_and_then_nothing_is_due() {
    // Arrange: no watch (`--no-watch`), and a file deleted in the top
    // folder that has another name, so what counts it takes a scan of
    // everything.
    let (engine, sim, ids) = crate::testing::scan(11, 4_000);
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: std::sync::Mutex::new(ids),
        sent: std::sync::Arc::default(),
        focused: std::sync::Arc::default(),
    };
    let mut app = App::new(engine, Options::default()).with_rescanner(Box::new(rescanner));
    frame(&mut app);

    // Act
    app.rescan_subtree(DirId::ROOT);
    let due = app.wake_in();
    app.watch_tick();
    app.scan_finished();
    // Its files of several names are looked over once for names it may
    // have read before a link made them some.
    until(&mut app, |a| {
        a.incoming.is_none() && a.other_names_due().is_none() && !a.finding_other_names()
    });

    // Assert: it ran, and with it done nothing is left to wake for but the
    // room left on the volume, asked every few seconds: the loop sleeps.
    assert_eq!(due, Some(0.0));
    assert!(!app.scanning(), "the scan of everything took the tree's place");
    let next = app.wake_in();
    assert!(next.is_none_or(|w| w >= 1.0), "woken again in {next:?}");
}

#[test]
fn the_tree_is_saved_once_its_scan_finishes_not_after_each_change_then_as_tss_quits_each_time_from_a_clone() {
    // Arrange: each tree told of kept.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (app, feed, _, sent) = watched_on_disk(dir.path());
    let told = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let tells = std::rc::Rc::clone(&told);
    let mut app = app.on_finished(Box::new(move |tree, settled| tells.borrow_mut().push((tree, settled))));
    let before = app.tree().expect("a tree").totals(DirId::ROOT).apparent;
    let root = dir.path().join("home");

    // Act: the scan finishes, two changes are read in, and tss quits.
    app.scan_finished();
    for size in [5_000, 9_000] {
        std::fs::write(root.join("top.bin"), vec![2u8; size]).expect("grown");
        feed.send(tss_watch::Changes {
            dirs: [root.clone()].into(),
            ..tss_watch::Changes::default()
        });
        settle_changes(&mut app, &sent);
    }
    app.quitting();

    // Assert: told as the scan finished, its clone untouched by the changes
    // since, and as tss quit, with both.
    let told = told.borrow();
    let quitting: Vec<bool> = told.iter().map(|(_, s)| s.quitting).collect();
    assert_eq!(quitting, [false, true]);
    let total = |t: &Tree| t.totals(DirId::ROOT).apparent;
    assert_eq!(total(&told[0].0), before);
    assert_eq!(total(&told[1].0), before + 8_000);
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

/// `d` on the chosen item, and if the dialog opens, `y` once it has
/// checked the item on disk, then the delete to its end, as the loop
/// polls it. Whether the dialog opened, and what it said.
fn delete_chosen(app: &mut App) -> Option<String> {
    press(app, KeyCode::Char('d'));
    if !matches!(app.overlay, Some(Overlay::Delete { .. })) {
        return None;
    }
    until_asking(app);
    let dialog = text(&frame(app));
    press(app, KeyCode::Char('y'));
    let start = std::time::Instant::now();
    while crate::delete::poll(app) && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Some(dialog)
}

/// A file of two names, linked.bin at the top and docs/twin.bin, grown
/// through linked.bin to `grown` bytes once tss has both; only the folders
/// `said` are said changed. Whether every folder then shows as a scan of
/// the disk does, and what each side holds, if not.
fn hard_link_grown(grown: usize, said: &[&str]) -> Result<(), String> {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, feed, _, sent) = watched_on_disk(dir.path());
    let root = dir.path().join("home");
    std::fs::write(root.join("linked.bin"), vec![3u8; 7_000]).expect("a file");
    std::fs::create_dir_all(root.join("docs")).expect("a folder");
    std::fs::hard_link(root.join("linked.bin"), root.join("docs/twin.bin")).expect("a hard link");
    // An hour old, so that writing it makes it newer, whatever second the
    // test runs in.
    let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3_600);
    for at in ["linked.bin", "docs"] {
        tss_os::fs::set_modified(&root.join(at), hour_ago).expect("its time set");
    }
    let told = |names: &[&str]| tss_watch::Changes {
        dirs: names.iter().map(|n| root.join(n)).collect(),
        ..tss_watch::Changes::default()
    };
    feed.send(told(&["", "docs"]));
    settle_changes(&mut app, &sent);
    let disk = || folders_of(crate::testing::on_disk(&root).0.tree().expect("a tree"));
    if folders_of(app.tree().expect("a tree")) != disk() {
        return Err("the link itself wasn't taken in".into());
    }
    std::fs::write(root.join("linked.bin"), vec![4u8; grown]).expect("written");
    feed.send(told(said));
    settle_changes(&mut app, &sent);
    let (shown, there) = (folders_of(app.tree().expect("a tree")), disk());
    (shown == there)
        .then_some(())
        .ok_or_else(|| format!("tss shows {shown:?}, the disk has {there:?}"))
}

#[test]
fn a_hard_linked_file_grown_is_counted_anew_in_every_folder_holding_a_name_whichever_is_read_again() {
    // Act: grown, then shrunk, said changed where it was written, where
    // its other name is, and both. Not where its other name is alone on
    // Windows: a listing there doesn't say a file has other names, so tss
    // counts each as a file of its own, and Windows itself lists the old
    // size at the name not written through.
    let cases = [
        (17_875, &[""][..]),
        (17_875, &["docs"][..]),
        (17_875, &["", "docs"][..]),
        (900, &[""][..]),
        (900, &["docs"][..]),
    ];
    let wrong: Vec<String> = cases
        .iter()
        .filter(|(_, said)| cfg!(not(windows)) || said.contains(&""))
        .filter_map(|&(grown, said)| {
            hard_link_grown(grown, said)
                .err()
                .map(|e| format!("{grown} B, {said:?}: {e}"))
        })
        .collect();

    // Assert
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Every folder of `tree` by its path below the top: its totals, and how
/// much of it is shared with names outside it, which is what deleting it
/// wouldn't free.
fn folders_and_shared(tree: &tss_tree::Tree) -> std::collections::BTreeMap<Vec<u8>, (tss_tree::Totals, u64)> {
    let mut out = std::collections::BTreeMap::new();
    let mut stack = vec![(DirId::ROOT, Vec::new())];
    while let Some((d, path)) = stack.pop() {
        for c in tree.children(d) {
            stack.push((c, tss_scan::names::join([path.as_slice(), tree.name(c)])));
        }
        out.insert(path, (tree.totals(d), tree.shared(d)));
    }
    out
}

/// Passes of the loop, the folders tss reads again of its own accord read
/// and put in as the loop would, until tss shows what a scan of `root`
/// does, folder by folder; what each shows, if it doesn't within seconds.
fn until_shown_as_on_disk(
    app: &mut App,
    sent: &std::sync::Mutex<Vec<tss_scan::Message>>,
    root: &std::path::Path,
) -> Result<(), String> {
    let there = folders_and_shared(crate::testing::on_disk(root).0.tree().expect("a tree"));
    until_shown(app, || std::mem::take(&mut *sent.lock().expect("the messages")), &there)
}

/// Passes of the loop, what scans send, as `take` gives it, put in as the
/// loop puts it in, until tss shows `there`, folder by folder; the folders
/// it shows otherwise, if it doesn't within seconds.
fn until_shown(
    app: &mut App,
    mut take: impl FnMut() -> Vec<tss_scan::Message>,
    there: &std::collections::BTreeMap<Vec<u8>, (tss_tree::Totals, u64)>,
) -> Result<(), String> {
    let start = std::time::Instant::now();
    loop {
        frame(app);
        app.watch_tick();
        for m in take() {
            app.scanning_engine().apply(m);
        }
        if app.scanning_engine().take_finish().is_some() {
            app.scan_finished();
        }
        let shown = folders_and_shared(app.tree().expect("a tree"));
        if shown == *there {
            return Ok(());
        }
        if start.elapsed() > std::time::Duration::from_secs(3) {
            let paths: std::collections::BTreeSet<&Vec<u8>> = shown.keys().chain(there.keys()).collect();
            let wrong: Vec<String> = paths
                .into_iter()
                .filter(|p| shown.get(*p) != there.get(*p))
                .take(8)
                .map(|p| {
                    let path = p.escape_ascii();
                    format!("{path}: tss shows {:?}, a scan {:?}", shown.get(p), there.get(p))
                })
                .collect();
            return Err(format!("{wrong:#?}"));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        app.now += 0.05;
    }
}

/// One step of linking: what it makes in the temporary folder, which holds
/// the scanned `home`, and the folders below `home` the OS says changed.
type Linking<'a> = (&'a dyn Fn(&std::path::Path), &'a [&'a str]);

/// Hard links made by each of `steps` in turn once tss has scanned, the OS
/// saying only what it says of them: after each, whether tss comes to show
/// what a scan of the disk does.
fn linked_after_the_scan(steps: &[Linking<'_>]) -> Result<(), String> {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, feed, _, sent) = watched_on_disk(dir.path());
    let root = dir.path().join("home");
    for (i, (make, said)) in steps.iter().enumerate() {
        make(dir.path());
        feed.send(tss_watch::Changes {
            dirs: said.iter().map(|n| root.join(n)).collect(),
            ..tss_watch::Changes::default()
        });
        settle_changes(&mut app, &sent);
        until_shown_as_on_disk(&mut app, &sent, &root).map_err(|e| format!("after step {i}: {e}"))?;
    }
    Ok(())
}

/// Links `to` to `from`, both below `home` in `dir`, making `to`'s folder.
fn ln(dir: &std::path::Path, from: &str, to: &str) {
    let home = dir.join("home");
    std::fs::create_dir_all(home.join(to).parent().expect("a folder")).expect("its folder");
    std::fs::hard_link(home.join(from), home.join(to)).expect("a hard link");
}

#[test]
fn a_hard_link_made_after_the_scan_to_a_file_tss_has_with_one_name_counts_it_once() {
    // Arrange: `top.bin` and `a/b/c/f.bin` scanned with one name each. The
    // OS says of a link only that the folder it is made in changed, or the
    // one above a folder made for it, never the original's folder.
    let into_a_folder_tss_has = |d: &std::path::Path| ln(d, "top.bin", "a/b/twin.bin");
    let a_folder_of_links = |d: &std::path::Path| {
        // As `cp -al` makes one.
        ln(d, "top.bin", "copy/top.bin");
        ln(d, "a/b/c/f.bin", "copy/c/f.bin");
    };
    let second = |d: &std::path::Path| ln(d, "top.bin", "a/twin.bin");
    let third = |d: &std::path::Path| ln(d, "top.bin", "a/b/c/third.bin");
    let from_outside = |d: &std::path::Path| {
        // A file outside the scan, of the same length and time as top.bin,
        // linked in: its other name is nowhere tss can see.
        let outside = d.join("outside.bin");
        std::fs::write(&outside, vec![9u8; 1_000]).expect("a file");
        let top = std::fs::metadata(d.join("home/top.bin")).expect("top.bin");
        std::fs::File::options()
            .write(true)
            .open(&outside)
            .and_then(|f| f.set_modified(top.modified().expect("a time")))
            .expect("its time");
        std::fs::hard_link(&outside, d.join("home/a/out.bin")).expect("a hard link");
    };
    let cases: [(&str, Vec<Linking<'_>>); 4] = [
        ("into a folder tss has", vec![(&into_a_folder_tss_has, &["a/b"])]),
        ("a new folder of links", vec![(&a_folder_of_links, &[""])]),
        (
            "a second name, then a third",
            vec![(&second, &["a"]), (&third, &["a/b/c"])],
        ),
        ("from outside the scan", vec![(&from_outside, &["a"])]),
    ];

    // Act
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|(name, steps)| linked_after_the_scan(steps).err().map(|e| format!("{name}: {e}")))
        .collect();

    // Assert
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_folder_on_screen_or_above_it_scanned_again_leaves_the_view_where_it_was_once_read_back() {
    // Arrange: a/b on screen, its folder c chosen; then that or a folder
    // above it scanned again: as the OS has it after many changes there,
    // or with `r`.
    type Rescanning<'a> = &'a dyn Fn(&mut App, &tss_watch::WatchFeed, &std::path::Path);
    let at = |app: &App, path: &std::path::Path| model::dir_at(app.tree().expect("a tree"), path).expect("a folder");
    let os_above: Rescanning<'_> = &|_, feed, root| {
        feed.send(tss_watch::Changes {
            subtrees: [root.join("a")].into(),
            ..tss_watch::Changes::default()
        });
    };
    let r_above: Rescanning<'_> = &|app, _, root| {
        let a = at(app, &root.join("a"));
        app.rescan(a);
    };
    let r_here: Rescanning<'_> = &|app, _, root| {
        let b = at(app, &root.join("a/b"));
        app.rescan(b);
    };
    let cases: [(&str, Rescanning<'_>); 3] = [
        ("the OS, a folder above", os_above),
        ("r on a folder above", r_above),
        ("r on the folder on screen", r_here),
    ];

    // Act
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|&(name, rescanning)| {
            let dir = tempfile::tempdir().expect("a temporary folder");
            let (mut app, feed, _, sent) = watched_on_disk(dir.path());
            let root = dir.path().join("home");
            app.cwd = at(&app, &root.join("a/b"));
            app.selected = Some(Item::Dir(at(&app, &root.join("a/b/c"))));
            frame(&mut app);
            // Something new in it, which only the scan reads in.
            std::fs::write(root.join("a/b/c/late.bin"), [1u8; 10]).expect("a file");
            rescanning(&mut app, &feed, &root);
            if let Err(e) = until_shown_as_on_disk(&mut app, &sent, &root) {
                return Some(format!("{name}: {e}"));
            }
            frame(&mut app);
            let here = app.os_path(Item::Dir(app.cwd));
            let chosen = app.selected.and_then(|s| app.os_path(s));
            let want = (Some(root.join("a/b")), Some(root.join("a/b/c")));
            ((here.clone(), chosen.clone()) != want).then(|| format!("{name}: on {here:?}, {chosen:?} chosen"))
        })
        .collect();

    // Assert
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn moving_on_while_the_folder_on_screen_is_scanned_again_the_view_stays_where_it_was_taken() {
    // Arrange: a/b on screen, and a scanned again (`r`), which takes the
    // view to the top until a is read back.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, _feed, _, sent) = watched_on_disk(dir.path());
    let root = dir.path().join("home");
    let at = |app: &App, p: &str| model::dir_at(app.tree().expect("a tree"), &root.join(p)).expect("a folder");
    app.cwd = at(&app, "a/b");
    frame(&mut app);
    std::fs::write(root.join("a/b/late.bin"), [1u8; 10]).expect("a file");
    let a = at(&app, "a");
    app.rescan(a);

    // Act: a key pressed meanwhile, then a read back.
    press(&mut app, KeyCode::Down);
    let taken_to = app.os_path(Item::Dir(app.cwd));
    until_shown_as_on_disk(&mut app, &sent, &root).expect("read back");
    frame(&mut app);

    // Assert
    assert_eq!(taken_to, Some(root.clone()));
    assert_eq!(app.os_path(Item::Dir(app.cwd)), Some(root));
}

/// Where tss is told a generated tree is.
const GENERATED: &str = "home";

/// What every scan of a generated tree, `sim`, reads with, `-x` on: each
/// folder by its path, as on `disk`.
fn x_setup(
    sim: &std::sync::Arc<tss_fakefs::Tree>,
    disk: &tss_fakefs::memfs::MemFs,
) -> crate::rescan::ScanSetup<tss_fakefs::memfs::MemFs> {
    let (sim, disk) = (std::sync::Arc::clone(sim), disk.clone());
    crate::rescan::ScanSetup {
        options: tss_scan::ScanOptions {
            one_file_system: true,
            ..tss_scan::ScanOptions::default()
        },
        threads: 2,
        stall: std::time::Duration::from_secs(10),
        backends: std::sync::Arc::new(move |path: &std::path::Path| {
            let bytes = tss_scan::names::to_bytes(path.as_os_str());
            let inside = bytes.strip_prefix(GENERATED.as_bytes()).unwrap_or(&bytes);
            let at = sim
                .find(inside)
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
            Ok(disk.clone().rooted_at(at))
        }),
        path: std::path::PathBuf::from(GENERATED),
        root: GENERATED.as_bytes().to_vec(),
        limit: None,
    }
}

/// tss on a generated tree, `sim`, scanned with `-x` as on `first`, its
/// folders scanned and read again by tss's own rescanner as on `disk`: the
/// interface, what the OS is to say changed, and what scans send.
fn x_scanned(
    sim: &std::sync::Arc<tss_fakefs::Tree>,
    first: &tss_fakefs::memfs::MemFs,
    disk: &tss_fakefs::memfs::MemFs,
) -> (App, tss_watch::WatchFeed, tss_scan::queue::Receiver) {
    let setup = x_setup(sim, disk);
    let scan = std::sync::Arc::new(tss_scan::Scan::new(
        first.clone(),
        setup.path.clone(),
        setup.options.clone(),
    ));
    let (send, receive) = tss_scan::queue::bounded(1_024);
    let rescanner = crate::rescan::ScanRescanner::after(&scan, send.clone(), setup);
    tss_scan::start(
        std::sync::Arc::clone(&scan),
        2,
        std::time::Duration::from_secs(10),
        send,
    )
    .expect("a scan");
    let mut engine = tss_ingest::Engine::new(GENERATED.as_bytes(), tss_ingest::Keep::Tree);
    engine.give_batches_back(scan.batches());
    engine.run(&receive, std::time::Duration::from_secs(1), |_| {});
    engine.wait_sorted();
    let (watch, feed) = tss_watch::Watch::manual(std::path::Path::new(GENERATED), tss_watch::Reach::Whole);
    let app = App::new(engine, Options::default())
        .with_rescanner(Box::new(rescanner))
        .with_watch(watch);
    (app, feed, receive)
}

#[test]
fn with_x_a_disk_mounted_on_a_folder_stays_out_however_tss_comes_to_read_that_folder_again() {
    // Arrange: a disk mounted on a folder holding folders, and what a scan
    // of it all with -x shows: that folder, and nothing on the disk.
    let sim = std::sync::Arc::new(tss_fakefs::generate(&tss_fakefs::Shape::new(7, 2_000)));
    let mounted = sim
        .ids()
        .find(|&id| {
            matches!(&sim.entry(id).kind, tss_fakefs::Kind::Dir(d) if !d.unreadable
                && d.children.iter().any(|&c| matches!(sim.entry(c).kind, tss_fakefs::Kind::Dir(_))))
                && id != tss_fakefs::EntryId::ROOT
                && !sim.is_hidden_by_unreadable(id)
        })
        .expect("a folder holding folders");
    let plain = tss_fakefs::memfs::MemFs::new(std::sync::Arc::clone(&sim));
    let disk = plain.clone().mount(mounted);
    let there = {
        let (app, _, _) = x_scanned(&sim, &disk, &disk);
        folders_and_shared(app.tree().expect("a tree"))
    };
    let at = std::path::Path::new(GENERATED).join(tss_scan::names::to_os(&sim.path(mounted)));
    let above = at.parent().expect("a folder above").to_path_buf();
    let dir_at = |app: &App, path: &std::path::Path| {
        crate::model::Resolver::new(app.tree().expect("a tree"))
            .nearest(path)
            .expect("a folder")
    };
    type Doing<'a> = &'a dyn Fn(&mut App, &tss_watch::WatchFeed);
    let rescan: Doing<'_> = &|app, _| {
        let dir = dir_at(app, &at);
        app.rescan(dir);
    };
    let new_to_tss: Doing<'_> = &|app, feed| {
        // Gone from the tree, as a folder made to mount the disk on is new.
        let dir = dir_at(app, &at);
        app.scanning_engine().forget(dir).expect("taken out");
        feed.send(tss_watch::Changes {
            dirs: [above.clone()].into(),
            ..tss_watch::Changes::default()
        });
    };
    let read_before: Doing<'_> = &|_, feed| {
        feed.send(tss_watch::Changes {
            dirs: [at.clone()].into(),
            ..tss_watch::Changes::default()
        });
    };
    let cases: [(&str, &tss_fakefs::memfs::MemFs, Doing<'_>); 3] = [
        ("r on the folder -x left out", &disk, rescan),
        ("mounted on a folder new to tss", &disk, new_to_tss),
        ("mounted on a folder tss had read", &plain, read_before),
    ];

    // Act
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|&(name, first, doing)| {
            let (mut app, feed, receive) = x_scanned(&sim, first, &disk);
            doing(&mut app, &feed);
            let take = || {
                let mut sent = Vec::new();
                let _ = receive.try_take(&mut sent);
                sent
            };
            until_shown(&mut app, take, &there)
                .err()
                .map(|e| format!("{name}: {e}"))
        })
        .collect();

    // Assert
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn deleting_in_a_folder_the_tree_is_behind_on_leaves_it_as_a_scan_finds_it_once_read_again() {
    // Arrange: forty files written into a/b/c behind tss's back, so the
    // folder holds more, and on most file systems takes more itself, than
    // the tree knows; f.bin, which the tree knows, chosen.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (app, feed, file, sent) = watched_on_disk(dir.path());
    let mut app = into_trash(app, dir.path());
    frame(&mut app);
    let deep = file.parent().expect("its folder").to_path_buf();
    for i in 0..40 {
        std::fs::write(deep.join(format!("late-with-a-long-name-{i:02}.bin")), [1u8; 10]).expect("a file");
    }
    let c = crate::model::dir_at(app.tree().expect("a tree"), &deep).expect("c in the tree");
    app.selected = Some(Item::file(c, b"f.bin"));

    // Act: f.bin deleted; then the watch says c changed, and it is read.
    let asked = delete_chosen(&mut app);
    feed.send(tss_watch::Changes {
        dirs: [deep].into(),
        ..tss_watch::Changes::default()
    });
    settle_changes(&mut app, &sent);

    // Assert
    assert!(asked.is_some(), "no dialog");
    let (fresh, _) = crate::testing::on_disk(&dir.path().join("home"));
    assert_eq!(
        folders_of(app.tree().expect("a tree")),
        folders_of(fresh.tree().expect("a tree"))
    );
}

#[test]
fn a_file_deleted_from_a_full_folder_leaves_every_folder_as_a_scan_finds_it_with_nothing_read_again() {
    // Arrange: a/b/c with sixty files beside f.bin, so its entries take
    // room of their own on most file systems; f.bin chosen.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let deep = dir.path().join("home/a/b/c");
    std::fs::create_dir_all(&deep).expect("folders");
    for i in 0..60 {
        std::fs::write(deep.join(format!("beside-with-a-long-name-{i:02}.bin")), [1u8; 10]).expect("a file");
    }
    let (app, _feed, file, _) = watched_on_disk(dir.path());
    let mut app = into_trash(app, dir.path());
    frame(&mut app);
    let c = crate::model::dir_at(app.tree().expect("a tree"), &deep).expect("c in the tree");
    app.selected = Some(Item::file(c, b"f.bin"));

    // Act: f.bin deleted; the watch says nothing.
    let asked = delete_chosen(&mut app);

    // Assert
    assert!(asked.is_some(), "no dialog");
    assert!(!file.exists(), "f.bin is still there");
    let (fresh, _) = crate::testing::on_disk(&dir.path().join("home"));
    assert_eq!(
        folders_of(app.tree().expect("a tree")),
        folders_of(fresh.tree().expect("a tree"))
    );
}

#[test]
fn files_deleted_as_their_wide_folders_listing_is_sorted_aside_go_and_only_they_do() {
    // Arrange: a folder of more files than are sorted on the interface
    // thread; three of them marked, their delete waiting; and the folder
    // read again meanwhile, as one that tss deleted a file of several names
    // from is, so its files are sorted aside.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let wide = dir.path().join("home/wide");
    std::fs::create_dir_all(&wide).expect("a folder");
    for i in 0..tss_ingest::RELIST_ASIDE + 100 {
        std::fs::write(wide.join(format!("n{i}")), b"").expect("a file");
    }
    let (app, _feed, _, sent) = watched_on_disk(dir.path());
    let mut app = into_trash(app, dir.path());
    frame(&mut app);
    let w = crate::model::dir_at(app.tree().expect("a tree"), &wide).expect("wide in the tree");
    let doomed = ["n7", "n20000", "n32800"];
    app.marks.extend(doomed.map(|n| Item::file(w, n.as_bytes())));
    let hold = crate::testing::hold_jobs(&mut app);
    press(&mut app, KeyCode::Char('d'));
    until_asking(&mut app);
    press(&mut app, KeyCode::Char('y'));
    assert!(app.job_running(), "deleting");
    std::fs::write(wide.join("one-more"), b"more").expect("a file");
    app.read_again(w);
    app.watch_tick();
    assert!(app.engine.working_aside(), "being sorted aside");

    // Act
    hold.store(false, std::sync::atomic::Ordering::Relaxed);
    while crate::delete::poll(&mut app) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let left: Vec<&str> = {
        let tree = app.tree().expect("a tree");
        let files = tree.files(w);
        doomed
            .into_iter()
            .filter(|n| files.iter().any(|f| &*f.name == n.as_bytes()))
            .collect()
    };
    settle_changes(&mut app, &sent);
    app.engine.wait_sorted();

    // Assert
    assert_eq!(left, Vec::<&str>::new(), "deleted, yet still listed");
    let (fresh, _) = crate::testing::on_disk(&dir.path().join("home"));
    assert_eq!(
        folders_of(app.tree().expect("a tree")),
        folders_of(fresh.tree().expect("a tree"))
    );
}

#[test]
fn a_mark_in_a_folder_being_scanned_again_stays_on_the_same_item_once_a_fresh_scan_takes_the_trees_place() {
    // Arrange: in a generated tree, a folder marked inside each of several
    // folders three levels down; each of those scanned again, their scans
    // not in yet as the OS loses track and everything is scanned afresh, its
    // folders numbered anew: those at the top alone are met in one order.
    let (engine, sim, ids) = crate::testing::scan(11, 4_000);
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: std::sync::Mutex::new(ids),
        sent: std::sync::Arc::default(),
        focused: std::sync::Arc::default(),
    };
    let mut app = App::new(engine, Options::default()).with_rescanner(Box::new(rescanner));
    frame(&mut app);
    let tree = app.tree().expect("a tree");
    let pairs: Vec<(DirId, DirId)> = tree
        .top_down(DirId::ROOT)
        .into_iter()
        .filter(|&d| {
            let up = |d: Option<DirId>| d.and_then(|d| tree.parent(d));
            let top = up(up(Some(d)));
            top.is_some_and(|t| t != DirId::ROOT && tree.parent(t) == Some(DirId::ROOT))
        })
        .filter_map(|d| Some((d, tree.children(d).next()?)))
        .collect();
    assert!(pairs.len() > 3, "{} folders to scan again", pairs.len());
    let paths = |app: &App| {
        let tree = app.tree().expect("a tree");
        let mut paths: Vec<Vec<u8>> = app.marks.iter().map(|m| tree.path(m.folder())).collect();
        paths.sort();
        paths
    };
    app.marks.extend(pairs.iter().map(|&(_, marked)| Item::Dir(marked)));
    let before = paths(&app);
    for &(d, _) in &pairs {
        app.start_rescan(d);
    }
    assert!(app.marks.is_empty(), "each waits for its folder");
    let holders = |app: &App| {
        let tree = app.tree().expect("a tree");
        let mut holders: Vec<(DirId, Vec<u8>)> = Vec::new();
        for d in tree.top_down(DirId::ROOT) {
            if before.iter().any(|b| b.starts_with(&tree.path(d))) {
                holders.push((d, tree.path(d)));
            }
        }
        holders
    };
    let were = holders(&app);

    // Act
    app.scan_everything_again();
    app.scan_finished();
    until(&mut app, |a| a.replaced > 0 && !a.scanning());
    frame(&mut app);
    let are = holders(&app);
    let renumbered = were
        .iter()
        .any(|(d, path)| are.iter().any(|(now, p)| p == path && now != d));
    assert!(renumbered, "every folder kept its number, so this tests nothing");

    // Assert
    let after = paths(&app);
    assert_eq!(after, before);
}

#[test]
fn while_a_saved_scan_catches_up_a_file_it_isnt_reading_again_is_deleted_and_the_dialog_says_sizes_may_be_out_of_date()
{
    // Arrange: a saved scan's tree, the OS still replaying what changed
    // since; top.bin chosen.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (app, _feed, _, _) = watched_on_disk(dir.path());
    let mut app = into_trash(app.catching_up(0, 10, false), dir.path());
    frame(&mut app);
    app.selected = Some(Item::file(DirId::ROOT, b"top.bin"));

    // Act
    let dialog = delete_chosen(&mut app);

    // Assert: asked, with a word on the catching up; moved to the Trash,
    // the tree as a scan of what is left sees it, the catching up going on.
    let dialog = dialog.unwrap_or_else(|| panic!("no dialog: {:?}", app.message()));
    let note: Vec<&str> = app.words.delete.catching_up.split(' ').take(5).collect();
    assert!(dialog.contains(&note.join(" ")), "{dialog}");
    assert!(!dir.path().join("home/top.bin").exists());
    assert_eq!(
        std::fs::read(dir.path().join("trash/top.bin")).expect("in the Trash"),
        vec![2u8; 1_000]
    );
    let (fresh, _) = crate::testing::on_disk(&dir.path().join("home"));
    assert_eq!(
        folders_of(app.tree().expect("a tree")),
        folders_of(fresh.tree().expect("a tree"))
    );
    assert!(app.catch_up().is_some());
}

#[test]
fn with_nothing_watching_the_disk_the_dialog_to_delete_a_folder_says_it_may_hold_more_than_shown() {
    // Arrange: a file written into `a` behind tss's back, once with the
    // OS's watch on, once without (`--no-watch`); `a` chosen.
    let shown = |watching: bool| {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (mut app, _feed, _, _) = watched_on_disk(dir.path());
        if !watching {
            app.watch = None;
        }
        let mut app = into_trash(app, dir.path());
        std::fs::write(dir.path().join("home/a/late.bin"), [1u8; 10]).expect("a file");
        frame(&mut app);
        let a = app
            .tree()
            .expect("a tree")
            .children(DirId::ROOT)
            .find(|&d| app.tree().expect("a tree").name(d) == b"a")
            .expect("a");
        app.selected = Some(Item::Dir(a));

        // Act
        press(&mut app, KeyCode::Char('d'));
        until_asking(&mut app);
        let dialog = text(&frame(&mut app));
        press(&mut app, KeyCode::Esc);
        (dialog, dir.path().join("home/a/late.bin").exists())
    };
    let note: Vec<&str> = STRINGS.delete.not_watching.split(' ').take(5).collect();
    let note = note.join(" ");

    // Assert: said only with nothing watching; nothing deleted either way.
    let (unwatched, kept) = shown(false);
    assert!(unwatched.contains(&note), "{unwatched}");
    assert!(kept);
    let (watched, kept) = shown(true);
    assert!(!watched.contains(&note), "{watched}");
    assert!(kept);
}

#[test]
fn while_everything_is_scanned_again_behind_the_tree_a_file_is_deleted_and_stays_gone_once_the_fresh_scan_takes_its_place()
 {
    // Arrange: the OS lost track of changes, so everything is being
    // scanned again behind the tree on screen; top.bin chosen.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (app, feed, _, sent) = watched_on_disk(dir.path());
    let mut app = into_trash(app, dir.path());
    feed.send(tss_watch::Changes {
        rescan_all: true,
        ..tss_watch::Changes::default()
    });
    app.watch_tick();
    app.now += 1.0;
    app.watch_tick();
    let behind = app.incoming.is_some();
    app.selected = Some(Item::file(DirId::ROOT, b"top.bin"));

    // Act: d; the fresh scan, which read top.bin, finishes while the
    // dialog asks; then y; then the loop goes on.
    press(&mut app, KeyCode::Char('d'));
    let asked = matches!(app.overlay, Some(Overlay::Delete { .. }));
    if asked {
        until_asking(&mut app);
    }
    app.scan_finished();
    frame(&mut app);
    let held = app.incoming.is_some();
    if asked {
        press(&mut app, KeyCode::Char('y'));
        while crate::delete::poll(&mut app) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    until(&mut app, |a| a.incoming.is_none());
    settle_changes(&mut app, &sent);

    // Assert: asked; the fresh tree held back until the delete was done,
    // then the tree as a scan of what is left on disk sees it.
    let root = dir.path().join("home");
    assert!(behind && asked, "behind {behind}, asked {asked}: {:?}", app.message());
    assert!(held, "the fresh scan took the tree's place under the dialog");
    assert!(!root.join("top.bin").exists() && dir.path().join("trash/top.bin").exists());
    let (fresh, _) = crate::testing::on_disk(&root);
    assert_eq!(
        folders_of(app.tree().expect("a tree")),
        folders_of(fresh.tree().expect("a tree"))
    );
    assert!(!app.scanning() && app.catch_up().is_none());
}

#[test]
fn a_fresh_scan_that_waits_for_a_dialog_to_end_goes_on_showing_the_rate_it_read_at() {
    // Arrange: everything scanned again behind the tree, a dialog open.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (app, feed, _, _sent) = watched_on_disk(dir.path());
    let mut app = into_trash(app, dir.path());
    told(&mut app, &feed, lost_track());
    let began = app.whole_began.expect("everything being scanned again");
    app.selected = Some(Item::file(DirId::ROOT, b"top.bin"));
    press(&mut app, KeyCode::Char('d'));
    until_asking(&mut app);

    // Act: 4,000 entries read in four seconds; then a minute at the dialog.
    app.now = began + 4.0;
    let reading = app.scan_rate(4_000);
    app.scan_finished();
    app.now += 60.0;
    app.tick();
    let waiting = app.scan_rate(4_000);

    // Assert
    assert!(app.incoming.is_some(), "it waits for the dialog");
    for rate in [reading, waiting] {
        assert!((rate - 1_000.0).abs() < 1.0, "{reading}, then {waiting}");
    }
}

/// What tells a watch nothing but that the OS lost track of changes.
fn lost_track() -> tss_watch::Changes {
    tss_watch::Changes {
        rescan_all: true,
        ..tss_watch::Changes::default()
    }
}

#[test]
fn what_was_deleted_never_comes_back_when_a_scan_that_had_read_it_takes_the_trees_place() {
    // Arrange (the user's 29 Dec run: 108 items of the Trash deleted for
    // good came back on screen for 39 seconds): everything scanned again
    // behind the tree, done, having read what is then deleted; and the OS
    // losing track of changes once more meanwhile.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (app, feed, _, sent) = watched_on_disk(dir.path());
    let root = dir.path().join("home");
    let mut app = into_trash(app, dir.path());
    told(&mut app, &feed, lost_track());
    assert!(app.incoming.is_some(), "everything being scanned again");
    let a = app
        .tree()
        .and_then(|t| t.children(DirId::ROOT).find(|&d| t.name(d) == b"a"))
        .expect("the folder a");
    app.marks.extend([Item::Dir(a), Item::file(DirId::ROOT, b"top.bin")]);
    let hold = crate::testing::hold_jobs(&mut app);
    crate::testing::delete_for_good(&mut app);
    assert!(app.job_running(), "deleting");
    app.scan_finished();
    feed.send(lost_track());
    app.watch_tick();
    let before = app.replaced;

    // Act: the delete ends, and the fresh scan takes the tree's place;
    // every frame from then on looked at, until all of it is over.
    hold.store(false, std::sync::atomic::Ordering::Relaxed);
    while crate::delete::poll(&mut app) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let gone = !root.join("a").exists() && !root.join("top.bin").exists();
    let mut back = Vec::new();
    let start = std::time::Instant::now();
    while app.replaced == before || app.scanning() {
        app.watch_tick();
        let rows = crate::testing::screen_rows(&frame(&mut app));
        back.extend(rows.into_iter().filter(|r| r.contains("top.bin") || r.contains(" a/")));
        for m in sent.lock().expect("the messages").drain(..) {
            app.scanning_engine().apply(m);
        }
        if app.incoming.is_some() && !app.incoming_done && app.adopting.is_none() {
            app.scan_finished();
        }
        app.now += 0.05;
        assert!(start.elapsed().as_secs() < 30, "the fresh scan took the tree's place");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }

    // Assert
    assert!(gone, "both deleted from the disk");
    assert!(back.is_empty(), "deleted, yet back on screen: {back:?}");
    let tree = app.tree().expect("a tree");
    assert_eq!(
        (tree.children(DirId::ROOT).count(), tree.file_count(DirId::ROOT)),
        (0, 0)
    );
}

#[test]
fn a_file_with_another_name_deleted_behind_a_fresh_scan_stays_gone_and_its_other_name_stays() {
    // Arrange: two names of one file in a folder, one of them deleted once
    // a scan of everything has read both.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (app, feed, file, sent) = watched_on_disk(dir.path());
    let folder = file.parent().expect("its folder").to_owned();
    std::fs::hard_link(&file, folder.join("other name.bin")).expect("another name");
    let mut app = into_trash(app, dir.path());
    told(
        &mut app,
        &feed,
        tss_watch::Changes {
            dirs: [folder.clone()].into(),
            ..tss_watch::Changes::default()
        },
    );
    settle_changes(&mut app, &sent);
    told(&mut app, &feed, lost_track());
    assert!(app.incoming.is_some(), "everything being scanned again");
    let c = model::dir_at(app.tree().expect("a tree"), &folder).expect("the folder");
    app.marks.insert(Item::file(c, b"f.bin"));

    // Act
    crate::testing::delete_for_good(&mut app);
    while crate::delete::poll(&mut app) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    app.scan_finished();
    until(&mut app, |a| a.incoming.is_none());
    settle_changes(&mut app, &sent);

    // Assert
    assert!(!file.exists() && folder.join("other name.bin").exists());
    let (fresh, _) = crate::testing::on_disk(&dir.path().join("home"));
    assert_eq!(
        folders_of(app.tree().expect("a tree")),
        folders_of(fresh.tree().expect("a tree"))
    );
}

#[test]
fn a_file_with_another_name_deleted_leaves_the_top_folder_at_once_with_no_scan_of_everything() {
    // Arrange: a file in the top folder, another name of it below, chosen;
    // with and without a scan of everything running behind the tree.
    for behind in [false, true] {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (app, feed, _, sent) = watched_on_disk(dir.path());
        let root = dir.path().join("home");
        std::fs::hard_link(root.join("top.bin"), root.join("a/twin.bin")).expect("another name");
        let mut app = into_trash(app, dir.path());
        told(&mut app, &feed, lost_track());
        settle_changes(&mut app, &sent);
        if behind {
            app.now += 1_000.0;
            told(&mut app, &feed, lost_track());
        }
        assert_eq!(app.incoming.is_some(), behind);
        app.marks.insert(Item::file(DirId::ROOT, b"top.bin"));

        // Act: deleted; then two passes of the loop.
        crate::testing::delete_for_good(&mut app);
        while crate::delete::poll(&mut app) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let gone = !root.join("top.bin").exists();
        app.watch_tick();
        let shown = text(&frame(&mut app));
        app.watch_tick();
        let scanning = app.incoming.is_some();

        // Assert
        assert!(gone, "behind {behind}: deleted from the disk");
        assert!(!shown.contains("top.bin"), "behind {behind}: still listed");
        assert_eq!(
            scanning, behind,
            "behind {behind}: everything scanned again for one file"
        );
        let (fresh, _) = crate::testing::on_disk(&root);
        assert_eq!(
            folders_of(app.tree().expect("a tree")),
            folders_of(fresh.tree().expect("a tree")),
            "behind {behind}"
        );
    }
}

#[test]
fn an_os_that_goes_on_losing_track_has_everything_scanned_again_now_and_then_not_back_to_back() {
    // Arrange (the user's 29 Dec run: five scans of the whole disk one
    // after the other, each about 40 s on every core).
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, feed, file, sent) = watched_on_disk(dir.path());
    frame(&mut app);
    let deep = file.parent().expect("its folder").to_owned();

    // Act: for 200 seconds the OS says every second that it lost track;
    // each scan of everything takes 10; half way, a file grows.
    let (mut began, mut spinning, mut grew_by) = (Vec::new(), 0, None);
    let size = |app: &App| app.tree().expect("a tree").totals(DirId::ROOT).apparent;
    let before = size(&app);
    for second in 0..200u32 {
        let was = app.incoming.is_some();
        feed.send(lost_track());
        if second == 105 {
            std::fs::write(&file, vec![1u8; 50_000]).expect("grown");
            feed.send(tss_watch::Changes {
                dirs: [deep.clone()].into(),
                ..tss_watch::Changes::default()
            });
        }
        app.watch_tick();
        frame(&mut app);
        for m in sent.lock().expect("the messages").drain(..) {
            app.scanning_engine().apply(m);
        }
        if !was && app.incoming.is_some() {
            began.push(second);
        }
        if !app.scanning()
            && app
                .wakes()
                .iter()
                .any(|&(at, why)| at <= 0.0 && why == "changes gathered")
        {
            spinning += 1;
        }
        if began.last().is_some_and(|&at| second == at + 10) {
            app.scan_finished();
            until(&mut app, |a| a.incoming.is_none());
        }
        if grew_by.is_none() && size(&app) > before {
            grew_by = Some(second);
        }
        app.now = f64::from(second) + 1.0;
    }

    // Assert: scanned at once the first time, then after a rest several
    // times as long as a scan; what the OS did name was read all the same.
    assert_eq!(began.first(), Some(&0), "{began:?}");
    assert!((2..=6).contains(&began.len()), "scans of everything began at {began:?}");
    assert_eq!(spinning, 0, "woken at once, again and again, with nothing to do");
    assert!(
        grew_by.is_some_and(|at| at <= 125),
        "the file grew at 105, seen at {grew_by:?}"
    );
}

/// Only macOS numbers its changes, so only there can one be told to be
/// older than a scan.
#[cfg(target_os = "macos")]
#[test]
fn changes_the_os_lost_track_of_before_a_scan_of_everything_began_start_no_other() {
    // Arrange: everything being scanned again.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, feed, _, sent) = watched_on_disk(dir.path());
    let older = tss_watch::current_cursor();
    told(&mut app, &feed, lost_track());
    assert!(app.incoming.is_some(), "everything being scanned again");

    // Act: the OS, replaying a day's changes, says it lost track of some of
    // before the scan, while it runs and after.
    let replayed = || tss_watch::Changes {
        dirs: [dir.path().join("home/a")].into(),
        cursor: older,
        ..lost_track()
    };
    feed.send(replayed());
    app.watch_tick();
    settle_changes(&mut app, &sent);
    feed.send(replayed());
    app.watch_tick();
    app.now += 10_000.0;
    app.watch_tick();

    // Assert
    assert!(app.incoming.is_none(), "scanned again for changes that scan had read");
}

#[test]
fn what_a_delete_did_stays_on_the_status_bar_while_keys_are_pressed_right_after_it() {
    // Arrange: a file deleted while the cursor is moved about.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (app, _, _, _) = watched_on_disk(dir.path());
    let mut app = into_trash(app, dir.path());
    frame(&mut app);
    app.marks.insert(Item::file(DirId::ROOT, b"top.bin"));
    crate::testing::delete_for_good(&mut app);
    while crate::delete::poll(&mut app) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let bar = |app: &mut App| {
        crate::testing::screen_rows(&frame(app))
            .last()
            .expect("a status bar")
            .clone()
    };

    // Act: arrows at once, and later; then Esc, after another.
    let at_first = bar(&mut app);
    press(&mut app, KeyCode::Down);
    app.now += 1.0;
    press(&mut app, KeyCode::Up);
    let keys_after = bar(&mut app);
    app.now += 60.0;
    let unread = bar(&mut app);
    press(&mut app, KeyCode::Down);
    let long_after = bar(&mut app);
    app.say_done("deleted 9 items");
    frame(&mut app);
    press(&mut app, KeyCode::Esc);
    let dismissed = bar(&mut app);

    // Assert: seen for some seconds whatever is pressed, and until a key
    // is, for someone who was away; Esc puts it away at once.
    assert!(at_first.contains("✔ deleted 1 item"), "{at_first}");
    assert!(keys_after.contains("✔ deleted 1 item"), "{keys_after}");
    assert!(unread.contains("✔ deleted 1 item"), "{unread}");
    assert!(!long_after.contains('✔'), "{long_after}");
    assert!(!dismissed.contains('✔'), "{dismissed}");
}

#[test]
fn while_changes_keep_coming_after_the_os_lost_track_the_loop_sleeps_until_they_stop_then_scans_everything_again() {
    // Arrange: the OS lost track of changes, and a folder changed just now.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, feed, _, _) = watched_on_disk(dir.path());
    frame(&mut app);
    feed.send(tss_watch::Changes {
        rescan_all: true,
        dirs: [dir.path().join("home")].into(),
        ..tss_watch::Changes::default()
    });

    // Act: the loop's pass, and when it would wake next; then once the
    // changes have stopped coming.
    app.watch_tick();
    let due = app.wake_in();
    let started = app.incoming.is_some();
    app.now += GATHER_SECS;
    app.watch_tick();

    // Assert: not woken at once over and over while it waits, as a loop
    // spinning on the processor; then scanning everything again.
    assert!(due.is_some_and(|d| d > 0.0), "woken in {due:?}");
    assert!(!started && app.incoming.is_some());
}

#[test]
fn while_a_delete_dialog_asks_a_click_behind_it_does_nothing_and_a_change_on_disk_waits_for_it() {
    // Arrange: the dialog open on the top file.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (app, feed, _, sent) = watched_on_disk(dir.path());
    let mut app = app.with_changes(crate::delete::Changes {
        deleter: None,
        replacer: None,
        between: None,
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
fn the_scanned_folder_renamed_or_deleted_while_tss_runs_leaves_it_working_and_deleting_touches_nothing_elsewhere() {
    for gone in ["renamed", "deleted"] {
        // Arrange: the folder scanned, watched, deleting into a stand-in
        // Trash.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (app, feed, _, sent) = watched_on_disk(dir.path());
        let root = dir.path().join("home");
        let deleter = tss_delete::Deleter::new(
            tss_delete::Mode::Folder(dir.path().join("trash")),
            tss_delete::Protect::new(None, &root, &[]),
            tss_delete::Journal::at(dir.path().join("journal.jsonl")),
        );
        let mut app = app.with_changes(crate::delete::Changes {
            deleter: Some(std::sync::Arc::new(deleter)),
            replacer: None,
            between: None,
        });
        frame(&mut app);

        // Act: the folder taken away, the watch saying so; then the keys a
        // user presses about it, deleting the top item included.
        let moved = dir.path().join("moved");
        if gone == "renamed" {
            std::fs::rename(&root, &moved).expect("renamed");
        } else {
            std::fs::rename(&root, &moved).expect("set aside");
            std::fs::create_dir(&root).expect("a new folder of its name");
            std::fs::write(root.join("top.bin"), vec![9u8; 1_000]).expect("a new file of an old name");
        }
        feed.send(tss_watch::Changes {
            dirs: [root.clone()].into(),
            ..tss_watch::Changes::default()
        });
        settle_changes(&mut app, &sent);
        for k in [KeyCode::Home, KeyCode::Enter, KeyCode::Backspace, KeyCode::Char('d')] {
            press(&mut app, k);
        }
        until(&mut app, |a| a.capturing.is_none());
        press(&mut app, KeyCode::Char('y'));
        while crate::delete::poll(&mut app) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        for k in [
            KeyCode::Char('r'),
            KeyCode::Char('2'),
            KeyCode::Char('3'),
            KeyCode::Char('1'),
        ] {
            press(&mut app, k);
        }
        settle_changes(&mut app, &sent);

        // Assert: what was set aside is whole; nothing went to the Trash
        // but what is in the folder now, if anything; tss still draws.
        assert_eq!(
            std::fs::read(moved.join("top.bin")).expect("kept"),
            vec![2u8; 1_000],
            "{gone}"
        );
        assert!(moved.join("a/b/c/f.bin").exists(), "{gone}");
        let trashed: Vec<Vec<u8>> = std::fs::read_dir(dir.path().join("trash"))
            .map(|d| {
                d.filter_map(Result::ok)
                    .filter_map(|e| std::fs::read(e.path()).ok())
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            trashed.iter().all(|t| *t == vec![9u8; 1_000]),
            "{gone}: {} trashed",
            trashed.len()
        );
        assert!(!text(&frame(&mut app)).trim().is_empty());
    }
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
fn real_scan(root: &std::path::Path) -> tss_ingest::Engine {
    let scan = tss_scan::Scan::new(
        tss_scan::portable::Portable,
        root.to_owned(),
        tss_scan::ScanOptions::default(),
    );
    let mut engine = tss_ingest::Engine::new(&tss_scan::names::to_bytes(root.as_os_str()), tss_ingest::Keep::Tree);
    tss_fakefs::run_scan(&scan, 1, 1, |m| engine.apply(m));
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
        tss_os::fs::set_modified(&root.join(p), hour_ago).expect("an hour back");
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
        between: None,
    });
    frame(&mut app);
    let tree = app.tree().expect("a tree");
    let folder = tree.children(DirId::ROOT).next().expect("the folder");
    app.marks.insert(Item::file(DirId::ROOT, b"a.bin"));
    app.marks.insert(Item::Dir(folder));

    // Act
    press(&mut app, KeyCode::Char('d'));
    until_asking(&mut app);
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
        app.job().is_some_and(|m| m.starts_with("✔ moved 2 items")),
        "{:?}",
        app.job()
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
fn the_folders_size_shares_the_paths_line_while_both_fit_then_shortens_then_goes_under_the_path() {
    // Arrange: a real folder three levels down, opened.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, _, file, _) = watched_on_disk(dir.path());
    let tree = app.tree().expect("a tree");
    let deep = model::dir_at(tree, file.parent().expect("its folder")).expect("in the tree");
    let path: Vec<String> = std::iter::successors(Some(deep), |&d| tree.parent(d))
        .map(|d| tss_scan::names::escape(tree.name(d)).into_owned())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let path = path.join(" › ");
    let (size, items) = (crate::text::size(tree.totals(deep).allocated), tree.totals(deep).items);
    let full_items = format!("{items} items");
    app.open(deep, None);
    app.tick();
    let mut rows_at = |width: u16| {
        let area = ratatui::layout::Rect::new(0, 0, width, 20);
        let mut buf = Buffer::empty(area);
        frame::render(&mut app, &mut buf, area);
        crate::testing::screen_rows(&buf)
    };

    // Act: a wide screen; one four columns too narrow for the path and the
    // size as the wide one shows them; one barely wider than the path.
    let wide = rows_at(200);
    let shown = wide[1].trim();
    let path_width = crate::text::width(&path);
    let info = shown.strip_prefix(path.as_str()).unwrap_or_default().trim();
    let snug = rows_at((1 + path_width + 3 + crate::text::width(info) + 1 - 4) as u16);
    let narrow = rows_at((path_width as u16 + 4).max(60));

    // Assert: wide, one line holds both, the list right under it; snug,
    // still one line, the size shorter, with no spaces in its figures and
    // no word for the items; narrow, the path whole on its line and the
    // size whole on the one under it.
    assert!(
        shown.starts_with(&path) && info.contains(&size) && info.ends_with(&full_items),
        "{wide:#?}"
    );
    assert!(!wide[2].contains(&size), "{wide:#?}");
    assert!(snug[1].trim().starts_with(&path), "{snug:#?}");
    assert!(
        snug[1].contains(&size.replace(' ', "")) && !snug[1].contains("items"),
        "{snug:#?}"
    );
    assert!(!snug[2].contains(&size.replace(' ', "")), "{snug:#?}");
    assert_eq!(narrow[1].trim(), path, "{narrow:#?}");
    assert!(
        narrow[2].contains(&size) && narrow[2].contains(&full_items),
        "{narrow:#?}"
    );
}

#[test]
fn a_pattern_typed_in_the_filter_shows_only_what_it_keeps_in_the_list_and_the_breadcrumb() {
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
    let header = crate::testing::screen_rows(&list)[1..3].concat();
    assert!(header.contains(&format!("filter: {pattern}")), "{header}");
    assert!(header.contains(&crate::text::size(want)), "{header}");
}

#[test]
fn a_pattern_pasted_into_the_filter_is_typed_there_and_a_paste_anywhere_else_is_let_be() {
    // Arrange
    let mut app = app(Options {
        tab: Tab::Ncdu,
        ..Options::default()
    });
    frame(&mut app);
    let ext = common_extension(app.tree().expect("a tree"));
    let pattern = format!("*.{ext}");
    let paste = |app: &mut App, text: &str| {
        app.handle(&Event::Paste(text.to_owned()));
        frame(app);
    };

    // Act: a paste on the list, of keys that would act; then f, down to
    // Include, a pattern pasted with a second line; then up to the type,
    // which takes no typing, and a paste there.
    paste(&mut app, "dyo");
    let on_the_list = (app.overlay.clone(), app.message().map(str::to_owned));
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Down);
    paste(&mut app, &format!("{pattern}\nrm -rf everything"));
    let typed = app.filter.conditions().include.clone();
    press(&mut app, KeyCode::Up);
    paste(&mut app, "video");

    // Assert
    assert_eq!(on_the_list.0, None, "the paste was taken as keys");
    assert!(on_the_list.1.is_some_and(|m| m.contains("pasted text ignored")));
    assert_eq!(typed, pattern, "only the first line is typed");
    assert_eq!(app.filter.conditions().class, None, "a paste picked a type");
    assert_eq!(app.filter.conditions().include, pattern);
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
    press(&mut app, KeyCode::Char('3'));
    let tab = app.tab;
    press(&mut app, KeyCode::Backspace);
    let cleared = app.filter.conditions().class;
    press(&mut app, KeyCode::Left);
    let still = app.filter.conditions().class;
    press(&mut app, KeyCode::Char('q'));

    // Assert
    assert_eq!((first, second), (Some(FileClass::Video), Some(FileClass::Image)));
    assert_eq!(tab, Tab::Duplicates, "the drawer lets the tab keys through");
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
        (Tab::Ncdu, Some(Overlay::Filter { row: 2 }))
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
        between: None,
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
fn once_a_message_has_gone_nothing_but_the_room_left_is_due_and_nothing_is_to_draw() {
    // Arrange: a finished scan, and a message.
    let mut app = app(Options::default());
    frame(&mut app);
    app.say("something");
    let waiting = app.wake_in().is_some();

    // Act: the virtual clock moves on, each pass ticking and drawing a
    // frame as the loop would.
    app.now += 2.0;
    app.tick();
    frame(&mut app);
    app.now += MESSAGE_SECS;
    app.tick();
    frame(&mut app);

    // Assert
    assert!(waiting, "the message's end is due");
    assert!(!app.dirty, "nothing changed since the last frame");
    // Only the next ask of how much room is left, seconds off, whether or
    // not the last answer has come yet.
    let wake = app.wake_in();
    assert_eq!(
        wake,
        app.space.wake_in(app.now),
        "an idle interface has nothing else to do"
    );
    assert!(wake.is_none_or(|w| w > 0.0), "{wake:?}");
    assert_eq!(app.changes_shown(), crate::app::Shown::Nothing);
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

#[cfg(unix)]
#[test]
fn what_to_do_about_folders_macos_guards_is_about_this_terminal_or_over_ssh_the_far_macs_remote_login() {
    // Arrange: a folder whose opening is refused as macOS refuses one it
    // guards (EPERM, 1), at this machine and over SSH.
    use tss_scan::{EntryBatch, EntryFlags, EntryKind, RawEntry};
    let folder = RawEntry {
        kind: EntryKind::Dir,
        flags: EntryFlags::STATTED,
        ..RawEntry::default()
    };
    let shown = |over_ssh: bool| {
        let mut engine = tss_ingest::Engine::new(b"/Users/me", tss_ingest::Keep::Tree);
        let mut batch = EntryBatch::default();
        batch.push(b"Library", folder);
        let ids = tss_scan::DirIds::default();
        let (root, guarded) = (DirId::ROOT, ids.next());
        for m in [
            tss_scan::Message::Root {
                dir: root,
                entry: folder,
            },
            tss_scan::Message::Chunk {
                dir: root,
                batch,
                subdirs: vec![guarded],
            },
            tss_scan::Message::Close {
                dir: root,
                status: tss_scan::DirStatus::Listed,
            },
            tss_scan::Message::Close {
                dir: guarded,
                status: tss_scan::DirStatus::Unreadable {
                    error: 1,
                    operation: tss_scan::Operation::Open,
                },
            },
        ] {
            engine.apply(m);
        }
        let mut app = App::new(
            engine,
            Options {
                over_ssh,
                ..Options::default()
            },
        );
        frame(&mut app);

        // Act
        press(&mut app, KeyCode::Char('!'));
        text(&frame(&mut app)).split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let (here, far) = (shown(false), shown(true));

    // Assert
    assert!(here.contains("EPERM") && here.contains("Privacy & Security"), "{here}");
    assert!(!here.contains("Remote Login"), "{here}");
    assert!(far.contains("EPERM") && far.contains("Remote Login"), "{far}");
    assert!(!far.contains("Privacy & Security"), "{far}");
}

#[test]
fn a_folder_the_scan_gave_up_on_is_listed_as_timed_out_and_the_count_opens_the_errors() {
    // Arrange: a real threaded scan of a generated tree with a folder whose
    // opening never returns.
    use std::sync::Arc;
    let sim = Arc::new(tss_fakefs::generate(&tss_fakefs::Shape::new(3, 3_000)));
    let stuck = sim
        .ids()
        .find(|&id| {
            sim.entry(id).parent == Some(tss_fakefs::EntryId::ROOT)
                && matches!(&sim.entry(id).kind, tss_fakefs::Kind::Dir(d) if !d.unreadable)
        })
        .expect("a folder at the top");
    let mut faults = tss_fakefs::memfs::Faults::default();
    faults.set(stuck, tss_fakefs::memfs::Fault::HangOnOpen);
    let fs = tss_fakefs::memfs::MemFs::with_faults(Arc::clone(&sim), faults);
    let scan = Arc::new(tss_scan::Scan::new(
        fs,
        std::path::PathBuf::from("/"),
        tss_scan::ScanOptions::default(),
    ));
    let (send, receive) = tss_scan::queue::bounded(1_024);
    tss_scan::start(scan, 2, std::time::Duration::from_millis(200), send).expect("threads");
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut engine = tss_ingest::Engine::new(b"home", tss_ingest::Keep::Tree);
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
    let sim = Arc::new(tss_fakefs::generate(&tss_fakefs::Shape::new(4, 6_000)));
    let scan = tss_scan::Scan::new(
        tss_fakefs::memfs::MemFs::new(Arc::clone(&sim)),
        std::path::PathBuf::from("/"),
        tss_scan::ScanOptions::default(),
    );
    let mut messages = Vec::new();
    tss_fakefs::run_scan(&scan, 2, 4, |m| messages.push(m));
    let mut engine = tss_ingest::Engine::new(b"home", tss_ingest::Keep::Tree);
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
    let sim = Arc::new(tss_fakefs::generate(&tss_fakefs::Shape::new(6, 6_000)));
    let scan = tss_scan::Scan::new(
        tss_fakefs::memfs::MemFs::new(Arc::clone(&sim)),
        std::path::PathBuf::from("/"),
        tss_scan::ScanOptions::default(),
    );
    let mut messages = Vec::new();
    tss_fakefs::run_scan(&scan, 2, 6, |m| messages.push(m));
    let mut engine = tss_ingest::Engine::new(b"home", tss_ingest::Keep::Tree);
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
    assert!(bar.contains("1 ncdu") && !bar.contains("Duplicates"), "{bar}");
}

#[test]
fn when_the_scan_ends_the_list_is_sorted_at_once_whenever_it_was_last() {
    // Arrange: the list sorted part way through a scan.
    let sim = std::sync::Arc::new(tss_fakefs::generate(&tss_fakefs::Shape::new(8, 6_000)));
    let scan = tss_scan::Scan::new(
        tss_fakefs::memfs::MemFs::new(sim),
        std::path::PathBuf::from("/"),
        tss_scan::ScanOptions::default(),
    );
    let mut messages = Vec::new();
    tss_fakefs::run_scan(&scan, 2, 8, |m| messages.push(m));
    let mut engine = tss_ingest::Engine::new(b"home", tss_ingest::Keep::Tree);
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
fn the_largest_files_asked_for_as_a_scan_runs_are_the_whole_trees_however_soon_it_ends() {
    // Arrange: a scan of which nothing has come yet, or only part.
    let sim = std::sync::Arc::new(tss_fakefs::generate(&tss_fakefs::Shape::new(8, 6_000)));
    let largest = |come: usize| -> Vec<u64> {
        let scan = tss_scan::Scan::new(
            tss_fakefs::memfs::MemFs::new(std::sync::Arc::clone(&sim)),
            std::path::PathBuf::from("/"),
            tss_scan::ScanOptions::default(),
        );
        let mut messages = Vec::new();
        tss_fakefs::run_scan(&scan, 2, 8, |m| messages.push(m));
        let mut rest = messages.into_iter();
        let mut app = App::new(
            tss_ingest::Engine::new(b"home", tss_ingest::Keep::Tree),
            Options::default(),
        );
        for m in rest.by_ref().take(come) {
            app.engine.apply(m);
        }

        // Act: F, and the rest of the scan before the next pass of the loop.
        app.list.largest = true;
        frame(&mut app);
        for m in rest {
            app.engine.apply(m);
        }
        app.engine.wait_sorted();
        for _ in 0..200 {
            app.now += 0.05;
            frame(&mut app);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        until(&mut app, |a| !a.list.working());
        let view = app.view().expect("a tree");
        let rows = app.list.rows(view, DirId::ROOT, app.now);
        rows.iter().map(|r| r.entry(view).allocated).collect()
    };

    // Assert: what asking once it has all come gives.
    let whole = largest(usize::MAX);
    assert!(whole.len() > 100, "{} files", whole.len());
    for come in [0, 1, 40, 200] {
        assert_eq!(largest(come), whole, "with {come} messages come");
    }
}

#[test]
fn filtered_a_folded_folder_is_still_listed_its_size_unknown() {
    // Arrange: the biggest folder at the top folded, as the memory limit
    // folds one, and a filter on that keeps something elsewhere.
    let tss_ingest::Kept::Tree(mut tree) = scanned(7, 3_000).finish().expect("finished").kept else {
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
        tss_ingest::Engine::loaded(b"home", *tree),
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
    let sim = std::sync::Arc::new(tss_fakefs::generate(&tss_fakefs::Shape::new(3, 3_000)));
    let scanned_within = |limit: Option<u64>| {
        let scan = tss_scan::Scan::new(
            tss_fakefs::memfs::MemFs::new(std::sync::Arc::clone(&sim)),
            std::path::PathBuf::from("/"),
            tss_scan::ScanOptions::default(),
        );
        let mut engine = tss_ingest::Engine::new(b"home", tss_ingest::Keep::Tree).with_limit(limit);
        tss_fakefs::run_scan(&scan, 2, 3, |m| engine.apply(m));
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

/// The interface over the first half of a generated tree's scan, the scan
/// still running; and the rest of its messages.
fn half_scanned() -> (App, Vec<tss_scan::Message>) {
    let sim = std::sync::Arc::new(tss_fakefs::generate(&tss_fakefs::Shape::new(3, 3_000)));
    let scan = tss_scan::Scan::new(
        tss_fakefs::memfs::MemFs::new(sim),
        std::path::PathBuf::from("/"),
        tss_scan::ScanOptions::default(),
    );
    let mut first = Vec::new();
    tss_fakefs::run_scan(&scan, 2, 3, |m| first.push(m));
    let second = first.split_off(first.len() / 2);
    let mut engine = tss_ingest::Engine::new(b"home", tss_ingest::Keep::Tree);
    for m in first {
        engine.apply(m);
    }
    (App::new(engine, Options::default()), second)
}

/// The status bar, the frame's last row.
fn status(buf: &Buffer) -> String {
    let y = buf.area.bottom() - 1;
    (buf.area.left()..buf.area.right())
        .map(|x| buf[(x, y)].symbol())
        .collect()
}

#[test]
fn the_status_bar_says_a_scan_runs_only_once_it_has_run_a_second_so_a_quick_one_never_flashes() {
    // Arrange: two scans running (the user's 10 Dec run of `/`: folders
    // scanned again in a moment made the status bar flash "scanning").
    let (mut quick, rest) = half_scanned();
    let (mut slow, _) = half_scanned();

    // Act: one ends half a second in; the other is looked at as it runs.
    let mut quick_seen = vec![status(&frame(&mut quick))];
    quick.now = 0.5;
    quick_seen.push(status(&frame(&mut quick)));
    for m in rest {
        quick.scanning_engine().apply(m);
    }
    quick.scan_finished();
    quick_seen.push(status(&frame(&mut quick)));
    let mut slow_seen = vec![status(&frame(&mut slow))];
    let due = slow.wake_in();
    for at in [0.9, 1.1] {
        slow.now = at;
        slow_seen.push(status(&frame(&mut slow)));
    }

    // Assert: the quick one never said it was scanning, only the count of
    // items; the slow one did once it had run a second, and a frame was due
    // by then to say so.
    let items = STRINGS.status.items.split_once('}').expect("a count").1;
    for s in &quick_seen {
        assert!(!s.contains("scanning") && s.contains(items), "{s}");
    }
    assert!(!slow_seen[0].contains("scanning") && !slow_seen[1].contains("scanning"));
    assert!(slow_seen[2].contains("scanning"), "{}", slow_seen[2]);
    assert!(due.is_some_and(|d| d <= SCANNING_SHOWN_AFTER), "{due:?}");
}

#[test]
fn the_status_bar_s_rate_is_the_scan_s_own_however_long_tss_had_been_open_before_it() {
    // Arrange: a scan seen to begin an hour after tss opened, half the
    // tree there already.
    let (mut app, rest) = half_scanned();
    app.now = 3_600.0;
    let before = app.engine.progress().entries;
    frame(&mut app);

    // Act: two seconds on, more of it read.
    let few = rest.len() / 2;
    for m in rest.into_iter().take(few) {
        app.scanning_engine().apply(m);
    }
    app.now = 3_602.0;
    let says = status(&frame(&mut app));

    // Assert: what it read in those two seconds, a second.
    let read = app.engine.progress().entries - before;
    assert!(read > 20, "only {read} read, so this tests nothing");
    let rate = format!(" {}/s", crate::text::count(read / 2));
    assert!(says.contains(&rate), "{rate:?} not in {says}");
}

#[test]
fn whatever_the_rows_are_sorted_by_the_longest_bar_is_the_largest_item_s_and_the_others_are_in_proportion() {
    // Arrange: names in the opposite order to their sizes.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    for (name, size) in [("a.bin", 200_000), ("b.bin", 400_000), ("c.bin", 800_000)] {
        std::fs::write(root.join(name), vec![1u8; size]).expect("a file");
    }
    let bars = |sort, reverse| {
        let (engine, _) = crate::testing::on_disk(&root);
        let options = Options {
            look: crate::theme::Look {
                ncdu: tss_config::NcduBars::Classic,
                ..crate::theme::Look::default()
            },
            ..Options::default()
        };
        let mut app = App::new(engine, options);
        (app.list.sort, app.list.reverse) = (sort, reverse);
        let rows = crate::testing::screen_rows(&frame(&mut app));
        ["a.bin", "b.bin", "c.bin"].map(|name| {
            let row = rows.iter().find(|r| r.contains(name)).expect("its row");
            row.matches('#').count()
        })
    };

    for sort in [NcduSort::Name, NcduSort::Size, NcduSort::Items, NcduSort::Modified] {
        for reverse in [false, true] {
            // Act
            let [a, b, c] = bars(sort, reverse);

            // Assert: a quarter, half and all of the bar.
            assert!(
                c > 0 && b.abs_diff(c / 2) <= 1 && a.abs_diff(c / 4) <= 1,
                "{sort:?} {reverse}: {a} {b} {c}"
            );
        }
    }
}

#[test]
fn the_status_bar_says_how_much_room_is_left_on_the_volume_of_the_folder_on_screen() {
    // Arrange: a folder on disk, scanned.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(root.join("sub")).expect("a folder");
    std::fs::write(root.join("sub/a.txt"), b"some bytes").expect("a file");
    let (engine, _) = crate::testing::on_disk(&root);
    let mut app = App::new(engine, Options::default());
    let device = app.tree().expect("a tree").dir_device(DirId::ROOT);

    // Act: passes of the loop until the answer, asked off the loop, is in.
    until(&mut app, |a| a.space.free(device).is_some());
    let shown = text(&frame(&mut app));

    // Assert: what the volume says, as the status bar puts it.
    let free = app.space.free(device).expect("asked");
    let said = tss_strings::fill(STRINGS.status.available, &[("size", &crate::text::size(free))]);
    assert!(shown.contains(&said), "{said:?} not in {shown}");
    let close = tss_os::space::free(&root).expect("the volume says");
    assert!(free.abs_diff(close) < 1 << 30, "{free} against {close}");
}

#[test]
fn left_idle_the_interface_still_wakes_every_few_seconds_to_ask_how_much_room_is_left() {
    // Arrange: a folder on disk, scanned, and the room left known; then
    // nothing to draw, as when tss is left open while the disk changes.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    let (engine, _) = crate::testing::on_disk(&root);
    let mut app = App::new(engine, Options::default());
    let device = app.tree().expect("a tree").dir_device(DirId::ROOT);
    until(&mut app, |a| a.space.free(device).is_some());
    let asked = app.space.asked_at();

    // Act: the loop sleeps as long as it says it may, then makes a pass,
    // drawing nothing.
    let wait = app.wake_in();
    app.now += wait.unwrap_or(3_600.0);
    app.tick();

    // Assert: woken within seconds, and asked again.
    assert!(wait.is_some_and(|w| w <= 5.0), "{wait:?}");
    assert!(app.space.asked_at() > asked, "not asked again");
}

#[test]
fn space_marks_the_selected_item_and_moves_to_the_next_staying_on_the_last() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);
    let first = app.selected.expect("a first row");

    // Act
    press(&mut app, KeyCode::Char(' '));
    let after_first = (app.marks.clone(), app.selected);
    press(&mut app, KeyCode::Up);
    let second = {
        press(&mut app, KeyCode::Down);
        app.selected
    };
    press(&mut app, KeyCode::End);
    let last = app.selected.expect("a last row");
    press(&mut app, KeyCode::Char(' '));

    // Assert
    assert_eq!(after_first.0, [first].into());
    assert_ne!(after_first.1, Some(first), "Space stayed on the item it marked");
    assert_eq!(after_first.1, second, "Space didn't move to the next row");
    assert!(app.marks.contains(&last));
    assert_eq!(app.selected, Some(last), "Space moved off the last row");
}

#[test]
fn a_marked_row_is_drawn_inverted_where_colour_allows_and_dotted_where_not() {
    for palette in [Palette::Rgb, Palette::Fixed256, Palette::Ansi16, Palette::None] {
        // Arrange: the first row marked, and the cursor moved on to the
        // second; the third marked with the cursor on it.
        let mut app = app(Options {
            terminal: Terminal {
                palette,
                ..Terminal::default()
            },
            ..Options::default()
        });
        frame(&mut app);
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Up);

        // Act: a frame with the cursor on the third row, then on the
        // fourth, which isn't marked.
        let buf = frame(&mut app);
        press(&mut app, KeyCode::Down);
        let after = frame(&mut app);

        // Assert
        let (list, _) = app.regions.list.expect("the list drawn");
        let row = |buf: &Buffer, n: u16| {
            (list.x..list.right())
                .map(|x| buf[(x, list.y + n)].clone())
                .collect::<Vec<_>>()
        };
        let ground = |buf: &Buffer, n: u16| row(buf, n)[list.width as usize - 2].bg;
        let dotted = |n: u16| row(&buf, n).iter().any(|c| c.symbol() == "●");
        let (marked, plain, both) = (ground(&buf, 0), ground(&buf, 1), ground(&buf, 2));
        let chosen = ground(&after, 3);
        let tinted = matches!(palette, Palette::Rgb | Palette::Fixed256);
        if tinted {
            assert_ne!(marked, plain, "{palette:?}: a marked row looks like any other");
            assert_ne!(both, chosen, "{palette:?}: the chosen row hides its mark");
            assert_ne!(marked, chosen, "{palette:?}: marked looks chosen");
            let apart = |a: ratatui::style::Color, b: ratatui::style::Color| match (a, b) {
                (ratatui::style::Color::Rgb(r, g, b_), ratatui::style::Color::Rgb(r2, g2, b2)) => {
                    crate::color::Rgb(r, g, b_).lightness() - crate::color::Rgb(r2, g2, b2).lightness()
                }
                _ => 1.0,
            };
            assert!(
                apart(both, marked).abs() >= 0.1,
                "{palette:?}: the cursor hides on a marked row"
            );
        }
        assert_eq!(dotted(0), !tinted, "{palette:?}: the dot");
        assert_eq!(dotted(2), !tinted, "{palette:?}: the dot on the chosen row");
        assert!(!dotted(1) && !dotted(3), "{palette:?}: a dot on an unmarked row");
        assert_eq!(
            ground(&after, 2),
            marked,
            "{palette:?}: the mark's tint once the cursor left"
        );
        assert!(
            !row(&buf, 2).iter().any(|c| c.symbol() == "▌"),
            "{palette:?}: a bar on the cursor's row"
        );
        if palette == Palette::Rgb {
            let inverted = app.theme.accent_text.to_color();
            let name = row(&buf, 0).into_iter().rev().find(|c| !c.symbol().trim().is_empty());
            assert_eq!(
                name.map(|c| c.fg),
                Some(inverted),
                "the marked row's text isn't inverted"
            );
        }
    }
}

#[test]
fn esc_clears_the_marks_and_x_clears_the_filter_except_where_x_is_typed() {
    // Arrange: two items marked, and a filter on.
    let mut app = app(Options::default());
    frame(&mut app);
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char(' '));
    assert_eq!(app.marks.len(), 2);
    app.set_filter(tss_filter::Filter {
        include: "*.rs".into(),
        larger_than: 1 << 20,
        ..tss_filter::Filter::default()
    });
    assert!(app.filter.conditions().is_active());

    // Act
    press(&mut app, KeyCode::Esc);
    let marks = app.marks.len();
    press(&mut app, KeyCode::Char('x'));
    let filtered = app.filter.conditions().is_active();
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char('x'));
    let typed = app.filter.conditions().include.clone();
    press(&mut app, KeyCode::Esc);

    // Assert
    assert_eq!(marks, 0, "Esc clears the marks");
    assert!(!filtered, "x clears the filter");
    assert_eq!(typed, "x", "x is typed on the Include row");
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
        between: None,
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

#[test]
fn with_a_filter_on_one_changed_folder_refilters_only_it_and_the_folders_above_it() {
    // Arrange: a filter on, and a folder three levels down that changed.
    let (engine, sim, ids) = crate::testing::scan(11, 4_000);
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: std::sync::Mutex::new(ids),
        sent: std::sync::Arc::default(),
        focused: std::sync::Arc::default(),
    };
    let mut app = App::new(engine, Options::default());
    app.set_filter(tss_filter::Filter {
        larger_than: 1,
        ..tss_filter::Filter::default()
    });
    let tree = app.tree().expect("a tree");
    let changed = tree
        .top_down(DirId::ROOT)
        .into_iter()
        .find(|&d| std::iter::successors(Some(d), |&a| tree.parent(a)).count() == 4 && tree.file_count(d) > 0)
        .expect("a folder three levels down with files");
    let path = std::path::PathBuf::from(tss_scan::names::to_os(&tree.path(changed)));
    let (own, batch) = rescanner.listing(&path).expect("its listing");
    let before = app.filter.worked_out();

    // Act
    app.engine
        .relist(changed, &own, &batch)
        .expect("a tree")
        .expect("read again");
    app.refresh_filter();

    // Assert
    let worked = app.filter.worked_out() - before;
    assert!(worked <= 4, "{worked} folders filtered again for one that changed");
}

/// Every folder's sums through `app`'s filter, and through the same filter
/// worked out afresh.
fn filtered_and_fresh(app: &App) -> (Vec<tss_filter::Sums>, Vec<tss_filter::Sums>) {
    let tree = app.tree().expect("a tree");
    let matcher = app.filter.conditions().compile(0).expect("valid");
    let fresh = tss_filter::Filtered::new(tree, matcher);
    let kept = app.filter.filtered().expect("filtered");
    tree.top_down(DirId::ROOT)
        .into_iter()
        .map(|d| (kept.sums(d), fresh.sums(d)))
        .unzip()
}

#[test]
fn with_a_filter_on_folders_added_removed_grown_and_everything_scanned_again_keep_it_as_a_fresh_filter_has_it() {
    // Arrange: a filter on, the watch on the tree on disk.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, feed, file, sent) = watched_on_disk(dir.path());
    let root = dir.path().join("home");
    app.set_filter(tss_filter::Filter {
        include: "*.bin".into(),
        ..tss_filter::Filter::default()
    });
    let mut each = Vec::new();
    let mut tell = |app: &mut App, dirs: Vec<PathBuf>, rescan_all: bool| {
        feed.send(tss_watch::Changes {
            dirs: dirs.into_iter().collect(),
            rescan_all,
            ..tss_watch::Changes::default()
        });
        settle_changes(app, &sent);
        app.tick();
        each.push(filtered_and_fresh(app));
    };

    // Act: a folder with files comes, a file grows, a folder goes, then
    // the OS loses track and everything is scanned again.
    std::fs::create_dir_all(root.join("new/inner")).expect("folders");
    std::fs::write(root.join("new/inner/n.bin"), vec![3u8; 7_000]).expect("a file");
    std::fs::write(root.join("new/n.txt"), vec![3u8; 7_000]).expect("a file");
    tell(&mut app, vec![root.clone()], false);
    std::fs::write(&file, vec![1u8; 50_000]).expect("grown");
    tell(&mut app, vec![file.parent().expect("its folder").to_path_buf()], false);
    std::fs::remove_dir_all(root.join("a")).expect("gone");
    tell(&mut app, vec![root.clone()], false);
    std::fs::write(root.join("new/later.bin"), vec![4u8; 3_000]).expect("a file");
    tell(&mut app, Vec::new(), true);

    // Assert
    for (step, (kept, fresh)) in each.iter().enumerate() {
        assert_eq!(kept, fresh, "after step {step}");
    }
    let top = app.filter.passing().expect("a filter on");
    assert_eq!((top.files, top.apparent), (3, 1_000 + 7_000 + 3_000));
}

#[test]
fn on_a_big_tree_a_filter_is_worked_out_on_a_worker_the_last_result_showing_meanwhile() {
    // Arrange: more entries than are filtered at once.
    let mut app = App::new(crate::testing::scanned(5, 40_000), Options::default());
    let all = |larger_than| tss_filter::Filter {
        larger_than,
        ..tss_filter::Filter::default()
    };
    let wait = |app: &mut App| until(app, |a| a.filter.passing().is_some() && !a.filter.running());

    // Act
    app.set_filter(all(1));
    let at_first = app.filter.passing();
    wait(&mut app);
    let first = app.filter.passing().expect("worked out");
    app.set_filter(all(1 << 20));
    let meanwhile = app.filter.passing();
    wait(&mut app);
    let second = app.filter.passing().expect("worked out");

    // Assert
    assert_eq!(at_first, None, "nothing to show before the first result");
    assert_eq!(meanwhile, Some(first), "the last result shows meanwhile");
    assert!(second.files < first.files, "{second:?} against {first:?}");
    let (kept, fresh) = filtered_and_fresh(&app);
    assert_eq!(kept, fresh);
}

/// The simulator's rescanner, but a folder read again never answers, as on
/// a hung mount.
struct Hung(crate::testing::SimRescanner);

impl Rescanner for Hung {
    fn fresh(&self) -> DirId {
        self.0.fresh()
    }

    fn start(&self, path: PathBuf, root: DirId) -> std::io::Result<()> {
        self.0.start(path, root)
    }

    fn focus(&self, dirs: &[DirId]) {
        self.0.focus(dirs);
    }

    fn list(&self, _path: PathBuf, done: Listed) {
        // Held for good, as a thread stuck in a call would hold it.
        std::mem::forget(done);
    }

    fn everything(&self, estimate: Option<u64>) -> std::io::Result<tss_ingest::Engine> {
        self.0.everything(estimate)
    }
}

#[test]
fn a_changed_folder_that_never_answers_holds_nothing_up_and_is_reported_stuck() {
    // Arrange: a folder changed, whose reading never returns.
    let (engine, sim, ids) = crate::testing::scan(11, 4_000);
    let rescanner = Hung(crate::testing::SimRescanner {
        sim,
        ids: std::sync::Mutex::new(ids),
        sent: std::sync::Arc::default(),
        focused: std::sync::Arc::default(),
    });
    let (watch, feed) = tss_watch::Watch::manual(std::path::Path::new("home"), tss_watch::Reach::Whole);
    let mut app = App::new(engine, Options::default())
        .with_rescanner(Box::new(rescanner))
        .with_watch(watch);
    let tree = app.tree().expect("a tree");
    let folder = tree.children(DirId::ROOT).next().expect("a folder");
    let path = PathBuf::from(tss_scan::names::to_os(&tree.path(folder)));
    feed.send(tss_watch::Changes {
        dirs: [path.clone()].into(),
        ..tss_watch::Changes::default()
    });

    // Act: the change gathered, then read; then the stall timeout passes.
    app.watch_tick();
    app.now += 1.0;
    let asked = std::time::Instant::now();
    app.watch_tick();
    let took = asked.elapsed();
    app.now += 11.0;
    app.watch_tick();

    // Assert: asking took no time, and the folder is reported stuck.
    assert!(
        took < std::time::Duration::from_millis(50),
        "the interface waited {took:?}"
    );
    assert!(!app.scanning(), "nothing is scanned meanwhile");
    let stuck: Vec<Vec<u8>> = app.engine.stalls().into_iter().map(|(p, _)| p).collect();
    assert_eq!(stuck, [tss_scan::names::to_bytes(path.as_os_str()).into_owned()]);
}

#[test]
fn end_then_down_in_the_help_before_a_frame_stays_at_the_bottom() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);
    press(&mut app, KeyCode::Char('?'));
    press(&mut app, KeyCode::End);
    let bottom = text(&frame(&mut app));

    // Act: `End` again, then `Down` and `Page Down`, all in one pass.
    for code in [KeyCode::End, KeyCode::Down, KeyCode::PageDown] {
        app.handle(&Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }
    let after = text(&frame(&mut app));

    // Assert
    assert_eq!(after, bottom);
}

/// A real folder `home` with `files` in it, each 20,000 bytes, an hour old,
/// scanned, and the interface over it deleting into a stand-in Trash.
fn deleting_on_disk(dir: &tempfile::TempDir, files: &[&str]) -> (App, std::path::PathBuf) {
    let root = dir.path().join("home");
    for f in files {
        let path = root.join(f);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folders");
        std::fs::write(&path, vec![1u8; 20_000]).expect("a file");
    }
    let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3_600);
    for f in files {
        tss_os::fs::set_modified(&root.join(f), hour_ago).expect("an hour back");
    }
    let deleter = tss_delete::Deleter::new(
        tss_delete::Mode::Folder(dir.path().join("trash")),
        tss_delete::Protect::new(None, &root, &[]),
        tss_delete::Journal::at(dir.path().join("journal.jsonl")),
    );
    let mut app = App::new(real_scan(&root), Options::default()).with_changes(crate::delete::Changes {
        deleter: Some(std::sync::Arc::new(deleter)),
        replacer: None,
        between: None,
    });
    frame(&mut app);
    (app, root)
}

#[test]
fn a_marked_folder_and_a_file_marked_inside_it_are_counted_once_and_deleted_once() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, root) = deleting_on_disk(&dir, &["box/a.bin", "box/b.bin"]);
    let folder = app.tree().and_then(|t| t.children(DirId::ROOT).next()).expect("box");
    app.marks.insert(Item::Dir(folder));
    app.marks.insert(Item::file(folder, b"a.bin"));
    let size = app.tree().expect("a tree").totals(folder).allocated;

    // Act
    press(&mut app, KeyCode::Char('d'));
    until_asking(&mut app);
    let Some(Overlay::Delete { summary, .. }) = app.overlay.clone() else {
        panic!("the dialog");
    };
    press(&mut app, KeyCode::Char('y'));
    let start = std::time::Instant::now();
    while crate::delete::poll(&mut app) && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // Assert: one item, the folder, and nothing refused.
    assert_eq!((summary.items.clone(), summary.size), (vec![Item::Dir(folder)], size));
    assert!(!root.join("box").exists());
    assert!(
        app.job()
            .is_some_and(|m| m.starts_with("✔ moved 1 item") && !m.contains("refused")),
        "{:?}",
        app.job()
    );
}

#[test]
fn a_file_rewritten_after_the_dialog_opened_is_refused_though_its_size_and_time_are_the_same() {
    // Arrange: the dialog open on a file.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, root) = deleting_on_disk(&dir, &["a.bin"]);
    let path = root.join("a.bin");
    let seen = std::fs::metadata(&path).and_then(|m| m.modified()).expect("its time");
    app.marks.insert(Item::file(DirId::ROOT, b"a.bin"));
    press(&mut app, KeyCode::Char('d'));
    until_asking(&mut app);

    // Act: rewritten with as many bytes, its time put back, then confirmed.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(&path, vec![9u8; 20_000]).expect("rewritten");
    tss_os::fs::set_modified(&path, seen).expect("its time back");
    press(&mut app, KeyCode::Char('y'));
    let start = std::time::Instant::now();
    while crate::delete::poll(&mut app) && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // Assert: refused, and said so.
    assert!(path.exists(), "the rewritten file was deleted");
    assert_eq!(std::fs::read(&path).expect("there")[0], 9);
    assert!(
        app.message()
            .is_some_and(|m| m.contains("a.bin") && m.contains("changed")),
        "{:?}",
        app.message()
    );
}

#[test]
fn the_delete_dialog_on_a_short_terminal_draws_nothing_below_its_box() {
    // Arrange: a dialog with many notes, on a short screen.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (mut app, _root) = deleting_on_disk(&dir, &["a.bin"]);
    let notes: Vec<String> = (0..12).map(|i| format!("note number {i}")).collect();
    crate::delete::ask_for(
        &mut app,
        vec![Item::file(DirId::ROOT, b"a.bin")],
        notes,
        crate::delete::Asking::Trash,
    );
    let area = Rect::new(0, 0, 100, 14);

    // Act
    let mut buf = Buffer::empty(area);
    frame::render(&mut app, &mut buf, area);

    // Assert: the status bar, the last row, is the status bar's.
    let last: String = (0..area.width)
        .map(|x| buf[(x, area.bottom() - 1)].symbol().to_owned())
        .collect();
    assert!(!last.contains("note number"), "{last}");
}

/// The interface on the ncdu tab over `root`, deleting to a stand-in Trash
/// at `trash`: files `names` at the top, each of 9,000 bytes.
fn deleting_over(root: &std::path::Path, trash: &std::path::Path, names: &[&str]) -> App {
    std::fs::create_dir_all(root).expect("a folder");
    for name in names {
        if let Some(parent) = root.join(name).parent() {
            std::fs::create_dir_all(parent).expect("a folder");
        }
        std::fs::write(root.join(name), vec![7u8; 9_000]).expect("a file");
    }
    let deleter = tss_delete::Deleter::new(
        tss_delete::Mode::Folder(trash.to_owned()),
        tss_delete::Protect::new(None, root, &[]),
        tss_delete::Journal::at(trash.with_extension("journal")),
    );
    let mut app = App::new(
        real_scan(root),
        Options {
            tab: Tab::Ncdu,
            ..Options::default()
        },
    )
    .with_changes(crate::delete::Changes {
        deleter: Some(std::sync::Arc::new(deleter)),
        replacer: None,
        between: None,
    });
    frame(&mut app);
    app
}

/// Passes of the loop until the delete under way has ended.
fn deleted(app: &mut App) {
    let start = std::time::Instant::now();
    while crate::delete::poll(app) && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    frame(app);
}

#[test]
fn shift_d_deletes_for_good_only_on_its_third_press_and_y_and_enter_do_nothing_there() {
    // Arrange: two files marked.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
    let mut app = deleting_over(&root, &trash, &["a.bin", "b.bin"]);
    app.marks.insert(Item::file(DirId::ROOT, b"a.bin"));
    app.marks.insert(Item::file(DirId::ROOT, b"b.bin"));

    // Act: D; y and Enter; D; D.
    press(&mut app, KeyCode::Char('D'));
    until_asking(&mut app);
    let first = text(&frame(&mut app));
    press(&mut app, KeyCode::Char('y'));
    press(&mut app, KeyCode::Enter);
    let after_y_and_enter = (app.overlay.is_some(), root.join("a.bin").exists());
    press(&mut app, KeyCode::Char('D'));
    let second = text(&frame(&mut app));
    let after_second = root.join("a.bin").exists();
    press(&mut app, KeyCode::Char('D'));
    deleted(&mut app);

    // Assert: listed by name and asked twice, then gone for good, not to
    // the stand-in Trash.
    assert!(
        first.contains("Delete for good") && first.contains("Delete 2 items"),
        "{first}"
    );
    assert!(first.contains("a.bin") && first.contains("b.bin"), "{first}");
    assert!(first.contains("Sure? Press D again"), "{first}");
    assert_eq!(after_y_and_enter, (true, true));
    assert!(second.contains("Really sure? Press D again"), "{second}");
    assert!(after_second);
    assert!(!root.join("a.bin").exists() && !root.join("b.bin").exists());
    assert!(!trash.join("a.bin").exists() && !trash.join("b.bin").exists());
    assert!(
        app.job().is_some_and(|j| j.contains("deleted 2 items")),
        "{:?}",
        app.job()
    );
}

#[test]
fn escape_at_either_step_of_shift_d_keeps_everything() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
    let mut app = deleting_over(&root, &trash, &["a.bin"]);
    app.selected = Some(Item::file(DirId::ROOT, b"a.bin"));

    // Act: Esc at the first step; then at the second.
    press(&mut app, KeyCode::Char('D'));
    until_asking(&mut app);
    press(&mut app, KeyCode::Esc);
    let first = (app.overlay.is_none(), root.join("a.bin").exists());
    press(&mut app, KeyCode::Char('D'));
    until_asking(&mut app);
    press(&mut app, KeyCode::Char('D'));
    frame(&mut app);
    press(&mut app, KeyCode::Esc);
    deleted(&mut app);
    let second = (app.overlay.is_none(), root.join("a.bin").exists());

    // Assert
    assert_eq!(first, (true, true));
    assert_eq!(second, (true, true));
    assert!(app.deleting.is_none());
}

#[test]
fn d_on_what_is_in_the_trash_deletes_it_for_good_and_moves_what_is_beside_it() {
    // Arrange: the stand-in Trash inside the folder scanned, holding an old
    // file, and a file beside it.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    let trash = root.join("Trash");
    let mut app = deleting_over(&root, &trash, &["Trash/old.bin", "new.bin"]);
    let in_trash = app
        .tree()
        .and_then(|t| crate::model::dir_at(t, &trash))
        .expect("the Trash folder");
    app.marks.insert(Item::file(in_trash, b"old.bin"));
    app.marks.insert(Item::file(DirId::ROOT, b"new.bin"));

    // Act
    press(&mut app, KeyCode::Char('d'));
    until_asking(&mut app);
    let dialog = boxed(&frame(&mut app), tss_strings::STRINGS.delete.title).squashed();
    press(&mut app, KeyCode::Char('y'));
    deleted(&mut app);

    // Assert: the old file gone for good, the new one in the Trash.
    assert!(
        dialog.contains(&squashed("1 of them, in the Trash already, will be deleted for good")),
        "{dialog}"
    );
    let left: Vec<String> = std::fs::read_dir(&trash)
        .expect("the Trash")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!left.iter().any(|n| n.starts_with("old.bin")), "{left:?}");
    assert!(trash.join("new.bin").exists());
    let said = app.job().unwrap_or_default();
    assert!(
        said.contains("moved 1 item") && said.contains("deleted 1 item"),
        "{said}"
    );
}

#[test]
fn d_on_the_trash_itself_among_others_asks_about_what_is_in_it() {
    // Arrange: the stand-in Trash inside the folder scanned, holding a
    // folder and a file, marked with a file beside it.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    let trash = root.join("Trash");
    let mut app = deleting_over(&root, &trash, &["Trash/old/in.bin", "Trash/old.bin", "new.bin"]);
    let itself = app
        .tree()
        .and_then(|t| crate::model::dir_at(t, &trash))
        .expect("the Trash folder");
    app.marks.insert(Item::Dir(itself));
    app.marks.insert(Item::file(DirId::ROOT, b"new.bin"));

    // Act
    press(&mut app, KeyCode::Char('d'));
    until_asking(&mut app);
    let dialog = text(&frame(&mut app));
    press(&mut app, KeyCode::Char('y'));
    deleted(&mut app);

    // Assert: what was in it gone for good, the file beside it there now,
    // and nothing left marked.
    assert!(
        dialog.contains("Move 3 items") && dialog.contains("2 of them, in the Trash"),
        "{dialog}"
    );
    let left: Vec<String> = std::fs::read_dir(&trash)
        .expect("the Trash, still there")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["new.bin"]);
    assert!(app.marks.is_empty(), "{:?}", app.marks);
}

#[test]
fn d_on_an_empty_trash_says_it_is_empty() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    let trash = root.join("Trash");
    std::fs::create_dir_all(&trash).expect("the Trash");
    let mut app = deleting_over(&root, &trash, &["new.bin"]);
    let itself = app
        .tree()
        .and_then(|t| crate::model::dir_at(t, &trash))
        .expect("the Trash folder");
    app.selected = Some(Item::Dir(itself));

    // Act
    press(&mut app, KeyCode::Char('d'));
    until(&mut app, |a| a.capturing.is_none());
    let shown = text(&frame(&mut app));

    // Assert
    assert!(app.overlay.is_none(), "{shown}");
    assert!(shown.contains("the Trash is empty"), "{shown}");
    assert!(trash.exists());
}

#[test]
fn d_on_a_trash_the_scan_never_went_into_says_it_is_the_trash_not_that_it_is_empty() {
    use tss_scan::{DirStatus, Message, Operation};
    let unread = [
        DirStatus::OtherFs,
        DirStatus::Excluded,
        DirStatus::Firmlink,
        DirStatus::Unreadable {
            error: 13,
            operation: Operation::Open,
        },
    ];
    for status in unread {
        // Arrange: the stand-in Trash, holding a file, left out by the scan,
        // as one on another disk is with `-x`.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        let trash = root.join("Trash");
        std::fs::create_dir_all(&trash).expect("the Trash");
        std::fs::write(trash.join("old.bin"), b"thrown away").expect("a file");
        let scan = tss_scan::Scan::new(
            tss_scan::portable::Portable,
            root.clone(),
            tss_scan::ScanOptions::default(),
        );
        let mut engine = tss_ingest::Engine::new(&tss_scan::names::to_bytes(root.as_os_str()), tss_ingest::Keep::Tree);
        tss_fakefs::run_scan(&scan, 1, 1, |m| match m {
            Message::Chunk { dir, .. } if dir != DirId::ROOT => {}
            Message::Close { dir, .. } if dir != DirId::ROOT => engine.apply(Message::Close { dir, status }),
            other => engine.apply(other),
        });
        let mut app = App::new(engine, Options::default()).with_changes(crate::delete::Changes {
            deleter: Some(std::sync::Arc::new(tss_delete::Deleter::new(
                tss_delete::Mode::Folder(trash.clone()),
                tss_delete::Protect::new(None, &root, &[]),
                tss_delete::Journal::at(dir.path().join("journal")),
            ))),
            replacer: None,
            between: None,
        });
        let itself = app
            .tree()
            .and_then(|t| t.children(DirId::ROOT).next())
            .expect("the Trash folder");
        app.selected = Some(Item::Dir(itself));

        // Act
        press(&mut app, KeyCode::Char('d'));
        until(&mut app, |a| a.capturing.is_none());
        let shown = text(&frame(&mut app));
        press(&mut app, KeyCode::Char('y'));
        deleted(&mut app);
        let said = app.message().unwrap_or_default().to_owned();

        // Assert
        assert!(!shown.contains(STRINGS.delete.trash_empty), "{status:?}: {shown}");
        assert!(said.contains(STRINGS.protected.trash), "{status:?}: {said:?}\n{shown}");
        assert!(trash.join("old.bin").exists(), "{status:?}");
    }
}

#[test]
#[cfg(unix)]
fn a_path_is_copied_whole_when_the_folder_was_given_from_where_tss_was_started() {
    // Arrange: a folder given as it is reached from the one the tests run
    // in, as `tss ../x` gives it.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = std::fs::canonicalize(dir.path()).expect("its real path").join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    std::fs::write(root.join("a.bin"), b"x").expect("a file");
    let here = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .expect("where it runs");
    let up: PathBuf = here.components().skip(1).map(|_| "..").collect();
    let given = up.join(root.strip_prefix("/").expect("a whole path"));
    let mut app = App::new(crate::testing::on_disk(&given).0, Options::default());
    frame(&mut app);
    app.selected = Some(Item::file(DirId::ROOT, b"a.bin"));

    // Act: the file's path, and the folder's.
    press(&mut app, KeyCode::Char('y'));
    press(&mut app, KeyCode::Char('Y'));

    // Assert: each the same place read from anywhere.
    let copied: Vec<PathBuf> = app
        .requests
        .iter()
        .map(|r| match r {
            Request::Copy(text) => PathBuf::from(text),
            other => panic!("{other:?}"),
        })
        .collect();
    assert!(copied.iter().all(|p| p.is_absolute()), "{copied:?}");
    let real: Vec<PathBuf> = copied
        .iter()
        .map(|p| std::fs::canonicalize(p).expect("there"))
        .collect();
    assert_eq!(real, [root.join("a.bin"), root]);
}

#[test]
fn the_dialog_lists_every_item_marked_by_name() {
    // Arrange: ten files marked.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
    let names: Vec<String> = (0..10).map(|i| format!("file{i}.bin")).collect();
    let paths: Vec<String> = names.iter().map(|n| format!("sub/{n}")).collect();
    let mut app = deleting_over(&root, &trash, &paths.iter().map(String::as_str).collect::<Vec<_>>());
    let sub = app.tree().and_then(|t| t.children(DirId::ROOT).next()).expect("sub");
    for n in &names {
        app.marks.insert(Item::file(sub, n.as_bytes()));
    }

    // Act
    press(&mut app, KeyCode::Char('d'));
    until_asking(&mut app);
    let dialog = text(&frame(&mut app));

    // Assert: the list behind shows only the folder holding them.
    let named = names.iter().filter(|n| dialog.contains(n.as_str())).count();
    assert_eq!(named, names.len(), "{dialog}");
}

#[test]
fn every_tab_names_mark_trash_and_delete_at_the_bottom() {
    // Arrange: a screen wide enough for every hint.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (root, trash) = (dir.path().join("home"), dir.path().join("trash"));
    let mut app = deleting_over(&root, &trash, &["a.bin"]);
    let wide = Rect::new(0, 0, 220, 30);

    // Act / Assert
    for tab in [Tab::Ncdu, Tab::Smart, Tab::Duplicates] {
        app.tab = tab;
        app.tick();
        let mut buf = Buffer::empty(wide);
        crate::frame::render(&mut app, &mut buf, wide);
        let bottom = crate::testing::screen_rows(&buf).pop().expect("a last row");
        assert!(
            bottom.contains("trash") && bottom.contains("D delete"),
            "{tab:?}: {bottom}"
        );
    }
}

/// A line of the help: the keys at its start, drawn bold in the accent;
/// the columns from their end to the text after them; that text; the
/// line's ground; and the column its first letter is in, inside the box.
type HelpLine = (String, usize, String, ratatui::style::Color, usize);

/// The help as `area` shows it, searched for `search`, scrolled from its
/// top to its end: each line inside its box.
fn help_lines(area: ratatui::layout::Rect, search: &str) -> Vec<HelpLine> {
    let mut app = app(Options::default());
    frame(&mut app);
    let accent = app.theme.accent.to_color();
    let mut seen: Vec<Vec<HelpLine>> = Vec::new();
    for scroll in 0.. {
        app.overlay = Some(Overlay::Help {
            scroll,
            search: search.to_owned(),
        });
        let mut buf = Buffer::empty(area);
        crate::frame::render(&mut app, &mut buf, area);
        let row = |y: u16| (0..area.width).map(|x| buf[(x, y)].symbol()).collect::<Vec<_>>();
        let top = (0..area.height)
            .find(|&y| row(y).concat().contains(&format!("╭─ {}", app.words.help.title)))
            .expect("the help's box");
        let left = row(top).iter().position(|s| *s == "╭").expect("its corner") as u16;
        let right = row(top).iter().rposition(|s| *s == "╮").expect("its corner") as u16;
        let bottom = (top + 1..area.height)
            .find(|&y| buf[(left, y)].symbol() == "╰")
            .expect("its foot");
        // Inside its border a line is left blank above and below.
        let lines: Vec<_> = (top + 2..bottom - 1)
            .map(|y| {
                let cells: Vec<_> = (left + 1..right).map(|x| &buf[(x, y)]).collect();
                let key = |c: &ratatui::buffer::Cell| c.fg == accent;
                let start = cells.iter().position(|c| c.symbol() != " ");
                let keys: String = match start {
                    Some(s) if key(cells[s]) => cells[s..].iter().take_while(|c| key(c)).map(|c| c.symbol()).collect(),
                    _ => String::new(),
                };
                let after = start.map_or(0, |s| s + keys.chars().count());
                let gap = cells[after..].iter().take_while(|c| c.symbol() == " ").count();
                let what: String = cells[after + gap..].iter().map(|c| c.symbol()).collect();
                let what = what.trim_end().to_owned();
                (keys.trim_end().to_owned(), gap, what, cells[1].bg, start.unwrap_or(0))
            })
            .collect();
        if seen.last() == Some(&lines) {
            break;
        }
        seen.push(lines);
    }
    // Each screen is one line further down: its last line is new.
    let mut out = seen[0].clone();
    out.extend(seen[1..].iter().filter_map(|s| s.last().cloned()));
    out
}

#[test]
fn the_help_shows_every_key_whole_close_beside_what_it_does_entries_told_apart() {
    for (width, height) in [(141, 42), (80, 24)] {
        // Arrange
        let area = ratatui::layout::Rect::new(0, 0, width, height);
        let w = app(Options::default()).words;

        // Act
        let lines = help_lines(area, "");

        // Assert: each key of the table shown whole as an entry's keys.
        let shown: Vec<&str> = lines.iter().map(|l| l.0.as_str()).filter(|k| !k.is_empty()).collect();
        for row in crate::keys::ROWS.iter() {
            let label = row.label(w).replace('`', "");
            assert!(
                shown.contains(&label.as_str()),
                "{width}×{height}: {label:?} isn't shown whole: {shown:?}"
            );
        }
        for (keys, gap, what, ..) in &lines {
            if !keys.is_empty() && !what.is_empty() {
                assert!(*gap <= 15, "{width}×{height}: {keys:?} is {gap} columns from {what:?}");
            }
        }
        // An entry's lines on one ground; the next entry's on another. A
        // line of an entry has keys, or text further in than the keys.
        let of_entry = |l: &HelpLine| !l.0.is_empty() || (!l.2.is_empty() && l.4 > 2);
        for pair in lines.windows(2) {
            let (above, line) = (&pair[0], &pair[1]);
            if !of_entry(above) || !of_entry(line) {
                continue;
            }
            if line.0.is_empty() {
                assert_eq!(line.3, above.3, "{width}×{height}: {:?} split from its entry", line.2);
            } else {
                assert_ne!(
                    line.3, above.3,
                    "{width}×{height}: {:?} runs on from the entry above",
                    line.0
                );
            }
        }
        let esc = lines.iter().position(|l| l.0 == "Esc").expect("Esc listed");
        let said: String = lines[esc..]
            .iter()
            .take_while(|l| l.0 == "Esc" || l.0.is_empty())
            .map(|l| l.2.clone())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(said.contains("clear all marks"), "{width}×{height}: Esc says {said:?}");
    }
}

#[test]
fn esc_on_every_tab_closes_the_info_panel_first_then_clears_the_marks() {
    for tab in [Tab::Ncdu, Tab::Smart, Tab::Duplicates] {
        // Arrange: two items marked on the ncdu tab, then the tab shown with
        // the info panel open.
        let mut app = app(Options::default());
        frame(&mut app);
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Char(' '));
        app.tab = tab;
        app.info = true;
        frame(&mut app);

        // Act
        press(&mut app, KeyCode::Esc);
        let first = (app.info, app.marks.len());
        press(&mut app, KeyCode::Esc);

        // Assert
        assert_eq!(first, (false, 2), "{tab:?}: the first Esc");
        assert!(app.marks.is_empty(), "{tab:?}: the marks stayed");
    }
}

/// The help's entries among `lines`: each one's keys and what it does, its
/// lines joined.
fn help_entries(lines: &[HelpLine]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (keys, _, what, _, start) in lines {
        if !keys.is_empty() {
            out.push((keys.clone(), what.clone()));
        } else if !what.is_empty()
            && *start > 2
            && let Some(last) = out.last_mut()
        {
            last.1 = format!("{} {what}", last.1).trim().to_owned();
        }
    }
    out
}

#[test]
fn the_help_lists_only_what_its_search_finds_whatever_the_case_and_shows_it_all_again_once_cleared() {
    for (width, height) in [(141, 42), (80, 24)] {
        for search in ["mark", "MARK", "esc", "trash"] {
            // Arrange
            let area = ratatui::layout::Rect::new(0, 0, width, height);

            // Act
            let found = help_entries(&help_lines(area, search));
            let all = help_entries(&help_lines(area, ""));

            // Assert: what is listed holds the search; nothing that holds it
            // is left out.
            let holds = |(k, v): &(String, String)| format!("{k} {v}").to_lowercase().contains(&search.to_lowercase());
            assert!(!found.is_empty(), "{width}×{height}: {search:?} found nothing");
            for e in &found {
                assert!(holds(e), "{width}×{height}: {search:?} lists {e:?}");
            }
            let wanted = all.iter().filter(|e| holds(e)).count();
            assert_eq!(found.len(), wanted, "{width}×{height}: {search:?} left some out");
        }
    }
}

#[test]
fn in_the_help_letters_are_typed_into_its_search_esc_clears_it_and_then_closes_the_help() {
    // Arrange
    let mut app = app(Options::default());
    frame(&mut app);
    press(&mut app, KeyCode::Char('?'));
    let search = |app: &App| match &app.overlay {
        Some(Overlay::Help { search, .. }) => Some(search.clone()),
        _ => None,
    };

    // Act: letters that are keys elsewhere, q and ? among them; a paste;
    // then Esc, Esc.
    for c in "q?jk mark".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    let typed = search(&app);
    press(&mut app, KeyCode::Backspace);
    app.handle(&Event::Paste("s and more\nlines".to_owned()));
    let pasted = search(&app);
    let shown = text(&frame(&mut app));
    press(&mut app, KeyCode::Esc);
    let cleared = search(&app);
    press(&mut app, KeyCode::Esc);

    // Assert
    assert_eq!(typed.as_deref(), Some("q?jk mark"));
    assert_eq!(pasted.as_deref(), Some("q?jk mars and more"));
    assert!(shown.contains("No key matches"), "{shown}");
    assert_eq!(cleared.as_deref(), Some(""), "the first Esc closed the help");
    assert_eq!(app.overlay, None, "the second Esc left the help open");
    assert!(!app.quit);
}

#[test]
fn ctrl_or_cmd_backspace_and_ctrl_u_clear_the_help_search_and_a_filter_pattern_backspace_a_letter() {
    let clearing = [
        KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Backspace, KeyModifiers::SUPER),
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
    ];
    for clear in clearing {
        // Arrange: the help open; "mark" typed in its search.
        let mut app = app(Options::default());
        frame(&mut app);
        press(&mut app, KeyCode::Char('?'));
        for c in "mark".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        let search = |app: &App| match &app.overlay {
            Some(Overlay::Help { search, .. }) => Some(search.clone()),
            _ => None,
        };

        // Act: Backspace, then the clearing key; then the same in the
        // filter's Include.
        press(&mut app, KeyCode::Backspace);
        let one_less = search(&app);
        app.handle(&Event::Key(clear));
        frame(&mut app);
        let in_help = search(&app);
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('f'));
        press(&mut app, KeyCode::Down);
        for c in "*.rs".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        app.handle(&Event::Key(clear));
        frame(&mut app);

        // Assert: cleared, and the box still open.
        assert_eq!(one_less.as_deref(), Some("mar"), "{clear:?}");
        assert_eq!(
            in_help.as_deref(),
            Some(""),
            "{clear:?}: the search wasn't cleared, or the help closed"
        );
        assert_eq!(
            app.filter.conditions().include,
            "",
            "{clear:?}: the pattern wasn't cleared"
        );
        assert!(
            matches!(app.overlay, Some(Overlay::Filter { .. })),
            "{clear:?}: the filter closed"
        );
    }
}

/// An interface on nothing yet, opening on what `open` works out.
fn opening(open: Open, saved: bool) -> App {
    App::new(
        tss_ingest::Engine::new(b"home", tss_ingest::Keep::Tree),
        Options::default(),
    )
    .opening(open, saved)
}

#[test]
fn the_interface_is_drawn_and_answers_keys_before_what_it_opens_on_is_worked_out_then_shows_it() {
    // Arrange: what it opens on, a saved scan, given only once let go, as
    // reading one from the cache takes seconds.
    let (engine, sim, ids) = crate::testing::scan(12, 4_000);
    let items = engine.tree().expect("a tree").totals(DirId::ROOT).items;
    let rescanner = crate::testing::SimRescanner {
        sim,
        ids: ids.into(),
        sent: std::sync::Arc::default(),
        focused: std::sync::Arc::default(),
    };
    let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (go, wait) = crossbeam_channel::bounded::<()>(1);
    let open: Open = {
        let started = std::sync::Arc::clone(&started);
        Box::new(move |_| {
            started.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = wait.recv();
            Ok(Opened {
                engine,
                rescanner: Box::new(rescanner),
                watch: None,
                origin: Origin::Saved {
                    since: tss_os::time::unix_now() - 3_600,
                    cursor: 10,
                    then_stop: false,
                },
                begin: None,
            })
        })
    };
    let mut app = opening(open, true);

    // Act: a pass of the loop before any frame; then frames, and keys of
    // every kind, while it waits; then it is let go.
    app.tick();
    let before_a_frame = started.load(std::sync::atomic::Ordering::SeqCst);
    let first = text(&frame(&mut app));
    let keys = [
        KeyCode::Down,
        KeyCode::Enter,
        KeyCode::Backspace,
        KeyCode::Char(' '),
        KeyCode::Char('2'),
        KeyCode::Char('3'),
        KeyCode::Char('1'),
        KeyCode::Char('i'),
        KeyCode::Char('d'),
        KeyCode::Char('r'),
        KeyCode::Char('/'),
        KeyCode::Char('x'),
        KeyCode::Esc,
        KeyCode::Char('?'),
        KeyCode::Esc,
    ];
    for key in keys {
        press(&mut app, key);
    }
    until(&mut app, |_| started.load(std::sync::atomic::Ordering::SeqCst));
    let waiting = text(&frame(&mut app));
    go.send(()).expect("the opener waits");
    until(&mut app, |a| a.still_opening().is_none());
    let opened = text(&frame(&mut app));

    // Assert: nothing worked out before the first frame; the status bar
    // said what was coming meanwhile; then the tree, catching up.
    assert!(!before_a_frame, "worked out before the interface was drawn");
    for shown in [&first, &waiting] {
        assert!(shown.contains("opening the saved scan"), "{shown}");
    }
    assert_eq!(app.tree().map(|t| t.totals(DirId::ROOT).items), Some(items));
    assert!(opened.contains("catching up on the last"), "{opened}");
    assert!(!opened.contains("opening the saved scan"), "{opened}");
}

#[test]
fn an_opening_that_fails_says_why_and_the_interface_still_answers_and_quits() {
    // Arrange
    let mut app = opening(
        Box::new(|_| Err(std::io::Error::other("no threads to scan with"))),
        false,
    );

    // Act
    let first = text(&frame(&mut app));
    until(&mut app, |a| a.still_opening().is_none());
    let failed = text(&frame(&mut app));
    press(&mut app, KeyCode::Char('2'));
    press(&mut app, KeyCode::Char('q'));

    // Assert
    assert!(first.contains("starting the scan"), "{first}");
    assert!(failed.contains("no threads to scan with"), "{failed}");
    assert!(app.quit);
}

#[test]
fn q_quits_while_what_it_opens_on_is_still_being_worked_out() {
    // Arrange: an opening that never ends while the test runs.
    let (_hold, wait) = crossbeam_channel::bounded::<()>(1);
    let mut app = opening(
        Box::new(move |_| {
            let _ = wait.recv();
            Err(std::io::Error::other("let go"))
        }),
        true,
    );
    frame(&mut app);
    frame(&mut app);

    // Act
    press(&mut app, KeyCode::Char('q'));

    // Assert
    assert!(app.still_opening().is_some());
    assert!(app.quit);
}

#[test]
fn a_saved_scans_folders_show_first_and_where_you_went_and_what_you_marked_in_them_stay_when_their_files_come() {
    // Arrange: a saved scan's sections; the opener shows their folders,
    // then gives the whole tree only once let go.
    let (engine, _, _) = crate::testing::scan(12, 4_000);
    let s = engine.tree().expect("a tree").to_sections().expect("a finished tree");
    let outline = tss_ingest::Engine::loaded(b"home", tss_tree::Tree::outline(&s).expect("sound sections"));
    let whole = tss_ingest::Engine::loaded(b"home", tss_tree::Tree::from_sections(&s).expect("sound sections"));
    let (go, wait) = crossbeam_channel::bounded::<()>(1);
    let open: Open = Box::new(move |show| {
        show(outline);
        let _ = wait.recv();
        Ok(Opened {
            engine: whole,
            rescanner: Box::new(crate::testing::SimRescanner {
                sim: std::sync::Arc::new(tss_fakefs::generate(&tss_fakefs::Shape::new(12, 10))),
                ids: std::sync::Mutex::default(),
                sent: std::sync::Arc::default(),
                focused: std::sync::Arc::default(),
            }),
            watch: None,
            origin: Origin::Saved {
                since: tss_os::time::unix_now(),
                cursor: 10,
                then_stop: false,
            },
            begin: None,
        })
    });
    let mut app = opening(open, true);
    frame(&mut app);
    until(&mut app, |a| a.still_opening() == Some(Opening::Folders));
    let tree = app.tree().expect("the folders");
    let folder = tree
        .children(DirId::ROOT)
        .filter(|&d| tree.children(d).next().is_some())
        .max_by_key(|&d| tree.totals(d).items)
        .expect("a folder holding folders");
    let path = tree.path(folder);

    // Act: into the folder, a folder in it marked, d pressed, while the
    // files are read; then they come.
    app.selected = Some(Item::Dir(folder));
    press(&mut app, KeyCode::Enter);
    let marked = app
        .tree()
        .and_then(|t| t.children(folder).next())
        .expect("a folder in it");
    app.selected = Some(Item::Dir(marked));
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Char('d'));
    let shown = text(&frame(&mut app));
    let asked = app.overlay.is_some();
    let files_before = app.tree().map(|t| t.file_count(folder));
    go.send(()).expect("the opener waits");
    until(&mut app, |a| a.still_opening().is_none());
    let after = text(&frame(&mut app));

    // Assert: the folders, with their sizes, before the files; nothing
    // asked of what can't be acted on yet; then the same place and mark,
    // the files there.
    assert!(shown.contains("opening the saved scan: its files"), "{shown}");
    assert!(!asked, "a delete was asked of folders whose files aren't in:\n{shown}");
    assert_eq!(files_before, Some(0));
    let tree = app.tree().expect("the whole tree");
    assert_eq!(tree.path(app.cwd), path);
    assert!(app.marks.contains(&Item::Dir(marked)));
    assert_eq!(tree.path(marked)[..path.len()], path[..]);
    assert!(tree.file_count(folder) > 0 || tree.children(folder).count() > 0);
    assert!(!after.contains("opening the saved scan"), "{after}");
}

#[test]
fn with_nothing_pressed_while_a_saved_scans_folders_showed_it_opens_on_its_top_row_as_it_would_have() {
    // Arrange: a saved scan whose top row is a file, so its folders alone
    // start on another, and where an interface opened on it whole starts;
    // and the interface opened on it at once.
    let loaded = |s: &tss_tree::snapshot::Sections| {
        tss_ingest::Engine::loaded(b"home", tss_tree::Tree::from_sections(s).expect("sound sections"))
    };
    let dir = tempfile::tempdir().expect("a temporary folder");
    std::fs::create_dir_all(dir.path().join("folder/inner")).expect("folders");
    std::fs::write(dir.path().join("folder/small.bin"), [1u8; 100]).expect("a file");
    std::fs::write(dir.path().join("large.bin"), vec![1u8; 1 << 20]).expect("the largest");
    let s = crate::testing::on_disk(dir.path())
        .0
        .tree()
        .expect("a tree")
        .to_sections()
        .expect("a finished tree");
    let mut direct = App::new(loaded(&s), Options::default());
    frame(&mut direct);
    let outline = tss_ingest::Engine::loaded(b"home", tss_tree::Tree::outline(&s).expect("sound sections"));
    let whole = loaded(&s);
    let (go, wait) = crossbeam_channel::bounded::<()>(1);
    let open: Open = Box::new(move |show| {
        show(outline);
        let _ = wait.recv();
        Ok(Opened {
            engine: whole,
            rescanner: Box::new(crate::testing::SimRescanner {
                sim: std::sync::Arc::new(tss_fakefs::generate(&tss_fakefs::Shape::new(12, 10))),
                ids: std::sync::Mutex::default(),
                sent: std::sync::Arc::default(),
                focused: std::sync::Arc::default(),
            }),
            watch: None,
            origin: Origin::Saved {
                since: tss_os::time::unix_now(),
                cursor: 10,
                then_stop: false,
            },
            begin: None,
        })
    });
    let mut app = opening(open, true);

    // Act: frames only, while its folders show; then its files come.
    frame(&mut app);
    until(&mut app, |a| a.still_opening() == Some(Opening::Folders));
    let on_folders = app.selected;
    go.send(()).expect("the opener waits");
    until(&mut app, |a| a.still_opening().is_none());
    frame(&mut app);

    // Assert
    assert_ne!(on_folders, direct.selected);
    assert_eq!(app.selected, direct.selected);
}

#[test]
fn the_duplicates_search_waits_until_a_saved_scan_has_caught_up_then_finds_the_copy_made_since() {
    // Arrange: a saved scan's tree, catching up; since it was saved,
    // top.bin copied, which the replay names; the Duplicates tab open.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let (app, feed, _, sent) = watched_on_disk(dir.path());
    let root = dir.path().join("home");
    let mut app = app.catching_up(0, 10, false).with_finder(Box::new(|| {
        tss_duplicates::Finder::start(
            std::sync::Arc::new(tss_duplicates::Disk),
            2,
            tss_duplicates::Reading::default(),
        )
    }));
    app.dupes_settings.min_size = 1;
    std::fs::copy(root.join("top.bin"), root.join("copy.bin")).expect("a copy");
    press(&mut app, KeyCode::Char('3'));

    // Act: passes of the loop while catching up; then the replay names the
    // folder and ends, and the search runs.
    for _ in 0..30 {
        frame(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let while_catching_up = text(&frame(&mut app));
    feed.send(tss_watch::Changes {
        dirs: [root.clone()].into(),
        cursor: Some(20),
        ..tss_watch::Changes::default()
    });
    feed.send(tss_watch::Changes {
        history_done: true,
        cursor: Some(25),
        ..tss_watch::Changes::default()
    });
    settle_changes(&mut app, &sent);
    until(&mut app, |a| {
        a.catch_up().is_none() && a.dupes.as_ref().is_some_and(crate::duplicates::Dupes::done)
    });
    let found = text(&frame(&mut app));

    // Assert: nothing searched on the tree as saved; then the copy found.
    assert!(
        while_catching_up.contains(STRINGS.duplicates.caught_up_first),
        "{while_catching_up}"
    );
    assert!(found.contains("file ×2"), "{found}");
}
