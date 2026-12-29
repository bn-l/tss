//! Live updates (plan, section 10.4) and macOS FSEvents replay (section 10.2):
//! which folders of a scanned tree changed, from the OS, for the interface to
//! read again.
//!
//! - **macOS:** one directory-level FSEvents stream (via `tss_os::fsevents`)
//!   covers the whole tree cheaply and can replay changes from a saved event
//!   cursor.
//! - **Windows:** `ReadDirectoryChangesW` on the root, recursive, covers the
//!   whole tree too.
//! - **Linux:** inotify needs a watch for every folder, and a whole home
//!   folder would run out of them, so only the folders on screen and those
//!   above are watched ([`Watch::follow`]); "live" then covers those.
//!   Read-only access events (`IN_OPEN`, `IN_ACCESS`, `IN_CLOSE_NOWRITE`) are
//!   filtered out so listing a watched directory never triggers a relist loop.
//!
//! Watching canonicalizes the watched root internally and translates every
//! emitted path back into the caller's root spelling (handling `.`, `./sub`,
//! and macOS `/tmp` -> `/private/tmp`).

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam_channel::{Receiver, Sender};
use tracing::{info, warn};

/// Different folders the watch keeps, changed and not yet looked at, at
/// most: past it they are dropped and everything is read again, which a
/// change to this many folders costs anyway (the interface reads 5,000 one
/// by one at most). It bounds the memory a burst of changes takes.
const MOST_FOLDERS: usize = 65_536;

/// The same loss said again within this long of the last time is of the
/// same burst: FSEvents has said one 11 times in 80 ms.
#[cfg(target_os = "macos")]
const ONE_BURST: std::time::Duration = std::time::Duration::from_secs(5);

/// What the OS can watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// The whole tree (FSEvents, `ReadDirectoryChangesW`).
    Whole,
    /// Only the folders followed (inotify).
    Followed,
}

/// What changed since the last [`Watch::changed`] call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Folders whose direct listing changed (reread in place).
    pub dirs: HashSet<PathBuf>,
    /// Folders whose entire subtree must be rescanned (macOS `MustScanSubDirs`,
    /// `Mount`, `Unmount`).
    pub subtrees: HashSet<PathBuf>,
    /// Events were lost or the root changed/wrapped: rescan the whole tree.
    pub rescan_all: bool,
    /// macOS FSEvents historical replay reached the live boundary.
    pub history_done: bool,
    /// Highest OS event cursor seen in this batch (macOS FSEvents event ID).
    pub cursor: Option<u64>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.dirs.is_empty()
            && self.subtrees.is_empty()
            && !self.rescan_all
            && !self.history_done
            && self.cursor.is_none()
    }
}

/// What the OS has said changed and nobody has looked at yet, gathered by
/// folder in the OS's spelling as it comes: a set, not a queue of events,
/// so a burst names each folder once and an interface that takes a while
/// to look ([`Watch::changed`]) loses nothing.
#[derive(Clone, Default)]
struct Gathered(Arc<Mutex<Changes>>);

impl Gathered {
    /// Notes what `note` adds. Past [`MOST_FOLDERS`] the folders are dropped,
    /// for everything to be read again. Those named beside a loss are kept:
    /// everything may be read again only a while later.
    fn note(&self, note: impl FnOnce(&mut Changes)) {
        let mut c = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        note(&mut c);
        if c.dirs.len() + c.subtrees.len() > MOST_FOLDERS {
            if !c.rescan_all {
                warn!(
                    folders = MOST_FOLDERS,
                    "more folders changed than the watch keeps; the whole tree will be read again"
                );
            }
            c.rescan_all = true;
            c.dirs.clear();
            c.subtrees.clear();
        }
    }

    /// Drops what is gathered if all of it is from before `cursor`.
    #[cfg(target_os = "macos")]
    fn read_to(&self, cursor: u64) {
        let mut c = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if c.cursor.is_some_and(|newest| newest <= cursor) {
            c.dirs.clear();
            c.subtrees.clear();
            c.rescan_all = false;
        }
    }

    /// What is gathered, taken.
    fn take(&self) -> Changes {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }
}

