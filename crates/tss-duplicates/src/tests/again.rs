//! A search begun again with the same readers ([`Finder::start_over`]),
//! while they have a big file in hand.

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};

use super::*;
use crate::cache::HashCache;

/// Where a file held is stopped: from here its blocks are read on a thread
/// of their own. Earlier, a hashing thread would wait at the gate, perhaps
/// one in the middle of another group, whose work they share.
const HELD_FROM: u64 = 960 << 10;

/// The disk, counting the bytes read, a file named `held` stopped at
/// [`HELD_FROM`] until let go; then, if told to, the read panics, once.
#[derive(Default)]
struct Gate {
    held: Mutex<(Option<&'static str>, bool)>,
    changed: Condvar,
    then_panics: AtomicBool,
    read: AtomicU64,
}

impl Gate {
    fn holding(name: &'static str) -> Arc<Gate> {
        Arc::new(Gate {
            held: Mutex::new((Some(name), false)),
            ..Gate::default()
        })
    }

    fn wait_until_reached(&self) {
        let mut held = self.held.lock().expect("the gate");
        while !held.1 {
            held = self.changed.wait(held).expect("the gate");
        }
    }

    fn open_gate(&self) {
        self.held.lock().expect("the gate").0 = None;
        self.changed.notify_all();
    }
}

/// Lets the file held go as the test ends, failed or not: a reader waiting
/// at the gate would keep the test's process from ending.
struct LetGo(Arc<Gate>);

impl Drop for LetGo {
    fn drop(&mut self) {
        self.0.open_gate();
    }
}

impl Source for Gate {
    type File = (PathBuf, fs::File);

    fn open(&self, path: &Path) -> io::Result<Opened<Self::File>> {
        let o = Disk.open(path)?;
        Ok(Opened {
            file: (path.to_owned(), o.file),
            identity: o.identity,
            len: o.len,
            stamp: o.stamp,
        })
    }

    fn look(&self, path: &Path) -> io::Result<Option<crate::Looked>> {
        Disk.look(path)
    }

