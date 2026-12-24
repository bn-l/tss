//! Tab 3, Duplicates (plan, section 9): identical files and folders below
//! the folder the tab was opened on, and what removing the extra copies
//! would free. It reads nothing until the tab is first opened, and waits
//! for that folder's scan to finish, so it never competes with the scan.
//!
//! Before reading anything the header shows an upper bound from sizes
//! alone; as hashing goes on it narrows to a range, then an exact figure.
//! Groups are listed by what they would free, folders first; a folder
//! group stands for every file inside it. Hashing goes on, at background
//! priority, while other tabs are shown, and `p` pauses it.
//!
//! Nothing here walks the tree on the interface thread
//! (PLAN_responsive-interface.md, section 3.1). Grouping files by size,
//! finding the folders that could be copies, matching them, and building
//! the list run on a worker against a clone of the tree
//! ([`crate::background`]). The list is kept, and the tab bar, the drawing
//! and the keys all read it; it is built again at most twice a second, but
//! at once for what the user asked. A change to the tree takes out what it
//! makes uncertain, from the list too, and from a list being built when it
//! comes; what was found is kept by the folders it lies in, so that costs
//! what the change touches ([`results`]).
//!
//! Opened in a folder below the one searched, the tab shows the groups with
//! two copies or more inside it, which is what a search there would find,
//! without reading anything again.
//!
//! `c` and `L` replace copies with clones or hard links (`replacing`), and
//! `d` deletes them as the other tabs do. A folder the tab holds may be
//! scanned again meanwhile, which gives it a new id: the tab notes where
//! each such folder was, and finds it again once the scan is done.

mod progress;
pub mod replacing;
mod results;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::{info, warn};
use tss_config::settings::{DUPLICATES_ORIGINAL, DUPLICATES_REFERENCE};
use tss_config::{Original, Paths};
use tss_duplicates::folders::{self, Running as InRunning, ToRead};
use tss_duplicates::replace::How;
use tss_duplicates::{Candidate, Finder, First, FolderGroup, Found, Group, Held, Job, MIN_SIZE, Mix, SizeGroups};

use results::{Edit, Matched, Results, Taken};
use tss_filter::Matcher;
use tss_ingest::{Change, Cursor, Engine};
use tss_scan::queue::Waker;
use tss_scan::{DirId, names};
use tss_tree::{DirFlags, Tree};

use crate::app::App;
use crate::background::{self, Polled, Running};
use crate::keys::Action;
use crate::model::{self, Item};
use crate::text;
use crate::ui::{self, Ink};

/// Starts the readers: on the disk, or, in demo mode, on the generated tree.
pub type StartFinder = Box<dyn Fn() -> std::io::Result<Finder>>;

/// How the tab looks for copies: the settings it starts with.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Smaller files aren't candidates.
    pub min_size: u64,
    /// Folders holding originals.
    pub references: Vec<PathBuf>,
    pub first: First,
    /// Copies of folders must have the same names at the same paths.
    pub same_layout: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            min_size: MIN_SIZE,
            references: Vec::new(),
            first: First::default(),
            same_layout: false,
        }
    }
}

/// How far the tab has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// The folder is still being scanned.
    Waiting,
    /// Its files are being grouped by size, on a worker.
    Sizing,
    /// Size groups are with the readers.
    Hashing,
    /// Folders that could be copies are being found, on a worker.
    Finding,
    /// The small files of folders that may have a copy are with the readers.
    Folders,
    /// Folders are being matched, on a worker.
    Matching,
    Done,
}

impl Stage {
    /// Its name, for the log.
    fn name(self) -> &'static str {
        match self {
            Stage::Waiting => "Waiting",
            Stage::Sizing => "Sizing",
            Stage::Hashing => "Hashing",
            Stage::Finding => "Finding",
            Stage::Folders => "Folders",
            Stage::Matching => "Matching",
            Stage::Done => "Done",
        }
    }
}

/// A group of copies, as listed: the folder or file that names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    Folders(DirId),
    Files(blake3::Hash),
}

/// One line of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Group(usize),
    /// A copy: its group, and its place among the group's copies.
    Copy(usize, usize),
}

/// A group as listed: its copies, the original's place among them, and
/// what removing the others frees.
#[derive(Clone, Debug)]
struct Listed {
    key: Key,
    folder: bool,
    copies: Vec<Candidate>,
    original: usize,
    /// The copies an action may take: all but the original, and but any in
    /// a reference folder, which hold originals.
    removable: Vec<usize>,
    waste: u64,
    size: u64,
    /// Its copies already share their data: removing them frees nothing.
    clones: bool,
}

impl Listed {
    /// What it is put in order by: what removing its copies frees, its
    /// original's name, how many copies, and the newest of them.
    fn keyed(&self) -> model::Keyed<'_> {
        model::Keyed {
            size: self.waste,
            name: &self.copies[self.original].name,
            items: self.copies.len() as u64,
            modified: self.copies.iter().map(|c| c.mtime).max().unwrap_or(0),
        }
    }
}

/// Where each copy listed is: its group's line, by the group's hash for a
/// file, by the folder for a folder. Built with the list.
#[derive(Debug, Default)]
struct Lines {
    files: HashMap<blake3::Hash, usize>,
    folders: HashMap<DirId, usize>,
}

impl Lines {
    fn of(list: &[Listed]) -> Lines {
        let mut lines = Lines::default();
        for (i, l) in list.iter().enumerate() {
            match l.key {
                Key::Files(hash) => {
                    lines.files.insert(hash, i);
                }
                Key::Folders(_) => lines.folders.extend(l.copies.iter().map(|c| (c.dir, i))),
            }
        }
        lines
    }
}

/// The tab's state, from when it is first opened.
pub struct Dupes {
    /// The folder searched.
    pub top: DirId,
    /// The folder shown: the one searched, or one below it.
    view: DirId,
    stage: Stage,
    finder: Option<Finder>,
    min_size: u64,
    same_layout: bool,
    bound: u64,
    to_read: u64,
    candidates: usize,
    /// Folders folded by the memory limit, left out.
    folded: usize,
    /// Files that couldn't be read, or changed length meanwhile.
    failed: usize,
    /// Jobs with the readers, and the most their size groups could waste.
    out: usize,
    unsettled: u64,
    /// The groups of copies found, and every file's hash read.
    results: Results,
    /// The folders that could be copies, while their small files are read;
    /// those files not yet given to the readers; and how many in all have
    /// been read, of how many.
    possible: Vec<DirId>,
    small: ToRead,
    small_read: usize,
    small_total: usize,
    /// The tab says the search is done: from when it first settled, while
    /// its list is built again as the tree changes, since what a change
    /// takes off comes off the list at once; until the list is cleared.
    done: bool,
    /// Bytes read, kept once the readers have gone.
    read: u64,
    /// Files the hash cache answered for, kept so too.
    remembered: u64,
    pub cursor: usize,
    pub scroll: usize,
    /// The rows it showed as last drawn: a page.
    page: usize,
    /// The order of the groups: every tab's list's.
    order: model::Order,
    open: HashSet<Key>,
    pub references: Vec<PathBuf>,
    pub first: First,
    /// Copies made their group's original with `K`, by path, for the
    /// session: a reference folder still comes first.
    kept: HashSet<PathBuf>,
    /// Which stored copy of their bytes files and folders are, by path,
    /// as cloning them here made them: over what the finder saw.
    data: HashMap<PathBuf, (u64, u64)>,
    /// While folders it holds are scanned again: where each was.
    before: Option<HashMap<DirId, PathBuf>>,
    /// The feed of the tree's changes, read up to here.
    seen: Cursor,
    /// The list, where its copies are, what its groups shown free in all,
    /// how many it shows, and its lines. A group left with one copy stays
    /// in it, unshown, until it is built again.
    list: Vec<Listed>,
    lines: Lines,
    low: u64,
    shown: usize,
    rows: Vec<Row>,
    /// The list must be built again, as the groups or how they are shown
    /// changed; at once if the user changed it; and when the last build
    /// started, in the interface's seconds.
    stale: bool,
    urgent: bool,
    built_at: f64,
    /// What has been taken off since the list being built was started.
    edits: Vec<Taken>,
    /// The changes made while folders are matched: made again to what the
    /// matching finds.
    while_matching: Vec<Edit>,
    sizing: Option<Running<(SizeGroups, Mix)>>,
    finding: Option<Running<InRunning>>,
    matching: Option<Running<Matched>>,
    listing: Option<Running<(Vec<Listed>, Lines)>>,
    /// Lists built so far: what a change has cost.
    builds: u64,
    /// What the search logs as it goes.
    progress: progress::Progress,
    /// When the search began, once its folder's scan was over.
    began: Option<std::time::Instant>,
    /// The filter in force when the list was last asked for, by the
    /// number that changes with it ([`crate::filter::FilterState::in_force`]).
    filter_seen: u64,
    /// Why no file could be read, if none could: then sizes alone tell
    /// what may be copies, and the tab says so, not that there are none.
    unread: Option<Unread>,
}

