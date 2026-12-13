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

/// Buses only a virtual machine has, as they show in a device's sysfs
/// path, in lower case: virtio's (`virtio2`), Xen's, and Hyper-V's, whose
/// ACPI name is `VMBUS:00` on older kernels and `MSFT1000:00` on newer.
const VIRTUAL_BUSES: &[&str] = &["/virtio", "/xen", "/vmbus", "/msft1000"];

/// How a hypervisor's emulated disk names itself, in its SCSI model, in
/// lower case: Hyper-V's and VMware's `Virtual Disk`, QEMU's and
/// VirtualBox's on an emulated SATA bus.
const VIRTUAL_MODELS: &[&str] = &["virtual disk", "qemu harddisk", "vbox harddisk"];

/// What the sysfs tree at `sys` says of block device `major:minor`: `Some(true)`
/// if rotational, `Some(false)` if non-rotational or virtual, `None` if unknown.
///
/// The kernel's rotational flag is trusted only for real disks: a virtual
/// disk, on a virtual machine's bus or named as a hypervisor names its
/// disks, reports the hypervisor's default, which is "spinning" for
/// Docker's on a Mac's SSD and Azure's. A loop device spins if the disk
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
    let shown = dev.to_string_lossy().to_ascii_lowercase();
    if VIRTUAL_BUSES.iter().any(|v| shown.contains(v)) {
        return Some(false);
    }
    let model = std::fs::read_to_string(dev.join("device/model")).unwrap_or_default();
    if VIRTUAL_MODELS.iter().any(|m| model.trim().eq_ignore_ascii_case(m)) {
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

    /// A made-up sysfs tree: each device a folder under `devices/` with its
    /// queue's rotational flag, and `dev/block/MAJOR:MINOR` linking to it, as
    /// the kernel lays them out.
    struct Sysfs(tempfile::TempDir);

    impl Sysfs {
        fn new() -> Sysfs {
            let sys = Sysfs(tempfile::tempdir().expect("temporary folder"));
            std::fs::create_dir_all(sys.0.path().join("dev/block")).expect("dev/block");
            sys
        }

        /// A disk at `path` under `devices/`, numbered `number`, and whether
        /// its queue says it spins.
        fn disk(&self, path: &str, number: &str, spins: bool) {
            let dir = self.0.path().join("devices").join(path);
            std::fs::create_dir_all(dir.join("queue")).expect("queue");
            std::fs::write(dir.join("queue/rotational"), if spins { "1\n" } else { "0\n" }).expect("flag");
            std::fs::write(dir.join("dev"), format!("{number}\n")).expect("dev");
            symlink(&dir, self.0.path().join("dev/block").join(number)).expect("link");
        }

        /// What the disk at `path` says it is, padded with spaces as SCSI
        /// pads them.
        fn named(&self, path: &str, vendor: &str, model: &str) {
            let dir = self.0.path().join("devices").join(path).join("device");
            std::fs::create_dir_all(&dir).expect("device");
            std::fs::write(dir.join("vendor"), format!("{vendor:<8}\n")).expect("vendor");
            std::fs::write(dir.join("model"), format!("{model:<16}\n")).expect("model");
        }

        /// A partition of the disk at `disk`, numbered `number`.
        fn partition(&self, disk: &str, name: &str, number: &str) {
            let dir = self.0.path().join("devices").join(disk).join(name);
            std::fs::create_dir_all(&dir).expect("partition");
            std::fs::write(dir.join("partition"), "1\n").expect("partition");
            std::fs::write(dir.join("dev"), format!("{number}\n")).expect("dev");
            symlink(&dir, self.0.path().join("dev/block").join(number)).expect("link");
        }

        /// Puts the device at `beneath` under the one at `above`.
        fn stack(&self, above: &str, beneath: &str) {
            let dir = self.0.path().join("devices").join(above).join("slaves");
            std::fs::create_dir_all(&dir).expect("slaves");
            let name = Path::new(beneath).file_name().expect("a name");
            symlink(self.0.path().join("devices").join(beneath), dir.join(name)).expect("link");
        }

        fn spins(&self, major: u32, minor: u32) -> bool {
            rotational_in(self.0.path(), major, minor).unwrap_or(false)
        }
    }

    #[test]
    fn only_real_disks_that_say_they_spin_count_as_spinning() {
        // Arrange: a virtual machine's disk claiming to spin, as Docker's
        // does; a SATA disk that spins, seen through its partition; an NVMe
        // disk; and a mapped device on the SATA disk.
        let sys = Sysfs::new();
        sys.disk("pci0000:00/virtio2/block/vda", "254:0", true);
        sys.partition("pci0000:00/virtio2/block/vda", "vda1", "254:1");
        sys.disk("pci0000:00/ata1/host0/block/sda", "8:0", true);
        sys.named("pci0000:00/ata1/host0/block/sda", "ATA", "ST4000DM004-2U91");
        sys.partition("pci0000:00/ata1/host0/block/sda", "sda1", "8:1");
        sys.disk("pci0000:00/nvme/nvme0/block/nvme0n1", "259:0", false);
        sys.disk("virtual/block/dm-0", "253:0", false);
        sys.stack("virtual/block/dm-0", "pci0000:00/ata1/host0/block/sda/sda1");

        // Act and assert
        assert!(!sys.spins(254, 1), "a virtio disk's flag isn't trusted");
        assert!(sys.spins(8, 1), "a partition of a spinning disk spins");
        assert!(!sys.spins(259, 0), "NVMe doesn't spin");
        assert!(sys.spins(253, 0), "a mapped device on a spinning disk spins");
        assert!(!sys.spins(7, 7), "a device sysfs doesn't know doesn't spin");
    }

    #[test]
    fn a_disk_on_hyper_v_s_bus_isnt_taken_to_spin_whatever_its_flag_says_or_the_bus_is_called() {
        // Arrange: Azure's SCSI disk as GitHub's Linux runners lay it out
        // (13 Dec), claiming to spin, seen through its partition: on older
        // kernels Hyper-V's bus is `VMBUS:00`, on newer `MSFT1000:00`.
        let sys = Sysfs::new();
        let older = "LNXSYSTM:00/LNXSYBUS:00/ACPI0004:00/VMBUS:00/f8b3781b-1e82-4818-a1c3-63d806ec15bb/host0/target0:0:0/0:0:0:0/block/sda";
        let newer = "LNXSYSTM:00/LNXSYBUS:00/ACPI0004:00/MSFT1000:00/f8b3781a-1e82-4818-a1c3-63d806ec15bb/host0/target0:0:0/0:0:0:0/block/sdb";
        sys.disk(older, "8:0", true);
        sys.partition(older, "sda1", "8:1");
        sys.disk(newer, "8:16", true);
        sys.partition(newer, "sdb1", "8:17");

        // Act and assert
        assert!(!sys.spins(8, 1), "Hyper-V's bus as VMBUS:00");
        assert!(!sys.spins(8, 17), "Hyper-V's bus as MSFT1000:00");
    }

    #[test]
    fn a_disk_that_names_itself_virtual_isnt_taken_to_spin_on_any_bus() {
        // Arrange: disks emulated as SATA or SCSI, so on an ordinary bus,
        // each claiming to spin and named as its hypervisor names it:
        // Hyper-V's, VMware's, QEMU's and VirtualBox's.
        let sys = Sysfs::new();
        for (i, (vendor, model)) in [
            ("Msft", "Virtual Disk"),
            ("VMware", "Virtual disk"),
            ("ATA", "QEMU HARDDISK"),
            ("ATA", "VBOX HARDDISK"),
        ]
        .into_iter()
        .enumerate()
        {
            let disk = format!("pci0000:00/0000:00:1f.2/ata{i}/host{i}/target{i}:0:0/{i}:0:0:0/block/sd{i}");
            sys.disk(&disk, &format!("8:{}", 16 * i), true);
            sys.named(&disk, vendor, model);
        }

        // Act
        let spinning: Vec<bool> = (0..4).map(|i| sys.spins(8, 16 * i)).collect();

        // Assert
        assert_eq!(spinning, [false; 4], "Hyper-V, VMware, QEMU, VirtualBox");
    }
}
