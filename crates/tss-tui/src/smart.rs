//! Tab 2, Smart (plan, section 8.2): what can go, as
//! the cleanup rules (`tss-smart`) find it: caches, build output,
//! dependencies, old installers. Matches are grouped by how safe they are
//! to delete, then by category, the largest first, and the tab's label
//! shows what deleting the suggested ones would free.
//!
//! Nothing here walks the tree on the interface thread. The rules are
//! matched on a worker against a clone of the tree, and as the tree
//! changes, only where it changed ([`kept`]); a change that takes a match
//! away takes it out at once. The slow checks run there
//! too: whether git tracks a match (asked once for each path, the answer
//! kept while it matches), whether a program its rule names runs, and
//! whether deleting it is refused. They run again, on a worker, before `d`
//! opens the delete dialog.
//!
//! Ticks are the ncdu tab's marks. Nothing is ticked as the tab opens, and
//! `s` ticks every suggested item.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_delete::Deleter;
use tss_ingest::{Change, Engine};
use tss_scan::{DirId, names};
use tss_smart::{At, Changed, Checks, Found, Refound, Rules, Safety, Why};
use tss_tree::Tree;

use crate::app::{App, Tab};
use crate::background::{Cancel, Pass, Polled, Running};
use crate::keys::Action;
use crate::model::{self, Item};
use crate::panes;
use crate::text;
use crate::theme::Theme;
use crate::ui::{self, Ink};
use tss_strings::Strings;

mod kept;

/// How safe a match is to delete, as the tab groups them, the safest
/// first; last, those it won't offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Safe,
    Regenerable,
    Review,
    Manual,
    Protected,
}

/// Why a match is shown but never offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protected {
    /// Deleting it is refused, for this reason.
    Refused(&'static str),
    /// Git tracks it, or can't tell if it does.
    Tracked,
}

/// One match, as the tab has it.
#[derive(Clone, Debug)]
pub struct Match {
    pub found: Found,
    pub why: Why,
    pub protected: Option<Protected>,
    /// When it was put in its folder, if its disk says.
    added: Option<i64>,
    /// The sums it is counted in: those where it isn't inside another match
    /// counted there.
    counted: Counted,
}

/// The sums a match is counted in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counted {
    level: bool,
    category: bool,
    suggested: bool,
    total: bool,
}

/// A sum of matches, each counted once whatever is inside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Summed {
    Group(Group),
    Suggested,
    Total,
}

impl Match {
    pub fn level(&self) -> Level {
        if self.protected.is_some() {
            return Level::Protected;
        }
        match self.found.safety {
            Safety::Safe => Level::Safe,
            Safety::Regenerable => Level::Regenerable,
            Safety::Review => Level::Review,
            Safety::Manual => Level::Manual,
        }
    }

    pub fn item(&self) -> Item {
        match &self.found.at {
            At::Dir(d) => Item::Dir(*d),
            At::File { dir, name } => Item::file(*dir, name),
        }
    }

    /// Whether it may be ticked: deleting it isn't refused, and the tab
    /// deletes what its rule matches.
    pub fn tickable(&self) -> bool {
        self.protected.is_none() && self.found.rule.deletes()
    }

    fn suggested(&self) -> bool {
        self.why == Why::Suggested && self.tickable()
    }

    /// The groups it is counted in: its level, and its category there.
    fn groups(&self) -> [Group; 2] {
        let level = self.level();
        [Group::Level(level), Group::Category(level, self.found.rule.category)]
    }
}

/// A group of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Group {
    Level(Level),
    Category(Level, &'static str),
}

impl Group {
    /// Open unless toggled: levels are, categories aren't.
    fn open_at_first(self) -> bool {
        matches!(self, Group::Level(_))
    }

    fn holds(self, m: &Match) -> bool {
        m.groups().contains(&self)
    }
}

/// How many matches a group holds, and what deleting them frees.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Sum {
    count: usize,
    frees: u64,
}

/// Every match, as last worked out and mended since.
#[derive(Debug, Default)]
pub struct Matches {
    /// In the list's order: by level, by category the largest first, by
    /// size the largest first.
    items: Vec<Match>,
    sums: HashMap<Group, Sum>,
    /// What deleting every suggested match frees.
    suggested: u64,
    /// What every match comes to, a match inside another counted once.
    total: u64,
    /// Which matches these are, as worked out and mended: the list's rows
    /// are built again for another.
    stamp: u64,
    /// Folders decided to work them out: what that cost.
    decided: usize,
    /// Every match as the matcher found it, mends aside: what the next job
    /// starts from, handed over without copying on the interface thread.
    found: Arc<Vec<Found>>,
    /// The folder scanned, as the matches' paths begin.
    root: PathBuf,
}

