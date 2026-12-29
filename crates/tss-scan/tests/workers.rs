//! The workers, run on the in-memory file system: every message is checked
//! against the promises the engine relies on, and what was read against the
//! generated tree.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tss_fakefs::memfs::{EACCES, EIO, Fault, Faults, MemDir, MemFs, MemListing};
use tss_fakefs::{EntryId, Kind, Shape, Tree, run_scan};
use tss_scan::{
    Backend, Child, DirId, DirIds, DirStatus, EntryBatch, EntryFlags, EntryKind, Message, Operation, RawEntry, Scan,
    ScanOptions,
};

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
    assert!(
        matches!(
            log.first(),
            Some(Message::Root { .. } | Message::Close { dir: DirId::ROOT, .. })
        ),
        "the first message is about the root"
    );
    check_from(sim, log, &[(DirId::ROOT, EntryId::ROOT)])
}

/// The same for a scan of `roots`, each with its folder in the generated
/// tree: a root's attributes come once, before anything from inside it.
fn check_from(sim: &Tree, log: &[Message], roots: &[(DirId, EntryId)]) -> Read {
    let mut read = Read::default();
    read.entry.extend(roots.iter().copied());
    let mut rooted = std::collections::HashSet::new();
    for (at, m) in log.iter().enumerate() {
        match m {
            Message::Root { dir, entry } => {
                assert!(
                    roots.iter().any(|(r, _)| r == dir),
                    "message {at}: attributes of {dir:?}, no root"
                );
                assert!(
                    !read.names.contains_key(dir) && !read.status.contains_key(dir) && rooted.insert(*dir),
                    "message {at}: {dir:?}'s attributes come once, first"
                );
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

fn scan<B: Backend>(fs: B, options: ScanOptions, workers: usize, seed: u64) -> Vec<Message> {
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
        let sim = Arc::new(tss_fakefs::generate(&Shape::new(seed, 3_000)));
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

/// A tree with one folder of `wide` files, read names first, so the folder
/// is stat'ed in blocks.
fn wide_tree(seed: u64, wide: u64) -> Arc<Tree> {
    Arc::new(tss_fakefs::generate(&Shape {
        wide: Some(wide),
        ..Shape::new(seed, 3_000)
    }))
}

/// The tree's widest folder.
fn widest(sim: &Tree) -> EntryId {
    sim.ids()
        .filter(|&id| matches!(sim.entry(id).kind, Kind::Dir(_)))
        .max_by_key(|&id| sim.children(id).len())
        .expect("folders")
}

#[test]
fn folders_listed_before_their_sizes_are_read_once_whatever_order_the_workers_run_in() {
    for seed in 0..24 {
        // Arrange: a folder several blocks wide.
        let sim = wide_tree(seed, 5_000);
        let workers = 1 + (seed % 5) as usize;

        // Act
        let log = scan(
            MemFs::new(Arc::clone(&sim)).names_first(),
            ScanOptions::default(),
            workers,
            seed,
        );

        // Assert
        let read = check(&sim, &log);
        check_contents(&sim, &read);
    }
}

#[test]
fn a_wide_folders_blocks_held_back_until_its_listing_ends_still_close_it_after_the_last() {
    // Arrange: one worker, so every block it hands off waits in its own
    // queue until it has listed the folder to the end.
    let sim = wide_tree(4, 6_000);
    let wide = widest(&sim);

    // Act
    let log = scan(MemFs::new(Arc::clone(&sim)).names_first(), ScanOptions::default(), 1, 4);

    // Assert: every name once, matching the generated tree; the close after
    // the last of the folder's chunks, which came as several blocks.
    let read = check(&sim, &log);
    check_contents(&sim, &read);
    let (dir, _) = read.entry.iter().find(|&(_, &e)| e == wide).expect("named");
    let chunks: Vec<usize> = log
        .iter()
        .enumerate()
        .filter(|(_, m)| matches!(m, Message::Chunk { dir: d, .. } if d == dir))
        .map(|(at, _)| at)
        .collect();
    let close = log
        .iter()
        .position(|m| matches!(m, Message::Close { dir: d, .. } if d == dir))
        .expect("closed");
    assert!(chunks.len() >= 5, "6,000 files came in {} chunks", chunks.len());
    assert!(chunks.iter().all(|&at| at < close), "a chunk after the close");
    assert_eq!(read.status[dir], DirStatus::Listed);
}

/// [`MemFs`], counting the entries its listings have read.
struct Counting {
    fs: MemFs,
    listed: Arc<AtomicUsize>,
}

impl Backend for Counting {
    type Dir = MemDir;
    type Listing = MemListing;

    fn open_root(&self, path: &Path) -> io::Result<(MemDir, RawEntry)> {
        self.fs.open_root(path)
    }

    fn open_child(&self, parent: &MemDir, child: Child<'_>) -> io::Result<MemDir> {
        self.fs.open_child(parent, child)
    }

    fn list(&self, dir: &MemDir) -> io::Result<MemListing> {
        self.fs.list(dir)
    }

    fn follow(&self, dir: &MemDir, name: &[u8]) -> io::Result<RawEntry> {
        self.fs.follow(dir, name)
    }

    fn read_batch(&self, dir: &MemDir, listing: &mut MemListing, out: &mut EntryBatch) -> io::Result<bool> {
        let before = out.len();
        let more = self.fs.read_batch(dir, listing, out)?;
        self.listed.fetch_add(out.len() - before, Ordering::Relaxed);
        Ok(more)
    }

    fn stat_batch(&self, dir: &MemDir, batch: &mut EntryBatch) -> io::Result<()> {
        self.fs.stat_batch(dir, batch)
    }
}

#[test]
fn a_folder_listed_faster_than_its_sizes_are_read_holds_only_a_few_blocks_of_names() {
    // Arrange: one worker, which lists a folder of 200,000 files before it
    // can stat a block it handed off, unless something stops it listing.
    let sim = wide_tree(3, 200_000);
    let listed = Arc::new(AtomicUsize::new(0));
    let fs = Counting {
        fs: MemFs::new(Arc::clone(&sim)).names_first(),
        listed: Arc::clone(&listed),
    };
    let scan = Scan::new(fs, PathBuf::from("/"), ScanOptions::default());

    // Act: after every message, how many names were listed and not yet sent.
    let (mut sent, mut most) = (0, 0);
    let mut log = Vec::new();
    run_scan(&scan, 1, 3, |m| {
        if let Message::Chunk { batch, .. } = &m {
            sent += batch.len();
        }
        most = usize::max(most, listed.load(Ordering::Relaxed) - sent);
        log.push(m);
    });

    // Assert: everything read, and never more than a fifth of the folder
    // waiting in memory.
    check_contents(&sim, &check(&sim, &log));
    assert!(most <= 40_000, "{most} names waited at once");
}

#[test]
fn a_scan_capped_below_the_folders_it_holds_open_still_reads_everything_holding_fewer() {
    // Arrange: how many folders a scan holds open when nothing stops it.
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(8, 3_000)));
    let free = Scan::new(MemFs::new(Arc::clone(&sim)), PathBuf::from("/"), ScanOptions::default());
    run_scan(&free, 3, 8, |_| {});
    let natural = free.peak_handles();
    // Below what the breadth-first start alone holds open, so workers
    // must wait for handles and, at times, go over the cap to go on.
    let cap = natural / 2;

    // Act
    let capped =
        Scan::new(MemFs::new(Arc::clone(&sim)), PathBuf::from("/"), ScanOptions::default()).with_handle_cap(cap);
    let mut log = Vec::new();
    run_scan(&capped, 3, 8, |m| log.push(m));

    // Assert: finished, everything read, and fewer held open.
    assert!(
        capped.peak_handles() < natural,
        "{} open at once with a cap of {cap}, {natural} without",
        capped.peak_handles()
    );
    let read = check(&sim, &log);
    check_contents(&sim, &read);
}

#[test]
fn the_same_seed_sends_the_same_messages() {
    // Arrange
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(9, 2_000)));
    let run = || format!("{:?}", scan(MemFs::new(Arc::clone(&sim)), ScanOptions::default(), 4, 9));

    // Act
    let (a, b) = (run(), run());

    // Assert
    assert!(a == b, "two runs of seed 9 differ");
}

#[test]
fn a_folder_that_refuses_to_open_is_closed_unreadable_and_the_rest_is_read() {
    // Arrange
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(1, 3_000)));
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
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(2, 3_000)));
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
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(3, 3_000)));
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
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(4, 3_000)));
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

