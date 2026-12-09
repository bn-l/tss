//! How much room is left on a volume: what the status bar shows beside the
//! scan (plan, section 8.1).

use std::path::Path;

/// Bytes free to this user on the volume holding `path`; none if it can't
/// be asked. The call can block for as long as the volume does (a network
/// mount gone quiet), so the interface makes it on a thread of its own.
pub fn free(path: &Path) -> Option<u64> {
    imp(path)
}

#[cfg(unix)]
fn imp(path: &Path) -> Option<u64> {
    let v = rustix::fs::statvfs(path).ok()?;
    Some(v.f_bavail.saturating_mul(v.f_frsize))
}

#[cfg(windows)]
fn imp(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0u64;
    // SAFETY: `wide` is a NUL-terminated path; `available` is ours to fill;
    // the two totals not wanted may be null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &raw mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(available)
}

#[cfg(not(any(unix, windows)))]
fn imp(_path: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_volume_says_how_much_room_it_has_and_a_path_that_isnt_there_says_nothing() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");

        // Act
        let here = free(dir.path());
        let nowhere = free(&dir.path().join("not there"));

        // Assert
        assert!(here.is_some_and(|b| b > 0), "{here:?}");
        assert_eq!(nowhere, None);
    }
}
