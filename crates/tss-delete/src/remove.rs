//! Deleting a folder for good, entry by entry (plan, section 8.6), instead
//! of in one call to `remove_dir_all`: a folder of hundreds of thousands of
//! files takes minutes, and this way it shows how far it has got, can stop
//! part way, and says what it couldn't delete and how much it freed.
//!
//! Every step is taken relative to an open handle on the folder above
//! (`cap-std`), and no link is followed: a folder swapped for a link part way
//! deletes nothing outside, the protection the standard library's
//! `remove_dir_all` has.

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::sync::atomic::Ordering;

use cap_fs_ext::DirExt;
use cap_std::fs::{Dir, Metadata, ReadDir};

use tss_strings::{STRINGS, fill};

use crate::{Progress, Refused};

/// Times a folder is listed again when it is found not empty after every
/// entry listed was deleted: something added entries meanwhile, or the
/// listing missed some as entries went.
const PASSES: u8 = 3;

/// A folder being emptied: its handle, its listing, and its name in the
/// folder above.
struct Level {
    dir: Dir,
    entries: ReadDir,
    name: OsString,
    /// Its listing failed part way: what is left in it stays.
    ended: bool,
    /// Something in it couldn't be deleted, so it can't be either.
    troubled: bool,
    passes: u8,
    /// Its mode, where the user couldn't write in it until it was changed.
    #[cfg(unix)]
    was: Option<tss_os::fs::WasMode>,
}

impl Level {
    /// Opens `dir` to be emptied: the user's own folder that they may not
    /// write in is made so they may, as it goes whole anyway. If it can't
    /// be listed, it is left as it was.
    fn open(dir: Dir, name: OsString) -> io::Result<Level> {
        #[cfg(unix)]
        let was = tss_os::fs::open_up(&dir).unwrap_or_else(|e| {
            tracing::debug!("a folder's mode can't be changed to empty it: {e}");
            None
        });
        let entries = dir.entries().inspect_err(|_| {
            #[cfg(unix)]
            put_back(&dir, was);
        })?;
        Ok(Level {
            dir,
            entries,
            name,
            ended: false,
            troubled: false,
            passes: 1,
            #[cfg(unix)]
            was,
        })
    }

    /// It stays: as read-only as it was, if it was.
    fn stays(&self) {
        #[cfg(unix)]
        put_back(&self.dir, self.was);
    }
}

/// Gives `dir`, which stays, the mode it had, if it was changed.
#[cfg(unix)]
fn put_back(dir: &Dir, was: Option<tss_os::fs::WasMode>) {
    if let Some(was) = was
        && let Err(e) = tss_os::fs::close_up(dir, was)
    {
        tracing::warn!("a folder left as it was made writable, to empty it: {e}");
    }
}

/// What deleting a folder left behind.
#[derive(Default)]
struct Left {
    count: u64,
    first: Option<io::Error>,
}

impl Left {
    fn note(&mut self, e: io::Error) {
        self.count += 1;
        self.first.get_or_insert(e);
    }
}

