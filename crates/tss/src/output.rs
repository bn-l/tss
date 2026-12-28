//! Printing results without the interface (plan, section 11.1): plain text
//! for people, JSON for programs. Every path is escaped first, so a name
//! can't put a control character on the terminal (section 7.8).
//!
//! With a filter (section 8.4), sizes and counts are what it keeps: a
//! folder it keeps nothing of isn't printed, and nor is a file it hides.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::io::{self, Write};

use serde_json::{Value as Json, json};
use tss_duplicates::{Candidate, Report};
use tss_filter::{Filtered, Matcher};
use tss_ingest::{Finished, Kept, Unreadable};
use tss_scan::{DirId, error_text, names};
use tss_strings::{STRINGS, fill};
use tss_tree::{DirFlags, File, Tree};

use crate::cli::{Format, View};

/// How each group's original is chosen.
pub struct Rank {
    pub references: Vec<std::path::PathBuf>,
    pub first: tss_duplicates::First,
}

/// A group of copies as printed, folders or files.
struct Listed {
    folders: bool,
    /// What removing those that may go frees.
    waste: u64,
    /// The size of one.
    each: u64,
    /// They share their data already.
    clones: bool,
    /// The original, then the others; and whether each stays, as the
    /// original does and any copy in a reference folder.
    copies: Vec<(Candidate, bool)>,
}

/// Writes each scan's results as soon as it finishes, so only one tree is
/// held at a time.
pub struct Printer<W: Write> {
    out: W,
    format: Format,
    view: View,
    filter: Option<Matcher>,
    first: bool,
}

impl<W: Write> Printer<W> {
    pub fn new(mut out: W, format: Format, view: View, filter: Option<Matcher>) -> io::Result<Printer<W>> {
        if format == Format::Json {
            out.write_all(b"[")?;
        }
        Ok(Printer {
            out,
            format,
            view,
            filter,
            first: true,
        })
    }

    /// Prints the scan of the root named `root`.
    pub fn scan(&mut self, root: &[u8], finished: &Finished) -> io::Result<()> {
        let first = std::mem::replace(&mut self.first, false);
        let filtered = match (&finished.kept, &self.filter) {
            (Kept::Tree(tree), Some(m)) => Some(Filtered::new(tree, m.clone())),
            _ => None,
        };
        let filtered = filtered.as_ref();
        match self.format {
            Format::Text => {
                if !first {
                    writeln!(self.out)?;
                }
                text(&mut self.out, self.view, root, finished, filtered)
            }
            Format::Json => {
                if !first {
                    self.out.write_all(b",")?;
                }
                let scan = json_scan(self.view, root, finished, filtered);
                serde_json::to_writer_pretty(&mut self.out, &scan)?;
                Ok(())
            }
            Format::Csv => csv(&mut self.out, self.view, root, finished, filtered, first),
            Format::Folded => match &finished.kept {
                Kept::Tree(tree) => folded(&mut self.out, Measure { tree, filtered }),
                Kept::Totals(_) => Err(io::Error::other(STRINGS.cli.folded_whole)),
            },
            Format::NcduJson => match (&finished.kept, first) {
                (Kept::Tree(tree), true) => {
                    tss_snapshot::ncdu::export(tree, &mut self.out, tss_os::time::unix_now())?;
                    crate::say_folded(tree);
                    Ok(())
                }
                (Kept::Tree(_), false) => Err(io::Error::other(STRINGS.cli.ncdu_one)),
                (Kept::Totals(_), _) => Err(io::Error::other(STRINGS.cli.ncdu_whole)),
            },
        }
    }

