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
//!
//! As the tree changes, only what a change touches is matched again
//! ([`Rules::refind`]): a folder's decision rests on its own name and path,
//! on what it holds, on what is beside it in its parent, and on what
//! matched above it. So a folder listed again is decided again with its
//! files and the folders in it, and a folder whose decision changes is
//! matched again whole, as is a folder new to the tree.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use tss_scan::names;
use tss_strings::STRINGS;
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
    /// Entries at and below it: 1 for a file.
    pub items: u64,
    /// Something in it is still being scanned.
    pub scanning: bool,
}

/// What changed in a tree since its matches were found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    /// Folders whose listing changed: each is decided again, with its files
    /// and the folders in it.
    pub listed: HashSet<DirId>,
    /// Folders new to the tree or scanned again, matched again whole.
    pub scanned: HashSet<DirId>,
}

impl Changed {
    /// Everything at and below `dir`, as a first match of a tree.
    pub fn whole(dir: DirId) -> Changed {
        Changed {
            listed: HashSet::new(),
            scanned: HashSet::from([dir]),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.listed.is_empty() && self.scanned.is_empty()
    }

    /// What `other` says changed too.
    pub fn add(&mut self, other: Changed) {
        self.listed.extend(other.listed);
        self.scanned.extend(other.scanned);
    }
}

/// Matches found again, and what finding them cost.
#[derive(Debug)]
pub struct Refound {
    pub found: Vec<Found>,
    /// Folders decided: what was looked at again.
    pub decided: usize,
}

/// The rules on, on one machine, their patterns compiled.
#[derive(Debug)]
pub struct Rules {
    ready: Vec<Ready>,
    case_blind: bool,
}

/// Where a folder is, for deciding it: its path, and the rules matched
/// above it.
#[derive(Clone, Debug)]
struct Place {
    path: Vec<u8>,
    above: Vec<usize>,
}

/// One pass over a tree: the rules split by what they match, and the time.
struct Pass<'a> {
    tree: &'a Tree,
    blind: bool,
    now: i64,
    dir_rules: Vec<&'a Ready>,
    file_rules: Vec<&'a Ready>,
    /// Folders decided so far.
    decided: usize,
}

