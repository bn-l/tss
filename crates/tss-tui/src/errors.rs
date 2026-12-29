//! The errors overlay (`!`, plan section 8.3): a box in the middle listing
//! every unreadable folder under its error's identifier, `EPERM`, `EACCES`
//! and so on, then the folders a call has been stuck on, under "Timed out".
//! Each heading says what its identifier stands for and how many it holds;
//! each row, the path and what tss was doing. What the chosen group means
//! and what to do about it shows at the foot, and `r` scans the chosen
//! folder again. A folder the scan gave up on, its call stuck, is under
//! "Timed out" too.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_scan::{DirId, error_text, names};

use crate::app::{App, Overlay};
use crate::color::Rgb;
use crate::keys::{self, Action};
use crate::panes;
use crate::text;
use crate::theme::Theme;
use crate::ui::{self, Ink};

/// What a problem is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    /// An OS error, by its code.
    Error(i32),
    /// A call that hasn't returned.
    TimedOut,
}

/// One problem.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub group: Group,
    pub path: String,
    /// What tss was doing, and what the system said.
    pub detail: String,
    /// The folder, once closed, to scan again.
    pub dir: Option<DirId>,
}

impl Group {
    /// The group of error code `code`: a call that took too long, or one
    /// the scan gave up on, is timed out.
    fn of(code: i32) -> Group {
        if code == tss_os::errno::TIMED_OUT {
            Group::TimedOut
        } else {
            Group::Error(code)
        }
    }
}

impl Group {
    /// The error's identifier, or what happened.
    fn title(self, app: &App) -> String {
        match self {
            Group::Error(code) => tss_os::errno::name(code).map_or_else(
                || tss_strings::fill(app.words.errors.code, &[("code", &code)]),
                str::to_owned,
            ),
            Group::TimedOut => app.words.errors.timed_out.to_owned(),
        }
    }

    /// What the identifier stands for.
    fn meaning(self, app: &App) -> String {
        let w = &app.words.errors;
        match self {
            Group::Error(code) => match tss_os::errno::name(code) {
                Some("EPERM") => w.eperm_meaning.to_owned(),
                Some("EACCES") => w.eacces_meaning.to_owned(),
                _ => error_text(code),
            },
            Group::TimedOut => String::new(),
        }
    }

    /// What it means, and what to do about it.
    fn advice(self, app: &App) -> &'static str {
        let w = &app.words.errors;
        match self {
            Group::Error(code) => match tss_os::errno::name(code) {
                Some("EPERM") if app.over_ssh => w.eperm_advice_ssh,
                Some("EPERM") => w.eperm_advice,
                Some("EACCES") => w.eacces_advice,
                _ => w.other_advice,
            },
            Group::TimedOut => w.timed_out_advice,
        }
    }

    fn ink(self, th: &Theme) -> Rgb {
        th.error
    }
}

/// Everything the overlay lists, in its groups.
pub fn problems(app: &App) -> Vec<Problem> {
    let w = &app.words.errors;
    let mut out: Vec<Problem> = app.tree().map_or_else(Vec::new, |tree| {
        tree.errors()
            .map(|(dir, code, operation)| {
                let group = Group::of(code);
                let doing = operation.doing();
                Problem {
                    group,
                    path: names::escape(&tree.path(dir)).into_owned(),
                    detail: match group {
                        Group::TimedOut => tss_strings::fill(w.skipped, &[("doing", &doing)]),
                        Group::Error(_) => doing.to_owned(),
                    },
                    dir: Some(dir),
                }
            })
            .collect()
    });
    out.extend(app.engine.stalled_for().into_iter().map(|(path, elapsed)| Problem {
        group: Group::TimedOut,
        path: names::escape(&path).into_owned(),
        detail: tss_strings::fill(w.stuck, &[("seconds", &format!("{:.0}", elapsed.as_secs_f64()))]),
        dir: None,
    }));
    out.sort_by(|a, b| (a.group, &a.path).cmp(&(b.group, &b.path)));
    out
}

