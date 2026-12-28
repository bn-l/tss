//! Who may still write to a file. A program with a file open goes on
//! writing to that file whatever is put at its path since, so a file it may
//! write to is never replaced (tss-duplicates' replace).
//!
//! - macOS lists, for each process, the files it has open and those it has
//!   mapped, whose descriptors may be closed since. One look at every
//!   process answers for any number of files, so threads asking at once
//!   share it. Another user's processes aren't seen, unless tss is root.
//! - Linux is asked of each file: a read lease is refused while anyone at
//!   all has it open for writing, or mapped so.
//! - Windows refuses to rename over a file open for writing itself.

use std::path::Path;
use std::time::Instant;

use crate::identity::FileIdentity;

/// Whether [`held`] may answer from a look it took before, so that one a
/// moment old can be asked to look again: where each call looks, asking
/// twice only doubles the work.
pub const REMEMBERS: bool = cfg!(target_os = "macos");

/// Whether each of `files`, a path and the file it was last seen to be, is
/// held by a program that may write to it, as looked at after `since`.
pub fn held(files: &[(&Path, FileIdentity)], since: Instant) -> Vec<bool> {
    #[cfg(target_os = "macos")]
    {
        let held = mac::looked_after(since);
        files.iter().map(|(_, id)| held.contains(id)).collect()
    }
    #[cfg(target_os = "linux")]
    {
        let _ = since;
        // Looked for at most once, for all the files a lease can't tell of.
        let writing = std::cell::OnceCell::new();
        files
            .iter()
            .map(|(path, id)| {
                linux::held(path).unwrap_or_else(|| writing.get_or_init(linux::open_for_writing).contains(id))
            })
            .collect()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = since;
        vec![false; files.len()]
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Instant;

    use libc::{c_int, proc_fdinfo, vnode_info, vnode_info_path};

    use crate::identity::FileIdentity;

    /// `struct proc_fileinfo`, from `<sys/proc_info.h>`.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FileInfo {
        open_flags: u32,
        status: u32,
        offset: libc::off_t,
        kind: i32,
        guard_flags: u32,
    }

    /// `struct vnode_fdinfo`: how a descriptor is open, and on what.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct VnodeFdInfo {
        open: FileInfo,
        vnode: vnode_info,
    }

    /// `struct proc_regioninfo`: a stretch of a process's memory.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RegionInfo {
        protection: u32,
        max_protection: u32,
        inheritance: u32,
        flags: u32,
        offset: u64,
        /// From `pri_behavior` to `pri_depth`: how it is shared and paged.
        rest: [u32; 14],
        address: u64,
        size: u64,
    }

    /// `struct proc_regionwithpathinfo`: a stretch, and the file mapped.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MappedInfo {
        region: RegionInfo,
        file: vnode_info_path,
    }

    /// `PROC_PIDFDVNODEINFO`.
    const FD_VNODE: c_int = 1;
    /// `PROC_PIDREGIONPATHINFO2`, in the kernel's own header: the next
    /// stretch at or after an address that maps a file, passing over the
    /// hundreds a process has that don't, which took ten times as long. A
    /// system without it gives nothing, and descriptors alone are looked at.
    const NEXT_MAPPED: c_int = 22;
    /// `FWRITE`, in `fi_openflags`.
    const OPEN_TO_WRITE: u32 = 2;

    type Held = Arc<HashSet<FileIdentity>>;

    /// The last look, and when it began.
    static LAST: Mutex<Option<(Instant, Held)>> = Mutex::new(None);

    /// The files held as a look begun after `since` found them: another
    /// thread's, if one was, else a new one, which those waiting share.
    pub fn looked_after(since: Instant) -> Held {
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, held)) = &*last
            && *at > since
        {
            return Arc::clone(held);
        }
        let began = Instant::now();
        let held = Arc::new(look());
        *last = Some((began, Arc::clone(&held)));
        held
    }

    fn identity(v: &vnode_info) -> FileIdentity {
        FileIdentity {
            device: u64::from(v.vi_stat.vst_dev),
            inode: u128::from(v.vi_stat.vst_ino),
        }
    }

    /// Every file some process this user may ask about has open for
    /// writing, or mapped so that it may write to it. One mapped to be
    /// changed in memory alone, as a running program's own file is, counts
    /// too: the two can't be told apart for certain.
    fn look() -> HashSet<FileIdentity> {
        let mut held = HashSet::new();
        for pid in crate::processes::pids() {
            for fd in descriptors(pid) {
                if fd.proc_fdtype != libc::PROX_FDTYPE_VNODE as u32 {
                    continue;
                }
                let mut info = std::mem::MaybeUninit::<VnodeFdInfo>::uninit();
                let size = size_of::<VnodeFdInfo>() as c_int;
                // SAFETY: `info` is valid for writes of `size` bytes.
                let got = unsafe { libc::proc_pidfdinfo(pid, fd.proc_fd, FD_VNODE, info.as_mut_ptr().cast(), size) };
                if got != size {
                    continue;
                }
                // SAFETY: the call filled all `size` bytes, plain integers.
                let info = unsafe { info.assume_init() };
                if info.open.open_flags & OPEN_TO_WRITE != 0 {
                    held.insert(identity(&info.vnode));
                }
            }
            let mut at = 0u64;
            while let Some(m) = mapped_from(pid, at) {
                if m.region.protection & libc::VM_PROT_WRITE as u32 != 0 && m.file.vip_vi.vi_stat.vst_ino != 0 {
                    held.insert(identity(&m.file.vip_vi));
                }
                let next = m.region.address.saturating_add(m.region.size);
                if next <= at {
                    break;
                }
                at = next;
            }
        }
        held
    }

    /// Process `pid`'s open descriptors; none if it can't be asked.
    fn descriptors(pid: c_int) -> Vec<proc_fdinfo> {
        // SAFETY: a null buffer asks only how much there is.
        let need = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        let Some(need) = usize::try_from(need).ok().filter(|&n| n > 0) else {
            return Vec::new();
        };
        // Room for a few more, opened since it was asked; filled whole, there
        // may be more still, so it is asked again with twice the room.
        let mut count = need / size_of::<proc_fdinfo>() + 16;
        loop {
            let mut fds: Vec<proc_fdinfo> = Vec::with_capacity(count);
            let bytes = c_int::try_from(count * size_of::<proc_fdinfo>()).unwrap_or(c_int::MAX);
            // SAFETY: `fds` has room for `bytes` bytes.
            let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), bytes) };
            let got = usize::try_from(got).unwrap_or(0) / size_of::<proc_fdinfo>();
            if got >= count && count < MOST_DESCRIPTORS {
                count *= 2;
                continue;
            }
            // SAFETY: the call wrote that many whole entries, plain integers.
            unsafe { fds.set_len(got.min(count)) };
            return fds;
        }
    }

    /// Far more descriptors than any process may have open.
    const MOST_DESCRIPTORS: usize = 1 << 24;

    /// The first file process `pid` has mapped at or after `address`.
    fn mapped_from(pid: c_int, address: u64) -> Option<MappedInfo> {
        let mut info = std::mem::MaybeUninit::<MappedInfo>::uninit();
        let size = size_of::<MappedInfo>() as c_int;
        // SAFETY: `info` is valid for writes of `size` bytes.
        let got = unsafe { libc::proc_pidinfo(pid, NEXT_MAPPED, address, info.as_mut_ptr().cast(), size) };
        // SAFETY: the call filled all `size` bytes, plain integers.
        (got == size).then(|| unsafe { info.assume_init() })
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashSet;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::path::Path;

    use linux_raw_sys::general::F_SETSIG;

    use crate::identity::FileIdentity;

    /// The files this user's own programs have open for writing, as each
    /// says of itself: what can be told of a file no lease can be taken on.
    /// Those of others aren't seen, unless tss is root.
    pub fn open_for_writing() -> HashSet<FileIdentity> {
        let entries = |p: &Path| std::fs::read_dir(p).into_iter().flatten().flatten();
        let mut writing = HashSet::new();
        for process in entries(Path::new("/proc")) {
            if !process
                .file_name()
                .to_string_lossy()
                .bytes()
                .all(|b| b.is_ascii_digit())
            {
                continue;
            }
            for fd in entries(&process.path().join("fd")) {
                // "flags:" then how it was opened, in octal.
                let says = std::fs::read_to_string(process.path().join("fdinfo").join(fd.file_name()));
                let flags = says.ok().and_then(|s| {
                    let flags = s.lines().find_map(|l| l.strip_prefix("flags:"))?;
                    libc::c_int::from_str_radix(flags.trim(), 8).ok()
                });
                if flags.is_none_or(|f| f & libc::O_ACCMODE == libc::O_RDONLY) {
                    continue;
                }
                if let Some(id) = std::fs::metadata(fd.path())
                    .ok()
                    .and_then(|m| crate::identity::from_metadata(&m))
                {
                    writing.insert(id);
                }
            }
        }
        writing
    }

    /// Whether anyone has the file at `path` open or mapped to write to it.
    /// Asked by taking a read lease and giving it straight back. None if it
    /// can't be told so: the file is another user's, or its disk, or this
    /// system, has no leases.
    pub fn held(path: &Path) -> Option<bool> {
        let Ok(file) = crate::fs::open_read_nofollow_nonblock(path) else {
            return Some(false);
        };
        let fd = file.as_raw_fd();
        // SAFETY: `fd` is open for all three calls. Someone opening the file
        // while it is leased has the holder signalled: SIGURG, which a
        // process ignores, not SIGIO, which ends it.
        let leased = unsafe {
            libc::fcntl(fd, F_SETSIG as libc::c_int, libc::SIGURG) == 0
                && libc::fcntl(fd, libc::F_SETLEASE, libc::F_RDLCK) == 0
        };
        if leased {
            // SAFETY: as above.
            unsafe { libc::fcntl(fd, libc::F_SETLEASE, libc::F_UNLCK) };
            return Some(false);
        }
        (io::Error::last_os_error().raw_os_error() == Some(libc::EAGAIN)).then_some(true)
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use std::fs::{File, OpenOptions};
    use std::os::fd::AsRawFd;

    use super::*;

    const LEN: usize = 65_536;

    /// `file` mapped, read and written, shared or not.
    fn map(file: &File, shared: bool) -> *mut libc::c_void {
        let flags = if shared { libc::MAP_SHARED } else { libc::MAP_PRIVATE };
        // SAFETY: a new map of an open file at least `LEN` long.
        let at = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                LEN,
                libc::PROT_READ | libc::PROT_WRITE,
                flags,
                file.as_raw_fd(),
                0,
            )
        };
        assert_ne!(at, libc::MAP_FAILED);
        at
    }

    #[test]
    fn a_file_is_held_while_open_for_writing_or_mapped_so_its_descriptor_closed_and_not_while_only_read() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = dir.path().join("file");
        std::fs::write(&path, vec![1u8; LEN]).expect("a file");
        let id = crate::identity::from_path_nofollow(&path).expect("its identity");
        let held = || super::held(&[(&path, id)], Instant::now())[0];

        // Act & Assert: held by nothing, a reader, a writer, then a map.
        assert!(!held(), "by nothing");
        let reader = File::open(&path).expect("open");
        assert!(!held(), "by a reader");
        drop(reader);
        let writer = OpenOptions::new().read(true).write(true).open(&path).expect("open");
        assert!(held(), "by a writer");
        let at = map(&writer, true);
        drop(writer);
        assert!(held(), "by a map, its descriptor closed");
        // SAFETY: the map made above, not used again.
        unsafe { libc::munmap(at, LEN) };
        assert!(!held(), "by nothing any more");
    }

    /// What tells of a file no lease can be taken on, as one of another
    /// user's.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_files_open_for_writing_are_told_apart_from_those_only_read() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let paths = ["read", "written", "appended", "closed"].map(|n| dir.path().join(n));
        for p in &paths {
            std::fs::write(p, b"bytes").expect("a file");
        }
        let ids = paths
            .each_ref()
            .map(|p| crate::identity::from_path_nofollow(p).expect("its identity"));
        let _read = File::open(&paths[0]).expect("open");
        let _written = OpenOptions::new().read(true).write(true).open(&paths[1]).expect("open");
        let _appended = OpenOptions::new().append(true).open(&paths[2]).expect("open");

        // Act
        let writing = linux::open_for_writing();

        // Assert
        assert_eq!(ids.map(|id| writing.contains(&id)), [false, true, true, false]);
    }
}
