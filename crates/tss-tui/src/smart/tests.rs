//! The Smart tab end to end (PLAN_responsive-interface.md, 8.7): a real
//! home folder in a temporary folder, scanned, matched on the tab's worker,
//! and acted on with keys as the user would.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossterm::event::KeyCode;
use tss_scan::DirId;
use tss_smart::{Os, Places, RULES, Rule};

use super::*;
use crate::app::Options;
use crate::testing::{AREA, frame, on_disk, press, screen_rows, spinning, text, until, until_asking};
use tss_strings::STRINGS;

/// A home folder: its folder, and its path as the scan sees it.
struct Home {
    dir: tempfile::TempDir,
    root: PathBuf,
}

/// Writes `bytes` at `rel` below `root`, making the folders above it.
fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("a folder above")).expect("make the folders");
    std::fs::write(path, bytes).expect("write the file");
}

const TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n";

/// The system's folder of caches below a home folder, as [`rules`] has
/// it: one safe to empty on every system. On Windows not where it is there,
/// in `AppData`, all of which tss refuses to delete.
const CACHES: &str = if cfg!(target_os = "macos") {
    "Library/Caches"
} else if cfg!(windows) {
    "Temp"
} else {
    ".cache"
};

/// A home folder holding, all of it two months old:
/// - `proj/node_modules`, beside its lockfile: regenerable, suggested;
/// - [`CACHES`], the system's caches: safe, suggested;
/// - `cache`, tagged as a cache, which says what may be, not what is: to
///   review, not suggested;
/// - `loose/node_modules`, with no lockfile: to review, not suggested;
/// - `.config/tool`, a tagged cache in a protected folder;
/// - `keep.txt`, nothing.
fn home() -> Home {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    put(&root, "proj/package.json", b"{}");
    put(&root, "proj/package-lock.json", b"{}");
    put(&root, "proj/node_modules/x/index.js", &[1; 9_000]);
    put(&root, &format!("{CACHES}/app/blob"), &[4; 20_000]);
    put(&root, "cache/CACHEDIR.TAG", TAG);
    put(&root, "cache/blob", &[2; 30_000]);
    put(&root, "loose/package.json", b"{}");
    put(&root, "loose/node_modules/y/index.js", &[3; 5_000]);
    put(&root, ".config/tool/CACHEDIR.TAG", TAG);
    put(&root, "keep.txt", b"kept");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60 * 86_400);
    for e in walk(&root) {
        tss_os::fs::set_modified(&e, old).expect("two months back");
    }
    let root = its_path(&root);
    Home { dir, root }
}

/// `root` with no link in it, as tss is given a home folder: on Windows,
/// without the `\\?\` a path made canonical begins with there.
fn its_path(root: &Path) -> PathBuf {
    let path = root.canonicalize().expect("its path");
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(plain) => PathBuf::from(plain),
        None => path,
    }
}

/// Everything at and below `root`, deepest first.
fn walk(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(root).expect("a folder").flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            out.extend(walk(&e.path()));
        }
        out.push(e.path());
    }
    out.push(root.to_owned());
    out
}

/// The built-in rules, any size worth suggesting, for a home at `home`, the
/// system's folder of caches taken for safe, as its own rules' are. On
/// Windows, those not yet checked there too, which are off in tss: these
/// tests are of the tab, not of which rules are on.
fn rules(home: &Path) -> Arc<Rules> {
    let any_size: Vec<Rule> = RULES
        .iter()
        .map(|r| Rule {
            min_size: 0,
            safety: if r.id == "sys.user-caches" {
                Safety::Safe
            } else {
                r.safety
            },
            verified: if cfg!(windows) { r.platforms } else { r.verified },
            ..*r
        })
        .collect();
    let rules: &'static [Rule] = Box::leak(any_size.into_boxed_slice());
    let home = home.to_string_lossy().into_owned();
    // Windows has its caches where TEMP says; the others, below home.
    let env = vec![("TEMP".to_owned(), format!("{home}/{CACHES}"))];
    let places = Places::on(Os::here(), Some(home), env);
    Arc::new(Rules::new(rules, Os::here(), &places))
}

/// The interface over `home`, on the Smart tab, deleting into a stand-in
/// Trash beside it and refusing tss's protected paths, its matches in.
fn app(home: &Home, options: Options) -> App {
    let (engine, _) = on_disk(&home.root);
    let deleter = tss_delete::Deleter::new(
        tss_delete::Mode::Folder(home.dir.path().join("trash")),
        tss_delete::Protect::new(Some(&home.root), &home.root, &[]),
        tss_delete::Journal::at(home.dir.path().join("journal.jsonl")),
    );
    let mut app = App::new(
        engine,
        Options {
            tab: Tab::Smart,
            smart: Some(rules(&home.root)),
            ..options
        },
    )
    .with_changes(crate::delete::Changes {
        deleter: Some(Arc::new(deleter)),
        replacer: None,
        between: None,
    });
    until(&mut app, |a| a.smart.matches().is_some());
    app
}

/// Each match: its path below the home folder, and its level.
fn listed(app: &App, home: &Home) -> Vec<(String, Level)> {
    app.smart
        .items()
        .iter()
        .map(|m| (below(home, &m.found.path), m.level()))
        .collect()
}

/// `path` below the home folder, its names joined by `/` as the tests
/// write paths, on any system.
fn below(home: &Home, path: &Path) -> String {
    path.strip_prefix(&home.root)
        .expect("below the home folder")
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// `rel`, written with `/`, as the system writes it on screen.
fn shown(rel: &str) -> String {
    rel.replace('/', std::path::MAIN_SEPARATOR_STR)
}

/// The item of the match at `rel` below the home folder.
fn item(app: &App, home: &Home, rel: &str) -> Item {
    app.smart
        .items()
        .iter()
        .find(|m| m.found.path == home.root.join(rel))
        .map(Match::item)
        .unwrap_or_else(|| panic!("{rel} matched"))
}

/// Moves the cursor to the line `is` picks.
fn choose(app: &mut App, is: impl Fn(&App, Row) -> bool) {
    let rows = app.smart.rows().to_vec();
    let at = rows.iter().position(|&r| is(app, r)).expect("a line to choose");
    app.smart.choose(at);
}

/// The line of the match at `rel`, opening its category first.
fn choose_item(app: &mut App, home: &Home, rel: &str) {
    let path = home.root.join(rel);
    let category = app
        .smart
        .items()
        .iter()
        .find(|m| m.found.path == path)
        .map(|m| m.groups()[1])
        .expect("a match there");
    if !app.smart.open(category) {
        app.smart.toggle(category);
    }
    choose(
        app,
        |a, r| matches!(r, Row::Item(i) if a.smart.items()[i].found.path == path),
    );
}

#[test]
fn the_matches_are_grouped_by_level_protected_last_and_none_is_ticked_as_the_tab_opens() {
    // Arrange
    let home = home();

    // Act
    let mut app = app(&home, Options::default());
    let screen = text(&frame(&mut app));

    // Assert
    let mut found = listed(&app, &home);
    found.sort();
    let mut wanted = vec![
        (".config/tool".to_owned(), Level::Protected),
        (CACHES.to_owned(), Level::Safe),
        ("cache".to_owned(), Level::Review),
        ("loose/node_modules".to_owned(), Level::Review),
        ("proj/node_modules".to_owned(), Level::Regenerable),
    ];
    wanted.sort();
    assert_eq!(found, wanted);
    let levels: Vec<Level> = app.smart.items().iter().map(Match::level).collect();
    assert!(levels.is_sorted(), "{levels:?}");
    assert!(app.marks.is_empty());
    assert!(
        screen.contains(STRINGS.smart.safe) && screen.contains(STRINGS.smart.protected),
        "{screen}"
    );
}

#[test]
fn capital_s_ticks_exactly_the_suggested_items_and_the_label_shows_what_they_free() {
    // Arrange
    let home = home();
    let mut app = app(&home, Options::default());
    let suggested = [item(&app, &home, "proj/node_modules"), item(&app, &home, CACHES)];
    let tree = app.tree().expect("a tree");
    let frees: u64 = suggested
        .iter()
        .map(|&i| model::entry(tree, i).expect("there").allocated)
        .sum();

    // Act
    press(&mut app, KeyCode::Char('S'));
    let bar = text(&frame(&mut app)).chars().take(140).collect::<String>();

    // Assert
    assert_eq!(app.marks, suggested.into_iter().collect());
    assert!(
        bar.contains(&format!("Smart  ✔ {}", text::size(frees))),
        "{bar}\n{}",
        app.smart.found.waiting_for()
    );
    assert_eq!(app.smart.matches().map(|m| m.suggested), Some(frees));
}

#[cfg(unix)]
#[test]
fn capital_s_counts_a_suggested_item_inside_another_with_it_as_the_dialog_does() {
    // Arrange: pip's cache in the system's folder of caches, both safe.
    let home = home();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60 * 86_400);
    put(&home.root, &format!("{CACHES}/pip/http/a"), &[5; 9_000]);
    for e in walk(&home.root) {
        tss_os::fs::set_modified(&e, old).expect("two months back");
    }
    let mut app = app(&home, Options::default());
    let suggested = app.smart.items().iter().filter(|m| m.suggested()).count();

    // Act
    press(&mut app, KeyCode::Char('S'));
    let said = app.message().unwrap_or_default().to_owned();
    press(&mut app, KeyCode::Char('d'));
    let asked = crate::testing::asked_about(&mut app).expect("the dialog").len();

    // Assert
    assert_eq!((suggested, asked), (3, 2), "pip's goes with the folder holding it");
    let (before, _) = STRINGS.smart.ticked.split_once("{count}").expect("a count");
    assert!(
        said.starts_with(&format!("{before}{asked} ")),
        "{said:?}, asked about {asked}"
    );
}

