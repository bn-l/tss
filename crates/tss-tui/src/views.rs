//! Drawing: the frame (tab bar, breadcrumb, status bar), the Tree and ncdu
//! tabs and their split, the info panel and the overlays.

use std::collections::HashSet;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_model::{FileClass, Flags, NodeId, TreeRead};

use crate::app::{App, Graph, Overlay, Pane, SortBy, Tab};
use crate::text;
use crate::treemap::PaintCtx;
use crate::ui::{self, Ink};

pub use crate::views_tabs::{dupes_key, smart_key, smart_preselect};

/// Draws the whole screen.
pub fn render(app: &mut App, buf: &mut Buffer, area: Rect) {
    app.frames += 1;
    app.dirty = false;
    let th = app.theme.clone();
    ui::fill(buf, area, th.bg);
    if area.height < 6 || area.width < 30 {
        ui::put(buf, 0, 0, "tss: window too small", area.width, Ink::new(th.text, th.bg));
        return;
    }
    tab_bar(app, buf, Rect::new(area.x, area.y, area.width, 1));
    breadcrumb(app, buf, Rect::new(area.x, area.y + 1, area.width, 1));
    status_bar(app, buf, Rect::new(area.x, area.bottom() - 1, area.width, 1));
    let mut body = Rect::new(area.x, area.y + 2, area.width, area.height - 3);
    app.regions.map = None;
    app.regions.list = None;
    app.regions.rows = None;
    if app.info && body.width > 80 {
        let w = 44.min(body.width / 3);
        let panel = Rect::new(body.right() - w, body.y, w, body.height);
        body.width -= w;
        info_panel(app, buf, panel);
    }
    let fits_side = body.width >= 180;
    let fits_stack = body.height >= 60;
    app.split_fits = fits_side || fits_stack;
    match app.tab {
        Tab::Tree | Tab::Ncdu if app.split && app.split_fits => {
            if fits_side {
                let lw = (body.width as f32 * 0.38) as u16;
                let lw = lw.clamp(64, 96);
                let map = Rect::new(body.x, body.y, body.width - lw - 1, body.height);
                let sep = Rect::new(map.right(), body.y, 1, body.height);
                let list = Rect::new(sep.right(), body.y, lw, body.height);
                draw_map(app, buf, map);
                separator(app, buf, sep, true);
                draw_list(app, buf, list);
            } else {
                let lh = (body.height as f32 * 0.42) as u16;
                let map = Rect::new(body.x, body.y, body.width, body.height - lh - 1);
                let sep = Rect::new(body.x, map.bottom(), body.width, 1);
                let list = Rect::new(body.x, sep.bottom(), body.width, lh);
                draw_map(app, buf, map);
                separator(app, buf, sep, false);
                draw_list(app, buf, list);
            }
        }
        Tab::Tree => draw_map(app, buf, body),
        Tab::Ncdu => draw_list(app, buf, body),
        Tab::Smart => crate::views_tabs::draw_smart(app, buf, body),
        Tab::Dupes => crate::views_tabs::draw_dupes(app, buf, body),
    }
    match app.overlay.clone() {
        Some(Overlay::Help) => help(app, buf, area),
        Some(Overlay::Confirm { nodes, bytes }) => confirm(app, buf, area, nodes.len(), bytes),
        None => {}
    }
}

fn separator(app: &App, buf: &mut Buffer, r: Rect, vertical: bool) {
    let th = &app.theme;
    let ink = Ink::new(th.chrome_hi, th.bg);
    for y in r.top()..r.bottom() {
        for x in r.left()..r.right() {
            ui::put(buf, x, y, if vertical { "│" } else { "─" }, 1, ink);
        }
    }
}

