//! The workers, run on the in-memory file system: every message is checked
//! against the promises the engine relies on, and what was read against the
//! generated tree.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tss_scan::{Backend, DirId, DirStatus, EntryBatch, EntryKind, Message, Operation, RawEntry, Scan, ScanOptions};
use tss_sim::memfs::{EACCES, EIO, Fault, Faults, MemDir, MemFs, MemListing};
use tss_sim::{EntryId, Kind, Shape, Tree, run_scan};

/// What a scan's messages said, after checking them in order.
#[derive(Debug, Default)]
struct Read {
    /// Each directory's entry in the generated tree.
    entry: HashMap<DirId, EntryId>,
    /// The names listed in each directory, in the order sent.
    names: HashMap<DirId, Vec<Vec<u8>>>,
    status: HashMap<DirId, DirStatus>,
    vanished: Vec<(DirId, Vec<u8>)>,
}

impl Read {
    /// How the folder that is `entry` in the generated tree was closed.
    fn status_of(&self, entry: EntryId) -> DirStatus {
        let (dir, _) = self
            .entry
            .iter()
            .find(|&(_, &e)| e == entry)
            .expect("the folder was named");
        self.status[dir]
    }
}

/// Checks `log` message by message, panicking at the first broken promise:
/// the root comes first; a directory is named before anything from inside
/// it; an id is given once, to each directory entry that didn't vanish; no
/// chunk follows a directory's close; every directory is closed once.
fn check(sim: &Tree, log: &[Message]) -> Read {
    let mut read = Read::default();
    read.entry.insert(DirId::ROOT, EntryId::ROOT);
    assert!(
        matches!(
            log.first(),
            Some(Message::Root { .. } | Message::Close { dir: DirId::ROOT, .. })
        ),
        "the first message is about the root"
    );
    for (at, m) in log.iter().enumerate() {
        match m {
            Message::Root { entry } => {
                assert_eq!(at, 0, "the root's attributes come once, first");
                assert_eq!(entry.kind, EntryKind::Dir);
            }
            Message::Chunk { dir, batch, subdirs } => {
                let &e = read
                    .entry
                    .get(dir)
                    .unwrap_or_else(|| panic!("message {at}: a chunk for {dir:?}, never named"));
                assert!(
                    !read.status.contains_key(dir),
                    "message {at}: a chunk for {dir:?} after its close"
                );
                let mut ids = subdirs.iter();
                for (name, raw) in batch.iter() {
                    read.names.entry(*dir).or_default().push(name.to_vec());
                    if raw.vanished() {
                        read.vanished.push((*dir, name.to_vec()));
                        continue;
                    }
                    if raw.kind != EntryKind::Dir {
                        continue;
                    }
                    let id = *ids
                        .next()
                        .unwrap_or_else(|| panic!("message {at}: a directory without an id"));
                    let child = *sim
                        .children(e)
                        .iter()
                        .find(|&&c| &*sim.entry(c).name == name)
                        .expect("the name is in the tree");
                    assert!(
                        read.entry.insert(id, child).is_none(),
                        "message {at}: {id:?} given twice"
                    );
                }
                assert!(ids.next().is_none(), "message {at}: more ids than directories");
            }
            Message::Close { dir, status } => {
                assert!(
                    read.entry.contains_key(dir),
                    "message {at}: {dir:?} closed, never named"
                );
                assert!(
                    read.status.insert(*dir, *status).is_none(),
                    "message {at}: {dir:?} closed twice"
                );
            }
            Message::Stalled { .. } | Message::Resumed { .. } | Message::Total { .. } => {}
        }
    }
    for dir in read.entry.keys() {
        assert!(read.status.contains_key(dir), "{dir:?} was never closed");
    }
    read
}

/// Every directory listed to the end holds exactly the generated tree's
/// names, and every unreadable one is refused on opening.
fn check_contents(sim: &Tree, read: &Read) {
    for (dir, &e) in &read.entry {
        let unreadable = matches!(&sim.entry(e).kind, Kind::Dir(d) if d.unreadable);
        match read.status[dir] {
            DirStatus::Listed => {
                assert!(!unreadable, "{} was read", sim.path(e).escape_ascii());
                let mut got = read.names.get(dir).cloned().unwrap_or_default();
                let mut want: Vec<Vec<u8>> = sim.children(e).iter().map(|&c| sim.entry(c).name.to_vec()).collect();
                got.sort();
                want.sort();
                assert_eq!(got, want, "{}", sim.path(e).escape_ascii());
            }
            DirStatus::Unreadable { error, operation } => {
                assert!(unreadable, "{} failed with {error}", sim.path(e).escape_ascii());
                assert_eq!((error, operation), (EACCES, Operation::Open));
            }
            other => panic!("{}: {other:?}", sim.path(e).escape_ascii()),
        }
    }
}

