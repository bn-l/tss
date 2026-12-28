//! The scan cache (plan, section 10.2): a snapshot of each folder scanned,
//! in tss's cache folder, so the next look at it opens at once while a
//! fresh scan runs behind it.
//!
//! A folder's snapshot is filed under a hash of its canonical path and of
//! the settings that change what a scan finds; reading one back checks its
//! header names that same folder and settings. The cache holds at most
//! [`MAX`] bytes by default (`cache-max`): saving a snapshot that would go
//! over removes the oldest first, though never the one just saved.
//! Snapshots hold file names, so the folder is 0700 and each file 0600.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use tracing::{debug, info, warn};
use tss_tree::Tree;

use crate::Header;

/// The most the cache holds by default.
pub const MAX: u64 = 200 << 20;

/// The scan cache in one folder.
#[derive(Clone, Debug)]
pub struct Cache {
    dir: PathBuf,
    max: u64,
}

impl Cache {
    /// The cache in `dir`, holding at most `max` bytes.
    pub fn at(dir: PathBuf, max: u64) -> Cache {
        Cache { dir, max }
    }

    /// Where the snapshot of `root`, scanned as `options` say, is kept.
    pub fn file(&self, root: &[u8], options: u64) -> PathBuf {
        // FNV-1a: stable from run to run, which std's hasher isn't.
        let h = tss_os::fs::fnv1a64_update(tss_os::fs::fnv1a64(root), &options.to_le_bytes());
        self.dir.join(format!("{h:016x}.tss"))
    }

    /// True when a snapshot of `root`, scanned as `options` say, is kept,
    /// unread: whether it is one is for reading it to say.
    pub fn has(&self, root: &[u8], options: u64) -> bool {
        self.file(root, options).is_file()
    }

    /// Reads only the header of `root`'s cached snapshot (without decompressing
    /// the tree's frames), returning `None` if absent, mismatched, or damaged.
    pub fn load_header(&self, root: &[u8], options: u64) -> Option<Header> {
        let file = self.file(root, options);
        match crate::read_header(&file) {
            Ok(header) if header.root == root && header.options == options => Some(header),
            Ok(_) => {
                warn!("a cached snapshot of another folder or settings, set aside");
                debug!(path = %file.display(), "set aside");
                None
            }
            Err(crate::Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                info!("scan cache miss");
                None
            }
            Err(e) => {
                warn!("a cached snapshot rejected: {e}");
                debug!(path = %file.display(), "rejected");
                None
            }
        }
    }

    /// The snapshot of `root`, scanned as `options` say, as its sections,
    /// for the tree they hold to be checked and built from them: none if
    /// there is none, or it is of another folder or settings, or doesn't
    /// read back, each said in the log.
    pub fn read(&self, root: &[u8], options: u64) -> Option<(Header, crate::Sections)> {
        let file = self.file(root, options);
        let began = std::time::Instant::now();
        match crate::read(&file) {
            Ok((header, sections)) if header.root == root && header.options == options => {
                info!(
                    seconds = began.elapsed().as_secs_f64(),
                    bytes = [
                        &sections.dirs,
                        &sections.dir_names,
                        &sections.files,
                        &sections.file_names,
                        &sections.rest
                    ]
                    .iter()
                    .map(|s| s.len())
                    .sum::<usize>(),
                    "scan cache hit"
                );
                Some((header, sections))
            }
            Ok(_) => {
                warn!("a cached snapshot of another folder or settings, set aside");
                debug!(path = %file.display(), "set aside");
                None
            }
            Err(crate::Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                info!("scan cache miss");
                None
            }
            Err(e) => {
                warn!("a cached snapshot rejected: {e}");
                debug!(path = %file.display(), "rejected");
                None
            }
        }
    }

    /// Saves `tree` as the snapshot `header` describes, then removes the
    /// oldest others while the cache holds more than it may.
    ///
    /// # Errors
    ///
    /// If the snapshot can't be written.
    pub fn save(&self, header: &Header, tree: &Tree) -> io::Result<()> {
        let sections = tree
            .to_sections()
            .ok_or_else(|| io::Error::other("the scan hasn't finished"))?;
        self.save_sections(header, &sections)
    }

    /// As [`Cache::save`], with the tree already as sections: so the tree
    /// is needed only for the moment they take, and the rest, compressing
    /// and writing, can be done on another thread.
    ///
    /// # Errors
    ///
    /// If the snapshot can't be written.
    pub fn save_sections(&self, header: &Header, sections: &crate::Sections) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        #[cfg(unix)]
        fs::set_permissions(&self.dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let file = self.file(&header.root, header.options);
        crate::write(&file, header, sections)?;
        if let Err(e) = self.prune(&file) {
            warn!("can't keep the scan cache within its size: {e}");
        }
        Ok(())
    }

    /// Removes the oldest snapshots, not `keep`, while the cache holds more
    /// than it may; and what writes cut off by a crash left, an hour on.
    fn prune(&self, keep: &Path) -> io::Result<()> {
        let torn = |name: &str| name.contains(".tmp-") || name.starts_with(tss_os::fs::UNFINISHED);
        match tss_os::fs::remove_cut_off(&self.dir, torn) {
            Ok(0) => {}
            Ok(bytes) => info!(bytes, "removed what writes to the scan cache cut off part way left"),
            Err(e) => warn!("can't remove what a write to the scan cache cut off part way left: {e}"),
        }
        let mut snapshots: Vec<(SystemTime, u64, PathBuf)> = fs::read_dir(&self.dir)?
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "tss"))
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                Some((meta.modified().ok()?, meta.len(), e.path()))
            })
            .collect();
        snapshots.sort();
        let mut total: u64 = snapshots.iter().map(|s| s.1).sum();
        for (_, len, path) in snapshots {
            if total <= self.max {
                break;
            }
            if path != keep {
                match fs::remove_file(&path) {
                    Ok(()) => {
                        info!("an old snapshot removed from the scan cache");
                        debug!(path = %path.display(), "removed");
                        total = total.saturating_sub(len);
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        total = total.saturating_sub(len);
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }
}