/// The OS's change cursor now, to take before a scan starts: macOS's
/// FSEvents event id. Other systems keep no history to replay, so none.
pub fn current_cursor() -> Option<u64> {
    #[cfg(target_os = "macos")]
    return Some(tss_os::fsevents::current_event_id());
    #[cfg(not(target_os = "macos"))]
    None
}

/// FSEvents volume history UUID for `path` (canonicalized first), or `None` on
/// volumes without an FSEvents history (e.g. network or virtual mounts).
#[cfg(target_os = "macos")]
pub fn volume_id(path: &Path) -> Option<String> {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    tss_os::fsevents::volume_uuid(&canonical)
}

/// Called as each event arrives, to wake whoever waits for them.
type Wake = Arc<Mutex<Option<Box<dyn Fn() + Send>>>>;

fn fire_wake(wake: &Wake) {
    if let Some(w) = wake.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref() {
        w();
    }
}

/// Feeds synthetic [`Changes`] into a [`Watch::manual`] instance (for
/// deterministic app-level tests of lost events, subtree rescans, and replay).
#[derive(Clone)]
pub struct WatchFeed {
    send: Sender<Changes>,
    wake: Wake,
}

impl std::fmt::Debug for WatchFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchFeed").finish_non_exhaustive()
    }
}

impl WatchFeed {
    /// Pushes `changes` into the paired [`Watch`] and fires its waker.
    pub fn send(&self, changes: Changes) {
        if self.send.send(changes).is_ok() {
            fire_wake(&self.wake);
        }
    }
}

enum Backend {
    #[cfg(target_os = "macos")]
    Mac {
        _stream: tss_os::fsevents::Stream,
        gathered: Gathered,
    },
    #[cfg(not(target_os = "macos"))]
    Notify {
        watcher: notify::RecommendedWatcher,
        gathered: Gathered,
        followed: HashSet<PathBuf>,
    },
    Manual {
        events: Receiver<Changes>,
    },
}

/// A watch on a scanned tree.
pub struct Watch {
    backend: Backend,
    wake: Wake,
    display_root: PathBuf,
    canonical_root: PathBuf,
    reach: Reach,
    /// The OS's change cursor everything has been read since
    /// ([`Watch::read_to`]).
    read_to: Arc<AtomicU64>,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch")
            .field("root", &self.display_root)
            .field("reach", &self.reach)
            .finish_non_exhaustive()
    }
}

impl Watch {
    /// Starts watching the tree at `root` from now on: all of it where the OS
    /// can (macOS and Windows); elsewhere, none of it until [`Watch::follow`]
    /// says which folders.
    ///
    /// # Errors
    ///
    /// If the OS watch cannot be created.
    pub fn start(root: &Path) -> io::Result<Watch> {
        #[cfg(target_os = "macos")]
        {
            Watch::start_from(root, None)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::start_notify(root)
        }
    }