#[test]
fn the_info_panel_tells_of_the_match_chosen_here_not_of_what_is_chosen_on_another_tab() {
    // Arrange: a file chosen on the ncdu tab.
    let home = home();
    let mut app = app(&home, Options::default());
    app.selected = Some(Item::file(DirId::ROOT, b"keep.txt"));
    app.info = true;

    // Act
    choose_item(&mut app, &home, "proj/node_modules");
    let shown = screen_rows(&frame(&mut app));

    // Assert: in the panel, the right of the screen, 44 columns wide.
    let panel: Vec<String> = shown
        .iter()
        .map(|row| row.chars().skip(row.chars().count() - 44).collect())
        .collect();
    let has = |name: &str| panel.iter().any(|row| row.contains(name));
    assert!(has("node_modules") && !has("keep.txt"), "{}", panel.join("\n"));
}

#[test]
fn the_scanned_folder_itself_a_match_is_shown_by_its_whole_path_not_as_a_blank_row() {
    // Arrange: tss opened on the system's folder of caches.
    let home = home();
    let caches = home.root.join(CACHES);
    let (engine, _) = on_disk(&caches);
    let mut app = App::new(
        engine,
        Options {
            tab: Tab::Smart,
            smart: Some(rules(&home.root)),
            ..Options::default()
        },
    );
    until(&mut app, |a| a.smart.found.settled());

    // Act
    choose_item(&mut app, &home, CACHES);
    let buf = frame(&mut app);

    // Assert: on the line chosen, whose ground says so, its last folders at
    // least, however short the rest is cut.
    let chosen = app.theme.chrome_hi.to_color();
    let line: String = (0..AREA.height)
        .find(|&y| buf[(AREA.width - 2, y)].bg == chosen)
        .map(|y| (0..AREA.width).map(|x| buf[(x, y)].symbol()).collect())
        .expect("a line chosen");
    let name = shown_end(&caches);
    assert!(
        line.contains(&name),
        "{name:?} not in {line:?}:\n{}",
        screen_rows(&buf).join("\n")
    );
}

/// The last folder of `path` as the list shows it, with the one above.
fn shown_end(path: &Path) -> String {
    let mut last: Vec<String> = path
        .components()
        .rev()
        .take(2)
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    last.reverse();
    last.join(std::path::MAIN_SEPARATOR_STR)
}

#[test]
fn a_folder_tagged_only_to_keep_it_out_of_backups_is_left_to_review_and_capital_s_leaves_it() {
    // Arrange: a folder of the user's own tagged as a cache, as people tag
    // VM images and datasets so borg and restic leave them out of backups;
    // as old as everything else, so its age suggests nothing.
    let home = home();
    put(&home.root, "vms/CACHEDIR.TAG", TAG);
    put(&home.root, "vms/disk.img", &[7; 40_000]);
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60 * 86_400);
    for e in walk(&home.root.join("vms")) {
        tss_os::fs::set_modified(&e, old).expect("two months back");
    }
    let mut app = app(&home, Options::default());

    // Act
    press(&mut app, KeyCode::Char('S'));

    // Assert: shown, to look at, but never ticked as safe to delete.
    let vms = item(&app, &home, "vms");
    assert!(!app.marks.is_empty(), "S ticked what is suggested");
    assert!(!app.marks.contains(&vms), "S ticked a folder of the user's own");
    assert!(
        listed(&app, &home).contains(&("vms".to_owned(), Level::Review)),
        "{:?}",
        listed(&app, &home)
    );
}

#[test]
fn space_on_a_category_ticks_its_items_and_again_unticks_them() {
    // Arrange
    let home = home();
    let mut app = app(&home, Options::default());
    choose(&mut app, |_, r| {
        matches!(r, Row::Group(Group::Category(Level::Review, "dev.deps")))
    });

    // Act: Space moves on, so back up to the category for the second.
    press(&mut app, KeyCode::Char(' '));
    let ticked = app.marks.clone();
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Char(' '));

    // Assert
    assert_eq!(ticked, [item(&app, &home, "loose/node_modules")].into());
    assert!(app.marks.is_empty());
}

#[test]
fn a_ticked_item_is_drawn_inverted_and_one_that_can_t_be_ticked_keeps_its_dot() {
    // Arrange: one item ticked, the cursor moved on; a protected item shown.
    let home = home();
    let mut app = app(&home, Options::default());
    choose_item(&mut app, &home, ".config/tool");
    choose_item(&mut app, &home, "loose/node_modules");
    press(&mut app, KeyCode::Char(' '));

    // Act
    let buf = frame(&mut app);

    // Assert
    let line = |what: &str| {
        (0..AREA.height)
            .find(|&y| {
                let text: String = (0..AREA.width).map(|x| buf[(x, y)].symbol()).collect();
                text.contains(what)
            })
            .unwrap_or_else(|| panic!("{what} not on screen:\n{}", screen_rows(&buf).join("\n")))
    };
    let text = |y: u16| (0..AREA.width).map(|x| buf[(x, y)].symbol()).collect::<String>();
    let (ticked, protected) = (line(&shown("loose/node_modules")), line(&shown(".config/tool")));
    let ground = |y: u16| buf[(AREA.width - 2, y)].bg;
    assert_ne!(ground(ticked), ground(protected), "the ticked item isn't inverted");
    assert_ne!(
        ground(ticked),
        app.theme.chrome_hi.to_color(),
        "the ticked item looks chosen"
    );
    assert!(
        !text(ticked).contains('●') && !text(ticked).contains('○'),
        "{}",
        text(ticked)
    );
    assert!(text(protected).contains('·'), "{}", text(protected));
}

#[test]
fn a_category_whose_items_are_all_marked_looks_as_they_do_once_they_are() {
    // Arrange: the category open, the cursor on a level's line, off it and
    // its item; how both look before.
    let home = home();
    let mut app = app(&home, Options::default());
    choose_item(&mut app, &home, "loose/node_modules");
    let category = Row::Group(Group::Category(Level::Review, "dev.deps"));
    let to_a_level = |app: &mut App| choose(app, |_, r| matches!(r, Row::Group(Group::Level(_))));
    to_a_level(&mut app);
    let before = frame(&mut app);

    // Act: Space on the category, which marks its one item; the cursor back.
    choose(&mut app, |_, r| r == category);
    press(&mut app, KeyCode::Char(' '));
    to_a_level(&mut app);
    let after = frame(&mut app);

    // Assert: both lines changed, alike.
    let rows = app.smart.rows().to_vec();
    let at = |r: Row| rows.iter().position(|&x| x == r).expect("the line");
    let item_row = Row::Item(
        app.smart
            .items()
            .iter()
            .position(|m| m.found.path == home.root.join("loose/node_modules"))
            .expect("matched"),
    );
    let item_y = (0..AREA.height)
        .find(|&y| {
            (0..AREA.width)
                .map(|x| after[(x, y)].symbol())
                .collect::<String>()
                .contains(&shown("loose/node_modules"))
        })
        .unwrap_or_else(|| panic!("the item not on screen:\n{}", screen_rows(&after).join("\n")));
    let category_y = item_y - (at(item_row) - at(category)) as u16;
    let ground = |buf: &Buffer, y: u16| buf[(AREA.width - 2, y)].bg;
    assert_eq!(app.marks.len(), 1);
    assert_ne!(
        ground(&before, item_y),
        ground(&after, item_y),
        "the item looks as before"
    );
    assert_eq!(
        ground(&after, category_y),
        ground(&after, item_y),
        "the category looks unlike its item"
    );
}