fn tab_bar(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    ui::fill(buf, r, th.chrome);
    let mut x = r.x;
    x = ui::put(buf, x, r.y, " ◆ tss ", 8, Ink::new(th.accent, th.chrome).bold());
    app.regions.tabs.clear();
    let split = app.split && app.split_fits && matches!(app.tab, Tab::Tree | Tab::Ncdu);
    for (i, &tab) in Tab::ALL.iter().enumerate() {
        let active = tab == app.tab || (split && matches!(tab, Tab::Tree | Tab::Ncdu));
        let badge = match tab {
            Tab::Smart => smart_badge(app),
            Tab::Dupes => dupe_badge(app),
            _ => String::new(),
        };
        let label = if badge.is_empty() {
            format!(" {} {} ", i + 1, tab.label())
        } else {
            format!(" {} {}  {} ", i + 1, tab.label(), badge)
        };
        let (fg, bg) = if active {
            (th.accent_text, th.accent)
        } else {
            (th.dim, th.chrome_hi)
        };
        let start = x + 1;
        let end = ui::put(
            buf,
            start,
            r.y,
            &label,
            r.right().saturating_sub(start),
            Ink::new(fg, bg).bold(),
        );
        app.regions.tabs.push((start, end, tab));
        x = end;
    }
    let mode = format!(
        "{} · {} · colour by {}{} ",
        app.size_mode().label(),
        match app.opts.map.algorithm {
            tss_layout::Algorithm::Squarified => "squarified",
            tss_layout::Algorithm::SpaceMonger => "SpaceMonger",
        },
        app.opts.color_by.label(),
        if split { " · 1+2" } else { "" }
    );
    if x as usize + text::width(&mode) + 2 < r.right() as usize {
        ui::put_right(buf, r.right(), r.y, &mode, Ink::new(th.faint, th.chrome));
    }
}

fn smart_badge(app: &App) -> String {
    let t = &app.demo.tree;
    let total: u64 = app
        .smart_report
        .matches
        .iter()
        .filter(|m| m.safety < tss_model::analysis::Safety::Protected && t.is_within(m.node, app.cwd))
        .map(|m| t.disk(m.node))
        .sum();
    if total == 0 { String::new() } else { text::size(total) }
}

fn dupe_badge(app: &App) -> String {
    use tss_model::analysis::DupeProgress;
    let d = &app.dupe_report;
    match d.progress {
        DupeProgress::WaitingForScan | DupeProgress::Hashing { .. } if d.range.1 > 0 => {
            format!("≤ {}", text::size(d.range.1))
        }
        DupeProgress::Done { .. } if d.range.0 > 0 => text::size(d.range.0),
        _ => String::new(),
    }
}

fn breadcrumb(app: &App, buf: &mut Buffer, r: Rect) {
    let th = &app.theme;
    let t = &app.demo.tree;
    ui::fill(buf, r, th.bg);
    let path = t.path_ids(app.cwd);
    let mut x = r.x + 1;
    for (i, &id) in path.iter().enumerate() {
        let last = i + 1 == path.len();
        let name = text::sanitize(t.name(id));
        let ink = if last {
            Ink::new(th.text, th.bg).bold()
        } else {
            Ink::new(th.dim, th.bg)
        };
        x = ui::put(buf, x, r.y, &name, r.right().saturating_sub(x + 40), ink);
        if !last {
            x = ui::put(buf, x, r.y, " › ", 3, Ink::new(th.faint, th.bg));
        }
    }
    let mode = app.size_mode();
    let here = t.size(app.cwd, mode);
    let root = t.size(t.root(), mode).max(1);
    let mut right = format!("{} · {} items", text::size(here), text::count(t.items(app.cwd)));
    if app.cwd != t.root() {
        right = format!(
            "{} of {} · {:.1}% · {} items",
            text::size(here),
            text::size(root),
            100.0 * here as f64 / root as f64,
            text::count(t.items(app.cwd))
        );
    }
    if t.flags(app.cwd).contains(Flags::ERROR_BELOW) {
        right = format!("≥ {right}");
    }
    ui::put_right(buf, r.right() - 1, r.y, &right, Ink::new(th.dim, th.bg));
}

