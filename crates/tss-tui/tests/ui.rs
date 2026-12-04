//! End-to-end tests of the interface on demo data: the real app, driven by
//! keys and a virtual clock, drawn into an in-memory buffer.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_demo::DemoConfig;
use tss_demo::blueprint::PRIVATE_FOLDERS;
use tss_model::TreeRead;
use tss_tui::app::{App, Options, Overlay, Tab};
use tss_tui::theme::{Mode, NcduBars, Palette, Terminal, Theme, TreeColours};

fn opts(rate: f64) -> Options {
    Options {
        demo: DemoConfig {
            seed: 3,
            entries: 8_000,
            rate,
            live_changes: false,
            ..DemoConfig::default()
        },
        ..Options::default()
    }
}

fn app(rate: f64) -> App {
    App::new(opts(rate))
}

fn draw(app: &mut App, w: u16, h: u16) -> Buffer {
    let area = Rect::new(0, 0, w, h);
    let mut buf = Buffer::empty(area);
    tss_tui::render(app, &mut buf, area);
    buf
}

fn key(app: &mut App, c: KeyCode) {
    app.handle(Event::Key(KeyEvent::new(c, KeyModifiers::NONE)));
}

fn screen_text(buf: &Buffer) -> String {
    let mut s = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            s.push_str(buf[(x, y)].symbol());
        }
        s.push('\n');
    }
    s
}

/// Runs the clock forward in frame-sized steps, drawing each frame.
fn run_for(app: &mut App, secs: f64, w: u16, h: u16) -> Buffer {
    let mut t = app.now;
    let end = t + secs;
    let mut buf = draw(app, w, h);
    while t < end {
        t += 1.0 / 30.0;
        app.tick(t);
        buf = draw(app, w, h);
    }
    buf
}

#[test]
fn no_tab_ever_prints_a_control_character() {
    // Arrange: in Downloads, where the demo plants names with escape
    // sequences, a newline and a right-to-left override.
    let mut a = app(0.0);
    let t = &a.demo.tree;
    let downloads = t
        .children(t.root())
        .iter()
        .copied()
        .find(|&c| t.name(c) == b"Downloads")
        .expect("Downloads");
    a.set_cwd(downloads, None);
    let mut screens = Vec::new();

    // Act: every tab, the ncdu list by name and its largest files, the info
    // panel and the help.
    for k in ['1', '3', '4', '2', 'n'] {
        key(&mut a, KeyCode::Char(k));
        screens.push(screen_text(&run_for(&mut a, 0.3, 200, 80)));
    }
    let by_name = screens.len() - 1;
    for k in ['F', 'i', '?'] {
        key(&mut a, KeyCode::Char(k));
        screens.push(screen_text(&run_for(&mut a, 0.3, 200, 80)));
    }

    // Assert: the odd names are on screen, escaped, and nothing that steers
    // the terminal or the text's direction is.
    for planted in [
        "\\e[31mred-alert\\e[0m.txt",
        "line\\nbreak.txt",
        "right-to-left \\u{202e}fdp.exe",
    ] {
        assert!(screens[by_name].contains(planted), "{planted} isn't shown escaped");
    }
    let steering = |c: &char| {
        c.is_control() && *c != '\n' || ('\u{202a}'..='\u{202e}').contains(c) || ('\u{2066}'..='\u{2069}').contains(c)
    };
    for (i, s) in screens.iter().enumerate() {
        let bad: Vec<char> = s.chars().filter(steering).collect();
        assert!(bad.is_empty(), "screen {i} has {bad:?}");
    }
}

#[test]
fn the_largest_files_view_shows_planted_odd_names_escaped() {
    // Arrange
    let mut a = app(0.0);
    let downloads = a
        .demo
        .tree
        .children(0)
        .iter()
        .copied()
        .find(|&c| a.demo.tree.name(c) == b"Downloads")
        .expect("Downloads");
    a.set_cwd(downloads, None);
    key(&mut a, KeyCode::Char('2'));
    key(&mut a, KeyCode::Char('n'));

    // Act
    let text = screen_text(&run_for(&mut a, 0.2, 200, 80));

    // Assert
    assert!(
        text.contains("\\e[31mred-alert\\e[0m.txt"),
        "escape sequence not shown escaped"
    );
    assert!(text.contains("line\\nbreak.txt"), "newline not shown escaped");
}

#[test]
fn a_zoom_animation_finishes_and_the_map_goes_quiet() {
    // Arrange
    let mut a = app(0.0);
    run_for(&mut a, 0.3, 160, 44);
    key(&mut a, KeyCode::Down);
    let target = a.selected.expect("an arrow key selects the largest folder");

    // Act
    key(&mut a, KeyCode::Enter);
    run_for(&mut a, 0.1, 160, 44);
    let moving = a.map.animating(a.now);
    run_for(&mut a, 1.0, 160, 44);

    // Assert
    assert_eq!(a.cwd, target);
    assert!(moving, "the zoom should animate");
    assert!(!a.map.animating(a.now), "the zoom should have finished");
}

#[test]
fn switching_tabs_keeps_the_folder_and_selection() {
    // Arrange
    let mut a = app(0.0);
    run_for(&mut a, 0.3, 160, 44);
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Enter);
    run_for(&mut a, 0.5, 160, 44);
    key(&mut a, KeyCode::Down);
    let (cwd, sel) = (a.cwd, a.selected);

    // Act
    for k in ['2', '3', '4', '1'] {
        key(&mut a, KeyCode::Char(k));
        run_for(&mut a, 0.1, 160, 44);
    }

    // Assert
    assert_eq!((a.cwd, a.selected), (cwd, sel));
    assert_eq!(a.tab, Tab::Tree);
}