/// Deletes the folder at `path`, which must be the one whose folded inode
/// is `inode` (0 if unknown), and everything in it, adding each file's
/// size to `progress` as it goes. An entry that can't be deleted is passed
/// over, and the rest still go.
///
/// # Errors
///
/// [`Refused::Partly`] with what it freed, if anything was left: stopped, or
/// entries it couldn't delete; anything else if it couldn't begin.
pub(crate) fn folder(path: &Path, inode: u64, progress: &Progress) -> Result<(), Refused> {
    let failed = |e: io::Error| Refused::Failed(e.to_string());
    let (Some(above), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(Refused::Failed(STRINGS.refused.no_folder_above.into()));
    };
    let above = Dir::open_ambient_dir(above, cap_std::ambient_authority()).map_err(failed)?;
    let top = above.open_dir_nofollow(name).map_err(failed)?;
    // The folder checked a moment ago, not one put in its place since.
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        let now = top.dir_metadata().map_err(failed)?;
        if inode != 0 && crate::fold_inode(u128::from(now.ino())) != inode {
            return Err(Refused::Changed(STRINGS.refused.another_folder));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        let now = tss_os::identity::from_handle(top.as_handle()).map_err(failed)?;
        if inode != 0 && crate::fold_inode(now.inode) != inode {
            return Err(Refused::Changed(STRINGS.refused.another_folder));
        }
    }
    #[cfg(not(any(unix, windows)))]
    let _ = inode;
    // A disk mounted inside, or a folder bound there, isn't this folder's
    // to delete: it is left, as `rm --one-file-system` leaves it. Windows
    // lists a folder mounted there as a link, removed without going in.
    #[cfg(unix)]
    let mount = tss_os::identity::mount_of(&top).map_err(failed)?;
    // Nor is the folder itself, if a disk is mounted there.
    #[cfg(unix)]
    if tss_os::identity::mount_of(&above).map_err(failed)? != mount {
        return Err(Refused::Protected(STRINGS.protected.own_file_system));
    }
    let enter = |dir: Dir, name: OsString| {
        #[cfg(unix)]
        if tss_os::identity::mount_of(&dir)? != mount {
            let name = name.to_string_lossy();
            return Err(io::Error::other(fill(STRINGS.refused.mounted, &[("name", &name)])));
        }
        Level::open(dir, name)
    };
    let mut freed = 0;
    let mut left = Left::default();
    let mut stack = vec![Level::open(top, name.to_owned()).map_err(failed)?];
    while let Some(level) = stack.last_mut() {
        if progress.stop.load(Ordering::Relaxed) {
            stack.iter().for_each(Level::stays);
            return Err(Refused::Partly {
                freed,
                why: STRINGS.refused.stopped_part_way.into(),
            });
        }
        let next = if level.ended { None } else { level.entries.next() };
        match next {
            Some(Ok(entry)) => {
                let name = entry.file_name();
                // Its own type, not what a link leads to.
                let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
                if is_dir {
                    match level.dir.open_dir_nofollow(&name).and_then(|d| enter(d, name)) {
                        Ok(inner) => stack.push(inner),
                        // Gone since it was listed: as good as deleted.
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => {
                            level.troubled = true;
                            left.note(e);
                        }
                    }
                    continue;
                }
                let size = entry.metadata().map_or(0, |m| allocated(&m));
                match level.dir.remove_file_or_symlink(&name) {
                    Ok(()) => {
                        freed += size;
                        progress.freed.fetch_add(size, Ordering::Relaxed);
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => {
                        level.troubled = true;
                        left.note(e);
                    }
                }
            }
            Some(Err(e)) => {
                level.ended = true;
                level.troubled = true;
                left.note(e);
            }
            None => {
                let done = stack.pop().expect("a level");
                // What it holds stays, so it stays too: not counted again.
                if done.troubled {
                    done.stays();
                    if let Some(holder) = stack.last_mut() {
                        holder.troubled = true;
                    }
                    continue;
                }
                let holder = stack.last().map_or(&above, |l| &l.dir);
                // Windows deletes a folder only once no handle on it is
                // open, its own and its listing's included. On Unix they
                // stay open: the folder listed again is then this one, not
                // one put in its place.
                #[cfg(windows)]
                let (name, passes) = {
                    let Level {
                        dir,
                        entries,
                        name,
                        passes,
                        ..
                    } = done;
                    drop((entries, dir));
                    (name, passes)
                };
                #[cfg(not(windows))]
                let (name, passes) = (done.name.clone(), done.passes);
                match holder.remove_dir(&name) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    // Entries came, or were missed: listed again.
                    Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty && passes < PASSES => {
                        #[cfg(windows)]
                        let again = holder.open_dir_nofollow(&name).and_then(|d| Level::open(d, name));
                        #[cfg(not(windows))]
                        let again = match done.dir.entries() {
                            Ok(entries) => Ok(Level { entries, ..done }),
                            Err(e) => {
                                done.stays();
                                Err(e)
                            }
                        };
                        match again {
                            Ok(mut level) => {
                                level.passes = passes + 1;
                                stack.push(level);
                            }
                            Err(e) => {
                                left.note(e);
                                if let Some(holder) = stack.last_mut() {
                                    holder.troubled = true;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        #[cfg(not(windows))]
                        done.stays();
                        left.note(e);
                        if let Some(holder) = stack.last_mut() {
                            holder.troubled = true;
                        }
                    }
                }
            }
        }
    }
    match left.first {
        None => Ok(()),
        Some(first) => Err(Refused::Partly {
            freed,
            why: match left.count {
                1 => first.to_string(),
                n => fill(STRINGS.refused.entries_left, &[("count", &n), ("first", &first)]),
            },
        }),
    }
}

/// The space `m`'s file takes on the disk.
fn allocated(m: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        m.blocks() * 512
    }
    #[cfg(not(unix))]
    {
        m.len()
    }
}
