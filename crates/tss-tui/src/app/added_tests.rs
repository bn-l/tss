//! Sorting by when items were added to their folders, and showing it: read
//! off a real disk on macOS, which alone keeps it, and not there elsewhere.

use crossterm::event::KeyCode;
use tss_scan::names;
use tss_strings::STRINGS;

use super::*;
use crate::testing::{frame, press, text};

/// The names listed in the folder on screen, in order, as they are shown.
fn listed(app: &App) -> Vec<String> {
    let view = app.view().expect("a tree");
    app.list
        .rows(view, app.cwd, app.now)
        .iter()
        .map(|r| names::escape(&r.entry(view).name).into_owned())
        .collect()
}

#[cfg(not(target_os = "macos"))]
#[test]
fn where_the_os_keeps_no_date_added_its_keys_do_nothing_and_nothing_offers_them() {
    // Arrange
    let mut app = App::new(crate::testing::scanned(11, 4_000), Options::default());
    let before = (text(&frame(&mut app)), listed(&app));

    // Act
    press(&mut app, KeyCode::Char('A'));
    press(&mut app, KeyCode::Char('a'));
    let after = (text(&frame(&mut app)), listed(&app));
    let help = crate::help::lines(&app);

    // Assert
    assert_eq!(app.message(), None);
    assert_eq!(after.1, before.1);
    assert!(before.0.contains("s n C M sort"), "{}", before.0);
    assert!(!after.0.contains(STRINGS.ncdu.added), "{}", after.0);
    assert!(
        help.iter().all(|(_, what)| *what != STRINGS.keys.sort_added),
        "{help:?}"
    );
    assert!(
        help.iter().all(|(_, what)| *what != STRINGS.keys.show_added),
        "{help:?}"
    );
}

#[cfg(target_os = "macos")]
mod on_macos {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::testing::{DiskRescanner, on_disk, screen_rows, until, window};
    use tss_config::NcduSort;

    /// A folder whose items came in this order: `first.txt`, `sub`,
    /// `second.txt`, and `old.iso`, moved in last though its bytes are ten
    /// years old.
    fn home(dir: &Path) -> PathBuf {
        let root = dir.join("home");
        std::fs::create_dir_all(&root).expect("a folder");
        let elsewhere = dir.join("old.iso");
        std::fs::write(&elsewhere, vec![1u8; 5_000]).expect("a file");
        let old = SystemTime::now() - Duration::from_secs(10 * 366 * 86_400);
        tss_os::fs::set_modified(&elsewhere, old).expect("set back");
        std::fs::write(root.join("first.txt"), vec![1u8; 900_000]).expect("a file");
        std::fs::create_dir(root.join("sub")).expect("a folder");
        std::fs::write(root.join("second.txt"), vec![1u8; 100_000]).expect("a file");
        std::fs::rename(&elsewhere, root.join("old.iso")).expect("moved in");
        // Neither what is put in a folder nor writing to a file adds it anew.
        std::fs::write(root.join("sub/inside.txt"), b"x").expect("a file");
        std::fs::write(root.join("sub/later.txt"), b"x").expect("a file");
        root
    }

    fn by_added() -> Options {
        Options {
            list: ListOptions {
                sort: NcduSort::Added,
                show_added: true,
                ..ListOptions::default()
            },
            ..Options::default()
        }
    }

    /// The interface over `root`, its folders read again from the disk.
    fn over(root: &Path, options: Options) -> App {
        let (engine, ids) = on_disk(root);
        App::new(engine, options).with_rescanner(Box::new(DiskRescanner {
            root: root.to_owned(),
            ids: ids.into(),
            sent: std::sync::Arc::default(),
        }))
    }

    /// Passes of the loop until the dates of the folder on screen are in.
    fn dated(app: &mut App) {
        until(app, |a| !a.list.undated(a.cwd));
        frame(app);
    }

    const NEWEST_FIRST: [&str; 4] = ["old.iso", "second.txt", "sub", "first.txt"];