#[test]
fn the_tab_keys_switch_tabs_with_the_settings_open() {
    // Arrange
    let mut a = app(0.0);
    run_for(&mut a, 0.2, 160, 44);
    key(&mut a, KeyCode::Char('o'));

    // Act
    let mut tabs = Vec::new();
    for k in [
        KeyCode::Char('2'),
        KeyCode::Char('3'),
        KeyCode::Char('1'),
        KeyCode::Char('3'),
    ] {
        key(&mut a, k);
        run_for(&mut a, 0.1, 160, 44);
        tabs.push(a.tab);
    }

    // Assert
    assert_eq!(tabs, [Tab::Ncdu, Tab::Dupes, Tab::Tree, Tab::Dupes]);
    assert!(
        matches!(a.overlay, Some(Overlay::Settings { .. })),
        "the settings should stay open while tabs change, got {:?}",
        a.overlay
    );
}

#[test]
fn the_app_is_purple_only_while_the_tree_and_the_bars_both_are() {
    // Arrange: the default look is purple for both.
    let mut a = app(0.0);
    let lavender = Theme::purple_pair().1.to_rgb();
    let purple_at_start = a.theme.accent == lavender;
    key(&mut a, KeyCode::Char('o'));
    key(&mut a, KeyCode::Down);

    // Act: tree colours to Type colouring and back, then the bars to Type
    // coloured and to Classic.
    key(&mut a, KeyCode::Right);
    let tree_type = (a.opts.look.tree, a.theme.accent == lavender);
    key(&mut a, KeyCode::Left);
    let both_purple = a.theme.accent == lavender;
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Right);
    let bars_type = (a.opts.look.ncdu, a.theme.accent == lavender);
    key(&mut a, KeyCode::Left);
    key(&mut a, KeyCode::Left);
    let bars_classic = (a.opts.look.ncdu, a.theme.accent == lavender);

    // Assert
    assert!(purple_at_start, "the default look should have the lavender accent");
    assert_eq!(
        tree_type,
        (TreeColours::Type, false),
        "a type-coloured tree keeps the usual accent"
    );
    assert!(
        both_purple,
        "back to purple for both should bring the lavender accent back"
    );
    assert_eq!(
        bars_type,
        (NcduBars::Type, false),
        "type-coloured bars keep the usual accent"
    );
    assert_eq!(
        bars_classic,
        (NcduBars::Classic, false),
        "classic bars keep the usual accent"
    );
}

#[test]
fn ctrl_r_and_cmd_r_reveal_the_selection_without_rescanning() {
    // Arrange: a finished scan with a tile selected.
    let mut a = app(0.0);
    run_for(&mut a, 0.3, 160, 44);
    key(&mut a, KeyCode::Down);
    let selected = a.selected.expect("an arrow key selects the largest folder");
    let mut screens = Vec::new();

    // Act: Ctrl-r on the Tree tab, ⌘r on the ncdu tab, where a plain r rescans.
    for (tab, held) in [('1', KeyModifiers::CONTROL), ('2', KeyModifiers::SUPER)] {
        key(&mut a, KeyCode::Char(tab));
        a.handle(Event::Key(KeyEvent::new(KeyCode::Char('r'), held)));
        screens.push(screen_text(&run_for(&mut a, 0.1, 160, 44)));
    }

    // Assert
    for (i, s) in screens.iter().enumerate() {
        assert!(
            s.contains("reveal in Finder"),
            "screen {i} should say it reveals the item"
        );
        assert!(!s.contains("rescanning"), "screen {i} shows a rescan");
    }
    assert_eq!(a.selected, Some(selected), "a rescan would have cleared the selection");
}

#[test]
fn letters_held_with_ctrl_or_cmd_are_not_the_plain_letters() {
    // Arrange: a finished scan with a tile selected, on the Tree tab, where
    // a plain r rescans and a plain d asks to delete.
    let mut a = app(0.0);
    run_for(&mut a, 0.3, 160, 44);
    key(&mut a, KeyCode::Down);
    let selected = a.selected.expect("an arrow key selects the largest folder");
    let shift = KeyModifiers::SHIFT;
    let presses = [
        // As the kitty keyboard protocol sends them: the unshifted letter
        // with Shift among the modifiers.
        (KeyCode::Char('r'), KeyModifiers::CONTROL | shift),
        (KeyCode::Char('r'), KeyModifiers::SUPER | shift),
        (KeyCode::Char('d'), KeyModifiers::CONTROL),
        (KeyCode::Char('d'), KeyModifiers::SUPER),
    ];
    let mut seen = Vec::new();

    // Act
    for (code, held) in presses {
        a.handle(Event::Key(KeyEvent::new(code, held)));
        let text = screen_text(&run_for(&mut a, 0.1, 160, 44));
        seen.push((
            format!("{held:?} {code:?}"),
            text.contains("reveal in Finder"),
            text.contains("rescanning"),
            a.overlay.is_some(),
            a.selected == Some(selected),
        ));
    }

    // Assert: nothing revealed, rescanned or asked, and the selection kept.
    for (press, revealed, rescanned, overlay, kept) in seen {
        assert!(!revealed, "{press} revealed the item: only Ctrl-r and ⌘r do");
        assert!(!rescanned, "{press} rescanned like a plain r");
        assert!(!overlay, "{press} opened a dialog like a plain letter");
        assert!(kept, "{press} lost the selection");
    }
}

