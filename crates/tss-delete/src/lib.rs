//! Deleting (plan, section 8.6): the one thing tss does that can hurt, so
//! the one with the most checks.
//!
//! - Each item is checked against what the scan recorded before anything
//!   is touched: a folder by its inode; a file by its kind, length and
//!   modification time (plus exact identity and sub-second timestamps when
//!   captured). An item that changed since is refused.
//! - A copy the duplicates search found goes only while its original still
//!   holds its bytes ([`Backing`]): each of the original's files still as
//!   the search saw it, checked again right before the copy goes; deleted
//!   for good, every file of the copy compared with the original's byte for
//!   byte first. Deleting the last of anything that way can't follow from a
//!   search out of date.
//! - Protected paths are refused whatever is asked: `/`, the home folder,
//!   the scan's root, system folders, cloud-synced folders, credentials and
//!   tool configuration, any ancestor containing one, and what the config
//!   file adds.
//! - Intent is written to a journal, and synced, before anything is touched;
//!   [`recover`] finishes or reports what a crash interrupted.
//! - Items go to the Trash by default; to a folder standing in for it during
//!   development; or, asked for, are gone for good.

#[cfg(all(unix, not(target_os = "macos")))]
mod freedesktop;
mod journal;
mod protect;
mod remove;

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tracing::{info, warn};
use tss_os::identity::FileIdentity;
use tss_os::snapshot::{Compared, Snapshot, holds_bytes, holds_fork, same_bytes, same_forks};
use tss_strings::{STRINGS, fill};

pub use journal::{Journal, Recovered, hex, unhex};
pub use protect::{Protect, journal_path};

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

/// Exact on-disk identity and sub-second timestamps captured at delete-target
/// creation time, catching same-second, same-size rewrites without bloating
/// `tss-tree`'s packed `FileRec`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exact {
    pub device: u64,
    pub inode: u128,
    pub mtime_ns: Option<i128>,
    pub ctime_ns: Option<i128>,
}

impl Exact {
    /// Whether the file or folder now there, whose identity is `now`, is the
    /// one captured: one whose identity can't be read may be another.
    fn is(&self, now: Option<FileIdentity>) -> bool {
        now.is_some_and(|id| (id.device, id.inode) == (self.device, self.inode))
    }
}

/// An item to delete: where it is, and what the scan saw there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    pub expect: Expect,
    /// Optional exact identity and sub-second timestamps captured from disk.
    pub exact: Option<Exact>,
    /// What holds its bytes besides, if it is a copy: it goes only while
    /// that still does.
    pub backing: Option<Backing>,
}

/// The files holding a copy's bytes besides: each of the copy's files
/// with any bytes, by its path below the copy (empty for the copy itself,
/// a file), with the file holding the same bytes, as the search saw it.
/// A file of the copy not among them, or one holding other bytes, keeps
/// the copy from going for good.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Backing {
    pub files: Vec<(PathBuf, Target)>,
    /// The folder a copied folder is a copy of. The search reads no resource
    /// forks, so it pairs no file that holds nothing else, as a folder's own
    /// icon on a Mac does: such a file is compared with the one at its place
    /// in here.
    pub folder: Option<PathBuf>,
}

impl Target {
    /// Builds a target from scan-time metadata alone.
    pub fn new(path: PathBuf, expect: Expect) -> Target {
        Target {
            path,
            expect,
            exact: None,
            backing: None,
        }
    }

    /// Verifies `expect` against disk right now and captures its exact
    /// `(device, inode, mtime_ns, ctime_ns)` snapshot so same-second,
    /// same-size rewrites before deletion or recovery are caught.
    ///
    /// # Errors
    ///
    /// If `path` is gone, unreadable, or already differs from `expect`.
    pub fn capture(mut self) -> Result<Target, Refused> {
        check(&self)?;
        self.exact = read_exact(&self.path).ok();
        Ok(self)
    }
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

/// How one item goes: to wherever the [`Deleter`] trashes things, or for
/// good. An item already in the Trash can only go for good.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Trash,
    ForGood,
}

/// Where something is, as to the Trash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Not in it.
    Outside,
    /// In it: it can only go for good.
    Inside,
    /// The Trash itself: only what is in it can go.
    Itself,
}

