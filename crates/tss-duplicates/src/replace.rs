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
//! refuses the copy. The new file is made under a unique temporary name beside
//! the copy and renamed over it after re-verifying BOTH copy and original, so
//! nothing a program expects at that path ever goes missing; a clone first
//! takes the copy's owner, permissions, extended attributes and dates.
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
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::json;
use tracing::{debug, info, warn};
use tss_delete::{Journal, Protect, hex, unhex};
use tss_os::identity::FileIdentity;
use tss_scan::names;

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
    #[error("the original has wider permissions than the copy, which a hard link would share")]
    Permissions,
    #[error("{0}")]
    Failed(#[from] io::Error),
}

/// Exact disk snapshot captured at the start of `replace` and re-verified
/// before reading, after reading, and right before `rename`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Snapshot {
    identity: FileIdentity,
    len: u64,
    mtime_ns: Option<i128>,
    ctime_ns: Option<i128>,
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
        self.replace_with_hook(copy, original, how, || {})
    }

    pub(crate) fn replace_with_hook(
        &self,
        copy: &Candidate,
        original: &Candidate,
        how: How,
        before_rename: impl FnOnce(),
    ) -> Result<(), Refused> {
        let mut result = Err(Refused::Failed(io::Error::other("not replaced")));
        let mut before_rename = Some(before_rename);
        self.replace_each(
            &[(copy.clone(), original.clone())],
            how,
            &AtomicBool::new(false),
            &mut || {},
            &mut || {
                if let Some(f) = before_rename.take() {
                    f();
                }
            },
            &mut |_, r| result = r,
        );
        result
    }

    /// Replaces each copy of `pairs` with a clone or hard link of its
    /// original, as [`Replacer::replace`] does one, with one wait for the
    /// journal to reach the disk for the lot. `before_each` is called before
    /// each pair is acted on, and `each` with each pair's place in `pairs`
    /// and what came of it, as it comes.
    ///
    /// Once `stop` is set, nothing more is begun: the pair in hand is
    /// finished, the rest are left as they are, and `each` is never called
    /// for them.
    pub fn replace_all(
        &self,
        pairs: &[(Candidate, Candidate)],
        how: How,
        stop: &AtomicBool,
        mut before_each: impl FnMut(),
        mut each: impl FnMut(usize, Result<(), Refused>),
    ) {
        self.replace_each(pairs, how, stop, &mut before_each, &mut || {}, &mut each);
    }

    /// How many replacements its journal holds unfinished: cut off by a
    /// crash, for `--recover` to tidy up after. None if it can't be read.
    pub fn unfinished(&self) -> Option<usize> {
        self.journal
            .interrupted()
            .inspect_err(|e| warn!("can't read the journal of replaced duplicates: {e}"))
            .ok()
            .map(|v| v.len())
    }

    fn replace_each(
        &self,
        pairs: &[(Candidate, Candidate)],
        how: How,
        stop: &AtomicBool,
        before_each: &mut impl FnMut(),
        before_rename: &mut impl FnMut(),
        each: &mut impl FnMut(usize, Result<(), Refused>),
    ) {
        self.replace_batch(pairs, how, stop, before_each, before_rename, each);
        // Nothing left unfinished, most often: the journal needn't keep it.
        if let Err(e) = self.journal.tidy() {
            warn!("can't empty the journal of replaced duplicates: {e}");
        }
    }

    fn replace_batch(
        &self,
        pairs: &[(Candidate, Candidate)],
        how: How,
        stop: &AtomicBool,
        before_each: &mut impl FnMut(),
        before_rename: &mut impl FnMut(),
        each: &mut impl FnMut(usize, Result<(), Refused>),
    ) {
        // Checked and compared first, then written down together: each
        // pair is read whole, so a stop is heeded between them.
        let mut ready = Vec::with_capacity(pairs.len());
        for (i, (copy, original)) in pairs.iter().enumerate() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            match self.prepare(copy, original, how) {
                Ok(Some(r)) => ready.push((i, r)),
                Ok(None) => each(i, Ok(())),
                Err(why) => each(i, Err(why)),
            }
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let intents = ready
            .iter()
            .map(|(_, r)| intent_paths(&r.copy, &r.original, &r.temp, how))
            .collect();
        let ids = match self.journal.intend_all(intents) {
            Ok(ids) => ids,
            Err(e) => {
                for (i, _) in ready {
                    each(i, Err(Refused::Failed(e.kind().into())));
                }
                return;
            }
        };
        let mut pending = ready.into_iter().zip(ids);
        while let Some(((i, r), id)) = pending.next() {
            before_each();
            if stop.load(Ordering::Relaxed) {
                let called_off: Vec<u64> = std::iter::once(id).chain(pending.map(|(_, id)| id)).collect();
                info!(files = called_off.len(), "replacing stopped: the rest left alone");
                if let Err(e) = self.journal.cancelled(&called_off) {
                    warn!("can't write down the replacements called off: {e}");
                }
                return;
            }
            each(i, self.act(r, id, how, before_rename));
        }
    }

    /// Checks `copy` and `original` are still what the finder saw and still
    /// the same bytes, and names the temporary file to make beside the copy.
    /// None if that did it already: on Linux a clone is made in place as it
    /// is checked.
    fn prepare(&self, copy: &Candidate, original: &Candidate, how: How) -> Result<Option<Ready>, Refused> {
        if let Some(why) = self.protect.refuses(&copy.path) {
            return Err(Refused::Protected(why));
        }
        let (c_meta, snap_c) = still(copy)?;
        let (o_meta, snap_o) = still(original)?;
        if snap_c.identity == snap_o.identity {
            return Err(Refused::Same);
        }
        #[cfg(unix)]
        if how == How::Link {
            check_link_metadata(&c_meta, &o_meta)?;
        }
        #[cfg(not(unix))]
        let _ = (&o_meta, how);

        #[cfg(target_os = "linux")]
        if how == How::Clone {
            return share(copy, snap_c, original, snap_o).map(|()| None);
        }

        if !same_bytes(&copy.path, snap_c, &original.path, snap_o)? {
            return Err(Refused::Changed(escaped_path(&copy.path)));
        }
        let copy = journal_path(&copy.path);
        Ok(Some(Ready {
            temp: tss_os::fs::name_beside_unique(&copy),
            copy,
            original: journal_path(&original.path),
            original_seen: original.clone(),
            c_meta,
            snap_c,
            snap_o,
        }))
    }

    /// Makes `r`'s clone or link under its temporary name, its intent `id`
    /// written down, and renames it over the copy once both are checked
    /// again. A name taken since it was chosen gets another, written down
    /// in its turn.
    fn act(&self, mut r: Ready, mut id: u64, how: How, before_rename: &mut impl FnMut()) -> Result<(), Refused> {
        let mut tries = 0;
        loop {
            match make_raw(&r.temp, &r.original, how) {
                Ok(()) => break,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries < 64 => {
                    tries += 1;
                    let _ = self.journal.failed(id);
                    r.temp = tss_os::fs::name_beside_unique(&r.copy);
                    id = self
                        .journal
                        .intend(intent_paths(&r.copy, &r.original, &r.temp, how))
                        .map_err(Refused::Failed)?;
                }
                Err(e) => {
                    let _ = self.journal.failed(id);
                    return Err(classify_make_error(e, how));
                }
            }
        }
        let Ready {
            copy: abs_copy,
            original: abs_orig,
            original_seen,
            temp,
            c_meta,
            snap_c,
            snap_o,
        } = r;

        let result = (|| -> Result<(), Refused> {
            let snap_o_for_rename = if how == How::Link {
                // `hard_link` bumps original's link count and therefore its `ctime`;
                // verify identity, length, and mtime did not change during link, then
                // lock in the post-link snapshot (including new ctime) for the rename check.
                let (_, post_link) = still(&original_seen)?;
                if post_link.identity != snap_o.identity
                    || post_link.len != snap_o.len
                    || post_link.mtime_ns != snap_o.mtime_ns
                {
                    return Err(Refused::Changed(escaped_path(&abs_orig)));
                }
                post_link
            } else {
                snap_o
            };
            if how == How::Clone {
                take_on_clone(&temp, (&abs_copy, &c_meta))?;
            }
            before_rename();
            // Re-verify BOTH copy and original right before the atomic rename.
            matches_snapshot(&abs_copy, snap_c)?;
            matches_snapshot(&abs_orig, snap_o_for_rename)?;
            fs::rename(&temp, &abs_copy).map_err(Refused::from)
        })();

        match result {
            Ok(()) => {
                if let Err(e) = self.journal.done(id) {
                    warn!("replaced, but can't write the journal: {e}");
                }
                debug!(?how, copy = %abs_copy.display(), original = %abs_orig.display(), "replaced a copy");
                Ok(())
            }
            Err(err) => {
                let cleaned = match fs::remove_file(&temp) {
                    Ok(()) => true,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => true,
                    Err(e) => {
                        warn!("couldn't remove temp file after failed replace: {e}");
                        debug!(temp = %temp.display(), "couldn't remove temp file after failed replace");
                        false
                    }
                };
                // Only close the journal intent if the temporary file is gone;
                // otherwise leave it open for `--recover` to clean up.
                if cleaned {
                    let _ = self.journal.failed(id);
                }
                Err(err)
            }
        }
    }
}

