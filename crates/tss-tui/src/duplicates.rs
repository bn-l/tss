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
//! `c` and `l` replace copies with clones or hard links (`replacing`), and
//! `d` deletes them as the other tabs do. A folder the tab holds may be
//! scanned again meanwhile, which gives it a new id: the tab notes where
//! each such folder was, and finds it again once the scan is done.

pub mod replacing;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::warn;
use tss_config::settings::{DUPLICATES_ORIGINAL, DUPLICATES_REFERENCE};
use tss_config::{Original, Paths};
use tss_duplicates::folders::{self, Running};
use tss_duplicates::replace::How;
use tss_duplicates::{Candidate, Finder, First, FolderGroup, Found, Group, Held, Job, MIN_SIZE, size_groups};
use tss_scan::{DirId, names};
use tss_tree::{DirFlags, Tree};

use crate::app::App;
use crate::keys::Action;
use crate::model::{self, Item};
use crate::strings;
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
    /// Size groups are with the readers.
    Hashing,
    /// The small files of folders that may have a copy are with them.
    Folders,
    Done,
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

/// The tab's state, from when it is first opened.
pub struct Dupes {
    pub top: DirId,
    stage: Stage,
    finder: Option<Finder>,
    min_size: u64,
    same_layout: bool,
    bound: u64,
    to_read: u64,
    candidates: usize,
    /// Folders folded by the memory limit, left out.
    folded: usize,
    /// Jobs with the readers, and the most their size groups could waste.
    out: usize,
    unsettled: u64,
    groups: Vec<Group>,
    folders: Vec<FolderGroup>,
    running: Running,
    hashes: HashMap<(DirId, Vec<u8>), blake3::Hash>,
    /// Bytes read, kept once the readers have gone.
    read: u64,
    pub cursor: usize,
    pub scroll: usize,
    open: HashSet<Key>,
    pub references: Vec<PathBuf>,
    pub first: First,
    /// Which stored copy of their bytes files and folders are, by path,
    /// as cloning them here made them: over what the finder saw.
    data: HashMap<PathBuf, (u64, u64)>,
    /// While folders it holds are scanned again: where each was.
    before: Option<HashMap<DirId, PathBuf>>,
}

impl Dupes {
    fn new(top: DirId, settings: &Settings) -> Dupes {
        Dupes {
            top,
            stage: Stage::Waiting,
            finder: None,
            min_size: settings.min_size.max(1),
            same_layout: settings.same_layout,
            bound: 0,
            to_read: 0,
            candidates: 0,
            folded: 0,
            out: 0,
            unsettled: 0,
            groups: Vec::new(),
            folders: Vec::new(),
            running: Running::default(),
            hashes: HashMap::new(),
            read: 0,
            cursor: 0,
            scroll: 0,
            open: HashSet::new(),
            references: settings.references.clone(),
            first: settings.first,
            data: HashMap::new(),
            before: None,
        }
    }