    /// Starts a macOS FSEvents watch on `root`, replaying historical folder
    /// changes since `since` (or starting at now when `since` is `None`).
    ///
    /// # Errors
    ///
    /// If the FSEvents stream cannot be started.
    #[cfg(target_os = "macos")]
    pub fn start_from(root: &Path, since: Option<u64>) -> io::Result<Watch> {
        use tss_os::fsevents::{Event, Lost};

        let canonical_root = canonical_or_abs(root);
        let gathered = Gathered::default();
        let wake: Wake = Arc::default();
        let (waking, gathering) = (Arc::clone(&wake), gathered.clone());
        let read_to = Arc::new(AtomicU64::new(0));
        let read = Arc::clone(&read_to);
        // Whether what comes is of now: with nothing to replay, from the start.
        let live = std::cell::Cell::new(since.is_none());
        // What was last lost, and when: a burst of the same is logged once.
        let said = std::cell::Cell::new(None);

        let stream = tss_os::fsevents::Stream::start(
            &canonical_root,
            since,
            std::time::Duration::from_millis(200),
            move |event| {
                // Older than everything was read, as most of a long replay
                // is: it says nothing new. An event without a number, or
                // numbers starting over, says so of now; and so does a loss
                // once the replay has ended, whatever its number: what was
                // lost may be newer.
                let old = match event {
                    Event::RescanAll {
                        lost: Lost::IdsWrapped, ..
                    } => {
                        read.store(0, Ordering::Relaxed);
                        false
                    }
                    Event::RescanAll { .. } if live.get() => false,
                    Event::Dir { id, .. } | Event::Subtree { id, .. } | Event::RescanAll { id, .. } => {
                        id != 0 && id <= read.load(Ordering::Relaxed)
                    }
                    Event::HistoryDone { .. } => {
                        live.set(true);
                        false
                    }
                };
                if old {
                    return;
                }
                gathering.note(|c| match event {
                    Event::Dir { path, id } => {
                        bump_cursor(&mut c.cursor, id);
                        c.dirs.insert(path);
                    }
                    Event::Subtree { path, id } => {
                        bump_cursor(&mut c.cursor, id);
                        c.subtrees.insert(path);
                    }
                    Event::RescanAll { id, lost } => {
                        bump_cursor(&mut c.cursor, id);
                        let now = std::time::Instant::now();
                        let before = said.replace(Some((lost, now)));
                        if before.is_none_or(|(l, at)| l != lost || now - at > ONE_BURST) {
                            warn!(
                                ?lost,
                                "FSEvents can't say what changed; the whole tree will be read again"
                            );
                        }
                        c.rescan_all = true;
                    }
                    Event::HistoryDone { id } => {
                        bump_cursor(&mut c.cursor, id);
                        c.history_done = true;
                    }
                });
                fire_wake(&waking);
            },
        )?;
        tracing::debug!(root = %root.display(), canonical = %canonical_root.display(), "watching");
        info!(
            since,
            reach = ?Reach::Whole,
            "watching for changes via FSEvents"
        );
        Ok(Watch {
            backend: Backend::Mac {
                _stream: stream,
                gathered,
            },
            wake,
            display_root: root.to_owned(),
            canonical_root,
            reach: Reach::Whole,
            read_to,
        })
    }