    /// Prints the copies found below the root named `root`: folders, then
    /// files, each group's original first, marked ★ in text.
    pub fn duplicates(&mut self, root: &[u8], tree: &Tree, report: &Report, rank: &Rank) -> io::Result<()> {
        let first = std::mem::replace(&mut self.first, false);
        let held = tss_duplicates::Held::new(tree, &report.folders);
        let choosing = tss_duplicates::Choosing::new(&rank.references, rank.first);
        let group = |folders: bool, waste: u64, each: u64, copies: Vec<Candidate>| {
            let chosen = choosing.choose(&copies, folders);
            let clones = tss_duplicates::clones(&copies);
            // The original, then the rest as they come.
            let rest = (0..copies.len()).filter(|&i| i != chosen.original);
            let copies = std::iter::once(chosen.original)
                .chain(rest)
                .map(|i| (copies[i].clone(), chosen.removable.binary_search(&i).is_err()))
                .collect();
            Listed {
                folders,
                waste,
                each,
                clones,
                copies,
            }
        };
        let folders = report.folders.iter().map(|g| {
            let copies = g.copies(tree, &report.stored);
            group(true, held.folders(&copies), g.allocated, copies)
        });
        let files = report
            .files
            .iter()
            .map(|g| group(false, held.files(&g.members), g.size, g.members.clone()));
        let groups: Vec<Listed> = folders.chain(files).collect();
        let total: u64 = groups.iter().map(|g| g.waste).sum();
        match self.format {
            Format::Text => {
                if !first {
                    writeln!(self.out)?;
                }
                let head = fill(
                    STRINGS.cli.duplicates,
                    &[
                        ("size", &size(total)),
                        ("root", &names::escape(root)),
                        ("count", &count(groups.len() as u64)),
                        ("read", &size(report.read)),
                    ],
                );
                writeln!(self.out, "{head}")?;
                if report.folded > 0 {
                    let folded = fill(STRINGS.cli.folded_left_out, &[("count", &count(report.folded as u64))]);
                    writeln!(self.out, "{folded}")?;
                }
                for g in &groups {
                    let clones = if g.clones {
                        format!("  {}", STRINGS.duplicates.clones)
                    } else {
                        String::new()
                    };
                    let kind = if g.folders {
                        STRINGS.duplicates.folder
                    } else {
                        STRINGS.duplicates.file
                    };
                    writeln!(self.out, "{:>11}  {kind} ×{}{clones}", size(g.waste), g.copies.len())?;
                    for (c, stays) in &g.copies {
                        let star = if *stays { "★" } else { " " };
                        writeln!(
                            self.out,
                            "    {star} {}",
                            names::escape(&names::to_bytes(c.path.as_os_str()))
                        )?;
                    }
                }
                Ok(())
            }
            Format::NcduJson | Format::Csv | Format::Folded => Err(io::Error::other(STRINGS.cli.duplicates_formats)),
            Format::Json => {
                if !first {
                    self.out.write_all(b",")?;
                }
                let groups: Vec<Json> = groups
                    .iter()
                    .map(|g| {
                        json!({
                            "kind": if g.folders { "folder" } else { "file" },
                            "waste": g.waste,
                            "size": g.each,
                            "clones": g.clones,
                            "copies": g.copies.iter().enumerate().map(|(i, (c, stays))| json!({
                                "path": names::escape(&names::to_bytes(c.path.as_os_str())),
                                "original": i == 0,
                                "kept": stays,
                                "modified": c.mtime,
                            })).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                let failed: Vec<Json> = report
                    .failed
                    .iter()
                    .map(|(path, why)| {
                        json!({
                            "path": names::escape(&names::to_bytes(path.as_os_str())),
                            "error": why,
                        })
                    })
                    .collect();
                let scan = json!({
                    "path": names::escape(root),
                    "waste": total,
                    "read": report.read,
                    "folded_left_out": report.folded,
                    "unreadable": failed,
                    "groups": groups,
                });
                serde_json::to_writer_pretty(&mut self.out, &scan)?;
                Ok(())
            }
        }
    }

    pub fn end(mut self) -> io::Result<()> {
        if self.format == Format::Json {
            self.out.write_all(b"]\n")?;
        }
        self.out.flush()
    }
}

/// A size in bytes, in binary units with one decimal: `12.3 GiB`.
pub fn size(bytes: u64) -> String {
    let units = STRINGS.size.units;
    let shown = |number: &dyn std::fmt::Display, unit: usize| {
        fill(STRINGS.size.shown, &[("number", number), ("unit", &units[unit])])
    };
    if bytes < 1024 {
        return shown(&bytes, 0);
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 1;
    // Move up a unit once the value would print as 1024.0 or more.
    while value >= 1023.95 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    shown(&format!("{value:.1}"), unit)
}

/// A count with thousands separated: `1,234,567`.
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// True when `dir`'s totals are only a lower bound: it, or something below
/// it, couldn't be read.
fn partial(tree: &Tree, dir: DirId) -> bool {
    let f = tree.flags(dir);
    f.contains(DirFlags::UNREADABLE) || f.contains(DirFlags::ERROR_BELOW)
}

/// The tree, measured all of it or through a filter.
#[derive(Clone, Copy)]
struct Measure<'a> {
    tree: &'a Tree,
    filtered: Option<&'a Filtered>,
}

impl<'a> Measure<'a> {
    /// Bytes on disk, length and entries at and below `dir`; filtered, the
    /// entries are the files kept.
    fn totals(&self, dir: DirId) -> (u64, u64, u64) {
        match self.filtered {
            None => {
                let t = self.tree.totals(dir);
                (t.allocated, t.apparent, t.items)
            }
            Some(f) => {
                let s = f.sums(dir);
                (s.allocated, s.apparent, s.files)
            }
        }
    }

    fn allocated(&self, dir: DirId) -> u64 {
        self.totals(dir).0
    }

    /// When the newest file kept at or below `top`, and each folder there
    /// that keeps one, was modified.
    fn newest_kept(&self, top: DirId) -> HashMap<DirId, i64> {
        let mut newest: HashMap<DirId, i64> = HashMap::new();
        // Each folder after those in it.
        for dir in self.tree.top_down(top).into_iter().rev() {
            let own = self.files(dir).iter().map(|f| f.mtime).max();
            let Some(here) = own.max(newest.get(&dir).copied()) else {
                continue;
            };
            newest.insert(dir, here);
            if let Some(up) = self.tree.parent(dir).filter(|_| dir != top) {
                let above = newest.entry(up).or_insert(here);
                *above = here.max(*above);
            }
        }
        newest
    }

    /// `dir`'s folders that hold something kept.
    fn children(&self, dir: DirId) -> Vec<DirId> {
        self.tree
            .children(dir)
            .filter(|&d| self.filtered.is_none_or(|f| f.sums(d).files > 0))
            .collect()
    }

    /// `dir`'s files that are kept, largest first once it is listed.
    fn files(&self, dir: DirId) -> Vec<File<'a>> {
        let all = self.tree.files(dir);
        match self.filtered {
            None => all,
            Some(f) => {
                let test = f.in_dir(self.tree, dir);
                all.into_iter().filter(|file| test.keeps(file)).collect()
            }
        }
    }
}

/// One line of text: the size, with `≥` when it is a lower bound, then the
/// path.
fn line(out: &mut impl Write, bytes: u64, partial: bool, path: &[u8]) -> io::Result<()> {
    let at_least = if partial { "≥ " } else { "" };
    writeln!(
        out,
        "{:>11}  {}",
        format!("{at_least}{}", size(bytes)),
        names::escape(path)
    )
}

fn text(
    out: &mut impl Write,
    view: View,
    root: &[u8],
    finished: &Finished,
    filtered: Option<&Filtered>,
) -> io::Result<()> {
    let tree = match &finished.kept {
        Kept::Totals(t) => return line(out, t.allocated, !finished.unreadable.is_empty(), root),
        Kept::Tree(tree) => tree,
    };
    let m = Measure { tree, filtered };
    if view.summary {
        return line(
            out,
            m.allocated(DirId::ROOT),
            partial(tree, DirId::ROOT),
            &tree.path(DirId::ROOT),
        );
    }
    if let Some(depth) = view.depth {
        for dir in folders(m, depth) {
            line(out, m.allocated(dir), partial(tree, dir), &tree.path(dir))?;
        }
    }
    if let Some(n) = view.top {
        if view.depth.is_some() {
            writeln!(out)?;
        }
        for f in largest(m, n) {
            line(out, f.allocated, false, &f.path)?;
        }
    }
    Ok(())
}

/// What the text would show, as comma-separated values: a header first,
/// then a row for each folder and file, its kind, sizes and path.
fn csv(
    out: &mut impl Write,
    view: View,
    root: &[u8],
    finished: &Finished,
    filtered: Option<&Filtered>,
    first: bool,
) -> io::Result<()> {
    if first {
        writeln!(out, "kind,allocated,apparent,items,path")?;
    }
    let row = |out: &mut dyn Write, kind: &str, (a, b, items): (u64, u64, Option<u64>), path: &[u8]| {
        let items = items.map_or_else(String::new, |n| n.to_string());
        writeln!(out, "{kind},{a},{b},{items},{}", csv_field(&names::escape(path)))
    };
    let tree = match &finished.kept {
        Kept::Totals(t) => return row(out, "folder", (t.allocated, t.apparent, Some(t.items)), root),
        Kept::Tree(tree) => tree,
    };
    let m = Measure { tree, filtered };
    let depth = if view.summary { Some(0) } else { view.depth };
    if let Some(depth) = depth {
        for dir in folders(m, depth) {
            let (a, b, items) = m.totals(dir);
            row(out, "folder", (a, b, Some(items)), &tree.path(dir))?;
        }
    }
    if let Some(n) = view.top.filter(|_| !view.summary) {
        for f in largest(m, n) {
            row(out, "file", (f.allocated, f.apparent, None), &f.path)?;
        }
    }
    Ok(())
}

/// `field` quoted if it must be (RFC 4180): when it holds a comma, a quote
/// or a line break; quotes in it doubled. One a spreadsheet would take for
/// a formula, as a name from an imported export may start, `=`, `+`, `-`,
/// `@`, a tab or a carriage return, is begun with `'`, which makes it text.
fn csv_field(field: &str) -> std::borrow::Cow<'_, str> {
    let field: std::borrow::Cow<'_, str> = if field.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{field}").into()
    } else {
        field.into()
    };
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\"")).into()
    } else {
        field
    }
}

