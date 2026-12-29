//! Workers as step functions (plan, sections 1 and 4.5): no threads inside,
//! so the threaded runtime and the deterministic simulator drive the same
//! code. A step is one backend call, or two when a batch needs its sizes
//! read, and the messages they produce.
//!
//! A backend that lists names before their sizes (Linux) leaves the sizes
//! to `stat_batch`, one call per entry. Listing a wide directory and
//! stat'ing every entry on one worker would leave the others idle, so once
//! the worker listing a directory has [`STAT_BLOCK`] entries waiting, it
//! hands them to a task any worker can steal and keeps listing (plan,
//! section 4.3). The directory counts the blocks still out, and whichever
//! worker finishes the last piece sends the close after its own chunk, so
//! the close always comes after every chunk.

use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Instant;

use crossbeam_deque::{Injector, Steal, Stealer, Worker as Deque};

use crate::message::{DirStatus, Message, Operation};
use crate::{Backend, Batches, Child, DirId, DirIds, EntryBatch, EntryFlags, EntryKind, handles};

/// Empty batches the pool keeps: more than the engine's queue and the
/// workers ever hold at once.
const SPARE_BATCHES: usize = 64;

/// Entries waiting for their sizes that make a block for another worker to
/// stat. dfdu, and the plan, use 4,096; a block is sent as one message,
/// and with the engine's queue holding 16 of them, 4,096 entries would let
/// more than 5 MB wait there.
const STAT_BLOCK: usize = 1024;

/// Blocks of one directory handed off and not yet sent, at most: enough to
/// keep 16 workers stat'ing, twice over. Listing outruns stat'ing, by far on
/// a virtual machine's disk, so without a limit a folder of 10M files waited
/// in memory almost whole, 865 MB of it. Past the limit, the worker listing
/// the directory stats its blocks itself.
const BLOCKS_OUT: u32 = 32;

/// Directories this many levels below the root, or fewer, are listed
/// breadth-first through the shared queue, so the top of the tree fills in
/// first; deeper ones go depth-first on each worker's own queue.
const BREADTH_FIRST: u16 = 2;

/// Options that change what a scan reads.
#[derive(Clone, Debug, Default)]
pub struct ScanOptions {
    /// Stay on the root's file system (`-x`).
    pub one_file_system: bool,
    /// With `-x`, the device to stay on where it isn't the root's own: a
    /// folder scanned again stays on the device of the folder the whole
    /// tree is of, as a scan of that does; itself on another, it is left
    /// out, as that scan leaves it out.
    pub stay_on: Option<u64>,
    /// Follow symbolic links to folders, but not into a folder above the
    /// link, which would loop (`-L`).
    pub follow_symlinks: bool,
    /// Scan at background priority (`--background`).
    pub background: bool,
    /// Leave out the folders of the running system's state, such as
    /// `/proc` (`--scan-exclude-kernfs`, Linux).
    pub exclude_kernfs: bool,
    /// Leave out firmlinks' targets on the data volume, which the scan of
    /// `/` reaches through the firmlinks (`--scan-exclude-firmlinks`, macOS).
    pub exclude_firmlinks: bool,
}

/// One shard of the register of directories waiting to be opened.
type Register<D> = Mutex<HashMap<DirId, Arc<OpenTask<D>>>>;

/// Shards of the register of directories waiting to be opened, so workers
/// adding and claiming them seldom wait for each other.
const SHARDS: usize = 16;

/// Work waiting in a queue.
enum Task<D> {
    /// A directory to open and list.
    Open(Arc<OpenTask<D>>),
    /// A block of a directory's entries to stat and send.
    Stat { dir: Arc<Opened<D>>, block: EntryBatch },
}

/// A directory to open. Put first for the user's focus, it is on two
/// queues at once, and runs once, for whoever claims it first (plan,
/// section 4.5).
struct OpenTask<D> {
    dir: DirId,
    depth: u16,
    /// Where to open it: its parent and its own name, or, for the root, its
    /// path. Taken by whoever claims it.
    from: Mutex<Option<From<D>>>,
    claimed: AtomicBool,
    /// The focus it was put first for; 0 if none.
    focus: AtomicU64,
}

impl<D> OpenTask<D> {
    fn new(dir: DirId, depth: u16, from: From<D>, focus: u64) -> Arc<OpenTask<D>> {
        Arc::new(OpenTask {
            dir,
            depth,
            from: Mutex::new(Some(from)),
            claimed: AtomicBool::new(false),
            focus: AtomicU64::new(focus),
        })
    }

    /// Where to open it, for the first to ask only.
    fn claim(&self) -> Option<From<D>> {
        if self.claimed.swap(true, Ordering::AcqRel) {
            return None;
        }
        self.from.lock().expect("no worker panics holding a task").take()
    }
}

enum From<D> {
    Root(PathBuf),
    Parent {
        parent: Arc<Opened<D>>,
        name: Box<[u8]>,
        /// The device and inode its entry reported.
        device: u64,
        inode: u64,
        /// A symbolic link being followed.
        link: bool,
    },
}

/// The identities of a directory and the directories above it, with
/// `-L`: a link leading into one of them would loop.
struct Lineage {
    device: u64,
    inode: u64,
    up: Option<Arc<Lineage>>,
}

impl Lineage {
    fn holds(lineage: &Option<Arc<Lineage>>, device: u64, inode: u64) -> bool {
        std::iter::successors(lineage.as_deref(), |l| l.up.as_deref()).any(|l| (l.device, l.inode) == (device, inode))
    }

