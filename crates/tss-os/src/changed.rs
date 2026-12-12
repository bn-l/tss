//! When a file last changed, on Windows: its contents (`LastWriteTime`,
//! what is shown as its modified time) and its contents or attributes
//! (`ChangeTime`, which putting the modified time back with `SetFileTime`
//! doesn't undo). Unix has both in a file's attributes, as `mtime` and
//! `ctime`; Windows only through a handle on it. What the Duplicates tab
//! checks a remembered hash against, and deleting checks a file against.

use std::fs::File;
use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::path::Path;

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileBasicInfo, GetFileInformationByHandleEx, OPEN_EXISTING,
};

/// The open `file`'s modified and change times, in nanoseconds since 1970.
///
/// # Errors
///
/// If Windows won't say them.
pub fn times(file: &File) -> io::Result<(i128, i128)> {
    of_handle(file.as_handle())
}

/// The modified and change times of the file or folder at `path`, not
/// following a link at its end, in nanoseconds since 1970.
///
/// # Errors
///
/// If it can't be opened to read its attributes, or Windows won't say them.
pub fn times_at(path: &Path) -> io::Result<(i128, i128)> {
    let wide = crate::windir::encode_path_wide(path);
    // SAFETY: `wide` is NUL-terminated and outlives the call; the handle is
    // opened to read attributes only, sharing everything.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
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
    // SAFETY: `raw` is a valid handle just opened here, owned from now on.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    of_handle(handle.as_handle())
}

fn of_handle(handle: BorrowedHandle<'_>) -> io::Result<(i128, i128)> {
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: `handle` is open for the call; `info` is the struct
    // `FileBasicInfo` writes, and its size is the one given.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            FileBasicInfo,
            (&raw mut info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((unix_nanos(info.LastWriteTime), unix_nanos(info.ChangeTime)))
}

/// A count of 100 ns since 1601, as Windows keeps times, in nanoseconds
/// since 1970.
fn unix_nanos(ticks: i64) -> i128 {
    (i128::from(ticks) - 116_444_736_000_000_000) * 100
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::*;

    #[test]
    fn a_file_rewritten_with_its_modified_time_put_back_still_shows_it_changed() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = dir.path().join("a.bin");
        std::fs::write(&path, b"first").expect("a file");
        let (modified, changed) = times(&File::open(&path).expect("open")).expect("its times");
        let then = SystemTime::UNIX_EPOCH + Duration::from_nanos(u64::try_from(modified).expect("after 1970"));
        std::thread::sleep(Duration::from_millis(50));

        // Act
        std::fs::write(&path, b"other").expect("rewritten");
        crate::fs::set_modified(&path, then).expect("its time back");
        let (modified_after, changed_after) = times_at(&path).expect("its times");

        // Assert: by path as by an open file; the change seen though the
        // modified time is back.
        assert_eq!(modified_after, modified);
        assert!(changed_after > changed, "{changed_after} after {changed}");
        let now = crate::time::unix_nanos(SystemTime::now());
        assert!(
            (now - modified).abs() < 60 * 1_000_000_000,
            "{modified} isn't about now, {now}"
        );
    }
}
