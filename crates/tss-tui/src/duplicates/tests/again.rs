//! A search run again behind the list it made: as a fresh scan of
//! everything takes the tree's place, or a folder is scanned again. Over a
//! real folder, its watch fed by the test, through frames as the loop draws
//! them.

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};

use tss_duplicates::{HashStore, Identity, Looked, Opened, Source};

use super::*;

/// Where a file held is stopped: from here its blocks are read on a thread
/// of their own. Earlier, a hashing thread would wait at the gate, perhaps
/// one in the middle of another group, whose work they share.
const HELD_FROM: u64 = 960 << 10;

/// The disk, counting the bytes read of each file, one of them held at a
/// gate from [`HELD_FROM`] on: a big file still being read.
#[derive(Default)]
struct Gated {
    read: Mutex<HashMap<PathBuf, u64>>,
    /// The name held, and whether a reader waits at it.
    held: Mutex<(Option<&'static str>, bool)>,
    changed: Condvar,
}

impl Gated {
    /// Lets the file held go.
    fn open_gate(&self) {
        self.held.lock().expect("the gate").0 = None;
        self.changed.notify_all();
    }

    fn waited_at(&self) -> bool {
        self.held.lock().expect("the gate").1
    }

    /// What was read of each file, by its name.
    fn read(&self) -> HashMap<String, u64> {
        let read = self.read.lock().expect("the counts");
        read.iter()
            .map(|(p, n)| (p.file_name().expect("a name").to_string_lossy().into_owned(), *n))
            .collect()
    }
}

impl Source for Gated {
    type File = (PathBuf, std::fs::File);
    const OPENS_AT_ONCE: usize = Disk::OPENS_AT_ONCE;
    const LOOKS_AT_ONCE: usize = Disk::LOOKS_AT_ONCE;

    fn open(&self, path: &Path) -> io::Result<Opened<Self::File>> {
        let o = Disk.open(path)?;
        Ok(Opened {
            file: (path.to_owned(), o.file),
            identity: o.identity,
            len: o.len,
            stamp: o.stamp,
        })
    }

    fn look(&self, path: &Path) -> io::Result<Option<Looked>> {
        Disk.look(path)
    }

    fn read_at(&self, (path, file): &mut Self::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut held = self.held.lock().expect("the gate");
        while offset >= HELD_FROM && held.0.is_some_and(|name| path.ends_with(name)) {
            held.1 = true;
            held = self.changed.wait(held).expect("the gate");
        }
        drop(held);
        let n = Disk.read_at(file, offset, buf)?;
        *self.read.lock().expect("the counts").entry(path.clone()).or_default() += n as u64;
        Ok(n)
    }

    fn data(&self, (_, file): &Self::File, identity: Identity) -> Option<(u64, u64)> {
        Disk.data(file, identity)
    }

    fn data_at(&self, path: &Path, identity: Identity, len: u64) -> Option<io::Result<Option<(u64, u64)>>> {
        Disk.data_at(path, identity, len)
    }
}

/// A folder of copies, searched: the interface over it, what feeds its
/// watch, what its rescans send, and its readers' source.
struct Home {
    dir: tempfile::TempDir,
    root: PathBuf,
    app: App,
    feed: tss_watch::WatchFeed,
    sent: Arc<Mutex<Vec<tss_scan::Message>>>,
    source: Arc<Gated>,
}

/// - `films/big one.iso` and `films/big two.iso`, 6 MiB, the same;
/// - `a.bin` and `kept/a again.bin`, 3 MiB, the same;
/// - `c.bin` and `kept/c again.bin`, 2 MiB, the same;
/// - `photos` and `photos copy`, two photos each, the same.
fn fill(root: &Path) {
    let put = |rel: &str, bytes: Vec<u8>| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folders");
        std::fs::write(path, bytes).expect("a file");
    };
    for name in ["films/big one.iso", "films/big two.iso"] {
        put(name, bytes(1, 6 << 20));
    }
    for name in ["a.bin", "kept/a again.bin"] {
        put(name, bytes(2, 3 << 20));
    }
    for name in ["c.bin", "kept/c again.bin"] {
        put(name, bytes(3, 2 << 20));
    }
    for folder in ["photos", "photos copy"] {
        put(&format!("{folder}/p1.jpg"), bytes(4, (1 << 20) + 10));
        put(&format!("{folder}/p2.jpg"), bytes(5, (1 << 20) + 20));
    }
    // The tree keeps times in seconds: what a test writes later is of
    // another.
    let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3_600);
    for at in ["films", "kept", "photos", "photos copy"] {
        for e in std::fs::read_dir(root.join(at)).expect("a folder").flatten() {
            tss_os::fs::set_modified(&e.path(), hour_ago).expect("its time set");
        }
    }
    older(
        root,
        &["a.bin", "c.bin", "films/big one.iso", "photos/p1.jpg", "photos/p2.jpg"],
    );
}