    /// The folders above `path`, the nearest first: a link to one of them
    /// from inside a folder scanned again is a loop, as it is in a scan of
    /// the whole tree, which has them above it.
    fn above<B: Backend>(path: &std::path::Path, backend: &B) -> Option<Arc<Lineage>> {
        // Where it really is, through every link: a path through a link has
        // above it, on the disk, folders its words don't name.
        let whole = std::fs::canonicalize(path)
            .or_else(|_| std::path::absolute(path))
            .ok()?;
        let identity = |folder: &std::path::Path| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let _ = backend;
                std::fs::metadata(folder).ok().map(|m| (m.dev(), m.ino()))
            }
            // As the backend tells folders apart, which the system's own
            // calls don't say in the same numbers.
            #[cfg(not(unix))]
            backend.open_root(folder).ok().map(|(_, e)| (e.device, e.inode))
        };
        let mut up = None;
        let mut folders: Vec<&std::path::Path> = whole.ancestors().skip(1).collect();
        folders.reverse();
        for (device, inode) in folders.into_iter().filter_map(identity) {
            up = Some(Arc::new(Lineage { device, inode, up }));
        }
        up
    }
}

/// A directory being read, shared by the worker listing it, the blocks it
/// hands off and the tasks for its subdirectories.
struct Opened<D> {
    id: DirId,
    depth: u16,
    /// The focus it was opened for; 0 if none. While that focus lasts, what
    /// it names goes first.
    focus: u64,
    handle: D,
    /// Pieces not yet sent: the listing, until it ends, and each block
    /// handed off. Whoever finishes the last one closes the directory.
    left: AtomicU32,
    /// The first error met reading it or any of its blocks.
    error: OnceLock<DirStatus>,
    /// The scan's count of open handles, which this one leaves when it goes.
    handles: Arc<AtomicUsize>,
    /// With `-L`, it and the directories above it.
    lineage: Option<Arc<Lineage>>,
    /// The device of the root it was reached from: with `-x`, a folder in
    /// it on another is left out.
    root_device: u64,
}

impl<D> Drop for Opened<D> {
    fn drop(&mut self) {
        self.handles.fetch_sub(1, Ordering::Relaxed);
    }
}

impl<D> Opened<D> {
    /// One piece of the directory is sent. If it was the last, the
    /// directory closes.
    fn piece_done<B: Backend<Dir = D>>(&self, scan: &Scan<B>, send: &mut dyn FnMut(Message)) {
        if self.left.fetch_sub(1, Ordering::AcqRel) == 1 {
            let status = self.error.get().copied().unwrap_or(DirStatus::Listed);
            finish(scan, self.id, status, send);
        }
    }
}

/// Bit 31 of `Slot.call`'s low half: set atomically by the watchdog when it
/// abandons a stuck worker call so the worker will neither double-decrement
/// `outstanding` nor stay counted in `live_workers` if the call later returns.
const ABANDONED_MASK: u32 = 1 << 31;
const ABANDONED_BIT: u64 = 1 << 31;

/// What a watchdog can see of one worker: the directory it is inside a
/// backend call for, if any.
///
/// One atomic holds the directory in its high half and a call count (plus the
/// abandoned flag in bit 31) in its low half, so they are always read together.
/// The count goes up by one on entering a call and again on leaving it: it is
/// odd inside a call, and the same odd count seen twice is the same call.
#[derive(Debug, Default)]
pub struct Slot {
    call: AtomicU64,
    /// What the call in progress is doing, as [`Operation`]'s index.
    operation: AtomicU8,
    /// True only while executing a handed-off `Task::Stat` block.
    in_stat_task: AtomicBool,
    /// Calls made, and the time they took in all in nanoseconds, by
    /// [`Operation`]: for the log ([`crate::report`]).
    calls: [AtomicU64; 3],
    call_ns: [AtomicU64; 3],
}

impl Slot {
    fn enter(&self, dir: DirId, operation: Operation, in_stat_task: bool) {
        self.operation.store(operation as u8, Ordering::Relaxed);
        self.in_stat_task.store(in_stat_task, Ordering::Release);
        let count = (self.call.load(Ordering::Relaxed) as u32) & !ABANDONED_MASK;
        let next = count.wrapping_add(1) & !ABANDONED_MASK;
        self.call
            .store((u64::from(dir.0) << 32) | u64::from(next), Ordering::Release);
    }

    /// Marks the call finished and returns `true` if the watchdog abandoned
    /// this exact call while it was in progress.
    fn leave(&self) -> bool {
        loop {
            let cur = self.call.load(Ordering::Acquire);
            let was_abandoned = (cur & ABANDONED_BIT) != 0;
            let count = (cur as u32) & !ABANDONED_MASK;
            let next = count.wrapping_add(1) & !ABANDONED_MASK;
            let packed = (cur & !u64::from(u32::MAX)) | u64::from(next);
            if self
                .call
                .compare_exchange(cur, packed, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return was_abandoned;
            }
        }
    }

    /// Atomically marks `(count, dir)` abandoned if the worker is still inside
    /// that exact call and has not yet been abandoned. Returns `Some(in_stat_task)`
    /// on transition, `None` otherwise.
    fn try_abandon(&self, count: u32, dir: DirId) -> Option<bool> {
        let expected = (u64::from(dir.0) << 32) | u64::from(count & !ABANDONED_MASK);
        let abandoned = expected | ABANDONED_BIT;
        self.call
            .compare_exchange(expected, abandoned, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| self.in_stat_task.load(Ordering::Acquire))
    }

