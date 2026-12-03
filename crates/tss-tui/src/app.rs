//! The application: state shared by every tab, the clock, and input handling.
//! Drawing lives in `views`.

use std::collections::{HashMap, HashSet};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use tss_demo::{Demo, DemoConfig};
use tss_model::analysis::{DupeReport, Safety, SmartReport};
use tss_model::{NodeId, SizeMode, TreeRead};

use crate::anim::Motion;
use crate::theme::{LookChoice, Theme};
use crate::treemap::{ColorBy, Dir, MapSettings, Treemap};
use crate::{disks, errors, filter, search, settings};

/// The four tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Tree,
    Ncdu,
    Smart,
    Dupes,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Tree, Tab::Ncdu, Tab::Smart, Tab::Dupes];
    pub fn label(self) -> &'static str {
        match self {
            Tab::Tree => "Tree",
            Tab::Ncdu => "ncdu",
            Tab::Smart => "Smart",
            Tab::Dupes => "Duplicates",
        }
    }
    fn index(self) -> usize {
        Tab::ALL.iter().position(|&t| t == self).unwrap_or(0)
    }
}

/// Everything set on the command line.
#[derive(Clone, Debug)]
pub struct Options {
    pub demo: DemoConfig,
    pub tab: Tab,
    pub motion: Motion,
    pub map: MapSettings,
    pub color_by: ColorBy,
    pub fps: u32,
    /// A theme that replaces the chosen look: a named look, or a study's
    /// variant.
    pub custom: Option<Theme>,
    /// Draw only the tab's content, without tab bar, breadcrumb and status bar.
    pub bare: bool,
    /// A folder to open as soon as the scan finds it, by path from the root
    /// (`Music`, `a/b`), so a study can show one folder at any size.
    pub open: Option<&'static str>,
    /// The tree's colours and the ncdu bars the user chose.
    pub look: LookChoice,
    /// How each overlay is shown.
    pub shown: Shown,
}

/// How each overlay is shown: the studies compare the ways.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    pub settings: settings::View,
    pub errors: errors::View,
    pub disks: disks::View,
    pub search: search::View,
    pub filter: filter::View,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            demo: DemoConfig::default(),
            tab: Tab::Tree,
            motion: Motion::Full,
            map: MapSettings::default(),
            color_by: ColorBy::Type,
            fps: 60,
            custom: None,
            bare: false,
            open: None,
            look: LookChoice::default(),
            shown: Shown::default(),
        }
    }
}

/// Sort order of the ncdu list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SortBy {
    #[default]
    Size,
    Name,
    Count,
    Mtime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Graph {
    #[default]
    Both,
    Bar,
    Percent,
}

#[derive(Debug, Default)]
pub struct ListState {
    pub sort: SortBy,
    pub reverse: bool,
    pub dirs_first: bool,
    pub show_count: bool,
    pub show_mtime: bool,
    pub graph: Graph,
    pub largest: bool,
    pub scroll: usize,
    pub cursor: usize,
}

