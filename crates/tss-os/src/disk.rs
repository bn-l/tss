//! Detecting whether a path lies on a spinning disk (Linux sysfs), shared
//! between the scanner and the duplicate finder.

#![forbid(unsafe_code)]

use std::path::Path;

/// True when `path` lies on a spinning (rotational) disk, where sequential
/// single-threaded I/O is faster than parallel random seeks.
pub fn is_rotational(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{AtFlags, StatxFlags};
        rustix::fs::statx(rustix::fs::CWD, path, AtFlags::empty(), StatxFlags::empty())
            .is_ok_and(|st| rotational_in(Path::new("/sys"), st.stx_dev_major, st.stx_dev_minor).unwrap_or(false))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }
}

/// Disk names that are virtual or non-mechanical: what their sysfs rotational
/// flag says isn't trusted (loop is handled separately via `loop/backing_file`
/// when available).
const VIRTUAL_PREFIXES: &[&str] = &["vd", "xvd", "nbd", "rbd", "zram"];

/// What the sysfs tree at `sys` says of block device `major:minor`: `Some(true)`
/// if rotational, `Some(false)` if non-rotational or virtual, `None` if unknown.
///
/// The kernel's rotational flag is trusted only for real disks: a paravirtual
/// disk (virtio, Xen, Hyper-V) reports the hypervisor's default, which is
/// "spinning" for Docker's on a Mac's SSD. A loop device spins if the disk
/// holding its image does (on Linux), and a mapped or RAID device if any disk
/// beneath it does. A partition's queue is its disk's.
pub fn rotational_in(sys: &Path, major: u32, minor: u32) -> Option<bool> {
    spins_below(sys, major, minor, 0)
}

fn spins_below(sys: &Path, major: u32, minor: u32, depth: u32) -> Option<bool> {
    if depth > 8 {
        return Some(false);
    }
    let mut dev = std::fs::canonicalize(sys.join(format!("dev/block/{major}:{minor}"))).ok()?;
    if dev.join("partition").exists()
        || (!dev.join("queue/rotational").exists() && dev.parent().is_some_and(|p| p.join("queue/rotational").exists()))
    {
        dev.pop();
    }
    // In any case: Hyper-V's bus shows as `VMBUS:00` (Azure, GitHub's
    // runners), virtio's as `virtio2`.
    let shown = dev.to_string_lossy().to_ascii_lowercase();
    if ["/virtio", "/xen", "/vmbus"].iter().any(|v| shown.contains(v)) {
        return Some(false);
    }
    let name = dev.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    if VIRTUAL_PREFIXES.iter().any(|p| name.starts_with(p)) {
        return Some(false);
    }
    if let Ok(image) = std::fs::read_to_string(dev.join("loop/backing_file")) {
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{AtFlags, StatxFlags};
            return rustix::fs::statx(rustix::fs::CWD, image.trim(), AtFlags::empty(), StatxFlags::empty())
                .ok()
                .and_then(|st| spins_below(sys, st.stx_dev_major, st.stx_dev_minor, depth + 1));
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = image;
            return Some(false);
        }
    }
    if name.starts_with("loop") {
        return Some(false);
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
        return Some(
            beneath
                .iter()
                .any(|&(m, n)| spins_below(sys, m, n, depth + 1).unwrap_or(false)),
        );
    }
    let rotational = std::fs::read_to_string(dev.join("queue/rotational")).ok()?;
    Some(rotational.trim() == "1")
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_disk_on_hyper_v_s_bus_isnt_taken_to_spin_whatever_its_flag_says() {
        // Arrange: Azure's disk as its kernel lays it out (GitHub's Linux
        // runners): on Hyper-V's bus, `VMBUS:00` in capitals, its queue
        // claiming to spin, seen through its partition.
        let sys = tempfile::tempdir().expect("a temporary folder");
        let disk = sys.path().join(
            "devices/LNXSYSTM:00/LNXSYBUS:00/ACPI0004:00/VMBUS:00/f8b3781b-1e82-4818-a1c3-63d806ec15bb/host0/target0:0:0/0:0:0:0/block/sda",
        );
        std::fs::create_dir_all(disk.join("queue")).expect("its queue");
        std::fs::write(disk.join("queue/rotational"), "1\n").expect("its flag");
        std::fs::create_dir_all(disk.join("sda1")).expect("its partition");
        std::fs::write(disk.join("sda1/partition"), "1\n").expect("a partition");
        std::fs::create_dir_all(sys.path().join("dev/block")).expect("dev/block");
        symlink(disk.join("sda1"), sys.path().join("dev/block/8:1")).expect("its number");

        // Act
        let spins = rotational_in(sys.path(), 8, 1);

        // Assert
        assert_eq!(spins, Some(false));
    }
}
