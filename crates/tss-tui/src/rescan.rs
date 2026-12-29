//! The rescanner tss uses ([`ScanRescanner`]): it starts scans of folders
//! again for the interface (plan, section 8.7), with the first scan's
//! settings, its ids, and into its queue, on whatever backend the first
//! scan read with: the disk, or the in-memory tree of demo mode and the
//! benchmarks. One started while another runs joins it, sharing its
//! threads. They are started on a thread of the rescanner's own, never the
//! interface's.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use tracing::warn;
use tss_ingest::{Engine, Keep};
use tss_scan::{Backend, DirId, DirIds, DirStatus, Held, Message, Operation, Scan, ScanOptions, Total, queue};

use crate::app::{Listed, Rescanner};

/// The backend a rescan of a path reads with, on whichever thread reads.
pub type Backends<B> = Arc<dyn Fn(&Path) -> io::Result<B> + Send + Sync>;

/// Threads reading changed folders' listings: a folder on a hung mount
/// holds one up, and the others go on.
const LISTERS: usize = 4;

/// How long the thread starting scans waits for another folder before it
/// lets the scan the last one joined end: the interface asks for a
/// thousand, one after another, slower than they are read.
const MORE_WITHIN: Duration = Duration::from_millis(20);

/// A folder to read, and who to give its listing to.
type ListRequest = (PathBuf, Listed);

/// A folder to scan, the id its root is given, and the ids that one is of.
struct Asked {
    path: PathBuf,
    root: DirId,
    ids: Arc<DirIds>,
}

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
    shared: Arc<Shared<B>>,
    /// To the thread starting scans, once a folder has been asked for.
    starter: Mutex<Option<Sender<Asked>>>,
    /// The threads reading changed folders, once one has been asked for.
    listers: OnceLock<Option<Sender<ListRequest>>>,
}

/// What the rescanner's threads share with it.
struct Shared<B: Backend> {
    send: queue::Sender,
    setup: ScanSetup<B>,
    /// The first scan and every rescan still running, for the user's focus.
    scans: Mutex<Vec<Arc<Scan<B>>>>,
    /// With `-x`, the device of the folder the tree is of, once asked for.
    top_device: OnceLock<Option<u64>>,
}

impl<B: Backend> Shared<B> {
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

/// Starts the scans asked for, on a thread of its own: a scan's threads can
/// take a busy machine a tenth of a second to start, and a thousand folders
/// at once would hold the interface up for all of it.
struct Starter<B: Backend> {
    shared: Arc<Shared<B>>,
    /// The scan the next folder joins while it runs ([`Scan::add`]): a
    /// folder gaining a thousand new ones costs one scan's threads, not a
    /// thousand scans'.
    scan: Option<Arc<Scan<B>>>,
    /// Keeps it running while more are to come, else each may find the one
    /// before read, its scan done, and start one of its own.
    held: Option<Held<B>>,
}

impl<B> Starter<B>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    fn new(shared: Arc<Shared<B>>) -> Starter<B> {
        Starter {
            shared,
            scan: None,
            held: None,
        }
    }

    /// Starts each folder `asked` for, until the rescanner is gone.
    fn run(mut self, asked: &Receiver<Asked>) {
        while let Ok(first) = asked.recv() {
            let mut next = Some(first);
            while let Some(folder) = next {
                self.start(folder);
                next = asked.recv_timeout(MORE_WITHIN).ok();
            }
            self.held = None;
        }
    }

    /// Has `asked` scanned. If it can't be, it is closed as unreadable, or
    /// gone: the tree would wait for it forever.
    fn start(&mut self, asked: Asked) {
        let root = asked.root;
        if let Err(e) = self.join_or_begin(asked) {
            warn!("can't scan a folder: {e}");
            // Refused only once the interface is gone.
            let _ = self.shared.send.send(Message::Close {
                dir: root,
                status: DirStatus::Unreadable {
                    error: tss_os::errno::code(&e),
                    operation: Operation::Open,
                },
            });
        }
    }

