//! End-to-end tests of the interface on demo data: the real app, driven by
//! keys and a virtual clock, drawn into an in-memory buffer.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_demo::DemoConfig;
use tss_model::TreeRead;
use tss_tui::app::{App, Options, Overlay, Tab};
use tss_tui::theme::{NcduBars, Theme, TreeColours};

fn app(rate: f64) -> App {
    let opts = Options {
        demo: DemoConfig {
            seed: 3,
            entries: 8_000,
            rate,
            live_changes: false,
            ..DemoConfig::default()
        },
        ..Options::default()
    };
    App::new(opts)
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
    // Arrange: the demo plants names with escape sequences, newlines and bidi overrides.
    let mut a = app(0.0);
    let mut screens = Vec::new();

    // Act: visit every tab, the info panel and the help.
    for k in ['1', '2', '3', '4'] {
        key(&mut a, KeyCode::Char(k));
        screens.push(run_for(&mut a, 0.5, 200, 60));
    }
    key(&mut a, KeyCode::Char('2'));
    key(&mut a, KeyCode::Char('F'));
    screens.push(run_for(&mut a, 0.2, 200, 60));
    key(&mut a, KeyCode::Char('i'));
    screens.push(run_for(&mut a, 0.5, 200, 60));
    key(&mut a, KeyCode::Char('?'));
    screens.push(run_for(&mut a, 0.1, 200, 60));

    // Assert
    for (i, s) in screens.iter().enumerate() {
        let text = screen_text(s);
        let bad: Vec<char> = text.chars().filter(|c| c.is_control() && *c != '\n').collect();
        assert!(bad.is_empty(), "screen {i} has control characters: {bad:?}");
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
    for k in [KeyCode::Char('2'), KeyCode::Tab, KeyCode::Char('4'), KeyCode::BackTab] {
        key(&mut a, k);
        run_for(&mut a, 0.1, 160, 44);
        tabs.push(a.tab);
    }

    // Assert
    assert_eq!(tabs, [Tab::Ncdu, Tab::Smart, Tab::Dupes, Tab::Smart]);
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
fn opening_smart_ticks_only_suggested_items() {
    // Arrange
    let mut a = app(0.0);
    run_for(&mut a, 0.3, 160, 44);

    // Act
    key(&mut a, KeyCode::Char('3'));
    run_for(&mut a, 0.1, 160, 44);

    // Assert
    let r = &a.smart_report;
    assert!(!a.smart.ticked.is_empty(), "something should be suggested");
    for m in &r.matches {
        if a.smart.ticked.contains(&m.node) {
            assert!(m.verdict.suggested(), "{} ticked but not suggested", m.rule);
        }
    }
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

    // Act
    key(&mut a, KeyCode::Char('d'));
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

    // Act
    run_for(&mut a, 0.5, 160, 44);
    let scanning = a.scanning();
    run_for(&mut a, 3.0, 160, 44);

    // Assert
    assert!(scanning, "should still be scanning after half a second");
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
    key(&mut a, KeyCode::Char('c'));

    // Act
    key(&mut a, KeyCode::Char('r'));
    let buf = run_for(&mut a, 0.05, 160, 44);

    // Assert: scanning from the start, settings kept, still on the Tree tab.
    assert!(a.scanning(), "r should restart the scan");
    assert!(a.demo.tree.progress() < 0.5, "progress {}", a.demo.tree.progress());
    assert_eq!(a.opts.color_by, tss_tui::treemap::ColorBy::Age);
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