/// The tree as folded stacks (plan, section 10.3), for inferno or
/// flamegraph.pl: a line for each file, its folders from the root as
/// frames and its bytes on disk as the count, and one for each folder's
/// own size. A frame can't hold `;`, which separates them, so it is shown
/// as `:`.
fn folded(out: &mut impl Write, m: Measure<'_>) -> io::Result<()> {
    let own = m.filtered.is_none().then(|| m.tree.own_sizes());
    let frame = |name: &[u8]| names::escape(name).replace(';', ":");
    // A file of several names counts once, by the first written, as the
    // totals count it: each name by its folder and name's hash.
    let mut names_of_one: std::collections::HashMap<(DirId, u64), (u64, u64)> = std::collections::HashMap::new();
    for l in m.tree.hard_links() {
        for (&d, &hash) in l.dirs.iter().zip(&l.name_hashes) {
            names_of_one.insert((d, hash), (l.device, l.inode));
        }
    }
    let mut counted = std::collections::HashSet::new();
    let mut stack = vec![(DirId::ROOT, frame(&m.tree.path(DirId::ROOT)))];
    while let Some((dir, frames)) = stack.pop() {
        if let Some(&(own, _)) = own.as_ref().and_then(|o| o.get(dir.index()))
            && own > 0
        {
            writeln!(out, "{frames} {own}")?;
        }
        for f in m.files(dir) {
            let again = f.flags.contains(tss_tree::FileFlags::HARD_LINKED)
                && names_of_one
                    .get(&(dir, tss_os::fs::fnv1a64(&f.name)))
                    .is_some_and(|&one| !counted.insert(one));
            if f.allocated > 0 && !again {
                writeln!(out, "{frames};{} {}", frame(&f.name), f.allocated)?;
            }
        }
        stack.extend(
            m.children(dir)
                .into_iter()
                .map(|c| (c, format!("{frames};{}", frame(m.tree.name(c))))),
        );
    }
    Ok(())
}

