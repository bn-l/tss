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
//!
//! As a fresh scan of everything takes the tree's place, or a folder is
//! scanned again part way through the search, the search is run again
//! ([`Dupes::search_again`]) behind the list on screen, which stays, named
//! by the new tree's folders ([`carry`]), until the new search has found all
//! of it again. Its readers finish what they have in hand, and what was read
//! is remembered, so nothing is read twice.

mod carry;
mod progress;
pub mod replacing;
mod results;
mod search;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::info;
use tss_config::settings::{DUPLICATES_ORIGINAL, DUPLICATES_REFERENCE};
use tss_config::{Original, Paths};
use tss_duplicates::folders;
use tss_duplicates::replace::How;
use tss_duplicates::{Candidate, Choosing, Finder, First, FolderGroup, Held, MIN_SIZE};

use carry::{Carry, Last};
use results::{Edit, Results, Taken};
use search::{Search, Stage, Unread};

pub use carry::Carried;
use tss_filter::Matcher;
use tss_ingest::{Change, Cursor};
use tss_scan::{DirId, names};
use tss_tree::Tree;

use crate::added;
use crate::app::App;
use crate::background::{self, Polled, Running};
use crate::keys::Action;
use crate::model::{self, Item};
use crate::panes;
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

/// A group of copies, as listed: the folder or file that names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    Folders(DirId),
    Files(blake3::Hash),
}

impl Key {
    /// The same group, its folder known by another id now; none if gone.
    fn moved(self, to: impl Fn(DirId) -> Option<DirId>) -> Option<Key> {
        match self {
            Key::Folders(d) => to(d).map(Key::Folders),
            files => Some(files),
        }
    }
}

/// One line of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Group(usize),
    /// A copy: its group, and its place among the group's copies.
    Copy(usize, usize),
}

impl Row {
    /// The group it is of, or is.
    fn group(self) -> usize {
        match self {
            Row::Group(g) | Row::Copy(g, _) => g,
        }
    }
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
    /// When the last of its copies to be put in its folder was, while the
    /// list is sorted by that.
    added: Option<i64>,
}

impl Listed {
    /// Chooses its original and the copies that may go anew.
    fn choose(&mut self, choosing: &Choosing) {
        let chosen = choosing.choose(&self.copies, self.folder);
        (self.original, self.removable) = (chosen.original, chosen.removable);
    }

    /// Each copy's identity, with its path.
    fn items(&self) -> impl Iterator<Item = (Item, &Path)> {
        (0..self.copies.len()).map(|c| (copy_item(self, c), self.copies[c].path.as_path()))
    }

