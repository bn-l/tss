//! Live updates (plan, section 10.4): which folders of a scanned tree
//! changed, from the OS, for the interface to read again.
//!
//! - **macOS:** one FSEvents stream on the scan's root covers the whole
//!   tree cheaply.
//! - **Windows:** `ReadDirectoryChangesW` on the root, recursive, covers
//!   the whole tree too (it first runs in phase 9).
//! - **Linux:** inotify needs a watch for every folder, and a whole home
//!   folder would run out of them, so only the folders on screen and those
//!   above are watched ([`Watch::follow`]); "live" then covers those.
//!   fanotify, which can watch a whole file system, needs root.
//!
//! Watching starts when the scan does, so a change to a folder already
//! read isn't missed: it is kept until the scan ends. An event names an
//! entry; the folder holding it is what changed, as its listing did. When
//! the OS says events were lost, the root is reported changed.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crossbeam_channel::Receiver;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use tracing::{debug, info, warn};

/// What the OS can watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// The whole tree (FSEvents, `ReadDirectoryChangesW`).
    Whole,
    /// Only the folders followed (inotify).
    Followed,
}

/// Called as each event arrives, to wake whoever waits for them.
type Wake = Arc<Mutex<Option<Box<dyn Fn() + Send>>>>;

/// A watch on a scanned tree.
pub struct Watch {
    watcher: RecommendedWatcher,
    wake: Wake,
    events: Receiver<notify::Result<Event>>,
    root: PathBuf,
    reach: Reach,
    followed: HashSet<PathBuf>,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch")
            .field("root", &self.root)
            .field("reach", &self.reach)
            .field("followed", &self.followed.len())
            .finish_non_exhaustive()
    }
}

impl Watch {
    /// Starts watching the tree at `root`: all of it where the OS can (on
    /// macOS and Windows); elsewhere, none of it until [`Watch::follow`]
    /// says which folders.
    ///
    /// # Errors
    ///
    /// If the OS's watch can't be set up.
    pub fn start(root: &Path) -> notify::Result<Watch> {
        let (send, events) = crossbeam_channel::unbounded();
        let wake: Wake = Arc::default();
        let waking = Arc::clone(&wake);
        let mut watcher = notify::recommended_watcher(move |event| {
            if send.send(event).is_ok()
                && let Some(w) = waking
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
            {
                w();
            }
        })?;
        let reach = if cfg!(any(target_os = "macos", windows)) {
            Reach::Whole
        } else {
            Reach::Followed
        };
        if reach == Reach::Whole {
            watcher.watch(root, RecursiveMode::Recursive)?;
        }
        info!(root = %root.display(), ?reach, "watching for changes");
        Ok(Watch {
            watcher,
            wake,
            events,
            root: root.to_owned(),
            reach,
            followed: HashSet::new(),
        })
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
    pub fn follow(&mut self, dirs: &[PathBuf]) {
        if self.reach == Reach::Whole {
            return;
        }
        let wanted: HashSet<PathBuf> = dirs.iter().cloned().collect();
        for gone in self.followed.difference(&wanted) {
            let _ = self.watcher.unwatch(gone);
        }
        for new in wanted.difference(&self.followed) {
            if let Err(e) = self.watcher.watch(new, RecursiveMode::NonRecursive) {
                warn!(path = %new.display(), "can't watch a folder: {e}");
            }
        }
        debug!(folders = wanted.len(), "watching the folders on screen");
        self.followed = wanted;
    }

    /// The folders whose listings changed since last asked: each entry's
    /// folder, or the root when events were lost.
    pub fn changed(&self) -> HashSet<PathBuf> {
        let mut out = HashSet::new();
        for event in self.events.try_iter() {
            match event {
                Ok(e) if e.need_rescan() => {
                    warn!("the OS lost change events; the whole tree is read again");
                    out.insert(self.root.clone());
                }
                Ok(e) => {
                    for path in e.paths {
                        let folder = if path == self.root {
                            path
                        } else {
                            path.parent().map_or_else(|| self.root.clone(), Path::to_path_buf)
                        };
                        if folder.starts_with(&self.root) {
                            out.insert(folder);
                        }
                    }
                }
                Err(e) => warn!("a change event couldn't be read: {e}"),
            }
        }
        out
    }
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
            seen.extend(watch.changed());
            std::thread::sleep(Duration::from_millis(20));
        }

        // Assert
        assert!(seen.contains(&root.join("music")), "{seen:?}");
        assert!(start.elapsed() < Duration::from_secs(1), "took {:?}", start.elapsed());
    }
}
