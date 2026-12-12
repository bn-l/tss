//! Moving a file by name on Windows, never over another. The standard
//! library's rename there opens the file and renames it through its handle,
//! so two threads moving one file at once can both be told it moved: the
//! second only renames it to where the first put it. Moving by name, as
//! `MoveFileExW` does, finds it gone instead.

use std::io;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

/// Moves `from` to `to` on the same volume, failing if `to` exists or
/// `from` is gone.
///
/// # Errors
///
/// If either is so, or Windows refuses the move.
pub fn without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (
        crate::windir::encode_path_wide(from),
        crate::windir::encode_path_wide(to),
    );
    // SAFETY: both are NUL-terminated wide strings that outlive the call;
    // flags 0 asks for neither replacing nor copying across volumes.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
