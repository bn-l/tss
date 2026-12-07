//! The help (plan, section 8.8): every key, in a box at most 24 rows tall
//! that scrolls, with a bar on its right edge and where you are on its
//! bottom edge.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::{App, Overlay};
use crate::keys::{self, Scope};
use crate::panes;
use crate::strings;
use crate::text;
use crate::ui::{self, Ink};

/// The tallest the box grows, in rows.
const MAX_H: u16 = 24;

enum HelpLine {
    Heading(String),
    Row(String, String),
    Note(String),
    Blank,
}

/// The keys the help lists, from the table of bindings: `(keys, what they
/// do)`, a group's title as `(title, "")`, a group's note as `("", note)`
/// and a blank `("", "")` between groups. Without a tree its keys are left
/// out.
pub fn lines(app: &App) -> Vec<(String, &'static str)> {
    let w = app.words;
    let mut out = Vec::new();
    for scope in Scope::ORDER {
        if scope == Scope::Tree && !app.terminal().tree() {
            continue;
        }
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

/// Draws the help over `area`, scrolled down `scroll` lines.
pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect, scroll: usize) {
    let th = app.theme.clone();
    let w = 84.min(area.width.saturating_sub(4));
    // Each description wrapped beside its keys; a note across the box.
    let what_w = usize::from(w.saturating_sub(33)).max(10);
    let note_w = usize::from(w.saturating_sub(6)).max(10);
    let mut lines: Vec<HelpLine> = Vec::new();
    for (k, v) in self::lines(app) {
        match (k.is_empty(), v.is_empty()) {
            (true, true) => lines.push(HelpLine::Blank),
            (false, true) => lines.push(HelpLine::Heading(k)),
            (true, false) => lines.extend(text::wrap(v, note_w).into_iter().map(HelpLine::Note)),
            (false, false) => {
                for (i, l) in text::wrap(v, what_w).into_iter().enumerate() {
                    lines.push(HelpLine::Row(if i == 0 { k.clone() } else { String::new() }, l));
                }
            }
        }
    }
    let h = (lines.len() as u16 + 4).min(MAX_H).min(area.height.saturating_sub(2));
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
    let rows = r.height.saturating_sub(4);
    app.regions.help_rows = rows;
    let max_scroll = lines.len().saturating_sub(usize::from(rows));
    let scroll = scroll.min(max_scroll);
    if matches!(app.overlay, Some(Overlay::Help { .. })) {
        app.overlay = Some(Overlay::Help { scroll });
    }
    for (i, line) in lines.iter().enumerate().skip(scroll).take(usize::from(rows)) {
        let y = r.y + 2 + (i - scroll) as u16;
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
                ui::put(buf, r.x + 3, y, v, w.saturating_sub(6), Ink::new(th.faint, th.panel));
            }
            HelpLine::Row(k, v) => {
                ui::put(buf, r.x + 3, y, k, 26, Ink::new(th.accent, th.panel));
                ui::put(buf, r.x + 30, y, v, w.saturating_sub(33), Ink::new(th.dim, th.panel));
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
