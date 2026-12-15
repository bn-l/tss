//! Cross-platform file identity (`(device, inode)` on Unix; `(volume, file_id)`
//! on Windows) so deleting, duplicate detection, and duplicate replacement
//! share one implementation instead of stubbing Windows out.

use std::fs::{File, Metadata};
use std::io;
use std::path::Path;

/// What identifies one file or folder on its volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    pub device: u64,
    pub inode: u128,
}

/// Identity from already-fetched metadata, where the OS exposes it on `Metadata`
/// directly (Unix). On Windows, prefer [`from_file`] or [`from_path_nofollow`].
pub fn from_metadata(meta: &Metadata) -> Option<FileIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(FileIdentity {
            device: meta.dev(),
            inode: u128::from(meta.ino()),
        })
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// Identity of an open `file`.
///
/// # Errors
///
/// If the OS cannot report the file's identity.
pub fn from_file(file: &File) -> io::Result<FileIdentity> {
    #[cfg(unix)]
    {
        let meta = file.metadata()?;
        Ok(from_metadata(&meta).expect("Unix metadata always carries dev and ino"))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        windows_imp::from_handle(file.as_handle())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// Identity of the file or folder `handle` is open on (Windows): a folder
/// can't be opened as a [`File`].
///
/// # Errors
///
/// If Windows cannot report its identity.
#[cfg(windows)]
pub fn from_handle(handle: std::os::windows::io::BorrowedHandle<'_>) -> io::Result<FileIdentity> {
    windows_imp::from_handle(handle)
}

/// Identity of `path` itself without following a trailing symlink.
///
/// # Errors
///
/// If `path` cannot be inspected.
pub fn from_path_nofollow(path: &Path) -> io::Result<FileIdentity> {
    #[cfg(unix)]
    {
        let meta = std::fs::symlink_metadata(path)?;
        Ok(from_metadata(&meta).expect("Unix metadata always carries dev and ino"))
    }
    #[cfg(windows)]
    {
        windows_imp::from_path_nofollow(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// Which mount a file or folder is on (Unix): its device, and on Linux the
/// kernel's id of the mount as well, which tells a folder bound elsewhere
/// (`mount --bind`) from the one it shows, both on one device.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mount {
    device: rustix::fs::Dev,
    id: Option<u64>,
}

/// The mount the file or folder open on `fd` is on.
///
/// # Errors
///
/// If the OS can't say.
#[cfg(unix)]
pub fn mount_of(fd: impl std::os::fd::AsFd) -> io::Result<Mount> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{AtFlags, StatxFlags};
        if let Ok(st) = rustix::fs::statx(&fd, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID) {
            return Ok(Mount {
                device: rustix::fs::makedev(st.stx_dev_major, st.stx_dev_minor),
                id: StatxFlags::from_bits_retain(st.stx_mask)
                    .contains(StatxFlags::MNT_ID)
                    .then_some(st.stx_mnt_id),
            });
        }
    }
    Ok(Mount {
        device: rustix::fs::fstat(&fd)?.st_dev,
        id: None,
    })
}

/// The mount the file or folder at `path` is on, not following a last
/// link.
///
/// # Errors
///
/// If the OS can't say.
#[cfg(unix)]
pub fn mount_at(path: &Path) -> io::Result<Mount> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{AtFlags, CWD, StatxFlags};
        if let Ok(st) = rustix::fs::statx(CWD, path, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::MNT_ID) {
            return Ok(Mount {
                device: rustix::fs::makedev(st.stx_dev_major, st.stx_dev_minor),
                id: StatxFlags::from_bits_retain(st.stx_mask)
                    .contains(StatxFlags::MNT_ID)
                    .then_some(st.stx_mnt_id),
            });
        }
    }
    Ok(Mount {
        device: rustix::fs::lstat(path)?.st_dev,
        id: None,
    })
}

/// Whether the folder at `path` is the top of a file system of its own: a
/// disk mounted there, a folder bound there, or a btrfs subvolume, on
/// another device or mount than the folder above it. False for one that
/// isn't a folder, or can't be looked at.
#[cfg(unix)]
pub fn is_mount_top(path: &Path) -> bool {
    let Some(above) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return false;
    };
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
        && matches!((mount_at(path), mount_at(above)), (Ok(here), Ok(there)) if here != there)
}

#[cfg(windows)]
mod windows_imp {
    use std::io;
    use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;

    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_ID_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx, OPEN_EXISTING,
    };

    use super::FileIdentity;

    pub(super) fn from_handle(handle: BorrowedHandle<'_>) -> io::Result<FileIdentity> {
        let mut id = FILE_ID_INFO::default();
        // SAFETY: `handle` is open for the call; `id` is the struct `FileIdInfo` writes.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle.as_raw_handle(),
                FileIdInfo,
                (&raw mut id).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        };
        if ok != 0 {
            return Ok(FileIdentity {
                device: id.VolumeSerialNumber,
                inode: u128::from_le_bytes(id.FileId.Identifier),
            });
        }
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `handle` is open for the call; `info` is filled by the call.
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &raw mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let inode = (u128::from(info.nFileIndexHigh) << 32) | u128::from(info.nFileIndexLow);
        Ok(FileIdentity {
            device: u64::from(info.dwVolumeSerialNumber),
            inode,
        })
    }

    pub(super) fn from_path_nofollow(path: &Path) -> io::Result<FileIdentity> {
        let wide = crate::windir::encode_path_wide(path);
        // SAFETY: `wide` is NUL-terminated and outlives the call; access 0 reads
        // metadata only without requiring data-read permission.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a valid handle just opened by us.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        from_handle(handle.as_handle())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn hard_links_share_identity_and_distinct_files_differ() {
        // Arrange
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let c = dir.path().join("c");
        fs::write(&a, b"hello").expect("a");
        fs::hard_link(&a, &b).expect("hard link");
        fs::write(&c, b"hello").expect("c");

        // Act
        let id_a = from_path_nofollow(&a).expect("id a");
        let id_b = from_path_nofollow(&b).expect("id b");
        let id_c = from_path_nofollow(&c).expect("id c");

        // Assert
        assert_eq!(id_a, id_b);
        assert_ne!(id_a, id_c);
    }
}
