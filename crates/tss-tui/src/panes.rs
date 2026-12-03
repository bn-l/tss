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

/// `about` wrapped, a line above `keys`, at the foot of `r`.
pub fn foot(th: &Theme, buf: &mut Buffer, r: Rect, about: &str, keys: &str) {
    let keys_y = r.bottom().saturating_sub(1);
    ui::put(buf, r.x, keys_y, keys, r.width, Ink::new(th.faint, th.panel));
    let lines = text::wrap(about, r.width as usize);
    let top = keys_y.saturating_sub(lines.len() as u16 + 1);
    for (i, line) in lines.iter().enumerate() {
        ui::put(buf, r.x, top + i as u16, line, r.width, Ink::new(th.dim, th.panel));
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
