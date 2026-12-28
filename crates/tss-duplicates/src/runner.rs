//! The finder on threads of its own (plan, section 9.3): readers take jobs,
//! size groups largest first, then the small files of folders that may
//! have a copy, and send back what they find. Hashing pauses (`p`) between
//! blocks, and stops when the finder is dropped.
//!
//! A search begun again, as when a fresh scan takes the tree's place, goes
//! on with the same readers ([`Finder::start_over`]): what they have in hand
//! is finished, so what was read of it is remembered, and the new search's
//! group of that size waits for it, to be answered from that.
//!
//! A size group is hashed in a pool of threads, one a core, all at the
//! readers' priority: a large block is hashed across them, so a group of
//! big files isn't held to one core while the other readers have nothing.
//! Readers beyond the pool's threads wait their turn there, as hashing
//! those groups is bound by the cores: on the large fixture a pool of one
//! thread a reader took 13.2 s against 9.5 s. Small files are hashed on the
//! readers' own threads instead, each waiting on the disk for one file, so
//! all of them read at once. Every open and read is timed, for the log
//! ([`Finder::stats`]).

use std::collections::HashSet;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Sender};
use tracing::warn;

use crate::lockstep::whole_until;
use crate::stats::{Calls, Stats, Timed};
use crate::{Candidate, Compare, HashCache, Lockstep, Source, lockstep};

/// Work for a reader.
#[derive(Debug)]
pub enum Job {
    /// Files of one size, to hash in lockstep.
    Group(Vec<Candidate>),
    /// Small files to hash whole, one by one.
    Whole(Vec<Candidate>),
}

impl Job {
    /// The size of a size group's files: a search gives every file of a
    /// size in one group.
    fn size(&self) -> Option<u64> {
        match self {
            Job::Group(files) => files.first().map(|c| c.size),
            Job::Whole(_) => None,
        }
    }
}

/// What a reader found.
#[derive(Debug)]
pub enum Found {
    /// A size group hashed: its files' size, the most it could have
    /// wasted, from its sizes, and its copies.
    Group { size: u64, bound: u64, result: Lockstep },
    /// Small files' hashes, plus those that couldn't be read.
    Hashed {
        hashed: Vec<(Candidate, blake3::Hash)>,
        failed: Vec<(PathBuf, io::Error)>,
    },
}

/// What the readers share with whoever started them.
#[derive(Debug, Default)]
struct Control {
    paused: AtomicBool,
    stopped: AtomicBool,
    read: AtomicU64,
    /// Held to change either of the first two, and to wait for it.
    changing: Mutex<()>,
    changed: Condvar,
}

impl Control {
    /// Waits while paused; false once stopped.
    fn go(&self) -> bool {
        let waits = || self.paused.load(Ordering::Acquire) && !self.stopped.load(Ordering::Acquire);
        if waits() {
            let held = self.changing.lock().expect("no thread panics holding it");
            drop(
                self.changed
                    .wait_while(held, |()| waits())
                    .expect("no thread panics holding it"),
            );
        }
        !self.stopped.load(Ordering::Acquire)
    }

    /// Sets `flag`, one of its own, and wakes the readers waiting on it.
    fn set(&self, flag: &AtomicBool, to: bool) {
        let held = self.changing.lock().expect("no thread panics holding it");
        flag.store(to, Ordering::Release);
        drop(held);
        self.changed.notify_all();
    }
}

/// Small files hashed whole a job: enough that a job outweighs handing it
/// over, few enough that every reader gets some.
pub const WHOLE_JOB: usize = 512;

/// A reader keeps a buffer this big between jobs, and lets a bigger one go.
const KEEP_BUFFER: usize = 1 << 20;

/// How the readers read.
#[derive(Clone, Debug, Default)]
pub struct Reading {
    /// Where hashes are remembered between runs.
    pub cache: Option<Arc<HashCache>>,
    /// Compare bytes as well as hashes (`--duplicates-paranoid`).
    pub paranoid: bool,
    /// How much of the machine the readers and hashing may take: utility
    /// for the interface's search, normal for `--duplicates`, background
    /// with `--background` (PLAN_responsive-interface.md, 6.2).
    pub priority: tss_os::priority::Priority,
    /// The files are on a spinning disk: one reader, in on-disk order
    /// ([`crate::order`]).
    pub spinning: bool,
}

/// Readers hashing files on threads of their own.
#[derive(Debug)]
pub struct Finder {
    /// Jobs and what comes of them, each with the round it was given in.
    jobs: Sender<(u64, Job)>,
    /// The readers' end: the jobs none has taken yet.
    queue: Receiver<(u64, Job)>,
    found: Receiver<(u64, Found)>,
    /// One more each time a search is begun again.
    round: u64,
    /// The sizes of the groups given this round and not come back.
    asked: HashSet<u64>,
    /// Those of earlier rounds' groups still in a reader's hands, and this
    /// round's groups of those sizes, given once they are done.
    finishing: HashSet<u64>,
    held_back: Vec<Job>,
    control: Arc<Control>,
    /// Saved when the finder is done with.
    cache: Option<Arc<HashCache>>,
    spinning: bool,
    readers: usize,
    calls: Arc<Calls>,
}

