//! Replacing a copy with a clone or a hard link of its original (plan,
//! section 9.6), so its space is freed and its path keeps working.
//!
//! - A clone is a separate file sharing the original's data on disk, so
//!   changing one leaves the other alone. Where the file system has no
//!   clones, it is refused.
//! - A hard link makes both paths one file, so changing either changes both.
//!
//! In a copy's turn the new file is made under a unique temporary name beside
//! it, and that file, not the original it was made of, is compared with the
//! copy byte for byte: a clone is as it was made, whatever is done to the
//! original since. A clone first takes all the copy carries: its owner,
//! permissions, access list, extended attributes, resource fork and dates. A
//! hard link has one set of those for both paths, so it is made only where
//! the two carry the same.
//!
//! Then the two are swapped in one step, so nothing a program expects at that
//! path ever goes missing, and the old copy is left under the temporary name,
//! where nothing opens it by its path. A program that had it open goes on
//! writing to it all the same: so only now, when no other can start to, is it
//! asked who may write to it ([`tss_os::writers`]). Held, or changed since it
//! was compared, the two are swapped back and the copy is refused; else it is
//! removed. Where the disk can't swap (HFS+), it is asked right before a
//! rename instead. Each look answers for every copy swapped since the last.
//!
//! On Linux a clone is made in place instead (`FIDEDUPERANGE`): the kernel
//! compares the two files and shares their data in one locked step, so the
//! copy keeps its inode and everything about it, its other names too, and
//! there is nothing to compare first or to clean up after. Anywhere else a
//! copy with other names (hard links) is refused: they would go on holding
//! its bytes, and be parted from it.
//!
//! Each replacement's intent goes in a journal first, as deleting's does. A
//! crash leaves at most a file under the temporary name: the new one, or,
//! swapped, the old copy, which the intent tells apart. [`recover`] removes
//! it, unless it is the old copy and holds what the file in its place
//! doesn't.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;
use tracing::{debug, info, warn};
use tss_delete::{Journal, Protect, hex, journal_path, unhex};
use tss_os::errno::unsupported;
use tss_os::identity::FileIdentity;
use tss_os::snapshot::{Compared, Snapshot, same_bytes};
use tss_os::writers;
use tss_scan::names;
use tss_strings::{STRINGS, fill};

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

impl How {
    /// Whether it can be done to a file with other names (hard links): only
    /// in place, as Linux clones. A file put in its place would be parted
    /// from them.
    pub fn keeps_other_names(self) -> bool {
        cfg!(target_os = "linux") && self == How::Clone
    }
}

