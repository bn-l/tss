//! The engine (plan, sections 3.1 and 6.1): the one place a scan's results
//! are written. It applies the scanner's messages in the order they were
//! sent, records unreadable directories and stalled calls, and knows when
//! the scan is over. A run without a screen goes to the end with
//! [`Engine::run`]; the interface applies messages between frames.
//!
//! A folder of [`SORT_ASIDE`] files or more has them sorted on a thread of
//! its own when it closes, so applying its close never holds the
//! interface up; [`Engine::take_aside`] puts them in once they are.

mod feed;
mod frontier;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use tracing::{debug, info, warn};
use tss_scan::queue::{Disconnected, Receiver, Waker};
use tss_scan::{Batches, DirId, DirStatus, EntryBatch, Message, Operation, RawEntry, Total, error_text, names};
use tss_tree::{Sorted, Sorting, Totals, Tree};

/// Folders with at least this many files are sorted aside when they close.
/// Sorting this many takes a few milliseconds; ten million, seconds.
pub const SORT_ASIDE: usize = 131_072;

/// Folders read again with at least this many files have them sorted
/// aside. Fewer than [`SORT_ASIDE`]: a folder read again is put in and
/// sorted at once, where one being scanned was put in a chunk at a time,
/// and in place 131,072 files took 11 to 26 ms; aside, 5 ms here.
pub const RELIST_ASIDE: usize = 32_768;

use feed::Feed;
pub use feed::{Change, Cursor, KEPT};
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
    /// Directories a call has been stuck on: when the scan noticed it and the
    /// local instant the engine received the stall notification.
    stalls: BTreeMap<DirId, (Duration, Instant)>,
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
    /// Compaction was deferred because a big folder was being sorted aside.
    needs_compact: bool,
    /// Once the compacting aside under way is taken in, weigh again: the
    /// round before it folded something, or compacting came first, and the
    /// scan may have added more meanwhile.
    reweigh: bool,
    /// Weighing against the memory limit, and compacting, done aside when
    /// an interface drives the engine (PLAN_responsive-interface.md, 3.7).
    aside: Aside,
    /// An interface's loop drives the engine ([`Engine::interactive`]).
    interactive: bool,
    /// Folders on the way to what is on screen, which are never folded.
    in_view: Vec<DirId>,
    /// Every change made to the tree (PLAN_responsive-interface.md, 2.2).
    feed: Feed,
    /// Folders whose scans, of them and all below, are running: the first
    /// scan's root, and each rescan's.
    scans: Vec<DirId>,
    /// Something is being scanned or sorted, and its end not yet reported.
    unfinished: bool,
    /// A scan of everything is running: the first, its root not yet open.
    whole: bool,
    /// What finished since last asked ([`Engine::take_finish`]).
    finish: Option<Finish>,
}

/// What finished: the scan of everything, or scans below the root alone,
/// of folders new or scanned again (PLAN_responsive-interface.md, 5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Finish {
    Below,
    Everything,
}

/// Memory is weighed against the limit after this many entries, or after
/// as many as could take a twentieth of it, at [`ENTRY_BYTES`] each.
const WEIGH_EVERY: u64 = 65_536;
const ENTRY_BYTES: u64 = 64;

/// Folding near the memory limit takes at most about this many entries in
/// one step, so a step never holds whoever drives the engine up for long.
const FOLD_STEP: u64 = 65_536;

/// Which finished folders to fold to bring the tree back under the memory
/// limit, worked out from the whole tree: those that are the smallest share
/// of their parent first, then the deepest, never one on the way to what is
/// on screen.
#[derive(Debug)]
struct FoldPlan {
    /// Each folder, with the entries it holds unfolded.
    candidates: std::collections::VecDeque<(DirId, u64)>,
    /// Bytes to free, and about what each entry folded frees.
    need: u64,
    per_item: u64,
    /// Freed so far, and folders folded.
    freed: u64,
    folded: usize,
    /// The tree's bytes as it was weighed.
    used: u64,
}