impl<'a> Pass<'a> {
    fn new(rules: &'a Rules, tree: &'a Tree) -> Pass<'a> {
        let of = |kind: Kind| -> Vec<&Ready> { rules.ready.iter().filter(|r| r.rule.matcher.kind == kind).collect() };
        Pass {
            tree,
            blind: rules.case_blind,
            now: tss_os::time::unix_now(),
            dir_rules: of(Kind::Dir),
            file_rules: of(Kind::File),
            decided: 0,
        }
    }

    /// The folder rule matching folder `dir` at `at`, the highest priority's;
    /// none if none does, or `dir` can't be decided yet.
    fn dir_match(&mut self, dir: DirId, at: &Place) -> Option<&'a Ready> {
        if !decided(self.tree, dir) {
            return None;
        }
        self.decided += 1;
        let text = text_of(&at.path);
        let (tree, blind) = (self.tree, self.blind);
        self.dir_rules
            .iter()
            .copied()
            .find(|r| r.reaches(&text, false, blind) && r.matches_dir(tree, dir, &at.path, &text, &at.above, blind))
    }

    /// The matches among the files of folder `dir`, at `path`.
    fn files(&self, dir: DirId, path: &[u8], found: &mut Vec<Found>) {
        let text = text_of(path);
        let here: Vec<&Ready> = self
            .file_rules
            .iter()
            .copied()
            .filter(|r| r.reaches(&text, true, self.blind))
            .collect();
        if here.is_empty() {
            return;
        }
        // What can be told from a file's record and name first: few files
        // pass, and only those have their paths made.
        let mut maybe: Vec<(Stats, Vec<u8>, Vec<&Ready>)> = Vec::new();
        self.tree
            .for_each_file(dir, 0..file_count(self.tree, dir), |stats, name| {
                let rules: Vec<&Ready> = here
                    .iter()
                    .copied()
                    .filter(|r| r.file_may_match(&stats, name, self.now))
                    .collect();
                if !rules.is_empty() {
                    maybe.push((stats, name.to_vec(), rules));
                }
            });
        for (stats, name, rules) in maybe {
            let file_path = names::join([path, &name]);
            if let Some(r) = rules
                .iter()
                .find(|r| r.matches_file(self.tree, dir, &stats, &name, &file_path, self.blind))
            {
                let mut one = r.found(self.tree, At::File { dir, name }, &file_path, self.blind);
                one.allocated = stats.allocated;
                one.newest = stats.mtime;
                one.items = 1;
                found.push(one);
            }
        }
    }

    /// Every match at and below folder `dir`, at `at`, into `found`; none if
    /// `stop` says to stop part way.
    fn subtree(&mut self, dir: DirId, at: Place, found: &mut Vec<Found>, stop: &dyn Fn() -> bool) -> Option<()> {
        let mut stack = vec![(dir, at)];
        while let Some((dir, at)) = stack.pop() {
            if stop() {
                return None;
            }
            if !decided(self.tree, dir) {
                continue;
            }
            let rule = self.dir_match(dir, &at);
            if let Some(r) = rule {
                found.push(r.found(self.tree, At::Dir(dir), &at.path, self.blind));
            }
            self.files(dir, &at.path, found);
            let Some(above) = above_inside(&at.above, rule) else {
                continue;
            };
            for c in self.tree.children(dir) {
                stack.push((c, at.child(self.tree.name(c), above.clone())));
            }
        }
        Some(())
    }

    /// Where folder `dir` is, for deciding it, as found from the top folder,
    /// at `root`, down; none if it can't be reached: a folder above it isn't
    /// decided, or a match above covers it. Places found are kept in
    /// `known`.
    fn place(&mut self, dir: DirId, root: &[u8], known: &mut HashMap<DirId, Option<Place>>) -> Option<Place> {
        // The folders above it whose places aren't known, nearest first.
        let mut chain = vec![dir];
        while let Some(&d) = chain.last()
            && !known.contains_key(&d)
            && let Some(parent) = self.tree.parent(d)
        {
            chain.push(parent);
        }
        let top = *chain.last().expect("dir itself");
        // Not known, it is the top folder.
        known.entry(top).or_insert_with(|| {
            Some(Place {
                path: root.to_vec(),
                above: Vec::new(),
            })
        });
        for pair in chain.windows(2).rev() {
            let (d, parent) = (pair[0], pair[1]);
            let place = known.get(&parent).cloned().flatten().and_then(|at| {
                let rule = decided(self.tree, parent).then(|| self.dir_match(parent, &at))?;
                above_inside(&at.above, rule).map(|above| at.child(self.tree.name(d), above))
            });
            known.insert(d, place);
        }
        known.get(&dir).cloned().flatten()
    }
}

impl Place {
    /// The place of the folder `name` in this one, `above` matched down to
    /// it.
    fn child(&self, name: &[u8], above: Vec<usize>) -> Place {
        Place {
            path: names::join([self.path.as_slice(), name]),
            above,
        }
    }
}