/// The folders down to `depth` below the root, each followed by its own,
/// largest first.
fn folders(m: Measure<'_>, depth: usize) -> Vec<DirId> {
    let mut out = Vec::new();
    let mut stack = vec![(DirId::ROOT, 0)];
    while let Some((dir, level)) = stack.pop() {
        out.push(dir);
        if level < depth {
            // Smallest first onto the stack, so the largest comes off first;
            // ties by name, for the same output every time.
            let mut kids = m.children(dir);
            kids.sort_by(|&a, &b| {
                let key = |d| (m.allocated(d), Reverse(m.tree.name(d)));
                key(a).cmp(&key(b))
            });
            stack.extend(kids.into_iter().map(|k| (k, level + 1)));
        }
    }
    out
}

/// One of the largest files.
struct Large {
    allocated: u64,
    apparent: u64,
    mtime: i64,
    path: Vec<u8>,
}

/// A file by its size, then its place: ahead of another of the same size
/// if the tree keeps it first.
type Ranked = (u64, Reverse<(DirId, usize)>);

/// The `n` largest files anywhere in the tree, largest first; files of the
/// same size in the order the tree keeps them.
fn largest(m: Measure<'_>, n: usize) -> Vec<Large> {
    // Room for what a tree can hold, not for any `n` asked: `--top` with a
    // huge number is a list of every file.
    let mut heap: BinaryHeap<Reverse<Ranked>> = BinaryHeap::with_capacity(n.min(4_096) + 1);
    let mut stack = vec![DirId::ROOT];
    while let Some(dir) = stack.pop() {
        stack.extend(m.children(dir));
        // A finished folder's files come largest first, so the first one
        // too small to make the list ends the folder.
        for (i, f) in m.files(dir).iter().enumerate() {
            if heap.len() == n && heap.peek().is_none_or(|Reverse(least)| f.allocated <= least.0) {
                break;
            }
            heap.push(Reverse((f.allocated, Reverse((dir, i)))));
            if heap.len() > n {
                heap.pop();
            }
        }
    }
    let mut found: Vec<(u64, DirId, usize)> = heap
        .into_iter()
        .map(|Reverse((size, Reverse((dir, i))))| (size, dir, i))
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    // Each folder's files read once, however many of them made the list.
    let mut files: HashMap<DirId, Vec<tss_tree::File<'_>>> = HashMap::new();
    found
        .into_iter()
        .map(|(_, dir, i)| {
            let f = &files.entry(dir).or_insert_with(|| m.files(dir))[i];
            Large {
                allocated: f.allocated,
                apparent: f.apparent,
                mtime: f.mtime,
                path: names::join([m.tree.path(dir).as_slice(), &f.name]),
            }
        })
        .collect()
}