/// Why a copy wasn't replaced.
#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error("{}", fill(STRINGS.refused.read_since, &[("path", .0)]))]
    Changed(String),
    #[error("{}", STRINGS.refused.one_file)]
    Same,
    #[error("{}", STRINGS.refused.no_clones)]
    NoClones,
    #[error("{}", fill(STRINGS.refused.protected, &[("why", .0)]))]
    Protected(&'static str),
    /// It has other names (hard links): replacing this one would part it
    /// from them, and free nothing.
    #[error("{}", STRINGS.refused.other_names)]
    OtherNames,
    #[error("{}", STRINGS.refused.owner)]
    Owner,
    #[error("{}", STRINGS.refused.permissions)]
    Permissions,
    /// Its tags, access list, flags or other attributes aren't its
    /// original's, and a hard link has one set of them.
    #[error("{}", STRINGS.refused.attributes)]
    Attributes,
    /// A program may still write to it, or to the original it was to be one
    /// file with.
    #[error("{}", STRINGS.refused.in_use)]
    InUse,
    #[error("{0}")]
    Failed(#[from] io::Error),
}

impl Refused {
    /// Why, for the log, which names no file or folder, as
    /// [`tss_delete::Refused::logged`] says it.
    pub fn logged(&self) -> String {
        match self {
            Refused::Changed(_) => "one of the two has changed since it was read".to_owned(),
            Refused::Failed(e) => tss_delete::logged(&e.to_string()).to_owned(),
            why => why.to_string(),
        }
    }
}

/// When a test may step in, as another program would.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Moment {
    /// The new file made and compared, about to take the copy's place.
    Swap,
    /// The two about to be swapped back.
    SwapBack,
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
        before_swap: impl FnOnce(),
    ) -> Result<(), Refused> {
        let mut before_swap = Some(before_swap);
        self.replace_stepping_in(copy, original, how, |moment| {
            if moment == Moment::Swap
                && let Some(f) = before_swap.take()
            {
                f();
            }
        })
    }

    pub(crate) fn replace_stepping_in(
        &self,
        copy: &Candidate,
        original: &Candidate,
        how: How,
        mut step_in: impl FnMut(Moment),
    ) -> Result<(), Refused> {
        let mut result = Err(Refused::Failed(io::Error::other("not replaced")));
        self.replace_each(
            &[(copy.clone(), original.clone())],
            how,
            &AtomicBool::new(false),
            None,
            &mut step_in,
            &mut |_, r| result = r,
        );
        result
    }

    /// Replaces each copy of `pairs` with a clone or hard link of its
    /// original, as [`Replacer::replace`] does one, with one wait for the
    /// journal to reach the disk for the lot. `before_each`, if there is
    /// one, is called before each pair is acted on, what came of those
    /// before told already, however long it takes; and `each` with each
    /// pair's place in `pairs` and what came of it, as it comes.
    ///
    /// Once `stop` is set, nothing more is begun: the pair in hand is
    /// finished, the rest are left as they are, and `each` is never called
    /// for them.
    pub fn replace_all(
        &self,
        pairs: &[(Candidate, Candidate)],
        how: How,
        stop: &AtomicBool,
        before_each: Option<&mut dyn FnMut()>,
        mut each: impl FnMut(usize, Result<(), Refused>),
    ) {
        self.replace_each(pairs, how, stop, before_each, &mut |_| {}, &mut each);
    }

    /// How many replacements its journal holds unfinished: cut off by a
    /// crash, for `--recover` to tidy up after. None if it can't be read.
    pub fn unfinished(&self) -> Option<usize> {
        self.journal
            .unfinished()
            .inspect_err(|e| warn!("can't read the journal of replaced duplicates: {e}"))
            .ok()
    }

    fn replace_each(
        &self,
        pairs: &[(Candidate, Candidate)],
        how: How,
        stop: &AtomicBool,
        before_each: Option<&mut dyn FnMut()>,
        step_in: &mut impl FnMut(Moment),
        each: &mut impl FnMut(usize, Result<(), Refused>),
    ) {
        self.replace_batch(pairs, how, stop, before_each, step_in, each);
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
        mut before_each: Option<&mut dyn FnMut()>,
        step_in: &mut impl FnMut(Moment),
        each: &mut impl FnMut(usize, Result<(), Refused>),
    ) {
        // What can be refused without reading is, then the rest are written
        // down together, with one wait for the disk.
        let mut ready = Vec::with_capacity(pairs.len());
        for (i, (copy, original)) in pairs.iter().enumerate() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            // Cloned in place here, not in its turn below.
            if cfg!(target_os = "linux")
                && how == How::Clone
                && let Some(wait) = before_each.as_mut()
            {
                wait();
                if stop.load(Ordering::Relaxed) {
                    return;
                }
            }
            match self.prepare(copy, original, how) {
                Ok(Some(r)) => ready.push((i, r)),
                Ok(None) => each(i, Ok(())),
                Err(why) => each(i, Err(why)),
            }
        }
        // A copy in use now would be compared for nothing. So would an
        // original to link to, whose next change would be the copy's too.
        let asked: Vec<(&Path, FileIdentity)> = ready
            .iter()
            .flat_map(|(_, r)| [(&*r.copy, r.snap_c.identity), (&*r.original, r.snap_o.identity)])
            .collect();
        // Each is asked about again once swapped, so a look a moment old does
        // to let one through; to refuse one takes a look now.
        let lately = Instant::now().checked_sub(SETTLE_EVERY).unwrap_or_else(Instant::now);
        let mut held = writers::held(&asked, lately);
        if writers::REMEMBERS && held.contains(&true) {
            held = writers::held(&asked, Instant::now());
        }
        let mut held = held.into_iter();
        ready.retain(|(i, _)| {
            let (copy, original) = (held.next() == Some(true), held.next() == Some(true));
            let in_use = copy || (original && how == How::Link);
            if in_use {
                each(*i, Err(Refused::InUse));
            }
            !in_use
        });
        if ready.is_empty() || stop.load(Ordering::Relaxed) {
            return;
        }
        let intents = ready
            .iter()
            .map(|(_, r)| intent_paths(&r.copy, &r.original, &r.temp, how, r.snap_c.identity))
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
        let mut swapped: Vec<(usize, Swapped)> = Vec::new();
        while let Some(((i, r), id)) = pending.next() {
            // Those before don't wait on what takes a while: until each is
            // looked at a last time, a program may yet open its new file.
            if before_each.is_some() || r.snap_c.len >= SETTLE_BEFORE {
                self.settle(&mut swapped, step_in, each);
            }
            if let Some(wait) = before_each.as_mut() {
                wait();
            }
            if stop.load(Ordering::Relaxed) {
                self.settle(&mut swapped, step_in, each);
                let called_off: Vec<u64> = std::iter::once(id).chain(pending.map(|(_, id)| id)).collect();
                info!(files = called_off.len(), "replacing stopped: the rest left alone");
                if let Err(e) = self.journal.cancelled(&called_off) {
                    warn!("can't write down the replacements called off: {e}");
                }
                return;
            }
            match self.act(r, id, how, step_in) {
                Ok(Some(s)) => swapped.push((i, s)),
                Ok(None) => each(i, Ok(())),
                Err(why) => each(i, Err(why)),
            }
            if swapped.first().is_some_and(|(_, s)| s.at.elapsed() >= SETTLE_EVERY) {
                self.settle(&mut swapped, step_in, each);
            }
        }
        self.settle(&mut swapped, step_in, each);
    }

    /// Checks what can be of `copy` and `original` without reading them:
    /// still what the finder saw, and fit for one to stand in for the
    /// other; and names the temporary file to make beside the copy. None if
    /// that did it already: on Linux a clone is made in place.
    fn prepare(&self, copy: &Candidate, original: &Candidate, how: How) -> Result<Option<Ready>, Refused> {
        if let Some(why) = self.protect.refuses(&copy.path) {
            return Err(Refused::Protected(why));
        }
        let (c_meta, snap_c) = still(copy)?;
        let (o_meta, snap_o) = still(original)?;
        if snap_c.identity == snap_o.identity {
            return Err(Refused::Same);
        }
        #[cfg(target_os = "linux")]
        if how == How::Clone {
            return share(copy, snap_c, original, snap_o).map(|()| None);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if c_meta.nlink() > 1 {
                return Err(Refused::OtherNames);
            }
            if how == How::Link {
                carry_alike((&copy.path, &c_meta), (&original.path, &o_meta))?;
            }
        }
        #[cfg(not(unix))]
        let _ = (&o_meta, how);
        let copy = journal_path(&copy.path);
        Ok(Some(Ready {
            temp: tss_os::fs::name_beside_unique(&copy),
            copy,
            original: journal_path(&original.path),
            c_meta,
            snap_c,
            snap_o,
        }))
    }

    /// Makes `r`'s clone or link under its temporary name, its intent `id`
    /// written down, compares it with the copy, and swaps the two: the old
    /// copy is then to be [`settle`](Replacer::settle)d. None if, on a disk
    /// that can't swap, it was renamed over the copy and all is done. A name
    /// taken since it was chosen gets another, written down in its turn.
    fn act(
        &self,
        mut r: Ready,
        mut id: u64,
        how: How,
        step_in: &mut impl FnMut(Moment),
    ) -> Result<Option<Swapped>, Refused> {
        let mut tries = 0;
        while let Err(e) = make_raw(&r.temp, &r.original, how) {
            let _ = self.journal.failed(id);
            if e.kind() != io::ErrorKind::AlreadyExists || tries == 64 {
                return Err(classify_make_error(e, how));
            }
            tries += 1;
            r.temp = tss_os::fs::name_beside_unique(&r.copy);
            id = self
                .journal
                .intend(intent_paths(&r.copy, &r.original, &r.temp, how, r.snap_c.identity))?;
        }
        match r.put(how, step_in) {
            Ok(Put::Swapped { made, at }) => Ok(Some(Swapped {
                copy: r.copy,
                temp: r.temp,
                was: r.snap_c,
                made,
                how,
                id,
                at,
            })),
            Ok(Put::Renamed) => {
                self.done(id, how, &r.copy);
                Ok(None)
            }
            Err(why) => {
                self.undo(&r.temp, id);
                Err(why)
            }
        }
    }

    /// Ends each of `swapped`, its new file in its place and the old copy
    /// under the temporary name. Nothing can open the old copy by its path
    /// any more, so who may write to it now is all who ever will: held by no
    /// one, and as it was compared, it is removed. Else it is put back, and
    /// the new file is looked at the same way in its turn: a program may have
    /// opened it while it was at the copy's path.
    fn settle(
        &self,
        swapped: &mut Vec<(usize, Swapped)>,
        step_in: &mut impl FnMut(Moment),
        each: &mut impl FnMut(usize, Result<(), Refused>),
    ) {
        let Some(since) = swapped.iter().map(|(_, s)| s.at).max() else {
            return;
        };
        let asked: Vec<(&Path, FileIdentity)> = swapped
            .iter()
            .flat_map(|(_, s)| [(&*s.temp, s.was.identity), (&*s.copy, s.made.identity)])
            .collect();
        let held = writers::held(&asked, since);
        // What came of each is told at the end, in their order.
        let (mut ended, mut put_back) = (Vec::with_capacity(swapped.len()), Vec::new());
        for ((i, s), held) in swapped.drain(..).zip(held.chunks(2)) {
            // Linked to an original in use, the next change to that would be
            // the copy's too.
            let why = if held[0] || (s.how == How::Link && held[1]) {
                Some(Refused::InUse)
            } else if !as_compared(&s.temp, s.was) {
                Some(Refused::Changed(escaped_path(&s.copy)))
            } else {
                remove_temp(&s.temp).err().map(Refused::Failed)
            };
            let Some(why) = why else {
                self.done(s.id, s.how, &s.copy);
                ended.push((i, Ok(())));
                continue;
            };
            ended.push((i, Err(why)));
            let own = held[1] && s.how == How::Clone || !s.as_made(&s.copy);
            step_in(Moment::SwapBack);
            let back = (!own).then(|| tss_os::fs::swap(&s.temp, &s.copy));
            put_back.push((s, back));
        }
        // Nothing can open a new file put aside by its path any more either.
        let aside: Vec<(&Path, FileIdentity)> = put_back
            .iter()
            .filter(|(s, _)| s.how == How::Clone)
            .map(|(s, _)| (&*s.temp, s.made.identity))
            .collect();
        let held = if aside.is_empty() {
            Vec::new()
        } else {
            writers::held(&aside, Instant::now())
        };
        let mut held = held.into_iter();
        for (s, back) in &put_back {
            let held = s.how == How::Clone && held.next() == Some(true);
            let swapped_back = matches!(back, Some(Ok(true)));
            if swapped_back && !held && s.as_made(&s.temp) {
                self.undo(&s.temp, s.id);
            } else {
                // Another program put a file of its own at the path, or
                // wrote to the new one, as the two were swapped back: that
                // goes back there.
                let theirs = swapped_back.then(|| tss_os::fs::swap(&s.temp, &s.copy));
                warn!(
                    ?back,
                    ?theirs,
                    "a copy in use was replaced: what it held is kept beside it, for --recover"
                );
                debug!(kept = %s.temp.display(), "a copy in use was replaced");
            }
        }
        for (i, result) in ended {
            each(i, result);
        }
    }

    /// Intent `id`, to replace `copy`, is carried out.
    fn done(&self, id: u64, how: How, copy: &Path) {
        if let Err(e) = self.journal.done(id) {
            warn!("replaced, but can't write the journal: {e}");
        }
        debug!(?how, copy = %copy.display(), "replaced a copy");
    }

    /// Removes the new file at `temp`, intent `id` given up. The intent is
    /// closed only once it is gone; else it is left for `--recover`.
    fn undo(&self, temp: &Path, id: u64) {
        match remove_temp(temp) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                warn!("couldn't remove the new file of a copy not replaced: {e}");
                debug!(temp = %temp.display(), "couldn't remove it");
            }
            _ => {
                let _ = self.journal.failed(id);
            }
        }
    }
}