    #[test]
    fn capital_a_lists_what_came_into_the_folder_last_first_again_reverses_it_and_both_are_saved() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = home(dir.path());
        let config = dir.path().join("config.json");
        let options = Options {
            config: Some(config.clone()),
            ..Options::default()
        };
        let mut app = over(&root, options);
        frame(&mut app);
        let by_size = listed(&app);

        // Act
        press(&mut app, KeyCode::Char('A'));
        let said = app.message().map(str::to_owned);
        dated(&mut app);
        let newest_first = listed(&app);
        press(&mut app, KeyCode::Char('A'));
        let oldest_first = listed(&app);
        press(&mut app, KeyCode::Char('t'));
        let folders_first = listed(&app);
        app.flush_settings();
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&config).expect("saved")).expect("JSON");

        // Assert
        let how = tss_strings::fill(STRINGS.message.sorted, &[("how", &STRINGS.message.by_added)]);
        assert_eq!(said, Some(how));
        assert_ne!(by_size, NEWEST_FIRST);
        assert_eq!(newest_first, NEWEST_FIRST);
        assert_eq!(oldest_first, ["first.txt", "sub", "second.txt", "old.iso"]);
        assert_eq!(folders_first, ["sub", "first.txt", "second.txt", "old.iso"]);
        assert_eq!(
            (&saved["ncdu"]["sort"], &saved["ncdu"]["reverse"]),
            (&"added".into(), &true.into())
        );
    }

    #[test]
    fn a_shows_when_each_item_was_added_not_when_it_was_changed_among_the_largest_files_too() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let mut app = over(&home(dir.path()), Options::default());
        press(&mut app, KeyCode::Char('m'));
        let row = |app: &mut App, name: &str| -> String {
            let rows = screen_rows(&frame(app));
            rows.into_iter().find(|r| r.contains(name)).expect("its row")
        };
        let today = STRINGS.age.today;
        let without = row(&mut app, "old.iso");

        // Act
        press(&mut app, KeyCode::Char('a'));
        let mut with = String::new();
        until(&mut app, |a| {
            let view = a.view().expect("a tree");
            a.list.listed(view, a.cwd, a.now).rows.len() == 4 && !a.list.working()
        });
        for _ in 0..200 {
            with = row(&mut app, "old.iso");
            if with.contains(today) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let headings = screen_rows(&frame(&mut app))[2].clone();
        press(&mut app, KeyCode::Char('F'));
        until(&mut app, |a| !a.list.working());
        let largest = [row(&mut app, "old.iso"), row(&mut app, "sub/later.txt")];

        // Assert
        assert!(!without.contains(today), "modified ten years ago: {without}");
        assert!(with.contains(today), "{with}");
        assert!(headings.contains(STRINGS.ncdu.added), "{headings}");
        for row in largest {
            assert!(row.contains(today), "{row}");
        }
    }

    #[test]
    fn turning_the_dates_on_among_the_largest_files_leaves_them_listed_and_the_cursor_where_it_was() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let mut app = over(&home(dir.path()), Options::default());
        press(&mut app, KeyCode::Char('F'));
        until(&mut app, |a| !a.list.working());
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        let (chosen, rows) = (app.selected, listed(&app));

        // Act
        press(&mut app, KeyCode::Char('a'));
        let at_once = (app.selected, listed(&app));
        until(&mut app, |a| !a.list.working());

        // Assert
        assert!(chosen.is_some());
        assert_eq!(at_once, (chosen, rows.clone()));
        assert_eq!((app.selected, listed(&app)), (chosen, rows));
    }

    #[test]
    fn a_file_moved_in_while_the_folder_shows_goes_to_the_top_and_the_cursor_stays_on_its_item() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = home(dir.path());
        let mut app = over(&root, by_added());
        dated(&mut app);
        press(&mut app, KeyCode::Down);
        let chosen = app.selected;
        assert_eq!(listed(&app), NEWEST_FIRST);

        // Act: one moved in, one taken away, and the oldest moved out and
        // back; then the folder read again, as the watch has it.
        std::fs::write(dir.path().join("late.bin"), b"late").expect("a file");
        std::fs::rename(dir.path().join("late.bin"), root.join("late.bin")).expect("moved in");
        std::fs::remove_file(root.join("old.iso")).expect("gone");
        std::fs::rename(root.join("first.txt"), dir.path().join("out")).expect("moved out");
        std::fs::rename(dir.path().join("out"), root.join("first.txt")).expect("moved back");
        app.read_again(DirId::ROOT);
        app.watch_tick();
        let now = ["first.txt", "late.bin", "second.txt", "sub"];
        until(&mut app, |a| listed(a) == now);

        // Assert
        assert!(chosen.is_some());
        assert_eq!(app.selected, chosen, "the cursor left second.txt");
    }

    #[test]
    fn a_folder_opened_before_its_dates_are_in_shows_at_once_and_the_cursor_ends_where_it_belongs() {
        // Arrange: no frame waits for the dates.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = home(dir.path());
        let open = || {
            let mut app = over(&root, by_added());
            app.list.patience = Duration::ZERO;
            app
        };
        let named = |app: &App| {
            let e = app.chosen().expect("chosen");
            String::from_utf8_lossy(&e.name).into_owned()
        };

        // Act: opened and left alone; the cursor moved before they are in;
        // and back up from a folder in it.
        let mut alone = open();
        frame(&mut alone);
        let at_once = listed(&alone).len();
        dated(&mut alone);
        let mut moved = open();
        frame(&mut moved);
        press(&mut moved, KeyCode::Down);
        let to = named(&moved);
        dated(&mut moved);
        let mut back = open();
        dated(&mut back);
        let sub = back.tree().expect("a tree").children(DirId::ROOT).next().expect("sub");
        back.open(sub, None);
        dated(&mut back);
        press(&mut back, KeyCode::Backspace);
        dated(&mut back);

        // Assert
        assert_eq!(at_once, 4, "the folder's items weren't shown until their dates were in");
        for app in [&alone, &moved, &back] {
            assert_eq!(listed(app), NEWEST_FIRST);
        }
        assert_eq!(named(&alone), "old.iso", "the first row isn't the one chosen");
        assert_eq!(named(&moved), to, "the cursor left the item it was moved to");
        assert_eq!(named(&back), "sub", "going up lost the folder come from");
    }

    #[test]
    fn opened_by_date_added_a_folder_scanned_between_two_frames_is_in_order_the_cursor_at_its_top() {
        // Arrange: the interface before anything of the scan has come.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = home(dir.path());
        let scan = tss_scan::Scan::new(
            tss_scan::portable::Portable,
            root.clone(),
            tss_scan::ScanOptions::default(),
        );
        let mut messages = Vec::new();
        tss_fakefs::run_scan(&scan, 1, 1, |m| messages.push(m));
        let engine = Engine::new(&names::to_bytes(root.as_os_str()), tss_ingest::Keep::Tree);
        let mut app = App::new(engine, by_added());
        frame(&mut app);

        // Act: all of it before the next.
        for m in messages {
            app.engine.apply(m);
        }
        for _ in 0..200 {
            app.now += 0.05;
            frame(&mut app);
            std::thread::sleep(Duration::from_millis(1));
        }

        // Assert
        assert_eq!(listed(&app), NEWEST_FIRST);
        assert_eq!(app.selected, Some(Item::file(DirId::ROOT, b"old.iso")));
    }

    #[test]
    fn a_folder_gone_from_the_disk_since_its_scan_is_listed_by_name_and_nothing_is_said_of_the_disk() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = home(dir.path());
        let mut app = over(&root, Options::default());
        frame(&mut app);
        std::fs::rename(&root, dir.path().join("moved away")).expect("gone");

        // Act
        press(&mut app, KeyCode::Char('A'));
        dated(&mut app);

        // Assert
        assert_eq!(listed(&app), ["first.txt", "old.iso", "second.txt", "sub"]);
        assert_ne!(app.message(), Some(STRINGS.message.none_added));
    }

    #[test]
    fn items_with_odd_names_are_in_their_places_by_date_too() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        std::fs::create_dir_all(&root).expect("a folder");
        let names = [
            "zz",
            "new\nline",
            "\u{1b}[31mred",
            "naïve",
            "nai\u{308}f",
            ".hidden",
            " ",
            "-rf",
            "🦀",
            "aa",
        ];
        for name in names {
            std::fs::write(root.join(name), b"x").expect("a file");
        }
        let mut app = over(&root, by_added());

        // Act
        dated(&mut app);

        // Assert
        let mut newest_first: Vec<String> = names.iter().map(|n| names::escape(n.as_bytes()).into_owned()).collect();
        newest_first.reverse();
        assert_eq!(listed(&app), newest_first);
    }

    #[test]
    fn with_every_column_on_the_names_keep_their_room_in_a_window_of_any_size() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let mut app = over(&home(dir.path()), by_added());
        dated(&mut app);
        press(&mut app, KeyCode::Char('c'));
        press(&mut app, KeyCode::Char('m'));

        // Act: every width, in windows from one row up.
        for h in [1, 2, 3, 5, 8, 24] {
            for w in 1..=140 {
                let rows = screen_rows(&window(&mut app, w, h));

                // Assert: the row of the item last added, its name whole.
                if h >= 8 && w >= 40 {
                    assert!(
                        rows.iter().any(|r| r.contains("old.iso")),
                        "{w}×{h}:\n{}",
                        rows.join("\n")
                    );
                }
            }
        }
        let wide = screen_rows(&window(&mut app, 140, 24)).join("\n");
        let heading = format!("{} {}", STRINGS.ncdu.added, STRINGS.ncdu.descending);
        assert!(wide.contains(&heading), "{wide}");
    }

    #[test]
    fn a_scan_opened_from_a_file_or_the_demo_has_no_dates_added_and_says_so_when_asked() {
        // Arrange: each set to be sorted by them, as another run left it.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = home(dir.path());
        let modes = [
            Options {
                view_only: true,
                ..by_added()
            },
            Options {
                demo: true,
                ..by_added()
            },
        ];
        for options in modes {
            for key in ['A', 'a'] {
                let mut app = over(&root, options.clone());
                frame(&mut app);
                let before = listed(&app);

                // Act
                press(&mut app, KeyCode::Char(key));
                let after = text(&frame(&mut app));

                // Assert: by size, as nothing here has such a date.
                assert_eq!(before[0], "first.txt", "{key}: not by size: {before:?}");
                assert_eq!(listed(&app), before, "{key}");
                assert_eq!(app.message(), Some(STRINGS.message.no_added), "{key}");
                assert!(!after.contains(STRINGS.ncdu.added), "{key}: {after}");
            }
        }
    }

    #[test]
    fn copies_and_matches_asked_about_again_keep_their_dates_until_their_folder_changes() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = home(dir.path());
        let mut app = over(&root, Options::default());
        frame(&mut app);
        let item = Item::file(DirId::ROOT, b"first.txt");
        let path = root.join("first.txt");
        let cancel = crate::background::Cancel::default();
        let about = |app: &App, known: &crate::added::Asked| {
            let asked = [(item, path.as_path())].into_iter();
            known
                .about(app.tree().expect("a tree"), asked, &cancel)
                .expect("not told to stop")
        };

        // Act: asked; asked again once it was moved out and back, before the
        // tree knows; and after.
        let first = about(&app, &crate::added::Asked::default());
        std::fs::rename(&path, dir.path().join("out")).expect("moved out");
        std::fs::rename(dir.path().join("out"), &path).expect("moved back");
        std::fs::write(root.join("another"), b"x").expect("a file");
        let before = about(&app, &first);
        app.read_again(DirId::ROOT);
        app.watch_tick();
        frame(&mut app);
        let after = about(&app, &before);

        // Assert
        assert!(first.of(item).is_some());
        assert_eq!(before.of(item), first.of(item), "asked of the disk again");
        assert!(after.of(item) > first.of(item), "{after:?} not later than {first:?}");
    }
}
