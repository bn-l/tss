//! The deterministic simulator (plan, section 12.1).
//!
//! The real workers, watchdog and engine run on one thread, on a generated
//! in-memory file system with faults planted in it. A seed decides
//! everything: the tree, the faults, how many workers, the order their steps
//! and the engine's slices run in, and which calls get stuck, on a virtual
//! clock. After every engine slice the tree is checked against a shadow
//! record of the messages applied so far; at the end, every folder's totals
//! are checked against ones worked out from the generated tree itself.
//!
//! `TSS_SIM_SEEDS=N` runs seeds 0 to N-1 (300 by default; `just check` runs
//! 5,000), and `TSS_SIM_SEED=N` runs just seed N, to replay a failure.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tss_fakefs::memfs::{Fault, Faults, MemDir, MemFs, MemListing};
use tss_fakefs::{EntryId, Kind, Rng, Shape, Tree as SimTree};
use tss_ingest::{Engine, Keep, Kept};
use tss_scan::{
    Backend, Child, DirId, DirStatus, EntryBatch, Message, RawEntry, Scan, ScanOptions, Slot, Step, Watchdog, Worker,
};
use tss_tree::{DirFlags, Tree};

/// How often the watchdog looks, on the virtual clock.
const TICK: Duration = Duration::from_millis(250);
/// The stall timeout, tss's default.
const TIMEOUT: Duration = Duration::from_secs(10);
/// How long one worker step takes on the virtual clock.
const STEP: Duration = Duration::from_millis(1);

/// The virtual clock, and the watchdog that reads it.
struct Clock {
    now: Duration,
    next_tick: Duration,
    dog: Watchdog,
    slots: Vec<Arc<Slot>>,
    /// The watchdog's messages, waiting to join the queue.
    out: Vec<Message>,
}

impl Clock {
    /// Moves the clock on by `by`, letting the watchdog look at each tick
    /// passed.
    fn advance(&mut self, by: Duration) {
        let end = self.now + by;
        while self.next_tick <= end {
            self.now = self.next_tick;
            let found = self.dog.check(&self.slots, self.now);
            self.out.extend(found);
            self.next_tick += TICK;
        }
        self.now = end;
    }
}

/// [`MemFs`] on the virtual clock: opening a folder listed in `stuck` takes
/// that long, and the watchdog looks while the call is still running.
struct SimFs {
    fs: MemFs,
    stuck: HashMap<EntryId, Duration>,
    clock: Arc<Mutex<Clock>>,
}

impl Backend for SimFs {
    type Dir = MemDir;
    type Listing = MemListing;

    fn open_root(&self, path: &Path) -> io::Result<(MemDir, RawEntry)> {
        self.fs.open_root(path)
    }

    fn open_child(&self, parent: &MemDir, child: Child<'_>) -> io::Result<MemDir> {
        let tree = self.fs.tree();
        let entry = tree
            .children(parent.0)
            .iter()
            .find(|&&c| &*tree.entry(c).name == child.name);
        if let Some(d) = entry.and_then(|c| self.stuck.get(c)) {
            self.clock.lock().expect("one thread").advance(*d);
        }
        self.fs.open_child(parent, child)
    }

    fn list(&self, dir: &MemDir) -> io::Result<MemListing> {
        self.fs.list(dir)
    }

    fn follow(&self, dir: &MemDir, name: &[u8]) -> io::Result<RawEntry> {
        self.fs.follow(dir, name)
    }

    fn read_batch(&self, dir: &MemDir, listing: &mut MemListing, out: &mut EntryBatch) -> io::Result<bool> {
        self.fs.read_batch(dir, listing, out)
    }

    fn stat_batch(&self, dir: &MemDir, batch: &mut EntryBatch) -> io::Result<()> {
        self.fs.stat_batch(dir, batch)
    }
}

/// What one seed sets up.
struct Setup {
    sim: Arc<SimTree>,
    faults: HashMap<EntryId, Fault>,
    mounted: Option<EntryId>,
    one_file_system: bool,
    stuck: HashMap<EntryId, Duration>,
    workers: usize,
    keep: Keep,
    /// The file system lists names before their sizes, as Linux does, so
    /// wide folders are stat'ed in blocks by several workers.
    names_first: bool,
    /// A memory limit far under what the tree takes, so finished folders
    /// are folded as the scan goes (plan, section 5.6).
    limit: Option<u64>,
}

