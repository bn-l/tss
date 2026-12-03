//! The filter drawer (`f`): conditions every tab applies, kept when the
//! drawer closes. There is no language: names take `*` patterns, as in a
//! shell or `.gitignore`, and everything else is picked from fixed steps.
//!
//! In the studies a filter lights what passes (the ncdu list hides the
//! rest); it doesn't yet re-measure the folders.

use std::collections::HashSet;

use crossterm::event::{KeyCode, KeyEvent};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_demo::{DEMO_NOW, DemoTree};
use tss_model::{FileClass, NodeId, SizeMode, TreeRead};

use crate::app::{App, Overlay};
use crate::color::Rgb;
use crate::theme::Theme;
use crate::ui::{self, Ink};
use crate::{panes, text, views};

/// How the filter drawer is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum View {
    /// One line a condition, the value between arrows.
    #[default]
    Steppers,
    /// As the options drawer: each condition's choices side by side on pills.
    Pills,
    /// Steppers under a summary of what passes, with a bar of its share.
    Summary,
    /// Steppers, with the types as a list to tick, each with its colour.
    Swatches,
}

/// One line of the drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Name,
    LeaveOut,
    /// The type, one at a time.
    Type,
    /// One type to tick, in the swatches view.
    Class(FileClass),
    Bigger,
    Older,
}

impl Row {
    fn label(self) -> &'static str {
        match self {
            Row::Name => "Name",
            Row::LeaveOut => "Leave out",
            Row::Type => "Type",
            Row::Class(c) => c.label(),
            Row::Bigger => "Bigger than",
            Row::Older => "Older than",
        }
    }

    /// Typed into, rather than picked.
    fn typed(self) -> bool {
        matches!(self, Row::Name | Row::LeaveOut)
    }

    fn about(self) -> &'static str {
        match self {
            Row::Name => {
                "Only names like these, * standing for any letters: *.mkv, *.mp4. A name ending in / is a folder and everything in it: node_modules/."
            }
            Row::LeaveOut => "Hide names like these, as Name takes them: *.part, .git/.",
            Row::Type => "Only files of this type.",
            Row::Class(_) => "Space ticks the types to keep. With none ticked, every type is kept.",
            Row::Bigger => "Only files at least this big.",
            Row::Older => "Only files not changed for at least this long.",
        }
    }
}

/// The rows of `view`, top to bottom.
fn rows(view: View) -> Vec<Row> {
    let mut out = vec![Row::Name, Row::LeaveOut];
    if view == View::Swatches {
        out.extend(FileClass::FILES.map(Row::Class));
    } else {
        out.push(Row::Type);
    }
    out.extend([Row::Bigger, Row::Older]);
    out
}

/// The sizes to pick from, and their bytes.
pub const SIZES: [(&str, u64); 6] = [
    ("any", 0),
    ("1 MiB", 1 << 20),
    ("10 MiB", 10 << 20),
    ("100 MiB", 100 << 20),
    ("1 GiB", 1 << 30),
    ("10 GiB", 10 << 30),
];

/// The ages to pick from, and their days.
pub const AGES: [(&str, i64); 7] = [
    ("any", 0),
    ("a week", 7),
    ("a month", 30),
    ("6 months", 182),
    ("a year", 365),
    ("2 years", 730),
    ("5 years", 1826),
];

/// The filter's conditions, and what passes them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    /// Comma-separated patterns a name must match one of.
    pub name: String,
    /// Comma-separated patterns no name may match.
    pub leave_out: String,
    /// The types to keep; none keeps every type.
    pub types: Vec<FileClass>,
    /// Places in `SIZES` and `AGES`.
    pub bigger: usize,
    pub older: usize,
    /// Files that pass and the folders above them; None when nothing is set.
    lit: Option<HashSet<NodeId>>,
    /// How many files pass, and their size.
    pub files: u64,
    pub bytes: u64,
    /// Rows whose patterns don't parse.
    pub bad: Vec<Row>,
}

impl Filter {
    pub fn active(&self) -> bool {
        !self.name.trim().is_empty()
            || !self.leave_out.trim().is_empty()
            || !self.types.is_empty()
            || self.bigger > 0
            || self.older > 0
    }

