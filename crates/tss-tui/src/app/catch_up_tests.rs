//! Catching up with a saved scan puts the folder on screen right first:
//! whatever the OS's replay has yet to name, and however fast the user
//! goes from folder to folder.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use tss_scan::{DirId, Message};

use super::*;
use crate::testing::{DiskRescanner, folders_of, frame, on_disk};

/// A folder on disk, scanned, then changed: the interface opened on that
/// scan as on a saved one, catching up, the OS's replay fed by the test,
/// folders read again on the spot; what scans send; and the folder.
struct Saved {
    app: App,
    feed: tss_watch::WatchFeed,
    sent: Arc<Mutex<Vec<Message>>>,
    root: PathBuf,
}

/// The scan of `root` as it is, opened later as a saved scan: `change`
/// changes the disk in between.
fn saved(root: &Path, change: impl FnOnce()) -> Saved {
    let (engine, ids) = on_disk(root);
    change();
    let sent = Arc::default();
    let rescanner = DiskRescanner {
        root: root.to_owned(),
        ids: ids.into(),
        sent: Arc::clone(&sent),
    };
    let (watch, feed) = tss_watch::Watch::manual(root, tss_watch::Reach::Whole);
    let mut app = App::new(engine, Options::default())
        .with_rescanner(Box::new(rescanner))
        .with_watch(watch)
        .catching_up(0, 10, false);
    frame(&mut app);
    Saved {
        app,
        feed,
        sent,
        root: root.to_owned(),
    }
}

impl Saved {
    /// One pass of the loop: the watch looked at, what scans sent put in,
    /// a scan's end told, a frame drawn; the clock on a moment.
    fn pass(&mut self) {
        self.app.watch_tick();
        let sent: Vec<Message> = self.sent.lock().expect("the messages").drain(..).collect();
        for m in sent {
            self.app.scanning_engine().apply(m);
        }
        if self.app.scanning_engine().take_finish().is_some() {
            self.app.scan_finished();
        }
        frame(&mut self.app);
        self.app.now += 0.05;
    }

    /// The folder at `rel` below the top, in the tree on screen.
    fn dir(&self, rel: &str) -> DirId {
        let tree = self.app.tree().expect("a tree");
        crate::model::dir_at(tree, &self.root.join(rel)).unwrap_or_else(|| panic!("{rel} in the tree"))
    }

    /// The replay names `rels`, and goes on.
    fn replayed(&self, rels: &[&str]) {
        self.feed.send(tss_watch::Changes {
            dirs: rels.iter().map(|r| self.root.join(r)).collect(),
            ..tss_watch::Changes::default()
        });
    }

    /// The replay ends, and every pass after until tss has caught up: with
    /// nothing then left to do at once.
    fn caught_up(&mut self) {
        self.feed.send(tss_watch::Changes {
            history_done: true,
            ..tss_watch::Changes::default()
        });
        let start = std::time::Instant::now();
        while self.app.catch_up().is_some() || self.app.scanning() || self.app.incoming.is_some() {
            assert!(start.elapsed().as_secs() < 30, "caught up");
            self.pass();
        }
        self.pass();
        self.idle();
    }

    /// Every pass until a fresh scan of everything, begun already, has
    /// taken the tree's place: it is matched to the old one on a worker,
    /// for as many passes as that takes.
    fn scanned_afresh(&mut self) {
        let start = std::time::Instant::now();
        while self.app.scanning() || self.app.incoming.is_some() {
            assert!(start.elapsed().as_secs() < 30, "everything scanned again");
            self.pass();
        }
    }

    /// Nothing is due at once: were it, the loop would go straight round
    /// again, and again, as nothing is left to see to it.
    fn idle(&self) {
        let due = self.app.next_wake();
        assert!(due.is_none_or(|(at, _)| at > 0.0), "due at once, for nothing: {due:?}");
    }
}

