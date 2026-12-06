//! The Linux backend (plan, section 4.3): `getdents64` lists a directory's
//! names and types into a buffer, then one `statx` per entry, relative to
//! the directory's handle, reads its sizes. The two are separate calls, so
//! the workers split a wide directory into blocks that several of them stat
//! at once (`worker.rs`).
//!
//! Directories open with `O_NOATIME`, so a scan doesn't write access times,
//! but the kernel allows that only to a file's owner: once refused on a
//! mount, it isn't tried there again. `statx` never triggers an automount,
//! and reports the mount each entry is on, so mount crossings cost nothing
//! to find. A crossing into a pseudo file system such as `/proc` isn't
//! entered, nor are `/proc`, `/sys`, `/dev` and `/run` when the scan starts
//! at `/` (section 4.6).

use std::cell::RefCell;
use std::collections::HashSet;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

use linux_raw_sys::general as magic;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RawDir, Statx, StatxFlags};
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
/// files: skipped when a scan starts at `/`. `/dev` and `/run` are memory
/// file systems, which can't be told from a `/tmp` by type.
const SYSTEM: &[&[u8]] = &[b"proc", b"sys", b"dev", b"run"];

thread_local! {
    /// Each worker thread's buffer for `getdents64`. A batch's entries are
    /// copied out before the call returns.
    static FILLED: RefCell<Vec<MaybeUninit<u8>>> = RefCell::new(vec![MaybeUninit::uninit(); BUFFER]);
}

/// The Linux backend.
#[derive(Debug, Default)]
pub struct Getdents {
    /// Mounts where `O_NOATIME` was refused.
    refused: RwLock<HashSet<u64>>,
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
    /// The mount it is on, to see its entries cross into another.
    device: u64,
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
        let fd = match rustix::fs::open(path, flags | OFlags::NOATIME, Mode::empty()) {
            Err(Errno::PERM) => rustix::fs::open(path, flags, Mode::empty())?,
            opened => opened?,
        };
        let st = rustix::fs::statx(&fd, "", AtFlags::EMPTY_PATH, WANTED)?;
        let entry = raw(&st);
        self.by_inode.store(
            rotational(Path::new("/sys"), st.stx_dev_major, st.stx_dev_minor),
            Ordering::Relaxed,
        );
        let top = std::fs::canonicalize(path).is_ok_and(|p| p == Path::new("/"));
        let dir = Dir {
            fd,
            device: entry.device,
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
        let refused = self
            .refused
            .read()
            .expect("no thread panics holding it")
            .contains(&device);
        let fd = if refused {
            rustix::fs::openat(&parent.fd, name, flags, Mode::empty())?
        } else {
            match rustix::fs::openat(&parent.fd, name, flags | OFlags::NOATIME, Mode::empty()) {
                Err(Errno::PERM) => {
                    if self
                        .refused
                        .write()
                        .expect("no thread panics holding it")
                        .insert(device)
                    {
                        info!(
                            mount = device,
                            "O_NOATIME refused on a mount not ours; opening without it there"
                        );
                    }
                    rustix::fs::openat(&parent.fd, name, flags, Mode::empty())?
                }
                opened => opened?,
            }
        };
        Ok(Dir { fd, device, top: false })
    }

    fn follow(&self, dir: &Dir, name: &[u8]) -> io::Result<RawEntry> {
        Ok(raw(&rustix::fs::statx(&dir.fd, name, AtFlags::NO_AUTOMOUNT, WANTED)?))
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
        let mut order: Vec<usize> = (0..batch.len())
            .filter(|&i| {
                let e = &batch.entries()[i];
                e.error == 0 && !e.flags.contains(EntryFlags::STATTED)
            })
            .collect();
        if self.by_inode.load(Ordering::Relaxed) {
            order.sort_by_key(|&i| batch.entries()[i].inode);
        }
        for i in order {
            let mut entry = stat(dir, batch.name(i), batch.entries()[i].kind);
            if self.exclusive && entry.kind == EntryKind::File && entry.allocated > 0 {
                entry.allocated = exclusive(dir, batch.name(i)).map_or(entry.allocated, |own| own.min(entry.allocated));
            }
            batch.entries_mut()[i] = entry;
        }
        Ok(())
    }
}

