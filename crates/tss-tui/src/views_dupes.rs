//! Other ways to present the Duplicates tab: groups beside the chosen
//! group's detail, cards, a treemap of wasted space, and the folders that
//! share copies. The list itself lives in `views_tabs`.

use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_layout::{FRect, PHI};
use tss_model::analysis::{DupeGroup, DupeKind};
use tss_model::{FileClass, NodeId, TreeRead};

use crate::app::{App, Tab};
use crate::color::Rgb;
use crate::text;
use crate::theme::DupesView;
use crate::ui::{self, Ink};
use crate::views::relative_path;

/// Groups with a copy below the current folder, largest waste first.
fn in_scope(app: &App) -> Vec<usize> {
    let t = &app.demo.tree;
    app.dupe_report
        .groups
        .iter()
        .enumerate()
        .filter(|(_, g)| g.members.iter().any(|&m| t.is_within(m, app.cwd)))
        .map(|(i, _)| i)
        .collect()
}

/// A pair of folders holding copies of each other's files, and what the
/// copies in the second one cost.
struct Pair {
    keep: NodeId,
    copy: NodeId,
    bytes: u64,
    files: u32,
}

fn pairs(app: &App) -> Vec<Pair> {
    let t = &app.demo.tree;
    let mut by: HashMap<(NodeId, NodeId), (u64, u32)> = HashMap::new();
    for gi in in_scope(app) {
        let g = &app.dupe_report.groups[gi];
        if g.already_clones {
            continue;
        }
        let Some(keep) = t.parent(g.members[g.original]) else {
            continue;
        };
        for (mi, &m) in g.members.iter().enumerate() {
            if mi == g.original {
                continue;
            }
            if let Some(dir) = t.parent(m) {
                let e = by.entry((keep, dir)).or_default();
                e.0 += g.size;
                e.1 += 1;
            }
        }
    }
    let mut out: Vec<Pair> = by
        .into_iter()
        .map(|((keep, copy), (bytes, files))| Pair {
            keep,
            copy,
            bytes,
            files,
        })
        .collect();
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.keep.cmp(&b.keep)));
    out
}

fn count(app: &App) -> usize {
    match app.theme.style.dupes {
        DupesView::Pairs => pairs(app).len(),
        _ => in_scope(app).len(),
    }
}

/// The colour a group is drawn in: its file type, or the accent for folders.
fn group_colour(app: &App, g: &DupeGroup) -> Rgb {
    let th = &app.theme;
    if g.kind == DupeKind::Folder {
        return th.accent;
    }
    let class = app.demo.tree.class(g.members[g.original]);
    th.class_lch(if class == FileClass::Folder {
        FileClass::Other
    } else {
        class
    })
    .to_rgb()
}

/// Draws the groups in the theme's layout. Returns false for the list, which
/// `views_tabs` draws itself.
pub fn draw(app: &mut App, buf: &mut Buffer, body: Rect) -> bool {
    let n = count(app);
    app.dupes.cursor = app.dupes.cursor.min(n.saturating_sub(1));
    match app.theme.style.dupes {
        DupesView::List => return false,
        DupesView::Detail => detail(app, buf, body),
        DupesView::Cards => cards(app, buf, body),
        DupesView::Map => map(app, buf, body),
        DupesView::Pairs => folder_pairs(app, buf, body),
    }
    true
}

/// Keys for the other layouts. Returns false for the list.
pub fn key(app: &mut App, k: KeyEvent) -> bool {
    let view = app.theme.style.dupes;
    if view == DupesView::List {
        return false;
    }
    let n = count(app);
    let cur = app.dupes.cursor;
    let across = if view == DupesView::Cards {
        app.dupes.scroll.max(1)
    } else {
        1
    };
    app.dupes.cursor = match k.code {
        KeyCode::Down | KeyCode::Char('j') => (cur + across).min(n.saturating_sub(1)),
        KeyCode::Up | KeyCode::Char('k') => cur.saturating_sub(across),
        KeyCode::Right | KeyCode::Char('l') => (cur + 1).min(n.saturating_sub(1)),
        KeyCode::Left | KeyCode::Char('h') => cur.saturating_sub(1),
        KeyCode::Enter => {
            show_in_tree(app);
            cur
        }
        _ => cur,
    };
    true
}