/// Each folder at and below `rel` in `tree`, by its path below the top,
/// with its totals.
fn below(tree: &tss_tree::Tree, rel: &str) -> std::collections::BTreeMap<Vec<u8>, tss_tree::Totals> {
    // As the tree's own paths are, whichever separator the OS has.
    let parts: Vec<Vec<u8>> = Path::new(rel)
        .components()
        .map(|c| tss_scan::names::to_bytes(c.as_os_str()).into_owned())
        .collect();
    let rel = tss_scan::names::join(parts.iter().map(Vec::as_slice));
    let inside = [rel.as_slice(), tss_scan::names::SEPARATOR].concat();
    folders_of(tree)
        .into_iter()
        .filter(|(path, _)| rel.is_empty() || *path == rel || path.starts_with(&inside))
        .collect()
}

/// Whether the tree shows the folder at `rel` as a scan of the disk now
/// does, everything below it too: and holds it at all. If not, how it
/// differs is printed, for a test that fails of it to show.
fn right(s: &Saved, rel: &str) -> bool {
    let (fresh, _) = on_disk(&s.root);
    let (shown, disk) = (
        below(s.app.tree().expect("a tree"), rel),
        below(fresh.tree().expect("a tree"), rel),
    );
    let mut paths: Vec<_> = shown.keys().chain(disk.keys()).collect();
    paths.sort_unstable();
    paths.dedup();
    for path in paths.into_iter().filter(|p| shown.get(*p) != disk.get(*p)).take(5) {
        let name = String::from_utf8_lossy(path);
        eprintln!(
            "/{name}: tss shows {:?}, the disk has {:?}",
            shown.get(path),
            disk.get(path)
        );
    }
    !disk.is_empty() && shown == disk
}

fn write(path: &Path, bytes: usize) {
    std::fs::create_dir_all(path.parent().expect("a folder above")).expect("the folders");
    std::fs::write(path, vec![7u8; bytes]).expect("a file");
}

#[test]
fn while_the_replay_runs_the_folder_opened_is_read_again_whole_before_the_replay_names_any_of_it() {
    // Arrange: home/a holds b, a folder of files, and c; home/z beside it.
    // Scanned, then b deleted, a file written in a, one taken out of c.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    write(&root.join("a/b/one.bin"), 30_000);
    write(&root.join("a/b/two.bin"), 20_000);
    write(&root.join("a/c/old.txt"), 4_000);
    write(&root.join("a/c/keep.txt"), 1_000);
    write(&root.join("z/far.bin"), 9_000);
    let mut s = saved(&root, || {
        std::fs::remove_dir_all(root.join("a/b")).expect("b deleted");
        write(&root.join("a/new.bin"), 12_000);
        std::fs::remove_file(root.join("a/c/old.txt")).expect("old.txt deleted");
    });
    let stale = right(&s, "a");

    // Act: a opened; passes of the loop, the replay going on, naming
    // nothing yet.
    let a = s.dir("a");
    s.app.open(a, None);
    for _ in 0..20 {
        s.pass();
    }

    // Assert: a as the disk has it, before the replay says a word of it.
    assert!(!stale, "the saved scan was out of date to begin with");
    assert!(right(&s, "a"), "a is not yet as the disk has it");
    assert!(
        s.app.catch_up().is_some_and(|c| c.folders == 2),
        "{:?}",
        s.app.catch_up()
    );
    s.caught_up();
    assert!(right(&s, ""), "the whole tree, once caught up");
}

/// A folder of `wide` folders each holding `wide` more, below `at`: more
/// than reading each of a folder's own again in turn reaches first.
fn wide(at: &Path, wide: usize) {
    for i in 0..wide {
        for j in 0..wide {
            std::fs::create_dir_all(at.join(format!("x{i:02}/y{j:02}"))).expect("the folders");
        }
    }
}

