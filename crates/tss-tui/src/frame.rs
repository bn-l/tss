//! The frame around every tab (plan, section 8.1): the tab bar, the
//! breadcrumb under it, and the status bar at the foot, then the tab itself,
//! the info panel and whatever is open over them.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_layout::Algorithm;
use tss_scan::{DirId, Total, names};
use tss_tree::DirFlags;

use crate::app::{App, Overlay, Tab};
use crate::strings;
use crate::text;
use crate::theme::Palette;
use crate::treemap::{MapSettings, PaintCtx};
use crate::ui::{self, Ink};
use crate::{ansi, ascii, delete, errors, filter, help, info, ncdu, options, panes};

/// Draws the whole screen, in the colours and characters the terminal
/// shows.
pub fn render(app: &mut App, buf: &mut Buffer, area: Rect) {
    draw(app, buf, area);
    match app.theme.palette {
        Palette::Rgb => {}
        Palette::Fixed256 => ansi::quantise_256(buf, area),
        Palette::Ansi16 => ansi::quantise(buf, area),
        Palette::None => ansi::strip(buf, area, &app.theme),
    }
    if app.theme.ascii {
        ascii::pass(buf, area);
    }
}

fn draw(app: &mut App, buf: &mut Buffer, area: Rect) {
    app.dirty = false;
    app.refresh_filter();
    app.take_back_marks();
    app.keep_view();
    crate::duplicates::poll(app);
    let th = app.theme.clone();
    ui::fill(buf, area, th.bg);
    if area.height < 6 || area.width < 30 {
        ui::put(
            buf,
            0,
            0,
            app.words.message.too_small,
            area.width,
            Ink::new(th.text, th.bg),
        );
        return;
    }
    app.regions.map = None;
    app.regions.list = None;
    tab_bar(app, buf, Rect::new(area.x, area.y, area.width, 1));
    breadcrumb(app, buf, Rect::new(area.x, area.y + 1, area.width, 1));
    status_bar(app, buf, Rect::new(area.x, area.bottom() - 1, area.width, 1));
    let mut body = Rect::new(area.x, area.y + 2, area.width, area.height.saturating_sub(3));
    if app.info && body.width > 80 {
        let w = 44.min(body.width / 3);
        let panel = Rect::new(body.right() - w, body.y, w, body.height);
        body.width -= w;
        info::draw(app, buf, panel);
    }
    match app.tab {
        Tab::Tree => map(app, buf, body),
        Tab::Ncdu => ncdu::draw(app, buf, body),
        Tab::Duplicates => crate::duplicates::draw(app, buf, body),
    }
    if app.overlay.is_some() {
        // Every overlay dims the tab behind it, so it stands forward.
        let tab = Rect::new(area.x, area.y + 1, area.width, area.height.saturating_sub(2));
        panes::dim(buf, tab, th.bg, 0.5);
    }
    match app.overlay.clone() {
        Some(Overlay::Help { scroll }) => help::draw(app, buf, area, scroll),
        Some(Overlay::Options { row }) => options::draw(app, buf, area, row),
        Some(Overlay::Errors { row }) => errors::draw(app, buf, area, row),
        Some(Overlay::Delete { summary, typed }) => delete::draw(app, buf, area, &summary, &typed),
        Some(Overlay::Replace(plan)) => crate::duplicates::replacing::draw(app, buf, area, &plan),
        Some(Overlay::Filter { row }) => filter::draw(app, buf, area, row),
        None => {}
    }
}

fn map(app: &mut App, buf: &mut Buffer, r: Rect) {
    if r.width < 4 || r.height < 2 {
        return;
    }
    app.regions.map = Some(r);
    let forced = app.forced_open();
    let scanning = app.scanning();
    let Some(tree) = app.engine.tree() else {
        return;
    };
    let view = app.filter.view(tree);
    let settings = MapSettings {
        folder_colours: !app.theme.by_kind,
        ..app.map_settings
    };
    app.map.update(view, app.cwd, r, settings, &forced, app.now, scanning);
    if app.selected.is_none_or(|s| !view.shows(s)) {
        app.selected = app.map.first();
    }
    let ctx = PaintCtx {
        theme: &app.theme,
        words: app.words,
        selected: app.selected,
        hover: app.hover,
        now: app.now,
        lit: None,
        marks: &app.marks,
    };
    app.map.render(buf, tree, &ctx);
    if view.is_filtered() && view.dir_entry(app.cwd).items == 0 {
        let note = app.words.map.filtered_out;
        let x = r.x + r.width.saturating_sub(text::width(note) as u16) / 2;
        let ink = Ink::new(app.theme.text, app.theme.bg);
        ui::put(buf, x, r.y + r.height / 2, &format!(" {note} "), r.width, ink);
    }
}

