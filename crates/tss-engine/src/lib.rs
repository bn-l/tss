//! The engine (plan, sections 3.1 and 6.1): the one place a scan's results
//! are written. It applies the scanner's messages in the order they were
//! sent, records unreadable directories and stalled calls, and knows when
//! the scan is over. A run without a screen goes to the end with
//! [`Engine::run`]; the interface applies messages between frames.
//!
//! A folder of [`SORT_ASIDE`] files or more has them sorted on a thread of
//! its own when it closes, so applying its close never holds the
//! interface up; [`Engine::take_sorted`] puts them in once they are.

mod frontier;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use tracing::{info, warn};
use tss_scan::queue::{Disconnected, Receiver, Waker};
use tss_scan::{Batches, DirId, DirStatus, EntryBatch, Message, Operation, RawEntry, Total, error_text, names};
use tss_tree::{Sorted, Sorting, Totals, Tree};

/// Folders with at least this many files are sorted aside when they close.
/// Sorting this many takes a few milliseconds; ten million, seconds.
pub const SORT_ASIDE: usize = 131_072;

use frontier::Frontier;

/// What a scan keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// The whole tree, to browse or print.
    Tree,
    /// Only the root's totals (`-s`). Memory then grows only with the files
    /// that have several names, which must be remembered to count each once
    /// (plan, section 5.6).
    Totals,
}

/// A directory that couldn't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    pub path: Vec<u8>,
    pub error: i32,
    pub operation: Operation,
}

/// A scan's progress so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Progress {
    /// Entries read: files, directories and everything else.
    pub entries: u64,
    /// Bytes on disk counted so far.
    pub allocated: u64,
    pub unreadable: usize,
    /// What the scan is expected to come to, once a total is found.
    pub total: Option<Total>,
}

/// What a finished scan kept.
#[derive(Debug)]
pub enum Kept {
    Tree(Box<Tree>),
    Totals(Totals),
}

/// A finished scan.
#[derive(Debug)]
pub struct Finished {
    pub kept: Kept,
    /// Every directory that couldn't be read, in the order found.
    pub unreadable: Vec<Unreadable>,
}

/// Why a scan has no result.
#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    /// The root itself couldn't be read.
    #[error("{} {}: {}", .operation.doing(), names::escape(.path), error_text(*.error))]
    Root {
        path: Vec<u8>,
        error: i32,
        operation: Operation,
    },
    /// The scanner's threads ended before every directory was closed.
    #[error("the scanner stopped before the scan finished")]
    Stopped,
}

/// Why a folder can't be scanned again now.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum RescanError {
    /// The scan's own root: scanning all of it again is a new scan.
    #[error("the top folder is scanned again by opening it again")]
    Root,
    /// It is still being scanned.
    #[error("it is still being scanned")]
    Scanning,
    /// The scan keeps no tree, or hasn't opened its root yet.
    #[error("there is no tree to scan again")]
    NoTree,
}

/// What the messages have built so far.
#[derive(Debug)]
enum Built {
    /// Nothing yet: the root hasn't opened.
    Nothing,
    Tree(Box<Tree>),
    Totals {
        totals: Totals,
        frontier: Frontier,
        /// (device, inode) of every file with several names counted so far.
        counted: HashSet<(u64, u64)>,
    },
}

/// Applies one scan's messages.
#[derive(Debug)]
pub struct Engine {
    root: Vec<u8>,
    keep: Keep,
    built: Built,
    /// Directories named but not yet closed, the root's included. The scan
    /// is over when none is left.
    open: u64,
    entries: u64,
    unreadable: Vec<Unreadable>,
    root_error: Option<(i32, Operation)>,
    /// Directories a call has been stuck on, since when.
    stalls: BTreeMap<DirId, Duration>,
    total: Option<Total>,
    /// Where applied batches go back to, for the workers to fill again.
    batches: Option<Batches>,
    /// Rescans whose roots haven't opened yet: each root's id, with the
    /// folder it goes in and its name.
    grafts: HashMap<DirId, (DirId, Vec<u8>)>,
    /// The thread sorting big folders' files, once one has closed.
    sorter: Option<Sorter>,
    /// Folders handed to the sorter and not yet back.
    sorting: u64,
    /// Woken when a sort is done, so whoever waits on the scan's queue
    /// takes it in.
    waker: Option<Waker>,
    /// The memory limit (`--memory-limit`), in bytes the tree takes.
    limit: Option<u64>,
    /// Entries applied since memory was last weighed against the limit.
    since_weighed: u64,
    /// Last weighed, the tree was over the limit with nothing left to
    /// fold: a folder being listed holds more than the limit allows.
    over: bool,
    /// Folders on the way to what is on screen, which are never folded.
    in_view: Vec<DirId>,
}

