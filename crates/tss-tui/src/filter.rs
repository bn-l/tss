//! The filter (plan, section 8.4): `f` opens a drawer like the options',
//! a card over the dimmed tab with a ❯ before the chosen row, one row a
//! condition. `↑` `↓` choose a row and `←` `→` change it; Include and
//! Exclude take typed patterns. Every change shows at once: the list shows
//! only what the filter keeps.
//!
//! What the filter keeps is worked out apart from the tree (section 5.7):
//! on a worker when the filter changes, while the last result shows, and
//! kept up to date with the engine's feed of changes in proportion to each
//! (PLAN_responsive-interface.md, 3.5). A small tree is worked out at once.
//! While a scan runs, whose folders change unrecorded, it is worked out
//! again with at most a tenth of the time.

use std::time::Instant;

use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::debug;
use tss_filter::{BadPattern, Changed, Field, FileClass, Filter, Filtered, Matcher, Sums};
use tss_ingest::{Change, Cursor};
use tss_scan::DirId;
use tss_tree::Tree;

use crate::app::{App, Overlay};
use crate::background::{Pace, Pass, Polled, Running};
use crate::keys::{self, Action, Scope};
use crate::model::View;
use crate::ui::{self, Ink};
use crate::{info, panes, text};
use tss_strings::Strings;

/// The sizes the drawer steps through, in bytes; their names are
/// `filter.sizes` in strings.toml, in the same order.
pub const SIZES: [u64; 6] = [0, 1 << 20, 10 << 20, 100 << 20, 1 << 30, 10 << 30];

/// The ages, in days; their names are `filter.ages`.
pub const AGES: [u32; 7] = [0, 7, 30, 182, 365, 730, 1826];

/// The drawer's width, in columns.
const WIDTH: u16 = 52;

/// Where the values start, past the labels.
const LABELS: u16 = 14;

/// Filtering this many entries or fewer is done at once on the interface
/// thread, well within its budget; more goes to a worker.
const AT_ONCE: u64 = 20_000;

/// What [`FilterState::refresh`] did to what the filter keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Refreshed {
    Nothing,
    /// Followed the tree's changes, which draw their own frame.
    Followed,
    /// Worked out whole: a filter set, or a tree changed beyond following.
    Whole,
}

/// The filter as the interface holds it.
#[derive(Debug)]
pub struct FilterState {
    conditions: Filter,
    /// The steps the drawer offers, with the command line's own values.
    sizes: Vec<u64>,
    ages: Vec<u32>,
    /// What the filter keeps, as last worked out, and where in the engine's
    /// feed it is up to date to.
    filtered: Option<(Filtered, Cursor)>,
    /// The filter being worked out on a worker.
    running: Option<Running<Filtered>>,
    /// Patterns that don't compile: left out until they do.
    bad: Vec<BadPattern>,
    /// The tree as it was last worked out whole: its root's version and its
    /// folder ids.
    seen: Option<(u32, usize)>,
    /// How often it is worked out whole while a scan runs.
    pace: Pace,
    stamp: u64,
    /// The matcher whose result was last kept, with the conditions it is
    /// of: still in force while a fresh scan's tree is filtered by it again.
    /// And how often those conditions have changed.
    in_force: Option<(Filter, Matcher)>,
    in_force_changed: u64,
    /// Folders whose sums were worked out, by views no longer held.
    worked_out: u64,
}

impl FilterState {
    /// The filter the command line gives: a size or age that isn't one of
    /// the drawer's steps becomes one (plan, section 11.1).
    pub fn new(conditions: Filter) -> FilterState {
        let mut sizes = SIZES.to_vec();
        let mut ages = AGES.to_vec();
        if !sizes.contains(&conditions.larger_than) {
            sizes.push(conditions.larger_than);
            sizes.sort_unstable();
        }
        if !ages.contains(&conditions.older_than) {
            ages.push(conditions.older_than);
            ages.sort_unstable();
        }
        FilterState {
            conditions,
            sizes,
            ages,
            filtered: None,
            running: None,
            bad: Vec::new(),
            seen: None,
            pace: Pace::default(),
            stamp: 0,
            in_force: None,
            in_force_changed: 0,
            worked_out: 0,
        }
    }

    /// Folders whose sums were worked out, over every filtering so far:
    /// what filtering has cost.
    pub fn worked_out(&self) -> u64 {
        self.worked_out + self.filtered().map_or(0, Filtered::worked_out)
    }

