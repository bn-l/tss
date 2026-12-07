//! The interface's state, shared by every tab (plan, section 8.1): the
//! folder on screen and the item chosen in it, which every tab shows, and
//! what each key and click does.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

use crossterm::event::{Event, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use tracing::{info, warn};
use tss_config::settings::{NCDU_REVERSE, NCDU_SORT, TREE_DETAIL};
use tss_config::{Detail, NcduSort, Setting, Value};
use tss_engine::Engine;
use tss_layout::Direction;
use tss_scan::DirId;
use tss_tree::{DirFlags, Tree};

use crate::filter::{self, FilterState};
use crate::keys::{self, Action, Key, Scope};
use crate::model::View;
use crate::model::{self, Item};
use crate::ncdu::{self, ListOptions, ListState};
use crate::strings::{self, Strings};
use crate::theme::{Look, Mode, Terminal, Theme};
use crate::treemap::{MapSettings, Treemap};
use crate::{delete, errors, options};

/// The tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Tree,
    Ncdu,
    Duplicates,
}

impl Tab {
    const ALL: [Tab; 3] = [Tab::Tree, Tab::Ncdu, Tab::Duplicates];
    const WITHOUT_TREE: [Tab; 2] = [Tab::Ncdu, Tab::Duplicates];

    /// The tabs `terminal` shows, numbered from 1 in this order: without
    /// colour there's no Tree (section 7.4).
    pub fn shown(terminal: Terminal) -> &'static [Tab] {
        if terminal.tree() { &Tab::ALL } else { &Tab::WITHOUT_TREE }
    }

    pub fn label(self, words: &'static Strings) -> &'static str {
        match self {
            Tab::Tree => words.tab.tree,
            Tab::Ncdu => words.tab.ncdu,
            Tab::Duplicates => words.tab.duplicates,
        }
    }
}

/// Starts scans of folders again (plan, section 8.7). Their results come
/// through the interface's own queue.
pub trait Rescanner {
    /// An id no folder has had.
    fn fresh(&self) -> DirId;

    /// Starts scanning `path` again, its root given `root`.
    ///
    /// # Errors
    ///
    /// If the scan's threads can't start.
    fn start(&self, path: PathBuf, root: DirId) -> std::io::Result<()>;

    /// Reads `dirs` and what is below them before anything else waiting,
    /// the user being there (plan, section 4.5).
    fn focus(&self, dirs: &[DirId]);

    /// Folder `path`'s own attributes and its listing, read now, for a
    /// change seen while watching (plan, section 10.4).
    ///
    /// # Errors
    ///
    /// If it can't be read.
    fn list(&self, path: &std::path::Path) -> std::io::Result<(tss_scan::RawEntry, tss_scan::EntryBatch)>;
}

/// Changed folders are gathered this long before they are read again
/// together (plan, section 10.4).
const GATHER_SECS: f64 = 0.5;

/// The most folders a focus names: the rest of a vast subtree inherits it
/// as it is read.
const FOCUS_MOST: usize = 10_000;

/// Something only the loop can do, since it owns the terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Leave the interface for a shell in this folder, and come back.
    Shell(PathBuf),
    /// Put this text on the clipboard, through the terminal (OSC 52).
    Copy(String),
    /// Show this item in the file manager.
    Reveal(PathBuf),
}

/// Something open over the tabs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Overlay {
    /// The keys, scrolled down this many lines.
    Help { scroll: usize },
    /// The options, the cursor on this row.
    Options { row: usize },
    /// What couldn't be read, the cursor on this problem.
    Errors { row: usize },
    /// The delete dialog, and what has been typed in it.
    Delete { summary: delete::Summary, typed: String },
    /// The filter, the cursor on this row.
    Filter { row: usize },
    /// The dialog replacing duplicates with clones or hard links.
    Replace(crate::duplicates::replacing::Plan),
}

/// Where things were on screen in the last frame, for the mouse.
#[derive(Clone, Debug, Default)]
pub struct Regions {
    pub tabs: Vec<(u16, u16, Tab)>,
    /// Each folder of the breadcrumb: its first and last column.
    pub crumbs: Vec<(u16, u16, DirId)>,
    pub map: Option<Rect>,
    /// The list's rows, and the first one shown.
    pub list: Option<(Rect, usize)>,
    /// How many lines of the help the last frame's box showed.
    pub help_rows: u16,
    /// The status bar's unreadable count: its first and last column, and
    /// its row.
    pub unreadable: Option<(u16, u16, u16)>,
}

/// What the interface starts with.
#[derive(Clone, Debug)]
pub struct Options {
    pub look: Look,
    /// What the terminal can show.
    pub terminal: Terminal,
    pub map: MapSettings,
    pub tab: Tab,
    pub list: ListOptions,
    /// Report the mouse.
    pub mouse: bool,
    /// Where a change made in the interface is saved: the config file,
    /// unless `--no-config` was given (plan, section 11.2).
    pub config: Option<PathBuf>,
    /// Nothing may be deleted or changed (`--read-only`).
    pub read_only: bool,
    /// The filter the command line gives.
    pub filter: tss_filter::Filter,
    /// Showing generated data (`--demo`): nothing on disk is touched, so
    /// the shell and the file manager aren't offered.
    pub demo: bool,
    /// Showing a tree read from a file (`-f`), which may describe another
    /// machine: nothing is changed, scanned again, or opened (plan,
    /// section 10.3).
    pub view_only: bool,
    /// The one tab shown (`--show-only`); none, every tab the terminal can.
    pub show_only: Option<Tab>,
    /// The most frames a second an animation draws (`--fps`).
    pub fps: u16,
    /// How the Duplicates tab looks for copies.
    pub duplicates: crate::duplicates::Settings,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            look: Look::default(),
            terminal: Terminal::default(),
            map: MapSettings::default(),
            tab: Tab::default(),
            list: ListOptions::default(),
            mouse: false,
            config: None,
            read_only: false,
            filter: tss_filter::Filter::default(),
            demo: false,
            view_only: false,
            show_only: None,
            fps: 60,
            duplicates: crate::duplicates::Settings::default(),
        }
    }
}