/// Each set of matches worked out or mended has a stamp of its own.
static STAMPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn stamp() -> u64 {
    STAMPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Matches {
    /// `items` counted and put in order.
    fn new(mut items: Vec<Match>) -> Matches {
        let mut sums: HashMap<Group, Sum> = HashMap::new();
        let (mut suggested, mut total) = (0, 0);
        // In path order (component by component) a folder comes just before
        // what is inside it, so a match inside another of a sum follows the
        // last one counted in it.
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by(|&a, &b| items[a].found.path.cmp(&items[b].found.path));
        let mut last: HashMap<Summed, PathBuf> = HashMap::new();
        let mut counts = |sum: Summed, path: &Path| {
            let inside = last.get(&sum).is_some_and(|p| path.starts_with(p));
            if !inside {
                last.insert(sum, path.to_owned());
            }
            !inside
        };
        for i in order {
            let m = &mut items[i];
            let (path, size) = (&m.found.path, m.found.allocated);
            let [level, category] = m.groups();
            for g in [level, category] {
                sums.entry(g).or_default().count += 1;
            }
            m.counted = Counted {
                level: counts(Summed::Group(level), path),
                category: counts(Summed::Group(category), path),
                suggested: m.suggested() && counts(Summed::Suggested, path),
                total: counts(Summed::Total, path),
            };
            let c = m.counted;
            for (g, counted) in [(level, c.level), (category, c.category)] {
                if counted {
                    sums.entry(g).or_default().frees += size;
                }
            }
            suggested += if c.suggested { size } else { 0 };
            total += if c.total { size } else { 0 };
        }
        let frees = |g: Group| sums.get(&g).map_or(0, |s| s.frees);
        items.sort_by(|a, b| {
            let (ga, gb) = (a.groups()[1], b.groups()[1]);
            a.level()
                .cmp(&b.level())
                .then_with(|| frees(gb).cmp(&frees(ga)))
                .then_with(|| a.found.rule.category.cmp(b.found.rule.category))
                .then_with(|| b.found.allocated.cmp(&a.found.allocated))
                .then_with(|| a.found.path.cmp(&b.found.path))
        });
        Matches {
            items,
            sums,
            suggested,
            total,
            stamp: stamp(),
            decided: 0,
            found: Arc::default(),
            root: PathBuf::new(),
        }
    }

    /// Takes out every match `gone` says has gone, and what it counted.
    fn drop_where(&mut self, gone: impl Fn(&Match) -> bool) {
        let before = self.items.len();
        let (sums, suggested, total) = (&mut self.sums, &mut self.suggested, &mut self.total);
        self.items.retain(|m| {
            if !gone(m) {
                return true;
            }
            let (c, size) = (m.counted, m.found.allocated);
            let [level, category] = m.groups();
            for (g, counted) in [(level, c.level), (category, c.category)] {
                if let Some(s) = sums.get_mut(&g) {
                    s.count -= 1;
                    s.frees -= if counted { size } else { 0 };
                }
            }
            *suggested -= if c.suggested { size } else { 0 };
            *total -= if c.total { size } else { 0 };
            false
        });
        if self.items.len() != before {
            self.sums.retain(|_, s| s.count > 0);
            self.stamp = stamp();
        }
    }

    /// Has them name the folders of `tree`, which took the place of the one
    /// they are of, as `to` matches the two. Those it lacks go.
    fn follow(&mut self, tree: &Tree, to: &HashMap<DirId, DirId>) {
        // Each folder with files among them is looked through once.
        let mut files: HashMap<DirId, HashSet<u64>> = HashMap::new();
        for m in &self.items {
            if let Item::File { dir, .. } = m.item()
                && let Some(&d) = to.get(&dir)
            {
                files.entry(d).or_insert_with(|| {
                    let all = tree.files_at(d, 0..tree.file_count(d) as u32);
                    all.map(|f| model::name_hash(&f.name)).collect()
                });
            }
        }
        self.drop_where(|m| match m.item() {
            Item::Dir(d) => !to.contains_key(&d),
            Item::File { dir, name } => to.get(&dir).is_none_or(|d| !files[d].contains(&name)),
        });
        for m in &mut self.items {
            let (At::Dir(d) | At::File { dir: d, .. }) = &mut m.found.at;
            *d = to[d];
        }
        // Worked out whole next, so the matcher needs none of them.
        self.found = Arc::default();
    }
}

/// Puts right, at once, what `change` takes away: matches in folders gone,
/// and files of a folder gone from it.
fn mend(m: &mut Matches, tree: &Tree, change: Change) {
    match change {
        Change::Removed { .. } | Change::Folded(_) => m.drop_where(|x| !tree.is_live(x.found.at.dir())),
        Change::Files(d) | Change::Listed(d) => m.drop_where(|x| {
            matches!(&x.found.at, At::File { dir, .. } if *dir == d) && model::entry(tree, x.item()).is_none()
        }),
        Change::Scanning(_) | Change::Scanned(_) => {}
    }
}

/// Whether git tracks a path, as asked so far.
type Asked = Arc<Mutex<HashMap<PathBuf, bool>>>;

/// The job that matches the rules against a clone of the tree, with the
/// slow checks: the whole tree, or, given the matches before and what
/// changed since, only where it changed.
fn work(
    rules: Arc<Rules>,
    asked: Asked,
    deleter: Option<Arc<Deleter>>,
    since: Option<(Arc<Vec<Found>>, Changed)>,
) -> impl FnOnce(&Tree, &Cancel) -> Option<Matches> + Send + 'static {
    move |tree, cancel| {
        let root = scan_root(tree);
        let (before, changed) = since.unwrap_or_else(|| (Arc::default(), Changed::whole(tree.root())));
        let before = Arc::try_unwrap(before).unwrap_or_else(|shared| (*shared).clone());
        let Refound { found, decided } = rules.refind(tree, &root, before, &changed, &|| cancel.is_cancelled())?;
        let running = if found.iter().any(|f| !f.rule.guard.not_running.is_empty()) {
            tss_os::processes::running()
        } else {
            HashSet::new()
        };
        let now = tss_os::time::unix_now();
        let mut asked = asked.lock().unwrap_or_else(PoisonError::into_inner);
        // Git is asked once a match's folder is finished, about every match
        // not asked about before at once.
        let unasked: Vec<&Path> = found
            .iter()
            .filter(|f| f.rule.guard.not_vcs_tracked && !f.scanning && !asked.contains_key(&f.path))
            .map(|f| f.path.as_path())
            .collect();
        let tracked = tss_smart::tracked_by_git(&unasked, &|| cancel.is_cancelled())?;
        for p in unasked {
            asked.insert(p.to_owned(), tracked.contains(p));
        }
        // Answers for paths no longer matched go.
        let mut kept = HashMap::new();
        let mut items = Vec::with_capacity(found.len());
        let shared = Arc::new(found.clone());
        let inside = tss_smart::guarded_inside(&shared);
        for (i, f) in found.into_iter().enumerate() {
            if cancel.is_cancelled() {
                return None;
            }
            let within = inside.get(&i).into_iter().flatten().map(|&j| &shared[j]);
            let checks = Checks::of(&f, &running, |p| {
                if f.scanning {
                    return false;
                }
                let tracked = asked.get(p).copied().unwrap_or(false);
                kept.insert(p.to_owned(), tracked);
                tracked
            })
            .with_inside(within, &running);
            let protected = deleter
                .as_ref()
                .and_then(|d| d.protect().refuses(&f.path))
                .map(Protected::Refused)
                .or(checks.tracked.then_some(Protected::Tracked));
            let why = tss_smart::suggest(&f, &checks, now);
            items.push(Match {
                added: crate::added::of(&f.path),
                found: f,
                why,
                protected,
                counted: Counted::default(),
            });
        }
        *asked = kept;
        Some(Matches {
            decided,
            found: shared,
            root,
            ..Matches::new(items)
        })
    }
}

