//! The frames the overlays share (plan, sections 8.3 to 8.8): a box in the
//! middle, a drawer floating at the right, the text at their foot, and what
//! scrolls in them. Nothing in them is ever cut off with no way to read it:
//! what doesn't fit scrolls, with an arrow, how many lines more there are,
//! and a bar down the box's edge.

use std::cell::Cell;
use std::ops::Range;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_strings::Strings;

use crate::app::App;
use crate::color::Rgb;
use crate::keys::{self, Action};
use crate::text;
use crate::theme::Theme;
use crate::ui::{self, Ink};

/// How far something is scrolled, kept from frame to frame while what it
/// holds and the room for it change.
#[derive(Debug, Default)]
pub struct Scroll {
    /// The first line shown.
    at: Cell<usize>,
    /// As last drawn: how many lines showed, and the furthest it goes.
    page: Cell<usize>,
    last: Cell<usize>,
    /// Goes to the end of whatever it holds when next drawn.
    to_end: Cell<bool>,
}

impl Scroll {
    /// Back to the top.
    pub fn top(&self) {
        self.at.set(0);
    }

    /// Scrolls as `action` says. False if that moves nothing: it is no move,
    /// or there is no more that way.
    pub fn act(&self, action: Action) -> bool {
        let at = self.at.get();
        match keys::moved(action, at, self.last.get(), self.page.get()) {
            Some(to) if to != at => {
                self.at.set(to);
                true
            }
            _ => false,
        }
    }

    /// Scrolled to its end, stays there though what it holds is to grow.
    pub fn stay_at_end(&self) {
        let last = self.last.get();
        self.to_end.set(last > 0 && self.at.get() == last);
    }

    /// How many lines showed when last drawn: a page.
    pub fn page(&self) -> usize {
        self.page.get()
    }

    /// Which of `total` lines show in `room` rows: from where it is scrolled
    /// to, or as near as there are lines to fill them.
    pub fn window(&self, total: usize, room: usize) -> Range<usize> {
        let last = total.saturating_sub(room);
        let at = if self.to_end.take() {
            last
        } else {
            self.at.get().min(last)
        };
        self.at.set(at);
        self.page.set(room);
        self.last.set(last);
        at..(at + room).min(total)
    }

    /// The same, scrolled no further than it takes for lines `chosen` to
    /// show, the first of them before all.
    pub fn following(&self, chosen: Range<usize>, total: usize, room: usize) -> Range<usize> {
        let at = self.at.get().max(chosen.end.saturating_sub(room)).min(chosen.start);
        self.at.set(at);
        self.window(total, room)
    }
}

/// How far down a tab's list of `total` rows is scrolled, in `room` rows of
/// the screen: as far as it was, `scroll`, or as little from there as it
/// takes for row `cursor` to show and no row to be left empty while there
/// are more above.
pub fn list_scroll(scroll: usize, cursor: usize, total: usize, room: usize) -> usize {
    scroll
        .max((cursor + 1).saturating_sub(room))
        .min(cursor)
        .min(total.saturating_sub(room))
}

/// Where lines `shown` of `total` are, down column `x` beside them, `height`
/// rows from `top`: a bar, its length the share that shows, and an arrow at
/// each end past which there are more. Nothing when all of them show. The
/// ground stays as it is.
pub fn edge(buf: &mut Buffer, x: u16, (top, height): (u16, u16), shown: &Range<usize>, total: usize, colour: Rgb) {
    let hidden = total.saturating_sub(shown.len());
    if hidden == 0 || height == 0 {
        return;
    }
    let rows = f64::from(height);
    let len = (shown.len() as f64 / total as f64 * rows).round().clamp(1.0, rows) as u16;
    let from = (shown.start as f64 / hidden as f64 * f64::from(height - len)).round() as u16;
    for k in 0..height {
        let symbol = if k + 1 == height && shown.end < total {
            "▼"
        } else if k == 0 && shown.start > 0 {
            "▲"
        } else if (from..from + len).contains(&k) {
            "┃"
        } else {
            continue;
        };
        if let Some(cell) = buf.cell_mut((x, top + k)) {
            cell.set_symbol(symbol).set_fg(colour.to_color());
        }
    }
}

/// "▲ 3 more": what is above lines `shown`; none if nothing is.
pub fn above(w: &Strings, shown: &Range<usize>) -> Option<String> {
    let more = || tss_strings::fill(w.scroll.more, &[("count", &shown.start)]);
    (shown.start > 0).then(|| format!("▲ {}", more()))
}