/// A mark on something in a folder being scanned again, kept by where it is
/// until the scan brings it back (plan, section 8.5): the folder and all
/// below it get new ids.
#[derive(Clone, Debug)]
struct Carried {
    /// The folder scanned again: its parent, and its name there.
    parent: DirId,
    name: Vec<u8>,
    /// The folders from below it down to the item's, by name.
    below: Vec<Vec<u8>>,
    /// The file, by name; none for a folder.
    file: Option<Vec<u8>>,
}

/// Where a carried mark is, so far.
enum Found {
    Here(Item),
    /// Not yet: the scan may still bring it.
    NotYet,
    Gone,
}

/// How long a message stays in the status bar, in seconds.
const MESSAGE_SECS: f64 = 3.0;

/// Told of the tree each time it settles after a scan or a change, and a
/// last time, `true`, as tss quits: to save a snapshot.
pub type Finished = Box<dyn FnMut(&Tree, bool)>;

/// Two clicks this close together are a double click.
const DOUBLE_CLICK_SECS: f64 = 0.4;

pub struct App {
    pub engine: Engine,
    /// A fresh scan behind a tree read from the cache, until it finishes
    /// and takes the tree's place (plan, section 10.2).
    pub incoming: Option<Engine>,
    /// When the tree on screen, read from the cache, was scanned: seconds
    /// since 1970.
    pub cached: Option<i64>,
    /// Told of each scan's tree once it finishes: to save a snapshot.
    finished: Option<Finished>,
    /// The OS's watch on the tree, for live updates (`--no-watch` none).
    pub watch: Option<tss_watch::Watch>,
    /// Folders seen changed, with when first seen, until read again.
    changed: std::collections::HashMap<PathBuf, f64>,
    /// The folder the watch last followed, where it follows the screen.
    followed: Option<DirId>,
    /// A folded folder asked for, being scanned again: opened once back.
    reopen: Option<PathBuf>,
    pub theme: Theme,
    pub words: &'static Strings,
    pub look: Look,
    terminal: Terminal,
    pub tab: Tab,
    pub cwd: DirId,
    pub selected: Option<Item>,
    back: Vec<DirId>,
    forward: Vec<DirId>,
    pub map: Treemap,
    pub map_settings: MapSettings,
    pub list: ListState,
    pub info: bool,
    pub overlay: Option<Overlay>,
    pub hover: Option<Item>,
    /// Seconds since the interface started.
    pub now: f64,
    /// The process's resident memory, and when it was read: once a second
    /// is enough for the status bar (plan, section 5.6).
    pub resident: Option<(f64, u64)>,
    message: Option<(String, f64)>,
    pub quit: bool,
    pub regions: Regions,
    last_click: Option<(f64, u16, u16)>,
    /// Something changed that the next frame must show.
    pub dirty: bool,
    config: Option<PathBuf>,
    /// Report the mouse.
    pub mouse: bool,
    /// Items marked to act on together (plan, section 8.5).
    pub marks: BTreeSet<Item>,
    /// For the loop to carry out.
    pub requests: Vec<Request>,
    rescanner: Option<Box<dyn Rescanner>>,
    pub read_only: bool,
    /// How deleting is set up; none, nothing can be deleted.
    pub changes: Option<delete::Changes>,
    /// A deletion under way.
    pub deleting: Option<delete::Deleting>,
    /// Duplicates being replaced, while they are.
    pub replacing: Option<crate::duplicates::replacing::Replacing>,
    pub filter: FilterState,
    pub demo: bool,
    pub view_only: bool,
    /// Marks in folders being scanned again, until they come back.
    carried: Vec<Carried>,
    pub show_only: Option<Tab>,
    fps: u16,
    /// The Duplicates tab, once opened.
    pub dupes: Option<crate::duplicates::Dupes>,
    pub dupes_settings: crate::duplicates::Settings,
    /// Starts its readers; none, it reads nothing.
    pub start_finder: Option<crate::duplicates::StartFinder>,
}

impl App {
    pub fn new(engine: Engine, options: Options) -> App {
        let terminal = options.terminal;
        let list = ListState::new(options.list);
        let mut app = App {
            engine,
            incoming: None,
            cached: None,
            finished: None,
            watch: None,
            changed: std::collections::HashMap::new(),
            followed: None,
            reopen: None,
            theme: Theme::new(options.look, terminal),
            words: Strings::for_terminal(terminal.ascii),
            look: options.look,
            terminal,
            tab: options.tab,
            cwd: DirId::ROOT,
            selected: None,
            back: Vec::new(),
            forward: Vec::new(),
            map: Treemap::new(),
            map_settings: options.map,
            list,
            info: false,
            overlay: None,
            hover: None,
            now: 0.0,
            resident: None,
            message: None,
            quit: false,
            regions: Regions::default(),
            last_click: None,
            dirty: true,
            config: options.config,
            mouse: options.mouse,
            marks: BTreeSet::new(),
            requests: Vec::new(),
            rescanner: None,
            read_only: options.read_only,
            changes: None,
            deleting: None,
            replacing: None,
            filter: FilterState::new(options.filter),
            demo: options.demo,
            view_only: options.view_only,
            carried: Vec::new(),
            show_only: options.show_only,
            fps: options.fps.max(1),
            dupes: None,
            dupes_settings: options.duplicates.clone(),
            start_finder: None,
        };
        if let Some(only) = app.show_only {
            app.tab = only;
        }
        if !app.tabs().contains(&app.tab) {
            app.tab = Tab::Ncdu;
        }
        app
    }