    /// Calls made so far, and the time they took in nanoseconds, by
    /// [`Operation`].
    pub(crate) fn counts(&self) -> ([u64; 3], [u64; 3]) {
        let load = |a: &[AtomicU64; 3]| a.each_ref().map(|n| n.load(Ordering::Relaxed));
        (load(&self.calls), load(&self.call_ns))
    }

    /// True if the call currently in progress has been abandoned by the watchdog.
    pub fn is_abandoned(&self) -> bool {
        (self.call.load(Ordering::Acquire) & ABANDONED_BIT) != 0
    }

    /// What the call in progress, or the last one, is doing.
    pub fn operation(&self) -> Operation {
        match self.operation.load(Ordering::Acquire) {
            0 => Operation::Open,
            1 => Operation::List,
            _ => Operation::Stat,
        }
    }

    /// The call in progress, as its count and directory; `None` between
    /// calls.
    pub fn call(&self) -> Option<(u32, DirId)> {
        let v = self.call.load(Ordering::Acquire);
        let count = (v as u32) & !ABANDONED_MASK;
        (!count.is_multiple_of(2)).then_some((count, DirId((v >> 32) as u32)))
    }
}

/// What the other workers and the watchdog can reach of one worker.
struct Member<D> {
    /// Takes tasks from the worker's own queue.
    stealer: Stealer<Task<D>>,
    slot: Arc<Slot>,
}

/// What every worker of one scan shares.
pub struct Scan<B: Backend> {
    backend: B,
    ids: Arc<DirIds>,
    options: ScanOptions,
    shared: Injector<Task<B::Dir>>,
    /// Tasks put first, for the user's focus: every worker looks here
    /// before anywhere else.
    first: Injector<Task<B::Dir>>,
    /// Every directory waiting to be opened, by id, so the user's focus can
    /// find it.
    waiting: [Register<B::Dir>; SHARDS],
    /// The user's current focus, counted from 1; 0 before any.
    focus: AtomicU64,
    /// Tasks made but not yet finished; the scan is done when it reaches 0,
    /// and never rises from it.
    outstanding: AtomicU64,
    /// Roots added to the scan under way ([`Scan::add`]), each with the
    /// backend that opens it, until it is opened.
    openers: Mutex<HashMap<DirId, B>>,
    /// Calls stuck past the stall timeout now, as the watchdog reports
    /// them.
    stuck: AtomicUsize,
    workers: RwLock<Vec<Member<B::Dir>>>,
    /// How many `workers` there are: each keeps a list of its own to steal
    /// from, made again only when there are more.
    made: AtomicUsize,
    /// Workers not currently abandoned in a hung syscall; used by `may_open`
    /// so abandoned workers never livelock handle-cap throttling.
    live_workers: AtomicUsize,
    batches: Batches,
    /// Directory handles open now, the most at once, and the cap.
    handles: Arc<AtomicUsize>,
    peak_handles: AtomicUsize,
    max_handles: usize,
    /// Workers waiting for a handle to free.
    at_cap: AtomicUsize,
    /// The folder the scan began at, and the entries and folders it has
    /// sent: for the log.
    root: DirId,
    entries: AtomicU64,
    folders: AtomicU64,
    /// Directories given up on, a call on them stuck (plan, section 4.6).
    /// Nothing more is sent for them: sending anything for a directory holds
    /// this for reading, and giving one up holds it for writing, so nothing
    /// for a directory can follow the close that gives it up.
    skipped: RwLock<HashSet<DirId>>,
    /// Whether any was, asked before each read without waiting on `skipped`.
    any_skipped: AtomicBool,
    /// Directories being listed when the user's focus came to them: what
    /// they name goes first. Read after sending, never during, so whoever
    /// is sent to may move the focus.
    focused: RwLock<HashSet<DirId>>,
}

impl<B: Backend> Scan<B> {
    /// A scan of `root`, not yet started.
    pub fn new(backend: B, root: PathBuf, options: ScanOptions) -> Scan<B> {
        Scan::under(backend, root, options, Arc::new(DirIds::default()), DirId::ROOT)
    }

    /// A scan of `path` whose root is `root`, its folders' ids from `ids`:
    /// a rescan of part of an earlier scan, whose ids the new ones mustn't
    /// meet (plan, section 4.5).
    pub fn under(backend: B, path: PathBuf, options: ScanOptions, ids: Arc<DirIds>, root: DirId) -> Scan<B> {
        let shared = Injector::new();
        let task = OpenTask::new(root, 0, From::Root(path), 0);
        let waiting: [Register<B::Dir>; SHARDS] = std::array::from_fn(|_| Mutex::new(HashMap::new()));
        waiting[shard(root)]
            .lock()
            .expect("a new register")
            .insert(root, Arc::clone(&task));
        shared.push(Task::Open(task));
        Scan {
            backend,
            ids,
            options,
            shared,
            first: Injector::new(),
            waiting,
            focus: AtomicU64::new(0),
            outstanding: AtomicU64::new(1),
            openers: Mutex::new(HashMap::new()),
            stuck: AtomicUsize::new(0),
            workers: RwLock::new(Vec::new()),
            made: AtomicUsize::new(0),
            live_workers: AtomicUsize::new(0),
            batches: Batches::new(SPARE_BATCHES),
            handles: Arc::new(AtomicUsize::new(0)),
            peak_handles: AtomicUsize::new(0),
            max_handles: handles::cap(),
            at_cap: AtomicUsize::new(0),
            root,
            entries: AtomicU64::new(0),
            folders: AtomicU64::new(0),
            skipped: RwLock::new(HashSet::new()),
            any_skipped: AtomicBool::new(false),
            focused: RwLock::new(HashSet::new()),
        }
    }