impl Setup {
    fn new(seed: u64, rng: &mut Rng) -> Setup {
        let names_first = rng.chance(0.5);
        // Wide enough, often, that its blocks go to other workers.
        let wide = (names_first && rng.chance(0.5)).then(|| rng.range(1_000, 5_000));
        let entries = rng.range(1_000, 4_000);
        let shape = Shape {
            wide,
            ..Shape::new(seed, entries)
        };
        let sim = Arc::new(tss_fakefs::generate(&shape));
        let dirs: Vec<EntryId> = sim
            .ids()
            .filter(|&id| id != EntryId::ROOT && matches!(sim.entry(id).kind, Kind::Dir(_)))
            .collect();
        let files: Vec<EntryId> = sim
            .ids()
            .filter(|&id| !matches!(sim.entry(id).kind, Kind::Dir(_)))
            .collect();
        let mut faults = HashMap::new();
        for _ in 0..rng.range(0, 5) {
            let d = *rng.pick(&dirs);
            let fault = match rng.range(0, 4) {
                0 => Fault::DenyOpen,
                1 => Fault::FailAfter(rng.range(0, sim.children(d).len() as u64 + 1) as usize),
                2 => Fault::PanicOnOpen,
                _ => Fault::Vanish,
            };
            faults.insert(d, fault);
        }
        for _ in 0..rng.range(0, 4) {
            faults.insert(*rng.pick(&files), Fault::Vanish);
        }
        let mounted = rng.chance(0.4).then(|| *rng.pick(&dirs));
        let mut stuck = HashMap::new();
        for _ in 0..rng.range(0, 3) {
            // Well under the timeout, or well over it, so whether it is
            // reported doesn't hang on where the ticks fall.
            let d = if rng.chance(0.5) {
                Duration::from_millis(rng.range(0, 4_000))
            } else {
                Duration::from_millis(rng.range(25_000, 120_000))
            };
            stuck.insert(*rng.pick(&dirs), d);
        }
        Setup {
            sim,
            faults,
            mounted,
            one_file_system: mounted.is_some() && rng.chance(0.6),
            stuck,
            workers: rng.range(1, 7) as usize,
            keep: if rng.chance(0.25) { Keep::Totals } else { Keep::Tree },
            names_first,
            // About 50 bytes an entry, at most, as it is kept: well under.
            limit: rng.chance(0.3).then(|| rng.range(entries * 5, entries * 25)),
        }
    }

    /// The setup, for a failure's message.
    fn describe(&self) -> String {
        let path = |id: &EntryId| self.sim.path(*id).escape_ascii().to_string();
        let faults: Vec<String> = self
            .faults
            .iter()
            .map(|(id, f)| format!("{f:?} on {}", path(id)))
            .collect();
        let stuck: Vec<String> = self
            .stuck
            .iter()
            .map(|(id, d)| format!("{} for {d:?}", path(id)))
            .collect();
        format!(
            "{} workers, keeping {:?}, names first: {}, memory limit: {:?}; faults: [{}]; mounted: {:?}, -x: {}; stuck: [{}]",
            self.workers,
            self.keep,
            self.names_first,
            self.limit,
            faults.join(", "),
            self.mounted.as_ref().map(path),
            self.one_file_system,
            stuck.join(", ")
        )
    }

    fn fs(&self) -> MemFs {
        let mut faults = Faults::default();
        for (&id, &f) in &self.faults {
            faults.set(id, f);
        }
        let mut fs = MemFs::with_faults(Arc::clone(&self.sim), faults);
        if self.names_first {
            fs = fs.names_first();
        }
        match self.mounted {
            Some(m) => fs.mount(m),
            None => fs,
        }
    }

    /// Whether a scan opens folder `id` and reads inside it.
    fn entered(&self, id: EntryId) -> bool {
        let readable = !matches!(&self.sim.entry(id).kind, Kind::Dir(d) if d.unreadable);
        let refused = matches!(self.faults.get(&id), Some(Fault::DenyOpen | Fault::PanicOnOpen));
        let stopped = self.one_file_system && self.mounted == Some(id);
        readable && !refused && !stopped
    }

    /// The children of folder `id` a scan lists.
    fn listed(&self, id: EntryId) -> &[EntryId] {
        let all = self.sim.children(id);
        match self.faults.get(&id) {
            Some(Fault::FailAfter(k)) => &all[..(*k).min(all.len())],
            _ => all,
        }
    }