    /// The tabs shown, numbered from 1 in this order: the one `--show-only`
    /// names, or every one the terminal can show.
    pub fn tabs(&self) -> Vec<Tab> {
        match self.show_only {
            Some(only) => vec![only],
            None => Tab::shown(self.terminal()).to_vec(),
        }
    }

    /// The same interface showing a tree read from the cache, scanned at
    /// `ended`, while `fresh` scans the folder again behind it.
    pub fn with_cached(mut self, fresh: Engine, ended: i64) -> App {
        self.incoming = Some(fresh);
        self.cached = Some(ended);
        self
    }

    /// The same interface, telling `finished` of each scan's tree once it
    /// finishes.
    pub fn on_finished(mut self, finished: Finished) -> App {
        self.finished = Some(finished);
        self
    }

    /// The engine the scan's messages go to: the fresh scan behind a
    /// cached tree, or the one on screen.
    pub fn scanning_engine(&mut self) -> &mut Engine {
        self.incoming.as_mut().unwrap_or(&mut self.engine)
    }

    /// The scan has finished, or a change has been read in: a fresh scan
    /// behind a cached tree takes its place, and whoever asked is told of
    /// the tree.
    pub fn scan_finished(&mut self) {
        if self.incoming.is_some() {
            self.adopt();
        }
        if let (Some(finished), Some(tree)) = (self.finished.as_mut(), self.engine.tree()) {
            finished(tree, false);
        }
    }

    /// tss is quitting: whoever asked is told of the tree a last time.
    pub fn quitting(&mut self) {
        if !self.scanning()
            && let (Some(finished), Some(tree)) = (self.finished.as_mut(), self.engine.tree())
        {
            finished(tree, true);
        }
    }

    /// Each frame: tells the engine what is on screen, so the memory limit
    /// never folds it, and opens a folded folder asked for once it is back.
    pub fn keep_view(&mut self) {
        if let Some(tree) = self.engine.tree() {
            let mut path: Vec<DirId> = std::iter::successors(Some(self.cwd), |&d| tree.parent(d)).collect();
            path.reverse();
            self.engine.in_view(path);
        }
        let Some(want) = &self.reopen else {
            return;
        };
        let back = self
            .tree()
            .and_then(|t| model::dir_at(t, want).filter(|&d| !t.flags(d).contains(DirFlags::FOLDED)));
        if let Some(dir) = back {
            self.reopen = None;
            self.open(dir, None);
        }
    }

    /// The same interface, its tree kept up to date as `watch` sees
    /// folders change.
    pub fn with_watch(mut self, watch: tss_watch::Watch) -> App {
        self.watch = Some(watch);
        self
    }

    /// Takes in what the watch has seen, and once changes have stopped
    /// coming for a moment and nothing is being scanned, reads each changed
    /// folder again (plan, section 10.4). True if the tree changed.
    pub fn watch_tick(&mut self) -> bool {
        self.follow_screen();
        let Some(watch) = &self.watch else {
            return false;
        };
        let changes = watch.changed();
        for folder in changes.dirs {
            self.changed.entry(folder).or_insert(self.now);
        }
        let busy = self.scanning() || self.deleting.is_some() || self.replacing.is_some();
        let gathered = self.changed.values().all(|&at| self.now - at >= GATHER_SECS);
        if self.changed.is_empty() || busy || !gathered {
            return false;
        }
        let mut folders: Vec<PathBuf> = self.changed.drain().map(|(p, _)| p).collect();
        folders.sort();
        for folder in folders {
            self.read_again(&folder);
        }
        self.dirty = true;
        // Read in without scanning anything: the tree has settled already.
        if !self.scanning() {
            self.scan_finished();
        }
        true
    }

    /// Reads the changed folder at `path` again, in place; folders new in
    /// it are scanned in, those gone taken out. A folder holding files with
    /// several names is scanned again instead.
    fn read_again(&mut self, path: &std::path::Path) {
        let (Some(rescanner), Some(tree)) = (&self.rescanner, self.engine.tree()) else {
            return;
        };
        // A folder not in the tree is new in one that is, which reads it.
        let Some(dir) = model::dir_at(tree, path) else {
            return;
        };
        let (own, batch) = match rescanner.list(path) {
            Ok(listed) => listed,
            Err(e) => {
                tracing::debug!(path = %path.display(), "a changed folder can't be read: {e}");
                return;
            }
        };
        match self.engine.relist(dir, &own, &batch) {
            Ok(Some(relisted)) => {
                if let (Some(d), Some(tree)) = (self.dupes.as_mut(), self.engine.tree()) {
                    for &gone in &relisted.gone {
                        d.forget(tree, Item::Dir(gone));
                    }
                }
                if let Some(tree) = self.engine.tree() {
                    let gone = &relisted.gone;
                    self.marks
                        .retain(|m| !gone.iter().any(|&g| tree.is_within(m.folder(), g)));
                    if self.selected.is_some_and(|s| {
                        model::entry(tree, s).is_none() || gone.iter().any(|&g| tree.is_within(s.folder(), g))
                    }) {
                        self.selected = None;
                    }
                }
                for (name, _) in relisted.new {
                    let fresh = rescanner.fresh();
                    match self.engine.graft(dir, &name, fresh) {
                        Ok(at) => {
                            let os = PathBuf::from(tss_scan::names::to_os(&at));
                            if let Err(e) = rescanner.start(os, fresh) {
                                warn!("can't scan a new folder: {e}");
                            }
                        }
                        Err(e) => warn!("can't add a new folder: {e}"),
                    }
                }
            }
            Ok(None) if dir != DirId::ROOT => self.rescan(dir),
            Ok(None) => {
                info!("the top folder changed and holds files with several names: r on a folder reads it again")
            }
            Err(e) => warn!("a changed folder can't be read in: {e}"),
        }
    }

