//! Where files' contents come from: the disk, or, in tests, a generated
//! tree in memory, which an instrumented source can count every read of.

use std::fs::File;
use std::io;
use std::path::Path;

use crate::cache::Stamp;

/// A file's identity on its device: two names with the same one are the
/// same file (hard links), not copies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Identity {
    pub device: u64,
    pub inode: u128,
}

/// A file opened, and what it is.
#[derive(Debug)]
pub struct Opened<F> {
    pub file: F,
    pub identity: Identity,
    /// Actual length of the open file when known by the source, used to reject
    /// files that grew or shrank since scanning.
    pub len: Option<u64>,
    /// When it last changed, where the source knows: what a remembered
    /// hash is checked against.
    pub stamp: Option<Stamp>,
}

/// Opens files and reads their bytes.
pub trait Source: Sync {
    /// An open file; files are read on several threads at once.
    type File: Send;

    /// Opens the file at `path`.
    ///
    /// # Errors
    ///
    /// If it can't be opened.
    fn open(&self, path: &Path) -> io::Result<Opened<Self::File>>;

    /// Reads from `offset` into `buf`, as much as there is up to its length.
    ///
    /// # Errors
    ///
    /// If the read fails.
    fn read_at(&self, file: &mut Self::File, offset: u64, buf: &mut [u8]) -> io::Result<usize>;

    /// Which stored copy of its bytes the open `file`, of `identity`, is,
    /// where the source can say: see [`crate::Candidate::data`]. Asked only
    /// of files found to be copies.
    fn data(&self, file: &Self::File, identity: Identity) -> Option<(u64, u64)> {
        let _ = (file, identity);
        None
    }
}

/// The files on disk, read without keeping them in memory (plan, section
/// 9.3, drop-behind): finding duplicates reads gigabytes once, which would
/// otherwise push the user's working files out of the page cache. macOS
/// doesn't cache the file's reads at all (`F_NOCACHE`); Linux is told,
/// block by block, that what was read isn't needed (`POSIX_FADV_DONTNEED`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Disk;

impl Source for Disk {
    type File = File;

    fn open(&self, path: &Path) -> io::Result<Opened<File>> {
        let file = tss_os::fs::open_read_nofollow_nonblock(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
        }
        #[cfg(target_os = "macos")]
        if let Err(e) = rustix::fs::fcntl_nocache(&file, true) {
            tracing::debug!(path = %path.display(), "reading through the cache: F_NOCACHE refused: {e}");
        }
        let fid = tss_os::identity::from_file(&file)?;
        let identity = Identity {
            device: fid.device,
            inode: fid.inode,
        };
        #[cfg(unix)]
        let stamp = {
            use std::os::unix::fs::MetadataExt;
            let ns = |s: i64, n: i64| i128::from(s) * 1_000_000_000 + i128::from(n);
            Some(Stamp {
                modified: ns(meta.mtime(), meta.mtime_nsec()),
                changed: ns(meta.ctime(), meta.ctime_nsec()),
            })
        };
        #[cfg(not(unix))]
        let stamp = None;
        Ok(Opened {
            file,
            identity,
            len: Some(meta.len()),
            stamp,
        })
    }

    fn read_at(&self, file: &mut File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            let res = {
                #[cfg(unix)]
                {
                    std::os::unix::fs::FileExt::read_at(file, &mut buf[filled..], offset + filled as u64)
                }
                #[cfg(windows)]
                {
                    std::os::windows::fs::FileExt::seek_read(file, &mut buf[filled..], offset + filled as u64)
                }
            };
            let n = match res {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if n == 0 {
                break;
            }
            filled += n;
        }
        // Everything read so far, not just this block: the page cache holds
        // files in folios of up to a few MiB, and one the advice covers only
        // part of stays.
        #[cfg(target_os = "linux")]
        if let Some(len) = std::num::NonZeroU64::new(offset + filled as u64) {
            // Advice: a refusal only leaves the pages cached.
            let _ = rustix::fs::fadvise(&*file, 0, Some(len), rustix::fs::Advice::DontNeed);
        }
        Ok(filled)
    }

    fn data(&self, file: &File, identity: Identity) -> Option<(u64, u64)> {
        // A compressed file's clone id is left out: its bytes on disk are
        // compressed, and what decompressing gives isn't vouched for by it.
        #[cfg(target_os = "macos")]
        if tss_os::bulk::compressed(file) {
            return None;
        }
        #[cfg(target_os = "macos")]
        return match tss_os::bulk::clone_id(std::os::fd::AsFd::as_fd(file)) {
            Ok(id) => id.map(|id| (identity.device, id)),
            Err(e) => {
                tracing::debug!("no clone id: {e}");
                None
            }
        };
        #[cfg(target_os = "linux")]
        return match tss_os::extents::physical(std::os::fd::AsFd::as_fd(file)) {
            // Where its data lies: clones' lies in the same places at the same
            // logical offsets (preventing sparse-file holes at different
            // offsets from matching).
            Ok(Some(extents)) if !extents.is_empty() => {
                let mut h = blake3::Hasher::new();
                for e in &extents {
                    h.update(&e.logical.to_le_bytes())
                        .update(&e.at.to_le_bytes())
                        .update(&e.len.to_le_bytes());
                }
                let id = u64::from_le_bytes(h.finalize().as_bytes()[..8].try_into().expect("8 bytes"));
                Some((identity.device, id))
            }
            Ok(_) => None,
            Err(e) => {
                tracing::debug!("no extents: {e}");
                None
            }
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = (file, identity);
            None
        }
    }
}
