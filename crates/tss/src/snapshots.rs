//! The scan cache (plan, section 10.2), on macOS only: a snapshot of each
//! folder opened in the interface, which the next look at it opens at once
//! and catches up with what FSEvents says changed since, reading only the
//! folders named. A folder with no snapshot of its own opens from its part
//! of a folder above it, as the home folder does from a scan of `/`.
//! Linux and Windows keep no history of changes to catch up
//! from, so there every look is a scan, and nothing is kept.

pub use imp::Snapshots;

/// A snapshot to catch up from: its tree, and the watch replaying what
/// changed since.
pub struct Reopened {
    pub tree: tss_tree::Tree,
    pub watch: tss_watch::Watch,
    /// When the tree was up to date: seconds since 1970.
    pub since: i64,
    /// The OS's change cursor it was up to date to.
    pub cursor: u64,
}

#[cfg(target_os = "macos")]
mod imp {
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use tracing::{debug, info, warn};
    use tss_config::settings::CACHE_MAX;
    use tss_config::{Locations, Settings};
    use tss_scan::{DirId, names};
    use tss_snapshot::cache::Cache;
    use tss_snapshot::{Header, Sections};
    use tss_tree::Tree;
    use tss_tui::{Finished, Settled};

    use super::Reopened;
    use crate::Saves;
    use crate::cli::Cli;

    /// The snapshots of one folder, opened in the interface.
    #[derive(Clone)]
    pub struct Snapshots {
        cache: Cache,
        /// The folder's canonical path: `tss .` and its full path are the
        /// same folder.
        canonical: Vec<u8>,
        /// The settings that change what a scan finds, hashed.
        options: u64,
        /// The volume's FSEvents history, which a snapshot's cursor counts
        /// in; none on a volume without one, such as a network share.
        volume: Option<String>,
        /// Scan afresh this once (`--refresh`).
        refresh: bool,
        /// The last snapshot's total: a fresh scan's estimate.
        estimate: Option<u64>,
    }

    impl Snapshots {
        /// The snapshots of the folder at `path`, unless `--no-cache`.
        pub fn open(cli: &Cli, settings: &Settings, locations: &Locations, path: &Path) -> Option<Snapshots> {
            if cli.no_cache {
                return None;
            }
            let canonical = std::fs::canonicalize(path).map_or_else(
                |_| names::to_bytes(path.as_os_str()).into_owned(),
                |p| names::to_bytes(p.as_os_str()).into_owned(),
            );
            Some(Snapshots {
                cache: Cache::at(locations.cache.join("scans"), settings.get(&CACHE_MAX).0),
                canonical,
                options: crate::result_options(settings),
                volume: tss_watch::volume_id(path),
                refresh: cli.refresh,
                estimate: None,
            })
        }

        /// Whether a saved scan may open the folder: its own, or one of a
        /// folder above it. Only looked for, nothing read.
        pub fn kept(&self) -> bool {
            !self.refresh
                && Path::new(std::ffi::OsStr::from_bytes(&self.canonical))
                    .ancestors()
                    .any(|folder| self.cache.has(&names::to_bytes(folder.as_os_str()), self.options))
        }