/// Why the search read no file.
#[derive(Debug)]
enum Unread {
    /// The scan was opened from a file (`-f`): its files may be on
    /// another machine.
    OpenedFromFile,
    /// The readers couldn't start.
    CantStart(String),
}

/// While results come in, the list is built at most this often.
const LIST_EVERY: f64 = 0.5;

impl Dupes {
    fn new(top: DirId, settings: &Settings, seen: Cursor) -> Dupes {
        Dupes {
            top,
            view: top,
            stage: Stage::Waiting,
            finder: None,
            min_size: settings.min_size.max(1),
            same_layout: settings.same_layout,
            bound: 0,
            to_read: 0,
            candidates: 0,
            folded: 0,
            failed: 0,
            out: 0,
            unsettled: 0,
            results: Results::default(),
            possible: Vec::new(),
            small: ToRead::default(),
            small_read: 0,
            small_total: 0,
            done: false,
            read: 0,
            remembered: 0,
            cursor: 0,
            scroll: 0,
            page: 0,
            order: model::Order::default(),
            open: HashSet::new(),
            references: settings.references.clone(),
            first: settings.first,
            kept: HashSet::new(),
            data: HashMap::new(),
            before: None,
            seen,
            list: Vec::new(),
            lines: Lines::default(),
            low: 0,
            shown: 0,
            rows: Vec::new(),
            stale: false,
            urgent: false,
            built_at: f64::NEG_INFINITY,
            edits: Vec::new(),
            while_matching: Vec::new(),
            sizing: None,
            finding: None,
            matching: None,
            listing: None,
            builds: 0,
            progress: progress::Progress::default(),
            began: None,
            filter_seen: 0,
            unread: None,
        }
    }

    /// What the tab holds, for the log: how far it has got, how much it has
    /// found and lists, the folders of small files still to read, and what
    /// its readers' hash cache takes.
    pub fn summary(&self) -> String {
        let (files, folders) = self.results.counts();
        let cache = match self.finder.as_ref().and_then(Finder::cache_in_memory) {
            Some((entries, bytes)) => format!("{entries} remembered in {} MiB", bytes >> 20),
            None => "none read".to_owned(),
        };
        format!(
            "{}: {files} file groups, {folders} folder groups, {} hashes, {} listed, {} jobs out, \
             {} folders of small files to go, hash cache {cache}",
            self.stage.name(),
            self.results.hashes.len(),
            self.shown,
            self.out,
            self.small.folders_left(),
        )
    }

    /// True while files are being read, or grouped.
    pub fn busy(&self) -> bool {
        self.stage != Stage::Done
    }

    /// What the readers found waits to be taken in, or jobs to be handed
    /// out: the loop comes straight back to them.
    pub fn behind(&self) -> bool {
        self.finder.as_ref().is_some_and(|f| {
            f.has_found()
                || (self.stage == Stage::Folders
                    && self.out < tss_duplicates::AHEAD * f.readers()
                    && !self.small.is_empty())
        })
    }

    /// The search done, and its list built as it now stands.
    pub fn settled(&self) -> bool {
        !self.busy() && self.listing.is_none() && !self.stale
    }

    /// Whether the tab says it is done: only once it has settled, so what
    /// it says and what it lists agree, and then until its list is cleared.
    pub fn done(&self) -> bool {
        self.done
    }

    /// Before folder `dir` is scanned again: notes where each folder the
    /// tab holds at or below it is, to find it again (see [`poll`]). False
    /// if the tab must start over instead: it is still reading files there.
    pub fn before_rescan(&mut self, tree: &Tree, dir: DirId) -> bool {
        if self.busy() && (tree.is_within(dir, self.top) || tree.is_within(self.top, dir)) {
            return false;
        }
        let mut moving = self.results.dirs_within(tree, dir);
        moving.extend([self.top, self.view].into_iter().filter(|&x| tree.is_within(x, dir)));
        // Holding nothing the tab knows, its new id changes nothing here.
        if moving.is_empty() {
            return true;
        }
        let before = self.before.get_or_insert_with(HashMap::new);
        for x in moving {
            before
                .entry(x)
                .or_insert_with(|| PathBuf::from(names::to_os(&tree.path(x))));
        }
        true
    }

    /// Once the folders are scanned again: each found anew where it was,
    /// what has gone dropped. False if the tab's own folder has gone.
    fn rekey(&mut self, tree: &Tree) -> bool {
        let Some(before) = self.before.take() else {
            return true;
        };
        let fix = |dir: DirId| -> Option<DirId> {
            if tree.is_within(dir, DirId::ROOT) {
                return Some(dir);
            }
            model::dir_at(tree, before.get(&dir)?)
        };
        let Some(top) = fix(self.top) else {
            return false;
        };
        self.top = top;
        self.view = fix(self.view).unwrap_or(top);
        let moved: Vec<(DirId, Option<DirId>)> = before.keys().map(|&d| (d, fix(d))).collect();
        self.results.rekey(&moved);
        let moved: HashMap<DirId, Option<DirId>> = moved.into_iter().collect();
        self.open = std::mem::take(&mut self.open)
            .into_iter()
            .filter_map(|k| match k {
                Key::Folders(x) => moved.get(&x).copied().unwrap_or(Some(x)).map(Key::Folders),
                files => Some(files),
            })
            .collect();
        // Every id the list holds may have changed: it is built afresh.
        self.clear_list();
        true
    }

    /// Takes deleted `item` off the list. False if it held the tab's own
    /// folder.
    pub fn forget(&mut self, tree: &Tree, item: Item) -> bool {
        let edit = match item {
            Item::Dir(dir) => Edit::Gone {
                dir,
                parent: tree.parent(dir),
            },
            Item::File { dir, name } => Edit::File { dir, name },
        };
        self.take(tree, edit).is_some()
    }

    /// Takes off what `edit` makes uncertain: from what was found, the
    /// list, and a list being built, when it comes. Whether anything was;
    /// none if it took the tab's own folder, so the tab must go.
    fn take(&mut self, tree: &Tree, edit: Edit) -> Option<bool> {
        if let Edit::Gone { dir, .. } = edit
            && tree.is_within(self.top, dir)
        {
            return None;
        }
        if self.matching.is_some() {
            self.while_matching.push(edit.clone());
        }
        // A folder whose small files are being handed out is handed out
        // again, so what is forgotten of it below is read again.
        if let Edit::Changed(dir) = edit {
            self.small.again(dir);
        }
        let taken = self.results.apply(tree, &edit);
        if taken.is_empty() {
            return Some(false);
        }
        self.take_off(&taken);
        if self.listing.is_some() {
            self.edits.push(taken);
        }
        // What is left of each group touched is weighed again.
        self.stale = true;
        Some(true)
    }

    /// Takes what `taken` says off the list's lines: each group touched
    /// weighed as it stands, one left with a copy alone no longer shown.
    fn take_off(&mut self, taken: &Taken) {
        self.results.examined += (taken.files.len() + taken.folders.len()) as u64;
        let choosing = (&self.references[..], self.first, &self.kept);
        for (i, was, shown) in take_off(&mut self.list, &self.lines, taken, choosing) {
            let l = &self.list[i];
            self.low = self.low - was + shown_waste(l);
            if shown && l.copies.len() < 2 {
                self.shown -= 1;
            }
            let group = |r: &Row| match *r {
                Row::Group(g) | Row::Copy(g, _) => g,
            };
            let start = self.rows.partition_point(|r| group(r) < i);
            let end = self.rows.partition_point(|r| group(r) <= i);
            self.rows.splice(start..end, lines_of(&self.open, l, i));
        }
    }