fn status_bar(app: &App, buf: &mut Buffer, r: Rect) {
    let th = &app.theme;
    ui::fill(buf, r, th.chrome);
    let t = &app.demo.tree;
    let mut x = r.x + 1;
    if app.scanning() {
        let s = format!(
            "⟳ scanning {:.0}% · {}/s · {} items",
            app.demo.tree.progress() * 100.0,
            text::count(app.demo.rate() as u64),
            text::count(app.demo.tree.revealed() as u64)
        );
        x = ui::put(buf, x, r.y, &s, r.width / 2, Ink::new(th.warn, th.chrome).bold());
    } else {
        let s = format!("✓ {} items", text::count(t.items(t.root())));
        x = ui::put(buf, x, r.y, &s, r.width / 2, Ink::new(th.good, th.chrome));
    }
    if app.demo.hashing() {
        x = ui::put(buf, x, r.y, " · hashing duplicates", 22, Ink::new(th.dim, th.chrome));
    }
    if t.flags(t.root()).contains(Flags::ERROR_BELOW) {
        x = ui::put(buf, x, r.y, "  ! 1 unreadable", 16, Ink::new(th.error, th.chrome));
    }
    if let Some(msg) = app.status() {
        x = ui::put(
            buf,
            x + 2,
            r.y,
            msg,
            r.right().saturating_sub(x + 2),
            Ink::new(th.accent, th.chrome),
        );
    }
    let hints = match (app.tab, app.active_pane()) {
        (_, Some(Pane::Map)) => "↵ zoom  ⌫ up  ␣ expand  c colour  L layout  | split  ? help",
        (_, Some(Pane::List)) => "↵ open  ← up  s/n/C/M sort  F largest  | split  ? help",
        (Tab::Smart, _) => "␣ tick  S suggest  X untick  s levels  g goal  ↵ show  ? help",
        (Tab::Dupes, _) => "↵ expand  R reference  ? help",
        _ => "? help",
    };
    if x as usize + text::width(hints) + 4 < r.right() as usize {
        ui::put_right(buf, r.right() - 1, r.y, hints, Ink::new(th.faint, th.chrome));
    }
}

fn draw_map(app: &mut App, buf: &mut Buffer, r: Rect) {
    if r.width < 4 || r.height < 2 {
        return;
    }
    app.regions.map = Some(r);
    let forced = app.forced_open();
    let (smart, dupes) = app.colour_maps();
    let lit = HashSet::new();
    let focused = app.active_pane() == Some(Pane::Map);
    app.map.update(
        &app.demo.tree,
        app.cwd,
        r,
        app.opts.map,
        &forced,
        app.now,
        app.scanning(),
        app.opts.motion,
    );
    let ctx = PaintCtx {
        theme: &app.theme,
        selected: app.selected,
        hover: app.hover,
        color_by: app.opts.color_by,
        now: app.now,
        epoch_now: tss_demo::DEMO_NOW,
        size_mode: app.opts.map.size_mode,
        smart: &smart,
        dupes: &dupes,
        lit: &lit,
        focused,
    };
    app.map.render(buf, &app.demo.tree, &ctx);
}

/// Rows of the ncdu list: the current folder's children, or its largest files.
pub fn list_rows(app: &App) -> Vec<NodeId> {
    let t = &app.demo.tree;
    let mode = app.size_mode();
    if app.list.largest {
        let mut files = Vec::new();
        let mut stack = vec![app.cwd];
        while let Some(d) = stack.pop() {
            for &c in t.children(d) {
                if t.is_dir(c) {
                    stack.push(c);
                } else {
                    files.push(c);
                }
            }
        }
        files.sort_by_key(|&f| std::cmp::Reverse(t.size(f, mode)));
        files.truncate(1000);
        return files;
    }
    let mut rows: Vec<NodeId> = t.children(app.cwd).to_vec();
    let l = &app.list;
    rows.sort_by(|&a, &b| {
        let o = match l.sort {
            SortBy::Size => t.size(b, mode).cmp(&t.size(a, mode)),
            SortBy::Name => t.name(a).cmp(t.name(b)),
            SortBy::Count => t.items(b).cmp(&t.items(a)),
            SortBy::Mtime => t.mtime(b).cmp(&t.mtime(a)),
        };
        let o = if l.reverse { o.reverse() } else { o };
        let o = o.then(t.name(a).cmp(t.name(b)));
        if l.dirs_first {
            t.is_dir(b).cmp(&t.is_dir(a)).then(o)
        } else {
            o
        }
    });
    rows
}