    /// What passes, for the tabs to light; None when nothing is set.
    pub fn lit(&self) -> Option<&HashSet<NodeId>> {
        self.lit.as_ref()
    }

    /// A short account of the conditions, for the breadcrumb bar.
    pub fn summary(&self) -> Option<String> {
        if !self.active() {
            return None;
        }
        let mut parts = Vec::new();
        if !self.name.trim().is_empty() {
            parts.push(self.name.trim().to_string());
        }
        if !self.leave_out.trim().is_empty() {
            parts.push(format!("not {}", self.leave_out.trim()));
        }
        if !self.types.is_empty() {
            parts.push(self.types.iter().map(|c| c.label()).collect::<Vec<_>>().join(" + "));
        }
        if self.bigger > 0 {
            parts.push(format!("≥ {}", SIZES[self.bigger].0));
        }
        if self.older > 0 {
            parts.push(format!("older than {}", AGES[self.older].0));
        }
        Some(parts.join(" · "))
    }

    /// Works out which files pass, across the whole tree.
    pub fn apply(&mut self, t: &DemoTree, mode: SizeMode) {
        self.bad.clear();
        self.files = 0;
        self.bytes = 0;
        if !self.active() {
            self.lit = None;
            return;
        }
        let keep = Patterns::parse(&self.name).map_err(|e| (Row::Name, e));
        let hide = Patterns::parse(&self.leave_out).map_err(|e| (Row::LeaveOut, e));
        for bad in [&keep, &hide].into_iter().filter_map(|r| r.as_ref().err()) {
            tracing::debug!(row = ?bad.0, error = %bad.1, "filter pattern");
            self.bad.push(bad.0);
        }
        let (keep, hide) = (keep.ok().flatten(), hide.ok().flatten());
        let min = SIZES[self.bigger].1;
        let before = DEMO_NOW - AGES[self.older].1 * 86_400;
        let mut lit = HashSet::new();
        for n in 0..t.len() as NodeId {
            if !t.is_present(n) || t.is_dir(n) {
                continue;
            }
            let size = t.size(n, mode);
            let passes = keep.as_ref().is_none_or(|p| p.matches(t, n))
                && !hide.as_ref().is_some_and(|p| p.matches(t, n))
                && (self.types.is_empty() || self.types.contains(&t.class(n)))
                && size >= min
                && (self.older == 0 || t.mtime(n) < before);
            if passes {
                self.files += 1;
                self.bytes += size;
                let mut at = Some(n);
                while let Some(x) = at.filter(|&x| lit.insert(x)) {
                    at = t.parent(x);
                }
            }
        }
        self.lit = Some(lit);
    }

    /// The text of a typed row.
    fn field(&mut self, r: Row) -> Option<&mut String> {
        match r {
            Row::Name => Some(&mut self.name),
            Row::LeaveOut => Some(&mut self.leave_out),
            _ => None,
        }
    }

    /// The value shown for a picked row.
    fn value(&self, r: Row) -> &'static str {
        match r {
            Row::Type => self.types.first().map_or("any", |c| c.label()),
            Row::Bigger => SIZES[self.bigger].0,
            Row::Older => AGES[self.older].0,
            _ => "",
        }
    }

    /// The choices of a picked row, and which is in force.
    fn choices(&self, r: Row) -> (Vec<&'static str>, usize) {
        match r {
            Row::Type => {
                let mut all = vec!["any"];
                all.extend(FileClass::FILES.map(|c| c.label()));
                let at = self
                    .types
                    .first()
                    .and_then(|c| FileClass::FILES.iter().position(|x| x == c))
                    .map_or(0, |i| i + 1);
                (all, at)
            }
            Row::Bigger => (SIZES.map(|s| s.0).to_vec(), self.bigger),
            Row::Older => (AGES.map(|a| a.0).to_vec(), self.older),
            _ => (Vec::new(), 0),
        }
    }

    /// Moves a picked row's choice by `by`, stopping at the ends.
    fn step(&mut self, r: Row, by: isize) {
        let (all, at) = self.choices(r);
        let to = (at as isize + by).clamp(0, all.len().saturating_sub(1) as isize) as usize;
        match r {
            Row::Type => self.types = to.checked_sub(1).map(|i| FileClass::FILES[i]).into_iter().collect(),
            Row::Bigger => self.bigger = to,
            Row::Older => self.older = to,
            _ => {}
        }
    }

    /// Sets a row back to keeping everything.
    fn clear(&mut self, r: Row) {
        match r {
            Row::Type => self.types.clear(),
            Row::Class(c) => self.types.retain(|&x| x != c),
            Row::Bigger => self.bigger = 0,
            Row::Older => self.older = 0,
            _ => {}
        }
    }
}

