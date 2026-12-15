//! What waits behind the delete or replace under way. One confirmed while
//! another runs waits its turn, and each starts once the one before has
//! ended: never two at once, as each acts on the tree's folders by their
//! ids. Nothing confirmed may act on what one under way or waiting acts on.
//! `Q` lists the one under way, as far as it has got, then each waiting,
//! gone from the list as it starts; `x` calls the chosen waiting one off,
//! and with nothing left the list says all is done. Quitting calls off
//! whatever still waits. A folder one needs scanned again, as deleting a
//! file of several names has its folder scanned, is scanned only once
//! nothing waits: scanned, the folders in it are numbered anew, and what
//! waited would name them by numbers no longer theirs. One whose items left
//! the tree meanwhile anyway is called off when its turn comes.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::{info, warn};
use tss_duplicates::replace::How;
use tss_scan::{DirId, names};

use crate::app::{App, Overlay};
use crate::delete::{Asking, Summary};
use crate::duplicates::replacing::Plan;
use crate::keys::Action;
use crate::model::{self, Item};
use crate::panes;
use crate::text;
use crate::ui::{self, Ink};

#[cfg(test)]
mod tests;

/// A delete or replace confirmed, waiting its turn.
#[derive(Clone, Debug)]
pub enum Queued {
    Delete { summary: Summary, asking: Asking },
    Replace(Plan),
}

impl Queued {
    /// What it acts on.
    pub fn items(&self) -> Vec<Item> {
        match self {
            Queued::Delete { summary, .. } => summary.items.clone(),
            Queued::Replace(plan) => plan.items(),
        }
    }

    /// Whether all it acts on is still in the tree by the numbers it has.
    fn still_there(&self, app: &App) -> bool {
        app.tree().is_some_and(|tree| {
            self.items()
                .iter()
                .all(|&item| tree.is_live(item.folder()) && model::entry(tree, item).is_some())
        })
    }

    /// What it will do, for the list: the first item by name, as it was
    /// when the dialog was confirmed.
    fn describe(&self, app: &App) -> String {
        let w = &app.words.queue;
        match self {
            Queued::Delete { summary, asking } => {
                let count = summary.items.len();
                let for_good = matches!(asking, Asking::ForGood(_)) || summary.in_trash.len() == count;
                let template = match (for_good, count) {
                    (true, 1) => w.for_good_one,
                    (true, _) => w.for_good,
                    (false, 1) => w.trash_one,
                    (false, _) => w.trash,
                };
                let name = summary
                    .captured
                    .iter()
                    .flatten()
                    .find_map(|(_, t)| t.as_ref().ok()?.path.file_name().map(names::to_bytes))
                    .map(|n| names::escape(&n).into_owned())
                    .unwrap_or_default();
                tss_strings::fill(
                    template,
                    &[
                        ("name", &name),
                        ("more", &count.saturating_sub(1)),
                        ("size", &text::size(summary.size)),
                    ],
                )
            }
            Queued::Replace(plan) => {
                let template = match plan.how {
                    How::Clone => w.clone,
                    How::Link => w.link,
                };
                let size: u64 = plan.pairs.iter().map(|(copy, _)| copy.allocated).sum();
                tss_strings::fill(template, &[("count", &plan.pairs.len()), ("size", &text::size(size))])
            }
        }
    }

    fn start(self, app: &mut App) {
        match self {
            Queued::Delete { summary, asking } => crate::delete::start(app, summary, asking),
            Queued::Replace(plan) => crate::duplicates::replacing::start(app, plan),
        }
    }
}

/// Starts `job` at once, or, with another under way or waiting, has it
/// wait its turn, saying so.
pub fn start_or_queue(app: &mut App, job: Queued) {
    if !app.job_running() && app.queued.is_empty() {
        job.start(app);
        return;
    }
    info!(ahead = app.queued.len() + 1, "a delete or replace waits its turn");
    app.queued.push_back(job);
    let ahead = app.queued.len();
    app.say(tss_strings::fill(app.words.queue.queued, &[("count", &ahead)]));
}

/// Once nothing is under way: starts the next waiting, unless tss is
/// stopping to quit; one whose items left the tree while it waited, as a
/// folder folded away under the memory limit does, is called off, saying
/// so. With none left, the folders waiting to be scanned again are.
pub fn next(app: &mut App) {
    while !app.job_running() && !app.stopping {
        let Some(job) = app.queued.pop_front() else {
            rescan_once_done(app, Vec::new());
            return;
        };
        if !job.still_there(app) {
            let what = job.describe(app);
            warn!(what, "called off: what it acts on left the tree while it waited");
            app.say(tss_strings::fill(app.words.queue.gone_meanwhile, &[("job", &what)]));
            continue;
        }
        job.start(app);
    }
}

