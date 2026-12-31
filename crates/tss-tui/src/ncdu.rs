//! Tab 1, the classic ncdu list (plan, section 7): ncdu's columns and
//! keys, with better drawing.
//!
//! A folder's rows are sorted once and kept, by where each item is in its
//! folder, so a page of a ten-million-file folder costs what any page does.
//! During a scan they are sorted again at most twice a second, so the list
//! stays readable; the cursor follows its item, not its row.

use std::cell::{Ref, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_config::settings::{NCDU_FOLDERS_FIRST, NCDU_HIDDEN, NCDU_SHOW_ADDED, NCDU_SHOW_ITEMS, NCDU_SHOW_MODIFIED};
use tss_config::{Hidden, NcduSort};
use tss_filter::Matcher;
use tss_ingest::{Change, Cursor};
use tss_scan::{DirId, names};
use tss_tree::{DirFlags, Name, Tree};

use crate::added::{self, Dates};
use crate::app::App;
use crate::background::{Cancel, Pass};
use crate::below::Below;
use crate::keys::Action;
use crate::model::{self, Entry, Flags, Item, View};
use crate::panes;
use crate::text;
use crate::theme::{Bars, RowLook, Theme};
use crate::ui::{self, Ink};

/// The list's settings and where it is scrolled to.
#[derive(Debug, Default)]
pub struct ListState {
    pub sort: NcduSort,
    pub reverse: bool,
    pub dirs_first: bool,
    pub show_count: bool,
    pub show_mtime: bool,
    pub show_added: bool,
    /// Whether the disk can be asked when items were added: this OS keeps
    /// it, and the folders listed are this machine's.
    pub dated: bool,
    /// Names starting with a dot left out.
    pub hide_hidden: bool,
    /// The largest files anywhere below the folder, instead of its children.
    pub largest: bool,
    pub scroll: usize,
    /// The rows it showed as last drawn: a page.
    pub page: usize,
    rows: RefCell<Rows>,
    /// When the open folder's items were added to it, while the list is
    /// sorted by that or shows it.
    dates: Below<Dates>,
    /// How long a frame waits for a folder's dates: [`PATIENCE`].
    pub(crate) patience: Duration,
    /// The item the cursor is on only because it was the first of a folder
    /// opened before its dates were in: with them the cursor is on
    /// whichever is first then.
    pub(crate) unasked: Option<Item>,
}

/// How long opening a folder waits for when its items were added, so its
/// rows aren't first shown in another order: most are read in far less, and
/// a frame has 8 ms ([`crate::jobs::BUDGET`]).
const PATIENCE: Duration = Duration::from_millis(5);

/// How the list starts.
#[derive(Clone, Copy, Debug, Default)]
pub struct ListOptions {
    pub sort: NcduSort,
    pub reverse: bool,
    pub dirs_first: bool,
    pub show_count: bool,
    pub show_mtime: bool,
    pub show_added: bool,
    pub hide_hidden: bool,
}

/// How many files the largest-files list holds (section 7.5).
const LARGEST: usize = 1_000;

/// Rows are sorted again at most this often while the scan changes them, or
/// rested for [`RESORT_REST`] times as long as sorting them took, if that is
/// longer: a million files take a quarter of a second by size and more by
/// name (measured 29 Dec 2026), all of it the interface's time.
const RESORT_SECS: f64 = 0.5;
const RESORT_REST: f64 = 10.0;

/// One row: a folder, or a file by its folder and place there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Dir(DirId),
    File { dir: DirId, place: u32 },
}

impl Row {
    pub fn entry<'t>(self, view: View<'t>) -> Entry<'t> {
        match self {
            Row::Dir(d) => view.dir_entry(d),
            Row::File { dir, place } => model::file_entry(dir, &view.tree.file(dir, place)),
        }
    }
}

/// What the rows were sorted from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RowsKey {
    dir: DirId,
    version: u32,
    /// What the filter keeps.
    filter: u64,
    /// Listed: a folder's files move once it closes.
    listed: bool,
    /// Still being scanned below: re-sorted only now and then until it isn't.
    scanning: bool,
    sort: NcduSort,
    reverse: bool,
    dirs_first: bool,
    hide_hidden: bool,
    /// Sorted by them, the dates added known.
    dates: Option<u64>,
}

#[derive(Debug, Default)]
struct Rows {
    key: Option<RowsKey>,
    /// When they were sorted, in the interface's seconds, and how many
    /// seconds that took.
    at: f64,
    took: f64,
    listed: Listed,
    /// Where in the engine's feed the rows were last checked against.
    seen: Option<Cursor>,
    /// The largest files below the folder, worked out on a worker.
    largest: Below<Listed>,
}