/// A line of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Group(Group),
    /// A match, by its place in the list.
    Item(usize),
}

/// What a line shows, to find it again once the list is built anew.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Chosen {
    Group(Group),
    Item(PathBuf),
}

/// The ticked items, checked again before the delete dialog opens: those
/// that pass, and a note for each that doesn't.
type Rechecked = (Vec<Item>, Vec<String>, crate::delete::Asking);

/// The tab's state.
#[derive(Debug)]
pub struct Smart {
    /// The rules on here; none, nothing is matched (demo mode).
    rules: Option<Arc<Rules>>,
    asked: Asked,
    found: kept::Kept,
    /// Groups opened or closed from how they start.
    toggled: HashSet<Group>,
    rows: Vec<Row>,
    /// The stamp of the matches the rows are for: built again for others.
    built: Option<u64>,
    cursor: usize,
    chosen: Option<Chosen>,
    scroll: usize,
    /// The list's height as last drawn, for a page.
    page: usize,
    /// The order of each category's items: every tab's list's.
    order: model::Order,
    rechecking: Option<Running<Rechecked>>,
}

impl Smart {
    pub fn new(rules: Option<Arc<Rules>>) -> Smart {
        Smart {
            rules,
            asked: Asked::default(),
            found: kept::Kept::default(),
            toggled: HashSet::new(),
            rows: Vec::new(),
            built: None,
            cursor: 0,
            chosen: None,
            scroll: 0,
            page: 10,
            order: model::Order::default(),
            rechecking: None,
        }
    }

    /// The match on the chosen line; none on a group's.
    pub fn chosen_item(&self) -> Option<Item> {
        match &self.chosen {
            Some(Chosen::Item(path)) => self.items().iter().find(|m| m.found.path == *path).map(Match::item),
            _ => None,
        }
    }

    /// Whether the marked items are being checked again before a delete
    /// asks about them: its dialog is still to open.
    pub fn rechecking(&self) -> bool {
        self.rechecking.is_some()
    }

    /// `engine`'s tree, a fresh scan's, took the place of the one the
    /// matches are of, `to` matching their folders: the list stays as it is
    /// until they are worked out again.
    pub fn tree_replaced(&mut self, engine: &Engine, to: &HashMap<DirId, DirId>) {
        if let Some(tree) = engine.tree() {
            self.found.tree_replaced(engine.feed_now(), |m| m.follow(tree, to));
        }
    }

    /// The matches, once worked out.
    pub fn matches(&self) -> Option<&Matches> {
        self.found.get()
    }

    /// Every match, in the list's order.
    pub fn items(&self) -> &[Match] {
        self.matches().map_or(&[], |m| &m.items)
    }

    /// When the loop must wake to work the matches out again.
    pub fn wake_in(&self, now: f64) -> Option<f64> {
        self.found.wake_in(now)
    }

    /// What the matches wait for, to say why a test found them not done.
    #[cfg(test)]
    pub fn waiting_for(&self) -> String {
        self.found.waiting_for()
    }

    fn open(&self, g: Group) -> bool {
        g.open_at_first() != self.toggled.contains(&g)
    }

    /// The list's lines, built again if the matches or the groups opened
    /// changed.
    fn rows(&mut self) -> &[Row] {
        let stamp = self.matches().map(|m| m.stamp);
        if self.built.is_none() || self.built != stamp {
            self.rows = match self.matches() {
                Some(m) => rows(m, self.order, |g| self.open(g)),
                None => Vec::new(),
            };
            self.built = stamp;
            // The line chosen stays chosen where it still shows.
            let items = self.items();
            let at = self.chosen.as_ref().and_then(|c| {
                self.rows.iter().position(|r| match (r, c) {
                    (Row::Group(g), Chosen::Group(h)) => g == h,
                    (Row::Item(i), Chosen::Item(p)) => items[*i].found.path == *p,
                    _ => false,
                })
            });
            self.cursor = at.unwrap_or(self.cursor).min(self.rows.len().saturating_sub(1));
        }
        &self.rows
    }