#[derive(Debug, Default)]
pub struct SmartState {
    pub open: HashSet<(&'static str, Safety)>,
    pub closed: HashSet<Safety>,
    pub ticked: HashSet<NodeId>,
    pub preselected: bool,
    pub filter: Option<Safety>,
    pub cursor: usize,
    pub scroll: usize,
    pub goal: Option<u64>,
}

#[derive(Debug, Default)]
pub struct DupesState {
    pub open: HashSet<NodeId>,
    pub cursor: usize,
    pub scroll: usize,
}

/// A modal layer on top of the tabs.
#[derive(Clone, Debug, PartialEq)]
pub enum Overlay {
    Help,
    Confirm {
        nodes: Vec<NodeId>,
        bytes: u64,
    },
    /// The settings screen: the row the cursor is on, and in the palette
    /// view what has been typed to filter it.
    Settings {
        row: usize,
        filter: String,
    },
    /// What couldn't be read, and warnings: the problem the cursor is on.
    Errors {
        row: usize,
    },
    /// Mounted disks: the one the cursor is on.
    Disks {
        row: usize,
    },
    /// Search by name, as typed so far.
    Search(Box<search::Search>),
    /// The filter's conditions: the row the cursor is on.
    Filter {
        row: usize,
    },
}

/// Screen regions from the last frame, for the mouse.
#[derive(Clone, Debug, Default)]
pub struct Regions {
    pub tabs: Vec<(u16, u16, Tab)>,
    pub map: Option<ratatui::layout::Rect>,
    pub list: Option<(ratatui::layout::Rect, usize)>,
    pub rows: Option<(ratatui::layout::Rect, usize)>,
    /// The delete dialog, when the last frame showed it: it can be answered
    /// only then, never before it is seen or when there's no room for it.
    pub dialog: Option<ratatui::layout::Rect>,
}

pub struct App {
    pub demo: Demo,
    pub opts: Options,
    pub theme: Theme,
    pub tab: Tab,
    pub cwd: NodeId,
    pub selected: Option<NodeId>,
    back: Vec<NodeId>,
    fwd: Vec<NodeId>,
    pub expanded: HashSet<NodeId>,
    pub map: Treemap,
    pub list: ListState,
    pub smart: SmartState,
    pub dupes: DupesState,
    pub info: bool,
    pub overlay: Option<Overlay>,
    /// The filter, kept when its drawer closes.
    pub filter: filter::Filter,
    pub hover: Option<NodeId>,
    pub now: f64,
    status: Option<(String, f64)>,
    pub quit: bool,
    pub dirty: bool,
    pub smart_report: SmartReport,
    pub dupe_report: DupeReport,
    reports_at: (u64, f64),
    pub regions: Regions,
    last_click: Option<(f64, u16, u16)>,
    pub frames: u64,
    /// `Options::open` has been opened, or given up on.
    opened: bool,
}

impl App {
    pub fn new(opts: Options) -> App {
        let demo = Demo::new(opts.demo);
        let root = demo.tree.root();
        tracing::info!(entries = demo.tree.len(), seed = opts.demo.seed, "demo tree generated");
        let mut app = App {
            theme: opts.custom.clone().unwrap_or_else(|| Theme::chosen(opts.look)),
            tab: opts.tab,
            cwd: root,
            selected: None,
            back: Vec::new(),
            fwd: Vec::new(),
            expanded: HashSet::new(),
            map: Treemap::new(),
            list: ListState::default(),
            smart: SmartState::default(),
            dupes: DupesState::default(),
            info: false,
            overlay: None,
            filter: filter::Filter::default(),
            hover: None,
            now: 0.0,
            status: None,
            quit: false,
            dirty: true,
            smart_report: SmartReport::default(),
            dupe_report: DupeReport::default(),
            reports_at: (0, -1.0),
            regions: Regions::default(),
            last_click: None,
            frames: 0,
            opened: false,
            demo,
            opts,
        };
        app.refresh_reports(true);
        app
    }

    pub fn size_mode(&self) -> SizeMode {
        self.opts.map.size_mode
    }

    pub fn scanning(&self) -> bool {
        self.demo.scanning()
    }

    pub fn status(&self) -> Option<&str> {
        self.status
            .as_ref()
            .filter(|(_, until)| *until > self.now)
            .map(|(s, _)| s.as_str())
    }

    pub fn say(&mut self, s: impl Into<String>) {
        let s = s.into();
        tracing::debug!(status = %s);
        self.status = Some((s, self.now + 4.0));
        self.dirty = true;
    }

    /// Advances the clock to `now` seconds.
    pub fn tick(&mut self, now: f64) {
        let dt = (now - self.now).clamp(0.0, 0.25);
        self.now = now;
        if self.demo.advance(dt) {
            self.dirty = true;
        }
        self.refresh_reports(false);
        if self.status.as_ref().is_some_and(|(_, until)| *until <= self.now) {
            self.status = None;
            self.dirty = true;
        }
        if let Some(sel) = self.selected
            && !self.demo.tree.is_present(sel)
        {
            self.selected = None;
        }
        self.open_pending();
    }

