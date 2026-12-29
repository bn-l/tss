//! What waits behind the delete or replace under way. One confirmed while
//! another runs waits its turn, and each starts once the one before has
//! ended: never two at once, as each acts on the tree's folders by their
//! ids. Nothing confirmed may act on what one under way or waiting acts on.
//! What was confirmed is no longer marked, so the next key acts on what is
//! marked, or chosen, after it; its rows say it is being deleted or
//! replaced, or waiting. A key on nothing else opens the list.
//! `Q` lists the one under way, as far as it has got, then each waiting,
//! gone from the list as it starts; `x` calls the chosen waiting one off,
//! and with nothing left the list says all is done. Quitting calls off
//! whatever still waits. A folder one needs scanned again, as deleting a
//! file of several names has its folder scanned, is scanned only once
//! nothing waits: scanned, the folders in it are numbered anew, and what
//! waited would name them by numbers no longer theirs. One whose items left
//! the tree meanwhile anyway is called off when its turn comes.

use std::collections::{HashMap, HashSet};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::{debug, info, warn};
use tss_duplicates::replace::How;
use tss_scan::{DirId, names};
use tss_strings::Strings;
use tss_tree::Tree;

use crate::app::{App, Overlay};
use crate::delete::{Asking, Summary};
use crate::duplicates::replacing::Plan;
use crate::keys::{self, Action};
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

    /// What it takes away or replaces: not the originals, which stay.
    fn changes(&self) -> Vec<Item> {
        match self {
            Queued::Delete { summary, .. } => summary.items.clone(),
            Queued::Replace(plan) => plan.replaced(),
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

/// What becomes of an item a delete or replace acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    Deleting,
    Replacing,
    /// Its delete or replace waits its turn.
    Waiting,
}

impl Fate {
    /// What its row says.
    pub fn word(self, w: &Strings) -> &'static str {
        match self {
            Fate::Deleting => w.queue.row_deleting,
            Fate::Replacing => w.queue.row_replacing,
            Fate::Waiting => w.queue.row_waiting,
        }
    }
}

/// What the deletes and replaces under way and waiting act on, to look
/// items up in.
#[derive(Debug, Default)]
pub struct Claims {
    /// Each item one acts on, and what becomes of it: nothing, of an
    /// original, which only has to stay as it is.
    items: HashMap<Item, Option<Fate>>,
    /// Every folder that holds one of them.
    above: HashSet<DirId>,
    /// Every folder that holds one of which something becomes.
    changing: HashSet<DirId>,
}

impl Claims {
    /// All there are now.
    pub fn of(app: &App) -> Claims {
        let mut claims = Claims::default();
        let Some(tree) = app.tree() else {
            return claims;
        };
        if let Some(d) = &app.deleting {
            claims.add(tree, d.items(), Some(Fate::Deleting));
        }
        if let Some(r) = &app.replacing {
            claims.add(tree, r.replaced(), Some(Fate::Replacing));
            claims.add(tree, r.items(), None);
        }
        for job in &app.queued {
            claims.add(tree, job.changes(), Some(Fate::Waiting));
            claims.add(tree, job.items(), None);
        }
        claims
    }

    /// Adds `items`, of each of which `fate` becomes, unless something is
    /// known to already. Those that have left the tree are passed over.
    fn add(&mut self, tree: &Tree, items: Vec<Item>, fate: Option<Fate>) {
        for item in items.into_iter().filter(|i| tree.is_live(i.folder())) {
            let known = self.items.entry(item).or_insert(fate);
            *known = known.or(fate);
            let mut above = match item {
                Item::Dir(d) => tree.parent(d),
                Item::File { dir, .. } => Some(dir),
            };
            while let Some(d) = above
                && (self.above.insert(d) | (fate.is_some() && self.changing.insert(d)))
            {
                above = tree.parent(d);
            }
        }
    }

    /// What `item` is down for, itself or with the nearest folder it is in
    /// that is acted on: if at all, what becomes of it.
    fn on(&self, tree: &Tree, item: Item) -> Option<Option<Fate>> {
        if self.items.is_empty() {
            return None;
        }
        self.items.get(&item).copied().or_else(|| {
            let folder = Some(item.folder()).filter(|&d| tree.is_live(d));
            std::iter::successors(folder, |&d| tree.parent(d)).find_map(|d| self.items.get(&Item::Dir(d)).copied())
        })
    }

    /// What becomes of `item`: with a folder it is in, too.
    pub fn fate(&self, tree: &Tree, item: Item) -> Option<Fate> {
        self.on(tree, item).flatten()
    }

    /// Whether anything becomes of `item`, of a folder it is in, or of
    /// something in it: then it won't stay as it is.
    pub fn changes(&self, tree: &Tree, item: Item) -> bool {
        self.fate(tree, item).is_some() || matches!(item, Item::Dir(d) if self.changing.contains(&d))
    }

    /// Whether `item` is acted on, or is in, or holds, what is.
    pub fn overlap(&self, tree: &Tree, item: Item) -> bool {
        self.on(tree, item).is_some() || matches!(item, Item::Dir(d) if self.above.contains(&d))
    }
}

