//! Deleting, as the interface does it (plan, section 8.6): `d` on the
//! chosen item or the marked ones opens a dialog saying how many, how big,
//! what deleting them really frees, and anything to know first. To the
//! Trash it takes one key; for good, typing `delete`. Each item is then
//! checked and deleted on a thread of its own (`tss-delete`), and the tree
//! drops it as its result comes in. In demo mode nothing on disk is
//! touched: the items only leave the tree.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::{info, warn};
use tss_delete::{Deleter, Expect, Kind, Refused, Target};
use tss_scan::{DirId, names};

use crate::app::{App, Overlay};
use crate::keys::{self, Action, Scope};
use crate::model::{self, Item};
use crate::panes;
use crate::strings;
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
    /// Gone for good, rather than to the Trash.
    pub permanent: bool,
}

/// What the dialog says about the items.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub items: Vec<Item>,
    pub size: u64,
    /// What deleting them frees: less what other names keep.
    pub frees: u64,
    pub hard_links: bool,
    /// A filter is on and a folder is among them: it holds files the
    /// filter hides, which go with it (plan, section 8.6).
    pub hidden: bool,
    /// What else to know, as the asker says it.
    pub notes: Vec<String>,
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
    left: usize,
    /// The thread has measured the folders that held the items, after.
    measured: bool,
    done: usize,
    /// How many were refused, each said as it was.
    refused: usize,
    size: u64,
    permanent: bool,
    /// When it began, for the log.
    began: std::time::Instant,
}

/// A folder that held items deleted: its own sizes, allocated and apparent,
/// before and after, and when it was modified after.
type Resized = (DirId, (u64, u64), (u64, u64), i64);

/// What the deleting thread says.
enum Deleted {
    /// An item deleted, or refused.
    Item(Item, Result<(), Refused>),
    /// Once all are: the folders that held them, each with its own sizes
    /// before and after, and when it was modified after: a folder's own
    /// size can change as entries leave it.
    Holders(Vec<Resized>),
}

/// `d`: opens the dialog for what `app` acts on, or says why not.
pub fn ask(app: &mut App) {
    ask_for(app, app.acted_on(), Vec::new());
}

/// Opens the dialog for `items`, with `notes` among its warnings, or says
/// why not.
pub fn ask_for(app: &mut App, items: Vec<Item>, notes: Vec<String>) {
    let words = &app.words.delete;
    if app.read_only {
        app.say(words.read_only);
        return;
    }
    if app.changes.is_none() {
        return;
    }
    if app.mutating_at(&items) {
        app.say(words.scanning);
        return;
    }
    let Some(mut summary) = summarise(app, items) else {
        return;
    };
    summary.notes = notes;
    let targets: Vec<(Item, Target)> = summary
        .items
        .iter()
        .filter_map(|&item| Some((item, target(app, item)?)))
        .collect();
    let on_disk = app.changes.as_ref().is_some_and(|c| c.deleter.is_some());
    if on_disk {
        match capture(targets, app.waker()) {
            Ok(capturing) => app.capturing = Some(capturing),
            Err(e) => {
                warn!("can't check what to delete: {e}");
                app.say(e.to_string());
                return;
            }
        }
    } else {
        // Demo mode's paths are made up: what the scan saw is all there is.
        summary.captured = Some(targets.into_iter().map(|(i, t)| (i, Ok(t))).collect());
    }
    app.dialog_seen.set(false);
    app.overlay = Some(Overlay::Delete {
        summary,
        typed: String::new(),
    });
}