    /// Moves the cursor to line `at`, and notes what it shows.
    fn choose(&mut self, at: usize) {
        let last = self.rows().len().saturating_sub(1);
        self.cursor = at.min(last);
        self.chosen = match self.rows.get(self.cursor) {
            Some(Row::Group(g)) => Some(Chosen::Group(*g)),
            Some(Row::Item(i)) => Some(Chosen::Item(self.items()[*i].found.path.clone())),
            None => None,
        };
    }

    fn row(&mut self) -> Option<Row> {
        let cursor = self.cursor;
        self.rows().get(cursor).copied()
    }

    /// Puts each category's items in `order`, the line chosen kept.
    pub fn set_order(&mut self, order: model::Order) {
        if self.order != order {
            self.order = order;
            self.built = None;
        }
    }

    /// Opens or closes group `g`, the cursor on it.
    fn toggle(&mut self, g: Group) {
        if !self.toggled.remove(&g) {
            self.toggled.insert(g);
        }
        self.built = None;
        self.chosen = Some(Chosen::Group(g));
        self.rows();
    }
}

/// The lines of the list: each level, its categories where it is open, and
/// their items where each is, in `order`. The levels and categories keep
/// theirs: the safest first, then the largest.
fn rows(m: &Matches, order: model::Order, open: impl Fn(Group) -> bool) -> Vec<Row> {
    // The items come by level, then by category: each category's in order,
    // by name its path, which the list shows.
    let mut each: Vec<usize> = (0..m.items.len()).collect();
    for category in each.chunk_by_mut(|&a, &b| m.items[a].groups() == m.items[b].groups()) {
        category.sort_by(|&a, &b| {
            let (a, b) = (&m.items[a], &m.items[b]);
            let (pa, pb) = (
                names::to_bytes(a.found.path.as_os_str()),
                names::to_bytes(b.found.path.as_os_str()),
            );
            let keyed = |m: &Match, name| model::Keyed {
                size: m.found.allocated,
                name,
                items: m.found.items,
                modified: m.found.newest,
                added: m.added,
            };
            order.cmp(&keyed(a, &pa), &keyed(b, &pb))
        });
    }
    let mut out = Vec::new();
    let (mut level, mut category) = (None, None);
    for i in each {
        let x = &m.items[i];
        let [l, c] = x.groups();
        if level != Some(l) {
            out.push(Row::Group(l));
            (level, category) = (Some(l), None);
        }
        if !open(l) {
            continue;
        }
        if category != Some(c) {
            out.push(Row::Group(c));
            category = Some(c);
        }
        if open(c) {
            out.push(Row::Item(i));
        }
    }
    out
}
/// Each pass of the loop: the matches brought up to date with the tree,
/// and the ticked items checked again come back. True when what the tab
/// shows changed.
pub fn poll(app: &mut App) -> bool {
    let Some(rules) = app.smart.rules.clone() else {
        return false;
    };
    let shown = app.tabs().contains(&Tab::Smart);
    let deleter = app.changes.as_ref().and_then(|c| c.deleter.clone());
    let asked = Arc::clone(&app.smart.asked);
    let waker = app.waker();
    let mut pass = Pass {
        scanning: app.engine.scanning_everything(),
        engine: &mut app.engine,
        waker,
        now: app.now,
    };
    let s = &mut app.smart;
    let changed = s
        .found
        .refresh(&mut pass, shown, |since| work(rules, asked, deleter, since), mend);
    let rechecked = match s.rechecking.as_ref().map(Running::poll) {
        Some(Polled::Done(r)) => Some(r),
        Some(Polled::GaveUp) | None => None,
        Some(Polled::Running) => return changed,
    };
    s.rechecking = None;
    if let Some((items, notes, asking)) = rechecked {
        if items.is_empty() {
            app.say(app.words.smart.all_left_out);
        } else {
            crate::delete::ask_for(app, items, notes, asking);
        }
        return true;
    }
    changed
}

/// The figure beside the tab's name: what the suggested items would free,
/// after a spinner until the matches are the whole tree's, and a tick once
/// they are, so it never looks done before it is.
pub fn tab_figure(app: &App) -> Option<String> {
    app.smart.rules.as_ref()?;
    let mark = if app.smart.found.done() {
        app.words.status.done_mark
    } else {
        ui::spinner(app.now, app.theme.ascii)
    };
    Some(match app.smart.matches() {
        Some(m) => format!("{mark} {}", text::size(m.suggested)),
        None => mark.to_owned(),
    })
}

/// Whether the tab's spinner turns: it has rules, and its matches aren't
/// yet the whole tree's.
pub fn spinning(app: &App) -> bool {
    app.smart.rules.is_some() && app.tabs().contains(&Tab::Smart) && !app.smart.found.done()
}