impl FoldPlan {
    /// The plan for `tree`, over nine tenths of `limit`, keeping `in_view`.
    fn of(tree: &Tree, in_view: &[DirId], limit: u64) -> FoldPlan {
        let used = tree.memory() as u64;
        // Count only unfolded items in memory so already-folded descendants
        // neither drive `per_item` to 0 nor inflate a candidate's `held` count.
        let order = tree.top_down(DirId::ROOT);
        let mut index_of = vec![usize::MAX; tree.dir_capacity()];
        for (i, &d) in order.iter().enumerate() {
            index_of[d.index()] = i;
        }
        let mut depth = vec![0u32; order.len()];
        let mut unfolded = vec![0u64; order.len()];
        for (i, &d) in order.iter().enumerate() {
            if i > 0
                && let Some(p) = tree.parent(d)
            {
                depth[i] = depth[index_of[p.index()]] + 1;
            }
            if !tree.flags(d).contains(tss_tree::DirFlags::FOLDED) {
                unfolded[i] = tree.file_count(d) as u64;
            }
        }
        for i in (1..order.len()).rev() {
            if let Some(p) = tree.parent(order[i]) {
                let pi = index_of[p.index()];
                unfolded[pi] = unfolded[pi].saturating_add(1).saturating_add(unfolded[i]);
            }
        }
        let live_items = unfolded[0].max(1);
        let per_item = (used / live_items).max(1);
        let need = used.saturating_sub(limit / 10 * 8);
        // Every finished unfolded folder, with its share of its parent and depth.
        let mut candidates: Vec<(u64, std::cmp::Reverse<u32>, DirId, u64)> = Vec::new();
        for (i, &d) in order.iter().enumerate().skip(1) {
            let flags = tree.flags(d);
            if flags.contains(tss_tree::DirFlags::FOLDED) {
                continue;
            }
            let finished = !flags.contains(tss_tree::DirFlags::SCANNING) && flags.contains(tss_tree::DirFlags::LISTED);
            if finished
                && unfolded[i] > 0
                && !in_view.contains(&d)
                && let Some(p) = tree.parent(d)
            {
                let share = tree.totals(d).items.saturating_mul(1_000_000) / tree.totals(p).items.max(1);
                candidates.push((share, std::cmp::Reverse(depth[i]), d, unfolded[i]));
            }
        }
        candidates.sort_unstable();
        FoldPlan {
            candidates: candidates.into_iter().map(|(_, _, d, held)| (d, held)).collect(),
            need,
            per_item,
            freed: 0,
            folded: 0,
            used,
        }
    }

    /// Folds the next of its folders in `tree`, about `most` entries' worth
    /// at most, recording each in `feed` and skipping any now in `in_view`.
    /// True once it has freed what it needs, or has nothing left to fold.
    fn fold(&mut self, tree: &mut Tree, feed: &mut Feed, in_view: &[DirId], most: u64) -> bool {
        let mut taken = 0u64;
        while self.freed < self.need && taken < most {
            let Some((d, held)) = self.candidates.pop_front() else {
                break;
            };
            // One inside a folder folded already went with it, and one may
            // have come on screen since it was weighed.
            if !tree.is_live(d) || in_view.contains(&d) {
                continue;
            }
            if tree.fold(d) {
                self.freed = self.freed.saturating_add(held.saturating_mul(self.per_item));
                self.folded += 1;
                taken = taken.saturating_add(held);
                feed.record(Change::Folded(d));
            }
        }
        self.freed >= self.need || self.candidates.is_empty()
    }
}

/// Weighing against the memory limit, and compacting, done aside: each on a
/// thread of its own, the folding in steps of [`FOLD_STEP`] (PLAN_responsive-
/// interface.md, 3.7).
#[derive(Debug, Default)]
enum Aside {
    #[default]
    Idle,
    Planning(crossbeam_channel::Receiver<FoldPlan>),
    Folding(FoldPlan),
    Compacting(crossbeam_channel::Receiver<Option<tss_tree::Compacted>>),
}

/// `tree`, compressing its names on a thread of its own, or here if that
/// can't start.
fn packing_aside(mut tree: Tree) -> Tree {
    if let Err(e) = tree.pack_names_aside() {
        warn!("can't start the thread that packs names, so packing them here: {e}");
    }
    tree
}