/// Sizes and warnings for `items`, those still in the tree; one inside a
/// folder among them goes with it, so it is counted and deleted once.
fn summarise(app: &App, items: Vec<Item>) -> Option<Summary> {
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
        size: 0,
        frees: 0,
        hard_links: false,
        hidden: false,
        notes: Vec::new(),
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

/// The keys while the dialog is open: as `keys` says, except that deleting
/// for good takes typing `delete`, so there letters are typed and only
/// `Esc` keeps.
pub fn key(app: &mut App, k: KeyEvent) {
    let Some(Overlay::Delete { summary, typed }) = app.overlay.clone() else {
        return;
    };
    let permanent = app.changes.as_ref().is_some_and(|c| c.permanent);
    let plain = !k
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
    let confirm = if permanent {
        match k.code {
            KeyCode::Esc => {
                app.overlay = None;
                return;
            }
            KeyCode::Enter => typed == "delete",
            KeyCode::Backspace | KeyCode::Char(_) if plain => {
                let mut typed = typed;
                match k.code {
                    KeyCode::Char(c) => typed.push(c),
                    _ => {
                        typed.pop();
                    }
                }
                app.overlay = Some(Overlay::Delete { summary, typed });
                return;
            }
            _ => false,
        }
    } else {
        match keys::action(Scope::Dialog, &k) {
            Some(Action::Keep) => {
                app.overlay = None;
                return;
            }
            Some(Action::Confirm) => true,
            _ => false,
        }
    };
    // Unseen, its items not yet checked on disk, or with the tree changing
    // under it, it waits.
    if confirm && app.dialog_seen.get() && summary.captured.is_some() && !app.mutating_at(&summary.items) {
        app.overlay = None;
        start(app, summary);
    }
}

/// Deletes the items on a thread of their own, which measures the folders
/// that hold them before and after: no disk is touched on the interface's
/// thread (PLAN_responsive-interface.md, 3.9).
fn start(app: &mut App, summary: Summary) {
    let Some(changes) = app.changes.clone() else {
        return;
    };
    let targets = summary.captured.unwrap_or_default();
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
    let deleter = changes.deleter.clone();
    let spawned = std::thread::Builder::new().name("tss-delete".into()).spawn(move || {
        let before: Vec<Option<(u64, u64)>> = holders.iter().map(|(_, p)| Some(own_sizes(p)?.0)).collect();
        for (item, t) in targets {
            let result = t.and_then(|t| deleter.as_ref().map_or(Ok(()), |d| d.delete(&t)));
            if send.send(Deleted::Item(item, result)).is_err() {
                return;
            }
        }
        let resized = holders
            .iter()
            .zip(before)
            .filter_map(|((d, path), then)| {
                let (now, modified) = own_sizes(path)?;
                Some((*d, then?, now, modified))
            })
            .collect();
        let _ = send.send(Deleted::Holders(resized));
    });
    if let Err(e) = spawned {
        warn!("can't start deleting: {e}");
        app.say(e.to_string());
        return;
    }
    app.deleting = Some(Deleting {
        results,
        left: summary.items.len(),
        measured: false,
        done: 0,
        refused: 0,
        size: 0,
        permanent: changes.permanent,
        began: std::time::Instant::now(),
    });
}

/// Captures each target's identity on disk on a thread of its own, waking
/// `waker` once done.
fn capture(
    targets: Vec<(Item, Target)>,
    waker: Option<tss_scan::queue::Waker>,
) -> std::io::Result<Receiver<Vec<Captured>>> {
    let (send, captured) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("tss-capture".into()).spawn(move || {
        let all = targets
            .into_iter()
            .map(|(item, t)| (item, Target::capture(t.path, t.expect)))
            .collect();
        if send.send(all).is_ok()
            && let Some(w) = waker
        {
            w.wake();
        }
    })?;
    Ok(captured)
}

/// Puts the identities captured into the dialog they were captured for.
pub fn take_captured(app: &mut App) {
    let Some(capturing) = &app.capturing else {
        return;
    };
    let captured = match capturing.try_recv() {
        Ok(captured) => captured,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => {
            app.capturing = None;
            return;
        }
    };
    app.capturing = None;
    if let Some(Overlay::Delete { summary, .. }) = &mut app.overlay
        && captured.iter().map(|(i, _)| *i).eq(summary.items.iter().copied())
    {
        summary.captured = Some(captured);
        app.dirty = true;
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
    loop {
        match d.results.try_recv() {
            Ok(Deleted::Holders(holders)) => {
                resized = holders;
                d.measured = true;
            }
            Ok(Deleted::Item(item, result)) => {
                d.left -= 1;
                app.dirty = true;
                match result {
                    Ok(()) => {
                        let size = app
                            .tree()
                            .and_then(|t| model::entry(t, item))
                            .map_or(0, |e| e.allocated);
                        d.done += 1;
                        d.size += size;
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
                            Item::File { dir, name } => {
                                if let Some(place) = app.tree().and_then(|t| place_of(t, dir, name)) {
                                    gone_files.entry(dir).or_default().push(place);
                                }
                            }
                        }
                    }
                    Err(why) => {
                        d.refused += 1;
                        let name = app
                            .tree()
                            .and_then(|t| model::entry(t, item))
                            .map(|e| names::escape(&e.name).into_owned())
                            .unwrap_or_default();
                        warn!(name, "not deleted: {why}");
                        let said = strings::fill(app.words.delete.refused, &[("name", &name), ("why", &why)]);
                        app.say(said);
                    }
                }
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                d.left = 0;
                break;
            }
        }
    }
    for (dir, places) in gone_files {
        // A file with other names: what still counts it takes a scan.
        if !app.engine.forget_files(dir, &places) {
            app.rescan_subtree(dir);
        }
    }
    for (dir, then, now, modified) in resized {
        if app.tree().is_some_and(|t| t.is_within(dir, DirId::ROOT)) {
            app.engine.resize(dir, then, now, modified);
        }
    }
    app.after_tree_change();
    // Not done until the thread has measured the folders after: it ends
    // once it has.
    if d.left > 0 || !d.measured {
        app.deleting = Some(d);
        return true;
    }
    info!(
        deleted = d.done,
        refused = d.refused,
        mb = d.size / 1_000_000,
        permanent = d.permanent,
        seconds = d.began.elapsed().as_secs_f64(),
        "a delete finished"
    );
    if d.done > 0 {
        let template = if d.permanent {
            app.words.delete.deleted
        } else {
            app.words.delete.moved
        };
        let mut said = strings::fill(template, &[("count", &d.done), ("size", &text::size(d.size))]);
        // Some refused, each said as it came: the count stays with the rest.
        if d.refused > 0 {
            said.push_str(" · ");
            said.push_str(&strings::fill(app.words.delete.refused_count, &[("count", &d.refused)]));
        }
        app.say(said);
    }
    false
}

/// A folder's own sizes, allocated and apparent, as the scan measures them,
/// and when it was modified, in seconds since 1970.
fn own_sizes(path: &std::path::Path) -> Option<((u64, u64), i64)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    let allocated = {
        use std::os::unix::fs::MetadataExt;
        meta.blocks() * 512
    };
    #[cfg(not(unix))]
    let allocated = meta.len();
    let modified = meta.modified().map_or(0, tss_os::time::unix_seconds);
    Some(((allocated, meta.len()), modified))
}