/// Memory is weighed against the limit after this many entries, or after
/// as many as could take a twentieth of it, at [`ENTRY_BYTES`] each.
const WEIGH_EVERY: u64 = 65_536;
const ENTRY_BYTES: u64 = 64;

/// The thread sorting big folders' files, one folder after another.
#[derive(Debug)]
struct Sorter {
    give: crossbeam_channel::Sender<Sorting>,
    sorted: crossbeam_channel::Receiver<Sorted>,
}

impl Sorter {
    fn start(waker: Option<Waker>) -> std::io::Result<Sorter> {
        let (give, take) = crossbeam_channel::unbounded::<Sorting>();
        let (done, sorted) = crossbeam_channel::unbounded();
        std::thread::Builder::new().name("tss-sort".into()).spawn(move || {
            for sorting in take {
                let dir = sorting.dir();
                let started = Instant::now();
                let result = sorting.sort();
                info!(
                    ?dir,
                    seconds = started.elapsed().as_secs_f64(),
                    "sorted a big folder's files aside"
                );
                if done.send(result).is_err() {
                    return;
                }
                if let Some(w) = &waker {
                    w.wake();
                }
            }
        })?;
        Ok(Sorter { give, sorted })
    }
}

impl Engine {
    /// An engine for a scan of the root named `root`, keeping `keep`.
    pub fn new(root: &[u8], keep: Keep) -> Engine {
        Engine {
            root: root.to_vec(),
            keep,
            built: Built::Nothing,
            open: 1,
            entries: 0,
            unreadable: Vec::new(),
            root_error: None,
            stalls: BTreeMap::new(),
            total: None,
            batches: None,
            grafts: HashMap::new(),
            sorter: None,
            sorting: 0,
            waker: None,
            limit: None,
            since_weighed: 0,
            over: false,
            in_view: Vec::new(),
        }
    }

    /// The same engine, keeping the tree within `limit` bytes by folding
    /// (plan, section 5.6); none, no limit.
    pub fn with_limit(mut self, limit: Option<u64>) -> Engine {
        self.limit = limit;
        self
    }

    /// Over the memory limit, last weighed, with nothing finished left to
    /// fold (plan, section 5.6).
    pub fn over_limit(&self) -> bool {
        self.over
    }

    /// The folders on the way to what is on screen, the root first: never
    /// folded.
    pub fn in_view(&mut self, path: Vec<DirId>) {
        self.in_view = path;
    }

