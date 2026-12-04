//! The options screen: what the user can set, and the ways of showing it
//! that the studies compare. Every change shows at once.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_layout::Algorithm;
use tss_model::FileClass;

use crate::app::{App, Overlay};
use crate::color::Rgb;
use crate::panes::{self, Mark, Shape};
use crate::strings;
use crate::theme::{LookChoice, Mode, NcduBars, Palette, Theme, TreeColours};
use crate::ui::{self, Ink};
use crate::views::{BarFacts, size_bar};

/// How the options screen is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum View {
    /// A panel in the middle of the screen, one row per setting.
    Panel,
    /// A drawer down the right-hand side, each setting's choices side by side.
    #[default]
    Drawer,
    /// A panel with a card previewing each look, the other settings below.
    Cards,
    /// A command palette: type to filter every choice of every setting.
    Palette,
}

/// One thing the user can set, in screen order: settings of one section
/// together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Mode,
    TreeColours,
    NcduBars,
    Layout,
    Detail,
}

const MODES: [Mode; 2] = [Mode::Simple, Mode::Flashy];
const TREES: [TreeColours; 2] = [TreeColours::Purple, TreeColours::Type];
const BARS: [NcduBars; 3] = [NcduBars::Classic, NcduBars::Purple, NcduBars::Type];
const LAYOUTS: [Algorithm; 2] = [Algorithm::Squarified, Algorithm::SpaceMonger];

/// Where `v` is in `all`, or the first choice when it is not there.
fn index_of<T: PartialEq>(all: &[T], v: &T) -> usize {
    all.iter().position(|x| x == v).unwrap_or(0)
}

impl Setting {
    pub const ALL: [Setting; 5] = [
        Setting::Mode,
        Setting::TreeColours,
        Setting::NcduBars,
        Setting::Layout,
        Setting::Detail,
    ];

    /// The settings that change something on this screen. A terminal
    /// without colour can't show Flashy, so the mode is fixed. Without colour
    /// (Simple, or such a terminal) there is no tree and the bars are
    /// Classic; without braille the bars are Classic too.
    pub fn shown(app: &App) -> Vec<Setting> {
        let term = app.terminal();
        Setting::ALL
            .into_iter()
            .filter(|s| match s {
                Setting::Mode => app.opts.terminal.palette != Palette::None,
                Setting::TreeColours | Setting::Layout | Setting::Detail => term.tree(),
                Setting::NcduBars => term.palette != Palette::None && !term.ascii,
            })
            .collect()
    }

    fn section(self) -> &'static str {
        strings::s(match self {
            Setting::Mode | Setting::TreeColours | Setting::NcduBars => "options.style",
            Setting::Layout | Setting::Detail => "options.tree",
        })
    }

    /// Its name in strings.md, under which its label, choices and
    /// description are found.
    fn key(self) -> &'static str {
        match self {
            Setting::Mode => "options.mode",
            Setting::TreeColours => "options.tree_colours",
            Setting::NcduBars => "options.ncdu_bars",
            Setting::Layout => "options.layout",
            Setting::Detail => "options.detail",
        }
    }

    pub fn label(self) -> &'static str {
        strings::s(self.key())
    }

    fn about(self) -> &'static str {
        strings::s(&format!("{}.about", self.key()))
    }

    pub fn choices(self) -> Vec<&'static str> {
        match self {
            Setting::Detail => vec!["1", "2", "3", "4", "5", "6", "7", "8"],
            _ => strings::list(&format!("{}.choices", self.key())),
        }
    }

    /// The index of the choice in force.
    pub fn current(self, app: &App) -> usize {
        match self {
            Setting::Mode => index_of(&MODES, &app.opts.look.mode),
            Setting::TreeColours => index_of(&TREES, &app.opts.look.tree),
            Setting::NcduBars => index_of(&BARS, &app.opts.look.ncdu),
            Setting::Layout => index_of(&LAYOUTS, &app.opts.map.algorithm),
            Setting::Detail => app.opts.map.detail.clamp(1, 8) as usize - 1,
        }
    }

    /// Puts choice `i` in force.
    pub fn set(self, app: &mut App, i: usize) {
        let look = app.opts.look;
        match self {
            Setting::Mode => app.set_look(LookChoice { mode: MODES[i], ..look }),
            Setting::TreeColours => app.set_look(LookChoice { tree: TREES[i], ..look }),
            Setting::NcduBars => app.set_look(LookChoice { ncdu: BARS[i], ..look }),
            Setting::Layout => app.opts.map.algorithm = LAYOUTS[i],
            Setting::Detail => app.opts.map.detail = i as u16 + 1,
        }
    }

    /// The next or previous choice: ← and → stop at the ends, space goes
    /// round from the last to the first.
    fn step(self, app: &mut App, forward: bool, round: bool) {
        let (i, n) = (self.current(app), self.choices().len());
        let next = match (forward, round) {
            (true, true) => (i + 1) % n,
            (true, false) => (i + 1).min(n - 1),
            (false, _) => i.saturating_sub(1),
        };
        self.set(app, next);
    }
}

