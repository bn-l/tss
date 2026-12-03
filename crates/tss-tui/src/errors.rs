//! The errors overlay (`!`): folders that couldn't be read, a mount that
//! stopped answering, files that changed during the scan, and recent
//! warnings from the log, in the ways the studies compare.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_demo::DemoTree;
use tss_demo::blueprint::PRIVATE_FOLDERS;
use tss_model::{Flags, NodeId, TreeRead};

use crate::app::{App, Overlay};
use crate::color::Rgb;
use crate::theme::Theme;
use crate::ui::{self, Ink};
use crate::{panes, text, views};

/// How the errors overlay is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum View {
    /// A box in the middle: one row per problem under its group, what to do
    /// about the chosen one at the foot.
    #[default]
    Panel,
    /// A drawer down the right, two lines a problem; the tab beside it shows
    /// the chosen one.
    Drawer,
    /// A sheet along the bottom, one line a problem, like a list of compiler
    /// errors; the tab above shows the chosen one.
    Sheet,
    /// A box in the middle with each group's advice under its name.
    Grouped,
}

impl View {
    /// The tab follows the cursor, showing the chosen problem's folder.
    fn follows(self) -> bool {
        matches!(self, View::Drawer | View::Sheet)
    }
}

/// What went wrong, in the order the overlay lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Private,
    Denied,
    Mount,
    Changed,
    Warning,
}

impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Group::Private => "Kept private by macOS",
            Group::Denied => "Permission denied",
            Group::Mount => "Not answering",
            Group::Changed => "Changed during the scan",
            Group::Warning => "Warnings",
        }
    }

    /// What it means and what to do.
    pub fn advice(self) -> &'static str {
        match self {
            Group::Private => {
                "macOS lets only apps with Full Disk Access read these, whatever their permissions say. Give your terminal Full Disk Access in System Settings › Privacy & Security, then press r."
            }
            Group::Denied => "Their permissions don't let you in, so their sizes are missing from the totals.",
            Group::Mount => {
                "The network share stopped answering, so tss skipped it rather than wait. Press r to try again."
            }
            Group::Changed => {
                "These went away or changed while tss read them; the totals use what was there afterwards."
            }
            Group::Warning => "From the log: nothing is missing, but worth knowing.",
        }
    }

    fn ink(self, th: &Theme) -> Rgb {
        match self {
            Group::Private | Group::Denied | Group::Mount => th.error,
            Group::Changed | Group::Warning => th.warn,
        }
    }
}

/// One problem.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub group: Group,
    /// The item in the tree, where there is one.
    pub node: Option<NodeId>,
    /// A path, or for a warning its message.
    pub what: String,
    /// What tss was doing and what the system said, or a warning's time.
    pub detail: String,
}

/// Every folder in `t` that couldn't be read.
pub fn unreadable(t: &DemoTree) -> Vec<NodeId> {
    (0..t.len() as NodeId)
        .filter(|&n| t.flags(n).contains(Flags::UNREADABLE))
        .collect()
}

/// Everything the overlay lists, grouped. Beside the tree's unreadable
/// folders, the demo adds a stalled mount, two changes and three warnings.
pub fn problems(app: &App) -> Vec<Problem> {
    let t = &app.demo.tree;
    let mut out: Vec<Problem> = unreadable(t)
        .into_iter()
        .map(|n| {
            let path = views::relative_path(t, n, t.root());
            let private = PRIVATE_FOLDERS
                .iter()
                .any(|p| path.strip_prefix("Library/") == Some(*p));
            let (group, said) = if private {
                (Group::Private, "operation not permitted (EPERM)")
            } else {
                (Group::Denied, "permission denied (EACCES)")
            };
            Problem {
                group,
                node: Some(n),
                what: format!("~/{path}"),
                detail: format!("list folder · {said}"),
            }
        })
        .collect();
    let made = |group, what: &str, detail: &str| Problem {
        group,
        node: None,
        what: what.into(),
        detail: detail.into(),
    };
    out.extend([
        made(
            Group::Mount,
            "/Volumes/media",
            "list folder · no answer for 30 s, skipped",
        ),
        made(
            Group::Changed,
            "~/Downloads/ubuntu-24.04-desktop-amd64.iso.part",
            "read size · no such file (ENOENT)",
        ),
        made(
            Group::Changed,
            "~/Library/Caches/com.apple.Safari/fsCachedData",
            "list folder · changed while read, listed again",
        ),
        made(
            Group::Warning,
            "/Volumes/Photos is exFAT: disk usage there is the apparent size",
            "10:42:07",
        ),
        made(
            Group::Warning,
            "The scan cache was written by an older tss and was rebuilt",
            "10:42:01",
        ),
        made(Group::Warning, "3 hard-linked files are counted once", "10:42:19"),
    ]);
    out.sort_by_key(|p| p.group);
    out
}

