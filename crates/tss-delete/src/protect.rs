//! What deleting refuses, whatever is asked (plan, section 8.6): the top of
//! the disk, the home folder, the folder being scanned, system folders,
//! cloud-synced folders, credentials and tool configuration, and whatever
//! the config file's `protect` adds. The config file can add to the list,
//! never take from it.

use std::fs;
use std::path::{Component, Path, PathBuf};

use tss_strings::STRINGS;

/// The paths deleting refuses.
#[derive(Clone, Debug)]
pub struct Protect {
    /// Paths refused themselves, and why.
    exact: Vec<(PathBuf, &'static str)>,
    /// Paths refused with everything inside them, and why.
    within: Vec<(PathBuf, &'static str)>,
}

/// Folders of the system: the folder itself is refused.
#[cfg(not(windows))]
const SYSTEM_FOLDERS: &[&str] = &[
    "/Applications",
    "/Library",
    "/Users",
    "/Volumes",
    "/home",
    "/opt",
    "/var",
    "/private/var",
    "/tmp",
    "/private/tmp",
    "/mnt",
    "/media",
    "/srv",
    "/root",
];

/// Folders of the system: the folder and everything in it are refused.
#[cfg(not(windows))]
const SYSTEM_TREES: &[&str] = &[
    "/System",
    "/bin",
    "/sbin",
    "/usr/bin",
    "/usr/sbin",
    "/usr/lib",
    "/usr/lib64",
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
#[cfg(not(windows))]
static HOME_TREES: &[(&str, &str)] = &[
    ("Library/Mobile Documents", STRINGS.protected.icloud),
    ("Library/CloudStorage", STRINGS.protected.cloud),
    ("Library/Keychains", STRINGS.protected.passwords),
    (".ssh", STRINGS.protected.credentials),
    (".gnupg", STRINGS.protected.credentials),
    (".aws", STRINGS.protected.credentials),
    (".azure", STRINGS.protected.credentials),
    (".kube", STRINGS.protected.credentials),
    (".password-store", STRINGS.protected.credentials),
    (".netrc", STRINGS.protected.credentials),
    (".docker", STRINGS.protected.credentials),
    (".npmrc", STRINGS.protected.credentials),
    (".pypirc", STRINGS.protected.credentials),
    (".cargo/credentials.toml", STRINGS.protected.credentials),
    (".config", STRINGS.protected.tools_config),
    (".cargo/bin", STRINGS.protected.programs),
    (".local/bin", STRINGS.protected.programs),
    ("Dropbox", STRINGS.protected.cloud),
];

#[cfg(windows)]
static HOME_TREES: &[(&str, &str)] = &[
    ("AppData", STRINGS.protected.app_data),
    ("OneDrive", STRINGS.protected.cloud),
    (".ssh", STRINGS.protected.credentials),
    (".gnupg", STRINGS.protected.credentials),
    (".aws", STRINGS.protected.credentials),
    (".azure", STRINGS.protected.credentials),
    (".kube", STRINGS.protected.credentials),
    (".password-store", STRINGS.protected.credentials),
    (".netrc", STRINGS.protected.credentials),
    (".docker", STRINGS.protected.credentials),
    (".npmrc", STRINGS.protected.credentials),
    (".pypirc", STRINGS.protected.credentials),
    (".cargo/credentials.toml", STRINGS.protected.credentials),
    (".config", STRINGS.protected.tools_config),
    (".cargo/bin", STRINGS.protected.programs),
];

impl Protect {
    /// tss's own list, for a scan of `scan_root` by a user whose home
    /// folder is `home`, with `extra` paths from the config file, which are
    /// refused with everything in them.
    pub fn new(home: Option<&Path>, scan_root: &Path, extra: &[PathBuf]) -> Protect {
        let mut exact = Vec::new();
        let mut within = Vec::new();

        #[cfg(not(windows))]
        {
            push_both(&mut exact, Path::new("/"), STRINGS.protected.disk_top);
            for &p in SYSTEM_FOLDERS {
                push_both(&mut exact, Path::new(p), STRINGS.protected.system);
            }
            for &p in SYSTEM_TREES {
                push_both(&mut within, Path::new(p), STRINGS.protected.system);
            }
        }
        #[cfg(windows)]
        {
            let drive = std::env::var_os("SystemDrive")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\"));
            let drive = if drive.as_os_str().to_string_lossy().ends_with('\\') {
                drive
            } else {
                let mut s = drive.into_os_string();
                s.push(r"\");
                PathBuf::from(s)
            };
            push_both(&mut exact, &drive.join("Users"), STRINGS.protected.system);

            let sys_root = std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .unwrap_or_else(|| drive.join("Windows"));
            let prog_files = std::env::var_os("ProgramFiles")
                .map(PathBuf::from)
                .unwrap_or_else(|| drive.join("Program Files"));
            let prog_files_x86 = std::env::var_os("ProgramFiles(x86)")
                .map(PathBuf::from)
                .unwrap_or_else(|| drive.join("Program Files (x86)"));
            let prog_data = std::env::var_os("ProgramData")
                .map(PathBuf::from)
                .unwrap_or_else(|| drive.join("ProgramData"));

            for p in [&sys_root, &prog_files, &prog_files_x86, &prog_data] {
                push_both(&mut within, p, STRINGS.protected.system);
            }
            if let Some(one_drive) = std::env::var_os("OneDrive") {
                push_both(&mut within, Path::new(&one_drive), STRINGS.protected.cloud);
            }
        }

        push_both(&mut exact, scan_root, STRINGS.protected.scanned);
        if let Some(home) = home {
            let home_resolved = resolve_path(home, true);
            for &(rel, why) in HOME_TREES {
                push_both(&mut within, &home.join(rel), why);
                push_both(&mut within, &home_resolved.join(rel), why);
            }
            push_both(&mut exact, home, STRINGS.protected.home);
        }
        for p in extra {
            push_both(&mut within, p, STRINGS.protected.config);
        }
        Protect { exact, within }
    }

    /// Why deleting `path` is refused, if it is.
    pub fn refuses(&self, path: &Path) -> Option<&'static str> {
        let had_trailing = has_trailing_separator(path);
        let stripped = strip_trailing_separators(path);
        let is_symlink = fs::symlink_metadata(stripped).is_ok_and(|m| m.file_type().is_symlink());

        // Check the entry itself (without following a trailing symlink unless
        // the caller passed a trailing separator or `..`, which the OS resolves
        // through the symlink to its target).
        let target = resolve_path(stripped, false);
        if let Some(why) = self.check_resolved(&target, is_symlink) {
            return Some(why);
        }
        // A disk mounted at a folder, or a folder bound there: deleting it
        // would take all on that disk.
        #[cfg(unix)]
        if !is_symlink && tss_os::identity::is_mount_top(&target) {
            return Some(STRINGS.protected.own_file_system);
        }

        if had_trailing || ends_with_dot_or_dotdot(stripped) {
            let followed = resolve_path(path, true);
            if let Some(why) = self.check_resolved(&followed, false) {
                return Some(why);
            }
        }
        None
    }

    fn check_resolved(&self, target: &Path, is_symlink: bool) -> Option<&'static str> {
        #[cfg(windows)]
        if is_drive_root(target) {
            return Some(STRINGS.protected.drive_top);
        }

        if let Some(&(_, why)) = self.exact.iter().find(|(p, _)| path_eq(p, target)) {
            return Some(why);
        }
        if let Some(&(_, why)) = self.within.iter().find(|(p, _)| path_starts_with(target, p)) {
            return Some(why);
        }
        if !is_symlink
            && (self.exact.iter().any(|(p, _)| path_starts_with(p, target))
                || self.within.iter().any(|(p, _)| path_starts_with(p, target)))
        {
            return Some(STRINGS.protected.holds_protected);
        }
        None
    }
}

/// Inserts `path` (resolved without following leaf symlinks) and, if it exists
/// on disk, its canonicalized form (so symlinks like `/tmp` -> `/private/tmp`
/// or a symlinked `~/.ssh` protect both forms).
fn push_both(list: &mut Vec<(PathBuf, &'static str)>, path: &Path, why: &'static str) {
    let resolved = resolve_path(path, false);
    push_unique(list, resolved, why);
    if let Ok(canon) = fs::canonicalize(path) {
        push_unique(list, canon, why);
    }
}

fn push_unique(list: &mut Vec<(PathBuf, &'static str)>, path: PathBuf, why: &'static str) {
    if !list.iter().any(|(p, _)| path_eq(p, &path)) {
        list.push((path, why));
    }
}

/// Resolves `path` to an absolute path safe to persist in a journal (immune to
/// later working-directory changes and free of `.`/`..`), preserving clean
/// absolute paths as the caller sees them while canonicalizing relative or
/// dot-containing paths' parents.
pub(crate) fn journal_path(path: &Path) -> PathBuf {
    let stripped = strip_trailing_separators(path);
    let has_dots = stripped
        .components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir));
    if stripped.is_absolute() && !has_dots {
        stripped.to_owned()
    } else {
        resolve_path(stripped, false)
    }
}

/// Resolves every existing folder above `path` (and `path` itself when
/// `follow_leaf` is true or `path` ends in `..`/`.`), falling back to lexical
/// normalization when folders don't exist yet.
pub(crate) fn resolve_path(path: &Path, follow_leaf: bool) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let follow = follow_leaf || ends_with_dot_or_dotdot(&abs);
    if follow {
        if let Ok(canon) = fs::canonicalize(&abs) {
            return canon;
        }
        return canonicalize_existing_prefix(&lexical_normalize(&abs));
    }

    let cleaned = lexical_normalize(&abs);
    match (cleaned.parent(), cleaned.file_name()) {
        (Some(parent), Some(name)) => {
            let parent = if let Ok(canon) = parent.canonicalize() {
                canon
            } else {
                canonicalize_existing_prefix(parent)
            };
            parent.join(name)
        }
        _ => cleaned,
    }
}

/// Walks up `path` until an existing ancestor can be canonicalized, then
/// re-attaches the remaining non-existent tail.
fn canonicalize_existing_prefix(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut cur = path;
    loop {
        if let Ok(canon) = fs::canonicalize(cur) {
            let mut out = canon;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (cur.parent(), cur.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                cur = parent;
            }
            _ => return path.to_owned(),
        }
    }
}

/// Lexically resolves `.` and `..` components without touching the filesystem.
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let mut has_root = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => {
                out.push(comp.as_os_str());
                has_root = true;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !has_root {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

fn has_trailing_separator(path: &Path) -> bool {
    let bytes = tss_scan::names::to_bytes(path.as_os_str());
    let is_sep = |b: u8| b == b'/' || (cfg!(windows) && b == b'\\');
    if bytes.len() <= 1 {
        return false;
    }
    #[cfg(windows)]
    if bytes.len() == 3 && bytes[1] == b':' && is_sep(bytes[2]) {
        return false;
    }
    bytes.last().copied().is_some_and(is_sep)
}

fn strip_trailing_separators(path: &Path) -> &Path {
    // `Path::components()` already strips redundant trailing separators while
    // keeping root paths intact. Re-checking via `as_os_str` lets us trim them
    // cheaply on Unix/Windows.
    if !has_trailing_separator(path) {
        return path;
    }
    // `Path::parent()` + `file_name()` wouldn't work for `/a/b/..`, so slice
    // trailing ASCII separators directly when safe.
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let mut b = path.as_os_str().as_bytes();
        while b.len() > 1 && b.ends_with(b"/") {
            b = &b[..b.len() - 1];
        }
        Path::new(OsStr::from_bytes(b))
    }
    #[cfg(not(unix))]
    {
        // On Windows, `Path::to_str` handles valid UTF-8; otherwise fall back to `path`.
        if let Some(s) = path.to_str() {
            let trimmed = s.trim_end_matches(['/', '\\']);
            if trimmed.is_empty() || (trimmed.len() == 2 && trimmed.ends_with(':')) {
                path
            } else {
                Path::new(trimmed)
            }
        } else {
            path
        }
    }
}

fn ends_with_dot_or_dotdot(path: &Path) -> bool {
    matches!(
        path.components().next_back(),
        Some(Component::ParentDir | Component::CurDir)
    )
}

#[cfg(windows)]
pub(crate) fn is_drive_root(path: &Path) -> bool {
    let mut comps = path.components();
    matches!(
        (comps.next(), comps.next(), comps.next()),
        (Some(Component::Prefix(_)), Some(Component::RootDir), None) | (Some(Component::RootDir), None, None)
    )
}

fn component_eq(a: Component<'_>, b: Component<'_>) -> bool {
    if cfg!(any(target_os = "macos", windows)) {
        match (a, b) {
            (Component::Normal(x), Component::Normal(y)) => match (x.to_str(), y.to_str()) {
                (Some(xs), Some(ys)) => xs.to_lowercase() == ys.to_lowercase(),
                _ => x == y,
            },
            (Component::Prefix(x), Component::Prefix(y)) => {
                x.as_os_str().to_string_lossy().to_lowercase() == y.as_os_str().to_string_lossy().to_lowercase()
            }
            _ => a == b,
        }
    } else {
        a == b
    }
}

fn path_eq(a: &Path, b: &Path) -> bool {
    if cfg!(any(target_os = "macos", windows)) {
        let mut ca = a.components();
        let mut cb = b.components();
        loop {
            match (ca.next(), cb.next()) {
                (None, None) => return true,
                (Some(x), Some(y)) if component_eq(x, y) => {}
                _ => return false,
            }
        }
    } else {
        a == b
    }
}

fn path_starts_with(path: &Path, prefix: &Path) -> bool {
    let mut cp = prefix.components();
    let Some(first_p) = cp.next() else {
        return false;
    };
    let mut cpath = path.components();
    let Some(first_path) = cpath.next() else {
        return false;
    };
    if !component_eq(first_path, first_p) {
        return false;
    }
    for p in cp {
        let Some(x) = cpath.next() else {
            return false;
        };
        if !component_eq(x, p) {
            return false;
        }
    }
    true
}