/// [`MemFs`], with every folder named `name` carrying `flag`, as a native
/// backend marks a pseudo file system or a firmlink's target.
struct Marking {
    fs: MemFs,
    name: Vec<u8>,
    flag: EntryFlags,
}

impl Backend for Marking {
    type Dir = MemDir;
    type Listing = MemListing;

    fn open_root(&self, path: &Path) -> io::Result<(MemDir, RawEntry)> {
        self.fs.open_root(path)
    }

    fn open_child(&self, parent: &MemDir, child: Child<'_>) -> io::Result<MemDir> {
        self.fs.open_child(parent, child)
    }

    fn list(&self, dir: &MemDir) -> io::Result<MemListing> {
        self.fs.list(dir)
    }

    fn follow(&self, dir: &MemDir, name: &[u8]) -> io::Result<RawEntry> {
        self.fs.follow(dir, name)
    }

    fn read_batch(&self, dir: &MemDir, listing: &mut MemListing, out: &mut EntryBatch) -> io::Result<bool> {
        let more = self.fs.read_batch(dir, listing, out)?;
        let marked: Vec<usize> = (0..out.len()).filter(|&i| out.name(i) == self.name).collect();
        for i in marked {
            out.entries_mut()[i].flags.insert(self.flag);
        }
        Ok(more)
    }

