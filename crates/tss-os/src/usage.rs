//! What the process uses of the machine, as the OS counts it: its memory,
//! its CPU time, and what it has read from disk (plan, section 5.6). The
//! status bar shows the memory, and the log records all of it, with what
//! tss was doing, so a peak can be traced to its cause.
//!
//! On macOS the memory that counts is the physical footprint, which is what
//! Activity Monitor shows: what the process has in RAM of its own, with
//! what the OS compressed or swapped out of it. Resident memory leaves out
//! what was compressed, so under memory pressure it reads far lower.

use std::time::Duration;

/// The process's use of the machine, at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Bytes in RAM now.
    pub resident: u64,
    /// Bytes the OS charges the process for: the physical footprint on
    /// macOS, resident memory and swap on Linux, private bytes on Windows.
    pub footprint: u64,
    /// The most `footprint` has been since the process started: Linux
    /// gives resident memory's peak.
    pub peak: u64,
    /// CPU time, user and system, every thread's, since it started.
    pub cpu: Duration,
    /// Of `cpu`, the time the kernel spent on the process's calls: high
    /// when the OS, not tss, does the work, as in opening many files.
    pub system: Duration,
    /// Bytes read from the disk itself, not from the OS's cache, where the
    /// OS counts them (macOS and Linux).
    pub disk_read: Option<u64>,
}

/// How long the calling thread has run on a processor, which waiting for
/// one, on a busy machine, doesn't add to; none where it isn't asked for.
pub fn thread_cpu() -> Option<Duration> {
    #[cfg(unix)]
    return rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime)
        .try_into()
        .ok();
    #[cfg(not(unix))]
    None
}

/// The process's use of the machine now; none where the OS won't say.
pub fn now() -> Option<Usage> {
    imp()
}

/// CPU time, user and system, and system alone, from `getrusage`.
#[cfg(unix)]
fn cpu() -> (Duration, Duration) {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: `usage` has room for the `rusage` the call fills; the process
    // asked about is this one.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
        return (Duration::ZERO, Duration::ZERO);
    }
    // SAFETY: the call succeeded, so it filled the whole struct.
    let usage = unsafe { usage.assume_init() };
    let time = |t: libc::timeval| {
        Duration::from_secs(u64::try_from(t.tv_sec).unwrap_or(0))
            + Duration::from_micros(u64::try_from(t.tv_usec).unwrap_or(0))
    };
    let system = time(usage.ru_stime);
    (time(usage.ru_utime) + system, system)
}

#[cfg(target_os = "macos")]
fn imp() -> Option<Usage> {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v4>::uninit();
    // SAFETY: `info` has room for the `rusage_info_v4` this flavour writes;
    // the process asked about is this one.
    let ok = unsafe {
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V4,
            info.as_mut_ptr().cast::<libc::rusage_info_t>(),
        )
    };
    if ok != 0 {
        return None;
    }
    // SAFETY: the call succeeded, so it filled the whole struct.
    let info = unsafe { info.assume_init() };
    let (cpu, system) = cpu();
    Some(Usage {
        resident: info.ri_resident_size,
        footprint: info.ri_phys_footprint,
        peak: info.ri_lifetime_max_phys_footprint,
        cpu,
        system,
        disk_read: Some(info.ri_diskio_bytesread),
    })
}

#[cfg(target_os = "linux")]
fn imp() -> Option<Usage> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kib = |key: &str| -> Option<u64> {
        let line = status.lines().find(|l| l.starts_with(key))?;
        Some(
            line[key.len()..]
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse::<u64>()
                .ok()?
                * 1024,
        )
    };
    let resident = kib("VmRSS:")?;
    // Reads from the disk itself; a container may keep this file from us.
    let disk_read = std::fs::read_to_string("/proc/self/io").ok().and_then(|io| {
        io.lines()
            .find_map(|l| l.strip_prefix("read_bytes:"))
            .and_then(|n| n.trim().parse().ok())
    });
    let (cpu, system) = cpu();
    Some(Usage {
        resident,
        footprint: resident + kib("VmSwap:").unwrap_or(0),
        peak: kib("VmHWM:").unwrap_or(resident),
        cpu,
        system,
        disk_read,
    })
}

