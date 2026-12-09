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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam_channel::{Receiver, Sender, TrySendError};
use tracing::{info, warn};

/// Bounded event queue capacity: prevents unbounded RAM growth under massive
/// filesystem bursts. Overflow triggers `Changes::rescan_all`.
const CHANNEL_CAP: usize = 4_096;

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
        events: Receiver<tss_os::fsevents::Event>,
        overflow: Arc<AtomicBool>,
    },
    #[cfg(not(target_os = "macos"))]
    Notify {
        watcher: notify::RecommendedWatcher,
        events: Receiver<notify::Result<notify::Event>>,
        overflow: Arc<AtomicBool>,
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
        let canonical_root = canonical_or_abs(root);
        let (send, events) = crossbeam_channel::bounded(CHANNEL_CAP);
        let overflow = Arc::new(AtomicBool::new(false));
        let wake: Wake = Arc::default();
        let waking = Arc::clone(&wake);
        let overflow_cb = Arc::clone(&overflow);

        let stream = tss_os::fsevents::Stream::start(
            &canonical_root,
            since,
            std::time::Duration::from_millis(200),
            move |event| {
                match send.try_send(event) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        overflow_cb.store(true, Ordering::Release);
                    }
                    Err(TrySendError::Disconnected(_)) => return,
                }
                fire_wake(&waking);
            },
        )?;
        info!(
            root = %root.display(),
            canonical = %canonical_root.display(),
            since,
            reach = ?Reach::Whole,
            "watching for changes via FSEvents"
        );
        Ok(Watch {
            backend: Backend::Mac {
                _stream: stream,
                events,
                overflow,
            },
            wake,
            display_root: root.to_owned(),
            canonical_root,
            reach: Reach::Whole,
        })
    }

    #[cfg(not(target_os = "macos"))]
    fn start_notify(root: &Path) -> io::Result<Watch> {
        use notify::{RecursiveMode, Watcher};

        let canonical_root = canonical_or_abs(root);
        let (send, events) = crossbeam_channel::bounded(CHANNEL_CAP);
        let overflow = Arc::new(AtomicBool::new(false));
        let wake: Wake = Arc::default();
        let waking = Arc::clone(&wake);
        let overflow_cb = Arc::clone(&overflow);

        let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if let Ok(ref e) = event
                && !e.need_rescan()
                && !is_mutation_event(&e.kind)
            {
                return;
            }
            match send.try_send(event) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    overflow_cb.store(true, Ordering::Release);
                }
                Err(TrySendError::Disconnected(_)) => return,
            }
            fire_wake(&waking);
        })
        .map_err(io::Error::other)?;

        let reach = if cfg!(windows) { Reach::Whole } else { Reach::Followed };
        if reach == Reach::Whole {
            watcher
                .watch(&canonical_root, RecursiveMode::Recursive)
                .map_err(io::Error::other)?;
        }
        info!(
            root = %root.display(),
            canonical = %canonical_root.display(),
            ?reach,
            "watching for changes"
        );
        Ok(Watch {
            backend: Backend::Notify {
                watcher,
                events,
                overflow,
                followed: HashSet::new(),
            },
            wake,
            display_root: root.to_owned(),
            canonical_root,
            reach,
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
        };
        (watch, feed)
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
                        warn!("can't watch a folder: {e}");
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
            Backend::Mac { events, overflow, .. } => {
                if overflow.swap(false, Ordering::AcqRel) {
                    warn!("the change event queue overflowed; the whole tree will be read again");
                    out.rescan_all = true;
                }
                for event in events.try_iter() {
                    match event {
                        tss_os::fsevents::Event::Dir { path, id } => {
                            bump_cursor(&mut out.cursor, id);
                            if let Some(translated) = self.translate(&path) {
                                out.dirs.insert(translated);
                            }
                        }
                        tss_os::fsevents::Event::Subtree { path, id } => {
                            bump_cursor(&mut out.cursor, id);
                            if let Some(translated) = self.translate(&path) {
                                if translated == self.display_root {
                                    out.rescan_all = true;
                                } else {
                                    out.subtrees.insert(translated);
                                }
                            } else if self.canonical_root.starts_with(&path) {
                                out.rescan_all = true;
                            }
                        }
                        tss_os::fsevents::Event::RescanAll { id } => {
                            bump_cursor(&mut out.cursor, id);
                            warn!(
                                "FSEvents reported lost/wrapped/root-changed events; the whole tree will be read again"
                            );
                            out.rescan_all = true;
                        }
                        tss_os::fsevents::Event::HistoryDone { id } => {
                            bump_cursor(&mut out.cursor, id);
                            out.history_done = true;
                        }
                    }
                }
            }
            #[cfg(not(target_os = "macos"))]
            Backend::Notify { events, overflow, .. } => {
                if overflow.swap(false, Ordering::AcqRel) {
                    warn!("the change event queue overflowed; the whole tree will be read again");
                    out.rescan_all = true;
                }
                for event in events.try_iter() {
                    match event {
                        Ok(e) if e.need_rescan() => {
                            warn!("the OS lost change events; the whole tree will be read again");
                            out.rescan_all = true;
                        }
                        Ok(e) => {
                            for path in e.paths {
                                let Some(translated) = self.translate(&path) else {
                                    continue;
                                };
                                let folder = if translated == self.display_root {
                                    translated
                                } else {
                                    translated
                                        .parent()
                                        .map_or_else(|| self.display_root.clone(), Path::to_path_buf)
                                };
                                if folder.starts_with(&self.display_root) {
                                    out.dirs.insert(folder);
                                }
                            }
                        }
                        Err(e) => warn!("a change event couldn't be read: {e}"),
                    }
                }
            }
            Backend::Manual { events } => {
                for batch in events.try_iter() {
                    out.dirs.extend(batch.dirs);
                    out.subtrees.extend(batch.subtrees);
                    out.rescan_all |= batch.rescan_all;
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

    #[cfg(target_os = "linux")]
    #[test]
    fn more_changes_than_the_queue_holds_before_they_are_read_ask_for_everything_again() {
        // Arrange: a followed folder, nothing read from the watch.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = std::fs::canonicalize(dir.path()).expect("its real path");
        let mut watch = Watch::start(&root).expect("watching");
        watch.follow(std::slice::from_ref(&root));
        std::thread::sleep(Duration::from_millis(200));

        // Act: more files made than the queue between inotify and tss
        // holds, then the watch read once they have all arrived.
        for i in 0..(2 * CHANNEL_CAP) {
            std::fs::write(root.join(format!("f{i}")), b"x").expect("a file");
        }
        std::thread::sleep(Duration::from_millis(500));
        let first = watch.changed();
        let second = watch.changed();

        // Assert: the overflow asks for everything once, then is over.
        assert!(first.rescan_all, "{first:?}");
        assert!(!second.rescan_all);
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