/// Runs `job` on a thread named `name`, sending what it gives on the
/// channel returned and waking `waker`; none if the thread can't start.
fn aside<T: Send + 'static>(
    name: &str,
    waker: Option<Waker>,
    job: impl FnOnce() -> T + Send + 'static,
) -> Option<crossbeam_channel::Receiver<T>> {
    let (send, out) = crossbeam_channel::bounded(1);
    let started = std::thread::Builder::new().name(name.into()).spawn(move || {
        if send.send(job()).is_ok()
            && let Some(w) = waker
        {
            w.wake();
        }
    });
    match started {
        Ok(_) => Some(out),
        Err(e) => {
            warn!("can't start {name}, so doing its work here: {e}");
            None
        }
    }
}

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
            needs_compact: false,
            reweigh: false,
            aside: Aside::Idle,
            interactive: false,
            in_view: Vec::new(),
            feed: Feed::default(),
            scans: Vec::new(),
            unfinished: true,
            whole: true,
            finish: None,
        }
    }

    /// Where the feed of the tree's changes is now.
    pub fn feed_now(&self) -> Cursor {
        self.feed.now()
    }

    /// The tree's changes since `cursor`, in order; none if they are no
    /// longer all kept, or `cursor` is another engine's: then whatever was
    /// worked out from the tree is worked out again.
    pub fn changes_since(&self, cursor: Cursor) -> Option<impl ExactSizeIterator<Item = Change> + '_> {
        self.feed.since(cursor)
    }

    /// Whether `cursor` is of this engine's tree, though its changes may
    /// no longer all be kept: what was worked out from it still names this
    /// tree's folders.
    pub fn same_tree(&self, cursor: Cursor) -> bool {
        self.feed.same(cursor)
    }

    /// The first scan of everything is running, or what it found still
    /// being sorted: its folders change unrecorded until it ends. A folder
    /// scanned or read again later comes as changes.
    pub fn scanning_everything(&self) -> bool {
        self.whole
    }

    /// What finished since last asked, if anything did: each time nothing
    /// is left being scanned or sorted, it is reported once, however soon
    /// after it started, so whoever drives the engine never misses an end.
    pub fn take_finish(&mut self) -> Option<Finish> {
        self.finish.take()
    }

    /// Notes the scans that have finished, now that a folder closed.
    fn note_scanned(&mut self) {
        if self.unfinished && self.is_finished() {
            self.unfinished = false;
            let what = if std::mem::take(&mut self.whole) {
                Finish::Everything
            } else {
                Finish::Below
            };
            self.finish = self.finish.max(Some(what));
        }
        let Built::Tree(tree) = &self.built else {
            return;
        };
        let running = |d: &DirId| tree.is_live(*d) && tree.flags(*d).contains(tss_tree::DirFlags::SCANNING);
        let (running, done): (Vec<DirId>, Vec<DirId>) = self.scans.iter().partition(|d| running(d));
        self.scans = running;
        for d in done {
            self.feed.record(Change::Scanned(d));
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

    /// Past nine tenths of the limit, first compacts any dead arena holes, then
    /// folds finished unfolded folders until the tree would be back under eight
    /// tenths and compacts again (plan, section 5.6): those that are the
    /// smallest share of their parent first, then the deepest, never one on the
    /// way to what is on screen ([`FoldPlan`]). Driven by an interface, the
    /// plan and the compacting are worked out on threads of their own and
    /// the folding is done in steps ([`Engine::take_aside`]).
    fn weigh(&mut self) {
        let (Some(limit), Built::Tree(tree)) = (self.limit, &mut self.built) else {
            return;
        };
        let used = tree.memory() as u64;
        if used <= limit / 10 * 9 {
            self.over = false;
            self.needs_compact = false;
            return;
        }
        if self.interactive {
            if !matches!(self.aside, Aside::Idle) {
                return;
            }
            // Holes left by folders read again, deleted or folded go first.
            if tree.dead_files() > tree.file_arena_len() / 8 {
                self.reweigh = true;
                self.compact();
                return;
            }
            let clone = tree.share();
            let in_view = self.in_view.clone();
            if let Some(planning) = aside("tss-weigh", self.waker.clone(), move || {
                FoldPlan::of(&clone, &in_view, limit)
            }) {
                self.aside = Aside::Planning(planning);
                return;
            }
        }
        // Reclaim dead holes from prior relists/deletes/folds before folding live folders.
        if tree.dead_files() > 0 {
            if tree.compact() {
                self.needs_compact = false;
                if tree.memory() as u64 <= limit / 10 * 9 {
                    self.over = false;
                    return;
                }
            } else {
                self.needs_compact = true;
            }
        }
        let mut plan = FoldPlan::of(tree, &self.in_view, limit);
        plan.fold(tree, &mut self.feed, &self.in_view, u64::MAX);
        let compacted = tree.compact();
        self.needs_compact = !compacted;
        self.weighed(&plan, compacted);
    }

    /// Logs what folding did, and notes whether the tree is still over the
    /// limit.
    fn weighed(&mut self, plan: &FoldPlan, compacted: bool) {
        let (Some(limit), Built::Tree(tree)) = (self.limit, &self.built) else {
            return;
        };
        let after = tree.memory() as u64;
        info!(
            folded = plan.folded,
            before = plan.used,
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

    /// Compacts the tree's file arena: driven by an interface, on a thread
    /// of its own, taken in by [`Engine::take_aside`].
    fn compact(&mut self) {
        let Built::Tree(tree) = &mut self.built else {
            return;
        };
        if self.interactive {
            if !matches!(self.aside, Aside::Idle) {
                return;
            }
            let clone = tree.share();
            if let Some(compacting) = aside("tss-compact", self.waker.clone(), move || clone.compacted()) {
                self.aside = Aside::Compacting(compacting);
                return;
            }
        }
        self.needs_compact = !tree.compact();
    }

    /// Takes in what was worked out aside, and folds the next step of a
    /// plan. True if the tree changed.
    fn step_aside(&mut self) -> bool {
        let Built::Tree(tree) = &mut self.built else {
            return false;
        };
        match std::mem::take(&mut self.aside) {
            Aside::Idle => {
                if self.needs_compact && self.sorting == 0 {
                    self.compact();
                }
                false
            }
            Aside::Planning(planning) => match planning.try_recv() {
                Ok(plan) => {
                    self.aside = Aside::Folding(plan);
                    false
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    self.aside = Aside::Planning(planning);
                    false
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => false,
            },
            Aside::Folding(mut plan) => {
                let done = plan.fold(tree, &mut self.feed, &self.in_view, FOLD_STEP);
                let changed = plan.folded > 0;
                if done {
                    self.reweigh = plan.folded > 0;
                    self.weighed(&plan, false);
                    self.compact();
                } else {
                    self.aside = Aside::Folding(plan);
                }
                changed
            }
            Aside::Compacting(compacting) => match compacting.try_recv() {
                Ok(compacted) => {
                    let taken = compacted.is_some_and(|c| tree.put_compacted(c));
                    self.needs_compact = !taken;
                    if taken {
                        info!(memory = tree.memory(), "compacted the tree's files aside");
                        if let Some(limit) = self.limit {
                            self.over = tree.memory() as u64 > limit;
                        }
                    }
                    // At once, not at the next entries: once a scan has
                    // ended, none come, and the tree would stay over.
                    if std::mem::take(&mut self.reweigh) {
                        self.weigh();
                    }
                    false
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    self.aside = Aside::Compacting(compacting);
                    false
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => false,
            },
        }
    }

    fn maybe_weigh(&mut self) {
        let due = self.limit.is_some_and(|l| {
            self.since_weighed >= WEIGH_EVERY || self.since_weighed.saturating_mul(ENTRY_BYTES) >= l / 20
        });
        if due {
            self.since_weighed = 0;
            self.weigh();
        }
    }

    fn after_mutation_compact(&mut self) {
        if let Some(limit) = self.limit {
            let used = match &self.built {
                Built::Tree(tree) => tree.memory() as u64,
                _ => return,
            };
            if used > limit / 10 * 9 {
                self.since_weighed = 0;
                self.weigh();
            }
        } else if let Built::Tree(tree) = &self.built {
            let arena = tree.file_arena_len();
            if arena > 65_536 && tree.dead_files() > arena / 2 {
                self.compact();
            }
        }
    }

    fn finish_deferred_compact(&mut self) {
        if self.sorting != 0 || !self.needs_compact || self.interactive {
            return;
        }
        let compacted = match &mut self.built {
            Built::Tree(tree) => tree.compact(),
            _ => false,
        };
        if compacted {
            self.needs_compact = false;
            if let Some(limit) = self.limit {
                let after = match &self.built {
                    Built::Tree(tree) => tree.memory() as u64,
                    _ => return,
                };
                if after <= limit {
                    self.over = false;
                } else {
                    self.weigh();
                }
            }
        }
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
            entries: tree.totals(DirId::ROOT).items.saturating_add(1),
            unreadable,
            built: Built::Tree(Box::new(packing_aside(tree))),
            open: 0,
            unfinished: false,
            whole: false,
            ..Engine::new(root, Keep::Tree)
        }
    }

    /// Driven by an interface's loop, which wakes through `waker` for work
    /// done aside and takes it in with [`Engine::take_aside`] each pass:
    /// then the long work near the memory limit is done aside too, and
    /// folding in steps, so no change holds the interface up.
    pub fn interactive(&mut self, waker: Waker) {
        self.interactive = true;
        self.wake_with(waker);
    }

    /// Wakes whoever waits on the scan's queue through `waker` when a big
    /// folder's files are sorted, to take them in with
    /// [`Engine::take_aside`].
    pub fn wake_with(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Puts in what was worked out aside since last asked: big folders'
    /// files sorted, and near the memory limit a step of folding or the
    /// arena compacted. True if the tree changed.
    pub fn take_aside(&mut self) -> bool {
        let mut any = false;
        while let Some(sorted) = self.sorter.as_ref().and_then(|s| s.sorted.try_recv().ok()) {
            self.put_in(sorted);
            any = true;
        }
        if any {
            self.finish_deferred_compact();
            self.settle();
        }
        self.step_aside() || any
    }

    /// Whether work done aside is still to be taken in
    /// ([`Engine::take_aside`]).
    pub fn working_aside(&self) -> bool {
        self.sorting > 0 || !matches!(self.aside, Aside::Idle)
    }

    /// Waits for folder `dir`'s files, if they are being sorted aside, and
    /// puts them in: only then do they keep the places they are told by.
    pub fn wait_sorted_in(&mut self, dir: DirId) {
        if self.sorting > 0 && self.tree().is_some_and(|t| t.being_listed(dir)) {
            self.wait_sorted();
        }
    }

    /// Waits for every big folder still being sorted, and puts it in.
    pub fn wait_sorted(&mut self) {
        while self.sorting > 0 {
            let Some(sorted) = self.sorter.as_ref().and_then(|s| s.sorted.recv().ok()) else {
                panic!("the sorting thread is gone with {} folders", self.sorting);
            };
            self.put_in(sorted);
        }
        self.finish_deferred_compact();
        self.settle();
    }

    fn put_in(&mut self, sorted: Sorted) {
        self.sorting -= 1;
        if let Built::Tree(tree) = &mut self.built {
            let dir = sorted.dir();
            tree.end_close(sorted);
            // Until now its files read as being listed: whatever was worked
            // out of it meanwhile is worked out again. One taken out of the
            // tree meanwhile was said to be.
            if tree.is_live(dir) {
                self.feed.record(Change::Listed(dir));
            }
        }
        self.note_scanned();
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
        self.unfinished = true;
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
                self.maybe_weigh();
            }
            Message::Close { dir, status } => {
                self.close(dir, status);
                self.maybe_weigh();
            }
            Message::Stalled { dir, since } => {
                if let Some(path) = self.try_path(dir) {
                    warn!(?dir, since = ?since, "a call has been stuck for a while");
                    debug!(?dir, path = %names::escape(&path), "a call has been stuck");
                    self.stalls.insert(dir, (since, Instant::now()));
                }
            }
            Message::Resumed { dir } => {
                if let Some(path) = self.try_path(dir) {
                    info!(?dir, "a stuck call returned");
                    debug!(?dir, path = %names::escape(&path), "a stuck call returned");
                }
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
        if dir == DirId::ROOT {
            return Err(RescanError::Root);
        }
        if !tree.is_live(dir) {
            return Err(RescanError::NoTree);
        }
        let Some(parent) = tree.parent(dir) else {
            return Err(RescanError::Root);
        };
        if tree.flags(dir).contains(tss_tree::DirFlags::SCANNING) {
            return Err(RescanError::Scanning);
        }
        let path = tree.path(dir);
        let name = tree.name(dir).to_vec();
        let (entries, began) = (tree.totals(dir).items, Instant::now());
        tree.detach(dir);
        tree.reserve_pending(parent);
        self.feed.record(Change::Removed { dir, parent });
        self.unreadable.retain(|u| !within(&u.path, &path));
        self.grafts.insert(fresh, (parent, name));
        self.open += 1;
        self.unfinished = true;
        // Taking a folder out costs in proportion to what it held.
        info!(
            ?dir,
            ?fresh,
            entries,
            taken_out_ms = began.elapsed().as_secs_f64() * 1e3,
            "scanning a folder again"
        );
        debug!(?dir, path = %names::escape(&path), "scanning a folder again");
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
        self.relist_staged(dir, own, tss_tree::Staged::of(batch))
    }

    /// As [`Engine::relist`], the listing `staged` on the thread that read
    /// it ([`tss_tree::Staged::of`]), so a folder of 500,000 files read
    /// again holds the interface a few milliseconds, not 100 (10 Dec).
    ///
    /// # Errors
    ///
    /// As [`Engine::relist`].
    pub fn relist_staged(
        &mut self,
        dir: DirId,
        own: &RawEntry,
        staged: tss_tree::Staged,
    ) -> Result<Option<tss_tree::Relisted>, RescanError> {
        // Read again before its files were sorted: those are put in first.
        self.wait_sorted_in(dir);
        let Built::Tree(tree) = &mut self.built else {
            return Err(RescanError::NoTree);
        };
        // A very wide folder's files are sorted aside, as when its listing
        // ended, so reading it again never holds the interface up.
        let entries = staged.entries();
        let Some((relisted, sorting)) = tree.relist_aside(dir, own, staged, RELIST_ASIDE) else {
            return Ok(None);
        };
        if let Some(sorting) = sorting {
            self.sort_aside(sorting);
        }
        self.feed.record(Change::Listed(dir));
        for &gone in &relisted.gone {
            self.forget(gone)?;
        }
        self.since_weighed = self.since_weighed.saturating_add(entries as u64);
        self.after_mutation_compact();
        // One a folder macOS says changed: the minute's count is logged
        // instead (tss-tui's telemetry).
        debug!(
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
        let Built::Tree(tree) = &mut self.built else {
            return Err(RescanError::NoTree);
        };
        if !tree.is_live(parent) {
            return Err(RescanError::NoTree);
        }
        let path = names::join([tree.path(parent).as_slice(), name]);
        tree.reserve_pending(parent);
        self.grafts.insert(fresh, (parent, name.to_vec()));
        self.open += 1;
        self.unfinished = true;
        Ok(path)
    }

    /// Undoes a pending [`Engine::rescan`] or [`Engine::graft`] whose scan
    /// failed to start, releasing its parent's pending reservation.
    pub fn cancel_graft(&mut self, fresh: DirId) {
        if let Some((parent, _)) = self.grafts.remove(&fresh) {
            self.open = self.open.saturating_sub(1);
            if let Built::Tree(tree) = &mut self.built {
                tree.release_pending(parent);
            }
            self.settle();
            self.note_scanned();
        }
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
        if dir == DirId::ROOT {
            return Err(RescanError::Root);
        }
        if !tree.is_live(dir) {
            return Err(RescanError::NoTree);
        }
        let Some(parent) = tree.parent(dir) else {
            return Err(RescanError::Root);
        };
        if tree.flags(dir).contains(tss_tree::DirFlags::SCANNING) {
            return Err(RescanError::Scanning);
        }
        let path = tree.path(dir);
        tree.detach(dir);
        self.feed.record(Change::Removed { dir, parent });
        self.unreadable.retain(|u| !within(&u.path, &path));
        self.after_mutation_compact();
        Ok(())
    }

    /// Takes the files at `places` of folder `dir`, deleted, out of the
    /// tree. False, changing nothing, if one of them has other names, or the
    /// folder is being listed or sorted ([`Engine::wait_sorted_in`]): then
    /// it must be read again to know what it still holds.
    pub fn forget_files(&mut self, dir: DirId, places: &[u32]) -> bool {
        let removed = match &mut self.built {
            Built::Tree(tree) => tree.is_live(dir) && !tree.being_listed(dir) && tree.remove_files(dir, places),
            _ => false,
        };
        if removed {
            self.feed.record(Change::Files(dir));
            self.after_mutation_compact();
        }
        removed
    }

    /// Folder `dir`'s own sizes are now `now`, allocated and apparent, as a
    /// folder's may be once entries left it: the difference is from what
    /// the tree holds for them, which a scan behind the disk may have had
    /// wrong all along.
    pub fn resize(&mut self, dir: DirId, now: (u64, u64), modified: i64) {
        if let Built::Tree(tree) = &mut self.built {
            let then = tree.own_of(dir);
            tree.resize(dir, then, now, modified);
            self.feed.record(Change::Files(dir));
        }
    }

    fn root_opened(&mut self, dir: DirId, entry: &RawEntry) {
        if let Some((parent, name)) = self.grafts.remove(&dir) {
            if let Built::Tree(tree) = &mut self.built {
                tree.attach_reserved(parent, dir, &name, entry);
                self.scans.push(dir);
                self.feed.record(Change::Scanning(dir));
            }
            return;
        }
        if dir != DirId::ROOT || !matches!(self.built, Built::Nothing) {
            warn!(?dir, "ignoring unexpected late root message");
            return;
        }
        self.built = match self.keep {
            Keep::Tree => Built::Tree(Box::new(packing_aside(Tree::new(&self.root, entry)))),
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
        if matches!(self.built, Built::Tree(_)) {
            self.scans.push(DirId::ROOT);
            self.feed.record(Change::Scanning(DirId::ROOT));
        }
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
                if let Built::Tree(tree) = &mut self.built {
                    tree.release_pending(parent);
                }
                // Its end is an end as any other's: whatever waits for the
                // scans to end would otherwise wait for another folder's.
                self.settle();
                self.note_scanned();
                return;
            }
            if let Built::Tree(tree) = &mut self.built {
                let empty = RawEntry {
                    kind: tss_scan::EntryKind::Dir,
                    ..RawEntry::default()
                };
                tree.attach_reserved(parent, dir, &name, &empty);
            }
        }
        if let DirStatus::Unreadable { error, operation } = status {
            let path = self.try_path(dir).unwrap_or_else(|| self.root.clone());
            warn!(
                ?dir,
                error = %error_text(error),
                operation = operation.doing(),
                "unreadable directory"
            );
            debug!(?dir, path = %names::escape(&path), "unreadable directory");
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
        self.note_scanned();
    }

    /// Once every scan has finished, compacts what was put off, and frees
    /// the batches waiting for workers that have nothing left to read. What
    /// each folder shares with names outside it the tree keeps up to date
    /// itself, as names come and go (PLAN_responsive-interface.md, 3.2).
    fn settle(&mut self) {
        if !self.is_finished() {
            return;
        }
        self.finish_deferred_compact();
        if let Some(batches) = &self.batches {
            batches.drain();
        }
    }

    /// The path of `dir`, if it is currently live in the tree, pending as a
    /// graft, or open in the totals frontier.
    fn try_path(&self, dir: DirId) -> Option<Vec<u8>> {
        if let Some((parent, name)) = self.grafts.get(&dir)
            && let Built::Tree(tree) = &self.built
            && tree.is_live(*parent)
        {
            return Some(names::join([tree.path(*parent).as_slice(), name.as_slice()]));
        }
        match &self.built {
            Built::Tree(tree) => tree.is_live(dir).then(|| tree.path(dir)),
            Built::Totals { frontier, .. } => frontier.path(dir),
            Built::Nothing => (dir == DirId::ROOT).then(|| self.root.clone()),
        }
    }

    /// True once every directory found has been closed, and every big
    /// folder's files sorted and put in.
    pub fn is_finished(&self) -> bool {
        self.open == 0 && self.sorting == 0
    }

    /// The files of several names the tree met for the first time since
    /// last asked ([`Tree::take_met`]).
    pub fn take_met(&mut self) -> tss_tree::Met {
        match &mut self.built {
            Built::Tree(tree) => tree.take_met(),
            _ => tss_tree::Met::default(),
        }
    }

    /// Gives back what [`Engine::take_met`] took, nothing having come of it.
    pub fn give_back_met(&mut self, met: tss_tree::Met) {
        if let Built::Tree(tree) = &mut self.built {
            tree.give_back_met(met);
        }
    }

    /// A clone of the tree for a worker to read whole while this one goes
    /// on changing ([`Tree::share`]).
    pub fn share_tree(&mut self) -> Option<Tree> {
        match &mut self.built {
            Built::Tree(tree) => Some(tree.share()),
            _ => None,
        }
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
        self.stalls
            .iter()
            .filter_map(|(&d, &(since, _))| Some((self.try_path(d)?, since)))
            .collect()
    }

    /// Each directory a call is stuck on, by path, with how long it has been
    /// stalled since the engine was notified (accurate for both initial scans
    /// and later rescans).
    pub fn stalled_for(&self) -> Vec<(Vec<u8>, Duration)> {
        self.stalls
            .iter()
            .filter_map(|(&d, &(_, observed))| Some((self.try_path(d)?, observed.elapsed())))
            .collect()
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
            self.take_aside();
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
            Built::Tree(tree) => Kept::Tree(tree),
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