/// Compiled name patterns: plain ones match a file's name, ones ending in
/// `/` any folder above it, and ones with a `/` inside its path from `~`.
struct Patterns {
    names: GlobSet,
    folders: GlobSet,
    paths: GlobSet,
}

impl Patterns {
    /// None when `s` holds no pattern.
    fn parse(s: &str) -> Result<Option<Patterns>, globset::Error> {
        let (mut names, mut folders, mut paths) = (GlobSetBuilder::new(), GlobSetBuilder::new(), GlobSetBuilder::new());
        let mut any = false;
        for p in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            any = true;
            let (set, pat) = match p.strip_suffix('/') {
                Some(folder) => (&mut folders, folder),
                None if p.contains('/') => (&mut paths, p),
                None => (&mut names, p),
            };
            set.add(
                GlobBuilder::new(pat)
                    .case_insensitive(true)
                    .literal_separator(true)
                    .build()?,
            );
        }
        if !any {
            return Ok(None);
        }
        Ok(Some(Patterns {
            names: names.build()?,
            folders: folders.build()?,
            paths: paths.build()?,
        }))
    }

    fn matches(&self, t: &DemoTree, n: NodeId) -> bool {
        let name = text::sanitize(t.name(n));
        if self.names.is_match(&name) {
            return true;
        }
        if !self.paths.is_empty() && self.paths.is_match(views::relative_path(t, n, t.root())) {
            return true;
        }
        let mut at = t.parent(n);
        while let Some(p) = at.filter(|&p| p != t.root()) {
            if self.folders.is_match(text::sanitize(t.name(p))) {
                return true;
            }
            at = t.parent(p);
        }
        false
    }
}

/// Keys while the drawer is open. Typed rows take letters; on the others
/// the usual keys move and change, and the tab keys switch tabs.
pub fn key(app: &mut App, row: usize, k: KeyEvent) {
    let all = rows(app.opts.shown.filter);
    let last = all.len() - 1;
    let mut row = row.min(last);
    let r = all[row];
    let typing = r.typed() && matches!(k.code, KeyCode::Char(_) | KeyCode::Backspace);
    if !typing && app.tab_key(k.code) {
        return;
    }
    let f = &mut app.filter;
    let before = f.clone();
    match k.code {
        KeyCode::Esc => {
            app.overlay = None;
            return;
        }
        KeyCode::Char('q' | 'f') if !r.typed() => {
            app.overlay = None;
            return;
        }
        KeyCode::Up => row = row.saturating_sub(1),
        KeyCode::Down => row = (row + 1).min(last),
        KeyCode::Char('k') if !r.typed() => row = row.saturating_sub(1),
        KeyCode::Char('j') if !r.typed() => row = (row + 1).min(last),
        KeyCode::Char(c) if r.typed() => f.field(r).into_iter().for_each(|s| s.push(c)),
        KeyCode::Backspace if r.typed() => f.field(r).into_iter().for_each(|s| {
            s.pop();
        }),
        KeyCode::Backspace => f.clear(r),
        KeyCode::Left | KeyCode::Char('h') => f.step(r, -1),
        KeyCode::Right | KeyCode::Char('l') => f.step(r, 1),
        KeyCode::Enter | KeyCode::Char(' ') => match r {
            Row::Class(c) if f.types.contains(&c) => f.clear(r),
            Row::Class(c) => f.types.push(c),
            _ => f.step(r, 1),
        },
        _ => {}
    }
    if app.filter != before {
        let mode = app.size_mode();
        app.filter.apply(&app.demo.tree, mode);
    }
    app.overlay = Some(Overlay::Filter { row });
}