/// The groups of [`fill`]'s copies, by their names.
fn all_groups() -> BTreeSet<Vec<String>> {
    [
        ["big one.iso", "big two.iso"],
        ["a again.bin", "a.bin"],
        ["c again.bin", "c.bin"],
        ["photos", "photos copy"],
    ]
    .map(|g| g.map(str::to_owned).to_vec())
    .into()
}

impl Home {
    /// The tab over a folder [`fill`]ed, its search not yet begun, holding
    /// the file named `held` part way.
    fn new(held: Option<&'static str>) -> Home {
        Home::over(held, fill)
    }

    /// The same, over what `fill` makes.
    fn over(held: Option<&'static str>, fill: impl Fn(&Path)) -> Home {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        fill(&root);
        let (engine, ids) = crate::testing::on_disk(&root);
        let sent: Arc<Mutex<Vec<tss_scan::Message>>> = Arc::default();
        let rescanner = crate::testing::DiskRescanner {
            root: root.clone(),
            ids: ids.into(),
            sent: Arc::clone(&sent),
        };
        let (watch, feed) = tss_watch::Watch::manual(&root, tss_watch::Reach::Whole);
        let source = Arc::new(Gated {
            held: Mutex::new((held, false)),
            ..Gated::default()
        });
        // Hashes remembered from search to search, as the app does.
        let store = Arc::new(HashStore::at(dir.path().join("hashes.bin")));
        let reads = Arc::clone(&source);
        let finder: crate::duplicates::StartFinder = Box::new(move || {
            let reading = Reading {
                cache: Some(store.hold()),
                ..Reading::default()
            };
            Finder::start(Arc::clone(&reads), 2, reading)
        });
        let trash = dir.path().join("trash");
        let protect = || tss_delete::Protect::new(None, &root, &[]);
        let app = App::new(
            engine,
            Options {
                tab: Tab::Duplicates,
                ..Options::default()
            },
        )
        .with_rescanner(Box::new(rescanner))
        .with_watch(watch)
        .with_finder(finder)
        .with_changes(crate::delete::Changes {
            deleter: Some(Arc::new(tss_delete::Deleter::new(
                tss_delete::Mode::Folder(trash.clone()),
                protect(),
                tss_delete::Journal::at(trash.with_extension("journal")),
            ))),
            replacer: Some(Arc::new(tss_duplicates::replace::Replacer::new(
                protect(),
                tss_delete::Journal::at(trash.with_extension("replacing")),
            ))),
            between: None,
        });
        Home {
            dir,
            root,
            app,
            feed,
            sent,
            source,
        }
    }

    /// A pass of the loop, its clock going on: the frame.
    fn pass(&mut self) -> Vec<String> {
        let mut buf = Buffer::empty(AREA);
        self.app.now += 0.05;
        pass(&mut self.app, &mut buf);
        std::thread::sleep(Duration::from_millis(2));
        screen_rows(&buf)
    }

