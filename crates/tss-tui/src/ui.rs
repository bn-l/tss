//! Small drawing helpers shared by the views.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_segmentation::UnicodeSegmentation;

use crate::color::Rgb;
use crate::text;

/// The narrowest a tab of rows is drawn: narrower, it shows nothing.
pub const MIN_WIDTH: u16 = 20;

/// The columns a row's name keeps before anything is shown beside it.
pub const NAME_WIDTH: u16 = 14;

/// The columns a name has of `left`, with `said` at their right end and a
/// gap between: none if that leaves the name too few, and `said` must go.
pub fn beside(left: u16, said: &str) -> Option<u16> {
    let room = left.checked_sub(text::width(said) as u16 + 2)?;
    (room >= NAME_WIDTH).then_some(room)
}

/// Fills `area` with spaces on `bg`.
pub fn fill(buf: &mut Buffer, area: Rect, bg: Rgb) {
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            buf[(x, y)].reset();
            buf[(x, y)].set_symbol(" ").set_bg(bg.to_color());
        }
    }
}

/// A text style.
#[derive(Clone, Copy, Debug)]
pub struct Ink {
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub underline: bool,
}

impl Ink {
    pub fn new(fg: Rgb, bg: Rgb) -> Ink {
        Ink {
            fg,
            bg,
            bold: false,
            underline: false,
        }
    }
    pub fn bold(self) -> Ink {
        Ink { bold: true, ..self }
    }
    pub fn underlined(self) -> Ink {
        Ink {
            underline: true,
            ..self
        }
    }
    fn style(self) -> Style {
        let mut s = Style::default().fg(self.fg.to_color()).bg(self.bg.to_color());
        if self.bold {
            s = s.add_modifier(Modifier::BOLD);
        }
        if self.underline {
            s = s.add_modifier(Modifier::UNDERLINED);
        }
        s
    }
}

/// Writes `s` at (x, y), at most `max` columns, by grapheme; cut short, it
/// ends in `…`, so nothing is ever cut without a sign of it. Defensively skips
/// control and BiDi/invisible characters so untrusted strings can never inject
/// terminal escape sequences. Returns the column after it.
pub fn put(buf: &mut Buffer, x: u16, y: u16, s: &str, max: u16, ink: Ink) -> u16 {
    let limit = (x as u32 + max as u32).min(buf.area.right() as u32) as u16;
    if y >= buf.area.bottom() {
        return x;
    }
    // Where the next one goes, and where the last one went.
    let (mut at, mut last) = (x, x);
    let style = ink.style();
    let mut graphemes = s
        .graphemes(true)
        .filter(|g| !g.chars().any(tss_scan::names::is_hidden_char));
    while let Some(g) = graphemes.next() {
        let gw = text::width(g).max(1) as u16;
        if at + gw > limit {
            let blank = |g: &str| g.trim().is_empty();
            if limit > x && !(blank(g) && graphemes.all(blank)) {
                let mark = if at < limit { at } else { last };
                buf[(mark, y)].set_symbol("…").set_style(style);
                for k in mark + 1..limit {
                    buf[(k, y)].set_symbol(" ").set_style(style);
                }
                at = limit;
            }
            break;
        }
        buf[(at, y)].set_symbol(g).set_style(style);
        for k in 1..gw {
            buf[(at + k, y)].set_symbol("").set_style(style);
        }
        last = at;
        at += gw;
    }
    at
}

/// Writes `s` right-aligned so it ends at column `right` (exclusive).
pub fn put_right(buf: &mut Buffer, right: u16, y: u16, s: &str, ink: Ink) -> u16 {
    let x = right.saturating_sub(text::width(s) as u16);
    put(buf, x, y, s, right - x, ink);
    x
}

/// Writes `s` over as many of `area`'s lines as it takes. Returns how many
/// that was.
pub fn put_wrapped(buf: &mut Buffer, area: Rect, s: &str, ink: Ink) -> u16 {
    let lines = text::cut(text::wrap(s, usize::from(area.width)), usize::from(area.height));
    for (y, line) in (area.y..).zip(&lines) {
        put(buf, area.x, y, line, area.width, ink);
    }
    lines.len() as u16
}

/// A horizontal bar `width` cells long, filled to `frac` with eighth blocks,
/// clipped to the buffer.
pub fn bar(buf: &mut Buffer, x: u16, y: u16, width: u16, frac: f64, fill: Rgb, track: Rgb) {
    const EIGHTHS: [&str; 9] = [" ", "▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];
    let total = (frac.clamp(0.0, 1.0) * width as f64 * 8.0).round() as u32;
    for i in 0..width {
        let at = (x.saturating_add(i), y);
        if !buf.area.contains(at.into()) {
            continue;
        }
        let filled = total.saturating_sub(i as u32 * 8).min(8) as usize;
        let cell = &mut buf[at];
        cell.set_symbol(EIGHTHS[filled])
            .set_fg(fill.to_color())
            .set_bg(track.to_color());
    }
}

/// How long each step of a spinner shows, in seconds.
pub const SPIN_STEP: f64 = 0.25;

/// A spinner at `now`, in the interface's seconds: braille dots going round,
/// or a turning line on a terminal without them.
pub fn spinner(now: f64, ascii: bool) -> &'static str {
    const DOTS: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    const LINE: [&str; 4] = ["|", "/", "-", "\\"];
    let step = spin_step(now) as usize;
    if ascii {
        LINE[step % LINE.len()]
    } else {
        DOTS[step % DOTS.len()]
    }
}

/// The spinner's step at `now`: a frame is due each time it changes.
pub fn spin_step(now: f64) -> u64 {
    (now.max(0.0) / SPIN_STEP) as u64
}

/// Draws a rounded box border around `area` and fills its inside.
pub fn panel(buf: &mut Buffer, area: Rect, title: &str, border: Rgb, bg: Rgb, title_ink: Ink) {
    if area.width < 4 || area.height < 3 {
        return;
    }
    fill(buf, area, bg);
    let ink = Ink::new(border, bg);
    let (l, r, t, b) = (area.left(), area.right() - 1, area.top(), area.bottom() - 1);
    for x in (l + 1)..r {
        put(buf, x, t, "─", 1, ink);
        put(buf, x, b, "─", 1, ink);
    }
    for y in (t + 1)..b {
        put(buf, l, y, "│", 1, ink);
        put(buf, r, y, "│", 1, ink);
    }
    put(buf, l, t, "╭", 1, ink);
    put(buf, r, t, "╮", 1, ink);
    put(buf, l, b, "╰", 1, ink);
    put(buf, r, b, "╯", 1, ink);
    if !title.is_empty() {
        let s = format!(" {title} ");
        put(buf, l + 2, t, &s, area.width.saturating_sub(4), title_ink);
    }
}