/// Draws the drawer in the app's chosen view, `row` being the cursor's.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    let view = app.opts.shown.filter;
    let th = &app.theme;
    let all = rows(view);
    let row = row.min(all.len() - 1);
    let w = if view == View::Pills { 60 } else { 52 };
    let inner = panes::drawer(th, buf, area, w, "Filter");
    let mut y = inner.y + 1;
    if view == View::Summary {
        y = summary(app, buf, inner, y) + 1;
    }
    for (i, &r) in all.iter().enumerate() {
        if y + 2 > inner.bottom().saturating_sub(5) {
            break;
        }
        // A gap between the names and the rest, and before the sizes in
        // the swatches view.
        if matches!(r, Row::Type | Row::Bigger) || (r == Row::Class(FileClass::FILES[0])) {
            y += 1;
            if r == Row::Class(FileClass::FILES[0]) {
                panes::section(th, buf, inner.x, y, "Type", inner.width);
                y += 1;
            }
        }
        let on = i == row;
        y = match view {
            View::Pills => pills(app, buf, inner, y, r, on),
            _ => stepper(app, buf, inner, y, r, on),
        };
    }
    if view != View::Summary {
        let passes = passing(&app.filter);
        ui::put(buf, inner.x, y + 1, &passes, inner.width, Ink::new(th.dim, th.panel));
    }
    let keys = if all[row].typed() {
        "type a pattern  ↑↓ choose  esc close"
    } else {
        "↑↓ choose  ←→ change  ⌫ clear  esc close"
    };
    panes::foot(th, buf, inner, all[row].about(), keys);
}

/// "1,204 files pass · 38.2 GiB", or that nothing is set.
fn passing(f: &Filter) -> String {
    if !f.active() {
        return "Nothing set: everything shows.".into();
    }
    format!(
        "{} file{} pass · {}",
        text::count(f.files),
        if f.files == 1 { "" } else { "s" },
        text::size(f.bytes)
    )
}

/// The cursor's mark down the left of the drawer.
fn mark(th: &Theme, buf: &mut Buffer, inner: Rect, y: u16, rows: u16) {
    for k in 0..rows {
        ui::put(
            buf,
            inner.x.saturating_sub(2),
            y + k,
            "▌",
            1,
            Ink::new(th.accent, th.panel),
        );
    }
}

/// A typed row's text with a cursor, or a faint example when empty.
fn field(app: &App, buf: &mut Buffer, at: Rect, r: Row, on: bool, bg: Rgb) {
    let (x, y, w) = (at.x, at.y, at.width);
    let th = &app.theme;
    let f = &app.filter;
    let text = if r == Row::Name { &f.name } else { &f.leave_out };
    let ink = if f.bad.contains(&r) { th.error } else { th.text };
    let x = if text.is_empty() && !on {
        let eg = if r == Row::Name { "*.mkv, *.mp4" } else { "*.part" };
        ui::put(buf, x, y, eg, w, Ink::new(th.faint.mix(bg, 0.3), bg))
    } else {
        ui::put(buf, x, y, text, w, Ink::new(ink, bg))
    };
    if on {
        ui::put(buf, x, y, "▏", 1, Ink::new(th.accent, bg));
    }
}

