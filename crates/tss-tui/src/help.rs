//! The help (plan, section 8.8): every key, in a box as tall as the screen
//! allows that scrolls, with a bar on its right edge and where you are on
//! its bottom edge. Each key is close beside what it does, and entries are
//! on alternate grounds, so where one ends shows when it runs over lines.
//! What is typed searches it: only the keys whose keys or description hold
//! it are listed.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::{App, Overlay};
use crate::keys::{self, Scope};
use crate::panes;
use crate::strings;
use crate::text;
use crate::ui::{self, Ink};

/// The widest the box grows: room for most descriptions on one line.
const WIDE: u16 = 110;

/// The widest a group's column of keys grows: longer keys have a line of
/// their own, what they do on the lines below.
const KEYS_MAX: usize = 12;

/// The gap between a key and what it does.
const GAP: u16 = 3;

enum HelpLine {
    Heading(String),
    /// A line of an entry: its keys, on its first; what it does, from
    /// column `at`; and which entry it is, so entries alternate grounds.
    Row {
        keys: String,
        what: String,
        at: u16,
        entry: usize,
    },
    Note(String),
    Blank,
}

/// The keys the help lists, from the table of bindings: `(keys, what they
/// do)`, a group's title as `(title, "")`, a group's note as `("", note)`
/// and a blank `("", "")` between groups.
pub fn lines(app: &App) -> Vec<(String, &'static str)> {
    let w = app.words;
    let mut out = Vec::new();
    for scope in Scope::ORDER {
        if !out.is_empty() {
            out.push((String::new(), ""));
        }
        out.push((scope.title(w).to_owned(), ""));
        for row in keys::ROWS.iter().filter(|r| r.scope == scope) {
            out.push((row.label(w).replace('`', ""), (row.what)(w)));
        }
        let note = scope.note(w);
        if !note.is_empty() {
            out.push((String::new(), note));
        }
    }
    out
}