    /// What it is put in order by: what removing its copies frees, its
    /// original's name, how many copies, the newest of them, and the last
    /// put where it is.
    fn keyed(&self) -> model::Keyed<'_> {
        model::Keyed {
            size: self.waste,
            name: &self.copies[self.original].name,
            items: self.copies.len() as u64,
            modified: self.copies.iter().map(|c| c.mtime).max().unwrap_or(0),
            added: self.added,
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
    min_size: u64,
    same_layout: bool,
    search: Search,
    /// The search is run again: what the last one found, listed until then.
    last: Option<Last>,
    /// The tab says the search is done: from when it first settled, while
    /// its list is built again as the tree changes, since what a change
    /// takes off comes off the list at once; until the list is cleared or
    /// the search run again.
    done: bool,
    pub cursor: usize,
    pub scroll: usize,
    /// The rows it showed as last drawn: a page.
    page: usize,
    /// The order of the groups: every tab's list's.
    order: model::Order,
    /// When the copies listed were put in their folders, as far as asked.
    added: Arc<added::Asked>,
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
    /// How its originals were chosen: it knows already where each copy's
    /// folder really is, so choosing among them again asks nothing of the
    /// disk.
    choosing: Choosing,
    low: u64,
    shown: usize,
    rows: Vec<Row>,
    /// The list must be built again, as the groups or how they are shown
    /// changed; at once if the user changed it; and when the last build
    /// started, in the interface's seconds.
    stale: bool,
    urgent: bool,
    built_at: f64,
    /// What has been taken off since the list being built was started, and
    /// how often anything has been.
    edits: Vec<Taken>,
    taken: u64,
    listing: Option<Running<Built>>,
    /// Lists built so far: what a change has cost.
    builds: u64,
    /// The filter in force when the list was last asked for, by the
    /// number that changes with it ([`crate::filter::FilterState::in_force`]).
    filter_seen: u64,
    /// The folder on screen as → left the tab for a copy, and the one it
    /// went to: back from there, the tab is on the first again, not on the
    /// copy's folder alone.
    went: Option<(DirId, DirId)>,
}

/// The line chosen, to find it again once the list is built anew: its
/// group, and its copy by folder and name.
struct Chosen {
    group: Key,
    copy: Option<(DirId, Vec<u8>)>,
}

impl Chosen {
    /// The same, its folders known by other ids now; none if they are gone.
    fn moved(self, to: impl Fn(DirId) -> Option<DirId>) -> Option<Chosen> {
        Some(Chosen {
            group: self.group.moved(&to)?,
            copy: match self.copy {
                Some((dir, name)) => Some((to(dir)?, name)),
                None => None,
            },
        })
    }
}

/// While results come in, the list is built at most this often.
const LIST_EVERY: f64 = 0.5;

impl Dupes {
    fn new(top: DirId, settings: &Settings, seen: Cursor) -> Dupes {
        Dupes {
            top,
            view: top,
            went: None,
            min_size: settings.min_size.max(1),
            same_layout: settings.same_layout,
            search: Search::default(),
            last: None,
            done: false,
            cursor: 0,
            scroll: 0,
            page: 0,
            order: model::Order::default(),
            added: Arc::default(),
            open: HashSet::new(),
            references: settings.references.clone(),
            first: settings.first,
            kept: HashSet::new(),
            data: HashMap::new(),
            before: None,
            seen,
            list: Vec::new(),
            lines: Lines::default(),
            choosing: Choosing::default(),
            low: 0,
            shown: 0,
            rows: Vec::new(),
            stale: false,
            urgent: false,
            built_at: f64::NEG_INFINITY,
            edits: Vec::new(),
            taken: 0,
            listing: None,
            builds: 0,
            filter_seen: 0,
        }
    }

    /// What the tab holds, for the log: how far it has got, how much it has
    /// found and lists, the folders of small files still to read, and what
    /// its readers' hash cache takes.
    pub fn summary(&self) -> String {
        let (files, folders) = self.search.results.counts();
        let cache = match self.search.finder.as_ref().and_then(Finder::cache_in_memory) {
            Some((entries, bytes)) => format!("{entries} remembered in {} MiB", bytes >> 20),
            None => "none read".to_owned(),
        };
        format!(
            "{}: {files} file groups, {folders} folder groups, {} hashes, {} listed, {} jobs out, \
             {} folders of small files to go, hash cache {cache}",
            self.search.stage.name(),
            self.search.results.hashes.len(),
            self.shown,
            self.search.out,
            self.search.small.folders_left(),
        )
    }

    /// True while files are being read, or grouped.
    pub fn busy(&self) -> bool {
        self.search.stage != Stage::Done
    }