/// What matched down to the folders in a folder, `above` it and `rule` at
/// it; none if its match covers what it holds.
fn above_inside(above: &[usize], rule: Option<&Ready>) -> Option<Vec<usize>> {
    let mut above = above.to_vec();
    if let Some(r) = rule {
        if r.rule.matcher.stop_descent {
            return None;
        }
        above.push(r.index);
    }
    Some(above)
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
        let filled = |patterns: &[&str]| -> Vec<String> {
            patterns
                .iter()
                .filter_map(|p| places.fill(p))
                .map(|p| slashed(&p).into_owned())
                .collect()
        };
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
        self.refind(tree, root, Vec::new(), &Changed::whole(tree.root()), stop)
            .map(|r| r.found)
    }

    /// `found`, the matches in `tree` before what `changed` says changed,
    /// brought up to date: what `find` would find now, though only what a
    /// change touches is looked at again. Each folder listed again is
    /// decided again, with its files and the folders in it; one whose
    /// decision changes is matched again whole, as is each folder scanned.
    /// What is kept has its size as it is now. None if `stop` says to stop
    /// part way.
    pub fn refind(
        &self,
        tree: &Tree,
        root: &Path,
        mut found: Vec<Found>,
        changed: &Changed,
        stop: &dyn Fn() -> bool,
    ) -> Option<Refound> {
        let root = names::to_bytes(root.as_os_str()).into_owned();
        let mut pass = Pass::new(self, tree);
        let mut known: HashMap<DirId, Option<Place>> = HashMap::new();
        found.retain(|f| tree.is_live(f.at.dir()));
        let was: HashMap<DirId, &'static Rule> = found
            .iter()
            .filter_map(|f| match f.at {
                At::Dir(d) => Some((d, f.rule)),
                At::File { .. } => None,
            })
            .collect();
        let same = |d: DirId, now: Option<&Ready>| was.get(&d).map(|r| r.id) == now.map(|r| r.rule.id);
        // Folders to match again whole; and those whose own decision, or
        // whose files', were made again here.
        let mut whole: Vec<DirId> = changed.scanned.iter().copied().filter(|&d| tree.is_live(d)).collect();
        let (mut redecided, mut refiled) = (HashSet::new(), HashSet::new());
        let mut fresh = Vec::new();
        for &dir in changed.listed.iter().filter(|&&d| tree.is_live(d)) {
            if stop() {
                return None;
            }
            let Some(at) = pass.place(dir, &root, &mut known) else {
                continue;
            };
            let rule = pass.dir_match(dir, &at);
            if !decided(tree, dir) || !same(dir, rule) {
                whole.push(dir);
                continue;
            }
            // Decided already as a folder in another listed again.
            if redecided.insert(dir)
                && let Some(r) = rule
            {
                fresh.push(r.found(tree, At::Dir(dir), &at.path, pass.blind));
            }
            refiled.insert(dir);
            pass.files(dir, &at.path, &mut fresh);
            let Some(above) = above_inside(&at.above, rule) else {
                continue;
            };
            // What is beside each folder in it changed.
            for c in tree.children(dir) {
                let inner = at.child(tree.name(c), above.clone());
                let rule = pass.dir_match(c, &inner);
                if !same(c, rule) {
                    whole.push(c);
                } else if redecided.insert(c)
                    && let Some(r) = rule
                {
                    fresh.push(r.found(tree, At::Dir(c), &inner.path, pass.blind));
                }
            }
        }
        // A folder inside another matched whole is matched with it, and what
        // was decided of it above is found again there.
        let roots: HashSet<DirId> = whole.iter().copied().collect();
        let in_roots = |d: DirId| std::iter::successors(Some(d), |&a| tree.parent(a)).any(|a| roots.contains(&a));
        whole.retain(|&d| tree.parent(d).is_none_or(|p| !in_roots(p)));
        whole.sort_unstable();
        whole.dedup();
        fresh.retain(|f: &Found| !in_roots(f.at.dir()));
        found.retain(|f| match &f.at {
            At::Dir(d) => !redecided.contains(d) && !in_roots(*d),
            At::File { dir, .. } => !refiled.contains(dir) && !in_roots(*dir),
        });
        for dir in whole {
            if let Some(at) = pass.place(dir, &root, &mut known) {
                pass.subtree(dir, at, &mut fresh, stop)?;
            }
        }
        // What is below a match kept may have changed size; and one with a
        // change inside is found again, as what it holds may make it less
        // safe.
        let kept: HashSet<DirId> = found
            .iter()
            .filter_map(|f| match f.at {
                At::Dir(d) => Some(d),
                At::File { .. } => None,
            })
            .collect();
        let touched: HashSet<DirId> = changed
            .listed
            .iter()
            .chain(&changed.scanned)
            .filter(|&&d| tree.is_live(d))
            .flat_map(|&d| std::iter::successors(Some(d), |&a| tree.parent(a)).filter(|a| kept.contains(a)))
            .collect();
        for f in &mut found {
            if let At::Dir(d) = f.at {
                let totals = tree.totals(d);
                (f.allocated, f.newest, f.items) = (totals.allocated, totals.newest, totals.items);
                f.scanning = tree.flags(d).contains(DirFlags::SCANNING);
                if touched.contains(&d)
                    && let Some(r) = self.ready.iter().find(|r| std::ptr::eq(r.rule, f.rule))
                {
                    *f = r.found(tree, f.at.clone(), &names::to_bytes(f.path.as_os_str()), pass.blind);
                }
            }
        }
        found.extend(fresh);
        Some(Refound {
            found,
            decided: pass.decided,
        })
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
    /// be one or lead to one; `blind` to letter case, as the rules' places
    /// are then matched.
    fn reaches(&self, path: &str, in_it: bool, blind: bool) -> bool {
        let Some(roots) = &self.roots else {
            return true;
        };
        roots
            .iter()
            .any(|root| under(path, root, blind) || (!in_it && under(root, path, blind)))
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
        let name = String::from_utf8_lossy(tree.name(dir));
        let stem = stem_of(&name, m.names, blind);
        if !m
            .siblings
            .iter()
            .all(|any| parent.is_some_and(|p| holds(tree, p, any, stem, blind)))
        {
            return false;
        }
        if !m.children.iter().all(|any| holds(tree, dir, any, stem, blind)) {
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
        let text = text_of(path);
        let placed = self.paths.as_ref().is_none_or(|g| g.is_match(&*text));
        if !placed || self.exclude.is_match(&*text) || self.not_inside.is_match(&*text) {
            return false;
        }
        let stem = String::from_utf8_lossy(name);
        let stem = stem_of(&stem, m.names, blind);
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
        if let At::Dir(d) = at
            && self.rule.guard.not_vcs_tracked
            && Safety::Review > safety
            && holds_repository(tree, d, blind)
        {
            safety = Safety::Review;
            degraded = Some(STRINGS.smart_rules.holds_repository);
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
            items: totals.items,
            scanning,
        }
    }
}

impl Found {
    /// The owning tool's command to clean this match, if its rule names
    /// one, as it is typed in a shell: `{name}` the match's name, and
    /// `{name_stem}` that without its ending. None either if a shell would
    /// take the name for something else, however it is quoted.
    pub fn command(&self) -> Option<String> {
        let native = self.rule.native?;
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        let stem = stem_of(&name, self.rule.matcher.names, false);
        let filled = native.command.iter().map(|part| {
            quoted(
                &part.replace("{name_stem}", stem).replace("{name}", &name),
                cfg!(windows),
            )
        });
        Some(filled.collect::<Option<Vec<_>>>()?.join(" "))
    }
}

/// `word` as a shell takes it for one word: on `windows` both of its shells,
/// as who types it may be in either. There cmd puts a variable's value for
/// `%NAME%` and PowerShell for `$NAME`, in quotes or out, and PowerShell's
/// own quotes are none to cmd: a word with any of those has no form for both.
pub(crate) fn quoted(word: &str, windows: bool) -> Option<String> {
    // Out of quotes `=` and `,` part words on Windows, and `@` begins a list.
    let signs = if windows { "-_./:+" } else { "-_./:@%+=," };
    if !word.is_empty() && word.chars().all(|c| c.is_alphanumeric() || signs.contains(c)) {
        Some(word.to_owned())
    } else if windows {
        (!word.contains(['%', '$', '`', '"'])).then(|| format!("\"{word}\""))
    } else {
        Some(format!("'{}'", word.replace('\'', r"'\''")))
    }
}

/// Seconds in a day.
const DAY: i64 = 86_400;

/// `path` as the text the rules' places are matched against: on Windows
/// with `/` between its names, as the places are written, `\` being only a
/// separator there.
fn text_of(path: &[u8]) -> std::borrow::Cow<'_, str> {
    match String::from_utf8_lossy(path) {
        std::borrow::Cow::Borrowed(text) => slashed(text),
        std::borrow::Cow::Owned(text) => std::borrow::Cow::Owned(slashed(&text).into_owned()),
    }
}