/// The help's lines `w` wide: of the keys `listed`, those `search` finds
/// in their keys or description, ignoring case, under their groups'
/// titles; with nothing searched for, every key and every group's note.
fn laid_out(listed: &[(String, &'static str)], w: u16, search: &str) -> Vec<HelpLine> {
    let query = search.to_lowercase();
    let found =
        |k: &str, v: &str| query.is_empty() || k.to_lowercase().contains(&query) || v.to_lowercase().contains(&query);
    let note_w = usize::from(w.saturating_sub(6)).max(10);
    let mut lines: Vec<HelpLine> = Vec::new();
    let mut entries = 0;
    for group in listed.split(|(k, v)| k.is_empty() && v.is_empty()) {
        let is_entry = |(k, v): &&(String, &'static str)| !k.is_empty() && !v.is_empty();
        if !group.iter().filter(is_entry).any(|(k, v)| found(k, v)) {
            continue;
        }
        if !lines.is_empty() {
            lines.push(HelpLine::Blank);
        }
        // The group's keys' column only as wide as its keys, so each sits
        // close beside what it does.
        let keys_w = group
            .iter()
            .filter(|(k, v)| !k.is_empty() && !v.is_empty())
            .map(|(k, _)| text::width(k))
            .filter(|&kw| kw <= KEYS_MAX)
            .max()
            .unwrap_or(0) as u16;
        let at = 3 + keys_w + GAP;
        let what_w = usize::from(w.saturating_sub(at + 3)).max(10);
        for (k, v) in group {
            match (k.is_empty(), v.is_empty()) {
                (true, true) => {}
                (false, true) => lines.push(HelpLine::Heading(k.clone())),
                (true, false) if query.is_empty() => {
                    lines.extend(text::wrap(&v.replace('`', ""), note_w).into_iter().map(HelpLine::Note));
                }
                (true, false) => {}
                (false, false) if !found(k, v) => {}
                (false, false) => {
                    entries += 1;
                    let mut first = Some(k.clone());
                    if text::width(k) > usize::from(keys_w) {
                        lines.push(HelpLine::Row {
                            keys: k.clone(),
                            what: String::new(),
                            at,
                            entry: entries,
                        });
                        first = None;
                    }
                    for what in text::wrap(&v.replace('`', ""), what_w) {
                        lines.push(HelpLine::Row {
                            keys: first.take().unwrap_or_default(),
                            what,
                            at,
                            entry: entries,
                        });
                    }
                }
            }
        }
    }
    lines
}

/// Draws the help over `area`, scrolled down `scroll` lines, listing what
/// `search` finds; the search on its top line.
pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect, scroll: usize, search: &str) {
    let th = app.theme.clone();
    let w = WIDE.min(area.width.saturating_sub(4));
    let listed = self::lines(app);
    let lines = laid_out(&listed, w, search);
    // Every other entry a shade off the box's own ground.
    let stripe = th.panel.mix(th.chrome, 0.6);
    // As tall as every key needs, whatever is searched for, so the box
    // stays put as the search narrows it.
    let all = if search.is_empty() {
        lines.len()
    } else {
        laid_out(&listed, w, "").len()
    };
    let h = (all as u16 + 5).min(area.height.saturating_sub(2));
    let r = panes::centred(area, w, h);
    if r.width < 4 || r.height < 3 {
        return;
    }
    ui::panel(
        buf,
        r,
        app.words.help.title,
        th.accent,
        th.panel,
        Ink::new(th.accent, th.panel).bold(),
    );
    let words = &app.words.help;
    let x = ui::put(
        buf,
        r.x + 3,
        r.y + 1,
        words.search,
        w.saturating_sub(6),
        Ink::new(th.dim, th.panel),
    );
    let room = r.right().saturating_sub(x + 3);
    if search.is_empty() {
        ui::put(buf, x, r.y + 1, words.search_hint, room, Ink::new(th.faint, th.panel));
    } else {
        ui::put(
            buf,
            x,
            r.y + 1,
            &format!("{search}▏"),
            room,
            Ink::new(th.text, th.panel).bold(),
        );
    }
    if lines.is_empty() {
        let none = strings::fill(words.no_match, &[("query", &search)]);
        ui::put(
            buf,
            r.x + 3,
            r.y + 3,
            &none,
            w.saturating_sub(6),
            Ink::new(th.dim, th.panel),
        );
    }
    let rows = r.height.saturating_sub(5);
    app.regions.help_rows = rows;
    let max_scroll = lines.len().saturating_sub(usize::from(rows));
    let scroll = scroll.min(max_scroll);
    if let Some(Overlay::Help { scroll: kept, .. }) = &mut app.overlay {
        *kept = scroll;
    }
    for (i, line) in lines.iter().enumerate().skip(scroll).take(usize::from(rows)) {
        let y = r.y + 3 + (i - scroll) as u16;
        match line {
            HelpLine::Blank => {}
            HelpLine::Heading(k) => {
                ui::put(
                    buf,
                    r.x + 3,
                    y,
                    k,
                    w.saturating_sub(6),
                    Ink::new(th.text, th.panel).bold(),
                );
            }
            HelpLine::Note(v) => {
                ui::put(buf, r.x + 3, y, v, w.saturating_sub(6), Ink::new(th.dim, th.panel));
            }
            HelpLine::Row { keys, what, at, entry } => {
                let bg = if entry % 2 == 0 { stripe } else { th.panel };
                ui::fill(buf, Rect::new(r.x + 1, y, w.saturating_sub(3), 1), bg);
                ui::put(buf, r.x + at, y, what, w.saturating_sub(at + 3), Ink::new(th.text, bg));
                ui::put(
                    buf,
                    r.x + 3,
                    y,
                    keys,
                    w.saturating_sub(6),
                    Ink::new(th.accent, bg).bold(),
                );
            }
        }
    }
    let hidden = lines.len().saturating_sub(usize::from(rows));
    if hidden > 0 && rows > 0 {
        // The bar: its length the share in view, its place how far down.
        let track = r.height.saturating_sub(2);
        let len = ((f64::from(rows) / lines.len() as f64) * f64::from(track))
            .round()
            .max(1.0) as u16;
        let top = ((scroll as f64 / hidden as f64) * f64::from(track - len.min(track))).round() as u16;
        for k in 0..len.min(track) {
            ui::put(
                buf,
                r.right() - 1,
                r.y + 1 + top + k,
                "┃",
                1,
                Ink::new(th.accent, th.panel),
            );
        }
        let at = strings::fill(
            app.words.help.position,
            &[
                ("from", &(scroll + 1)),
                ("to", &(scroll + usize::from(rows))),
                ("total", &lines.len()),
            ],
        );
        ui::put_right(
            buf,
            r.right().saturating_sub(2),
            r.bottom() - 1,
            &format!(" {at} "),
            Ink::new(th.dim, th.panel),
        );
    }
}
