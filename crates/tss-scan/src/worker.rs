//! Workers as step functions (plan, sections 1 and 4.5): no threads inside,
//! so the threaded runtime and the deterministic simulator drive the same
//! code. A step is one backend call and the messages it produces.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crossbeam_deque::{Injector, Steal, Stealer, Worker as Deque};

use crate::message::{DirStatus, Message, Operation};
use crate::{Backend, DirId, DirIds, EntryBatch, EntryKind};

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
pub(crate) struct Task<D> {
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

/// What every worker of one scan shares.
pub struct Scan<B: Backend> {
    pub(crate) backend: B,
    pub(crate) ids: DirIds,
    pub(crate) options: ScanOptions,
    shared: Injector<Task<B::Dir>>,
    /// Tasks made but not yet finished; the scan is done when it reaches 0.
    outstanding: AtomicU64,
    /// The root's device, for `-x`; set when the root is opened.
    root_device: AtomicU64,
    stealers: std::sync::Mutex<Vec<Stealer<Task<B::Dir>>>>,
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
            stealers: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// True once every directory found has been read.
    pub fn is_done(&self) -> bool {
        self.outstanding.load(Ordering::Acquire) == 0
    }

    /// A worker for this scan. `seed` chooses its steal victims.
    pub fn worker(&self, seed: u64) -> Worker<B> {
        let deque = Deque::new_lifo();
        self.stealers.lock().expect("stealers").push(deque.stealer());
        Worker {
            deque,
            current: None,
            batch: EntryBatch::default(),
            seed: seed | 1,
        }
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
    /// oldest, then half of a random other worker's oldest.
    fn find(&mut self, scan: &Scan<B>) -> Option<Task<B::Dir>> {
        if let Some(task) = self.deque.pop() {
            return Some(task);
        }
        loop {
            match scan.shared.steal_batch_and_pop(&self.deque) {
                Steal::Success(task) => return Some(task),
                Steal::Retry => continue,
                Steal::Empty => break,
            }
        }
        let stealers = scan.stealers.lock().expect("stealers");
        let n = stealers.len();
        let start = self.random() as usize % n.max(1);
        for i in 0..n {
            loop {
                match stealers[(start + i) % n].steal_batch_and_pop(&self.deque) {
                    Steal::Success(task) => return Some(task),
                    Steal::Retry => continue,
                    Steal::Empty => break,
                }
            }
        }
        None
    }

    /// xorshift: cheap, and the same for the same seed.
    fn random(&mut self) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed
    }

    fn open(&mut self, scan: &Scan<B>, task: Task<B::Dir>, send: &mut dyn FnMut(Message)) {
        let opened = guarded(|| match &task.from {
            From::Root(path) => scan.backend.open_root(path).map(|(dir, entry)| {
                scan.root_device.store(entry.device, Ordering::Relaxed);
                send(Message::Root { entry });
                dir
            }),
            From::Parent(parent, name) => scan.backend.open_child(parent, name),
        });
        let listing = opened.and_then(|handle| guarded(|| scan.backend.list(&handle)).map(|l| (handle, l)));
        match listing {
            Ok((handle, listing)) => {
                self.current = Some(Current {
                    dir: task.dir,
                    depth: task.depth,
                    handle: Arc::new(handle),
                    listing,
                });
            }
            Err(error) => finish(scan, task.dir, DirStatus::Unreadable { error, operation: Operation::Open }, send),
        }
    }

    /// Reads one batch of the current directory, and sends it.
    fn read(&mut self, scan: &Scan<B>, send: &mut dyn FnMut(Message)) {
        let cur = self.current.as_mut().expect("a directory being read");
        self.batch.clear();
        let batch = &mut self.batch;
        let read = guarded(|| scan.backend.read_batch(&mut cur.listing, batch));
        let statted = match read {
            Ok(_) if batch.entries().iter().any(|e| !e.flags.contains(crate::EntryFlags::STATTED)) => {
                guarded(|| scan.backend.stat_batch(&cur.handle, batch)).map(|()| ())
            }
            _ => Ok(()),
        };
        let (dir, depth, handle) = (cur.dir, cur.depth, Arc::clone(&cur.handle));
        let mut subdirs = Vec::new();
        let mut tasks = Vec::new();
        let mut skipped = Vec::new();
        let root_device = scan.root_device.load(Ordering::Relaxed);
        for (name, e) in self.batch.iter() {
            if e.kind != EntryKind::Dir || e.error != 0 {
                continue;
            }
            let id = scan.ids.next();
            subdirs.push(id);
            if scan.options.one_file_system && e.device != root_device {
                skipped.push(id);
            } else {
                tasks.push(Task {
                    dir: id,
                    depth: depth + 1,
                    from: From::Parent(Arc::clone(&handle), name.into()),
                });
            }
        }
        // The chunk naming the subdirectories goes first, so the engine has
        // their records before anything from inside them can arrive.
        send(Message::Chunk {
            dir,
            generation: 0,
            batch: std::mem::take(&mut self.batch),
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
        for id in skipped {
            send(Message::Close {
                dir: id,
                generation: 0,
                status: DirStatus::OtherFs,
            });
        }
        let status = match (read, statted) {
            (Ok(true), Ok(())) => return,
            (Ok(false), Ok(())) => DirStatus::Listed,
            (Err(error), _) => DirStatus::Unreadable { error, operation: Operation::List },
            (_, Err(error)) => DirStatus::Unreadable { error, operation: Operation::Stat },
        };
        self.current = None;
        finish(scan, dir, status, send);
    }
}

/// Ends a directory's task with `status`.
fn finish<B: Backend>(scan: &Scan<B>, dir: DirId, status: DirStatus, send: &mut dyn FnMut(Message)) {
    send(Message::Close {
        dir,
        generation: 0,
        status,
    });
    scan.outstanding.fetch_sub(1, Ordering::AcqRel);
}

/// Runs one backend call, turning its error, or a panic inside it, into an
/// OS error code (-1 for a panic), so one bad directory can't stop the scan.
fn guarded<T>(call: impl FnOnce() -> std::io::Result<T>) -> Result<T, i32> {
    match catch_unwind(AssertUnwindSafe(call)) {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(e.raw_os_error().unwrap_or(-1)),
        Err(_) => Err(-1),
    }
}