#[test]
fn s_n_capital_c_and_capital_m_sort_each_categorys_items_as_on_the_ncdu_tab_and_again_reverse_them() {
    // Arrange: three projects' node_modules, each beside its lockfile: `a`
    // the largest and oldest, with the fewest items; `b` the newest, with
    // the most; `c` between: by enough that a folder's own size, 4 KiB on
    // Linux, doesn't change which is larger.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for (project, files, size, days) in [("a", 1, 90_000, 90), ("b", 5, 2_000, 10), ("c", 2, 30_000, 50)] {
        put(&root, &format!("{project}/package.json"), b"{}");
        put(&root, &format!("{project}/package-lock.json"), b"{}");
        for f in 0..files {
            put(&root, &format!("{project}/node_modules/m{f}/index.js"), &vec![1; size]);
        }
        let then = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86_400);
        for e in walk(&root.join(project)) {
            tss_os::fs::set_modified(&e, then).expect("set back");
        }
    }
    let home = Home {
        root: its_path(&root),
        dir,
    };
    let mut app = app(&home, Options::default());
    choose_item(&mut app, &home, "b/node_modules");
    let shown = |app: &mut App| -> Vec<String> {
        let rows = app.smart.rows().to_vec();
        rows.iter()
            .filter_map(|r| match r {
                Row::Item(i) => Some(below(&home, &app.smart.items()[*i].found.path)),
                Row::Group(_) => None,
            })
            .filter(|p| p.ends_with("node_modules"))
            .map(|p| p.replace("/node_modules", ""))
            .collect()
    };

    // Act
    let as_it_opens = shown(&mut app);
    let mut after = Vec::new();
    for key in ['n', 'n', 'M', 'C', 's', 's'] {
        press(&mut app, KeyCode::Char(key));
        after.push((key, shown(&mut app), app.message().map(str::to_owned)));
    }
    press(&mut app, KeyCode::Char('A'));
    let by_added = (shown(&mut app), app.message().map(str::to_owned));

    // Assert: as on the ncdu tab, and the item chosen stays chosen.
    let m = &STRINGS.message;
    let said = |how: &str| Some(tss_strings::fill(m.sorted, &[("how", &how)]));
    assert_eq!(as_it_opens, ["a", "c", "b"], "the largest first");
    assert_eq!(
        after,
        [
            ('n', vec!["a", "b", "c"], said(m.by_name)),
            ('n', vec!["c", "b", "a"], said(m.by_name_reverse)),
            ('M', vec!["b", "c", "a"], said(m.by_modified)),
            ('C', vec!["b", "c", "a"], said(m.by_items)),
            ('s', vec!["a", "c", "b"], said(m.by_size)),
            ('s', vec!["b", "c", "a"], said(m.by_size_reverse)),
        ]
        .map(|(k, v, s)| (k, v.into_iter().map(str::to_owned).collect::<Vec<_>>(), s))
    );
    // They were made in order of name, whatever their files say; and where
    // the OS doesn't keep that, `A` is no key.
    if tss_os::added::KEPT {
        assert_eq!(by_added.0, ["c", "b", "a"], "the last added first");
        assert_eq!(by_added.1, said(m.by_added));
    } else {
        assert_eq!(by_added.0, ["b", "c", "a"], "sorted by what isn't there");
    }
    let chosen = app.smart.row();
    assert!(
        matches!(chosen, Some(Row::Item(i)) if app.smart.items()[i].found.path == home.root.join("b/node_modules")),
        "{chosen:?}"
    );
}

#[test]
fn at_the_lists_end_a_window_grown_to_hold_it_all_shows_it_from_its_top() {
    // Arrange
    let home = home();
    let mut app = app(&home, Options::default());
    let window = |app: &mut App, h: u16| screen_rows(&crate::testing::window(app, 100, h)).join("\n");
    window(&mut app, 10);
    crate::testing::key(&mut app, KeyCode::End);
    let short = window(&mut app, 10);

    // Act
    let tall = window(&mut app, 40);

    // Assert
    let first = STRINGS.smart.safe_what;
    assert!(!short.contains(first), "all of it fits already:\n{short}");
    assert!(tall.contains(first), "{tall}");
    assert!(!tall.contains('▲'), "{tall}");
}

#[test]
fn space_ticks_the_chosen_item_and_moves_to_the_next_row() {
    // Arrange
    let home = home();
    let mut app = app(&home, Options::default());
    choose_item(&mut app, &home, "loose/node_modules");
    let at = app.smart.cursor;

    // Act
    press(&mut app, KeyCode::Char(' '));

    // Assert
    assert_eq!(app.marks, [item(&app, &home, "loose/node_modules")].into());
    assert_eq!(app.smart.cursor, at + 1, "Space didn't move to the next row");
}

#[test]
fn a_protected_item_can_t_be_ticked_by_hand_or_as_a_suggestion() {
    // Arrange
    let home = home();
    let mut app = app(&home, Options::default());
    choose_item(&mut app, &home, ".config/tool");

    // Act
    press(&mut app, KeyCode::Char(' '));
    let by_hand = app.marks.clone();
    press(&mut app, KeyCode::Char('S'));

    // Assert
    let tool = item(&app, &home, ".config/tool");
    assert!(by_hand.is_empty());
    assert!(!app.marks.contains(&tool));
    let protected = app.smart.items().iter().find(|m| m.item() == tool).expect("listed");
    assert_eq!(
        protected.protected,
        Some(Protected::Refused("it holds tools' configuration"))
    );
}

#[test]
fn y_copies_the_chosen_match_s_path_or_its_category_s_and_capital_y_the_folder_holding_it() {
    // Arrange: nothing ticked; a match chosen.
    let home = home();
    let mut app = app(&home, Options::default());
    choose_item(&mut app, &home, "loose/node_modules");

    // Act: the match, the folder holding it; then its category's line.
    press(&mut app, KeyCode::Char('y'));
    press(&mut app, KeyCode::Char('Y'));
    choose(&mut app, |_, r| {
        matches!(r, Row::Group(Group::Category(Level::Review, "dev.deps")))
    });
    press(&mut app, KeyCode::Char('y'));

    // Assert
    let copied = |rel: &str| crate::app::Request::Copy(home.root.join(shown(rel)).to_string_lossy().into_owned());
    assert_eq!(
        app.requests,
        [
            copied("loose/node_modules"),
            copied("loose"),
            copied("loose/node_modules")
        ]
    );
}

#[test]
fn enter_right_and_l_on_a_folder_open_it_on_the_ncdu_tab_and_left_goes_up_from_it() {
    for key in [KeyCode::Enter, KeyCode::Right, KeyCode::Char('l')] {
        // Arrange
        let home = home();
        let mut app = app(&home, Options::default());
        choose_item(&mut app, &home, "proj/node_modules");
        let modules = item(&app, &home, "proj/node_modules");
        let proj = app.tree().and_then(|t| t.parent(modules.folder())).expect("its folder");

        // Act
        press(&mut app, key);
        let inside = (app.tab, app.cwd, text(&frame(&mut app)));
        press(&mut app, KeyCode::Left);

        // Assert: what it holds is listed; then the folder above, on it.
        assert_eq!((inside.0, inside.1), (Tab::Ncdu, modules.folder()), "{key:?}");
        assert!(inside.2.contains("x/"), "{key:?}: {}", inside.2);
        assert_eq!((app.cwd, app.selected), (proj, Some(modules)), "{key:?}");
    }
}

#[test]
fn d_deletes_only_the_ticked_items_once_checked_again_and_the_totals_drop() {
    // Arrange: the suggestions ticked.
    let home = home();
    let mut app = app(&home, Options::default());
    press(&mut app, KeyCode::Char('S'));
    let before = app.tree().expect("a tree").totals(DirId::ROOT).allocated;

    // Act
    press(&mut app, KeyCode::Char('d'));
    until_asking(&mut app);
    let dialog = text(&frame(&mut app));
    press(&mut app, KeyCode::Char('y'));
    let start = std::time::Instant::now();
    while crate::delete::poll(&mut app) && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    frame(&mut app);
    let at_once = (app.smart.items().len(), app.smart.matches().map(|m| m.suggested));
    until(&mut app, |a| a.smart.items().len() == 3);

    // Assert: on disk, gone to the stand-in Trash; the rest stays.
    assert!(dialog.contains("Move 2 items"), "{dialog}");
    assert_eq!(
        at_once,
        (3, Some(0)),
        "the matches deleted go at once, not at the next match"
    );
    assert!(!home.root.join("proj/node_modules").exists() && !home.root.join(CACHES).exists());
    assert!(home.root.join("loose/node_modules").exists() && home.root.join("cache").exists());
    let tree = app.tree().expect("a tree");
    let (fresh, _) = on_disk(&home.root);
    assert_eq!(
        tree.totals(DirId::ROOT),
        fresh.tree().expect("a tree").totals(DirId::ROOT)
    );
    assert!(tree.totals(DirId::ROOT).allocated < before);
    let mut left = listed(&app, &home);
    left.sort();
    assert_eq!(
        left,
        [
            (".config/tool".to_owned(), Level::Protected),
            ("cache".to_owned(), Level::Review),
            ("loose/node_modules".to_owned(), Level::Review),
        ]
    );
    assert_eq!(app.smart.matches().map(|m| m.suggested), Some(0));
}

