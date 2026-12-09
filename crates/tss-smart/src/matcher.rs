//! Matching the rules against a tree (PLAN_responsive-interface.md, 8.5).
//! It runs on a worker, against a clone of the tree, and reads it whole:
//! each folder's name and path against the folder rules, each file's in
//! the places the file rules cover. A few conditions read the disk: a
//! marker file's first bytes, and whether a link's target is there.
//!
//! A folder is decided only once its own listing and its parent's are
//! whole, since what is beside it and in it decides a match and how safe
//! it is; until then neither it nor anything below it is matched. A scan's
//! tree is matched part way through like this, and never wrongly: a match
//! not yet decided comes with a later run.

use std::io::Read;
use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use tss_scan::names;
use tss_tree::{DirFlags, DirId, FileKind, Stats, Tree};

use crate::{Kind, Os, Places, RULES, Rule, Safety};

/// Where a match is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum At {
    Dir(DirId),
    File { dir: DirId, name: Vec<u8> },
}

impl At {
    /// The folder it is, or is in.
    pub fn dir(&self) -> DirId {
        match self {
            At::Dir(d) | At::File { dir: d, .. } => *d,
        }
    }
}

/// One match of a rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub rule: &'static Rule,
    pub at: At,
    pub path: PathBuf,
    /// How safe it is to delete, and why less safe than its rule says.
    pub safety: Safety,
    pub degraded: Option<&'static str>,
    /// Bytes on disk, and the newest modification at or below it, in
    /// seconds since 1970.
    pub allocated: u64,
    pub newest: i64,
    /// Something in it is still being scanned.
    pub scanning: bool,
}

/// The rules on, on one machine, their patterns compiled.
#[derive(Debug)]
pub struct Rules {
    ready: Vec<Ready>,
    case_blind: bool,
}

/// A rule ready to match.
#[derive(Debug)]
struct Ready {
    index: usize,
    rule: &'static Rule,
    names: Option<GlobSet>,
    paths: Option<GlobSet>,
    exclude: GlobSet,
    not_inside: GlobSet,
    /// The folders every path it matches is at or below; none, anywhere.
    roots: Option<Vec<String>>,
}

impl Rules {
    /// The built-in rules on on this machine, its places as they are.
    pub fn here() -> Rules {
        Rules::new(RULES, Os::here(), &Places::here())
    }

    /// The rules of `rules` on, on `os`, their places as `places` has them.
    /// A pattern naming a place not known there is left out, and a rule
    /// left with no paths where it had some can't match.
    pub fn new(rules: &'static [Rule], os: Os, places: &Places) -> Rules {
        let case_blind = os != Os::Linux;
        let filled = |patterns: &[&str]| -> Vec<String> { patterns.iter().filter_map(|p| places.fill(p)).collect() };
        let mut ready: Vec<Ready> = rules
            .iter()
            .enumerate()
            .filter(|(_, r)| r.on(os))
            .filter_map(|(index, rule)| {
                let m = &rule.matcher;
                let paths = filled(m.paths.on(os));
                if paths.is_empty() && !m.paths.on(os).is_empty() {
                    return None;
                }
                let inside: Vec<String> = filled(rule.guard.not_inside)
                    .into_iter()
                    .flat_map(|p| [format!("{p}/**"), p])
                    .collect();
                Some(Ready {
                    index,
                    rule,
                    names: (!m.names.is_empty()).then(|| globs(m.names.iter().copied(), case_blind)),
                    roots: (!paths.is_empty()).then(|| paths.iter().map(|p| root_of(p)).collect()),
                    paths: (!paths.is_empty()).then(|| globs(paths.iter().map(String::as_str), case_blind)),
                    exclude: globs(filled(m.exclude.on(os)).iter().map(String::as_str), case_blind),
                    not_inside: globs(inside.iter().map(String::as_str), case_blind),
                })
            })
            .collect();
        // One match a place: the highest priority's.
        ready.sort_by_key(|r| std::cmp::Reverse(r.rule.priority));
        Rules { ready, case_blind }
    }

    /// How many rules are on.
    pub fn len(&self) -> usize {
        self.ready.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ready.is_empty()
    }