    /// `copies` with what cloning them here made of their data.
    fn as_cloned(data: &HashMap<PathBuf, (u64, u64)>, mut copies: Vec<Candidate>) -> Vec<Candidate> {
        if !data.is_empty() {
            for c in &mut copies {
                c.data = data.get(&c.path).copied().or(c.data);
            }
        }
        copies
    }

    /// Notes that each copy of `pairs` is now a clone of its original: both
    /// one stored copy of their bytes, the original's if known.
    fn cloned<'a>(&mut self, pairs: impl Iterator<Item = (&'a Candidate, &'a Candidate)>) {
        for (copy, original) in pairs {
            let id = self
                .data
                .get(&original.path)
                .copied()
                .or(original.data)
                .unwrap_or_else(|| {
                    // Made here: no file system id can be (u64::MAX, _).
                    (u64::MAX, model::name_hash(&names::to_bytes(original.path.as_os_str())))
                });
            self.data.insert(original.path.clone(), id);
            self.data.insert(copy.path.clone(), id);
        }
        self.relist();
    }

    /// Takes copies replaced with hard links off the list: files, and
    /// folders by id. They are no longer copies.
    fn unlist<'a>(
        &mut self,
        tree: &Tree,
        files: impl Iterator<Item = &'a Candidate>,
        folders: impl Iterator<Item = DirId>,
    ) {
        let edit = Edit::Unlist {
            files: files.map(|c| (c.dir, c.name.clone())).collect(),
            folders: folders.collect(),
        };
        self.take(tree, edit);
    }

    /// Puts the groups in `order`, the list built again at once.
    pub fn set_order(&mut self, order: model::Order) {
        if self.order != order {
            self.order = order;
            self.relist();
        }
    }

    /// The list is to be built again at once: what the user asked for
    /// changed.
    fn relist(&mut self) {
        self.stale = true;
        self.urgent = true;
    }

    /// The list goes, to be built afresh: what it held no longer stands.
    fn clear_list(&mut self) {
        self.done = false;
        self.list.clear();
        self.lines = Lines::default();
        self.rows.clear();
        self.low = 0;
        self.shown = 0;
        self.relist();
    }

    /// Puts in `list`, just built, with where its copies are, after taking
    /// off it what has been taken off since it was started.
    fn put_list(&mut self, mut list: Vec<Listed>, lines: Lines) {
        for taken in std::mem::take(&mut self.edits) {
            take_off(&mut list, &lines, &taken, (&self.references, self.first, &self.kept));
        }
        self.rows = rows(&self.open, &list);
        self.low = list.iter().map(shown_waste).sum();
        self.shown = list.iter().filter(|l| l.copies.len() >= 2).count();
        self.list = list;
        self.lines = lines;
    }

    /// Shows the folder `view`, at or below the one searched.
    fn show(&mut self, view: DirId) {
        if self.view != view {
            self.view = view;
            self.cursor = 0;
            self.scroll = 0;
            self.clear_list();
        }
    }
}

/// What a group listed frees, if it is shown: it has two copies or more.
fn shown_waste(l: &Listed) -> u64 {
    if l.copies.len() >= 2 { l.waste } else { 0 }
}

/// Takes what `taken` says off the lines of `list`, found by `lines`. Each
/// group touched is weighed as it stands until the list is built again, the
/// largest copy kept. Each group touched, with what it freed before and
/// whether it was shown.
fn take_off(list: &mut [Listed], lines: &Lines, taken: &Taken, choosing: Choosing<'_>) -> Vec<(usize, u64, bool)> {
    let mut touched: HashMap<usize, (u64, bool)> = HashMap::new();
    let files = taken
        .files
        .iter()
        .filter_map(|(hash, dir, name)| Some((*lines.files.get(hash)?, *dir, Some(name))));
    let folders = taken
        .folders
        .iter()
        .filter_map(|dir| Some((*lines.folders.get(dir)?, *dir, None)));
    for (i, dir, name) in files.chain(folders) {
        let l = &mut list[i];
        let (was, before) = (shown_waste(l), l.copies.len());
        l.copies.retain(|c| c.dir != dir || name.is_some_and(|n| c.name != *n));
        if l.copies.len() != before {
            touched.entry(i).or_insert((was, before >= 2));
        }
    }
    for &i in touched.keys() {
        let l = &mut list[i];
        if l.copies.len() >= 2 {
            (l.original, l.removable) = chosen(&l.copies, choosing);
            l.waste = tss_duplicates::waste(&l.copies);
        }
    }
    touched.into_iter().map(|(i, (was, shown))| (i, was, shown)).collect()
}

/// Opens the tab on the folder on screen, starting a search there unless
/// it is at or below the one searched; then follows the tree's changes,
/// takes in what the readers and workers have found, and builds the list
/// again when it must, whatever tab shows. True if anything changed.
pub fn poll(app: &mut App) -> bool {
    let opened_here = app.tab == crate::app::Tab::Duplicates;
    if opened_here {
        let cwd = app.cwd;
        let within = app.dupes.as_ref().is_some_and(|d| d.before.is_none())
            && app
                .tree()
                .zip(app.dupes.as_ref())
                .is_some_and(|(t, d)| t.is_within(cwd, d.top));
        if within {
            app.dupes.as_mut().expect("checked").show(cwd);
        } else if app.dupes.as_ref().is_none_or(|d| d.before.is_none()) {
            let seen = app.engine.feed_now();
            let mut d = Dupes::new(cwd, &app.dupes_settings, seen);
            d.order = app.list.order();
            app.dupes = Some(d);
        }
    }
    if app.dupes.is_none() {
        return false;
    }
    let mut changed = follow(app);
    if app.dupes.as_ref().is_some_and(|d| d.before.is_some()) {
        if app.scanning() {
            return changed;
        }
        let (Some(d), Some(tree)) = (app.dupes.as_mut(), app.engine.tree()) else {
            return changed;
        };
        let was = d.top;
        if !d.rekey(tree) {
            app.dupes = None;
        } else if d.top != was && tree.parent(d.top) == Some(app.cwd) {
            // The view went up when its folder was scanned again: it comes
            // back down to it.
            app.cwd = d.top;
        }
        return true;
    }
    changed |= advance(app);
    changed |= list(app);
    if let Some(d) = app.dupes.as_mut()
        && !d.done
        && d.settled()
    {
        d.done = true;
        changed = true;
    }
    changed
}

/// Takes in the tree's changes since last looked: a folder read again
/// takes out what was found in it, and one gone takes out what it held. A
/// folder scanned again is noted before it goes ([`Dupes::before_rescan`]),
/// and found again after; deleted files are taken out as they go
/// ([`Dupes::forget`]). If the changes are no longer all known, the search
/// starts over.
fn follow(app: &mut App) -> bool {
    let now = app.engine.feed_now();
    let Some(d) = app.dupes.as_mut() else {
        return false;
    };
    let changes: Option<Vec<Change>> = app.engine.changes_since(d.seen).map(Iterator::collect);
    d.seen = now;
    let Some(changes) = changes else {
        // A fresh scan took the tree's place, or too much changed.
        app.dupes = None;
        return true;
    };
    let Some(tree) = app.engine.tree() else {
        return false;
    };
    let mut any = false;
    for c in changes {
        let Some(d) = app.dupes.as_mut() else {
            break;
        };
        match c {
            // What a folder read again held is no longer known to be copies,
            // nor are the folders holding it.
            Change::Listed(dir) if tree.is_within(dir, d.top) => {
                any |= d.take(tree, Edit::Changed(dir)) == Some(true);
            }
            Change::Removed { dir, parent } => {
                let noted = d.before.as_ref().is_some_and(|b| b.contains_key(&dir));
                if noted || !(tree.is_within(parent, d.top) || dir == d.top || tree.is_within(d.top, dir)) {
                    continue;
                }
                let gone = Edit::Gone {
                    dir,
                    parent: Some(parent),
                };
                match d.take(tree, gone) {
                    Some(taken) => any |= taken,
                    None => {
                        app.dupes = None;
                        any = true;
                    }
                }
            }
            _ => {}
        }
    }
    any
}