#[test]
fn an_item_git_tracks_by_the_time_d_is_pressed_is_left_out_of_the_dialog_with_a_note() {
    // Arrange: node_modules and the tagged cache ticked, then the cache
    // added to git.
    let home = home();
    let mut app = app(&home, Options::default());
    for rel in ["proj/node_modules", "cache"] {
        choose_item(&mut app, &home, rel);
        press(&mut app, KeyCode::Char(' '));
    }
    for args in [&["init", "-q"][..], &["add", "cache/blob"]] {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(&home.root)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("git runs")
            .success();
        assert!(ok, "git {args:?}");
    }

    // Act
    press(&mut app, KeyCode::Char('d'));
    until(&mut app, |a| a.overlay.is_some());

    // Assert: only node_modules is asked about, and why the cache isn't is
    // said.
    let Some(crate::app::Overlay::Delete { summary, .. }) = &app.overlay else {
        panic!("the delete dialog");
    };
    assert_eq!(summary.items, [item(&app, &home, "proj/node_modules")]);
    let cache = names::escape(&names::to_bytes(home.root.join("cache").as_os_str())).into_owned();
    let note = tss_strings::fill(
        STRINGS.smart.left_out,
        &[("path", &cache), ("why", &STRINGS.smart.tracked)],
    );
    assert_eq!(summary.notes, [note]);
}

#[test]
fn read_only_ticks_nothing_and_says_so() {
    // Arrange
    let home = home();
    let mut app = app(
        &home,
        Options {
            read_only: true,
            ..Options::default()
        },
    );

    // Act
    press(&mut app, KeyCode::Char('S'));

    // Assert
    assert!(app.marks.is_empty());
    assert_eq!(app.message(), Some(STRINGS.delete.read_only));
}

#[test]
fn a_folder_that_becomes_a_match_while_tss_runs_appears_in_the_tab() {
    // Arrange: the interface over the home folder, watching it.
    let home = home();
    let (engine, ids) = on_disk(&home.root);
    let sent = Arc::default();
    let rescanner = crate::testing::DiskRescanner {
        root: home.root.clone(),
        ids: ids.into(),
        sent: Arc::clone(&sent),
    };
    let (watch, feed) = tss_watch::Watch::manual(&home.root, tss_watch::Reach::Whole);
    let mut app = App::new(
        engine,
        Options {
            tab: Tab::Smart,
            smart: Some(rules(&home.root)),
            ..Options::default()
        },
    )
    .with_rescanner(Box::new(rescanner))
    .with_watch(watch);
    until(&mut app, |a| a.smart.matches().is_some());
    let before = app.smart.items().len();

    // Act: a cache appears, and the watch says the home folder changed.
    put(&home.root, "fresh/CACHEDIR.TAG", TAG);
    feed.send(tss_watch::Changes {
        dirs: [home.root.clone()].into(),
        ..tss_watch::Changes::default()
    });
    app.watch_tick();
    app.now += 1.0;
    app.watch_tick();
    app.watch_tick();
    for m in sent.lock().expect("the messages").drain(..) {
        app.scanning_engine().apply(m);
    }
    app.scan_finished();
    let fresh = home.root.join("fresh");
    until(&mut app, |a| a.smart.items().iter().any(|m| m.found.path == fresh));

    // Assert
    assert_eq!(app.smart.items().len(), before + 1);
}

#[test]
fn every_category_of_the_rules_has_words() {
    // Arrange
    let words = &STRINGS;

    // Act
    let missing: Vec<&str> = RULES
        .iter()
        .map(|r| r.category)
        .filter(|&c| category_name(words, c) == c)
        .collect();

    // Assert
    assert!(missing.is_empty(), "{missing:?}");
}

/// A match of rule `id` at `path`, `size` bytes, suggested or not.
fn a_match(id: &str, path: &str, size: u64, suggested: bool) -> Match {
    let rule = RULES.iter().find(|r| r.id == id).expect("a rule of that id");
    Match {
        found: tss_smart::Found {
            rule,
            at: At::Dir(DirId::ROOT),
            path: PathBuf::from(path),
            safety: rule.safety,
            degraded: None,
            allocated: size,
            newest: 0,
            items: 1,
            scanning: false,
        },
        why: if suggested { Why::Suggested } else { Why::Recent(7) },
        protected: None,
        added: None,
        counted: Counted::default(),
    }
}

#[test]
fn a_match_inside_another_is_counted_once_in_each_sum_and_taking_both_out_leaves_the_sums_right() {
    // Arrange: the caches folder, a cache in it, a node_modules in it, and
    // a node_modules elsewhere.
    let mut m = Matches::new(vec![
        a_match("sys.logs", "/h/Library/Caches", 100, true),
        a_match("pip.cache", "/h/Library/Caches/pip", 30, true),
        a_match("node.node_modules", "/h/Library/Caches/x/node_modules", 10, true),
        a_match("node.node_modules", "/h/proj/node_modules", 50, true),
    ]);
    let frees = |m: &Matches, g: Group| m.sums.get(&g).map(|s| (s.count, s.frees));
    let safe = Group::Level(Level::Safe);
    let regenerable = Group::Level(Level::Regenerable);
    let pkgcache = Group::Category(Level::Safe, "dev.pkgcache");
    let first = (
        frees(&m, safe),
        frees(&m, pkgcache),
        frees(&m, regenerable),
        m.total,
        m.suggested,
    );

    // Act: the caches folder deleted, with all inside it.
    m.drop_where(|x| x.found.path.starts_with("/h/Library/Caches"));

    // Assert
    assert_eq!(
        first,
        (Some((2, 100)), Some((1, 30)), Some((2, 60)), 150, 150),
        "pip is inside the caches folder, and so is one node_modules"
    );
    assert_eq!(
        (frees(&m, safe), frees(&m, regenerable), m.total, m.suggested),
        (None, Some((1, 50)), 50, 50),
        "the safe level, emptied, is gone"
    );
}

#[test]
fn the_tab_draws_into_any_width_without_panicking() {
    // Arrange: matches in, a category open and an item chosen.
    let home = home();
    let mut app = app(&home, Options::default());
    choose_item(&mut app, &home, "cache");
    let mut buf = ratatui::buffer::Buffer::empty(crate::testing::AREA);

    // Act, assert: each width from nothing to a few columns, at either side.
    for width in 0..24 {
        for x in [0, crate::testing::AREA.width - width] {
            draw(&mut app, &mut buf, Rect::new(x, 2, width, 20));
        }
    }
}

#[test]
fn what_the_chosen_match_is_and_loses_is_whole_in_80_columns_and_its_row_shows_in_the_shortest_window() {
    // Arrange
    use crate::testing::{screens, squashed, window};
    let home = home();
    let mut app = app(&home, Options::default());

    for rel in ["proj/node_modules", "cache", "loose/node_modules", CACHES] {
        choose_item(&mut app, &home, rel);
        let rule = app
            .smart
            .items()
            .iter()
            .find(|m| m.found.path == home.root.join(rel))
            .map(|m| m.found.rule)
            .expect("matched");

        // Act
        let said = squashed(&screen_rows(&window(&mut app, 80, 24)).concat());
        let short: Vec<(u16, Vec<String>)> = (6..=12).map(|h| (h, screen_rows(&window(&mut app, 80, h)))).collect();

        // Assert
        for whole in [
            rule.explanation,
            &tss_strings::fill(STRINGS.smart.lost, &[("lost", &rule.lost)]),
        ] {
            assert!(said.contains(&squashed(whole)), "{rel}: {whole:?} isn't whole");
        }
        let name = rel.rsplit('/').next().expect("a name");
        for (h, rows) in short {
            assert!(
                rows.iter().any(|r| r.contains(name)),
                "80x{h}: {rel} isn't on:\n{}",
                rows.join("\n")
            );
        }

        // Act: where it can't all show, scrolled to its end.
        let small: Vec<String> = screens(&mut app, 44, 16, KeyCode::Char(']'))
            .iter()
            .map(|buf| squashed(&screen_rows(buf).concat()))
            .collect();

        // Assert
        for word in [rule.explanation, rule.lost]
            .into_iter()
            .flat_map(str::split_whitespace)
        {
            assert!(
                small.iter().any(|s| s.contains(word)),
                "44x16: {rel}: {word:?} is never shown"
            );
        }
    }
}

