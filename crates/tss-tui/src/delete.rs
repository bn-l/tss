//! Deleting, as the interface does it (plan, section 8.6): `d` on the
//! chosen item or the marked ones opens a dialog listing them, saying how
//! many, how big, what deleting them really frees, and anything to know
//! first. `d` moves them to the Trash with one more key; what is in the
//! Trash already can only go for good, which the dialog says. `D` deletes
//! for good, once pressed twice more: "Sure?", then "Really sure?". Each
//! item is then checked and deleted on a thread of its own (`tss-delete`),
//! and the tree drops it as its result comes in. In demo mode nothing on
//! disk is touched: the items only leave the tree.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};

use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::{debug, info, warn};
use tss_delete::{Backing, Deleter, Expect, Kind, Place, Progress, Refused, Target, Way};
use tss_scan::{DirId, names};
use tss_strings::STRINGS;
use tss_tree::{DirFlags, Tree};

use crate::app::{App, Overlay};
use crate::keys::{self, Action, Key, Scope};
use crate::model::{self, Item};
use crate::panes;
use crate::text;
use crate::ui::Ink;

/// How deleting, and replacing duplicates, are set up for this run.
#[derive(Clone)]
pub struct Changes {
    /// What deletes on disk; `None` in demo mode, whose paths are made up,
    /// so deleting only changes what is in memory.
    pub deleter: Option<Arc<Deleter>>,
    /// What replaces duplicates on disk; `None` in demo mode.
    pub replacer: Option<Arc<tss_duplicates::replace::Replacer>>,
    /// Called by the deleting and replacing threads before each item: a
    /// test holds a job part way with it. None otherwise.
    pub between: Option<Between>,
}

impl Changes {
    /// How many deletes and replaces an earlier run left unfinished, cut
    /// off by a crash: `tss --recover` finishes or reports them.
    pub fn unfinished(&self) -> usize {
        let deletes = self.deleter.as_ref().and_then(|d| d.unfinished());
        let replaces = self.replacer.as_ref().and_then(|r| r.unfinished());
        deletes.unwrap_or(0) + replaces.unwrap_or(0)
    }
}

/// Items written down in the journal together, with one wait for the
/// disk: a crash leaves at most this many to finish on the next start.
const BATCH: usize = 64;

/// What [`Changes::between`] calls.
pub type Between = Arc<dyn Fn() + Send + Sync>;

/// What the dialog asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asking {
    /// `d`: to the Trash, what is in it already for good; `y` confirms.
    Trash,
    /// `D`: for good, after this many presses of `D`; the third deletes.
    ForGood(u8),
}

/// What the dialog says about the items.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub items: Vec<Item>,
    /// Each item's path, made safe to show, and its size, as the dialog
    /// opened: finding one looks through its whole folder.
    pub listed: Arc<Vec<(String, String)>>,
    pub size: u64,
    /// What deleting them frees: less what other names keep.
    pub frees: u64,
    pub hard_links: bool,
    /// A filter is on and a folder is among them: it holds files the
    /// filter hides, which go with it (plan, section 8.6).
    pub hidden: bool,
    /// What else to know, as the asker says it.
    pub notes: Vec<String>,
    /// Those in the Trash already, which can only go for good: known once
    /// they are checked on disk.
    pub in_trash: BTreeSet<Item>,
    /// The Trash folders it empties: what is in each is among `items` in
    /// its place.
    pub emptied: Vec<Item>,
    /// Each item's identity on disk, captured off the interface's thread as
    /// the dialog opened, so what is deleted is what was asked about: until
    /// it is in, nothing is.
    pub captured: Option<Vec<Captured>>,
}

/// An item's identity on disk as the dialog opened, or why it can't go.
pub type Captured = (Item, Result<Target, Refused>);

