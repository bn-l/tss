//! The interface every OS backend implements (plan, section 4.1).

use std::io;
use std::path::Path;

use crate::{EntryBatch, RawEntry};

/// A subdirectory to open, as its parent's listing saw it.
#[derive(Clone, Copy, Debug)]
pub struct Child<'a> {
    pub name: &'a [u8],
    /// The device its entry reported.
    pub device: u64,
    /// It is a symbolic link being followed (`-L`); otherwise a link is
    /// never followed.
    pub link: bool,
}

/// Reads one directory at a time, in batches, relative to an open directory
/// handle. Full paths are never passed to the kernel past the root, so no
/// path length limit applies however deep the tree.
///
/// The open directory and the position in its listing are separate types, so
/// one worker can go on listing a wide directory while others stat the
/// entries it has handed off, through the same shared handle. Reading takes
/// both: where a backend's position is its handle's own file offset, as
/// with `getattrlistbulk` and `getdents64`, the listing holds nothing.
pub trait Backend: Send + Sync {
    /// An open directory. The workers that stat its entries share it.
    type Dir: Send + Sync;
    /// The position in a directory's listing, owned by one worker.
    type Listing: Send;

    /// Opens the scan's root, and reads its own attributes.
    fn open_root(&self, path: &Path) -> io::Result<(Self::Dir, RawEntry)>;
    /// Opens the directory `child` inside `parent`.
    fn open_child(&self, parent: &Self::Dir, child: Child<'_>) -> io::Result<Self::Dir>;
    /// What the entry `name` in `dir` leads to, following a symbolic link
    /// (`-L`).
    fn follow(&self, dir: &Self::Dir, name: &[u8]) -> io::Result<RawEntry>;
    /// Starts listing a directory.
    fn list(&self, dir: &Self::Dir) -> io::Result<Self::Listing>;
    /// Appends up to one buffer of `dir`'s entries to `out`, from where
    /// `listing` stands. Returns false at the end.
    fn read_batch(&self, dir: &Self::Dir, listing: &mut Self::Listing, out: &mut EntryBatch) -> io::Result<bool>;
    /// Fills sizes for entries that `read_batch` returned without them.
    /// Linux needs this; the other backends return sizes from `read_batch`.
    fn stat_batch(&self, dir: &Self::Dir, batch: &mut EntryBatch) -> io::Result<()>;
}

/// Tries at a call the OS says was interrupted, at most: a file system that
/// says so for ever mustn't hold a scan.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const TRIES: usize = 100;

/// What `call` does, done again when the OS says it was interrupted
/// (`EINTR`): on a busy Mac, opening a folder is, now and then, and nothing
/// is wrong with the folder. Without it, a scan of the user's disk missed
/// about 20 folders, others each time.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn uninterrupted<T>(mut call: impl FnMut() -> rustix::io::Result<T>) -> rustix::io::Result<T> {
    for _ in 1..TRIES {
        match call() {
            Err(rustix::io::Errno::INTR) => std::thread::yield_now(),
            done => return done,
        }
    }
    call()
}

/// Opens folder `path` with `flags`, even one whose whole path is longer
/// than the system takes in one call, as a folder deep enough is: then a
/// folder at a time from the top, each inside the one above, following
/// links as the system would. Rescans and listings again open a folder by
/// its path, where a scan opens each inside the one above.
///
/// # Errors
///
/// If any folder on the way can't be opened.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn open_dir(path: &Path, flags: rustix::fs::OFlags) -> rustix::io::Result<std::os::fd::OwnedFd> {
    use rustix::fs::{CWD, Mode, OFlags};
    use std::path::Component;
    match uninterrupted(|| rustix::fs::open(path, flags, Mode::empty())) {
        Err(rustix::io::Errno::NAMETOOLONG) => {}
        opened => return opened,
    }
    let on_the_way = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let names: Vec<&std::ffi::OsStr> = path
        .components()
        .filter_map(|c| match c {
            Component::RootDir => Some("/".as_ref()),
            Component::ParentDir => Some("..".as_ref()),
            Component::Normal(name) => Some(name),
            Component::CurDir | Component::Prefix(_) => None,
        })
        .collect();
    let mut at: Option<std::os::fd::OwnedFd> = None;
    for (i, name) in names.iter().enumerate() {
        let how = if i + 1 == names.len() { flags } else { on_the_way };
        at = Some(match &at {
            Some(above) => uninterrupted(|| rustix::fs::openat(above, *name, how, Mode::empty()))?,
            None => uninterrupted(|| rustix::fs::openat(CWD, *name, how, Mode::empty()))?,
        });
    }
    at.ok_or(rustix::io::Errno::NOENT)
}

/// Folder `path`'s own attributes and its whole listing, read with
/// `backend` as a scan reads one, every entry's attributes filled in: for
/// reading one folder again when it changes (plan, section 10.4).
///
/// # Errors
///
/// If the folder can't be opened or read.
pub fn listing<B: Backend>(backend: &B, path: &std::path::Path) -> io::Result<(RawEntry, EntryBatch)> {
    let (dir, own) = backend.open_root(path)?;
    let mut position = backend.list(&dir)?;
    let mut all = EntryBatch::default();
    while backend.read_batch(&dir, &mut position, &mut all)? {}
    backend.stat_batch(&dir, &mut all)?;
    Ok((own, all))
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use rustix::io::Errno;

    use super::*;

    #[test]
    fn a_call_the_os_interrupts_is_made_again_any_other_error_is_said_and_one_always_interrupted_ends() {
        // Arrange: how often each is interrupted, then what it gives.
        for (interrupted, then, expected) in [
            (0, Ok(7), Ok(7)),
            (5, Ok(7), Ok(7)),
            (2, Err(Errno::ACCESS), Err(Errno::ACCESS)),
            (usize::MAX, Ok(7), Err(Errno::INTR)),
        ] {
            // Act
            let mut calls = 0;
            let got = uninterrupted(|| {
                calls += 1;
                if calls <= interrupted { Err(Errno::INTR) } else { then }
            });

            // Assert
            assert_eq!(got, expected, "interrupted {interrupted} times");
            assert_eq!(calls, interrupted.saturating_add(1).min(TRIES));
        }
    }
}