/// A home folder holding nested matches: projects with node_modules, some
/// inside tagged caches, caches inside caches, and files beside them.
fn busy_home(seed: u64) -> Home {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    let mut rng = tss_fakefs::Rng::new(seed);
    // The user's caches folder matches without stopping below, so what is
    // in it matches too: a match inside another of another level.
    let user_caches = if cfg!(target_os = "macos") {
        "Library/Caches"
    } else {
        ".cache"
    };
    put(&root, &format!("{user_caches}/app/data"), &[4; 8_000]);
    for p in 0..12 {
        let at = match rng.range(0, 4) {
            0 => format!("p{p}"),
            1 => format!("cache{}/p{p}", rng.range(0, 3)),
            2 => format!("{user_caches}/p{p}"),
            _ => format!("deep/a{}/p{p}", rng.range(0, 2)),
        };
        put(&root, &format!("{at}/package.json"), b"{}");
        if rng.range(0, 2) == 0 {
            put(&root, &format!("{at}/package-lock.json"), b"{}");
        }
        put(
            &root,
            &format!("{at}/node_modules/m/index.js"),
            &vec![1; rng.range(1, 40) as usize * 1_000],
        );
        put(&root, &format!("{at}/src.rs"), b"fn main() {}");
    }
    for c in 0..3 {
        put(&root, &format!("cache{c}/CACHEDIR.TAG"), TAG);
        put(&root, &format!("cache{c}/inner/CACHEDIR.TAG"), TAG);
        put(
            &root,
            &format!("cache{c}/blob"),
            &vec![2; rng.range(1, 60) as usize * 1_000],
        );
    }
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60 * 86_400);
    for e in walk(&root) {
        tss_os::fs::set_modified(&e, old).expect("two months back");
    }
    let root = its_path(&root);
    Home { dir, root }
}

#[test]
fn after_each_change_the_matches_kept_agree_with_ones_worked_out_from_scratch() {
    for seed in 1..=12 {
        // Arrange
        let home = busy_home(seed);
        let mut app = app(&home, Options::default());
        let mut rng = tss_fakefs::Rng::new(seed ^ 0x5eed);

        for step in 0..8 {
            // Act: a folder or a file somewhere deleted from the tree, as
            // deleting does, and a pass of the loop to mend the matches.
            let tree = app.tree().expect("a tree");
            let folders: Vec<DirId> = std::iter::successors(Some(vec![DirId::ROOT]), |level| {
                let next: Vec<DirId> = level.iter().flat_map(|&d| tree.children(d)).collect();
                (!next.is_empty()).then_some(next)
            })
            .flatten()
            .filter(|&d| d != DirId::ROOT)
            .collect();
            if folders.is_empty() {
                break;
            }
            let d = folders[rng.range(0, folders.len() as u64) as usize];
            if rng.range(0, 3) == 0 && tree.file_count(d) > 0 {
                assert!(app.engine.forget_files(d, &[0]));
            } else {
                app.engine.forget(d).expect("taken out");
            }
            app.after_tree_change();
            frame(&mut app);

            // Assert: what is kept is in the tree, and its sums are what
            // counting it afresh gives.
            let tree = app.tree().expect("a tree");
            let kept = app.smart.matches().expect("matches");
            for m in &kept.items {
                assert!(
                    model::entry(tree, m.item()).is_some(),
                    "seed {seed}, step {step}: {:?} kept, gone from the tree",
                    m.found.path
                );
            }
            let afresh = Matches::new(
                kept.items
                    .iter()
                    .map(|m| Match {
                        counted: Counted::default(),
                        ..m.clone()
                    })
                    .collect(),
            );
            assert_eq!(
                (&kept.sums, kept.suggested, kept.total),
                (&afresh.sums, afresh.suggested, afresh.total),
                "seed {seed}, step {step}"
            );
        }

        // Assert: once matched again, the same as a match of the tree from
        // scratch.
        let tree = app.tree().expect("a tree");
        let fresh = rules(&home.root)
            .find(tree, &home.root, &|| false)
            .expect("not stopped");
        let fresh: std::collections::BTreeSet<(PathBuf, &str)> =
            fresh.into_iter().map(|f| (f.path, f.rule.id)).collect();
        until(&mut app, |a| {
            let kept: std::collections::BTreeSet<(PathBuf, &str)> = a
                .smart
                .items()
                .iter()
                .map(|m| (m.found.path.clone(), m.found.rule.id))
                .collect();
            kept == fresh
        });
    }
}

/// The interface over a home folder, watching it as tss does: the watch's
/// feed, for a test to say what changed, and what its rescans send.
struct Watched {
    app: App,
    feed: tss_watch::WatchFeed,
    sent: Arc<std::sync::Mutex<Vec<tss_scan::Message>>>,
}

fn watched(home: &Home) -> Watched {
    let (engine, ids) = on_disk(&home.root);
    let sent = Arc::default();
    let rescanner = crate::testing::DiskRescanner {
        root: home.root.clone(),
        ids: ids.into(),
        sent: Arc::clone(&sent),
    };
    let (watch, feed) = tss_watch::Watch::manual(&home.root, tss_watch::Reach::Whole);
    let mut app = App::new(
        engine,
        Options {
            tab: Tab::Smart,
            smart: Some(rules(&home.root)),
            ..Options::default()
        },
    )
    .with_rescanner(Box::new(rescanner))
    .with_watch(watch);
    until(&mut app, |a| a.smart.found.settled());
    Watched { app, feed, sent }
}

impl Watched {
    /// The watch says the folders at `dirs` changed: they are read again,
    /// what is new in them scanned, and the matches brought up to date. The
    /// tab looks at the tree as the loop does, while new folders are still
    /// being scanned and big ones sorted. Returns the most folders a job
    /// decided meanwhile: what the change cost.
    fn changed(&mut self, dirs: &[PathBuf]) -> usize {
        let app = &mut self.app;
        self.feed.send(tss_watch::Changes {
            dirs: dirs.iter().cloned().collect(),
            ..tss_watch::Changes::default()
        });
        app.watch_tick();
        app.now += 1.0;
        app.watch_tick();
        app.watch_tick();
        // Each job's matches are a list of their own; mends keep it.
        let before = app.smart.matches().map(|m| Arc::as_ptr(&m.found));
        let most = std::cell::Cell::new(0);
        let cost = |a: &App| {
            if let Some(m) = a.smart.matches()
                && Some(Arc::as_ptr(&m.found)) != before
            {
                most.set(most.get().max(m.decided));
            }
        };
        for _ in 0..3 {
            frame(app);
            cost(app);
            app.now += 0.6;
        }
        let sent: Vec<tss_scan::Message> = self.sent.lock().expect("the messages").drain(..).collect();
        if !sent.is_empty() {
            for m in sent {
                app.scanning_engine().apply(m);
            }
            app.scan_finished();
        }
        until(app, |a| {
            cost(a);
            a.smart.found.settled()
        });
        most.get()
    }
}

/// A match as compared with one found from scratch: everything worked out
/// of the tree.
type Whole = (
    PathBuf,
    &'static str,
    tss_smart::Safety,
    Option<&'static str>,
    u64,
    i64,
    bool,
);

fn whole(f: &Found) -> Whole {
    (
        f.path.clone(),
        f.rule.id,
        f.safety,
        f.degraded,
        f.allocated,
        f.newest,
        f.scanning,
    )
}

/// The tab's matches, and a match of its tree from scratch.
fn kept_and_fresh(app: &App, home: &Home) -> (std::collections::BTreeSet<Whole>, std::collections::BTreeSet<Whole>) {
    let tree = app.tree().expect("a tree");
    let fresh = rules(&home.root)
        .find(tree, &home.root, &|| false)
        .expect("not stopped");
    (
        app.smart.items().iter().map(|m| whole(&m.found)).collect(),
        fresh.iter().map(whole).collect(),
    )
}