    /// What the readers found waits to be taken in, or jobs to be handed
    /// out: the loop comes straight back to them. What they finish of a
    /// search since run again waits until the new one reads.
    pub fn behind(&self) -> bool {
        self.search.finder.as_ref().is_some_and(|f| {
            (f.has_found() && matches!(self.search.stage, Stage::Hashing | Stage::Folders))
                || (self.search.stage == Stage::Folders
                    && self.search.out < tss_duplicates::AHEAD * f.readers()
                    && !self.search.small.is_empty())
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

    /// Whether group `g` has a copy in a folder being scanned again, which
    /// has no id until it has been; or may have, for folders of copies.
    fn scanned_again(&self, g: usize) -> bool {
        let l = &self.list[g];
        self.before
            .as_ref()
            .is_some_and(|b| l.folder || l.copies.iter().any(|c| b.contains_key(&c.dir)))
    }

    /// Why `groups` can't be deleted or replaced yet, if they can't: one is
    /// being scanned again, or one is of folders while the search is run
    /// again: their files' hashes, which say what is a copy of what, are
    /// read anew.
    fn waits(&self, w: &'static tss_strings::Duplicates, groups: impl Iterator<Item = usize>) -> Option<&'static str> {
        groups.into_iter().find_map(|g| {
            if self.scanned_again(g) {
                return Some(w.updating);
            }
            (self.last.is_some() && self.list[g].folder).then_some(w.folders_again)
        })
    }

    /// What the list is built from.
    fn found(&self) -> &Results {
        self.last.as_ref().map_or(&self.search.results, |l| &l.results)
    }

    /// Runs the search again. What is listed, of this tree, stays until it
    /// has all been looked at again; or `instead`, if given.
    fn search_again(&mut self, instead: Option<Results>) {
        let stage = self.search.stage.name();
        let found = self.search.start_over();
        // Begun again already, and not caught up: what that listed.
        let listed = match self.last.take() {
            Some(last) => {
                background::free(found);
                last.results
            }
            None => found,
        };
        let listed = match instead {
            Some(instead) => {
                background::free(listed);
                instead
            }
            None => listed,
        };
        let (groups, folders) = listed.counts();
        info!(stage, groups, folders, "duplicates: searching again behind the list");
        self.last = Last::of(listed);
        self.done = false;
    }

    /// Before folder `dir`, just taken out of its `parent` in the tree, is
    /// scanned again: notes where each folder the tab holds at or below it
    /// is, to find it again (see [`poll`]). A search still under way that
    /// takes in files there is run again after.
    pub fn before_rescan(&mut self, tree: &Tree, parent: DirId, dir: DirId) {
        if self.busy() && (tree.is_within(parent, self.top) || tree.is_within(self.top, dir)) {
            self.search_again(None);
        }
        let mut moving = self.search.results.dirs_within(tree, dir);
        if let Some(last) = &mut self.last {
            moving.extend(last.results.dirs_within(tree, dir));
        }
        moving.extend([self.top, self.view].into_iter().filter(|&x| tree.is_within(x, dir)));
        // Holding nothing the tab knows, its new id changes nothing here.
        if moving.is_empty() {
            return;
        }
        // Taken out, its folders' paths start from it.
        let above = tree.path(parent);
        let was = |x: DirId| names::join([above.as_slice(), tree.path(x).as_slice()]);
        let before = self.before.get_or_insert_with(HashMap::new);
        for x in moving {
            before.entry(x).or_insert_with(|| PathBuf::from(names::to_os(&was(x))));
        }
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
        self.search.results.rekey(&moved);
        if let Some(last) = &mut self.last {
            last.results.rekey(&moved);
        }
        let moved: HashMap<DirId, Option<DirId>> = moved.into_iter().collect();
        self.rename(|d| moved.get(&d).copied().unwrap_or(Some(d)));
        // Each was read again: what changed in it is no longer a copy.
        for (_, new) in moved.into_iter().filter(|(old, new)| Some(*old) != *new) {
            if let Some(dir) = new {
                self.take(tree, Edit::Changed(dir));
            }
        }
        true
    }

    /// Has the list name folders by their ids now, as `to` gives them:
    /// copies in those gone leave it. It is built again at once.
    fn rename(&mut self, to: impl Fn(DirId) -> Option<DirId>) {
        let chosen = self.chosen().and_then(|c| c.moved(&to));
        self.open = self.open.drain().filter_map(|k| k.moved(&to)).collect();
        // One being built names them as they were.
        self.listing = None;
        self.edits.clear();
        let mut list = std::mem::take(&mut self.list);
        for l in &mut list {
            let before = l.copies.len();
            l.copies.retain_mut(|c| match to(c.dir) {
                Some(d) => {
                    c.dir = d;
                    true
                }
                None => false,
            });
            if let Some(first) = l.copies.first()
                && l.folder
            {
                l.key = l.key.moved(&to).unwrap_or(Key::Folders(first.dir));
            }
            if (2..before).contains(&l.copies.len()) {
                l.choose(&self.choosing);
                l.waste = tss_duplicates::waste(&l.copies);
            }
        }
        let lines = Lines::of(&list);
        let choosing = std::mem::take(&mut self.choosing);
        let built = Built {
            list,
            lines,
            choosing,
            added: Arc::clone(&self.added),
        };
        self.put_list(built, chosen);
        self.relist();
    }

    /// The list, to be carried onto a fresh scan's tree: `filter`, the one
    /// in force.
    pub fn carry(&self, filter: Option<&Matcher>) -> Carry {
        Carry {
            input: self.list_input(filter),
            top: self.top,
            taken: self.taken,
        }
    }

    /// The copy on the chosen line; on a group's, its original.
    pub fn chosen_item(&self) -> Option<Item> {
        match *self.rows.get(self.cursor)? {
            Row::Copy(g, c) => Some(copy_item(&self.list[g], c)),
            Row::Group(g) => Some(copy_item(&self.list[g], self.list[g].original)),
        }
    }

    /// Whether `carried` is still what was found, less nothing since.
    pub fn stands(&self, carried: &Carried) -> bool {
        self.taken == carried.taken
    }

    /// A fresh scan's tree, its feed at `seen`, took the place of the one
    /// searched, `to` matching its folders to the new one's: the search is
    /// run again there, behind the list as `carried` there. False if the
    /// tab's own folder isn't in it.
    pub fn tree_replaced(&mut self, to: &HashMap<DirId, DirId>, seen: Cursor, carried: Option<Carried>) -> bool {
        let Some(&top) = to.get(&self.top) else {
            return false;
        };
        let to = |d: DirId| to.get(&d).copied();
        let chosen = self.chosen().and_then(|c| c.moved(to));
        self.open = self.open.drain().filter_map(|k| k.moved(to)).collect();
        (self.top, self.view) = (top, to(self.view).unwrap_or(top));
        self.went = self.went.and_then(|(from, at)| Some((to(from)?, to(at)?)));
        self.seen = seen;
        self.before = None;
        self.listing = None;
        self.edits.clear();
        let view = self.view;
        let (found, list) = match carried.filter(|c| c.view == view) {
            Some(c) => (c.results, c.list),
            None => Default::default(),
        };
        self.search_again(Some(found));
        self.put_list(list, chosen);
        self.relist();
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
        if self.search.matching.is_some() {
            self.search.while_matching.push(edit.clone());
        }
        // A folder whose small files are being handed out is handed out
        // again, so what is forgotten of it below is read again.
        if let Edit::Changed(dir) = edit {
            self.search.small.again(dir);
        }
        let mut taken = self.search.results.apply(tree, &edit);
        if let Some(last) = &mut self.last {
            taken = last.results.apply(tree, &edit);
        }
        if taken.is_empty() {
            return Some(false);
        }
        self.taken += 1;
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
        self.search.results.examined += (taken.files.len() + taken.folders.len()) as u64;
        for (i, was, shown) in take_off(&mut self.list, &self.lines, taken, &self.choosing) {
            let l = &self.list[i];
            self.low = self.low - was + shown_waste(l);
            if shown && l.copies.len() < 2 {
                self.shown -= 1;
            }
            let start = self.rows.partition_point(|r| r.group() < i);
            let end = self.rows.partition_point(|r| r.group() <= i);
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

    /// What the tab says is in duplicates, in bytes: for the log.
    pub fn total(&self) -> u64 {
        self.low
    }

    /// What the list is built from as it stands: `filter`, the one in force.
    fn list_input(&self, filter: Option<&Matcher>) -> ListInput {
        ListInput {
            files: self.found().files(),
            folders: self.found().folders(),
            references: self.references.clone(),
            first: self.first,
            kept: self.kept.clone(),
            data: self.data.clone(),
            view: self.view,
            filter: filter.cloned(),
            order: self.order,
            added: Arc::clone(&self.added),
        }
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

    /// The line chosen; none at the top of the list, unless its group is
    /// open: there the list is seen from its top, whatever comes there.
    fn chosen(&self) -> Option<Chosen> {
        let row = *self.rows.get(self.cursor)?;
        let l = &self.list[row.group()];
        (self.cursor > 0 || self.open.contains(&l.key)).then(|| Chosen {
            group: l.key,
            copy: match row {
                Row::Copy(_, c) => Some((l.copies[c].dir, l.copies[c].name.clone())),
                Row::Group(_) => None,
            },
        })
    }

    /// Puts in a list, just built, with where its copies are, after taking
    /// off it what has been taken off since it was started. The cursor goes
    /// to the line of `chosen`, if it shows, as far down the screen as it was.
    fn put_list(&mut self, built: Built, chosen: Option<Chosen>) {
        let Built {
            mut list,
            lines,
            choosing,
            added,
        } = built;
        self.added = added;
        for taken in std::mem::take(&mut self.edits) {
            take_off(&mut list, &lines, &taken, &choosing);
        }
        self.rows = rows(&self.open, &list);
        self.low = list.iter().map(shown_waste).sum();
        self.shown = list.iter().filter(|l| l.copies.len() >= 2).count();
        self.list = list;
        self.lines = lines;
        self.choosing = choosing;
        if let Some(at) = chosen.and_then(|c| self.line_of(&c)) {
            self.scroll = (self.scroll + at).saturating_sub(self.cursor);
            self.cursor = at;
        }
    }

    /// Where `chosen` is in the list: its group's line, if its copy isn't.
    fn line_of(&self, chosen: &Chosen) -> Option<usize> {
        let group = match chosen.group {
            Key::Files(hash) => *self.lines.files.get(&hash)?,
            Key::Folders(dir) => *self.lines.folders.get(&dir)?,
        };
        let at = self.rows.partition_point(|r| r.group() < group);
        let is_copy = |r: &Row| match (r, &chosen.copy) {
            (&Row::Copy(g, c), Some((dir, name))) => {
                let copy = &self.list[g].copies[c];
                copy.dir == *dir && copy.name == *name
            }
            _ => false,
        };
        let lines = self.rows[at..].iter().take_while(|r| r.group() == group);
        let copy = lines.clone().position(is_copy);
        lines.clone().next().map(|_| at + copy.unwrap_or(0))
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
fn take_off(list: &mut [Listed], lines: &Lines, taken: &Taken, choosing: &Choosing) -> Vec<(usize, u64, bool)> {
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
            l.choose(choosing);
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
        if let Some((from, to)) = app.dupes.as_mut().and_then(|d| d.went.take())
            && to == app.cwd
            && app.tree().is_some_and(|t| t.is_live(from))
        {
            app.open(from, None);
        }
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
    changed |= search::advance(app);
    if let Some(d) = app.dupes.as_mut()
        && d.last
            .as_ref()
            .is_some_and(|l| d.search.stage == Stage::Done || l.caught_up())
    {
        background::free(d.last.take());
        d.relist();
    }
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
/// is run again.
fn follow(app: &mut App) -> bool {
    let now = app.engine.feed_now();
    let Some(d) = app.dupes.as_mut() else {
        return false;
    };
    let changes: Option<Vec<Change>> = app.engine.changes_since(d.seen).map(Iterator::collect);
    let same_tree = app.engine.same_tree(d.seen);
    d.seen = now;
    let Some(tree) = app.engine.tree() else {
        return false;
    };
    let Some(changes) = changes else {
        // More changed than is kept: what was found may be of anything. Or
        // the tree tss opened on took the place of the empty one.
        if same_tree && tree.is_live(d.top) {
            d.search_again(Some(Results::default()));
            d.clear_list();
        } else {
            app.dupes = None;
        }
        return true;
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
            Polled::Done(built) => {
                let chosen = d.chosen();
                d.put_list(built, chosen);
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
    let input = d.list_input(matcher);
    d.listing = background::start_on("duplicates: the list", engine, waker, move |t, cancel| {
        build(t, &input, cancel)
    });
    changed
}

/// What a list is built from.
pub struct ListInput {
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
    /// When copies were put in their folders, as far as asked before, of
    /// this tree.
    added: Arc<added::Asked>,
    /// The filter in force: only the copies it keeps are listed (plan,
    /// section 8.4).
    filter: Option<Matcher>,
}

/// A list, where its copies are, and how its originals were chosen.
#[derive(Default)]
struct Built {
    list: Vec<Listed>,
    lines: Lines,
    choosing: Choosing,
    added: Arc<added::Asked>,
}

/// Every group as listed, largest waste first, folders before files, each
/// with what it frees beyond the folder groups holding its copies; a file
/// group they free all of isn't listed, unless its copies are clones. Only
/// copies at or below the folder shown count, and a group needs two there.
///
/// A filter picks files: with one, only the copies it keeps count, and
/// folders, which it can't keep, are listed by their files.
fn build(tree: &Tree, input: &ListInput, cancel: &background::Cancel) -> Option<Built> {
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
                added: None,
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
            added: None,
        };
        if l.waste > 0 || l.clones {
            files.push(l);
        }
    }
    let choosing = Choosing::new(&input.references, input.first).keeping(input.kept.clone());
    for l in out.iter_mut().chain(&mut files) {
        l.choose(&choosing);
    }
    let mut added = Arc::clone(&input.added);
    if input.order.by == tss_config::NcduSort::Added {
        let copies = out.iter().chain(&files).flat_map(Listed::items);
        added = Arc::new(added.about(tree, copies, cancel)?);
        for l in out.iter_mut().chain(&mut files) {
            l.added = l.items().filter_map(|(item, _)| added.of(item)).max();
        }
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
    Some(Built {
        lines: Lines::of(&out),
        list: out,
        choosing,
        added,
    })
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
    /// Each shares its data with the original already.
    Clones,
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
    if todo.is_empty() {
        return Err(Cannot::Clones);
    }
    let mut pairs = Vec::new();
    if l.folder {
        for c in &todo {
            pairs.extend(
                tss_duplicates::folders::pairs(tree, c.dir, original.dir, &d.search.results.hashes)
                    .ok_or(Cannot::Layout)?,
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

/// What holds a copy's bytes besides: `files`, each of the copy's files
/// by its path below it, with the file of its original holding the same
/// bytes, as the search saw it; and `folder`, the original of a folder.
fn backing(files: impl IntoIterator<Item = (Vec<u8>, Candidate)>, folder: Option<PathBuf>) -> tss_delete::Backing {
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
        folder,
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
    if d.search.unread.is_some() {
        return Some(format!("≤ {}", text::size(d.search.bound)));
    }
    if d.done() {
        return Some(format!("{} {}", app.words.status.done_mark, text::size(d.low)));
    }
    let figure = match d.search.stage {
        _ if d.last.is_some() => text::size(d.low),
        Stage::Waiting | Stage::Sizing => format!("≤ {}", text::size(d.search.bound)),
        _ => format!(
            "{}–{}",
            text::size(d.low),
            text::size(d.low.saturating_add(d.search.unsettled))
        ),
    };
    Some(format!("{} {figure}", ui::spinner(app.now, app.theme.ascii)))
}

/// Those of `picked` that nothing under way or waiting acts on, nor on the
/// group's original or anything in it, and how many the rest are.
fn untaken(
    d: &Dupes,
    tree: &Tree,
    claims: &crate::queued::Claims,
    picked: Vec<(usize, Vec<usize>)>,
) -> (Vec<(usize, Vec<usize>)>, usize) {
    let mut taken = 0;
    let free = picked
        .into_iter()
        .map(|(g, chosen)| {
            let l = &d.list[g];
            let all = chosen.len();
            let gone = claims.changes(tree, copy_item(l, l.original));
            let free: Vec<usize> = chosen
                .into_iter()
                .filter(|&c| !gone && !claims.overlap(tree, copy_item(l, c)))
                .collect();
            taken += all - free.len();
            (g, free)
        })
        .filter(|(_, free)| !free.is_empty())
        .collect();
    (free, taken)
}

/// What a key does on the tab.
pub fn act(app: &mut App, action: Action) {
    let claims = crate::queued::Claims::of(app);
    let Some(tree) = app.engine.tree() else {
        return;
    };
    let Some(d) = app.dupes.as_mut() else {
        return;
    };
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
        // On a copy, → and l go to it on the ncdu tab, as on the Smart tab.
        Action::Expand if matches!(d.rows.get(d.cursor), Some(Row::Copy(..))) => {
            if let Some(&copy) = under_cursor(app).first() {
                let from = app.cwd;
                crate::smart::show(app, copy);
                if let Some(d) = app.dupes.as_mut().filter(|_| app.tab != crate::app::Tab::Duplicates) {
                    d.went = Some((from, app.cwd));
                }
            }
        }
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
            let said = match &d.search.finder {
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
            if d.rows.get(d.cursor).is_some_and(|r| d.scanned_again(r.group())) {
                app.say(app.words.duplicates.updating);
                return;
            }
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
                app.mark(items);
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
            // One of several copies in reference folders may be chosen.
            let referenced = d.choosing.holds(&l.copies[l.original], l.folder) && !d.choosing.holds(copy, l.folder);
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
            let (picked, taken) = untaken(d, tree, &claims, picked);
            if picked.is_empty() && taken > 0 {
                crate::queued::already(app);
                return;
            }
            if let Some(why) = d.waits(&app.words.duplicates, picked.iter().map(|&(g, _)| g)) {
                app.say(why);
                return;
            }
            match plan_all(d, tree, &picked, how) {
                Ok(plan) => {
                    replacing::ask(app, Some(plan));
                    // Only beside the dialog: unopened, what it said stays.
                    let asking = matches!(app.overlay, Some(crate::app::Overlay::Replace(_)));
                    let w = app.words;
                    let left: Vec<String> = [(left_out, w.duplicates.not_copies), (taken, w.queue.left_out)]
                        .into_iter()
                        .filter(|&(count, _)| count > 0)
                        .map(|(count, template)| tss_strings::fill(template, &[("count", &count)]))
                        .collect();
                    if asking && !left.is_empty() {
                        app.say(left.join(" · "));
                    }
                }
                Err(Cannot::Original) => app.say(app.words.duplicates.original),
                Err(Cannot::Clones) => app.say(app.words.duplicates.clones_already),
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
            let (picked, taken) = untaken(d, tree, &claims, picked);
            if picked.is_empty() {
                crate::queued::already(app);
                return;
            }
            if let Some(why) = d.waits(&app.words.duplicates, picked.iter().map(|&(g, _)| g)) {
                app.say(why);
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
                        backing([(Vec::new(), original.clone())], None),
                    ));
                    continue;
                }
                // Not every file shown to have its bytes below the original:
                // not a copy as far as can be told.
                let Some(files) = folders::backing(tree, copy.dir, original.dir, &d.search.results.hashes) else {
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
                copies.push((Item::Dir(copy.dir), backing(files, Some(original.path.clone()))));
            }
            let w = &app.words.duplicates;
            let going = app.words.queue.left_out;
            let left: Vec<String> = [(left_out, w.not_copies), (unpaired, w.unpaired), (taken, going)]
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
    let words = app.words;
    let w = &words.duplicates;
    let claims = crate::queued::Claims::of(app);
    ui::fill(buf, r, th.bg);
    let (Some(tree), Some(d)) = (app.engine.tree(), app.dupes.as_mut()) else {
        return;
    };
    if r.height == 0 || r.width < ui::MIN_WIDTH {
        return;
    }
    let (low, high) = (d.low, d.low.saturating_add(d.search.unsettled));
    let read = d.search.read();
    let remembered = d
        .search
        .finder
        .as_ref()
        .map_or(d.search.remembered, |f| f.stats().cache_hits);
    let (head, ink) = match d.search.stage {
        _ if d.search.unread.is_some() => (
            tss_strings::fill(w.sizes_only, &[("size", &text::size(d.search.bound))]),
            Ink::new(th.warn, th.panel).bold(),
        ),
        // The last search's finds are listed while it is run again.
        _ if d.last.is_some() => (
            tss_strings::fill(w.again, &[("size", &text::size(low)), ("read", &text::size(read))]),
            Ink::new(th.text, th.panel).bold(),
        ),
        Stage::Waiting | Stage::Sizing => (
            tss_strings::fill(w.estimate, &[("size", &text::size(d.search.bound))]),
            Ink::new(th.warn, th.panel).bold(),
        ),
        Stage::Hashing => (
            tss_strings::fill(
                w.hashing,
                &[
                    ("low", &text::size(low)),
                    ("high", &text::size(high)),
                    ("candidates", &text::count(d.search.candidates as u64)),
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
    let head = match d.search.folded {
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
    let head = match d.search.failed {
        0 => head,
        n => format!("{head} · {}", tss_strings::fill(w.failed, &[("count", &n)])),
    };
    // While the search runs: a spinner, how far a stage reading files has
    // got, and what it is doing; once it is done, the keys.
    let paused = d.search.finder.as_ref().is_some_and(Finder::paused);
    let reading = |note: String| if paused { w.paused.to_owned() } else { note };
    let (done, note) = match d.search.stage {
        _ if d.before.is_some() => (None, w.updating.to_owned()),
        Stage::Waiting if catching_up => (None, w.caught_up_first.to_owned()),
        Stage::Waiting => (None, w.scan_first.to_owned()),
        Stage::Sizing => (None, w.sizing.to_owned()),
        // As groups are settled, by reading or by what was remembered: bytes
        // read alone never reach the most there is to read.
        Stage::Hashing => (
            Some(1.0 - d.search.unsettled as f64 / d.search.bound.max(1) as f64),
            reading(w.lockstep.to_owned()),
        ),
        Stage::Finding => (None, w.finding.to_owned()),
        Stage::Folders => (
            Some(d.search.small_read as f64 / d.search.small_total.max(1) as f64),
            reading(tss_strings::fill(
                w.checking,
                &[
                    ("folders", &text::count(d.search.possible.len() as u64)),
                    ("read", &text::count(d.search.small_read as u64)),
                    ("total", &text::count(d.search.small_total as u64)),
                ],
            )),
        ),
        Stage::Matching => (None, w.matching.to_owned()),
        Stage::Done if d.search.unread.is_some() => (None, String::new()),
        Stage::Done => (None, w.keys.to_owned()),
    };
    let spun = if d.done() { 0 } else { 2 };
    let wide = done.map_or(0, |_| (r.width / 3).min(30));
    let indent = 2 + spun + wide + if wide > 0 { 2 } else { 0 };
    let (body, under) = panes::heading(&th, buf, r, (&head, ink), (&note, indent));
    if let Some(y) = under {
        if spun > 0 {
            let spin = ui::spinner(app.now, th.ascii);
            ui::put(buf, r.x + 2, y, spin, 2, Ink::new(th.accent, th.panel));
        }
        if let Some(done) = done {
            ui::bar(buf, r.x + 2 + spun, y, wide, done, th.accent, th.bg);
        }
    }
    let h = usize::from(body.height);
    d.page = h;
    d.cursor = d.cursor.min(d.rows.len().saturating_sub(1));
    if d.cursor < d.scroll {
        d.scroll = d.cursor;
    } else if d.cursor >= d.scroll + h {
        d.scroll = d.cursor + 1 - h;
    }
    if d.rows.is_empty() {
        let msg = match &d.search.unread {
            Some(Unread::OpenedFromFile) => w.opened_from_file.to_owned(),
            Some(Unread::CantStart(e)) => tss_strings::fill(w.cant_read, &[("error", e)]),
            None if d.search.stage == Stage::Done => w.none.to_owned(),
            None => w.waiting.to_owned(),
        };
        let below = u16::from(body.height > 1);
        let area = Rect::new(r.x + 4, body.y + below, r.width - 8, body.height - below);
        ui::put_wrapped(buf, area, &msg, Ink::new(th.dim, th.bg));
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
        // A group's line says what becomes of its copies once something
        // does of each that may go.
        let fate = match *row {
            Row::Copy(g, c) => claims.fate(tree, copy_item(&d.list[g], c)),
            Row::Group(g) => {
                let fates: Option<Vec<_>> = markable(&d.list[g]).map(|i| claims.fate(tree, i)).collect();
                fates.and_then(|f| f.first().copied())
            }
        };
        let look = th.row(i == d.cursor, marked).going(fate.is_some());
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
                let each = if l.clones {
                    w.clones.to_owned()
                } else {
                    tss_strings::fill(w.each, &[("size", &text::size(l.size))])
                };
                let (said, ink) = match fate {
                    Some(f) => (f.word(words).to_owned(), Ink::new(th.warn, bg).bold()),
                    None => (each, Ink::new(look.faint, bg)),
                };
                let left = (r.right() - 2).saturating_sub(x);
                let beside = ui::beside(left, &said);
                let room = beside.unwrap_or(left);
                let name = text::truncate_middle(&name, usize::from(room));
                ui::put(buf, x, y, &name, room, Ink::new(look.text, bg));
                if beside.is_some() {
                    ui::put_right(buf, r.right() - 2, y, &said, ink);
                }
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
                let days = now.saturating_sub(copy.mtime) / 86_400;
                let modified = tss_strings::fill(w.modified, &[("age", &text::age(days))]);
                let (said, ink) = match fate {
                    Some(f) => (f.word(words).to_owned(), Ink::new(th.warn, bg).bold()),
                    None => (modified, Ink::new(look.faint, bg)),
                };
                let left = (r.right() - 2).saturating_sub(x);
                let beside = ui::beside(left, &said);
                let room = beside.unwrap_or(left);
                let path = text::truncate_middle(&path, usize::from(room));
                let path_ink = Ink::new(if is_original { look.text } else { look.dim }, bg);
                ui::put(buf, x, y, &path, room, path_ink);
                if beside.is_some() {
                    ui::put_right(buf, r.right() - 2, y, &said, ink);
                }
            }
        }
    }
    let shown = d.scroll..(d.scroll + h).min(d.rows.len());
    panes::edge(buf, r.right() - 1, (body.y, body.height), &shown, d.rows.len(), th.dim);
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