/// A deletion under way: each item's result, as it comes.
pub struct Deleting {
    results: Receiver<Deleted>,
    /// What it deletes: nothing else confirmed may act on them meanwhile.
    items: Vec<Item>,
    /// What the thread has deleted for good so far, file by file; and
    /// whether to stop, as tss quits.
    pub(crate) progress: Arc<Progress>,
    /// Not yet done, or refused: once the thread has ended, those it never
    /// began, stopped.
    left: usize,
    /// The thread has ended: everything it did is in.
    ended: bool,
    done: usize,
    /// How many were refused, each said as it was.
    refused: usize,
    size: u64,
    /// Those of them moved to the Trash, and how big.
    moved: (usize, u64),
    /// Folders the tree is behind the disk in, read again once it ends:
    /// those of items refused as gone already, and of deleted files with
    /// other names ([`App::forget_files`]).
    behind: Vec<DirId>,
    /// Folders to scan again once it ends: those deleted for good in part.
    /// Scanned at once, a folder is numbered anew, and an item still to go
    /// in it would name it by a number no longer its own.
    rescan: Vec<DirId>,
    /// Folders deleted for good only in part, and what of them went.
    partly: (usize, u64),
    /// How many items, and how big, all told.
    total: usize,
    total_size: u64,
    /// The items going for good, not to the Trash.
    for_good: BTreeSet<Item>,
    /// When it began, for the log.
    began: std::time::Instant,
}

impl Deleting {
    /// What it deletes.
    pub fn items(&self) -> Vec<Item> {
        self.items.clone()
    }

    /// Begins nothing more, and stops a folder being deleted for good part
    /// way: the rest are left as they are, written down as called off.
    pub fn stop(&self) {
        self.progress.stop.store(true, Ordering::Relaxed);
    }

    /// Waits for the thread to end, its results unread: for quitting with
    /// no interface left to show them.
    pub fn wait(self) {
        for _ in self.results.iter() {}
    }
}

/// A folder that held items deleted: its own sizes, allocated and apparent,
/// after, and when it was modified.
pub(crate) type Resized = (DirId, (u64, u64), i64);

/// What the deleting thread says.
enum Deleted {
    /// An item deleted, or refused.
    Item(Item, Result<(), Refused>),
    /// Once all are: the folders that held them, each with its own sizes
    /// after, and when it was modified: a folder's own size can change as
    /// entries leave it.
    Holders(Vec<Resized>),
}

/// `d` or `D`: opens the dialog for what `app` acts on, or says why not.
pub fn ask(app: &mut App, asking: Asking) {
    ask_for(app, app.acted_on(), Vec::new(), asking);
}

/// Opens the dialog for `items`, with `notes` among its warnings, asking
/// as `asking` says, or says why not.
pub fn ask_for(app: &mut App, items: Vec<Item>, notes: Vec<String>, asking: Asking) {
    open(app, items, BTreeMap::new(), notes, asking);
}

/// Opens the dialog for copies the duplicates search found, as
/// [`ask_for`] does, each going only while what its [`Backing`] names
/// still holds its bytes.
pub fn ask_for_copies(app: &mut App, copies: Vec<(Item, Backing)>, notes: Vec<String>, asking: Asking) {
    let items = copies.iter().map(|(item, _)| *item).collect();
    open(app, items, copies.into_iter().collect(), notes, asking);
}

fn open(app: &mut App, items: Vec<Item>, mut backed: BTreeMap<Item, Backing>, mut notes: Vec<String>, asking: Asking) {
    let words = &app.words.delete;
    if app.read_only {
        app.say(words.read_only);
        return;
    }
    if app.changes.is_none() {
        app.say(app.words.message.view_only);
        return;
    }
    if items.is_empty() {
        app.say(app.words.message.nothing_chosen);
        return;
    }
    let (items, taken) = app.untaken(items);
    if items.is_empty() {
        crate::queued::already(app);
        return;
    }
    if taken > 0 {
        notes.push(tss_strings::fill(app.words.queue.left_out, &[("count", &taken)]));
    }
    // One only being read again is asked about, the dialog waiting for it.
    if app.scanning_at(&items) {
        app.say(words.scanning);
        return;
    }
    let Some(mut summary) = summarise(app, items) else {
        return;
    };
    summary.notes = notes;
    summary.listed = Arc::new(summary.items.iter().map(|&item| path_and_size(app, item)).collect());
    let targets: Vec<(Item, Target)> = summary
        .items
        .iter()
        .filter_map(|&item| {
            let t = target(app, item)?;
            Some((
                item,
                Target {
                    backing: backed.remove(&item),
                    ..t
                },
            ))
        })
        .collect();
    if let Some(deleter) = app.changes.as_ref().and_then(|c| c.deleter.clone()) {
        match capture(targets, deleter, app.waker()) {
            Ok(capturing) => app.capturing = Some(capturing),
            Err(e) => {
                warn!("can't check what to delete: {e}");
                app.say(tss_strings::fill(app.words.delete.cant_check, &[("error", &e)]));
                return;
            }
        }
    } else {
        // Demo mode's paths are made up: what the scan saw is all there is.
        summary.captured = Some(targets.into_iter().map(|(i, t)| (i, Ok(t))).collect());
    }
    app.open_dialog(Overlay::Delete { summary, asking });
}