/// "▼ 12 more": what is below lines `shown` of `total`; none if nothing is.
pub fn below(w: &Strings, shown: &Range<usize>, total: usize) -> Option<String> {
    let count = total - shown.end;
    (count > 0).then(|| format!("▼ {}", tss_strings::fill(w.scroll.more, &[("count", &count)])))
}

/// The rows for what scrolls in `space`: all but one above and one below,
/// where [`more`] says there is more, as far as there is room for those.
pub fn rows_in(space: Rect) -> Rect {
    let above = u16::from(space.height > 3);
    let below = u16::from(space.height > 1);
    Rect::new(space.x, space.y + above, space.width, space.height - above - below)
}

/// Says that lines `shown` of `total`, drawn in `space`'s [`rows_in`],
/// aren't all: how many more there are above and below them, with `keys`,
/// what scrolls them; and, down column `x` beside them, the bar.
pub fn more(app: &App, buf: &mut Buffer, space: Rect, x: u16, shown: &Range<usize>, total: usize, keys: &str) {
    let (th, w) = (&app.theme, app.words);
    let rows = rows_in(space);
    let ink = Ink::new(th.accent, th.panel).bold();
    if let Some(said) = above(w, shown).filter(|_| rows.y > space.y) {
        ui::put(buf, space.x, space.y, &said, space.width, ink);
    }
    if let Some(said) = below(w, shown, total).filter(|_| rows.bottom() < space.bottom()) {
        let at = ui::put(buf, space.x, rows.bottom(), &said, space.width, ink);
        let room = space.right().saturating_sub(at + 2);
        // Whole or not at all: how many more there are says enough.
        if text::width(keys) <= usize::from(room) {
            ui::put(buf, at + 2, rows.bottom(), keys, room, Ink::new(th.dim, th.panel));
        }
    }
    edge(buf, x, (rows.y, rows.height), shown, total, th.accent);
}

/// A window this tall or less gives a dialog and a drawer all but its edges.
const SHORT: u16 = 24;

/// Lines of a dialog, each with its ink.
pub type Lines = Vec<(String, Ink)>;

/// A dialog asking to go ahead: a box in the middle of the screen, its keys
/// on its last row inside, the first in the accent. What it asks and what
/// its key does next are on screen all the while; the lines about it,
/// between, scroll when the window can't hold them. In a window too small
/// for that, all of it scrolls, and is answered once read to its end.
pub struct Dialog<'a> {
    pub title: &'a str,
    /// The box's width, its border included.
    pub width: u16,
    pub border: Rgb,
    pub asks: Lines,
    /// How many lines there are about it, and each, made as it is shown:
    /// there may be one for each of many thousand items.
    pub about: usize,
    pub line: &'a dyn Fn(usize) -> (String, Ink),
    pub step: Lines,
    /// Lines `` `key` what ``.
    pub keys: &'a [&'static str],
    /// Why the first key can't answer it yet, said in its place.
    pub waiting: Option<&'a str>,
}