    /// Passes until `done`, giving `each` every frame.
    fn until(&mut self, done: impl Fn(&Home) -> bool, mut each: impl FnMut(&Home, &[String])) {
        let start = Instant::now();
        loop {
            let screen = self.pass();
            each(self, &screen);
            if done(self) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "{}", screen.join("\n"));
        }
    }

    fn settled(&self) -> bool {
        self.app.dupes.as_ref().is_some_and(|d| d.settled() && d.done())
    }

    /// The OS loses track, so everything is scanned again, folders made
    /// since numbering the rest anew; until that takes the tree's place.
    fn scanned_again(&mut self) {
        for new in ["0/0", "films/0", "kept/0"] {
            std::fs::create_dir_all(self.root.join(new)).expect("a folder");
        }
        self.feed.send(tss_watch::Changes {
            rescan_all: true,
            ..tss_watch::Changes::default()
        });
        self.app.watch_tick();
        self.app.now += 1.0;
        self.app.watch_tick();
        assert!(self.app.incoming.is_some(), "everything is scanned again");
        self.app.scan_finished();
        self.until(|h| h.app.incoming.is_none(), |_, _| {});
    }

    /// The groups listed, by their copies' names.
    fn groups(&self) -> BTreeSet<Vec<String>> {
        names_of(&self.app).into_iter().filter(|g| g.len() >= 2).collect()
    }

    /// The path the line chosen names.
    fn chosen(&self) -> Option<PathBuf> {
        under_cursor(&self.app).first().and_then(|&i| self.app.os_path(i))
    }

    /// A key, then a frame's status bar.
    fn said(&mut self, key: KeyCode) -> String {
        self.app.handle(&Event::Key(KeyEvent::new(key, KeyModifiers::NONE)));
        self.pass().pop().unwrap_or_default()
    }

    /// Puts the cursor on the copy named `name`, its group opened.
    fn choose_copy(&mut self, name: &str) {
        let holds = |g: &Listed| g.copies.iter().any(|c| c.name == name.as_bytes());
        choose(&mut self.app, |r, l| matches!(r, Row::Group(g) if holds(&l[*g])));
        self.said(KeyCode::Right);
        choose(
            &mut self.app,
            |r, l| matches!(r, Row::Copy(g, c) if l[*g].copies[*c].name == name.as_bytes()),
        );
    }

    /// Fails unless the frame lists every group of `groups`, with the tab's
    /// spinner turning until its search has ended.
    fn shows(&self, screen: &[String], groups: &BTreeSet<Vec<String>>, when: &str) {
        let listed = self.groups();
        assert!(
            groups.is_subset(&listed),
            "{when}: {listed:?} on\n{}",
            screen.join("\n")
        );
        for row in groups {
            assert!(
                screen.iter().any(|line| row.iter().any(|name| line.contains(name))),
                "{when}: no line for {row:?} on\n{}",
                screen.join("\n")
            );
        }
        let bar = &screen[0];
        let done = self.app.dupes.as_ref().is_some_and(Dupes::done);
        assert_eq!(spinning(bar), !done, "{when}: {bar}");
    }
}

/// What a search of an identical folder, left alone, reads of each file.
fn read_by_one_search() -> HashMap<String, u64> {
    let mut home = Home::new(None);
    home.until(Home::settled, |_, _| {});
    home.source.read()
}

#[test]
fn as_a_fresh_scan_takes_the_trees_place_the_list_stays_and_the_search_run_again_reads_nothing() {
    // Arrange: the search done, a copy chosen in its group.
    let mut home = Home::new(None);
    home.until(Home::settled, |_, _| {});
    home.choose_copy("c again.bin");
    let (groups, chosen, read) = (home.groups(), home.chosen(), home.source.read());

    // Act: every frame from the fresh tree's first until the search is done.
    home.scanned_again();
    let mut frames = 0;
    home.until(Home::settled, |home, screen| {
        frames += 1;
        home.shows(screen, &all_groups(), &format!("frame {frames}"));
        assert_eq!(home.chosen(), chosen, "frame {frames}");
    });

    // Assert: it was searched again, and nothing was read for it.
    assert_eq!(groups, all_groups());
    assert_eq!(chosen, Some(home.root.join("kept/c again.bin")));
    assert!(frames > 1, "it was searched again");
    assert_eq!(home.groups(), all_groups());
    assert_eq!(home.source.read(), read);
}

