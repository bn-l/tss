//! Open directory handles (plan, section 4.5). Every directory being listed,
//! or with subdirectories still to open, holds a handle. The soft limit on
//! open files is raised to the hard one when tss starts, and a scan keeps
//! about half of it for directories, leaving the rest for everything else
//! tss opens. A worker at the cap leaves its directory for later, so a scan
//! short of handles slows down instead of reporting folders it could have
//! read as unreadable. The cap gives way only when every worker is waiting
//! at it, since then none would ever free a handle (`worker.rs`).

/// Raises the soft limit on open files as far as the hard one allows.
/// Returns the soft limit now in effect; `None` means there is none.
#[cfg(unix)]
pub fn raise_open_file_limit() -> Option<u64> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    /// macOS refuses a soft limit above this when the hard one is
    /// unlimited (`OPEN_MAX`, `<sys/syslimits.h>`).
    #[cfg(target_os = "macos")]
    const OPEN_MAX: u64 = 10_240;
    let now = getrlimit(Resource::Nofile);
    if now.current == now.maximum {
        return now.current;
    }
    let raised = setrlimit(
        Resource::Nofile,
        Rlimit {
            current: now.maximum,
            ..now
        },
    );
    #[cfg(target_os = "macos")]
    if raised.is_err() && now.maximum.is_none() && now.current.is_some_and(|c| c < OPEN_MAX) {
        let _ = setrlimit(
            Resource::Nofile,
            Rlimit {
                current: Some(OPEN_MAX),
                ..now
            },
        );
    }
    let _ = raised;
    getrlimit(Resource::Nofile).current
}

/// Windows has no such limit.
#[cfg(not(unix))]
pub fn raise_open_file_limit() -> Option<u64> {
    None
}

/// The soft limit on open files now in effect; `None` means there is none.
pub fn open_file_limit() -> Option<u64> {
    #[cfg(unix)]
    return rustix::process::getrlimit(rustix::process::Resource::Nofile).current;
    #[cfg(not(unix))]
    None
}

/// The most directory handles one scan keeps open: half the soft limit.
pub(crate) fn cap() -> usize {
    open_file_limit().map_or(usize::MAX, |n| usize::try_from(n / 2).unwrap_or(usize::MAX))
}