/// Why an item wasn't deleted.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("{}", fill(STRINGS.refused.changed, &[("why", .0)]))]
    Changed(&'static str),
    #[error("{}", fill(STRINGS.refused.protected, &[("why", .0)]))]
    Protected(&'static str),
    #[error("{}", STRINGS.refused.gone)]
    Gone,
    #[error("{0}")]
    Failed(String),
    /// A folder deleted for good in part: `freed` bytes of it went, and
    /// the rest stayed, for the reason given.
    #[error("{}", fill(STRINGS.refused.partly, &[("why", .why)]))]
    Partly { freed: u64, why: String },
    /// A copy whose bytes nothing else may still hold, so deleting it
    /// could lose them: why.
    #[error("{0}")]
    Unbacked(&'static str),
}

impl Refused {
    /// Why, for the log, which names no file or folder: a failure's own
    /// words may.
    pub fn logged(&self) -> &str {
        match self {
            Refused::Changed(why) | Refused::Protected(why) | Refused::Unbacked(why) => why,
            Refused::Gone => STRINGS.refused.gone,
            Refused::Failed(why) | Refused::Partly { why, .. } => logged(why),
        }
    }
}

/// `why` something failed, for the log: the system's own words for its
/// error, which name nothing; else only that it failed.
pub fn logged(why: &str) -> &str {
    if why.contains("(os error ") && !why.contains(['/', '\\']) {
        why
    } else {
        "it failed"
    }
}

/// What a batch of deletes shares with whoever watches it.
#[derive(Debug, Default)]
pub struct Progress {
    /// Set, nothing more is begun, and a folder being deleted for good
    /// stops part way.
    pub stop: AtomicBool,
    /// The bytes deleted for good so far, file by file.
    pub freed: AtomicU64,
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

    /// What it refuses, for those who would offer something to delete.
    pub fn protect(&self) -> &Protect {
        &self.protect
    }

    /// Deletes `t`, once it is checked to be what the scan saw and not
    /// protected, with the intent written down first.
    ///
    /// # Errors
    ///
    /// Why it wasn't deleted.
    pub fn delete(&self, t: &Target) -> Result<(), Refused> {
        self.delete_as(t, Way::Trash)
    }

    /// Where each of `paths` is, as to the Trash this deleter moves things
    /// to, and each disk's own. The folders themselves are compared, not
    /// how the paths are written: a scan of `.`, tss's default, names what
    /// is in the Trash `./.Trash/x`. Reads the disk.
    pub fn places<'a>(&self, paths: impl IntoIterator<Item = &'a Path>) -> Vec<Place> {
        let (folder, system) = match &self.mode {
            Mode::Folder(folder) => (Some(folder.clone()), false),
            Mode::Trash | Mode::Permanent => (home_trash(), true),
        };
        let trash = folder
            .and_then(|f| fs::canonicalize(f).ok())
            .and_then(|f| tss_os::identity::from_path_nofollow(&f).ok());
        let is_trash = |p: &Path| {
            let same = trash.is_some_and(|t| tss_os::identity::from_path_nofollow(p).is_ok_and(|id| id == t));
            same || system && is_disk_trash(p)
        };
        // Many are often in one folder.
        let mut within: HashMap<PathBuf, bool> = HashMap::new();
        paths
            .into_iter()
            .map(|path| {
                let whole = protect::resolve_path(path, false);
                if is_trash(&whole) {
                    return Place::Itself;
                }
                let inside = whole.parent().is_some_and(|above| {
                    *within
                        .entry(above.to_owned())
                        .or_insert_with_key(|above| above.ancestors().any(is_trash))
                });
                if inside { Place::Inside } else { Place::Outside }
            })
            .collect()
    }

    /// Deletes `t` as [`Deleter::delete`] does, the `way` asked.
    ///
    /// # Errors
    ///
    /// Why it wasn't deleted.
    pub fn delete_as(&self, t: &Target, way: Way) -> Result<(), Refused> {
        let mut result = Err(Refused::Failed(STRINGS.refused.not_deleted.into()));
        self.delete_all(&[(t.clone(), way)], &Progress::default(), || {}, |_, r| result = r);
        result
    }

    /// How many deletions its journal holds unfinished: cut off by a crash,
    /// for `--recover` to finish or report. None if it can't be read.
    pub fn unfinished(&self) -> Option<usize> {
        self.journal
            .unfinished()
            .inspect_err(|e| warn!("can't read the journal of deletions: {e}"))
            .ok()
    }

    /// Deletes each of `items` the way it says, as [`Deleter::delete`] does
    /// one, with one wait for the journal to reach the disk for the lot.
    /// `before_each` is called before each item is acted on, and `each` with
    /// each item's place in `items` and what came of it, as it comes.
    ///
    /// What is deleted for good is counted in `progress` as it goes. Once
    /// its `stop` is set, nothing more is begun: a folder being deleted for
    /// good stops part way, any other item in hand is finished, the rest are
    /// written down as called off, and `each` is never called for them.
    pub fn delete_all(
        &self,
        items: &[(Target, Way)],
        progress: &Progress,
        mut before_each: impl FnMut(),
        mut each: impl FnMut(usize, Result<(), Refused>),
    ) {
        self.delete_each(items, progress, &mut before_each, &mut each);
        // Nothing left unfinished, most often: the journal needn't keep it.
        if let Err(e) = self.journal.tidy() {
            warn!("can't empty the journal of deletions: {e}");
        }
    }

    fn delete_each(
        &self,
        items: &[(Target, Way)],
        progress: &Progress,
        before_each: &mut impl FnMut(),
        each: &mut impl FnMut(usize, Result<(), Refused>),
    ) {
        // Checked first, and written down together; a copy's original
        // too, which can be many files, so a stop is heeded between items.
        let mut going = Vec::with_capacity(items.len());
        for (i, (t, way)) in items.iter().enumerate() {
            if progress.stop.load(Ordering::Relaxed) {
                return;
            }
            if let Some(why) = self.protect.refuses(&t.path) {
                each(i, Err(Refused::Protected(why)));
                continue;
            }
            if let Err(why) = check(t) {
                each(i, Err(why));
                continue;
            }
            let mode = match way {
                Way::Trash => self.mode.clone(),
                Way::ForGood => Mode::Permanent,
            };
            let held = match backed(t) {
                Ok(held) => held,
                Err(why) => {
                    each(i, Err(why));
                    continue;
                }
            };
            let abs_path = protect::journal_path(&t.path);
            let abs = Target {
                exact: t.exact.or_else(|| read_exact(&abs_path).ok()),
                path: abs_path,
                expect: t.expect,
                backing: t.backing.clone(),
            };
            going.push((i, abs, mode, held));
        }
        if progress.stop.load(Ordering::Relaxed) {
            return;
        }
        let ids = match self.journal.intend_all(
            going
                .iter()
                .map(|(_, abs, mode, _)| journal::deleting(abs, mode))
                .collect(),
        ) {
            Ok(ids) => ids,
            Err(e) => {
                for (i, ..) in going {
                    each(i, Err(Refused::Failed(format!("can't write the journal: {e}"))));
                }
                return;
            }
        };
        let mut pending = going.into_iter().zip(ids);
        while let Some(((i, abs, mode, held), id)) = pending.next() {
            before_each();
            if progress.stop.load(Ordering::Relaxed) {
                return self.call_off(std::iter::once(id).chain(pending.map(|(_, id)| id)));
            }
            // Re-check right before acting to narrow the TOCTOU window after
            // journal sync; a copy's original too, which an item before it
            // may have been; and going for good, a copy is compared with it
            // byte for byte, here, so the count moves copy by copy.
            let ready = check(&abs)
                .and_then(|()| still_backed(&held))
                .and_then(|()| compare(&abs, &mode, &held, &progress.stop));
            // Stopped while comparing: it stays, as the rest do.
            if ready.is_err() && progress.stop.load(Ordering::Relaxed) {
                return self.call_off(std::iter::once(id).chain(pending.map(|(_, id)| id)));
            }
            let outcome = ready.and_then(|()| act(&abs.path, &abs.expect, &mode, progress));
            let result = match outcome {
                Ok(()) => self
                    .journal
                    .done(id)
                    .map_err(|e| Refused::Failed(format!("deleted, but can't write the journal: {e}"))),
                Err(err) => {
                    // Close the intent so a clean failure is not later executed by `--recover`.
                    let _ = self.journal.failed(id);
                    Err(err)
                }
            };
            each(i, result);
        }
    }
}

impl Deleter {
    /// Writes down the deletions `ids` as called off, so `--recover` never
    /// carries them out.
    fn call_off(&self, ids: impl Iterator<Item = u64>) {
        let called_off: Vec<u64> = ids.collect();
        info!(items = called_off.len(), "deleting stopped: the rest left alone");
        if let Err(e) = self.journal.cancelled(&called_off) {
            warn!("can't write down the deletions called off, so --recover would carry them out: {e}");
        }
    }
}

/// Where the system keeps what is moved to the Trash from the home folder's
/// disk: `~/.Trash` on macOS; `$XDG_DATA_HOME/Trash` elsewhere on Unix. None
/// on Windows, where each drive has its own.
fn home_trash() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    return std::env::home_dir().map(|h| h.join(".Trash"));
    #[cfg(all(unix, not(target_os = "macos")))]
    return freedesktop::home_trash();
    #[cfg(not(unix))]
    None
}