/// Sizes and warnings for `items`, those still in the tree; one inside a
/// folder among them goes with it, so it is counted and deleted once.
pub(crate) fn summarise(app: &App, items: Vec<Item>) -> Option<Summary> {
    let tree = app.tree()?;
    let folders: std::collections::HashSet<DirId> = items
        .iter()
        .filter_map(|i| match i {
            Item::Dir(d) => Some(*d),
            Item::File { .. } => None,
        })
        .collect();
    let inside_another = |item: Item| {
        let above = match item {
            Item::Dir(d) => tree.parent(d),
            Item::File { dir, .. } => Some(dir),
        };
        std::iter::successors(above, |&d| tree.parent(d)).any(|d| folders.contains(&d))
    };
    let mut s = Summary {
        items: Vec::new(),
        listed: Arc::default(),
        size: 0,
        frees: 0,
        hard_links: false,
        hidden: false,
        notes: Vec::new(),
        in_trash: BTreeSet::new(),
        emptied: Vec::new(),
        captured: None,
    };
    let filtered = app.filter.filtered().is_some();
    for item in items.into_iter().filter(|&i| !inside_another(i)) {
        let Some(e) = model::entry(tree, item) else {
            continue;
        };
        s.size += e.allocated;
        match item {
            Item::Dir(d) => {
                s.hidden |= filtered;
                let shared = tree.shared(d);
                s.frees += e.allocated.saturating_sub(shared);
                s.hard_links |= shared > 0;
            }
            Item::File { .. } if e.flags.contains(model::Flags::HARD_LINKED) => s.hard_links = true,
            Item::File { .. } => s.frees += e.allocated,
        }
        s.items.push(item);
    }
    (!s.items.is_empty()).then_some(s)
}

/// The keys while the dialog is open: as `keys` says to the Trash; for
/// good, only `D` goes on, a step at a time, and `y` and `Enter` do
/// nothing. A step counts only once what it answers has been on screen.
pub fn key(app: &mut App, k: KeyEvent) {
    let Some(Overlay::Delete { summary, asking }) = app.overlay.clone() else {
        return;
    };
    let action = keys::action(Scope::Dialog, &k);
    if action == Some(Action::Keep) {
        app.overlay = None;
        return;
    }
    if action.is_some_and(|a| app.scroll.act(a)) {
        return;
    }
    // Unseen, its items not yet checked on disk, or with the tree changing
    // under it, it waits.
    let ready = app.dialog_seen.get() && summary.captured.is_some() && !app.mutating_at(&summary.items);
    let again = Key::Char('D').matches(&k);
    match asking {
        Asking::Trash if action == Some(Action::Confirm) && ready => {
            app.overlay = None;
            crate::queued::start_or_queue(app, crate::queued::Queued::Delete { summary, asking });
        }
        Asking::ForGood(1) if again && ready => {
            app.dialog_seen.set(false);
            app.scroll.stay_at_end();
            app.overlay = Some(Overlay::Delete {
                summary,
                asking: Asking::ForGood(2),
            });
        }
        Asking::ForGood(_) if again && ready => {
            app.overlay = None;
            crate::queued::start_or_queue(app, crate::queued::Queued::Delete { summary, asking });
        }
        _ => {}
    }
}

