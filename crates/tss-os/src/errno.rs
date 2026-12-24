//! The names of the OS's error codes, such as `EACCES`, which the errors
//! overlay groups unreadable folders under (plan, section 8.3).

/// The code of a call that took too long: given to a folder whose call
/// never returned, which the scan gave up on (plan, section 4.6).
#[cfg(unix)]
pub const TIMED_OUT: i32 = libc::ETIMEDOUT;

/// `ERROR_TIMEOUT`.
#[cfg(not(unix))]
pub const TIMED_OUT: i32 = 1460;

/// Permission denied: used when an imported export marks a folder unreadable
/// without recording a specific OS error code.
#[cfg(unix)]
pub const ACCESS: i32 = libc::EACCES;

/// `ERROR_ACCESS_DENIED`.
#[cfg(not(unix))]
pub const ACCESS: i32 = 5;

/// Whether `e` says the file system can't do what was asked at all. macOS
/// says so by a code of its own, `ENOTSUP`, which Rust gives no kind.
pub fn unsupported(e: &std::io::Error) -> bool {
    #[cfg(unix)]
    if e.raw_os_error() == Some(libc::ENOTSUP) {
        return true;
    }
    e.kind() == std::io::ErrorKind::Unsupported
}

/// The identifier of error code `code`, if it is one tss knows.
#[cfg(unix)]
pub fn name(code: i32) -> Option<&'static str> {
    Some(match code {
        libc::EPERM => "EPERM",
        libc::ENOENT => "ENOENT",
        libc::EIO => "EIO",
        libc::ENXIO => "ENXIO",
        libc::EBADF => "EBADF",
        libc::ENOMEM => "ENOMEM",
        libc::EACCES => "EACCES",
        libc::EBUSY => "EBUSY",
        libc::ENODEV => "ENODEV",
        libc::ENOTDIR => "ENOTDIR",
        libc::EINVAL => "EINVAL",
        libc::ENFILE => "ENFILE",
        libc::EMFILE => "EMFILE",
        libc::ELOOP => "ELOOP",
        libc::ENAMETOOLONG => "ENAMETOOLONG",
        libc::EOVERFLOW => "EOVERFLOW",
        libc::ESTALE => "ESTALE",
        libc::ETIMEDOUT => "ETIMEDOUT",
        libc::EHOSTDOWN => "EHOSTDOWN",
        libc::EHOSTUNREACH => "EHOSTUNREACH",
        libc::ENOTCONN => "ENOTCONN",
        libc::EDEADLK => "EDEADLK",
        _ => return None,
    })
}

#[cfg(not(unix))]
pub fn name(_code: i32) -> Option<&'static str> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn the_codes_a_scan_meets_are_named() {
        // Act, assert
        assert_eq!(super::name(libc::EACCES), Some("EACCES"));
        assert_eq!(super::name(libc::EPERM), Some("EPERM"));
        assert_eq!(super::name(-1), None);
    }
}