    pub fn conditions(&self) -> &Filter {
        &self.conditions
    }

    pub fn filtered(&self) -> Option<&Filtered> {
        self.filtered.as_ref().map(|(f, _)| f)
    }

    /// `tree` as the tabs show it, through this filter.
    pub fn view<'t>(&'t self, tree: &'t Tree) -> View<'t> {
        View::new(tree, self.filtered(), self.stamp)
    }

    /// What passes, in all: `None` when nothing is set.
    pub fn passing(&self) -> Option<Sums> {
        self.filtered().map(|f| f.sums(DirId::ROOT))
    }

    /// Puts `conditions` in force: worked out at once for a small tree,
    /// else on a worker, the last result showing meanwhile.
    pub fn set(&mut self, conditions: Filter, pass: &mut Pass<'_>) {
        self.conditions = conditions;
        self.running = None;
        self.stamp += 1;
        match self.compile() {
            Some(matcher) => {
                self.work_out(matcher, pass);
            }
            None => self.keep(None),
        }
    }

    /// Changes whenever what the filter keeps may have.
    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    /// The matcher whose result shows, if a filter is in force, and a
    /// number that changes whenever its conditions do, for what keeps its own copy:
    /// the Duplicates tab's list (plan, section 8.4).
    pub fn in_force(&self) -> (u64, Option<&Matcher>) {
        (self.in_force_changed, self.in_force.as_ref().map(|(_, m)| m))
    }

    /// A worker is working the filter out.
    pub fn running(&self) -> bool {
        self.running.is_some()
    }

    /// The tree was replaced by a fresh scan's: what was worked out for the
    /// old one names other folders.
    pub fn tree_replaced(&mut self) {
        self.running = None;
        self.replace(None);
        self.seen = None;
    }

    /// Brings what the filter keeps up to date with `engine`'s tree: takes
    /// in a worker's result, follows the changes since in proportion to
    /// them, and works it out again whole where it can't, or, while a scan
    /// runs, as often as the filter allows.
    pub fn refresh(&mut self, pass: &mut Pass<'_>) -> Refreshed {
        if !self.conditions.is_active() {
            return Refreshed::Nothing;
        }
        let mut changed = Refreshed::Nothing;
        if let Some(job) = &self.running {
            match job.poll() {
                Polled::Done(f) => {
                    let cursor = job.cursor;
                    self.running = None;
                    self.keep(Some((f, cursor)));
                    self.pace.ended(pass.now);
                    changed = Refreshed::Whole;
                }
                Polled::GaveUp => self.running = None,
                Polled::Running => {}
            }
        }
        let mut again = self.filtered.is_none();
        let engine = &*pass.engine;
        if let (Some((f, cursor)), Some(tree)) = (&mut self.filtered, engine.tree()) {
            match engine.changes_since(*cursor) {
                None => again = true,
                Some(changes) if changes.len() == 0 => {}
                Some(changes) => {
                    if f.follow(tree, &folders_changed(changes), AT_ONCE) {
                        *cursor = engine.feed_now();
                        changed = changed.max(Refreshed::Followed);
                    } else {
                        again = true;
                    }
                }
            }
        }
        // A scan's folders change unrecorded until it ends.
        if pass.scanning
            && self.seen != engine.tree().map(|t| (t.version(DirId::ROOT), t.dir_capacity()))
            && self.pace.due(pass.now)
        {
            again = true;
        }
        if again
            && self.running.is_none()
            && let Some(matcher) = self.compile()
            && self.work_out(matcher, pass)
        {
            changed = Refreshed::Whole;
        }
        if changed != Refreshed::Nothing {
            self.stamp += 1;
        }
        changed
    }

    /// The conditions compiled, those that don't left out until they do;
    /// none if nothing is left in force.
    fn compile(&mut self) -> Option<Matcher> {
        let wall = tss_os::time::unix_now();
        // A pattern half typed doesn't compile: the rest of the filter
        // holds without it.
        let mut usable = self.conditions.clone();
        self.bad.clear();
        let matcher = loop {
            match usable.compile(wall) {
                Ok(m) => break m,
                Err(bad) => {
                    debug!(%bad, "filter pattern left out");
                    usable.field_mut(bad.field).clear();
                    self.bad.push(bad);
                }
            }
        };
        usable.is_active().then_some(matcher)
    }