/// What a key does on the tab.
pub fn act(app: &mut App, action: Action) {
    let s = &mut app.smart;
    let cursor = s.cursor;
    let last = s.rows().len().saturating_sub(1);
    if let Some(to) = crate::keys::moved(action, cursor, last, s.page) {
        s.choose(to);
        return;
    }
    match action {
        Action::Expand => match s.row() {
            Some(Row::Group(g)) if !s.open(g) => s.toggle(g),
            Some(Row::Item(i)) => {
                let item = s.items()[i].item();
                show(app, item);
            }
            _ => {}
        },
        Action::Parent => match s.row() {
            Some(Row::Group(g)) if s.open(g) => s.toggle(g),
            Some(Row::Group(Group::Category(level, _))) => {
                let at = s.rows().iter().position(|r| *r == Row::Group(Group::Level(level)));
                s.choose(at.unwrap_or(cursor));
            }
            Some(Row::Item(i)) => {
                let category = s.items()[i].groups()[1];
                let at = s.rows().iter().position(|r| *r == Row::Group(category));
                s.choose(at.unwrap_or(cursor));
            }
            _ => {}
        },
        Action::Open => match s.row() {
            Some(Row::Group(g)) => s.toggle(g),
            Some(Row::Item(i)) => {
                let item = s.items()[i].item();
                show(app, item);
            }
            None => {}
        },
        // As on the ncdu tab, Space moves on to the next row.
        Action::Mark => {
            tick(app);
            let s = &mut app.smart;
            s.choose(s.cursor + 1);
        }
        Action::TickSuggested => tick_suggested(app),
        Action::Sort(by) => app.sort_by(by),
        Action::Delete => delete(app, crate::delete::Asking::Trash),
        Action::DeleteForGood => delete(app, crate::delete::Asking::ForGood(1)),
        _ => {}
    }
}

/// The chosen line's items: its own, or every one of its group's. The
/// lines are built again first if the matches changed since: a frame
/// with no matches to show leaves them as they were.
pub fn under_cursor(app: &mut App) -> Vec<Item> {
    let s = &mut app.smart;
    match s.row() {
        Some(Row::Item(i)) => vec![s.items()[i].item()],
        Some(Row::Group(g)) => s.items().iter().filter(|m| g.holds(m)).map(Match::item).collect(),
        None => Vec::new(),
    }
}

/// Opens `item` on the ncdu tab: a folder, on what it holds; a file, chosen
/// in its folder.
pub(crate) fn show(app: &mut App, item: Item) {
    let Some(tree) = app.tree() else {
        return;
    };
    if model::entry(tree, item).is_none() {
        app.say(app.words.smart.gone);
        return;
    }
    app.tab = Tab::Ncdu;
    match item {
        Item::Dir(d) => app.open(d, None),
        Item::File { dir, .. } => app.open(dir, Some(item)),
    }
}

/// Why a match can't be ticked, said as the status bar says it.
fn cannot_tick(w: &'static Strings, m: &Match) -> String {
    let rule = m.found.rule;
    match m.protected {
        Some(p) => tss_strings::fill(w.smart.protected_because, &[("why", &protected_why(w, p))]),
        None => match command(&m.found) {
            Some(command) if rule.safety == Safety::Manual => {
                tss_strings::fill(w.smart.manual_only, &[("command", &command)])
            }
            _ => w.smart.report_only.to_owned(),
        },
    }
}

/// The owning tool's command to clean `found`, made safe to show.
fn command(found: &Found) -> Option<String> {
    Some(names::escape(found.command()?.as_bytes()).into_owned())
}

fn protected_why(w: &'static Strings, p: Protected) -> &'static str {
    match p {
        Protected::Refused(why) => why,
        Protected::Tracked => w.smart.tracked,
    }
}

/// Ticks or unticks the chosen item, or every item of the chosen group:
/// those that may be ticked.
/// What marking group `g` of `items` marks: those of its items that can be.
fn markable(items: &[Match], g: Group) -> impl Iterator<Item = Item> + '_ {
    items
        .iter()
        .filter(move |m| g.holds(m) && m.tickable())
        .map(Match::item)
}

fn tick(app: &mut App) {
    let w = app.words;
    if app.read_only {
        app.say(w.delete.read_only);
        return;
    }
    let s = &mut app.smart;
    let Some(row) = s.row() else {
        return;
    };
    let items: Vec<Item> = match row {
        Row::Item(i) => {
            let m = &s.items()[i];
            if !m.tickable() {
                let said = cannot_tick(w, m);
                app.say(said);
                return;
            }
            vec![m.item()]
        }
        Row::Group(g) => markable(s.items(), g).collect(),
    };
    if items.is_empty() {
        app.say(w.smart.nothing_markable);
        return;
    }
    if items.iter().all(|i| app.marks.contains(i)) {
        for i in &items {
            app.marks.remove(i);
        }
    } else {
        app.mark(items);
    }
}

/// Ticks every suggested item.
fn tick_suggested(app: &mut App) {
    let w = app.words;
    if app.read_only {
        app.say(w.delete.read_only);
        return;
    }
    let Some(m) = app.smart.matches() else {
        app.say(w.smart.still_finding);
        return;
    };
    let items: Vec<Item> = m.items.iter().filter(|x| x.suggested()).map(Match::item).collect();
    if items.is_empty() {
        app.say(w.smart.nothing_suggested);
        return;
    }
    let (items, _) = app.untaken(items);
    // Counted as the dialog counts them: one inside another goes with it.
    let Some((count, size)) = crate::delete::summarise(app, items.clone()).map(|s| (s.items.len(), s.size)) else {
        app.say(w.queue.taken);
        return;
    };
    let said = tss_strings::fill(w.smart.ticked, &[("count", &count), ("size", &text::size(size))]);
    app.mark(items);
    app.say(said);
}