    /// Puts `dirs` first, the user being on them (plan, section 4.5): each
    /// still waiting is read before anything else waiting, and what it, or
    /// one being listed, names goes first too, until the focus moves.
    pub fn focus(&self, dirs: &[DirId]) {
        let focus = self.focus.fetch_add(1, Ordering::AcqRel) + 1;
        let mut listing = HashSet::new();
        for &d in dirs {
            let task = self.waiting[shard(d)]
                .lock()
                .expect("no worker panics holding the register")
                .get(&d)
                .cloned();
            match task {
                Some(t) => {
                    t.focus.store(focus, Ordering::Release);
                    self.first.push(Task::Open(t));
                }
                None => {
                    listing.insert(d);
                }
            }
        }
        *self.focused.write().expect("no worker panics holding the focus") = listing;
    }

    /// Adds `path`, its root given `root`, to the scan under way, opened
    /// with `opener`: a rescan joining another, read by its workers, so
    /// however many folders are scanned again at once they share its
    /// threads.
    ///
    /// # Errors
    ///
    /// The `opener` back, and nothing added, once the scan is done, its
    /// workers gone; or while a call of it is stuck, as on a hung mount,
    /// which would hold the new one up.
    pub fn add(&self, opener: B, path: PathBuf, root: DirId) -> Result<(), B> {
        // The folder's own task, if counted, is finished once it is read.
        if self.stuck.load(Ordering::Acquire) > 0 || !self.one_more() {
            return Err(opener);
        }
        self.openers
            .lock()
            .expect("no worker panics holding the openers")
            .insert(root, opener);
        self.shared.push(Task::Open(self.waiting(root, 0, From::Root(path), 0)));
        Ok(())
    }

    /// Keeps the scan going, its workers waiting, though all it was given
    /// is read, until what this gives is dropped: folders added one after
    /// another each find it under way, however soon the one before is
    /// read. None once it is done.
    pub fn hold(self: &Arc<Self>) -> Option<Held<B>> {
        self.one_more().then(|| Held(Arc::clone(self)))
    }

