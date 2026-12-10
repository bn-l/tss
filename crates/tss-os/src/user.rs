//! Current-user helpers: detecting root (`sudo`) and looking up root's home
//! directory in the OS user database instead of trusting `HOME`.

use std::path::PathBuf;

/// True when the process is running with effective UID 0 (Unix only).
pub fn is_root() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: `geteuid` takes no pointers and cannot fail.
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// The process's real user id (Unix only): whose per-volume Trash is
/// `.Trashes/<uid>` on macOS and `.Trash-<uid>` on Linux.
#[cfg(unix)]
pub fn uid() -> u32 {
    rustix::process::getuid().as_raw()
}

/// Home directory of UID `uid` from the OS user database (`getpwuid_r`).
#[cfg(unix)]
pub fn passwd_home(uid: u32) -> Option<PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;

    let mut pwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut buf = vec![0u8; 4096];
    loop {
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: `pwd` and `result` point to valid local storage, and `buf` is
        // writable for `buf.len()` bytes; `getpwuid_r` writes only into them.
        let rc = unsafe {
            libc::getpwuid_r(
                uid as libc::uid_t,
                pwd.as_mut_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                &raw mut result,
            )
        };
        if rc == libc::ERANGE && buf.len() < 1 << 20 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 || result.is_null() {
            return None;
        }
        // SAFETY: `rc == 0` and `result` is non-null, so `pwd` is initialized
        // and `pw_dir` points into `buf` (NUL-terminated) if non-null.
        let dir = unsafe { (*result).pw_dir };
        if dir.is_null() {
            return None;
        }
        // SAFETY: `dir` is a valid NUL-terminated C string living in `buf`.
        let bytes = unsafe { CStr::from_ptr(dir) }.to_bytes();
        if bytes.is_empty() {
            return None;
        }
        return Some(PathBuf::from(OsStr::from_bytes(bytes)));
    }
}

/// Root's home directory from the OS user database (`/var/root` on macOS,
/// `/root` on Linux).
pub fn root_home() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        passwd_home(0)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn root_home_resolves_from_passwd_database() {
        // Act
        let home = root_home();

        // Assert
        let home = home.expect("root user exists in passwd");
        assert!(home.is_absolute(), "{home:?}");
    }
}
