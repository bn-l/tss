//! The frames the overlays share: a box in the middle, a drawer down the
//! right, a sheet along the bottom, and the text at their foot.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::color::Rgb;
use crate::text;
use crate::theme::Theme;
use crate::ui::{self, Ink};

/// A `w` by `h` rectangle in the middle of `area`, smaller if it must be.
pub fn centred(area: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w.min(area.width), h.min(area.height));
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

/// A rounded box titled `title`, filled with the panel colour. Returns the
/// space inside it, a column in from each side.
pub fn boxed(th: &Theme, buf: &mut Buffer, r: Rect, title: &str, border: Rgb) -> Rect {
    ui::panel(buf, r, title, border, th.panel, Ink::new(th.accent, th.panel).bold());
    Rect::new(r.x + 2, r.y + 1, r.width.saturating_sub(4), r.height.saturating_sub(2))
}

/// A drawer `w` columns wide (at most half of `area`) down the right, between
/// the tab bar and the status bar, with an accent edge and `title` at its top.
/// Returns the space below the title.
pub fn drawer(th: &Theme, buf: &mut Buffer, area: Rect, w: u16, title: &str) -> Rect {
    let w = w.min(area.width / 2);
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
        title,
        inner.width,
        Ink::new(th.accent, th.panel).bold(),
    );
    Rect::new(inner.x, inner.y + 1, inner.width, inner.height.saturating_sub(1))
}

/// How a drawer is drawn, how it marks the chosen row, and whether the tab
/// behind it dims: the drawer studies compare these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawerStyle {
    pub shape: Shape,
    pub mark: Mark,
    /// The tab behind dimmed, so the drawer stands forward (done where
    /// every overlay is drawn).
    pub dim: bool,
}

impl DrawerStyle {
    /// The app's: a card floating over the dimmed tab, a ❯ before the
    /// chosen row.
    pub const CHOSEN: DrawerStyle = DrawerStyle {
        shape: Shape::Floating,
        mark: Mark::Pointer,
        dim: true,
    };
    /// As settings-1 B drew it, before the drawer studies.
    pub const FIRST: DrawerStyle = DrawerStyle {
        shape: Shape::Edge,
        mark: Mark::Bar,
        dim: false,
    };
}

impl Default for DrawerStyle {
    fn default() -> Self {
        DrawerStyle::CHOSEN
    }
}

/// How a drawer sits on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Down the right edge, an accent line along its left.
    Edge,
    /// A card with rounded corners, clear of the screen's edges.
    Floating,
    /// Down the right edge, its title on a band of the accent.
    TitleBand,
    /// Down the right edge, one line a setting with its value on the right;
    /// only the chosen one opens (the options drawer only).
    Accordion,
}

/// How a drawer marks the row the cursor is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The accent's bar at its left.
    Bar,
    /// A lighter band behind it.
    Band,
    /// Its name in the accent.
    Accent,
    /// A heavy pointer, ❯, before its name.
    Pointer,
    /// A thin frame in the accent around it.
    Outline,
}

/// A drawer `w` columns wide in `style`, titled `title`. Returns the space
/// for its rows, which keep two columns free at their left for a mark.
pub fn styled_drawer(th: &Theme, buf: &mut Buffer, area: Rect, w: u16, title: &str, style: DrawerStyle) -> Rect {
    match style.shape {
        Shape::Floating => {
            let r = Rect::new(
                area.right().saturating_sub(w + 2),
                area.y + 2,
                w.min(area.width),
                area.height.saturating_sub(4),
            );
            let inner = boxed(th, buf, r, title, th.accent);
            Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), inner.height)
        }
        Shape::TitleBand => {
            let w = w.min(area.width / 2);
            let r = Rect::new(area.right() - w, area.y + 1, w, area.height.saturating_sub(2));
            ui::fill(buf, r, th.panel);
            for y in r.top()..r.bottom() {
                ui::put(buf, r.x, y, "▏", 1, Ink::new(th.chrome_hi, th.panel));
            }
            let band = Rect::new(r.x + 1, r.y, r.width.saturating_sub(1), 3.min(r.height));
            ui::fill(buf, band, th.accent);
            let ink = Ink::new(th.accent_text, th.accent);
            ui::put(buf, r.x + 3, r.y + 1, title, band.width, ink.bold());
            ui::put_right(buf, r.right().saturating_sub(2), r.y + 1, "esc", ink);
            Rect::new(r.x + 3, r.y + 3, w.saturating_sub(5), r.height.saturating_sub(4))
        }
        Shape::Edge | Shape::Accordion => drawer(th, buf, area, w, title),
    }
}

/// Marks `rows` rows from `y` in `inner` as the cursor's, in `mark`'s way
/// where that is a matter of the ground, the margin or the pointer (rows
/// with a pointer start `indent` columns in). Returns the ground for their
/// text.
pub fn mark_rows(th: &Theme, buf: &mut Buffer, inner: Rect, y: u16, rows: u16, mark: Mark) -> Rgb {
    match mark {
        Mark::Band => {
            ui::fill(buf, Rect::new(inner.x - 1, y, inner.width + 2, rows), th.chrome_hi);
            th.chrome_hi
        }
        Mark::Bar => {
            for k in 0..rows {
                ui::put(
                    buf,
                    inner.x.saturating_sub(2),
                    y + k,
                    "▌",
                    1,
                    Ink::new(th.accent, th.panel),
                );
            }
            th.panel
        }
        Mark::Pointer => {
            ui::put(buf, inner.x, y, "❯", 1, Ink::new(th.accent, th.panel).bold());
            th.panel
        }
        Mark::Accent | Mark::Outline => th.panel,
    }
}

