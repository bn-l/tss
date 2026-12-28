//! The frame around every tab (plan, section 8.1): the tab bar, the path
//! under it with the folder's size beside it, or under it where there is
//! no room, and the status bar at the foot, then the tab itself, the info
//! panel and whatever is open over them.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_scan::{DirId, Total, names};
use tss_tree::{DirFlags, Tree};

use crate::app::{App, Overlay, Tab};
use crate::text;
use crate::theme::Palette;
use crate::ui::{self, Ink};
use crate::{ansi, ascii, delete, errors, filter, help, info, jobs, ncdu, options, panes};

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

/// The info panel shows beside the list only in a window wider than this.
pub(crate) const INFO_NEEDS: u16 = 80;

fn draw(app: &mut App, buf: &mut Buffer, area: Rect) {
    app.dirty = false;
    app.drawn = true;
    app.regions.width = area.width;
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
    app.regions.list = None;
    jobs::timed("frame: tab bar", || {
        tab_bar(app, buf, Rect::new(area.x, area.y, area.width, 1))
    });
    let crumbs = jobs::timed("frame: breadcrumb", || {
        breadcrumb(app, buf, Rect::new(area.x, area.y + 1, area.width, 2))
    });
    jobs::timed("frame: status bar", || {
        status_bar(app, buf, Rect::new(area.x, area.bottom() - 1, area.width, 1));
    });
    let top = 1 + crumbs;
    let mut body = Rect::new(area.x, area.y + top, area.width, area.height.saturating_sub(top + 1));
    if app.info_shown() {
        let w = 44.min(body.width / 3);
        let panel = Rect::new(body.right() - w, body.y, w, body.height);
        body.width -= w;
        jobs::timed("frame: info", || info::draw(app, buf, panel));
    }
    match app.tab {
        Tab::Ncdu => jobs::timed("frame: ncdu", || ncdu::draw(app, buf, body)),
        Tab::Smart => jobs::timed("frame: smart", || crate::smart::draw(app, buf, body)),
        Tab::Duplicates => jobs::timed("frame: duplicates", || crate::duplicates::draw(app, buf, body)),
    }
    if app.overlay.is_some() {
        // Every overlay dims the tab behind it, so it stands forward.
        let tab = Rect::new(area.x, area.y + 1, area.width, area.height.saturating_sub(2));
        panes::dim(buf, tab, th.bg, 0.5);
    }
    match app.overlay.clone() {
        Some(Overlay::Help { scroll, search }) => help::draw(app, buf, area, scroll, &search),
        Some(Overlay::Options { row }) => options::draw(app, buf, area, row),
        Some(Overlay::Errors { row }) => errors::draw(app, buf, area, row),
        Some(Overlay::Queue { row, taken }) => crate::queued::draw(app, buf, area, row, taken),
        Some(Overlay::Delete { summary, asking }) => delete::draw(app, buf, area, &summary, asking),
        Some(Overlay::Replace(plan)) => crate::duplicates::replacing::draw(app, buf, area, &plan),
        Some(Overlay::Filter { row }) => filter::draw(app, buf, area, row),
        Some(Overlay::Quit) => crate::quitting::draw(app, buf, area),
        None => {}
    }
}

/// The tab bar: tss's mark, and the tabs as pills, the current one in the
/// accent.
fn tab_bar(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    let words = app.words;
    let bar = th.chrome;
    ui::fill(buf, r, bar);
    let name = format!(" {} ", words.tab.app);
    let mut x = ui::put(
        buf,
        r.x,
        r.y,
        &name,
        text::width(&name) as u16,
        Ink::new(th.accent, bar).bold(),
    );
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
        let figure = match tab {
            Tab::Ncdu => None,
            Tab::Smart => crate::smart::tab_figure(app),
            Tab::Duplicates => crate::duplicates::tab_figure(app),
        };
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
}

