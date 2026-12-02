//! End-to-end tests of the interface on demo data: the real app, driven by
//! keys and a virtual clock, drawn into an in-memory buffer.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_demo::DemoConfig;
use tss_model::TreeRead;
use tss_tui::app::{App, Options, Tab};

fn app(rate: f64) -> App {
    let opts = Options {
        demo: DemoConfig {
            seed: 3,
            entries: 8_000,
            rate,
            live_changes: false,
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

    // Act: visit every tab, the split, the info panel and the help.
    for k in ['1', '2', '3', '4'] {
        key(&mut a, KeyCode::Char(k));
        screens.push(run_for(&mut a, 0.5, 200, 60));
    }
    key(&mut a, KeyCode::Char('2'));
    key(&mut a, KeyCode::Char('F'));
    screens.push(run_for(&mut a, 0.2, 200, 60));
    key(&mut a, KeyCode::Char('|'));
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
fn the_split_appears_only_when_it_fits() {
    // Arrange
    let mut a = app(0.0);
    key(&mut a, KeyCode::Char('|'));

    // Act
    let wide = screen_text(&run_for(&mut a, 0.2, 200, 50));
    let narrow = screen_text(&run_for(&mut a, 0.2, 120, 40));

    // Assert: the ncdu footer only appears with the list on screen.
    assert!(
        wide.contains("Total disk usage"),
        "split should show the list at 200 columns"
    );
    assert!(!narrow.contains("Total disk usage"), "split should not fit at 120x40");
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
fn a_dashed_seam_leaves_gaps_a_solid_one_fills() {
    // Arrange: the same finished map with a solid and a dashed seam on H.
    let map = |border: tss_tui::theme::Border| {
        let mut theme = tss_tui::theme::Theme::bevelled();
        theme.style.border = border;
        let opts = Options {
            demo: DemoConfig {
                seed: 3,
                entries: 8_000,
                rate: 50_000.0,
                live_changes: false,
            },
            custom: Some(theme),
            bare: true,
            ..Options::default()
        };
        let mut a = App::new(opts);
        run_for(&mut a, 1.0, 140, 40)
    };
    // Cells drawing a line along a tile's bottom: a quarter row in the line's
    // colour over the tile's.
    let feet = |buf: &Buffer| buf.content().iter().filter(|c| c.symbol() == "▂").count();

    // Act
    let solid = feet(&map(tss_tui::theme::Border::SeamSingle));
    let dashed = feet(&map(tss_tui::theme::Border::SeamDashed));

    // Assert: dashes cover every other column, so about half as many cells.
    assert!(solid > 50, "the solid seam drew {solid} cells along tile bottoms");
    assert!(
        dashed * 10 > solid * 3 && dashed * 10 < solid * 7,
        "dashed {dashed} should be about half of solid {solid}"
    );
}