/// Moves the search on: starts what can start, and takes in what is done.
fn advance(app: &mut App) -> bool {
    let waker = app.waker();
    // A saved scan opened names files as they were when it was saved: it is
    // searched once caught up with what changed since, as a scan once done.
    let catching_up = app.catch_up().is_some();
    let (Some(d), engine) = (app.dupes.as_mut(), &mut app.engine) else {
        return false;
    };
    match d.stage {
        Stage::Waiting => {
            if catching_up
                || engine
                    .tree()
                    .is_none_or(|t| t.flags(d.top).contains(DirFlags::SCANNING))
            {
                return false;
            }
            let (top, min) = (d.top, d.min_size);
            d.sizing = background::start_on("duplicates: grouping by size", engine, waker, move |t, _| {
                let sizes = tss_duplicates::size_groups(t, top, min);
                let mix = Mix::of(sizes.groups.iter().flatten());
                Some((sizes, mix))
            });
            d.progress = progress::Progress::default();
            d.stage = Stage::Sizing;
            d.began.get_or_insert_with(std::time::Instant::now);
            false
        }
        Stage::Sizing => match d.sizing.as_ref().map(Running::poll) {
            Some(Polled::Done((sizes, mix))) => {
                d.sizing = None;
                (d.bound, d.to_read, d.candidates, d.folded) =
                    (sizes.bound, sizes.to_read, sizes.candidates, sizes.folded);
                let (seconds, groups) = (d.progress.ended("Sizing"), sizes.groups.len());
                start(d, sizes.groups, app.start_finder.as_ref());
                info!(
                    seconds,
                    candidates = d.candidates,
                    size_groups = groups,
                    bound_mb = d.bound / 1_000_000,
                    to_read_mb = d.to_read / 1_000_000,
                    folded = d.folded,
                    readers = d.finder.as_ref().map(|f| f.stats().readers),
                    spinning = d.finder.as_ref().is_some_and(Finder::spinning),
                    sizes = %mix,
                    footprint_mib = progress::footprint_mib(),
                    "duplicates: files grouped by size, reading them"
                );
                true
            }
            Some(Polled::Running) => false,
            Some(Polled::GaveUp) | None => {
                d.sizing = None;
                d.stage = Stage::Waiting;
                false
            }
        },
        Stage::Hashing | Stage::Folders => take_in(d, engine, waker),
        Stage::Finding => match d.finding.as_ref().map(Running::poll) {
            Some(Polled::Done(running)) => {
                d.finding = None;
                info!(
                    seconds = d.progress.ended("Finding"),
                    folders = running.folders.len(),
                    small_files = running.small,
                    read_folders = running.read.len(),
                    sizes = %running.mix,
                    footprint_mib = progress::footprint_mib(),
                    "duplicates: folders that may be copies found, reading their small files"
                );
                d.small = running.to_read(d.min_size);
                (d.small_read, d.small_total) = (0, running.small);
                d.possible = running.folders;
                d.stage = Stage::Folders;
                take_in(d, engine, waker);
                true
            }
            Some(Polled::Running) => false,
            Some(Polled::GaveUp) | None => {
                d.finding = None;
                d.stage = Stage::Hashing;
                false
            }
        },
        Stage::Matching => match d.matching.as_ref().map(Running::poll) {
            Some(Polled::Done(matched)) => {
                d.matching = None;
                d.results.put_matched(matched);
                // What changed while the folders were matched is taken off
                // what they matched as.
                if let Some(tree) = engine.tree() {
                    for edit in std::mem::take(&mut d.while_matching) {
                        let taken = d.results.apply(tree, &edit);
                        d.take_off(&taken);
                    }
                }
                d.stage = Stage::Done;
                d.relist();
                d.progress.ended("Matching");
                let (groups, folders) = d.results.counts();
                let seconds = d.began.map_or(0.0, |b| b.elapsed().as_secs_f64());
                info!(
                    seconds,
                    groups,
                    folders,
                    hashes = d.results.hashes.len(),
                    read = d.read,
                    mb_s = d.read as f64 / 1e6 / seconds.max(1e-3),
                    unreadable = d.failed,
                    stages = d.progress.stages(),
                    footprint_mib = progress::footprint_mib(),
                    "the duplicates search finished"
                );
                true
            }
            Some(Polled::Running) => false,
            Some(Polled::GaveUp) | None => {
                d.matching = None;
                d.while_matching.clear();
                d.stage = Stage::Folders;
                false
            }
        },
        Stage::Done => false,
    }
}

/// Hands the size groups to the readers, largest first.
fn start(d: &mut Dupes, groups: Vec<Vec<Candidate>>, start: Option<&StartFinder>) {
    let finder = match start.map(|s| s()) {
        Some(Ok(f)) => f,
        Some(Err(e)) => {
            warn!("can't start reading files for duplicates: {e}");
            d.unread = Some(Unread::CantStart(e.to_string()));
            d.stage = Stage::Done;
            return;
        }
        None => {
            d.unread = Some(Unread::OpenedFromFile);
            d.stage = Stage::Done;
            return;
        }
    };
    let mut groups = groups;
    if finder.spinning() {
        tss_duplicates::order::by_place(&mut groups);
    }
    d.out = groups.len();
    d.unsettled = d.bound;
    for g in groups {
        finder.give(Job::Group(g));
    }
    d.finder = Some(finder);
    d.stage = Stage::Hashing;
}

/// What the readers found since last asked; on to the folders once every
/// size group is in, and to matching them once their small files are.
///
/// What they found, and the next jobs, are each taken in or handed out for
/// at most half a slice of the interface's time: at 100,000 small files a
/// second the rest waits for the next pass, which comes at once
/// ([`Dupes::behind`]).
fn take_in(d: &mut Dupes, engine: &mut Engine, waker: Option<Waker>) -> bool {
    let Some(finder) = &d.finder else {
        return false;
    };
    d.progress.reading(d.stage.name(), finder.stats(), d.to_read);
    let slice = crate::jobs::BUDGET / 2;
    let began = std::time::Instant::now();
    let mut changed = false;
    while began.elapsed() < slice
        && let Some(f) = finder.try_found()
    {
        changed = true;
        match f {
            Found::Group { bound, result } => {
                d.out -= 1;
                d.unsettled = d.unsettled.saturating_sub(bound);
                d.failed += result.failed.len();
                d.results.add_groups(result.groups);
                d.stale = true;
            }
            Found::Hashed { hashed, failed } => {
                d.out -= 1;
                d.small_read += hashed.len() + failed.len();
                d.failed += failed.len();
                d.results.add_hashes(hashed);
            }
        }
    }
    // Small files are listed a few jobs ahead of the readers, from the tree
    // as it is now.
    if d.stage == Stage::Folders
        && let (Some(finder), Some(tree)) = (&d.finder, engine.tree())
    {
        let began = std::time::Instant::now();
        while d.out < tss_duplicates::AHEAD * finder.readers()
            && began.elapsed() < slice
            && let Some(job) = d.small.next_job(tree)
        {
            finder.give(Job::Whole(job));
            d.out += 1;
        }
    }
    if d.out == 0 && d.stage == Stage::Hashing {
        let read = d.finder.as_ref().map_or(0, Finder::read);
        info!(
            seconds = d.progress.ended("Hashing"),
            read_mb = read / 1_000_000,
            groups = d.results.counts().0,
            unreadable = d.failed,
            footprint_mib = progress::footprint_mib(),
            "duplicates: files of a size read"
        );
        let (top, min, files) = (d.top, d.min_size, d.results.files());
        d.finding = background::start_on("duplicates: finding folders", engine, waker, move |t, _| {
            let groups: Vec<Arc<Group>> = files.values().cloned().collect();
            Some(folders::running(t, top, &groups, min))
        });
        d.stage = Stage::Finding;
        return true;
    }
    if d.out == 0 && d.stage == Stage::Folders && d.small.is_empty() {
        if let Some(f) = d.finder.take() {
            (d.read, d.remembered) = (f.read(), f.stats().cache_hits);
        }
        info!(
            seconds = d.progress.ended("Folders"),
            read_mb = d.read / 1_000_000,
            hashes = d.results.hashes.len(),
            unreadable = d.failed,
            footprint_mib = progress::footprint_mib(),
            "duplicates: small files read, matching folders"
        );
        let (possible, hashes, same_layout) = (std::mem::take(&mut d.possible), d.results.take_hashes(), d.same_layout);
        let files = d.results.files();
        d.matching = background::start_on("duplicates: matching folders", engine, waker, move |t, _| {
            let stored = tss_duplicates::StoredAs::of(files.values().map(|g| &**g));
            let groups = folders::folder_groups(t, &possible, &hashes, same_layout, &stored);
            Some(Matched::new(groups, hashes))
        });
        d.stage = Stage::Matching;
        changed = true;
    }
    changed
}

