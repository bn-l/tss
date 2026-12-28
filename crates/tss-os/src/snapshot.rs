//! What a file is at a moment: its identity, length and times. Writing to
//! a file changes them, and its change time can't be set back. Deleting,
//! and replacing duplicates, check a file against one taken earlier, and
//! compare two files' bytes between two of them.

use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::path::Path;

use crate::identity::{self, FileIdentity};

/// A regular file's identity, length and times at a moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub identity: FileIdentity,
    pub len: u64,
    pub mtime_ns: Option<i128>,
    pub ctime_ns: Option<i128>,
}

impl Snapshot {
    /// Of the file at `path`, whose attributes, not following a link, are
    /// `meta`: none unless it is a regular file.
    ///
    /// # Errors
    ///
    /// If its identity can't be read.
    pub fn of(path: &Path, meta: &Metadata) -> io::Result<Option<Snapshot>> {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Ok(None);
        }
        let identity = match identity::from_metadata(meta) {
            Some(id) => id,
            None => identity::from_path_nofollow(path)?,
        };
        Ok(Some(Snapshot::with(
            identity,
            meta,
            crate::time::changed_nanos_at(path, meta),
        )))
    }

    /// Of the file at `path`, not following a link: none unless it is a
    /// regular file.
    ///
    /// # Errors
    ///
    /// If it can't be looked at: gone, say.
    pub fn at(path: &Path) -> io::Result<Option<Snapshot>> {
        Snapshot::of(path, &std::fs::symlink_metadata(path)?)
    }

    /// Of the open `file`: none unless it is a regular file.
    ///
    /// # Errors
    ///
    /// If its attributes can't be read.
    pub fn of_file(file: &File) -> io::Result<Option<Snapshot>> {
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Ok(None);
        }
        #[cfg(windows)]
        let changed = crate::changed::times(file).ok().map(|(_, changed)| changed);
        #[cfg(not(windows))]
        let changed = crate::time::changed_nanos(&meta);
        Ok(Some(Snapshot::with(identity::from_file(file)?, &meta, changed)))
    }

    fn with(identity: FileIdentity, meta: &Metadata, changed: Option<i128>) -> Snapshot {
        Snapshot {
            identity,
            len: meta.len(),
            mtime_ns: meta.modified().ok().map(crate::time::unix_nanos),
            ctime_ns: changed,
        }
    }
}

/// What comparing two files found.
#[derive(Debug, PartialEq, Eq)]
pub enum Compared<'a> {
    Same,
    Differ,
    /// This one of them wasn't as its snapshot says, before or after it
    /// was read.
    Changed(&'a Path),
}

/// Compares the bytes of the files at `a` and `b`, opened without following
/// a link, their resource forks' too, each checked against its snapshot
/// before and after it is read.
///
/// # Errors
///
/// If either can't be opened or read.
pub fn same_bytes<'a>(a: (&'a Path, Snapshot), b: (&'a Path, Snapshot)) -> io::Result<Compared<'a>> {
    same(a, b, true)
}

/// As [`same_bytes`], comparing their resource forks alone: what tells apart
/// two files whose bytes are known to be the same.
///
/// # Errors
///
/// As [`same_bytes`].
pub fn same_forks<'a>(a: (&'a Path, Snapshot), b: (&'a Path, Snapshot)) -> io::Result<Compared<'a>> {
    same(a, b, false)
}

/// Compares the files at `a` and `b`: their bytes, if `bytes`, and their
/// resource forks.
fn same<'a>(
    (a, snap_a): (&'a Path, Snapshot),
    (b, snap_b): (&'a Path, Snapshot),
    bytes: bool,
) -> io::Result<Compared<'a>> {
    let mut fa = crate::fs::open_read_nofollow(a)?;
    let mut fb = crate::fs::open_read_nofollow(b)?;
    let unchanged = |fa: &File, fb: &File| -> io::Result<Option<Compared<'a>>> {
        if Snapshot::of_file(fa)? != Some(snap_a) {
            return Ok(Some(Compared::Changed(a)));
        }
        if Snapshot::of_file(fb)? != Some(snap_b) {
            return Ok(Some(Compared::Changed(b)));
        }
        Ok(None)
    };
    if let Some(changed) = unchanged(&fa, &fb)? {
        return Ok(changed);
    }
    if bytes && snap_a.len != snap_b.len {
        return Ok(Compared::Differ);
    }
    if bytes {
        let found = alike((a, &mut fa), (b, &mut fb), snap_a.len)?;
        if found != Compared::Same {
            return Ok(found);
        }
    }
    #[cfg(target_os = "macos")]
    {
        use crate::mac_attributes::Fork;
        let (mut x, mut y) = (Fork::of(&fa)?, Fork::of(&fb)?);
        if x.len() != y.len() {
            return Ok(Compared::Differ);
        }
        let len = x.len();
        let found = alike((a, &mut x), (b, &mut y), len)?;
        if found != Compared::Same {
            return Ok(found);
        }
    }
    Ok(unchanged(&fa, &fb)?.unwrap_or(Compared::Same))
}