    /// Totals for folder `id` worked out from the generated tree: what a
    /// scan with these faults must find below it, each file with several
    /// names once.
    fn reference(&self, id: EntryId) -> (u64, u64, u64) {
        let (mut allocated, mut apparent, mut items) = (0u64, 0u64, 0u64);
        let mut counted = HashSet::new();
        let mut stack = vec![id];
        while let Some(d) = stack.pop() {
            if !self.entered(d) {
                continue;
            }
            for &c in self.listed(d) {
                if self.faults.get(&c) == Some(&Fault::Vanish) {
                    continue;
                }
                items += 1;
                match &self.sim.entry(c).kind {
                    Kind::Dir(_) => stack.push(c),
                    Kind::File(_) | Kind::HardLink(_) => {
                        let inode = match self.sim.entry(c).kind {
                            Kind::HardLink(to) => to,
                            _ => c,
                        };
                        let f = self.sim.file(inode).expect("a file");
                        if f.links == 1 || counted.insert(inode) {
                            allocated += f.allocated();
                            apparent += f.size;
                        }
                    }
                    Kind::Symlink(t) => apparent += t.len() as u64,
                }
            }
        }
        (allocated, apparent, items)
    }
}

/// A record of the messages applied so far, kept apart from the tree, to
/// check the tree against.
#[derive(Default)]
struct Shadow {
    parent: HashMap<DirId, DirId>,
    children: HashMap<DirId, Vec<DirId>>,
    entries: HashMap<DirId, Vec<RawEntry>>,
    closed: HashMap<DirId, DirStatus>,
    /// Each folder's entry in the generated tree.
    sim: HashMap<DirId, EntryId>,
}

impl Shadow {
    fn apply(&mut self, sim: &SimTree, m: &Message) {
        match m {
            Message::Chunk { dir, batch, subdirs } => {
                let entries = self.entries.entry(*dir).or_default();
                entries.extend(batch.iter().filter(|(_, e)| !e.vanished()).map(|(_, e)| *e));
                let at = self.sim[dir];
                for ((name, _), &id) in batch.dirs().zip(subdirs) {
                    self.parent.insert(id, *dir);
                    self.children.entry(*dir).or_default().push(id);
                    let child = sim.children(at).iter().find(|&&c| &*sim.entry(c).name == name);
                    self.sim.insert(id, *child.expect("a generated name"));
                }
            }
            Message::Close { dir, status } => {
                assert!(self.closed.insert(*dir, *status).is_none(), "{dir:?} closed twice");
            }
            Message::Root { .. } | Message::Stalled { .. } | Message::Resumed { .. } | Message::Total { .. } => {}
        }
    }

    /// Each folder's totals from the entries applied below it: allocated,
    /// apparent, items, each file with several names once.
    fn totals(&self) -> HashMap<DirId, (u64, u64, u64)> {
        type Links = HashMap<(u64, u64), (u64, u64)>;
        fn walk(s: &Shadow, d: DirId, out: &mut HashMap<DirId, (u64, u64, u64)>) -> ((u64, u64, u64), Links) {
            let (mut sum, mut links) = ((0u64, 0u64, 0u64), Links::new());
            for e in s.entries.get(&d).into_iter().flatten() {
                sum.2 += 1;
                if e.has_other_names() {
                    links.insert((e.device, e.inode), (e.allocated, e.apparent));
                } else {
                    sum.0 += e.allocated;
                    sum.1 += e.apparent;
                }
            }
            for &c in s.children.get(&d).into_iter().flatten() {
                let (child, child_links) = walk(s, c, out);
                sum.0 += child.0;
                sum.1 += child.1;
                sum.2 += child.2;
                links.extend(child_links);
            }
            out.insert(
                d,
                (
                    sum.0 + links.values().map(|l| l.0).sum::<u64>(),
                    sum.1 + links.values().map(|l| l.1).sum::<u64>(),
                    sum.2,
                ),
            );
            (sum, links)
        }
        let mut out = HashMap::new();
        walk(self, DirId::ROOT, &mut out);
        out
    }
}