/// Keys while the overlay is open.
pub fn key(app: &mut App, row: usize, k: KeyEvent) {
    let all = problems(app);
    let last = all.len().saturating_sub(1);
    let mut row = row.min(last);
    if app.tab_key(k.code) {
        return;
    }
    match k.code {
        KeyCode::Esc | KeyCode::Char('q' | '!') => {
            app.overlay = None;
            return;
        }
        KeyCode::Up | KeyCode::Char('k') => row = row.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => row = (row + 1).min(last),
        KeyCode::Char('r') => app.say("retried: demo, so nothing is read again"),
        KeyCode::Enter => {
            if let Some(n) = all.get(row).and_then(|p| p.node) {
                app.show(n);
                app.overlay = None;
                return;
            }
        }
        _ => {}
    }
    app.overlay = Some(Overlay::Errors { row });
    if app.opts.shown.errors.follows()
        && let Some(n) = all.get(row).and_then(|p| p.node)
    {
        app.show(n);
    }
}

/// Draws the overlay in the app's chosen view, `row` being the cursor's.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    let all = problems(app);
    let row = row.min(all.len().saturating_sub(1));
    match app.opts.shown.errors {
        View::Panel => panel(app, buf, area, &all, row),
        View::Drawer => drawer(app, buf, area, &all, row),
        View::Sheet => sheet(app, buf, area, &all, row),
        View::Grouped => grouped(app, buf, area, &all, row),
    }
}

const TITLE: &str = "Errors and warnings";
const KEYS: &str = "↑↓ choose  ↵ show  r retry  esc close";

/// One line of a list: a gap, a group's heading, its advice, or a problem.
#[derive(Clone, Copy, PartialEq)]
enum Line {
    Gap,
    Head(Group, usize),
    Advice(Group, usize),
    Item(usize),
}

/// The lines of the list: each group's heading, with a gap before it, its
/// advice wrapped to `advice` columns when given, then its problems.
fn lines(all: &[Problem], advice: Option<usize>) -> Vec<Line> {
    let mut out = Vec::new();
    for (i, p) in all.iter().enumerate() {
        if i == 0 || all[i - 1].group != p.group {
            if i > 0 {
                out.push(Line::Gap);
            }
            let count = all.iter().filter(|q| q.group == p.group).count();
            out.push(Line::Head(p.group, count));
            if let Some(w) = advice {
                let n = text::wrap(p.group.advice(), w).len();
                out.extend((0..n).map(|k| Line::Advice(p.group, k)));
            }
        }
        out.push(Line::Item(i));
    }
    out
}

/// The first of `lines` to show in `height` rows of `each` rows a line, so
/// the cursor's problem stays in view with a little context.
fn scroll(lines: &[Line], row: usize, height: usize, each: usize) -> usize {
    let at = lines.iter().position(|&l| l == Line::Item(row)).unwrap_or(0);
    let fit = (height / each).max(1);
    // Keep the group's heading in view when it fits.
    at.saturating_sub(fit.saturating_sub(3))
        .min(lines.len().saturating_sub(fit))
}

fn heading(th: &Theme, buf: &mut Buffer, x: u16, y: u16, w: u16, g: Group, n: usize) {
    let x2 = ui::put(
        buf,
        x,
        y,
        &g.title().to_uppercase(),
        w,
        Ink::new(g.ink(th), th.panel).bold(),
    );
    ui::put(buf, x2 + 2, y, &n.to_string(), 6, Ink::new(th.dim, th.panel));
}

