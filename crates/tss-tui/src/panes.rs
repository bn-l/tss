//! The frames the overlays share (plan, sections 8.3 to 8.8): a box in the
//! middle, a drawer floating at the right, and the text at their foot.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::color::Rgb;
use crate::text;
use crate::theme::Theme;
use crate::ui::{self, Ink};

/// A dialog asking to go ahead: a box in the middle of the screen, its
/// lines in it, and its keys on its last row inside, the first in the
/// accent.
pub struct Dialog<'a> {
    pub title: &'a str,
    /// The box's width, its border included.
    pub width: u16,
    pub border: Rgb,
    pub lines: &'a [(String, Ink)],
    /// Lines `` `key` what ``.
    pub keys: &'a [&'static str],
    /// Why the first key can't answer it yet, said in its place.
    pub waiting: Option<&'a str>,
    /// Said in the first key's place when the box is cut short: what it
    /// asks isn't all on screen, so the key won't answer it.
    pub too_short: &'a str,
}

impl Dialog<'_> {
    /// Draws it over `area`. Lines that don't fit are left out, so nothing
    /// is drawn outside its box. True when it is drawn whole: only then has
    /// what it asks been seen.
    pub fn draw(&self, th: &Theme, buf: &mut Buffer, area: Rect) -> bool {
        let height = 6 + self.lines.len() as u16;
        let r = centred(area, self.width, height);
        let whole = r.width >= self.width && r.height >= height;
        if r.width < 8 || r.height < 6 {
            return whole;
        }
        ui::panel(
            buf,
            r,
            self.title,
            self.border,
            th.panel,
            Ink::new(self.border, th.panel).bold(),
        );
        let (x, width) = (r.x + 3, r.width.saturating_sub(6));
        let keys_row = r.bottom() - 2;
        for (y, (line, ink)) in (r.y + 2..keys_row).zip(self.lines) {
            ui::put(buf, x, y, line, width, *ink);
        }
        let note = if whole { self.waiting } else { Some(self.too_short) };
        keys(th, buf, x, keys_row, self.keys, note);
        whole
    }
}

/// `keys` from `x` along row `y`, the first in the accent; or, if it
/// can't answer yet, `note` saying why in its place.
fn keys(th: &Theme, buf: &mut Buffer, x: u16, keys_row: u16, keys: &[&'static str], note: Option<&str>) {
    let mut kx = x;
    let mut lines = keys.iter().filter_map(|k| tss_strings::key_line(k));
    if let Some(note) = note {
        lines.next();
        kx = ui::put(buf, kx, keys_row, &format!("{note}  "), 60, Ink::new(th.warn, th.panel));
    }
    for (i, (key, what)) in lines.enumerate() {
        let ink = if i == 0 && note.is_none() {
            Ink::new(th.accent_text, th.accent).bold()
        } else {
            Ink::new(th.text, th.chrome_hi).bold()
        };
        kx = ui::put(buf, kx, keys_row, &format!(" {key} "), 10, ink);
        kx = ui::put(buf, kx, keys_row, &format!(" {what}  "), 20, Ink::new(th.dim, th.panel));
    }
}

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

/// A drawer `w` columns wide: a card with rounded corners floating at the
/// right of `area`, clear of its edges, titled `title` (the drawer study's
/// A). Returns the space for its rows, which start [`INDENT`] columns in to
/// leave room for the ❯ before the chosen one.
pub fn drawer(th: &Theme, buf: &mut Buffer, area: Rect, w: u16, title: &str) -> Rect {
    let r = Rect::new(
        area.right().saturating_sub(w + 2),
        area.y + 2,
        w.min(area.width),
        area.height.saturating_sub(4),
    );
    let inner = boxed(th, buf, r, title, th.accent);
    Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), inner.height)
}

/// How far a drawer's rows sit right of its edge: room for the ❯.
pub const INDENT: u16 = 2;

/// Marks the row at `y` in `inner` as the cursor's, with a ❯ in the accent
/// (drawer-marks C). Returns the ground for its text.
pub fn pointer(th: &Theme, buf: &mut Buffer, inner: Rect, y: u16) -> Rgb {
    ui::put(buf, inner.x, y, "❯", 1, Ink::new(th.accent, th.panel).bold());
    th.panel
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
    if r.width == 0 || r.height == 0 {
        return;
    }
    let keys_y = r.bottom().saturating_sub(1);
    ui::put(buf, r.x, keys_y, keys, r.width, Ink::new(th.faint, th.panel));
    let lines = text::wrap(about, r.width as usize);
    let top = keys_y.saturating_sub(lines.len() as u16 + 1).max(r.y);
    let mut code = false;
    for (i, line) in lines.iter().enumerate() {
        let y = top + i as u16;
        if y >= keys_y {
            break;
        }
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

/// The row at `y` across `r` lit as the cursor's: a lighter ground.
/// Returns the row's ground.
pub fn cursor_row(th: &Theme, buf: &mut Buffer, r: Rect, y: u16, on: bool) -> Rgb {
    let bg = if on { th.chrome_hi } else { th.panel };
    ui::fill(buf, Rect::new(r.x, y, r.width, 1), bg);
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
