//! Drawing: the frame (tab bar, breadcrumb, status bar), the Tree and ncdu
//! tabs, the info panel and the overlays.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_model::{FileClass, Flags, NodeId, TreeRead};

use crate::app::{App, Graph, Overlay, SortBy, Tab};
use crate::color::Rgb;
use crate::text;
use crate::theme::{Badges, Bars, Small, Theme};
use crate::treemap::PaintCtx;
use crate::ui::{self, Ink};

pub use crate::views_tabs::{dupes_key, smart_key, smart_preselect};

/// Draws the whole screen.
pub fn render(app: &mut App, buf: &mut Buffer, area: Rect) {
    draw_screen(app, buf, area);
    if app.theme.ansi_on() {
        crate::ansi::quantise(buf, area, app.theme.ansi == crate::theme::Ansi16::Mono);
    }
}

fn draw_screen(app: &mut App, buf: &mut Buffer, area: Rect) {
    app.frames += 1;
    // Until the dialog is drawn again, it can't be answered.
    app.regions.dialog = None;
    app.dirty = false;
    let th = app.theme.clone();
    ui::fill(buf, area, th.bg);
    if area.height < 6 || area.width < 30 {
        ui::put(buf, 0, 0, "tss: window too small", area.width, Ink::new(th.text, th.bg));
        return;
    }
    app.regions.map = None;
    app.regions.list = None;
    app.regions.rows = None;
    if app.opts.bare {
        // Only the tab's own content, for studies that compare one part.
        match app.tab {
            Tab::Tree => draw_map(app, buf, area),
            Tab::Ncdu => draw_list(app, buf, area),
            Tab::Smart => crate::views_tabs::draw_smart(app, buf, area),
            Tab::Dupes => crate::views_tabs::draw_dupes(app, buf, area),
        }
        return;
    }
    let below = app.theme.style.badges == Badges::Below;
    let top = if below { 3 } else { 2 };
    breadcrumb(app, buf, Rect::new(area.x, area.y + top - 1, area.width, 1));
    tab_bar(app, buf, Rect::new(area.x, area.y, area.width, 1));
    if below {
        badge_row(app, buf, Rect::new(area.x, area.y + 1, area.width, 1));
    }
    status_bar(app, buf, Rect::new(area.x, area.bottom() - 1, area.width, 1));
    let mut body = Rect::new(area.x, area.y + top, area.width, area.height.saturating_sub(top + 1));
    if app.info && body.width > 80 {
        let w = 44.min(body.width / 3);
        let panel = Rect::new(body.right() - w, body.y, w, body.height);
        body.width -= w;
        info_panel(app, buf, panel);
    }
    match app.tab {
        Tab::Tree => draw_map(app, buf, body),
        Tab::Ncdu => draw_list(app, buf, body),
        Tab::Smart => crate::views_tabs::draw_smart(app, buf, body),
        Tab::Dupes => crate::views_tabs::draw_dupes(app, buf, body),
    }
    // Every overlay dims the tab behind it, so it stands forward; only the
    // drawers studied without dimming are left as they were.
    let drawer = matches!(app.overlay, Some(Overlay::Filter { .. }))
        || matches!(app.overlay, Some(Overlay::Settings { .. }))
            && app.opts.shown.settings == crate::settings::View::Drawer;
    if app.overlay.is_some() && !(drawer && !app.opts.shown.drawer.dim) {
        let tab = Rect::new(area.x, area.y + 1, area.width, area.height.saturating_sub(2));
        crate::panes::dim(buf, tab, th.bg, 0.5);
    }
    match app.overlay.clone() {
        Some(Overlay::Help { scroll }) => help(app, buf, area, scroll),
        Some(Overlay::Confirm { nodes, bytes }) => app.regions.dialog = confirm(app, buf, area, nodes.len(), bytes),
        Some(Overlay::Settings { row, filter }) => crate::settings::draw(app, buf, area, row, &filter),
        Some(Overlay::Errors { row }) => crate::errors::draw(app, buf, area, row),
        Some(Overlay::Filter { row }) => crate::filter::draw(app, buf, area, row),
        None => {}
    }
}