/// The path to the folder on screen, each folder clickable, and at the
/// right the folder's size, with the filter on. On one of `r`'s two lines
/// while both fit, the size shortened if it must be; else the size goes on
/// the second, so the path is never cut short or drawn over. Returns how
/// many lines it took.
fn breadcrumb(app: &mut App, buf: &mut Buffer, r: Rect) -> u16 {
    let th = app.theme.clone();
    let words = app.words;
    app.regions.crumbs.clear();
    let Some(tree) = app.engine.tree() else {
        ui::fill(buf, Rect { height: 1, ..r }, th.bg);
        return 1;
    };
    let mut path: Vec<DirId> = std::iter::successors(Some(app.cwd), |&d| tree.parent(d)).collect();
    path.reverse();
    let names: Vec<_> = path.iter().map(|&d| names::escape(tree.name(d))).collect();
    let path_width: usize = names.iter().map(|n| text::width(n)).sum::<usize>() + 3 * (names.len() - 1);
    let (full, tight) = (folder_size(app, tree, false), folder_size(app, tree, true));
    // The margin, the path, a gap, the size, the margin.
    let fits = |size: &str| 1 + path_width + 3 + text::width(size) < usize::from(r.width);
    let (size, rows) = if fits(&full) {
        (full, 1)
    } else if fits(&tight) {
        (tight, 1)
    } else {
        (full, 2)
    };
    ui::fill(buf, Rect { height: rows, ..r }, th.bg);
    let mut x = r.x + 1;
    for (i, (&d, name)) in path.iter().zip(&names).enumerate() {
        let last = i + 1 == path.len();
        let ink = if last {
            Ink::new(th.text, th.bg).bold()
        } else {
            Ink::new(th.dim, th.bg)
        };
        let start = x;
        x = ui::put(buf, x, r.y, name, r.right().saturating_sub(x + 1), ink);
        app.regions.crumbs.push((start, x, d));
        if !last {
            x = ui::put(buf, x, r.y, " › ", 3, Ink::new(th.faint, th.bg));
        }
    }
    let (y, left) = if rows == 1 { (r.y, x) } else { (r.y + 1, r.x) };
    let start = ui::put_right(buf, r.right() - 1, y, &size, Ink::new(th.dim, th.bg));
    // The drawer says it all while it is open.
    let drawer = matches!(app.overlay, Some(Overlay::Filter { .. }));
    if let Some(what) = app
        .filter
        .summary(words, |c| info::class_name(app, c))
        .filter(|_| !drawer)
    {
        let mut what = tss_strings::fill(words.breadcrumb.filter, &[("filter", &what)]);
        // Worked out on a worker, the list showing the last result meanwhile.
        if app.filter.running() {
            what = format!("{} {what}", ui::spinner(app.now, th.ascii));
        }
        let room = usize::from(start.saturating_sub(3).saturating_sub(left + 2));
        let what = text::truncate_end(&what, room);
        ui::put_right(buf, start.saturating_sub(3), y, &what, Ink::new(th.accent, th.bg));
    }
    rows
}

/// What the folder on screen holds, and its share of the folder scanned,
/// as the path's line shows it; `tight`, shorter: sizes without their
/// spaces, items as a bare count.
fn folder_size(app: &App, tree: &Tree, tight: bool) -> String {
    let w = &app.words.breadcrumb;
    let view = app.filter.view(tree);
    let here = view.dir_entry(app.cwd);
    let root = view.dir_entry(DirId::ROOT).allocated.max(1);
    let size = if tight { text::size_tight } else { text::size };
    let items = if tight {
        here.items.to_string()
    } else {
        text::count(here.items)
    };
    let shown = if app.cwd == DirId::ROOT {
        let template = if tight { w.here_tight } else { w.here };
        tss_strings::fill(template, &[("size", &size(here.allocated)), ("items", &items)])
    } else {
        let template = if tight { w.below_root_tight } else { w.below_root };
        let percent = format!("{:.1}", 100.0 * here.allocated as f64 / root as f64);
        tss_strings::fill(
            template,
            &[
                ("size", &size(here.allocated)),
                ("total", &size(root)),
                ("percent", &percent),
                ("items", &items),
            ],
        )
    };
    // Something below couldn't be read, so the real figure is at least this.
    if tree.flags(app.cwd).contains(DirFlags::ERROR_BELOW) {
        format!("≥ {shown}")
    } else {
        shown
    }
}

/// A delete's or replace's progress or outcome, else the scan's progress
/// or the item count; then a passing message, what couldn't be read, and
/// the tab's main keys.
fn status_bar(app: &mut App, buf: &mut Buffer, r: Rect) {
    let mut unreadable = None;
    status_bar_text(app, buf, r, &mut unreadable);
    app.regions.unreadable = unreadable.map(|(a, b)| (a, b, r.y));
}