    /// Opens `Options::open` once the scan has found it, from the root only,
    /// so the user can still move about afterwards.
    fn open_pending(&mut self) {
        let Some(path) = self.opts.open.filter(|_| !self.opened) else {
            return;
        };
        let t = &self.demo.tree;
        let found = path
            .split('/')
            .filter(|s| !s.is_empty())
            .try_fold(t.root(), |dir, name| {
                t.children(dir)
                    .iter()
                    .copied()
                    .find(|&c| t.is_dir(c) && t.name(c) == name.as_bytes())
            });
        match found {
            Some(dir) => {
                self.opened = true;
                tracing::info!(path, "opening the folder asked for");
                if self.cwd == t.root() {
                    self.set_cwd(dir, None);
                }
            }
            None if !self.scanning() => {
                self.opened = true;
                tracing::warn!(path, "the folder asked for is not in the tree");
            }
            None => {}
        }
    }

    fn refresh_reports(&mut self, force: bool) {
        let v = self.demo.tree.version();
        let due = self.now - self.reports_at.1 >= 0.2;
        if force || (due && (v != self.reports_at.0 || self.demo.hashing())) {
            self.smart_report = self.demo.smart();
            self.dupe_report = self.demo.dupes();
            self.reports_at = (v, self.now);
            self.dirty = true;
        }
    }

    /// True if the screen must be drawn now: something changed or is moving.
    pub fn wants_draw(&self) -> bool {
        self.dirty || self.map.animating(self.now) || self.scanning() || self.demo.hashing()
    }

    /// Seconds until the app next needs the clock: a frame of an animation, a
    /// step of the scan, or a check for live changes. Idle, nothing is drawn.
    pub fn next_wake_in(&self) -> f64 {
        let fps = self.opts.fps.max(1) as f64;
        if self.dirty {
            0.0
        } else if self.map.animating(self.now) {
            1.0 / fps
        } else if self.scanning() || self.demo.hashing() {
            1.0 / 30.0_f64.min(fps)
        } else {
            0.25
        }
    }

    /// Starts the demo again: a fresh tree and a new simulated scan. Display
    /// settings changed since opening (theme, detail, colours) are kept.
    pub fn restart(&mut self) {
        let now = self.now;
        let theme = self.theme.clone();
        let mut opts = self.opts.clone();
        opts.tab = self.tab;
        tracing::info!("demo restarted");
        *self = App::new(opts);
        self.theme = theme;
        self.now = now;
        self.say("rescanning · demo: the simulated scan starts again");
    }

    // ----- navigation -----

    /// Opens `n`'s folder with `n` selected.
    pub fn show(&mut self, n: NodeId) {
        if let Some(p) = self.demo.tree.parent(n) {
            self.set_cwd(p, Some(n));
            self.selected = Some(n);
        }
    }

    pub fn set_cwd(&mut self, dir: NodeId, select: Option<NodeId>) {
        if dir == self.cwd {
            return;
        }
        self.back.push(self.cwd);
        self.fwd.clear();
        self.cwd = dir;
        self.selected = select;
        self.list.scroll = 0;
        self.smart.cursor = 0;
        self.dupes.cursor = 0;
        self.dirty = true;
    }

    pub fn zoom_in(&mut self, node: NodeId) {
        if !self.demo.tree.is_dir(node) {
            return;
        }
        self.map.zoom_in_hint(node);
        let first = self.largest_child(node);
        self.set_cwd(node, first);
    }

    pub fn zoom_out(&mut self) {
        let Some(parent) = self.demo.tree.parent(self.cwd) else {
            self.say("already at the top");
            return;
        };
        let old = self.cwd;
        self.map.zoom_out_hint(old);
        self.set_cwd(parent, Some(old));
    }

    pub fn go_back(&mut self) {
        if let Some(prev) = self.back.pop() {
            self.fwd.push(self.cwd);
            if self.demo.tree.is_within(self.cwd, prev) {
                self.map.zoom_out_hint(self.child_toward(prev, self.cwd));
            } else {
                self.map.zoom_in_hint(prev);
            }
            let old = self.cwd;
            self.cwd = prev;
            self.selected = Some(old).filter(|o| self.demo.tree.parent(*o) == Some(prev));
            self.dirty = true;
        }
    }

    pub fn go_forward(&mut self) {
        if let Some(next) = self.fwd.pop() {
            self.back.push(self.cwd);
            self.map.zoom_in_hint(self.child_toward(self.cwd, next));
            self.cwd = next;
            self.selected = self.largest_child(next);
            self.dirty = true;
        }
    }

