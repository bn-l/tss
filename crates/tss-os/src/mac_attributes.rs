//! What a Mac keeps of a file besides its bytes, owner, permissions, times
//! and extended attributes: its flags (`chflags`), its access control list,
//! its creation date and its resource fork, a second run of bytes. A clone
//! made to stand in for a copy carries its original's, and is given its
//! copy's instead (tss-duplicates' replace).

use std::ffi::CString;
use std::io;
use std::os::macos::fs::MetadataExt;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// The flags a user sets that say nothing of how a file is kept or whether
/// it may change: `nodump`, `opaque` and `hidden`. The rest are the
/// system's, as `compressed` is, or locks.
const KEPT: u32 = libc::UF_NODUMP | libc::UF_OPAQUE | libc::UF_HIDDEN;

/// The locks a user may set: `uchg` and `uappnd`.
const LOCKS: u32 = libc::UF_IMMUTABLE | libc::UF_APPEND;

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn flags_of(path: &Path) -> io::Result<u32> {
    Ok(std::fs::symlink_metadata(path)?.st_flags())
}

fn set_flags(path: &Path, flags: u32) -> io::Result<()> {
    let p = c_path(path)?;
    // SAFETY: `p` is a NUL-terminated path, valid for the call.
    match unsafe { libc::lchflags(p.as_ptr(), flags) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// The flags and locks a user set on the file at `path`.
///
/// # Errors
///
/// If they can't be read.
pub fn user_flags(path: &Path) -> io::Result<u32> {
    Ok(flags_of(path)? & (KEPT | LOCKS))
}

/// The access control list of the file at `path`, as the system writes it
/// out; empty if it has none.
///
/// # Errors
///
/// If it can't be read.
pub fn access_list(path: &Path) -> io::Result<Vec<u8>> {
    // From `<sys/acl.h>`, which libc leaves out.
    const ACL_TYPE_EXTENDED: libc::c_int = 0x100;
    unsafe extern "C" {
        fn acl_get_link_np(path: *const libc::c_char, kind: libc::c_int) -> *mut libc::c_void;
        fn acl_to_text(acl: *mut libc::c_void, len: *mut libc::ssize_t) -> *mut libc::c_char;
        fn acl_free(obj: *mut libc::c_void) -> libc::c_int;
    }
    let p = c_path(path)?;
    // SAFETY: `p` is a NUL-terminated path, valid for the call.
    let acl = unsafe { acl_get_link_np(p.as_ptr(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        // It has none, the file being there.
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::NotFound {
            flags_of(path).map(|_| Vec::new())
        } else {
            Err(e)
        };
    }
    // SAFETY: `acl` is a list the call above gave; a null length isn't
    // written to.
    let text = unsafe { acl_to_text(acl, std::ptr::null_mut()) };
    let out = if text.is_null() {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: `text` is a NUL-terminated string, freed after.
        Ok(unsafe { std::ffi::CStr::from_ptr(text) }.to_bytes().to_vec())
    };
    // SAFETY: both were given by the calls above, or null, and are freed
    // once.
    unsafe {
        if !text.is_null() {
            acl_free(text.cast());
        }
        acl_free(acl);
    }
    out
}

/// How long the resource fork of the file at `path` is; 0 if it has none.
/// A compressed file keeps its bytes there, which the system hides: none.
///
/// # Errors
///
/// If it can't be asked.
pub fn fork_len(path: &Path) -> io::Result<u64> {
    let p = c_path(path)?;
    // SAFETY: both strings are NUL-terminated; a null buffer asks only how
    // long the attribute is.
    let len = unsafe {
        libc::getxattr(
            p.as_ptr(),
            c"com.apple.ResourceFork".as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    match u64::try_from(len) {
        Ok(len) => Ok(len),
        Err(_) => match io::Error::last_os_error() {
            e if matches!(e.raw_os_error(), Some(libc::ENOATTR | libc::ENOTSUP | libc::EPERM)) => Ok(0),
            e => Err(e),
        },
    }
}

/// The path of the resource fork of the file at `path`, to read and write
/// it by, whole: asked for as an attribute, a buffer too small for it is
/// filled and nothing said.
pub fn fork_of(path: &Path) -> std::path::PathBuf {
    path.join("..namedfork/rsrc")
}

/// Takes `uchg` and `uappnd` off the file at `path`: a clone has them of a
/// locked original, and they keep it from being changed, renamed or
/// removed.
///
/// # Errors
///
/// If its flags can't be read or set.
pub fn unlock(path: &Path) -> io::Result<()> {
    let flags = flags_of(path)?;
    if flags & LOCKS == 0 {
        return Ok(());
    }
    set_flags(path, flags & !LOCKS)
}

/// Gives the file at `to` the access control list, creation date and
/// flags of the one at `from`, but for those of the system and the locks.
///
/// # Errors
///
/// If any can't be read or set.
pub fn take_on(from: &Path, to: &Path) -> io::Result<()> {
    let (f, t) = (c_path(from)?, c_path(to)?);
    // SAFETY: both paths are NUL-terminated and valid for the call, and a
    // null state is one copyfile takes.
    if unsafe { libc::copyfile(f.as_ptr(), t.as_ptr(), std::ptr::null_mut(), libc::COPYFILE_ACL) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let meta = std::fs::symlink_metadata(from)?;
    let mut list = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_CRTIME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut created = libc::timespec {
        tv_sec: meta.st_birthtime(),
        tv_nsec: meta.st_birthtime_nsec(),
    };
    // SAFETY: `list` asks for one attribute, the creation date, which
    // `created` holds, as big as it says; `t` is a NUL-terminated path.
    let set = unsafe {
        libc::setattrlist(
            t.as_ptr(),
            (&raw mut list).cast(),
            (&raw mut created).cast(),
            size_of::<libc::timespec>(),
            libc::FSOPT_NOFOLLOW,
        )
    };
    if set != 0 {
        return Err(io::Error::last_os_error());
    }
    let now = flags_of(to)?;
    let want = (now & !KEPT) | (meta.st_flags() & KEPT);
    if want != now {
        set_flags(to, want)?;
    }
    Ok(())
}