/// Whether `folder`, by its real path, is a disk's own Trash: at the top of
/// that disk, by the names those go by:
/// - macOS: `.Trashes/<uid>`;
/// - elsewhere on Unix: `.Trash/<uid>` and `.Trash-<uid>`;
/// - Windows: `$Recycle.Bin\<the user's id>`.
///
/// One further down is a folder like any other, as in a backup of a disk:
/// what is in it can go to the Trash.
fn is_disk_trash(folder: &Path) -> bool {
    let top = |p: Option<&Path>| p.is_some_and(is_disk_top);
    let above_that = folder.parent().and_then(Path::parent);
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    let (own, above) = (
        name(folder).unwrap_or_default(),
        folder.parent().and_then(name).unwrap_or_default(),
    );
    #[cfg(unix)]
    {
        let uid = tss_os::user::uid().to_string();
        if cfg!(target_os = "macos") {
            above == ".Trashes" && own == uid && top(above_that)
        } else {
            above == ".Trash" && own == uid && top(above_that) || own == format!(".Trash-{uid}") && top(folder.parent())
        }
    }
    #[cfg(not(unix))]
    {
        above.eq_ignore_ascii_case("$Recycle.Bin") && own.starts_with("S-") && top(above_that)
    }
}

/// Whether `folder` is the top of a disk.
fn is_disk_top(folder: &Path) -> bool {
    #[cfg(windows)]
    return protect::is_drive_root(folder);
    #[cfg(unix)]
    return folder.parent().is_none() || tss_os::identity::is_mount_top(folder);
}