    /// Works out what `matcher` keeps of `engine`'s tree: at once if it is
    /// small, else on a worker. True if it was done at once.
    fn work_out(&mut self, matcher: Matcher, pass: &mut Pass<'_>) -> bool {
        let engine = &*pass.engine;
        let Some(tree) = engine.tree() else {
            return false;
        };
        self.seen = Some((tree.version(DirId::ROOT), tree.dir_capacity()));
        self.pace.started(pass.now);
        let started = Instant::now();
        if let Some(f) = Filtered::at_once(tree, matcher.clone(), AT_ONCE) {
            self.running = None;
            self.keep(Some((f, engine.feed_now())));
            self.pace.took(started.elapsed().as_secs_f64());
            return true;
        }
        debug!(entries = tree.totals(DirId::ROOT).items, "filtering on a worker");
        self.running = pass.start("filter", move |tree, cancel| {
            Filtered::unless(tree, matcher, || cancel.is_cancelled())
        });
        false
    }

    /// Keeps `filtered`, worked out by the conditions as they are, as what
    /// the filter keeps.
    fn keep(&mut self, filtered: Option<(Filtered, Cursor)>) {
        let now = filtered
            .as_ref()
            .map(|(f, _)| (self.conditions.clone(), f.matcher().clone()));
        let of = |force: &Option<(Filter, Matcher)>| force.as_ref().map(|(c, _)| c.clone());
        self.in_force_changed += u64::from(of(&now) != of(&self.in_force));
        self.in_force = now;
        self.replace(filtered);
    }

    /// Puts `filtered` in the last view's place, counting what that worked
    /// out.
    fn replace(&mut self, filtered: Option<(Filtered, Cursor)>) {
        if let Some((old, _)) = std::mem::replace(&mut self.filtered, filtered) {
            self.worked_out += old.worked_out();
        }
    }

    /// The conditions in a few words, for the breadcrumb: `None` when
    /// nothing is set.
    pub fn summary(&self, words: &Strings, class_name: impl Fn(FileClass) -> &'static str) -> Option<String> {
        let c = &self.conditions;
        if !c.is_active() {
            return None;
        }
        let w = &words.filter;
        let mut parts = Vec::new();
        if let Some(class) = c.class {
            parts.push(class_name(class).to_owned());
        }
        if !c.include.trim().is_empty() {
            parts.push(c.include.trim().to_owned());
        }
        if !c.exclude.trim().is_empty() {
            parts.push(tss_strings::fill(w.summary_exclude, &[("patterns", &c.exclude.trim())]));
        }
        if c.larger_than > 0 {
            parts.push(tss_strings::fill(
                w.summary_bigger,
                &[("size", &size_name(words, c.larger_than))],
            ));
        }
        if c.older_than > 0 {
            parts.push(tss_strings::fill(
                w.summary_older,
                &[("age", &age_name(words, c.older_than))],
            ));
        }
        Some(parts.join(" · "))
    }
}

/// The folders `changes` touched, as a filter's view follows them.
fn folders_changed(changes: impl Iterator<Item = Change>) -> Changed {
    let mut out = Changed::default();
    for change in changes {
        match change {
            Change::Listed(d) | Change::Files(d) | Change::Folded(d) => out.folders.push(d),
            Change::Removed { parent, .. } => out.folders.push(parent),
            Change::Scanning(d) | Change::Scanned(d) => out.below.push(d),
        }
    }
    out
}

/// A size's name: the drawer's for its steps, worked out for any other.
fn size_name(words: &Strings, bytes: u64) -> String {
    SIZES
        .iter()
        .position(|&s| s == bytes)
        .and_then(|i| words.filter.sizes.get(i))
        .map_or_else(|| text::size(bytes), |&s| s.to_owned())
}

fn age_name(words: &Strings, days: u32) -> String {
    AGES.iter()
        .position(|&a| a == days)
        .and_then(|i| words.filter.ages.get(i))
        .map_or_else(|| text::age(i64::from(days)), |&s| s.to_owned())
}

/// One row of the drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Type,
    Include,
    Exclude,
    Larger,
    Older,
}

/// Top to bottom: the type, the names, then the size and age.
const ROWS: [Row; 5] = [Row::Type, Row::Include, Row::Exclude, Row::Larger, Row::Older];

impl Row {
    /// The condition typed into, if it is one.
    fn field(self) -> Option<Field> {
        match self {
            Row::Include => Some(Field::Include),
            Row::Exclude => Some(Field::Exclude),
            _ => None,
        }
    }