impl Dialog<'_> {
    /// How wide its lines are, in a box `width` wide.
    pub fn inside(width: u16) -> usize {
        usize::from(width.saturating_sub(6))
    }

    /// Draws it over `area`, scrolled as [`App::scroll`] has it, and notes
    /// in [`App::dialog_seen`] once what it asks has been on screen.
    pub fn draw(&self, app: &App, buf: &mut Buffer, area: Rect) {
        let th = &app.theme;
        let width = self.width.min(area.width);
        let mut keys = self.key_rows(th, width, self.waiting);
        let (asks, step) = (self.asks.len(), self.step.len());
        // A row at the top and one above the keys, while there is room.
        let spare = 1 + usize::from(step > 0);
        // What is always there: a row above and one below what scrolls too.
        let fixed = asks + 2 + step + keys.len();
        let most = if area.height > SHORT {
            area.height - 2
        } else {
            area.height
        };
        let whole = u16::try_from(2 + fixed + spare + self.about).unwrap_or(u16::MAX);
        let r = centred(area, width, whole.min(most));
        if r.width < 8 || r.height < 4 {
            return;
        }
        ui::panel(
            buf,
            r,
            self.title,
            self.border,
            th.panel,
            Ink::new(self.border, th.panel).bold(),
        );
        let at = Rect::new(r.x + 3, r.y + 1, r.width - 6, r.height - 2);
        let room = usize::from(at.height);
        let put = |buf: &mut Buffer, y: u16, (line, ink): &(String, Ink)| {
            ui::put(buf, at.x, y, line, at.width, *ink);
        };
        if room > fixed {
            let left = room - fixed;
            let spare = if left >= spare + self.about.min(4) { spare } else { 0 };
            let mut y = at.y + u16::from(spare > 0);
            for line in &self.asks {
                put(buf, y, line);
                y += 1;
            }
            let space = Rect::new(at.x, y, at.width, (left - spare + 2) as u16);
            let rows = rows_in(space);
            let shown = app.scroll.window(self.about, usize::from(rows.height));
            for (y, i) in (rows.y..).zip(shown.clone()) {
                put(buf, y, &(self.line)(i));
            }
            more(
                app,
                buf,
                space,
                r.right() - 1,
                &shown,
                self.about,
                app.words.scroll.keys,
            );
            for (y, line) in (space.bottom()..).zip(&self.step) {
                put(buf, y, line);
            }
            app.dialog_seen.set(true);
        } else {
            let total = asks + self.about + step;
            let rows = |keys: usize| room.saturating_sub(keys).max(1);
            if app.scroll.window(total, rows(keys.len())).end == total {
                app.dialog_seen.set(true);
            }
            if !app.dialog_seen.get() {
                keys = self.key_rows(th, width, Some(app.words.scroll.read_on));
            }
            let shown = app.scroll.window(total, rows(keys.len()));
            for (y, i) in (at.y..).zip(shown.clone()) {
                match (self.asks.get(i), i.checked_sub(asks + self.about)) {
                    (Some(line), _) => put(buf, y, line),
                    (None, Some(k)) => put(buf, y, &self.step[k]),
                    (None, None) => put(buf, y, &(self.line)(i - asks)),
                }
            }
            edge(buf, r.right() - 1, (at.y, shown.len() as u16), &shown, total, th.accent);
        }
        let top = at.bottom().saturating_sub(keys.len() as u16).max(at.y);
        for (y, row) in (top..at.bottom()).zip(&keys) {
            let mut x = at.x;
            for (said, ink) in row {
                x = ui::put(buf, x, y, said, (r.right() - 1).saturating_sub(x), *ink);
            }
        }
    }

    /// The keys over as many rows as a box `width` wide needs, each with
    /// what it does, the first in the accent; or, if it can't answer yet,
    /// `note` saying why in its place.
    fn key_rows(&self, th: &Theme, width: u16, note: Option<&str>) -> Vec<Lines> {
        let mut keys = self.keys.iter().filter_map(|k| tss_strings::key_line(k));
        let mut groups: Vec<Lines> = Vec::new();
        if let Some(note) = note {
            keys.next();
            groups.push(vec![(format!("{note}  "), Ink::new(th.warn, th.panel))]);
        }
        for (key, what) in keys {
            let ink = if groups.is_empty() {
                Ink::new(th.accent_text, th.accent).bold()
            } else {
                Ink::new(th.text, th.chrome_hi).bold()
            };
            groups.push(vec![
                (format!(" {key} "), ink),
                (format!(" {what}  "), Ink::new(th.dim, th.panel)),
            ]);
        }
        let room = usize::from(width.saturating_sub(4));
        let (mut rows, mut used) = (vec![Lines::new()], 0);
        for group in groups {
            // The two spaces at its end may go.
            let wide = group.iter().map(|(said, _)| text::width(said)).sum::<usize>() - 2;
            if used > 0 && used + wide > room {
                rows.push(Lines::new());
                used = 0;
            }
            used += wide + 2;
            if let Some(row) = rows.last_mut() {
                row.extend(group);
            }
        }
        rows
    }
}

/// `said` over as many lines `w` columns wide as it takes, in `ink`.
pub fn lines(said: &str, w: usize, ink: Ink) -> impl Iterator<Item = (String, Ink)> {
    text::wrap(said, w).into_iter().map(move |l| (l, ink))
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
/// leave room for the ❯ before the chosen one, and the column of its edge.
pub fn drawer(th: &Theme, buf: &mut Buffer, area: Rect, w: u16, title: &str) -> (Rect, u16) {
    let clear = if area.height > SHORT { 2 } else { 1 };
    // Where what it says has few lines, they are longer.
    let w = if area.height < 16 {
        (2 * w).min(area.width.saturating_sub(4)).max(w)
    } else {
        w
    };
    let r = Rect::new(
        area.right().saturating_sub(w + 2),
        area.y + clear,
        w.min(area.width),
        area.height.saturating_sub(2 * clear),
    );
    let inner = boxed(th, buf, r, title, th.accent);
    let rows = Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), inner.height);
    (rows, r.right() - 1)
}

