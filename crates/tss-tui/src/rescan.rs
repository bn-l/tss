//! The rescanner tss uses ([`ScanRescanner`]): it starts scans of folders
//! again for the interface (plan, section 8.7), with the first scan's
//! settings, its ids, and into its queue, on whatever backend the first
//! scan read with: the disk, or the in-memory tree of demo mode and the
//! benchmarks. One started while another runs joins it, sharing its
//! threads.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use crossbeam_channel::Sender;
use tracing::warn;
use tss_ingest::{Engine, Keep};
use tss_scan::{Backend, DirId, DirIds, Message, Scan, ScanOptions, Total, queue};

use crate::app::{Listed, Rescanner};

/// The backend a rescan of a path reads with, on whichever thread reads.
pub type Backends<B> = Arc<dyn Fn(&Path) -> io::Result<B> + Send + Sync>;

/// Threads reading changed folders' listings: a folder on a hung mount
/// holds one up, and the others go on.
const LISTERS: usize = 4;

/// A folder to read, the device it must be on with `-x`, and who to give
/// its listing to.
type ListRequest = (PathBuf, Option<u64>, Listed);

/// What every scan of the tree reads with.
pub struct ScanSetup<B> {
    pub options: ScanOptions,
    pub threads: usize,
    pub stall: Duration,
    pub backends: Backends<B>,
    /// The scanned folder, and its name as tss keeps it.
    pub path: PathBuf,
    pub root: Vec<u8>,
    /// The memory limit a fresh scan of everything keeps to.
    pub limit: Option<u64>,
}

/// Folder `path`'s own attributes and listing, read with `backends`. With
/// `-x`, refused as crossing devices where the folder is on another file
/// system than `stay_on`, as one a disk was mounted on since is: what is
/// there now isn't read into the tree, which a scan of it all leaves out.
fn listing<B: Backend>(
    backends: &Backends<B>,
    path: &Path,
    stay_on: Option<u64>,
) -> io::Result<(tss_scan::RawEntry, tss_scan::EntryBatch)> {
    let (own, batch) = backends(path).and_then(|b| tss_scan::listing(&b, path))?;
    if stay_on.is_some_and(|d| own.other_file_system(d)) {
        return Err(io::Error::new(
            io::ErrorKind::CrossesDevices,
            "on another file system than the scanned folder's",
        ));
    }
    Ok((own, batch))
}

/// Starts scans of folders again, into the first scan's queue.
pub struct ScanRescanner<B: Backend> {
    /// The ids of the scan rescans belong to: a fresh scan of everything's
    /// once one has started.
    ids: Mutex<Arc<DirIds>>,
    send: queue::Sender,
    setup: ScanSetup<B>,
    /// The first scan and every rescan still running, for the user's focus.
    scans: Mutex<Vec<Arc<Scan<B>>>>,
    /// The rescan the next joins while it runs ([`Scan::add`]): a folder
    /// gaining a thousand new ones costs one scan's threads, not a
    /// thousand scans'.
    joining: Mutex<Option<Arc<Scan<B>>>>,
    /// The threads reading changed folders, once one has been asked for.
    listers: OnceLock<Option<Sender<ListRequest>>>,
    /// With `-x`, the device of the folder the tree is of, once asked for.
    top_device: OnceLock<Option<u64>>,
}

impl<B: Backend> ScanRescanner<B> {
    /// Rescans of the tree `first` scans, into its queue, `send`.
    pub fn after(first: &Arc<Scan<B>>, send: queue::Sender, setup: ScanSetup<B>) -> ScanRescanner<B> {
        ScanRescanner {
            ids: Mutex::new(first.ids()),
            send,
            setup,
            scans: Mutex::new(vec![Arc::clone(first)]),
            joining: Mutex::default(),
            listers: OnceLock::new(),
            top_device: OnceLock::new(),
        }
    }

    /// Rescans of a tree read back with nothing scanned: ids from `next`
    /// on, past every one the tree has.
    pub fn loaded(next: DirId, send: queue::Sender, setup: ScanSetup<B>) -> ScanRescanner<B> {
        ScanRescanner {
            ids: Mutex::new(Arc::new(DirIds::starting_at(next))),
            send,
            setup,
            scans: Mutex::default(),
            joining: Mutex::default(),
            listers: OnceLock::new(),
            top_device: OnceLock::new(),
        }
    }