#[test]
fn ctrl_y_does_not_confirm_a_delete() {
    // Arrange: the delete dialog open on the selected folder.
    let mut a = app(0.0);
    run_for(&mut a, 0.3, 160, 44);
    key(&mut a, KeyCode::Down);
    let selected = a.selected.expect("an arrow key selects the largest folder");
    key(&mut a, KeyCode::Char('d'));
    assert!(matches!(a.overlay, Some(Overlay::Confirm { .. })), "d should ask first");

    // Act
    a.handle(Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)));
    run_for(&mut a, 0.1, 160, 44);

    // Assert
    assert!(
        matches!(a.overlay, Some(Overlay::Confirm { .. })),
        "Ctrl-y answered the dialog like a plain y"
    );
    assert!(
        a.demo.tree.children(a.cwd).contains(&selected),
        "the folder was deleted"
    );
}

#[test]
fn deleting_in_the_demo_removes_the_item_and_lowers_the_total() {
    // Arrange
    let mut a = app(0.0);
    run_for(&mut a, 0.3, 160, 44);
    key(&mut a, KeyCode::Down);
    let victim = a.selected.expect("selected");
    let before = a.demo.tree.disk(0);
    let size = a.demo.tree.disk(victim);

    // Act: the dialog drawn, then answered.
    key(&mut a, KeyCode::Char('d'));
    run_for(&mut a, 0.1, 160, 44);
    key(&mut a, KeyCode::Char('y'));
    run_for(&mut a, 1.0, 160, 44);

    // Assert
    assert!(!a.demo.tree.is_present(victim));
    assert_eq!(a.demo.tree.disk(0), before - size);
}

#[test]
fn arrow_keys_move_to_a_tile_on_that_side() {
    // Arrange
    let mut a = app(0.0);
    run_for(&mut a, 0.3, 160, 44);
    key(&mut a, KeyCode::Down);
    let first = a.selected.expect("selected");
    let r0 = a.map.tile_of(first).expect("tile").rect;

    // Act
    key(&mut a, KeyCode::Right);
    run_for(&mut a, 0.1, 160, 44);
    let second = a.selected.expect("still selected");
    let r1 = a.map.tile_of(second).expect("tile").rect;

    // Assert
    assert_ne!(first, second);
    assert!(r1.x >= r0.right() - 1, "moved right: {r0:?} -> {r1:?}");
}

#[test]
fn during_a_scan_the_map_animates_and_after_it_settles() {
    // Arrange
    let mut a = app(5_000.0);

    // Act: frame by frame through the scan, noting whether tiles were moving.
    let mut moving_while_scanning = 0;
    let mut t = 0.0;
    while t < 3.5 {
        t += 1.0 / 30.0;
        a.tick(t);
        draw(&mut a, 160, 44);
        if a.scanning() && a.map.animating(a.now) {
            moving_while_scanning += 1;
        }
    }
    run_for(&mut a, 1.0, 160, 44);

    // Assert
    assert!(
        moving_while_scanning > 10,
        "tiles moved in only {moving_while_scanning} frames of the scan"
    );
    assert!(
        !a.scanning(),
        "about 8,000 entries at 5,000 a second should be done in 3.5 s"
    );
    assert!(!a.map.animating(a.now + 1.0), "nothing should move once settled");
}

#[test]
fn r_after_the_scan_starts_the_demo_scan_again() {
    // Arrange
    let mut a = app(40_000.0);
    run_for(&mut a, 1.0, 160, 44);
    assert!(!a.scanning(), "the scan should have finished");
    let detail = a.opts.map.detail;
    key(&mut a, KeyCode::Char('+'));

    // Act
    key(&mut a, KeyCode::Char('r'));
    let buf = run_for(&mut a, 0.05, 160, 44);

    // Assert: scanning from the start, settings kept, still on the Tree tab.
    assert!(a.scanning(), "r should restart the scan");
    assert!(a.demo.tree.progress() < 0.5, "progress {}", a.demo.tree.progress());
    assert_eq!(a.opts.map.detail, detail + 1, "the detail level is kept");
    assert!(screen_text(&buf).contains("scanning"));
}

#[test]
fn the_ascii_map_draws_its_lines_and_dots_in_ascii() {
    // Arrange: the map alone, through a scan with odd names and live changes.
    let mut theme = tss_tui::theme::Theme::picks();
    theme.style.glyphs = tss_tui::theme::Glyphs::Ascii;
    let opts = Options {
        demo: DemoConfig {
            seed: 3,
            entries: 8_000,
            rate: 5_000.0,
            live_changes: true,
            ..DemoConfig::default()
        },
        custom: Some(theme),
        bare: true,
        ..Options::default()
    };
    let mut a = App::new(opts);
    // The characters the Unicode styles draw lines, cut names and small items
    // with. Names keep their own letters: the style is an ASCII look.
    let unicode_drawing = |s: &str| {
        s.chars()
            .any(|c| matches!(c, '\u{2500}'..='\u{257F}' | '…' | '·' | '•' | '∙' | '⠿'))
    };

    // Act
    let mut seen = Vec::new();
    for _ in 0..90 {
        let t = a.now + 1.0 / 30.0;
        a.tick(t);
        let buf = draw(&mut a, 140, 40);
        seen.extend(
            buf.content()
                .iter()
                .map(|c| c.symbol().to_string())
                .filter(|s| unicode_drawing(s)),
        );
    }

    // Assert
    seen.sort();
    seen.dedup();
    assert!(seen.is_empty(), "Unicode lines or dots on the ASCII map: {seen:?}");
}