/// A: a box in the middle, one row per problem, the chosen one's advice at
/// the foot.
fn panel(app: &App, buf: &mut Buffer, area: Rect, all: &[Problem], row: usize) {
    let th = &app.theme;
    let r = panes::centred(area, 104, 30);
    let inner = panes::boxed(th, buf, r, TITLE, th.accent);
    let list = Rect::new(inner.x, inner.y + 1, inner.width, inner.height.saturating_sub(6));
    let ls = lines(all, None);
    let first = scroll(&ls, row, list.height as usize, 1);
    let what_w = (inner.width * 11 / 20).saturating_sub(3);
    for (i, &l) in ls.iter().skip(first).take(list.height as usize).enumerate() {
        let y = list.y + i as u16;
        match l {
            Line::Gap | Line::Advice(..) => {}
            Line::Head(g, n) => heading(th, buf, list.x, y, list.width, g, n),
            Line::Item(k) => {
                let p = &all[k];
                let bg = panes::cursor_row(th, buf, list, y, k == row);
                let what = text::truncate_middle(&p.what, what_w as usize);
                ui::put(buf, list.x + 2, y, &what, what_w, Ink::new(th.text, bg));
                let dx = list.x + 3 + what_w;
                ui::put(
                    buf,
                    dx,
                    y,
                    &p.detail,
                    list.right().saturating_sub(dx),
                    Ink::new(th.faint, bg),
                );
            }
        }
    }
    let about = all.get(row).map_or("", |p| p.group.advice());
    panes::foot(th, buf, inner, about, KEYS);
}

/// B: a drawer down the right, two lines a problem.
fn drawer(app: &App, buf: &mut Buffer, area: Rect, all: &[Problem], row: usize) {
    let th = &app.theme;
    let inner = panes::drawer(th, buf, area, 58, TITLE);
    let list = Rect::new(inner.x, inner.y + 1, inner.width, inner.height.saturating_sub(7));
    let ls = lines(all, None);
    // Problems take two rows and a gap; headings and gaps one.
    let rows = |l: &Line| if matches!(l, Line::Item(_)) { 3 } else { 1 };
    let mut first = 0;
    let at = ls.iter().position(|&l| l == Line::Item(row)).unwrap_or(0);
    while ls[first..=at].iter().map(rows).sum::<u16>() + 2 > list.height && first < at {
        first += 1;
    }
    let mut y = list.y;
    for &l in &ls[first..] {
        if y + rows(&l) > list.bottom() {
            break;
        }
        match l {
            Line::Gap | Line::Advice(..) => {}
            Line::Head(g, n) => heading(th, buf, list.x, y, list.width, g, n),
            Line::Item(k) => {
                let p = &all[k];
                if k == row {
                    ui::put(buf, list.x.saturating_sub(2), y, "▌", 1, Ink::new(th.accent, th.panel));
                    ui::put(
                        buf,
                        list.x.saturating_sub(2),
                        y + 1,
                        "▌",
                        1,
                        Ink::new(th.accent, th.panel),
                    );
                }
                let ink = if k == row {
                    Ink::new(th.text, th.panel).bold()
                } else {
                    Ink::new(th.text, th.panel)
                };
                let what = text::truncate_middle(&p.what, list.width as usize);
                ui::put(buf, list.x, y, &what, list.width, ink);
                ui::put(buf, list.x, y + 1, &p.detail, list.width, Ink::new(th.faint, th.panel));
            }
        }
        y += rows(&l);
    }
    let about = all.get(row).map_or("", |p| p.group.advice());
    panes::foot(th, buf, inner, about, KEYS);
}