    /// The child of `top` on the way down to `deep`.
    fn child_toward(&self, top: NodeId, deep: NodeId) -> NodeId {
        let mut at = deep;
        while let Some(p) = self.demo.tree.parent(at) {
            if p == top {
                return at;
            }
            at = p;
        }
        deep
    }

    fn largest_child(&self, dir: NodeId) -> Option<NodeId> {
        let t = &self.demo.tree;
        t.children(dir)
            .iter()
            .copied()
            .max_by_key(|&c| t.size(c, self.size_mode()))
    }

    /// The item the ncdu list and actions work on: the selection, or the
    /// child of the current folder that contains it.
    pub fn list_selection(&self) -> Option<NodeId> {
        let s = self.selected?;
        if s == self.cwd || !self.demo.tree.is_within(s, self.cwd) {
            return None;
        }
        Some(self.child_toward(self.cwd, s))
    }

    /// Folders the map must open beyond the detail level: expanded ones and
    /// those on the way to the selection.
    pub fn forced_open(&self) -> HashSet<NodeId> {
        let mut out: HashSet<NodeId> = self.expanded.clone();
        if let Some(s) = self.selected {
            let mut at = self.demo.tree.parent(s);
            while let Some(p) = at {
                if p == self.cwd {
                    break;
                }
                out.insert(p);
                at = self.demo.tree.parent(p);
            }
        }
        out
    }

    // ----- input -----

    pub fn handle(&mut self, ev: Event) {
        self.dirty = true;
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.key(k),
            Event::Mouse(m) => self.mouse(m),
            Event::Resize(..) => {}
            _ => {}
        }
    }