/// Compares the next `len` bytes of `x` and `y`, read of the files at `a`
/// and `b`: one that ends before was cut short as it was read.
fn alike<'a, 'r>(
    (a, x): (&'a Path, &mut (dyn Read + 'r)),
    (b, y): (&'a Path, &mut (dyn Read + 'r)),
    len: u64,
) -> io::Result<Compared<'a>> {
    // No bigger than the files, so many small ones cost little.
    let block = len.clamp(1, 1 << 20) as usize;
    let (mut in_a, mut in_b) = (vec![0u8; block], vec![0u8; block]);
    let mut left = len;
    while left > 0 {
        let n = left.min(block as u64) as usize;
        for (f, buf, path) in [(&mut *x, &mut in_a, a), (&mut *y, &mut in_b, b)] {
            match f.read_exact(&mut buf[..n]) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(Compared::Changed(path)),
                Err(e) => return Err(e),
            }
        }
        if in_a[..n] != in_b[..n] {
            return Ok(Compared::Differ);
        }
        left -= n as u64;
    }
    Ok(Compared::Same)
}

/// Whether the file at `path`, as `now`, holds any bytes, its resource
/// fork's too: an old font holds no others.
///
/// # Errors
///
/// If it can't be asked.
pub fn holds_bytes(path: &Path, now: &Snapshot) -> io::Result<bool> {
    Ok(now.len > 0 || holds_fork(path)?)
}

/// Whether the file at `path` has a resource fork: a Mac file's second run
/// of bytes, which its length doesn't count. Never so elsewhere.
///
/// # Errors
///
/// If it can't be asked.
pub fn holds_fork(path: &Path) -> io::Result<bool> {
    #[cfg(target_os = "macos")]
    return Ok(crate::mac_attributes::fork_len(path)? > 0);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(path: &Path) -> Snapshot {
        Snapshot::at(path).expect("there").expect("a regular file")
    }

    #[test]
    fn same_bytes_tells_files_alike_from_files_that_differ_anywhere_or_in_length() {
        // Arrange: a, its copy b, c differing in its last byte, d one byte
        // longer, and e empty, as is f.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let body: Vec<u8> = (0..(3 << 20) + 5).map(|i| (i % 251) as u8).collect();
        let mut last = body.clone();
        *last.last_mut().expect("a byte") ^= 1;
        let mut longer = body.clone();
        longer.push(0);
        for (name, bytes) in [
            ("a", &body),
            ("b", &body),
            ("c", &last),
            ("d", &longer),
            ("e", &Vec::new()),
            ("f", &Vec::new()),
        ] {
            std::fs::write(dir.path().join(name), bytes).expect("a file");
        }
        let at = |n: &str| dir.path().join(n);
        let compare = |x: &str, y: &str| {
            let (px, py) = (at(x), at(y));
            same_bytes((&px, snap(&px)), (&py, snap(&py)))
                .expect("compared")
                .eq(&Compared::Same)
        };

        // Act & Assert
        assert!(compare("a", "b"));
        assert!(!compare("a", "c"));
        assert!(!compare("a", "d"));
        assert!(compare("e", "f"));
    }

    #[test]
    fn same_bytes_says_which_file_changed_since_its_snapshot() {
        // Arrange: a and b alike, snapshots taken; then b written again.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::write(&a, b"the same").expect("a file");
        std::fs::write(&b, b"the same").expect("a file");
        let (sa, sb) = (snap(&a), snap(&b));
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&b, b"the same").expect("written again");

        // Act
        let found = same_bytes((&a, sa), (&b, sb)).expect("compared");

        // Assert: its bytes are the same, but it isn't as it was.
        assert_eq!(found, Compared::Changed(&b));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_has_no_snapshot_and_is_not_followed() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (file, link) = (dir.path().join("file"), dir.path().join("link"));
        std::fs::write(&file, b"bytes").expect("a file");
        std::os::unix::fs::symlink(&file, &link).expect("a link");

        // Act
        let of_link = Snapshot::at(&link).expect("looked at");

        // Assert
        assert_eq!(of_link, None);
        assert!(same_bytes((&link, snap(&file)), (&file, snap(&file))).is_err());
    }
}