    /// Counts one more task to finish; false, and none counted, once the
    /// scan is done.
    fn one_more(&self) -> bool {
        self.outstanding
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| (n > 0).then_some(n + 1))
            .is_ok()
    }

    /// Counts the calls stuck now from what the watchdog says, `m`.
    pub(crate) fn note_stall(&self, m: &Message) {
        match m {
            Message::Stalled { .. } => {
                self.stuck.fetch_add(1, Ordering::AcqRel);
            }
            Message::Resumed { .. } => {
                self.stuck.fetch_sub(1, Ordering::AcqRel);
            }
            _ => {}
        }
    }

    /// A task to open `dir`, registered as waiting.
    fn waiting(&self, dir: DirId, depth: u16, from: From<B::Dir>, focus: u64) -> Arc<OpenTask<B::Dir>> {
        let task = OpenTask::new(dir, depth, from, focus);
        self.waiting[shard(dir)]
            .lock()
            .expect("no worker panics holding the register")
            .insert(dir, Arc::clone(&task));
        task
    }

    /// Where to open `task`'s directory, if this worker is the first to
    /// claim it; it no longer waits.
    fn claim(&self, task: &OpenTask<B::Dir>) -> Option<From<B::Dir>> {
        let from = task.claim()?;
        self.waiting[shard(task.dir)]
            .lock()
            .expect("no worker panics holding the register")
            .remove(&task.dir);
        Some(from)
    }

    /// Gives up on `dir`, a call `operation`ing it being stuck: sends its
    /// close, as timed out, and counts its task finished. The worker stuck
    /// on it sends nothing more for it, should the call ever return, and
    /// nor does any other. False if it was given up on already.
    pub fn skip(&self, dir: DirId, operation: Operation, send: &mut dyn FnMut(Message)) -> bool {
        let mut skipped = self.skipped.write().expect("no worker panics holding the skipped");
        self.any_skipped.store(true, Ordering::Release);
        if !skipped.insert(dir) {
            return false;
        }
        send(Message::Close {
            dir,
            status: DirStatus::Unreadable {
                error: tss_os::errno::TIMED_OUT,
                operation,
            },
        });
        self.outstanding.fetch_sub(1, Ordering::AcqRel);
        true
    }

    /// Abandons one stuck worker slot (`count`, `dir`): decrements
    /// `live_workers`, closes `dir` if not yet skipped, and decrements
    /// `outstanding` for a stuck `Task::Stat` independently of `dir`'s close
    /// so the scan never hangs when a stat task times out.
    pub fn abandon_slot(
        &self,
        slot: &Slot,
        count: u32,
        dir: DirId,
        operation: Operation,
        send: &mut dyn FnMut(Message),
    ) -> bool {
        let Some(was_stat_task) = slot.try_abandon(count, dir) else {
            return false;
        };
        self.live_workers.fetch_sub(1, Ordering::AcqRel);
        let first_skip = {
            let mut skipped = self.skipped.write().expect("no worker panics holding the skipped");
            self.any_skipped.store(true, Ordering::Release);
            if skipped.insert(dir) {
                send(Message::Close {
                    dir,
                    status: DirStatus::Unreadable {
                        error: tss_os::errno::TIMED_OUT,
                        operation,
                    },
                });
                true
            } else {
                false
            }
        };
        let dec = u64::from(first_skip) + u64::from(was_stat_task);
        if dec > 0 {
            self.outstanding.fetch_sub(dec, Ordering::AcqRel);
        }
        true
    }

    /// A worker made ([`Scan::worker`]) got no thread to run on: those that
    /// wait for a folder to be closed must not wait for it.
    pub(crate) fn worker_never_ran(&self) {
        self.live_workers.fetch_sub(1, Ordering::AcqRel);
    }

    fn worker_resumed(&self) {
        self.live_workers.fetch_add(1, Ordering::AcqRel);
    }

    fn is_skipped(&self, dir: DirId) -> bool {
        self.any_skipped.load(Ordering::Acquire)
            && self
                .skipped
                .read()
                .expect("no worker panics holding the skipped")
                .contains(&dir)
    }

    /// Runs `send` unless `dir` was given up on: if it ran, whether what
    /// `dir` names goes first.
    fn sending(&self, dir: DirId, focus: u64, send: impl FnOnce()) -> Option<bool> {
        {
            let skipped = self.skipped.read().expect("no worker panics holding the skipped");
            if skipped.contains(&dir) {
                return None;
            }
            send();
        }
        let current = self.focus.load(Ordering::Acquire);
        let focused = self.focused.read().expect("no worker panics holding the focus");
        Some(current > 0 && focus == current || focused.contains(&dir))
    }

    /// The same scan, keeping at most `cap` directory handles open.
    pub fn with_handle_cap(mut self, cap: usize) -> Scan<B> {
        self.max_handles = cap.max(1);
        self
    }

    /// The most directory handles the scan has had open at once.
    pub fn peak_handles(&self) -> usize {
        self.peak_handles.load(Ordering::Relaxed)
    }

    /// Where the scan stands, for the log: its root; entries and folders
    /// sent; tasks still to finish; directory handles open; workers not
    /// stuck, and those waiting for a handle.
    pub(crate) fn standing(&self) -> Standing {
        Standing {
            root: self.root,
            entries: self.entries.load(Ordering::Relaxed),
            folders: self.folders.load(Ordering::Relaxed),
            found: u64::from(self.dirs()),
            waiting: self.outstanding.load(Ordering::Relaxed),
            handles: self.handles.load(Ordering::Relaxed),
            workers: self.live_workers.load(Ordering::Relaxed),
            at_cap: self.at_cap.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn options(&self) -> &ScanOptions {
        &self.options
    }

    /// True once every directory found has been read.
    pub fn is_done(&self) -> bool {
        self.outstanding.load(Ordering::Acquire) == 0
    }

    /// Where the scan's folder ids come from, for a rescan of part of it.
    pub fn ids(&self) -> Arc<DirIds> {
        Arc::clone(&self.ids)
    }

    /// Directory ids handed out so far, the root's included.
    pub fn dirs(&self) -> u32 {
        self.ids.count()
    }

    /// A new worker for this scan. `seed` chooses its steal victims.
    pub fn worker(&self, seed: u64) -> Worker<B> {
        let deque = Deque::new_lifo();
        let slot = Arc::new(Slot::default());
        {
            let mut workers = self.workers.write().expect("no worker panics holding the list");
            workers.push(Member {
                stealer: deque.stealer(),
                slot: Arc::clone(&slot),
            });
            self.made.store(workers.len(), Ordering::Release);
        }
        self.live_workers.fetch_add(1, Ordering::AcqRel);
        Worker {
            deque,
            current: None,
            batch: self.batches.take(),
            slot,
            others: Vec::new(),
            seed: seed | 1,
            at_cap: false,
        }
    }

    /// The pool the engine hands applied batches back to.
    pub fn batches(&self) -> Batches {
        self.batches.clone()
    }

    /// Every worker's slot, in the order the workers were made.
    pub fn slots(&self) -> Vec<Arc<Slot>> {
        let workers = self.workers.read().expect("no worker panics holding the list");
        workers.iter().map(|m| Arc::clone(&m.slot)).collect()
    }
}

/// Keeps a scan going until dropped ([`Scan::hold`]).
pub struct Held<B: Backend>(Arc<Scan<B>>);

impl<B: Backend> Drop for Held<B> {
    fn drop(&mut self) {
        self.0.outstanding.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Where a scan stands ([`Scan::standing`]).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Standing {
    pub root: DirId,
    pub entries: u64,
    pub folders: u64,
    /// Folders found, read or not.
    pub found: u64,
    pub waiting: u64,
    pub handles: usize,
    pub workers: usize,
    pub at_cap: usize,
}

/// What a step did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Read something.
    Worked,
    /// Found nothing to do, but other workers are still reading.
    Idle,
    /// The scan is finished.
    Done,
}

/// The directory a worker is listing.
struct Current<B: Backend> {
    dir: Arc<Opened<B::Dir>>,
    listing: B::Listing,
}

/// One worker of a scan.
pub struct Worker<B: Backend> {
    deque: Deque<Task<B::Dir>>,
    current: Option<Current<B>>,
    /// Entries read and not yet sent: the current directory's, while they
    /// wait for their sizes, or a block being stat'ed.
    batch: EntryBatch,
    slot: Arc<Slot>,
    /// What to steal from: every worker's queue, as many as there were when
    /// it last looked.
    others: Vec<Stealer<Task<B::Dir>>>,
    seed: u64,
    /// Counted among the workers waiting for a handle.
    at_cap: bool,
}

impl<B: Backend> Worker<B> {
    /// Does one unit of work, sending what it read to `send`.
    pub fn step(&mut self, scan: &Scan<B>, send: &mut dyn FnMut(Message)) -> Step {
        if self.current.is_some() {
            self.read(scan, send);
            return Step::Worked;
        }
        match self.find(scan) {
            // Put first, it ran from its other queue already.
            Some(Task::Open(t)) if t.claimed.load(Ordering::Acquire) => Step::Worked,
            Some(Task::Open(t)) if !self.may_open(scan) => {
                scan.shared.push(Task::Open(t));
                Step::Idle
            }
            Some(Task::Open(t)) => {
                if let Some(from) = scan.claim(&t) {
                    let focus = t.focus.load(Ordering::Acquire);
                    self.open(scan, t.dir, t.depth, from, focus, send);
                }
                Step::Worked
            }
            Some(Task::Stat { dir, block }) => {
                self.stat(scan, &dir, block, send);
                Step::Worked
            }
            None if scan.is_done() => Step::Done,
            None => Step::Idle,
        }
    }

    /// The next task: the oldest put first for the user's focus, then this
    /// worker's own newest, then the shared queue's oldest, then half of a
    /// random other worker's queue, oldest first.
    fn find(&mut self, scan: &Scan<B>) -> Option<Task<B::Dir>> {
        if let Some(task) = steal(|| scan.first.steal()) {
            return Some(task);
        }
        if let Some(task) = self.deque.pop() {
            return Some(task);
        }
        if let Some(task) = steal(|| scan.shared.steal_batch_and_pop(&self.deque)) {
            return Some(task);
        }
        // The scan's list is locked only when there are more workers, not at
        // each look: with 48 idle, the lock itself is what they'd wait for.
        if self.others.len() != scan.made.load(Ordering::Acquire) {
            let workers = scan.workers.read().expect("no worker panics holding the list");
            self.others = workers.iter().map(|m| m.stealer.clone()).collect();
        }
        let n = self.others.len();
        let start = self.random() as usize % n.max(1);
        (0..n).find_map(|i| steal(|| self.others[(start + i) % n].steal_batch_and_pop(&self.deque)))
    }

    /// True when this worker may open a directory now. At the cap on open
    /// handles it waits, leaving the directory on the shared queue, while
    /// other workers finish directories and free theirs. If every worker is
    /// waiting, none would ever free one, so this one goes over the cap.
    fn may_open(&mut self, scan: &Scan<B>) -> bool {
        if scan.handles.load(Ordering::Relaxed) >= scan.max_handles {
            if !std::mem::replace(&mut self.at_cap, true) {
                scan.at_cap.fetch_add(1, Ordering::AcqRel);
            }
            let workers = scan.live_workers.load(Ordering::Acquire).max(1);
            if scan.at_cap.load(Ordering::Acquire) < workers {
                return false;
            }
        }
        if std::mem::replace(&mut self.at_cap, false) {
            scan.at_cap.fetch_sub(1, Ordering::AcqRel);
        }
        true
    }

    /// xorshift: cheap, and the same for the same seed.
    fn random(&mut self) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed
    }

    fn open(
        &mut self,
        scan: &Scan<B>,
        id: DirId,
        depth: u16,
        from: From<B::Dir>,
        focus: u64,
        send: &mut dyn FnMut(Message),
    ) {
        let mut identity = (0, 0);
        // A root added to the scan under way opens with a backend of its own.
        let own = match &from {
            From::Root(_) => scan
                .openers
                .lock()
                .expect("no worker panics holding the openers")
                .remove(&id),
            From::Parent { .. } => None,
        };
        let (opened, abandoned) = call(&self.slot, id, Operation::Open, false, || match &from {
            From::Root(path) => own
                .as_ref()
                .unwrap_or(&scan.backend)
                .open_root(path)
                .map(|(dir, entry)| (dir, Some(entry))),
            From::Parent {
                parent,
                name,
                device,
                inode,
                link,
            } => {
                identity = (*device, *inode);
                let child = Child {
                    name,
                    device: *device,
                    link: *link,
                };
                scan.backend.open_child(&parent.handle, child).map(|dir| (dir, None))
            }
        });
        if abandoned {
            scan.worker_resumed();
        }
        let (handle, root_entry) = match opened {
            Ok(pair) => pair,
            Err(error) => return finish(scan, id, unreadable(error, Operation::Open), send),
        };
        if let Some(entry) = root_entry {
            identity = (entry.device, entry.inode);
            if scan
                .sending(id, focus, || send(Message::Root { dir: id, entry }))
                .is_none()
            {
                return;
            }
            // A folder scanned again, on another file system than the tree's:
            // named, and left out, as a scan of the whole tree leaves it out.
            if scan.options.one_file_system && scan.options.stay_on.is_some_and(|d| entry.other_file_system(d)) {
                return finish(scan, id, DirStatus::OtherFs, send);
            }
        }
        if abandoned || scan.is_skipped(id) {
            return;
        }
        let (listed, abandoned) = call(&self.slot, id, Operation::List, false, || scan.backend.list(&handle));
        if abandoned {
            scan.worker_resumed();
        }
        match listed {
            Ok(listing) => {
                if abandoned || scan.is_skipped(id) {
                    return;
                }
                let open = scan.handles.fetch_add(1, Ordering::Relaxed) + 1;
                scan.peak_handles.fetch_max(open, Ordering::Relaxed);
                let root_device = match &from {
                    From::Parent { parent, .. } => parent.root_device,
                    From::Root(_) => scan.options.stay_on.unwrap_or(identity.0),
                };
                let dir = Arc::new(Opened {
                    id,
                    depth,
                    focus,
                    handle,
                    left: AtomicU32::new(1),
                    error: OnceLock::new(),
                    handles: Arc::clone(&scan.handles),
                    lineage: scan.options.follow_symlinks.then(|| {
                        let up = match &from {
                            From::Parent { parent, .. } => parent.lineage.clone(),
                            From::Root(path) => Lineage::above(path, &scan.backend),
                        };
                        Arc::new(Lineage {
                            device: identity.0,
                            inode: identity.1,
                            up,
                        })
                    }),
                    root_device,
                });
                self.current = Some(Current { dir, listing });
            }
            Err(error) => finish(scan, id, unreadable(error, Operation::List), send),
        }
    }

    /// Reads one batch of the current directory. Entries that came with
    /// their sizes are sent at once. Entries that need them wait until a
    /// block's worth has gathered, which goes to a task of its own, or this
    /// worker stats it when [`BLOCKS_OUT`] are already out, or until the
    /// listing ends, when this worker stats what is left.
    fn read(&mut self, scan: &Scan<B>, send: &mut dyn FnMut(Message)) {
        let cur = self.current.as_mut().expect("a directory being read");
        let dir = Arc::clone(&cur.dir);
        // Given up on while another worker was stuck on a block of it:
        // closed already, so the rest of it is read for nobody.
        if scan.is_skipped(dir.id) {
            self.batch.clear();
            self.current = None;
            return;
        }
        let (read, abandoned) = call(&self.slot, dir.id, Operation::List, false, || {
            scan.backend.read_batch(&dir.handle, &mut cur.listing, &mut self.batch)
        });
        if abandoned {
            scan.worker_resumed();
            self.batch.clear();
            self.current = None;
            return;
        }
        let more = match read {
            Ok(more) => more,
            Err(error) => {
                let _ = dir.error.set(unreadable(error, Operation::List));
                false
            }
        };
        let waiting = needs_stat(&self.batch);
        if more && waiting {
            // `left` counts the listing itself as well as the blocks out.
            if self.batch.len() >= STAT_BLOCK && dir.left.load(Ordering::Acquire) > BLOCKS_OUT {
                if self.stat_batch(scan, &dir, false) || self.send_batch(scan, &dir, false, send) {
                    self.batch.clear();
                    self.current = None;
                    return;
                }
            } else if self.batch.len() >= STAT_BLOCK {
                // Given up on this moment, it may have been the scan's last,
                // which is done then and takes no more tasks.
                if !scan.one_more() {
                    self.batch.clear();
                    self.current = None;
                    return;
                }
                let block = std::mem::replace(&mut self.batch, scan.batches.take());
                dir.left.fetch_add(1, Ordering::AcqRel);
                self.deque.push(Task::Stat { dir, block });
            }
            return;
        }
        if (waiting && self.stat_batch(scan, &dir, false)) || self.send_batch(scan, &dir, false, send) {
            self.batch.clear();
            self.current = None;
            return;
        }
        if !more {
            self.current = None;
            dir.piece_done(scan, send);
        }
    }

    /// Stats a block another worker handed off, and sends it.
    fn stat(&mut self, scan: &Scan<B>, dir: &Arc<Opened<B::Dir>>, block: EntryBatch, send: &mut dyn FnMut(Message)) {
        // A worker takes a task only between directories, when its own
        // batch is empty.
        scan.batches.give(std::mem::replace(&mut self.batch, block));
        if self.stat_batch(scan, dir, true) || self.send_batch(scan, dir, true, send) {
            self.batch.clear();
            return;
        }
        dir.piece_done(scan, send);
        scan.outstanding.fetch_sub(1, Ordering::AcqRel);
    }

    /// Fills in the sizes of the batch's entries. If that fails, the
    /// entries go as they are and the directory is marked unreadable. For a
    /// directory given up on, as while its listing was read, nothing is
    /// asked: nobody is told, its disk may hang on each call, and the scan
    /// may be done, with no watchdog left to notice.
    /// Returns `true` if the watchdog abandoned this call while it ran.
    fn stat_batch(&mut self, scan: &Scan<B>, dir: &Opened<B::Dir>, in_stat_task: bool) -> bool {
        if scan.is_skipped(dir.id) {
            return false;
        }
        let batch = &mut self.batch;
        let (res, abandoned) = call(&self.slot, dir.id, Operation::Stat, in_stat_task, || {
            scan.backend.stat_batch(&dir.handle, batch)
        });
        if abandoned {
            scan.worker_resumed();
            return true;
        }
        if let Err(error) = res {
            let _ = dir.error.set(unreadable(error, Operation::Stat));
        }
        false
    }

    /// Sends the batch as a chunk of `dir`, and queues the subdirectories
    /// it names. Returns `true` if the watchdog abandoned a `follow` call.
    fn send_batch(
        &mut self,
        scan: &Scan<B>,
        dir: &Arc<Opened<B::Dir>>,
        in_stat_task: bool,
        send: &mut dyn FnMut(Message),
    ) -> bool {
        // A read that found nothing, as the last read of a directory does
        // with some backends, sends no chunk at all.
        if self.batch.is_empty() {
            return false;
        }
        if scan.options.follow_symlinks && self.follow_symlinks(scan, dir, in_stat_task) {
            return true;
        }
        let root_device = dir.root_device;
        let mut subdirs = Vec::new();
        let mut tasks = Vec::new();
        let mut closed = Vec::new();
        for (name, e) in self.batch.dirs() {
            let id = scan.ids.next();
            subdirs.push(id);
            if e.error != 0 {
                closed.push((id, unreadable(e.error, Operation::Stat)));
            } else if scan.options.exclude_kernfs && e.flags.contains(EntryFlags::SYSTEM) {
                closed.push((id, DirStatus::Excluded));
            } else if scan.options.exclude_firmlinks && e.flags.contains(EntryFlags::FIRMLINKED) {
                closed.push((id, DirStatus::Firmlink));
            } else if scan.options.one_file_system && e.other_file_system(root_device) {
                closed.push((id, DirStatus::OtherFs));
            } else {
                let from = From::Parent {
                    parent: Arc::clone(dir),
                    name: name.into(),
                    device: e.device,
                    inode: e.inode,
                    link: e.flags.contains(EntryFlags::FOLLOWED),
                };
                tasks.push((id, from));
            }
        }
        // The chunk naming the subdirectories goes first, so the engine has
        // their records before anything from inside them can arrive. For a
        // directory given up on, nothing goes, and nothing below is read.
        let batch = std::mem::replace(&mut self.batch, scan.batches.take());
        let entries = batch.len() as u64;
        let mut batch = Some(batch);
        let sent = scan.sending(dir.id, dir.focus, || {
            send(Message::Chunk {
                dir: dir.id,
                batch: batch.take().expect("the batch, once"),
                subdirs,
            });
        });
        let Some(first) = sent else {
            scan.batches.give(batch.take().expect("the batch, unsent"));
            return false;
        };
        scan.entries.fetch_add(entries, Ordering::Relaxed);
        scan.outstanding.fetch_add(tasks.len() as u64, Ordering::AcqRel);
        let depth = dir.depth.saturating_add(1);
        // In focus, what it names inherits the focus and goes first.
        let focus = if first { scan.focus.load(Ordering::Acquire) } else { 0 };
        for (id, from) in tasks {
            let task = Task::Open(scan.waiting(id, depth, from, focus));
            if first {
                scan.first.push(task);
            } else if depth <= BREADTH_FIRST {
                scan.shared.push(task);
            } else {
                self.deque.push(task);
            }
        }
        for (id, status) in closed {
            send(Message::Close { dir: id, status });
        }
        false
    }
}

impl<B: Backend> Worker<B> {
    /// With `-L`: turns each link in the batch that leads to a folder into
    /// that folder, unless the folder is `dir` or one above it; none once
    /// `dir` is given up on, as [`Worker::stat_batch`]. Returns `true` if a
    /// `follow` call was abandoned by the watchdog.
    fn follow_symlinks(&mut self, scan: &Scan<B>, dir: &Opened<B::Dir>, in_stat_task: bool) -> bool {
        let links: Vec<usize> = (0..self.batch.len())
            .filter(|&i| {
                let e = &self.batch.entries()[i];
                e.kind == EntryKind::Symlink && e.error == 0
            })
            .collect();
        for i in links {
            if scan.is_skipped(dir.id) {
                return false;
            }
            let name = self.batch.name(i);
            let (res, abandoned) = call(&self.slot, dir.id, Operation::Stat, in_stat_task, || {
                scan.backend.follow(&dir.handle, name)
            });
            if abandoned {
                scan.worker_resumed();
                return true;
            }
            let Ok(target) = res else {
                continue;
            };
            if target.kind == EntryKind::Dir && !Lineage::holds(&dir.lineage, target.device, target.inode) {
                let mut followed = target;
                followed.flags.insert(EntryFlags::FOLLOWED);
                self.batch.entries_mut()[i] = followed;
            }
        }
        false
    }
}

/// True when some of `batch`'s entries still need their sizes read.
fn needs_stat(batch: &EntryBatch) -> bool {
    batch
        .entries()
        .iter()
        .any(|e| e.error == 0 && !e.flags.contains(EntryFlags::STATTED))
}

fn unreadable(error: i32, operation: Operation) -> DirStatus {
    DirStatus::Unreadable { error, operation }
}

/// Retries a steal that lost a race, until it takes a task or finds none.
fn steal<T>(mut attempt: impl FnMut() -> Steal<T>) -> Option<T> {
    loop {
        match attempt() {
            Steal::Success(task) => return Some(task),
            Steal::Retry => continue,
            Steal::Empty => return None,
        }
    }
}

/// Ends a directory's task with `status`. The close is sent before the task
/// is counted as finished, so a scan that is done has sent everything.
fn finish<B: Backend>(scan: &Scan<B>, dir: DirId, status: DirStatus, send: &mut dyn FnMut(Message)) {
    // A directory given up on was closed, and its task counted, then.
    if scan.sending(dir, 0, || send(Message::Close { dir, status })).is_some() {
        scan.folders.fetch_add(1, Ordering::Relaxed);
        scan.outstanding.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The shard of the waiting register `dir` is in.
fn shard(dir: DirId) -> usize {
    dir.0 as usize % SHARDS
}

/// Makes one backend call on `dir`, visible to the watchdog through `slot`
/// while it runs. Its error, or a panic inside it, becomes an OS error code
/// (-1 for a panic), so one bad directory can't stop the scan. Also reports
/// whether the watchdog abandoned this call while it was running.
fn call<T>(
    slot: &Slot,
    dir: DirId,
    operation: Operation,
    in_stat_task: bool,
    f: impl FnOnce() -> std::io::Result<T>,
) -> (Result<T, i32>, bool) {
    slot.enter(dir, operation, in_stat_task);
    let began = Instant::now();
    let result = catch_unwind(AssertUnwindSafe(f));
    let took = u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX);
    slot.calls[operation as usize].fetch_add(1, Ordering::Relaxed);
    slot.call_ns[operation as usize].fetch_add(took, Ordering::Relaxed);
    let abandoned = slot.leave();
    let out = match result {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(e.raw_os_error().unwrap_or(-1)),
        Err(_) => Err(-1),
    };
    (out, abandoned)
}