/// Deletes the items on a thread of their own, which measures the folders
/// that hold them before and after: no disk is touched on the interface's
/// thread (PLAN_responsive-interface.md, 3.9).
pub(crate) fn start(app: &mut App, summary: Summary, asking: Asking) {
    let Some(changes) = app.changes.clone() else {
        return;
    };
    let for_good: BTreeSet<Item> = match asking {
        Asking::ForGood(_) => summary.items.iter().copied().collect(),
        Asking::Trash => summary.in_trash.clone(),
    };
    let targets = summary.captured.clone().unwrap_or_default();
    let mut holders: Vec<(DirId, std::path::PathBuf)> = Vec::new();
    if let Some(tree) = app.tree().filter(|_| changes.deleter.is_some()) {
        for &item in &summary.items {
            let holder = match item {
                Item::Dir(d) => tree.parent(d),
                Item::File { dir, .. } => Some(dir),
            };
            if let Some(h) = holder.filter(|h| !holders.iter().any(|x| x.0 == *h))
                && let Some(path) = app.os_path(Item::Dir(h))
            {
                holders.push((h, path));
            }
        }
    }
    let (send, results) = std::sync::mpsc::channel();
    let (deleter, between) = (changes.deleter.clone(), changes.between.clone());
    let good = for_good.clone();
    let progress = Arc::new(Progress::default());
    let shared = Arc::clone(&progress);
    let spawned = std::thread::Builder::new().name("tss-delete".into()).spawn(move || {
        let stopped = &shared.stop;
        let pause = || {
            if let Some(between) = &between {
                between();
            }
        };
        // Those that can't go are said at once; the rest go in batches,
        // each written down in the journal with one wait for the disk.
        let mut going: Vec<(Item, Target)> = Vec::new();
        for (item, t) in targets {
            match t {
                Ok(t) => going.push((item, t)),
                Err(why) => {
                    if send.send(Deleted::Item(item, Err(why))).is_err() {
                        return;
                    }
                }
            }
        }
        for batch in going.chunks(BATCH) {
            if stopped.load(Ordering::Relaxed) {
                break;
            }
            let Some(deleter) = &deleter else {
                // Demo mode: nothing on disk is touched.
                for (item, _) in batch {
                    pause();
                    if stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    if send.send(Deleted::Item(*item, Ok(()))).is_err() {
                        return;
                    }
                }
                continue;
            };
            let way = |item: &Item| if good.contains(item) { Way::ForGood } else { Way::Trash };
            let asked: Vec<(Target, Way)> = batch.iter().map(|(i, t)| (t.clone(), way(i))).collect();
            let mut gone = false;
            deleter.delete_all(&asked, &shared, pause, |i, result| {
                gone |= send.send(Deleted::Item(batch[i].0, result)).is_err();
            });
            if gone {
                return;
            }
        }
        let resized = holders
            .iter()
            .filter_map(|(d, path)| {
                let (now, modified) = own_sizes(path)?;
                Some((*d, now, modified))
            })
            .collect();
        let _ = send.send(Deleted::Holders(resized));
    });
    if let Err(e) = spawned {
        warn!("can't start deleting: {e}");
        app.say(tss_strings::fill(app.words.delete.cant_start, &[("error", &e)]));
        return;
    }
    info!(
        items = summary.items.len(),
        mb = summary.size / 1_000_000,
        for_good = for_good.len(),
        "a delete started"
    );
    app.deleting = Some(Deleting {
        items: summary.items.clone(),
        results,
        progress,
        left: summary.items.len(),
        ended: false,
        done: 0,
        refused: 0,
        size: 0,
        moved: (0, 0),
        behind: Vec::new(),
        rescan: Vec::new(),
        partly: (0, 0),
        total: summary.items.len(),
        total_size: summary.size,
        for_good,
        began: std::time::Instant::now(),
    });
}

/// What the status bar says while a delete runs: how many of how many,
/// and how much, counting the files of a folder being deleted for good as
/// each goes, so the figure moves through one big folder too.
pub fn progress(app: &App) -> Option<String> {
    let d = app.deleting.as_ref()?;
    let w = &app.words.status;
    let template = if d.for_good.len() == d.total {
        w.deleting
    } else {
        w.moving
    };
    let gone = d.moved.1 + d.progress.freed.load(Ordering::Relaxed);
    Some(tss_strings::fill(
        template,
        &[
            ("done", &text::count((d.total - d.left) as u64)),
            ("count", &text::count(d.total as u64)),
            ("size", &text::size(d.size.max(gone).min(d.total_size))),
            ("total", &text::size(d.total_size)),
        ],
    ))
}

/// What was found on disk of the items a dialog asks about.
#[derive(Debug)]
pub struct Checked {
    captured: Vec<Captured>,
    /// Where each is, as to the Trash.
    places: Vec<Place>,
}

