//! What deleting refuses, whatever is asked (plan, section 8.6): the top of
//! the disk, the home folder, the folder being scanned, system folders,
//! cloud-synced folders, credentials and tool configuration, and whatever
//! the config file's `protect` adds. The config file can add to the list,
//! never take from it.

use std::path::{Path, PathBuf};

/// The paths deleting refuses.
#[derive(Clone, Debug)]
pub struct Protect {
    /// Paths refused themselves, and why.
    exact: Vec<(PathBuf, &'static str)>,
    /// Paths refused with everything inside them, and why.
    within: Vec<(PathBuf, &'static str)>,
}

/// Folders of the system: the folder itself is refused.
const SYSTEM_FOLDERS: &[&str] = &[
    "/Applications",
    "/Library",
    "/Users",
    "/Volumes",
    "/home",
    "/opt",
    "/var",
    "/tmp",
    "/mnt",
    "/media",
    "/srv",
    "/root",
];

/// Folders of the system: the folder and everything in it are refused.
const SYSTEM_TREES: &[&str] = &[
    "/System",
    "/bin",
    "/sbin",
    "/usr/bin",
    "/usr/sbin",
    "/usr/lib",
    "/usr/libexec",
    "/usr/share",
    "/etc",
    "/private/etc",
    "/dev",
    "/proc",
    "/sys",
    "/boot",
    "/lib",
    "/lib64",
    "/run",
];

/// In the home folder: cloud-synced folders, credentials and tool
/// configuration, with everything in them.
const HOME_TREES: &[(&str, &str)] = &[
    ("Library/Mobile Documents", "it is synced to iCloud"),
    ("Library/CloudStorage", "it is synced to a cloud service"),
    ("Library/Keychains", "it holds passwords"),
    (".ssh", "it holds credentials"),
    (".gnupg", "it holds credentials"),
    (".aws", "it holds credentials"),
    (".azure", "it holds credentials"),
    (".kube", "it holds credentials"),
    (".password-store", "it holds credentials"),
    (".netrc", "it holds credentials"),
    (".config", "it holds tools' configuration"),
];

impl Protect {
    /// tss's own list, for a scan of `scan_root` by a user whose home
    /// folder is `home`, with `extra` paths from the config file, which are
    /// refused with everything in them.
    pub fn new(home: Option<&Path>, scan_root: &Path, extra: &[PathBuf]) -> Protect {
        let mut exact = vec![
            (PathBuf::from("/"), "it is the top of the disk"),
            (real(scan_root), "it is the folder being scanned"),
        ];
        exact.extend(
            SYSTEM_FOLDERS
                .iter()
                .map(|&p| (PathBuf::from(p), "it is a system folder")),
        );
        let mut within: Vec<(PathBuf, &'static str)> = SYSTEM_TREES
            .iter()
            .map(|&p| (PathBuf::from(p), "it is a system folder"))
            .collect();
        if let Some(home) = home {
            let home = real(home);
            within.extend(HOME_TREES.iter().map(|&(p, why)| (home.join(p), why)));
            exact.push((home, "it is your home folder"));
        }
        within.extend(extra.iter().map(|p| (real(p), "the config file protects it")));
        Protect { exact, within }
    }

    /// Why deleting `path` is refused, if it is.
    pub fn refuses(&self, path: &Path) -> Option<&'static str> {
        let path = real(path);
        self.exact
            .iter()
            .find(|(p, _)| *p == path)
            .or_else(|| self.within.iter().find(|(p, _)| path.starts_with(p)))
            .map(|&(_, why)| why)
    }
}

/// `path` with every folder above it resolved, but not itself: deleting a
/// link deletes the link, not what it leads to.
fn real(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    match (absolute.parent(), absolute.file_name()) {
        (Some(parent), Some(name)) => parent
            .canonicalize()
            .map_or_else(|_| absolute.clone(), |p| p.join(name)),
        _ => absolute,
    }
}