/// Scans `dirs` again, each once, a folder inside another with it; with
/// deletes or replaces still waiting, once they are all done, so none of
/// them names a folder by a number scanning gave another.
pub fn rescan_once_done(app: &mut App, dirs: Vec<DirId>) {
    app.rescan_waiting.extend(dirs);
    if !app.queued.is_empty() {
        return;
    }
    let mut rescan = std::mem::take(&mut app.rescan_waiting);
    rescan.sort_unstable();
    rescan.dedup();
    if let Some(tree) = app.tree() {
        let all = rescan.clone();
        rescan.retain(|&r| tree.is_live(r) && !all.iter().any(|&o| o != r && tree.is_within(r, o)));
    }
    for dir in rescan {
        app.rescan_subtree(dir);
    }
}

/// Calls off everything waiting, none of it begun: tss is quitting.
pub fn call_off(app: &mut App) {
    if !app.queued.is_empty() {
        info!(count = app.queued.len(), "called off what was waiting its turn");
        app.queued.clear();
    }
}

/// Whether `a` and `b` act on the same: the same item, or one inside the
/// other, a folder.
pub fn overlap(tree: &tss_tree::Tree, a: Item, b: Item) -> bool {
    let inside = |item: Item, outer: Item| match outer {
        Item::Dir(d) => tree.is_live(d) && tree.is_live(item.folder()) && tree.is_within(item.folder(), d),
        Item::File { .. } => false,
    };
    a == b || inside(a, b) || inside(b, a)
}

/// What a key does while the list is open, the cursor on waiting job
/// `row`.
pub fn key(app: &mut App, row: usize, action: Option<Action>) {
    let last = app.queued.len().saturating_sub(1);
    let mut row = row.min(last);
    match action {
        Some(Action::Close) => {
            app.overlay = None;
            return;
        }
        Some(Action::Up) => row = row.saturating_sub(1),
        Some(Action::Down) => row = (row + 1).min(last),
        Some(Action::CallOff) => {
            if let Some(job) = app.queued.remove(row) {
                let what = job.describe(app);
                info!(what, "called off before it began");
                app.say(tss_strings::fill(app.words.queue.called_off, &[("job", &what)]));
                row = row.min(app.queued.len().saturating_sub(1));
            }
        }
        _ => {}
    }
    app.overlay = Some(Overlay::Queue { row });
}

/// Draws the list over `area`, the cursor on waiting job `row`: the one
/// under way first, as the status bar has it.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    let th = &app.theme;
    let w = &app.words.queue;
    let r = panes::centred(area, 90, 20);
    let inner = panes::boxed(th, buf, r, w.title, th.accent);
    let list = Rect::new(inner.x, inner.y + 1, inner.width, inner.height.saturating_sub(4));
    if list.height == 0 || list.width == 0 {
        return;
    }
    let under_way = crate::delete::progress(app).or_else(|| crate::duplicates::replacing::progress(app));
    if under_way.is_none() && app.queued.is_empty() {
        ui::put(
            buf,
            list.x,
            list.y,
            w.all_done,
            list.width,
            Ink::new(th.text, th.panel).bold(),
        );
        panes::foot(th, buf, inner, "", w.keys);
        return;
    }
    let label = 11.min(list.width / 3);
    let mut y = list.y;
    if let Some(p) = under_way {
        let p = match app.stopping {
            true => tss_strings::fill(app.words.status.stopping, &[("job", &p)]),
            false => p,
        };
        let x = ui::put(buf, list.x, y, w.under_way, label, Ink::new(th.accent, th.panel).bold());
        let x = x.max(list.x + label + 1);
        let spun = format!("{} {p}", ui::spinner(app.now, th.ascii));
        ui::put(
            buf,
            x,
            y,
            &spun,
            list.right().saturating_sub(x),
            Ink::new(th.text, th.panel),
        );
        y += 2;
    }
    let room = usize::from(list.bottom().saturating_sub(y));
    let row = row.min(app.queued.len().saturating_sub(1));
    let first = row.saturating_sub(room.saturating_sub(1));
    for (i, job) in app.queued.iter().enumerate().skip(first).take(room) {
        let bg = panes::cursor_row(th, buf, list, y, i == row);
        let x = ui::put(buf, list.x, y, w.waiting, label, Ink::new(th.faint, bg));
        let x = x.max(list.x + label + 1);
        ui::put(
            buf,
            x,
            y,
            &job.describe(app),
            list.right().saturating_sub(x),
            Ink::new(th.text, bg),
        );
        y += 1;
    }
    panes::foot(th, buf, inner, "", w.keys);
}