/// The old copies swapped out are looked at at most this often: a look at
/// every process takes about a tenth of a second on macOS, and one answers
/// for all of them.
const SETTLE_EVERY: Duration = Duration::from_millis(500);

/// A copy this big takes as long to compare as a look at every process does,
/// or longer: those swapped before it are looked at first.
const SETTLE_BEFORE: u64 = 64 << 20;

/// A pair fit to act on.
struct Ready {
    /// The copy's and original's paths as the journal keeps them.
    copy: PathBuf,
    original: PathBuf,
    /// The temporary file's name, beside the copy.
    temp: PathBuf,
    c_meta: fs::Metadata,
    snap_c: Snapshot,
    snap_o: Snapshot,
}

/// How a new file was put in its copy's place.
enum Put {
    /// Swapped with it `at` a moment, `made` as it was compared.
    Swapped {
        made: Snapshot,
        at: Instant,
    },
    Renamed,
}

/// A new file in its copy's place, the old copy under the temporary name.
struct Swapped {
    copy: PathBuf,
    temp: PathBuf,
    /// The old copy and the new file as they were compared.
    was: Snapshot,
    made: Snapshot,
    how: How,
    id: u64,
    at: Instant,
}

impl Swapped {
    /// Whether the file at `path` is the new one tss made, and holds nothing
    /// of its own: a clone is as it was compared. What is written to a link
    /// is its original's, which stays.
    fn as_made(&self, path: &Path) -> bool {
        match self.how {
            How::Clone => as_compared(path, self.made),
            How::Link => tss_os::identity::from_path_nofollow(path).is_ok_and(|id| id == self.made.identity),
        }
    }
}

