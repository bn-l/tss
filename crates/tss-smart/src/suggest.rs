//! Which matches are suggested (PLAN_responsive-interface.md, 8.2), and
//! the slow checks that can stop one (8.6): whether git tracks it, and
//! whether a program its rule names runs.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use tss_scan::names;
use unicode_normalization::UnicodeNormalization;

use crate::{Found, Safety};

/// A day, in seconds.
const DAY: i64 = 86_400;

/// A safe match is suggested once unchanged this many days.
const SAFE_DAYS: u32 = 7;

/// What the slow checks found of a match.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checks {
    /// Git tracks it, or can't tell if it does, where its rule cares.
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

impl Checks {
    /// With the programs the matches `inside` it name as well: deleting it
    /// deletes them, so any running holds it back as it does them.
    pub fn with_inside<'a>(mut self, inside: impl IntoIterator<Item = &'a Found>, running: &HashSet<String>) -> Checks {
        self.running = self.running.or_else(|| {
            inside
                .into_iter()
                .flat_map(|f| f.rule.guard.not_running)
                .copied()
                .find(|p| running.contains(*p))
        });
        self
    }
}

/// For each of `found` holding others, by its place in it, those inside it
/// whose rules name programs that mustn't run, by theirs.
pub fn guarded_inside(found: &[Found]) -> HashMap<usize, Vec<usize>> {
    let at: HashMap<&Path, usize> = found.iter().enumerate().map(|(i, f)| (f.path.as_path(), i)).collect();
    let mut out: HashMap<usize, Vec<usize>> = HashMap::new();
    for (j, f) in found.iter().enumerate() {
        if f.rule.guard.not_running.is_empty() {
            continue;
        }
        for above in f.path.ancestors().skip(1) {
            if let Some(&i) = at.get(above) {
                out.entry(i).or_default().push(j);
            }
        }
    }
    out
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

/// Repositories asked at once.
const GIT_AT_ONCE: usize = 8;

/// Paths one `git` call is asked about at most, so the command line stays
/// far within the longest any system takes.
const GIT_PATHS: usize = 256;

/// Which of `paths` git tracks anything at or below, or can't say of,
/// asked only inside a repository, found by looking for `.git` above where
/// each really is, through any link. A `git` takes some milliseconds to
/// start, so each repository is asked once about all its paths, and several
/// at a time: one call a path made the Smart tab wait 22 s on a disk of many
/// projects. None if `stop` says to stop part way.
pub fn tracked_by_git(paths: &[&Path], stop: &(dyn Fn() -> bool + Sync)) -> Option<HashSet<PathBuf>> {
    let mut known = HashMap::new();
    let mut by_repo: HashMap<PathBuf, Vec<(PathBuf, &Path)>> = HashMap::new();
    for &path in paths {
        let real = real(path);
        if let Some(repo) = real.parent().and_then(|p| repository(p, &mut known)) {
            by_repo.entry(repo).or_default().push((real, path));
        }
    }
    let at_once = GIT_AT_ONCE.min(by_repo.len());
    let waiting = Mutex::new(by_repo.into_iter().collect::<Vec<_>>());
    let tracked = Mutex::new(HashSet::new());
    std::thread::scope(|s| {
        for _ in 0..at_once {
            s.spawn(|| {
                while !stop() {
                    let Some((repo, paths)) = waiting.lock().unwrap_or_else(PoisonError::into_inner).pop() else {
                        return;
                    };
                    let found = ask_git(&repo, &paths);
                    tracked
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .extend(found.into_iter().map(Path::to_path_buf));
                }
            });
        }
    });
    (!stop()).then(|| tracked.into_inner().unwrap_or_else(PoisonError::into_inner))
}

/// Where `path` really is, through every link: a folder reached through a
/// link (`-L`) is in the repository it leads into. Only made whole where it
/// can't be resolved, and on Windows, whose resolved form (`\\?\C:\…`) git
/// doesn't take: one written from the folder tss is in names none of the
/// folders above that, where its repository may be.
fn real(path: &Path) -> PathBuf {
    match std::fs::canonicalize(path) {
        Ok(real) if cfg!(unix) => real,
        _ => std::path::absolute(path).unwrap_or_else(|_| path.to_owned()),
    }
}

/// The repository folder `dir` is in: the nearest at or above it holding
/// `.git`. What each folder looked at is in is noted in `known`, so paths
/// in one repository look up each folder once.
fn repository(dir: &Path, known: &mut HashMap<PathBuf, Option<PathBuf>>) -> Option<PathBuf> {
    let mut looked = Vec::new();
    let mut found = None;
    for at in dir.ancestors() {
        if let Some(k) = known.get(at) {
            found = k.clone();
            break;
        }
        looked.push(at);
        if at.join(".git").exists() {
            found = Some(at.to_path_buf());
            break;
        }
    }
    for at in looked {
        known.insert(at.to_path_buf(), found.clone());
    }
    found
}

/// `path` with its names composed (NFC) where they are Unicode: git on a
/// Mac prints a name composed whichever way it was written on the disk.
fn composed(path: &Path) -> PathBuf {
    let bytes = names::to_bytes(path.as_os_str());
    match std::str::from_utf8(&bytes) {
        Ok(text) => PathBuf::from(text.nfc().collect::<String>()),
        Err(_) => path.to_owned(),
    }
}

/// Whether a `git` is there to ask. On a Mac without the developer tools,
/// `/usr/bin/git` only offers to install them, in a dialog of the
/// system's, each time it is run: so it is asked of the system once,
/// whether they are installed, before that `git` is ever run.
fn git_there() -> bool {
    static THERE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *THERE.get_or_init(|| {
        if !cfg!(target_os = "macos") {
            return true;
        }
        let first = std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path)
                .map(|d| d.join("git"))
                .find(|g| g.is_file())
        });
        let there = first.as_deref() != Some(Path::new("/usr/bin/git"))
            || std::process::Command::new("xcode-select")
                .arg("-p")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
        if !there {
            tracing::warn!("no git: the developer tools aren't installed, so all git would be asked about is kept");
        }
        there
    })
}