/// Where the file named by `name` is among `dir`'s files.
fn place_of(tree: &tss_tree::Tree, dir: DirId, name: u64) -> Option<u32> {
    tree.files_at(dir, 0..tree.file_count(dir) as u32)
        .position(|f| model::name_hash(&f.name) == name)
        .map(|p| p as u32)
}

/// Draws the dialog over `area`: as tall as its warnings need, each
/// wrapped to its width.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, summary: &Summary, typed: &str) {
    let th = &app.theme;
    let w = &app.words.delete;
    let permanent = app.changes.as_ref().is_some_and(|c| c.permanent);
    let outer = 64.min(area.width.saturating_sub(4));
    let width = outer.saturating_sub(6);
    let demo = app.changes.as_ref().is_some_and(|c| c.deleter.is_none());
    let warnings: Vec<String> = [
        (summary.hard_links, w.hard_links),
        (summary.hidden, w.filtered),
        (demo, w.demo),
    ]
    .into_iter()
    .filter(|&(on, _)| on)
    .map(|(_, warning)| warning)
    .chain(summary.notes.iter().map(String::as_str))
    .flat_map(|warning| text::wrap(warning, usize::from(width)))
    .collect();
    let (count, size) = (summary.items.len(), text::size(summary.size));
    let question = if permanent { w.question_permanent } else { w.question };
    let frees = if permanent { w.frees } else { w.frees_later };
    let mut lines = vec![
        (
            strings::fill(question, &[("count", &count), ("size", &size)]),
            Ink::new(th.text, th.panel).bold(),
        ),
        (
            strings::fill(frees, &[("size", &text::size(summary.frees))]),
            Ink::new(th.dim, th.panel),
        ),
    ];
    lines.extend(warnings.into_iter().map(|l| (l, Ink::new(th.warn, th.panel))));
    if permanent {
        lines.push((String::new(), Ink::new(th.dim, th.panel)));
        let line = strings::fill(w.type_delete, &[("typed", &typed)]);
        lines.push((line, Ink::new(th.text, th.panel)));
    }
    let title = if permanent { w.title_permanent } else { w.title };
    let keys = if permanent { w.keys_permanent } else { w.keys };
    let whole = panes::Dialog {
        title,
        width: outer,
        border: th.warn,
        lines: &lines,
        keys,
    }
    .draw(th, buf, area);
    // Drawn whole: what it asks is on screen, so a key may confirm it.
    app.dialog_seen.set(whole);
}