#[test]
fn overline_lines_use_no_blocks_keep_text_off_them_and_meet_the_lines_down() {
    // Arrange: the box-line map with its lines across drawn as overlines, the
    // scan done and nothing fading (a fading tile has no lines).
    let mut theme = tss_tui::theme::Theme::bevelled();
    theme.style.glyphs = tss_tui::theme::Glyphs::Lines;
    theme.style.grid = tss_tui::theme::Grid::Lines;
    theme.style.border = tss_tui::theme::Border::None;
    theme.style.quarter_rows = false;
    theme.style.overline_across = true;
    let opts = Options {
        demo: DemoConfig {
            seed: 3,
            entries: 8_000,
            rate: 50_000.0,
            live_changes: false,
            ..DemoConfig::default()
        },
        custom: Some(theme),
        bare: true,
        ..Options::default()
    };
    let mut a = App::new(opts);
    let over = tss_tui::overline::OVERLINE;
    let down = |s: &str| s == "│";

    // Act
    let buf = run_for(&mut a, 2.0, 140, 40);

    // Assert
    let area = buf.area;
    let (mut blocks, mut lettered, mut unmet, mut overlined, mut ends) = (Vec::new(), Vec::new(), Vec::new(), 0, 0);
    // A title bar: the run of cells of this colour to the left holds its bold name.
    let in_title = |x: u16, y: u16| {
        let bg = buf[(x, y)].bg;
        (area.left()..=x)
            .rev()
            .take_while(|&i| buf[(i, y)].bg == bg)
            .any(|i| buf[(i, y)].modifier.contains(ratatui::style::Modifier::BOLD))
    };
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &buf[(x, y)];
            let sym = cell.symbol();
            if sym.chars().any(|c| ('\u{2580}'..='\u{259F}').contains(&c)) {
                blocks.push(sym.to_string());
            }
            if cell.modifier.contains(over) {
                overlined += 1;
                if sym != " " && !down(sym) {
                    lettered.push((x, y, sym.to_string()));
                }
            }
            // A line down that ends here, above another tile.
            if down(sym) && y + 1 < area.bottom() && !down(buf[(x, y + 1)].symbol()) {
                ends += 1;
                if !buf[(x, y + 1)].modifier.contains(over) && !in_title(x, y + 1) {
                    unmet.push((x, y));
                }
            }
        }
    }
    blocks.sort();
    blocks.dedup();
    assert!(blocks.is_empty(), "block characters on the map: {blocks:?}");
    assert!(overlined > 100, "only {overlined} overlined cells");
    assert!(
        lettered.is_empty(),
        "text on cells carrying a line across: {lettered:?}"
    );
    assert!(ends > 20, "only {ends} lines down end above a tile");
    assert!(
        unmet.is_empty(),
        "lines down that end without meeting a line across: {unmet:?}"
    );
}

/// The app on H's look with `f` applied, settled after a quick scan.
fn settled_h(f: impl Fn(&mut tss_tui::theme::Theme), tab: Tab, w: u16, h: u16) -> (App, Buffer) {
    let mut theme = tss_tui::theme::Theme::bevelled();
    f(&mut theme);
    let mut a = App::new(Options {
        demo: DemoConfig {
            seed: 3,
            entries: 8_000,
            rate: 50_000.0,
            live_changes: false,
            ..DemoConfig::default()
        },
        custom: Some(theme),
        tab,
        bare: true,
        ..Options::default()
    });
    let buf = run_for(&mut a, 2.0, w, h);
    (a, buf)
}

#[test]
fn a_folder_asked_for_opens_once_the_scan_finds_it_and_a_missing_one_leaves_the_top() {
    // Arrange: a real folder two levels down, found in a fully scanned tree.
    let mut full = app(0.0);
    full.tick(0.1);
    let t = &full.demo.tree;
    let dirs = |n| {
        t.children(n)
            .iter()
            .copied()
            .filter(|&c| t.is_dir(c))
            .collect::<Vec<_>>()
    };
    let (top, inner) = dirs(t.root())
        .into_iter()
        .find_map(|d| dirs(d).first().map(|&i| (d, i)))
        .expect("the demo has a folder inside a folder");
    let name = |n| String::from_utf8_lossy(t.name(n)).into_owned();
    let path: &'static str = Box::leak(format!("{}/{}", name(top), name(inner)).into_boxed_str());
    let opened = |open: &'static str| {
        let mut a = App::new(Options {
            demo: DemoConfig {
                seed: 3,
                entries: 8_000,
                rate: 5_000.0,
                live_changes: false,
                ..DemoConfig::default()
            },
            open: Some(open),
            ..Options::default()
        });
        run_for(&mut a, 3.0, 120, 36);
        let cwd = a.cwd;
        let root = a.demo.tree.root();
        (String::from_utf8_lossy(a.demo.tree.name(cwd)).into_owned(), cwd == root)
    };

    // Act
    let (found, found_at_top) = opened(path);
    let (missing, missing_at_top) = opened("No such folder/anywhere");

    // Assert
    assert_eq!(found, name(inner), "asked for {path}");
    assert!(!found_at_top);
    assert!(missing_at_top, "a missing folder moved the view to {missing}");
}