fn scan(fs: MemFs, options: ScanOptions, workers: usize, seed: u64) -> Vec<Message> {
    let scan = Scan::new(fs, PathBuf::from("/"), options);
    let mut log = Vec::new();
    run_scan(&scan, workers, seed, |m| log.push(m));
    assert!(scan.is_done());
    log
}

/// A readable folder holding at least `children` entries, whose name no
/// other entry has. It is the last such folder made, so usually a deep one
/// with a small subtree, and a fault on it leaves most of the tree to read.
fn folder_with(sim: &Tree, children: usize) -> EntryId {
    let mut names: HashMap<&[u8], usize> = HashMap::new();
    for id in sim.ids() {
        *names.entry(&sim.entry(id).name).or_default() += 1;
    }
    sim.ids()
        .filter(|&id| {
            matches!(&sim.entry(id).kind, Kind::Dir(d) if !d.unreadable && d.children.len() >= children)
                && id != EntryId::ROOT
                && !sim.is_hidden_by_unreadable(id)
                && names[&*sim.entry(id).name] == 1
        })
        .last()
        .expect("the generator makes folders like this")
}

/// True when `id` is `top` or inside it.
fn within(sim: &Tree, id: EntryId, top: EntryId) -> bool {
    std::iter::successors(Some(id), |&at| sim.entry(at).parent).any(|at| at == top)
}

#[test]
fn every_folder_is_read_once_whatever_order_the_workers_run_in() {
    for seed in 0..24 {
        // Arrange
        let sim = Arc::new(tss_sim::generate(&Shape::new(seed, 3_000)));
        let workers = 1 + (seed % 5) as usize;

        // Act
        let log = scan(MemFs::new(Arc::clone(&sim)), ScanOptions::default(), workers, seed);

        // Assert
        let read = check(&sim, &log);
        check_contents(&sim, &read);
        let folders = sim
            .ids()
            .filter(|&id| matches!(sim.entry(id).kind, Kind::Dir(_)) && !sim.is_hidden_by_unreadable(id))
            .count();
        assert_eq!(
            read.entry.len(),
            folders,
            "seed {seed}: every reachable folder was named"
        );
    }
}

#[test]
fn the_same_seed_sends_the_same_messages() {
    // Arrange
    let sim = Arc::new(tss_sim::generate(&Shape::new(9, 2_000)));
    let run = || format!("{:?}", scan(MemFs::new(Arc::clone(&sim)), ScanOptions::default(), 4, 9));

    // Act
    let (a, b) = (run(), run());

    // Assert
    assert!(a == b, "two runs of seed 9 differ");
}

#[test]
fn a_folder_that_refuses_to_open_is_closed_unreadable_and_the_rest_is_read() {
    // Arrange
    let sim = Arc::new(tss_sim::generate(&Shape::new(1, 3_000)));
    let locked = folder_with(&sim, 3);
    let mut faults = Faults::default();
    faults.set(locked, Fault::DenyOpen);

    // Act
    let log = scan(
        MemFs::with_faults(Arc::clone(&sim), faults),
        ScanOptions::default(),
        3,
        1,
    );

    // Assert
    let read = check(&sim, &log);
    assert_eq!(
        read.status_of(locked),
        DirStatus::Unreadable {
            error: EACCES,
            operation: Operation::Open
        }
    );
    let listed = read.status.values().filter(|s| **s == DirStatus::Listed).count();
    assert!(listed > 10, "the rest of the tree was read");
}

#[test]
fn a_listing_that_fails_part_way_keeps_the_entries_read_before_it() {
    // Arrange: fail after 300 entries, past the first batch of 256.
    let sim = Arc::new(tss_sim::generate(&Shape::new(2, 3_000)));
    let wide = folder_with(&sim, 400);
    let mut faults = Faults::default();
    faults.set(wide, Fault::FailAfter(300));

    // Act
    let log = scan(
        MemFs::with_faults(Arc::clone(&sim), faults),
        ScanOptions::default(),
        2,
        2,
    );

    // Assert
    let read = check(&sim, &log);
    assert_eq!(
        read.status_of(wide),
        DirStatus::Unreadable {
            error: EIO,
            operation: Operation::List
        }
    );
    let first: Vec<Vec<u8>> = sim.children(wide)[..300]
        .iter()
        .map(|&c| sim.entry(c).name.to_vec())
        .collect();
    let (dir, _) = read.entry.iter().find(|&(_, &e)| e == wide).expect("named");
    assert_eq!(read.names[dir], first);
}