impl Ready {
    /// Has the new file, just made, carry what the copy does, compares the
    /// two, and puts it in the copy's place.
    fn put(&self, how: How, step_in: &mut impl FnMut(Moment)) -> Result<Put, Refused> {
        let Ready {
            copy, original, temp, ..
        } = self;
        let changed = |path: &Path| Refused::Changed(escaped_path(path));
        if how == How::Clone {
            take_on_clone(temp, (copy, &self.c_meta))?;
        }
        // A link's is its original's, as linking left it.
        let made = Snapshot::at(temp)?.ok_or_else(|| changed(original))?;
        if how == How::Link && made.identity != self.snap_o.identity {
            return Err(changed(original));
        }
        match same_bytes((copy, self.snap_c), (temp, made))? {
            Compared::Same => {}
            Compared::Changed(path) if path == temp => return Err(changed(original)),
            Compared::Differ | Compared::Changed(_) => return Err(changed(copy)),
        }
        step_in(Moment::Swap);
        let still_alike = || {
            if Snapshot::at(copy)? != Some(self.snap_c) {
                return Err(changed(copy));
            }
            if Snapshot::at(temp)? != Some(made) {
                return Err(changed(original));
            }
            Ok(())
        };
        still_alike()?;
        let at = Instant::now();
        if tss_os::fs::swap(temp, copy)? {
            return Ok(Put::Swapped { made, at });
        }
        // This disk can't: whoever may write to it is looked for first.
        let held = writers::held(&[(copy, self.snap_c.identity), (temp, made.identity)], at);
        if held.contains(&true) {
            return Err(Refused::InUse);
        }
        still_alike()?;
        fs::rename(temp, copy)?;
        Ok(Put::Renamed)
    }
}