/// Opens the Tree tab on the chosen group's original, or the pair's copy folder.
fn show_in_tree(app: &mut App) {
    let t = &app.demo.tree;
    let target = match app.theme.style.dupes {
        DupesView::Pairs => pairs(app).get(app.dupes.cursor).map(|p| p.copy),
        _ => in_scope(app)
            .get(app.dupes.cursor)
            .map(|&gi| &app.dupe_report.groups[gi])
            .map(|g| g.members[g.original]),
    };
    if let Some(n) = target
        && let Some(p) = t.parent(n)
    {
        app.tab = Tab::Tree;
        app.set_cwd(p, Some(n));
    }
}

/// Groups on the left; the chosen group's copies in full on the right.
fn detail(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    let t = &app.demo.tree;
    let groups = in_scope(app);
    let lw = (r.width as f32 * 0.42).clamp(30.0, 56.0) as u16;
    let left = Rect::new(r.x, r.y, lw.min(r.width), r.height);
    let right = Rect::new(left.right() + 1, r.y, r.width.saturating_sub(lw + 1), r.height);
    for y in r.y..r.bottom() {
        ui::put(buf, left.right(), y, "│", 1, Ink::new(th.chrome_hi, th.bg));
    }
    let h = left.height as usize;
    let cur = app.dupes.cursor;
    let first = cur.saturating_sub(h.saturating_sub(1));
    for (row, &gi) in groups.iter().enumerate().skip(first).take(h) {
        let g = &app.dupe_report.groups[gi];
        let y = left.y + (row - first) as u16;
        let sel = row == cur;
        let bg = if sel { th.chrome_hi } else { th.bg };
        ui::fill(buf, Rect::new(left.x, y, left.width, 1), bg);
        if sel {
            ui::put(buf, left.x, y, "▌", 1, Ink::new(th.accent, bg));
        }
        let x = ui::put(
            buf,
            left.x + 2,
            y,
            &format!("{:>9}", text::size(g.reclaimable)),
            9,
            Ink::new(th.text, bg).bold(),
        );
        let x = ui::put(
            buf,
            x + 1,
            y,
            &format!("×{:<2}", g.members.len()),
            3,
            Ink::new(th.dim, bg),
        );
        let x = ui::put(buf, x + 1, y, "■", 1, Ink::new(group_colour(app, g), bg));
        let name = text::sanitize(t.name(g.members[g.original]));
        let w = left.right().saturating_sub(x + 2);
        ui::put(
            buf,
            x + 1,
            y,
            &text::truncate_middle(&name, w as usize),
            w,
            Ink::new(th.text, bg),
        );
    }
    let Some(&gi) = groups.get(cur) else {
        return;
    };
    let g = &app.dupe_report.groups[gi];
    let (x, w) = (right.x + 2, right.width.saturating_sub(4));
    let mut y = right.y;
    let name = text::sanitize(t.name(g.members[g.original]));
    ui::put(buf, x, y, &name, w, Ink::new(th.text, th.bg).bold());
    y += 1;
    let kind = if g.kind == DupeKind::Folder { "folder" } else { "file" };
    let line = if g.already_clones {
        format!("{kind} · {} copies · already clones, frees nothing", g.members.len())
    } else {
        format!(
            "{kind} · {} copies · {} each · frees {}",
            g.members.len(),
            text::size(g.size),
            text::size(g.reclaimable)
        )
    };
    ui::put(buf, x, y, &line, w, Ink::new(th.dim, th.bg));
    y += 2;
    for (mi, &m) in g.members.iter().enumerate() {
        if y + 2 >= right.bottom() {
            break;
        }
        let keep = mi == g.original;
        let (tag, ink) = if keep {
            ("★ keep ", Ink::new(th.accent, th.bg).bold())
        } else {
            ("  copy ", Ink::new(th.faint, th.bg))
        };
        let px = ui::put(buf, x, y, tag, 7, ink);
        let path = format!("~/{}", relative_path(t, m, t.root()));
        ui::put(
            buf,
            px,
            y,
            &text::truncate_middle(&path, w.saturating_sub(7) as usize),
            w.saturating_sub(7),
            Ink::new(if keep { th.text } else { th.dim }, th.bg),
        );
        let days = (tss_demo::DEMO_NOW - t.mtime(m)) / 86_400;
        ui::put(
            buf,
            px,
            y + 1,
            &format!("modified {}", text::age(days)),
            w.saturating_sub(7),
            Ink::new(th.faint, th.bg),
        );
        y += 3;
    }
    if right.height > 2 {
        ui::put(
            buf,
            x,
            right.bottom() - 1,
            "↵ show in Tree · d replace copies with clones · R reference folder",
            w,
            Ink::new(th.faint, th.bg),
        );
    }
}