        /// The last snapshot of the folder, if it can be caught up with: it
        /// records where in its volume's change history it was up to date,
        /// and that history still reaches back there. Failing that, the
        /// nearest of a folder above it that can be, holding this folder
        /// read whole, as a scan of `/` holds the home folder: this folder's
        /// part of it, caught up with the changes in it alone. Otherwise the
        /// folder is scanned afresh, and the reason logged. Its folders are
        /// given to `outline` as soon as they are read, before its files.
        pub fn reopen(&mut self, path: &Path, outline: &dyn Fn(Tree)) -> Option<Reopened> {
            let own = self.cache.load_header(&self.canonical, self.options);
            self.estimate = own.as_ref().and_then(|h| h.allocated);
            let canonical = self.canonical.clone();
            let mine = self.volume.clone();
            if let Some(reopened) = own.and_then(|h| self.catch_up(path, &canonical, &h, mine.as_deref(), outline)) {
                return Some(reopened);
            }
            if self.refresh {
                return None;
            }
            let folder = Path::new(std::ffi::OsStr::from_bytes(&canonical));
            folder.ancestors().skip(1).find_map(|above| {
                let root = names::to_bytes(above.as_os_str()).into_owned();
                if !self.cache.has(&root, self.options) {
                    return None;
                }
                info!("the scan of a folder above this one is kept");
                debug!(above = %above.display(), "the scan of a folder above this one is kept");
                if !one_history(above, folder) {
                    info!("not opened from it: this folder is on another disk, which may have been changed elsewhere");
                    return None;
                }
                let header = self.cache.load_header(&root, self.options)?;
                self.catch_up(path, &root, &header, tss_watch::volume_id(above).as_deref(), outline)
            })
        }

        /// The snapshot of the folder `root`, this folder or one above it,
        /// which `header` describes, caught up with from where it was, if it
        /// can be: `volume` is the history of the volume `root` is on now.
        /// Its folders go to `outline` first.
        fn catch_up(
            &self,
            path: &Path,
            root: &[u8],
            header: &Header,
            volume: Option<&str>,
            outline: &dyn Fn(Tree),
        ) -> Option<Reopened> {
            let cursor = self.can_catch_up(header, volume)?;
            let watch = tss_watch::Watch::start_from(path, Some(cursor))
                .inspect_err(|e| warn!("can't replay the changes since the snapshot, so scanning afresh: {e}"))
                .ok()?;
            let (header, sections) = self.cache.read(root, self.options)?;
            // Saved again by another tss since its header was read.
            if header.cursor != Some(cursor) {
                info!("the snapshot changed as it was read; scanning afresh");
                return None;
            }
            let started = std::time::Instant::now();
            let sections = if root == self.canonical {
                sections
            } else {
                self.part_of(sections, root)?
            };
            let unsound =
                |e: &tss_tree::snapshot::Invalid| warn!("the saved scan doesn't read back, so scanning afresh: {e}");
            outline(Tree::outline(&sections).inspect_err(unsound).ok()?);
            let outlined = started.elapsed().as_secs_f64();
            let tree = Tree::from_sections(&sections).inspect_err(unsound).ok()?;
            info!(
                entries = tree.totals(DirId::ROOT).items,
                tree_bytes = tree.memory(),
                folders_seconds = outlined,
                seconds = started.elapsed().as_secs_f64(),
                "the saved scan read back, its folders first"
            );
            info!(cursor, "catching up with the changes since the snapshot");
            Some(Reopened {
                tree,
                watch,
                since: header.ended,
                cursor,
            })
        }

        /// This folder's part of `sections`, the scan of the folder `above`
        /// it: none, the reason logged, if the scan didn't read it whole.
        fn part_of(&self, sections: Sections, above: &[u8]) -> Option<Sections> {
            let below = self.canonical.strip_prefix(above)?;
            match sections.part(below.split(|&b| b == b'/').filter(|n| !n.is_empty()), &self.canonical) {
                Ok(Some(part)) => {
                    info!("this folder taken from the scan of the one above");
                    Some(part)
                }
                Ok(None) => {
                    info!("scanning afresh: the scan of the folder above doesn't hold this one read whole");
                    None
                }
                Err(e) => {
                    warn!("can't take this folder from the scan of the one above, so scanning afresh: {e}");
                    None
                }
            }
        }

