//! Which copy of a group is the original, the one to keep (plan, section
//! 9.6): one inside a reference folder, such as a photo library, comes
//! first; then one with other names (hard links), which go on holding its
//! bytes, so only removing the rest frees anything; then the oldest, the
//! shallowest and the one with the shortest name, in the order the user
//! chose which leads.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::Candidate;

/// The criterion that leads, after a reference folder; the other two keep
/// their order behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum First {
    /// The oldest modification time.
    #[default]
    Oldest,
    /// The fewest folders deep.
    Shallowest,
    ShortestName,
}

impl First {
    pub const ALL: [First; 3] = [First::Oldest, First::Shallowest, First::ShortestName];

    /// The next, as `O` cycles them.
    pub fn next(self) -> First {
        let at = First::ALL.iter().position(|&f| f == self).unwrap_or(0);
        First::ALL[(at + 1) % First::ALL.len()]
    }
}

/// Normalizes `path` for reference-folder matching: resolves relative paths,
/// `.`/`..`, and symlinks in existing ancestors (e.g. `/var` vs `/private/var`
/// on macOS) so `--duplicates-reference` matches regardless of how the scan
/// root was spelled.
fn normalize(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let cleaned = lexical_clean(&abs);
    if let Ok(canon) = fs::canonicalize(&cleaned) {
        return canon;
    }
    let mut tail = Vec::new();
    let mut cur = cleaned.as_path();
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
            _ => return cleaned,
        }
    }
}

fn lexical_clean(path: &Path) -> PathBuf {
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

fn starts_with_norm(path: &Path, prefix: &Path) -> bool {
    if cfg!(any(target_os = "macos", windows)) {
        let mut cp = prefix.components();
        let Some(first_p) = cp.next() else {
            return false;
        };
        let mut cpath = path.components();
        let Some(first_path) = cpath.next() else {
            return false;
        };
        if !comp_eq_ci(first_path, first_p) {
            return false;
        }
        for p in cp {
            let Some(x) = cpath.next() else {
                return false;
            };
            if !comp_eq_ci(x, p) {
                return false;
            }
        }
        true
    } else {
        path.starts_with(prefix)
    }
}

fn comp_eq_ci(a: Component<'_>, b: Component<'_>) -> bool {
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
}

/// Which copy of a group stays, and which may go: places in the group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The copy to keep.
    pub original: usize,
    /// The copies that may be proposed for deletion or replacement: all but
    /// the original, and but any inside a reference folder.
    pub removable: Vec<usize>,
}

/// How originals are chosen: the reference folders, what leads after them,
/// and the copies kept by hand. Made once for many groups: where a folder
/// really is gets asked of the disk once, not for each copy in it.
#[derive(Debug, Default)]
pub struct Choosing {
    /// The folders holding originals, as [`normalize`] gives them.
    references: Vec<PathBuf>,
    first: First,
    /// Copies chosen by hand to be their group's original, by path.
    kept: HashSet<PathBuf>,
    /// Each folder looked up so far, and where it really is.
    real: RefCell<HashMap<PathBuf, PathBuf>>,
}

impl Choosing {
    pub fn new(references: &[PathBuf], first: First) -> Choosing {
        Choosing {
            references: references.iter().map(|r| normalize(r)).collect(),
            first,
            ..Choosing::default()
        }
    }

    /// The same, but a copy in `kept` is its group's original unless a
    /// reference folder holds another.
    #[must_use]
    pub fn keeping(self, kept: HashSet<PathBuf>) -> Choosing {
        Choosing { kept, ..self }
    }

    /// Whether a reference folder holds `copy`, a folder itself or a file.
    /// A file is where its folder is; a folder may be a link followed.
    pub fn holds(&self, copy: &Candidate, folder: bool) -> bool {
        if self.references.is_empty() {
            return false;
        }
        let real = |dir: &Path, name: Option<&OsStr>| {
            let mut known = self.real.borrow_mut();
            if !known.contains_key(dir) {
                known.insert(dir.to_owned(), normalize(dir));
            }
            let dir = &known[dir];
            name.map_or_else(|| dir.clone(), |n| dir.join(n))
        };
        let at = match (copy.path.parent(), copy.path.file_name()) {
            (Some(dir), Some(name)) if !folder => real(dir, Some(name)),
            _ => real(&copy.path, None),
        };
        self.references.iter().any(|r| starts_with_norm(&at, r))
    }

    /// The original among `copies`, folders themselves or files, and those
    /// that may go.
    pub fn choose(&self, copies: &[Candidate], folders: bool) -> Choice {
        let lead = First::ALL.iter().position(|&f| f == self.first).unwrap_or(0);
        let referenced: Vec<bool> = copies.iter().map(|c| self.holds(c, folders)).collect();
        let rank = |&i: &usize| {
            let c = &copies[i];
            // The criterion that leads, then the others as listed.
            let mut order = [c.mtime, c.path.components().count() as i64, c.name.len() as i64];
            order[..=lead].rotate_right(1);
            (
                !referenced[i],
                !self.kept.contains(&c.path),
                !c.other_names,
                order,
                &c.path,
            )
        };
        let original = (0..copies.len()).min_by_key(rank).unwrap_or(0);
        Choice {
            original,
            removable: (0..copies.len()).filter(|&i| i != original && !referenced[i]).collect(),
        }
    }
}