#[test]
fn a_file_changing_in_one_folder_costs_that_folder_and_its_folders_not_the_tree() {
    // Arrange: a home of many folders, matched whole.
    let home = busy_home(3);
    for i in 0..300 {
        put(&home.root, &format!("plain/f{i}/notes.txt"), b"notes");
    }
    let mut w = watched(&home);
    let at_first = w.app.smart.matches().expect("matches").decided;

    // Act: a file written in one project folder, and the watch says so.
    let folder = home.root.join("p1").exists().then(|| home.root.join("p1"));
    let folder = folder.unwrap_or_else(|| home.root.join("plain/f7"));
    put(&folder, "more.txt", b"more");
    let cost = w.changed(std::slice::from_ref(&folder));

    // Assert: that folder decided, the folders in it and those above it,
    // not the 300 beside them; and the matches what a whole match finds.
    let tree = w.app.tree().expect("a tree");
    let here = model::dir_at(tree, &folder).expect("the folder in the tree");
    let near = 1 + tree.children(here).count() + std::iter::successors(tree.parent(here), |&p| tree.parent(p)).count();
    assert!(at_first > 300, "{at_first} decided at first");
    assert!(cost <= near, "{cost} decided, {near} near the change");
    let (kept, fresh) = kept_and_fresh(&w.app, &home);
    assert_eq!(kept, fresh);
}

#[test]
fn as_folders_change_on_disk_the_matches_kept_are_what_a_whole_match_finds() {
    for seed in 1..=10 {
        // Arrange
        let home = busy_home(seed);
        let mut w = watched(&home);
        let mut rng = tss_fakefs::Rng::new(seed ^ 0xc4a9);
        // Every category open, so the lines list every match.
        let levels = [
            Level::Safe,
            Level::Regenerable,
            Level::Review,
            Level::Manual,
            Level::Protected,
        ];
        for level in levels {
            for r in RULES {
                w.app.smart.toggled.insert(Group::Category(level, r.category));
            }
        }
        w.app.smart.built = None;

        for step in 0..10 {
            // Act: one change on disk, and the watch says where.
            let folders: Vec<PathBuf> = walk(&home.root).into_iter().filter(|p| p.is_dir()).collect();
            let pick =
                |rng: &mut tss_fakefs::Rng, among: &[PathBuf]| among[rng.range(0, among.len() as u64) as usize].clone();
            let dir = pick(&mut rng, &folders);
            let what = rng.range(0, 6);
            let said = match what {
                // A folder becomes a tagged cache, or stops being one.
                0 => {
                    put(&dir, "CACHEDIR.TAG", TAG);
                    dir.clone()
                }
                1 => {
                    let _ = std::fs::remove_file(dir.join("CACHEDIR.TAG"));
                    dir.clone()
                }
                // A lockfile comes or goes beside a node_modules.
                2 => {
                    let lock = dir.join("package-lock.json");
                    if lock.exists() {
                        std::fs::remove_file(lock).expect("the lockfile gone");
                    } else {
                        put(&dir, "package-lock.json", b"{}");
                    }
                    dir.clone()
                }
                // A new project, with its dependencies.
                3 => {
                    let new = dir.join(format!("new{step}"));
                    put(&new, "package.json", b"{}");
                    put(&new, "node_modules/n/index.js", &[5; 7_000]);
                    dir.clone()
                }
                // A folder deleted, with all in it.
                4 if dir != home.root => {
                    std::fs::remove_dir_all(&dir).expect("deleted");
                    dir.parent().expect("a folder above").to_owned()
                }
                // A file grows.
                _ => {
                    put(&dir, "grown.bin", &vec![6; rng.range(1, 50) as usize * 1_000]);
                    dir.clone()
                }
            };
            w.changed(std::slice::from_ref(&said));

            // Assert: the same as a whole match, the list's lines built for
            // these matches.
            let (kept, fresh) = kept_and_fresh(&w.app, &home);
            assert_eq!(
                kept,
                fresh,
                "seed {seed}, step {step}: change {what} at {}",
                said.display()
            );
            let open: Vec<Row> = {
                let s = &w.app.smart;
                rows(s.matches().expect("matches"), s.order, |g| s.open(g))
            };
            assert_eq!(w.app.smart.rows(), open, "seed {seed}, step {step}: the lines");
        }
    }
}

#[test]
fn a_folder_tss_deletes_no_longer_makes_the_folder_holding_it_a_match() {
    // Arrange: a Rust project whose build folder holds only `debug`, which
    // is what makes it one.
    let home = home();
    put(&home.root, "rs/Cargo.toml", b"[package]");
    put(&home.root, "rs/target/debug/app", &[7; 20_000]);
    let mut w = watched(&home);
    let target = home.root.join("rs/target");
    let matched_at_first = w.app.smart.items().iter().any(|m| m.found.path == target);

    // Act: tss deletes `debug`, its folder taken out of the tree as a
    // delete does, with nothing from the watch.
    let debug = model::dir_at(w.app.tree().expect("a tree"), &target.join("debug")).expect("debug");
    w.app.engine.forget(debug).expect("taken out");
    w.app.after_tree_change();
    until(&mut w.app, |a| a.smart.found.settled());

    // Assert
    assert!(matched_at_first);
    let (kept, fresh) = kept_and_fresh(&w.app, &home);
    assert!(kept.iter().all(|k| k.0 != target), "the build folder still matches");
    assert_eq!(kept, fresh);
}

/// The most folders the tab may decide for a change at folder `at`: it,
/// the folders in it, those above it, and `new` more scanned in.
fn near(app: &App, at: &Path, new: usize) -> usize {
    let tree = app.tree().expect("a tree");
    let here = model::dir_at(tree, at).expect("the folder in the tree");
    let above = std::iter::successors(tree.parent(here), |&p| tree.parent(p)).count();
    1 + tree.children(here).count() + above + new
}

#[test]
fn a_folder_new_deep_down_is_matched_by_what_it_holds_not_by_matching_the_tree_again() {
    // Arrange: a home of many folders, matched whole.
    let home = busy_home(5);
    for i in 0..300 {
        put(&home.root, &format!("plain/f{i}/notes.txt"), b"notes");
    }
    let mut w = watched(&home);

    // Act: a cache appears deep down, two folders deep, and the watch says
    // where; the tab looks while its scan is still out.
    let at = home.root.join("plain/f7");
    put(&at, "fresh/inner/CACHEDIR.TAG", TAG);
    let cost = w.changed(std::slice::from_ref(&at));

    // Assert
    let bound = near(&w.app, &at, 2);
    assert!(cost <= bound, "{cost} decided, {bound} near the change");
    let (kept, fresh) = kept_and_fresh(&w.app, &home);
    assert!(
        kept.iter().any(|k| k.0.ends_with("fresh/inner")),
        "the new cache matched"
    );
    assert_eq!(kept, fresh);
}