/// One line: the label, then the value; the cursor's between arrows.
fn stepper(app: &App, buf: &mut Buffer, inner: Rect, y: u16, r: Row, on: bool) -> u16 {
    let th = &app.theme;
    let f = &app.filter;
    if on {
        mark(th, buf, inner, y, 1);
    }
    let vx = inner.x + 14;
    let vw = inner.right().saturating_sub(vx);
    let label = if on {
        Ink::new(th.text, th.panel).bold()
    } else {
        Ink::new(th.text, th.panel)
    };
    match r {
        Row::Class(c) => {
            let ticked = f.types.contains(&c);
            let swatch = Theme::bevelled().class_lch(c).to_rgb();
            ui::put(
                buf,
                inner.x,
                y,
                if ticked { "[x]" } else { "[ ]" },
                3,
                Ink::new(th.dim, th.panel),
            );
            ui::put(buf, inner.x + 4, y, "■", 1, Ink::new(swatch, th.panel));
            ui::put(buf, inner.x + 6, y, r.label(), inner.width.saturating_sub(6), label);
        }
        _ if r.typed() => {
            ui::put(buf, inner.x, y, r.label(), 13, label);
            field(app, buf, Rect::new(vx, y, vw, 1), r, on, th.panel);
        }
        _ => {
            ui::put(buf, inner.x, y, r.label(), 13, label);
            let v = f.value(r);
            if on {
                ui::put(
                    buf,
                    vx,
                    y,
                    &format!("‹ {v} ›"),
                    vw,
                    Ink::new(th.accent, th.panel).bold(),
                );
            } else if v == "any" {
                ui::put(buf, vx + 2, y, v, vw, Ink::new(th.faint, th.panel));
            } else {
                ui::put(buf, vx + 2, y, v, vw, Ink::new(th.text, th.panel));
            }
        }
    }
    y + 1
}

/// The label over its choices on pills, wrapping; a typed row's text in a
/// field. Returns the row after a gap.
fn pills(app: &App, buf: &mut Buffer, inner: Rect, y: u16, r: Row, on: bool) -> u16 {
    let th = &app.theme;
    let label = if on {
        Ink::new(th.text, th.panel).bold()
    } else {
        Ink::new(th.text, th.panel)
    };
    ui::put(buf, inner.x, y, r.label(), inner.width, label);
    let mut y = y + 1;
    if r.typed() {
        let bg = th.chrome_hi.mix(th.panel, if on { 0.0 } else { 0.5 });
        ui::fill(buf, Rect::new(inner.x, y, inner.width, 1), bg);
        field(
            app,
            buf,
            Rect::new(inner.x + 1, y, inner.width.saturating_sub(2), 1),
            r,
            on,
            bg,
        );
        if on {
            mark(th, buf, inner, y - 1, 2);
        }
        return y + 2;
    }
    let (all, at) = app.filter.choices(r);
    let top = y;
    let mut x = inner.x;
    for (j, c) in all.iter().enumerate() {
        let pill = format!(" {c} ");
        let w = text::width(&pill) as u16;
        if x + w > inner.right() {
            x = inner.x;
            y += 1;
        }
        let ink = match (j == at, on) {
            (true, true) => Ink::new(th.accent_text, th.accent).bold(),
            (true, false) => Ink::new(th.text, th.chrome_hi),
            (false, _) => Ink::new(th.dim, th.panel),
        };
        x = ui::put(buf, x, y, &pill, w, ink) + 1;
    }
    if on {
        mark(th, buf, inner, top - 1, y - top + 2);
    }
    y + 2
}

/// What passes, and its share of everything as a bar. Returns the row after.
fn summary(app: &App, buf: &mut Buffer, inner: Rect, y: u16) -> u16 {
    let th = &app.theme;
    let f = &app.filter;
    let t = &app.demo.tree;
    let total = t.size(t.root(), app.size_mode()).max(1);
    let (files, bytes) = if f.active() {
        (f.files, f.bytes)
    } else {
        (t.items(t.root()), total)
    };
    let head = format!("{} files · {}", text::count(files), text::size(bytes));
    ui::put(buf, inner.x, y, &head, inner.width, Ink::new(th.text, th.panel).bold());
    let share = bytes as f64 / total as f64;
    let of = format!("{:.1}% of {}", share * 100.0, text::size(total));
    ui::put(buf, inner.x, y + 1, &of, inner.width, Ink::new(th.dim, th.panel));
    let fill = th.list_kind.map_or(th.accent, |(_, file)| file.to_rgb());
    views::wide_bar(
        th,
        buf,
        Rect::new(inner.x, y + 2, inner.width, 1),
        share,
        fill,
        th.panel,
    );
    y + 4
}