    #[cfg(not(target_os = "macos"))]
    fn start_notify(root: &Path) -> io::Result<Watch> {
        use notify::{RecursiveMode, Watcher};

        let canonical_root = canonical_or_abs(root);
        let gathered = Gathered::default();
        let wake: Wake = Arc::default();
        let (waking, gathering) = (Arc::clone(&wake), gathered.clone());
        let roots = [canonical_root.clone(), root.to_owned()];

        let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            match event {
                Ok(e) if e.need_rescan() => gathering.note(|c| {
                    warn!("the OS lost change events; the whole tree will be read again");
                    c.rescan_all = true;
                }),
                Ok(e) if !is_mutation_event(&e.kind) => return,
                // The folder holding what changed; the top folder, itself.
                Ok(e) => gathering.note(|c| {
                    c.dirs.extend(e.paths.into_iter().map(|p| match p.parent() {
                        Some(up) if !roots.contains(&p) => up.to_path_buf(),
                        _ => p,
                    }));
                }),
                Err(e) => {
                    warn!("a change event couldn't be read: {}", nameless(e));
                    return;
                }
            }
            fire_wake(&waking);
        })
        .map_err(nameless)?;

        let reach = if cfg!(windows) { Reach::Whole } else { Reach::Followed };
        if reach == Reach::Whole {
            watcher
                .watch(&canonical_root, RecursiveMode::Recursive)
                .map_err(nameless)?;
        }
        tracing::debug!(root = %root.display(), canonical = %canonical_root.display(), "watching");
        info!(?reach, "watching for changes");
        Ok(Watch {
            backend: Backend::Notify {
                watcher,
                gathered,
                followed: HashSet::new(),
            },
            wake,
            display_root: root.to_owned(),
            canonical_root,
            reach,
            read_to: Arc::default(),
        })
    }

    /// Creates a manual, test-fed [`Watch`] paired with a [`WatchFeed`].
    pub fn manual(root: &Path, reach: Reach) -> (Watch, WatchFeed) {
        let (send, events) = crossbeam_channel::unbounded();
        let wake: Wake = Arc::default();
        let feed = WatchFeed {
            send,
            wake: Arc::clone(&wake),
        };
        let watch = Watch {
            backend: Backend::Manual { events },
            wake,
            display_root: root.to_owned(),
            canonical_root: root.to_owned(),
            reach,
            read_to: Arc::default(),
        };
        (watch, feed)
    }

    /// Everything has been read since the OS's change cursor `cursor`, taken
    /// before the reading began ([`current_cursor`]): what the OS still says
    /// of before then, as a replay of a day's changes goes on doing for
    /// minutes, that it lost track of some included, is dropped.
    pub fn read_to(&self, cursor: u64) {
        self.read_to.fetch_max(cursor, Ordering::Relaxed);
        #[cfg(target_os = "macos")]
        if let Backend::Mac { gathered, .. } = &self.backend {
            gathered.read_to(cursor);
        }
    }

    pub fn reach(&self) -> Reach {
        self.reach
    }

    /// Calls `wake` as each event arrives: to wake a loop sleeping on
    /// something else.
    pub fn wake_with(&self, wake: impl Fn() + Send + 'static) {
        *self.wake.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(wake));
    }

    /// Where the watch covers only what it is told: watches `dirs`, the
    /// folders on screen and those above, and stops watching the rest.
    /// Only records directories whose OS watch actually succeeded.
    pub fn follow(&mut self, dirs: &[PathBuf]) {
        if self.reach == Reach::Whole {
            return;
        }
        #[cfg(not(target_os = "macos"))]
        if let Backend::Notify { watcher, followed, .. } = &mut self.backend {
            use notify::{RecursiveMode, Watcher};
            let wanted: HashSet<PathBuf> = dirs.iter().map(|d| canonical_or_abs(d)).collect();
            let to_remove: Vec<PathBuf> = followed.difference(&wanted).cloned().collect();
            for gone in to_remove {
                let _ = watcher.unwatch(&gone);
                followed.remove(&gone);
            }
            let to_add: Vec<PathBuf> = wanted.difference(followed).cloned().collect();
            for new in to_add {
                match watcher.watch(&new, RecursiveMode::NonRecursive) {
                    Ok(()) => {
                        followed.insert(new);
                    }
                    Err(e) => {
                        warn!("can't watch a folder: {}", nameless(e));
                        tracing::debug!(path = %new.display(), "can't watch a folder");
                    }
                }
            }
            tracing::debug!(folders = followed.len(), "watching the folders on screen");
        }
        #[cfg(target_os = "macos")]
        let _ = dirs;
    }

    /// Translates an OS-reported path (typically under `canonical_root`) back
    /// into the caller's `display_root` spelling.
    fn translate(&self, raw: &Path) -> Option<PathBuf> {
        if let Ok(rel) = raw.strip_prefix(&self.canonical_root) {
            return Some(if rel.as_os_str().is_empty() {
                self.display_root.clone()
            } else {
                self.display_root.join(rel)
            });
        }
        if raw.starts_with(&self.display_root) {
            return Some(raw.to_owned());
        }
        None
    }

    /// Drains all changes received since the last call.
    pub fn changed(&self) -> Changes {
        let mut out = Changes::default();
        match &self.backend {
            #[cfg(target_os = "macos")]
            Backend::Mac { gathered, .. } => {
                let raw = gathered.take();
                (out.rescan_all, out.history_done, out.cursor) = (raw.rescan_all, raw.history_done, raw.cursor);
                out.dirs.extend(raw.dirs.iter().filter_map(|p| self.translate(p)));
                for path in raw.subtrees {
                    match self.translate(&path) {
                        Some(t) if t == self.display_root => out.rescan_all = true,
                        Some(t) => {
                            out.subtrees.insert(t);
                        }
                        None if self.canonical_root.starts_with(&path) => out.rescan_all = true,
                        None => {}
                    }
                }
            }
            #[cfg(not(target_os = "macos"))]
            Backend::Notify { gathered, .. } => {
                let raw = gathered.take();
                out.rescan_all = raw.rescan_all;
                out.dirs.extend(
                    raw.dirs
                        .iter()
                        .filter_map(|p| self.translate(p))
                        .filter(|f| f.starts_with(&self.display_root)),
                );
            }
            Backend::Manual { events } => {
                let read_to = self.read_to.load(Ordering::Relaxed);
                for batch in events.try_iter() {
                    if batch.cursor.is_none_or(|newest| newest > read_to) {
                        out.dirs.extend(batch.dirs);
                        out.subtrees.extend(batch.subtrees);
                        out.rescan_all |= batch.rescan_all;
                    }
                    out.history_done |= batch.history_done;
                    if let Some(id) = batch.cursor {
                        bump_cursor(&mut out.cursor, id);
                    }
                }
            }
        }
        out
    }
}

