//! Workers as step functions (plan, sections 1 and 4.5): no threads inside,
//! so the threaded runtime and the deterministic simulator drive the same
//! code. A step is one backend call, or two when a batch needs its sizes
//! read, and the messages they produce.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use crossbeam_deque::{Injector, Steal, Stealer, Worker as Deque};

use crate::message::{DirStatus, Message, Operation};
use crate::{Backend, Batches, DirId, DirIds, EntryBatch, EntryFlags, RawEntry};

/// Empty batches the pool keeps: more than the engine's queue and the
/// workers ever hold at once.
const SPARE_BATCHES: usize = 64;

/// Directories this many levels below the root, or fewer, are listed
/// breadth-first through the shared queue, so the top of the tree fills in
/// first; deeper ones go depth-first on each worker's own queue.
const BREADTH_FIRST: u16 = 2;

/// Options that change what a scan reads.
#[derive(Clone, Debug, Default)]
pub struct ScanOptions {
    /// Stay on the root's file system (`-x`).
    pub one_file_system: bool,
}

/// A directory waiting to be read.
struct Task<D> {
    dir: DirId,
    depth: u16,
    /// Where to open it: its parent's handle and its own name, or, for the
    /// root, its path.
    from: From<D>,
}

enum From<D> {
    Root(PathBuf),
    Parent(Arc<D>, Box<[u8]>),
}

/// What a watchdog can see of one worker: the directory it is inside a
/// backend call for, if any.
///
/// One atomic holds the directory in its high half and a call count in its
/// low half, so the two are always read together. The count goes up by one
/// on entering a call and again on leaving it: it is odd inside a call, and
/// the same odd count seen twice is the same call. Only the worker writes.
#[derive(Debug, Default)]
pub struct Slot(AtomicU64);

impl Slot {
    fn enter(&self, dir: DirId) {
        let count = self.0.load(Ordering::Relaxed) as u32;
        self.0.store(
            (u64::from(dir.0) << 32) | u64::from(count.wrapping_add(1)),
            Ordering::Release,
        );
    }

    fn leave(&self) {
        let v = self.0.load(Ordering::Relaxed);
        self.0.store(
            (v & !u64::from(u32::MAX)) | u64::from((v as u32).wrapping_add(1)),
            Ordering::Release,
        );
    }

    /// The call in progress, as its count and directory; `None` between
    /// calls.
    pub fn call(&self) -> Option<(u32, DirId)> {
        let v = self.0.load(Ordering::Acquire);
        let count = v as u32;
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
    ids: DirIds,
    options: ScanOptions,
    shared: Injector<Task<B::Dir>>,
    /// Tasks made but not yet finished; the scan is done when it reaches 0.
    outstanding: AtomicU64,
    /// The root's device, for `-x`; set when the root is opened.
    root_device: AtomicU64,
    workers: RwLock<Vec<Member<B::Dir>>>,
    batches: Batches,
}

impl<B: Backend> Scan<B> {
    /// A scan of `root`, not yet started.
    pub fn new(backend: B, root: PathBuf, options: ScanOptions) -> Scan<B> {
        let shared = Injector::new();
        shared.push(Task {
            dir: DirId::ROOT,
            depth: 0,
            from: From::Root(root),
        });
        Scan {
            backend,
            ids: DirIds::default(),
            options,
            shared,
            outstanding: AtomicU64::new(1),
            root_device: AtomicU64::new(u64::MAX),
            workers: RwLock::new(Vec::new()),
            batches: Batches::new(SPARE_BATCHES),
        }
    }

    /// True once every directory found has been read.
    pub fn is_done(&self) -> bool {
        self.outstanding.load(Ordering::Acquire) == 0
    }

    /// Directory ids handed out so far, the root's included.
    pub fn dirs(&self) -> u32 {
        self.ids.count()
    }