/// A card per group, in a grid.
fn cards(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    let t = &app.demo.tree;
    let groups = in_scope(app);
    let (cw, ch) = (38u16, 8u16);
    let cols = ((r.width + 1) / (cw + 1)).max(1);
    // Remember the columns so Up and Down move by a row of cards.
    app.dupes.scroll = cols as usize;
    let rows_shown = ((r.height + 1) / (ch + 1)).max(1) as usize;
    let cur = app.dupes.cursor;
    let first_row = (cur / cols as usize).saturating_sub(rows_shown - 1);
    for (i, &gi) in groups.iter().enumerate().skip(first_row * cols as usize) {
        let (c, row) = ((i % cols as usize) as u16, i / cols as usize - first_row);
        if row >= rows_shown {
            break;
        }
        let g = &app.dupe_report.groups[gi];
        let rect = Rect::new(r.x + c * (cw + 1), r.y + row as u16 * (ch + 1), cw, ch);
        let sel = i == cur;
        let border = if sel { th.accent } else { th.chrome_hi };
        let name = text::sanitize(t.name(g.members[g.original]));
        let title = text::truncate_middle(&name, cw as usize - 6);
        let title_ink = if sel {
            Ink::new(th.accent, th.bg).bold()
        } else {
            Ink::new(th.text, th.bg).bold()
        };
        ui::panel(buf, rect, &title, border, th.bg, title_ink);
        let (x, w) = (rect.x + 2, cw - 4);
        let frees = if g.already_clones {
            "already clones".to_string()
        } else {
            format!("frees {}", text::size(g.reclaimable))
        };
        let fx = ui::put(buf, x, rect.y + 1, "■ ", 2, Ink::new(group_colour(app, g), th.bg));
        ui::put(buf, fx, rect.y + 1, &frees, w - 2, Ink::new(th.text, th.bg).bold());
        let kind = if g.kind == DupeKind::Folder { "folder" } else { "file" };
        ui::put(
            buf,
            x,
            rect.y + 2,
            &format!("{kind} ×{} · {} each", g.members.len(), text::size(g.size)),
            w,
            Ink::new(th.dim, th.bg),
        );
        for (k, (mi, &m)) in g.members.iter().enumerate().take(3).enumerate() {
            let y = rect.y + 4 + k as u16;
            if y + 1 >= rect.bottom() {
                break;
            }
            let star = if mi == g.original { "★" } else { " " };
            ui::put(buf, x, y, star, 1, Ink::new(th.accent, th.bg));
            let dir = t
                .parent(m)
                .map_or_else(String::new, |p| format!("~/{}", relative_path(t, p, t.root())));
            ui::put(
                buf,
                x + 2,
                y,
                &text::truncate_middle(&dir, (w - 2) as usize),
                w - 2,
                Ink::new(th.faint, th.bg),
            );
        }
    }
}

