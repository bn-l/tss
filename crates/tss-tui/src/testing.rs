//! What the interface's tests share: a generated tree, scanned by the real
//! workers on the in-memory file system into the real engine, and able to
//! be scanned again.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tss_engine::{Engine, Keep};
use tss_scan::portable::Portable;
use tss_scan::{DirId, DirIds, Message, Scan, ScanOptions};
use tss_sim::memfs::MemFs;
use tss_sim::{Shape, Tree, run_scan};

use crate::app::Rescanner;

/// An engine holding the whole scan of the tree generated from `seed`,
/// about `entries` entries.
pub fn scanned(seed: u64, entries: u64) -> Engine {
    scan(seed, entries).0
}

/// The same, with the generated tree and the scan's ids, for rescans.
pub fn scan(seed: u64, entries: u64) -> (Engine, Arc<Tree>, Arc<DirIds>) {
    let sim = Arc::new(tss_sim::generate(&Shape::new(seed, entries)));
    let scan = Scan::new(MemFs::new(Arc::clone(&sim)), PathBuf::from("/"), ScanOptions::default());
    let mut engine = Engine::new(b"home", Keep::Tree);
    run_scan(&scan, 2, seed, |m| engine.apply(m));
    assert!(engine.is_finished(), "the scan ended");
    (engine, sim, scan.ids())
}

/// Scans folders of the generated tree again, on the spot, keeping their
/// messages for the test to apply as the loop would.
pub struct SimRescanner {
    pub sim: Arc<Tree>,
    /// The ids of the scan rescans belong to: a fresh scan of everything's
    /// once one has started.
    pub ids: Mutex<Arc<DirIds>>,
    pub sent: Arc<Mutex<Vec<Message>>>,
    /// Each focus asked for.
    pub focused: Arc<Mutex<Vec<Vec<DirId>>>>,
}

impl SimRescanner {
    fn ids(&self) -> Arc<DirIds> {
        Arc::clone(&self.ids.lock().expect("the ids"))
    }

    /// Folder `path`'s own attributes and its listing.
    pub fn listing(&self, path: &std::path::Path) -> crate::app::Listing {
        let inside = path
            .strip_prefix("home")
            .map_err(|_| std::io::Error::other("not in the scan"))?;
        let entry = self
            .sim
            .find(tss_scan::names::to_bytes(inside.as_os_str()))
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
        tss_scan::listing(&MemFs::new(Arc::clone(&self.sim)).rooted_at(entry), path)
    }
}

impl Rescanner for SimRescanner {
    fn fresh(&self) -> DirId {
        self.ids().next()
    }

    fn everything(&self, _estimate: Option<u64>) -> std::io::Result<Engine> {
        // Scanned to its end on the spot: the loop then finds it finished.
        let scan = Scan::new(
            MemFs::new(Arc::clone(&self.sim)),
            PathBuf::from("/"),
            ScanOptions::default(),
        );
        let mut engine = Engine::new(b"home", Keep::Tree);
        run_scan(&scan, 2, 1, |m| engine.apply(m));
        *self.ids.lock().expect("the ids") = scan.ids();
        Ok(engine)
    }

    fn start(&self, path: PathBuf, root: DirId) -> std::io::Result<()> {
        // The tree's paths start with its root's name, `home`.
        let inside = path.strip_prefix("home").expect("a path in the scan");
        let entry = self
            .sim
            .find(tss_scan::names::to_bytes(inside.as_os_str()))
            .expect("a folder of the generated tree");
        let fs = MemFs::new(Arc::clone(&self.sim)).rooted_at(entry);
        let scan = Scan::under(fs, path, ScanOptions::default(), self.ids(), root);
        let mut sent = self.sent.lock().expect("the messages");
        run_scan(&scan, 1, 1, |m| sent.push(m));
        Ok(())
    }

    fn focus(&self, dirs: &[DirId]) {
        self.focused.lock().expect("the focuses").push(dirs.to_vec());
    }

    /// Read on the spot, on the caller's thread: the listing is in the
    /// interface's hands at its next look.
    fn list(&self, path: PathBuf, done: crate::app::Listed) {
        done(self.listing(&path));
    }
}

/// An engine holding a scan of the real folder `root`, read with the
/// portable backend, and the scan's ids, for rescans.
pub fn on_disk(root: &std::path::Path) -> (Engine, Arc<DirIds>) {
    let scan = Scan::new(Portable, root.to_owned(), ScanOptions::default());
    let mut engine = Engine::new(&tss_scan::names::to_bytes(root.as_os_str()), Keep::Tree);
    run_scan(&scan, 1, 1, |m| engine.apply(m));
    assert!(engine.is_finished(), "the scan ended");
    (engine, scan.ids())
}

/// Scans folders of a real folder again, on the spot, with the portable
/// backend, keeping their messages for the test to apply as the loop
/// would.
pub struct DiskRescanner {
    pub root: PathBuf,
    pub ids: Mutex<Arc<DirIds>>,
    pub sent: Arc<Mutex<Vec<Message>>>,
}

impl DiskRescanner {
    fn ids(&self) -> Arc<DirIds> {
        Arc::clone(&self.ids.lock().expect("the ids"))
    }
}

impl Rescanner for DiskRescanner {
    fn fresh(&self) -> DirId {
        self.ids().next()
    }

    fn start(&self, path: PathBuf, root: DirId) -> std::io::Result<()> {
        let scan = Scan::under(Portable, path, ScanOptions::default(), self.ids(), root);
        let mut sent = self.sent.lock().expect("the messages");
        run_scan(&scan, 1, 1, |m| sent.push(m));
        Ok(())
    }

    fn focus(&self, _: &[DirId]) {}

    fn list(&self, path: PathBuf, done: crate::app::Listed) {
        done(tss_scan::listing(&Portable, &path));
    }

    fn everything(&self, _estimate: Option<u64>) -> std::io::Result<Engine> {
        let (engine, ids) = on_disk(&self.root);
        *self.ids.lock().expect("the ids") = ids;
        Ok(engine)
    }
}