    fn key(&mut self, k: KeyEvent) {
        // With Ctrl or ⌘ held, only Ctrl-c, and Ctrl-r and ⌘r without Shift,
        // mean anything. Nothing else may fall through to the plain letters,
        // where `r` rescans, `d` deletes and `y` confirms. ⌘ arrives only
        // from terminals that report it (run.rs).
        let held = k.modifiers;
        if held.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER) {
            match k.code {
                KeyCode::Char('c') if held.contains(KeyModifiers::CONTROL) => self.quit = true,
                KeyCode::Char('r') if !held.contains(KeyModifiers::SHIFT) => {
                    self.say("reveal in Finder: not in demo mode")
                }
                _ => {}
            }
            return;
        }
        if let Some(o) = self.overlay.clone() {
            self.overlay_key(o, k);
            return;
        }
        if self.tab_key(k.code) {
            return;
        }
        match k.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('i') => self.info = !self.info,
            KeyCode::Char('?') => self.overlay = Some(Overlay::Help),
            KeyCode::Char('a') if self.tab != Tab::Smart => {
                let m = &mut self.opts.map.size_mode;
                *m = if *m == SizeMode::Disk {
                    SizeMode::Apparent
                } else {
                    SizeMode::Disk
                };
                let label = self.opts.map.size_mode.label();
                self.say(format!("showing {label}"));
            }
            KeyCode::Char('o') => {
                self.overlay = Some(Overlay::Settings {
                    row: 0,
                    filter: String::new(),
                })
            }
            KeyCode::Char('!') => self.overlay = Some(Overlay::Errors { row: 0 }),
            KeyCode::Char('D') => self.overlay = Some(Overlay::Disks { row: 0 }),
            KeyCode::Char('/') => self.overlay = Some(Overlay::Search(Box::default())),
            KeyCode::Char('f') => self.overlay = Some(Overlay::Filter { row: 0 }),
            _ => match self.tab {
                Tab::Tree => self.map_key(k),
                Tab::Ncdu => self.list_key(k),
                Tab::Smart => crate::views::smart_key(self, k),
                Tab::Dupes => crate::views::dupes_key(self, k),
            },
        }
    }

    /// Switches tab on 1 to 4, Tab and Shift-Tab. Returns whether `code` was
    /// one of those.
    pub fn tab_key(&mut self, code: KeyCode) -> bool {
        let tab = match code {
            KeyCode::Char(c @ '1'..='4') => Tab::ALL[c as usize - '1' as usize],
            KeyCode::Tab => Tab::ALL[(self.tab.index() + 1) % 4],
            KeyCode::BackTab => Tab::ALL[(self.tab.index() + 3) % 4],
            _ => return false,
        };
        self.switch(tab);
        true
    }

    fn switch(&mut self, tab: Tab) {
        if tab == Tab::Smart && !self.smart.preselected {
            crate::views::smart_preselect(self);
        }
        self.tab = tab;
    }

    fn overlay_key(&mut self, o: Overlay, k: KeyEvent) {
        match o {
            Overlay::Help => {
                if matches!(
                    k.code,
                    KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter
                ) {
                    self.overlay = None;
                }
            }
            Overlay::Confirm { nodes, bytes } => match k.code {
                KeyCode::Char('y') | KeyCode::Enter if self.regions.dialog.is_some() => {
                    self.overlay = None;
                    for &n in &nodes {
                        self.map.dissolve_hint(n);
                        self.demo.delete(n);
                    }
                    self.smart.ticked.retain(|t| !nodes.contains(t));
                    let n = nodes.len();
                    self.say(format!(
                        "moved {} item{} ({}) to the Trash · demo: nothing on disk was touched",
                        n,
                        if n == 1 { "" } else { "s" },
                        crate::text::size(bytes)
                    ));
                    self.refresh_reports(true);
                }
                KeyCode::Char('n') | KeyCode::Esc | KeyCode::Char('q') => self.overlay = None,
                _ => {}
            },
            Overlay::Settings { row, filter } => settings::key(self, row, filter, k),
            Overlay::Errors { row } => errors::key(self, row, k),
            Overlay::Disks { row } => disks::key(self, row, k),
            Overlay::Search(s) => search::key(self, *s, k),
            Overlay::Filter { row } => filter::key(self, row, k),
        }
    }

    /// Sets the look the user chose, and the theme with it.
    pub fn set_look(&mut self, look: LookChoice) {
        self.opts.look = look;
        self.theme = Theme::chosen(look);
    }

    /// Asks to delete `nodes`.
    pub fn confirm_delete(&mut self, nodes: Vec<NodeId>) {
        let nodes: Vec<NodeId> = nodes.into_iter().filter(|&n| n != self.demo.tree.root()).collect();
        if nodes.is_empty() {
            return;
        }
        let bytes = nodes.iter().map(|&n| self.demo.tree.disk(n)).sum();
        self.overlay = Some(Overlay::Confirm { nodes, bytes });
    }

    fn map_key(&mut self, k: KeyEvent) {
        let t = &self.demo.tree;
        let sel = self.selected.filter(|&s| s != self.cwd && t.is_within(s, self.cwd));
        let mv = |d: Dir| d;
        let dir = match k.code {
            KeyCode::Left | KeyCode::Char('h') => Some(mv(Dir::Left)),
            KeyCode::Right | KeyCode::Char('l') => Some(Dir::Right),
            KeyCode::Up | KeyCode::Char('k') => Some(Dir::Up),
            KeyCode::Down | KeyCode::Char('j') => Some(Dir::Down),
            _ => None,
        };
        if let Some(d) = dir {
            match sel {
                None => self.selected = self.largest_child(self.cwd),
                Some(s) => {
                    if let Some(n) = self.map.neighbor(s, d) {
                        self.selected = Some(n);
                    }
                }
            }
            return;
        }
        match k.code {
            KeyCode::Enter => {
                if let Some(s) = sel {
                    if self.demo.tree.is_dir(s) {
                        self.zoom_in(s);
                    } else if let Some(p) = self.demo.tree.parent(s).filter(|&p| p != self.cwd) {
                        self.map.zoom_in_hint(p);
                        self.set_cwd(p, Some(s));
                    }
                }
            }
            KeyCode::Backspace | KeyCode::Char('u') | KeyCode::Esc => self.zoom_out(),
            KeyCode::Char('[') => self.go_back(),
            KeyCode::Char(']') => self.go_forward(),
            KeyCode::Char('g') => {
                let root = self.demo.tree.root();
                if self.cwd != root {
                    let child = self.child_toward(root, self.cwd);
                    self.map.zoom_out_hint(child);
                    self.set_cwd(root, Some(child));
                }
            }
            KeyCode::Char(' ') => {
                if let Some(s) = sel.filter(|&s| self.demo.tree.is_dir(s))
                    && !self.expanded.remove(&s)
                {
                    self.expanded.insert(s);
                }
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                self.opts.map.detail = (self.opts.map.detail + 1).min(12);
                let d = self.opts.map.detail;
                self.say(format!("detail: {d} levels"));
            }
            KeyCode::Char('-') => {
                self.opts.map.detail = self.opts.map.detail.saturating_sub(1).max(1);
                let d = self.opts.map.detail;
                self.say(format!("detail: {d} levels"));
            }
            KeyCode::Char('c') => {
                self.opts.color_by = self.opts.color_by.next();
                let l = self.opts.color_by.label();
                self.say(format!("colour by {l}"));
            }
            KeyCode::Char('L') => {
                use tss_layout::Algorithm;
                let a = &mut self.opts.map.algorithm;
                *a = if *a == Algorithm::Squarified {
                    Algorithm::SpaceMonger
                } else {
                    Algorithm::Squarified
                };
                let name = if *a == Algorithm::Squarified {
                    "squarified"
                } else {
                    "SpaceMonger"
                };
                self.say(format!("layout: {name}"));
            }
            KeyCode::Char('d') => {
                if let Some(s) = sel {
                    self.confirm_delete(vec![s]);
                }
            }
            KeyCode::Char('r') => self.restart(),
            _ => {}
        }
    }

    fn list_key(&mut self, k: KeyEvent) {
        crate::views::list_key(self, k);
    }

    fn mouse(&mut self, m: MouseEvent) {
        let (col, row) = (m.column, m.row);
        match m.kind {
            MouseEventKind::Moved => {
                self.hover = self
                    .regions
                    .map
                    .filter(|r| r.contains((col, row).into()))
                    .and_then(|_| self.map.node_at(col, row));
                if self.hover.is_none() && self.regions.map.is_none() {
                    self.hover = None;
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let double = self
                    .last_click
                    .is_some_and(|(t, c, r)| self.now - t < 0.4 && c == col && r == row);
                self.last_click = Some((self.now, col, row));
                if let Some(&(_, _, tab)) = self
                    .regions
                    .tabs
                    .iter()
                    .find(|(a, b, _)| row == 0 && col >= *a && col < *b)
                {
                    self.switch(tab);
                    return;
                }
                if let Some(r) = self.regions.map
                    && r.contains((col, row).into())
                {
                    if let Some(n) = self.map.node_at(col, row) {
                        if double {
                            if self.demo.tree.is_dir(n) {
                                self.zoom_in(n);
                            }
                        } else {
                            self.selected = Some(n);
                        }
                    }
                    return;
                }
                if let Some((r, first)) = self.regions.list
                    && r.contains((col, row).into())
                {
                    crate::views::list_click(self, first + (row - r.y) as usize, double);
                    return;
                }
                if let Some((r, first)) = self.regions.rows
                    && r.contains((col, row).into())
                {
                    let i = first + (row - r.y) as usize;
                    match self.tab {
                        Tab::Smart => self.smart.cursor = i,
                        Tab::Dupes => self.dupes.cursor = i,
                        _ => {}
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Right) => self.zoom_out(),
            MouseEventKind::ScrollUp => {
                if let Some(r) = self.regions.map
                    && r.contains((col, row).into())
                    && let Some(n) = self.map.node_at(col, row)
                {
                    let target = self.child_toward(self.cwd, n);
                    if target != self.cwd && self.demo.tree.is_dir(target) {
                        self.zoom_in(target);
                    }
                }
            }
            MouseEventKind::ScrollDown if self.regions.map.is_some_and(|r| r.contains((col, row).into())) => {
                self.zoom_out();
            }
            _ => {}
        }
    }

    /// The Smart matches and duplicates for the tree's colour modes.
    pub fn colour_maps(&self) -> (HashMap<NodeId, (Safety, bool)>, HashMap<NodeId, bool>) {
        let smart = self
            .smart_report
            .matches
            .iter()
            .map(|m| (m.node, (m.safety, self.smart.ticked.contains(&m.node))))
            .collect();
        let mut dupes = HashMap::new();
        for g in &self.dupe_report.groups {
            for (i, &m) in g.members.iter().enumerate() {
                dupes.insert(m, i == g.original);
            }
        }
        (smart, dupes)
    }
}