/// Whether the file at `path` is as `then` in all but its change time, which
/// being renamed moves.
fn as_compared(path: &Path, then: Snapshot) -> bool {
    Snapshot::at(path).ok().flatten().is_some_and(|now| {
        Snapshot {
            ctime_ns: then.ctime_ns,
            ..now
        } == then
    })
}

/// `Ok` if the two files carry the same besides their bytes and dates:
/// owner, permissions, access list, the flags a user sets and extended
/// attributes, as one file has one set of them.
#[cfg(unix)]
fn carry_alike((copy, c): (&Path, &fs::Metadata), (original, o): (&Path, &fs::Metadata)) -> Result<(), Refused> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if (o.uid(), o.gid()) != (c.uid(), c.gid()) {
        return Err(Refused::Owner);
    }
    // Setuid, setgid and sticky too: a copy linked to an original that
    // runs as its owner would run so.
    if (o.permissions().mode() ^ c.permissions().mode()) & 0o7777 != 0 {
        return Err(Refused::Permissions);
    }
    #[cfg(target_os = "macos")]
    {
        use tss_os::mac_attributes::{access_list, fork_len, user_flags};
        if access_list(copy)? != access_list(original)?
            || user_flags(copy)? != user_flags(original)?
            || fork_len(copy)? != fork_len(original)?
        {
            return Err(Refused::Attributes);
        }
    }
    if attributes(copy)? != attributes(original)? {
        return Err(Refused::Attributes);
    }
    Ok(())
}