    /// Where the watch covers only what it is told, has it follow the
    /// folder on screen, those above, and those in it.
    fn follow_screen(&mut self) {
        let (Some(watch), Some(tree)) = (self.watch.as_mut(), self.engine.tree()) else {
            return;
        };
        if watch.reach() == tss_watch::Reach::Whole || self.followed == Some(self.cwd) {
            return;
        }
        let os = |d: DirId| PathBuf::from(tss_scan::names::to_os(&tree.path(d)));
        let mut dirs: Vec<PathBuf> = std::iter::successors(Some(self.cwd), |&d| tree.parent(d))
            .map(os)
            .collect();
        dirs.extend(tree.children(self.cwd).map(os));
        watch.follow(&dirs);
        self.followed = Some(self.cwd);
    }

    /// The fresh scan behind a cached tree takes its place: the view, the
    /// marks and the tabs follow each folder there by name, and what
    /// changed size flashes.
    fn adopt(&mut self) {
        let Some(fresh) = self.incoming.take() else {
            return;
        };
        let old = std::mem::replace(&mut self.engine, fresh);
        self.cached = None;
        self.dirty = true;
        let (Some(was), Some(now)) = (old.tree(), self.engine.tree()) else {
            return;
        };
        let to = model::same_folders(was, now);
        let item = |i: Item| -> Option<Item> {
            let moved = match i {
                Item::Dir(d) => Item::Dir(*to.get(&d)?),
                Item::File { dir, name } => Item::File {
                    dir: *to.get(&dir)?,
                    name,
                },
            };
            model::entry(now, moved).map(|_| moved)
        };
        self.cwd = to.get(&self.cwd).copied().unwrap_or(DirId::ROOT);
        self.selected = self.selected.and_then(item);
        self.hover = None;
        self.marks = std::mem::take(&mut self.marks).into_iter().filter_map(item).collect();
        self.back = std::mem::take(&mut self.back)
            .into_iter()
            .filter_map(|d| to.get(&d).copied())
            .collect();
        self.forward = std::mem::take(&mut self.forward)
            .into_iter()
            .filter_map(|d| to.get(&d).copied())
            .collect();
        self.map.renumber(item);
        // Duplicates found in the cached tree are found again in the fresh
        // one; remembered hashes make that quick.
        self.dupes = None;
        let conditions = self.filter.conditions().clone();
        self.filter.set(conditions, self.engine.tree(), self.now);
        info!("the fresh scan took the cached tree's place");
    }

    /// The same interface, able to delete as `changes` says.
    pub fn with_changes(mut self, changes: delete::Changes) -> App {
        self.changes = Some(changes);
        self
    }

    /// The same interface, its Duplicates tab reading files with what
    /// `start` starts.
    pub fn with_finder(mut self, start: crate::duplicates::StartFinder) -> App {
        self.start_finder = Some(start);
        self
    }

    /// The same interface, able to scan folders again with `rescanner`.
    pub fn with_rescanner(mut self, rescanner: Box<dyn Rescanner>) -> App {
        self.rescanner = Some(rescanner);
        self
    }

    /// Scans folder `dir` again (`r`). What is shown of it goes, and fills
    /// in again as the scan reads it.
    pub fn rescan(&mut self, dir: DirId) {
        if self.view_only {
            self.say(self.words.message.view_only);
            return;
        }
        let Some(rescanner) = &self.rescanner else {
            return;
        };
        // The fresh scan behind a cached tree reads everything again anyway.
        if self.incoming.is_some() {
            self.say(self.words.message.rescanning_cache);
            return;
        }
        let fresh = rescanner.fresh();
        let above = self.tree().and_then(|t| t.parent(dir));
        let carried = self.carry_marks(dir);
        if let (Some(d), Some(tree)) = (self.dupes.as_mut(), self.engine.tree())
            && !d.before_rescan(tree, dir)
        {
            self.dupes = None;
        }
        match self.engine.rescan(dir, fresh) {
            Ok(path) => {
                for (mark, carried) in carried {
                    self.marks.remove(&mark);
                    self.carried.push(carried);
                }
                let tree = self.engine.tree().expect("a tree, since it rescans");
                // The folder on screen may have gone with it: then the view
                // goes to where it fills in again.
                let top = std::iter::successors(Some(self.cwd), |&d| tree.parent(d)).last();
                if top != Some(DirId::ROOT) {
                    self.cwd = above.unwrap_or(DirId::ROOT);
                    self.back.clear();
                    self.forward.clear();
                }
                if self
                    .selected
                    .is_some_and(|s| model::entry(tree, s).is_none_or(|_| !tree.is_within(s.folder(), DirId::ROOT)))
                {
                    self.selected = None;
                }
                let os = PathBuf::from(tss_scan::names::to_os(&path));
                if let Err(e) = self.rescanner.as_ref().expect("checked above").start(os, fresh) {
                    warn!("can't start a scan: {e}");
                    self.say(e.to_string());
                }
            }
            Err(e) => self.say(e.to_string()),
        }
        self.dirty = true;
    }