#[cfg(windows)]
fn imp() -> Option<Usage> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = u32::try_from(size_of::<PROCESS_MEMORY_COUNTERS>()).ok()?;
    // SAFETY: `counters` is the struct the call fills, its size given; the
    // process is this one, whose pseudo-handle needs no closing.
    if unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &raw mut counters, size) } == 0 {
        return None;
    }
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: each pointer is to a FILETIME of ours the call fills; the
    // process is this one.
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), created, exited, kernel, user) };
    // FILETIMEs count 100 ns.
    let ticks = |t: &FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    let time = |n: u64| Duration::from_nanos(n.saturating_mul(100));
    let (cpu, system) = if ok == 0 {
        (Duration::ZERO, Duration::ZERO)
    } else {
        (time(ticks(kernel) + ticks(user)), time(ticks(kernel)))
    };
    Some(Usage {
        resident: counters.WorkingSetSize as u64,
        footprint: counters.PagefileUsage as u64,
        peak: counters.PeakPagefileUsage as u64,
        cpu,
        system,
        disk_read: None,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn imp() -> Option<Usage> {
    None
}

/// The most memory `child` ever had resident, its peak working set, which
/// Windows keeps after the process ends while its handle is open, as
/// `child`'s is until dropped: for timing another program, as
/// `scripts/bench.sh` does where hyperfine can't measure memory.
#[cfg(windows)]
pub fn peak_resident_of(child: &std::process::Child) -> Option<u64> {
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};

    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = u32::try_from(size_of::<PROCESS_MEMORY_COUNTERS>()).ok()?;
    // SAFETY: `counters` is the struct the call fills, its size given; the
    // handle is the child's, open with full access while `child` lives.
    if unsafe { GetProcessMemoryInfo(child.as_raw_handle(), &raw mut counters, size) } == 0 {
        return None;
    }
    Some(counters.PeakWorkingSetSize as u64)
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    /// Set for the run of [`a_child_holding_64_mib`] that holds it.
    const HOLD: &str = "TSS_TEST_HOLD_64_MIB";

    #[test]
    fn a_child_holding_64_mib() {
        // Only as the child of the test below: 64 MiB written, so every
        // page of it is resident, then let go.
        if std::env::var_os(HOLD).is_some() {
            let held = vec![1u8; 64 << 20];
            assert_eq!(held.iter().map(|&b| u64::from(b)).sum::<u64>(), 64 << 20);
        }
    }

    #[test]
    fn a_child_s_peak_memory_is_read_once_it_has_exited_and_counts_what_it_held() {
        // Arrange: this test binary run again for the test above alone,
        // once holding 64 MiB and once not.
        let run = |hold: bool| {
            let mut child = std::process::Command::new(std::env::current_exe().expect("this test binary"));
            child
                .args([
                    "--exact",
                    "usage::windows_tests::a_child_holding_64_mib",
                    "--test-threads=1",
                ])
                .stdout(std::process::Stdio::null());
            if hold {
                child.env(HOLD, "1");
            }
            let mut child = child.spawn().expect("the child starts");

            // Act
            assert!(child.wait().expect("it ends").success());
            peak_resident_of(&child).expect("Windows says")
        };
        let (holding, not) = (run(true), run(false));

        // Assert
        assert!(holding >= 64 << 20, "{holding} bytes at most");
        assert!(holding - not >= 48 << 20, "{holding} holding, {not} not");
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn memory_grows_by_about_what_is_written_and_the_peak_and_cpu_time_follow() {
        // Arrange
        let before = now().expect("the OS says");

        // Act: 64 MiB taken and written, so every page of it is resident;
        // and some CPU time spent.
        let held = vec![1u8; 64 << 20];
        let sum: u64 = held.iter().map(|&b| u64::from(b)).sum();
        let after = now().expect("the OS says");

        // Assert
        assert_eq!(sum, 64 << 20);
        for (what, was, is) in [
            ("resident", before.resident, after.resident),
            ("footprint", before.footprint, after.footprint),
        ] {
            let grew = is.saturating_sub(was);
            assert!(grew >= 48 << 20, "{what} grew {grew} bytes");
        }
        assert!(after.peak >= after.footprint.min(after.resident), "{after:?}");
        assert!(after.cpu > before.cpu, "{before:?} then {after:?}");
    }

    #[test]
    fn time_in_the_kernel_is_counted_apart_and_within_the_whole() {
        // Arrange
        let before = now().expect("the OS says");

        // Act: calls into the kernel and little else.
        let dir = std::env::temp_dir();
        for _ in 0..20_000 {
            let _ = std::fs::symlink_metadata(&dir);
        }
        let after = now().expect("the OS says");

        // Assert
        assert!(after.system > before.system, "{before:?} then {after:?}");
        assert!(after.system <= after.cpu, "{after:?}");
    }
}
