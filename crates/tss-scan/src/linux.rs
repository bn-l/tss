//! The Linux backend (plan, section 4.3): `getdents64` lists a directory's
//! names and types into a buffer, then one `statx` per entry, relative to
//! the directory's handle, reads its sizes. The two are separate calls, so
//! the workers split a wide directory into blocks that several of them stat
//! at once (`worker.rs`).
//!
//! Directories open with `O_NOATIME`, so a scan doesn't write access times,
//! but the kernel allows that only to a file's owner: once refused on a
//! mount, it isn't tried there again. `statx` never triggers an automount,
//! and reports the mount each entry is on (`stx_mnt_id`, tracked separately
//! from the true `st_dev` so nested Btrfs subvolumes keep distinct devices).
//! A crossing into a pseudo file system such as `/proc` isn't entered, nor are
//! `/proc`, `/sys`, `/dev` and `/run` when the scan starts at `/` or when
//! reached through a followed symlink (`-L`).

use std::cell::RefCell;
use std::collections::HashSet;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock};

use linux_raw_sys::general as magic;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RawDir, Stat, Statx, StatxFlags};
use rustix::io::Errno;
use tracing::info;

use crate::{Backend, Child, EntryBatch, EntryFlags, EntryKind, RawEntry};

/// Bytes of directory entries one `getdents64` call may fill.
const BUFFER: usize = 32 << 10;

/// What each `statx` asks for.
const WANTED: StatxFlags = StatxFlags::TYPE
    .union(StatxFlags::MODE)
    .union(StatxFlags::NLINK)
    .union(StatxFlags::INO)
    .union(StatxFlags::SIZE)
    .union(StatxFlags::BLOCKS)
    .union(StatxFlags::MTIME)
    .union(StatxFlags::MNT_ID);

/// File systems with no files of their own, by `statfs` type: what the
/// kernel shows of itself.
const PSEUDO: &[u32] = &[
    magic::PROC_SUPER_MAGIC,
    magic::SYSFS_MAGIC,
    magic::DEVPTS_SUPER_MAGIC,
    magic::CGROUP_SUPER_MAGIC,
    magic::CGROUP2_SUPER_MAGIC,
    magic::DEBUGFS_MAGIC,
    magic::TRACEFS_MAGIC,
    magic::SECURITYFS_MAGIC,
    magic::BPF_FS_MAGIC,
    magic::PSTOREFS_MAGIC,
    magic::EFIVARFS_MAGIC,
    magic::BINFMTFS_MAGIC,
    magic::NSFS_MAGIC,
    magic::SELINUX_MAGIC,
];

/// Folders at the top of `/` that hold the running system's state, not
/// files: skipped when a scan starts at `/` or when followed via `-L`. `/dev`
/// and `/run` are memory file systems, which can't be told from a `/tmp` by
/// filesystem type alone.
const SYSTEM: &[&[u8]] = &[b"proc", b"sys", b"dev", b"run"];

thread_local! {
    /// Each worker thread's buffer for `getdents64`. A batch's entries are
    /// copied out before the call returns.
    static FILLED: RefCell<Vec<MaybeUninit<u8>>> = RefCell::new(vec![MaybeUninit::uninit(); BUFFER]);
}

/// The Linux backend.
#[derive(Debug, Default)]
pub struct Getdents {
    /// Devices where `O_NOATIME` was refused.
    refused: RwLock<HashSet<u64>>,
    /// Whether any has been, so that nobody waits for the lock until then.
    any_refused: AtomicBool,
    /// The root is on a spinning disk, so each block is stat'ed in inode
    /// order, which follows the disk's inode table instead of the hash
    /// order ext4 lists names in (plan, section 4.3).
    by_inode: AtomicBool,
    /// Each file's size on disk is what it alone holds.
    exclusive: bool,
}

impl Getdents {
    /// With `on`, each file's size on disk is what deleting it alone would
    /// free: its extents no other file or snapshot shares, which costs
    /// opening each file and asking for its extents (`--exclusive-size`,
    /// plan, section 5.5).
    #[must_use]
    pub fn exclusive_size(self, on: bool) -> Getdents {
        Getdents { exclusive: on, ..self }
    }
}