/// Captures each target's identity on disk, and where it is as to the
/// Trash, on a thread of its own, waking `waker` once done.
fn capture(
    targets: Vec<(Item, Target)>,
    deleter: Arc<Deleter>,
    waker: Option<tss_scan::queue::Waker>,
) -> std::io::Result<Receiver<Checked>> {
    let (send, checked) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("tss-capture".into()).spawn(move || {
        let places = deleter.places(targets.iter().map(|(_, t)| t.path.as_path()));
        let captured = targets.into_iter().map(|(item, t)| (item, t.capture())).collect();
        if send.send(Checked { captured, places }).is_ok()
            && let Some(w) = waker
        {
            w.wake();
        }
    })?;
    Ok(checked)
}

/// Puts what was found on disk into the dialog it was looked up for.
pub fn take_captured(app: &mut App) {
    let Some(capturing) = &app.capturing else {
        return;
    };
    let Checked { mut captured, places } = match capturing.try_recv() {
        Ok(checked) => checked,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => {
            app.capturing = None;
            return;
        }
    };
    app.capturing = None;
    let Some(Overlay::Delete { mut summary, asking }) = app.overlay.clone() else {
        return;
    };
    if !captured.iter().map(|(i, _)| *i).eq(summary.items.iter().copied()) {
        return;
    }
    let mut trashes = Vec::new();
    for ((item, found), place) in captured.iter_mut().zip(&places) {
        match (place, &found) {
            (Place::Inside, _) => {
                summary.in_trash.insert(*item);
            }
            (Place::Itself, Ok(t)) => {
                if t.backing.is_none() && app.tree().is_some_and(|tree| known_whole(tree, *item)) {
                    trashes.push(*item);
                } else {
                    *found = Err(Refused::Protected(STRINGS.protected.trash));
                }
            }
            (Place::Itself, Err(_)) | (Place::Outside, _) => {}
        }
    }
    app.dirty = true;
    if !trashes.is_empty() {
        ask_inside(app, summary, asking, trashes);
        return;
    }
    // It asks something else than it did while they were being checked,
    // which has to be seen before a key can answer it.
    if !summary.in_trash.is_empty() {
        app.dialog_seen.set(false);
    }
    summary.captured = Some(captured);
    app.overlay = Some(Overlay::Delete { summary, asking });
}

/// Whether all that is in folder `item` is in the tree by name: not in one
/// folded, or never gone into, as one on another disk isn't with `-x`.
fn known_whole(tree: &Tree, item: Item) -> bool {
    let unknown =
        DirFlags::FOLDED | DirFlags::UNREADABLE | DirFlags::OTHER_FS | DirFlags::EXCLUDED | DirFlags::FIRMLINK;
    matches!(item, Item::Dir(d) if tree.flags(d).contains(DirFlags::LISTED) && !tree.flags(d).intersects(unknown))
}

/// Asks again, about what is in the Trash folders `trashes` in their place:
/// the Trash can't go to the Trash, and emptying it leaves the folder.
fn ask_inside(app: &mut App, summary: Summary, asking: Asking, trashes: Vec<Item>) {
    app.overlay = None;
    let Some(tree) = app.tree() else {
        return;
    };
    let mut items: Vec<Item> = summary.items.into_iter().filter(|i| !trashes.contains(i)).collect();
    for trash in &trashes {
        let d = trash.folder();
        items.extend(tree.children(d).map(Item::Dir));
        let files = tree.files_at(d, 0..tree.file_count(d) as u32);
        items.extend(files.map(|f| Item::file(d, &f.name)));
    }
    if items.is_empty() {
        app.say(app.words.delete.trash_empty);
        return;
    }
    ask_for(app, items, summary.notes, asking);
    if let Some(Overlay::Delete { summary, .. }) = &mut app.overlay {
        summary.emptied = trashes;
    }
}

/// What the scan recorded of `item`, to check it against before deleting.
fn target(app: &App, item: Item) -> Option<Target> {
    let tree = app.tree()?;
    let path = app.os_path(item)?;
    let expect = match item {
        Item::Dir(d) => Expect::Dir { inode: tree.inode(d) },
        Item::File { .. } => {
            let e = model::entry(tree, item)?;
            Expect::File {
                kind: match e.kind {
                    model::Kind::Symlink => Kind::Symlink,
                    model::Kind::Other => Kind::Other,
                    model::Kind::File | model::Kind::Dir => Kind::File,
                },
                size: e.apparent,
                mtime: e.mtime,
            }
        }
    };
    Some(Target::new(path, expect))
}