#[test]
fn a_fresh_scan_part_way_through_the_search_keeps_what_was_found_and_no_file_is_read_twice() {
    // Arrange: the biggest files being read, the rest already found.
    let mut home = Home::new(Some("big two.iso"));
    let found: BTreeSet<Vec<String>> = all_groups()
        .into_iter()
        .filter(|g| g[0].starts_with("a ") || g[0].starts_with("c "))
        .collect();
    let have = found.clone();
    home.until(|h| h.source.waited_at() && have.is_subset(&h.groups()), |_, _| {});

    // Act: the fresh tree comes, and the search goes on over it for a
    // while, the big files still being read; then to its end.
    home.scanned_again();
    let mut frames = 0;
    for _ in 0..100 {
        let screen = home.pass();
        frames += 1;
        home.shows(&screen, &found, &format!("frame {frames}"));
    }
    home.source.open_gate();
    home.until(Home::settled, |home, screen| {
        frames += 1;
        home.shows(screen, &found, &format!("frame {frames}"));
    });

    // Assert: every copy found, and no more read than by one search.
    assert_eq!(home.groups(), all_groups());
    assert_eq!(home.source.read(), read_by_one_search());
}

#[test]
fn copies_gone_or_changed_unseen_leave_the_list_as_the_fresh_tree_comes() {
    // Arrange: the search done, a copy chosen below the folders; then,
    // unseen, one copy deleted, and one photo of a folder of copies
    // replaced with another as long.
    let mut home = Home::new(None);
    home.until(Home::settled, |_, _| {});
    home.choose_copy("a again.bin");
    let chosen = home.chosen();
    std::fs::remove_file(home.root.join("kept/c again.bin")).expect("deleted");
    std::fs::write(home.root.join("photos copy/p2.jpg"), bytes(9, (1 << 20) + 20)).expect("rewritten");
    let left: BTreeSet<Vec<String>> = all_groups()
        .into_iter()
        .filter(|g| g[0].starts_with("a ") || g[0].starts_with("big"))
        .collect();

    // Act
    home.scanned_again();
    let mut frames = 0;
    home.until(Home::settled, |home, screen| {
        frames += 1;
        home.shows(screen, &left, &format!("frame {frames}"));
        let listed = home.groups();
        let gone = |name: &str| !listed.iter().flatten().any(|n| n == name);
        assert!(gone("c.bin") && gone("photos"), "frame {frames}: {listed:?}");
        assert_eq!(home.chosen(), chosen, "frame {frames}: the lines above it went");
    });

    // Assert: the photo left alone is still a copy, by itself.
    let photo = ["p1.jpg", "p1.jpg"].map(str::to_owned).to_vec();
    assert_eq!(home.groups(), left.into_iter().chain([photo]).collect());
}

#[test]
fn until_the_search_run_again_is_done_a_listed_file_can_be_deleted_and_a_folder_says_to_wait() {
    // Arrange: the search done, then run again over a fresh tree, held part
    // way through it by a file made since.
    let mut home = Home::new(None);
    home.until(Home::settled, |_, _| {});
    for name in ["new one.iso", "new two.iso"] {
        std::fs::write(home.root.join("films").join(name), bytes(7, 5 << 20)).expect("a file");
    }
    *home.source.held.lock().expect("the gate") = (Some("new two.iso"), false);
    home.scanned_again();
    home.until(|h| h.source.waited_at(), |_, _| {});

    // Act: d on a folder of copies, then c; d and y on a file.
    choose(&mut home.app, |r, l| matches!(r, Row::Group(g) if l[*g].folder));
    let folder = [KeyCode::Char('d'), KeyCode::Char('c')].map(|k| (home.said(k), home.app.overlay.is_none()));
    home.choose_copy("a again.bin");
    home.said(KeyCode::Char('d'));
    crate::testing::until_asking(&mut home.app);
    home.said(KeyCode::Char('y'));
    let start = Instant::now();
    while crate::delete::poll(&mut home.app) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
    home.pass();
    let listed = home.groups();
    home.source.open_gate();
    home.until(Home::settled, |_, _| {});

    // Assert: the folder waits, and says so; the file alone went, off the
    // list at once and for good.
    for (said, closed) in folder {
        assert!(closed && said.contains("still being searched again"), "{said}");
    }
    assert!(!home.root.join("kept/a again.bin").exists());
    assert!(home.dir.path().join("trash/a again.bin").exists());
    assert!(home.root.join("a.bin").exists() && home.root.join("kept/c again.bin").exists());
    let a = ["a again.bin", "a.bin"].map(str::to_owned).to_vec();
    let new = ["new one.iso", "new two.iso"].map(str::to_owned).to_vec();
    assert!(!listed.contains(&a), "{listed:?}");
    let end = all_groups().into_iter().filter(|g| *g != a).chain([new]).collect();
    assert_eq!(home.groups(), end);
}

