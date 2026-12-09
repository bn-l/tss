//! The programs running: what a cleanup rule's guard asks before a cache
//! in use is suggested (PLAN_responsive-interface.md, 8.6).

use std::collections::HashSet;

/// The names of the programs running now, as the system lists them; none
/// where it can't be asked.
pub fn running() -> HashSet<String> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: a null buffer asks only how many there are.
        let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        let Ok(n) = usize::try_from(n) else {
            return HashSet::new();
        };
        let mut pids = vec![0 as libc::c_int; n + 64];
        let bytes = libc::c_int::try_from(pids.len() * size_of::<libc::c_int>()).unwrap_or(libc::c_int::MAX);
        // SAFETY: `pids` is valid for writes of `bytes` bytes.
        let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        pids.truncate(usize::try_from(got).unwrap_or(0));
        pids.iter()
            .filter_map(|&pid| {
                let mut name = [0u8; 256];
                // SAFETY: `name` is valid for writes of its length.
                let len = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
                let len = usize::try_from(len).ok().filter(|&l| l > 0)?;
                Some(String::from_utf8_lossy(&name[..len]).into_owned())
            })
            .collect()
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return HashSet::new();
        };
        dir.flatten()
            .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
            .filter_map(|e| std::fs::read_to_string(e.path().join("comm")).ok())
            .map(|c| c.trim_end().to_owned())
            .collect()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        HashSet::new()
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    #[test]
    fn the_test_itself_is_among_the_programs_running() {
        // Arrange
        let me = std::env::current_exe().expect("this test's program");
        let name = me.file_name().expect("a name").to_string_lossy().into_owned();

        // Act
        let running = super::running();

        // Assert: names are cut short, to 15 bytes on Linux.
        assert!(
            running.iter().any(|r| name.starts_with(r.as_str()) && !r.is_empty()),
            "{name} in {} programs",
            running.len()
        );
    }
}
