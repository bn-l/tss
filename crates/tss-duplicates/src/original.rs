//! Which copy of a group is the original, the one to keep (plan, section
//! 9.6): one inside a reference folder, such as a photo library, comes
//! first; then one with other names (hard links), which go on holding its
//! bytes, so only removing the rest frees anything; then the oldest, the
//! shallowest and the one with the shortest name, in the order the user
//! chose which leads.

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

/// True when `path` lies inside any of `references` (folders whose contents
/// are protected originals and must never be proposed for removal).
pub fn is_referenced_path(path: &Path, references: &[PathBuf]) -> bool {
    if references.is_empty() {
        return false;
    }
    let norm = normalize(path);
    references.iter().any(|r| starts_with_norm(&norm, &normalize(r)))
}

/// True when `candidate` lies inside any of `references`.
pub fn is_referenced(candidate: &Candidate, references: &[PathBuf]) -> bool {
    is_referenced_path(&candidate.path, references)
}

/// The place in `members` of the copy to keep. `references` are folders
/// holding originals.
pub fn original(members: &[Candidate], references: &[PathBuf], first: First) -> usize {
    let lead = First::ALL.iter().position(|&f| f == first).unwrap_or(0);
    // The criteria in order: the one that leads, then the others as listed.
    let order: Vec<usize> = std::iter::once(lead).chain((0..3).filter(|&i| i != lead)).collect();
    let norm_refs: Vec<PathBuf> = references.iter().map(|r| normalize(r)).collect();
    let rank = |c: &Candidate| {
        let all = [c.mtime, c.path.components().count() as i64, c.name.len() as i64];
        let referenced = if norm_refs.is_empty() {
            false
        } else {
            let cp = normalize(&c.path);
            norm_refs.iter().any(|r| starts_with_norm(&cp, r))
        };
        (
            !referenced,
            !c.other_names,
            order.iter().map(|&i| all[i]).collect::<Vec<_>>(),
            c.path.clone(),
        )
    };
    (0..members.len()).min_by_key(|&i| rank(&members[i])).unwrap_or(0)
}

/// Indices in `members` that may be proposed for deletion or replacement:
/// excludes the kept [`original`] AND every copy inside any reference folder
/// (`--duplicates-reference` guarantees nothing inside a reference folder is
/// proposed for removal).
pub fn removable(members: &[Candidate], references: &[PathBuf], first: First) -> Vec<usize> {
    let keep = original(members, references, first);
    let norm_refs: Vec<PathBuf> = references.iter().map(|r| normalize(r)).collect();
    (0..members.len())
        .filter(|&i| {
            i != keep
                && (norm_refs.is_empty() || {
                    let cp = normalize(&members[i].path);
                    !norm_refs.iter().any(|r| starts_with_norm(&cp, r))
                })
        })
        .collect()
}