#[test]
fn while_the_replay_runs_a_change_it_names_below_the_folder_on_screen_is_read_at_once() {
    // Arrange: a, too wide to read all of again soon, a file deep down in
    // it written after the scan.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    wide(&root.join("a"), 46);
    std::fs::create_dir_all(root.join("a/x45/y45/deep")).expect("the folder");
    write(&root.join("z/far.bin"), 1_000);
    let mut s = saved(&root, || write(&root.join("a/x45/y45/deep/late.bin"), 50_000));
    let a = s.dir("a");
    s.app.open(a, None);

    // Act: the replay names the folder, and keeps going, never pausing,
    // as a long one doesn't: naming folders elsewhere each pass.
    s.replayed(&["a/x45/y45/deep"]);
    for i in 0..20 {
        s.replayed(&[&format!("z/n{i}")]);
        s.pass();
    }

    // Assert: read in, the replay not over.
    assert!(
        right(&s, "a/x45/y45/deep"),
        "the change named below the folder on screen waits"
    );
    assert!(s.app.catch_up().is_some());
    s.caught_up();
    assert!(right(&s, ""));
}

#[test]
fn a_delete_refused_as_gone_already_reads_its_folder_again_at_once() {
    // Arrange: a file deep in a wide folder, deleted after the scan, so the
    // saved scan still lists it; the folder above it on screen.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    wide(&root.join("a"), 46);
    write(&root.join("a/x45/y45/deep/gone.bin"), 40_000);
    let s = saved(&root, || {
        std::fs::remove_file(root.join("a/x45/y45/deep/gone.bin")).expect("gone")
    });
    let mut s = Saved {
        app: crate::testing::into_trash(s.app, dir.path()),
        ..s
    };
    let deep = s.dir("a/x45/y45/deep");
    let a = s.dir("a");
    s.app.open(a, None);
    s.pass();

    // Act: the file chosen and deleted, though gone.
    s.app.selected = Some(Item::file(deep, b"gone.bin"));
    s.app
        .handle(&Event::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE)));
    crate::testing::until_asking(&mut s.app);
    s.app
        .handle(&Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    let start = std::time::Instant::now();
    while crate::delete::poll(&mut s.app) && start.elapsed().as_secs() < 5 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    for _ in 0..10 {
        s.pass();
    }
    // Assert: refused, and gone from the tree too, the replay not over.
    assert!(
        right(&s, "a/x45/y45/deep"),
        "the folder of what was gone wasn't read again"
    );
    assert!(s.app.catch_up().is_some());
}