/// The tree's invariants, checked against the shadow after an engine slice:
/// every total is the sum of what lies below it, with hard links counted
/// once; every folder hangs from its parent; a folder is scanning exactly
/// while it or something below it is still open; and every folder above an
/// unreadable one is flagged. A folder the memory limit folded keeps its
/// totals exact, and what was inside it is gone.
fn check(tree: &Tree, shadow: &Shadow) {
    for (d, want) in shadow.totals() {
        if !tree.is_within(d, DirId::ROOT) {
            continue;
        }
        let t = tree.totals(d);
        assert_eq!((t.allocated, t.apparent, t.items), want, "{d:?}'s totals");
        assert_eq!(tree.parent(d), shadow.parent.get(&d).copied(), "{d:?}'s parent");
        let mut kids: Vec<DirId> = tree.children(d).collect();
        let mut want_kids = shadow.children.get(&d).cloned().unwrap_or_default();
        if tree.flags(d).contains(DirFlags::FOLDED) {
            want_kids.clear();
        }
        kids.sort();
        want_kids.sort();
        assert_eq!(kids, want_kids, "{d:?}'s subdirectories");
        let f = tree.flags(d);
        let open = !shadow.closed.contains_key(&d) || kids.iter().any(|&k| tree.flags(k).contains(DirFlags::SCANNING));
        assert_eq!(f.contains(DirFlags::SCANNING), open, "{d:?} scanning: {f:?}");
        assert_eq!(
            f.contains(DirFlags::LISTED),
            shadow.closed.contains_key(&d),
            "{d:?} listed: {f:?}"
        );
        if f.contains(DirFlags::UNREADABLE) {
            let mut at = tree.parent(d);
            while let Some(a) = at {
                assert!(
                    tree.flags(a).contains(DirFlags::ERROR_BELOW),
                    "{a:?} above unreadable {d:?}"
                );
                at = tree.parent(a);
            }
        }
    }
}

/// What each folder shares with names outside it, and the file records no
/// folder holds, as the tree keeps them up to date change by change, are
/// what working them out afresh gives.
fn check_sharing(engine: &mut Engine) {
    let Some(mut fresh) = engine.share_tree() else {
        return;
    };
    fresh.finish();
    let tree = engine.tree().expect("a tree");
    assert_eq!(
        tree.dead_files(),
        tree.dead_files_counted(),
        "file records no folder holds"
    );
    // Kept as each folder's own entry is read; worked out, exact once
    // nothing below it is still being scanned, and for one not folded to
    // its totals.
    for d in tree.top_down(DirId::ROOT) {
        if !tree.flags(d).intersects(DirFlags::SCANNING | DirFlags::FOLDED) {
            assert_eq!(
                tree.own_of(d),
                tree.own_counted(d),
                "{d:?}'s own sizes: {:?}, {} files, totals {:?}, children {:?}",
                tree.flags(d),
                tree.file_count(d),
                tree.totals(d),
                tree.children(d)
                    .map(|c| (c, tree.flags(c), tree.totals(c).allocated))
                    .collect::<Vec<_>>()
            );
        }
    }
    for d in tree.top_down(DirId::ROOT) {
        assert_eq!(tree.shared(d), fresh.shared(d), "{d:?}'s share with names outside it");
    }
}

/// Prints the seed if the simulation panics, so it can be replayed.
struct Replay(u64);

impl Drop for Replay {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("simulator seed {0} failed; replay it with TSS_SIM_SEED={0}", self.0);
        }
    }
}