/// What was asked for is all acted on already: opens the list, which shows
/// how far it has got, saying why.
pub fn already(app: &mut App) {
    info!("no dialog opened: all it would ask about is being deleted or replaced, waits to be, or holds what is");
    app.say(app.words.queue.taken);
    app.overlay = Some(Overlay::Queue { row: 0, taken: true });
}

/// What `job` acts on is out of the user's hands: no longer marked, so the
/// next key acts on what is marked, or chosen, after it.
fn hand_over(app: &mut App, job: &Queued) {
    let mut marks = std::mem::take(&mut app.marks);
    if let Some(tree) = app.tree() {
        let mut claims = Claims::default();
        claims.add(tree, job.changes(), Some(Fate::Waiting));
        marks.retain(|&m| claims.fate(tree, m).is_none());
    }
    // A Trash folder it empties stays, and was asked about by its contents.
    if let Queued::Delete { summary, .. } = job {
        marks.retain(|m| !summary.emptied.contains(m));
    }
    app.marks = marks;
}

/// Starts `job` at once, or, with another under way or waiting, has it
/// wait its turn, saying so.
pub fn start_or_queue(app: &mut App, job: Queued) {
    hand_over(app, &job);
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
            warn!("called off: what it acts on left the tree while it waited");
            debug!(what, "called off");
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

/// What a key does while the list is open, the cursor on waiting job
/// `row`.
pub fn key(app: &mut App, row: usize, taken: bool, action: Option<Action>) {
    let last = app.queued.len().saturating_sub(1);
    let mut row = row.min(last);
    match action {
        Some(Action::Close) => {
            app.overlay = None;
            return;
        }
        Some(Action::CallOff) => {
            if let Some(job) = app.queued.remove(row) {
                let what = job.describe(app);
                info!("called off before it began");
                debug!(what, "called off");
                app.say(tss_strings::fill(app.words.queue.called_off, &[("job", &what)]));
                row = row.min(app.queued.len().saturating_sub(1));
            }
        }
        Some(action) => row = keys::moved(action, row, last, app.scroll.page()).unwrap_or(row),
        None => {}
    }
    app.overlay = Some(Overlay::Queue { row, taken });
}

/// Draws the list over `area`, the cursor on waiting job `row`: the one
/// under way first, as the status bar has it; above it, with `taken`, that
/// what a key asked for is among them.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, row: usize, taken: bool) {
    let th = &app.theme;
    let w = &app.words.queue;
    // Taller, in a window that is, where that shows more of them.
    let tall = u16::try_from(app.queued.len() + 12).unwrap_or(u16::MAX);
    let r = panes::centred(area, 90, tall.min(area.height.saturating_sub(2)).max(20));
    let inner = panes::boxed(th, buf, r, w.title, th.accent);
    let row = row.min(app.queued.len().saturating_sub(1));
    // The chosen one in full: its row may cut it.
    let named = app.queued.get(row).map_or_else(String::new, |job| job.describe(app));
    let foot = panes::Foot {
        named: &named,
        about: "",
        keys: w.keys,
    };
    let space = foot.draw(th, buf, inner, 5);
    if space.height == 0 || space.width == 0 {
        return;
    }
    let mut left = panes::rows_in(space);
    left.height = space.bottom() - left.y;
    let mut below = |rows: u16| {
        let rows = rows.min(left.height);
        let at = left;
        left = Rect::new(at.x, at.y + rows, at.width, at.height - rows);
        at
    };
    let under_way = crate::delete::progress(app).or_else(|| crate::duplicates::replacing::progress(app));
    if under_way.is_none() && app.queued.is_empty() {
        ui::put_wrapped(buf, below(0), w.all_done, Ink::new(th.text, th.panel).bold());
        return;
    }
    let label = 11.min(space.width / 3);
    // The status bar says it too, where there is no room for it here.
    if taken && space.height > 7 {
        let lines = ui::put_wrapped(buf, below(0), w.list_taken, Ink::new(th.warn, th.panel).bold());
        below(lines + 1);
    }
    if let Some(p) = under_way {
        let p = match app.stopping {
            true => tss_strings::fill(app.words.status.stopping, &[("job", &p)]),
            false => p,
        };
        let at = below(1);
        let ink = Ink::new(th.accent, th.panel).bold();
        let x = ui::put(buf, at.x, at.y, w.under_way, label, ink).max(at.x + label + 1);
        let spun = format!("{} {p}", ui::spinner(app.now, th.ascii));
        let room = at.right().saturating_sub(x);
        ui::put(buf, x, at.y, &spun, room, Ink::new(th.text, th.panel));
    }
    let space = below(0);
    let list = panes::rows_in(space);
    let shown = app
        .scroll
        .following(row..row + 1, app.queued.len(), usize::from(list.height));
    for (y, i) in (list.y..).zip(shown.clone()) {
        let bg = panes::cursor_row(th, buf, list, y, i == row);
        let x = ui::put(buf, list.x, y, w.waiting, label, Ink::new(th.faint, bg)).max(list.x + label + 1);
        let room = list.right().saturating_sub(x);
        ui::put(buf, x, y, &app.queued[i].describe(app), room, Ink::new(th.text, bg));
    }
    panes::more(app, buf, space, r.right() - 1, &shown, app.queued.len(), "");
}