/// Reads one entry of `dir`, which listing found to be of `kind`.
fn stat(dir: &Dir, name: &[u8], kind: EntryKind) -> RawEntry {
    let mut entry = match rustix::fs::statx(&dir.fd, name, AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT, WANTED) {
        Ok(st) => raw(&st),
        Err(Errno::NOSYS) => stat_old(dir, name, kind),
        Err(e) => return RawEntry::failed(kind, &e.into()),
    };
    if entry.kind == EntryKind::Dir {
        if entry.device != dir.device {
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
        .and_then(|file| tss_sys::extents::exclusive(file.as_fd()));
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

/// `stat` for kernels before 4.11, which have no `statx`.
#[allow(
    clippy::useless_conversion,
    reason = "st_nlink is a u32 on arm64 and a u64 on x86-64"
)]
fn stat_old(dir: &Dir, name: &[u8], kind: EntryKind) -> RawEntry {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        info!("this kernel has no statx; reading entries with fstatat");
    }
    match rustix::fs::statat(&dir.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => RawEntry {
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
        },
        Err(e) => RawEntry::failed(kind, &e.into()),
    }
}

fn raw(st: &Statx) -> RawEntry {
    let kind = match FileType::from_raw_mode(st.stx_mode.into()) {
        FileType::RegularFile => EntryKind::File,
        FileType::Directory => EntryKind::Dir,
        FileType::Symlink => EntryKind::Symlink,
        _ => EntryKind::Other,
    };
    // The mount id, from Linux 5.8; before it, the device. Every entry of
    // one scan gets the same one, since the kernel decides.
    let device = if StatxFlags::from_bits_retain(st.stx_mask).contains(StatxFlags::MNT_ID) {
        st.stx_mnt_id
    } else {
        rustix::fs::makedev(st.stx_dev_major, st.stx_dev_minor)
    };
    RawEntry {
        kind,
        flags: EntryFlags::STATTED,
        error: 0,
        links: st.stx_nlink,
        mtime: st.stx_mtime.tv_sec,
        allocated: st.stx_blocks.saturating_mul(512),
        apparent: st.stx_size,
        inode: st.stx_ino,
        device,
    }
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

/// True when the block device `major:minor` spins, read from the sysfs
/// tree at `sys`. The kernel's rotational flag is trusted only for real
/// disks: a paravirtual disk (virtio, Xen, Hyper-V) reports the
/// hypervisor's default, which is "spinning" for Docker's on a Mac's SSD.
/// A loop device spins if the disk holding its image does, and a mapped or
/// RAID device if any disk beneath it does. A partition's queue is its
/// disk's.
fn rotational(sys: &Path, major: u32, minor: u32) -> bool {
    spins_below(sys, major, minor, 0)
}

fn spins_below(sys: &Path, major: u32, minor: u32, depth: u32) -> bool {
    // Stacks of devices go a few deep; a loop is a broken sysfs.
    if depth > 8 {
        return false;
    }
    let Ok(mut dev) = std::fs::canonicalize(sys.join(format!("dev/block/{major}:{minor}"))) else {
        return false;
    };
    if dev.join("partition").exists() {
        dev.pop();
    }
    let shown = dev.to_string_lossy();
    if ["/virtio", "/xen", "/vmbus"].iter().any(|v| shown.contains(v)) {
        return false;
    }
    if let Ok(image) = std::fs::read_to_string(dev.join("loop/backing_file")) {
        return rustix::fs::statx(rustix::fs::CWD, image.trim(), AtFlags::empty(), StatxFlags::empty())
            .is_ok_and(|st| spins_below(sys, st.stx_dev_major, st.stx_dev_minor, depth + 1));
    }
    let beneath: Vec<(u32, u32)> = std::fs::read_dir(dev.join("slaves"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|s| {
            let number = std::fs::read_to_string(s.path().join("dev")).ok()?;
            let (major, minor) = number.trim().split_once(':')?;
            Some((major.parse().ok()?, minor.parse().ok()?))
        })
        .collect();
    if !beneath.is_empty() {
        return beneath.iter().any(|&(m, n)| spins_below(sys, m, n, depth + 1));
    }
    std::fs::read_to_string(dev.join("queue/rotational")).is_ok_and(|s| s.trim() == "1")
}

/// True when `path` is on a spinning disk, where one thread reads fastest
/// (plan, section 4.5).
pub(crate) fn spins(path: &Path) -> bool {
    rustix::fs::statx(rustix::fs::CWD, path, AtFlags::empty(), StatxFlags::empty())
        .is_ok_and(|st| rotational(Path::new("/sys"), st.stx_dev_major, st.stx_dev_minor))
}

#[cfg(test)]
mod tests;