    fn join_or_begin(&mut self, Asked { path, root, ids }: Asked) -> io::Result<()> {
        let s = &self.shared.setup;
        let mut backend = (s.backends)(&path)?;
        // One begun before a fresh scan of everything numbers its folders as
        // the tree before did: a folder of the tree after can't join it.
        if let Some(scan) = self.scan.as_ref().filter(|scan| Arc::ptr_eq(&scan.ids(), &ids)) {
            if self.held.is_none() {
                self.held = scan.hold();
            }
            match scan.add(backend, path.clone(), root) {
                Ok(()) => return Ok(()),
                Err(refused) => backend = refused,
            }
        }
        let options = ScanOptions {
            stay_on: self.shared.stay_on(),
            ..s.options.clone()
        };
        let scan = Arc::new(Scan::under(backend, path, options, ids, root));
        // Before its threads start, which may read the folder at once.
        let held = scan.hold();
        tss_scan::start(Arc::clone(&scan), s.threads, s.stall, self.shared.send.clone())?;
        self.held = held;
        self.scan = Some(Arc::clone(&scan));
        self.shared.keep(scan);
        Ok(())
    }
}

impl<B: Backend> ScanRescanner<B> {
    /// Rescans of the tree `first` scans, into its queue, `send`.
    pub fn after(first: &Arc<Scan<B>>, send: queue::Sender, setup: ScanSetup<B>) -> ScanRescanner<B> {
        ScanRescanner::new(first.ids(), vec![Arc::clone(first)], send, setup)
    }

    /// Rescans of a tree read back with nothing scanned: ids from `next`
    /// on, past every one the tree has.
    pub fn loaded(next: DirId, send: queue::Sender, setup: ScanSetup<B>) -> ScanRescanner<B> {
        ScanRescanner::new(Arc::new(DirIds::starting_at(next)), Vec::new(), send, setup)
    }

    fn new(ids: Arc<DirIds>, scans: Vec<Arc<Scan<B>>>, send: queue::Sender, setup: ScanSetup<B>) -> ScanRescanner<B> {
        ScanRescanner {
            ids: Mutex::new(ids),
            shared: Arc::new(Shared {
                send,
                setup,
                scans: Mutex::new(scans),
                top_device: OnceLock::new(),
            }),
            starter: Mutex::default(),
            listers: OnceLock::new(),
        }
    }

    fn ids(&self) -> Arc<DirIds> {
        Arc::clone(&self.ids.lock().unwrap_or_else(PoisonError::into_inner))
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
        let ids = self.ids();
        let mut starter = self.starter.lock().unwrap_or_else(PoisonError::into_inner);
        let send = match &*starter {
            Some(send) => send,
            None => {
                let (send, asked) = crossbeam_channel::unbounded();
                let run = Starter::new(Arc::clone(&self.shared));
                std::thread::Builder::new()
                    .name("tss-rescan".into())
                    .spawn(move || run.run(&asked))?;
                &*starter.insert(send)
            }
        };
        send.send(Asked { path, root, ids })
            .map_err(|_| io::Error::other("the thread that starts scans has ended"))
    }

    fn focus(&self, dirs: &[DirId]) {
        let mut scans = self.shared.scans.lock().unwrap_or_else(PoisonError::into_inner);
        scans.retain(|s| !s.is_done());
        for s in scans.iter() {
            s.focus(dirs);
        }
    }

    fn list(&self, path: PathBuf, done: Listed) {
        let send = self.listers.get_or_init(|| {
            let (send, take) = crossbeam_channel::unbounded::<ListRequest>();
            for i in 0..LISTERS {
                let (take, shared) = (take.clone(), Arc::clone(&self.shared));
                let started = std::thread::Builder::new()
                    .name(format!("tss-list-{i}"))
                    .spawn(move || {
                        for (path, done) in take {
                            done(listing(&shared.setup.backends, &path, shared.stay_on()));
                        }
                    });
                if let Err(e) = started {
                    warn!("can't start a thread to read changed folders: {e}");
                    return None;
                }
            }
            Some(send)
        });
        let refused = match send {
            Some(s) => s.send((path, done)).err().map(|e| e.0),
            None => Some((path, done)),
        };
        // No thread to read it on: read here, rather than never.
        if let Some((path, done)) = refused {
            done(listing(&self.shared.setup.backends, &path, self.shared.stay_on()));
        }
    }