/// The system's Trash, as moved to: on macOS by `NSFileManager`'s
/// `trashItemAtURL`, not by asking Finder, which starts a process for
/// each item, about a second each on 10 Dec, and asks for permission to
/// control Finder. Finder's "Put Back" may not show for items moved this
/// way; they can still be dragged out of the Trash.
static TRASH: std::sync::LazyLock<trash::TrashContext> = std::sync::LazyLock::new(|| {
    #[allow(unused_mut)]
    let mut ctx = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        ctx.set_delete_method(DeleteMethod::NsFileManager);
    }
    ctx
});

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
    let interrupted = journal.interrupted()?;
    for (target, mode) in interrupted.iter().filter_map(journal::read_deleting) {
        let result = if !target.path.is_absolute() || matches!(&mode, Mode::Folder(f) if !f.is_absolute()) {
            Err(Refused::Failed(STRINGS.refused.relative_path.into()))
        } else {
            match fs::symlink_metadata(&target.path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Refused::Gone),
                Err(e) => Err(Refused::Failed(e.to_string())),
                Ok(_) => {
                    if let Some(why) = protect.refuses(&target.path) {
                        Err(Refused::Protected(why))
                    } else if target.backing.is_some() {
                        // What held its bytes wasn't written down, so it
                        // can't be checked: it stays.
                        Err(Refused::Unbacked(STRINGS.refused.copy_unchecked))
                    } else {
                        check(&target).and_then(|()| act(&target.path, &target.expect, &mode, &Progress::default()))
                    }
                }
            }
        };
        out.push(Recovered { target, result });
    }
    journal.dealt_with(&interrupted)?;
    Ok(out)
}

