//! The finder on threads of its own (plan, section 9.3): readers take jobs,
//! size groups largest first, then the small files of folders that may
//! have a copy, and send back what they find. Hashing pauses (`p`) between
//! blocks, and stops when the finder is dropped.
//!
//! Each job runs in a pool of threads, one a core, all at background
//! priority: a large block is hashed across them, so a size group of big
//! files isn't held to one core while the other readers have nothing.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use tracing::warn;

use crate::{Candidate, HashCache, Lockstep, Source, lockstep, whole};

/// Work for a reader.
#[derive(Debug)]
pub enum Job {
    /// Files of one size, to hash in lockstep.
    Group(Vec<Candidate>),
    /// Small files to hash whole, one by one.
    Whole(Vec<Candidate>),
}

/// What a reader found.
#[derive(Debug)]
pub enum Found {
    /// A size group hashed: its copies, and the most it could have
    /// wasted, from its sizes.
    Group { bound: u64, result: Lockstep },
    /// Small files' hashes; those that couldn't be read are left out.
    Hashed(Vec<(Candidate, blake3::Hash)>),
}

/// What the readers share with whoever started them.
#[derive(Debug, Default)]
struct Control {
    paused: AtomicBool,
    stopped: AtomicBool,
    read: AtomicU64,
}

impl Control {
    /// Waits while paused; false once stopped.
    fn go(&self) -> bool {
        while self.paused.load(Ordering::Acquire) && !self.stopped.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(50));
        }
        !self.stopped.load(Ordering::Acquire)
    }
}

/// Small files hashed whole a job: enough that a job outweighs handing it
/// over, few enough that every reader gets some.
pub const WHOLE_JOB: usize = 512;

/// How the readers read.
#[derive(Clone, Debug, Default)]
pub struct Reading {
    /// Where hashes are remembered between runs.
    pub cache: Option<Arc<HashCache>>,
    /// Compare bytes as well as hashes (`--duplicates-paranoid`).
    pub paranoid: bool,
    /// The files are on a spinning disk: one reader, in on-disk order
    /// ([`crate::order`]).
    pub spinning: bool,
}

/// Readers hashing files on threads of their own.
#[derive(Debug)]
pub struct Finder {
    jobs: Sender<Job>,
    found: Receiver<Found>,
    control: Arc<Control>,
    /// Saved when the finder is done with.
    cache: Option<Arc<HashCache>>,
    spinning: bool,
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
        let (jobs, take) = crossbeam_channel::unbounded::<Job>();
        let (give, found) = crossbeam_channel::unbounded();
        let control = Arc::new(Control::default());
        let pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .thread_name(|i| format!("tss-hash-pool-{i}"))
                .start_handler(|_| tss_sys::priority::background_this_thread())
                .build()
                .map_err(io::Error::other)?,
        );
        let readers = if reading.spinning { 1 } else { readers.max(1) };
        for i in 0..readers {
            let (source, take, give, control) = (Arc::clone(&source), take.clone(), give.clone(), Arc::clone(&control));
            let Reading { cache, paranoid, .. } = reading.clone();
            let pool = Arc::clone(&pool);
            std::thread::Builder::new().name(format!("tss-hash-{i}")).spawn(move || {
                tss_sys::priority::background_this_thread();
                let mut buf = Vec::new();
                for job in take {
                    if !control.go() {
                        return;
                    }
                    let found = match job {
                        Job::Group(group) => {
                            let bound = (group.len() as u64).saturating_sub(1).saturating_mul(group[0].size);
                            let result = pool.install(|| {
                                lockstep(
                                    &*source,
                                    group,
                                    &mut buf,
                                    &control.read,
                                    &|| control.go(),
                                    cache.as_deref(),
                                    paranoid,
                                )
                            });
                            Found::Group { bound, result }
                        }
                        Job::Whole(files) => Found::Hashed(
                            files
                                .into_iter()
                                .filter_map(|c| match whole(&*source, &c, &mut buf, &control.read, cache.as_deref()) {
                                    Ok(h) => Some((c, h)),
                                    Err(e) => {
                                        warn!(path = %c.path.display(), "can't read a small file of a possible copy: {e}");
                                        None
                                    }
                                })
                                .collect(),
                        ),
                    };
                    if give.send(found).is_err() {
                        return;
                    }
                }
            })?;
        }
        Ok(Finder {
            jobs,
            found,
            control,
            cache: reading.cache,
            spinning: reading.spinning,
        })
    }

    pub fn give(&self, job: Job) {
        // The readers stop only with the finder.
        let _ = self.jobs.send(job);
    }

    /// Gives `files` to hash whole, in jobs of [`WHOLE_JOB`] so every
    /// reader takes some; how many jobs that made.
    pub fn give_whole(&self, files: Vec<Candidate>) -> usize {
        let mut jobs = 0;
        let mut files = files.into_iter().peekable();
        while files.peek().is_some() {
            self.give(Job::Whole(files.by_ref().take(WHOLE_JOB).collect()));
            jobs += 1;
        }
        jobs
    }

    /// What the readers have found since last asked.
    pub fn found(&self) -> Vec<Found> {
        self.found.try_iter().collect()
    }

    /// The next thing the readers find, waiting for it.
    pub fn next(&self) -> Option<Found> {
        self.found.recv().ok()
    }

    /// The files are on a spinning disk, so jobs are best given in on-disk
    /// order ([`crate::order::by_place`]).
    pub fn spinning(&self) -> bool {
        self.spinning
    }

    pub fn set_paused(&self, paused: bool) {
        self.control.paused.store(paused, Ordering::Release);
    }

    pub fn paused(&self) -> bool {
        self.control.paused.load(Ordering::Acquire)
    }

    /// Bytes read so far.
    pub fn read(&self) -> u64 {
        self.control.read.load(Ordering::Relaxed)
    }
}

impl Drop for Finder {
    /// Stops the readers, and saves the hashes they found on a thread of
    /// its own, so the interface doesn't wait on the disk.
    fn drop(&mut self) {
        self.control.stopped.store(true, Ordering::Release);
        if let Some(cache) = self.cache.take() {
            let saving = std::thread::Builder::new().name("tss-hash-save".into()).spawn(move || {
                if let Err(e) = cache.save() {
                    warn!("can't save the hash cache: {e}");
                }
            });
            if let Err(e) = saving {
                warn!("can't start saving the hash cache: {e}");
            }
        }
    }
}