/// A pair checked and compared, ready to act on.
struct Ready {
    /// The copy's and original's paths as the journal keeps them.
    copy: PathBuf,
    original: PathBuf,
    /// The original as the finder saw it, to check it against again.
    original_seen: Candidate,
    /// The temporary file's name, beside the copy.
    temp: PathBuf,
    c_meta: fs::Metadata,
    snap_c: Snapshot,
    snap_o: Snapshot,
}

#[cfg(unix)]
fn check_link_metadata(copy: &fs::Metadata, original: &fs::Metadata) -> Result<(), Refused> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if (original.uid(), original.gid()) != (copy.uid(), copy.gid()) {
        return Err(Refused::Owner);
    }
    let orig_mode = original.permissions().mode() & 0o777;
    let copy_mode = copy.permissions().mode() & 0o777;
    if (orig_mode & !copy_mode) != 0 {
        return Err(Refused::Permissions);
    }
    Ok(())
}

/// The intent to replace `copy` with `original`'s clone or link, made at
/// `temp` first. Paths are absolutized so recovery never acts on a relative
/// path in another working directory.
#[cfg(test)]
pub(crate) fn intent(copy: &Candidate, original: &Candidate, temp: &Path, how: How) -> serde_json::Value {
    intent_paths(
        &journal_path(&copy.path),
        &journal_path(&original.path),
        &journal_path(temp),
        how,
    )
}