/// What a key does while the overlay is open, the cursor on `row`.
pub fn key(app: &mut App, row: usize, action: Option<Action>) {
    let all = problems(app);
    let last = all.len().saturating_sub(1);
    let mut row = row.min(last);
    match action {
        Some(Action::Close) => {
            app.overlay = None;
            return;
        }
        // Read again: the folder goes, and comes back as the scan finds it.
        Some(Action::Retry) => {
            if let Some(dir) = all.get(row).and_then(|p| p.dir) {
                app.rescan(dir);
            }
        }
        Some(action) => row = keys::moved(action, row, last, app.scroll.page()).unwrap_or(row),
        None => {}
    }
    app.overlay = Some(Overlay::Errors { row });
}

/// One line of the list: a gap, a group's heading, or a problem.
#[derive(Clone, Copy, PartialEq)]
enum Line {
    Gap,
    Head(Group, usize),
    Item(usize),
}

fn lines(all: &[Problem]) -> Vec<Line> {
    let mut out = Vec::new();
    for (i, p) in all.iter().enumerate() {
        if i == 0 || all[i - 1].group != p.group {
            if i > 0 {
                out.push(Line::Gap);
            }
            out.push(Line::Head(p.group, all.iter().filter(|q| q.group == p.group).count()));
        }
        out.push(Line::Item(i));
    }
    out
}

/// Draws the overlay over `area`, the cursor on `row`.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    let th = &app.theme;
    let all = problems(app);
    let row = row.min(all.len().saturating_sub(1));
    let ls = lines(&all);
    // Taller, in a window that is, where that shows more of them.
    let tall = u16::try_from(ls.len() + 12).unwrap_or(u16::MAX);
    let r = panes::centred(area, 104, tall.min(area.height.saturating_sub(2)).max(30));
    let inner = panes::boxed(th, buf, r, app.words.errors.title, th.accent);
    let chosen = all.get(row);
    let foot = panes::Foot {
        named: &chosen.map_or_else(String::new, |p| format!("{} · {}", p.path, p.detail)),
        about: chosen.map_or("", |p| p.group.advice(app)),
        keys: app.words.errors.keys,
    };
    let space = foot.draw(th, buf, inner, 4);
    let list = panes::rows_in(space);
    // The chosen one's line, with its group's heading where that is just
    // above.
    let at = ls.iter().position(|&l| l == Line::Item(row)).unwrap_or(0);
    let headed = list.height > 1 && at > 0 && matches!(ls[at - 1], Line::Head(..));
    let kept = at - usize::from(headed)..at + 1;
    let shown = app.scroll.following(kept, ls.len(), usize::from(list.height));
    let what_w = (inner.width * 11 / 20).saturating_sub(3);
    for (y, &l) in (list.y..).zip(&ls[shown.clone()]) {
        match l {
            Line::Gap => {}
            Line::Head(g, n) => {
                let end = list.right();
                let mut x = ui::put(
                    buf,
                    list.x,
                    y,
                    &g.title(app),
                    list.width,
                    Ink::new(g.ink(th), th.panel).bold(),
                );
                let meaning = g.meaning(app);
                if !meaning.is_empty() {
                    x = ui::put(
                        buf,
                        x + 2,
                        y,
                        &meaning,
                        end.saturating_sub(x + 2),
                        Ink::new(th.dim, th.panel),
                    );
                }
                ui::put(buf, x + 2, y, &n.to_string(), 6, Ink::new(th.faint, th.panel));
            }
            Line::Item(k) => {
                let p = &all[k];
                let bg = panes::cursor_row(th, buf, list, y, k == row);
                let what = text::truncate_middle(&p.path, usize::from(what_w));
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
    panes::more(app, buf, space, r.right() - 1, &shown, ls.len(), "");
}
