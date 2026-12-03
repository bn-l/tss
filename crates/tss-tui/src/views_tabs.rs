//! Tab 3: Duplicates, as a list. Its other views are in `views_dupes`.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_model::TreeRead;
use tss_model::analysis::{DupeKind, DupeProgress};

use crate::app::App;
use crate::ui::{self, Ink};
use crate::views::relative_path;
use crate::{strings, text};

#[derive(Clone, Copy, Debug)]
enum DRow {
    Group(usize),
    Member(usize, usize),
}

fn dupe_rows(app: &App) -> Vec<DRow> {
    let t = &app.demo.tree;
    let mut out = Vec::new();
    for (gi, g) in app.dupe_report.groups.iter().enumerate() {
        if !g.members.iter().any(|&m| t.is_within(m, app.cwd)) {
            continue;
        }
        out.push(DRow::Group(gi));
        if app.dupes.open.contains(&g.members[0]) {
            out.extend((0..g.members.len()).map(|mi| DRow::Member(gi, mi)));
        }
    }
    out
}

pub fn draw_dupes(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    ui::fill(buf, r, th.bg);
    if r.height < 5 {
        return;
    }
    let d = app.dupe_report.clone();
    let t = &app.demo.tree;
    ui::fill(buf, Rect::new(r.x, r.y, r.width, 2), th.panel);
    let (head, ink) = match d.progress {
        DupeProgress::WaitingForScan => (
            strings::fill("dupes.estimate", &[("size", &text::size(d.upper_bound))]),
            Ink::new(th.warn, th.panel).bold(),
        ),
        DupeProgress::Hashing {
            candidates,
            bytes_total,
            bytes_read,
        } => (
            strings::fill(
                "dupes.hashing",
                &[
                    ("low", &text::size(d.range.0)),
                    ("high", &text::size(d.range.1)),
                    ("candidates", &text::count(candidates)),
                    ("read", &text::size(bytes_read)),
                    ("total", &text::size(bytes_total)),
                ],
            ),
            Ink::new(th.text, th.panel).bold(),
        ),
        DupeProgress::Done { bytes_read } => (
            strings::fill(
                "dupes.done",
                &[
                    ("size", &text::size(d.range.0)),
                    ("groups", &d.groups.len()),
                    ("read", &text::size(bytes_read)),
                ],
            ),
            Ink::new(th.good, th.panel).bold(),
        ),
    };
    ui::put(buf, r.x + 2, r.y, &head, r.width.saturating_sub(4), ink);
    if let DupeProgress::Hashing {
        bytes_total,
        bytes_read,
        ..
    } = d.progress
    {
        ui::bar(
            buf,
            r.x + 2,
            r.y + 1,
            30.min(r.width - 4),
            bytes_read as f64 / bytes_total.max(1) as f64,
            th.accent,
            th.bg,
        );
        ui::put(
            buf,
            r.x + 34,
            r.y + 1,
            strings::s("dupes.lockstep"),
            r.width.saturating_sub(36),
            Ink::new(th.faint, th.panel),
        );
    } else {
        ui::put(
            buf,
            r.x + 2,
            r.y + 1,
            strings::s("dupes.keys"),
            r.width.saturating_sub(4),
            Ink::new(th.faint, th.panel),
        );
    }
    if app.theme.style.dupes != crate::theme::DupesView::List {
        crate::views_dupes::draw(app, buf, Rect::new(r.x, r.y + 3, r.width, r.height.saturating_sub(3)));
        return;
    }
    let rows = dupe_rows(app);
    let body = Rect::new(r.x, r.y + 3, r.width, r.height.saturating_sub(3));
    let h = body.height as usize;
    let cur = app.dupes.cursor.min(rows.len().saturating_sub(1));
    app.dupes.cursor = cur;
    if cur < app.dupes.scroll {
        app.dupes.scroll = cur;
    } else if cur >= app.dupes.scroll + h {
        app.dupes.scroll = cur + 1 - h;
    }
    let scroll = app.dupes.scroll;
    app.regions.rows = Some((body, scroll));
    if rows.is_empty() {
        let msg = strings::s(match d.progress {
            DupeProgress::Done { .. } => "dupes.none",
            _ => "dupes.waiting",
        });
        ui::put(
            buf,
            r.x + 4,
            body.y + 1,
            msg,
            r.width.saturating_sub(8),
            Ink::new(th.dim, th.bg),
        );
        return;
    }
    for (i, row) in rows.iter().enumerate().skip(scroll).take(h) {
        let y = body.y + (i - scroll) as u16;
        let sel = i == cur;
        let bg = if sel { th.chrome_hi } else { th.bg };
        ui::fill(buf, Rect::new(r.x, y, r.width, 1), bg);
        if sel {
            ui::put(buf, r.x, y, "▌", 1, Ink::new(th.accent, bg));
        }
        match *row {
            DRow::Group(gi) => {
                let g = &d.groups[gi];
                let open = app.dupes.open.contains(&g.members[0]);
                let mut x = ui::put(buf, r.x + 2, y, if open { "▾ " } else { "▸ " }, 2, Ink::new(th.dim, bg));
                let size_ink = if g.already_clones {
                    Ink::new(th.faint, bg)
                } else {
                    Ink::new(th.text, bg).bold()
                };
                x = ui::put(buf, x, y, &format!("{:>9}", text::size(g.reclaimable)), 9, size_ink) + 3;
                let kind = format!(
                    "{} ×{}",
                    strings::s(if g.kind == DupeKind::Folder {
                        "dupes.folder"
                    } else {
                        "dupes.file"
                    }),
                    g.members.len()
                );
                let kind_ink = if g.kind == DupeKind::Folder {
                    Ink::new(th.accent, bg)
                } else {
                    Ink::new(th.dim, bg)
                };
                x = ui::put(buf, x, y, &format!("{kind:<10}"), 10, kind_ink) + 1;
                let name = text::sanitize(t.name(g.members[g.original]));
                let w = r.right().saturating_sub(x + 34);
                ui::put(
                    buf,
                    x,
                    y,
                    &text::truncate_middle(&name, w as usize),
                    w,
                    Ink::new(th.text, bg),
                );
                let note = if g.already_clones {
                    strings::s("dupes.clones").to_string()
                } else {
                    strings::fill("dupes.each", &[("size", &text::size(g.size))])
                };
                ui::put_right(buf, r.right() - 2, y, &note, Ink::new(th.faint, bg));
            }
            DRow::Member(gi, mi) => {
                let g = &d.groups[gi];
                let m = g.members[mi];
                let x = r.x + 8;
                let star = if mi == g.original { "★ " } else { "  " };
                let x = ui::put(buf, x, y, star, 2, Ink::new(th.accent, bg));
                let path = relative_path(t, m, t.root());
                let w = r.right().saturating_sub(x + 24);
                ui::put(
                    buf,
                    x,
                    y,
                    &text::truncate_middle(&format!("~/{path}"), w as usize),
                    w,
                    Ink::new(if mi == g.original { th.text } else { th.dim }, bg),
                );
                let days = (tss_demo::DEMO_NOW - t.mtime(m)) / 86_400;
                ui::put_right(
                    buf,
                    r.right() - 2,
                    y,
                    &strings::fill("dupes.modified", &[("age", &text::age(days))]),
                    Ink::new(th.faint, bg),
                );
            }
        }
    }
}

pub fn dupes_key(app: &mut App, k: KeyEvent) {
    if crate::views_dupes::key(app, k) {
        return;
    }
    let rows = dupe_rows(app);
    let cur = app.dupes.cursor.min(rows.len().saturating_sub(1));
    match k.code {
        KeyCode::Down | KeyCode::Char('j') => app.dupes.cursor = (cur + 1).min(rows.len().saturating_sub(1)),
        KeyCode::Up | KeyCode::Char('k') => app.dupes.cursor = cur.saturating_sub(1),
        KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Right | KeyCode::Char('l') => match rows.get(cur) {
            Some(DRow::Group(gi)) => {
                let first = app.dupe_report.groups[*gi].members[0];
                if !app.dupes.open.remove(&first) {
                    app.dupes.open.insert(first);
                }
            }
            Some(DRow::Member(..)) | None => {}
        },
        KeyCode::Char('R') => app.say(strings::s("dupes.reference")),
        KeyCode::Char('d') => app.say(strings::s("dupes.replace")),
        _ => {}
    }
}
