//! The search overlay (`/`): every name in the tree, fuzzy matched as you
//! type, in the ways the studies compare. The tabs light what matches.

use std::collections::HashSet;

use crossterm::event::{KeyCode, KeyEvent};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_model::{NodeId, TreeRead};

use crate::app::{App, Overlay};
use crate::color::Rgb;
use crate::ui::{self, Ink};
use crate::{panes, text, views};

/// How the search is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum View {
    /// A box in the middle: what you type above the best matches.
    #[default]
    Palette,
    /// One line under the tab bar, as a browser's find bar; ↑↓ step
    /// through the matches on the tab itself.
    FindBar,
    /// A drawer down the right, two lines a match; the tab beside it shows
    /// the chosen one.
    Drawer,
    /// A prompt along the bottom with the matches above it, best nearest,
    /// as fzf lays them out.
    Prompt,
}

impl View {
    /// The tab follows the cursor, showing the chosen match.
    fn follows(self) -> bool {
        matches!(self, View::FindBar | View::Drawer)
    }
}

/// A search as typed so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Search {
    pub query: String,
    /// The best matches, best first.
    pub hits: Vec<Hit>,
    /// How many names match in all.
    pub total: usize,
    /// The match the cursor is on.
    pub row: usize,
    /// Every match and the folders above them, for the tabs to light.
    pub lit: HashSet<NodeId>,
}

/// One match.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub node: NodeId,
    /// Which characters of its name matched.
    pub indices: Vec<u32>,
}

/// At most this many matches are listed.
const LISTED: usize = 200;

impl Search {
    /// Matches the query against every name in the tree.
    fn run(&mut self, app: &App) {
        self.hits.clear();
        self.lit.clear();
        self.total = 0;
        self.row = 0;
        if self.query.is_empty() {
            return;
        }
        let t = &app.demo.tree;
        let pattern = Pattern::parse(&self.query, CaseMatching::Smart, Normalization::Smart);
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut chars = Vec::new();
        let mode = app.size_mode();
        let mut found: Vec<(u32, u64, NodeId)> = (0..t.len() as NodeId)
            .filter(|&n| n != t.root() && t.is_present(n))
            .filter_map(|n| {
                let name = text::sanitize(t.name(n));
                let score = pattern.score(Utf32Str::new(&name, &mut chars), &mut matcher)?;
                Some((score, t.size(n, mode), n))
            })
            .collect();
        self.total = found.len();
        for &(_, _, n) in &found {
            let mut at = Some(n);
            while let Some(x) = at.filter(|&x| self.lit.insert(x)) {
                at = t.parent(x);
            }
        }
        found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        found.truncate(LISTED);
        self.hits = found
            .into_iter()
            .map(|(_, _, node)| {
                let name = text::sanitize(t.name(node));
                let mut indices = Vec::new();
                pattern.indices(Utf32Str::new(&name, &mut chars), &mut matcher, &mut indices);
                indices.sort_unstable();
                indices.dedup();
                Hit { node, indices }
            })
            .collect();
        tracing::debug!(query = %self.query, total = self.total, "search");
    }
}

/// Keys while the search is open: typing searches, ↵ goes to the chosen
/// match.
pub fn key(app: &mut App, mut s: Search, k: KeyEvent) {
    let view = app.opts.shown.search;
    let last = s.hits.len().saturating_sub(1);
    // In the prompt the best match is at the bottom, so ↑ goes to worse ones.
    let (up, down) = if view == View::Prompt {
        (KeyCode::Down, KeyCode::Up)
    } else {
        (KeyCode::Up, KeyCode::Down)
    };
    let before = s.row;
    match k.code {
        KeyCode::Esc => {
            app.overlay = None;
            return;
        }
        KeyCode::Enter => {
            if let Some(h) = s.hits.get(s.row) {
                app.show(h.node);
            }
            app.overlay = None;
            return;
        }
        KeyCode::Tab | KeyCode::BackTab => {
            app.tab_key(k.code);
        }
        c if c == up => s.row = s.row.saturating_sub(1),
        c if c == down => s.row = (s.row + 1).min(last),
        KeyCode::Backspace => {
            s.query.pop();
            s.run(app);
        }
        KeyCode::Char(c) => {
            s.query.push(c);
            s.run(app);
        }
        _ => {}
    }
    if view.follows()
        && s.row != before
        && let Some(h) = s.hits.get(s.row)
    {
        app.show(h.node);
    }
    app.overlay = Some(Overlay::Search(Box::new(s)));
}