#[test]
fn a_folder_scanned_again_part_way_through_the_search_or_after_it_leaves_the_list_on_screen() {
    for part_way in [true, false] {
        // Arrange: the search done, or its biggest files still being read.
        let mut home = Home::new(part_way.then_some("big two.iso"));
        let found: BTreeSet<Vec<String>> = all_groups()
            .into_iter()
            .filter(|g| !part_way || g[0].starts_with("a ") || g[0].starts_with("c "))
            .collect();
        let have = found.clone();
        home.until(
            |h| have.is_subset(&h.groups()) && if part_way { h.source.waited_at() } else { h.settled() },
            |_, _| {},
        );
        let read = home.source.read();

        // Act: r on the folder of films; a few frames while it is scanned;
        // its scan's end; and on until the search is.
        let films = model::dir_at(home.app.tree().expect("a tree"), &home.root.join("films")).expect("films");
        home.app.rescan(films);
        for i in 0..5 {
            let screen = home.pass();
            let listed = home.groups();
            assert!(found.is_subset(&listed), "part way {part_way}, frame {i}: {listed:?}");
            assert!(
                screen.iter().any(|l| l.contains("a.bin")),
                "part way {part_way}, frame {i}:\n{}",
                screen.join("\n")
            );
        }
        // Meanwhile a copy elsewhere can be marked; one being scanned, once
        // it has been.
        let mark = |home: &mut Home, name: &str| {
            home.choose_copy(name);
            let said = home.said(KeyCode::Char(' '));
            (home.app.marks.len(), said)
        };
        let elsewhere = mark(&mut home, "a again.bin");
        let scanned = (!part_way).then(|| mark(&mut home, "big two.iso"));
        home.app.marks.clear();
        assert_eq!(elsewhere.0, 1, "part way {part_way}: {}", elsewhere.1);
        if let Some((marked, said)) = scanned {
            assert!(marked == 1 && said.contains("being scanned again"), "{marked}: {said}");
        }
        for m in home.sent.lock().expect("the messages").drain(..) {
            home.app.scanning_engine().apply(m);
        }
        home.app.scan_finished();
        home.source.open_gate();
        home.until(Home::settled, |home, screen| {
            home.shows(screen, &found, &format!("part way {part_way}, scanned"));
        });

        // Assert: everything found, nothing read twice.
        assert_eq!(home.groups(), all_groups(), "part way {part_way}");
        let once = if part_way { read_by_one_search() } else { read };
        assert_eq!(home.source.read(), once, "part way {part_way}");
    }
}

#[test]
fn with_a_filter_in_force_a_fresh_scan_changes_neither_what_the_list_shows_nor_the_line_chosen() {
    // Arrange: only .bin files shown, the second group's line chosen.
    let mut home = Home::new(None);
    home.app.set_filter(tss_filter::Filter {
        include: "*.bin".to_owned(),
        ..tss_filter::Filter::default()
    });
    home.until(Home::settled, |_, _| {});
    home.said(KeyCode::Down);
    let (groups, chosen) = (home.groups(), home.chosen());

    // Act
    home.scanned_again();
    let mut frames = Vec::new();
    home.until(Home::settled, |home, _| frames.push((home.groups(), home.chosen())));

    // Assert
    let bins: BTreeSet<Vec<String>> = [["a again.bin", "a.bin"], ["c again.bin", "c.bin"]]
        .map(|g| g.map(str::to_owned).to_vec())
        .into();
    assert_eq!(groups, bins);
    assert!(chosen.is_some());
    for (i, frame) in frames.iter().enumerate() {
        assert_eq!(frame, &(bins.clone(), chosen.clone()), "frame {i} of {}", frames.len());
    }
}