/// Takes in what the deleting thread has done: each item deleted leaves
/// the tree; each refused is said. True while deleting goes on.
pub fn poll(app: &mut App) -> bool {
    let Some(mut d) = app.deleting.take() else {
        return false;
    };
    let mut gone_files: BTreeMap<DirId, Vec<u32>> = BTreeMap::new();
    let mut resized = Vec::new();
    let mut came = Vec::new();
    loop {
        match d.results.try_recv() {
            Ok(Deleted::Holders(holders)) => resized = holders,
            Ok(Deleted::Item(item, result)) => came.push((item, result)),
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                d.ended = true;
                break;
            }
        }
    }
    let files = files_gone(app, &came);
    for (item, result) in came {
        d.left -= 1;
        app.dirty = true;
        match result {
            Ok(()) => {
                app.deleted_behind(item);
                let size = match item {
                    Item::Dir(_) => app
                        .tree()
                        .and_then(|t| model::entry(t, item))
                        .map_or(0, |e| e.allocated),
                    Item::File { .. } => files.get(&item).map_or(0, |f| f.1),
                };
                d.done += 1;
                d.size += size;
                if !d.for_good.contains(&item) {
                    d.moved = (d.moved.0 + 1, d.moved.1 + size);
                }
                app.marks.remove(&item);
                app.space.refresh();
                if let (Some(dupes), Some(tree)) = (app.dupes.as_mut(), app.engine.tree())
                    && !dupes.forget(tree, item)
                {
                    app.dupes = None;
                }
                match item {
                    Item::Dir(dir) => {
                        if let Err(e) = app.engine.forget(dir) {
                            warn!("deleted, but can't take it out of the tree: {e}");
                        }
                    }
                    Item::File { dir, .. } => {
                        if let Some(&(place, _)) = files.get(&item) {
                            gone_files.entry(dir).or_default().push(place);
                        }
                    }
                }
            }
            // A folder deleted for good in part: what is left of
            // it is read again.
            Err(Refused::Partly { freed, why }) => {
                d.partly = (d.partly.0 + 1, d.partly.1 + freed);
                let name = name_of(app, item);
                warn!(mb = freed / 1_000_000, "partly deleted: {}", tss_delete::logged(&why));
                debug!(name, "partly deleted: {why}");
                let said = tss_strings::fill(
                    app.words.delete.partly,
                    &[("name", &name), ("why", &why), ("size", &text::size(freed))],
                );
                app.say(said);
                if let Item::Dir(dir) = item {
                    d.rescan.push(dir);
                }
            }
            Err(why) => {
                d.refused += 1;
                if matches!(why, Refused::Gone) {
                    d.behind.extend(app.tree().and_then(|t| match item {
                        Item::Dir(dir) => t.parent(dir),
                        Item::File { dir, .. } => Some(dir),
                    }));
                }
                let name = name_of(app, item);
                warn!("not deleted: {}", why.logged());
                debug!(name, "not deleted: {why}");
                let said = tss_strings::fill(app.words.delete.refused, &[("name", &name), ("why", &why)]);
                app.say(said);
            }
        }
    }
    for (dir, places) in gone_files {
        if app.forget_files(dir, places) {
            d.behind.push(dir);
        }
    }
    for (dir, now, modified) in resized {
        if app.tree().is_some_and(|t| t.is_within(dir, DirId::ROOT)) {
            app.engine.resize(dir, now, modified);
        }
    }
    app.after_tree_change();
    // Not done until the thread has ended: it measures the folders after,
    // last of all.
    if !d.ended {
        app.deleting = Some(d);
        return true;
    }
    d.behind.sort_unstable();
    d.behind.dedup();
    for dir in std::mem::take(&mut d.behind) {
        app.read_after_change(dir);
    }
    crate::queued::rescan_once_done(app, std::mem::take(&mut d.rescan));
    let (moved, size) = d.moved;
    let gone = (d.done - moved, d.size - size);
    info!(
        moved,
        for_good = gone.0,
        partly = d.partly.0,
        partly_mb = d.partly.1 / 1_000_000,
        refused = d.refused,
        stopped = d.left,
        mb = d.size / 1_000_000,
        seconds = d.began.elapsed().as_secs_f64(),
        "a delete finished"
    );
    let w = &app.words.delete;
    let mut said = Vec::new();
    for ((count, size), template) in [((moved, size), w.moved), (gone, w.deleted), (d.partly, w.partly_count)] {
        if count > 0 {
            said.push(tss_strings::fill(
                template,
                &[("count", &count), ("size", &text::size(size))],
            ));
        }
    }
    // Some refused, each said as it came: the count stays with the rest.
    if said.is_empty() && d.refused > 0 {
        said.push(tss_strings::fill(w.refused_all, &[("count", &d.refused)]));
    } else if d.refused > 0 {
        said.push(tss_strings::fill(w.refused_count, &[("count", &d.refused)]));
    }
    if !said.is_empty() {
        app.say_done(said.join(" · "));
    }
    crate::queued::next(app);
    false
}

