//! Where files' contents come from: the disk, or, in tests, a generated
//! tree in memory, which an instrumented source can count every read of.

use std::fs::File;
use std::io;
use std::path::Path;

use tss_strings::STRINGS;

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

/// A file, looked at without opening it: what a remembered hash of it is
/// filed under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Looked {
    pub identity: Identity,
    pub len: u64,
    pub stamp: Stamp,
}

/// Opens files and reads their bytes.
pub trait Source: Sync {
    /// An open file; files are read on several threads at once.
    type File: Send;

    /// How many files the readers may open at once, and look at at once:
    /// past these, each costs the OS more than the extra one gains. No limit
    /// unless the source says.
    const OPENS_AT_ONCE: usize = usize::MAX;
    const LOOKS_AT_ONCE: usize = usize::MAX;

    /// Opens the file at `path`.
    ///
    /// # Errors
    ///
    /// If it can't be opened.
    fn open(&self, path: &Path) -> io::Result<Opened<Self::File>>;

    /// What the regular file at `path` is, without opening it, where the
    /// source can say: a file whose hash is remembered needn't be opened,
    /// and opening costs the OS several times what looking does. `None`
    /// where it can't, and the file is opened to find out.
    ///
    /// # Errors
    ///
    /// If it can't be looked at, or isn't a regular file.
    fn look(&self, path: &Path) -> io::Result<Option<Looked>> {
        let _ = path;
        Ok(None)
    }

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

    /// The same of the file at `path`, without opening it, and that it is
    /// still `identity`, `len` bytes long: for a copy told apart by what
    /// was learned of it, which nothing else opens. `None` where the source
    /// can't say without opening it, and it is opened to ask.
    fn data_at(&self, path: &Path, identity: Identity, len: u64) -> Option<io::Result<Option<(u64, u64)>>> {
        let _ = (path, identity, len);
        None
    }
}

/// The file at a path is another than it was.
pub(crate) fn replaced() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, STRINGS.duplicates.replaced)
}

/// The files on disk, read without keeping them in memory (plan, section
/// 9.3, drop-behind): finding duplicates reads gigabytes once, which would
/// otherwise push the user's working files out of the page cache. macOS
/// doesn't cache the file's reads at all (`F_NOCACHE`); Linux is told,
/// block by block, that what was read isn't needed (`POSIX_FADV_DONTNEED`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Disk;

/// When the file `meta` describes last changed, where the OS says (Unix).
fn stamp_of(meta: &std::fs::Metadata) -> Option<Stamp> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let ns = |s: i64, n: i64| i128::from(s) * 1_000_000_000 + i128::from(n);
        Some(Stamp {
            modified: ns(meta.mtime(), meta.mtime_nsec()),
            changed: ns(meta.ctime(), meta.ctime_nsec()),
        })
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// When the open `file` changed: from its attributes on Unix; on Windows,
/// which keeps a change time only for an open file, from the file.
fn stamp_of_open(file: &File, meta: &std::fs::Metadata) -> Option<Stamp> {
    #[cfg(windows)]
    {
        let _ = meta;
        tss_os::changed::times(file)
            .map(|(modified, changed)| Stamp { modified, changed })
            .inspect_err(|e| tracing::debug!("a file's times couldn't be read: {e}"))
            .ok()
    }
    #[cfg(not(windows))]
    {
        let _ = file;
        stamp_of(meta)
    }
}

fn not_a_file() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, STRINGS.duplicates.not_a_file)
}

impl Source for Disk {
    type File = File;

    /// On macOS, opening contends inside the kernel: on a 10-core Mac, 32
    /// threads opening small files got through fewer a second than 5 did,
    /// at four times the CPU a file; with 32 readers and 6 opens at once,
    /// half the CPU and 10% more files a second than with none held back.
    /// Looking at a file contends far less: 16 at once looked at 1.5 times
    /// as many a second as 6, and 32 little more, at more CPU a file. On
    /// `/` (10 Dec) 22 readers at a time waited on a limit of 6 to look.
    /// Elsewhere opening is cheap, and an open that waits on the disk is
    /// better not held back.
    const OPENS_AT_ONCE: usize = if cfg!(target_os = "macos") { 6 } else { usize::MAX };
    const LOOKS_AT_ONCE: usize = if cfg!(target_os = "macos") { 16 } else { usize::MAX };

    fn open(&self, path: &Path) -> io::Result<Opened<File>> {
        let file = tss_os::fs::open_read_nofollow_nonblock(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(not_a_file());
        }
        #[cfg(target_os = "macos")]
        if let Err(e) = rustix::fs::fcntl_nocache(&file, true) {
            tracing::debug!(path = %path.display(), "reading through the cache: F_NOCACHE refused: {e}");
        }
        let fid = tss_os::identity::from_file(&file)?;
        let stamp = stamp_of_open(&file, &meta);
        Ok(Opened {
            file,
            identity: Identity {
                device: fid.device,
                inode: fid.inode,
            },
            len: Some(meta.len()),
            stamp,
        })
    }

    /// From the file's attributes, not following a symlink, as opening
    /// doesn't: on Unix, where they have all a remembered hash needs.
    fn look(&self, path: &Path) -> io::Result<Option<Looked>> {
        if !cfg!(unix) {
            return Ok(None);
        }
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.is_file() {
            return Err(not_a_file());
        }
        let (Some(fid), Some(stamp)) = (tss_os::identity::from_metadata(&meta), stamp_of(&meta)) else {
            return Ok(None);
        };
        Ok(Some(Looked {
            identity: Identity {
                device: fid.device,
                inode: fid.inode,
            },
            len: meta.len(),
            stamp,
        }))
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

    /// On macOS, one `getattrlist` by path; elsewhere the file is opened,
    /// as cheaply as looking at it.
    fn data_at(&self, path: &Path, identity: Identity, len: u64) -> Option<io::Result<Option<(u64, u64)>>> {
        #[cfg(target_os = "macos")]
        return Some(tss_os::bulk::stored(path).and_then(|s| {
            if !s.regular {
                return Err(not_a_file());
            }
            if s.file_id.map(u128::from) != Some(identity.inode) {
                return Err(replaced());
            }
            if s.len != Some(len) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("file length changed ({} bytes where {len} were)", s.len.unwrap_or(0)),
                ));
            }
            // As for an open file: a compressed file's clone id is left out.
            Ok(s.clone_id.filter(|_| !s.compressed).map(|id| (identity.device, id)))
        }));
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (path, identity, len);
            None
        }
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