/// Draws the search in the app's chosen view.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, s: &Search) {
    match app.opts.shown.search {
        View::Palette => palette(app, buf, area, s),
        View::FindBar => find_bar(app, buf, area, s),
        View::Drawer => drawer(app, buf, area, s),
        View::Prompt => prompt(app, buf, area, s),
    }
}

const KEYS: &str = "↑↓ choose  ↵ go  esc close";

/// How many match: "38 of 1,204" for the cursor's place, or "no match".
fn count(s: &Search, place: bool) -> String {
    match (s.query.is_empty(), s.total, place) {
        (true, _, _) => "type a name".into(),
        (false, 0, _) => "no match".into(),
        (false, n, true) => format!("{} of {}", s.row + 1, text::count(n as u64)),
        (false, n, false) => format!("{} match{}", text::count(n as u64), if n == 1 { "" } else { "es" }),
    }
}

/// What has been typed, after `prompt`, with a cursor. Returns the column
/// after it.
fn typed(app: &App, buf: &mut Buffer, at: Rect, prompt: &str, s: &Search, bg: Rgb) -> u16 {
    let (x, y, w) = (at.x, at.y, at.width);
    let th = &app.theme;
    let x = ui::put(buf, x, y, prompt, w, Ink::new(th.accent, bg).bold());
    let x = ui::put(
        buf,
        x,
        y,
        &s.query,
        w.saturating_sub(text::width(prompt) as u16),
        Ink::new(th.text, bg).bold(),
    );
    ui::put(buf, x, y, "▏", 1, Ink::new(th.accent, bg)) + 1
}

/// A match's name, its matched characters in the accent. Returns the column
/// after it.
fn name(app: &App, buf: &mut Buffer, at: Rect, h: &Hit, bg: Rgb, bold: bool) -> u16 {
    let (x, y, max) = (at.x, at.y, at.width);
    let th = &app.theme;
    let t = &app.demo.tree;
    let mut full = text::sanitize(t.name(h.node));
    if t.is_dir(h.node) {
        full.push('/');
    }
    let shown = text::truncate_end(&full, max as usize);
    let mut at = x;
    for (i, c) in shown.chars().enumerate() {
        let hit = h.indices.binary_search(&(i as u32)).is_ok();
        let ink = match (hit, bold) {
            (true, _) => Ink::new(th.accent, bg).bold(),
            (false, true) => Ink::new(th.text, bg).bold(),
            (false, false) => Ink::new(th.text, bg),
        };
        at = ui::put(buf, at, y, c.encode_utf8(&mut [0; 4]), x + max - at, ink);
    }
    at
}

/// The folder a match is in, from `~`.
fn folder(app: &App, h: &Hit) -> String {
    let t = &app.demo.tree;
    match t.parent(h.node) {
        Some(p) if p != t.root() => format!("~/{}", views::relative_path(t, p, t.root())),
        _ => "~".into(),
    }
}

fn size(app: &App, h: &Hit) -> String {
    text::size(app.demo.tree.size(h.node, app.size_mode()))
}

/// The rows of matches from `first`, one line each: name, folder, size.
fn list(app: &App, buf: &mut Buffer, r: Rect, s: &Search, first: usize, upward: bool) {
    let th = &app.theme;
    let name_w = r.width * 2 / 5;
    for (i, h) in s.hits.iter().enumerate().skip(first).take(r.height as usize) {
        let k = (i - first) as u16;
        let y = if upward { r.bottom() - 1 - k } else { r.y + k };
        let bg = panes::cursor_row(th, buf, r, y, i == s.row);
        name(app, buf, Rect::new(r.x + 2, y, name_w, 1), h, bg, i == s.row);
        let size = size(app, h);
        let sx = r.right().saturating_sub(text::width(&size) as u16 + 1);
        let fx = r.x + 4 + name_w;
        let f = text::truncate_middle(&folder(app, h), sx.saturating_sub(fx + 2) as usize);
        ui::put(buf, fx, y, &f, sx.saturating_sub(fx), Ink::new(th.faint, bg));
        ui::put(buf, sx, y, &size, r.right() - sx, Ink::new(th.dim, bg));
    }
}

/// The first row to show so the cursor's stays in `fit` rows.
fn first(s: &Search, fit: usize) -> usize {
    s.row.saturating_sub(fit.saturating_sub(1))
}