/// `item`'s name, made safe to show.
fn name_of(app: &App, item: Item) -> String {
    app.tree()
        .and_then(|t| model::entry(t, item))
        .map(|e| names::escape(&e.name).into_owned())
        .unwrap_or_default()
}

/// A folder's own sizes, allocated and apparent, as the scan measures them,
/// and when it was modified, in seconds since 1970.
pub(crate) fn own_sizes(path: &std::path::Path) -> Option<((u64, u64), i64)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    let own = {
        use std::os::unix::fs::MetadataExt;
        (meta.blocks() * 512, meta.len())
    };
    // The scan counts nothing for a folder itself on Windows, where a
    // listing gives it no size.
    #[cfg(not(unix))]
    let own = (0, 0);
    let modified = meta.modified().map_or(0, tss_os::time::unix_seconds);
    Some((own, modified))
}

/// Where each file that `came` deleted is among its folder's files, and its
/// size. A folder is looked through once, however many of its files went;
/// one whose files are being sorted aside is waited for, as sorting moves
/// them.
fn files_gone(app: &mut App, came: &[(Item, Result<(), Refused>)]) -> HashMap<Item, (u32, u64)> {
    let mut names: HashMap<DirId, HashSet<u64>> = HashMap::new();
    for (item, result) in came {
        if let (Item::File { dir, name }, Ok(())) = (*item, result) {
            names.entry(dir).or_default().insert(name);
        }
    }
    for &dir in names.keys() {
        app.engine.wait_sorted_in(dir);
    }
    let mut out = HashMap::new();
    let Some(tree) = app.engine.tree() else {
        return out;
    };
    for (dir, names) in names.into_iter().filter(|(d, _)| tree.is_live(*d)) {
        for (place, f) in (0..).zip(tree.files_at(dir, 0..tree.file_count(dir) as u32)) {
            let name = model::name_hash(&f.name);
            if names.contains(&name) {
                out.entry(Item::File { dir, name }).or_insert((place, f.allocated));
            }
        }
    }
    out
}

/// Up to this many items are listed by their whole paths, each over as many
/// lines as it takes; more are a line each, a path too long for it cut at
/// its start.
const WHOLE: usize = 200;

/// How wide the dialog is, and the widest it grows for long paths.
const WIDTH: u16 = 72;
const WIDEST: u16 = 110;