    /// Every match in `tree`, whose top folder is at `root` (a whole path),
    /// as the tree stands; none if `stop` says to stop part way.
    pub fn find(&self, tree: &Tree, root: &Path, stop: &dyn Fn() -> bool) -> Option<Vec<Found>> {
        let blind = self.case_blind;
        let now = tss_os::time::unix_now();
        let of = |kind: Kind| -> Vec<&Ready> { self.ready.iter().filter(|r| r.rule.matcher.kind == kind).collect() };
        let (dir_rules, file_rules) = (of(Kind::Dir), of(Kind::File));
        let mut found = Vec::new();
        // Each folder to look at, with its path and the rules matched above.
        let mut stack: Vec<(DirId, Vec<u8>, Vec<usize>)> =
            vec![(tree.root(), names::to_bytes(root.as_os_str()).into_owned(), Vec::new())];
        while let Some((dir, path, above)) = stack.pop() {
            if stop() {
                return None;
            }
            if !decided(tree, dir) {
                continue;
            }
            let text = String::from_utf8_lossy(&path);
            let mut covered = false;
            let mut matched = above.clone();
            if let Some(r) = dir_rules
                .iter()
                .find(|r| r.reaches(&text, false) && r.matches_dir(tree, dir, &path, &text, &above, blind))
            {
                found.push(r.found(tree, At::Dir(dir), &path, blind));
                covered = r.rule.matcher.stop_descent;
                matched.push(r.index);
            }
            let here: Vec<&Ready> = file_rules.iter().copied().filter(|r| r.reaches(&text, true)).collect();
            if !here.is_empty() {
                // What can be told from a file's record and name first: few
                // files pass, and only those have their paths made.
                let mut maybe: Vec<(Stats, Vec<u8>, Vec<&Ready>)> = Vec::new();
                tree.for_each_file(dir, 0..file_count(tree, dir), |stats, name| {
                    let rules: Vec<&Ready> = here
                        .iter()
                        .copied()
                        .filter(|r| r.file_may_match(&stats, name, now))
                        .collect();
                    if !rules.is_empty() {
                        maybe.push((stats, name.to_vec(), rules));
                    }
                });
                for (stats, name, rules) in maybe {
                    let file_path = names::join([path.as_slice(), &name]);
                    if let Some(r) = rules
                        .iter()
                        .find(|r| r.matches_file(tree, dir, &stats, &name, &file_path, blind))
                    {
                        let mut one = r.found(tree, At::File { dir, name }, &file_path, blind);
                        one.allocated = stats.allocated;
                        one.newest = stats.mtime;
                        found.push(one);
                    }
                }
            }
            if covered {
                continue;
            }
            for c in tree.children(dir) {
                stack.push((c, names::join([path.as_slice(), tree.name(c)]), matched.clone()));
            }
        }
        Some(found)
    }
}

/// Whether folder `dir` can be decided: its listing and its parent's are
/// whole.
fn decided(tree: &Tree, dir: DirId) -> bool {
    let listed = |d: DirId| tree.flags(d).contains(DirFlags::LISTED);
    listed(dir) && tree.parent(dir).is_none_or(listed)
}

fn file_count(tree: &Tree, dir: DirId) -> u32 {
    u32::try_from(tree.file_count(dir)).expect("a folder holds fewer than 2^32 files")
}

impl Ready {
    /// Whether a folder at `path` may hold a match, or, `in_it` false, may
    /// be one or lead to one.
    fn reaches(&self, path: &str, in_it: bool) -> bool {
        let Some(roots) = &self.roots else {
            return true;
        };
        roots
            .iter()
            .any(|root| under(path, root) || (!in_it && under(root, path)))
    }

    fn matches_dir(&self, tree: &Tree, dir: DirId, path: &[u8], text: &str, above: &[usize], blind: bool) -> bool {
        let m = &self.rule.matcher;
        let flags = tree.flags(dir);
        if flags.intersects(DirFlags::UNREADABLE | DirFlags::OTHER_FS | DirFlags::EXCLUDED | DirFlags::FOLDED) {
            return false;
        }
        let named = self
            .names
            .as_ref()
            .is_none_or(|g| g.is_match(&*String::from_utf8_lossy(tree.name(dir))));
        let placed = self.paths.as_ref().is_none_or(|g| g.is_match(text));
        if !(named && placed) || self.exclude.is_match(text) || self.not_inside.is_match(text) {
            return false;
        }
        if m.top_most && above.contains(&self.index) {
            return false;
        }
        if m.empty && (tree.file_count(dir) > 0 || tree.children(dir).next().is_some()) {
            return false;
        }
        let parent = tree.parent(dir);
        if !m
            .siblings
            .iter()
            .all(|any| parent.is_some_and(|p| holds(tree, p, any, "", blind)))
        {
            return false;
        }
        if !m.children.iter().all(|any| holds(tree, dir, any, "", blind)) {
            return false;
        }
        m.markers
            .iter()
            .filter(|k| k.required)
            .all(|k| holds(tree, dir, &[k.file], "", blind) && starts_with(&joined(path, k.file), k.prefix))
    }

    /// What a file's record and name alone say: whether it may match.
    fn file_may_match(&self, stats: &Stats, name: &[u8], now: i64) -> bool {
        let m = &self.rule.matcher;
        if m.larger_than > 0 && stats.apparent <= m.larger_than {
            return false;
        }
        if m.not_modified_days > 0 && stats.mtime > now - i64::from(m.not_modified_days) * DAY {
            return false;
        }
        if m.broken_link && stats.kind != FileKind::Symlink {
            return false;
        }
        self.names
            .as_ref()
            .is_none_or(|g| g.is_match(&*String::from_utf8_lossy(name)))
    }