/// Deletes the ticked items, or the chosen one when nothing is ticked,
/// once the slow checks pass again for each match among them.
fn delete(app: &mut App, asking: crate::delete::Asking) {
    let w = app.words;
    if app.read_only {
        app.say(w.delete.read_only);
        return;
    }
    let Some(changes) = &app.changes else {
        app.say(app.words.message.view_only);
        return;
    };
    let deleter = changes.deleter.clone();
    let s = &mut app.smart;
    let items: Vec<Item> = if app.marks.is_empty() {
        match s.row() {
            Some(Row::Item(i)) if s.items()[i].tickable() => vec![s.items()[i].item()],
            Some(Row::Item(i)) => {
                let said = cannot_tick(w, &s.items()[i]);
                app.say(said);
                return;
            }
            _ => {
                app.say(w.smart.choose_one);
                return;
            }
        }
    } else {
        app.marks.iter().copied().collect()
    };
    let wanted: HashSet<Item> = items.iter().copied().collect();
    // Each with the matches inside it whose programs mustn't run: deleting
    // it deletes them too.
    let all: Vec<Found> = s.items().iter().map(|m| m.found.clone()).collect();
    let inside = tss_smart::guarded_inside(&all);
    let again: Vec<(Item, Found, Vec<Found>)> = s
        .items()
        .iter()
        .enumerate()
        .filter(|(_, m)| wanted.contains(&m.item()))
        .map(|(i, m)| {
            let within = inside.get(&i).into_iter().flatten().map(|&j| all[j].clone()).collect();
            (m.item(), m.found.clone(), within)
        })
        .collect();
    let checked: HashSet<Item> = again.iter().map(|(i, ..)| *i).collect();
    let others: Vec<Item> = items.into_iter().filter(|i| !checked.contains(i)).collect();
    let waker = app.waker();
    let mut pass = Pass {
        scanning: false,
        engine: &mut app.engine,
        waker,
        now: app.now,
    };
    app.smart.rechecking = pass.start("smart: checking again", move |_, cancel| {
        let running = tss_os::processes::running();
        let under_git: Vec<&Path> = again
            .iter()
            .filter(|(_, f, _)| f.rule.guard.not_vcs_tracked)
            .map(|(_, f, _)| f.path.as_path())
            .collect();
        let tracked = tss_smart::tracked_by_git(&under_git, &|| cancel.is_cancelled())?;
        let mut keep = others;
        let mut notes = Vec::new();
        for (item, found, within) in again {
            if cancel.is_cancelled() {
                return None;
            }
            let checks = Checks::of(&found, &running, |p| tracked.contains(p)).with_inside(&within, &running);
            let refused = deleter.as_ref().and_then(|d| d.protect().refuses(&found.path));
            let why = match (checks.tracked, checks.running, refused) {
                (true, _, _) => w.smart.tracked.to_owned(),
                (_, Some(p), _) => tss_strings::fill(w.smart.running, &[("program", &p)]),
                (_, _, Some(r)) => r.to_owned(),
                _ => {
                    keep.push(item);
                    continue;
                }
            };
            let path = names::escape(&names::to_bytes(found.path.as_os_str())).into_owned();
            notes.push(tss_strings::fill(w.smart.left_out, &[("path", &path), ("why", &why)]));
        }
        Some((keep, notes, asking))
    });
}

/// The level's word, and what it means.
fn level_words(w: &'static Strings, l: Level) -> (&'static str, &'static str) {
    let s = &w.smart;
    match l {
        Level::Safe => (s.safe, s.safe_what),
        Level::Regenerable => (s.regenerable, s.regenerable_what),
        Level::Review => (s.review, s.review_what),
        Level::Manual => (s.manual, s.manual_what),
        Level::Protected => (s.protected, s.protected_what),
    }
}

/// A category's words; its id where it has none.
pub fn category_name(w: &'static Strings, id: &'static str) -> &'static str {
    let c = &w.smart_category;
    match id {
        "app.browser" => c.app_browser,
        "content.broken-links" => c.content_broken_links,
        "content.empty" => c.content_empty,
        "content.extracted" => c.content_extracted,
        "content.installers" => c.content_installers,
        "content.large-old" => c.content_large_old,
        "content.media" => c.content_media,
        "dev.android" => c.dev_android,
        "dev.build" => c.dev_build,
        "dev.containers" => c.dev_containers,
        "dev.deps" => c.dev_deps,
        "dev.ide" => c.dev_ide,
        "dev.pkgcache" => c.dev_pkgcache,
        "dev.toolchains" => c.dev_toolchains,
        "dev.xcode" => c.dev_xcode,
        "sys.cache" => c.sys_cache,
        "sys.crash" => c.sys_crash,
        "sys.logs" => c.sys_logs,
        "sys.trash" => c.sys_trash,
        other => other,
    }
}

/// Why a match is or isn't suggested, in a few words.
fn why_words(w: &'static Strings, m: &Match) -> String {
    let s = &w.smart;
    if let Some(p) = m.protected {
        return tss_strings::fill(s.protected_because, &[("why", &protected_why(w, p))]);
    }
    match m.why {
        Why::Suggested if m.tickable() => s.suggested.to_owned(),
        Why::Suggested => cannot_tick(w, m),
        Why::NotSafeEnough(_) => {
            let level = level_words(w, m.level()).0.to_lowercase();
            tss_strings::fill(s.not_safe, &[("level", &level)])
        }
        Why::Scanning => s.scanning.to_owned(),
        Why::Tracked => s.tracked.to_owned(),
        Why::Running(p) => tss_strings::fill(s.running, &[("program", &p)]),
        Why::Small(least) => tss_strings::fill(s.small, &[("size", &text::size(least))]),
        Why::Recent(days) => tss_strings::fill(s.recent, &[("days", &days)]),
    }
}