fn bump_cursor(slot: &mut Option<u64>, id: u64) {
    if id > 0 {
        *slot = Some(slot.map_or(id, |cur| cur.max(id)));
    }
}

fn canonical_or_abs(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| std::path::absolute(path).unwrap_or_else(|_| path.to_owned()))
}

/// `e` without the folder it is about, which the log mustn't name: whoever
/// asked for that one knows it.
#[cfg(not(target_os = "macos"))]
fn nameless(mut e: notify::Error) -> io::Error {
    e.paths.clear();
    io::Error::other(e)
}

#[cfg(not(target_os = "macos"))]
fn is_mutation_event(kind: &notify::EventKind) -> bool {
    use notify::EventKind;
    use notify::event::ModifyKind;
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Metadata(_) | ModifyKind::Any)
            | EventKind::Any
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn a_file_written_in_a_watched_folder_names_its_folder_soon() {
        // Arrange: a watched tree, the folder followed where it must be.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = std::fs::canonicalize(dir.path()).expect("its real path");
        std::fs::create_dir(root.join("music")).expect("a folder");
        let mut watch = Watch::start(&root).expect("watching");
        watch.follow(&[root.clone(), root.join("music")]);
        std::thread::sleep(Duration::from_millis(200));

        // Act
        std::fs::write(root.join("music/new.flac"), b"sound").expect("a file");
        let start = Instant::now();
        let mut seen = HashSet::new();
        while !seen.contains(&root.join("music")) && start.elapsed() < Duration::from_secs(2) {
            seen.extend(watch.changed().dirs);
            std::thread::sleep(Duration::from_millis(20));
        }

        // Assert
        assert!(seen.contains(&root.join("music")), "{seen:?}");
        assert!(start.elapsed() < Duration::from_secs(2), "took {:?}", start.elapsed());
    }

    #[test]
    fn watch_delivers_events_when_started_on_non_canonical_path() {
        // Arrange: on macOS `tempdir()` is `/var/folders/...` (symlink to `/private/var/folders/...`).
        // Also test via an explicit symlink to the root on every Unix OS.
        let dir = tempfile::tempdir().expect("tempdir");
        let real_root = dir.path().join("real");
        std::fs::create_dir_all(real_root.join("music")).expect("music");
        #[cfg(unix)]
        let root = {
            let link = dir.path().join("link_root");
            std::os::unix::fs::symlink(&real_root, &link).expect("symlink");
            link
        };
        #[cfg(not(unix))]
        let root = real_root.clone();

        let mut watch = Watch::start(&root).expect("watching");
        watch.follow(&[root.clone(), root.join("music")]);
        std::thread::sleep(Duration::from_millis(200));

        // Act
        std::fs::write(root.join("music/song.flac"), b"data").expect("write");
        let start = Instant::now();
        let mut seen = HashSet::new();
        while !seen.contains(&root.join("music")) && start.elapsed() < Duration::from_secs(2) {
            seen.extend(watch.changed().dirs);
            std::thread::sleep(Duration::from_millis(20));
        }

        // Assert
        assert!(
            seen.contains(&root.join("music")),
            "expected {:?} in {seen:?}",
            root.join("music")
        );
    }

    #[test]
    fn changes_to_thousands_of_folders_made_while_nobody_looks_are_all_kept_and_nothing_more_is_asked() {
        // Arrange: 5,000 folders, watched (followed, where the OS watches
        // only those), and nothing read from the watch, as when the
        // interface is busy.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = std::fs::canonicalize(dir.path()).expect("its real path");
        let folders: Vec<PathBuf> = (0..5_000).map(|i| root.join(format!("d{i}"))).collect();
        for f in &folders {
            std::fs::create_dir(f).expect("a folder");
        }
        let mut watch = Watch::start(&root).expect("watching");
        watch.follow(&[std::slice::from_ref(&root), &folders].concat());
        std::thread::sleep(Duration::from_millis(300));

        // Act: a file written in each, and in one of them a thousand more;
        // the watch read only once they have all come.
        for f in &folders {
            std::fs::write(f.join("new"), b"x").expect("a file");
        }
        for i in 0..1_000 {
            std::fs::write(folders[0].join(format!("more{i}")), b"x").expect("a file");
        }
        std::thread::sleep(Duration::from_millis(1_500));
        let first = watch.changed();
        let mut seen = first.dirs.clone();
        let mut everything = first.rescan_all;
        let start = Instant::now();
        while seen.len() < folders.len() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
            let later = watch.changed();
            everything |= later.rescan_all;
            seen.extend(later.dirs);
        }

        // Assert: each folder named, none lost, so nothing to read again
        // whole.
        assert!(!everything, "the watch asked for everything again");
        let missing: Vec<&PathBuf> = folders.iter().filter(|f| !seen.contains(*f)).collect();
        assert!(missing.is_empty(), "{} folders never named", missing.len());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn listing_a_watched_folder_on_linux_produces_zero_events() {
        // Arrange: open and read a watched directory (fires IN_OPEN + IN_CLOSE_NOWRITE).
        let dir = tempfile::tempdir().expect("tempdir");
        let root = std::fs::canonicalize(dir.path()).expect("canon");
        std::fs::write(root.join("file.txt"), b"hello").expect("write");
        let mut watch = Watch::start(&root).expect("watch");
        watch.follow(std::slice::from_ref(&root));
        std::thread::sleep(Duration::from_millis(100));
        let _ = watch.changed();

        // Act: read the directory and file contents (read-only accesses only).
        let _entries: Vec<_> = std::fs::read_dir(&root).expect("read_dir").collect();
        let _bytes = std::fs::read(root.join("file.txt")).expect("read");
        std::thread::sleep(Duration::from_millis(200));
        let changes = watch.changed();

        // Assert: zero mutation events!
        assert!(
            changes.dirs.is_empty(),
            "read-only access triggered events: {changes:?}"
        );
        assert!(!changes.rescan_all);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_fsevents_replays_history_from_saved_cursor_and_emits_history_done() {
        // Arrange
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_owned();
        let deep = root.join("a/b/c");
        std::fs::create_dir_all(&deep).expect("deep");
        std::fs::write(deep.join("f.bin"), b"initial").expect("initial");
        let cursor = current_cursor().expect("macOS keeps a cursor");
        assert!(volume_id(&root).is_some());

        // Act: mutate after cursor, then open stream from cursor.
        std::fs::write(deep.join("f.bin"), b"initial plus growth").expect("grow");
        let watch = Watch::start_from(&root, Some(cursor)).expect("start_from");

        let start = Instant::now();
        let mut dirs = HashSet::new();
        let mut history_done = false;
        let mut last_cursor = None;
        while (!history_done || !dirs.contains(&deep)) && start.elapsed() < Duration::from_secs(5) {
            let c = watch.changed();
            dirs.extend(c.dirs);
            history_done |= c.history_done;
            if let Some(id) = c.cursor {
                last_cursor = Some(last_cursor.map_or(id, |cur: u64| cur.max(id)));
            }
            std::thread::sleep(Duration::from_millis(30));
        }

        // Assert
        assert!(history_done, "expected HistoryDone");
        assert!(dirs.contains(&deep), "expected {:?} in {dirs:?}", deep);
        assert!(last_cursor.is_some_and(|id| id >= cursor));
    }

    #[test]
    fn past_the_folders_the_watch_keeps_it_asks_for_everything_once_keeping_its_place_then_starts_over() {
        // Arrange
        let gathered = Gathered::default();

        // Act: one folder more than it keeps, each as the OS says it, the
        // OS's cursor moving on; then one more after the first look.
        for i in 0..=MOST_FOLDERS {
            gathered.note(|c| {
                c.dirs.insert(PathBuf::from(format!("/d{i}")));
                bump_cursor(&mut c.cursor, i as u64 + 1);
            });
        }
        let first = gathered.take();
        gathered.note(|c| {
            c.dirs.insert(PathBuf::from("/after"));
        });
        let second = gathered.take();

        // Assert
        assert!(first.rescan_all);
        assert!(first.dirs.is_empty(), "everything is read again instead");
        assert_eq!(first.cursor, Some(MOST_FOLDERS as u64 + 1));
        assert!(!second.rescan_all);
        assert_eq!(second.dirs, HashSet::from([PathBuf::from("/after")]));
    }

    #[test]
    fn folders_named_beside_a_loss_are_kept_as_everything_may_be_read_again_only_later() {
        // Arrange
        let gathered = Gathered::default();

        // Act: a folder, a loss, another folder.
        let folder = |name: &str| {
            gathered.note(|c| {
                c.dirs.insert(PathBuf::from(name));
            });
        };
        folder("/before");
        gathered.note(|c| c.rescan_all = true);
        folder("/after");
        let got = gathered.take();

        // Assert
        assert!(got.rescan_all);
        assert_eq!(got.dirs, HashSet::from(["/before", "/after"].map(PathBuf::from)));
    }

    #[test]
    fn what_the_os_says_of_before_everything_was_read_is_dropped_but_that_its_replay_ended() {
        // Arrange: everything read since cursor 50.
        let (watch, feed) = Watch::manual(Path::new("/virtual"), Reach::Whole);
        let said = |cursor: Option<u64>, name: &str| Changes {
            dirs: [PathBuf::from(name)].into(),
            rescan_all: true,
            history_done: true,
            cursor,
            ..Changes::default()
        };
        watch.read_to(50);

        // Act: a loss and a folder of before, of just then, of after, and
        // of an OS that numbers nothing.
        let mut got = Vec::new();
        for (cursor, name) in [(Some(40), "/a"), (Some(50), "/b"), (Some(51), "/c"), (None, "/d")] {
            feed.send(said(cursor, name));
            let c = watch.changed();
            got.push((c.rescan_all, c.dirs.len(), c.history_done, c.cursor));
        }

        // Assert
        assert_eq!(
            got,
            [
                (false, 0, true, Some(40)),
                (false, 0, true, Some(50)),
                (true, 1, true, Some(51)),
                (true, 1, true, None)
            ]
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_replay_says_nothing_of_changes_made_before_everything_was_read_and_all_of_those_since() {
        // Arrange: a folder changed since the cursor replayed from, then
        // everything read, then another folder changed.
        let dir = tempfile::tempdir().expect("tempdir");
        let root = std::fs::canonicalize(dir.path()).expect("canonical");
        for name in ["before", "after"] {
            std::fs::create_dir(root.join(name)).expect("a folder");
        }
        std::thread::sleep(Duration::from_millis(500));
        let since = current_cursor();
        std::fs::write(root.join("before/f"), b"x").expect("a change");
        // Numbered once the OS has taken it in.
        std::thread::sleep(Duration::from_millis(1_500));
        let read = current_cursor().expect("a cursor");
        std::fs::write(root.join("after/f"), b"x").expect("a change");

        // Act
        let watch = Watch::start_from(&root, since).expect("watching");
        watch.read_to(read);
        let (mut dirs, mut done) = (HashSet::new(), false);
        let start = Instant::now();
        while !(done && dirs.contains(&root.join("after"))) && start.elapsed() < Duration::from_secs(10) {
            let c = watch.changed();
            dirs.extend(c.dirs);
            done |= c.history_done;
            std::thread::sleep(Duration::from_millis(30));
        }

        // Assert
        assert!(done, "the replay's end is still said");
        assert!(dirs.contains(&root.join("after")), "{dirs:?}");
        assert!(!dirs.contains(&root.join("before")), "{dirs:?}");
    }

    #[test]
    fn manual_watch_delivers_changes_and_triggers_waker() {
        // Arrange
        let root = PathBuf::from("/virtual");
        let (watch, feed) = Watch::manual(&root, Reach::Whole);
        let woken = Arc::new(AtomicBool::new(false));
        let woken_flag = Arc::clone(&woken);
        watch.wake_with(move || woken_flag.store(true, Ordering::Release));

        // Act
        feed.send(Changes {
            rescan_all: true,
            history_done: true,
            cursor: Some(99),
            ..Changes::default()
        });
        let got = watch.changed();

        // Assert
        assert!(woken.load(Ordering::Acquire));
        assert!(got.rescan_all);
        assert!(got.history_done);
        assert_eq!(got.cursor, Some(99));
    }
}