impl Finder {
    /// Starts `readers` threads reading from `source`, as `reading` says:
    /// one, on a spinning disk.
    ///
    /// # Errors
    ///
    /// If a thread can't start.
    pub fn start<S>(source: Arc<S>, readers: usize, reading: Reading) -> io::Result<Finder>
    where
        S: Source + Send + 'static,
    {
        let (jobs, queue) = crossbeam_channel::unbounded::<(u64, Job)>();
        let (give, found) = crossbeam_channel::unbounded();
        let control = Arc::new(Control::default());
        let readers = if reading.spinning { 1 } else { readers.max(1) };
        let calls = Arc::new(Calls::new(readers));
        let source = Arc::new(Timed::new(source, Arc::clone(&calls), readers));
        let pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .thread_name(|i| format!("tss-hash-pool-{i}"))
                .start_handler(move |_| tss_os::priority::set_this_thread(reading.priority))
                .build()
                .map_err(io::Error::other)?,
        );
        for i in 0..readers {
            let (source, take, give, control, calls) = (
                Arc::clone(&source),
                queue.clone(),
                give.clone(),
                Arc::clone(&control),
                Arc::clone(&calls),
            );
            let Reading {
                cache,
                paranoid,
                spinning,
                ..
            } = reading.clone();
            let pool = Arc::clone(&pool);
            let priority = reading.priority;
            std::thread::Builder::new()
                .name(format!("tss-hash-{i}"))
                .spawn(move || {
                    tss_os::priority::set_this_thread(priority);
                    let mut buf = Vec::new();
                    for (round, job) in take {
                        if !control.go() {
                            return;
                        }
                        let size = job.size().unwrap_or(0);
                        let bound = match &job {
                            Job::Group(group) => Some((group.len() as u64).saturating_sub(1).saturating_mul(size)),
                            Job::Whole(_) => None,
                        };
                        let run = catch_unwind(AssertUnwindSafe(|| match job {
                            Job::Group(group) => {
                                // Busy from when the pool takes it up.
                                let result = pool.install(|| {
                                    let _busy = calls.busy(i);
                                    lockstep(
                                        &*source,
                                        group,
                                        &mut buf,
                                        &control.read,
                                        &|| control.go(),
                                        cache.as_deref(),
                                        Compare { paranoid, spinning },
                                    )
                                });
                                Found::Group {
                                    size,
                                    bound: bound.unwrap_or(0),
                                    result,
                                }
                            }
                            Job::Whole(files) => {
                                let busy = calls.busy(i);
                                let mut hashed = Vec::new();
                                let mut failed = Vec::new();
                                let use_cache = (!paranoid).then_some(cache.as_deref()).flatten();
                                for c in files {
                                    if !control.go() {
                                        break;
                                    }
                                    match whole_until(&*source, &c, &mut buf, &control.read, use_cache, &|| {
                                        control.go()
                                    }) {
                                        Ok(Some(h)) => hashed.push((c, h)),
                                        Ok(None) => break,
                                        Err(e) => {
                                            crate::lockstep::not_read(
                                                &c.path,
                                                "can't read a small file of a possible copy",
                                                Some(&e),
                                            );
                                            failed.push((c.path, e));
                                        }
                                    }
                                }
                                drop(busy);
                                Found::Hashed { hashed, failed }
                            }
                        }));
                        calls.jobs.fetch_add(1, Ordering::Relaxed);
                        // A big file's blocks aren't kept between jobs: with
                        // many readers, each keeping its own would add up.
                        if buf.capacity() > KEEP_BUFFER {
                            buf = Vec::new();
                        }
                        let found = match run {
                            Ok(found) => found,
                            Err(_) => {
                                warn!("a duplicate reader panicked; continuing without that job");
                                let err = (PathBuf::from("<worker>"), io::Error::other("duplicate reader panicked"));
                                match bound {
                                    Some(bound) => {
                                        let mut result = Lockstep::default();
                                        result.failed.push(err);
                                        Found::Group { size, bound, result }
                                    }
                                    None => Found::Hashed {
                                        hashed: Vec::new(),
                                        failed: vec![err],
                                    },
                                }
                            }
                        };
                        if give.send((round, found)).is_err() {
                            return;
                        }
                    }
                })?;
        }
        Ok(Finder {
            jobs,
            queue,
            found,
            round: 0,
            asked: HashSet::new(),
            finishing: HashSet::new(),
            held_back: Vec::new(),
            control,
            cache: reading.cache,
            spinning: reading.spinning,
            readers,
            calls,
        })
    }

    /// How many readers it has.
    pub fn readers(&self) -> usize {
        self.readers
    }

    /// Hands `job` to the readers. A group of a size they still have in hand
    /// from before the search was begun again waits for it.
    pub fn give(&mut self, job: Job) {
        if let Some(size) = job.size() {
            if self.finishing.contains(&size) {
                self.held_back.push(job);
                return;
            }
            self.asked.insert(size);
        }
        // The readers stop only with the finder.
        let _ = self.jobs.send((self.round, job));
    }

    /// Gives `files` to hash whole, in jobs of [`WHOLE_JOB`] so every
    /// reader takes some; how many jobs that made.
    pub fn give_whole(&mut self, files: Vec<Candidate>) -> usize {
        let mut jobs = 0;
        let mut files = files.into_iter().peekable();
        while files.peek().is_some() {
            self.give(Job::Whole(files.by_ref().take(WHOLE_JOB).collect()));
            jobs += 1;
        }
        jobs
    }

    /// The search is begun again: jobs no reader has taken yet are dropped.
    /// Those in hand are finished, so the cache remembers what was read of
    /// them, but nothing comes of them: jobs given from here on are answered
    /// as if to new readers.
    pub fn start_over(&mut self) {
        while let Ok((_, job)) = self.queue.try_recv() {
            if let Some(size) = job.size() {
                self.asked.remove(&size);
            }
        }
        self.finishing.extend(self.asked.drain());
        self.held_back.clear();
        self.round += 1;
    }

    /// What has come, if it answers this round; if it is an earlier one's,
    /// the groups that waited for it are given.
    fn take(&mut self, (round, found): (u64, Found)) -> Option<Found> {
        let size = match &found {
            Found::Group { size, .. } => Some(*size),
            Found::Hashed { .. } => None,
        };
        if round == self.round {
            if let Some(size) = size {
                self.asked.remove(&size);
            }
            return Some(found);
        }
        if let Some(size) = size
            && self.finishing.remove(&size)
        {
            for job in std::mem::take(&mut self.held_back) {
                self.give(job);
            }
        }
        None
    }

    /// The next thing the readers have found, if one waits: taken one at a
    /// time, as many as there is time for, the rest left for later.
    pub fn try_found(&mut self) -> Option<Found> {
        while let Ok(come) = self.found.try_recv() {
            if let Some(found) = self.take(come) {
                return Some(found);
            }
        }
        None
    }

    /// Whether something the readers found waits to be taken.
    pub fn has_found(&self) -> bool {
        !self.found.is_empty()
    }

    /// The next thing the readers find, waiting for it.
    pub fn wait_found(&mut self) -> Option<Found> {
        loop {
            let come = self.found.recv().ok()?;
            if let Some(found) = self.take(come) {
                return Some(found);
            }
        }
    }

    /// The files are on a spinning disk, so jobs are best given in on-disk
    /// order ([`crate::order::by_place`]).
    pub fn spinning(&self) -> bool {
        self.spinning
    }

    pub fn set_paused(&self, paused: bool) {
        self.control.set(&self.control.paused, paused);
    }

    pub fn paused(&self) -> bool {
        self.control.paused.load(Ordering::Acquire)
    }

    /// Bytes read so far.
    pub fn read(&self) -> u64 {
        self.control.read.load(Ordering::Relaxed)
    }

    /// What the readers have done so far, for the log.
    pub fn stats(&self) -> Stats {
        let lookups = self.cache.as_ref().map_or((0, 0), |c| c.lookups());
        self.calls.stats(self.readers, self.read(), self.jobs.len(), lookups)
    }

    /// How many files the hash cache remembers, and about how many bytes
    /// it takes, once read: for the memory log.
    pub fn cache_in_memory(&self) -> Option<(usize, usize)> {
        self.cache.as_ref()?.in_memory()
    }

    /// Detaches the hash cache from the finder and starts saving it on a
    /// background thread, returning a join handle so the application can wait
    /// for the save before exiting.
    pub fn save_cache(&mut self) -> Option<JoinHandle<()>> {
        let cache = self.cache.take()?;
        let to_save = Arc::clone(&cache);
        match std::thread::Builder::new().name("tss-hash-save".into()).spawn(move || {
            if let Err(e) = to_save.save() {
                warn!("can't save the hash cache: {e}");
            }
        }) {
            Ok(handle) => Some(handle),
            Err(e) => {
                warn!("can't start saving the hash cache: {e}");
                if let Err(e) = cache.save() {
                    warn!("can't save the hash cache: {e}");
                }
                None
            }
        }
    }
}

impl Drop for Finder {
    /// Stops the readers. The hashes they found are saved as the last of
    /// those holding the cache lets it go ([`HashCache`]), this on a thread
    /// of its own in case it is the last: saved here while a reader still
    /// had a file in hand, the whole cache was written twice, half a
    /// gigabyte each time, and quitting could cut the second off.
    fn drop(&mut self) {
        self.control.set(&self.control.stopped, true);
        let Some(cache) = self.cache.take() else {
            return;
        };
        let letting_go = std::thread::Builder::new()
            .name("tss-hash-save".into())
            .spawn(move || drop(cache));
        if let Err(e) = letting_go {
            warn!("can't save the hash cache on a thread of its own: {e}");
        }
    }
}