/// The extended attributes of the file at `path` that say something of it:
/// not those the system keeps for itself, nor where and when it was
/// downloaded. That it came from elsewhere counts, not what is noted of
/// that. A resource fork is compared as bytes are.
#[cfg(unix)]
fn attributes(path: &Path) -> io::Result<std::collections::BTreeMap<std::ffi::OsString, Option<Vec<u8>>>> {
    let names = match xattr::list(path) {
        Ok(names) => names,
        Err(e) if unsupported(&e) => return Ok(Default::default()),
        Err(e) => return Err(e),
    };
    names
        .filter(|n| {
            let name = n.to_string_lossy();
            !(is_macos_protected_xattr(n)
                || name == RESOURCE_FORK
                || name.starts_with("com.apple.lastuseddate")
                || name.starts_with("com.apple.metadata:kMDLabel_")
                || matches!(
                    &*name,
                    "com.apple.metadata:kMDItemWhereFroms"
                        | "com.apple.metadata:kMDItemDownloadedDate"
                        | "user.xdg.origin.url"
                        | "user.xdg.referrer.url"
                ))
        })
        .map(|n| {
            let value = if n == "com.apple.quarantine" {
                None
            } else {
                xattr::get(path, &n)?
            };
            Ok((n, value))
        })
        .collect()
}

#[cfg(unix)]
const RESOURCE_FORK: &str = "com.apple.ResourceFork";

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
        tss_os::identity::from_path_nofollow(&copy.path).expect("the copy is there"),
    )
}

/// `was` is the copy: swapped, it is what is at `temp`.
fn intent_paths(copy: &Path, original: &Path, temp: &Path, how: How, was: FileIdentity) -> serde_json::Value {
    json!({
        "replace": hex(copy),
        "original": hex(original),
        "temp": hex(temp),
        "how": how.word(),
        "was": { "device": was.device, "inode": was.inode.to_string() },
    })
}

/// The copy's identity as its intent `r` has it; none from a tss that
/// didn't swap.
fn was(r: &serde_json::Value) -> Option<FileIdentity> {
    Some(FileIdentity {
        device: r["was"]["device"].as_u64()?,
        inode: r["was"]["inode"].as_str()?.parse().ok()?,
    })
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
    if how == How::Clone && (unsupported(&e) || e.kind() == io::ErrorKind::CrossesDevices) {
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
    if Snapshot::of_file(&o)? != Some(snap_o) {
        return Err(Refused::Changed(escaped_path(&original.path)));
    }
    if Snapshot::of_file(&c)? != Some(snap_c) {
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
            if unsupported(&e) || matches!(e.kind(), io::ErrorKind::CrossesDevices | io::ErrorKind::InvalidInput) =>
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
    pub ended: Ended,
}

/// What became of a replacement cut off.
#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    /// Its new file was left, and is removed: the copy is as it was.
    Undone,
    /// The copy was replaced, or never touched: nothing of it is left.
    Done,
    /// It was replaced, and a program went on writing to the file it was:
    /// that is kept, here.
    Kept(PathBuf),
    /// What was left couldn't be dealt with, for this reason: it is tried
    /// again next time.
    Failed(String),
}

/// Cleans up the replacements a crash interrupted, in the journal at
/// `path`, each on its own: the file left beside its copy is removed, but
/// for an old copy that holds what the file in its place doesn't. Those
/// dealt with are gone from the journal, so running it twice changes
/// nothing more.
///
/// # Errors
///
/// If the journal can't be read or written.
pub fn recover(path: &Path) -> io::Result<Vec<Recovered>> {
    let journal = Journal::at(path.to_owned());
    let (mut out, mut dealt_with) = (Vec::new(), Vec::new());
    for r in journal.interrupted()? {
        let (Some(copy), Some(temp)) = (
            r["replace"].as_str().and_then(unhex),
            r["temp"].as_str().and_then(unhex),
        ) else {
            continue;
        };
        let ended = if copy.is_absolute() && temp.is_absolute() {
            clean_up(&copy, &temp, was(&r)).unwrap_or_else(|e| Ended::Failed(e.to_string()))
        } else {
            Ended::Failed(STRINGS.refused.relative_path.into())
        };
        info!(ended = ended.word(), "recovered an interrupted replacement");
        debug!(copy = %copy.display(), "recovered an interrupted replacement");
        if !matches!(ended, Ended::Failed(_)) {
            dealt_with.push(r);
        }
        out.push(Recovered { copy, ended });
    }
    journal.dealt_with(&dealt_with)?;
    Ok(out)
}

impl Ended {
    /// For the log, which names no file.
    fn word(&self) -> &'static str {
        match self {
            Ended::Undone => "undone",
            Ended::Done => "done",
            Ended::Kept(_) => "kept",
            Ended::Failed(_) => "failed",
        }
    }
}