        /// The cursor to catch up from, if the snapshot `header` describes
        /// can be, `volume` being the history of the volume it is of now.
        fn can_catch_up(&self, header: &Header, volume: Option<&str>) -> Option<u64> {
            let fresh = |why: &str| {
                info!("scanning afresh: {why}");
                None
            };
            if self.refresh {
                return fresh("--refresh");
            }
            let (Some(cursor), Some(header_volume)) = (header.cursor, header.volume_id.as_deref()) else {
                return fresh("the snapshot records no place in a change history");
            };
            let Some(volume) = volume else {
                return fresh("the volume has no change history now");
            };
            // A history purged, or the volume formatted again, starts over
            // with a new id, restarts or none.
            if volume != header_volume {
                info!(
                    snapshot = header_volume,
                    now = volume,
                    "scanning afresh: the volume's change history isn't the one the snapshot was made in"
                );
                return None;
            }
            if tss_watch::current_cursor().is_none_or(|now| cursor > now) {
                return fresh("the snapshot is ahead of the volume's change history, as after a restore");
            }
            Some(cursor)
        }

        /// The last snapshot's total, once [`Snapshots::reopen`] has read
        /// it: an estimate for a fresh scan.
        pub fn estimate(&self) -> Option<u64> {
            self.estimate
        }

        /// What saves each tree it is told of, its last full scan started at
        /// `started`, into `saves`: once a scan of everything or catching up
        /// has finished, and as tss quits. A crash loses only the changes
        /// since, which catching up reads again.
        pub fn saver(self, started: i64, saves: Saves) -> Finished {
            let mut last = None;
            Box::new(move |tree: Tree, settled: Settled| {
                // Not taken for saved, so the next it is told of is.
                if !tree.is_whole() {
                    info!("the scan isn't saved now: a folder of it is still being put in");
                    return;
                }
                let state = (tree.version(DirId::ROOT), tree.dir_capacity());
                if last == Some(state) {
                    return;
                }
                last = Some(state);
                let header = Header {
                    tss: env!("CARGO_PKG_VERSION").into(),
                    root: self.canonical.clone(),
                    options: self.options,
                    started,
                    ended: tss_os::time::unix_now(),
                    cursor: settled.cursor,
                    volume_id: self.volume.clone(),
                    allocated: Some(tree.totals(DirId::ROOT).allocated),
                };
                save(&self.cache, header, tree, &saves);
            })
        }
    }

    /// The volume of a Mac's own files, which its system volume, `/`, shows
    /// as if they were in it: the two are kept, and their changes told, as
    /// one.
    const DATA_VOLUME: &str = "/System/Volumes/Data";

    /// Whether what changes in `folder` is told in the change history of the
    /// disk that `above`, a folder it is in, is on. Another disk mounted
    /// there has a history of its own: unplugged and changed on another
    /// computer, that of `above` says nothing of it.
    fn one_history(above: &Path, folder: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let disk = |p: &Path| std::fs::metadata(p).ok().map(|m| m.dev());
        let Some(own) = disk(folder) else {
            return false;
        };
        disk(above) == Some(own) || (above == Path::new("/") && disk(Path::new(DATA_VOLUME)) == Some(own))
    }

    /// Saves `tree`, a clone the interface no longer writes to, to the
    /// cache: its sections are taken, compressed and written on a thread of
    /// their own, added to `saves`.
    fn save(cache: &Cache, header: Header, tree: Tree, saves: &Saves) {
        let cache = cache.clone();
        let saving = std::thread::Builder::new().name("tss-save".into()).spawn(move || {
            let Some(sections) = tree.to_sections() else {
                return;
            };
            drop(tree);
            if let Err(e) = cache.save_sections(&header, &sections) {
                warn!("can't save the scan to the cache: {e}");
            }
        });
        match saving {
            Ok(handle) => saves
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(handle),
            Err(e) => warn!("can't start saving the scan: {e}"),
        }
    }

    #[cfg(test)]
    mod tests {
        use std::path::PathBuf;

        use super::*;

        fn snapshots(volume: Option<&str>, refresh: bool) -> Snapshots {
            Snapshots {
                cache: Cache::at(PathBuf::from("unused"), 0),
                canonical: b"/x".to_vec(),
                options: 0,
                volume: volume.map(Into::into),
                refresh,
                estimate: None,
            }
        }