    fn stat_batch(&self, dir: &MemDir, batch: &mut EntryBatch) -> io::Result<()> {
        self.fs.stat_batch(dir, batch)
    }
}

#[test]
fn folders_marked_as_the_systems_or_as_firmlinks_targets_are_left_out_only_when_asked() {
    for (flag, status) in [
        (EntryFlags::SYSTEM, DirStatus::Excluded),
        (EntryFlags::FIRMLINKED, DirStatus::Firmlink),
    ] {
        // Arrange
        let sim = Arc::new(tss_fakefs::generate(&Shape::new(5, 3_000)));
        let marked = folder_with(&sim, 3);
        let fs = || Marking {
            fs: MemFs::new(Arc::clone(&sim)),
            name: sim.entry(marked).name.to_vec(),
            flag,
        };
        let leave_out = ScanOptions {
            exclude_kernfs: true,
            exclude_firmlinks: true,
            ..ScanOptions::default()
        };

        // Act
        let left = scan(fs(), leave_out, 3, 5);
        let entered = scan(fs(), ScanOptions::default(), 3, 5);

        // Assert: closed without being opened, or read like any other.
        let left = check(&sim, &left);
        assert_eq!(left.status_of(marked), status, "{flag:?}");
        let (dir, _) = left.entry.iter().find(|&(_, &e)| e == marked).expect("named");
        assert!(!left.names.contains_key(dir), "{flag:?}: something was read inside");
        check_contents(&sim, &check(&sim, &entered));
    }
}

#[test]
fn one_file_system_stops_at_a_mount_and_reads_everything_else() {
    // Arrange
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(5, 3_000)));
    let mounted = folder_with(&sim, 3);
    let fs = MemFs::new(Arc::clone(&sim)).mount(mounted);
    let x = ScanOptions {
        one_file_system: true,
        ..ScanOptions::default()
    };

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

/// Scans folders `roots` of `fs` as one scan, as rescans join one under
/// way: begun with the first, the rest added as its first message comes,
/// and one more once it is done. Its messages, each root with its id, and
/// whether the scan took the last.
fn joined(
    fs: &MemFs,
    roots: &[EntryId],
    options: ScanOptions,
    workers: usize,
    seed: u64,
) -> (Vec<Message>, Vec<(DirId, EntryId)>, bool) {
    let ids = Arc::new(DirIds::default());
    let first = ids.next();
    // MemFs opens the folder it is rooted at, whatever the path.
    let path = |e: EntryId| PathBuf::from(format!("/{e:?}"));
    let scan = Scan::under(
        fs.clone().rooted_at(roots[0]),
        path(roots[0]),
        options,
        Arc::clone(&ids),
        first,
    );
    let mut ided = vec![(first, roots[0])];
    let mut log = Vec::new();
    run_scan(&scan, workers, seed, |m| {
        if log.is_empty() {
            for &e in &roots[1..] {
                let id = ids.next();
                assert!(
                    scan.add(fs.clone().rooted_at(e), path(e), id).is_ok(),
                    "a scan under way takes more"
                );
                ided.push((id, e));
            }
        }
        log.push(m);
    });
    let late = scan
        .add(fs.clone().rooted_at(roots[0]), path(roots[0]), ids.next())
        .is_ok();
    (log, ided, late)
}

/// The folders at the top of `sim` that can be read.
fn tops(sim: &Tree) -> Vec<EntryId> {
    sim.children(EntryId::ROOT)
        .iter()
        .copied()
        .filter(|&c| matches!(&sim.entry(c).kind, Kind::Dir(d) if !d.unreadable))
        .collect()
}

#[test]
fn folders_added_to_a_scan_under_way_are_each_read_whole_and_a_scan_done_takes_none() {
    for seed in 0..16 {
        // Arrange
        let sim = Arc::new(tss_fakefs::generate(&Shape::new(seed, 3_000)));
        let roots = tops(&sim);
        assert!(roots.len() >= 3, "seed {seed}: folders to add");

        // Act
        let (log, ided, late) = joined(
            &MemFs::new(Arc::clone(&sim)),
            &roots,
            ScanOptions::default(),
            1 + (seed % 4) as usize,
            seed,
        );

        // Assert: every folder below each named once and read, as many as
        // each root's own scan would name; nothing taken once done.
        let read = check_from(&sim, &log, &ided);
        check_contents(&sim, &read);
        let folders: usize = roots.iter().map(|&r| subtree(&sim, r).len()).sum();
        assert_eq!(read.entry.len(), folders, "seed {seed}");
        assert!(!late, "seed {seed}: a scan done took another folder");
    }
}