/// `Ok` if `t` is still what the scan (and optional exact snapshot) saw.
fn check(t: &Target) -> Result<(), Refused> {
    let meta = fs::symlink_metadata(&t.path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => Refused::Gone,
        _ => Refused::Failed(e.to_string()),
    })?;
    let now_id = tss_os::identity::from_metadata(&meta).or_else(|| tss_os::identity::from_path_nofollow(&t.path).ok());

    match t.expect {
        Expect::Dir { inode } => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(Refused::Changed(STRINGS.refused.not_a_folder));
            }
            // One whose identity can't be read may be another.
            if inode != 0 && now_id.is_none_or(|id| fold_inode(id.inode) != inode)
                || t.exact.is_some_and(|ex| !ex.is(now_id))
            {
                return Err(Refused::Changed(STRINGS.refused.another_folder));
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
                return Err(Refused::Changed(STRINGS.refused.another_kind));
            }
            if meta.len() != size {
                return Err(Refused::Changed(STRINGS.refused.length_changed));
            }
            let modified = meta.modified().ok().map(tss_os::time::unix_seconds);
            if modified != Some(mtime) {
                return Err(Refused::Changed(STRINGS.refused.modified));
            }
            if let Some(ex) = t.exact {
                if !ex.is(now_id) {
                    return Err(Refused::Changed(STRINGS.refused.another_file));
                }
                let now_mtime_ns = meta.modified().ok().map(tss_os::time::unix_nanos);
                if ex.mtime_ns.is_some() && now_mtime_ns != ex.mtime_ns {
                    return Err(Refused::Changed(STRINGS.refused.modified));
                }
                let now_ctime_ns = tss_os::time::changed_nanos_at(&t.path, &meta);
                if ex.ctime_ns.is_some() && now_ctime_ns != ex.ctime_ns {
                    return Err(Refused::Changed(STRINGS.refused.modified));
                }
            }
        }
    }
    Ok(())
}

/// The snapshots of the files holding `t`'s bytes besides, each checked to
/// be as the search saw it. None if `t` isn't a copy.
///
/// # Errors
///
/// [`Refused::Unbacked`] if they may not hold its bytes; anything else if
/// they can't be looked at.
fn backed(t: &Target) -> Result<Vec<(PathBuf, Snapshot)>, Refused> {
    let Some(backing) = &t.backing else {
        return Ok(Vec::new());
    };
    // A copy is deleted only while something else holds its bytes: one
    // said to have nothing is a pairing gone wrong, never a copy to delete.
    if backing.files.is_empty() {
        return Err(Refused::Unbacked(STRINGS.refused.nothing_backs));
    }
    let copy = fs::canonicalize(&t.path).ok();
    backing
        .files
        .iter()
        .map(|(place, original)| {
            check(original).map_err(|why| match why {
                Refused::Gone => Refused::Unbacked(STRINGS.refused.original_gone),
                Refused::Changed(_) => Refused::Unbacked(STRINGS.refused.original_changed),
                other => other,
            })?;
            outside(copy.as_deref(), &original.path)?;
            let held = snapshot(&original.path)?;
            // Reached through a folder shown in two places (a bind mount),
            // the two are one file, which would go from both.
            let at = if place.as_os_str().is_empty() {
                t.path.clone()
            } else {
                t.path.join(place)
            };
            if tss_os::identity::from_path_nofollow(&at).is_ok_and(|id| id == held.identity)
                && one_name(&at, &original.path).map_err(|e| Refused::Failed(e.to_string()))?
            {
                return Err(Refused::Unbacked(STRINGS.refused.own_original));
            }
            Ok((original.path.clone(), held))
        })
        .collect()
}

/// `Ok` if `original` is neither `copy`, by its real path, nor inside it:
/// reached through a link, as following links (-L) shows one folder twice,
/// it may be, and go with it.
fn outside(copy: Option<&Path>, original: &Path) -> Result<(), Refused> {
    let (Some(copy), Ok(real)) = (copy, fs::canonicalize(original)) else {
        return Ok(());
    };
    match real.strip_prefix(copy) {
        Err(_) => Ok(()),
        Ok(below) if below.as_os_str().is_empty() => Err(Refused::Unbacked(STRINGS.refused.own_original)),
        Ok(_) => Err(Refused::Unbacked(STRINGS.refused.original_inside)),
    }
}

/// The file at `place` in the folder `backing`'s copy is a copy of, as it is
/// now, to compare one the search didn't pair with, as it holds no bytes but
/// a resource fork's. None if there is none there without bytes too.
fn beside(backing: &Backing, copy: &Path, place: &Path) -> Result<Option<(PathBuf, Snapshot)>, Refused> {
    let Some(folder) = &backing.folder else {
        return Ok(None);
    };
    let original = folder.join(place);
    let Some(then) = Snapshot::at(&original).ok().flatten().filter(|s| s.len == 0) else {
        return Ok(None);
    };
    outside(fs::canonicalize(copy).ok().as_deref(), &original)?;
    Ok(Some((original, then)))
}