/// Builds the list again on a worker when it must: at once for what the
/// user asked, else at most every [`LIST_EVERY`]; and puts a list built
/// in, with what was taken off since it started.
fn list(app: &mut App) -> bool {
    let (now, waker) = (app.now, app.waker());
    let (in_force, matcher) = app.filter.in_force();
    let (Some(d), engine) = (app.dupes.as_mut(), &mut app.engine) else {
        return false;
    };
    let mut changed = false;
    // Another filter lists other copies: built again, from the top.
    if in_force != d.filter_seen {
        d.filter_seen = in_force;
        d.cursor = 0;
        d.scroll = 0;
        d.relist();
    }
    if let Some(job) = &d.listing {
        match job.poll() {
            Polled::Done((list, lines)) => {
                d.put_list(list, lines);
                d.listing = None;
                changed = true;
            }
            Polled::GaveUp => {
                d.listing = None;
                d.edits.clear();
            }
            Polled::Running => return false,
        }
    }
    let due = d.urgent || now - d.built_at >= LIST_EVERY;
    if !d.stale || !due || d.listing.is_some() {
        return changed;
    }
    (d.stale, d.urgent) = (false, false);
    d.built_at = now;
    d.builds += 1;
    let input = ListInput {
        files: d.results.files(),
        folders: d.results.folders(),
        references: d.references.clone(),
        first: d.first,
        kept: d.kept.clone(),
        data: d.data.clone(),
        view: d.view,
        filter: matcher.cloned(),
        order: d.order,
    };
    d.listing = background::start_on("duplicates: the list", engine, waker, move |t, cancel| {
        build(t, &input, cancel)
    });
    changed
}

/// What a list is built from.
struct ListInput {
    files: results::Files,
    folders: results::Folders,
    references: Vec<PathBuf>,
    first: First,
    kept: HashSet<PathBuf>,
    data: HashMap<PathBuf, (u64, u64)>,
    /// Only copies at or below this folder are listed.
    view: DirId,
    /// The order of the groups: every tab's list's.
    order: model::Order,
    /// The filter in force: only the copies it keeps are listed (plan,
    /// section 8.4).
    filter: Option<Matcher>,
}

/// Every group as listed, largest waste first, folders before files, each
/// with what it frees beyond the folder groups holding its copies; a file
/// group they free all of isn't listed, unless its copies are clones. Only
/// copies at or below the folder shown count, and a group needs two there.
///
/// A filter picks files: with one, only the copies it keeps count, and
/// folders, which it can't keep, are listed by their files.
fn build(tree: &Tree, input: &ListInput, cancel: &background::Cancel) -> Option<(Vec<Listed>, Lines)> {
    let view = input.view;
    let shown = |dir: DirId| tree.is_within(dir, view);
    let mut tests: HashMap<DirId, tss_filter::InDir<'_>> = HashMap::new();
    let mut kept = |m: &Candidate| {
        let Some(matcher) = &input.filter else {
            return true;
        };
        let file = tss_tree::File {
            name: m.name.as_slice().into(),
            kind: tss_tree::FileKind::File,
            flags: tss_tree::FileFlags::default(),
            allocated: m.allocated,
            apparent: m.size,
            mtime: m.mtime,
        };
        tests
            .entry(m.dir)
            .or_insert_with(|| matcher.in_dir(tree, m.dir))
            .keeps(&file)
    };
    let folders: Vec<FolderGroup> = input
        .folders
        .values()
        .filter(|_| input.filter.is_none())
        .filter_map(|g| {
            let dirs: Vec<DirId> = g.dirs.iter().copied().filter(|&d| shown(d)).collect();
            (dirs.len() >= 2).then(|| FolderGroup { dirs, ..(**g).clone() })
        })
        .collect();
    let held = Held::new(tree, &folders);
    let stored = tss_duplicates::StoredAs::of(input.files.values().map(|g| &**g));
    let mut out: Vec<Listed> = folders
        .iter()
        .map(|g| {
            let copies = Dupes::as_cloned(&input.data, g.copies(tree, &stored));
            Listed {
                key: Key::Folders(g.dirs[0]),
                folder: true,
                original: 0,
                removable: Vec::new(),
                waste: held.folders(&copies),
                clones: tss_duplicates::clones(&copies),
                copies,
                size: g.allocated,
            }
        })
        .collect();
    let mut files: Vec<Listed> = Vec::new();
    for g in input.files.values() {
        if cancel.is_cancelled() {
            return None;
        }
        let members: Vec<Candidate> = g.members.iter().filter(|m| shown(m.dir) && kept(m)).cloned().collect();
        if members.len() < 2 {
            continue;
        }
        let copies = Dupes::as_cloned(&input.data, members);
        let l = Listed {
            key: Key::Files(g.hash),
            folder: false,
            original: 0,
            removable: Vec::new(),
            waste: held.files(&copies),
            clones: tss_duplicates::clones(&copies),
            copies,
            size: g.size,
        };
        if l.waste > 0 || l.clones {
            files.push(l);
        }
    }
    for l in out.iter_mut().chain(&mut files) {
        (l.original, l.removable) = chosen(&l.copies, (&input.references, input.first, &input.kept));
    }
    // Folders, then files, each in the list's order; ties in a steady one,
    // so the list doesn't shuffle.
    for part in [&mut out, &mut files] {
        part.sort_by(|a, b| {
            input
                .order
                .cmp(&a.keyed(), &b.keyed())
                .then_with(|| a.copies[0].path.cmp(&b.copies[0].path))
        });
    }
    out.extend(files);
    let lines = Lines::of(&out);
    Some((out, lines))
}

/// The group a line belongs to, and the copies an action on it takes: on
/// a group's line, every copy that may go; on a copy's, that one if it may.
/// The original stays, and so does every copy in a reference folder.
fn acted_on(lines: &[Row], cursor: usize, listed: &[Listed]) -> Option<(usize, Vec<usize>)> {
    match *lines.get(cursor)? {
        Row::Group(g) => Some((g, listed[g].removable.clone())),
        Row::Copy(g, c) => Some((g, listed[g].removable.iter().copied().filter(|&r| r == c).collect())),
    }
}

/// Why copies can't be replaced.
enum Cannot {
    /// The original is chosen, which stays.
    Original,
    /// The folders' files aren't all at the same paths.
    Layout,
    /// Each has other names, which replacing it would part it from.
    OtherNames,
}

/// What replacing copies `chosen` of group `l` takes: each file with the
/// file it becomes a clone or link of; folders file by file. Copies known
/// to be clones already aren't cloned again.
fn plan(d: &Dupes, tree: &Tree, l: &Listed, chosen: &[usize], how: How) -> Result<replacing::Plan, Cannot> {
    if chosen.is_empty() {
        return Err(Cannot::Original);
    }
    let original = &l.copies[l.original];
    let todo: Vec<&Candidate> = chosen
        .iter()
        .map(|&c| &l.copies[c])
        .filter(|c| how == How::Link || c.data.is_none() || c.data != original.data)
        .collect();
    let mut pairs = Vec::new();
    if l.folder {
        for c in &todo {
            pairs.extend(
                tss_duplicates::folders::pairs(tree, c.dir, original.dir, &d.results.hashes).ok_or(Cannot::Layout)?,
            );
        }
    } else {
        pairs.extend(todo.iter().map(|&c| (c.clone(), original.clone())));
    }
    // Some with other names among others are refused in their turn, saying so.
    let parts = |c: &Candidate| c.other_names && !how.keeps_other_names();
    if !pairs.is_empty() && pairs.iter().all(|(c, _)| parts(c)) {
        return Err(Cannot::OtherNames);
    }
    Ok(replacing::Plan {
        how,
        frees: pairs.iter().filter(|(c, _)| !parts(c)).map(|(c, _)| c.allocated).sum(),
        pairs,
        folders: if l.folder {
            todo.into_iter().map(|c| (c.clone(), original.clone())).collect()
        } else {
            Vec::new()
        },
    })
}

