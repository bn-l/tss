//! Deleting (plan, section 8.6): the one thing tss does that can hurt, so
//! the one with the most checks.
//!
//! - Each item is checked against what the scan recorded before anything
//!   is touched: a folder by its inode; a file by its kind, length and
//!   modification time. An item that changed since is refused.
//! - Protected paths are refused whatever is asked: `/`, the home folder,
//!   the scan's root, system folders, cloud-synced folders, credentials and
//!   tool configuration, and what the config file adds.
//! - Intent is written to a journal, and synced, before anything is touched;
//!   [`recover`] finishes or reports what a crash interrupted.
//! - Items go to the Trash by default; to a folder standing in for it during
//!   development; or, asked for, are gone for good.

mod journal;
mod protect;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub use journal::{Journal, Recovered, hex, unhex};
pub use protect::Protect;

/// What the scan recorded of an item, to compare with what is there now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expect {
    /// A folder: its inode.
    Dir { inode: u64 },
    /// A file, link or special file: its kind, length and modification
    /// time, in seconds since 1970.
    File { kind: Kind, size: u64, mtime: i64 },
}

/// What a file entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Symlink,
    /// A FIFO, socket or device.
    Other,
}

/// An item to delete: where it is, and what the scan saw there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    pub expect: Expect,
}

/// Where deleted items go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The system's Trash.
    Trash,
    /// A folder standing in for the Trash, during development
    /// (`TSS_TRASH_DIR`), so nothing reaches the real one.
    Folder(PathBuf),
    /// Gone for good.
    Permanent,
}

/// Why an item wasn't deleted.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("it has changed since the scan: {0}")]
    Changed(&'static str),
    #[error("it is protected: {0}")]
    Protected(&'static str),
    #[error("it is gone already")]
    Gone,
    #[error("{0}")]
    Failed(String),
}

/// Deletes items, safely.
#[derive(Debug)]
pub struct Deleter {
    mode: Mode,
    protect: Protect,
    journal: Journal,
}

impl Deleter {
    pub fn new(mode: Mode, protect: Protect, journal: Journal) -> Deleter {
        Deleter { mode, protect, journal }
    }

    /// Deletes `t`, once it is checked to be what the scan saw and not
    /// protected, with the intent written down first.
    ///
    /// # Errors
    ///
    /// Why it wasn't deleted.
    pub fn delete(&self, t: &Target) -> Result<(), Refused> {
        if let Some(why) = self.protect.refuses(&t.path) {
            return Err(Refused::Protected(why));
        }
        check(t)?;
        let id = self
            .journal
            .intend(journal::deleting(t, &self.mode))
            .map_err(|e| Refused::Failed(format!("can't write the journal: {e}")))?;
        act(&t.path, &self.mode)?;
        self.journal
            .done(id)
            .map_err(|e| Refused::Failed(format!("deleted, but can't write the journal: {e}")))
    }
}

/// Finishes the deletions a crash interrupted, in the journal at `path`:
/// each still what was recorded is deleted, the rest are reported. The
/// journal is then emptied. Running it twice changes nothing more.
///
/// # Errors
///
/// If the journal can't be read or emptied.
pub fn recover(path: &Path, protect: &Protect) -> io::Result<Vec<Recovered>> {
    let journal = Journal::at(path.to_owned());
    let mut out = Vec::new();
    for (target, mode) in journal.interrupted()?.iter().filter_map(journal::read_deleting) {
        let result = if !target.path.exists() && fs::symlink_metadata(&target.path).is_err() {
            Err(Refused::Gone)
        } else if let Some(why) = protect.refuses(&target.path) {
            Err(Refused::Protected(why))
        } else {
            check(&target).and_then(|()| act(&target.path, &mode))
        };
        out.push(Recovered { target, result });
    }
    journal.clear()?;
    Ok(out)
}

/// `Ok` if `t` is still what the scan saw.
fn check(t: &Target) -> Result<(), Refused> {
    let meta = fs::symlink_metadata(&t.path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => Refused::Gone,
        _ => Refused::Failed(e.to_string()),
    })?;
    match t.expect {
        Expect::Dir { inode } => {
            if !meta.is_dir() {
                return Err(Refused::Changed("it isn't a folder any more"));
            }
            if identity(&meta).is_some_and(|now| now != inode) {
                return Err(Refused::Changed("another folder has its name"));
            }
        }
        Expect::File { kind, size, mtime } => {
            let now = if meta.file_type().is_symlink() {
                Kind::Symlink
            } else if meta.is_file() {
                Kind::File
            } else {
                Kind::Other
            };
            if now != kind {
                return Err(Refused::Changed("it is another kind of file"));
            }
            if meta.len() != size {
                return Err(Refused::Changed("its length changed"));
            }
            let modified = meta
                .modified()
                .ok()
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64);
            if modified.is_some_and(|m| m != mtime) {
                return Err(Refused::Changed("it was modified"));
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn identity(meta: &fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.ino())
}

#[cfg(not(unix))]
fn identity(_meta: &fs::Metadata) -> Option<u64> {
    None
}

/// Deletes `path` the `mode`'s way.
fn act(path: &Path, mode: &Mode) -> Result<(), Refused> {
    let failed = |e: String| Refused::Failed(e);
    match mode {
        Mode::Trash => trash::delete(path).map_err(|e| failed(e.to_string())),
        Mode::Folder(folder) => {
            fs::create_dir_all(folder).map_err(|e| failed(e.to_string()))?;
            let name = path.file_name().map_or_else(|| "item".into(), |n| n.to_os_string());
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let mut into = folder.join(&name);
            if into.exists() {
                let mut unique = name;
                unique.push(format!(".{stamp}"));
                into = folder.join(unique);
            }
            fs::rename(path, &into).map_err(|e| failed(format!("can't move it to {}: {e}", folder.display())))
        }
        Mode::Permanent => {
            let meta = fs::symlink_metadata(path).map_err(|e| failed(e.to_string()))?;
            if meta.is_dir() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            }
            .map_err(|e| failed(e.to_string()))
        }
    }
}

#[cfg(test)]
mod tests;