#[test]
fn a_panic_in_the_backend_marks_one_folder_unreadable_and_the_scan_goes_on() {
    // Arrange
    let sim = Arc::new(tss_sim::generate(&Shape::new(3, 3_000)));
    let bad = folder_with(&sim, 2);
    let mut faults = Faults::default();
    faults.set(bad, Fault::PanicOnOpen);

    // Act
    let log = scan(
        MemFs::with_faults(Arc::clone(&sim), faults),
        ScanOptions::default(),
        3,
        3,
    );

    // Assert
    let read = check(&sim, &log);
    assert_eq!(
        read.status_of(bad),
        DirStatus::Unreadable {
            error: -1,
            operation: Operation::Open
        }
    );
    let unreadable = read
        .status
        .values()
        .filter(|s| matches!(s, DirStatus::Unreadable { .. }))
        .count();
    let planted = sim
        .ids()
        .filter(|&id| {
            matches!(&sim.entry(id).kind, Kind::Dir(d) if d.unreadable)
                && !sim.is_hidden_by_unreadable(id)
                && !within(&sim, id, bad)
        })
        .count();
    assert_eq!(
        unreadable,
        planted + 1,
        "only the panicking folder failed besides the planted ones"
    );
}

#[test]
fn a_folder_that_vanishes_is_reported_once_and_never_opened() {
    // Arrange
    let sim = Arc::new(tss_sim::generate(&Shape::new(4, 3_000)));
    let gone = folder_with(&sim, 1);
    let mut faults = Faults::default();
    faults.set(gone, Fault::Vanish);

    // Act
    let log = scan(
        MemFs::with_faults(Arc::clone(&sim), faults),
        ScanOptions::default(),
        2,
        4,
    );

    // Assert
    let read = check(&sim, &log);
    assert_eq!(read.vanished.len(), 1);
    assert_eq!(read.vanished[0].1, sim.entry(gone).name.to_vec());
    assert!(!read.entry.values().any(|&e| e == gone), "a vanished folder gets no id");
}

#[test]
fn one_file_system_stops_at_a_mount_and_reads_everything_else() {
    // Arrange
    let sim = Arc::new(tss_sim::generate(&Shape::new(5, 3_000)));
    let mounted = folder_with(&sim, 3);
    let fs = MemFs::new(Arc::clone(&sim)).mount(mounted);
    let x = ScanOptions { one_file_system: true };

    // Act
    let stayed = scan(fs.clone(), x, 3, 5);
    let crossed = scan(fs, ScanOptions::default(), 3, 5);

    // Assert
    let stayed = check(&sim, &stayed);
    assert_eq!(stayed.status_of(mounted), DirStatus::OtherFs);
    let (dir, _) = stayed.entry.iter().find(|&(_, &e)| e == mounted).expect("named");
    assert!(!stayed.names.contains_key(dir), "nothing was read inside the mount");
    check_contents(&sim, &check(&sim, &crossed));
}

/// [`MemFs`], except that opening one folder takes `delay`.
struct Slow {
    fs: MemFs,
    name: Vec<u8>,
    delay: Duration,
}

impl Backend for Slow {
    type Dir = MemDir;
    type Listing = MemListing;

    fn open_root(&self, path: &Path) -> io::Result<(MemDir, RawEntry)> {
        self.fs.open_root(path)
    }

    fn open_child(&self, parent: &MemDir, name: &[u8]) -> io::Result<MemDir> {
        if name == self.name {
            std::thread::sleep(self.delay);
        }
        self.fs.open_child(parent, name)
    }

    fn list(&self, dir: &MemDir) -> io::Result<MemListing> {
        self.fs.list(dir)
    }

    fn read_batch(&self, listing: &mut MemListing, out: &mut EntryBatch) -> io::Result<bool> {
        self.fs.read_batch(listing, out)
    }

    fn stat_batch(&self, dir: &MemDir, batch: &mut EntryBatch) -> io::Result<()> {
        self.fs.stat_batch(dir, batch)
    }
}

#[test]
fn threads_read_the_tree_and_the_watchdog_reports_a_slow_call_and_its_end() {
    // Arrange: one folder takes 900 ms to open; the stall timeout is 100 ms.
    let sim = Arc::new(tss_sim::generate(&Shape::new(6, 5_000)));
    let slow = folder_with(&sim, 2);
    let backend = Slow {
        fs: MemFs::new(Arc::clone(&sim)),
        name: sim.entry(slow).name.to_vec(),
        delay: Duration::from_millis(900),
    };
    let scan = Arc::new(Scan::new(backend, PathBuf::from("/"), ScanOptions::default()));
    let (send, receive) = crossbeam_channel::bounded(64);

    // Act
    tss_scan::start(scan, 4, Duration::from_millis(100), send).expect("threads start");
    let log: Vec<Message> = receive.iter().collect();

    // Assert
    let read = check(&sim, &log);
    check_contents(&sim, &read);
    let (&dir, _) = read.entry.iter().find(|&(_, &e)| e == slow).expect("named");
    let stalled: Vec<DirId> = log
        .iter()
        .filter_map(|m| match m {
            Message::Stalled { dir, .. } => Some(*dir),
            _ => None,
        })
        .collect();
    let resumed: Vec<DirId> = log
        .iter()
        .filter_map(|m| match m {
            Message::Resumed { dir } => Some(*dir),
            _ => None,
        })
        .collect();
    assert_eq!(stalled, [dir], "the slow open, and only it, was reported");
    assert_eq!(resumed, [dir], "and its end");
}