#[test]
fn with_one_file_system_each_folder_added_to_a_scan_keeps_to_its_own() {
    for seed in 0..16 {
        // Arrange: a file system mounted on a folder; it, and a top folder
        // not holding it, scanned as one with -x.
        let sim = Arc::new(tss_fakefs::generate(&Shape::new(seed, 3_000)));
        let mounted = folder_with(&sim, 3);
        let other = *tops(&sim)
            .iter()
            .find(|&&t| !within(&sim, mounted, t) && subtree(&sim, t).len() > 1)
            .expect("a top folder beside the mount");
        let fs = MemFs::new(Arc::clone(&sim)).mount(mounted);
        let x = ScanOptions {
            one_file_system: true,
            ..ScanOptions::default()
        };

        // Act: each order, the mount first and last.
        for roots in [[mounted, other], [other, mounted]] {
            let (log, ided, _) = joined(&fs, &roots, x.clone(), 3, seed);

            // Assert: each read whole, none left out as on another file
            // system than its own root's.
            let read = check_from(&sim, &log, &ided);
            check_contents(&sim, &read);
            let folders = subtree(&sim, mounted).len() + subtree(&sim, other).len();
            assert_eq!(read.entry.len(), folders, "seed {seed}, {roots:?}");
        }
    }
}