    /// Past nine tenths of the limit, folds finished folders until the tree
    /// would be back under eight tenths, then frees what they held (plan,
    /// section 5.6): those that are the smallest share of their parent
    /// first, then the deepest, never one on the way to what is on screen.
    fn weigh(&mut self) {
        let (Some(limit), Built::Tree(tree)) = (self.limit, &mut self.built) else {
            return;
        };
        let used = tree.memory() as u64;
        if used <= limit / 10 * 9 {
            self.over = false;
            return;
        }
        let items = tree.totals(DirId::ROOT).items.max(1);
        let per_item = used / items;
        let need = used.saturating_sub(limit / 10 * 8);
        // Every finished folder, with its share of its parent and depth.
        let mut candidates: Vec<(u64, std::cmp::Reverse<u32>, DirId)> = Vec::new();
        let mut stack = vec![(DirId::ROOT, 0u32)];
        while let Some((d, depth)) = stack.pop() {
            let flags = tree.flags(d);
            if flags.contains(tss_tree::DirFlags::FOLDED) {
                continue;
            }
            stack.extend(tree.children(d).map(|c| (c, depth + 1)));
            let finished = !flags.contains(tss_tree::DirFlags::SCANNING) && flags.contains(tss_tree::DirFlags::LISTED);
            let parent = tree.parent(d);
            if finished
                && let Some(p) = parent
                && tree.totals(d).items > 0
                && !self.in_view.contains(&d)
            {
                let share = tree.totals(d).items * 1_000_000 / tree.totals(p).items.max(1);
                candidates.push((share, std::cmp::Reverse(depth), d));
            }
        }
        candidates.sort_unstable();
        let (mut freed, mut folded) = (0u64, 0usize);
        for (_, _, d) in candidates {
            if freed >= need {
                break;
            }
            // One inside a folder folded already went with it.
            if !tree.is_within(d, DirId::ROOT) {
                continue;
            }
            let held = tree.totals(d).items;
            if tree.fold(d) {
                freed += held * per_item;
                folded += 1;
            }
        }
        let compacted = tree.compact();
        tree.finish();
        let after = tree.memory() as u64;
        info!(
            folded,
            before = used,
            after,
            compacted,
            limit,
            "folded folders to keep within the memory limit"
        );
        let over = after > limit;
        if over && !self.over {
            warn!(
                after,
                limit, "over the memory limit, with nothing finished left to fold: a folder being listed holds more"
            );
        }
        self.over = over;
    }

    /// An engine holding `tree`, a finished scan read back from a snapshot,
    /// as if it had just scanned it, the root named `root`: the path it is
    /// opened as now, which the snapshot's may not be.
    pub fn loaded(root: &[u8], mut tree: Tree) -> Engine {
        tree.rename_root(root);
        let unreadable = tree
            .errors()
            .map(|(dir, error, operation)| Unreadable {
                path: tree.path(dir),
                error,
                operation,
            })
            .collect();
        Engine {
            entries: tree.totals(DirId::ROOT).items + 1,
            unreadable,
            built: Built::Tree(Box::new(tree)),
            open: 0,
            ..Engine::new(root, Keep::Tree)
        }
    }