/// No rows: the largest files until they are worked out.
static NOTHING: Listed = Listed {
    rows: Vec::new(),
    items: Vec::new(),
    largest: 0,
    added: BTreeMap::new(),
};

/// A folder's rows that show, sorted, each with its item: worked out once
/// each time they change, not each frame or key, so a wide folder's names
/// aren't all read again to move the cursor.
#[derive(Debug, Default)]
pub struct Listed {
    pub rows: Vec<Row>,
    pub items: Vec<Item>,
    /// The most any row takes on disk: what the bars are drawn against,
    /// whatever the rows are sorted by.
    largest: u64,
    /// When each of the largest files was put in its folder, while that
    /// shows: a folder's own rows have [`ListState::dates`].
    added: BTreeMap<Item, i64>,
}

impl ListState {
    /// As `o` says; not `dated` ([`ListState::dated`]), by size where that
    /// is by date added.
    pub fn new(o: ListOptions, dated: bool) -> ListState {
        ListState {
            sort: if o.sort == NcduSort::Added && !dated {
                NcduSort::Size
            } else {
                o.sort
            },
            reverse: o.reverse,
            dirs_first: o.dirs_first,
            show_count: o.show_count,
            show_mtime: o.show_mtime,
            show_added: o.show_added && dated,
            dated,
            hide_hidden: o.hide_hidden,
            patience: PATIENCE,
            ..ListState::default()
        }
    }

    /// The order every tab's list is in.
    pub fn order(&self) -> model::Order {
        model::Order {
            by: self.sort,
            reverse: self.reverse,
        }
    }

    fn key(&self, view: View<'_>, dir: DirId) -> RowsKey {
        let tree = view.tree;
        RowsKey {
            dir,
            version: tree.version(dir),
            filter: view.stamp(),
            listed: tree.flags(dir).contains(DirFlags::LISTED),
            scanning: tree.flags(dir).contains(DirFlags::SCANNING),
            sort: self.sort,
            reverse: self.reverse,
            dirs_first: self.dirs_first,
            hide_hidden: self.hide_hidden,
            dates: self.dates_sorted_by(dir).map(|d| d.print),
        }
    }

    /// The dates folder `dir`'s rows are sorted by, if they are and those
    /// are in.
    fn dates_sorted_by(&self, dir: DirId) -> Option<&Dates> {
        self.dates.get((dir, 0)).filter(|_| self.sort == NcduSort::Added)
    }

    /// Whether folder `dir`'s rows wait for the dates they are to be sorted
    /// by: they are in order of name until then.
    pub fn undated(&self, dir: DirId) -> bool {
        self.sort == NcduSort::Added && !self.largest && self.dates.get((dir, 0)).is_none()
    }

    /// Whether folder `dir`'s rows were to be sorted by date added, and its
    /// disk, asked, gives none of them one.
    pub fn none_added(&self, dir: DirId) -> bool {
        self.dates_sorted_by(dir).is_some_and(|d| d.read && d.is_empty())
    }

    /// When `e`, a row of `listed` in folder `dir`, was put in its folder.
    fn added(&self, listed: &Listed, dir: DirId, e: &Entry<'_>) -> Option<i64> {
        if self.largest {
            listed.added.get(&e.item).copied()
        } else {
            self.dates.get((dir, 0))?.of(&e.name)
        }
    }

    /// When the loop must look again to read the dates added anew.
    pub fn dates_wake_in(&self, now: f64) -> Option<f64> {
        self.dates.wake_in(now)
    }

    /// Whether the largest files are being worked out, or are to be.
    pub fn working(&self) -> bool {
        self.largest && self.rows.borrow().largest.working()
    }

    /// When the loop must look again to work the largest files out anew.
    pub fn wake_in(&self, now: f64) -> Option<f64> {
        self.rows.borrow().largest.wake_in(now).filter(|_| self.largest)
    }