fn draw_list(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    ui::fill(buf, r, th.bg);
    if r.height < 4 || r.width < 30 {
        return;
    }
    let rows = list_rows(app);
    let t = &app.demo.tree;
    let mode = app.size_mode();
    let focused = app.active_pane() == Some(Pane::List);
    let cur = if app.list.largest {
        app.selected.and_then(|s| rows.iter().position(|&x| x == s))
    } else {
        app.list_selection().and_then(|s| rows.iter().position(|&x| x == s))
    };
    let cur = cur.unwrap_or(0).min(rows.len().saturating_sub(1));
    app.list.cursor = cur;
    let body_h = (r.height - 2) as usize;
    if cur < app.list.scroll {
        app.list.scroll = cur;
    } else if cur >= app.list.scroll + body_h {
        app.list.scroll = cur + 1 - body_h;
    }
    let scroll = app.list.scroll;
    let max = rows.first().map_or(1, |&n| t.size(n, mode)).max(1);
    let parent_total = t.size(app.cwd, mode).max(1);
    let show_bar = app.list.graph != Graph::Percent;
    let show_pct = app.list.graph != Graph::Bar;
    // Column header.
    let mut hx = r.x + 2;
    let head = Ink::new(th.faint, th.bg);
    hx = ui::put(buf, hx, r.y, &format!("{:>10}", "Size"), 10, head) + 1;
    if show_bar {
        hx = ui::put(buf, hx, r.y, "Graph", 18, head) + 13;
    }
    if show_pct {
        hx = ui::put(buf, hx, r.y, &format!("{:>6}", "%"), 6, head) + 1;
    }
    if app.list.show_count {
        hx = ui::put(buf, hx, r.y, &format!("{:>9}", "Items"), 9, head) + 1;
    }
    if app.list.show_mtime {
        hx = ui::put(buf, hx, r.y, &format!("{:>11}", "Modified"), 11, head) + 1;
    }
    let title = if app.list.largest {
        "Largest files below here"
    } else {
        "Name"
    };
    ui::put(buf, hx + 2, r.y, title, r.right().saturating_sub(hx + 2), head);
    app.regions.list = Some((Rect::new(r.x, r.y + 1, r.width, body_h as u16), scroll));
    for (i, &n) in rows.iter().enumerate().skip(scroll).take(body_h) {
        let y = r.y + 1 + (i - scroll) as u16;
        let sel = i == cur;
        let bg = if sel { th.chrome_hi } else { th.bg };
        ui::fill(buf, Rect::new(r.x, y, r.width, 1), bg);
        if sel {
            let mark = if focused { th.accent } else { th.faint };
            ui::put(buf, r.x, y, "▌", 1, Ink::new(mark, bg));
        }
        let size = t.size(n, mode);
        let mut x = r.x + 2;
        x = ui::put(
            buf,
            x,
            y,
            &format!("{:>10}", text::size(size)),
            10,
            Ink::new(th.text, bg),
        ) + 1;
        // Folders take the colour of what fills them, as on the map.
        let class = match t.class(n) {
            FileClass::Folder => crate::treemap::dominant_class(t, n, mode).unwrap_or(FileClass::Folder),
            c => c,
        };
        let fill = th.class_lch(class).to_rgb();
        if show_bar {
            ui::bar(buf, x, y, 16, size as f64 / max as f64, fill, th.panel.mix(bg, 0.3));
            x += 17;
        }
        if show_pct {
            let pct = 100.0 * size as f64 / parent_total as f64;
            x = ui::put(buf, x, y, &format!("{pct:>5.1}%"), 6, Ink::new(th.dim, bg)) + 1;
        }
        if app.list.show_count {
            x = ui::put(
                buf,
                x,
                y,
                &format!("{:>9}", text::count(t.items(n))),
                9,
                Ink::new(th.dim, bg),
            ) + 1;
        }
        if app.list.show_mtime {
            let days = (tss_demo::DEMO_NOW - t.mtime(n)) / 86_400;
            x = ui::put(buf, x, y, &format!("{:>11}", text::age(days)), 11, Ink::new(th.dim, bg)) + 1;
        }
        let f = t.flags(n);
        let flag = if f.contains(Flags::UNREADABLE) {
            ("!", th.error)
        } else if f.contains(Flags::ERROR_BELOW) {
            (".", th.error)
        } else if f.contains(Flags::FOLDED) {
            ("~", th.warn)
        } else if f.contains(Flags::HARDLINK) {
            ("H", th.dim)
        } else if t.is_dir(n) && t.children(n).is_empty() && !f.contains(Flags::SCANNING) {
            ("e", th.dim)
        } else {
            (" ", th.dim)
        };
        x = ui::put(buf, x, y, flag.0, 1, Ink::new(flag.1, bg)) + 1;
        let mut name = if app.list.largest {
            relative_path(t, n, app.cwd)
        } else {
            text::sanitize(t.name(n))
        };
        if t.is_dir(n) {
            name.push('/');
        }
        let ink = if t.is_dir(n) {
            Ink::new(th.text, bg).bold()
        } else {
            Ink::new(th.text, bg)
        };
        let room = r.right().saturating_sub(x + 1);
        let name = text::truncate_middle(&name, room as usize);
        ui::put(buf, x, y, &name, room, ink);
        if f.contains(Flags::SCANNING) && t.is_dir(n) {
            let spin = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"][((app.now * 12.0) as usize) % 10];
            ui::put(buf, r.right() - 2, y, spin, 1, Ink::new(th.warn, bg));
        }
    }
    // Footer, as in ncdu.
    let fy = r.bottom() - 1;
    ui::fill(buf, Rect::new(r.x, fy, r.width, 1), th.panel);
    let foot = format!(
        " Total disk usage: {}   Apparent size: {}   Items: {}",
        text::size(t.disk(app.cwd)),
        text::size(t.apparent(app.cwd)),
        text::count(t.items(app.cwd))
    );
    ui::put(buf, r.x, fy, &foot, r.width, Ink::new(th.dim, th.panel));
}

