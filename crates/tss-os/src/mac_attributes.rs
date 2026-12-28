//! What a Mac keeps of a file besides its bytes, owner, permissions, times
//! and extended attributes: its flags (`chflags`), its access control list,
//! its creation date and its resource fork, a second run of bytes. A clone
//! made to stand in for a copy carries its original's, and is given its
//! copy's instead (tss-duplicates' replace).

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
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

/// The attribute a file's resource fork is read as.
const RESOURCE_FORK: &CStr = c"com.apple.ResourceFork";

/// How long the resource fork of the file at `path` is; 0 if it has none.
/// A compressed file keeps its bytes there, which the system hides: none.
///
/// # Errors
///
/// If it can't be asked, as one the user may not read can't.
pub fn fork_len(path: &Path) -> io::Result<u64> {
    let p = c_path(path)?;
    // SAFETY: both strings are NUL-terminated; a null buffer asks only how
    // long the attribute is.
    let len = unsafe {
        libc::getxattr(
            p.as_ptr(),
            RESOURCE_FORK.as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    fork_said(len, || Ok(std::fs::symlink_metadata(path)?.is_file()))
}

/// How long a resource fork is, by what `getxattr` returned, `len`. Asked of
/// anything but a file it says `EPERM`: that has none. Said of a file, the
/// fork is there or not, and may not be read.
fn fork_said(len: isize, is_file: impl FnOnce() -> io::Result<bool>) -> io::Result<u64> {
    if let Ok(len) = u64::try_from(len) {
        return Ok(len);
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        Some(libc::ENOATTR | libc::ENOTSUP) => Ok(0),
        Some(libc::EPERM) if !is_file()? => Ok(0),
        _ => Err(e),
    }
}

/// The resource fork of an open file, read from its start to its end as any
/// bytes are, a stretch at a time however long it is.
#[derive(Debug)]
pub struct Fork<'a> {
    file: &'a File,
    len: u64,
    at: u64,
}

impl<'a> Fork<'a> {
    /// Of `file`, open to be read: of no length if it has none.
    ///
    /// # Errors
    ///
    /// As [`fork_len`].
    pub fn of(file: &'a File) -> io::Result<Fork<'a>> {
        // SAFETY: the name is NUL-terminated and the file open; a null
        // buffer asks only how long the attribute is.
        let len = unsafe { libc::fgetxattr(file.as_raw_fd(), RESOURCE_FORK.as_ptr(), std::ptr::null_mut(), 0, 0, 0) };
        let len = fork_said(len, || Ok(file.metadata()?.is_file()))?;
        Ok(Fork { file, len, at: 0 })
    }

    /// How long it is, read or not.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Read for Fork<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let most = usize::try_from(self.len - self.at).map_or(buf.len(), |left| left.min(buf.len()));
        if most == 0 {
            return Ok(0);
        }
        // Where to read from is told in 32 bits.
        let at = u32::try_from(self.at).map_err(|_| io::Error::from(io::ErrorKind::FileTooLarge))?;
        // SAFETY: the name is NUL-terminated, the file open, and `buf` valid
        // for writes of the `most` bytes asked for.
        let got = unsafe {
            libc::fgetxattr(
                self.file.as_raw_fd(),
                RESOURCE_FORK.as_ptr(),
                buf.as_mut_ptr().cast(),
                most,
                at,
                0,
            )
        };
        match usize::try_from(got) {
            // Shorter than it was a moment ago: cut short as it was read.
            Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(got) => {
                let got = got.min(most);
                self.at += got as u64;
                Ok(got)
            }
            Err(_) => Err(io::Error::last_os_error()),
        }
    }
}

/// The path of the resource fork of the file at `path`, to write it by. It
/// follows a link at `path`: one that may be there is read by [`Fork`].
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
    let what = libc::COPYFILE_ACL | libc::COPYFILE_NOFOLLOW;
    // SAFETY: both paths are NUL-terminated and valid for the call, and a
    // null state is one copyfile takes.
    if unsafe { libc::copyfile(f.as_ptr(), t.as_ptr(), std::ptr::null_mut(), what) } < 0 {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of `bytes` at `name` in `dir`, with a resource fork of `fork`.
    fn forked(dir: &Path, name: &str, bytes: &[u8], fork: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("a file");
        if !fork.is_empty() {
            std::fs::write(fork_of(&path), fork).expect("a fork");
        }
        path
    }

    #[test]
    fn a_resource_fork_is_read_whole_through_its_open_file_whatever_the_buffer() {
        // Arrange: forks of none, a few, and more bytes than any buffer.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let long: Vec<u8> = (0..(5u32 << 20) + 123).map(|i| (i % 253) as u8).collect();
        for fork in [&b""[..], b"few", &long] {
            let path = forked(dir.path(), "file", b"bytes", fork);
            let file = File::open(&path).expect("open");
            for size in [7, 4096, 1 << 20, 16 << 20] {
                if size == 7 && fork.len() > 100 {
                    continue;
                }

                // Act
                let mut got = Vec::new();
                let read = Fork::of(&file).expect("asked");
                let len = read.len();
                io::copy(&mut io::BufReader::with_capacity(size, read), &mut got).expect("read");

                // Assert
                assert!(got == fork, "{} bytes, {size} at a time: {}", fork.len(), got.len());
                assert_eq!(len, fork.len() as u64);
                assert_eq!(fork_len(&path).expect("asked"), len);
            }
            std::fs::remove_file(&path).expect("gone");
        }
    }

    #[test]
    fn a_folder_a_link_and_a_compressed_file_have_no_fork_and_one_that_may_not_be_read_is_an_error() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = forked(dir.path(), "file", b"bytes", b"a fork");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).expect("a link");
        let (plain, compressed) = (dir.path().join("plain"), dir.path().join("compressed"));
        std::fs::write(&plain, vec![b'a'; 1 << 20]).expect("a file");
        let packed = std::process::Command::new("ditto")
            .arg("--hfsCompression")
            .args([&plain, &compressed])
            .status()
            .expect("ditto runs");
        assert!(packed.success());

        // Act and assert
        assert_eq!(fork_len(dir.path()).expect("a folder"), 0);
        assert_eq!(fork_len(&link).expect("a link, not what it leads to"), 0);
        assert_eq!(fork_len(&compressed).expect("compressed"), 0);
        assert_eq!(fork_len(&path).expect("a file"), 6);
        // Root reads anything.
        if crate::user::uid() != 0 {
            let unread = <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o000);
            std::fs::set_permissions(&path, unread).expect("its mode");
            assert!(fork_len(&path).is_err(), "may not be read, so not said to be none");
        }
    }
}