/// An open directory.
#[derive(Debug)]
pub struct Dir {
    fd: OwnedFd,
    /// The true `st_dev` (`makedev(major, minor)`) of this directory.
    device: u64,
    /// The kernel mount ID (`stx_mnt_id`, Linux 5.8+), kept separate from
    /// `device` so nested Btrfs subvolumes preserve distinct `st_dev`s while
    /// bind mounts still detect mount crossings.
    mnt_id: Option<u64>,
    /// It is `/`, and the scan's root.
    top: bool,
}

impl Backend for Getdents {
    type Dir = Dir;
    /// Nothing: `getdents64` reads on from the handle's own offset, which
    /// only the worker listing the directory moves.
    type Listing = ();

    fn open_root(&self, path: &Path) -> io::Result<(Dir, RawEntry)> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let fd = match crate::backend::open_dir(path, flags | OFlags::NOATIME) {
            Err(Errno::PERM) => crate::backend::open_dir(path, flags)?,
            opened => opened?,
        };
        let (entry, mnt_id, major, minor) = match rustix::fs::statx(&fd, "", AtFlags::EMPTY_PATH, WANTED) {
            Ok(st) => {
                let (e, mnt) = raw(&st);
                (e, mnt, st.stx_dev_major, st.stx_dev_minor)
            }
            Err(Errno::NOSYS) => {
                log_statx_fallback();
                let st = rustix::fs::fstat(&fd)?;
                let e = from_stat(&st);
                (e, None, rustix::fs::major(st.st_dev), rustix::fs::minor(st.st_dev))
            }
            Err(e) => return Err(e.into()),
        };
        self.by_inode.store(
            tss_os::disk::rotational_in(Path::new("/sys"), major, minor).unwrap_or(false),
            Ordering::Relaxed,
        );
        let top = std::fs::canonicalize(path).is_ok_and(|p| p == Path::new("/"));
        let dir = Dir {
            fd,
            device: entry.device,
            mnt_id,
            top,
        };
        Ok((dir, entry))
    }

    fn open_child(&self, parent: &Dir, child: Child<'_>) -> io::Result<Dir> {
        let Child { name, device, link } = child;
        let mut flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        if !link {
            flags |= OFlags::NOFOLLOW;
        }
        let open = |flags| crate::backend::uninterrupted(|| rustix::fs::openat(&parent.fd, name, flags, Mode::empty()));
        // Asked at every folder opened, on every thread: the lock is taken
        // only once some mount has refused.
        let refused = self.any_refused.load(Ordering::Acquire)
            && self
                .refused
                .read()
                .expect("no thread panics holding it")
                .contains(&device);
        let fd = if refused {
            open(flags)?
        } else {
            match open(flags | OFlags::NOATIME) {
                Err(Errno::PERM) => {
                    if self
                        .refused
                        .write()
                        .expect("no thread panics holding it")
                        .insert(device)
                    {
                        self.any_refused.store(true, Ordering::Release);
                        info!(
                            device,
                            "O_NOATIME refused on a mount not ours; opening without it there"
                        );
                    }
                    open(flags)?
                }
                opened => opened?,
            }
        };
        let mnt_id = if link || device != parent.device {
            match rustix::fs::statx(&fd, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID) {
                Ok(st) if StatxFlags::from_bits_retain(st.stx_mask).contains(StatxFlags::MNT_ID) => Some(st.stx_mnt_id),
                _ => parent.mnt_id,
            }
        } else {
            parent.mnt_id
        };
        Ok(Dir {
            fd,
            device,
            mnt_id,
            top: false,
        })
    }

    fn follow(&self, dir: &Dir, name: &[u8]) -> io::Result<RawEntry> {
        let (mut entry, mnt_id) = match rustix::fs::statx(&dir.fd, name, AtFlags::NO_AUTOMOUNT, WANTED) {
            Ok(st) => raw(&st),
            Err(Errno::NOSYS) => {
                log_statx_fallback();
                let st = rustix::fs::statat(&dir.fd, name, AtFlags::empty())?;
                (from_stat(&st), None)
            }
            Err(e) => return Err(e.into()),
        };
        if entry.kind == EntryKind::Dir {
            let crossed = match (dir.mnt_id, mnt_id) {
                (Some(a), Some(b)) => a != b,
                _ => entry.device != dir.device,
            };
            if crossed {
                entry.flags.insert(EntryFlags::MOUNT_POINT);
            }
            if pseudo_followed(dir, name) || is_system_dir(entry.device, entry.inode) {
                entry.flags.insert(EntryFlags::SYSTEM);
            }
        }
        Ok(entry)
    }

    fn list(&self, _dir: &Dir) -> io::Result<()> {
        Ok(())
    }

    /// Lists entries until `getdents64`'s buffer runs out, so the next batch
    /// starts at a fresh call and never has to seek back. Sizes are left to
    /// `stat_batch`.
    fn read_batch(&self, dir: &Dir, _listing: &mut (), out: &mut EntryBatch) -> io::Result<bool> {
        FILLED.with_borrow_mut(|buf| {
            let mut entries = RawDir::new(&dir.fd, buf);
            loop {
                match entries.next() {
                    None => return Ok(false),
                    Some(Err(e)) => return Err(e.into()),
                    Some(Ok(e)) => {
                        let name = e.file_name().to_bytes();
                        if name != b"." && name != b".." {
                            let entry = RawEntry {
                                kind: kind(e.file_type()),
                                inode: e.ino(),
                                ..RawEntry::default()
                            };
                            out.push(name, entry);
                        }
                    }
                }
                if entries.is_buffer_empty() {
                    return Ok(true);
                }
            }
        })
    }

    fn stat_batch(&self, dir: &Dir, batch: &mut EntryBatch) -> io::Result<()> {
        let wanted = |batch: &EntryBatch, i: usize| {
            let e = &batch.entries()[i];
            e.error == 0 && !e.flags.contains(EntryFlags::STATTED)
        };
        let read = |batch: &mut EntryBatch, i: usize| {
            let mut entry = stat(dir, batch.name(i), batch.entries()[i].kind);
            if self.exclusive && entry.kind == EntryKind::File && entry.allocated > 0 {
                entry.allocated = exclusive(dir, batch.name(i)).map_or(entry.allocated, |own| own.min(entry.allocated));
            }
            batch.entries_mut()[i] = entry;
        };
        if self.by_inode.load(Ordering::Relaxed) {
            let mut order: Vec<usize> = (0..batch.len()).filter(|&i| wanted(batch, i)).collect();
            order.sort_by_key(|&i| batch.entries()[i].inode);
            order.into_iter().for_each(|i| read(batch, i));
        } else {
            for i in 0..batch.len() {
                if wanted(batch, i) {
                    read(batch, i);
                }
            }
        }
        Ok(())
    }
}