#[test]
fn a_big_folder_read_again_and_sorted_aside_is_matched_by_what_it_holds_not_by_matching_the_tree_again() {
    // Arrange: a folder of more files than are sorted on the interface
    // thread, with a cache in it, in a home of many folders.
    let home = busy_home(6);
    for i in 0..300 {
        put(&home.root, &format!("plain/f{i}/notes.txt"), b"notes");
    }
    let wide = home.root.join("wide");
    std::fs::create_dir_all(&wide).expect("a folder");
    for i in 0..tss_ingest::RELIST_ASIDE + 100 {
        std::fs::write(wide.join(format!("n{i}")), b"").expect("a file");
    }
    put(&wide, "cache/CACHEDIR.TAG", TAG);
    let mut w = watched(&home);

    // Act: a file more in it, and the watch says so; its files are sorted
    // aside, and the tab looks before they are put in, then after.
    put(&wide, "one-more", b"more");
    let cost = w.changed(std::slice::from_ref(&wide));
    while w.app.scanning_engine().working_aside() {
        w.app.scanning_engine().take_aside();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    until(&mut w.app, |a| a.smart.found.settled());

    // Assert
    let bound = near(&w.app, &wide, 0);
    assert!(cost <= bound, "{cost} decided, {bound} near the change");
    let (kept, fresh) = kept_and_fresh(&w.app, &home);
    assert_eq!(kept, fresh);
}

/// The interface over the first half of the scan of `home`, on the Smart
/// tab, the scan still running; and the rest of the scan's messages.
fn half_scanned(home: &Home) -> (App, Vec<tss_scan::Message>) {
    let scan = tss_scan::Scan::new(
        tss_scan::portable::Portable,
        home.root.clone(),
        tss_scan::ScanOptions::default(),
    );
    let mut first = Vec::new();
    tss_fakefs::run_scan(&scan, 1, 1, |m| first.push(m));
    let second = first.split_off(first.len() / 2);
    let mut engine = tss_ingest::Engine::new(
        &tss_scan::names::to_bytes(home.root.as_os_str()),
        tss_ingest::Keep::Tree,
    );
    for m in first {
        engine.apply(m);
    }
    let app = App::new(
        engine,
        Options {
            tab: Tab::Smart,
            smart: Some(rules(&home.root)),
            ..Options::default()
        },
    );
    (app, second)
}

#[test]
fn the_tab_spins_while_the_scan_runs_and_says_done_once_a_match_of_the_finished_tree_is_in_without_waiting_its_pace() {
    // Arrange: the home's scan, its messages kept, and the interface over
    // the first half of them, on the Smart tab: the scan still running (the
    // user's 10 Dec run of `/`: the tab's figure changed 12 s after the scan
    // ended, its header green all the while).
    let home = home();
    let (mut app, second) = half_scanned(&home);

    // Act: passes of the loop until the half is matched, its worker taking
    // 100 s of the interface's time each pass, as on a big disk, so the next
    // match waits long for its pace; then the rest of the scan, and passes,
    // the clock going on a twentieth of a second each, until the tab is done.
    let mut during = Vec::new();
    let start = std::time::Instant::now();
    while app.smart.matches().is_none() {
        during.push(screen_rows(&frame(&mut app)));
        assert!(start.elapsed().as_secs() < 30, "the half was matched");
        std::thread::sleep(std::time::Duration::from_millis(2));
        app.now += 100.0;
    }
    during.push(screen_rows(&frame(&mut app)));
    for m in second {
        app.scanning_engine().apply(m);
    }
    app.scan_finished();
    let mut passes = 0;
    let after = loop {
        let shown = screen_rows(&frame(&mut app));
        if app.smart.found.done() || passes == 400 {
            break shown;
        }
        passes += 1;
        std::thread::sleep(std::time::Duration::from_millis(2));
        app.now += 0.05;
    };

    // Assert: while the scan ran, a spinner by the tab's name and no tick;
    // once it ended, done within 20 s of the interface's time, against the
    // 1,000 s and more its pace asks: the tick by the name and in the
    // header, and the matches those of the finished tree.
    for shown in &during {
        assert!(spinning(&shown[0]) && !shown[0].contains('✔'), "{}", shown[0]);
    }
    assert!(
        app.smart.found.done(),
        "not done after {passes} passes: {}",
        app.smart.found.waiting_for()
    );
    assert!(after[0].contains('✔') && !spinning(&after[0]), "{}", after[0]);
    assert!(after.iter().any(|r| r.contains("✔ done")), "{}", after.join("\n"));
    let (kept, fresh) = kept_and_fresh(&app, &home);
    assert_eq!(kept, fresh);
}

#[test]
fn a_match_begun_as_the_scan_ends_is_made_whole_again_before_the_tab_says_done() {
    // Arrange: a home of nested matches, the interface over the first half
    // of its scan, the half matched.
    let home = busy_home(3);
    let (mut app, second) = half_scanned(&home);
    until(&mut app, |a| a.smart.matches().is_some());

    // Act: passes until the tab starts matching the half whole again, as
    // it does while the scan runs; the rest of the scan comes in and ends
    // before the next look; then passes until the tab is done.
    until(&mut app, |a| a.smart.found.matching_whole());
    for m in second {
        app.scanning_engine().apply(m);
    }
    app.scan_finished();
    until(&mut app, |a| a.smart.found.done());

    // Assert: what it holds is the finished tree's, not the half's.
    let (kept, fresh) = kept_and_fresh(&app, &home);
    assert_eq!(kept, fresh);
}

#[test]
fn when_more_changes_than_are_kept_come_at_once_the_matches_stay_shown_while_worked_out_again() {
    // Arrange: a folder of more files than the engine's feed keeps
    // changes, beside the home's matches.
    let home = busy_home(7);
    let many = home.root.join("many");
    std::fs::create_dir_all(&many).expect("a folder");
    for i in 0..tss_ingest::KEPT + 50 {
        std::fs::write(many.join(format!("n{i}")), b"x").expect("a file");
    }
    let mut w = watched(&home);
    let shown_before = w.app.smart.items().len();

    // Act: every one of its files taken out, one change each, as deleting
    // them one by one does; then one look.
    let dir = model::dir_at(w.app.tree().expect("a tree"), &many).expect("many");
    for _ in 0..tss_ingest::KEPT + 50 {
        assert!(w.app.engine.forget_files(dir, &[0]));
    }
    frame(&mut w.app);
    let shown_meanwhile = w.app.smart.items().len();
    until(&mut w.app, |a| a.smart.found.settled());

    // Assert: shown all the while, and then what a whole match finds.
    assert!(shown_before > 0);
    assert_eq!(shown_meanwhile, shown_before);
    let (kept, fresh) = kept_and_fresh(&w.app, &home);
    assert_eq!(kept, fresh);
}

#[test]
fn with_the_ticked_items_being_deleted_shift_d_on_another_line_asks_about_that_one() {
    // Arrange: the suggestions ticked and being deleted, held at the first.
    let home = home();
    let mut app = app(&home, Options::default());
    let hold = crate::testing::hold_jobs(&mut app);
    press(&mut app, KeyCode::Char('S'));
    crate::testing::delete_for_good(&mut app);
    assert!(app.deleting.is_some(), "the delete never started");

    // Act
    choose_item(&mut app, &home, "loose/node_modules");
    let other = item(&app, &home, "loose/node_modules");
    press(&mut app, KeyCode::Char('D'));
    let asked = crate::testing::asked_about(&mut app);
    let shown = text(&frame(&mut app));
    hold.store(false, std::sync::atomic::Ordering::Relaxed);

    // Assert
    assert_eq!(asked, Some(vec![other]), "{shown}");
}

#[test]
fn shift_d_deletes_the_ticked_items_for_good_once_checked_again_on_its_third_press() {
    // Arrange: the suggestions ticked.
    let home = home();
    let mut app = app(&home, Options::default());
    press(&mut app, KeyCode::Char('S'));

    // Act: D, then twice more.
    press(&mut app, KeyCode::Char('D'));
    until_asking(&mut app);
    let dialog = text(&frame(&mut app));
    press(&mut app, KeyCode::Char('D'));
    frame(&mut app);
    press(&mut app, KeyCode::Char('D'));
    let start = std::time::Instant::now();
    while crate::delete::poll(&mut app) && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // Assert: gone, and not to the stand-in Trash.
    assert!(
        dialog.contains("Delete for good") && dialog.contains("Delete 2 items"),
        "{dialog}"
    );
    assert!(!home.root.join("proj/node_modules").exists() && !home.root.join(CACHES).exists());
    assert!(home.root.join("cache").exists(), "only what was ticked went");
    let trash = home.dir.path().join("trash");
    assert!(!trash.exists() || std::fs::read_dir(&trash).expect("the Trash").next().is_none());
}

/// The OS lost track of changes, so everything is scanned again behind the
/// tree, folders made since numbering the rest anew: that scan done, its
/// folders matched to the tree's, for the loop to take in next.
fn scanned_again(w: &mut Watched, home: &Home) {
    for new in ["0", "1/2/3", "cache/0", "proj/0"] {
        put(&home.root, &format!("{new}/new.txt"), b"new");
    }
    w.feed.send(tss_watch::Changes {
        rescan_all: true,
        ..tss_watch::Changes::default()
    });
    w.app.watch_tick();
    w.app.now += 1.0;
    w.app.watch_tick();
    assert!(w.app.incoming.is_some(), "everything is scanned again");
}

#[test]
fn d_as_a_fresh_scan_takes_the_trees_place_deletes_what_was_ticked_and_nothing_else() {
    // Whether d comes before the fresh scan ends or after, while its
    // folders are matched to the tree's.
    for before in [false, true] {
        // Arrange: the suggestions ticked, everything scanned again.
        let home = home();
        let mut w = watched(&home);
        w.app = crate::testing::into_trash(w.app, home.dir.path());
        press(&mut w.app, KeyCode::Char('S'));
        scanned_again(&mut w, &home);
        let app = &mut w.app;
        let d = |app: &mut App| {
            app.handle(&crossterm::event::Event::Key(KeyCode::Char('d').into()));
        };

        // Act: d; what was ticked asked about; y; and on until the fresh
        // tree is in.
        if before {
            d(app);
            app.scan_finished();
        } else {
            app.scan_finished();
            std::thread::sleep(std::time::Duration::from_millis(100));
            d(app);
        }
        until(app, |a| !a.smart.rechecking());
        let asked: Vec<PathBuf> = match &app.overlay {
            Some(crate::app::Overlay::Delete { summary, .. }) => {
                summary.items.iter().filter_map(|&i| app.os_path(i)).collect()
            }
            _ => Vec::new(),
        };
        let ticked = ["proj/node_modules", CACHES].map(|rel| home.root.join(rel));
        assert!(
            asked.len() == 2 && ticked.iter().all(|t| asked.contains(t)),
            "d first {before}: asked of {asked:?}, saying {:?}",
            app.message()
        );
        until_asking(app);
        press(app, KeyCode::Char('y'));
        let start = std::time::Instant::now();
        while crate::delete::poll(app) && start.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        until(app, |a| a.incoming.is_none());

        // Assert: they alone are gone.
        let gone = ["proj/node_modules", CACHES].map(|rel| !home.root.join(rel).exists());
        assert_eq!(gone, [true, true], "d first {before}");
        for rel in [
            "proj/package.json",
            "proj/0",
            "cache/blob",
            "cache/0",
            "0",
            "1/2/3",
            "loose/node_modules",
        ] {
            assert!(home.root.join(rel).exists(), "d first {before}: {rel} is gone");
        }
    }
}

#[test]
fn as_a_fresh_scan_takes_the_trees_place_the_list_stays_where_it_was_until_it_is_matched_again() {
    // Arrange: a category open, one of its items chosen and marked; then,
    // unseen by the OS, a match deleted and an installer beside another.
    let home = home();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60 * 86_400);
    for name in ["one.dmg", "two.dmg"] {
        put(&home.root, &format!("Downloads/{name}"), &[5; 40_000]);
        tss_os::fs::set_modified(&home.root.join("Downloads").join(name), old).expect("two months back");
    }
    let mut w = watched(&home);
    choose_item(&mut w.app, &home, "Downloads/two.dmg");
    choose_item(&mut w.app, &home, "cache");
    press(&mut w.app, KeyCode::Char(' '));
    choose_item(&mut w.app, &home, "cache");
    let before = listed(&w.app, &home);
    std::fs::remove_dir_all(home.root.join("loose")).expect("deleted");
    std::fs::remove_file(home.root.join("Downloads/two.dmg")).expect("deleted");
    let left: std::collections::HashMap<String, Level> = before
        .iter()
        .filter(|(rel, _)| rel != "loose/node_modules" && rel != "Downloads/two.dmg")
        .cloned()
        .collect();

    // Act: everything is scanned again and takes the tree's place; each
    // frame drawn from then until the matches are in.
    scanned_again(&mut w, &home);
    let app = &mut w.app;
    app.scan_finished();
    until(app, |a| a.incoming.is_none());
    let start = std::time::Instant::now();
    let mut frames = Vec::new();
    while frames.is_empty() || !app.smart.found.settled() {
        assert!(start.elapsed().as_secs() < 30, "matched again");
        let screen = screen_rows(&frame(app));
        let drawn = screen.iter().any(|row| row.contains("  cache "));
        let chosen = under_cursor(app).first().and_then(|&i| app.os_path(i));
        let listed = listed(app, &home)
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        frames.push((listed, drawn, chosen, app.smart.found.done()));
    }

    // Assert: never blank, nor offering what is gone; the same line chosen
    // and marked; a spinner until the whole tree's matches were in.
    assert!(left.len() + 2 == before.len(), "{before:?}");
    let last = frames.len() - 1;
    let cache = home.root.join("cache");
    for (i, (listed, drawn, chosen, done)) in frames.into_iter().enumerate() {
        assert_eq!(listed, left, "frame {i} of {last}");
        assert!(drawn, "frame {i} of {last} doesn't show the line chosen");
        assert_eq!(chosen.as_ref(), Some(&cache), "frame {i} of {last}");
        assert_eq!(done, i == last, "frame {i} of {last}");
    }
    assert!(app.marks.contains(&item(app, &home, "cache")));
    let (kept, fresh) = kept_and_fresh(app, &home);
    assert_eq!(kept, fresh);
}