    fn read_at(&self, (path, file): &mut Self::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut held = self.held.lock().expect("the gate");
        let waits = offset >= HELD_FROM && held.0.is_some_and(|name| path.ends_with(name));
        while waits && held.0.is_some() {
            held.1 = true;
            self.changed.notify_all();
            held = self.changed.wait(held).expect("the gate");
        }
        drop(held);
        assert!(
            !(waits && self.then_panics.swap(false, Ordering::Relaxed)),
            "a reader's panic, made by the test"
        );
        let n = Disk.read_at(file, offset, buf)?;
        self.read.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// Two files alike of each of `sizes`, in `dir`: a size group for each.
fn pairs(dir: &Path, sizes: &[usize]) -> Vec<Vec<Candidate>> {
    sizes
        .iter()
        .map(|&size| {
            ["one", "two"]
                .map(|which| {
                    let name = format!("{size} {which}");
                    let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
                    fs::write(dir.join(&name), bytes).expect("a file");
                    Candidate {
                        path: dir.join(&name),
                        ..candidate(&name, size as u64)
                    }
                })
                .to_vec()
        })
        .collect()
}

fn readers(source: &Arc<Gate>, readers: usize, cache: &Path) -> Finder {
    let reading = Reading {
        cache: Some(Arc::new(HashCache::at(cache.to_owned()))),
        ..Reading::default()
    };
    Finder::start(Arc::clone(source), readers, reading).expect("readers")
}

/// The next thing found, within ten seconds: a reader stuck at the gate
/// fails the test, not hangs it.
fn found(finder: &mut Finder) -> Option<Found> {
    let start = std::time::Instant::now();
    while start.elapsed().as_secs() < 10 {
        if let Some(found) = finder.try_found() {
            return Some(found);
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    None
}

/// The next size group's size, and how many files it found alike.
fn next(finder: &mut Finder) -> (u64, usize) {
    match found(finder) {
        Some(Found::Group { size, result, .. }) => (size, result.groups.iter().map(|g| g.members.len()).sum()),
        other => panic!("a size group: {other:?}"),
    }
}

const BIG: usize = 3 << 20;
const BIG_TWO: &str = "3145728 two";
const SMALL: usize = 1 << 20;

#[test]
fn a_search_begun_again_waits_only_for_the_size_in_hand_and_no_byte_is_read_twice() {
    // Arrange: what one search of the same files reads; then two readers,
    // one stopped part way through the big files, the small ones done.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let groups = pairs(dir.path(), &[BIG, SMALL]);
    let once = Arc::new(Gate::default());
    let mut alone = readers(&once, 2, &dir.path().join("alone.bin"));
    for g in groups.clone() {
        alone.give(Job::Group(g));
    }
    let mut all = [next(&mut alone), next(&mut alone)];
    all.sort_unstable();
    let source = Gate::holding(BIG_TWO);
    let _let_go = LetGo(Arc::clone(&source));
    let mut finder = readers(&source, 2, &dir.path().join("hashes.bin"));
    finder.give(Job::Group(groups[0].clone()));
    source.wait_until_reached();
    finder.give(Job::Group(groups[1].clone()));
    let before = next(&mut finder);

    // Act: the same asked again; the small files come while the big ones
    // are still held, then those, let go.
    finder.start_over();
    for g in groups {
        finder.give(Job::Group(g));
    }
    let meanwhile = next(&mut finder);
    let waits = finder.try_found().is_none();
    source.open_gate();
    let after = next(&mut finder);

    // Assert
    assert_eq!(all, [(SMALL as u64, 2), (BIG as u64, 2)]);
    assert_eq!(
        (before, meanwhile, after),
        ((SMALL as u64, 2), (SMALL as u64, 2), (BIG as u64, 2))
    );
    assert!(waits, "the big files came while a reader still had them");
    assert_eq!(source.read.load(Ordering::Relaxed), once.read.load(Ordering::Relaxed));
}

#[test]
fn jobs_still_queued_as_a_search_is_begun_again_are_never_done_however_often_it_is() {
    // Arrange: what the big files alone take to read; then one reader,
    // stopped at them, the small ones queued.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let mut groups = pairs(dir.path(), &[BIG, SMALL]);
    let big = Arc::new(Gate::default());
    let mut alone = readers(&big, 1, &dir.path().join("alone.bin"));
    alone.give(Job::Group(groups[0].clone()));
    next(&mut alone);
    let source = Gate::holding(BIG_TWO);
    let _let_go = LetGo(Arc::clone(&source));
    let mut finder = readers(&source, 1, &dir.path().join("hashes.bin"));
    for g in groups.clone() {
        finder.give(Job::Group(g));
    }
    source.wait_until_reached();

    // Act: begun again twice, the second time without the small files, and
    // with one small file to hash whole.
    finder.start_over();
    for g in groups.clone() {
        finder.give(Job::Group(g));
    }
    finder.start_over();
    let small = groups.pop().expect("the small files");
    finder.give(Job::Group(groups.pop().expect("the big files")));
    let whole = finder.give_whole(small[..1].to_vec());
    source.open_gate();
    let all: Vec<Found> = (0..=whole).filter_map(|_| found(&mut finder)).collect();

    // Assert: what was asked last, and nothing else.
    let groups = all.iter().filter(|f| matches!(f, Found::Group { .. })).count();
    assert_eq!((all.len(), groups), (2, 1), "{all:?}");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(finder.try_found().is_none());
    let read = |g: &Gate| g.read.load(Ordering::Relaxed);
    assert_eq!(
        read(&source),
        read(&big) + SMALL as u64,
        "the big files, and one small one"
    );
}

#[test]
fn a_reader_that_panics_on_what_it_had_in_hand_holds_nothing_back_from_the_search_begun_again() {
    // Arrange: a reader stopped at the big files, which then panics.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let groups = pairs(dir.path(), &[BIG]);
    let source = Gate::holding(BIG_TWO);
    let _let_go = LetGo(Arc::clone(&source));
    source.then_panics.store(true, Ordering::Relaxed);
    let mut finder = readers(&source, 2, &dir.path().join("hashes.bin"));
    finder.give(Job::Group(groups[0].clone()));
    source.wait_until_reached();

    // Act
    finder.start_over();
    finder.give(Job::Group(groups[0].clone()));
    source.open_gate();
    let found = next(&mut finder);

    // Assert
    assert_eq!(found, (BIG as u64, 2));
}