/// A: a box in the middle: what you type above the best matches.
fn palette(app: &App, buf: &mut Buffer, area: Rect, s: &Search) {
    let th = &app.theme;
    let r = panes::centred(area, 100, 26);
    let inner = panes::boxed(th, buf, r, "Search", th.accent);
    typed(
        app,
        buf,
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
        "⌕ ",
        s,
        th.panel,
    );
    ui::put_right(
        buf,
        inner.right(),
        inner.y + 1,
        &count(s, false),
        Ink::new(th.dim, th.panel),
    );
    let rule = "─".repeat(inner.width as usize);
    ui::put(
        buf,
        inner.x,
        inner.y + 2,
        &rule,
        inner.width,
        Ink::new(th.faint.mix(th.panel, 0.5), th.panel),
    );
    let rows = Rect::new(inner.x, inner.y + 3, inner.width, inner.height.saturating_sub(5));
    list(app, buf, rows, s, first(s, rows.height as usize), false);
    ui::put(
        buf,
        inner.x,
        inner.bottom().saturating_sub(1),
        KEYS,
        inner.width,
        Ink::new(th.faint, th.panel),
    );
}

/// B: one line under the tab bar; the tab itself shows the matches.
fn find_bar(app: &App, buf: &mut Buffer, area: Rect, s: &Search) {
    let th = &app.theme;
    let r = Rect::new(area.x, area.y + 1, area.width, 1);
    ui::fill(buf, r, th.panel);
    ui::put(buf, r.x, r.y, "▌", 1, Ink::new(th.accent, th.panel));
    let x = typed(app, buf, Rect::new(r.x + 2, r.y, 40, 1), "Find  ", s, th.panel);
    let x = ui::put(
        buf,
        x.max(r.x + 30) + 2,
        r.y,
        &count(s, true),
        16,
        Ink::new(th.dim, th.panel),
    );
    let keys = "↑↓ next  ↵ go  esc close";
    let kx = r.right().saturating_sub(text::width(keys) as u16 + 1);
    ui::put(buf, kx, r.y, keys, r.right() - kx, Ink::new(th.faint, th.panel));
    if let Some(h) = s.hits.get(s.row) {
        let where_ = format!("{}/", folder(app, h));
        let x = ui::put(
            buf,
            x + 3,
            r.y,
            &where_,
            kx.saturating_sub(x + 30),
            Ink::new(th.faint, th.panel),
        );
        let x = name(
            app,
            buf,
            Rect::new(x, r.y, kx.saturating_sub(x + 14), 1),
            h,
            th.panel,
            true,
        );
        ui::put(buf, x + 2, r.y, &size(app, h), 12, Ink::new(th.dim, th.panel));
    }
}

/// C: a drawer down the right, two lines a match.
fn drawer(app: &App, buf: &mut Buffer, area: Rect, s: &Search) {
    let th = &app.theme;
    let inner = panes::drawer(th, buf, area, 58, "Search");
    typed(
        app,
        buf,
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
        "⌕ ",
        s,
        th.panel,
    );
    ui::put(
        buf,
        inner.x,
        inner.y + 2,
        &count(s, false),
        inner.width,
        Ink::new(th.dim, th.panel),
    );
    let top = inner.y + 4;
    let fit = (inner.bottom().saturating_sub(top + 2) / 3) as usize;
    for (i, h) in s.hits.iter().enumerate().skip(first(s, fit)).take(fit) {
        let y = top + (i - first(s, fit)) as u16 * 3;
        let on = i == s.row;
        if on {
            for k in 0..2 {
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
        let size = size(app, h);
        let w = inner.width.saturating_sub(text::width(&size) as u16 + 2);
        name(app, buf, Rect::new(inner.x, y, w, 1), h, th.panel, on);
        ui::put_right(buf, inner.right(), y, &size, Ink::new(th.dim, th.panel));
        let f = text::truncate_middle(&folder(app, h), inner.width as usize);
        ui::put(buf, inner.x, y + 1, &f, inner.width, Ink::new(th.faint, th.panel));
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

/// D: a prompt along the bottom with the matches above it, best nearest.
fn prompt(app: &App, buf: &mut Buffer, area: Rect, s: &Search) {
    let th = &app.theme;
    let h = 14.min(area.height.saturating_sub(4));
    let r = Rect::new(area.x, area.bottom().saturating_sub(1 + h), area.width, h);
    ui::fill(buf, r, th.panel);
    let py = r.bottom() - 1;
    let x = typed(app, buf, Rect::new(r.x + 1, py, r.width / 2, 1), "/ ", s, th.panel);
    ui::put(buf, x + 2, py, &count(s, false), 20, Ink::new(th.dim, th.panel));
    let keys = "↑↓ choose  ↵ go  esc close";
    ui::put_right(buf, r.right() - 1, py, keys, Ink::new(th.faint, th.panel));
    let rows = Rect::new(r.x, r.y, r.width, h.saturating_sub(1));
    list(app, buf, rows, s, first(s, rows.height as usize), true);
}
