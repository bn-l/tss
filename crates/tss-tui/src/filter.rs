//! The filter (plan, section 8.4): `f` opens a drawer like the options',
//! a card over the dimmed tab with a ❯ before the chosen row, one row a
//! condition. `↑` `↓` choose a row and `←` `→` change it; Include and
//! Exclude take typed patterns. Every change shows at once: the list shows
//! only what the filter keeps.
//!
//! What the filter keeps is worked out apart from the tree (section 5.7),
//! at once when the filter changes, and again as the scan changes the tree,
//! though then with at most a tenth of the time.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::debug;
use tss_filter::{BadPattern, Field, FileClass, Filter, Filtered, Sums};
use tss_scan::DirId;
use tss_tree::Tree;

use crate::app::{App, Overlay};
use crate::keys::{self, Action, Scope};
use crate::model::View;
use crate::strings::{self, Strings};
use crate::ui::{self, Ink};
use crate::{info, panes, text};

/// The sizes the drawer steps through, in bytes; their names are
/// `filter.sizes` in strings.toml, in the same order.
pub const SIZES: [u64; 6] = [0, 1 << 20, 10 << 20, 100 << 20, 1 << 30, 10 << 30];

/// The ages, in days; their names are `filter.ages`.
pub const AGES: [u32; 7] = [0, 7, 30, 182, 365, 730, 1826];

/// The drawer's width, in columns.
const WIDTH: u16 = 52;

/// Where the values start, past the labels.
const LABELS: u16 = 14;

/// While the scan runs, filtering again takes at most this share of the
/// time, and comes at most this often.
const SHARE: f64 = 0.1;
const EVERY_SECS: f64 = 0.5;

/// The filter as the interface holds it.
#[derive(Debug)]
pub struct FilterState {
    conditions: Filter,
    /// The steps the drawer offers, with the command line's own values.
    sizes: Vec<u64>,
    ages: Vec<u32>,
    filtered: Option<Filtered>,
    /// Patterns that don't compile: left out until they do.
    bad: Vec<BadPattern>,
    /// The tree as it was filtered: its root's version and its folder ids.
    seen: Option<(u32, usize)>,
    /// When it was last filtered, in the interface's seconds, and how long
    /// that took.
    at: f64,
    cost: f64,
    stamp: u64,
    /// Folders whose sums were worked out, over every filtering so far.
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
            bad: Vec::new(),
            seen: None,
            at: 0.0,
            cost: 0.0,
            stamp: 0,
            worked_out: 0,
        }
    }

    /// Folders whose sums were worked out, over every filtering so far:
    /// what filtering has cost.
    pub fn worked_out(&self) -> u64 {
        self.worked_out
    }

    pub fn conditions(&self) -> &Filter {
        &self.conditions
    }

    pub fn filtered(&self) -> Option<&Filtered> {
        self.filtered.as_ref()
    }

    /// `tree` as the tabs show it, through this filter.
    pub fn view<'t>(&'t self, tree: &'t Tree) -> View<'t> {
        View::new(tree, self.filtered.as_ref(), self.stamp)
    }

    /// What passes, in all: `None` when nothing is set.
    pub fn passing(&self) -> Option<Sums> {
        self.filtered.as_ref().map(|f| f.sums(DirId::ROOT))
    }

    /// Filters `tree` again if it changed since it was last: at once,
    /// unless it is `scanning`, when the scan's changes are taken in with at
    /// most a tenth of the time. True when what the filter keeps changed.
    pub fn refresh(&mut self, tree: &Tree, now: f64, scanning: bool) -> bool {
        let seen = (tree.version(DirId::ROOT), tree.dir_capacity());
        if !self.conditions.is_active() || self.seen == Some(seen) {
            return false;
        }
        if scanning && self.seen.is_some() && now - self.at < (self.cost / SHARE).max(EVERY_SECS) {
            return false;
        }
        self.apply(tree, now);
        true
    }

    /// Puts `conditions` in force, filtering `tree` with them at once.
    pub fn set(&mut self, conditions: Filter, tree: Option<&Tree>, now: f64) {
        self.conditions = conditions;
        self.seen = None;
        self.bad.clear();
        self.stamp += 1;
        match tree {
            Some(tree) if self.conditions.is_active() => self.apply(tree, now),
            _ => self.filtered = None,
        }
    }

    fn apply(&mut self, tree: &Tree, now: f64) {
        let started = Instant::now();
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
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
        self.filtered = usable.is_active().then(|| Filtered::new(tree, matcher));
        self.worked_out += self.filtered.as_ref().map_or(0, Filtered::worked_out);
        self.seen = Some((tree.version(DirId::ROOT), tree.dir_capacity()));
        self.at = now;
        self.cost = started.elapsed().as_secs_f64();
        self.stamp += 1;
        debug!(seconds = self.cost, folders = tree.dir_capacity(), "filtered");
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
            parts.push(strings::fill(w.summary_exclude, &[("patterns", &c.exclude.trim())]));
        }
        if c.larger_than > 0 {
            parts.push(strings::fill(
                w.summary_bigger,
                &[("size", &size_name(words, c.larger_than))],
            ));
        }
        if c.older_than > 0 {
            parts.push(strings::fill(
                w.summary_older,
                &[("age", &age_name(words, c.older_than))],
            ));
        }
        Some(parts.join(" · "))
    }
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
    let plain = !k
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
    match (k.code, r.field()) {
        (KeyCode::Char(ch), Some(field)) if plain => c.field_mut(field).push(ch),
        (KeyCode::Backspace, Some(field)) => {
            c.field_mut(field).pop();
        }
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

/// Draws the drawer over `area`, the cursor on `row`.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    let th = &app.theme;
    let w = &app.words.filter;
    let row = row.min(ROWS.len() - 1);
    let inner = panes::drawer(th, buf, area, WIDTH, w.title);
    let x0 = inner.x + panes::INDENT;
    let vx = x0 + LABELS;
    let vw = inner.right().saturating_sub(vx);
    let about = if ROWS[row] == Row::Include { w.include_about } else { "" };
    let limit = panes::foot_top(inner, about);
    let mut y = inner.y + 1;
    for (i, &r) in ROWS.iter().enumerate() {
        // A gap before the names and before the size.
        if matches!(r, Row::Include | Row::Larger) {
            y += 1;
        }
        if y > limit {
            break;
        }
        let on = i == row;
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
        ui::put(buf, x0, y, r.label(app.words), LABELS - 1, label);
        match r.field() {
            Some(field) => typed(app, buf, Rect::new(vx, y, vw, 1), field, on),
            None => {
                let (all, at) = choices(app, r);
                let v = all.get(at).map_or("", String::as_str);
                if on {
                    ui::put(buf, vx, y, &format!("‹ {v} ›"), vw, Ink::new(th.accent, bg).bold());
                } else {
                    let ink = if at == 0 { th.faint } else { th.text };
                    ui::put(buf, vx + 2, y, v, vw.saturating_sub(2), Ink::new(ink, bg));
                }
            }
        }
        y += 1;
    }
    if y < limit {
        let passes = match app.filter.passing() {
            None => w.nothing_set.to_owned(),
            Some(s) => strings::fill(
                w.passing,
                &[("count", &text::count(s.files)), ("size", &text::size(s.allocated))],
            ),
        };
        ui::put(
            buf,
            x0,
            y + 1,
            &passes,
            inner.right().saturating_sub(x0),
            Ink::new(th.dim, th.panel),
        );
    }
    let keys = if typing(row) { w.keys_typing } else { w.keys };
    panes::foot(th, buf, inner, about, keys);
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