#[test]
fn passes_of_the_loop_while_the_first_match_runs_queue_no_second_one_behind_it() {
    // Arrange: every thread the matching may run on kept busy until the
    // test lets go, so the first match waits, as a slow one does (on Windows
    // each takes long enough for the loop to pass while it runs).
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    put(&root, "proj/package.json", b"{}");
    put(&root, "slow/CACHEDIR.TAG", TAG);
    let root = its_path(&root);
    let (engine, _) = on_disk(&root);
    let mut app = App::new(
        engine,
        Options {
            tab: Tab::Smart,
            smart: Some(rules(&root)),
            ..Options::default()
        },
    );
    let hold = Arc::new(std::sync::atomic::AtomicBool::new(true));
    for _ in 0..rayon::current_num_threads() {
        let held = Arc::clone(&hold);
        rayon::spawn(move || {
            while held.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
    }

    // Act: passes while the match waits; then the threads let go, and passes
    // until the match is in.
    for _ in 0..5 {
        frame(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(20));
        app.now += 1.0;
    }
    let waited = app.smart.matches().is_none();
    hold.store(false, std::sync::atomic::Ordering::Relaxed);
    until(&mut app, |a| a.smart.matches().is_some());

    // Assert: the match it waited for is the tree's whole: the tab is done,
    // nothing more queued to work out.
    assert!(waited, "the match waited for a thread");
    assert!(app.smart.found.done(), "{}", app.smart.found.waiting_for());
}

/// The status bar of the frame drawn last.
fn status_bar(app: &mut App) -> String {
    screen_rows(&frame(app)).pop().unwrap_or_default()
}

#[test]
fn smart_keys_say_what_they_did_or_why_they_couldnt() {
    // Arrange
    let home = home();
    let mut app = app(&home, Options::default());
    let s = &STRINGS.smart;
    let mut wrong = Vec::new();
    let mut check = |what: &str, bar: String, says: &str| {
        if !bar.contains(says) {
            wrong.push(format!("{what}: wanted {says:?}, the bar says {:?}", bar.trim_end()));
        }
    };

    // Act, assert: Space on the protected items' line.
    choose(&mut app, |_, r| r == Row::Group(Group::Level(Level::Protected)));
    press(&mut app, KeyCode::Char(' '));
    check("Space on Protected", status_bar(&mut app), s.nothing_markable);

    // d with nothing marked, on a group's line.
    choose(&mut app, |_, r| r == Row::Group(Group::Level(Level::Safe)));
    press(&mut app, KeyCode::Char('d'));
    check("d on a group's line", status_bar(&mut app), s.choose_one);

    // r on the cache's line: its folder.
    choose_item(&mut app, &home, "cache");
    let cache = item(&app, &home, "cache").folder();
    let path = tss_scan::names::escape(&app.tree().expect("a tree").path(cache)).into_owned();
    press(&mut app, KeyCode::Char('r'));
    let rescanning = tss_strings::fill(STRINGS.message.rescanning, &[("path", &path)]);
    check("r on an item", status_bar(&mut app), &rescanning);

    // d with an item marked: checked again, as long as that takes, before
    // the dialog opens.
    let mut app = self::app(&home, Options::default());
    choose_item(&mut app, &home, "cache");
    press(&mut app, KeyCode::Char(' '));
    app.handle(&crossterm::event::Event::Key(crossterm::event::KeyEvent::new(
        KeyCode::Char('d'),
        crossterm::event::KeyModifiers::NONE,
    )));
    let mut buf = ratatui::buffer::Buffer::empty(AREA);
    crate::frame::render(&mut app, &mut buf, AREA);
    check("d, checking", screen_rows(&buf).pop().unwrap_or_default(), s.checking);
    until_asking(&mut app);
    let asking = status_bar(&mut app);

    // s before anything is matched.
    let (engine, _) = on_disk(&home.root);
    let mut fresh = App::new(
        engine,
        Options {
            tab: Tab::Smart,
            smart: Some(rules(&home.root)),
            ..Options::default()
        },
    );
    fresh.handle(&crossterm::event::Event::Key(crossterm::event::KeyEvent::new(
        KeyCode::Char('S'),
        crossterm::event::KeyModifiers::NONE,
    )));
    let mut buf = ratatui::buffer::Buffer::empty(AREA);
    crate::frame::render(&mut fresh, &mut buf, AREA);
    check(
        "S before matching",
        screen_rows(&buf).pop().unwrap_or_default(),
        s.still_finding,
    );

    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    assert!(
        !asking.contains(s.checking),
        "still checking with the dialog open: {asking:?}"
    );
}