#[test]
fn a_replay_naming_more_folders_than_reading_each_is_worth_scans_everything_at_once() {
    // Arrange: a small tree, a file added after the scan.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    write(&root.join("a/b/one.bin"), 3_000);
    let mut s = saved(&root, || write(&root.join("a/late.bin"), 8_000));

    // Act: the replay names far more folders than the cap, and goes on
    // naming more each pass, never pausing.
    let many: Vec<String> = (0..REPLAY_MOST + 10).map(|i| format!("a/gone{i}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    s.replayed(&many);
    for i in 0..40 {
        s.replayed(&[&format!("a/more{i}")]);
        s.pass();
    }
    s.scanned_afresh();

    // Assert: everything scanned again and in before the replay's end,
    // the rest of it, older than that scan, not read folder by folder.
    assert!(right(&s, ""), "waits for the replay's end to scan everything");
    assert_eq!(s.app.telemetry.live.read_again, 0, "read what the scan had read");
    s.caught_up();
    assert!(right(&s, ""));
}

#[test]
fn the_replay_ending_before_all_below_the_folder_on_screen_is_read_again_leaves_nothing_due() {
    // Arrange: a, far more folders than are read again at once, on screen;
    // a pass reads the first of them.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    wide(&root.join("a"), 20);
    let mut s = saved(&root, || write(&root.join("a/x03/y07/late.bin"), 6_000));
    let a = s.dir("a");
    s.app.open(a, None);
    s.pass();
    let left = s.app.verify.1.len();

    // Act: the replay ends, naming the folder that changed.
    s.replayed(&["a/x03/y07"]);
    s.caught_up();

    // Assert: the rest of a wasn't left due at once; and a is right.
    assert!(left > 0, "a was read again whole in one pass");
    assert!(right(&s, ""));
    s.idle();
}

#[test]
fn a_replay_cut_short_for_a_scan_of_everything_leaves_nothing_due_below_the_folder_on_screen() {
    // Arrange: a, far more folders than are read again at once, on screen;
    // a pass reads the first of them. A file changed in it, and one beside
    // it, which only the scan of everything reads: that in a may be among
    // the first, by the order the OS lists them in.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    wide(&root.join("a"), 20);
    write(&root.join("z/far.bin"), 1_000);
    let mut s = saved(&root, || {
        write(&root.join("a/x03/y07/late.bin"), 6_000);
        write(&root.join("z/late.bin"), 6_000);
    });
    let a = s.dir("a");
    s.app.open(a, None);
    s.pass();
    let left = s.app.verify.1.len();

    // Act: the replay names more folders than reading each is worth, so
    // everything is scanned again, the rest of the replay dropped.
    let many: Vec<String> = (0..REPLAY_MOST + 10).map(|i| format!("a/gone{i}")).collect();
    s.replayed(&many.iter().map(String::as_str).collect::<Vec<_>>());
    for _ in 0..10 {
        s.pass();
    }
    s.scanned_afresh();

    // Assert: everything scanned again, and nothing left due at once.
    assert!(left > 0, "a was read again whole in one pass");
    assert!(right(&s, ""), "everything scanned again");
    s.idle();
    s.caught_up();
}

#[test]
fn after_a_replay_cut_short_whose_end_the_os_never_says_what_changes_later_is_still_read() {
    // Arrange: a replay of more folders than reading each is worth, so
    // everything is scanned again and the rest of it dropped; that it ended
    // is lost, as anything the OS says may be.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    write(&root.join("a/b/one.bin"), 3_000);
    let mut s = saved(&root, || write(&root.join("a/late.bin"), 8_000));
    let many: Vec<String> = (0..REPLAY_MOST + 10).map(|i| format!("a/gone{i}")).collect();
    s.replayed(&many.iter().map(String::as_str).collect::<Vec<_>>());
    for _ in 0..10 {
        s.pass();
    }
    s.scanned_afresh();
    let live = (right(&s, ""), s.app.catch_up().is_none());

    // Act: a file is written, and its folder named.
    write(&root.join("a/b/two.bin"), 20_000);
    s.replayed(&["a/b"]);
    for _ in 0..40 {
        s.pass();
    }

    // Assert
    assert_eq!(live, (true, true), "scanned again, and following changes from there");
    assert!(right(&s, ""), "a change made since is never read");
}

/// The folders of the tree on screen, but the top, in the order of their
/// paths: the same on every OS, whatever order it lists a folder in, so a
/// walk that fails on one can be walked again on another.
fn folders(s: &Saved) -> Vec<DirId> {
    let tree = s.app.tree().expect("a tree");
    let mut out = Vec::new();
    let mut stack: Vec<DirId> = tree.children(DirId::ROOT).collect();
    while let Some(d) = stack.pop() {
        out.push(d);
        stack.extend(tree.children(d));
    }
    // By part, not by byte: `/` and `\\` sort apart.
    out.sort_by_cached_key(|&d| PathBuf::from(tss_scan::names::to_os(&tree.path(d))));
    out
}

/// A home of `tops` folders, each three deep with files: what the
/// adversarial walks change and run through.
fn home(root: &Path, tops: usize, rng: &mut tss_fakefs::Rng) {
    for t in 0..tops {
        for m in 0..3 {
            for n in 0..2 {
                let at = root.join(format!("t{t:02}/m{m}/n{n}"));
                for f in 0..rng.range(0, 4) {
                    write(&at.join(format!("f{f}.bin")), rng.range(100, 20_000) as usize);
                }
            }
            write(
                &root.join(format!("t{t:02}/m{m}/own.bin")),
                rng.range(100, 9_000) as usize,
            );
        }
    }
}

/// Changes the disk somewhere: a folder deleted, one made, a file written
/// or taken out. The folder it changed, below `root`.
fn churn(root: &Path, rng: &mut tss_fakefs::Rng) -> Option<PathBuf> {
    let all: Vec<PathBuf> = walkdir(root);
    let pick = &all[rng.range(0, all.len() as u64) as usize];
    match rng.range(0, 4) {
        0 if pick != root => {
            std::fs::remove_dir_all(pick).ok()?;
            pick.parent().map(Path::to_path_buf)
        }
        1 => {
            write(&pick.join(format!("new{}/f.bin", rng.range(0, 1_000_000))), 5_000);
            Some(pick.clone())
        }
        2 => {
            write(
                &pick.join(format!("w{}.bin", rng.range(0, 1_000_000))),
                rng.range(1, 30_000) as usize,
            );
            Some(pick.clone())
        }
        _ => {
            let files = std::fs::read_dir(pick).ok()?.flatten().map(|e| e.path());
            std::fs::remove_file(files.filter(|p| p.is_file()).min()?).ok()?;
            Some(pick.clone())
        }
    }
}

/// Every folder at and below `root`, in the order of their paths.
fn walkdir(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![root.to_owned()];
    let mut i = 0;
    while i < out.len() {
        if let Ok(read) = std::fs::read_dir(&out[i]) {
            for e in read.flatten() {
                if e.path().is_dir() {
                    out.push(e.path());
                }
            }
        }
        i += 1;
    }
    out.sort_unstable();
    out
}

/// A jump somewhere, as fast as keys go: into any folder of the tree, up,
/// or a key moving through the list.
fn jump(s: &mut Saved, rng: &mut tss_fakefs::Rng) {
    match rng.range(0, 7) {
        0..=3 => {
            let all = folders(s);
            if !all.is_empty() {
                let d = all[rng.range(0, all.len() as u64) as usize];
                s.app.open(d, None);
            }
        }
        4 => s.app.go_up(),
        _ => {
            let key = [
                KeyCode::Enter,
                KeyCode::Down,
                KeyCode::Up,
                KeyCode::Left,
                KeyCode::Right,
            ][rng.range(0, 5) as usize];
            s.app.handle(&Event::Key(KeyEvent::new(key, KeyModifiers::NONE)));
        }
    }
}

/// The folder on screen, below the top.
fn here(s: &Saved) -> PathBuf {
    let tree = s.app.tree().expect("a tree");
    PathBuf::from(tss_scan::names::to_os(&tree.path(s.app.cwd)))
}

/// One walk through a home changing underneath, `seed`'s: how many times a
/// folder waited on while the replay ran was looked at, each found right.
fn walk(seed: u64) -> usize {
    // Arrange: a home, scanned, then changed all over before it opens:
    // the history the OS replays.
    let mut rng = tss_fakefs::Rng::new(seed);
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    home(&root, 12, &mut rng);
    let mut history = Vec::new();
    let mut churner = tss_fakefs::Rng::new(seed * 31);
    let mut s = saved(&root, || {
        for _ in 0..25 {
            history.extend(churn(&root, &mut churner));
        }
    });
    let rel = |p: &Path| p.strip_prefix(&root).expect("below the top").to_path_buf();
    let mut history: Vec<PathBuf> = history.iter().map(|p| rel(p)).collect();
    // Changed while tss runs: the OS says so only once its replay ends.
    let mut live: Vec<PathBuf> = Vec::new();
    let mut waited_wrong = Vec::new();
    let mut checked = 0;

    // Act: hundreds of jumps, most with no pass of the loop between;
    // now and then the replay names some of the history, or the disk
    // changes again, or a while passes and the folder on screen is
    // looked at.
    for step in 0..600 {
        match rng.range(0, 12) {
            0..=5 => jump(&mut s, &mut rng),
            6 if !history.is_empty() => {
                let n = rng.range(1, history.len() as u64 + 1) as usize;
                let some: Vec<PathBuf> = history.drain(..n).collect();
                s.feed.send(tss_watch::Changes {
                    dirs: some.iter().map(|r| root.join(r)).collect(),
                    ..tss_watch::Changes::default()
                });
            }
            7 => live.extend(churn(&root, &mut rng)),
            8 => {
                // Waited on, and nothing below it changed since tss
                // opened: whatever the replay has yet to name, the
                // folder on screen is as the disk has it.
                for _ in 0..12 {
                    s.pass();
                }
                let here = here(&s);
                let since = live.iter().any(|p| p.starts_with(&here) || here.starts_with(p));
                let settled = s.app.reading.is_empty() && !s.app.scanning() && s.app.verify.1.is_empty();
                if s.app.catch_up().is_some() && settled && !since && here.exists() {
                    checked += 1;
                    let rel = rel(&here);
                    if !right(&s, &rel.to_string_lossy()) {
                        waited_wrong.push(format!("replaying, step {step}: {}", rel.display()));
                    }
                }
            }
            _ => s.pass(),
        }
        let tree = s.app.tree().expect("a tree");
        assert!(tree.is_live(s.app.cwd), "seed {seed} step {step}: on a folder gone");
    }
    // The replay ends: the rest of the history, then what changed since.
    s.replayed(&history.iter().map(|p| p.to_str().expect("a name")).collect::<Vec<_>>());
    s.caught_up();
    s.feed.send(tss_watch::Changes {
        dirs: live.iter().cloned().collect(),
        ..tss_watch::Changes::default()
    });
    // Caught up, as fast again, each change now said as it happens.
    for step in 0..300 {
        match rng.range(0, 10) {
            0..=5 => jump(&mut s, &mut rng),
            6 => {
                if let Some(p) = churn(&root, &mut rng) {
                    s.feed.send(tss_watch::Changes {
                        dirs: [p].into(),
                        ..tss_watch::Changes::default()
                    });
                }
            }
            7 => {
                for _ in 0..12 {
                    s.pass();
                }
                let here = here(&s);
                if s.app.reading.is_empty() && !s.app.scanning() && here.exists() {
                    let rel = rel(&here);
                    if !right(&s, &rel.to_string_lossy()) {
                        waited_wrong.push(format!("live, step {step}: {}", rel.display()));
                    }
                }
            }
            _ => s.pass(),
        }
        let tree = s.app.tree().expect("a tree");
        assert!(
            tree.is_live(s.app.cwd),
            "seed {seed} live step {step}: on a folder gone"
        );
    }
    for _ in 0..30 {
        s.pass();
    }
    s.scanned_afresh();

    // Assert: the tree as the disk is, every folder waited on right,
    // and nothing left to do.
    assert!(right(&s, ""), "seed {seed}: the tree once caught up isn't the disk's");
    s.idle();
    assert!(waited_wrong.is_empty(), "seed {seed}: {waited_wrong:?}");
    checked
}

#[test]
fn going_fast_from_folder_to_folder_while_catching_up_leaves_the_tree_as_the_disk_is_and_each_folder_waited_on_right() {
    // Arrange, act, assert: each walk its own home and interface, four at
    // a time.
    let checked: Vec<usize> = std::thread::scope(|on| {
        let walks: Vec<_> = (1..=4)
            .map(|first| on.spawn(move || (first..=12).step_by(4).map(walk).collect::<Vec<_>>()))
            .collect();
        walks
            .into_iter()
            .flat_map(|w| w.join().expect("a walk that ends right"))
            .collect()
    });

    // A change near the top can leave a walk nothing to look at: not most.
    let looked = checked.iter().filter(|&&n| n > 0).count();
    assert!(looked > 6, "folders waited on while replaying, by walk: {checked:?}");
}