/// `a/b/c` from `top` down to `n`.
pub fn relative_path<T: TreeRead>(t: &T, n: NodeId, top: NodeId) -> String {
    let ids = t.path_ids(n);
    let start = ids.iter().position(|&x| x == top).map_or(0, |i| i + 1);
    ids[start..]
        .iter()
        .map(|&x| text::sanitize(t.name(x)))
        .collect::<Vec<_>>()
        .join("/")
}

pub fn list_key(app: &mut App, k: KeyEvent) {
    let rows = list_rows(app);
    if rows.is_empty()
        && !matches!(
            k.code,
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace | KeyCode::Char('<')
        )
    {
        return;
    }
    let cur = app.list.cursor.min(rows.len().saturating_sub(1));
    let select = |app: &mut App, i: usize| {
        if let Some(&n) = rows.get(i) {
            app.selected = Some(n);
        }
    };
    match k.code {
        KeyCode::Down | KeyCode::Char('j') => select(app, (cur + 1).min(rows.len() - 1)),
        KeyCode::Up | KeyCode::Char('k') => select(app, cur.saturating_sub(1)),
        KeyCode::PageDown => select(app, (cur + 20).min(rows.len() - 1)),
        KeyCode::PageUp => select(app, cur.saturating_sub(20)),
        KeyCode::Home => select(app, 0),
        KeyCode::End => select(app, rows.len() - 1),
        KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter => {
            if let Some(&n) = rows.get(cur) {
                if app.demo.tree.is_dir(n) {
                    app.zoom_in(n);
                } else if app.list.largest
                    && let Some(p) = app.demo.tree.parent(n)
                {
                    app.list.largest = false;
                    app.set_cwd(p, Some(n));
                }
            }
        }
        KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace | KeyCode::Char('<') => app.zoom_out(),
        KeyCode::Char('s') => sort(app, SortBy::Size),
        KeyCode::Char('n') => sort(app, SortBy::Name),
        KeyCode::Char('C') => sort(app, SortBy::Count),
        KeyCode::Char('M') => sort(app, SortBy::Mtime),
        KeyCode::Char('t') => app.list.dirs_first = !app.list.dirs_first,
        KeyCode::Char('c') => app.list.show_count = !app.list.show_count,
        KeyCode::Char('m') => app.list.show_mtime = !app.list.show_mtime,
        KeyCode::Char('g') => {
            app.list.graph = match app.list.graph {
                Graph::Both => Graph::Bar,
                Graph::Bar => Graph::Percent,
                Graph::Percent => Graph::Both,
            }
        }
        KeyCode::Char('F') => {
            app.list.largest = !app.list.largest;
            app.list.scroll = 0;
            let what = if app.list.largest {
                "largest files below here"
            } else {
                "folder contents"
            };
            app.say(format!("showing {what}"));
        }
        KeyCode::Char('d') => {
            if let Some(&n) = rows.get(cur) {
                app.confirm_delete(vec![n]);
            }
        }
        KeyCode::Char('e') => app.say("hidden files are always shown in the demo"),
        KeyCode::Char('b') => app.say("shell: not in demo mode"),
        KeyCode::Char('r') => app.say("rescan: not in demo mode"),
        _ => {}
    }
}

