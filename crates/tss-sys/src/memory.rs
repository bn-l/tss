//! The process's resident memory, as the OS counts it (plan, section 5.6):
//! what the status bar shows beside the tree's own count.

/// Bytes of this process resident in memory now; none where the OS won't
/// say.
pub fn resident() -> Option<u64> {
    imp()
}

#[cfg(target_os = "macos")]
fn imp() -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = libc::c_int::try_from(size_of::<libc::proc_taskinfo>()).ok()?;
    // SAFETY: `info` has room for the `proc_taskinfo` this flavour writes,
    // its size given; the process asked about is this one.
    let n = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    // SAFETY: the call wrote the whole struct when it returned its size.
    (n == size).then(|| unsafe { info.assume_init() }.pti_resident_size)
}

#[cfg(target_os = "linux")]
fn imp() -> Option<u64> {
    // Pages: the program's size, then those resident.
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * rustix::param::page_size() as u64)
}

#[cfg(windows)]
fn imp() -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = u32::try_from(size_of::<PROCESS_MEMORY_COUNTERS>()).ok()?;
    // SAFETY: `counters` is the struct the call fills, its size given; the
    // process is this one, whose pseudo-handle needs no closing.
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &raw mut counters, size) };
    (ok != 0).then_some(counters.WorkingSetSize as u64)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn imp() -> Option<u64> {
    None
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn resident_memory_grows_by_about_what_is_written() {
        // Arrange
        let before = resident().expect("the OS says");

        // Act: 64 MiB taken and written, so every page of it is resident.
        let held = vec![1u8; 64 << 20];
        let after = resident().expect("the OS says");

        // Assert
        assert!(held.iter().all(|&b| b == 1));
        let grew = after.saturating_sub(before);
        assert!(grew >= 48 << 20, "grew {grew} bytes");
    }
}