/// A `git` that reads only what it is asked to. A repository found on the
/// disk, from an archive, a stick or a shared folder, can name in its own
/// settings a program for git to run as it reads its index, so that is
/// turned off; and a `GIT_` variable tss was started with could point git
/// at another repository altogether.
fn git() -> std::process::Command {
    let mut git = std::process::Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            git.env_remove(key);
        }
    }
    git.args(["-c", "core.fsmonitor=false"]);
    git
}

/// Which of `paths`, each where it really is and as asked, in the
/// repository at `repo`, git tracks anything at or below: what it lists of
/// them, each listed file marking the paths at and above it. Where `git`
/// fails, as it does in a repository a newer git made or someone else
/// owns, or isn't there, it can't say, so all it was asked about are
/// kept.
fn ask_git<'a>(repo: &Path, paths: &[(PathBuf, &'a Path)]) -> Vec<&'a Path> {
    if !git_there() {
        return paths.iter().map(|(_, asked)| *asked).collect();
    }
    let mut tracked = Vec::new();
    for some in paths.chunks(GIT_PATHS) {
        let inside: Vec<(&Path, &'a Path)> = some
            .iter()
            .filter_map(|(real, asked)| real.strip_prefix(repo).ok().map(|r| (r, *asked)))
            .collect();
        // Literal, so a name with `*` or `[` in it is only itself.
        let listed = git()
            .arg("--literal-pathspecs")
            .arg("-C")
            .arg(repo)
            .args(["ls-files", "-z", "--"])
            .args(inside.iter().map(|(r, _)| r))
            .stdin(std::process::Stdio::null())
            .output();
        let listed = match listed {
            Ok(o) if o.status.success() => o.stdout,
            failed => {
                // What git says of it names the repository.
                let why = failed.map_or_else(
                    |e| (e.to_string(), String::new()),
                    |o| {
                        (
                            o.status.to_string(),
                            String::from_utf8_lossy(&o.stderr).trim().to_owned(),
                        )
                    },
                );
                tracing::warn!(
                    status = why.0,
                    "git can't say what it tracks, so all asked about are kept"
                );
                tracing::debug!(repo = %repo.display(), "git can't say what it tracks: {}", why.1);
                tracked.extend(inside.iter().map(|(_, asked)| *asked));
                continue;
            }
        };
        let by_name: HashMap<PathBuf, &'a Path> = inside.iter().map(|(r, asked)| (composed(r), *asked)).collect();
        let mut hit = HashSet::new();
        for file in listed.split(|&b| b == 0).filter(|f| !f.is_empty()) {
            let file = composed(Path::new(&names::to_os(file)));
            hit.extend(file.ancestors().filter_map(|a| by_name.get(a).copied()));
        }
        tracked.extend(hit);
    }
    tracked
}