fn sort(app: &mut App, by: SortBy) {
    if app.list.sort == by {
        app.list.reverse = !app.list.reverse;
    } else {
        app.list.sort = by;
        app.list.reverse = false;
    }
}

pub fn list_click(app: &mut App, i: usize, double: bool) {
    let rows = list_rows(app);
    if let Some(&n) = rows.get(i) {
        app.selected = Some(n);
        if double && app.demo.tree.is_dir(n) {
            app.zoom_in(n);
        }
    }
}

fn info_panel(app: &App, buf: &mut Buffer, r: Rect) {
    let th = &app.theme;
    let t = &app.demo.tree;
    let n = app.selected.unwrap_or(app.cwd);
    ui::panel(
        buf,
        r,
        "Info",
        th.chrome_hi,
        th.panel,
        Ink::new(th.text, th.panel).bold(),
    );
    let x = r.x + 2;
    let w = r.width.saturating_sub(4);
    let mut y = r.y + 1;
    let mut line = |label: &str, value: String, ink: Ink, y: &mut u16| {
        if *y + 1 >= r.bottom() {
            return;
        }
        let lx = ui::put(buf, x, *y, label, w, Ink::new(th.faint, th.panel));
        ui::put(buf, lx, *y, &value, w.saturating_sub(lx - x), ink);
        *y += 1;
    };
    let name = text::sanitize(t.name(n));
    line(
        "",
        text::truncate_middle(&name, w as usize),
        Ink::new(th.text, th.panel).bold(),
        &mut y,
    );
    let path = format!("~/{}", relative_path(t, n, t.root()));
    line(
        "",
        text::truncate_middle(&path, w as usize),
        Ink::new(th.dim, th.panel),
        &mut y,
    );
    y += 1;
    let normal = Ink::new(th.text, th.panel);
    line("Disk usage     ", text::size(t.disk(n)), normal, &mut y);
    line("Apparent size  ", text::size(t.apparent(n)), normal, &mut y);
    if t.is_dir(n) {
        line("Items          ", text::count(t.items(n)), normal, &mut y);
    }
    let days = (tss_demo::DEMO_NOW - t.mtime(n)) / 86_400;
    line(
        if t.is_dir(n) {
            "Newest change  "
        } else {
            "Modified       "
        },
        text::age(days),
        normal,
        &mut y,
    );
    line("Type           ", t.class(n).label().to_string(), normal, &mut y);
    let f = t.flags(n);
    let notes: [(Flags, &str); 7] = [
        (Flags::UNREADABLE, "could not be read: permission denied"),
        (Flags::ERROR_BELOW, "something below could not be read"),
        (Flags::HARDLINK, "hard-linked: counted once"),
        (Flags::COMPRESSED, "stored compressed: uses less disk"),
        (Flags::DATALESS, "in iCloud only: uses no disk here"),
        (Flags::FOLDED, "folded by the memory limit: open to rescan"),
        (Flags::SCANNING, "still being scanned"),
    ];
    let mut first = true;
    for (flag, note) in notes {
        if f.contains(flag) {
            if first {
                y += 1;
                first = false;
            }
            let ink = if matches!(flag, Flags::UNREADABLE | Flags::ERROR_BELOW) {
                Ink::new(th.error, th.panel)
            } else {
                Ink::new(th.warn, th.panel)
            };
            line("• ", note.to_string(), ink, &mut y);
        }
    }
    if t.is_dir(n) && y + 4 < r.bottom() {
        y += 1;
        ui::put(buf, x, y, "By type", w, Ink::new(th.faint, th.panel));
        y += 1;
        let mut by: Vec<(FileClass, u64)> = FileClass::FILES.iter().map(|&c| (c, 0)).collect();
        let mut stack = vec![n];
        let mut seen = 0usize;
        while let Some(d) = stack.pop() {
            for &c in t.children(d) {
                seen += 1;
                if seen > 200_000 {
                    break;
                }
                if t.is_dir(c) {
                    stack.push(c);
                } else if let Some(e) = by.iter_mut().find(|e| e.0 == t.class(c)) {
                    e.1 += t.disk(c);
                }
            }
        }
        by.sort_by_key(|e| std::cmp::Reverse(e.1));
        let total: u64 = by.iter().map(|e| e.1).sum::<u64>().max(1);
        for (c, b) in by.into_iter().filter(|e| e.1 > 0).take(8) {
            if y + 1 >= r.bottom() {
                break;
            }
            let lx = ui::put(buf, x, y, &format!("{:<10}", c.label()), 10, Ink::new(th.dim, th.panel));
            let bw = w.saturating_sub(22).min(16);
            ui::bar(buf, lx, y, bw, b as f64 / total as f64, th.class_lch(c).to_rgb(), th.bg);
            ui::put(
                buf,
                lx + bw + 1,
                y,
                &format!("{:>9}", text::size(b)),
                10,
                Ink::new(th.text, th.panel),
            );
            y += 1;
        }
    }
}