fn intent_paths(copy: &Path, original: &Path, temp: &Path, how: How) -> serde_json::Value {
    json!({
        "replace": hex(copy),
        "original": hex(original),
        "temp": hex(temp),
        "how": how.word()
    })
}

fn journal_path(path: &Path) -> PathBuf {
    let has_dots = path
        .components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir));
    if path.is_absolute() && !has_dots {
        path.to_owned()
    } else {
        std::path::absolute(path).unwrap_or_else(|_| path.to_owned())
    }
}

/// Creates the raw clone or hard link at `temp` (without yet applying metadata).
fn make_raw(temp: &Path, original: &Path, how: How) -> io::Result<()> {
    match how {
        How::Link => fs::hard_link(original, temp),
        How::Clone => {
            #[cfg(unix)]
            {
                reflink_copy::reflink(original, temp)
            }
            #[cfg(not(unix))]
            {
                let _ = (temp, original);
                Err(io::Error::from(io::ErrorKind::Unsupported))
            }
        }
    }
}

fn classify_make_error(e: io::Error, how: How) -> Refused {
    if how == How::Clone && matches!(e.kind(), io::ErrorKind::Unsupported | io::ErrorKind::CrossesDevices) {
        Refused::NoClones
    } else {
        Refused::Failed(e)
    }
}