    /// A new worker for this scan. `seed` chooses its steal victims.
    pub fn worker(&self, seed: u64) -> Worker<B> {
        let deque = Deque::new_lifo();
        let slot = Arc::new(Slot::default());
        self.workers
            .write()
            .expect("no worker panics holding the list")
            .push(Member {
                stealer: deque.stealer(),
                slot: Arc::clone(&slot),
            });
        Worker {
            deque,
            current: None,
            batch: self.batches.take(),
            slot,
            seed: seed | 1,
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

struct Current<B: Backend> {
    dir: DirId,
    depth: u16,
    handle: Arc<B::Dir>,
    listing: B::Listing,
}

/// One worker of a scan.
pub struct Worker<B: Backend> {
    deque: Deque<Task<B::Dir>>,
    current: Option<Current<B>>,
    batch: EntryBatch,
    slot: Arc<Slot>,
    seed: u64,
}

impl<B: Backend> Worker<B> {
    /// Does one unit of work, sending what it read to `send`.
    pub fn step(&mut self, scan: &Scan<B>, send: &mut dyn FnMut(Message)) -> Step {
        if self.current.is_some() {
            self.read(scan, send);
            return Step::Worked;
        }
        match self.find(scan) {
            Some(task) => {
                self.open(scan, task, send);
                Step::Worked
            }
            None if scan.is_done() => Step::Done,
            None => Step::Idle,
        }
    }

    /// The next task: this worker's own newest, then the shared queue's
    /// oldest, then half of a random other worker's queue, oldest first.
    fn find(&mut self, scan: &Scan<B>) -> Option<Task<B::Dir>> {
        if let Some(task) = self.deque.pop() {
            return Some(task);
        }
        if let Some(task) = steal(|| scan.shared.steal_batch_and_pop(&self.deque)) {
            return Some(task);
        }
        let workers = scan.workers.read().expect("no worker panics holding the list");
        let n = workers.len();
        let start = self.random() as usize % n.max(1);
        (0..n).find_map(|i| steal(|| workers[(start + i) % n].stealer.steal_batch_and_pop(&self.deque)))
    }

    /// xorshift: cheap, and the same for the same seed.
    fn random(&mut self) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed
    }

    fn open(&mut self, scan: &Scan<B>, task: Task<B::Dir>, send: &mut dyn FnMut(Message)) {
        let opened = call(&self.slot, task.dir, || match &task.from {
            From::Root(path) => scan.backend.open_root(path).map(|(dir, entry)| {
                scan.root_device.store(entry.device, Ordering::Relaxed);
                send(Message::Root { entry });
                dir
            }),
            From::Parent(parent, name) => scan.backend.open_child(parent, name),
        });
        let handle = match opened {
            Ok(handle) => handle,
            Err(error) => return finish(scan, task.dir, unreadable(error, Operation::Open), send),
        };
        match call(&self.slot, task.dir, || scan.backend.list(&handle)) {
            Ok(listing) => {
                self.current = Some(Current {
                    dir: task.dir,
                    depth: task.depth,
                    handle: Arc::new(handle),
                    listing,
                });
            }
            Err(error) => finish(scan, task.dir, unreadable(error, Operation::List), send),
        }
    }

    /// Reads one batch of the current directory, and sends it.
    fn read(&mut self, scan: &Scan<B>, send: &mut dyn FnMut(Message)) {
        let cur = self.current.as_mut().expect("a directory being read");
        let batch = &mut self.batch;
        batch.clear();
        let read = call(&self.slot, cur.dir, || scan.backend.read_batch(&mut cur.listing, batch));
        let needs_stat = batch
            .entries()
            .iter()
            .any(|e| e.error == 0 && !e.flags.contains(EntryFlags::STATTED));
        let statted = if needs_stat {
            call(&self.slot, cur.dir, || scan.backend.stat_batch(&cur.handle, batch))
        } else {
            Ok(())
        };
        let (dir, depth, handle) = (cur.dir, cur.depth, Arc::clone(&cur.handle));

        let root_device = scan.root_device.load(Ordering::Relaxed);
        let mut subdirs = Vec::new();
        let mut tasks = Vec::new();
        let mut closed = Vec::new();
        for (name, e) in batch.dirs() {
            let id = scan.ids.next();
            subdirs.push(id);
            if e.error != 0 {
                closed.push((id, unreadable(e.error, Operation::Stat)));
            } else if scan.options.one_file_system && other_fs(e, root_device) {
                closed.push((id, DirStatus::OtherFs));
            } else {
                tasks.push(Task {
                    dir: id,
                    depth: depth.saturating_add(1),
                    from: From::Parent(Arc::clone(&handle), name.into()),
                });
            }
        }
        // The chunk naming the subdirectories goes first, so the engine has
        // their records before anything from inside them can arrive.
        send(Message::Chunk {
            dir,
            batch: std::mem::replace(batch, scan.batches.take()),
            subdirs,
        });
        scan.outstanding.fetch_add(tasks.len() as u64, Ordering::AcqRel);
        for task in tasks {
            if task.depth <= BREADTH_FIRST {
                scan.shared.push(task);
            } else {
                self.deque.push(task);
            }
        }
        for (id, status) in closed {
            send(Message::Close { dir: id, status });
        }

        let status = match (read, statted) {
            (Ok(true), Ok(())) => return,
            (Ok(false), Ok(())) => DirStatus::Listed,
            (Err(error), _) => unreadable(error, Operation::List),
            (Ok(_), Err(error)) => unreadable(error, Operation::Stat),
        };
        self.current = None;
        finish(scan, dir, status, send);
    }
}

/// True when `e`, a directory, is on another file system than the root.
fn other_fs(e: &RawEntry, root_device: u64) -> bool {
    e.flags.contains(EntryFlags::MOUNT_POINT) || (e.flags.contains(EntryFlags::STATTED) && e.device != root_device)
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
    send(Message::Close { dir, status });
    scan.outstanding.fetch_sub(1, Ordering::AcqRel);
}

/// Makes one backend call on `dir`, visible to the watchdog through `slot`
/// while it runs. Its error, or a panic inside it, becomes an OS error code
/// (-1 for a panic), so one bad directory can't stop the scan.
fn call<T>(slot: &Slot, dir: DirId, f: impl FnOnce() -> std::io::Result<T>) -> Result<T, i32> {
    slot.enter(dir);
    let result = catch_unwind(AssertUnwindSafe(f));
    slot.leave();
    match result {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(e.raw_os_error().unwrap_or(-1)),
        Err(_) => Err(-1),
    }
}