fn help(app: &App, buf: &mut Buffer, area: Rect) {
    let th = &app.theme;
    let lines: &[(&str, &str)] = &[
        ("1 2 3 4", "Tree · ncdu · Smart · Duplicates"),
        ("Tab", "next tab"),
        ("|", "Tree and ncdu side by side (when it fits)"),
        ("i", "info panel"),
        ("a", "disk usage ↔ apparent size"),
        ("T", "light ↔ dark theme"),
        ("", ""),
        ("Tree", ""),
        ("arrows hjkl", "move to the next tile on screen"),
        ("↵ / double-click", "zoom into a folder"),
        ("⌫ u / right-click", "zoom out"),
        ("[ ]", "back · forward"),
        ("g", "to the top"),
        ("space", "show more of a folder in place"),
        ("+ -", "detail level"),
        ("c", "colour by type · age · depth · smart · duplicates"),
        ("L", "squarified ↔ SpaceMonger layout"),
        ("d", "delete (demo: in memory only)"),
        ("", ""),
        ("ncdu", ""),
        ("j k ↵ ←", "move · open · up"),
        ("s n C M", "sort by size · name · count · time"),
        ("g c m t", "graph · counts · times · folders first"),
        ("F", "largest files below here"),
        ("", ""),
        ("Smart", ""),
        ("space S X", "tick · tick suggestions · untick all"),
        ("s g", "which levels · goal mode"),
        ("", ""),
        ("q", "quit"),
    ];
    let w = 80.min(area.width.saturating_sub(4));
    let h = (lines.len() as u16 + 4).min(area.height.saturating_sub(2));
    let r = Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h);
    ui::panel(
        buf,
        r,
        "Keys",
        th.accent,
        th.panel,
        Ink::new(th.accent, th.panel).bold(),
    );
    for (i, (k, v)) in lines.iter().enumerate() {
        let y = r.y + 2 + i as u16;
        if y + 1 >= r.bottom() {
            break;
        }
        if v.is_empty() && !k.is_empty() {
            ui::put(buf, r.x + 3, y, k, w - 6, Ink::new(th.text, th.panel).bold());
            continue;
        }
        ui::put(buf, r.x + 3, y, k, 20, Ink::new(th.accent, th.panel));
        ui::put(buf, r.x + 24, y, v, w.saturating_sub(27), Ink::new(th.dim, th.panel));
    }
}

fn confirm(app: &App, buf: &mut Buffer, area: Rect, n: usize, bytes: u64) {
    let th = &app.theme;
    let w = 54.min(area.width.saturating_sub(4));
    let h = 7;
    let r = Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h);
    ui::panel(
        buf,
        r,
        "Move to Trash",
        th.warn,
        th.panel,
        Ink::new(th.warn, th.panel).bold(),
    );
    let s = format!(
        "Move {n} item{} ({}) to the Trash?",
        if n == 1 { "" } else { "s" },
        text::size(bytes)
    );
    ui::put(buf, r.x + 3, r.y + 2, &s, w - 6, Ink::new(th.text, th.panel).bold());
    ui::put(
        buf,
        r.x + 3,
        r.y + 3,
        "Demo mode: this only changes memory.",
        w - 6,
        Ink::new(th.dim, th.panel),
    );
    let x = ui::put(
        buf,
        r.x + 3,
        r.y + 5,
        " y ",
        3,
        Ink::new(th.accent_text, th.accent).bold(),
    );
    let x = ui::put(buf, x, r.y + 5, " move  ", 7, Ink::new(th.dim, th.panel));
    let x = ui::put(buf, x, r.y + 5, " n ", 3, Ink::new(th.text, th.chrome_hi).bold());
    ui::put(buf, x, r.y + 5, " keep", 5, Ink::new(th.dim, th.panel));
}