    /// Every folder the tab holds: its own, its copies', its files'.
    fn held(&self) -> impl Iterator<Item = DirId> + '_ {
        std::iter::once(self.top)
            .chain(self.groups.iter().flat_map(|g| g.members.iter().map(|m| m.dir)))
            .chain(self.folders.iter().flat_map(|g| g.dirs.iter().copied()))
            .chain(self.hashes.keys().map(|k| k.0))
    }

    /// Before folder `dir` is scanned again: notes where each folder the
    /// tab holds at or below it is, to find it again (see [`poll`]). False
    /// if the tab must start over instead: it is still reading files there.
    pub fn before_rescan(&mut self, tree: &Tree, dir: DirId) -> bool {
        if self.busy() && (tree.is_within(dir, self.top) || tree.is_within(self.top, dir)) {
            return false;
        }
        let moving: Vec<DirId> = self.held().filter(|&x| tree.is_within(x, dir)).collect();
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
        for g in &mut self.groups {
            g.members.retain_mut(|m| fix(m.dir).map(|d| m.dir = d).is_some());
        }
        self.groups.retain(|g| g.members.len() >= 2);
        for g in &mut self.folders {
            g.dirs.retain_mut(|x| fix(*x).map(|d| *x = d).is_some());
        }
        self.folders.retain(|g| g.dirs.len() >= 2);
        self.hashes = std::mem::take(&mut self.hashes)
            .into_iter()
            .filter_map(|((dir, name), h)| Some(((fix(dir)?, name), h)))
            .collect();
        self.open = std::mem::take(&mut self.open)
            .into_iter()
            .filter_map(|k| match k {
                Key::Folders(x) => fix(x).map(Key::Folders),
                files => Some(files),
            })
            .collect();
        true
    }

    /// Takes deleted `item` off the list. False if it held the tab's own
    /// folder.
    pub fn forget(&mut self, tree: &Tree, item: Item) -> bool {
        let gone = |dir: DirId, name: &[u8]| match item {
            Item::Dir(x) => tree.is_within(dir, x),
            Item::File { dir: d, name: n } => d == dir && model::name_hash(name) == n,
        };
        for g in &mut self.groups {
            g.members.retain(|m| !gone(m.dir, &m.name));
        }
        self.groups.retain(|g| g.members.len() >= 2);
        // A duplicate folder goes with it, and so does one it was in: that
        // one no longer holds what its copies hold.
        let (in_dir, top_gone) = match item {
            Item::Dir(x) => (x, tree.is_within(self.top, x)),
            Item::File { dir, .. } => (dir, false),
        };
        for g in &mut self.folders {
            g.dirs
                .retain(|&d| !tree.is_within(d, in_dir) && !tree.is_within(in_dir, d));
        }
        self.folders.retain(|g| g.dirs.len() >= 2);
        !top_gone
    }

    /// Folder `dir` was read again, its files changed: the copies found in
    /// it, and the duplicate folders holding it, are no longer known to be.
    pub fn changed(&mut self, tree: &Tree, dir: DirId) {
        for g in &mut self.groups {
            g.members.retain(|m| m.dir != dir);
        }
        self.groups.retain(|g| g.members.len() >= 2);
        for g in &mut self.folders {
            g.dirs.retain(|&d| !tree.is_within(dir, d));
        }
        self.folders.retain(|g| g.dirs.len() >= 2);
    }

    /// `copies` with what cloning them here made of their data.
    fn as_cloned(&self, mut copies: Vec<Candidate>) -> Vec<Candidate> {
        if !self.data.is_empty() {
            for c in &mut copies {
                c.data = self.data.get(&c.path).copied().or(c.data);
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
    }

    /// Takes copies replaced with hard links off the list: files by path,
    /// folders by id. They are no longer copies.
    fn unlist<'a>(&mut self, files: impl Iterator<Item = &'a Path>, folders: impl Iterator<Item = DirId>) {
        let files: HashSet<&Path> = files.collect();
        let folders: HashSet<DirId> = folders.collect();
        for g in &mut self.groups {
            g.members.retain(|m| !files.contains(m.path.as_path()));
        }
        self.groups.retain(|g| g.members.len() >= 2);
        for g in &mut self.folders {
            g.dirs.retain(|d| !folders.contains(d));
        }
        self.folders.retain(|g| g.dirs.len() >= 2);
    }
}