/// A treemap of the space each group wastes; the chosen group lit.
fn map(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    let t = &app.demo.tree;
    let groups: Vec<usize> = in_scope(app)
        .into_iter()
        .filter(|&gi| app.dupe_report.groups[gi].reclaimable > 0)
        .collect();
    app.dupes.cursor = app.dupes.cursor.min(groups.len().saturating_sub(1));
    let weights: Vec<f64> = groups
        .iter()
        .map(|&gi| app.dupe_report.groups[gi].reclaimable as f64)
        .collect();
    let mut rects = Vec::new();
    let area = FRect {
        x0: r.x as f64,
        y0: r.y as f64 * 2.0,
        x1: r.right() as f64,
        y1: r.bottom() as f64 * 2.0,
    };
    tss_layout::split::squarify(&weights, area, 1.05, PHI, &mut rects);
    for (i, (&gi, f)) in groups.iter().zip(rects.iter()).enumerate() {
        let g = &app.dupe_report.groups[gi];
        let (x0, x1) = (f.x0.round() as u16, f.x1.round() as u16);
        let (y0, y1) = ((f.y0 / 2.0).round() as u16, (f.y1 / 2.0).round() as u16);
        if x1 <= x0 + 1 || y1 <= y0 {
            continue;
        }
        let rect = Rect::new(x0, y0, x1 - x0 - 1, (y1 - y0).max(1));
        let sel = i == app.dupes.cursor;
        let mut colour = group_colour(app, g);
        if !sel {
            colour = colour.lerp(th.bg, 0.45);
        }
        ui::fill(buf, rect, colour);
        if rect.width >= 6 {
            let ink = th.text_on(colour);
            let name = text::sanitize(t.name(g.members[g.original]));
            let w = rect.width - 2;
            ui::put(
                buf,
                rect.x + 1,
                rect.y,
                &text::truncate_middle(&name, w as usize),
                w,
                Ink::new(ink, colour).bold(),
            );
            if rect.height >= 2 {
                let s = format!("{} · ×{}", text::size(g.reclaimable), g.members.len());
                ui::put(
                    buf,
                    rect.x + 1,
                    rect.y + 1,
                    &s,
                    w,
                    Ink::new(ink.mix(colour, 0.3), colour),
                );
            }
        }
    }
}

/// Folders holding copies of another folder's files, by space wasted.
fn folder_pairs(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    let t = &app.demo.tree;
    let list = pairs(app);
    let max = list.first().map_or(1, |p| p.bytes).max(1);
    let h = (r.height / 2) as usize;
    let cur = app.dupes.cursor;
    let first = cur.saturating_sub(h.saturating_sub(1));
    for (i, p) in list.iter().enumerate().skip(first).take(h) {
        let y = r.y + 2 * (i - first) as u16;
        let sel = i == cur;
        let bg = if sel { th.chrome_hi } else { th.bg };
        ui::fill(buf, Rect::new(r.x, y, r.width, 2), bg);
        if sel {
            ui::put(buf, r.x, y, "▌", 1, Ink::new(th.accent, bg));
            ui::put(buf, r.x, y + 1, "▌", 1, Ink::new(th.accent, bg));
        }
        let x = ui::put(
            buf,
            r.x + 2,
            y,
            &format!("{:>9}", text::size(p.bytes)),
            9,
            Ink::new(th.text, bg).bold(),
        );
        ui::bar(
            buf,
            x + 2,
            y,
            14,
            p.bytes as f64 / max as f64,
            th.accent,
            th.panel.mix(bg, 0.3),
        );
        let x = x + 18;
        let keep = format!("~/{}", relative_path(t, p.keep, t.root()));
        let copy = format!("~/{}", relative_path(t, p.copy, t.root()));
        let w = r.right().saturating_sub(x + 2);
        let kx = ui::put(buf, x, y, "★ ", 2, Ink::new(th.accent, bg));
        ui::put(
            buf,
            kx,
            y,
            &text::truncate_middle(&keep, w as usize - 2),
            w - 2,
            Ink::new(th.text, bg),
        );
        let cx = ui::put(buf, x, y + 1, "⇄ ", 2, Ink::new(th.dim, bg));
        ui::put(
            buf,
            cx,
            y + 1,
            &text::truncate_middle(&copy, w as usize - 2),
            w - 2,
            Ink::new(th.dim, bg),
        );
        let files = format!("{} file{}", p.files, if p.files == 1 { "" } else { "s" });
        ui::put(buf, r.x + 2, y + 1, &format!("{files:>9}"), 9, Ink::new(th.faint, bg));
    }
}
