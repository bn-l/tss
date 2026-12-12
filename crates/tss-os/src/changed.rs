//! When an open file last changed, on Windows: its contents (`LastWriteTime`,
//! what is shown as its modified time) and its contents or attributes
//! (`ChangeTime`, which putting the modified time back with `SetFileTime`
//! doesn't undo). Unix has both in a file's attributes, as `mtime` and
//! `ctime`; Windows only through an open file. What the Duplicates tab
//! checks a remembered hash against.

use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Storage::FileSystem::{FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx};

/// The open `file`'s modified and change times, in nanoseconds since 1970.
///
/// # Errors
///
/// If Windows won't say them.
pub fn times(file: &File) -> io::Result<(i128, i128)> {
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: `file`'s handle is open for the call; `info` is the struct
    // `FileBasicInfo` writes, and its size is the one given.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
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
        let file = File::open(&path).expect("open");
        let (modified, changed) = times(&file).expect("its times");
        let then = SystemTime::UNIX_EPOCH + Duration::from_nanos(u64::try_from(modified).expect("after 1970"));
        std::thread::sleep(Duration::from_millis(50));

        // Act
        std::fs::write(&path, b"other").expect("rewritten");
        crate::fs::set_modified(&path, then).expect("its time back");
        let (modified_after, changed_after) = times(&File::open(&path).expect("open")).expect("its times");

        // Assert
        assert_eq!(modified_after, modified);
        assert!(changed_after > changed, "{changed_after} after {changed}");
        let now = crate::time::unix_nanos(SystemTime::now());
        assert!(
            (now - modified).abs() < 60 * 1_000_000_000,
            "{modified} isn't about now, {now}"
        );
    }
}