#[test]
fn a_copy_deleted_while_the_fresh_trees_folders_are_matched_isnt_listed_there() {
    // Arrange: the search done, everything scanned again, and its folders
    // matched, though not yet taken in; a copy chosen.
    let mut home = Home::new(None);
    home.until(Home::settled, |_, _| {});
    home.choose_copy("a again.bin");
    home.feed.send(tss_watch::Changes {
        rescan_all: true,
        ..tss_watch::Changes::default()
    });
    home.app.watch_tick();
    home.app.now += 1.0;
    home.app.watch_tick();
    home.app.scan_finished();
    std::thread::sleep(Duration::from_millis(200));

    // Act: d and y; the delete runs; the fresh tree comes.
    home.app
        .handle(&Event::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE)));
    crate::testing::until_asking(&mut home.app);
    let behind = home.app.incoming.is_some();
    home.said(KeyCode::Char('y'));
    let start = Instant::now();
    while crate::delete::poll(&mut home.app) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let a = ["a again.bin", "a.bin"].map(str::to_owned).to_vec();
    let mut listed = Vec::new();
    home.until(
        |h| h.app.incoming.is_none(),
        |h, _| listed.push(h.groups().contains(&a)),
    );
    listed.push(home.groups().contains(&a));

    // Assert
    assert!(behind, "the dialog opened with the fresh tree still to come");
    assert!(!home.root.join("kept/a again.bin").exists());
    assert!(!listed.contains(&true), "{listed:?}");
}

#[test]
fn when_more_changes_than_are_kept_come_at_once_the_search_is_run_again_reading_nothing() {
    // Arrange: the search done, beside a folder of more files than the
    // engine's feed keeps changes.
    let mut home = Home::new(None);
    let many = home.root.join("many");
    std::fs::create_dir_all(&many).expect("a folder");
    for i in 0..tss_ingest::KEPT + 50 {
        std::fs::write(many.join(format!("n{i}")), b"x").expect("a file");
    }
    home.scanned_again();
    home.until(Home::settled, |_, _| {});
    let read = home.source.read();

    // Act: every one of its files taken out, one change each.
    let dir = model::dir_at(home.app.tree().expect("a tree"), &many).expect("many");
    for _ in 0..tss_ingest::KEPT + 50 {
        assert!(home.app.engine.forget_files(dir, &[0]));
    }
    home.until(Home::settled, |_, _| {});

    // Assert
    assert_eq!(home.groups(), all_groups());
    assert_eq!(home.source.read(), read);
}

/// - `trip` and `trip copy`: two photos and a small note in `day`, an empty
///   file and a small list beside it, the same;
/// - `loose.jpg`, the same as one of those photos;
/// - `a.bin`, `kept/a two.bin` and `kept/a three.bin`, 3 MiB, the same;
/// - `c.bin` and `kept/c two.bin`, 2 MiB, the same.
fn fill_to_link(root: &Path) {
    let put = |rel: &str, bytes: Vec<u8>| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folders");
        std::fs::write(path, bytes).expect("a file");
    };
    for trip in ["trip", "trip copy"] {
        put(&format!("{trip}/day/p1.jpg"), bytes(4, (1 << 20) + 10));
        put(&format!("{trip}/day/p2.jpg"), bytes(5, (4 << 20) + 20));
        put(&format!("{trip}/day/note.txt"), bytes(6, 40_000));
        put(&format!("{trip}/list.txt"), bytes(7, 30_000));
        put(&format!("{trip}/empty"), Vec::new());
    }
    put("loose.jpg", bytes(4, (1 << 20) + 10));
    for name in ["a.bin", "kept/a two.bin", "kept/a three.bin"] {
        put(name, bytes(2, 3 << 20));
    }
    for name in ["c.bin", "kept/c two.bin"] {
        put(name, bytes(3, 2 << 20));
    }
    older(root, &["a.bin", "c.bin", "trip/day/p1.jpg", "trip/day/p2.jpg"]);
}