#[test]
fn with_one_file_system_a_folder_scanned_again_off_the_trees_file_system_is_named_and_left_out() {
    for seed in 0..16 {
        // Arrange: a file system mounted on a folder; it, and a top folder
        // beside it, scanned again as one with -x, the tree on DEVICE.
        let sim = Arc::new(tss_fakefs::generate(&Shape::new(seed, 3_000)));
        let mounted = folder_with(&sim, 3);
        let other = *tops(&sim)
            .iter()
            .find(|&&t| !within(&sim, mounted, t) && subtree(&sim, t).len() > 1)
            .expect("a top folder beside the mount");
        let fs = MemFs::new(Arc::clone(&sim)).mount(mounted);
        let x = ScanOptions {
            one_file_system: true,
            stay_on: Some(tss_fakefs::memfs::DEVICE),
            ..ScanOptions::default()
        };

        // Act: each order, the mount first and last.
        for roots in [[mounted, other], [other, mounted]] {
            let (log, ided, _) = joined(&fs, &roots, x.clone(), 3, seed);

            // Assert: the mount's folder named and closed as on another file
            // system, nothing read inside it; the other read whole.
            let read = check_from(&sim, &log, &ided);
            assert_eq!(read.status_of(mounted), DirStatus::OtherFs, "seed {seed}, {roots:?}");
            let (dir, _) = read.entry.iter().find(|&(_, &e)| e == mounted).expect("named");
            assert!(
                !read.names.contains_key(dir),
                "seed {seed}: nothing read inside the mount"
            );
            let folders = 1 + subtree(&sim, other).len();
            assert_eq!(read.entry.len(), folders, "seed {seed}, {roots:?}");
        }
    }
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

    fn open_child(&self, parent: &MemDir, child: Child<'_>) -> io::Result<MemDir> {
        if child.name == self.name {
            std::thread::sleep(self.delay);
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

#[test]
fn threads_read_the_tree_and_the_watchdog_reports_a_slow_call_and_its_end() {
    // Arrange: one folder takes 2.2 s to open; the stall timeout is 1 s, so
    // the call is reported, but returns before it would be given up on, at
    // 3 s. The margins hold on a busy machine: the watchdog looks every
    // 250 ms, so about five times before the call returns.
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(6, 5_000)));
    let slow = folder_with(&sim, 2);
    let backend = Slow {
        fs: MemFs::new(Arc::clone(&sim)),
        name: sim.entry(slow).name.to_vec(),
        delay: Duration::from_millis(2_200),
    };
    let scan = Arc::new(Scan::new(backend, PathBuf::from("/"), ScanOptions::default()));
    let (send, receive) = tss_scan::queue::bounded(4_096);

    // Act
    tss_scan::start(scan, 4, Duration::from_secs(1), send).expect("threads start");
    let mut log: Vec<Message> = Vec::new();
    let mut taken = Vec::new();
    while receive.take(&mut taken, Duration::from_secs(60)).is_ok() {
        log.append(&mut taken);
    }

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

/// Every folder at and below `top` in the generated tree that a scan
/// reaches: none inside a folder nobody may list.
fn subtree(sim: &Tree, top: EntryId) -> Vec<EntryId> {
    let mut out = vec![top];
    let mut i = 0;
    while i < out.len() {
        if !matches!(&sim.entry(out[i]).kind, Kind::Dir(d) if d.unreadable) {
            out.extend(
                sim.children(out[i])
                    .iter()
                    .filter(|&&c| matches!(sim.entry(c).kind, Kind::Dir(_))),
            );
        }
        i += 1;
    }
    out
}

#[test]
fn a_folder_in_focus_and_everything_below_it_are_read_before_anything_else_waiting() {
    for seed in 0..6 {
        // Arrange: one worker, so the order is the scheduler's alone.
        let sim = Arc::new(tss_fakefs::generate(&Shape::new(seed, 4_000)));
        let scan = Scan::new(MemFs::new(Arc::clone(&sim)), PathBuf::from("/"), ScanOptions::default());
        let mut named: HashMap<DirId, EntryId> = HashMap::from([(DirId::ROOT, EntryId::ROOT)]);
        let mut started: Vec<DirId> = Vec::new();
        let mut log = Vec::new();
        let mut focused: Option<(DirId, usize)> = None;

        // Act: once enough folders wait, focus on the one waiting with the
        // most folders below it.
        run_scan(&scan, 1, seed, |m| {
            match &m {
                Message::Chunk { dir, batch, subdirs } => {
                    for ((name, _), &id) in batch.dirs().zip(subdirs) {
                        let child = sim.children(named[dir]).iter().find(|&&c| &*sim.entry(c).name == name);
                        named.insert(id, *child.expect("a generated name"));
                    }
                    if !started.contains(dir) {
                        started.push(*dir);
                    }
                }
                Message::Close { dir, .. } if !started.contains(dir) => started.push(*dir),
                _ => {}
            }
            log.push(m);
            if focused.is_none() && named.len() > started.len() + 20 {
                let waiting = named.keys().filter(|d| !started.contains(d));
                let target = waiting.max_by_key(|&&d| subtree(&sim, named[&d]).len()).copied();
                if let Some(d) = target.filter(|&d| subtree(&sim, named[&d]).len() > 3) {
                    scan.focus(&[d]);
                    focused = Some((d, started.len()));
                }
            }
        });

        // Assert: after the folder being listed then, the next folders begun
        // are the focused one and all below it.
        let read = check(&sim, &log);
        check_contents(&sim, &read);
        let (target, at) = focused.expect("a folder to focus on");
        let below: Vec<EntryId> = subtree(&sim, named[&target]);
        let next: Vec<EntryId> = started[at..].iter().map(|d| named[d]).collect();
        let first = next
            .iter()
            .position(|e| *e == named[&target])
            .expect("the focused folder began");
        assert!(first <= 1, "seed {seed}: {first} folders began before the focused one");
        let run = &next[first..first + below.len()];
        assert!(
            run.iter().all(|e| below.contains(e)),
            "seed {seed}: a folder outside the focus began before it was done"
        );
    }
}

#[test]
fn a_folder_put_first_while_already_queued_is_opened_once() {
    for seed in 0..8 {
        // Arrange
        let sim = Arc::new(tss_fakefs::generate(&Shape::new(seed, 4_000)));
        let scan = Scan::new(MemFs::new(Arc::clone(&sim)), PathBuf::from("/"), ScanOptions::default());
        let mut named: Vec<DirId> = Vec::new();
        let mut log = Vec::new();
        let mut focuses = 0;

        // Act: now and then, every folder named so far put first, most of
        // them already queued, done or being read.
        run_scan(&scan, 4, seed, |m| {
            if let Message::Chunk { subdirs, .. } = &m {
                named.extend(subdirs);
            }
            log.push(m);
            if log.len() % 50 == 0 {
                scan.focus(&named);
                focuses += 1;
            }
        });

        // Assert: `check` finds no folder closed twice or read after closing.
        assert!(focuses > 3, "seed {seed}: the focus moved");
        let read = check(&sim, &log);
        check_contents(&sim, &read);
    }
}

#[test]
fn stuck_stat_task_is_abandoned_and_scan_finishes_cleanly() {
    use std::sync::atomic::{AtomicBool, Ordering};

    struct HangFirstStat {
        fs: MemFs,
        hung: Arc<AtomicBool>,
    }

    impl Backend for HangFirstStat {
        type Dir = MemDir;
        type Listing = MemListing;

        fn open_root(&self, path: &Path) -> io::Result<(MemDir, RawEntry)> {
            self.fs.open_root(path)
        }
        fn open_child(&self, parent: &MemDir, child: Child<'_>) -> io::Result<MemDir> {
            self.fs.open_child(parent, child)
        }
        fn follow(&self, dir: &MemDir, name: &[u8]) -> io::Result<RawEntry> {
            self.fs.follow(dir, name)
        }
        fn list(&self, dir: &MemDir) -> io::Result<MemListing> {
            self.fs.list(dir)
        }
        fn read_batch(&self, dir: &MemDir, l: &mut MemListing, out: &mut EntryBatch) -> io::Result<bool> {
            self.fs.read_batch(dir, l, out)
        }
        fn stat_batch(&self, dir: &MemDir, batch: &mut EntryBatch) -> io::Result<()> {
            // Hang the first handed-off STAT_BLOCK (>= 1024 entries) permanently.
            if batch.len() >= 1024 && !self.hung.swap(true, Ordering::AcqRel) {
                loop {
                    std::thread::park();
                }
            }
            self.fs.stat_batch(dir, batch)
        }
    }

    // Arrange: a generated tree with a wide folder (> 2,048 entries) so `names_first`
    // hands off `Task::Stat` blocks to another worker.
    let mut shape = Shape::new(11, 6_000);
    shape.wide = Some(2_500);
    let sim = Arc::new(tss_fakefs::generate(&shape));
    let hung = Arc::new(AtomicBool::new(false));
    let backend = HangFirstStat {
        fs: MemFs::new(Arc::clone(&sim)).names_first(),
        hung: Arc::clone(&hung),
    };
    let scan = Arc::new(Scan::new(backend, PathBuf::from("/"), ScanOptions::default()));
    let (send, receive) = tss_scan::queue::bounded(4_096);

    // Act: short stall timeout so watchdog gives up in ~300ms and scan completes cleanly.
    tss_scan::start(Arc::clone(&scan), 3, Duration::from_millis(100), send).expect("start");
    let started = std::time::Instant::now();
    let mut taken = Vec::new();
    let mut timed_out = 0usize;
    while !scan.is_done() {
        let _ = receive.take(&mut taken, Duration::from_millis(50));
        for m in taken.drain(..) {
            if matches!(
                m,
                Message::Close {
                    status: DirStatus::Unreadable { error, .. },
                    ..
                } if error == tss_os::errno::TIMED_OUT
            ) {
                timed_out += 1;
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "scan hung on stuck Task::Stat!"
        );
    }
    let _ = receive.try_take(&mut taken);
    for m in taken.drain(..) {
        if matches!(
            m,
            Message::Close {
                status: DirStatus::Unreadable { error, .. },
                ..
            } if error == tss_os::errno::TIMED_OUT
        ) {
            timed_out += 1;
        }
    }

    // Assert: a Task::Stat actually hung, was timed out, and the scan still finished!
    assert!(hung.load(Ordering::Acquire), "expected a handed-off Task::Stat to hang");
    assert!(scan.is_done());
    assert!(timed_out >= 1);
}

/// [`MemFs`], counting the batches read, and the calls that ask for sizes
/// or follow a link.
struct Reads {
    fs: MemFs,
    batches: Arc<AtomicUsize>,
    asked: Arc<AtomicUsize>,
    /// Every entry is told as a link whose sizes are known.
    links: bool,
    /// Called as a listing comes to its end, before the end is told.
    at_end: Arc<dyn Fn() + Send + Sync>,
}

impl Reads {
    /// `sim`'s widest folder, its names listed before their sizes.
    fn of_widest(sim: &Arc<Tree>) -> Reads {
        Reads {
            fs: MemFs::new(Arc::clone(sim)).names_first().rooted_at(widest(sim)),
            batches: Arc::default(),
            asked: Arc::default(),
            links: false,
            at_end: Arc::new(|| {}),
        }
    }
}

impl Backend for Reads {
    type Dir = MemDir;
    type Listing = MemListing;

    fn open_root(&self, path: &Path) -> io::Result<(MemDir, RawEntry)> {
        self.fs.open_root(path)
    }
    fn open_child(&self, parent: &MemDir, child: Child<'_>) -> io::Result<MemDir> {
        self.fs.open_child(parent, child)
    }
    fn follow(&self, dir: &MemDir, name: &[u8]) -> io::Result<RawEntry> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        self.fs.follow(dir, name)
    }
    fn list(&self, dir: &MemDir) -> io::Result<MemListing> {
        self.fs.list(dir)
    }
    fn read_batch(&self, dir: &MemDir, l: &mut MemListing, out: &mut EntryBatch) -> io::Result<bool> {
        self.batches.fetch_add(1, Ordering::Relaxed);
        let more = self.fs.read_batch(dir, l, out)?;
        if self.links {
            for e in out.entries_mut() {
                (e.kind, e.flags) = (EntryKind::Symlink, EntryFlags::STATTED);
            }
        }
        if !more {
            (self.at_end)();
        }
        Ok(more)
    }
    fn stat_batch(&self, dir: &MemDir, batch: &mut EntryBatch) -> io::Result<()> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        self.fs.stat_batch(dir, batch)
    }
}

#[test]
fn a_folder_given_up_on_while_it_is_still_being_listed_is_read_no_further_and_the_scan_stays_done() {
    // Arrange: a wide folder scanned by one worker, part way through its
    // listing, blocks of it handed off, when it is given up on, as when
    // another worker is stuck on one of those blocks.
    let sim = wide_tree(11, 60_000);
    let fs = Reads::of_widest(&sim);
    let (batches, asked) = (Arc::clone(&fs.batches), Arc::clone(&fs.asked));
    let scan = Scan::new(fs, PathBuf::from("/"), ScanOptions::default());
    let read = || batches.load(Ordering::Relaxed);
    let mut worker = scan.worker(1);
    let mut log = Vec::new();
    while read() < 4 {
        assert_ne!(worker.step(&scan, &mut |m| log.push(m)), tss_scan::Step::Done);
    }
    let before = (read(), asked.load(Ordering::Relaxed));
    assert!(!scan.is_done(), "blocks wait for their sizes");
    assert!(scan.skip(DirId::ROOT, Operation::Stat, &mut |m| log.push(m)));
    assert!(!scan.is_done(), "none was handed off, so this tests nothing");

    // Act
    let mut steps = 0;
    while worker.step(&scan, &mut |m| log.push(m)) != tss_scan::Step::Done {
        steps += 1;
        assert!(steps < 10_000, "the scan ends");
    }

    // Assert: nothing more was read of it, not a size either, and nothing
    // said of it after the close that gave it up.
    assert_eq!((read(), asked.load(Ordering::Relaxed)), before);
    assert!(scan.is_done());
    assert!(
        matches!(log.last(), Some(Message::Close { dir: DirId::ROOT, .. })),
        "{} messages",
        log.len()
    );
    let closes = log.iter().filter(|m| matches!(m, Message::Close { .. })).count();
    assert_eq!(closes, 1);
}

#[test]
fn a_folder_given_up_on_as_its_listing_ends_is_asked_nothing_more_once_the_scan_is_done() {
    for links in [false, true] {
        // Arrange: a folder too small to be handed off in blocks, of files
        // whose sizes are to be asked for, or of links to follow; one worker
        // reading it. It is given up on while its last call is under way,
        // which ends the scan, and its watchdog.
        let sim = wide_tree(11, 900);
        let given_up = Arc::new(std::sync::OnceLock::<std::sync::Weak<Scan<Reads>>>::new());
        let (asked, before) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(usize::MAX)));
        let at_end = {
            let (given_up, asked, before) = (Arc::clone(&given_up), Arc::clone(&asked), Arc::clone(&before));
            move || {
                let scan = given_up.get().and_then(std::sync::Weak::upgrade).expect("the scan");
                assert!(scan.skip(DirId::ROOT, Operation::List, &mut |_| ()));
                assert!(scan.is_done());
                before.store(asked.load(Ordering::Relaxed), Ordering::Relaxed);
            }
        };
        let fs = Reads {
            asked: Arc::clone(&asked),
            links,
            at_end: Arc::new(at_end),
            ..Reads::of_widest(&sim)
        };
        let options = ScanOptions {
            follow_symlinks: links,
            ..ScanOptions::default()
        };
        let scan = Arc::new(Scan::new(fs, PathBuf::from("/"), options));
        given_up.set(Arc::downgrade(&scan)).expect("set once");
        let mut worker = scan.worker(1);

        // Act
        let mut said = Vec::new();
        let mut steps = 0;
        while worker.step(&scan, &mut |m| said.push(m)) != tss_scan::Step::Done {
            steps += 1;
            assert!(steps < 10_000, "the scan ends");
        }

        // Assert: nothing more was asked, nor said.
        let asked = asked.load(Ordering::Relaxed);
        assert_eq!(asked, before.load(Ordering::Relaxed), "links {links}");
        assert!(!said.iter().any(|m| matches!(m, Message::Close { .. })));
    }
}