/// How far a drawer's rows sit right of its edge: room for the ❯.
pub const INDENT: u16 = 2;

/// Marks the row at `y` in `inner` as the cursor's, with a ❯ in the accent
/// (drawer-marks C). Returns the ground for its text.
pub fn pointer(th: &Theme, buf: &mut Buffer, inner: Rect, y: u16) -> Rgb {
    ui::put(buf, inner.x, y, "❯", 1, Ink::new(th.accent, th.panel).bold());
    th.panel
}

/// What a box says at its foot, under its rows.
#[derive(Clone, Copy, Debug, Default)]
pub struct Foot<'a> {
    /// The chosen row in full, which may cut it.
    pub named: &'a str,
    /// About it. Text between backticks is code: drawn brighter, without
    /// the backticks.
    pub about: &'a str,
    /// The keys, two spaces between them.
    pub keys: &'a str,
}

impl Foot<'_> {
    /// Draws it at the foot of `r`, with a row's gap above its keys while
    /// there is room. Returns the space above it, at least `least` rows of
    /// it whatever it says, and one between the two: where that leaves it
    /// too little room, what it says ends in `…`.
    pub fn draw(&self, th: &Theme, buf: &mut Buffer, r: Rect, least: u16) -> Rect {
        let (w, room) = (usize::from(r.width), usize::from(r.height));
        if w == 0 || room == 0 {
            return Rect { height: 0, ..r };
        }
        let least = usize::from(least);
        let keys = text::cut(text::wrap_keys(self.keys, w), room.saturating_sub(least + 1).max(1));
        let named = text::wrap(self.named, w);
        let about = text::wrap(self.about, w);
        let names = named.len();
        let left = room.saturating_sub(least + 1 + keys.len());
        let said = text::cut([named, about].concat(), left);
        let gap = usize::from(!said.is_empty() && said.len() < left);
        let keys_y = r.bottom() - keys.len() as u16;
        let top = keys_y - (said.len() + gap) as u16;
        for (y, line) in (keys_y..).zip(&keys) {
            ui::put(buf, r.x, y, line, r.width, Ink::new(th.faint, th.panel));
        }
        let mut code = false;
        for (i, (y, line)) in (top..).zip(&said).enumerate() {
            if i < names {
                ui::put(buf, r.x, y, line, r.width, Ink::new(th.text, th.panel));
                continue;
            }
            let mut x = r.x;
            for (k, part) in line.split('`').enumerate() {
                code ^= k > 0;
                let ink = Ink::new(if code { th.text } else { th.dim }, th.panel);
                x = ui::put(buf, x, y, part, r.right().saturating_sub(x), ink);
            }
        }
        Rect::new(r.x, r.y, r.width, top - r.y)
    }
}

/// A tab's heading at the top of `r`: `head`; under it `under`, so many
/// columns in; each over as many lines as it takes; and a row's gap.
/// Returns the space left for the tab, and the row `under` starts on: none
/// in a window so short that the tab's rows need every line.
pub fn heading(
    th: &Theme,
    buf: &mut Buffer,
    r: Rect,
    (head, ink): (&str, Ink),
    (under, indent): (&str, u16),
) -> (Rect, Option<u16>) {
    if r.height < 5 {
        return (r, None);
    }
    let wide = usize::from(r.width.saturating_sub(4));
    let most = usize::from(r.height / 3).max(2);
    let head = text::cut(text::wrap(head, wide), most - 1);
    let beside = usize::from(r.width.saturating_sub(indent + 2));
    let under = text::cut(text::wrap(under, beside), most - head.len());
    let y = r.y + head.len() as u16;
    let rows = (head.len() + under.len().max(1)) as u16;
    ui::fill(buf, Rect { height: rows, ..r }, th.panel);
    for (y, line) in (r.y..).zip(&head) {
        ui::put(buf, r.x + 2, y, line, wide as u16, ink);
    }
    for (y, line) in (y..).zip(&under) {
        ui::put(buf, r.x + indent, y, line, beside as u16, Ink::new(th.faint, th.panel));
    }
    let left = Rect::new(r.x, r.y + rows + 1, r.width, r.height - rows - 1);
    (left, Some(y))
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