#[test]
fn every_tag_on_the_map_is_in_the_key_once_with_its_name() {
    use tss_tui::theme::Small;

    // Arrange
    let (a, buf) = settled_h(|t| t.style.small = Small::Key, Tab::Tree, 140, 40);

    // Act
    let tags = a.map.tags().to_vec();
    let text = screen_text(&buf);
    let key: Vec<&str> = text
        .lines()
        .skip(1)
        .map(|l| l.chars().skip(140 - 34).collect::<String>())
        .map(|l| Box::leak(l.into_boxed_str()) as &str)
        .collect();

    // Assert: tiles too small for names exist on this map, each tag is
    // unique, and its key line starts with the tag and part of the name.
    assert!(tags.len() > 5, "only {} tiles tagged", tags.len());
    let mut seen = std::collections::HashSet::new();
    for (i, &(tag, n)) in tags.iter().enumerate().take(key.len()) {
        assert!(seen.insert(tag), "tag {tag} used twice");
        let line = key[i].trim_start();
        assert!(line.starts_with(tag), "key line {i} is {line:?}, not tag {tag}");
        let name = String::from_utf8_lossy(a.demo.tree.name(n)).into_owned();
        let head: String = name.chars().take(3).collect();
        assert!(line.contains(&head), "key line {line:?} lacks the start of {name:?}");
    }
}

#[test]
fn every_ncdu_bar_stays_in_its_column_so_names_line_up() {
    use tss_tui::theme::Bars;

    let all = [
        Bars::Eighths,
        Bars::Hash,
        Bars::Mono,
        Bars::Shade,
        Bars::Braille,
        Bars::Line,
        Bars::Dots,
        Bars::Heat,
        Bars::Row,
        Bars::Stack,
        Bars::Label,
        Bars::Thin,
        Bars::HashColour,
        Bars::HashFine,
        Bars::HashDots,
        Bars::HashArrow,
        Bars::HashHtop,
        Bars::HashThin,
        Bars::Ncdu2,
        Bars::Wide,
        Bars::Ticks,
        Bars::HashHeat,
        Bars::HashTint,
        Bars::Slice,
        Bars::Cache,
        Bars::Underline,
        Bars::BrailleMatrix,
        Bars::BrailleMiddle,
        Bars::BrailleRibbon,
        Bars::Checker,
        Bars::Led,
        Bars::Segments,
        Bars::Ncdu2Braille,
        Bars::HashBraille,
        Bars::BraillePercent,
    ];
    for bars in all {
        // Arrange
        let (_, buf) = settled_h(|t| t.style.bars = bars, Tab::Ncdu, 120, 30);

        // Act: where the header puts "Name", and what each row has there.
        let text = screen_text(&buf);
        let lines: Vec<Vec<char>> = text.lines().map(|l| l.chars().collect()).collect();
        let head = &lines[0];
        let name_x = (0..head.len().saturating_sub(4))
            .find(|&i| head[i..i + 4].iter().collect::<String>() == "Name")
            .unwrap_or_else(|| panic!("{bars:?}: no Name header in {:?}", head.iter().collect::<String>()));

        // Assert: every row's name starts right under the header's.
        let rows: Vec<&Vec<char>> = lines[1..].iter().filter(|l| l.contains(&'/')).collect();
        assert!(rows.len() > 5, "{bars:?}: only {} rows", rows.len());
        for row in rows {
            let s: String = row.iter().collect();
            assert!(
                row[name_x] != ' ' && row[name_x - 1] == ' ',
                "{bars:?}: name not under its header in {s:?}"
            );
        }
    }
}

#[test]
fn ncdu_slices_follow_one_another_down_the_column() {
    use tss_tui::theme::Bars;

    // Arrange
    let (_, buf) = settled_h(|t| t.style.bars = Bars::Slice, Tab::Ncdu, 120, 30);

    // Act: the span of each row's slice inside the graph's brackets.
    let text = screen_text(&buf);
    let spans: Vec<(usize, usize)> = text
        .lines()
        .skip(1)
        .filter_map(|l| {
            let chars: Vec<char> = l.chars().collect();
            let open = chars.iter().position(|&c| c == '[')?;
            let inner = &chars[open + 1..(open + 21).min(chars.len())];
            let first = inner.iter().position(|&c| c == '#' || c == '|')?;
            let last = inner.iter().rposition(|&c| c == '#' || c == '|')?;
            Some((first, last))
        })
        .collect();

    // Assert: rows come largest first, so each slice starts no earlier than
    // the one above ended, and the first starts at the left.
    assert!(spans.len() > 5, "only {} slices", spans.len());
    assert_eq!(spans[0].0, 0, "the first slice starts at the left");
    for w in spans.windows(2) {
        assert!(
            w[1].0 >= w[0].1,
            "slice {:?} starts inside the one above, {:?}",
            w[1],
            w[0]
        );
    }
}

fn type_text(app: &mut App, s: &str) {
    for c in s.chars() {
        key(app, KeyCode::Char(c));
    }
}

/// The names in the ncdu list on `screen`, read from under its Name heading.
fn listed_names(screen: &str) -> Vec<String> {
    let lines: Vec<&str> = screen.lines().collect();
    let head = lines
        .iter()
        .position(|l| l.contains("Size") && l.contains("Name"))
        .expect("the list's heading");
    let col = lines[head].chars().collect::<Vec<_>>();
    let at = (0..col.len())
        .find(|&i| col[i..].starts_with(&['N', 'a', 'm', 'e']))
        .unwrap();
    lines[head + 1..]
        .iter()
        .take_while(|l| !l.contains("Total disk usage"))
        .map(|l| l.chars().skip(at).collect::<String>().trim().to_string())
        .filter(|n| !n.is_empty())
        .collect()
}

