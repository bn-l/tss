//! The interface under input nobody plans for: every tab and overlay at every
//! size down to nothing, and random keys and mouse events in any order. It
//! must never panic, Esc must always close an overlay, and no control
//! character may reach the screen.

use std::panic::{AssertUnwindSafe, catch_unwind};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use proptest::prelude::*;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_demo::DemoConfig;
use tss_tui::app::{App, Options, Tab};
use tss_tui::{errors, filter, settings};

fn app(opts: Options) -> App {
    App::new(Options {
        demo: DemoConfig {
            seed: 7,
            entries: 2_000,
            rate: 0.0,
            live_changes: false,
            ..DemoConfig::default()
        },
        ..opts
    })
}

fn draw(app: &mut App, w: u16, h: u16) -> Buffer {
    let area = Rect::new(0, 0, w, h);
    let mut buf = Buffer::empty(area);
    tss_tui::render(app, &mut buf, area);
    buf
}

fn press(app: &mut App, code: KeyCode) {
    app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

fn screen(buf: &Buffer) -> String {
    let a = buf.area;
    (a.top()..a.bottom())
        .flat_map(|y| (a.left()..a.right()).map(move |x| (x, y)))
        .map(|p| buf[p].symbol())
        .collect()
}

/// Something the app can be showing, set up by keys.
struct State {
    name: String,
    opts: Options,
    keys: Vec<KeyCode>,
}

fn states() -> Vec<State> {
    use KeyCode::{Char, Down};
    let mut out = Vec::new();
    let mut add = |name: String, set: &dyn Fn(&mut Options), keys: &[KeyCode]| {
        let mut opts = Options::default();
        set(&mut opts);
        out.push(State {
            name,
            opts,
            keys: keys.to_vec(),
        });
    };
    for (i, tab) in Tab::ALL.into_iter().enumerate() {
        let n = char::from(b'1' + i as u8);
        add(format!("{tab:?}"), &|_| {}, &[Char(n)]);
        add(format!("{tab:?} with the info panel"), &|_| {}, &[Char(n), Char('i')]);
        add(format!("{tab:?} with help"), &|_| {}, &[Char(n), Char('?')]);
        add(
            format!("{tab:?} asking to delete"),
            &|_| {},
            &[Char(n), Down, Char('d')],
        );
    }
    add("ncdu's largest files".into(), &|_| {}, &[Char('2'), Char('F')]);
    add("Smart's goal".into(), &|_| {}, &[Char('3'), Char('g')]);
    for view in [
        settings::View::Panel,
        settings::View::Drawer,
        settings::View::Cards,
        settings::View::Palette,
    ] {
        add(format!("options {view:?}"), &|o| o.shown.settings = view, &[Char('o')]);
    }
    {
        use tss_tui::panes::{DrawerStyle, Mark, Shape};
        let edge = |mark| DrawerStyle {
            mark,
            ..DrawerStyle::FIRST
        };
        let shaped = |shape, dim| DrawerStyle {
            shape,
            dim,
            ..DrawerStyle::FIRST
        };
        for style in [
            edge(Mark::Band),
            edge(Mark::Accent),
            edge(Mark::Pointer),
            edge(Mark::Outline),
            shaped(Shape::Floating, false),
            shaped(Shape::TitleBand, false),
            shaped(Shape::Accordion, false),
            shaped(Shape::Edge, true),
        ] {
            let set = |o: &mut Options| o.shown.drawer = style;
            add(format!("options drawer {style:?}"), &set, &[Char('o'), Down]);
        }
    }
    for view in [
        errors::View::Panel,
        errors::View::Drawer,
        errors::View::Sheet,
        errors::View::Grouped,
    ] {
        add(format!("errors {view:?}"), &|o| o.shown.errors = view, &[Char('!')]);
    }
    for view in [
        filter::View::Steppers,
        filter::View::Pills,
        filter::View::Summary,
        filter::View::Swatches,
    ] {
        let set = |o: &mut Options| o.shown.filter = view;
        add(
            format!("filter {view:?}"),
            &set,
            &[Char('f'), Char('*'), Down, Down, KeyCode::Right],
        );
    }
    out
}

/// Widths and heights around every size the layout treats specially.
const WIDTHS: [u16; 20] = [
    0, 1, 2, 3, 4, 5, 8, 12, 20, 29, 30, 31, 34, 40, 48, 54, 58, 80, 100, 160,
];
const HEIGHTS: [u16; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 16, 24, 30, 50];

#[test]
fn every_tab_and_overlay_draws_at_every_size() {
    let mut failures = Vec::new();
    for s in states() {
        // Arrange
        let mut a = app(s.opts);
        draw(&mut a, 120, 40);
        for &k in &s.keys {
            press(&mut a, k);
        }

        for w in WIDTHS {
            for h in HEIGHTS {
                // Act
                let drawn = catch_unwind(AssertUnwindSafe(|| draw(&mut a, w, h)));

                // Assert
                if let Err(e) = drawn {
                    let why = e
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default();
                    failures.push(format!("{} at {w}×{h}: {why}", s.name));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Keys and mouse events a person, a cat or a paste might send.
fn event() -> impl Strategy<Value = Event> {
    let chars = prop::sample::select(
        " abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789!?/*+-=[]<>:;.,'\"\\|`~é字"
            .chars()
            .collect::<Vec<_>>(),
    );
    let mods = prop::sample::select(vec![
        KeyModifiers::NONE,
        KeyModifiers::SHIFT,
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
        KeyModifiers::SUPER,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ]);
    let special = prop::sample::select(vec![
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Enter,
        KeyCode::Esc,
        KeyCode::Backspace,
        KeyCode::Tab,
        KeyCode::BackTab,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::PageUp,
        KeyCode::PageDown,
        KeyCode::Delete,
        KeyCode::F(1),
    ]);
    let mouse = prop::sample::select(vec![
        MouseEventKind::Moved,
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Down(MouseButton::Right),
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::ScrollUp,
        MouseEventKind::ScrollDown,
    ]);
    prop_oneof![
        3 => (chars, mods.clone()).prop_map(|(c, m)| Event::Key(KeyEvent::new(KeyCode::Char(c), m))),
        2 => (special, mods).prop_map(|(k, m)| Event::Key(KeyEvent::new(k, m))),
        2 => (mouse, 0u16..200, 0u16..70).prop_map(|(kind, column, row)| Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        })),
        1 => (0u16..200, 0u16..70).prop_map(|(w, h)| Event::Resize(w, h)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]

    #[test]
    fn random_input_never_panics_and_esc_always_closes_an_overlay(
        events in prop::collection::vec(event(), 1..60),
        (w, h) in (0u16..160, 0u16..50),
        scanning in any::<bool>(),
    ) {
        // Arrange: mid-scan or finished, on any size of screen.
        let mut a = App::new(Options {
            demo: DemoConfig {
                seed: 7,
                entries: 2_000,
                rate: if scanning { 3_000.0 } else { 0.0 },
                live_changes: false,
                ..DemoConfig::default()
            },
            ..Options::default()
        });
        let mut now = 0.0;

        // Act: each event, then a frame, as the real loop does.
        for ev in events {
            a.handle(ev);
            now += 1.0 / 30.0;
            a.tick(now);
            let text = screen(&draw(&mut a, w, h));
            let bad: Vec<char> = text.chars().filter(|c| c.is_control()).collect();
            prop_assert!(bad.is_empty(), "control characters on screen: {:?}", bad);
        }
        press(&mut a, KeyCode::Esc);

        // Assert
        prop_assert!(a.overlay.is_none(), "Esc left {:?} open", a.overlay);
    }
}
