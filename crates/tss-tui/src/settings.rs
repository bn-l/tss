//! The options screen: what the user can set, and the ways of showing it
//! that the studies compare. Every change shows at once.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_layout::Algorithm;
use tss_model::FileClass;

use crate::app::{App, Overlay};
use crate::color::Rgb;
use crate::text;
use crate::theme::{LookChoice, NcduBars, Theme, TreeColours};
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
    TreeColours,
    NcduBars,
    Layout,
    Detail,
}

const TREES: [TreeColours; 2] = [TreeColours::Purple, TreeColours::Type];
const BARS: [NcduBars; 3] = [NcduBars::Classic, NcduBars::Purple, NcduBars::Type];
const LAYOUTS: [Algorithm; 2] = [Algorithm::Squarified, Algorithm::SpaceMonger];

/// Where `v` is in `all`, or the first choice when it is not there.
fn index_of<T: PartialEq>(all: &[T], v: &T) -> usize {
    all.iter().position(|x| x == v).unwrap_or(0)
}

impl Setting {
    pub const ALL: [Setting; 4] = [
        Setting::TreeColours,
        Setting::NcduBars,
        Setting::Layout,
        Setting::Detail,
    ];

    fn section(self) -> &'static str {
        match self {
            Setting::TreeColours | Setting::NcduBars => "Style",
            Setting::Layout | Setting::Detail => "Tree",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Setting::TreeColours => "Tree colours",
            Setting::NcduBars => "ncdu bars",
            Setting::Layout => "Layout",
            Setting::Detail => "Detail, in levels",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Setting::TreeColours => {
                "Purple: purple folders, lavender files. Type colouring: each file type its own colour. Purple here and for the ncdu bars themes the whole app in purple."
            }
            Setting::NcduBars => {
                "Classic is ncdu's [#####]. Purple and Type coloured are braille: purple folders and lavender files, or each row in its type's colour."
            }
            Setting::Layout => "Squarified keeps tiles close to square; SpaceMonger keeps the biggest top left.",
            Setting::Detail => "How many levels below the current folder the tree opens. + and - change it too.",
        }
    }

    pub fn choices(self) -> &'static [&'static str] {
        match self {
            Setting::TreeColours => &["Purple", "Type colouring"],
            Setting::NcduBars => &["Classic", "Purple", "Type coloured"],
            Setting::Layout => &["Squarified", "SpaceMonger"],
            Setting::Detail => &["1", "2", "3", "4", "5", "6", "7", "8"],
        }
    }

    /// The index of the choice in force.
    pub fn current(self, app: &App) -> usize {
        match self {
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
            Setting::TreeColours => app.set_look(LookChoice { tree: TREES[i], ..look }),
            Setting::NcduBars => app.set_look(LookChoice { ncdu: BARS[i], ..look }),
            Setting::Layout => app.opts.map.algorithm = LAYOUTS[i],
            Setting::Detail => app.opts.map.detail = i as u16 + 1,
        }
    }

    /// The next or previous choice: ← and → stop at the ends, ↵ and space go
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
    let palette = app.opts.settings == View::Palette;
    let rows = if palette {
        entries(&filter).len()
    } else {
        Setting::ALL.len()
    };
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
        KeyCode::Left | KeyCode::Char('h') => Setting::ALL[row].step(app, false, false),
        KeyCode::Right | KeyCode::Char('l') => Setting::ALL[row].step(app, true, false),
        KeyCode::Enter | KeyCode::Char(' ') => Setting::ALL[row].step(app, true, true),
        _ => {}
    }
    app.overlay = Some(Overlay::Settings { row, filter });
}

/// Draws the options screen in the app's chosen view, `row` being the
/// cursor's row.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, row: usize, filter: &str) {
    match app.opts.settings {
        View::Panel => panel(app, buf, area, row),
        View::Drawer => drawer(app, buf, area, row),
        View::Cards => cards(app, buf, area, row),
        View::Palette => palette(app, buf, area, row, filter),
    }
}

const KEYS: &str = "↑↓ choose   ←→ change   esc close";

fn centred(area: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w.min(area.width), h.min(area.height));
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

/// A rounded box titled `title`, filled with the panel colour. Returns the
/// space inside it, a column in from each side.
fn boxed(app: &App, buf: &mut Buffer, r: Rect, title: &str, border: Rgb) -> Rect {
    let th = &app.theme;
    ui::panel(buf, r, title, border, th.panel, Ink::new(th.accent, th.panel).bold());
    Rect::new(r.x + 2, r.y + 1, r.width.saturating_sub(4), r.height.saturating_sub(2))
}