    /// Wakes whoever waits on the scan's queue through `waker` when a big
    /// folder's files are sorted, to take them in with
    /// [`Engine::take_sorted`].
    pub fn wake_with(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Puts in the big folders' files sorted since last asked. True if
    /// there were any.
    pub fn take_sorted(&mut self) -> bool {
        let mut any = false;
        while let Some(sorted) = self.sorter.as_ref().and_then(|s| s.sorted.try_recv().ok()) {
            self.put_in(sorted);
            any = true;
        }
        if any {
            self.settle();
        }
        any
    }

    /// Waits for every big folder still being sorted, and puts it in.
    pub fn wait_sorted(&mut self) {
        while self.sorting > 0 {
            let Some(sorted) = self.sorter.as_ref().and_then(|s| s.sorted.recv().ok()) else {
                panic!("the sorting thread is gone with {} folders", self.sorting);
            };
            self.put_in(sorted);
        }
        self.settle();
    }

    fn put_in(&mut self, sorted: Sorted) {
        self.sorting -= 1;
        if let Built::Tree(tree) = &mut self.built {
            tree.end_close(sorted);
        }
    }

    /// Hands a big folder's files to the sorting thread, starting it the
    /// first time; if it can't start, they are sorted here.
    fn sort_aside(&mut self, sorting: Sorting) {
        if self.sorter.is_none() {
            match Sorter::start(self.waker.clone()) {
                Ok(s) => self.sorter = Some(s),
                Err(e) => warn!("can't start the thread that sorts big folders: {e}"),
            }
        }
        let refused = match &self.sorter {
            Some(s) => s.give.send(sorting).err().map(|e| e.0),
            None => Some(sorting),
        };
        self.sorting += 1;
        if let Some(sorting) = refused {
            self.put_in(sorting.sort());
        }
    }

    /// Hands every batch back to `batches` once it is applied, so the scan's
    /// workers fill the same batches again (plan, section 4.1).
    pub fn give_batches_back(&mut self, batches: Batches) {
        self.batches = Some(batches);
    }

    /// Applies one message.
    ///
    /// # Panics
    ///
    /// If the messages break the scanner's promises: a chunk before the
    /// root, or one for a directory never named or already closed.
    pub fn apply(&mut self, message: Message) {
        match message {
            Message::Root { dir, entry } => self.root_opened(dir, &entry),
            Message::Chunk { dir, batch, subdirs } => {
                self.entries += batch.len() as u64;
                self.since_weighed += batch.len() as u64;
                self.open += subdirs.len() as u64;
                match &mut self.built {
                    Built::Tree(tree) => tree.apply_chunk(dir, &batch, &subdirs),
                    Built::Totals {
                        totals,
                        frontier,
                        counted,
                    } => {
                        add_up(totals, counted, &batch);
                        frontier.named(dir, &batch, &subdirs);
                    }
                    Built::Nothing => panic!("a chunk for {dir:?} before the root opened"),
                }
                if let Some(batches) = &self.batches {
                    batches.give(batch);
                }
            }
            Message::Close { dir, status } => {
                self.close(dir, status);
                let due = self
                    .limit
                    .is_some_and(|l| self.since_weighed >= WEIGH_EVERY || self.since_weighed * ENTRY_BYTES >= l / 20);
                if due {
                    self.since_weighed = 0;
                    self.weigh();
                }
            }
            Message::Stalled { dir, since } => {
                warn!(path = %names::escape(&self.path(dir)), since = ?since, "a call has been stuck for a while");
                self.stalls.insert(dir, since);
            }
            Message::Resumed { dir } => {
                info!(path = %names::escape(&self.path(dir)), "a stuck call returned");
                self.stalls.remove(&dir);
            }
            Message::Total { total } => {
                info!(?total, "a total to measure progress against");
                self.total = Some(total);
            }
        }
    }

    /// Takes folder `dir` out of the tree, for a scan of it again whose root
    /// is `fresh`, a new id; its results come through the same queue
    /// (plan, section 8.7). Returns the folder's path, to scan.
    ///
    /// # Errors
    ///
    /// If `dir` is the scan's root, or is still being scanned, or there's
    /// no tree.
    pub fn rescan(&mut self, dir: DirId, fresh: DirId) -> Result<Vec<u8>, RescanError> {
        let Built::Tree(tree) = &mut self.built else {
            return Err(RescanError::NoTree);
        };
        let Some(parent) = tree.parent(dir) else {
            return Err(RescanError::Root);
        };
        if tree.flags(dir).contains(tss_tree::DirFlags::SCANNING) {
            return Err(RescanError::Scanning);
        }
        let path = tree.path(dir);
        let name = tree.name(dir).to_vec();
        tree.detach(dir);
        self.unreadable.retain(|u| !within(&u.path, &path));
        self.grafts.insert(fresh, (parent, name));
        self.open += 1;
        info!(path = %names::escape(&path), "scanning a folder again");
        Ok(path)
    }

    /// Puts in `batch` and `own`, folder `dir`'s listing and attributes read
    /// again (plan, section
    /// 10.4; [`Tree::relist`]), and takes out the folders it no longer
    /// holds. Returns what it found, the folders new to it among them for
    /// the caller to scan with [`Engine::graft`]; none if it must be
    /// scanned again whole instead.
    ///
    /// # Errors
    ///
    /// If there's no tree.
    pub fn relist(
        &mut self,
        dir: DirId,
        own: &RawEntry,
        batch: &tss_scan::EntryBatch,
    ) -> Result<Option<tss_tree::Relisted>, RescanError> {
        let Built::Tree(tree) = &mut self.built else {
            return Err(RescanError::NoTree);
        };
        let Some(relisted) = tree.relist(dir, own, batch) else {
            return Ok(None);
        };
        for &gone in &relisted.gone {
            self.forget(gone)?;
        }
        info!(
            ?dir,
            gone = relisted.gone.len(),
            new = relisted.new.len(),
            "a folder listed again"
        );
        Ok(Some(relisted))
    }

    /// Readies folder `name`, new in `parent`, to be scanned under the
    /// root id `fresh`, its results coming through the same queue; it
    /// joins the tree when its scan's root opens. Returns its path, to scan.
    ///
    /// # Errors
    ///
    /// If there's no tree.
    pub fn graft(&mut self, parent: DirId, name: &[u8], fresh: DirId) -> Result<Vec<u8>, RescanError> {
        let Built::Tree(tree) = &self.built else {
            return Err(RescanError::NoTree);
        };
        let path = names::join([tree.path(parent).as_slice(), name]);
        self.grafts.insert(fresh, (parent, name.to_vec()));
        self.open += 1;
        Ok(path)
    }

    /// Takes folder `dir`, deleted, out of the tree (plan, section 8.6).
    ///
    /// # Errors
    ///
    /// As [`Engine::rescan`].
    pub fn forget(&mut self, dir: DirId) -> Result<(), RescanError> {
        let Built::Tree(tree) = &mut self.built else {
            return Err(RescanError::NoTree);
        };
        if tree.parent(dir).is_none() {
            return Err(RescanError::Root);
        }
        if tree.flags(dir).contains(tss_tree::DirFlags::SCANNING) {
            return Err(RescanError::Scanning);
        }
        let path = tree.path(dir);
        tree.detach(dir);
        tree.finish();
        self.unreadable.retain(|u| !within(&u.path, &path));
        Ok(())
    }

    /// Takes the files at `places` of folder `dir`, deleted, out of the
    /// tree. False, changing nothing, if one of them has other names: then
    /// the folder must be scanned again to know what still counts it.
    pub fn forget_files(&mut self, dir: DirId, places: &[u32]) -> bool {
        match &mut self.built {
            Built::Tree(tree) => tree.remove_files(dir, places),
            _ => false,
        }
    }

    /// Folder `dir`'s own sizes went from `then` to `now`, allocated and
    /// apparent, as a folder's may when entries leave it.
    pub fn resize(&mut self, dir: DirId, then: (u64, u64), now: (u64, u64), modified: i64) {
        if let Built::Tree(tree) = &mut self.built {
            tree.resize(dir, then, now, modified);
        }
    }

    fn root_opened(&mut self, dir: DirId, entry: &RawEntry) {
        if let Some((parent, name)) = self.grafts.remove(&dir) {
            if let Built::Tree(tree) = &mut self.built {
                tree.attach(parent, dir, &name, entry);
            }
            return;
        }
        self.built = match self.keep {
            Keep::Tree => Built::Tree(Box::new(Tree::new(&self.root, entry))),
            Keep::Totals => Built::Totals {
                totals: Totals {
                    allocated: entry.allocated,
                    apparent: entry.apparent,
                    items: 0,
                    newest: entry.mtime,
                },
                frontier: Frontier::new(&self.root),
                counted: HashSet::new(),
            },
        };
    }

    fn close(&mut self, dir: DirId, status: DirStatus) {
        self.open = self.open.checked_sub(1).expect("no more closes than directories");
        // A folder given up on, its call stuck, is closed: no longer waited on.
        self.stalls.remove(&dir);
        // A rescan whose root never opened: gone, as after a delete, it
        // stays out; unreadable, it is back, empty, and says so.
        if let Some((parent, name)) = self.grafts.remove(&dir) {
            let gone = matches!(status, DirStatus::Unreadable { error, .. }
                if std::io::Error::from_raw_os_error(error).kind() == std::io::ErrorKind::NotFound);
            if gone {
                self.settle();
                return;
            }
            if let Built::Tree(tree) = &mut self.built {
                let empty = RawEntry {
                    kind: tss_scan::EntryKind::Dir,
                    ..RawEntry::default()
                };
                tree.attach(parent, dir, &name, &empty);
            }
        }
        if let DirStatus::Unreadable { error, operation } = status {
            let path = self.path(dir);
            warn!(
                path = %names::escape(&path),
                error = %error_text(error),
                operation = operation.doing(),
                "unreadable directory"
            );
            if dir == DirId::ROOT {
                self.root_error = Some((error, operation));
            }
            self.unreadable.push(Unreadable { path, error, operation });
        }
        match &mut self.built {
            Built::Tree(tree) => {
                if let Some(sorting) = tree.begin_close(dir, status, SORT_ASIDE) {
                    self.sort_aside(sorting);
                }
            }
            Built::Totals { frontier, .. } => frontier.closed(dir),
            Built::Nothing => {}
        }
        self.settle();
    }

    /// Once every scan has finished, works out again how much of each
    /// folder is shared with names outside it (plan, section 5.5), and
    /// frees the batches waiting for workers that have nothing left to read.
    fn settle(&mut self) {
        if !self.is_finished() {
            return;
        }
        if let Built::Tree(tree) = &mut self.built {
            tree.finish();
        }
        if let Some(batches) = &self.batches {
            batches.drain();
        }
    }

    /// The path of `dir`, which hasn't finished.
    fn path(&self, dir: DirId) -> Vec<u8> {
        match &self.built {
            Built::Tree(tree) => tree.path(dir),
            Built::Totals { frontier, .. } => frontier.path(dir),
            Built::Nothing => self.root.clone(),
        }
    }

    /// True once every directory found has been closed, and every big
    /// folder's files sorted and put in.
    pub fn is_finished(&self) -> bool {
        self.open == 0 && self.sorting == 0
    }

    /// The tree so far, when the engine keeps one and the root has opened.
    pub fn tree(&self) -> Option<&Tree> {
        match &self.built {
            Built::Tree(tree) => Some(tree.as_ref()),
            _ => None,
        }
    }

    pub fn progress(&self) -> Progress {
        let allocated = match &self.built {
            Built::Tree(tree) => tree.totals(DirId::ROOT).allocated,
            Built::Totals { totals, .. } => totals.allocated,
            Built::Nothing => 0,
        };
        Progress {
            entries: self.entries,
            allocated,
            unreadable: self.unreadable.len(),
            total: self.total,
        }
    }

    /// Every directory that couldn't be read so far, in the order found.
    pub fn unreadable(&self) -> &[Unreadable] {
        &self.unreadable
    }

    /// Each directory a call is stuck on, by path, with when it got stuck,
    /// counted from the start of the scan.
    pub fn stalls(&self) -> Vec<(Vec<u8>, Duration)> {
        self.stalls.iter().map(|(&d, &since)| (self.path(d), since)).collect()
    }

    /// Applies `messages` until the scan is over, or until every sender has
    /// gone. Calls `progress` every `every` meanwhile.
    pub fn run(&mut self, messages: &Receiver, every: Duration, mut progress: impl FnMut(&Engine)) {
        self.wake_with(messages.waker());
        let mut next = Instant::now() + every;
        let mut taken = Vec::new();
        while !self.is_finished() {
            if messages.take(&mut taken, next.saturating_duration_since(Instant::now())) == Err(Disconnected) {
                self.wait_sorted();
                return;
            }
            for m in taken.drain(..) {
                self.apply(m);
            }
            self.take_sorted();
            if Instant::now() >= next {
                progress(self);
                next = Instant::now() + every;
            }
        }
    }

    /// The scan's result.
    ///
    /// # Errors
    ///
    /// If the root couldn't be read, or the scan isn't over.
    pub fn finish(mut self) -> Result<Finished, ScanError> {
        self.wait_sorted();
        if let Some((error, operation)) = self.root_error {
            return Err(ScanError::Root {
                path: self.root,
                error,
                operation,
            });
        }
        if !self.is_finished() {
            return Err(ScanError::Stopped);
        }
        let kept = match self.built {
            Built::Tree(mut tree) => {
                tree.finish();
                Kept::Tree(tree)
            }
            Built::Totals { totals, .. } => Kept::Totals(totals),
            Built::Nothing => return Err(ScanError::Stopped),
        };
        Ok(Finished {
            kept,
            unreadable: self.unreadable,
        })
    }
}

/// True when `path` is `top` or lies below it.
fn within(path: &[u8], top: &[u8]) -> bool {
    path.strip_prefix(top)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(names::SEPARATOR) || top.ends_with(names::SEPARATOR))
}

/// Adds a chunk's entries to `totals`, each file with several names once.
fn add_up(totals: &mut Totals, counted: &mut HashSet<(u64, u64)>, batch: &EntryBatch) {
    for (_, e) in batch.iter().filter(|(_, e)| !e.vanished()) {
        totals.items += 1;
        totals.newest = totals.newest.max(e.mtime);
        if !e.has_other_names() || counted.insert((e.device, e.inode)) {
            totals.allocated = totals.allocated.saturating_add(e.allocated);
            totals.apparent = totals.apparent.saturating_add(e.apparent);
        }
    }
}

#[cfg(test)]
mod tests;