#[test]
fn a_filter_keeps_only_matching_rows_in_the_ncdu_list_after_its_drawer_closes() {
    // Arrange
    let mut a = app(0.0);
    run_for(&mut a, 0.2, 160, 44);
    key(&mut a, KeyCode::Char('2'));
    let t = &a.demo.tree;
    let holds_mkv = |n: u32| -> bool {
        let mut stack = vec![n];
        while let Some(x) = stack.pop() {
            if !t.is_dir(x) && t.name(x).ends_with(b".mkv") {
                return true;
            }
            stack.extend_from_slice(t.children(x));
        }
        false
    };
    let mut want: Vec<String> = t
        .children(t.root())
        .iter()
        .filter(|&&c| holds_mkv(c))
        .map(|&c| format!("{}/", String::from_utf8_lossy(t.name(c))))
        .collect();

    // Act: the name pattern typed in the drawer's first row, then closed.
    key(&mut a, KeyCode::Char('f'));
    key(&mut a, KeyCode::Down);
    type_text(&mut a, "*.mkv");
    key(&mut a, KeyCode::Esc);
    let screen = screen_text(&run_for(&mut a, 0.2, 160, 44));

    // Assert
    let mut got = listed_names(&screen);
    want.sort();
    got.sort();
    assert!(!want.is_empty(), "the demo has .mkv files");
    assert_eq!(got, want, "the list should hold just the folders with .mkv files");
    assert!(screen.contains("filter: *.mkv"), "the breadcrumb bar shows the filter");
}

#[test]
fn a_pattern_ending_in_a_slash_keeps_everything_inside_folders_of_that_name() {
    // Arrange
    let mut a = app(0.0);
    run_for(&mut a, 0.2, 160, 44);

    // Act
    key(&mut a, KeyCode::Char('f'));
    key(&mut a, KeyCode::Down);
    type_text(&mut a, "node_modules/");

    // Assert: some files pass, and each has a node_modules folder above it.
    let t = &a.demo.tree;
    let lit = a.filter.lit().expect("a filter is set");
    let files: Vec<u32> = lit.iter().copied().filter(|&n| !t.is_dir(n)).collect();
    assert!(!files.is_empty(), "the demo's projects have node_modules");
    assert_eq!(files.len() as u64, a.filter.files);
    for f in files {
        let inside = t
            .path_ids(f)
            .iter()
            .any(|&p| t.is_dir(p) && t.name(p) == b"node_modules");
        assert!(
            inside,
            "{} passed outside node_modules",
            String::from_utf8_lossy(t.name(f))
        );
    }
}

#[test]
fn digits_type_into_the_filters_include_row_but_switch_tabs_from_its_other_rows() {
    // Arrange: on the Tree tab, the drawer open on its Include row, under Type.
    let mut a = app(0.0);
    run_for(&mut a, 0.2, 160, 44);
    key(&mut a, KeyCode::Char('f'));
    key(&mut a, KeyCode::Down);

    // Act
    key(&mut a, KeyCode::Char('2'));
    let on_include = (a.tab, a.filter.include.clone());
    key(&mut a, KeyCode::Up);
    key(&mut a, KeyCode::Char('2'));
    let on_type = a.tab;

    // Assert
    assert_eq!(on_include, (Tab::Tree, "2".to_string()), "on Include, 2 is typed");
    assert_eq!(on_type, Tab::Ncdu, "on Type, 2 switches to ncdu");
    assert!(
        matches!(a.overlay, Some(Overlay::Filter { .. })),
        "the drawer stays open"
    );
}

#[test]
fn the_errors_overlay_lists_each_unreadable_folder_under_its_errors_identifier() {
    // Arrange: the demo with the folders macOS keeps private locked; they
    // fail with EPERM, the demo's own locked folder with EACCES.
    let mut a = App::new(Options {
        demo: DemoConfig {
            seed: 3,
            entries: 8_000,
            rate: 0.0,
            live_changes: false,
            private_folders: true,
        },
        ..Options::default()
    });
    run_for(&mut a, 0.2, 200, 60);
    let t = &a.demo.tree;
    let root = t.root();
    let path = |n: u32| {
        let names: Vec<String> = t.path_ids(n)[1..]
            .iter()
            .map(|&x| String::from_utf8_lossy(t.name(x)).into_owned())
            .collect();
        names.join("/")
    };
    let expected: Vec<(String, &str)> = tss_tui::errors::unreadable(t)
        .into_iter()
        .map(|n| {
            let p = path(n);
            let private = PRIVATE_FOLDERS.iter().any(|f| p == format!("Library/{f}"));
            (format!("~/{p}"), if private { "EPERM" } else { "EACCES" })
        })
        .collect();
    assert!(root == 0 && expected.len() == PRIVATE_FOLDERS.len() + 1);

    // Act
    key(&mut a, KeyCode::Char('!'));
    let screen = screen_text(&run_for(&mut a, 0.1, 200, 60));

    // Assert: each folder's line comes under its identifier's heading, the
    // nearest heading above it.
    let lines: Vec<&str> = screen.lines().collect();
    let headings = ["EPERM", "EACCES", "TIMED OUT", "WARNINGS"];
    // What is inside the box's borders, the map showing either side of it.
    let inside = |l: &str| {
        l.split('│')
            .nth(1)
            .unwrap_or("")
            .trim_start_matches([' ', '▌'])
            .to_string()
    };
    for (folder, id) in &expected {
        let at = lines
            .iter()
            .position(|l| inside(l).starts_with(&format!("{folder} ")))
            .unwrap_or_else(|| panic!("{folder} isn't listed:\n{screen}"));
        let above = lines[..at]
            .iter()
            .rev()
            .find_map(|l| headings.iter().find(|h| inside(l).starts_with(*h)))
            .unwrap_or_else(|| panic!("no heading above {folder}:\n{screen}"));
        assert_eq!(above, id, "{folder} is under {above}");
    }
    assert!(
        screen.contains(&format!("! {} unreadable", expected.len())),
        "the status bar counts them all"
    );
}