/// The chosen setting's description, and the keys, at the foot of `r`.
fn foot(app: &App, buf: &mut Buffer, r: Rect, about: &str, keys: &str) {
    let th = &app.theme;
    let keys_y = r.bottom().saturating_sub(1);
    ui::put(buf, r.x, keys_y, keys, r.width, Ink::new(th.faint, th.panel));
    let lines = text::wrap(about, r.width as usize);
    let top = keys_y.saturating_sub(lines.len() as u16 + 1);
    for (i, line) in lines.iter().enumerate() {
        ui::put(buf, r.x, top + i as u16, line, r.width, Ink::new(th.dim, th.panel));
    }
}

/// The settings from `first` on, one row each under their section names, the
/// cursor's row lit with its value between arrows. Returns the row below.
fn rows(app: &App, buf: &mut Buffer, r: Rect, cursor: usize, first: usize) -> u16 {
    let th = &app.theme;
    let value_x = r.x + 26;
    let mut y = r.y;
    let mut section = "";
    for (i, &s) in Setting::ALL.iter().enumerate().skip(first) {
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
    let r = centred(area, 62, 26);
    let inner = boxed(app, buf, r, "Options", app.theme.accent);
    rows(app, buf, inner, cursor, 0);
    foot(app, buf, inner, Setting::ALL[cursor].about(), KEYS);
}

/// B: a drawer down the right, each setting's choices side by side, the one
/// in force on a pill.
fn drawer(app: &App, buf: &mut Buffer, area: Rect, cursor: usize) {
    let th = &app.theme;
    let w = 48.min(area.width / 2);
    // Between the tab bar and the status bar.
    let r = Rect::new(area.right() - w, area.y + 1, w, area.height.saturating_sub(2));
    ui::fill(buf, r, th.panel);
    for y in r.top()..r.bottom() {
        ui::put(buf, r.x, y, "▏", 1, Ink::new(th.accent, th.panel));
    }
    let inner = Rect::new(r.x + 3, r.y + 1, w.saturating_sub(5), r.height.saturating_sub(2));
    ui::put(
        buf,
        inner.x,
        inner.y,
        "Options",
        inner.width,
        Ink::new(th.accent, th.panel).bold(),
    );
    let mut y = inner.y + 1;
    let mut section = "";
    for (i, &s) in Setting::ALL.iter().enumerate() {
        if s.section() != section {
            section = s.section();
            y += 1;
            let caps = section.to_uppercase();
            ui::put(buf, inner.x, y, &caps, inner.width, Ink::new(th.faint, th.panel).bold());
            y += 1;
        }
        let on = i == cursor;
        if on {
            ui::put(buf, inner.x - 2, y, "▌", 1, Ink::new(th.accent, th.panel));
        }
        let label = if on {
            Ink::new(th.text, th.panel).bold()
        } else {
            Ink::new(th.text, th.panel)
        };
        ui::put(buf, inner.x, y, s.label(), inner.width, label);
        y += 1;
        let current = s.current(app);
        let mut x = inner.x;
        for (j, c) in s.choices().iter().enumerate() {
            let pill = format!(" {c} ");
            let ink = match (j == current, on) {
                (true, true) => Ink::new(th.accent_text, th.accent).bold(),
                (true, false) => Ink::new(th.text, th.chrome_hi),
                (false, _) => Ink::new(th.dim, th.panel),
            };
            x = ui::put(buf, x, y, &pill, inner.right().saturating_sub(x), ink) + 1;
        }
        y += 2;
    }
    foot(
        app,
        buf,
        inner,
        Setting::ALL[cursor].about(),
        "↑↓ choose  ←→ change  esc close",
    );
}

/// C: a panel with cards previewing each look, the other settings below.
fn cards(app: &App, buf: &mut Buffer, area: Rect, cursor: usize) {
    let th = &app.theme;
    let r = centred(area, 100, 36);
    let inner = boxed(app, buf, r, "Options", th.accent);
    let gap = 2;
    let card_w = inner.width.saturating_sub(2 * gap) / 3;
    let mut y = inner.y + 1;
    for (i, s) in [Setting::TreeColours, Setting::NcduBars].into_iter().enumerate() {
        let on = i == cursor;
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
            let space = boxed(app, buf, card, "", border);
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
        2,
    );
    foot(app, buf, inner, Setting::ALL[cursor].about(), KEYS);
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
    let inner = boxed(app, buf, r, "", th.accent);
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