/// Draws the tab in `r`.
pub fn draw(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    let w = app.words;
    ui::fill(buf, r, th.bg);
    if r.height == 0 || r.width < ui::MIN_WIDTH {
        return;
    }
    let scanning = app.scanning();
    let spin = ui::spinner(app.now, th.ascii);
    let marks = app.marks.clone();
    let claims = crate::queued::Claims::of(app);
    let info_shown = app.info_shown();
    let (Some(tree), s) = (app.engine.tree(), &mut app.smart) else {
        return;
    };
    let say = |buf: &mut Buffer, r: Rect, text: &str| {
        let below = u16::from(r.height > 1);
        let area = Rect::new(r.x + 4, r.y + below, r.width - 8, r.height - below);
        ui::put_wrapped(buf, area, text, Ink::new(th.dim, th.bg));
    };
    if s.rules.is_none() {
        say(buf, r, w.smart.off);
        return;
    }
    let Some(m) = s.found.get() else {
        say(buf, r, w.smart.waiting);
        return;
    };
    // The heading: what the suggestions free, and the keys.
    let mut head = tss_strings::fill(
        w.smart.head,
        &[
            ("size", &text::size(m.suggested)),
            ("total", &text::size(m.total)),
            ("count", &text::count(m.items.len() as u64)),
        ],
    );
    // Done once the matches are the whole tree's; till then a spinner, and
    // what it is matching.
    let ink = if s.found.done() {
        head = tss_strings::fill(w.smart.done, &[("head", &head)]);
        Ink::new(th.good, th.panel).bold()
    } else {
        let doing = if scanning {
            w.smart.matching
        } else {
            w.smart.matching_all
        };
        head = format!("{spin} {head} · {doing}");
        Ink::new(th.text, th.panel).bold()
    };
    let (left, _) = panes::heading(&th, buf, r, (&head, ink), (w.smart.keys, 2));
    if m.items.is_empty() {
        say(buf, left, w.smart.none);
        return;
    }
    s.rows();
    let cursor = s.cursor;
    let Some(m) = s.found.get() else {
        return;
    };
    // The list, and under it what the chosen item is, whole wherever that
    // leaves the list a few rows; elsewhere it scrolls, as the info panel
    // does while that is closed.
    let about = match s.rows.get(cursor) {
        Some(&Row::Item(n)) => {
            let item = m.items[n].item();
            if !info_shown && app.info_of.replace(Some(item)) != Some(item) {
                app.info_scroll.top();
            }
            describe(&th, w, &m.items[n], usize::from(r.width.saturating_sub(4)))
        }
        _ => Vec::new(),
    };
    let most = usize::from(left.height.saturating_sub(5));
    // As tall for a group as for most items, so the list stays put.
    let detail = about.len().max(3).min(most) as u16;
    let seen = if info_shown {
        0..about.len().min(usize::from(detail))
    } else {
        app.info_scroll.window(about.len(), usize::from(detail))
    };
    let body = Rect {
        height: left.height - detail - u16::from(detail > 0),
        ..left
    };
    let h = usize::from(body.height).max(1);
    s.page = h;
    if cursor < s.scroll {
        s.scroll = cursor;
    } else if cursor >= s.scroll + h {
        s.scroll = cursor + 1 - h;
    }
    let s = &*s;
    let Some(m) = s.found.get() else {
        return;
    };
    let top = names::to_bytes(m.root.as_os_str());
    let now = tss_os::time::unix_now();
    for (i, row) in s.rows.iter().enumerate().skip(s.scroll).take(h) {
        let y = body.y + (i - s.scroll) as u16;
        // A group's line is marked once every item of it that can be is.
        let ticked = match *row {
            Row::Item(n) => marks.contains(&m.items[n].item()),
            Row::Group(g) => model::all_marked(markable(&m.items, g), &marks),
        };
        let fate = match *row {
            Row::Item(n) => claims.fate(tree, m.items[n].item()),
            Row::Group(_) => None,
        };
        let look = th.row(i == cursor, ticked).going(fate.is_some());
        let bg = look.bg;
        ui::fill(buf, Rect::new(r.x, y, r.width, 1), bg);
        if ticked && !th.inverts_marks() && matches!(row, Row::Group(_)) {
            ui::put(buf, r.x + 1, y, "●", 1, Ink::new(th.accent, bg));
        }
        let open = |g: Group| {
            if g.open_at_first() != s.toggled.contains(&g) {
                "▾ "
            } else {
                "▸ "
            }
        };
        match *row {
            Row::Group(g) => {
                let sum = m.sums.get(&g).copied().unwrap_or_default();
                let (x, name, ink) = match g {
                    Group::Level(l) => {
                        let (name, what) = level_words(w, l);
                        (r.x + 2, format!("{name} · {what}"), Ink::new(look.text, bg).bold())
                    }
                    Group::Category(_, id) => (r.x + 4, category_name(w, id).to_owned(), Ink::new(look.text, bg)),
                };
                let x = ui::put(buf, x, y, open(g), 2, Ink::new(look.dim, bg));
                let right = format!(
                    "{}  {:>9}",
                    tss_strings::fill(w.smart.items, &[("count", &text::count(sum.count as u64))]),
                    text::size(sum.frees)
                );
                let room = r.right().saturating_sub(x + text::width(&right) as u16 + 4);
                ui::put(buf, x, y, &text::truncate_end(&name, usize::from(room)), room, ink);
                ui::put_right(buf, r.right() - 2, y, &right, Ink::new(look.dim, bg));
            }
            Row::Item(n) => {
                let it = &m.items[n];
                // A tick is the row drawn inverted, or a dot where it can't
                // be; an item that can't be ticked has a faint dot.
                let (mark, mark_ink) = match (ticked, it.tickable()) {
                    (true, _) if !th.inverts_marks() => ("●", Ink::new(th.accent, bg)),
                    (false, false) => ("·", Ink::new(look.faint, bg)),
                    _ => (" ", Ink::new(look.text, bg)),
                };
                let mut x = ui::put(buf, r.x + 6, y, mark, 1, mark_ink) + 1;
                x = ui::put(
                    buf,
                    x,
                    y,
                    &format!("{:>9}", text::size(it.found.allocated)),
                    9,
                    Ink::new(look.text, bg).bold(),
                ) + 2;
                let status = fate.map_or_else(|| why_words(w, it), |f| f.word(w).to_owned());
                let days = now.saturating_sub(it.found.newest) / 86_400;
                let modified = tss_strings::fill(w.smart.modified, &[("age", &text::age(days))]);
                // The name first, then what there is room for beside it.
                let left = (r.right() - 2).saturating_sub(x);
                let both = ui::beside(left, &format!("{modified}  {status}"));
                let (room, dated, told) = match (both, ui::beside(left, &status)) {
                    (Some(room), _) => (room, true, true),
                    (None, Some(room)) => (room, false, true),
                    (None, None) => (left, false, false),
                };
                let path = relative(&top, &it.found.path);
                let ink = Ink::new(if it.tickable() { look.text } else { look.dim }, bg);
                ui::put(buf, x, y, &text::truncate_middle(&path, usize::from(room)), room, ink);
                let status_ink = match () {
                    _ if fate.is_some() => Ink::new(th.warn, bg).bold(),
                    _ if look.inverted => Ink::new(look.text, bg),
                    _ if it.suggested() => Ink::new(th.good, bg),
                    _ => Ink::new(look.faint, bg),
                };
                if told {
                    let sx = ui::put_right(buf, r.right() - 2, y, &status, status_ink);
                    if dated {
                        ui::put_right(buf, sx.saturating_sub(2), y, &modified, Ink::new(look.faint, bg));
                    }
                }
            }
        }
    }
    let shown = s.scroll..(s.scroll + h).min(s.rows.len());
    panes::edge(buf, r.right() - 1, (body.y, h as u16), &shown, s.rows.len(), th.dim);
    let area = Rect::new(r.x, r.bottom() - detail, r.width, detail);
    ui::fill(buf, area, th.panel);
    for (y, (line, ink)) in (area.y..).zip(&about[seen.clone()]) {
        ui::put(buf, r.x + 2, y, line, r.width.saturating_sub(4), *ink);
    }
    if detail > 0 && seen.len() < about.len() {
        // How much more of it there is, in the gap above it.
        let keys = (!info_shown).then(|| w.info.scroll.to_owned());
        let more = [panes::above(w, &seen), panes::below(w, &seen, about.len()), keys];
        let more = more.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let ink = Ink::new(th.accent, th.bg).bold();
        ui::put_right(buf, r.right() - 2, area.y - 1, &more, ink);
        panes::edge(buf, r.right() - 1, (area.y, detail), &seen, about.len(), th.accent);
    }
}