fn simulate(seed: u64) {
    let _replay = Replay(seed);
    let mut rng = Rng::new(seed);
    let setup = Setup::new(seed, &mut rng);
    let clock = Arc::new(Mutex::new(Clock {
        now: Duration::ZERO,
        next_tick: Duration::ZERO,
        dog: Watchdog::new(TIMEOUT),
        slots: Vec::new(),
        out: Vec::new(),
    }));
    let backend = SimFs {
        fs: setup.fs(),
        stuck: setup.stuck.clone(),
        clock: Arc::clone(&clock),
    };
    let options = ScanOptions {
        one_file_system: setup.one_file_system,
        ..ScanOptions::default()
    };
    let scan = Scan::new(backend, PathBuf::from("/"), options);
    let mut crew: Vec<Worker<SimFs>> = (0..setup.workers).map(|i| scan.worker(seed ^ i as u64)).collect();
    clock.lock().expect("one thread").slots = scan.slots();

    let mut engine = Engine::new(b"top", setup.keep).with_limit(setup.limit);
    let mut shadow = Shadow::default();
    shadow.sim.insert(DirId::ROOT, EntryId::ROOT);
    let mut queue: VecDeque<Message> = VecDeque::new();
    // The watchdog's reports, in order: a folder, and whether it got stuck
    // (true) or came unstuck (false).
    let mut reports: Vec<(DirId, bool)> = Vec::new();
    while !(crew.is_empty() && queue.is_empty()) {
        if !crew.is_empty() && (queue.is_empty() || rng.chance(0.7)) {
            let i = rng.range(0, crew.len() as u64) as usize;
            if crew[i].step(&scan, &mut |m| queue.push_back(m)) == Step::Done {
                crew.swap_remove(i);
            }
            let mut c = clock.lock().expect("one thread");
            c.advance(STEP);
            queue.extend(c.out.drain(..));
        } else {
            for _ in 0..rng.range(1, 24) {
                let Some(m) = queue.pop_front() else { break };
                shadow.apply(&setup.sim, &m);
                report(&m, &mut reports);
                engine.apply(m);
            }
            if let Some(tree) = engine.tree() {
                check(tree, &shadow);
            }
            check_sharing(&mut engine);
        }
    }
    // The last look, after the scan, as the runtime's watchdog takes.
    let last = {
        let mut c = clock.lock().expect("one thread");
        let now = c.now + TICK;
        let slots = c.slots.clone();
        c.dog.check(&slots, now)
    };
    for m in last {
        report(&m, &mut reports);
        engine.apply(m);
    }

    assert!(scan.is_done());
    assert!(engine.is_finished());
    assert!(engine.stalls().is_empty(), "every stall was reported as over");
    check_stalls(&setup, &shadow, &reports);
    check_sharing(&mut engine);
    let finished = engine.finish().expect("the root opens");
    match &finished.kept {
        Kept::Tree(tree) => {
            check(tree, &shadow);
            if setup.limit.is_some()
                && (0..tree.dir_capacity()).any(|i| tree.flags(DirId(i as u32)).contains(DirFlags::FOLDED))
            {
                FOLDED_SEEDS.fetch_add(1, Ordering::Relaxed);
            }
            for (&d, &e) in &shadow.sim {
                if !tree.is_within(d, DirId::ROOT) {
                    continue;
                }
                let t = tree.totals(d);
                assert_eq!(
                    (t.allocated, t.apparent, t.items),
                    setup.reference(e),
                    "{}'s totals; {}",
                    setup.sim.path(e).escape_ascii(),
                    setup.describe()
                );
                assert!(tree.flags(d).contains(DirFlags::LISTED));
                assert!(!tree.flags(d).contains(DirFlags::SCANNING));
            }
        }
        Kept::Totals(t) => assert_eq!(
            (t.allocated, t.apparent, t.items),
            setup.reference(EntryId::ROOT),
            "the root's totals; {}",
            setup.describe()
        ),
    }
}

/// Notes a watchdog report.
fn report(m: &Message, reports: &mut Vec<(DirId, bool)>) {
    match m {
        Message::Stalled { dir, .. } => reports.push((*dir, true)),
        Message::Resumed { dir } => reports.push((*dir, false)),
        _ => {}
    }
}

/// Every call stuck well past the timeout was reported, and then reported
/// as over; no call well under it was reported.
fn check_stalls(setup: &Setup, shadow: &Shadow, reports: &[(DirId, bool)]) {
    let mut reported: BTreeMap<DirId, (usize, usize)> = BTreeMap::new();
    for &(dir, stuck) in reports {
        let counts = reported.entry(dir).or_default();
        if stuck {
            counts.0 += 1;
        } else {
            counts.1 += 1;
        }
    }
    for (&d, &e) in &shadow.sim {
        let want = match setup.stuck.get(&e) {
            Some(&t) if t > TIMEOUT => (1, 1),
            _ => (0, 0),
        };
        let opened = d != DirId::ROOT && shadow.closed.contains_key(&d);
        let got = reported.get(&d).copied().unwrap_or_default();
        // A folder refused before it was opened was never stuck opening.
        if opened
            && !matches!(
                shadow.closed[&d],
                DirStatus::OtherFs | DirStatus::Excluded | DirStatus::Firmlink
            )
        {
            assert_eq!(got, want, "{}: reports", setup.sim.path(e).escape_ascii());
        }
    }
}

fn seeds() -> Vec<u64> {
    let var = |name| {
        std::env::var(name)
            .ok()
            .map(|v: String| v.parse::<u64>().expect("a number"))
    };
    match var("TSS_SIM_SEED") {
        Some(seed) => vec![seed],
        None => (0..var("TSS_SIM_SEEDS").unwrap_or(300)).collect(),
    }
}

/// Seeds whose scan folded folders to keep within its memory limit.
static FOLDED_SEEDS: AtomicUsize = AtomicUsize::new(0);

#[test]
fn every_seed_keeps_the_trees_invariants_and_ends_with_the_right_totals() {
    let seeds = seeds();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|s| {
        for t in 0..threads {
            let seeds = &seeds;
            s.spawn(move || seeds.iter().skip(t).step_by(threads).for_each(|&seed| simulate(seed)));
        }
    });
    // Enough seeds that some folded, unless replaying one.
    if seeds.len() >= 100 {
        assert!(
            FOLDED_SEEDS.load(Ordering::Relaxed) > 0,
            "no seed's scan folded a folder"
        );
    }
}