#[test]
fn replaced_worker_with_low_handle_cap_does_not_livelock() {
    // Arrange: one folder hangs on open, handle_cap = 1, 2 workers.
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(12, 500)));
    let victim = folder_with(&sim, 1);
    let mut faults = Faults::default();
    faults.set(victim, Fault::HangOnOpen);
    let scan = Arc::new(
        Scan::new(
            MemFs::with_faults(Arc::clone(&sim), faults),
            PathBuf::from("/"),
            ScanOptions::default(),
        )
        .with_handle_cap(1),
    );
    let (send, receive) = tss_scan::queue::bounded(4_096);

    // Act
    tss_scan::start(Arc::clone(&scan), 2, Duration::from_millis(100), send).expect("start");
    let started = std::time::Instant::now();
    let mut taken = Vec::new();
    let mut timed_out = 0usize;
    let mut closed = 0usize;
    while !scan.is_done() {
        let _ = receive.take(&mut taken, Duration::from_millis(50));
        for m in taken.drain(..) {
            if let Message::Close { status, .. } = m {
                closed += 1;
                if matches!(status, DirStatus::Unreadable { error, .. } if error == tss_os::errno::TIMED_OUT) {
                    timed_out += 1;
                }
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "handle_cap livelocked after worker replacement!"
        );
    }
    let _ = receive.try_take(&mut taken);
    for m in taken.drain(..) {
        if let Message::Close { status, .. } = m {
            closed += 1;
            if matches!(status, DirStatus::Unreadable { error, .. } if error == tss_os::errno::TIMED_OUT) {
                timed_out += 1;
            }
        }
    }

    // Assert
    assert!(scan.is_done());
    assert!(timed_out >= 1);
    assert!(closed >= 2);
}