    fn label(self, words: &Strings) -> &'static str {
        let w = &words.filter;
        match self {
            Row::Type => w.file_type,
            Row::Include => w.include,
            Row::Exclude => w.exclude,
            Row::Larger => w.bigger,
            Row::Older => w.older,
        }
    }
}

/// True when the cursor's row, `row`, takes typing: there the tab keys
/// are letters too.
pub fn typing(row: usize) -> bool {
    ROWS.get(row).is_some_and(|r| r.field().is_some())
}

/// A picked row's choices, and which is in force.
fn choices(app: &App, r: Row) -> (Vec<String>, usize) {
    let f = &app.filter;
    let c = &f.conditions;
    match r {
        Row::Type => {
            let mut all = vec![app.words.filter.any.to_owned()];
            all.extend(FileClass::FILES.map(|k| info::class_name(app, k).to_owned()));
            let at = c
                .class
                .and_then(|k| FileClass::FILES.iter().position(|&x| x == k))
                .map_or(0, |i| i + 1);
            (all, at)
        }
        Row::Larger => (
            f.sizes.iter().map(|&s| size_name(app.words, s)).collect(),
            f.sizes.iter().position(|&s| s == c.larger_than).unwrap_or(0),
        ),
        Row::Older => (
            f.ages.iter().map(|&a| age_name(app.words, a)).collect(),
            f.ages.iter().position(|&a| a == c.older_than).unwrap_or(0),
        ),
        Row::Include | Row::Exclude => (Vec::new(), 0),
    }
}

/// The conditions with picked row `r` moved `by` steps, stopping at the
/// ends.
fn stepped(app: &App, r: Row, by: isize) -> Filter {
    let (all, at) = choices(app, r);
    picked(app, r, at.saturating_add_signed(by).min(all.len().saturating_sub(1)))
}

/// The conditions with picked row `r` on its choice `to`; the first is any.
fn picked(app: &App, r: Row, to: usize) -> Filter {
    let mut c = app.filter.conditions.clone();
    match r {
        Row::Type => c.class = to.checked_sub(1).map(|i| FileClass::FILES[i]),
        Row::Larger => c.larger_than = app.filter.sizes[to],
        Row::Older => c.older_than = app.filter.ages[to],
        Row::Include | Row::Exclude => {}
    }
    c
}

/// The keys while the drawer is open, the cursor on `row`. On a typed row
/// letters, numbers and `Space` are typed and `Backspace` deletes one; any
/// other key, and every key on the other rows, is as `keys` says.
pub fn key(app: &mut App, row: usize, k: KeyEvent) {
    let last = ROWS.len() - 1;
    let mut row = row.min(last);
    let r = ROWS[row];
    let mut c = app.filter.conditions.clone();
    match r.field() {
        Some(field) if keys::typed(c.field_mut(field), &k) => {}
        _ => match keys::action(Scope::Filter, &k) {
            Some(Action::Close) => {
                app.overlay = None;
                return;
            }
            Some(Action::Tab(n)) => app.switch_tab(n),
            Some(Action::Up) => row = row.saturating_sub(1),
            Some(Action::Down) => row = (row + 1).min(last),
            Some(Action::Clear) => c = picked(app, r, 0),
            Some(Action::ClearFilter) => c = tss_filter::Filter::default(),
            Some(Action::Left) => c = stepped(app, r, -1),
            Some(Action::Right) => c = stepped(app, r, 1),
            _ => {}
        },
    }
    if c != app.filter.conditions {
        app.set_filter(c);
    }
    app.overlay = Some(Overlay::Filter { row });
}

/// Text pasted with the cursor on `row`: its first line typed into the row,
/// control characters left out, if the row takes typing. Whether it did.
pub fn paste(app: &mut App, row: usize, text: &str) -> bool {
    let Some(field) = ROWS.get(row).and_then(|r| r.field()) else {
        return false;
    };
    let mut c = app.filter.conditions.clone();
    let line = text.lines().next().unwrap_or_default();
    c.field_mut(field).extend(line.chars().filter(|ch| !ch.is_control()));
    if c != app.filter.conditions {
        app.set_filter(c);
    }
    true
}

/// One line of the drawer.
#[derive(Clone, Copy, PartialEq)]
enum Line {
    Gap,
    Row(Row),
    /// How much the filter lets through.
    Passing,
}