fn tab_bar(app: &mut App, buf: &mut Buffer, r: Rect) {
    use crate::theme::Tabs;
    let th = app.theme.clone();
    let style = th.style.tabs;
    let bar_bg = match style {
        Tabs::Filled => th.chrome,
        _ => th.bg,
    };
    ui::fill(buf, r, bar_bg);
    let mut x = r.x;
    x = match style {
        Tabs::Slash => ui::put(buf, x, r.y, " tss ", 5, Ink::new(th.text, bar_bg).bold()),
        _ => ui::put(buf, x, r.y, " ◆ tss ", 8, Ink::new(th.accent, bar_bg).bold()),
    };
    app.regions.tabs.clear();
    for (i, &tab) in Tab::ALL.iter().enumerate() {
        let active = tab == app.tab;
        let badge = match tab {
            Tab::Smart => smart_badge(app),
            Tab::Dupes => dupe_badge(app),
            _ => String::new(),
        };
        let name = match th.style.badges {
            Badges::InTab if !badge.is_empty() => format!("{}  {}", tab.label(), badge),
            // Every tab the same width, room kept for a size, so nothing moves.
            Badges::Fixed if matches!(tab, Tab::Smart | Tab::Dupes) => format!("{:<10} {:>10}", tab.label(), badge),
            Badges::Dot if !badge.is_empty() => format!("{} •", tab.label()),
            Badges::DupesOnly if tab == Tab::Dupes && !badge.is_empty() => format!("{}  {}", tab.label(), badge),
            _ => tab.label().to_string(),
        };
        let room = |x: u16| r.right().saturating_sub(x);
        let start = x + 1;
        let end = match style {
            Tabs::Filled => {
                let (fg, bg) = if active {
                    (th.accent_text, th.accent)
                } else {
                    (th.dim, th.chrome_hi)
                };
                let label = format!(" {} {} ", i + 1, name);
                ui::put(buf, start, r.y, &label, room(start), Ink::new(fg, bg).bold())
            }
            Tabs::Slash => {
                let (slash, ink) = if active {
                    (th.accent, Ink::new(th.text, bar_bg).bold())
                } else {
                    (th.faint, Ink::new(th.dim, bar_bg))
                };
                let x = ui::put(buf, start + 1, r.y, "/ ", 2, Ink::new(slash, bar_bg));
                let x = ui::put(buf, x, r.y, &format!("{} {}", i + 1, name), room(x), ink);
                ui::put(buf, x, r.y, " /", 2, Ink::new(slash, bar_bg))
            }
            Tabs::Keycaps => {
                let cap = if active { th.accent } else { th.chrome_hi };
                let cap_ink = if active { th.accent_text } else { th.text };
                let x = ui::put(
                    buf,
                    start + 1,
                    r.y,
                    &format!(" {} ", i + 1),
                    3,
                    Ink::new(cap_ink, cap).bold(),
                );
                let ink = if active {
                    Ink::new(th.text, bar_bg).bold()
                } else {
                    Ink::new(th.dim, bar_bg)
                };
                ui::put(buf, x + 1, r.y, &name, room(x + 1), ink)
            }
            Tabs::Underline => {
                let x = ui::put(
                    buf,
                    start + 1,
                    r.y,
                    &format!("{} ", i + 1),
                    3,
                    Ink::new(th.faint, bar_bg),
                );
                let ink = if active {
                    Ink::new(th.accent, bar_bg).bold().underlined()
                } else {
                    Ink::new(th.dim, bar_bg)
                };
                ui::put(buf, x, r.y, &name, room(x), ink)
            }
        };
        app.regions.tabs.push((start, end, tab));
        x = end;
    }
    let mode = format!(
        "{} · {} ",
        app.size_mode().label(),
        match app.opts.map.algorithm {
            tss_layout::Algorithm::Squarified => "squarified",
            tss_layout::Algorithm::SpaceMonger => "SpaceMonger",
        },
    );
    if th.style.badges == Badges::BarRight {
        // The sizes at the right end of the bar, where they push nothing.
        let mut rx = r.right().saturating_sub(1);
        for (tab, badge) in [(Tab::Dupes, dupe_badge(app)), (Tab::Smart, smart_badge(app))] {
            if badge.is_empty() {
                continue;
            }
            let start = rx.saturating_sub(text::width(&badge) as u16);
            if start <= x + 2 {
                break;
            }
            ui::put(buf, start, r.y, &badge, 12, Ink::new(th.text, bar_bg).bold());
            let label = format!("{} ", tab.label());
            let ls = start.saturating_sub(text::width(&label) as u16);
            ui::put(buf, ls, r.y, &label, 12, Ink::new(th.faint, bar_bg));
            rx = ls.saturating_sub(3);
        }
    } else if x as usize + text::width(&mode) + 2 < r.right() as usize {
        ui::put_right(buf, r.right(), r.y, &mode, Ink::new(th.faint, bar_bg));
    }
}