/// One plan of several groups' plans, or why none can be: groups whose
/// folders aren't laid out alike are left out of it.
fn plan_all(d: &Dupes, tree: &Tree, picked: &[(usize, Vec<usize>)], how: How) -> Result<replacing::Plan, Cannot> {
    let mut all = replacing::Plan {
        how,
        pairs: Vec::new(),
        folders: Vec::new(),
        frees: 0,
    };
    let mut why = Cannot::Original;
    for (g, chosen) in picked {
        match plan(d, tree, &d.list[*g], chosen, how) {
            Ok(p) => {
                all.pairs.extend(p.pairs);
                all.folders.extend(p.folders);
                all.frees += p.frees;
            }
            Err(e) => why = e,
        }
    }
    if all.pairs.is_empty() { Err(why) } else { Ok(all) }
}

/// How a group's original is chosen: its reference folders, the rule
/// that ranks the rest, and the copies kept with `K`.
type Choosing<'a> = (&'a [PathBuf], First, &'a HashSet<PathBuf>);

/// The original of `copies`, and the copies that may go: as the reference
/// folders and the rule choose, unless one of them was kept with `K` and
/// no reference folder holds the one they choose.
fn chosen(copies: &[Candidate], (references, first, kept): Choosing<'_>) -> (usize, Vec<usize>) {
    let ranked = tss_duplicates::original(copies, references, first);
    let by_hand = copies
        .iter()
        .position(|c| kept.contains(&c.path))
        .filter(|_| !tss_duplicates::is_referenced(&copies[ranked], references));
    match by_hand {
        Some(k) => (
            k,
            (0..copies.len())
                .filter(|&i| i != k && !tss_duplicates::is_referenced(&copies[i], references))
                .collect(),
        ),
        None => (ranked, tss_duplicates::removable(copies, references, first)),
    }
}

/// What holds a copy's bytes besides: `files`, each of the copy's files
/// by its path below it, with the file of its original holding the same
/// bytes, as the search saw it.
fn backing(files: impl IntoIterator<Item = (Vec<u8>, Candidate)>) -> tss_delete::Backing {
    let seen = |o: Candidate| {
        let expect = tss_delete::Expect::File {
            kind: tss_delete::Kind::File,
            size: o.size,
            mtime: o.mtime,
        };
        tss_delete::Target::new(o.path, expect)
    };
    tss_delete::Backing {
        files: files
            .into_iter()
            .map(|(place, o)| (PathBuf::from(names::to_os(&place)), seen(o)))
            .collect(),
    }
}

/// The chosen line's items: its copy, or every copy of its group, the
/// original among them.
pub fn under_cursor(app: &App) -> Vec<Item> {
    let Some(d) = app.dupes.as_ref() else {
        return Vec::new();
    };
    match d.rows.get(d.cursor) {
        Some(&Row::Copy(g, c)) => vec![copy_item(&d.list[g], c)],
        Some(&Row::Group(g)) => (0..d.list[g].copies.len()).map(|c| copy_item(&d.list[g], c)).collect(),
        None => Vec::new(),
    }
}

/// What marking group `l` marks: each of its copies that may go.
fn markable(l: &Listed) -> impl Iterator<Item = Item> + '_ {
    l.removable.iter().map(move |&c| copy_item(l, c))
}

/// The item copy `c` of group `l` is, as marks keep it.
fn copy_item(l: &Listed, c: usize) -> Item {
    let copy = &l.copies[c];
    if l.folder {
        Item::Dir(copy.dir)
    } else {
        Item::file(copy.dir, &copy.name)
    }
}

/// What `d`, `D`, `c` and `L` act on: the copies marked, by group, that
/// may go, if any are marked; else what the chosen line takes. With how
/// many marked items aren't such a copy here, and are left out.
fn picked(d: &Dupes, marks: &BTreeSet<Item>) -> (Vec<(usize, Vec<usize>)>, usize) {
    if marks.is_empty() {
        return (acted_on(&d.rows, d.cursor, &d.list).into_iter().collect(), 0);
    }
    let mut found = 0;
    let picked: Vec<(usize, Vec<usize>)> = d
        .list
        .iter()
        .enumerate()
        .filter(|(_, l)| l.copies.len() >= 2)
        .map(|(g, l)| {
            let chosen: Vec<usize> = l
                .removable
                .iter()
                .copied()
                .filter(|&c| marks.contains(&copy_item(l, c)))
                .collect();
            found += chosen.len();
            (g, chosen)
        })
        .filter(|(_, chosen)| !chosen.is_empty())
        .collect();
    (picked, marks.len().saturating_sub(found))
}

/// The lines of the list: each group, and the copies of those `open`.
fn rows(open: &HashSet<Key>, listed: &[Listed]) -> Vec<Row> {
    listed
        .iter()
        .enumerate()
        .flat_map(|(i, l)| lines_of(open, l, i))
        .collect()
}

/// The lines of group `l`, the `i`th: its own, and each copy's if it is
/// open; none once it is left with one copy.
fn lines_of<'a>(open: &HashSet<Key>, l: &'a Listed, i: usize) -> impl Iterator<Item = Row> + 'a {
    let shown = l.copies.len() >= 2;
    let copies = if shown && open.contains(&l.key) {
        l.copies.len()
    } else {
        0
    };
    shown
        .then_some(Row::Group(i))
        .into_iter()
        .chain((0..copies).map(move |c| Row::Copy(i, c)))
}

/// The figure beside the tab's name: the bound, the range, or the total;
/// after a spinner until the search is done, so it never looks done before
/// it is, and a tick once it is.
pub fn tab_figure(app: &App) -> Option<String> {
    let d = app.dupes.as_ref()?;
    if d.unread.is_some() {
        return Some(format!("≤ {}", text::size(d.bound)));
    }
    if d.done() {
        return Some(format!("{} {}", app.words.status.done_mark, text::size(d.low)));
    }
    let figure = match d.stage {
        Stage::Waiting | Stage::Sizing => format!("≤ {}", text::size(d.bound)),
        _ => format!(
            "{}–{}",
            text::size(d.low),
            text::size(d.low.saturating_add(d.unsettled))
        ),
    };
    Some(format!("{} {figure}", ui::spinner(app.now, app.theme.ascii)))
}