    /// The marks at or below `dir`, each with where it is from `dir`'s
    /// parent down.
    fn carry_marks(&self, dir: DirId) -> Vec<(Item, Carried)> {
        let Some(tree) = self.tree() else {
            return Vec::new();
        };
        let Some(parent) = tree.parent(dir) else {
            return Vec::new();
        };
        self.marks
            .iter()
            .filter(|m| tree.is_within(m.folder(), dir))
            .filter_map(|&m| {
                let file = match m {
                    Item::Dir(_) => None,
                    Item::File { .. } => Some(model::entry(tree, m)?.name.to_vec()),
                };
                let mut below: Vec<Vec<u8>> = std::iter::successors(Some(m.folder()), |&d| tree.parent(d))
                    .take_while(|&d| d != dir)
                    .map(|d| tree.name(d).to_vec())
                    .collect();
                below.reverse();
                let carried = Carried {
                    parent,
                    name: tree.name(dir).to_vec(),
                    below,
                    file,
                };
                Some((m, carried))
            })
            .collect()
    }

    /// Puts back each carried mark the scan has brought back, and drops
    /// any it won't.
    pub fn take_back_marks(&mut self) {
        if self.carried.is_empty() {
            return;
        }
        let Some(tree) = self.engine.tree() else {
            return;
        };
        let scanning = !self.engine.is_finished();
        let mut waiting = Vec::new();
        for c in std::mem::take(&mut self.carried) {
            match find_carried(tree, &c, scanning) {
                Found::Here(item) => {
                    self.marks.insert(item);
                }
                Found::NotYet => waiting.push(c),
                Found::Gone => {}
            }
        }
        self.carried = waiting;
    }

    /// What the screen shows in the chosen mode: Simple sends no colour.
    pub fn terminal(&self) -> Terminal {
        self.terminal.in_mode(self.look.mode)
    }

    /// What the terminal itself can show, whatever the mode.
    pub fn raw_terminal(&self) -> Terminal {
        self.terminal
    }

    /// Saves a change made in the interface to the config file, so the
    /// next run starts with it. A failure is said and logged; the change
    /// still holds for this run.
    pub fn save<T: Value>(&mut self, setting: &Setting<T>, value: &T) {
        let Some(path) = self.config.clone() else {
            return;
        };
        if let Err(e) = tss_config::save(&path, setting, value) {
            warn!("{e}");
            self.say(e.to_string());
        }
    }

    /// Opens the map this many levels below the folder on screen, and
    /// saves it.
    pub fn set_detail(&mut self, detail: Detail) {
        self.map_settings.detail = u16::from(detail.levels());
        self.save(&TREE_DETAIL, &detail);
        self.dirty = true;
    }

    pub fn tree(&self) -> Option<&Tree> {
        self.engine.tree()
    }