/// Every choice of every setting whose text holds each word of `filter`.
fn entries(filter: &str) -> Vec<(Setting, usize)> {
    let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
    Setting::ALL
        .iter()
        .flat_map(|&s| (0..s.choices().len()).map(move |i| (s, i)))
        .filter(|&(s, i)| {
            let text = format!("{} {}", s.label(), s.choices()[i]).to_lowercase();
            words.iter().all(|w| text.contains(w.as_str()))
        })
        .collect()
}

/// Keys while the options screen is open.
pub fn key(app: &mut App, row: usize, mut filter: String, k: KeyEvent) {
    let palette = app.opts.shown.settings == View::Palette;
    let shown = Setting::shown(app);
    let rows = if palette { entries(&filter).len() } else { shown.len() };
    let last = rows.saturating_sub(1);
    let mut row = row.min(last);
    // The tab keys work as usual and the options stay open; in the palette
    // a digit is typed into the filter.
    let typed = palette && matches!(k.code, KeyCode::Char(_));
    if !typed && app.tab_key(k.code) {
        return;
    }
    match k.code {
        KeyCode::Esc => {
            app.overlay = None;
            return;
        }
        KeyCode::Up => row = row.saturating_sub(1),
        KeyCode::Down => row = (row + 1).min(last),
        KeyCode::Enter if palette => {
            if let Some(&(s, i)) = entries(&filter).get(row) {
                s.set(app, i);
            }
            app.overlay = None;
            return;
        }
        KeyCode::Backspace if palette => {
            filter.pop();
            row = 0;
        }
        KeyCode::Char(c) if palette => {
            filter.push(c);
            row = 0;
        }
        KeyCode::Char('q' | 'o') => {
            app.overlay = None;
            return;
        }
        KeyCode::Char('k') => row = row.saturating_sub(1),
        KeyCode::Char('j') => row = (row + 1).min(last),
        KeyCode::Left | KeyCode::Char('h') => shown[row].step(app, false, false),
        KeyCode::Right | KeyCode::Char('l') => shown[row].step(app, true, false),
        KeyCode::Char(' ') => shown[row].step(app, true, true),
        _ => {}
    }
    app.overlay = Some(Overlay::Settings { row, filter });
}

/// Draws the options screen in the app's chosen view, `row` being the
/// cursor's row.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, row: usize, filter: &str) {
    // A change of mode can leave fewer settings than the row the cursor was on.
    let setting = row.min(Setting::shown(app).len().saturating_sub(1));
    match app.opts.shown.settings {
        View::Panel => panel(app, buf, area, setting),
        View::Drawer => drawer(app, buf, area, setting),
        View::Cards => cards(app, buf, area, setting),
        View::Palette => palette(app, buf, area, row, filter),
    }
}

const KEYS: &str = "↑↓ choose   ←→ change   esc close";

