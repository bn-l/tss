//! The programs running: what a cleanup rule's guard asks before a cache
//! in use is suggested (PLAN_responsive-interface.md, 8.6).

use std::collections::HashSet;
use std::io;
use std::process::Child;

/// Tells `child` its terminal is closing (SIGHUP): a shell passes that on to
/// what runs in it, and ends. Only Unix has it; elsewhere, nothing is told.
///
/// # Errors
///
/// If it can't be told, as when it has ended.
pub fn hang_up(child: &Child) -> io::Result<()> {
    #[cfg(unix)]
    rustix::process::kill_process(rustix::process::Pid::from_child(child), rustix::process::Signal::HUP)?;
    #[cfg(not(unix))]
    let _ = child;
    Ok(())
}

/// The ids of the processes running now; none if the system won't say.
#[cfg(target_os = "macos")]
pub(crate) fn pids() -> Vec<libc::c_int> {
    // SAFETY: a null buffer asks only how many there are.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let mut pids = vec![0 as libc::c_int; usize::try_from(n).map_or(0, |n| n + 64)];
    let bytes = libc::c_int::try_from(pids.len() * size_of::<libc::c_int>()).unwrap_or(libc::c_int::MAX);
    // SAFETY: `pids` is valid for writes of `bytes` bytes.
    let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(usize::try_from(got).unwrap_or(0));
    pids
}

/// The names of the programs running now, as the system lists them; none
/// where it can't be asked.
pub fn running() -> HashSet<String> {
    #[cfg(target_os = "macos")]
    {
        pids()
            .into_iter()
            .filter_map(|pid| {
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
        // Each by the name its process keeps, cut to 15 bytes, and by the
        // last name of the program it was started as, whole:
        // qemu-system-x86_64 keeps only qemu-system-x86.
        dir.flatten()
            .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
            .flat_map(|e| {
                let kept = std::fs::read_to_string(e.path().join("comm")).ok();
                let started = std::fs::read(e.path().join("cmdline")).ok().and_then(|line| {
                    let first = line.split(|&b| b == 0).next()?;
                    let name = first.rsplit(|&b| b == b'/').next()?;
                    (!name.is_empty()).then(|| String::from_utf8_lossy(name).into_owned())
                });
                [kept.map(|c| c.trim_end().to_owned()), started]
            })
            .flatten()
            .collect()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        HashSet::new()
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_of_a_name_longer_than_linux_keeps_is_found_by_its_whole_name() {
        // Arrange: a shell, which runs under any name, started under one of
        // 26 bytes, as qemu-system-x86_64 has 18, waiting to be told more.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let long = dir.path().join("a-program-with-a-long-name");
        std::os::unix::fs::symlink("/bin/sh", &long).expect("a link");
        let mut child = std::process::Command::new(&long)
            .args(["-c", "read more"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("it starts");

        // Act: once it has started as itself.
        let start = std::time::Instant::now();
        let mut running = super::running();
        while !running.contains("a-program-with-a-long-name") && start.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            running = super::running();
        }
        let _ = child.kill();
        let _ = child.wait();

        // Assert
        assert!(running.contains("a-program-with-a-long-name"), "{running:?}");
    }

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