/// `text` with `/` for every `\` on Windows, where a place filled in from
/// the home folder (`C:\Users\me`) and the rule's own `/` would otherwise
/// mix; unchanged elsewhere, where `\` may be part of a name.
fn slashed(text: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(windows) && text.contains('\\') {
        std::borrow::Cow::Owned(text.replace('\\', "/"))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

/// Whether `path` is `root` or below it, letter case aside if `blind`
/// (ASCII letters only).
fn under(path: &str, root: &str, blind: bool) -> bool {
    let (Some(start), Some(rest)) = (path.get(..root.len()), path.get(root.len()..)) else {
        return false;
    };
    let same = if blind {
        start.eq_ignore_ascii_case(root)
    } else {
        start == root
    };
    same && (rest.is_empty() || rest.starts_with('/') || root.ends_with('/'))
}

/// Whether folder `dir` holds something named any of `wanted`, each with
/// `{name_stem}` as `stem`, and one ending in `/` a folder. Names are
/// compared whole, letter case aside where the system ignores it (ASCII
/// letters only).
fn holds(tree: &Tree, dir: DirId, wanted: &[&str], stem: &str, blind: bool) -> bool {
    let is = |name: &[u8], folder: bool| {
        wanted.iter().any(|w| match w.strip_suffix('/') {
            Some(w) => folder && named(name, w, stem, blind),
            None => named(name, w, stem, blind),
        })
    };
    if tree.children(dir).any(|c| is(tree.name(c), true)) {
        return true;
    }
    let mut found = false;
    tree.for_each_file(dir, 0..file_count(tree, dir), |_, name| {
        found = found || is(name, false)
    });
    found
}

/// How deep below a match a repository is looked for: a package cloned
/// into a `.venv` is at `src/<name>/.git`, one in a `node_modules` at
/// `<name>/.git` or `@<scope>/<name>/.git`. Deeper would mean reading
/// every folder of every `node_modules` on each match.
const REPOSITORY_DEPTH: usize = 3;

/// Whether a `.git`, a folder or a file naming where one is, is in folder
/// `dir` or in the folders below it, [`REPOSITORY_DEPTH`] deep.
fn holds_repository(tree: &Tree, dir: DirId, blind: bool) -> bool {
    let mut stack = vec![(dir, 0)];
    while let Some((d, depth)) = stack.pop() {
        if holds(tree, d, &[".git"], "", blind) {
            return true;
        }
        if depth < REPOSITORY_DEPTH {
            stack.extend(tree.children(d).map(|c| (c, depth + 1)));
        }
    }
    false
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

/// `name` without the longest ending of `patterns` (`*.tar.gz`, `*.zip`)
/// that it has, or else its last: `site.tar.gz` is `site`, and
/// `release-1.2.zip` `release-1.2`.
fn stem_of<'a>(name: &'a str, patterns: &[&str], blind: bool) -> &'a str {
    let ends = |end: &str| {
        name.len() > end.len()
            && name.is_char_boundary(name.len() - end.len())
            && if blind {
                name[name.len() - end.len()..].eq_ignore_ascii_case(end)
            } else {
                name.ends_with(end)
            }
    };
    let cut = patterns
        .iter()
        .filter_map(|p| p.strip_prefix('*'))
        .filter(|end| !end.contains(['*', '?', '[', '{']) && ends(end))
        .map(str::len)
        .max()
        .or_else(|| name.rfind('.').map(|dot| name.len() - dot));
    cut.map_or(name, |n| &name[..name.len() - n]).trim_end()
}

fn joined(path: &[u8], name: &str) -> PathBuf {
    PathBuf::from(names::to_os(&names::join([path, name.as_bytes()])))
}

/// Whether the file at `path` itself, not what a link there leads to,
/// starts with `prefix`. A pipe of that name is never waited on.
fn starts_with(path: &Path, prefix: &str) -> bool {
    let mut head = vec![0u8; prefix.len()];
    tss_os::fs::open_read_nofollow_nonblock(path)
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