/// The settings shown, but those in `skip`, one row each under their section
/// names, the cursor's row lit with its value between arrows. Returns the
/// row below.
fn rows(app: &App, buf: &mut Buffer, r: Rect, cursor: usize, skip: &[Setting]) -> u16 {
    let th = &app.theme;
    let value_x = r.x + 26;
    let mut y = r.y;
    let mut section = "";
    let shown = Setting::shown(app);
    for (i, &s) in shown.iter().enumerate().filter(|(_, s)| !skip.contains(s)) {
        if s.section() != section {
            section = s.section();
            y += 1;
            ui::put(buf, r.x, y, section, r.width, Ink::new(th.dim, th.panel).bold());
            y += 1;
        }
        let on = i == cursor;
        let bg = if on { th.chrome_hi } else { th.panel };
        ui::fill(buf, Rect::new(r.x, y, r.width, 1), bg);
        if on {
            ui::put(buf, r.x, y, "▌", 1, Ink::new(th.accent, bg));
        }
        ui::put(buf, r.x + 2, y, s.label(), 23, Ink::new(th.text, bg));
        let value = s.choices()[s.current(app)];
        let room = r.right().saturating_sub(value_x);
        if on {
            ui::put(
                buf,
                value_x,
                y,
                &format!("◂ {value} ▸"),
                room,
                Ink::new(th.accent, bg).bold(),
            );
        } else {
            ui::put(buf, value_x + 2, y, value, room, Ink::new(th.dim, bg));
        }
        y += 1;
    }
    y
}

/// A: a panel in the middle, one row per setting.
fn panel(app: &App, buf: &mut Buffer, area: Rect, cursor: usize) {
    let r = panes::centred(area, 62, 26);
    let inner = panes::boxed(&app.theme, buf, r, strings::s("options.title"), app.theme.accent);
    rows(app, buf, inner, cursor, &[]);
    panes::foot(&app.theme, buf, inner, Setting::shown(app)[cursor].about(), KEYS);
}

/// B: a drawer down the right, each setting's choices side by side, the one
/// in force on a pill, drawn in the app's drawer style.
fn drawer(app: &App, buf: &mut Buffer, area: Rect, cursor: usize) {
    let th = &app.theme;
    let style = app.opts.shown.drawer;
    let shown = Setting::shown(app);
    let inner = panes::styled_drawer(th, buf, area, 48, strings::s("options.title"), style);
    if style.shape == Shape::Accordion {
        accordion(app, buf, inner, &shown, cursor);
    } else {
        drawer_rows(app, buf, inner, &shown, cursor, style.mark);
    }
    panes::foot(th, buf, inner, shown[cursor].about(), strings::s("options.keys"));
}

/// The drawer's settings under their sections, each a name over its choices
/// on pills, the chosen setting marked in `mark`'s way.
fn drawer_rows(app: &App, buf: &mut Buffer, inner: Rect, shown: &[Setting], cursor: usize, mark: Mark) {
    let th = &app.theme;
    // The pointer needs a column before the names; the frame a row above
    // and below each setting.
    let x0 = if mark == Mark::Pointer { inner.x + 2 } else { inner.x };
    let framed = mark == Mark::Outline;
    let limit = panes::foot_top(inner, shown[cursor].about());
    // Rows each setting moves down: its name and choices, the frame's two
    // rows, and a gap after, which may run into the foot's gap.
    let advance = if framed { 5 } else { 3 };
    let first = first_shown(shown, cursor, limit.saturating_sub(inner.y) + 1, |_| advance);
    let mut y = inner.y;
    let mut section = "";
    for (i, &s) in shown.iter().enumerate().skip(first) {
        let heading = if s.section() != section { 2 } else { 0 };
        if y + heading + advance - 1 > limit {
            break;
        }
        if s.section() != section {
            section = s.section();
            y += 1;
            panes::section(th, buf, inner.x, y, section, inner.width);
            y += 1;
        }
        let on = i == cursor;
        if framed {
            y += 1;
        }
        let bg = if on {
            panes::mark_rows(th, buf, inner, y, 2, mark)
        } else {
            th.panel
        };
        if on {
            match mark {
                Mark::Outline => {
                    let r = Rect::new(inner.x - 2, y - 1, inner.width + 4, 4);
                    panes::frame(buf, r, th.accent, th.panel);
                }
                Mark::Bar | Mark::Band | Mark::Accent | Mark::Pointer => {}
            }
        }
        let label = match (on, mark) {
            (true, Mark::Accent) => Ink::new(th.accent, bg).bold(),
            (true, _) => Ink::new(th.text, bg).bold(),
            (false, _) => Ink::new(th.text, bg),
        };
        ui::put(buf, x0, y, s.label(), inner.right().saturating_sub(x0), label);
        y += 1;
        let along = Rect::new(x0, y, inner.right().saturating_sub(x0), 1);
        pills(app, buf, along, s, on, bg);
        y += if framed { 3 } else { 2 };
    }
}