/// What a key does on the tab.
pub fn act(app: &mut App, action: Action) {
    let Some(tree) = app.engine.tree() else {
        return;
    };
    let Some(d) = app.dupes.as_mut() else {
        return;
    };
    if d.before.is_some() {
        return;
    }
    let on_copies = matches!(
        action,
        Action::Mark
            | Action::Reference
            | Action::Original
            | Action::Replace(_)
            | Action::Delete
            | Action::DeleteForGood
    );
    if on_copies && d.rows.is_empty() {
        app.say(app.words.duplicates.none_here);
        return;
    }
    let last = d.rows.len().saturating_sub(1);
    if let Some(to) = crate::keys::moved(action, d.cursor, last, d.page) {
        d.cursor = to;
        return;
    }
    match action {
        // Enter opens or closes the chosen group, → and l only open it, ←
        // and h only close it: as on the Smart tab.
        Action::Open | Action::Expand | Action::Parent => {
            let group = match d.rows.get(d.cursor) {
                Some(Row::Group(i) | Row::Copy(i, _)) => *i,
                None => return,
            };
            let key = d.list[group].key;
            let open = match action {
                Action::Expand => true,
                Action::Parent => false,
                _ => !d.open.contains(&key),
            };
            if open {
                d.open.insert(key);
            } else {
                d.open.remove(&key);
            }
            d.rows = rows(&d.open, &d.list);
            // Closing it from one of its copies leaves the cursor on it.
            d.cursor = d.rows.iter().position(|r| *r == Row::Group(group)).unwrap_or(0);
        }
        Action::Sort(by) => app.sort_by(by),
        Action::Pause => {
            let w = &app.words.duplicates;
            let said = match &d.finder {
                Some(f) if !d.done() => {
                    f.set_paused(!f.paused());
                    if f.paused() {
                        w.reading_paused
                    } else {
                        w.reading_resumed
                    }
                }
                _ => w.not_reading,
            };
            app.say(said);
        }
        Action::Reference => {
            let chosen = match d.rows.get(d.cursor) {
                Some(Row::Copy(g, c)) => Some(&d.list[*g].copies[*c]),
                Some(Row::Group(g)) => d.list.get(*g).map(|l| &l.copies[l.original]),
                None => None,
            };
            let Some(folder) = chosen.and_then(|c| c.path.parent()).map(Path::to_path_buf) else {
                return;
            };
            if !d.references.contains(&folder) {
                d.references.push(folder.clone());
            }
            d.relist();
            let references = d.references.clone();
            app.dupes_settings.references = references.clone();
            app.save(&DUPLICATES_REFERENCE, &Paths(references));
            let shown = names::escape(&names::to_bytes(folder.as_os_str())).into_owned();
            let said = tss_strings::fill(app.words.duplicates.referenced, &[("folder", &shown)]);
            app.say(said);
        }
        Action::Rank => {
            d.first = d.first.next();
            d.relist();
            let first = d.first;
            app.dupes_settings.first = first;
            app.save(&DUPLICATES_ORIGINAL, &original_setting(first));
            let w = &app.words.duplicates;
            let how = match first {
                First::Oldest => w.oldest,
                First::Shallowest => w.shallowest,
                First::ShortestName => w.shortest_name,
            };
            let said = tss_strings::fill(w.ranked, &[("how", &how)]);
            app.say(said);
        }
        // Space marks a copy, or every copy of a group that may go; marked
        // already, they are unmarked.
        Action::Mark => {
            let items: Vec<Item> = match d.rows.get(d.cursor) {
                Some(Row::Copy(g, c)) if d.list[*g].removable.contains(c) => vec![copy_item(&d.list[*g], *c)],
                Some(Row::Copy(..)) => {
                    app.say(app.words.duplicates.original);
                    return;
                }
                Some(Row::Group(g)) => markable(&d.list[*g]).collect(),
                None => return,
            };
            d.cursor = (d.cursor + 1).min(last);
            if items.is_empty() {
                app.say(app.words.duplicates.nothing_markable);
            } else if items.iter().all(|i| app.marks.contains(i)) {
                for i in &items {
                    app.marks.remove(i);
                }
            } else {
                app.marks.extend(items);
            }
        }
        // K makes the chosen copy its group's original.
        Action::Original => {
            let Some(&Row::Copy(g, c)) = d.rows.get(d.cursor) else {
                app.say(app.words.duplicates.keep_a_copy);
                return;
            };
            let l = &d.list[g];
            for other in &l.copies {
                d.kept.remove(&other.path);
            }
            let copy = &l.copies[c];
            d.kept.insert(copy.path.clone());
            app.marks.remove(&copy_item(l, c));
            let name = names::escape(&copy.name).into_owned();
            let referenced = tss_duplicates::is_referenced(&l.copies[l.original], &d.references) && l.original != c;
            d.relist();
            let said = if referenced {
                app.words.duplicates.kept_but_referenced
            } else {
                app.words.duplicates.kept
            };
            app.say(tss_strings::fill(said, &[("name", &name)]));
        }
        Action::Replace(how) => {
            let (picked, left_out) = picked(d, &app.marks);
            if picked.is_empty() {
                app.say(app.words.duplicates.original);
                return;
            }
            match plan_all(d, tree, &picked, how) {
                Ok(plan) => {
                    replacing::ask(app, Some(plan));
                    // Only beside the dialog: unopened, what it said stays.
                    let asking = matches!(app.overlay, Some(crate::app::Overlay::Replace(_)));
                    if asking && left_out > 0 {
                        app.say(tss_strings::fill(
                            app.words.duplicates.not_copies,
                            &[("count", &left_out)],
                        ));
                    }
                }
                Err(Cannot::Original) => app.say(app.words.duplicates.original),
                Err(Cannot::Layout) => app.say(app.words.duplicates.layout),
                Err(Cannot::OtherNames) => app.say(app.words.refused.other_names),
            }
        }
        Action::Delete | Action::DeleteForGood => {
            let asking = if action == Action::Delete {
                crate::delete::Asking::Trash
            } else {
                crate::delete::Asking::ForGood(1)
            };
            let (picked, left_out) = picked(d, &app.marks);
            if picked.iter().all(|(_, chosen)| chosen.is_empty()) {
                app.say(app.words.duplicates.original);
                return;
            }
            let mut notes = Vec::new();
            // Each copy with the files of its original holding its bytes,
            // which must still hold them as it goes.
            let (mut copies, mut unpaired) = (Vec::new(), 0);
            for (g, c) in picked
                .iter()
                .flat_map(|(g, chosen)| chosen.iter().map(move |&c| (*g, c)))
            {
                let l = &d.list[g];
                let original = &l.copies[l.original];
                let copy = &l.copies[c];
                if !l.folder {
                    copies.push((
                        Item::file(copy.dir, &copy.name),
                        backing([(Vec::new(), original.clone())]),
                    ));
                    continue;
                }
                // Not every file shown to have its bytes below the original:
                // not a copy as far as can be told.
                let Some(files) = folders::backing(tree, copy.dir, original.dir, &d.results.hashes) else {
                    unpaired += 1;
                    continue;
                };
                // A folder may hold names its original lacks: deleting it
                // loses those, though no contents.
                let only = folders::only_in(tree, copy.dir, original.dir);
                if !only.is_empty() {
                    let shown: Vec<String> = only.iter().take(3).map(|n| names::escape(n).into_owned()).collect();
                    let mut names = shown.join(", ");
                    if only.len() > shown.len() {
                        names.push_str(&tss_strings::fill(
                            app.words.duplicates.more,
                            &[("count", &(only.len() - shown.len()))],
                        ));
                    }
                    let folder = names::escape(&copy.name).into_owned();
                    notes.push(tss_strings::fill(
                        app.words.duplicates.only_here,
                        &[("folder", &folder), ("names", &names)],
                    ));
                }
                copies.push((Item::Dir(copy.dir), backing(files)));
            }
            let w = &app.words.duplicates;
            let left: Vec<String> = [(left_out, w.not_copies), (unpaired, w.unpaired)]
                .into_iter()
                .filter(|&(count, _)| count > 0)
                .map(|(count, template)| tss_strings::fill(template, &[("count", &count)]))
                .collect();
            if copies.is_empty() {
                app.say(left.join(" · "));
                return;
            }
            notes.splice(0..0, left);
            crate::delete::ask_for_copies(app, copies, notes, asking);
        }
        _ => {}
    }
}

/// The config file's word for `first`.
pub fn original_setting(first: First) -> Original {
    match first {
        First::Oldest => Original::Oldest,
        First::Shallowest => Original::Shallowest,
        First::ShortestName => Original::ShortestName,
    }
}

/// The criterion the config file's `original` names.
pub fn first_of(original: Original) -> First {
    match original {
        Original::Oldest => First::Oldest,
        Original::Shallowest => First::Shallowest,
        Original::ShortestName => First::ShortestName,
    }
}