    /// The rest, for a file that may match: its path, what is beside it,
    /// and, for a link, whether its target is there.
    fn matches_file(&self, tree: &Tree, dir: DirId, stats: &Stats, name: &[u8], path: &[u8], blind: bool) -> bool {
        let m = &self.rule.matcher;
        let text = String::from_utf8_lossy(path);
        let placed = self.paths.as_ref().is_none_or(|g| g.is_match(&*text));
        if !placed || self.exclude.is_match(&*text) || self.not_inside.is_match(&*text) {
            return false;
        }
        let stem = String::from_utf8_lossy(name);
        let stem = stem_of(&stem);
        if !m.siblings.iter().all(|any| holds(tree, dir, any, stem, blind)) {
            return false;
        }
        !m.broken_link
            || (stats.kind == FileKind::Symlink
                && std::fs::metadata(names::to_os(path)).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound))
    }

    /// A match of this rule at `at`, its path `path`, as safe as its rule
    /// says unless something missing beside it makes it less so.
    fn found(&self, tree: &Tree, at: At, path: &[u8], blind: bool) -> Found {
        let (dir, beside, scanning) = match at {
            At::Dir(d) => (d, tree.parent(d), tree.flags(d).contains(DirFlags::SCANNING)),
            // Decided once its folder's listing is whole.
            At::File { dir, .. } => (dir, Some(dir), false),
        };
        let mut safety = self.rule.safety;
        let mut degraded = None;
        for d in self.rule.degrade {
            if d.safety > safety && beside.is_some_and(|p| !holds(tree, p, d.missing_sibling, "", blind)) {
                safety = d.safety;
                degraded = Some(d.reason);
            }
        }
        let totals = tree.totals(dir);
        Found {
            rule: self.rule,
            at,
            path: PathBuf::from(names::to_os(path)),
            safety,
            degraded,
            allocated: totals.allocated,
            newest: totals.newest,
            scanning,
        }
    }
}

/// Seconds in a day.
const DAY: i64 = 86_400;

/// Whether `path` is `root` or below it.
fn under(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/') || root.ends_with('/'))
}

/// Whether folder `dir` holds something named any of `wanted`, each with
/// `{name_stem}` as `stem`. Names are compared whole, letter case aside
/// where the system ignores it (ASCII letters only).
fn holds(tree: &Tree, dir: DirId, wanted: &[&str], stem: &str, blind: bool) -> bool {
    let is = |name: &[u8]| wanted.iter().any(|w| named(name, w, stem, blind));
    if tree.children(dir).any(|c| is(tree.name(c))) {
        return true;
    }
    let mut found = false;
    tree.for_each_file(dir, 0..file_count(tree, dir), |_, name| found = found || is(name));
    found
}

/// Whether `name` is `pattern`, `{name_stem}` in it standing for `stem`.
fn named(name: &[u8], pattern: &str, stem: &str, blind: bool) -> bool {
    let same = |a: &[u8], b: &str| {
        if blind {
            a.eq_ignore_ascii_case(b.as_bytes())
        } else {
            a == b.as_bytes()
        }
    };
    match pattern.split_once("{name_stem}") {
        None => same(name, pattern),
        Some((before, after)) => {
            name.len() == before.len() + stem.len() + after.len()
                && same(&name[..before.len()], before)
                && same(&name[before.len()..before.len() + stem.len()], stem)
                && same(&name[before.len() + stem.len()..], after)
        }
    }
}

/// `name` without its extensions: `foo.tar.gz` is `foo`.
fn stem_of(name: &str) -> &str {
    name.split_once('.').map_or(name, |(s, _)| s).trim_end()
}

fn joined(path: &[u8], name: &str) -> PathBuf {
    PathBuf::from(names::to_os(&names::join([path, name.as_bytes()])))
}

/// Whether the file at `path` starts with `prefix`.
fn starts_with(path: &Path, prefix: &str) -> bool {
    let mut head = vec![0u8; prefix.len()];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok_and(|()| head == prefix.as_bytes())
}

/// Where every path `pattern` matches lies: its folders before the first
/// that holds a wildcard.
fn root_of(pattern: &str) -> String {
    let literal = pattern.find(['*', '?', '[', '{']).map_or(pattern, |i| &pattern[..i]);
    match literal.rfind('/') {
        Some(i) if literal.len() < pattern.len() => literal[..i].to_owned(),
        _ => literal.trim_end_matches('/').to_owned(),
    }
}

/// `patterns` as one set: `*` within a name, `**` across folders.
fn globs<'a>(patterns: impl Iterator<Item = &'a str>, case_blind: bool) -> GlobSet {
    let mut set = GlobSetBuilder::new();
    for p in patterns {
        match GlobBuilder::new(p)
            .literal_separator(true)
            .case_insensitive(case_blind)
            .build()
        {
            Ok(g) => {
                set.add(g);
            }
            Err(e) => tracing::warn!(pattern = p, "a rule's pattern doesn't compile, so it is left out: {e}"),
        }
    }
    set.build().unwrap_or_else(|_| GlobSet::empty())
}