/// The first of `shown` to show so that the cursor's fits in `room` rows,
/// each setting taking `rows(i)` and a section's heading two more.
fn first_shown(shown: &[Setting], cursor: usize, room: u16, rows: impl Fn(usize) -> u16) -> usize {
    let height = |first: usize| -> u16 {
        (first..=cursor)
            .map(|i| {
                let new_section = i == first || shown[i - 1].section() != shown[i].section();
                rows(i) + if new_section { 2 } else { 0 }
            })
            .sum()
    };
    (0..=cursor).find(|&f| height(f) <= room).unwrap_or(cursor)
}

/// A setting's choices on pills along `r`, the one in force lit.
fn pills(app: &App, buf: &mut Buffer, r: Rect, s: Setting, on: bool, bg: Rgb) {
    let th = &app.theme;
    let current = s.current(app);
    let mut x = r.x;
    for (j, c) in s.choices().iter().enumerate() {
        let pill = format!(" {c} ");
        let ink = match (j == current, on) {
            (true, true) => Ink::new(th.accent_text, th.accent).bold(),
            (true, false) => Ink::new(th.text, th.chrome_hi),
            (false, _) => Ink::new(th.dim, bg),
        };
        x = ui::put(buf, x, r.y, &pill, r.right().saturating_sub(x), ink) + 1;
    }
}

/// One line a setting, its value on the right; only the chosen setting
/// opens to show its choices.
fn accordion(app: &App, buf: &mut Buffer, inner: Rect, shown: &[Setting], cursor: usize) {
    let th = &app.theme;
    let limit = panes::foot_top(inner, shown[cursor].about());
    let rows = |i: usize| if i == cursor { 4 } else { 1 };
    let first = first_shown(shown, cursor, limit.saturating_sub(inner.y), rows);
    let mut y = inner.y;
    let mut section = "";
    for (i, &s) in shown.iter().enumerate().skip(first) {
        let heading = if s.section() != section { 2 } else { 0 };
        if y + heading + rows(i) > limit {
            break;
        }
        if s.section() != section {
            section = s.section();
            y += 1;
            panes::section(th, buf, inner.x, y, section, inner.width);
            y += 1;
        }
        let on = i == cursor;
        let bg = if on { th.chrome_hi } else { th.panel };
        ui::fill(buf, Rect::new(inner.x - 1, y, inner.width + 2, 1), bg);
        let label = if on {
            Ink::new(th.text, bg).bold()
        } else {
            Ink::new(th.text, bg)
        };
        ui::put(buf, inner.x, y, s.label(), inner.width, label);
        let value = s.choices()[s.current(app)];
        let (arrow, ink) = if on {
            ("▾", Ink::new(th.accent, bg).bold())
        } else {
            ("▸", Ink::new(th.dim, bg))
        };
        ui::put_right(buf, inner.right().saturating_sub(2), y, value, ink);
        ui::put(buf, inner.right().saturating_sub(1), y, arrow, 1, ink);
        y += 1;
        if on {
            let along = Rect::new(inner.x + 2, y + 1, inner.width.saturating_sub(2), 1);
            pills(app, buf, along, s, true, th.panel);
            y += 3;
        }
    }
}