fn take_on_clone(temp: &Path, copy: (&Path, &fs::Metadata)) -> Result<(), Refused> {
    #[cfg(unix)]
    {
        take_on(temp, copy)
    }
    #[cfg(not(unix))]
    {
        let _ = (temp, copy);
        Err(Refused::NoClones)
    }
}

/// Makes `copy` share `original`'s data where it lies, the kernel comparing
/// them as it does.
#[cfg(target_os = "linux")]
fn share(copy: &Candidate, snap_c: Snapshot, original: &Candidate, snap_o: Snapshot) -> Result<(), Refused> {
    use std::os::fd::AsFd;
    use tss_os::extents::{Deduped, dedupe};

    let o = tss_os::fs::open_read_nofollow(&original.path)?;
    // Linux FIDEDUPERANGE requires FMODE_WRITE on dest_fd for non-root users
    // (unless CAP_SYS_ADMIN).
    let c = tss_os::fs::open_read_write_nofollow(&copy.path)?;
    if file_snapshot(&o)? != snap_o {
        return Err(Refused::Changed(escaped_path(&original.path)));
    }
    if file_snapshot(&c)? != snap_c {
        return Err(Refused::Changed(escaped_path(&copy.path)));
    }
    match dedupe(o.as_fd(), c.as_fd(), copy.size) {
        Ok(Deduped::All) => {
            debug!("shared a copy's data with its original");
            debug!(copy = %copy.path.display(), original = %original.path.display(), "shared a copy's data");
            Ok(())
        }
        Ok(Deduped::Differs(at)) => {
            warn!(at, "the copy differs from its original");
            debug!(copy = %copy.path.display(), "the copy differs from its original");
            Err(Refused::Changed(escaped_path(&copy.path)))
        }
        // Ranges are always aligned, so `EINVAL` is a file system that
        // can't share data: overlayfs says so that way. PermissionDenied is
        // never mapped to NoClones.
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
/// If the journal can't be read or emptied, contains a non-absolute path, or a
/// temporary file can't be removed.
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
        if !copy.is_absolute() || !temp.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "refusing relative path in replacement journal",
            ));
        }
        let removed = match fs::remove_file(&temp) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        info!(removed, "recovered an interrupted replacement");
        debug!(copy = %copy.display(), "recovered an interrupted replacement");
        out.push(Recovered { copy, removed });
    }
    journal.clear()?;
    Ok(out)
}

/// `c`'s attributes and exact snapshot now, if it is still a regular file as
/// long and as old as when read.
fn still(c: &Candidate) -> Result<(fs::Metadata, Snapshot), Refused> {
    let meta = fs::symlink_metadata(&c.path)?;
    let modified = meta.modified().ok().map(tss_os::time::unix_seconds);
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || meta.len() != c.size
        || modified.is_some_and(|m| m != c.mtime)
    {
        return Err(Refused::Changed(escaped_path(&c.path)));
    }
    let identity = match tss_os::identity::from_metadata(&meta) {
        Some(id) => id,
        None => tss_os::identity::from_path_nofollow(&c.path)?,
    };
    let snap = Snapshot {
        identity,
        len: meta.len(),
        mtime_ns: meta.modified().ok().map(tss_os::time::unix_nanos),
        ctime_ns: ctime_nanos(&meta),
    };
    Ok((meta, snap))
}

fn matches_snapshot(path: &Path, expected: Snapshot) -> Result<(), Refused> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(Refused::Changed(escaped_path(path)));
    }
    let identity = match tss_os::identity::from_metadata(&meta) {
        Some(id) => id,
        None => tss_os::identity::from_path_nofollow(path)?,
    };
    let actual = Snapshot {
        identity,
        len: meta.len(),
        mtime_ns: meta.modified().ok().map(tss_os::time::unix_nanos),
        ctime_ns: ctime_nanos(&meta),
    };
    if actual != expected {
        return Err(Refused::Changed(escaped_path(path)));
    }
    Ok(())
}

fn file_snapshot(file: &File) -> io::Result<Snapshot> {
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    let identity = tss_os::identity::from_file(file)?;
    Ok(Snapshot {
        identity,
        len: meta.len(),
        mtime_ns: meta.modified().ok().map(tss_os::time::unix_nanos),
        ctime_ns: ctime_nanos(&meta),
    })
}

