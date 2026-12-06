//! Replacing a copy with a clone or a hard link of its original (plan,
//! section 9.6), so its space is freed and its path keeps working.
//!
//! - A clone is a separate file sharing the original's data on disk, so
//!   changing one leaves the other alone. Where the file system has no
//!   clones, it is refused.
//! - A hard link makes both paths one file, so changing either changes both.
//!
//! At the moment of acting the copy and the original are checked against
//! what the finder saw, and compared byte for byte again; any difference
//! refuses the copy. The new file is made under a temporary name beside the
//! copy and renamed over it, so nothing a program expects at that path ever
//! goes missing; a clone first takes the copy's owner, permissions,
//! extended attributes and dates.
//!
//! On Linux a clone is made in place instead (`FIDEDUPERANGE`): the kernel
//! compares the two files and shares their data in one locked step, so the
//! copy keeps its inode and everything about it, and there is nothing to
//! compare first or to clean up after.
//!
//! Each replacement's intent goes in a journal first, as deleting's does.
//! The copy changes only in the last step, a rename, which either happens
//! or doesn't; so all a crash can leave is the temporary file, and
//! [`recover`] removes it.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde_json::json;
use tracing::{info, warn};
use tss_delete::{Journal, Protect, hex, unhex};

use crate::Candidate;

/// What a copy becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Clone,
    Link,
}

impl How {
    fn word(self) -> &'static str {
        match self {
            How::Clone => "clone",
            How::Link => "link",
        }
    }
}

/// Why a copy wasn't replaced.
#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error("{0} has changed since it was read")]
    Changed(String),
    #[error("they are one file already")]
    Same,
    #[error("this file system can't clone files")]
    NoClones,
    #[error("it is protected: {0}")]
    Protected(&'static str),
    #[error("it belongs to another user, which a clone made by you can't keep")]
    Owner,
    #[error("{0}")]
    Failed(#[from] io::Error),
}

/// Replaces copies, safely: the replacing counterpart of
/// [`tss_delete::Deleter`].
#[derive(Debug)]
pub struct Replacer {
    protect: Protect,
    journal: Journal,
}

impl Replacer {
    pub fn new(protect: Protect, journal: Journal) -> Replacer {
        Replacer { protect, journal }
    }

    /// Replaces `copy` with a clone or hard link of `original`, after
    /// checking both are still what the finder saw and still the same
    /// bytes, with the intent written down first.
    ///
    /// # Errors
    ///
    /// Why it wasn't replaced; the copy is then as it was.
    pub fn replace(&self, copy: &Candidate, original: &Candidate, how: How) -> Result<(), Refused> {
        if let Some(why) = self.protect.refuses(&copy.path) {
            return Err(Refused::Protected(why));
        }
        let (c, o) = (still(copy)?, still(original)?);
        if identity(&c) == identity(&o) {
            return Err(Refused::Same);
        }
        #[cfg(target_os = "linux")]
        if how == How::Clone {
            return share(copy, original);
        }
        if !same_bytes(&copy.path, &original.path)? {
            return Err(Refused::Changed(copy.path.display().to_string()));
        }
        let temp = beside(&copy.path);
        let id = self.journal.intend(intent(copy, original, &temp, how))?;
        let result = make(&temp, original, (&copy.path, &c), how)
            // The copy, checked once more, is replaced in one step.
            .and_then(|()| still(copy).map(drop))
            .and_then(|()| fs::rename(&temp, &copy.path).map_err(Refused::from));
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        if let Err(e) = self.journal.done(id) {
            warn!("replaced, but can't write the journal: {e}");
        }
        result?;
        info!(copy = %copy.path.display(), original = %original.path.display(), ?how, "replaced a copy");
        Ok(())
    }
}

/// The intent to replace `copy` with `original`'s clone or link, made at
/// `temp` first.
pub(crate) fn intent(copy: &Candidate, original: &Candidate, temp: &Path, how: How) -> serde_json::Value {
    json!({ "replace": hex(&copy.path), "original": hex(&original.path), "temp": hex(temp), "how": how.word() })
}

/// The new file, made at `temp`: a hard link to the original, or a clone of
/// it given the copy's attributes.
fn make(temp: &Path, original: &Candidate, copy: (&Path, &fs::Metadata), how: How) -> Result<(), Refused> {
    match how {
        How::Link => fs::hard_link(&original.path, temp).map_err(Refused::from),
        How::Clone => clone(&original.path, temp, copy),
    }
}

/// A clone of `original` at `temp`, given the copy's attributes.
#[cfg(unix)]
fn clone(original: &Path, temp: &Path, copy: (&Path, &fs::Metadata)) -> Result<(), Refused> {
    reflink_copy::reflink(original, temp).map_err(|e| match e.kind() {
        io::ErrorKind::Unsupported | io::ErrorKind::CrossesDevices => Refused::NoClones,
        _ => Refused::Failed(e),
    })?;
    take_on(temp, copy)
}

/// A clone made on Windows wouldn't carry the copy's alternate data
/// streams, among them the mark of where it was downloaded from. Until
/// that is written and run there (phase 9), Windows links instead.
#[cfg(not(unix))]
fn clone(_: &Path, _: &Path, _: (&Path, &fs::Metadata)) -> Result<(), Refused> {
    Err(Refused::NoClones)
}

/// Makes `copy` share `original`'s data where it lies, the kernel comparing
/// them as it does.
#[cfg(target_os = "linux")]
fn share(copy: &Candidate, original: &Candidate) -> Result<(), Refused> {
    use std::os::fd::AsFd;
    use tss_sys::extents::{Deduped, dedupe};
    let (o, c) = (File::open(&original.path)?, File::open(&copy.path)?);
    match dedupe(o.as_fd(), c.as_fd(), copy.size) {
        Ok(Deduped::All) => {
            info!(copy = %copy.path.display(), original = %original.path.display(), "shared a copy's data with its original");
            Ok(())
        }
        Ok(Deduped::Differs(at)) => {
            warn!(copy = %copy.path.display(), at, "the copy differs from its original");
            Err(Refused::Changed(copy.path.display().to_string()))
        }
        // Ranges are always aligned, so `EINVAL` is a file system that
        // can't share data: overlayfs says so that way.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::CrossesDevices | io::ErrorKind::InvalidInput
            ) =>
        {
            Err(Refused::NoClones)
        }
        Err(e) => Err(Refused::Failed(e)),
    }
}