/// C: a panel with cards previewing each look, the other settings below.
fn cards(app: &App, buf: &mut Buffer, area: Rect, cursor: usize) {
    let th = &app.theme;
    let r = panes::centred(area, 100, 36);
    let inner = panes::boxed(&app.theme, buf, r, strings::s("options.title"), th.accent);
    let gap = 2;
    let card_w = inner.width.saturating_sub(2 * gap) / 3;
    let mut y = inner.y + 1;
    let shown = Setting::shown(app);
    const CARDED: [Setting; 2] = [Setting::TreeColours, Setting::NcduBars];
    for s in CARDED {
        let on = shown.get(cursor) == Some(&s);
        if on {
            ui::put(buf, inner.x, y, "▌", 1, Ink::new(th.accent, th.panel));
        }
        ui::put(
            buf,
            inner.x + 2,
            y,
            s.label(),
            inner.width,
            Ink::new(th.text, th.panel).bold(),
        );
        y += 1;
        let current = s.current(app);
        for (j, name) in s.choices().iter().enumerate() {
            let card = Rect::new(inner.x + j as u16 * (card_w + gap), y, card_w, 6);
            let chosen = j == current;
            let border = match (chosen, on) {
                (true, true) => th.accent,
                (true, false) => th.text,
                (false, _) => th.faint.mix(th.panel, 0.4),
            };
            let space = panes::boxed(&app.theme, buf, card, "", border);
            let look = match s {
                Setting::TreeColours => LookChoice {
                    tree: TREES[j],
                    ..app.opts.look
                },
                _ => LookChoice {
                    ncdu: BARS[j],
                    ..app.opts.look
                },
            };
            let shown = Theme::chosen(look);
            let preview = Rect::new(space.x - 1, space.y, space.width + 2, 3);
            if s == Setting::TreeColours {
                mini_map(&shown, buf, preview);
            } else {
                mini_bars(&shown, buf, preview, th.panel);
            }
            let ink = if chosen {
                Ink::new(th.text, th.panel).bold()
            } else {
                Ink::new(th.dim, th.panel)
            };
            ui::put(buf, space.x, space.y + 3, name, space.width, ink);
            if chosen {
                ui::put(buf, space.right() - 1, space.y + 3, "✓", 1, Ink::new(border, th.panel));
            }
        }
        y += 7;
    }
    rows(
        app,
        buf,
        Rect::new(inner.x, y - 1, inner.width, inner.height),
        cursor,
        &CARDED,
    );
    panes::foot(&app.theme, buf, inner, shown[cursor].about(), KEYS);
}

/// A small map in `th`'s colours: a folder's title bar over five tiles, each
/// with a darker right edge.
fn mini_map(th: &Theme, buf: &mut Buffer, r: Rect) {
    let title = th.folder_header(1).to_rgb();
    ui::fill(buf, Rect::new(r.x, r.y, r.width, 1), title);
    ui::put(
        buf,
        r.x + 1,
        r.y,
        "Music",
        r.width.saturating_sub(1),
        Ink::new(th.text_on(title), title).bold(),
    );
    let tiles = [
        (0.34, FileClass::Audio),
        (0.24, FileClass::Image),
        (0.18, FileClass::Folder),
        (0.14, FileClass::Video),
        (0.10, FileClass::Code),
    ];
    let mut x = r.x;
    for (k, (share, class)) in tiles.into_iter().enumerate() {
        let w = if k + 1 == tiles.len() {
            r.right().saturating_sub(x)
        } else {
            (r.width as f64 * share).round() as u16
        };
        if w == 0 {
            continue;
        }
        let fill = th.class_lch(class).to_rgb();
        ui::fill(buf, Rect::new(x, r.y + 1, w, r.height - 1), fill);
        ui::fill(buf, Rect::new(x + w - 1, r.y + 1, 1, r.height - 1), fill.lighten(-0.09));
        x += w;
    }
}