/// Draws the dialog over `area`: what it asks; its warnings; every item;
/// and what was left out, and why. For good, the step it is at.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, summary: &Summary, asking: Asking) {
    let th = &app.theme;
    let w = &app.words.delete;
    let paths = &summary.listed;
    let longest = paths
        .iter()
        .take(WHOLE)
        .map(|(path, size)| text::width(path) + 2 + text::width(size))
        .chain(summary.notes.iter().map(|n| text::width(n)))
        .max()
        .unwrap_or(0);
    let outer = u16::try_from(longest + 6)
        .unwrap_or(WIDEST)
        .clamp(WIDTH, WIDEST)
        .min(area.width.saturating_sub(4));
    let width = panes::Dialog::inside(outer);
    let ink = |colour| Ink::new(colour, th.panel);
    let demo = app.changes.as_ref().is_some_and(|c| c.deleter.is_none());
    let catching_up = app.catch_up().is_some() || app.incoming.is_some();
    // A file changed since it was read is refused; a folder goes whole,
    // whatever came into it that nothing watching could have shown.
    let unwatched =
        app.watch.is_none() && !catching_up && !demo && summary.items.iter().any(|i| matches!(i, Item::Dir(_)));
    let after = app.job_running() || !app.queued.is_empty();
    // First of what scrolls, so they show without scrolling: they may
    // change the answer.
    let mut warnings: panes::Lines = [
        (summary.hard_links, w.hard_links),
        (summary.hidden, w.filtered),
        (catching_up, w.catching_up),
        (unwatched, w.not_watching),
        (demo, w.demo),
        (after, app.words.queue.after),
    ]
    .into_iter()
    .filter(|&(on, _)| on)
    .flat_map(|(_, warning)| panes::lines(warning, width, ink(th.warn)))
    .collect();
    let blank = (String::new(), ink(th.dim));
    if !warnings.is_empty() {
        warnings.push(blank.clone());
    }
    let whole: Vec<String> = paths
        .iter()
        .take(if paths.len() > WHOLE { 0 } else { WHOLE })
        .flat_map(|(path, size)| {
            let mut lines = text::wrap(path, width.saturating_sub(text::width(size) + 2));
            if let Some(last) = lines.last_mut() {
                *last = with_size(last, size, width);
            }
            lines
        })
        .collect();
    let items = if whole.is_empty() { paths.len() } else { whole.len() };
    let mut notes: panes::Lines = summary
        .notes
        .iter()
        .flat_map(|note| panes::lines(note, width, ink(th.warn)))
        .collect();
    if !notes.is_empty() {
        notes.insert(0, blank);
    }
    let line = |i: usize| {
        if let Some(warning) = warnings.get(i) {
            return warning.clone();
        }
        let i = i - warnings.len();
        if i >= items {
            return notes[i - items].clone();
        }
        let said = whole.get(i).cloned().unwrap_or_else(|| {
            let (path, size) = &paths[i];
            let room = width.saturating_sub(text::width(size) + 2);
            with_size(&text::truncate_start(path, room), size, width)
        });
        (said, ink(th.text))
    };
    let (count, size) = (summary.items.len(), text::size(summary.size));
    let good = summary.in_trash.len();
    let for_good = matches!(asking, Asking::ForGood(_)) || good == count;
    let question = match asking {
        Asking::ForGood(_) => w.question_permanent,
        Asking::Trash if good == count => w.question_in_trash,
        Asking::Trash if good > 0 => w.question_mixed,
        Asking::Trash => w.question,
    };
    let question = tss_strings::fill(question, &[("count", &count), ("size", &size), ("good", &good)]);
    let frees = if for_good { w.frees } else { w.frees_later };
    let frees = tss_strings::fill(frees, &[("size", &text::size(summary.frees))]);
    let mut asks: panes::Lines = panes::lines(&question, width, ink(th.text).bold()).collect();
    asks.extend(panes::lines(&frees, width, ink(th.dim)));
    let step = match asking {
        Asking::Trash => Vec::new(),
        Asking::ForGood(0..=1) => panes::lines(w.sure, width, ink(th.text).bold()).collect(),
        Asking::ForGood(_) => panes::lines(w.really, width, ink(th.warn).bold()).collect(),
    };
    let waiting = if summary.captured.is_none() {
        Some(app.words.dialog.checking)
    } else if app.mutating_at(&summary.items) {
        Some(app.words.dialog.settling)
    } else {
        None
    };
    panes::Dialog {
        title: if for_good { w.title_permanent } else { w.title },
        width: outer,
        border: th.warn,
        asks,
        about: warnings.len() + items + notes.len(),
        line: &line,
        step,
        keys: match asking {
            Asking::ForGood(_) => w.keys_permanent,
            Asking::Trash if good == count => w.keys_in_trash,
            Asking::Trash => w.keys,
        },
        waiting,
    }
    .draw(app, buf, area);
}

/// `item`'s path, made safe to show, and its size; nothing once it has left
/// the tree.
fn path_and_size(app: &App, item: Item) -> (String, String) {
    let found = app.tree().and_then(|tree| {
        let e = model::entry(tree, item)?;
        let path = match item {
            Item::Dir(d) => tree.path(d),
            Item::File { dir, .. } => names::join([tree.path(dir).as_slice(), &e.name]),
        };
        Some((names::escape(&path).into_owned(), text::size(e.allocated)))
    });
    found.unwrap_or_default()
}

/// `path`, then `size` at the right end of a line `width` wide.
fn with_size(path: &str, size: &str, width: usize) -> String {
    let gap = width.saturating_sub(text::width(path) + text::width(size));
    format!("{path}{}{size}", " ".repeat(gap.max(1)))
}