/// Draws the tab in `r`.
pub fn draw(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    let catching_up = app.catch_up().is_some();
    let w = &app.words.duplicates;
    ui::fill(buf, r, th.bg);
    let (Some(tree), Some(d)) = (app.engine.tree(), app.dupes.as_mut()) else {
        return;
    };
    // Too small to hold a row, it shows nothing.
    if r.height < 5 || r.width < ui::MIN_WIDTH {
        return;
    }
    if d.before.is_some() {
        ui::put(
            buf,
            r.x + 4,
            r.y + 1,
            w.updating,
            r.width.saturating_sub(8),
            Ink::new(th.dim, th.bg),
        );
        return;
    }
    let (low, high) = (d.low, d.low.saturating_add(d.unsettled));
    let read = d.finder.as_ref().map_or(d.read, Finder::read);
    let remembered = d.finder.as_ref().map_or(d.remembered, |f| f.stats().cache_hits);
    ui::fill(buf, Rect::new(r.x, r.y, r.width, 2), th.panel);
    let (head, ink) = match d.stage {
        _ if d.unread.is_some() => (
            tss_strings::fill(w.sizes_only, &[("size", &text::size(d.bound))]),
            Ink::new(th.warn, th.panel).bold(),
        ),
        Stage::Waiting | Stage::Sizing => (
            tss_strings::fill(w.estimate, &[("size", &text::size(d.bound))]),
            Ink::new(th.warn, th.panel).bold(),
        ),
        Stage::Hashing => (
            tss_strings::fill(
                w.hashing,
                &[
                    ("low", &text::size(low)),
                    ("high", &text::size(high)),
                    ("candidates", &text::count(d.candidates as u64)),
                    ("read", &text::size(read)),
                ],
            ),
            Ink::new(th.text, th.panel).bold(),
        ),
        Stage::Done if d.done() => (
            tss_strings::fill(
                w.done,
                &[
                    ("size", &text::size(low)),
                    ("groups", &d.shown),
                    ("read", &text::size(read)),
                ],
            ),
            Ink::new(th.good, th.panel).bold(),
        ),
        Stage::Finding | Stage::Folders | Stage::Matching | Stage::Done => (
            tss_strings::fill(
                w.folders,
                &[
                    ("low", &text::size(low)),
                    ("high", &text::size(high)),
                    ("read", &text::size(read)),
                ],
            ),
            Ink::new(th.text, th.panel).bold(),
        ),
    };
    let head = match d.folded {
        0 => head,
        n => format!("{head} · {}", tss_strings::fill(w.folded, &[("count", &n)])),
    };
    // Files told apart, or found copies, by what earlier searches learned
    // of them, without reading them again.
    let head = match remembered {
        0 => head,
        n => format!(
            "{head} · {}",
            tss_strings::fill(w.remembered, &[("count", &text::count(n))])
        ),
    };
    let head = match d.failed {
        0 => head,
        n => format!("{head} · {}", tss_strings::fill(w.failed, &[("count", &n)])),
    };
    ui::put(buf, r.x + 2, r.y, &head, r.width.saturating_sub(4), ink);
    // While the search runs: a spinner, how far a stage reading files has
    // got, and what it is doing; once it is done, the keys.
    let paused = d.finder.as_ref().is_some_and(Finder::paused);
    let reading = |note: String| if paused { w.paused.to_owned() } else { note };
    let (done, note) = match d.stage {
        Stage::Waiting if catching_up => (None, w.caught_up_first.to_owned()),
        Stage::Waiting => (None, w.scan_first.to_owned()),
        Stage::Sizing => (None, w.sizing.to_owned()),
        // As groups are settled, by reading or by what was remembered: bytes
        // read alone never reach the most there is to read.
        Stage::Hashing => (
            Some(1.0 - d.unsettled as f64 / d.bound.max(1) as f64),
            reading(w.lockstep.to_owned()),
        ),
        Stage::Finding => (None, w.finding.to_owned()),
        Stage::Folders => (
            Some(d.small_read as f64 / d.small_total.max(1) as f64),
            reading(tss_strings::fill(
                w.checking,
                &[
                    ("folders", &text::count(d.possible.len() as u64)),
                    ("read", &text::count(d.small_read as u64)),
                    ("total", &text::count(d.small_total as u64)),
                ],
            )),
        ),
        Stage::Matching => (None, w.matching.to_owned()),
        Stage::Done if d.unread.is_some() => (None, String::new()),
        Stage::Done => (None, w.keys.to_owned()),
    };
    let mut x = r.x + 2;
    if !d.done() {
        let spin = ui::spinner(app.now, th.ascii);
        x = ui::put(buf, x, r.y + 1, spin, 2, Ink::new(th.accent, th.panel)) + 1;
    }
    if let Some(done) = done {
        let width = 30.min(r.right().saturating_sub(x + 2));
        ui::bar(buf, x, r.y + 1, width, done, th.accent, th.bg);
        x += width + 2;
    }
    ui::put(
        buf,
        x,
        r.y + 1,
        &note,
        r.right().saturating_sub(x + 2),
        Ink::new(th.faint, th.panel),
    );
    let body = Rect::new(r.x, r.y + 3, r.width, r.height.saturating_sub(3));
    let h = usize::from(body.height);
    d.page = h;
    d.cursor = d.cursor.min(d.rows.len().saturating_sub(1));
    if d.cursor < d.scroll {
        d.scroll = d.cursor;
    } else if d.cursor >= d.scroll + h {
        d.scroll = d.cursor + 1 - h;
    }
    if d.rows.is_empty() {
        let msg = match &d.unread {
            Some(Unread::OpenedFromFile) => w.opened_from_file.to_owned(),
            Some(Unread::CantStart(e)) => tss_strings::fill(w.cant_read, &[("error", e)]),
            None if d.stage == Stage::Done => w.none.to_owned(),
            None => w.waiting.to_owned(),
        };
        let room = r.width.saturating_sub(8);
        for (y, line) in (body.y + 1..body.bottom()).zip(text::wrap(&msg, usize::from(room))) {
            ui::put(buf, r.x + 4, y, &line, room, Ink::new(th.dim, th.bg));
        }
        return;
    }
    let top = tree.path(d.view);
    let now = tss_os::time::unix_now();
    for (i, row) in d.rows.iter().enumerate().skip(d.scroll).take(h) {
        let y = body.y + (i - d.scroll) as u16;
        // A group's line is marked once every copy that may go is.
        let marked = match *row {
            Row::Copy(g, c) => app.marks.contains(&copy_item(&d.list[g], c)),
            Row::Group(g) => model::all_marked(markable(&d.list[g]), &app.marks),
        };
        let look = th.row(i == d.cursor, marked);
        let bg = look.bg;
        // Accent on a marked row, inverted, would vanish into it.
        let accent = if look.inverted { look.text } else { th.accent };
        ui::fill(buf, Rect::new(r.x, y, r.width, 1), bg);
        if marked && !th.inverts_marks() {
            let x = if matches!(row, Row::Group(_)) { r.x + 1 } else { r.x + 6 };
            ui::put(buf, x, y, "●", 1, Ink::new(th.accent, bg));
        }
        match *row {
            Row::Group(g) => {
                let l = &d.list[g];
                let open = d.open.contains(&l.key);
                let mut x = ui::put(
                    buf,
                    r.x + 2,
                    y,
                    if open { "▾ " } else { "▸ " },
                    2,
                    Ink::new(look.dim, bg),
                );
                x = ui::put(
                    buf,
                    x,
                    y,
                    &format!("{:>9}", text::size(l.waste)),
                    9,
                    Ink::new(look.text, bg).bold(),
                ) + 3;
                let kind = format!("{} ×{}", if l.folder { w.folder } else { w.file }, l.copies.len());
                let kind_ink = if l.folder {
                    Ink::new(accent, bg)
                } else {
                    Ink::new(look.dim, bg)
                };
                x = ui::put(buf, x, y, &format!("{kind:<10}"), 10, kind_ink) + 1;
                let name = names::escape(&l.copies[l.original].name).into_owned();
                let room = r.right().saturating_sub(x + 24);
                ui::put(
                    buf,
                    x,
                    y,
                    &text::truncate_middle(&name, usize::from(room)),
                    room,
                    Ink::new(look.text, bg),
                );
                let each = if l.clones {
                    w.clones.to_owned()
                } else {
                    tss_strings::fill(w.each, &[("size", &text::size(l.size))])
                };
                ui::put_right(buf, r.right() - 2, y, &each, Ink::new(look.faint, bg));
            }
            Row::Copy(g, c) => {
                let l = &d.list[g];
                let copy = &l.copies[c];
                // The original stays, and so does every copy in a folder
                // of originals: each is starred.
                let is_original = !l.removable.contains(&c);
                let x = ui::put(
                    buf,
                    r.x + 8,
                    y,
                    if is_original { "★ " } else { "  " },
                    2,
                    Ink::new(accent, bg),
                );
                let path = relative(&top, &copy.path);
                let room = r.right().saturating_sub(x + 24);
                let ink = Ink::new(if is_original { look.text } else { look.dim }, bg);
                ui::put(buf, x, y, &text::truncate_middle(&path, usize::from(room)), room, ink);
                let days = now.saturating_sub(copy.mtime) / 86_400;
                let modified = tss_strings::fill(w.modified, &[("age", &text::age(days))]);
                ui::put_right(buf, r.right() - 2, y, &modified, Ink::new(look.faint, bg));
            }
        }
    }
}

/// `path` below the folder at `top`, made safe to print.
fn relative(top: &[u8], path: &Path) -> String {
    let bytes = names::to_bytes(path.as_os_str());
    let inside = bytes
        .strip_prefix(top)
        .map(|rest| rest.strip_prefix(names::SEPARATOR).unwrap_or(rest))
        .unwrap_or(&bytes);
    names::escape(inside).into_owned()
}

#[cfg(test)]
mod tests;
