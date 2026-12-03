//! Generated in-memory data and simulated activity for tss's demo mode.
//!
//! Nothing here reads or writes files. A seeded generator builds a home-like
//! tree with random names ([`blueprint`]); a simulated scan reveals it over time
//! ([`live`]); stand-in engines give the Smart and Duplicates tabs something to
//! show ([`smart`], [`dupes`]). [`Demo`] drives all of it from a clock.

pub mod blueprint;
pub mod dupes;
pub mod live;
pub mod rng;
pub mod smart;
mod words;

use tss_model::NodeId;
use tss_model::analysis::{DupeReport, SmartReport};

pub use blueprint::DEMO_NOW;
pub use live::DemoTree;

/// How the demo is shaped and how fast it moves.
#[derive(Clone, Copy, Debug)]
pub struct DemoConfig {
    pub seed: u64,
    pub entries: u64,
    /// Entries revealed per second by the simulated scan; 0 reveals everything at once.
    pub rate: f64,
    /// After the scan, change a file's size now and then, so tiles flash.
    pub live_changes: bool,
    /// Also lock the folders macOS keeps private without Full Disk Access,
    /// so the scan has many unreadable folders, as a real one would.
    pub private_folders: bool,
}

impl Default for DemoConfig {
    fn default() -> Self {
        DemoConfig {
            seed: 1,
            entries: 50_000,
            rate: 12_000.0,
            live_changes: true,
            private_folders: false,
        }
    }
}

/// The demo world: a tree, a simulated scan and live changes, on a clock.
#[derive(Debug)]
pub struct Demo {
    pub tree: DemoTree,
    cfg: DemoConfig,
    smart: smart::SmartIndex,
    rng: rng::Rng,
    carry: f64,
    clock: f64,
    scan_done_at: Option<f64>,
    next_change: f64,
}

impl Demo {
    pub fn new(cfg: DemoConfig) -> Demo {
        let mut bp = blueprint::generate(cfg.seed, cfg.entries);
        if cfg.private_folders {
            blueprint::lock_private_folders(&mut bp);
        }
        let smart = smart::SmartIndex::build(&bp);
        let mut tree = DemoTree::new(bp, cfg.seed);
        let mut scan_done_at = None;
        if cfg.rate <= 0.0 {
            tree.reveal_all();
            scan_done_at = Some(-dupes::HASH_SECONDS);
        }
        Demo {
            tree,
            cfg,
            smart,
            rng: rng::Rng::new(cfg.seed ^ 0xC4A7),
            carry: 0.0,
            clock: 0.0,
            scan_done_at,
            next_change: 2.0,
        }
    }

    pub fn config(&self) -> DemoConfig {
        self.cfg
    }

    /// Seconds of simulated time so far.
    pub fn clock(&self) -> f64 {
        self.clock
    }

    pub fn scanning(&self) -> bool {
        !self.tree.scan_done()
    }

    /// Entries per second the scan is running at, for the status bar.
    pub fn rate(&self) -> f64 {
        if self.scanning() { self.cfg.rate } else { 0.0 }
    }

    /// Moves the world forward by `dt` seconds. Returns true if the tree changed.
    pub fn advance(&mut self, dt: f64) -> bool {
        self.clock += dt;
        let before = self.tree_version();
        if self.scanning() {
            self.carry += self.cfg.rate * dt;
            let n = self.carry.floor() as usize;
            self.carry -= n as f64;
            if n > 0 {
                self.tree.reveal(n);
            }
            if self.tree.scan_done() {
                self.scan_done_at = Some(self.clock);
                self.next_change = self.clock + 3.0;
            }
        } else if self.cfg.live_changes && self.clock >= self.next_change {
            self.next_change = self.clock + 0.6 + self.rng.f64() * 1.8;
            if let Some(f) = self.tree.random_file(&mut self.rng) {
                use tss_model::TreeRead;
                let factor = 0.4 + self.rng.f64() * 2.2;
                let size = ((self.tree.apparent(f).max(4096) as f64) * factor) as u64;
                self.tree.resize(f, size);
            }
        }
        self.tree_version() != before
    }

    fn tree_version(&self) -> u64 {
        use tss_model::TreeRead;
        self.tree.version()
    }

    pub fn smart(&self) -> SmartReport {
        self.smart.report(&self.tree)
    }

    /// Duplicates as found so far. Hashing starts when the scan has finished.
    pub fn dupes(&self) -> DupeReport {
        let elapsed = self.scan_done_at.map(|t| self.clock - t);
        dupes::report(&self.tree, &self.tree.blueprint().dupes, elapsed)
    }

    /// True while the duplicate search is still running.
    pub fn hashing(&self) -> bool {
        match self.scan_done_at {
            None => false,
            Some(t) => self.clock - t < dupes::HASH_SECONDS,
        }
    }

    /// Deletes a node from the demo tree, in memory only.
    pub fn delete(&mut self, id: NodeId) {
        self.tree.delete(id);
    }
}