/// Reads one entry of `dir`, which listing found to be of `kind`.
fn stat(dir: &Dir, name: &[u8], kind: EntryKind) -> RawEntry {
    let (mut entry, mnt_id) =
        match rustix::fs::statx(&dir.fd, name, AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT, WANTED) {
            Ok(st) => raw(&st),
            Err(Errno::NOSYS) => (stat_old(dir, name, kind), None),
            Err(e) => return RawEntry::failed(kind, &e.into()),
        };
    if entry.kind == EntryKind::Dir {
        let crossed = match (dir.mnt_id, mnt_id) {
            (Some(a), Some(b)) => a != b,
            _ => entry.device != dir.device,
        };
        if crossed {
            entry.flags.insert(EntryFlags::MOUNT_POINT);
            if pseudo(dir, name) {
                entry.flags.insert(EntryFlags::SYSTEM);
            }
        }
        if dir.top && SYSTEM.contains(&name) {
            entry.flags.insert(EntryFlags::SYSTEM);
        }
    }
    entry
}

/// The bytes of `name`, a file in `dir`, that nothing else shares; none if
/// it can't be opened or its file system doesn't map extents, said once.
fn exclusive(dir: &Dir, name: &[u8]) -> Option<u64> {
    static SAID: AtomicBool = AtomicBool::new(false);
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let own = rustix::fs::openat(&dir.fd, name, flags, Mode::empty())
        .map_err(io::Error::from)
        .and_then(|file| tss_os::extents::exclusive(file.as_fd()));
    match own {
        Ok(own) => Some(own),
        Err(e) => {
            if !SAID.swap(true, Ordering::Relaxed) {
                info!("a file's shared data can't be told, so it counts whole, as may others: {e}");
            }
            None
        }
    }
}