    fn ids(&self) -> Arc<DirIds> {
        Arc::clone(&self.ids.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// With `-x`, the device every folder scanned or read again must be on:
    /// the one the folder the tree is of is on, which a scan of it all stays
    /// on. Read from the disk as it is now, once.
    fn stay_on(&self) -> Option<u64> {
        let s = &self.setup;
        if !s.options.one_file_system {
            return None;
        }
        *self
            .top_device
            .get_or_init(|| match (s.backends)(&s.path).and_then(|b| b.open_root(&s.path)) {
                Ok((_, top)) => Some(top.device),
                Err(e) => {
                    warn!("can't tell which disk the scanned folder is on, so -x keeps each folder scanned again to its own: {e}");
                    None
                }
            })
    }

    /// Keeps `scan` for the user's focus, with whichever others still run.
    fn keep(&self, scan: Arc<Scan<B>>) {
        let mut scans = self.scans.lock().unwrap_or_else(PoisonError::into_inner);
        scans.retain(|s| !s.is_done());
        scans.push(scan);
    }
}

impl<B> Rescanner for ScanRescanner<B>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    fn fresh(&self) -> DirId {
        self.ids().next()
    }

    fn start(&self, path: PathBuf, root: DirId) -> io::Result<()> {
        let s = &self.setup;
        let mut joining = self.joining.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(scan) = joining.as_ref()
            && scan.add((s.backends)(&path)?, path.clone(), root)
        {
            return Ok(());
        }
        let backend = (s.backends)(&path)?;
        let options = ScanOptions {
            stay_on: self.stay_on(),
            ..s.options.clone()
        };
        let scan = Arc::new(Scan::under(backend, path, options, self.ids(), root));
        tss_scan::start(Arc::clone(&scan), s.threads, s.stall, self.send.clone())?;
        *joining = Some(Arc::clone(&scan));
        self.keep(scan);
        Ok(())
    }

    fn focus(&self, dirs: &[DirId]) {
        let mut scans = self.scans.lock().unwrap_or_else(PoisonError::into_inner);
        scans.retain(|s| !s.is_done());
        for s in scans.iter() {
            s.focus(dirs);
        }
    }

    fn list(&self, path: PathBuf, done: Listed) {
        let send = self.listers.get_or_init(|| {
            let (send, take) = crossbeam_channel::unbounded::<ListRequest>();
            for i in 0..LISTERS {
                let (take, backends) = (take.clone(), Arc::clone(&self.setup.backends));
                let started = std::thread::Builder::new()
                    .name(format!("tss-list-{i}"))
                    .spawn(move || {
                        for (path, stay_on, done) in take {
                            done(listing(&backends, &path, stay_on));
                        }
                    });
                if let Err(e) = started {
                    warn!("can't start a thread to read changed folders: {e}");
                    return None;
                }
            }
            Some(send)
        });
        let stay_on = self.stay_on();
        let refused = match send {
            Some(s) => s.send((path, stay_on, done)).err().map(|e| e.0),
            None => Some((path, stay_on, done)),
        };
        // No thread to read it on: read here, rather than never.
        if let Some((path, stay_on, done)) = refused {
            done(listing(&self.setup.backends, &path, stay_on));
        }
    }

    fn everything(&self, estimate: Option<u64>) -> io::Result<Engine> {
        let s = &self.setup;
        let backend = (s.backends)(&s.path)?;
        let scan = Arc::new(Scan::new(backend, s.path.clone(), s.options.clone()));
        tss_scan::start(Arc::clone(&scan), s.threads, s.stall, self.send.clone())?;
        *self.ids.lock().unwrap_or_else(PoisonError::into_inner) = scan.ids();
        // A rescan under way takes its folders' ids from the tree before:
        // the next starts afresh, with the fresh scan's.
        *self.joining.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let mut engine = Engine::new(&s.root, Keep::Tree).with_limit(s.limit);
        // Straight to the engine: the queue's only reader is the thread
        // asking, which a blocking send into a full queue would hang.
        if let Some(bytes) = estimate {
            engine.apply(Message::Total {
                total: Total::Estimate { bytes, error: 0 },
            });
        }
        engine.give_batches_back(scan.batches());
        self.keep(scan);
        Ok(engine)
    }
}