/// C: a sheet along the bottom, one line a problem.
fn sheet(app: &App, buf: &mut Buffer, area: Rect, all: &[Problem], row: usize) {
    let th = &app.theme;
    let count = |g: Group| all.iter().filter(|p| p.group == g).count();
    let title = format!(
        "{TITLE}   {} unreadable · {} not answering · {} changed · {} warnings",
        count(Group::Private) + count(Group::Denied),
        count(Group::Mount),
        count(Group::Changed),
        count(Group::Warning)
    );
    let inner = panes::sheet(th, buf, area, 15, &title);
    let list = Rect::new(inner.x, inner.y + 1, inner.width, inner.height.saturating_sub(2));
    let fit = list.height as usize;
    let first = row
        .saturating_sub(fit.saturating_sub(2))
        .min(all.len().saturating_sub(fit));
    let what_w = inner.width * 2 / 5;
    let tag_w = 10;
    for (i, p) in all.iter().enumerate().skip(first).take(fit) {
        let y = list.y + (i - first) as u16;
        let bg = panes::cursor_row(th, buf, list, y, i == row);
        let mark = if p.group == Group::Warning { "·" } else { "!" };
        ui::put(buf, list.x + 2, y, mark, 1, Ink::new(p.group.ink(th), bg).bold());
        let tag = match p.group {
            Group::Private => "private",
            Group::Denied => "denied",
            Group::Mount => "mount",
            Group::Changed => "changed",
            Group::Warning => "warning",
        };
        ui::put(buf, list.x + 4, y, tag, tag_w, Ink::new(th.faint, bg));
        let wx = list.x + 4 + tag_w;
        let what = text::truncate_middle(&p.what, what_w as usize);
        ui::put(buf, wx, y, &what, what_w, Ink::new(th.text, bg));
        let dx = wx + what_w + 2;
        ui::put(
            buf,
            dx,
            y,
            &p.detail,
            list.right().saturating_sub(dx),
            Ink::new(th.faint, bg),
        );
    }
    let about = all.get(row).map_or("", |p| p.group.advice());
    let keys_y = inner.bottom().saturating_sub(1);
    let x = ui::put(buf, inner.x, keys_y, KEYS, inner.width, Ink::new(th.faint, th.panel));
    ui::put(
        buf,
        x + 4,
        keys_y,
        about,
        inner.right().saturating_sub(x + 4),
        Ink::new(th.dim, th.panel),
    );
}

/// D: a box in the middle with each group's advice under its name.
fn grouped(app: &App, buf: &mut Buffer, area: Rect, all: &[Problem], row: usize) {
    let th = &app.theme;
    let r = panes::centred(area, 96, 34);
    let inner = panes::boxed(th, buf, r, TITLE, th.accent);
    let list = Rect::new(inner.x, inner.y + 1, inner.width, inner.height.saturating_sub(3));
    let advice_w = list.width.saturating_sub(4) as usize;
    let ls = lines(all, Some(advice_w));
    let first = scroll(&ls, row, list.height as usize, 1);
    for (i, &l) in ls.iter().skip(first).take(list.height as usize).enumerate() {
        let y = list.y + i as u16;
        match l {
            Line::Gap => {}
            Line::Head(g, n) => {
                let x = ui::put(
                    buf,
                    list.x,
                    y,
                    g.title(),
                    list.width,
                    Ink::new(g.ink(th), th.panel).bold(),
                );
                ui::put(buf, x + 2, y, &n.to_string(), 6, Ink::new(th.dim, th.panel));
            }
            Line::Advice(g, k) => {
                let line = &text::wrap(g.advice(), advice_w)[k];
                ui::put(buf, list.x, y, line, list.width, Ink::new(th.dim, th.panel));
            }
            Line::Item(k) => {
                let p = &all[k];
                let bg = panes::cursor_row(th, buf, list, y, k == row);
                let x = ui::put(buf, list.x + 2, y, &p.what, list.width / 2, Ink::new(th.text, bg));
                let said = p.detail.rsplit(" · ").next().unwrap_or(&p.detail);
                let sx = x.max(list.x + 2 + list.width / 2) + 2;
                ui::put(
                    buf,
                    sx,
                    y,
                    said,
                    list.right().saturating_sub(sx),
                    Ink::new(th.faint, bg),
                );
            }
        }
    }
    ui::put(
        buf,
        inner.x,
        inner.bottom().saturating_sub(1),
        KEYS,
        inner.width,
        Ink::new(th.faint, th.panel),
    );
}