/// The Smart and Duplicates sizes on their own row, each under its tab.
fn badge_row(app: &App, buf: &mut Buffer, r: Rect) {
    let th = &app.theme;
    ui::fill(buf, r, th.bg);
    for &(start, end, tab) in &app.regions.tabs {
        let badge = match tab {
            Tab::Smart => smart_badge(app),
            Tab::Dupes => dupe_badge(app),
            _ => continue,
        };
        if badge.is_empty() {
            continue;
        }
        let w = text::width(&badge) as u16;
        let x = start + (end.saturating_sub(start)).saturating_sub(w) / 2;
        let ink = if tab == app.tab {
            Ink::new(th.accent, th.bg).bold()
        } else {
            Ink::new(th.dim, th.bg)
        };
        ui::put(buf, x, r.y, &badge, w, ink);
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
    let x = ui::put_right(buf, r.right() - 1, r.y, &right, Ink::new(th.dim, th.bg));
    // The drawer says it all while it's open.
    let drawer = matches!(app.overlay, Some(Overlay::Filter { .. }));
    if let Some(what) = app.filter.summary().filter(|_| !drawer) {
        let what = format!("filter: {what}");
        ui::put_right(buf, x.saturating_sub(3), r.y, &what, Ink::new(th.accent, th.bg));
    }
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
        let s = format!("{} items", text::count(t.items(t.root())));
        x = ui::put(buf, x, r.y, &s, r.width / 2, Ink::new(th.dim, th.chrome));
    }
    if app.demo.hashing() {
        x = ui::put(buf, x, r.y, " · hashing duplicates", 22, Ink::new(th.dim, th.chrome));
    }
    if th.style.badges == Badges::Status {
        for (tab, badge) in [(Tab::Smart, smart_badge(app)), (Tab::Dupes, dupe_badge(app))] {
            if !badge.is_empty() {
                x = ui::put(
                    buf,
                    x,
                    r.y,
                    &format!(" · {} ", tab.label()),
                    14,
                    Ink::new(th.dim, th.chrome),
                );
                x = ui::put(buf, x, r.y, &badge, 12, Ink::new(th.text, th.chrome).bold());
            }
        }
    }
    if t.flags(t.root()).contains(Flags::ERROR_BELOW) {
        let s = format!("  ! {} unreadable", crate::errors::unreadable(t).len());
        x = ui::put(buf, x, r.y, &s, 20, Ink::new(th.error.mix(th.chrome, 0.3), th.chrome));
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
    let hints: &[(&str, &str)] = match app.tab {
        Tab::Tree => &[("↵", "zoom"), ("⌫", "up"), ("?", "help")],
        Tab::Ncdu => &[
            ("↵", "open"),
            ("←", "up"),
            ("s n C M", "sort"),
            ("F", "largest"),
            ("?", "help"),
        ],
        Tab::Smart => &[
            ("␣", "tick"),
            ("S", "suggest"),
            ("X", "untick"),
            ("s", "levels"),
            ("g", "goal"),
            ("↵", "show"),
            ("?", "help"),
        ],
        Tab::Dupes => &[("↵", "expand"), ("R", "reference"), ("?", "help")],
    };
    let chips = th.style.hints == crate::theme::Hints::Chips;
    let width: usize = hints
        .iter()
        .map(|(k, v)| text::width(k) + text::width(v) + if chips { 4 } else { 3 })
        .sum();
    if x as usize + width + 4 < r.right() as usize {
        let mut hx = r.right() - 1 - width as u16;
        for (k, v) in hints {
            if chips {
                hx = ui::put(buf, hx, r.y, &format!(" {k} "), 9, Ink::new(th.text, th.chrome_hi));
                hx = ui::put(buf, hx, r.y, &format!(" {v} "), 12, Ink::new(th.dim, th.chrome));
            } else {
                hx = ui::put(buf, hx, r.y, k, 9, Ink::new(th.dim, th.chrome));
                hx = ui::put(buf, hx, r.y, &format!(" {v}  "), 12, Ink::new(th.faint, th.chrome));
            }
        }
    }
}

fn draw_map(app: &mut App, buf: &mut Buffer, area: Rect) {
    if area.width < 4 || area.height < 2 {
        return;
    }
    // With a key, the map gives up a column on its right for it.
    let key_w = if app.theme.style.small == Small::Key {
        KEY_W.min(area.width / 3)
    } else {
        0
    };
    let r = Rect::new(area.x, area.y, area.width - key_w, area.height);
    app.regions.map = Some(r);
    let forced = app.forced_open();
    let (smart, dupes) = app.colour_maps();
    let mut settings = app.opts.map;
    settings.snap_rows = app.theme.style.snap_rows();
    settings.framed = app.theme.style.framed();
    settings.stable = app.theme.style.stable;
    settings.min_tile = app.theme.style.min_tile();
    app.map.update(
        &app.demo.tree,
        app.cwd,
        r,
        settings,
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
        lit: app.filter.lit(),
    };
    app.map.render(buf, &app.demo.tree, &ctx);
    if key_w > 0 {
        draw_key(app, buf, Rect::new(r.right(), area.y, key_w, area.height));
    }
}

/// Columns the key beside the map takes, with `Small::Key`.
const KEY_W: u16 = 34;

/// The key to the tags on tiles too small for their names: each tag with
/// the full name and size.
fn draw_key(app: &App, buf: &mut Buffer, r: Rect) {
    let th = &app.theme;
    let t = &app.demo.tree;
    ui::fill(buf, r, th.bg);
    let x = r.x + 2;
    let w = r.width.saturating_sub(3);
    ui::put(buf, x, r.y, "Too small to name", w, Ink::new(th.faint, th.bg));
    for (i, &(tag, n)) in app
        .map
        .tags()
        .iter()
        .enumerate()
        .take(r.height.saturating_sub(1) as usize)
    {
        let y = r.y + 1 + i as u16;
        let size = text::size(t.size(n, app.size_mode()));
        let mut name = text::sanitize(t.name(n));
        if t.is_dir(n) {
            name.push('/');
        }
        let room = (w as usize).saturating_sub(text::width(&size) + 3);
        let name = text::truncate_middle(&name, room);
        ui::put(buf, x, y, &tag.to_string(), 1, Ink::new(th.text, th.bg).bold());
        ui::put(buf, x + 2, y, &name, room as u16, Ink::new(th.text, th.bg));
        let sx = x + w - text::width(&size) as u16;
        ui::put(buf, sx, y, &size, text::width(&size) as u16, Ink::new(th.dim, th.bg));
    }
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
        if let Some(lit) = app.filter.lit() {
            files.retain(|f| lit.contains(f));
        }
        files.sort_by_key(|&f| std::cmp::Reverse(t.size(f, mode)));
        files.truncate(1000);
        return files;
    }
    let mut rows: Vec<NodeId> = t.children(app.cwd).to_vec();
    if let Some(lit) = app.filter.lit() {
        rows.retain(|r| lit.contains(r));
    }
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
    let bars = th.style.bars;
    // The row and underline styles draw their bar across the whole row, with
    // no graph column; some styles write the percentage inside the bar.
    let bar_w = bars.width();
    let show_bar = app.list.graph != Graph::Percent && bar_w > 0;
    let show_pct = app.list.graph != Graph::Bar && !(bars.has_percent() && show_bar);
    // Bytes in the rows above each row, for bars that slice the folder.
    let before: Vec<u64> = rows
        .iter()
        .scan(0u64, |acc, &n| {
            let above = *acc;
            *acc += t.size(n, mode);
            Some(above)
        })
        .collect();
    // Column header.
    let mut hx = r.x + 2;
    let head = Ink::new(th.faint, th.bg);
    hx = ui::put(buf, hx, r.y, &format!("{:>10}", "Size"), 10, head) + 1;
    if show_bar {
        ui::put(buf, hx, r.y, "Graph", bar_w, head);
        hx += bar_w + 1;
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
            ui::put(buf, r.x, y, "▌", 1, Ink::new(th.accent, bg));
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
        // Folders take the colour of what fills them, as on the map, unless
        // the list is coloured by kind.
        let fill = match th.list_kind {
            Some((folder, file)) => {
                if t.is_dir(n) {
                    folder
                } else {
                    file
                }
            }
            None => th.class_lch(match t.class(n) {
                FileClass::Folder => crate::treemap::dominant_class(t, n, mode).unwrap_or(FileClass::Folder),
                c => c,
            }),
        }
        .to_rgb();
        let frac = size as f64 / max as f64;
        let pct = 100.0 * size as f64 / parent_total as f64;
        if show_bar {
            let stack = if matches!(bars, Bars::Stack | Bars::Cache) {
                composition(t, n, mode)
            } else {
                Vec::new()
            };
            let facts = BarFacts {
                frac,
                pct,
                before: before[i] as f64 / parent_total as f64,
                fill,
                bg,
                stack: &stack,
            };
            size_bar(&th, buf, x, y, &facts);
            x += bar_w + 1;
        }
        if show_pct {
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
        if bars == Bars::Mono {
            x = ui::put(buf, x, y, "● ", 2, Ink::new(fill, bg));
        }
        let room = r.right().saturating_sub(x + 1);
        let name = text::truncate_middle(&name, room as usize);
        ui::put(buf, x, y, &name, room, ink);
        if f.contains(Flags::SCANNING) && t.is_dir(n) {
            let spin = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"][((app.now * 12.0) as usize) % 10];
            ui::put(buf, r.right() - 2, y, spin, 1, Ink::new(th.warn, bg));
        }
        if bars == Bars::Row && app.list.graph != Graph::Percent {
            // The bar is the row: tint its background behind the text.
            let tint = fill.mix(bg, 0.68).to_color();
            let end = r.x + (frac * r.width as f64).round() as u16;
            for cx in r.x..end.min(r.right()) {
                buf[(cx, y)].set_bg(tint);
            }
        }
        if bars == Bars::Underline && app.list.graph != Graph::Percent {
            // The bar is a line under the row, in the row's type colour.
            let span = r.width.saturating_sub(3) as f64;
            let end = r.x + 2 + (frac * span).round().max(1.0) as u16;
            for cx in r.x + 2..end.min(r.right()) {
                let cell = &mut buf[(cx, y)];
                cell.modifier.insert(ratatui::style::Modifier::UNDERLINED);
                cell.underline_color = fill.to_color();
            }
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

/// How the bytes below `n` split by file type, largest first, from at most a
/// few thousand entries. A file is all its own type.
fn composition<T: TreeRead>(t: &T, n: NodeId, mode: tss_model::SizeMode) -> Vec<(FileClass, f64)> {
    if !t.is_dir(n) {
        return vec![(t.class(n), 1.0)];
    }
    let mut by = [0u64; 11];
    let mut stack = vec![n];
    let mut seen = 0usize;
    'walk: while let Some(d) = stack.pop() {
        for &c in t.children(d) {
            seen += 1;
            if seen > 4_000 {
                break 'walk;
            }
            if t.is_dir(c) {
                stack.push(c);
            } else if let Some(slot) = by.get_mut(t.class(c) as usize) {
                *slot += t.size(c, mode);
            }
        }
    }
    let total = by.iter().sum::<u64>().max(1) as f64;
    let mut out: Vec<(FileClass, f64)> = FileClass::FILES
        .iter()
        .zip(by)
        .filter(|(_, b)| *b > 0)
        .map(|(&c, b)| (c, b as f64 / total))
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

/// Green through yellow and orange to red, in the terminal's colours.
fn heat_rgb(t: f64) -> crate::color::Rgb {
    use crate::theme::sonokai::*;
    let stops = [GREEN, YELLOW, ORANGE, RED];
    let x = t.clamp(0.0, 1.0) * (stops.len() - 1) as f64;
    let i = (x.floor() as usize).min(stops.len() - 2);
    stops[i].mix(stops[i + 1], x - i as f64)
}

/// What one ncdu row's graph shows.
pub(crate) struct BarFacts<'a> {
    /// The row's size as a share of the largest row's.
    pub(crate) frac: f64,
    /// The row's size as a percentage of the folder.
    pub(crate) pct: f64,
    /// The rows above it, as a share of the folder.
    pub(crate) before: f64,
    /// The row's colour.
    pub(crate) fill: Rgb,
    /// The row's background.
    pub(crate) bg: Rgb,
    /// What the row holds by type, largest first (for the stack and cache
    /// styles only).
    pub(crate) stack: &'a [(FileClass, f64)],
}

/// A bar across `at`'s first row, in the theme's bar style where it has one:
/// braille over unlit dots, or ncdu's `[###   ]`; otherwise eighth blocks.
pub(crate) fn wide_bar(th: &Theme, buf: &mut Buffer, at: Rect, frac: f64, fill: Rgb, bg: Rgb) {
    let (x, y, width) = (at.x, at.y, at.width);
    let frac = frac.clamp(0.0, 1.0);
    match th.style.bars {
        Bars::BrailleMiddle | Bars::BrailleMatrix => {
            let tip = if th.style.bars == Bars::BrailleMiddle {
                &BRAILLE_MIDDLE
            } else {
                &BRAILLE
            };
            let (lit, unlit) = (Ink::new(fill, bg), Ink::new(fill.mix(bg, 0.8), bg));
            for (i, k) in fill_steps(frac, width as usize, 8).enumerate() {
                let (s, ink) = if k == 0 { ("⣿", unlit) } else { (tip[k], lit) };
                ui::put(buf, x + i as u16, y, s, 1, ink);
            }
        }
        Bars::Hash => {
            let inner = width.saturating_sub(2) as usize;
            let n = (frac * inner as f64).round() as usize;
            let s = format!("[{}{}]", "#".repeat(n), " ".repeat(inner - n));
            ui::put(buf, x, y, &s, width, Ink::new(th.dim, bg));
        }
        _ => ui::bar(buf, x, y, width, frac, fill, th.panel.mix(bg, 0.3)),
    }
}

/// The graph of one ncdu row, in the theme's bar style, `Bars::width` cells.
pub(crate) fn size_bar(th: &Theme, buf: &mut Buffer, x: u16, y: u16, f: &BarFacts) {
    const W: u16 = 16;
    let (frac, pct, fill, bg, stack) = (f.frac.clamp(0.0, 1.0), f.pct, f.fill, f.bg, f.stack);
    let track = th.panel.mix(bg, 0.3);
    let faint = th.faint.mix(bg, 0.3);
    let cell = |buf: &mut Buffer, i: u16, sym: &str, fg: crate::color::Rgb, bg: crate::color::Rgb| {
        buf[(x + i, y)]
            .set_symbol(sym)
            .set_fg(fg.to_color())
            .set_bg(bg.to_color());
    };
    match th.style.bars {
        Bars::Eighths => ui::bar(buf, x, y, W, frac, fill, track),
        Bars::Mono => ui::bar(buf, x, y, W, frac, th.dim.mix(bg, 0.35), track),
        Bars::Hash => {
            let n = (frac * 14.0).round() as usize;
            let s = format!("[{}{}]", "#".repeat(n), " ".repeat(14 - n));
            ui::put(buf, x, y, &s, W, Ink::new(th.dim, bg));
        }
        Bars::Shade => {
            let quarters = (frac * W as f64 * 4.0).round() as u32;
            for i in 0..W {
                let q = quarters.saturating_sub(i as u32 * 4).min(4) as usize;
                cell(buf, i, [" ", "░", "▒", "▓", "█"][q], fill, bg);
            }
        }
        Bars::Braille => {
            let halves = (frac * W as f64 * 2.0).round() as u32;
            for i in 0..W {
                match halves.saturating_sub(i as u32 * 2).min(2) {
                    2 => cell(buf, i, "⣿", fill, bg),
                    1 => cell(buf, i, "⡇", fill, bg),
                    _ => cell(buf, i, "⣀", faint, bg),
                }
            }
        }
        Bars::Line => {
            let halves = (frac * W as f64 * 2.0).round() as u32;
            for i in 0..W {
                match halves.saturating_sub(i as u32 * 2).min(2) {
                    2 => cell(buf, i, "━", fill, bg),
                    1 => cell(buf, i, "╸", fill, bg),
                    _ => cell(buf, i, "─", faint, bg),
                }
            }
        }
        Bars::Dots => {
            let n = (frac * 8.0).round() as u16;
            for i in 0..W {
                let (sym, fg) = match (i % 2, i / 2 < n) {
                    (1, _) => (" ", bg),
                    (_, true) => ("●", fill),
                    _ => ("·", faint),
                };
                cell(buf, i, sym, fg, bg);
            }
        }
        Bars::Heat => {
            const EIGHTHS: [&str; 9] = [" ", "▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];
            let total = (frac * W as f64 * 8.0).round() as u32;
            for i in 0..W {
                let e = total.saturating_sub(i as u32 * 8).min(8) as usize;
                cell(buf, i, EIGHTHS[e], heat_rgb(i as f64 / (W - 1) as f64), track);
            }
        }
        Bars::Row | Bars::Underline => {}
        Bars::Stack => {
            const EIGHTHS: [&str; 9] = [" ", "▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];
            let total = (frac * W as f64 * 8.0).round() as u32;
            for i in 0..W {
                let e = total.saturating_sub(i as u32 * 8).min(8) as usize;
                // Which type covers the middle of this cell, along the filled part.
                let at = ((i as f64 + 0.5) / W as f64 / frac.max(1e-9)).min(0.999);
                let mut acc = 0.0;
                let mut class = stack.first().map_or(FileClass::Other, |c| c.0);
                for &(c, share) in stack {
                    acc += share;
                    if at < acc {
                        class = c;
                        break;
                    }
                }
                cell(buf, i, EIGHTHS[e], th.class_lch(class).to_rgb(), track);
            }
        }
        Bars::HashColour
        | Bars::HashFine
        | Bars::HashDots
        | Bars::HashArrow
        | Bars::HashHtop
        | Bars::HashThin
        | Bars::Ncdu2
        | Bars::Wide
        | Bars::Ticks
        | Bars::HashHeat
        | Bars::HashTint
        | Bars::Slice
        | Bars::Cache
        | Bars::BrailleMatrix
        | Bars::BrailleMiddle
        | Bars::BrailleRibbon
        | Bars::Checker
        | Bars::Led
        | Bars::Segments
        | Bars::Ncdu2Braille
        | Bars::HashBraille
        | Bars::BraillePercent => classic(th, buf, x, y, f),
        Bars::Label => {
            let filled = (frac * W as f64).round() as u16;
            let label = format!(" {pct:.1}%");
            let chars: Vec<char> = label.chars().collect();
            for i in 0..W {
                let ch = chars.get(i as usize).copied().unwrap_or(' ');
                let mut tmp = [0u8; 4];
                let sym = ch.encode_utf8(&mut tmp);
                if i < filled {
                    cell(buf, i, sym, th.text_on(fill), fill);
                } else {
                    cell(buf, i, sym, th.dim, track);
                }
            }
        }
        Bars::Thin => {
            let filled = (frac * W as f64).round() as u16;
            for i in 0..W {
                if i < filled.max(1) {
                    cell(buf, i, "▂", fill, bg);
                } else {
                    cell(buf, i, "▁", faint.mix(bg, 0.4), bg);
                }
            }
        }
    }
}

/// Variations on ncdu's `[#####     ]`, `Bars::width` cells wide.
fn classic(th: &Theme, buf: &mut Buffer, x: u16, y: u16, f: &BarFacts) {
    let bars = th.style.bars;
    let inner = bars.width().saturating_sub(2) as usize;
    let bg = f.bg;
    let frac = f.frac.clamp(0.0, 1.0);
    let edge = Ink::new(th.faint, bg);
    let (open, close) = if bars == Bars::HashThin {
        ("▕", "▏")
    } else {
        ("[", "]")
    };
    ui::put(buf, x, y, open, 1, edge);
    ui::put(buf, x + inner as u16 + 1, y, close, 1, edge);
    let n = (frac * inner as f64).round() as usize;
    let hash = Ink::new(th.dim, bg);
    let faint = Ink::new(th.faint.mix(bg, 0.4), bg);
    // The Unicode styles: lit in the row's type colour; unlit dots and
    // segments the same colour, nearly gone into the background.
    let lit = Ink::new(f.fill, bg);
    let unlit = Ink::new(f.fill.mix(bg, 0.8), bg);
    let hollow = Ink::new(f.fill.mix(bg, 0.55), bg);
    let cell = |s: &str, ink: Ink| (s.to_string(), ink);
    let hashes = |ink: Ink| -> Vec<(String, Ink)> {
        (0..inner)
            .map(|i| if i < n { cell("#", ink) } else { cell(" ", edge) })
            .collect()
    };
    let cells: Vec<(String, Ink)> = match bars {
        Bars::HashColour | Bars::HashThin => hashes(Ink::new(f.fill, bg)),
        Bars::HashHeat => hashes(Ink::new(share_heat(th, f.pct), bg)),
        Bars::HashTint => hashes(Ink::new(f.fill, f.fill.mix(bg, 0.72))),
        Bars::HashFine | Bars::Wide => {
            let halves = (frac * inner as f64 * 2.0).round() as usize;
            (0..inner)
                .map(|i| match halves.saturating_sub(i * 2).min(2) {
                    2 => cell("#", hash),
                    1 => cell(":", hash),
                    _ => cell(" ", edge),
                })
                .collect()
        }
        Bars::HashDots => (0..inner)
            .map(|i| if i < n { cell("#", hash) } else { cell("·", faint) })
            .collect(),
        Bars::HashArrow => (0..inner)
            .map(|i| match (i + 1).cmp(&n) {
                std::cmp::Ordering::Less => cell("=", hash),
                std::cmp::Ordering::Equal => cell(">", Ink::new(th.text, bg).bold()),
                std::cmp::Ordering::Greater => cell(" ", edge),
            })
            .collect(),
        Bars::HashHtop => {
            // Bars in colour, the percentage at the right inside the brackets.
            let label: Vec<char> = format!("{:.1}%", f.pct).chars().collect();
            let from = inner - label.len();
            (0..inner)
                .map(|i| {
                    if i >= from {
                        cell(&label[i - from].to_string(), hash)
                    } else if i < n {
                        cell("|", Ink::new(f.fill, bg).bold())
                    } else {
                        cell(" ", edge)
                    }
                })
                .collect()
        }
        Bars::Ncdu2 => {
            // ncdu 2 with graph and percentage both on: the percentage, then
            // ten hashes. Under 1% the percentage is faint.
            let label = format!("{:>5.1}% ", f.pct);
            let graph = inner.saturating_sub(label.len());
            let m = (frac * graph as f64).round() as usize;
            let ink = if f.pct < 1.0 { faint } else { hash };
            label
                .chars()
                .map(|c| cell(&c.to_string(), ink))
                .chain((0..graph).map(|i| if i < m { cell("#", hash) } else { cell(" ", edge) }))
                .collect()
        }
        Bars::Ticks => {
            let quarter = (inner / 4).max(1);
            (0..inner)
                .map(|i| {
                    if i < n {
                        cell("#", hash)
                    } else if (i + 1) % quarter == 0 && i + 1 < inner {
                        cell("|", faint)
                    } else {
                        cell(" ", edge)
                    }
                })
                .collect()
        }
        Bars::Slice => {
            // Where this row's bytes fall in the folder's total, after the
            // rows above it (dashed). A slice under a cell wide is a `|`.
            let at = |share: f64| share.clamp(0.0, 1.0) * inner as f64;
            let (from, to) = (at(f.before), at(f.before + f.pct / 100.0));
            let thin = (from as usize).min(inner.saturating_sub(1));
            (0..inner)
                .map(|i| {
                    let mid = i as f64 + 0.5;
                    if mid >= from && mid < to {
                        cell("#", hash)
                    } else if to - from < 1.0 && i == thin {
                        cell("|", hash)
                    } else if mid < from {
                        cell("-", faint)
                    } else {
                        cell(" ", edge)
                    }
                })
                .collect()
        }
        Bars::Cache => {
            // The part of the bar that is caches, at its end.
            let share = f.stack.iter().find(|c| c.0 == FileClass::Cache).map_or(0.0, |c| c.1);
            let mut k = (n as f64 * share).round() as usize;
            if share >= 0.03 && n > 0 {
                k = k.max(1);
            }
            (0..inner)
                .map(|i| {
                    if i + k < n {
                        cell("#", hash)
                    } else if i < n {
                        cell("x", Ink::new(th.warn, bg))
                    } else {
                        cell(" ", edge)
                    }
                })
                .collect()
        }
        Bars::BrailleMatrix | Bars::BrailleMiddle => {
            let tip = if bars == Bars::BrailleMiddle {
                &BRAILLE_MIDDLE
            } else {
                &BRAILLE
            };
            fill_steps(frac, inner, 8)
                .map(|k| match k {
                    0 => cell("⣿", unlit),
                    k => cell(tip[k], lit),
                })
                .collect()
        }
        Bars::BrailleRibbon => fill_steps(frac, inner, 4)
            .map(|k| match k {
                0 => cell("⠤", unlit),
                k => cell(RIBBON[k], lit),
            })
            .collect(),
        Bars::Checker => fill_steps(frac, inner, 2)
            .map(|k| cell([" ", "▘", "▚"][k], lit))
            .collect(),
        Bars::Led => {
            // How lit each segment is: the last one partway. A half block
            // covers far more of the cell than a dot, so unlit is dimmer.
            let units = frac * inner as f64;
            let off = f.fill.mix(bg, 0.88);
            (0..inner)
                .map(|i| cell("▌", Ink::new(off.mix(f.fill, (units - i as f64).clamp(0.0, 1.0)), bg)))
                .collect()
        }
        Bars::Segments => (0..inner)
            .map(|i| if i < n { cell("▰", lit) } else { cell("▱", hollow) })
            .collect(),
        Bars::Ncdu2Braille => {
            let label = format!("{:>5.1}% ", f.pct);
            let ink = if f.pct < 1.0 { faint } else { hash };
            let graph = inner.saturating_sub(label.len());
            label
                .chars()
                .map(|c| cell(&c.to_string(), ink))
                .chain(fill_steps(frac, graph, 8).map(|k| cell(BRAILLE[k], lit)))
                .collect()
        }
        Bars::HashBraille => fill_steps(frac, inner, 8)
            .map(|k| if k == 8 { cell("#", lit) } else { cell(BRAILLE[k], lit) })
            .collect(),
        Bars::BraillePercent => {
            let mut cells: Vec<(String, Ink)> = fill_steps(frac, inner, 8).map(|k| cell(BRAILLE[k], lit)).collect();
            // The percentage a space after the tip, or on the bar's end, in
            // the bar's colour, when there is no room after it.
            let label = format!("{:.1}%", f.pct);
            let tip = (frac * inner as f64).ceil() as usize;
            let from = (tip + 1).min(inner.saturating_sub(label.len()));
            let on_bar = Ink::new(th.text_on(f.fill), f.fill);
            let off_bar = if f.pct < 1.0 { faint } else { hash };
            for (i, c) in label.chars().enumerate() {
                if let Some(slot) = cells.get_mut(from + i) {
                    *slot = cell(&c.to_string(), if from + i < tip { on_bar } else { off_bar });
                }
            }
            cells
        }
        _ => Vec::new(),
    };
    for (i, (sym, ink)) in cells.iter().enumerate() {
        ui::put(buf, x + 1 + i as u16, y, sym, 1, *ink);
    }
}

/// Braille filled dot by dot, the left column then the right, each from the
/// bottom up: eight steps a cell (index 0 is empty, 8 is full).
const BRAILLE: [&str; 9] = [" ", "⡀", "⡄", "⡆", "⡇", "⣇", "⣧", "⣷", "⣿"];

/// Braille filled from the middle out: the left column's second and third
/// dots, then its top and bottom, then the right column the same way.
const BRAILLE_MIDDLE: [&str; 9] = [" ", "⠂", "⠆", "⠇", "⡇", "⡗", "⡷", "⡿", "⣿"];

/// The middle two rows of braille dots, filled as `BRAILLE`: four steps a cell.
const RIBBON: [&str; 5] = [" ", "⠄", "⠆", "⠦", "⠶"];

/// How many of its `per` steps each of `inner` cells has filled, for a bar
/// `frac` of their length.
fn fill_steps(frac: f64, inner: usize, per: usize) -> impl Iterator<Item = usize> {
    let total = (frac * (inner * per) as f64).round() as usize;
    (0..inner).map(move |i| total.saturating_sub(i * per).min(per))
}

/// A colour for a share of the folder: faint under 1%, then green through
/// yellow and orange to red at half or more, on a log scale.
fn share_heat(th: &Theme, pct: f64) -> Rgb {
    if pct < 1.0 {
        return th.faint;
    }
    heat_rgb((pct.ln() / 50f64.ln()).clamp(0.0, 1.0))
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
        KeyCode::Char('r') => app.restart(),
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

/// The keys the help lists, under headings (a heading has no text). Only
/// keys that do something are listed.
pub const HELP: &[(&str, &str)] = &[
    ("All tabs", ""),
    ("1 2 3 4", "switch to the Tree, ncdu, Smart or Duplicates tab"),
    ("o", "options"),
    ("f", "filter what the tabs show"),
    ("!", "errors and warnings"),
    ("i", "show or hide the info panel"),
    ("a", "switch between disk usage and apparent size"),
    ("r", "rescan"),
    ("ctrl-r or ⌘r", "reveal the selected item in Finder"),
    ("?", "show or hide this help"),
    ("q", "quit"),
    ("", ""),
    ("Tree", ""),
    ("arrows, h j k l", "select the next tile in that direction"),
    ("Enter, double-click", "zoom into the selected folder"),
    ("Backspace, u, right-click", "zoom out to the folder above"),
    ("[  ]", "go back or forward through the folders you visited"),
    ("g", "go to the top folder"),
    ("Space", "open the selected folder without zooming in"),
    ("+  -", "show more or fewer levels of folders"),
    ("d", "move the selected item to the Trash"),
    ("", ""),
    ("ncdu", ""),
    ("↑ ↓, j k", "move up and down"),
    ("Enter, →, l", "open the selected folder"),
    ("←, h, Backspace", "go up to the folder above"),
    ("s", "sort by size; again to reverse"),
    ("n", "sort by name; again to reverse"),
    ("C", "sort by number of items; again to reverse"),
    ("M", "sort by date modified; again to reverse"),
    ("t", "folders first, or mixed in with files"),
    ("c", "show or hide the number of items"),
    ("m", "show or hide the date modified"),
    ("g", "graph: bar and percentage, bar, or percentage"),
    ("F", "list the largest files in and below this folder"),
    ("d", "move the selected item to the Trash"),
    ("", ""),
    ("Smart", ""),
    ("↑ ↓, j k", "move up and down"),
    ("Enter, →, l", "open a group, or show an item on the Tree tab"),
    ("←, h", "close the group"),
    ("Space", "tick or untick the selected item or group"),
    ("S", "tick everything suggested"),
    ("X", "untick everything"),
    ("s", "show safe, regenerable or review items, or all"),
    ("g", "goal mode on or off: tick until 20 GiB is freed"),
    ("+  -", "in goal mode, raise or lower the goal by 5 GiB"),
    ("c", "show the command that would clean the item"),
    ("d", "move the ticked items to the Trash"),
    ("", ""),
    ("Duplicates", ""),
    ("↑ ↓, j k", "move up and down"),
    ("Enter, Space, →", "show or hide a group's copies"),
];

/// The tallest the help's box grows, in rows.
const HELP_MAX_H: u16 = 24;

/// The keys, in a box no taller than `HELP_MAX_H`, scrolled down `scroll`
/// lines, with a bar on its right edge showing where.
fn help(app: &mut App, buf: &mut Buffer, area: Rect, scroll: usize) {
    let th = app.theme.clone();
    let w = 84.min(area.width.saturating_sub(4));
    let h = (HELP.len() as u16 + 4)
        .min(HELP_MAX_H)
        .min(area.height.saturating_sub(2));
    let r = crate::panes::centred(area, w, h);
    if r.width < 4 || r.height < 3 {
        return;
    }
    ui::panel(
        buf,
        r,
        "Keys",
        th.accent,
        th.panel,
        Ink::new(th.accent, th.panel).bold(),
    );
    let rows = r.height.saturating_sub(4);
    app.regions.help_rows = rows;
    let scroll = scroll.min(HELP.len().saturating_sub(rows as usize));
    for (i, (k, v)) in HELP.iter().enumerate().skip(scroll).take(rows as usize) {
        let y = r.y + 2 + (i - scroll) as u16;
        if v.is_empty() && !k.is_empty() {
            ui::put(
                buf,
                r.x + 3,
                y,
                k,
                w.saturating_sub(6),
                Ink::new(th.text, th.panel).bold(),
            );
            continue;
        }
        ui::put(buf, r.x + 3, y, k, 26, Ink::new(th.accent, th.panel));
        ui::put(buf, r.x + 30, y, v, w.saturating_sub(33), Ink::new(th.dim, th.panel));
    }
    let hidden = HELP.len().saturating_sub(rows as usize);
    if hidden > 0 && rows > 0 {
        // The bar: its length the share in view, its place how far down.
        let track = r.height.saturating_sub(2);
        let len = ((rows as f64 / HELP.len() as f64) * track as f64).round().max(1.0) as u16;
        let top = ((scroll as f64 / hidden as f64) * (track - len.min(track)) as f64).round() as u16;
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
        let at = format!(
            " lines {}–{} of {}, ↑↓ to scroll ",
            scroll + 1,
            scroll + rows as usize,
            HELP.len()
        );
        ui::put_right(
            buf,
            r.right().saturating_sub(2),
            r.bottom() - 1,
            &at,
            Ink::new(th.dim, th.panel),
        );
    }
}

/// The delete dialog, as big as fits. Returns where it is, or None when
/// there is no room to show it.
fn confirm(app: &App, buf: &mut Buffer, area: Rect, n: usize, bytes: u64) -> Option<Rect> {
    let th = &app.theme;
    let r = crate::panes::centred(area, 54.min(area.width.saturating_sub(4)), 7);
    if r.width < 4 || r.height < 3 {
        return None;
    }
    let w = r.width;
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
    ui::put(
        buf,
        r.x + 3,
        r.y + 2,
        &s,
        w.saturating_sub(6),
        Ink::new(th.text, th.panel).bold(),
    );
    ui::put(
        buf,
        r.x + 3,
        r.y + 3,
        "Demo mode: this only changes memory.",
        w.saturating_sub(6),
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
    Some(r)
}