    /// The tree as the tabs show it, through the filter.
    pub fn view(&self) -> Option<View<'_>> {
        Some(self.filter.view(self.engine.tree()?))
    }

    /// Puts a filter's conditions in force at once (plan, section 8.4). A
    /// chosen item the filter now hides gives way to the nearest folder
    /// above it that shows.
    pub fn set_filter(&mut self, conditions: tss_filter::Filter) {
        self.filter.set(conditions, self.engine.tree(), self.now);
        self.keep_selection_shown();
        self.dirty = true;
    }

    /// Takes in the scan's changes to what the filter keeps, as often as
    /// the filter allows.
    pub fn refresh_filter(&mut self) {
        let scanning = self.scanning();
        if let Some(tree) = self.engine.tree()
            && self.filter.refresh(tree, self.now, scanning)
        {
            self.keep_selection_shown();
        }
    }

    /// Moves the selection off an item that doesn't show to the nearest
    /// folder above it, below the one on screen, that does.
    fn keep_selection_shown(&mut self) {
        let (Some(view), Some(sel)) = (self.view(), self.selected) else {
            return;
        };
        if view.shows(sel) {
            return;
        }
        let tree = view.tree;
        let start = match sel {
            Item::Dir(d) => tree.parent(d),
            Item::File { dir, .. } => Some(dir),
        };
        let cwd = self.cwd;
        let nearest = std::iter::successors(start, |&d| tree.parent(d))
            .take_while(|&d| d != cwd && tree.is_within(d, cwd))
            .find(|&d| view.shows(Item::Dir(d)))
            .map(Item::Dir);
        self.selected = nearest;
    }

    /// True while a scan runs: the first, or the fresh one behind a cached
    /// tree, until it takes the tree's place. Nothing on disk is changed
    /// meanwhile.
    pub fn scanning(&self) -> bool {
        !self.engine.is_finished() || self.incoming.is_some()
    }

    /// A message for the status bar, for a few seconds.
    pub fn say(&mut self, message: impl Into<String>) {
        self.message = Some((message.into(), self.now));
        self.dirty = true;
    }

    /// The status bar's message, while it lasts.
    pub fn message(&self) -> Option<&str> {
        self.message
            .as_ref()
            .filter(|(_, at)| self.now - at < MESSAGE_SECS)
            .map(|(m, _)| m.as_str())
    }

    /// When the next frame is due for something that moves: an animation,
    /// a message running out, or the scan's progress.
    pub fn next_frame_in(&self) -> Option<f64> {
        let mut soonest: Option<f64> = None;
        let mut due = |s: f64| soonest = Some(soonest.map_or(s, |t| t.min(s)));
        if self.tab == Tab::Tree && self.map.animating(self.now) {
            due(1.0 / f64::from(self.fps));
        }
        if self.scanning() {
            due(0.1);
        }
        if self.deleting.is_some() || self.replacing.is_some() {
            due(0.05);
        }
        // Changes gathered are read in once they have stopped coming.
        if let Some(oldest) = self.changed.values().copied().reduce(f64::min) {
            due((GATHER_SECS - (self.now - oldest)).max(0.01));
        }
        if self.tab == Tab::Duplicates && self.dupes.as_ref().is_some_and(crate::duplicates::Dupes::busy) {
            due(0.25);
        }
        if let Some((_, at)) = &self.message {
            let left = MESSAGE_SECS - (self.now - at);
            if left > 0.0 {
                due(left);
            }
        }
        soonest
    }

    /// Folders the map opens whatever the detail level: those holding the
    /// selection, so it is always on screen (section 7.2).
    pub fn forced_open(&self) -> HashSet<DirId> {
        let (Some(tree), Some(sel)) = (self.tree(), self.selected) else {
            return HashSet::new();
        };
        let start = match sel {
            Item::Dir(d) => tree.parent(d),
            Item::File { dir, .. } => Some(dir),
        };
        std::iter::successors(start, |&d| tree.parent(d))
            .take_while(|&d| d != self.cwd)
            .collect()
    }

    /// Opens folder `dir` in every tab, choosing `select` in it. If it is
    /// still being scanned, it is read first.
    pub fn open(&mut self, dir: DirId, select: Option<Item>) {
        // A folder folded by the memory limit is scanned again, and opened
        // as soon as it is back.
        if let Some(tree) = self.tree()
            && tree.flags(dir).contains(DirFlags::FOLDED)
        {
            let path = PathBuf::from(tss_scan::names::to_os(&tree.path(dir)));
            self.rescan(dir);
            self.reopen = Some(path);
            return;
        }
        if dir != self.cwd {
            self.back.push(self.cwd);
            self.forward.clear();
            self.cwd = dir;
            self.map.zoomed();
            self.list.scroll = 0;
            self.focus_scan();
        }
        self.selected = select;
        self.dirty = true;
    }

    /// Asks the scan to read the folder on screen first: it, and the
    /// folders below it not yet listed.
    fn focus_scan(&self) {
        let (Some(tree), Some(rescanner)) = (self.tree(), &self.rescanner) else {
            return;
        };
        let mut unread = Vec::new();
        let mut stack = vec![self.cwd];
        while let Some(d) = stack.pop() {
            // A finished folder has nothing waiting below it.
            if !tree.flags(d).contains(DirFlags::SCANNING) {
                continue;
            }
            if !tree.flags(d).contains(DirFlags::LISTED) {
                unread.push(d);
                if unread.len() == FOCUS_MOST {
                    break;
                }
            }
            stack.extend(tree.children(d));
        }
        if !unread.is_empty() {
            rescanner.focus(&unread);
        }
    }

    /// Opens folder `item`, choosing its largest child; or, for a file in a
    /// folder deeper than the one on screen, opens that folder, choosing
    /// the file.
    pub fn zoom_in(&mut self, item: Item) {
        match item {
            Item::Dir(d) => {
                let largest = self.view().and_then(|v| v.largest(d, 1).0.first().map(|e| e.item));
                self.open(d, largest);
            }
            Item::File { dir, .. } if dir != self.cwd => self.open(dir, Some(item)),
            Item::File { .. } => {}
        }
    }

    /// Opens the folder above, choosing the one left.
    pub fn zoom_out(&mut self) {
        let Some(up) = self.tree().and_then(|t| t.parent(self.cwd)) else {
            self.say(self.words.message.at_top);
            return;
        };
        let left = self.cwd;
        self.open(up, Some(Item::Dir(left)));
    }

    fn history(&mut self, back: bool) {
        let (from, to) = if back {
            (&mut self.back, &mut self.forward)
        } else {
            (&mut self.forward, &mut self.back)
        };
        if let Some(d) = from.pop() {
            to.push(self.cwd);
            self.cwd = d;
            self.selected = None;
            self.map.zoomed();
            self.dirty = true;
        }
    }

    /// Applies one input event.
    pub fn handle(&mut self, event: &Event) {
        match event {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.key(*k),
            Event::Mouse(m) => self.mouse(*m),
            Event::Resize(..) => self.dirty = true,
            _ => {}
        }
    }

    /// One key, looked up in the table of bindings (`keys`): first in
    /// whatever is open over the tabs, then on the tab, then on every tab.
    fn key(&mut self, k: KeyEvent) {
        self.dirty = true;
        // Ctrl-c quits whatever is open.
        if Key::Ctrl('c').matches(&k) {
            self.quit = true;
            return;
        }
        match self.overlay.clone() {
            Some(Overlay::Options { row }) => match keys::action(Scope::Options, &k) {
                Some(Action::Tab(n)) => self.switch_tab(n),
                action => options::key(self, row, action),
            },
            Some(Overlay::Errors { row }) => match keys::action(Scope::Errors, &k) {
                Some(Action::Tab(n)) => self.switch_tab(n),
                action => errors::key(self, row, action),
            },
            Some(Overlay::Filter { row }) => filter::key(self, row, k),
            Some(Overlay::Delete { .. }) => delete::key(self, k),
            Some(Overlay::Replace(_)) => crate::duplicates::replacing::key(self, k),
            Some(Overlay::Help { scroll }) => self.help_key(scroll, keys::action(Scope::Help, &k)),
            None => {
                let on_tab = match self.tab {
                    Tab::Tree => keys::action(Scope::Tree, &k),
                    Tab::Ncdu => keys::action(Scope::Ncdu, &k),
                    Tab::Duplicates => keys::action(Scope::Duplicates, &k),
                };
                if let Some(action) = on_tab.or_else(|| keys::action(Scope::All, &k)) {
                    self.act(action);
                }
            }
        }
    }

    /// Switches to the tab numbered `n` from 0, when more than one shows.
    pub fn switch_tab(&mut self, n: u8) {
        let tabs = self.tabs();
        if tabs.len() > 1
            && let Some(&t) = tabs.get(usize::from(n))
        {
            self.tab = t;
        }
    }

    /// What an action does with nothing open over the tabs.
    fn act(&mut self, action: Action) {
        match action {
            Action::Quit => self.quit = true,
            Action::Help => self.overlay = Some(Overlay::Help { scroll: 0 }),
            Action::Info => self.info = !self.info,
            Action::Errors => self.overlay = Some(Overlay::Errors { row: 0 }),
            Action::Filter => self.overlay = Some(Overlay::Filter { row: 0 }),
            // Without colour there's nothing to set.
            Action::Options if !options::Choice::shown(self).is_empty() => {
                self.overlay = Some(Overlay::Options { row: 0 });
            }
            Action::Tab(n) => self.switch_tab(n),
            Action::Rescan if self.tab != Tab::Duplicates => {
                let dir = match self.selected {
                    Some(Item::Dir(d)) => d,
                    Some(Item::File { dir, .. }) => dir,
                    None => self.cwd,
                };
                self.rescan(dir);
            }
            Action::Reveal => {
                let item = self.selected.unwrap_or(Item::Dir(self.cwd));
                if self.view_only {
                    self.say(self.words.message.view_only);
                } else if self.demo {
                    self.say(self.words.message.reveal);
                } else if let Some(path) = self.os_path(item) {
                    self.requests.push(Request::Reveal(path));
                }
            }
            Action::Shell => {
                if self.view_only {
                    self.say(self.words.message.view_only);
                } else if self.demo {
                    self.say(self.words.message.shell_demo);
                } else if let Some(path) = self.os_path(Item::Dir(self.cwd)) {
                    self.requests.push(Request::Shell(path));
                }
            }
            Action::Delete if self.tab != Tab::Duplicates => delete::ask(self),
            Action::Mark => {
                if let Some(item) = self.selected
                    && !self.marks.remove(&item)
                {
                    self.marks.insert(item);
                }
            }
            Action::ClearMarks => self.marks.clear(),
            Action::Copy => {
                let paths: Vec<String> = self
                    .acted_on()
                    .into_iter()
                    .filter_map(|i| self.os_path(i))
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                if !paths.is_empty() {
                    let said = strings::fill(self.words.message.copied, &[("count", &paths.len())]);
                    self.requests.push(Request::Copy(paths.join("\n")));
                    self.say(said);
                }
            }
            action => match self.tab {
                Tab::Tree => self.tree_act(action),
                Tab::Ncdu => ncdu::act(self, action),
                Tab::Duplicates => crate::duplicates::act(self, action),
            },
        }
    }

    fn tree_act(&mut self, action: Action) {
        let detail = self.map_settings.detail as u8;
        match action {
            Action::Back => self.history(true),
            Action::Forward => self.history(false),
            Action::ZoomIn => {
                if let Some(s) = self.selected {
                    self.zoom_in(s);
                }
            }
            Action::ZoomOut => self.zoom_out(),
            Action::Top => {
                // Back at the top, the folder that leads to where it was is
                // chosen.
                let toward = self.tree().and_then(|t| {
                    std::iter::successors(Some(self.cwd), |&d| t.parent(d)).find(|&d| t.parent(d) == Some(DirId::ROOT))
                });
                self.open(DirId::ROOT, toward.map(Item::Dir));
            }
            Action::MoreDetail => self.set_detail(Detail::new(detail + 1)),
            Action::LessDetail => self.set_detail(Detail::new(detail.saturating_sub(1))),
            Action::Left | Action::Right | Action::Up | Action::Down => {
                let d = match action {
                    Action::Left => Direction::Left,
                    Action::Right => Direction::Right,
                    Action::Up => Direction::Up,
                    _ => Direction::Down,
                };
                self.selected = match self.selected {
                    Some(s) => self.map.neighbour(s, d).or(Some(s)),
                    None => self.map.first(),
                };
            }
            _ => {}
        }
    }

    /// The help's keys, scrolled down `scroll` lines.
    fn help_key(&mut self, scroll: usize, action: Option<Action>) {
        let page = usize::from(self.regions.help_rows.max(1));
        let scroll = match action {
            Some(Action::Down) => scroll + 1,
            Some(Action::Up) => scroll.saturating_sub(1),
            Some(Action::PageDown) => scroll + page,
            Some(Action::PageUp) => scroll.saturating_sub(page),
            Some(Action::Home) => 0,
            Some(Action::End) => usize::MAX,
            Some(Action::Close) => {
                self.overlay = None;
                return;
            }
            _ => scroll,
        };
        self.overlay = Some(Overlay::Help { scroll });
    }

    fn mouse(&mut self, m: MouseEvent) {
        let (col, row) = (m.column, m.row);
        match m.kind {
            MouseEventKind::Moved => {
                let hover = self.regions.map.and_then(|_| self.map.item_at(col, row));
                if hover != self.hover {
                    self.hover = hover;
                    self.dirty = true;
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.dirty = true;
                let double = self
                    .last_click
                    .is_some_and(|(t, c, r)| self.now - t < DOUBLE_CLICK_SECS && (c, r) == (col, row));
                self.last_click = Some((self.now, col, row));
                if row == 0
                    && let Some(&(_, _, tab)) = self.regions.tabs.iter().find(|&&(a, b, _)| (a..b).contains(&col))
                {
                    self.tab = tab;
                    return;
                }
                if row == 1
                    && let Some(&(_, _, dir)) = self.regions.crumbs.iter().find(|&&(a, b, _)| (a..b).contains(&col))
                {
                    self.open(dir, None);
                    return;
                }
                if self
                    .regions
                    .unreadable
                    .is_some_and(|(a, b, y)| y == row && (a..b).contains(&col))
                {
                    self.overlay = Some(Overlay::Errors { row: 0 });
                    return;
                }
                match self.tab {
                    Tab::Tree => {
                        if let Some(item) = self.map.item_at(col, row) {
                            self.selected = Some(item);
                            if double {
                                self.zoom_in(item);
                            }
                        }
                    }
                    Tab::Ncdu => {
                        if let Some((r, first)) = self.regions.list
                            && r.contains(ratatui::layout::Position::new(col, row))
                        {
                            ncdu::click(self, first + usize::from(row - r.y), double);
                        }
                    }
                    Tab::Duplicates => {}
                }
            }
            MouseEventKind::Down(MouseButton::Right) if self.tab == Tab::Tree => {
                self.dirty = true;
                self.zoom_out();
            }
            MouseEventKind::ScrollUp if self.tab == Tab::Tree => {
                self.dirty = true;
                if let Some(Item::Dir(d)) = self.map.item_at(col, row) {
                    // In one level at the pointer: the child of the folder on
                    // screen that holds it.
                    let step = self.tree().and_then(|t| {
                        std::iter::successors(Some(d), |&a| t.parent(a)).find(|&a| t.parent(a) == Some(self.cwd))
                    });
                    if let Some(s) = step {
                        self.open(s, None);
                    }
                }
            }
            MouseEventKind::ScrollDown if self.tab == Tab::Tree => {
                self.dirty = true;
                self.zoom_out();
            }
            _ => {}
        }
    }

    /// What an action acts on: the marked items, or the chosen one when
    /// nothing is marked.
    pub fn acted_on(&self) -> Vec<Item> {
        if self.marks.is_empty() {
            self.selected.into_iter().collect()
        } else {
            self.marks.iter().copied().collect()
        }
    }

    /// `item`'s path, as the OS takes it.
    pub fn os_path(&self, item: Item) -> Option<PathBuf> {
        let tree = self.tree()?;
        let path = match item {
            Item::Dir(d) => tree.path(d),
            Item::File { dir, .. } => {
                let e = model::entry(tree, item)?;
                tss_scan::names::join([tree.path(dir).as_slice(), &e.name])
            }
        };
        Some(PathBuf::from(tss_scan::names::to_os(&path)))
    }

    /// Changes how the ncdu list is sorted: again to reverse. Both are
    /// saved.
    pub fn sort_by(&mut self, by: NcduSort) {
        if self.list.sort == by {
            self.list.reverse = !self.list.reverse;
        } else {
            self.list.sort = by;
            self.list.reverse = false;
            self.save(&NCDU_SORT, &by);
        }
        let reverse = self.list.reverse;
        self.save(&NCDU_REVERSE, &reverse);
    }

    /// The chosen item, if it is still there.
    pub fn chosen(&self) -> Option<model::Entry<'_>> {
        let tree = self.tree()?;
        model::entry(tree, self.selected?)
    }

    /// Says what a mode change did, and moves off the Tree where it went.
    pub fn set_look(&mut self, look: Look) {
        self.look = look;
        self.theme = Theme::new(look, self.terminal);
        if look.mode == Mode::Simple && self.tab == Tab::Tree {
            self.tab = Tab::Ncdu;
        }
        self.dirty = true;
    }

    /// Fills a template from the interface's words.
    pub fn fill(&self, template: &str, values: &[(&str, &dyn std::fmt::Display)]) -> String {
        strings::fill(template, values)
    }
}

/// Where carried mark `c` is in `tree`, `scanning` or not.
fn find_carried(tree: &Tree, c: &Carried, scanning: bool) -> Found {
    let child = |d: DirId, name: &[u8]| tree.children(d).find(|&x| tree.name(x) == name);
    // Not found in a folder still being read, it may yet come.
    let missing = |d: DirId| {
        if tree.flags(d).contains(DirFlags::SCANNING) {
            Found::NotYet
        } else {
            Found::Gone
        }
    };
    let Some(mut at) = child(c.parent, &c.name) else {
        return if scanning { Found::NotYet } else { Found::Gone };
    };
    for name in &c.below {
        match child(at, name) {
            Some(d) => at = d,
            None => return missing(at),
        }
    }
    match &c.file {
        None => Found::Here(Item::Dir(at)),
        Some(name) => {
            let here = tree
                .files_at(at, 0..tree.file_count(at) as u32)
                .any(|f| f.name == name.as_slice());
            if here {
                Found::Here(Item::file(at, name))
            } else if tree.flags(at).contains(DirFlags::LISTED) {
                Found::Gone
            } else {
                Found::NotYet
            }
        }
    }
}

#[cfg(test)]
mod tests;