#[test]
fn a_delete_is_confirmed_only_from_a_dialog_on_screen() {
    for h in 1..=14u16 {
        // Arrange: a folder selected and its delete asked for, the dialog
        // drawn at least once.
        let mut a = app(0.0);
        run_for(&mut a, 0.2, 80, h);
        key(&mut a, KeyCode::Down);
        let target = a.selected.expect("an arrow key selects the largest folder");
        key(&mut a, KeyCode::Char('d'));
        let shown = screen_text(&run_for(&mut a, 0.1, 80, h)).contains("Move to Trash");

        // Act
        key(&mut a, KeyCode::Char('y'));

        // Assert
        let deleted = !a.demo.tree.is_present(target);
        assert_eq!(deleted, shown, "at 80×{h}: dialog on screen {shown}, deleted {deleted}");
        if h >= 7 {
            assert!(shown, "at 80×{h} there is room for the dialog, but it wasn't shown");
        }
    }
}

#[test]
fn keys_typed_before_the_delete_dialog_is_drawn_dont_answer_it() {
    // Arrange
    let mut a = app(0.0);
    run_for(&mut a, 0.2, 160, 44);
    key(&mut a, KeyCode::Down);
    let target = a.selected.expect("selected");

    // Act: d and y in one burst, as a paste or fast typing delivers them.
    key(&mut a, KeyCode::Char('d'));
    key(&mut a, KeyCode::Char('y'));
    run_for(&mut a, 0.1, 160, 44);

    // Assert
    assert!(a.demo.tree.is_present(target), "y answered a dialog nobody saw");
    assert!(
        matches!(a.overlay, Some(Overlay::Confirm { .. })),
        "the dialog waits on screen"
    );
}

/// The demo app on a terminal that shows only `terminal`, settled.
fn app_on(terminal: Terminal) -> App {
    let mut a = App::new(Options { terminal, ..opts(0.0) });
    run_for(&mut a, 0.2, 160, 44);
    a
}

/// Every screen the app can show: each tab, then each overlay over the first.
fn every_screen(a: &mut App) -> Vec<(String, Buffer)> {
    let mut out = Vec::new();
    for tab in ['1', '2', '3'] {
        key(a, KeyCode::Char(tab));
        key(a, KeyCode::Down);
        out.push((format!("tab {tab}"), draw(a, 160, 44)));
    }
    key(a, KeyCode::Char('1'));
    for overlay in ['o', 'f', '!', '?', 'i'] {
        key(a, KeyCode::Char(overlay));
        out.push((format!("{overlay} over the first tab"), draw(a, 160, 44)));
        key(a, KeyCode::Esc);
        if overlay == 'i' {
            key(a, KeyCode::Char('i'));
        }
    }
    key(a, KeyCode::Char('d'));
    out.push(("the delete dialog".into(), draw(a, 160, 44)));
    out
}

/// Whether a terminal can show a colour sent to it.
type Shows = fn(ratatui::style::Color) -> bool;

#[test]
fn each_fallback_sends_only_what_its_terminal_can_show() {
    use ratatui::style::Color;
    let fallbacks: [(Palette, Shows); 3] = [
        (Palette::Fixed256, |c| matches!(c, Color::Reset | Color::Indexed(16..))),
        (Palette::Ansi16, |c| matches!(c, Color::Reset | Color::Indexed(0..16))),
        (Palette::None, |c| c == Color::Reset),
    ];
    for (palette, shows) in fallbacks {
        // Arrange
        let mut a = app_on(Terminal { palette, ascii: false });

        // Act
        let screens = every_screen(&mut a);

        // Assert
        for (name, buf) in &screens {
            if let Some(c) = buf.content.iter().flat_map(|c| [c.fg, c.bg]).find(|&c| !shows(c)) {
                panic!("{palette:?}, {name}: sent {c:?}\n{}", screen_text(buf));
            }
        }
    }
}

#[test]
fn the_ascii_fallback_draws_no_braille_box_lines_or_symbols() {
    // Arrange: names at the top of the demo tree are plain ASCII, so anything
    // else on screen was drawn by tss. The half and full blocks and shades
    // stay: every console font has them.
    let kept = |c: char| c.is_ascii() || "▀▄▌▐█░▒▓".contains(c);
    let mut a = app_on(Terminal {
        palette: Palette::Rgb,
        ascii: true,
    });

    // Act
    let screens = every_screen(&mut a);

    // Assert
    for (name, buf) in &screens {
        let screen = screen_text(buf);
        let other: String = screen.chars().filter(|&c| !kept(c)).collect();
        assert!(other.is_empty(), "{name}: drew {other:?}\n{screen}");
    }
}