#[cfg(unix)]
fn ctime_nanos(meta: &fs::Metadata) -> Option<i128> {
    use std::os::unix::fs::MetadataExt;
    Some(i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()))
}

#[cfg(not(unix))]
fn ctime_nanos(_meta: &fs::Metadata) -> Option<i128> {
    None
}

fn escaped_path(path: &Path) -> String {
    names::escape(&names::to_bytes(path.as_os_str())).into_owned()
}

/// True when the files at `a` and `b` hold the same bytes and still match
/// their initial snapshots before and after reading (opening with `O_NOFOLLOW`).
fn same_bytes(a: &Path, snap_a: Snapshot, b: &Path, snap_b: Snapshot) -> Result<bool, Refused> {
    let mut fa = tss_os::fs::open_read_nofollow(a)?;
    let mut fb = tss_os::fs::open_read_nofollow(b)?;
    if file_snapshot(&fa)? != snap_a {
        return Err(Refused::Changed(escaped_path(a)));
    }
    if file_snapshot(&fb)? != snap_b {
        return Err(Refused::Changed(escaped_path(b)));
    }
    let (mut x, mut y) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let n = read_retry(&mut fa, &mut x)?;
        let mut m = 0;
        while m < n {
            let k = read_retry(&mut fb, &mut y[m..n])?;
            if k == 0 {
                return Ok(false);
            }
            m += k;
        }
        if n == 0 {
            if read_retry(&mut fb, &mut y[..1])? != 0 {
                return Ok(false);
            }
            break;
        }
        if x[..n] != y[..n] {
            return Ok(false);
        }
    }
    if file_snapshot(&fa)? != snap_a {
        return Err(Refused::Changed(escaped_path(a)));
    }
    if file_snapshot(&fb)? != snap_b {
        return Err(Refused::Changed(escaped_path(b)));
    }
    Ok(true)
}

fn read_retry(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match file.read(buf) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// A name beside `path`, used by tests that simulate an interrupted
/// replacement. Production code uses [`tss_os::fs::create_beside_unique`].
#[cfg(test)]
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
    match xattr::list(path) {
        Ok(list) => {
            let have: Vec<_> = list.collect();
            for name in have {
                if let Err(e) = xattr::remove(path, &name) {
                    if should_skip_xattr_error(&name, &e) {
                        tracing::debug!(xattr = ?name, "skipping protected xattr on clone: {e}");
                    } else {
                        return Err(Refused::Failed(e));
                    }
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
        Err(e) => return Err(Refused::Failed(e)),
    }
    match xattr::list(copy_path) {
        Ok(list) => {
            for name in list {
                let value = match xattr::get(copy_path, &name) {
                    Ok(v) => v,
                    Err(e) if should_skip_xattr_error(&name, &e) => {
                        tracing::debug!(xattr = ?name, "skipping unreadable protected xattr on copy: {e}");
                        continue;
                    }
                    Err(e) => return Err(Refused::Failed(e)),
                };
                if let Some(value) = value
                    && let Err(e) = xattr::set(path, &name, &value)
                {
                    if should_skip_xattr_error(&name, &e) {
                        tracing::debug!(xattr = ?name, "skipping protected xattr copy: {e}");
                    } else {
                        return Err(Refused::Failed(e));
                    }
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
        Err(e) => return Err(Refused::Failed(e)),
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

#[cfg(unix)]
fn is_macos_protected_xattr(name: &std::ffi::OsStr) -> bool {
    let s = name.to_string_lossy();
    matches!(
        s.as_ref(),
        "com.apple.provenance" | "com.apple.macl" | "com.apple.decmpfs" | "com.apple.rootless"
    ) || s.starts_with("com.apple.system.")
}

#[cfg(unix)]
fn should_skip_xattr_error(name: &std::ffi::OsStr, err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::Unsupported {
        return true;
    }
    is_macos_protected_xattr(name)
        && matches!(
            err.kind(),
            io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidInput
        )
}