#[test]
fn copies_linked_take_what_they_wasted_off_the_tabs_total_at_once_and_it_never_comes_back() {
    // What is linked, by a name in its group, and whether only that copy.
    let cases: [(&str, &[(&str, bool)]); 6] = [
        ("a group of two files", &[("c.bin", false)]),
        ("a group of three", &[("a.bin", false)]),
        ("one copy of three", &[("a three.bin", true)]),
        ("a folder", &[("trip copy", false)]),
        ("a folder, then files", &[("trip copy", false), ("a.bin", false)]),
        ("files, then a folder", &[("c.bin", false), ("trip copy", false)]),
    ];
    // Side by side: each waits on its own clock.
    let wrong: Vec<String> = std::thread::scope(|s| {
        let running = cases.map(|(case, links)| s.spawn(move || linked(case, links)));
        running
            .into_iter()
            .flat_map(|r| r.join().expect("a case run"))
            .collect()
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// Links each of `links` in turn, a group's copies by a name in it or only
/// the copy of that name: what the tab, or the folder, then shows that a
/// fresh look at the disk doesn't.
fn linked(case: &str, links: &[(&str, bool)]) -> Vec<String> {
    let mut wrong = Vec::new();
    // With the OS saying nothing of it, saying which folders changed,
    // and with everything being scanned again since before.
    for (told, behind) in [(false, false), (true, false), (true, true)] {
        // Arrange: the search done.
        let mut home = Home::over(None, fill_to_link);
        home.until(Home::settled, |_, _| {});
        if behind {
            home.feed.send(tss_watch::Changes {
                rescan_all: true,
                ..tss_watch::Changes::default()
            });
            home.app.watch_tick();
            assert!(home.app.incoming.is_some(), "everything being scanned again");
        }
        let low = |h: &Home| h.app.dupes.as_ref().map_or(0, |d| d.low);
        let mut seen = vec![("before".to_owned(), low(&home), String::new())];
        for &(name, alone) in links {
            // Act: L, then y; the job runs to its end.
            if alone {
                home.choose_copy(name);
            } else {
                let holds = |g: &Listed| g.copies.iter().any(|c| c.name == name.as_bytes());
                choose(&mut home.app, |r, l| matches!(r, Row::Group(g) if holds(&l[*g])));
            }
            home.said(KeyCode::Char('L'));
            home.said(KeyCode::Char('y'));
            assert!(home.app.job_running(), "{case}: linking {name}");
            while replacing::poll(&mut home.app) {
                std::thread::sleep(Duration::from_millis(2));
            }
            // The OS says which folders it changed.
            if told {
                home.feed.send(tss_watch::Changes {
                    dirs: ["", "kept", "trip copy", "trip copy/day"]
                        .map(|d| home.root.join(d))
                        .into(),
                    ..tss_watch::Changes::default()
                });
            }
            // Every frame from then on, for some seconds of its clock
            // and until all is still.
            let until = home.app.now + 4.0;
            let start = Instant::now();
            loop {
                home.app.watch_tick();
                let sent: Vec<_> = home.sent.lock().expect("the messages").drain(..).collect();
                for m in sent {
                    home.app.scanning_engine().apply(m);
                }
                if home.app.scanning_engine().take_finish().is_some() {
                    home.app.scan_finished();
                }
                let screen = home.pass();
                let head = screen
                    .iter()
                    .find(|l| l.contains("in duplicates") || l.contains("could be duplicates"));
                let now = (
                    name.to_owned(),
                    low(&home),
                    head.map(|h| h.trim().to_owned()).unwrap_or_default(),
                );
                if seen.last() != Some(&now) {
                    seen.push(now);
                }
                if home.app.now >= until && home.settled() && !home.app.scanning() {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(30),
                    "{case}: never still: {seen:#?}"
                );
            }
        }

        // Assert: what a search of the disk as it is now finds.
        let fresh = settled(&home.root, &home.dir.path().join("trash 2"));
        let right = fresh.dupes.as_ref().map_or(0, |d| d.low);
        let last = links.last().expect("a link").0;
        let after: Vec<_> = seen.iter().filter(|(name, _, _)| name == last).collect();
        let scanned = crate::testing::on_disk(&home.root).0;
        let totals = |a: &tss_tree::Tree| a.totals(tss_scan::DirId::ROOT).allocated;
        let (shown, disk) = (
            totals(home.app.tree().expect("a tree")),
            totals(scanned.tree().expect("a tree")),
        );
        // While it says it searches again, the total may leave out what is
        // yet to be found again; it never counts what was linked.
        let off = |(_, low, head): &(String, u64, String)| {
            *low > right || (*low < right && !(behind && !head.contains("done")))
        };
        let ended = after.last().is_some_and(|(_, low, _)| *low == right);
        if seen[0].1 <= right || after.iter().copied().any(off) || !ended || shown != disk {
            wrong.push(format!(
                "{case}, told {told}, behind {behind}: the disk has {right} in duplicates; seen {seen:#?}; the folder \
                     {shown}, the disk {disk}"
            ));
        }
    }
    wrong
}