/// Whether `a` and `b`, one file, are one name of it, reached two ways, as
/// through a folder mounted in two places: in the same folder under the
/// same name. Two names of a file (hard links) aren't, unless they differ
/// in letter case alone: most disks can't have both, so they are one.
fn one_name(a: &Path, b: &Path) -> io::Result<bool> {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
    let folder = |p: &Path| {
        let above = p
            .parent()
            .filter(|f| !f.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        tss_os::identity::from_path_nofollow(&fs::canonicalize(above)?)
    };
    Ok(name(a) == name(b) && folder(a)? == folder(b)?)
}

/// Going for good, compares each file of copy `t` with any bytes, as found
/// on disk now, with the file its backing says holds the same, as `held`
/// snapshotted it. Going to the Trash, where it can be got back, only the
/// resource forks of files that have one are: the search for copies reads
/// none, so nothing else would tell that one holds what its original lacks.
/// Anything but a copy isn't compared.
///
/// # Errors
///
/// [`Refused::Unbacked`] if a file's bytes may be held nowhere else;
/// anything else if a file can't be read, or `stop` was set.
fn compare(t: &Target, mode: &Mode, held: &[(PathBuf, Snapshot)], stop: &AtomicBool) -> Result<(), Refused> {
    let Some(backing) = &t.backing else {
        return Ok(());
    };
    let for_good = matches!(mode, Mode::Permanent);
    if !for_good && !cfg!(target_os = "macos") {
        return Ok(());
    }
    let copy = &t.path;
    let failed = |e: io::Error| Refused::Failed(e.to_string());
    let by_place: std::collections::HashMap<&Path, &(PathBuf, Snapshot)> = backing
        .files
        .iter()
        .zip(held)
        .map(|((place, _), original)| (place.as_path(), original))
        .collect();
    let mut stack = vec![copy.to_owned()];
    while let Some(at) = stack.pop() {
        if stop.load(Ordering::Relaxed) {
            return Err(Refused::Failed(STRINGS.refused.stopped.into()));
        }
        let meta = match fs::symlink_metadata(&at) {
            Ok(meta) => meta,
            // Gone since it was listed: nothing of it to lose.
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(failed(e)),
        };
        if meta.is_dir() {
            for entry in fs::read_dir(&at).map_err(failed)? {
                stack.push(entry.map_err(failed)?.path());
            }
            continue;
        }
        // A link, or a special file, holds no bytes of its own.
        let Some(now) = Snapshot::of(&at, &meta).map_err(failed)? else {
            continue;
        };
        let matters = if for_good {
            holds_bytes(&at, &now)
        } else {
            holds_fork(&at)
        };
        if !matters.map_err(failed)? {
            continue;
        }
        let place = at.strip_prefix(copy).expect("listed below the copy");
        let unpaired;
        let (original, then) = match by_place.get(place) {
            Some(paired) => *paired,
            None if now.len == 0 => {
                unpaired = beside(backing, copy, place)?.ok_or(Refused::Unbacked(STRINGS.refused.original_lacks))?;
                &unpaired
            }
            None => return Err(Refused::Unbacked(STRINGS.refused.original_lacks)),
        };
        if now.identity == then.identity && one_name(&at, original).map_err(failed)? {
            return Err(Refused::Unbacked(STRINGS.refused.own_original));
        }
        let same = if for_good { same_bytes } else { same_forks };
        match same((&at, now), (original, *then)).map_err(failed)? {
            Compared::Same => {}
            Compared::Differ => return Err(Refused::Unbacked(STRINGS.refused.differs)),
            Compared::Changed(path) if path == original => {
                return Err(Refused::Unbacked(STRINGS.refused.original_changed));
            }
            Compared::Changed(_) => return Err(Refused::Changed(STRINGS.refused.modified)),
        }
    }
    Ok(())
}

/// `Ok` if each file `held` is as it was snapshotted, right before the
/// copy it holds the bytes of goes.
fn still_backed(held: &[(PathBuf, Snapshot)]) -> Result<(), Refused> {
    for (path, then) in held {
        if snapshot(path)? != *then {
            return Err(Refused::Unbacked(STRINGS.refused.original_changed));
        }
    }
    Ok(())
}

/// The snapshot of a copy's original at `path`, or why it can't hold the
/// copy's bytes.
fn snapshot(path: &Path) -> Result<Snapshot, Refused> {
    match Snapshot::at(path) {
        Ok(Some(s)) => Ok(s),
        Ok(None) => Err(Refused::Unbacked(STRINGS.refused.original_changed)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Refused::Unbacked(STRINGS.refused.original_gone)),
        Err(e) => Err(Refused::Failed(e.to_string())),
    }
}

fn read_exact(path: &Path) -> io::Result<Exact> {
    let meta = fs::symlink_metadata(path)?;
    let id = match tss_os::identity::from_metadata(&meta) {
        Some(id) => id,
        None => tss_os::identity::from_path_nofollow(path)?,
    };
    Ok(Exact {
        device: id.device,
        inode: id.inode,
        mtime_ns: meta.modified().ok().map(tss_os::time::unix_nanos),
        ctime_ns: tss_os::time::changed_nanos_at(path, &meta),
    })
}

fn fold_inode(inode: u128) -> u64 {
    (inode as u64) ^ ((inode >> 64) as u64)
}

/// The space `meta`'s file takes on the disk.
fn allocated(meta: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.blocks() * 512
    }
    #[cfg(not(unix))]
    {
        meta.len()
    }
}