/// Starts the tab on the folder on screen when it is opened, then takes in
/// what the readers have found, whatever tab shows. True if anything
/// changed.
pub fn poll(app: &mut App) -> bool {
    let opened_here = app.tab == crate::app::Tab::Duplicates;
    if app.dupes.as_ref().is_some_and(|d| d.before.is_some()) {
        if app.scanning() {
            return false;
        }
        let (Some(d), Some(tree)) = (app.dupes.as_mut(), app.engine.tree()) else {
            return false;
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
    if opened_here && app.dupes.as_ref().is_none_or(|d| d.top != app.cwd) {
        app.dupes = Some(Dupes::new(app.cwd, &app.dupes_settings));
    }
    let (Some(d), Some(tree)) = (app.dupes.as_mut(), app.engine.tree()) else {
        return false;
    };
    match d.stage {
        Stage::Waiting => {
            if d.bound == 0 && d.candidates == 0 || !tree.flags(d.top).contains(DirFlags::SCANNING) {
                let sizes = size_groups(tree, d.top, d.min_size);
                (d.bound, d.to_read, d.candidates, d.folded) =
                    (sizes.bound, sizes.to_read, sizes.candidates, sizes.folded);
                if !tree.flags(d.top).contains(DirFlags::SCANNING) {
                    start(d, sizes.groups, app.start_finder.as_ref());
                }
                return true;
            }
            false
        }
        Stage::Hashing | Stage::Folders => take_in(d, tree),
        Stage::Done => false,
    }
}

impl Dupes {
    /// True while files are being read.
    pub fn busy(&self) -> bool {
        matches!(self.stage, Stage::Waiting | Stage::Hashing | Stage::Folders)
    }
}

/// Hands the size groups to the readers, largest first.
fn start(d: &mut Dupes, groups: Vec<Vec<Candidate>>, start: Option<&StartFinder>) {
    let finder = match start.map(|s| s()) {
        Some(Ok(f)) => f,
        Some(Err(e)) => {
            warn!("can't start reading files for duplicates: {e}");
            d.stage = Stage::Done;
            return;
        }
        None => {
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
    d.stage = if d.out == 0 { Stage::Folders } else { Stage::Hashing };
}

/// What the readers found since last asked; on to the folders once every
/// size group is in, and done once they are.
fn take_in(d: &mut Dupes, tree: &Tree) -> bool {
    let Some(finder) = &d.finder else {
        return false;
    };
    let found = finder.found();
    let mut changed = !found.is_empty();
    for f in found {
        match f {
            Found::Group { bound, result } => {
                d.out -= 1;
                d.unsettled = d.unsettled.saturating_sub(bound);
                for g in &result.groups {
                    for m in &g.members {
                        d.hashes.insert((m.dir, m.name.clone()), g.hash);
                    }
                }
                d.groups.extend(result.groups);
            }
            Found::Hashed { hashed, failed: _ } => {
                d.out -= 1;
                for (c, h) in hashed {
                    d.hashes.insert((c.dir, c.name), h);
                }
            }
        }
    }
    if d.out == 0 && d.stage == Stage::Hashing {
        d.running = folders::running(tree, d.top, &d.groups, d.min_size);
        d.stage = Stage::Folders;
        d.out = finder.give_whole(std::mem::take(&mut d.running.small));
        changed = true;
    }
    if d.out == 0 && d.stage == Stage::Folders {
        d.read = finder.read();
        d.folders = folders::folder_groups(tree, &d.running.folders, &d.hashes, d.same_layout);
        d.stage = Stage::Done;
        d.finder = None;
        changed = true;
    }
    changed
}

/// Every group as listed, largest waste first, folders before files, each
/// with what it frees beyond the folder groups holding its copies; a file
/// group they free all of isn't listed, unless its copies are clones.
fn listed(d: &Dupes, tree: &Tree) -> Vec<Listed> {
    let held = Held::new(tree, &d.folders);
    let mut out: Vec<Listed> = d
        .folders
        .iter()
        .map(|g| {
            let copies = d.as_cloned(g.copies(tree));
            Listed {
                key: Key::Folders(g.dirs[0]),
                folder: true,
                original: tss_duplicates::original(&copies, &d.references, d.first),
                removable: tss_duplicates::removable(&copies, &d.references, d.first),
                waste: held.folders(&copies),
                clones: tss_duplicates::clones(&copies),
                copies,
                size: g.allocated,
            }
        })
        .collect();
    let mut files: Vec<Listed> = d
        .groups
        .iter()
        .map(|g| {
            let copies = d.as_cloned(g.members.clone());
            Listed {
                key: Key::Files(g.hash),
                folder: false,
                original: tss_duplicates::original(&copies, &d.references, d.first),
                removable: tss_duplicates::removable(&copies, &d.references, d.first),
                waste: held.files(&copies),
                clones: tss_duplicates::clones(&copies),
                copies,
                size: g.size,
            }
        })
        .filter(|l| l.waste > 0 || l.clones)
        .collect();
    // Ties in a steady order, so the list doesn't shuffle.
    files.sort_by_cached_key(|l| (std::cmp::Reverse((l.waste, l.size)), l.copies[0].path.clone()));
    out.sort_by_cached_key(|l| (std::cmp::Reverse((l.waste, l.size)), l.copies[0].path.clone()));
    out.extend(files);
    out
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
            pairs.extend(tss_duplicates::folders::pairs(tree, c.dir, original.dir, &d.hashes).ok_or(Cannot::Layout)?);
        }
    } else {
        pairs.extend(todo.iter().map(|&c| (c.clone(), original.clone())));
    }
    Ok(replacing::Plan {
        how,
        frees: pairs.iter().map(|(c, _)| c.allocated).sum(),
        pairs,
        folders: if l.folder {
            todo.into_iter().cloned().collect()
        } else {
            Vec::new()
        },
        original: l.folder.then(|| original.clone()),
    })
}

/// The lines of the list: each group, and the copies of those open.
fn rows(d: &Dupes, listed: &[Listed]) -> Vec<Row> {
    let mut out = Vec::new();
    for (i, l) in listed.iter().enumerate() {
        out.push(Row::Group(i));
        if d.open.contains(&l.key) {
            out.extend((0..l.copies.len()).map(|c| Row::Copy(i, c)));
        }
    }
    out
}

/// What removing the copies frees: what is known, and the most it could
/// come to with what is still being read.
fn range(d: &Dupes, listed: &[Listed]) -> (u64, u64) {
    let low: u64 = listed.iter().map(|l| l.waste).sum();
    (low, low.saturating_add(d.unsettled))
}

/// The figure beside the tab's name: the bound, the range, or the total.
pub fn tab_figure(app: &App) -> Option<String> {
    let (d, tree) = (app.dupes.as_ref()?, app.tree()?);
    let listed = listed(d, tree);
    let (low, high) = range(d, &listed);
    Some(match d.stage {
        Stage::Waiting => format!("≤ {}", text::size(d.bound)),
        Stage::Done => text::size(low),
        _ => format!("{}–{}", text::size(low), text::size(high)),
    })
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
    let listed = listed(d, tree);
    let lines = rows(d, &listed);
    let last = lines.len().saturating_sub(1);
    match action {
        Action::Down => d.cursor = (d.cursor + 1).min(last),
        Action::Up => d.cursor = d.cursor.saturating_sub(1),
        Action::Expand => {
            let group = match lines.get(d.cursor) {
                Some(Row::Group(i) | Row::Copy(i, _)) => Some(*i),
                None => None,
            };
            if let Some(i) = group {
                let key = listed[i].key;
                if !d.open.remove(&key) {
                    d.open.insert(key);
                }
                // Closing it from one of its copies leaves the cursor on it.
                d.cursor = rows(d, &listed).iter().position(|r| *r == Row::Group(i)).unwrap_or(0);
            }
        }
        Action::Pause => {
            if let Some(f) = &d.finder {
                f.set_paused(!f.paused());
            }
        }
        Action::Reference => {
            let chosen = match lines.get(d.cursor) {
                Some(Row::Copy(g, c)) => Some(&listed[*g].copies[*c]),
                Some(Row::Group(g)) => listed.get(*g).map(|l| &l.copies[l.original]),
                None => None,
            };
            let Some(folder) = chosen.and_then(|c| c.path.parent()).map(Path::to_path_buf) else {
                return;
            };
            if !d.references.contains(&folder) {
                d.references.push(folder.clone());
            }
            let references = d.references.clone();
            app.dupes_settings.references = references.clone();
            app.save(&DUPLICATES_REFERENCE, &Paths(references));
            let said = strings::fill(app.words.duplicates.referenced, &[("folder", &folder.display())]);
            app.say(said);
        }
        Action::Rank => {
            d.first = d.first.next();
            let first = d.first;
            app.dupes_settings.first = first;
            app.save(&DUPLICATES_ORIGINAL, &original_setting(first));
            let w = &app.words.duplicates;
            let how = match first {
                First::Oldest => w.oldest,
                First::Shallowest => w.shallowest,
                First::ShortestName => w.shortest_name,
            };
            let said = strings::fill(w.ranked, &[("how", &how)]);
            app.say(said);
        }
        Action::Replace(how) => {
            let Some((g, chosen)) = acted_on(&lines, d.cursor, &listed) else {
                return;
            };
            match plan(d, tree, &listed[g], &chosen, how) {
                Ok(plan) => replacing::ask(app, Some(plan)),
                Err(Cannot::Original) => app.say(app.words.duplicates.original),
                Err(Cannot::Layout) => app.say(app.words.duplicates.layout),
            }
        }
        Action::Delete => {
            let Some((g, chosen)) = acted_on(&lines, d.cursor, &listed) else {
                return;
            };
            if chosen.is_empty() {
                app.say(app.words.duplicates.original);
                return;
            }
            let l = &listed[g];
            let original = &l.copies[l.original];
            let mut notes = Vec::new();
            let items = chosen
                .iter()
                .map(|&c| {
                    let copy = &l.copies[c];
                    if !l.folder {
                        return Item::file(copy.dir, &copy.name);
                    }
                    // A folder may hold names its original lacks: deleting
                    // it loses those, though no contents.
                    let only = tss_duplicates::folders::only_in(tree, copy.dir, original.dir);
                    if !only.is_empty() {
                        let shown: Vec<String> = only.iter().take(3).map(|n| names::escape(n).into_owned()).collect();
                        let mut names = shown.join(", ");
                        if only.len() > shown.len() {
                            names.push_str(&strings::fill(
                                app.words.duplicates.more,
                                &[("count", &(only.len() - shown.len()))],
                            ));
                        }
                        let folder = names::escape(&copy.name).into_owned();
                        notes.push(strings::fill(
                            app.words.duplicates.only_here,
                            &[("folder", &folder), ("names", &names)],
                        ));
                    }
                    Item::Dir(copy.dir)
                })
                .collect();
            crate::delete::ask_for(app, items, notes);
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
    let w = &app.words.duplicates;
    ui::fill(buf, r, th.bg);
    let (Some(tree), Some(d)) = (app.engine.tree(), app.dupes.as_mut()) else {
        return;
    };
    if r.height < 5 {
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
    let listed = listed(d, tree);
    let (low, high) = range(d, &listed);
    let read = d.finder.as_ref().map_or(d.read, Finder::read);
    ui::fill(buf, Rect::new(r.x, r.y, r.width, 2), th.panel);
    let (head, ink) = match d.stage {
        Stage::Waiting => (
            strings::fill(w.estimate, &[("size", &text::size(d.bound))]),
            Ink::new(th.warn, th.panel).bold(),
        ),
        Stage::Hashing => (
            strings::fill(
                w.hashing,
                &[
                    ("low", &text::size(low)),
                    ("high", &text::size(high)),
                    ("candidates", &text::count(d.candidates as u64)),
                    ("read", &text::size(read)),
                    ("total", &text::size(d.to_read)),
                ],
            ),
            Ink::new(th.text, th.panel).bold(),
        ),
        Stage::Folders => (
            strings::fill(
                w.folders,
                &[
                    ("low", &text::size(low)),
                    ("high", &text::size(high)),
                    ("read", &text::size(read)),
                ],
            ),
            Ink::new(th.text, th.panel).bold(),
        ),
        Stage::Done => (
            strings::fill(
                w.done,
                &[
                    ("size", &text::size(low)),
                    ("groups", &listed.len()),
                    ("read", &text::size(read)),
                ],
            ),
            Ink::new(th.good, th.panel).bold(),
        ),
    };
    let head = match d.folded {
        0 => head,
        n => format!("{head} · {}", strings::fill(w.folded, &[("count", &n)])),
    };
    ui::put(buf, r.x + 2, r.y, &head, r.width.saturating_sub(4), ink);
    let paused = d.finder.as_ref().is_some_and(Finder::paused);
    if d.stage == Stage::Hashing {
        ui::bar(
            buf,
            r.x + 2,
            r.y + 1,
            30.min(r.width.saturating_sub(4)),
            read as f64 / d.to_read.max(1) as f64,
            th.accent,
            th.bg,
        );
        let note = if paused { w.paused } else { w.lockstep };
        ui::put(
            buf,
            r.x + 34,
            r.y + 1,
            note,
            r.width.saturating_sub(36),
            Ink::new(th.faint, th.panel),
        );
    } else {
        ui::put(
            buf,
            r.x + 2,
            r.y + 1,
            w.keys,
            r.width.saturating_sub(4),
            Ink::new(th.faint, th.panel),
        );
    }
    let rows = rows(d, &listed);
    let body = Rect::new(r.x, r.y + 3, r.width, r.height.saturating_sub(3));
    let h = usize::from(body.height);
    d.cursor = d.cursor.min(rows.len().saturating_sub(1));
    if d.cursor < d.scroll {
        d.scroll = d.cursor;
    } else if d.cursor >= d.scroll + h {
        d.scroll = d.cursor + 1 - h;
    }
    if rows.is_empty() {
        let msg = if d.stage == Stage::Done { w.none } else { w.waiting };
        ui::put(
            buf,
            r.x + 4,
            body.y + 1,
            msg,
            r.width.saturating_sub(8),
            Ink::new(th.dim, th.bg),
        );
        return;
    }
    let top = tree.path(d.top);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_secs() as i64);
    for (i, row) in rows.iter().enumerate().skip(d.scroll).take(h) {
        let y = body.y + (i - d.scroll) as u16;
        let chosen = i == d.cursor;
        let bg = if chosen { th.chrome_hi } else { th.bg };
        ui::fill(buf, Rect::new(r.x, y, r.width, 1), bg);
        if chosen {
            ui::put(buf, r.x, y, "▌", 1, Ink::new(th.accent, bg));
        }
        match *row {
            Row::Group(g) => {
                let l = &listed[g];
                let open = d.open.contains(&l.key);
                let mut x = ui::put(buf, r.x + 2, y, if open { "▾ " } else { "▸ " }, 2, Ink::new(th.dim, bg));
                x = ui::put(
                    buf,
                    x,
                    y,
                    &format!("{:>9}", text::size(l.waste)),
                    9,
                    Ink::new(th.text, bg).bold(),
                ) + 3;
                let kind = format!("{} ×{}", if l.folder { w.folder } else { w.file }, l.copies.len());
                let kind_ink = if l.folder {
                    Ink::new(th.accent, bg)
                } else {
                    Ink::new(th.dim, bg)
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
                    Ink::new(th.text, bg),
                );
                let each = if l.clones {
                    w.clones.to_owned()
                } else {
                    strings::fill(w.each, &[("size", &text::size(l.size))])
                };
                ui::put_right(buf, r.right() - 2, y, &each, Ink::new(th.faint, bg));
            }
            Row::Copy(g, c) => {
                let l = &listed[g];
                let copy = &l.copies[c];
                let is_original = c == l.original;
                let x = ui::put(
                    buf,
                    r.x + 8,
                    y,
                    if is_original { "★ " } else { "  " },
                    2,
                    Ink::new(th.accent, bg),
                );
                let path = relative(&top, &copy.path);
                let room = r.right().saturating_sub(x + 24);
                let ink = Ink::new(if is_original { th.text } else { th.dim }, bg);
                ui::put(buf, x, y, &text::truncate_middle(&path, usize::from(room)), room, ink);
                let days = now.saturating_sub(copy.mtime) / 86_400;
                let modified = strings::fill(w.modified, &[("age", &text::age(days))]);
                ui::put_right(buf, r.right() - 2, y, &modified, Ink::new(th.faint, bg));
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