/// True when `name`, a mount point in `dir`, holds a pseudo file system.
fn pseudo(dir: &Dir, name: &[u8]) -> bool {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(&dir.fd, name, flags, Mode::empty())
        .and_then(rustix::fs::fstatfs)
        .is_ok_and(|fs| PSEUDO.contains(&(fs.f_type as u32)))
}

/// True when the followed symlink `name` in `dir` leads into a pseudo file
/// system.
fn pseudo_followed(dir: &Dir, name: &[u8]) -> bool {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    rustix::fs::openat(&dir.fd, name, flags, Mode::empty())
        .and_then(rustix::fs::fstatfs)
        .is_ok_and(|fs| PSEUDO.contains(&(fs.f_type as u32)))
}

/// True when `(device, inode)` is one of `/proc`, `/sys`, `/dev`, or `/run`,
/// so `-L` symlinks pointing to `/dev` or `/run` also honor
/// `--scan-exclude-kernfs`.
fn is_system_dir(device: u64, inode: u64) -> bool {
    use std::os::unix::fs::MetadataExt;
    static SYSTEM_IDS: OnceLock<Vec<(u64, u64)>> = OnceLock::new();
    let ids = SYSTEM_IDS.get_or_init(|| {
        ["/proc", "/sys", "/dev", "/run"]
            .into_iter()
            .filter_map(|p| std::fs::metadata(p).ok())
            .map(|m| (m.dev(), m.ino()))
            .collect()
    });
    ids.contains(&(device, inode))
}

fn log_statx_fallback() {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        info!("this kernel has no statx; reading entries with fstatat");
    }
}

/// `stat` for kernels before 4.11, which have no `statx`.
fn stat_old(dir: &Dir, name: &[u8], kind: EntryKind) -> RawEntry {
    log_statx_fallback();
    match rustix::fs::statat(&dir.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => from_stat(&st),
        Err(e) => RawEntry::failed(kind, &e.into()),
    }
}

#[allow(
    clippy::useless_conversion,
    reason = "st_nlink is a u32 on arm64 and a u64 on x86-64"
)]
fn from_stat(st: &Stat) -> RawEntry {
    RawEntry {
        kind: match FileType::from_raw_mode(st.st_mode) {
            FileType::RegularFile => EntryKind::File,
            FileType::Directory => EntryKind::Dir,
            FileType::Symlink => EntryKind::Symlink,
            _ => EntryKind::Other,
        },
        flags: EntryFlags::STATTED,
        error: 0,
        links: u32::try_from(st.st_nlink).unwrap_or(u32::MAX),
        mtime: st.st_mtime,
        allocated: u64::try_from(st.st_blocks).unwrap_or(0).saturating_mul(512),
        apparent: u64::try_from(st.st_size).unwrap_or(0),
        inode: st.st_ino,
        device: st.st_dev,
    }
}

fn raw(st: &Statx) -> (RawEntry, Option<u64>) {
    let kind = match FileType::from_raw_mode(st.stx_mode.into()) {
        FileType::RegularFile => EntryKind::File,
        FileType::Directory => EntryKind::Dir,
        FileType::Symlink => EntryKind::Symlink,
        _ => EntryKind::Other,
    };
    let device = rustix::fs::makedev(st.stx_dev_major, st.stx_dev_minor);
    let mnt_id = StatxFlags::from_bits_retain(st.stx_mask)
        .contains(StatxFlags::MNT_ID)
        .then_some(st.stx_mnt_id);
    let entry = RawEntry {
        kind,
        flags: EntryFlags::STATTED,
        error: 0,
        links: st.stx_nlink,
        mtime: st.stx_mtime.tv_sec,
        allocated: st.stx_blocks.saturating_mul(512),
        apparent: st.stx_size,
        inode: st.stx_ino,
        device,
    };
    (entry, mnt_id)
}

fn kind(t: FileType) -> EntryKind {
    match t {
        FileType::RegularFile => EntryKind::File,
        FileType::Directory => EntryKind::Dir,
        FileType::Symlink => EntryKind::Symlink,
        // Unknown types are settled by `statx`.
        _ => EntryKind::Other,
    }
}

#[cfg(test)]
mod tests;