static TRASH_SEQ: AtomicU64 = AtomicU64::new(1);

/// Deletes `path` the `mode`'s way, counting in `progress` what goes for
/// good.
fn act(path: &Path, expect: &Expect, mode: &Mode, progress: &Progress) -> Result<(), Refused> {
    let failed = |e: String| Refused::Failed(e);
    match mode {
        Mode::Trash => {
            #[cfg(all(unix, not(target_os = "macos")))]
            if freedesktop::copies_home(path) {
                return Err(failed(STRINGS.refused.no_trash.to_owned()));
            }
            TRASH.delete(path).map_err(|e| failed(e.to_string()))
        }
        Mode::Folder(folder) => {
            fs::create_dir_all(folder).map_err(|e| failed(e.to_string()))?;
            let name = path.file_name().map_or_else(|| OsString::from("item"), OsString::from);
            let stamp = tss_os::time::unix_nanos(std::time::SystemTime::now());
            let mut into = folder.join(&name);
            // Another tss may take a name as this one is about to: moved
            // only where nothing is, and else under another.
            for _ in 0..1024 {
                match tss_os::fs::rename_new(path, &into) {
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    moved => {
                        return moved.map_err(|e| {
                            failed(fill(
                                STRINGS.refused.cant_move,
                                &[("folder", &folder.display()), ("error", &e)],
                            ))
                        });
                    }
                }
                let seq = TRASH_SEQ.fetch_add(1, Ordering::Relaxed);
                let mut unique = truncate_name(&name, 190);
                unique.push(format!(".{stamp}.{seq}"));
                into = folder.join(unique);
            }
            Err(failed(fill(
                STRINGS.refused.no_free_name,
                &[("folder", &folder.display())],
            )))
        }
        Mode::Permanent => {
            let meta = fs::symlink_metadata(path).map_err(|e| failed(e.to_string()))?;
            match expect {
                Expect::Dir { inode } => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(Refused::Changed(STRINGS.refused.not_a_folder));
                    }
                    return remove::folder(path, *inode, progress);
                }
                Expect::File { .. } => {
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::FileTypeExt;
                        if meta.file_type().is_symlink_dir() {
                            return fs::remove_dir(path).map_err(|e| failed(e.to_string()));
                        }
                    }
                    if meta.is_dir() && !meta.file_type().is_symlink() {
                        return Err(Refused::Changed(STRINGS.refused.another_kind));
                    }
                    fs::remove_file(path).inspect(|()| {
                        progress.freed.fetch_add(allocated(&meta), Ordering::Relaxed);
                    })
                }
            }
            .map_err(|e| failed(e.to_string()))
        }
    }
}

fn truncate_name(name: &OsString, max_bytes: usize) -> OsString {
    if name.len() <= max_bytes {
        return name.clone();
    }
    let lossy = name.to_string_lossy();
    let mut end = 0;
    for (idx, ch) in lossy.char_indices() {
        if idx + ch.len_utf8() > max_bytes {
            break;
        }
        end = idx + ch.len_utf8();
    }
    OsString::from(&lossy[..end])
}

#[cfg(test)]
mod tests;