    fn everything(&self, estimate: Option<u64>) -> io::Result<Engine> {
        let s = &self.shared.setup;
        let backend = (s.backends)(&s.path)?;
        let scan = Arc::new(Scan::new(backend, s.path.clone(), s.options.clone()));
        tss_scan::start(Arc::clone(&scan), s.threads, s.stall, self.shared.send.clone())?;
        // Rescans from here on number their folders as the fresh scan does.
        *self.ids.lock().unwrap_or_else(PoisonError::into_inner) = scan.ids();
        let mut engine = Engine::new(&s.root, Keep::Tree).with_limit(s.limit);
        // Straight to the engine: the queue's only reader is the thread
        // asking, which a blocking send into a full queue would hang.
        if let Some(bytes) = estimate {
            engine.apply(Message::Total {
                total: Total::Estimate { bytes, error: 0 },
            });
        }
        engine.give_batches_back(scan.batches());
        self.shared.keep(scan);
        Ok(engine)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use tss_fakefs::memfs::MemFs;
    use tss_fakefs::{EntryId, Kind, Shape, Tree};

    use super::*;

    /// A generated tree and its folders that can be read, `most` of them.
    fn folders(most: usize) -> (Arc<Tree>, Vec<EntryId>) {
        let sim = Arc::new(tss_fakefs::generate(&Shape::new(3, 2_000)));
        let folders = sim
            .ids()
            .filter(|&id| id != EntryId::ROOT)
            .filter(|&id| matches!(&sim.entry(id).kind, Kind::Dir(d) if !d.unreadable))
            .take(most)
            .collect();
        (sim, folders)
    }

    /// What scans of `sim`'s `folders` read with, each named by its place,
    /// once `before` has let it.
    fn setup(
        sim: &Arc<Tree>,
        folders: &[EntryId],
        before: impl Fn(usize) -> io::Result<()> + Send + Sync + 'static,
    ) -> ScanSetup<MemFs> {
        let (fs, folders) = (MemFs::new(Arc::clone(sim)), folders.to_vec());
        ScanSetup {
            options: ScanOptions::default(),
            threads: 2,
            stall: Duration::from_secs(10),
            backends: Arc::new(move |path: &Path| {
                let i: usize = path.to_str().and_then(|p| p.parse().ok()).expect("its place");
                before(i)?;
                Ok(fs.clone().rooted_at(folders[i]))
            }),
            path: PathBuf::from("home"),
            root: b"home".to_vec(),
            limit: None,
        }
    }

    /// How each of `roots` was closed, in their order, once all are.
    fn closes(receive: &queue::Receiver, roots: &[DirId]) -> Vec<DirStatus> {
        let mut closed = std::collections::HashMap::new();
        let mut some = Vec::new();
        let began = Instant::now();
        while !roots.iter().all(|r| closed.contains_key(r)) {
            assert!(began.elapsed() < Duration::from_secs(20), "a folder was never closed");
            let _ = receive.take(&mut some, Duration::from_millis(10));
            for m in some.drain(..) {
                if let Message::Close { dir, status } = m {
                    assert!(closed.insert(dir, status).is_none(), "{dir:?} closed twice");
                }
            }
        }
        roots.iter().map(|r| closed[r]).collect()
    }

    #[test]
    fn many_folders_started_one_after_another_are_read_by_one_scan_however_soon_each_is_done() {
        // Arrange
        let (sim, folders) = folders(20);
        let (send, receive) = queue::bounded(1 << 20);
        let rescanner = ScanRescanner::loaded(DirId(1_000_000), send, setup(&sim, &folders, |_| Ok(())));
        let mut starter = Starter::new(Arc::clone(&rescanner.shared));

        // Act: each started once the one before has long been read.
        let mut used: Vec<Arc<Scan<MemFs>>> = Vec::new();
        let mut roots = Vec::new();
        for i in 0..folders.len() {
            let root = rescanner.fresh();
            starter.start(Asked {
                path: PathBuf::from(i.to_string()),
                root,
                ids: rescanner.ids(),
            });
            roots.push(root);
            let scan = starter.scan.clone().expect("a scan");
            if !used.iter().any(|s| Arc::ptr_eq(s, &scan)) {
                used.push(scan);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let done_before = used[0].is_done();
        starter.held = None;
        let status = closes(&receive, &roots);
        let began = Instant::now();
        while !used[0].is_done() && began.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(1));
        }

        // Assert: one scan, which ended once let go, each folder read.
        assert_eq!(used.len(), 1, "scans started");
        assert!(!done_before, "the scan ended with more to come");
        assert!(used[0].is_done(), "the scan never ended");
        assert_eq!(status, vec![DirStatus::Listed; folders.len()]);
    }

    #[test]
    fn each_folder_scanned_again_is_opened_once_whether_it_starts_a_scan_or_joins_one() {
        // Arrange
        let (sim, folders) = folders(3);
        let opened = Arc::new(Mutex::new(Vec::new()));
        let before = {
            let opened = Arc::clone(&opened);
            move |i| {
                opened.lock().expect("no panic").push(i);
                Ok(())
            }
        };
        let (send, receive) = queue::bounded(1 << 20);
        let rescanner = ScanRescanner::loaded(DirId(1_000_000), send, setup(&sim, &folders, before));

        // Act
        let roots: Vec<DirId> = (0..folders.len())
            .map(|i| {
                let root = rescanner.fresh();
                rescanner.start(PathBuf::from(i.to_string()), root).expect("asked");
                root
            })
            .collect();
        closes(&receive, &roots);

        // Assert
        assert_eq!(*opened.lock().expect("no panic"), [0, 1, 2]);
    }

    #[test]
    fn asking_for_folders_waits_for_nothing_however_long_starting_them_takes() {
        // Arrange: a machine on which the first scan starts only once it is
        // let, or 10 s have passed.
        let (sim, folders) = folders(20);
        let (let_go, held) = crossbeam_channel::bounded::<()>(0);
        let wait = move |i| {
            if i == 0 {
                let _ = held.recv_timeout(Duration::from_secs(10));
            }
            Ok(())
        };
        let (send, receive) = queue::bounded(1 << 20);
        let rescanner = ScanRescanner::loaded(DirId(1_000_000), send, setup(&sim, &folders, wait));

        // Act
        let began = Instant::now();
        let roots: Vec<DirId> = (0..folders.len())
            .map(|i| {
                let root = rescanner.fresh();
                rescanner.start(PathBuf::from(i.to_string()), root).expect("asked");
                root
            })
            .collect();
        let took = began.elapsed();
        drop(let_go);

        // Assert: asked for before any was started, and all read once let.
        assert!(took < Duration::from_secs(5), "asking took {took:?}");
        assert_eq!(closes(&receive, &roots), vec![DirStatus::Listed; folders.len()]);
    }

    #[test]
    fn a_folder_that_cant_be_scanned_is_closed_with_why_and_those_after_it_are_read() {
        // Arrange: of four folders, one isn't let in, and one has gone.
        let (sim, folders) = folders(4);
        let (send, receive) = queue::bounded(1 << 20);
        let refuse = |i| match i {
            1 => Err(io::Error::from_raw_os_error(tss_os::errno::ACCESS)),
            2 => Err(io::ErrorKind::NotFound.into()),
            _ => Ok(()),
        };
        let rescanner = ScanRescanner::loaded(DirId(1_000_000), send, setup(&sim, &folders, refuse));

        // Act
        let roots: Vec<DirId> = (0..folders.len())
            .map(|i| {
                let root = rescanner.fresh();
                rescanner.start(PathBuf::from(i.to_string()), root).expect("asked");
                root
            })
            .collect();

        // Assert
        let unreadable = |error| DirStatus::Unreadable {
            error,
            operation: Operation::Open,
        };
        assert_eq!(
            closes(&receive, &roots),
            [
                DirStatus::Listed,
                unreadable(tss_os::errno::ACCESS),
                unreadable(tss_os::errno::NOT_FOUND),
                DirStatus::Listed,
            ]
        );
    }

    #[test]
    fn a_folder_numbered_as_a_fresh_scan_does_never_joins_a_scan_from_before_it() {
        // Arrange: a scan under way, kept going, that numbers as before.
        let (sim, folders) = folders(2);
        let (send, receive) = queue::bounded(1 << 20);
        let rescanner = ScanRescanner::loaded(DirId(1_000_000), send, setup(&sim, &folders, |_| Ok(())));
        let mut starter = Starter::new(Arc::clone(&rescanner.shared));
        let (before, after) = (rescanner.ids(), Arc::new(DirIds::starting_at(DirId(5_000_000))));
        let ask = |i: usize, ids: &Arc<DirIds>| Asked {
            path: PathBuf::from(i.to_string()),
            root: ids.next(),
            ids: Arc::clone(ids),
        };
        let (first, second) = (ask(0, &before), ask(1, &after));
        let roots = [first.root, second.root];

        // Act
        starter.start(first);
        let old = starter.scan.clone().expect("a scan");
        starter.start(second);
        let new = starter.scan.clone().expect("a scan");
        let status = closes(&receive, &roots);

        // Assert: a scan of its own, by its own numbers; the old one let go.
        assert!(!Arc::ptr_eq(&old, &new), "it joined the scan from before");
        assert!(Arc::ptr_eq(&new.ids(), &after));
        assert_eq!(status, [DirStatus::Listed; 2]);
    }
}