/// What recovery did with a replacement a crash interrupted.
#[derive(Debug, PartialEq, Eq)]
pub struct Recovered {
    pub copy: PathBuf,
    /// The temporary file was left, and is removed: the copy is as it was.
    /// Otherwise the copy was either replaced or never touched.
    pub removed: bool,
}

/// Cleans up the replacements a crash interrupted, in the journal at
/// `path`: a temporary file left beside its copy is removed. The journal
/// is then emptied, so running it twice changes nothing more.
///
/// # Errors
///
/// If the journal can't be read or emptied, or a temporary file removed.
pub fn recover(path: &Path) -> io::Result<Vec<Recovered>> {
    let journal = Journal::at(path.to_owned());
    let mut out = Vec::new();
    for r in journal.interrupted()? {
        let (Some(copy), Some(temp)) = (
            r["replace"].as_str().and_then(unhex),
            r["temp"].as_str().and_then(unhex),
        ) else {
            continue;
        };
        let removed = match fs::remove_file(&temp) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        info!(copy = %copy.display(), removed, "recovered an interrupted replacement");
        out.push(Recovered { copy, removed });
    }
    journal.clear()?;
    Ok(out)
}

/// `c`'s attributes now, if it is still as long and as old as when read.
fn still(c: &Candidate) -> Result<fs::Metadata, Refused> {
    let meta = fs::symlink_metadata(&c.path)?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    if !meta.is_file() || meta.len() != c.size || modified.is_some_and(|m| m != c.mtime) {
        return Err(Refused::Changed(c.path.display().to_string()));
    }
    Ok(meta)
}

#[cfg(unix)]
fn identity(meta: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn identity(_meta: &fs::Metadata) -> (u64, u64) {
    (0, 0)
}

/// True when the files at `a` and `b` hold the same bytes.
fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut x, mut y) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let n = a.read(&mut x)?;
        let mut m = 0;
        while m < n {
            let k = b.read(&mut y[m..n])?;
            if k == 0 {
                return Ok(false);
            }
            m += k;
        }
        if n == 0 {
            return Ok(b.read(&mut y[..1])? == 0);
        }
        if x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

/// A free name beside `path`, for the new file before it takes the copy's
/// place.
pub(crate) fn beside(path: &Path) -> PathBuf {
    let name = path.file_name().map_or_else(|| "copy".into(), |n| n.to_os_string());
    let mut temp = std::ffi::OsString::from(".");
    temp.push(name);
    temp.push(format!(".tss-{}", std::process::id()));
    path.with_file_name(temp)
}

/// Gives the clone at `path`, which has the original's attributes, those
/// of the copy at `copy_path`, `copy`: extended attributes, dates, owner,
/// then permissions, last as they may forbid the rest.
#[cfg(unix)]
fn take_on(path: &Path, (copy_path, copy): (&Path, &fs::Metadata)) -> Result<(), Refused> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    let have: Vec<_> = xattr::list(path)?.collect();
    for name in have {
        xattr::remove(path, name)?;
    }
    for name in xattr::list(copy_path)? {
        if let Some(value) = xattr::get(copy_path, &name)? {
            xattr::set(path, &name, &value)?;
        }
    }
    let made = fs::metadata(path)?;
    if (made.uid(), made.gid()) != (copy.uid(), copy.gid()) {
        std::os::unix::fs::chown(path, Some(copy.uid()), Some(copy.gid())).map_err(|_| Refused::Owner)?;
    }
    let file = File::open(path)?;
    let mut times = fs::FileTimes::new().set_modified(copy.modified()?);
    if let Ok(accessed) = copy.accessed() {
        times = times.set_accessed(accessed);
    }
    file.set_times(times)?;
    fs::set_permissions(path, copy.permissions())?;
    Ok(())
}