/// Three rows of the ncdu list, sizes and bars, in `th`'s bar style.
fn mini_bars(th: &Theme, buf: &mut Buffer, r: Rect, bg: Rgb) {
    let rows = [
        ("93.2 GiB", 1.0, 44.4, FileClass::Video, true),
        ("51.4 GiB", 0.55, 24.5, FileClass::Audio, true),
        ("18.7 GiB", 0.2, 8.9, FileClass::Image, false),
    ];
    for (k, (size, frac, pct, class, dir)) in rows.into_iter().enumerate() {
        let y = r.y + k as u16;
        let x = ui::put(buf, r.x + 1, y, size, 9, Ink::new(th.text, bg)) + 1;
        let fill = match th.list_kind {
            Some((folder, file)) => {
                if dir {
                    folder
                } else {
                    file
                }
            }
            None => th.class_lch(class),
        }
        .to_rgb();
        let facts = BarFacts {
            frac,
            pct,
            before: 0.0,
            fill,
            bg,
            stack: &[],
        };
        if x + th.style.bars.width() <= r.right() {
            size_bar(th, buf, x, y, &facts);
        }
    }
}

/// D: a command palette: type to filter every choice of every setting, ↵
/// puts the chosen one in force.
fn palette(app: &App, buf: &mut Buffer, area: Rect, cursor: usize, filter: &str) {
    let th = &app.theme;
    let list = entries(filter);
    let shown = 14.min(list.len().max(1)) as u16;
    let w = 64.min(area.width.saturating_sub(4));
    let r = Rect::new(area.x + (area.width - w) / 2, area.y + 3, w, shown + 5);
    let inner = panes::boxed(&app.theme, buf, r, "", th.accent);
    let x = ui::put(buf, inner.x, inner.y, "› ", 2, Ink::new(th.accent, th.panel).bold());
    if filter.is_empty() {
        ui::put(buf, x, inner.y, "▏", 1, Ink::new(th.accent, th.panel));
        let hint = "type to find a setting";
        ui::put(buf, x + 1, inner.y, hint, inner.width, Ink::new(th.faint, th.panel));
    } else {
        let end = ui::put(buf, x, inner.y, filter, inner.width, Ink::new(th.text, th.panel));
        ui::put(buf, end, inner.y, "▏", 1, Ink::new(th.accent, th.panel));
    }
    let rule = "─".repeat(inner.width as usize);
    ui::put(
        buf,
        inner.x,
        inner.y + 1,
        &rule,
        inner.width,
        Ink::new(th.faint.mix(th.panel, 0.5), th.panel),
    );
    if list.is_empty() {
        ui::put(
            buf,
            inner.x,
            inner.y + 2,
            "nothing matches",
            inner.width,
            Ink::new(th.faint, th.panel),
        );
    }
    let first = cursor.saturating_sub(shown as usize - 1);
    for (k, &(s, i)) in list.iter().enumerate().skip(first).take(shown as usize) {
        let y = inner.y + 2 + (k - first) as u16;
        let on = k == cursor;
        let bg = if on { th.chrome_hi } else { th.panel };
        ui::fill(buf, Rect::new(inner.x - 1, y, inner.width + 2, 1), bg);
        if on {
            ui::put(buf, inner.x - 1, y, "▌", 1, Ink::new(th.accent, bg));
        }
        let x = ui::put(buf, inner.x + 1, y, s.label(), inner.width, Ink::new(th.dim, bg));
        let x = ui::put(buf, x, y, "  ›  ", 5, Ink::new(th.faint, bg));
        let choice = if on {
            Ink::new(th.text, bg).bold()
        } else {
            Ink::new(th.text, bg)
        };
        ui::put(buf, x, y, s.choices()[i], inner.right().saturating_sub(x), choice);
        if i == s.current(app) {
            ui::put(buf, inner.right() - 1, y, "✓", 1, Ink::new(th.accent, bg));
        }
    }
    let keys = "↑↓ choose   ↵ set   esc close";
    ui::put(
        buf,
        inner.x,
        inner.bottom() - 1,
        keys,
        inner.width,
        Ink::new(th.faint, th.panel),
    );
}
