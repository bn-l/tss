//! How much room is left on a volume: what the status bar shows beside the
//! scan (plan, section 8.1).

use std::path::Path;

/// Bytes available to this user on the volume holding `path`, as the system
/// counts them for its own file manager; none if it can't be asked. The
/// call can block for as long as the volume does (a network mount gone
/// quiet), so the interface makes it on a thread of its own.
pub fn free(path: &Path) -> Option<u64> {
    imp(path)
}

/// On macOS, what it tells any app is available for what the user does
/// (`volumeAvailableCapacityForImportantUsage`), as Finder, Disk Utility and
/// System Settings show: the blocks free this moment, and what macOS frees
/// itself the moment space is wanted. That is space a delete has given
/// back that APFS is still freeing, local snapshots, and purgeable caches.
/// The blocks free alone (`statvfs`) can be a sixth of it just after a big
/// delete.
#[cfg(target_os = "macos")]
fn imp(path: &Path) -> Option<u64> {
    use std::ptr::NonNull;

    use objc2_core_foundation::{
        CFNumber, CFRetained, CFType, CFURL, kCFURLVolumeAvailableCapacityForImportantUsageKey,
    };

    // A path that isn't there gives no volume to ask, rather than another's.
    std::fs::symlink_metadata(path).ok()?;
    let url = CFURL::from_file_path(path)?;
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: the key is CoreFoundation's own constant; `value` is ours to
    // fill with a retained object, which `from_raw` takes; a null error
    // pointer asks for no error.
    let asked = unsafe {
        url.resource_property_for_key(
            kCFURLVolumeAvailableCapacityForImportantUsageKey,
            (&raw mut value).cast(),
            std::ptr::null_mut(),
        )
    };
    let value = NonNull::new(value.cast_mut()).filter(|_| asked)?;
    // SAFETY: a value CFURLCopyResourcePropertyForKey gave, retained for us.
    let value = unsafe { CFRetained::from_raw(value) };
    let bytes = value.downcast::<CFNumber>().ok()?.as_i64()?;
    u64::try_from(bytes).ok()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn imp(path: &Path) -> Option<u64> {
    let v = rustix::fs::statvfs(path).ok()?;
    Some(v.f_bavail.saturating_mul(v.f_frsize))
}

#[cfg(windows)]
fn imp(path: &Path) -> Option<u64> {
    room(path).map(|(available, ..)| available)
}

/// Bytes in use on the volume holding `path`; none if it can't be asked.
#[cfg(windows)]
pub fn used(path: &Path) -> Option<u64> {
    room(path).map(|(_, all, free)| all.saturating_sub(free))
}

/// The bytes this user may still use on the volume holding `path`, all it
/// holds, and all it has free.
#[cfg(windows)]
fn room(path: &Path) -> Option<(u64, u64, u64)> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide = crate::windir::encode_path_wide(path);
    let (mut available, mut all, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: `wide` is a NUL-terminated path; the three are ours to fill.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &raw mut available, &raw mut all, &raw mut free) };
    (ok != 0).then_some((available, all, free))
}

#[cfg(not(any(unix, windows)))]
fn imp(_path: &Path) -> Option<u64> {
    None
}

/// Bytes in use on the volume holding `path`: told only where a scan's
/// total is asked for this way.
#[cfg(not(any(unix, windows)))]
pub fn used(_path: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_folder_past_the_longest_path_most_calls_take_says_how_much_room_its_volume_has() {
        // Arrange: folders 300 characters deep.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let deep = (0..6).fold(dir.path().canonicalize().expect("its path"), |p, _| {
            p.join("d".repeat(50))
        });
        std::fs::create_dir_all(&deep).expect("folders");
        let plain = deep.to_string_lossy().trim_start_matches(r"\\?\").to_owned();
        assert!(plain.len() > 260, "{}", plain.len());

        // Act
        let said = free(Path::new(&plain));

        // Assert
        assert!(said.is_some_and(|b| b > 0), "{said:?}");
        assert!(used(dir.path()).is_some_and(|b| b > 0));
    }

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

    /// What macOS tells any app is available on the volume holding `path`,
    /// read through Foundation from JavaScript: not through tss's code.
    #[cfg(target_os = "macos")]
    fn what_macos_says(path: &Path) -> u64 {
        let script = format!(
            "ObjC.import('Foundation'); \
             var u = $.NSURL.fileURLWithPath({path:?}); \
             var k = 'NSURLVolumeAvailableCapacityForImportantUsageKey'; \
             String(ObjC.deepUnwrap(u.resourceValuesForKeysError([k], null))[k])",
            path = path.to_str().expect("a path in Unicode")
        );
        let out = std::process::Command::new("osascript")
            .args(["-l", "JavaScript", "-e", &script])
            .output()
            .expect("osascript runs");
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)))
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn on_a_mac_the_room_left_is_what_macos_says_is_available_as_finder_and_disk_utility_count_it() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");

        // Act
        let said = free(dir.path()).expect("the volume says");
        let macos = what_macos_says(dir.path());

        // Assert: within a GiB, as other programs write meanwhile.
        assert!(said.abs_diff(macos) < 1 << 30, "tss says {said}, macOS {macos}");
    }
}