        fn header(cursor: Option<u64>, volume: Option<&str>) -> Header {
            Header {
                tss: "0".into(),
                root: b"/x".to_vec(),
                options: 0,
                started: 0,
                ended: 0,
                cursor,
                volume_id: volume.map(Into::into),
                allocated: Some(1),
            }
        }

        #[test]
        fn a_folder_opens_from_the_scan_of_one_above_it_only_on_the_same_disk() {
            // Arrange: a small disk image, mounted in a folder.
            let dir = tempfile::tempdir().expect("a temporary folder");
            let (image, at) = (dir.path().join("disk.dmg"), dir.path().join("mnt"));
            std::fs::create_dir_all(dir.path().join("beside")).expect("a folder");
            std::fs::create_dir(&at).expect("a folder to mount it at");
            let hdiutil = |args: &[&str]| {
                std::process::Command::new("hdiutil")
                    .args(args)
                    .stdout(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            };
            let (image, mounted) = (image.to_string_lossy(), at.to_string_lossy());
            assert!(hdiutil(&[
                "create", "-size", "4m", "-fs", "HFS+", "-layout", "NONE", &image
            ]));
            assert!(hdiutil(&["attach", "-nobrowse", "-mountpoint", &mounted, &image]));
            std::fs::create_dir(at.join("sub")).expect("a folder on it");

            // Act
            let home = std::env::home_dir().expect("a home folder");
            let found = [
                (Path::new("/"), home.as_path()),
                (dir.path(), &dir.path().join("beside")),
                (Path::new("/"), &at.join("sub")),
                (dir.path(), &at.join("sub")),
                (at.as_path(), &at.join("sub")),
            ]
            .map(|(above, folder)| one_history(above, folder));
            hdiutil(&["detach", "-force", &mounted]);

            // Assert: the home folder from a scan of `/`, though on another
            // volume of the same disk; what is on the image, from its own.
            assert_eq!(found, [true, true, false, false, true]);
        }

        #[test]
        fn a_snapshot_is_caught_up_with_only_from_a_place_in_this_volumes_history_it_hasnt_passed() {
            // Arrange
            let now = tss_watch::current_cursor().expect("macOS keeps a cursor");
            let here = snapshots(Some("V"), false);

            // Act
            let caught_up = |s: &Snapshots, h: Header| s.can_catch_up(&h, s.volume.as_deref());

            // Assert
            assert_eq!(caught_up(&here, header(Some(now), Some("V"))), Some(now));
            assert_eq!(caught_up(&here, header(None, Some("V"))), None, "no place recorded");
            assert_eq!(caught_up(&here, header(Some(now), None)), None, "no history recorded");
            assert_eq!(caught_up(&here, header(Some(now), Some("W"))), None, "another history");
            assert_eq!(
                caught_up(&here, header(Some(now + (1 << 40)), Some("V"))),
                None,
                "ahead of it"
            );
            let refresh = snapshots(Some("V"), true);
            assert_eq!(caught_up(&refresh, header(Some(now), Some("V"))), None, "--refresh");
            let no_history = snapshots(None, false);
            assert_eq!(
                caught_up(&no_history, header(Some(now), Some("V"))),
                None,
                "a volume without one"
            );
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::path::Path;

    use tss_config::{Locations, Settings};
    use tss_tui::Finished;

    use super::Reopened;
    use crate::Saves;
    use crate::cli::Cli;

    /// No snapshots are kept here: there is nothing of one to have.
    #[derive(Clone)]
    pub enum Snapshots {}

    impl Snapshots {
        pub fn open(_: &Cli, _: &Settings, _: &Locations, _: &Path) -> Option<Snapshots> {
            None
        }

        pub fn kept(&self) -> bool {
            match *self {}
        }

        pub fn reopen(&mut self, _: &Path, _: &dyn Fn(tss_tree::Tree)) -> Option<Reopened> {
            match *self {}
        }

        pub fn estimate(&self) -> Option<u64> {
            match *self {}
        }

        pub fn saver(self, _: i64, _: Saves) -> Finished {
            match self {}
        }
    }
}
