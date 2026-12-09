//! Which matches are suggested (PLAN_responsive-interface.md, 8.2), and
//! the slow checks that can stop one (8.6): whether git tracks it, and
//! whether a program its rule names runs.

use std::collections::HashSet;
use std::path::Path;

use crate::{Found, Safety};

/// A day, in seconds.
const DAY: i64 = 86_400;

/// A safe match is suggested once unchanged this many days.
const SAFE_DAYS: u32 = 7;

/// What the slow checks found of a match.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checks {
    /// Git tracks it, where its rule cares.
    pub tracked: bool,
    /// A program its rule names runs.
    pub running: Option<&'static str>,
}

impl Checks {
    /// Checks `found`: `running` the names of the programs that run, and
    /// `tracked` whether git tracks a path, asked only where its rule
    /// cares.
    pub fn of(found: &Found, running: &HashSet<String>, tracked: impl FnOnce(&Path) -> bool) -> Checks {
        let guard = &found.rule.guard;
        Checks {
            tracked: guard.not_vcs_tracked && tracked(&found.path),
            running: guard.not_running.iter().copied().find(|p| running.contains(*p)),
        }
    }
}

/// Whether a match is suggested, or why not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Suggested,
    /// Only safe and regenerable matches are.
    NotSafeEnough(Safety),
    /// Something in it is still being scanned.
    Scanning,
    Tracked,
    Running(&'static str),
    /// Smaller than its rule's least, in bytes.
    Small(u64),
    /// Changed within this many days.
    Recent(u32),
}

/// Whether `found` is suggested at `now`, in seconds since 1970, as
/// `checks` found it: a safe match big enough to matter and unchanged for
/// a week; a regenerable one also stale by its rule's measure; never one
/// to review or only its tool can clean, nor anything in use, tracked by
/// git, or still being scanned.
pub fn suggest(found: &Found, checks: &Checks, now: i64) -> Why {
    let rule = found.rule;
    if matches!(found.safety, Safety::Review | Safety::Manual) {
        return Why::NotSafeEnough(found.safety);
    }
    if found.scanning {
        return Why::Scanning;
    }
    if checks.tracked {
        return Why::Tracked;
    }
    if let Some(p) = checks.running {
        return Why::Running(p);
    }
    if found.allocated < rule.min_size {
        return Why::Small(rule.min_size);
    }
    let days = match found.safety {
        Safety::Regenerable if rule.min_age_days > 0 => rule.min_age_days,
        _ => SAFE_DAYS,
    };
    if now - found.newest < i64::from(days) * DAY {
        return Why::Recent(days);
    }
    Why::Suggested
}

/// Whether git tracks anything at or below `path`: asked only inside a
/// repository, found by looking for `.git` above it.
pub fn tracked_by_git(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    if !parent.ancestors().any(|a| a.join(".git").exists()) {
        return false;
    }
    std::process::Command::new("git")
        .arg("-C")
        .arg(parent)
        .args(["ls-files", "--error-unmatch", "--"])
        .arg(path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}