    /// The rows of folder `dir` that show, sorted as the list is, at `now`.
    pub fn rows(&self, view: View<'_>, dir: DirId, now: f64) -> Ref<'_, [Row]> {
        Ref::map(self.listed(view, dir, now), |l| l.rows.as_slice())
    }

    /// The same, each with its item. While the folder is scanned they are
    /// sorted again only now and then ([`RESORT_SECS`]); otherwise as soon as it
    /// changes, as deleting from it or reading it again does, so no row
    /// outlives the file it names. The largest files below it are as last
    /// worked out ([`ListState::refresh_largest`]).
    pub fn listed(&self, view: View<'_>, dir: DirId, now: f64) -> Ref<'_, Listed> {
        if self.largest {
            return Ref::map(self.rows.borrow(), |c| {
                c.largest.get((dir, view.stamp())).unwrap_or(&NOTHING)
            });
        }
        let key = self.key(view, dir);
        let mut cache = self.rows.borrow_mut();
        let stale = match &cache.key {
            None => true,
            Some(k) => {
                let same_place = (
                    k.filter,
                    k.dir,
                    k.listed,
                    k.scanning,
                    k.sort,
                    k.reverse,
                    k.dirs_first,
                    k.hide_hidden,
                    k.dates,
                ) == (
                    key.filter,
                    key.dir,
                    key.listed,
                    key.scanning,
                    key.sort,
                    key.reverse,
                    key.dirs_first,
                    key.hide_hidden,
                    key.dates,
                );
                let rest = RESORT_SECS.max(cache.took * RESORT_REST);
                let throttled = key.scanning && now - cache.at < rest;
                !same_place || (k.version != key.version && !throttled)
            }
        };
        if stale {
            let began = std::time::Instant::now();
            cache.listed = self.sorted(view, dir);
            cache.took = began.elapsed().as_secs_f64();
            cache.key = Some(key);
            cache.at = now;
        }
        drop(cache);
        Ref::map(self.rows.borrow(), |c| &c.listed)
    }

    fn sorted(&self, view: View<'_>, dir: DirId) -> Listed {
        let files = view
            .file_entries(dir)
            .into_iter()
            .map(|(place, e)| (Row::File { dir, place }, e));
        let dates = self.dates_sorted_by(dir);
        let mut rows: Vec<(Row, Entry<'_>, Option<i64>)> = view
            .children(dir)
            .map(|d| (Row::Dir(d), view.dir_entry(d)))
            .chain(files)
            .filter(|(_, e)| !(self.hide_hidden && e.name.starts_with(b".")))
            .map(|(r, e)| {
                let added = dates.and_then(|d| d.of(&e.name));
                (r, e, added)
            })
            .collect();
        let order = self.order();
        rows.sort_by(|(_, a, a_added), (_, b, b_added)| {
            let o = order.cmp(&a.keyed(*a_added), &b.keyed(*b_added));
            if self.dirs_first {
                b.is_dir().cmp(&a.is_dir()).then(o)
            } else {
                o
            }
        });
        let largest = rows.iter().map(|(_, e, _)| e.allocated).max().unwrap_or(0);
        let (rows, items) = rows.into_iter().map(|(r, e, _)| (r, e.item)).unzip();
        Listed {
            rows,
            items,
            largest,
            added: BTreeMap::new(),
        }
    }
}

impl ListState {
    /// Brings the rows up to date with the tree's changes, before anything
    /// reads them (PLAN_responsive-interface.md, 3.6). A folder's rows,
    /// otherwise sorted again at most now and then while it is scanned
    /// below, are dropped at once by a change that moves or takes its files
    /// or folders. The largest files below `on_screen`, while the list shows
    /// them, are worked out on a worker: a change below drops the rows it
    /// may have moved or taken at once, and they are worked out again,
    /// paced. When the folder's own items were added is read likewise, while
    /// the list needs it, and waited for a moment as the folder is opened.
    /// `matcher` is the filter's, and `stamp` changes with it. True when what
    /// shows may have changed.
    pub fn refresh(
        &mut self,
        pass: &mut Pass<'_>,
        on_screen: Option<DirId>,
        matcher: impl FnOnce() -> Option<Matcher>,
        stamp: u64,
    ) -> bool {
        let engine = &*pass.engine;
        let rows = self.rows.get_mut();
        if let (Some(key), Some(seen)) = (&rows.key, rows.seen) {
            let moved = engine.changes_since(seen).is_none_or(|mut changes| {
                changes.any(|c| match c {
                    Change::Listed(d) | Change::Files(d) | Change::Folded(d) => d == key.dir,
                    Change::Removed { dir, parent } => dir == key.dir || parent == key.dir,
                    Change::Scanning(_) | Change::Scanned(_) => false,
                })
            });
            if moved {
                rows.key = None;
            }
        }
        rows.seen = Some(engine.feed_now());
        let of = on_screen.filter(|_| self.largest).map(|d| (d, stamp));
        let show_added = self.show_added;
        let work = || {
            let matcher = matcher();
            let dir = of.map_or(DirId::ROOT, |(d, _)| d);
            move |tree: &Tree, cancel: &Cancel| largest(tree, matcher.as_ref(), dir, show_added, cancel)
        };
        let mut changed = rows.largest.refresh(pass, "largest files", of, work, drop_moved);
        let wanted = self.dated && !self.largest && (self.sort == NcduSort::Added || self.show_added);
        let of = on_screen.filter(|_| wanted).map(|d| (d, 0));
        let work = || {
            let dir = of.map_or(DirId::ROOT, |(d, _)| d);
            move |tree: &Tree, _: &Cancel| Some(Dates::read(tree, dir))
        };
        changed |= self.dates.refresh(pass, "dates added", of, work, |_, _, _| {});
        changed | self.dates.await_first(pass.now, self.patience)
    }
}

/// The largest files anywhere below `dir` that `matcher` keeps. Each
/// folder's files are kept largest first, so this reads only the first few
/// of each (section 7.5). Only folders whose listing has ended are read:
/// their files stay where they are until a change the feed records, where a
/// folder still being listed sorts them as it ends. With `show_added`, the
/// disk is asked when each was put in its folder.
fn largest(tree: &Tree, matcher: Option<&Matcher>, dir: DirId, show_added: bool, cancel: &Cancel) -> Option<Listed> {
    let mut found: Vec<(u64, Row)> = Vec::new();
    let mut stack = vec![dir];
    while let Some(d) = stack.pop() {
        if cancel.is_cancelled() {
            return None;
        }
        stack.extend(tree.children(d));
        if !tree.flags(d).contains(DirFlags::LISTED) {
            continue;
        }
        let floor = if found.len() >= LARGEST {
            found[LARGEST - 1].0
        } else {
            0
        };
        let test = matcher.map(|m| m.in_dir(tree, d));
        let before = found.len();
        for place in model::largest_files(tree, test.as_ref(), d, LARGEST) {
            let size: u64 = tree.stats_at(d, place..place + 1).map(|f| f.allocated).sum();
            if found.len() >= LARGEST && size <= floor {
                break;
            }
            found.push((size, Row::File { dir: d, place }));
        }
        // Most folders hold none that big: nothing to put in order.
        if found.len() > before {
            found.sort_by_key(|f| std::cmp::Reverse(f.0));
            found.truncate(LARGEST);
        }
    }
    let largest = found.first().map_or(0, |f| f.0);
    let rows: Vec<Row> = found.into_iter().map(|(_, r)| r).collect();
    let items: Vec<Item> = rows
        .iter()
        .map(|&r| match r {
            Row::File { dir, place } => model::file_entry(dir, &tree.file(dir, place)).item,
            Row::Dir(d) => Item::Dir(d),
        })
        .collect();
    let mut added = BTreeMap::new();
    for (&row, &item) in rows.iter().zip(&items).filter(|_| show_added) {
        if cancel.is_cancelled() {
            return None;
        }
        if let Row::File { dir, place } = row {
            let path = names::join([tree.path(dir).as_slice(), &tree.file(dir, place).name]);
            let at = added::of(&PathBuf::from(names::to_os(&path)));
            added.extend(at.map(|at| (item, at)));
        }
    }
    Some(Listed {
        rows,
        items,
        largest,
        added,
    })
}

/// Drops the rows `change` may have left naming files that moved or went:
/// those of a folder read again or with files taken out, and any below a
/// folder folded, taken out, or scanned afresh.
fn drop_moved(listed: &mut Listed, tree: &Tree, change: Change) {
    let moved = |dir: DirId| {
        !tree.is_live(dir)
            || match change {
                Change::Listed(x) | Change::Files(x) => dir == x,
                Change::Folded(x) | Change::Scanning(x) => {
                    std::iter::successors(Some(dir), |&d| tree.parent(d)).any(|d| d == x)
                }
                Change::Removed { dir: gone, .. } => dir == gone,
                Change::Scanned(_) => false,
            }
    };
    let keep: Vec<bool> = listed
        .rows
        .iter()
        .map(|&r| match r {
            Row::File { dir, .. } | Row::Dir(dir) => !moved(dir),
        })
        .collect();
    let mut i = 0;
    listed.rows.retain(|_| (keep[i], i += 1).0);
    let mut i = 0;
    listed.items.retain(|_| (keep[i], i += 1).0);
}

/// `dir/name`, from `top` down, made safe to print.
fn relative_path(tree: &Tree, top: DirId, row: Row) -> String {
    let (dir, name) = match row {
        Row::Dir(d) => (tree.parent(d).unwrap_or(d), Name::from(tree.name(d))),
        Row::File { dir, place } => (dir, tree.file(dir, place).name),
    };
    let mut parts: Vec<&[u8]> = std::iter::successors(Some(dir), |&d| tree.parent(d))
        .take_while(|&d| d != top)
        .map(|d| tree.name(d))
        .collect();
    parts.reverse();
    parts.push(&name);
    names::escape(&tss_scan::names::join(parts)).into_owned()
}

/// What the ncdu tab's keys do (`keys`).
pub fn act(app: &mut App, action: Action) {
    let Some(view) = app.view() else {
        return;
    };
    // What the keys need of the rows, taken before anything changes them:
    // the row the cursor moves to, and the one it is on.
    let (moved, current) = {
        let listed = app.list.listed(view, app.cwd, app.now);
        let cur = app
            .selected
            .and_then(|s| listed.items.iter().position(|&i| i == s))
            .unwrap_or(0);
        let last = listed.items.len().saturating_sub(1);
        let at = |i: usize| listed.rows.get(i).copied().zip(listed.items.get(i).copied());
        let to = crate::keys::moved(action, cur, last, app.list.page);
        (to.map(at), at(cur))
    };
    if let Some(to) = moved {
        if let Some((_, item)) = to {
            app.selected = Some(item);
        }
        return;
    }
    match action {
        Action::Open => match current {
            Some((Row::Dir(d), _)) => app.open(d, None),
            Some((Row::File { dir, .. }, item)) if app.list.largest => {
                app.list.largest = false;
                app.open(dir, Some(item));
            }
            _ => {}
        },
        Action::Parent => app.go_up(),
        // The largest files are by size alone: sorting, or folders first,
        // or hidden files, would change nothing.
        Action::Sort(_) | Action::FoldersFirst | Action::ShowHidden if app.list.largest => {
            app.say(app.words.message.largest_by_size);
        }
        Action::Sort(by) => app.sort_by(by),
        Action::FoldersFirst => {
            app.list.dirs_first = !app.list.dirs_first;
            app.save(&NCDU_FOLDERS_FIRST, &app.list.dirs_first.clone());
            let m = &app.words.message;
            app.say(if app.list.dirs_first {
                m.folders_first
            } else {
                m.folders_mixed
            });
        }
        Action::ShowItems => {
            app.list.show_count = !app.list.show_count;
            app.save(&NCDU_SHOW_ITEMS, &app.list.show_count.clone());
        }
        Action::ShowModified => {
            app.list.show_mtime = !app.list.show_mtime;
            app.save(&NCDU_SHOW_MODIFIED, &app.list.show_mtime.clone());
        }
        Action::ShowAdded if !app.list.dated => app.say(app.words.message.no_added),
        Action::ShowAdded => {
            app.list.show_added = !app.list.show_added;
            app.save(&NCDU_SHOW_ADDED, &app.list.show_added.clone());
            // The largest files' are asked for as they are worked out.
            app.list.rows.get_mut().largest.redo();
        }
        Action::ShowHidden => {
            app.list.hide_hidden = !app.list.hide_hidden;
            let hidden = if app.list.hide_hidden {
                Hidden::Hide
            } else {
                Hidden::Show
            };
            app.save(&NCDU_HIDDEN, &hidden);
            let m = &app.words.message;
            app.say(if app.list.hide_hidden {
                m.hidden_left_out
            } else {
                m.hidden_shown
            });
        }
        Action::Largest => {
            app.list.largest = !app.list.largest;
            app.list.scroll = 0;
            let what = if app.list.largest {
                app.words.message.largest
            } else {
                app.words.message.folder_contents
            };
            let said = tss_strings::fill(app.words.message.showing, &[("what", &what)]);
            app.say(said);
        }
        _ => {}
    }
}

/// A click on row `i`: chooses it, and opens a folder on a double click.
pub fn click(app: &mut App, i: usize, double: bool) {
    let Some(view) = app.view() else {
        return;
    };
    let Some((row, item)) = ({
        let listed = app.list.listed(view, app.cwd, app.now);
        listed.rows.get(i).copied().zip(listed.items.get(i).copied())
    }) else {
        return;
    };
    app.selected = Some(item);
    if let (true, Row::Dir(d)) = (double, row) {
        app.open(d, None);
    }
}

/// The eight steps of a braille bar's last cell, lit from the middle out.
const BRAILLE: [&str; 9] = [" ", "⠂", "⠆", "⠇", "⡇", "⡗", "⡷", "⡿", "⣿"];

/// The graph column: `[`, 14 cells, `]`.
const BAR_W: u16 = 16;

/// Draws the list in `r`.
pub fn draw(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    let words = app.words;
    let claims = crate::queued::Claims::of(app);
    ui::fill(buf, r, th.bg);
    let Some(tree) = app.engine.tree() else {
        return;
    };
    if r.height == 0 || r.width < 30 {
        return;
    }
    // In the shortest windows the rows come before the headings and the
    // totals.
    let (above, below) = (u16::from(r.height > 2), u16::from(r.height > 3));
    let view = app.filter.view(tree);
    let (cur, chosen) = {
        let listed = app.list.listed(view, app.cwd, app.now);
        let cur = app
            .selected
            .and_then(|s| listed.items.iter().position(|&i| i == s))
            .unwrap_or(0)
            .min(listed.items.len().saturating_sub(1));
        (cur, listed.items.get(cur).copied())
    };
    // The row the cursor shows is the one chosen, so the keys act on it;
    // with nothing showing, nothing is.
    let unasked = app.selected.is_none() || app.selected == app.list.unasked;
    app.list.unasked = chosen.filter(|_| unasked && app.list.undated(app.cwd));
    app.selected = chosen;
    let body = usize::from(r.height - above - below);
    app.list.page = body;
    if cur < app.list.scroll {
        app.list.scroll = cur;
    } else if cur >= app.list.scroll + body {
        app.list.scroll = cur + 1 - body;
    }
    let scroll = app.list.scroll;
    let listed = app.list.listed(view, app.cwd, app.now);
    let rows = &listed.rows;
    // Only the rows on screen are read whole.
    let shown = scroll.min(rows.len())..(scroll + body).min(rows.len());
    let entries: Vec<(usize, Entry<'_>)> = shown.clone().map(|i| (i, rows[i].entry(view))).collect();
    let columns = Columns::fitting(&app.list, r.width);
    // Sizes on screen may have grown since the rows were sorted.
    let largest = entries
        .iter()
        .map(|(_, e)| e.allocated)
        .fold(listed.largest, u64::max)
        .max(1);
    let here = view.dir_entry(app.cwd);
    let total = here.allocated.max(1);

    if above > 0 {
        headings(app, buf, r, &columns);
    }
    let top = r.y + above;
    app.regions.list = Some((Rect::new(r.x, top, r.width, body as u16), scroll));

    let now_secs = tss_os::time::unix_now();
    for (i, e) in entries.iter().map(|(i, e)| (*i, e)) {
        let y = top + (i - scroll) as u16;
        let marked = app.marks.contains(&e.item);
        let fate = claims.fate(tree, e.item);
        let look = th.row(i == cur, marked).going(fate.is_some());
        let bg = look.bg;
        ui::fill(buf, Rect::new(r.x, y, r.width, 1), bg);
        if marked && !th.inverts_marks() {
            ui::put(buf, r.x + 1, y, "●", 1, Ink::new(th.accent, bg));
        }
        // Filtered, a folded folder's size is unknown until it is opened.
        let unknown = view.size_unknown(e);
        let mut x = r.x + 2;
        let size = if unknown {
            "?".to_owned()
        } else {
            text::size(e.allocated)
        };
        x = ui::put(buf, x, y, &format!("{size:>10}"), 10, Ink::new(look.text, bg)) + 1;
        if columns.graph {
            let fill = match th.list_kind {
                _ if look.inverted => look.text,
                Some((folder, file)) => if e.is_dir() { folder } else { file }.to_rgb(),
                None => th.class_lch(e.class()).to_rgb(),
            };
            bar(&th, buf, x, y, e.allocated as f64 / largest as f64, fill, look);
            x += BAR_W + 1;
        }
        if columns.share {
            let pct = if unknown {
                "?".to_owned()
            } else {
                format!("{:.1}%", 100.0 * e.allocated as f64 / total as f64)
            };
            x = ui::put(buf, x, y, &format!("{pct:>6}"), 6, Ink::new(look.dim, bg)) + 1;
        }
        if columns.count {
            let items = if unknown { "?".to_owned() } else { text::count(e.items) };
            x = ui::put(buf, x, y, &format!("{items:>9}"), 9, Ink::new(look.dim, bg)) + 1;
        }
        if columns.modified {
            let days = now_secs.saturating_sub(e.mtime) / 86_400;
            x = ui::put(
                buf,
                x,
                y,
                &format!("{:>11}", text::age(days)),
                11,
                Ink::new(look.dim, bg),
            ) + 1;
        }
        if columns.added {
            // Blank until it is known, and where the disk doesn't say.
            let age = app.list.added(&listed, app.cwd, e).map_or(String::new(), |at| {
                text::age(now_secs.saturating_sub(at.div_euclid(1_000_000_000)) / 86_400)
            });
            x = ui::put(buf, x, y, &format!("{age:>11}"), 11, Ink::new(look.dim, bg)) + 1;
        }
        let (flag, colour) = flag(tree, e, &th);
        let colour = if look.inverted { look.text } else { colour };
        x = ui::put(buf, x, y, flag, 1, Ink::new(colour, bg)) + 1;
        let mut name = if app.list.largest {
            relative_path(tree, app.cwd, rows[i])
        } else {
            names::escape(&e.name).into_owned()
        };
        if e.is_dir() {
            name.push('/');
        }
        let ink = if e.is_dir() {
            Ink::new(look.text, bg).bold()
        } else {
            Ink::new(look.text, bg)
        };
        // What becomes of it, beside its name.
        let word = fate.map_or("", |f| f.word(words));
        let kept = if word.is_empty() {
            0
        } else {
            text::width(word) as u16 + 2
        };
        let room = r.right().saturating_sub(x + 1 + kept);
        let x = ui::put(buf, x, y, &text::truncate_middle(&name, usize::from(room)), room, ink);
        if kept > 0 {
            ui::put(
                buf,
                x + 2,
                y,
                word,
                r.right().saturating_sub(x + 3),
                Ink::new(th.warn, bg).bold(),
            );
        }
        if e.is_dir() && e.flags.contains(Flags::SCANNING) {
            let spin = ui::spinner(app.now, th.ascii);
            let ink = if look.inverted { look.text } else { th.warn };
            ui::put(buf, r.right() - 2, y, spin, 1, Ink::new(ink, bg));
        }
    }
    panes::edge(buf, r.right() - 1, (top, body as u16), &shown, rows.len(), th.dim);
    // The largest files being worked out, none yet: said, not an empty list.
    if app.list.largest && rows.is_empty() && app.list.working() {
        let s = format!("{} {}", ui::spinner(app.now, th.ascii), words.ncdu.largest_working);
        ui::put(
            buf,
            r.x + 2,
            top,
            &s,
            r.width.saturating_sub(4),
            Ink::new(th.dim, th.bg),
        );
    }
    // The footer, as in ncdu.
    if below == 0 {
        return;
    }
    let fy = r.bottom() - 1;
    ui::fill(buf, Rect::new(r.x, fy, r.width, 1), th.panel);
    let (disk, apparent, items) = (
        text::size(here.allocated),
        text::size(here.apparent),
        text::count(here.items),
    );
    let totals = tss_strings::fill(
        words.ncdu.totals,
        &[("disk", &disk), ("apparent", &apparent), ("items", &items)],
    );
    ui::put(buf, r.x, fy, &format!(" {totals}"), r.width, Ink::new(th.dim, th.panel));
}

/// Which columns show beside the names, in a list too narrow for all.
struct Columns {
    count: bool,
    modified: bool,
    added: bool,
    share: bool,
    graph: bool,
}

impl Columns {
    /// Those a list `width` wide has room for: first what a key asked for,
    /// then the share, and the graph last, a name keeping
    /// [`ui::NAME_WIDTH`].
    fn fitting(list: &ListState, width: u16) -> Columns {
        // The margins, the size and the flag.
        let mut left = width.saturating_sub(16 + ui::NAME_WIDTH);
        let mut fits = |wanted: bool, wide: u16| {
            let fits = wanted && wide <= left;
            left -= if fits { wide } else { 0 };
            fits
        };
        Columns {
            count: fits(list.show_count, 10),
            modified: fits(list.show_mtime, 12),
            added: fits(list.show_added, 12),
            share: fits(true, 7),
            graph: fits(true, BAR_W + 1),
        }
    }
}

/// The column headings, the one the list is sorted by with which way:
/// sizes, counts and dates go down from the first row, or up; names go A to
/// Z, up, or back.
fn headings(app: &App, buf: &mut Buffer, r: Rect, columns: &Columns) {
    let (w, list) = (&app.words.ncdu, &app.list);
    let head = Ink::new(app.theme.faint, app.theme.bg);
    let way = if list.reverse == (list.sort == NcduSort::Name) {
        w.descending
    } else {
        w.ascending
    };
    let heading = |name: &str, by: NcduSort| match list.sort == by && !list.largest {
        true => format!("{name} {way}"),
        false => name.to_owned(),
    };
    let size = heading(w.size, NcduSort::Size);
    let mut x = ui::put(buf, r.x + 2, r.y, &format!("{size:>10}"), 10, head) + 1;
    if columns.graph {
        ui::put(buf, x, r.y, w.graph, BAR_W, head);
        x += BAR_W + 1;
    }
    if columns.share {
        x = ui::put(buf, x, r.y, &format!("{:>6}", "%"), 6, head) + 1;
    }
    if columns.count {
        let items = heading(w.items, NcduSort::Items);
        x = ui::put(buf, x, r.y, &format!("{items:>9}"), 9, head) + 1;
    }
    if columns.modified {
        let modified = heading(w.modified, NcduSort::Modified);
        x = ui::put(buf, x, r.y, &format!("{modified:>11}"), 11, head) + 1;
    }
    if columns.added {
        let added = heading(w.added, NcduSort::Added);
        x = ui::put(buf, x, r.y, &format!("{added:>11}"), 11, head) + 1;
    }
    let title = if list.largest {
        w.largest.to_owned()
    } else {
        heading(w.name, NcduSort::Name)
    };
    ui::put(buf, x + 2, r.y, &title, r.right().saturating_sub(x + 2), head);
}

/// The flag column (section 7.2): `!` unreadable, `.` unreadable below,
/// `<` excluded, `>` another file system, `^` a firmlink's target, `~`
/// folded by the memory limit, `@` a link or special file, `H` a file with
/// other names, `e` an empty folder.
fn flag(tree: &Tree, e: &Entry<'_>, th: &Theme) -> (&'static str, crate::color::Rgb) {
    let f = e.flags;
    if f.contains(Flags::UNREADABLE) {
        ("!", th.error)
    } else if f.contains(Flags::ERROR_BELOW) {
        (".", th.error)
    } else if f.contains(Flags::EXCLUDED) {
        ("<", th.dim)
    } else if f.contains(Flags::OTHER_FS) {
        (">", th.dim)
    } else if f.contains(Flags::FIRMLINK) {
        ("^", th.dim)
    } else if f.contains(Flags::FOLDED) {
        ("~", th.dim)
    } else if matches!(e.kind, model::Kind::Symlink | model::Kind::Other) {
        ("@", th.dim)
    } else if f.contains(Flags::HARD_LINKED) {
        ("H", th.dim)
    } else if let Item::Dir(d) = e.item
        && !f.contains(Flags::SCANNING)
        && tree.children(d).next().is_none()
        && tree.file_count(d) == 0
    {
        ("e", th.dim)
    } else {
        (" ", th.dim)
    }
}

/// One row's graph, on a row drawn as `look` says: braille over unlit
/// dots, or ncdu's `[###   ]`.
fn bar(th: &Theme, buf: &mut Buffer, x: u16, y: u16, frac: f64, fill: crate::color::Rgb, look: RowLook) {
    let inner = usize::from(BAR_W - 2);
    let frac = frac.clamp(0.0, 1.0);
    let bg = look.bg;
    match th.bars {
        Bars::Classic => {
            let n = (frac * inner as f64).round() as usize;
            let s = format!("[{}{}]", "#".repeat(n), " ".repeat(inner - n));
            let ink = if look.inverted { look.text } else { th.classic_bar };
            ui::put(buf, x, y, &s, BAR_W, Ink::new(ink, bg));
        }
        Bars::Braille => {
            let edge = Ink::new(if look.inverted { look.faint } else { th.faint }, bg);
            ui::put(buf, x, y, "[", 1, edge);
            ui::put(buf, x + BAR_W - 1, y, "]", 1, edge);
            let (lit, unlit) = (Ink::new(fill, bg), Ink::new(fill.mix(bg, th.unlit), bg));
            let total = (frac * (inner * 8) as f64).round() as usize;
            for i in 0..inner {
                let k = total.saturating_sub(i * 8).min(8);
                let (s, ink) = if k == 0 { ("⣿", unlit) } else { (BRAILLE[k], lit) };
                ui::put(buf, x + 1 + i as u16, y, s, 1, ink);
            }
        }
    }
}