fn status_bar_text(app: &App, buf: &mut Buffer, r: Rect, unreadable: &mut Option<(u16, u16)>) {
    let th = &app.theme;
    let words = app.words;
    ui::fill(buf, r, th.chrome);
    let mut x = r.x + 1;
    if let Some(job) = app.job() {
        // A delete or replace: how far it has got, or what it did.
        x = ui::put(buf, x, r.y, &job, r.width / 2, Ink::new(th.accent, th.chrome).bold());
    } else if app.smart.rechecking() {
        // The marked items checked again before the dialog opens: as long
        // as git and the process list take.
        let s = format!("{} {}", ui::spinner(app.now, th.ascii), words.smart.checking);
        x = ui::put(buf, x, r.y, &s, r.width / 2, Ink::new(th.accent, th.chrome).bold());
    } else if let Some(opening) = app.still_opening() {
        let s = match opening {
            crate::app::Opening::Scan => words.status.opening,
            crate::app::Opening::Saved => words.status.opening_saved,
            crate::app::Opening::Folders => words.status.opening_files,
        };
        x = ui::put(buf, x, r.y, s, r.width / 2, Ink::new(th.warn, th.chrome).bold());
    } else if let Some(catch_up) = app.catch_up() {
        let age = text::ago(tss_os::time::unix_now() - catch_up.since);
        let s = if catch_up.folders == 0 {
            tss_strings::fill(words.status.catching_up_check, &[("age", &age)])
        } else {
            tss_strings::fill(
                words.status.catching_up,
                &[("age", &age), ("count", &text::count(catch_up.folders as u64))],
            )
        };
        x = ui::put(buf, x, r.y, &s, r.width / 2, Ink::new(th.warn, th.chrome).bold());
    } else if app.scanning_shown() {
        // Behind the tree on screen, the fresh scan of everything's progress.
        let p = app.incoming.as_ref().unwrap_or(&app.engine).progress();
        let percent = match p.total {
            Some(Total::Volume(all) | Total::Estimate { bytes: all, .. }) => {
                format!("{:.0}", (p.allocated as f64 / all.max(1) as f64 * 100.0).min(99.0))
            }
            None => "…".to_owned(),
        };
        let rate = text::count((p.entries as f64 / app.now.max(0.1)) as u64);
        let items = text::count(p.entries);
        let s = tss_strings::fill(
            words.status.scanning,
            &[("percent", &percent), ("rate", &rate), ("items", &items)],
        );
        x = ui::put(buf, x, r.y, &s, r.width / 2, Ink::new(th.warn, th.chrome).bold());
    } else {
        let items = app.engine.tree().map_or(0, |t| t.totals(DirId::ROOT).items);
        let s = tss_strings::fill(words.status.items, &[("count", &text::count(items))]);
        x = ui::put(buf, x, r.y, &s, r.width / 2, Ink::new(th.dim, th.chrome));
    }
    // What a key did, or why it couldn't: where the eye starts, not after
    // every figure.
    if let Some(m) = app.message() {
        x = ui::put(
            buf,
            x + 2,
            r.y,
            m,
            r.right().saturating_sub(x + 2),
            Ink::new(th.accent, th.chrome).bold(),
        );
    }
    // What is marked, on every tab: what `d` would take.
    if let Some((count, size)) = app.marked() {
        let s = tss_strings::fill(
            words.status.marked,
            &[("count", &text::count(count as u64)), ("size", &text::size(size))],
        );
        x = ui::put(buf, x + 2, r.y, &s, 30, Ink::new(th.accent, th.chrome).bold());
    }
    let free = app.tree().and_then(|t| app.space.free(t.dir_device(app.cwd)));
    if let Some(bytes) = free {
        let s = tss_strings::fill(words.status.available, &[("size", &text::size(bytes))]);
        x = ui::put(buf, x + 2, r.y, &s, 20, Ink::new(th.dim, th.chrome));
    }
    if let Some(usage) = app.telemetry.usage() {
        let s = tss_strings::fill(words.status.memory, &[("size", &text::size(usage.footprint))]);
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
        let (live, ink) = match watch.reach() {
            _ if app.missed_changes() => (words.status.behind, th.warn),
            tss_watch::Reach::Whole => (words.status.live, th.good),
            tss_watch::Reach::Followed => (words.status.live_here, th.good),
        };
        x = ui::put(buf, x + 2, r.y, live, 36, Ink::new(ink, th.chrome));
    }
    let unread = app.engine.progress().unreadable;
    if unread > 0 {
        let s = tss_strings::fill(words.status.unreadable, &[("count", &unread)]);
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
    let hints: Vec<(&str, &str)> = match app.tab {
        Tab::Ncdu => words.hints.ncdu,
        Tab::Smart => words.hints.smart,
        Tab::Duplicates => words.hints.duplicates,
    }
    .iter()
    .filter_map(|h| tss_strings::key_line(h))
    .collect();
    // As many as fit, most needed first.
    let room = usize::from(r.right()).saturating_sub(usize::from(x) + 4);
    let mut width = 0;
    let shown: Vec<(&str, &str)> = hints
        .into_iter()
        .take_while(|(k, v)| {
            width += text::width(k) + text::width(v) + 3;
            width < room
        })
        .collect();
    let width: usize = shown.iter().map(|(k, v)| text::width(k) + text::width(v) + 3).sum();
    if !shown.is_empty() {
        let mut hx = r.right() - 1 - width as u16;
        for (k, v) in shown {
            hx = ui::put(buf, hx, r.y, k, 9, Ink::new(th.dim, th.chrome));
            hx = ui::put(buf, hx, r.y, &format!(" {v}  "), 12, Ink::new(th.faint, th.chrome));
        }
    }
}