/// The tab bar: tss's mark, the tabs as pills, the current one in the
/// accent, and how sizes are measured at the right.
fn tab_bar(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    let words = app.words;
    let bar = th.chrome;
    ui::fill(buf, r, bar);
    let mut x = ui::put(buf, r.x, r.y, " ◆ tss ", 8, Ink::new(th.accent, bar).bold());
    app.regions.tabs.clear();
    for (i, &tab) in app.tabs().iter().enumerate() {
        let active = tab == app.tab;
        // Without colour only the current tab's pill shows, in reverse
        // video, so the others sit on the bar.
        let (fg, bg) = match (active, th.palette) {
            (true, _) => (th.accent_text, th.accent),
            (false, Palette::None) => (th.dim, bar),
            (false, _) => (th.dim, th.chrome_hi),
        };
        let start = x + 1;
        let figure = (tab == Tab::Duplicates)
            .then(|| crate::duplicates::tab_figure(app))
            .flatten();
        let label = match figure {
            Some(f) => format!(" {} {}  {f} ", i + 1, tab.label(words)),
            None => format!(" {} {} ", i + 1, tab.label(words)),
        };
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
    let layout = match app.map_settings.algorithm {
        Algorithm::Squarified => words.layout.squarified,
        Algorithm::SpaceMonger => words.layout.spacemonger,
    };
    let size_mode = words.size_mode.disk;
    // The layout is the tree's, so without a tree it isn't named.
    let summary = if app.terminal().tree() {
        strings::fill(words.tab.summary, &[("size_mode", &size_mode), ("layout", &layout)])
    } else {
        strings::fill(words.tab.summary_no_tree, &[("size_mode", &size_mode)])
    };
    let summary = format!("{summary} ");
    if usize::from(x) + text::width(&summary) + 2 < usize::from(r.right()) {
        ui::put_right(buf, r.right(), r.y, &summary, Ink::new(th.faint, bar));
    }
}

/// The path to the folder on screen, each folder clickable, and its size.
fn breadcrumb(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    let words = app.words;
    ui::fill(buf, r, th.bg);
    app.regions.crumbs.clear();
    let Some(tree) = app.engine.tree() else {
        return;
    };
    let mut path: Vec<DirId> = std::iter::successors(Some(app.cwd), |&d| tree.parent(d)).collect();
    path.reverse();
    let mut x = r.x + 1;
    for (i, &d) in path.iter().enumerate() {
        let last = i + 1 == path.len();
        let name = names::escape(tree.name(d));
        let ink = if last {
            Ink::new(th.text, th.bg).bold()
        } else {
            Ink::new(th.dim, th.bg)
        };
        let start = x;
        x = ui::put(buf, x, r.y, &name, r.right().saturating_sub(x + 40), ink);
        app.regions.crumbs.push((start, x, d));
        if !last {
            x = ui::put(buf, x, r.y, " › ", 3, Ink::new(th.faint, th.bg));
        }
    }
    let path_end = x;
    let view = app.filter.view(tree);
    let here = view.dir_entry(app.cwd);
    let root = view.dir_entry(DirId::ROOT).allocated.max(1);
    let (size, items) = (text::size(here.allocated), text::count(here.items));
    let mut right = if app.cwd == DirId::ROOT {
        strings::fill(words.breadcrumb.here, &[("size", &size), ("items", &items)])
    } else {
        let total = text::size(root);
        let percent = format!("{:.1}", 100.0 * here.allocated as f64 / root as f64);
        strings::fill(
            words.breadcrumb.below_root,
            &[
                ("size", &size),
                ("total", &total),
                ("percent", &percent),
                ("items", &items),
            ],
        )
    };
    // Something below couldn't be read, so the real figure is at least this.
    if tree.flags(app.cwd).contains(DirFlags::ERROR_BELOW) {
        right = format!("≥ {right}");
    }
    let x = ui::put_right(buf, r.right() - 1, r.y, &right, Ink::new(th.dim, th.bg));
    // The drawer says it all while it is open.
    let drawer = matches!(app.overlay, Some(Overlay::Filter { .. }));
    if let Some(what) = app
        .filter
        .summary(words, |c| info::class_name(app, c))
        .filter(|_| !drawer)
    {
        let what = strings::fill(words.breadcrumb.filter, &[("filter", &what)]);
        let room = usize::from(x.saturating_sub(3).saturating_sub(path_end + 2));
        let what = text::truncate_end(&what, room);
        ui::put_right(buf, x.saturating_sub(3), r.y, &what, Ink::new(th.accent, th.bg));
    }
}

/// The scan's progress or the item count, what couldn't be read, a passing
/// message, and the tab's main keys.
fn status_bar(app: &mut App, buf: &mut Buffer, r: Rect) {
    if app.resident.is_none_or(|(at, _)| app.now - at >= 1.0) {
        app.resident = tss_sys::memory::resident().map(|bytes| (app.now, bytes));
    }
    let mut unreadable = None;
    status_bar_text(app, buf, r, &mut unreadable);
    app.regions.unreadable = unreadable.map(|(a, b)| (a, b, r.y));
}

fn status_bar_text(app: &App, buf: &mut Buffer, r: Rect, unreadable: &mut Option<(u16, u16)>) {
    let th = &app.theme;
    let words = app.words;
    ui::fill(buf, r, th.chrome);
    let p = app.engine.progress();
    let mut x = r.x + 1;
    if app.scanning() {
        // Behind a cached tree, the fresh scan's progress.
        let p = app.incoming.as_ref().map_or(p, tss_engine::Engine::progress);
        let percent = match p.total {
            Some(Total::Volume(all) | Total::Estimate { bytes: all, .. }) => {
                format!("{:.0}", (p.allocated as f64 / all.max(1) as f64 * 100.0).min(99.0))
            }
            None => "…".to_owned(),
        };
        let rate = text::count((p.entries as f64 / app.now.max(0.1)) as u64);
        let items = text::count(p.entries);
        let s = match app.cached {
            Some(ended) => {
                let old = text::ago(wall_now() - ended);
                strings::fill(words.status.cached, &[("age", &old), ("percent", &percent)])
            }
            None => strings::fill(
                words.status.scanning,
                &[("percent", &percent), ("rate", &rate), ("items", &items)],
            ),
        };
        x = ui::put(buf, x, r.y, &s, r.width / 2, Ink::new(th.warn, th.chrome).bold());
    } else {
        let items = app.engine.tree().map_or(0, |t| t.totals(DirId::ROOT).items);
        let s = strings::fill(words.status.items, &[("count", &text::count(items))]);
        x = ui::put(buf, x, r.y, &s, r.width / 2, Ink::new(th.dim, th.chrome));
    }
    if let Some((_, bytes)) = app.resident {
        let s = strings::fill(words.status.memory, &[("size", &text::size(bytes))]);
        x = ui::put(buf, x + 2, r.y, &s, 20, Ink::new(th.faint, th.chrome));
    }
    // The engine scanning: behind a cached tree, the fresh scan's.
    if app.incoming.as_ref().unwrap_or(&app.engine).over_limit() {
        x = ui::put(
            buf,
            x + 2,
            r.y,
            words.status.over_limit,
            60,
            Ink::new(th.warn, th.chrome),
        );
    }
    if let Some(watch) = &app.watch {
        let live = match watch.reach() {
            tss_watch::Reach::Whole => words.status.live,
            tss_watch::Reach::Followed => words.status.live_here,
        };
        x = ui::put(buf, x + 2, r.y, live, 30, Ink::new(th.good, th.chrome));
    }
    if p.unreadable > 0 {
        let s = strings::fill(words.status.unreadable, &[("count", &p.unreadable)]);
        let start = x + 2;
        x = ui::put(
            buf,
            start,
            r.y,
            &s,
            30,
            Ink::new(th.error.mix(th.chrome, 0.3), th.chrome),
        );
        *unreadable = Some((start, x));
    }
    if let Some(m) = app.message() {
        x = ui::put(
            buf,
            x + 2,
            r.y,
            m,
            r.right().saturating_sub(x + 2),
            Ink::new(th.accent, th.chrome),
        );
    }
    let hints: Vec<(&str, &str)> = match app.tab {
        Tab::Tree => words.hints.tree,
        Tab::Ncdu => words.hints.ncdu,
        Tab::Duplicates => words.hints.duplicates,
    }
    .iter()
    .filter_map(|h| strings::key_line(h))
    .collect();
    let width: usize = hints.iter().map(|(k, v)| text::width(k) + text::width(v) + 3).sum();
    if usize::from(x) + width + 4 < usize::from(r.right()) {
        let mut hx = r.right() - 1 - width as u16;
        for (k, v) in hints {
            hx = ui::put(buf, hx, r.y, k, 9, Ink::new(th.dim, th.chrome));
            hx = ui::put(buf, hx, r.y, &format!(" {v}  "), 12, Ink::new(th.faint, th.chrome));
        }
    }
}

/// Seconds since 1970, now.
fn wall_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