/// How far a drawer's rows move right to leave room for `mark`.
pub fn indent(mark: Mark) -> u16 {
    if mark == Mark::Pointer { 2 } else { 0 }
}

/// A sheet `h` rows tall along the bottom, above the status bar, leaving the
/// tab bar and some of the tab in view, with an accent edge along its top
/// and `title` below it.
/// Returns the space below the title.
pub fn sheet(th: &Theme, buf: &mut Buffer, area: Rect, h: u16, title: &str) -> Rect {
    let h = h.min(area.height.saturating_sub(4));
    let r = Rect::new(area.x, area.bottom().saturating_sub(1 + h), area.width, h);
    ui::fill(buf, r, th.panel);
    ui::put(
        buf,
        r.x,
        r.y,
        &"▔".repeat(r.width as usize),
        r.width,
        Ink::new(th.accent, th.panel),
    );
    let inner = Rect::new(r.x + 2, r.y + 1, r.width.saturating_sub(4), r.height.saturating_sub(1));
    ui::put(
        buf,
        inner.x,
        inner.y,
        title,
        inner.width,
        Ink::new(th.accent, th.panel).bold(),
    );
    Rect::new(inner.x, inner.y + 1, inner.width, inner.height.saturating_sub(1))
}

/// The first row `foot` takes at the bottom of `r`, with a row's gap above:
/// what goes above it must end before it.
pub fn foot_top(r: Rect, about: &str) -> u16 {
    let lines = text::wrap(about, r.width as usize).len() as u16;
    r.bottom().saturating_sub(lines + 3)
}

/// `about` wrapped, a line above `keys`, at the foot of `r`. Text between
/// backticks is code: drawn brighter, without the backticks.
pub fn foot(th: &Theme, buf: &mut Buffer, r: Rect, about: &str, keys: &str) {
    let keys_y = r.bottom().saturating_sub(1);
    ui::put(buf, r.x, keys_y, keys, r.width, Ink::new(th.faint, th.panel));
    let lines = text::wrap(about, r.width as usize);
    let top = keys_y.saturating_sub(lines.len() as u16 + 1);
    let mut code = false;
    for (i, line) in lines.iter().enumerate() {
        let y = top + i as u16;
        let mut x = r.x;
        for (k, part) in line.split('`').enumerate() {
            code ^= k > 0;
            let ink = Ink::new(if code { th.text } else { th.dim }, th.panel);
            x = ui::put(buf, x, y, part, r.right().saturating_sub(x), ink);
        }
    }
}

/// A section's name in faint capitals.
pub fn section(th: &Theme, buf: &mut Buffer, x: u16, y: u16, name: &str, w: u16) {
    ui::put(buf, x, y, &name.to_uppercase(), w, Ink::new(th.faint, th.panel).bold());
}

/// The row at `y` across `r` lit as the cursor's: a lighter ground and the
/// accent's mark at its left. Returns the row's ground.
pub fn cursor_row(th: &Theme, buf: &mut Buffer, r: Rect, y: u16, on: bool) -> Rgb {
    let bg = if on { th.chrome_hi } else { th.panel };
    ui::fill(buf, Rect::new(r.x, y, r.width, 1), bg);
    if on {
        ui::put(buf, r.x, y, "▌", 1, Ink::new(th.accent, bg));
    }
    bg
}

/// A thin rounded frame around `r`, its inside left as it is.
pub fn frame(buf: &mut Buffer, r: Rect, border: Rgb, bg: Rgb) {
    if r.width < 2 || r.height < 2 {
        return;
    }
    let ink = Ink::new(border, bg);
    let (l, rt, t, b) = (r.left(), r.right() - 1, r.top(), r.bottom() - 1);
    for x in (l + 1)..rt {
        ui::put(buf, x, t, "─", 1, ink);
        ui::put(buf, x, b, "─", 1, ink);
    }
    for y in (t + 1)..b {
        ui::put(buf, l, y, "│", 1, ink);
        ui::put(buf, rt, y, "│", 1, ink);
    }
    for (x, y, c) in [(l, t, "╭"), (rt, t, "╮"), (l, b, "╰"), (rt, b, "╯")] {
        ui::put(buf, x, y, c, 1, ink);
    }
}

/// Pulls every colour in `r` `t` of the way towards `to`, so what is there
/// recedes.
pub fn dim(buf: &mut Buffer, r: Rect, to: Rgb, t: f64) {
    use ratatui::style::Color;
    let r = r.intersection(buf.area);
    let pull = |c: Color| match c {
        Color::Rgb(red, green, blue) => Rgb(red, green, blue).mix(to, t).to_color(),
        other => other,
    };
    for y in r.top()..r.bottom() {
        for x in r.left()..r.right() {
            let cell = &mut buf[(x, y)];
            let (fg, bg) = (pull(cell.fg), pull(cell.bg));
            cell.set_fg(fg).set_bg(bg);
        }
    }
}