#[test]
fn late_returning_skipped_open_root_does_not_emit_root_message() {
    struct DelayedRoot {
        fs: MemFs,
        delay: Duration,
    }
    impl Backend for DelayedRoot {
        type Dir = MemDir;
        type Listing = MemListing;

        fn open_root(&self, path: &Path) -> io::Result<(MemDir, RawEntry)> {
            std::thread::sleep(self.delay);
            self.fs.open_root(path)
        }
        fn open_child(&self, parent: &MemDir, child: Child<'_>) -> io::Result<MemDir> {
            self.fs.open_child(parent, child)
        }
        fn follow(&self, dir: &MemDir, name: &[u8]) -> io::Result<RawEntry> {
            self.fs.follow(dir, name)
        }
        fn list(&self, dir: &MemDir) -> io::Result<MemListing> {
            self.fs.list(dir)
        }
        fn read_batch(&self, dir: &MemDir, l: &mut MemListing, out: &mut EntryBatch) -> io::Result<bool> {
            self.fs.read_batch(dir, l, out)
        }
        fn stat_batch(&self, dir: &MemDir, batch: &mut EntryBatch) -> io::Result<()> {
            self.fs.stat_batch(dir, batch)
        }
    }

    // Arrange: open_root takes 1.5 s. Give-up comes at 3 * 100 ms after the
    // watchdog first sees the call, and it looks every 250 ms: by 800 ms at
    // the latest, well before the call returns.
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(13, 200)));
    let scan = Arc::new(Scan::new(
        DelayedRoot {
            fs: MemFs::new(Arc::clone(&sim)),
            delay: Duration::from_millis(1_500),
        },
        PathBuf::from("/"),
        ScanOptions::default(),
    ));
    let (send, receive) = tss_scan::queue::bounded(4_096);

    // Act
    tss_scan::start(Arc::clone(&scan), 1, Duration::from_millis(100), send).expect("start");
    let mut log = Vec::new();
    let mut taken = Vec::new();
    while receive.take(&mut taken, Duration::from_secs(10)).is_ok() {
        log.append(&mut taken);
    }
    // Wait long enough for the delayed open_root to return and ensure no Message::Root arrives.
    std::thread::sleep(Duration::from_millis(600));

    // Assert
    assert!(
        !log.iter().any(|m| matches!(m, Message::Root { .. })),
        "late open_root must not emit Message::Root after Close: {log:?}"
    );
    assert!(
        log.iter().any(|m| matches!(
            m,
            Message::Close {
                dir: DirId::ROOT,
                status: DirStatus::Unreadable { error, .. }
            } if *error == tss_os::errno::TIMED_OUT
        )),
        "root must have been closed as TIMED_OUT: {log:?}"
    );
}

#[test]
fn memfs_open_root_honors_faults_and_dir_cursor_is_one_shot() {
    // Arrange
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(14, 100)));
    let mut faults = Faults::default();
    faults.set(EntryId::ROOT, Fault::Vanish);
    let vanish_fs = MemFs::with_faults(Arc::clone(&sim), faults);

    // Act & Assert: open_root honors Fault::Vanish.
    assert!(vanish_fs.open_root(Path::new("/")).is_err());

    // Act & Assert: second list() on same MemDir does not rewind.
    let fs = MemFs::new(Arc::clone(&sim));
    let (dir, _) = fs.open_root(Path::new("/")).expect("open");
    let mut l1 = fs.list(&dir).expect("l1");
    let mut b1 = EntryBatch::default();
    while fs.read_batch(&dir, &mut l1, &mut b1).expect("r1") {}
    assert!(!b1.is_empty());

    let mut l2 = fs.list(&dir).expect("l2");
    let mut b2 = EntryBatch::default();
    while fs.read_batch(&dir, &mut l2, &mut b2).expect("r2") {}
    assert!(b2.is_empty(), "MemDir cursor must be one-shot like native OS handles");
}
