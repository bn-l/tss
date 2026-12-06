//! What the interface's tests share: a generated tree, scanned by the real
//! workers on the in-memory file system into the real engine, and able to
//! be scanned again.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tss_engine::{Engine, Keep};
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
    pub ids: Arc<DirIds>,
    pub sent: Arc<Mutex<Vec<Message>>>,
    /// Each focus asked for.
    pub focused: Arc<Mutex<Vec<Vec<DirId>>>>,
}

impl Rescanner for SimRescanner {
    fn fresh(&self) -> DirId {
        self.ids.next()
    }

    fn start(&self, path: PathBuf, root: DirId) -> std::io::Result<()> {
        // The tree's paths start with its root's name, `home`.
        let inside = path.strip_prefix("home").expect("a path in the scan");
        let entry = self
            .sim
            .find(tss_scan::names::to_bytes(inside.as_os_str()))
            .expect("a folder of the generated tree");
        let fs = MemFs::new(Arc::clone(&self.sim)).rooted_at(entry);
        let scan = Scan::under(fs, path, ScanOptions::default(), Arc::clone(&self.ids), root);
        let mut sent = self.sent.lock().expect("the messages");
        run_scan(&scan, 1, 1, |m| sent.push(m));
        Ok(())
    }

    fn focus(&self, dirs: &[DirId]) {
        self.focused.lock().expect("the focuses").push(dirs.to_vec());
    }

    fn list(&self, path: &std::path::Path) -> std::io::Result<(tss_scan::RawEntry, tss_scan::EntryBatch)> {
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