#[test]
fn options_changed_in_a_fallback_keep_it_and_offer_only_what_it_can_show() {
    // Arrange: 16 colours and ASCII, so the ncdu bars are always Classic.
    let mut a = app_on(Terminal {
        palette: Palette::Ansi16,
        ascii: true,
    });
    key(&mut a, KeyCode::Char('o'));
    let drawer = screen_text(&draw(&mut a, 160, 44));

    // Act: the tree's colours, under the mode, to Type colouring.
    key(&mut a, KeyCode::Down);
    key(&mut a, KeyCode::Right);
    key(&mut a, KeyCode::Esc);
    let after = draw(&mut a, 160, 44);

    // Assert
    assert!(
        drawer.contains("Type colouring"),
        "the tree's colours are offered:\n{drawer}"
    );
    assert!(
        !drawer.contains("Type coloured"),
        "bars that can only be Classic are offered:\n{drawer}"
    );
    assert_eq!(a.opts.look.tree, TreeColours::Type, "→ changed the tree's colours");
    assert_eq!(a.theme.palette, Palette::Ansi16, "the change dropped the 16 colours");
    assert!(a.theme.ascii, "the change dropped ASCII");
    let sent_rgb = after
        .content
        .iter()
        .any(|c| matches!(c.fg, ratatui::style::Color::Rgb(..)));
    assert!(!sent_rgb, "RGB colours reached the screen after the change");
}

#[test]
fn enter_in_the_options_changes_nothing() {
    // Arrange: the options open on their first setting, the tree's colours.
    let mut a = app(0.0);
    run_for(&mut a, 0.2, 160, 44);
    key(&mut a, KeyCode::Char('o'));
    let (look, overlay) = (a.opts.look, a.overlay.clone());

    // Act
    key(&mut a, KeyCode::Enter);

    // Assert
    assert_eq!(a.opts.look, look, "↵ changed a setting");
    assert_eq!(a.overlay, overlay, "↵ moved or closed the options");
}

#[test]
fn without_colour_there_is_no_tree_and_nothing_to_set() {
    // Arrange
    let mut a = app_on(Terminal {
        palette: Palette::None,
        ascii: false,
    });
    let opened_on = a.tab;

    // Act
    key(&mut a, KeyCode::Char('2'));
    let two = a.tab;
    key(&mut a, KeyCode::Char('3'));
    let three = a.tab;
    key(&mut a, KeyCode::Char('1'));
    let one = a.tab;
    key(&mut a, KeyCode::Char('o'));
    let options = a.overlay.clone();
    key(&mut a, KeyCode::Char('?'));
    let screen = screen_text(&draw(&mut a, 160, 60));

    // Assert
    assert_eq!(opened_on, Tab::Ncdu, "tss opened on {opened_on:?}");
    assert_eq!((one, two, three), (Tab::Ncdu, Tab::Dupes, Tab::Dupes), "1, 2 and 3");
    assert_eq!(options, None, "o opened the options with nothing in them");
    let tabs = screen.lines().next().unwrap_or_default();
    assert!(!tabs.contains("Tree") && tabs.contains("1 ncdu"), "the tab bar: {tabs}");
    assert!(
        !screen.contains("zoom into"),
        "the help lists the Tree's keys:\n{screen}"
    );
    assert!(!screen.contains("options"), "the help lists o:\n{screen}");
}

#[test]
fn simple_mode_is_the_app_without_colour_and_flashy_brings_it_back() {
    // Arrange: Flashy, the default, on the Tree; the options open on Mode.
    let mut a = app(0.0);
    run_for(&mut a, 0.2, 160, 44);
    let flashy_by_default = a.opts.look.mode;
    key(&mut a, KeyCode::Char('o'));

    // Act: Mode to Simple, then the help, then back to Flashy.
    key(&mut a, KeyCode::Left);
    let simple = draw(&mut a, 160, 44);
    let (simple_tab, simple_mode) = (a.tab, a.opts.look.mode);
    key(&mut a, KeyCode::Esc);
    key(&mut a, KeyCode::Char('?'));
    let help = screen_text(&draw(&mut a, 160, 60));
    key(&mut a, KeyCode::Esc);
    key(&mut a, KeyCode::Char('o'));
    key(&mut a, KeyCode::Right);
    key(&mut a, KeyCode::Esc);
    key(&mut a, KeyCode::Char('1'));
    let flashy = draw(&mut a, 160, 44);

    // Assert
    use ratatui::style::Color;
    assert_eq!(flashy_by_default, Mode::Flashy);
    assert_eq!(simple_mode, Mode::Simple, "← on Mode chose Simple");
    assert_eq!(simple_tab, Tab::Ncdu, "Simple left the Tree on screen");
    let coloured = |b: &Buffer| b.content.iter().any(|c| c.fg != Color::Reset || c.bg != Color::Reset);
    assert!(!coloured(&simple), "Simple sent colour:\n{}", screen_text(&simple));
    assert!(
        screen_text(&simple).contains("Mode"),
        "the options lost Mode, so Flashy can't come back"
    );
    assert!(
        help.contains("options") && !help.contains("zoom into"),
        "Simple's help:\n{help}"
    );
    assert_eq!(a.tab, Tab::Tree, "1 in Flashy is the Tree again");
    assert!(coloured(&flashy), "Flashy came back without colour");
}