/// The drawer's lines: a gap before the names, before the size, and before
/// what passes.
const LINES: [Line; 9] = [
    Line::Row(Row::Type),
    Line::Gap,
    Line::Row(Row::Include),
    Line::Row(Row::Exclude),
    Line::Gap,
    Line::Row(Row::Larger),
    Line::Row(Row::Older),
    Line::Gap,
    Line::Passing,
];

/// Draws the drawer over `area`, the cursor on `row`.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    let th = &app.theme;
    let w = &app.words.filter;
    let row = row.min(ROWS.len() - 1);
    let (inner, edge) = panes::drawer(th, buf, area, WIDTH, w.title);
    let foot = panes::Foot {
        about: if ROWS[row] == Row::Include { w.include_about } else { "" },
        keys: if typing(row) { w.keys_typing } else { w.keys },
        ..panes::Foot::default()
    };
    let space = foot.draw(th, buf, inner, 2);
    let rows = panes::rows_in(space);
    let at = LINES.iter().position(|&l| l == Line::Row(ROWS[row])).unwrap_or(0);
    // What passes is with the last row, so `↓` reaches it.
    let to = if row + 1 == ROWS.len() { LINES.len() } else { at + 1 };
    let shown = app.scroll.following(at..to, LINES.len(), usize::from(rows.height));
    let x = inner.x + panes::INDENT;
    let labels = if inner.width < 32 { LABELS - 2 } else { LABELS };
    let vx = x + labels;
    let vw = inner.right().saturating_sub(vx);
    for (y, &line) in (rows.y..).zip(&LINES[shown.clone()]) {
        let r = match line {
            Line::Gap => continue,
            Line::Row(r) => r,
            Line::Passing => {
                let passes = match app.filter.passing() {
                    None => w.nothing_set.to_owned(),
                    Some(s) => tss_strings::fill(
                        w.passing,
                        &[("count", &text::count(s.files)), ("size", &text::size(s.allocated))],
                    ),
                };
                let room = inner.right().saturating_sub(x);
                ui::put(buf, x, y, &passes, room, Ink::new(th.dim, th.panel));
                continue;
            }
        };
        let on = r == ROWS[row];
        let bg = if on {
            panes::pointer(th, buf, inner, y)
        } else {
            th.panel
        };
        let label = if on {
            Ink::new(th.text, bg).bold()
        } else {
            Ink::new(th.text, bg)
        };
        ui::put(buf, x, y, r.label(app.words), labels - 1, label);
        let Some(field) = r.field() else {
            let (all, at) = choices(app, r);
            let v = all.get(at).map_or("", String::as_str);
            let arrowed = format!("‹ {v} ›");
            if on {
                let fits = text::width(&arrowed) <= usize::from(vw);
                let v = if fits { &arrowed } else { v };
                ui::put(buf, vx, y, v, vw, Ink::new(th.accent, bg).bold());
            } else {
                let ink = if at == 0 { th.faint } else { th.text };
                ui::put(buf, vx + 2, y, v, vw.saturating_sub(2), Ink::new(ink, bg));
            }
            continue;
        };
        typed(app, buf, Rect::new(vx, y, vw, 1), field, on);
    }
    panes::more(app, buf, space, edge, &shown, LINES.len(), "");
}

/// A typed row's patterns with a cursor, or a faint example when empty;
/// in the error colour while they don't compile.
fn typed(app: &App, buf: &mut Buffer, at: Rect, field: Field, on: bool) {
    let th = &app.theme;
    let w = &app.words.filter;
    let text = app.filter.conditions.field(field);
    let bad = app.filter.bad.iter().any(|b| b.field == field);
    let x = if text.is_empty() && !on {
        let example = match field {
            Field::Include => w.include_example,
            Field::Exclude => w.exclude_example,
        };
        ui::put(
            buf,
            at.x + 2,
            at.y,
            example,
            at.width.saturating_sub(2),
            Ink::new(th.faint, th.panel),
        )
    } else {
        let ink = if bad { th.error } else { th.text };
        // The end of what is typed shows, as it is typed.
        let room = usize::from(at.width.saturating_sub(3));
        let shown = text::truncate_start(text, room);
        ui::put(
            buf,
            at.x + 2,
            at.y,
            &shown,
            at.width.saturating_sub(2),
            Ink::new(ink, th.panel),
        )
    };
    if on {
        ui::put(buf, x, at.y, "▏", 1, Ink::new(th.accent, th.panel));
    }
}