fn json_scan(view: View, root: &[u8], finished: &Finished, filtered: Option<&Filtered>) -> Json {
    let mut scan = match &finished.kept {
        Kept::Totals(t) => json!({
            "path": names::escape(root),
            "allocated": t.allocated,
            "apparent": t.apparent,
            "items": t.items,
            "newest": t.newest,
            "complete": finished.unreadable.is_empty(),
        }),
        Kept::Tree(tree) => json_folder(Measure { tree, filtered }, DirId::ROOT, view.depth.unwrap_or(0)),
    };
    if let (Kept::Tree(tree), Some(n)) = (&finished.kept, view.top) {
        let files: Vec<Json> = largest(Measure { tree, filtered }, n)
            .iter()
            .map(|f| {
                json!({
                    "path": names::escape(&f.path),
                    "allocated": f.allocated,
                    "apparent": f.apparent,
                    "modified": f.mtime,
                })
            })
            .collect();
        scan["largest_files"] = Json::Array(files);
    }
    scan["unreadable"] = finished.unreadable.iter().map(json_unreadable).collect();
    scan
}

/// Folder `top`'s totals, and its folders' to `depth` levels below it.
/// Built with a stack of its own, not by recursion, so a tree thousands of
/// folders deep, asked for with `-d`, can't run out of stack.
///
/// Filtered, its newest file is the newest of those kept, none if none is,
/// and what other names of its files keep isn't given: that is told of the
/// folder whole.
fn json_folder(m: Measure<'_>, top: DirId, depth: usize) -> Json {
    /// A folder being built: its fields, its folders still to build, and
    /// those built.
    struct Open {
        json: Json,
        depth: usize,
        kids: std::vec::IntoIter<DirId>,
        built: Vec<Json>,
    }
    let newest = m.filtered.map(|_| m.newest_kept(top));
    let open = |dir: DirId, depth: usize| {
        let tree = m.tree;
        let (allocated, apparent, items) = m.totals(dir);
        let mut json = json!({
            "path": names::escape(&tree.path(dir)),
            "allocated": allocated,
            "apparent": apparent,
            "items": items,
            "newest": newest.as_ref().map_or(Some(tree.totals(dir).newest), |n| n.get(&dir).copied()),
            "complete": !partial(tree, dir),
        });
        if m.filtered.is_some() {
            json["filtered"] = Json::Bool(true);
        } else {
            json["shared"] = tree.shared(dir).into();
        }
        let mut kids = if depth > 0 { m.children(dir) } else { Vec::new() };
        kids.sort_by(|&a, &b| {
            let key = |d| (Reverse(m.allocated(d)), tree.name(d));
            key(a).cmp(&key(b))
        });
        Open {
            json,
            depth,
            kids: kids.into_iter(),
            built: Vec::new(),
        }
    };
    let mut stack = vec![open(top, depth)];
    loop {
        let last = stack.last_mut().expect("the top folder stays until it is built");
        if let Some(kid) = last.kids.next() {
            let below = last.depth - 1;
            stack.push(open(kid, below));
            continue;
        }
        let mut done = stack.pop().expect("the folder just looked at");
        if done.depth > 0 {
            done.json["folders"] = Json::Array(done.built);
        }
        match stack.last_mut() {
            Some(parent) => parent.built.push(done.json),
            None => return done.json,
        }
    }
}

fn json_unreadable(u: &Unreadable) -> Json {
    json!({
        "path": names::escape(&u.path),
        "operation": u.operation.doing(),
        "error": error_text(u.error),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_move_up_a_unit_before_they_would_print_1024() {
        // Arrange
        let cases = [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (1536, "1.5 KiB"),
            (1024 * 1024 - 1, "1.0 MiB"),
            (5 * (1 << 30), "5.0 GiB"),
            (u64::MAX, "16.0 EiB"),
        ];

        for (bytes, want) in cases {
            // Act
            let got = size(bytes);

            // Assert
            assert_eq!(got, want, "{bytes}");
        }
    }

    #[test]
    fn counts_are_grouped_in_thousands() {
        // Arrange, act and assert
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1_000), "1,000");
        assert_eq!(count(1_234_567), "1,234,567");
    }
}