/// Deals with what is at `temp`, beside `copy`, which was the file `was`.
fn clean_up(copy: &Path, temp: &Path, was: Option<FileIdentity>) -> io::Result<Ended> {
    let there = match tss_os::identity::from_path_nofollow(temp) {
        Ok(id) => id,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Ended::Done),
        Err(e) => return Err(e),
    };
    if Some(there) != was {
        remove_temp(temp)?;
        return Ok(Ended::Undone);
    }
    // Swapped: the old copy, to go only if all it holds is at its path.
    let alike = match (Snapshot::at(temp)?, Snapshot::at(copy)) {
        (Some(old), Ok(Some(new))) => {
            !writers::held(&[(temp, there)], Instant::now())[0]
                && same_bytes((temp, old), (copy, new))? == Compared::Same
        }
        _ => false,
    };
    if !alike {
        return Ok(Ended::Kept(temp.to_owned()));
    }
    remove_temp(temp)?;
    Ok(Ended::Done)
}

/// `c`'s attributes and exact snapshot now, if it is still a regular file as
/// long and as old as when read.
fn still(c: &Candidate) -> Result<(fs::Metadata, Snapshot), Refused> {
    let meta = fs::symlink_metadata(&c.path)?;
    let modified = meta.modified().ok().map(tss_os::time::unix_seconds);
    let snap = Snapshot::of(&c.path, &meta)?
        .filter(|s| s.len == c.size && modified.is_none_or(|m| m == c.mtime))
        .ok_or_else(|| Refused::Changed(escaped_path(&c.path)))?;
    Ok((meta, snap))
}

fn escaped_path(path: &Path) -> String {
    names::escape(&names::to_bytes(path.as_os_str())).into_owned()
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
    // A clone of a locked original is locked too: nothing more could be
    // done to it, nor could it be removed.
    #[cfg(target_os = "macos")]
    tss_os::mac_attributes::unlock(path)?;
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
        Err(e) if unsupported(&e) => {}
        Err(e) => return Err(Refused::Failed(e)),
    }
    match xattr::list(copy_path) {
        Ok(list) => {
            for name in list {
                if name == RESOURCE_FORK {
                    continue;
                }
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
        Err(e) if unsupported(&e) => {}
        Err(e) => return Err(Refused::Failed(e)),
    }
    #[cfg(target_os = "macos")]
    {
        use tss_os::mac_attributes::{Fork, fork_of};
        let from = tss_os::fs::open_read_nofollow(copy_path)?;
        let fork = Fork::of(&from)?;
        if !fork.is_empty() {
            let mut to = fs::File::create(fork_of(path))?;
            io::copy(&mut io::BufReader::with_capacity(1 << 20, fork), &mut to)?;
        }
    }
    let made = fs::metadata(path)?;
    if (made.uid(), made.gid()) != (copy.uid(), copy.gid()) {
        std::os::unix::fs::chown(path, Some(copy.uid()), Some(copy.gid())).map_err(|_| Refused::Owner)?;
    }
    let file = fs::File::open(path)?;
    let mut times = fs::FileTimes::new().set_modified(copy.modified()?);
    if let Ok(accessed) = copy.accessed() {
        times = times.set_accessed(accessed);
    }
    file.set_times(times)?;
    fs::set_permissions(path, copy.permissions())?;
    #[cfg(target_os = "macos")]
    tss_os::mac_attributes::take_on(copy_path, path)?;
    if attributes(path)? != attributes(copy_path)? {
        return Err(Refused::Attributes);
    }
    Ok(())
}

/// Removes the temporary file at `temp`, unlocking it first where it was
/// made of a locked original and left so.
fn remove_temp(temp: &Path) -> io::Result<()> {
    match fs::remove_file(temp) {
        #[cfg(target_os = "macos")]
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            tss_os::mac_attributes::unlock(temp)?;
            fs::remove_file(temp)
        }
        done => done,
    }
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
    if unsupported(err) {
        return true;
    }
    is_macos_protected_xattr(name)
        && matches!(
            err.kind(),
            io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidInput
        )
}