/// What `m` is, what deleting it loses, and what cleans it or why it is less
/// safe than its rule says: in lines `width` columns wide.
fn describe(th: &Theme, w: &Strings, m: &Match, width: usize) -> panes::Lines {
    let rule = m.found.rule;
    let third = match (m.found.degraded, command(&m.found)) {
        (Some(reason), _) => Some(reason.to_owned()),
        (None, Some(command)) => Some(tss_strings::fill(w.smart.native, &[("command", &command)])),
        (None, None) => None,
    };
    let said = [
        (Some(format!("{} — {}", rule.name, rule.explanation)), th.text),
        (Some(tss_strings::fill(w.smart.lost, &[("lost", &rule.lost)])), th.dim),
        (third, th.faint),
    ];
    said.into_iter()
        .filter_map(|(said, colour)| Some((said?, Ink::new(colour, th.panel))))
        .flat_map(|(said, ink)| panes::lines(&said, width, ink).collect::<Vec<_>>())
        .collect()
}

/// The folder the scan began at, by its real path. The rules' places, such
/// as the home folder's caches, are whole paths, and git is asked about a
/// path in the repository found above it, so a scan of `.`, tss's default,
/// is matched from the folder it names: else no place matches, and no
/// repository above the folder tss was started in is found. Nor for one
/// given as `..`, or through a link. Reads the disk.
fn scan_root(tree: &Tree) -> PathBuf {
    let root = PathBuf::from(names::to_os(&tree.path(tree.root())));
    // Windows' real paths are in a form of their own (`\\?\`), which no
    // place is given in; its whole ones have no `..` left.
    let real = if cfg!(windows) {
        std::path::absolute(&root)
    } else {
        std::fs::canonicalize(&root)
    };
    real.or_else(|_| std::path::absolute(&root)).unwrap_or(root)
}

/// `path` below the folder at `top`, made safe to print: whole, if it is
/// that folder.
fn relative(top: &[u8], path: &Path) -> String {
    let bytes = names::to_bytes(path.as_os_str());
    let inside = bytes
        .strip_prefix(top)
        .map(|rest| rest.strip_prefix(names::SEPARATOR).unwrap_or(rest))
        .filter(|inside| !inside.is_empty())
        .unwrap_or(&bytes);
    names::escape(inside).into_owned()
}

#[cfg(test)]
mod tests;
