//! Printing results without the interface (plan, section 11.1): plain text
//! for people, JSON for programs. Every path is escaped first, so a name
//! can't put a control character on the terminal (section 7.8).

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io::{self, Write};

use serde_json::{Value as Json, json};
use tss_engine::{Finished, Kept, Unreadable};
use tss_scan::{DirId, error_text, names};
use tss_tree::{DirFlags, Tree};

use crate::cli::{Format, View};

/// Writes each scan's results as soon as it finishes, so only one tree is
/// held at a time.
pub struct Printer<W: Write> {
    out: W,
    format: Format,
    view: View,
    first: bool,
}

impl<W: Write> Printer<W> {
    pub fn new(mut out: W, format: Format, view: View) -> io::Result<Printer<W>> {
        if format == Format::Json {
            out.write_all(b"[")?;
        }
        Ok(Printer {
            out,
            format,
            view,
            first: true,
        })
    }

    /// Prints the scan of the root named `root`.
    pub fn scan(&mut self, root: &[u8], finished: &Finished) -> io::Result<()> {
        let first = std::mem::replace(&mut self.first, false);
        match self.format {
            Format::Text => {
                if !first {
                    writeln!(self.out)?;
                }
                text(&mut self.out, self.view, root, finished)
            }
            Format::Json => {
                if !first {
                    self.out.write_all(b",")?;
                }
                serde_json::to_writer_pretty(&mut self.out, &json_scan(self.view, root, finished))?;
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
    const UNITS: [&str; 6] = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    // Move up a unit once the value would print as 1024.0 or more.
    while value >= 1023.95 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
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

fn text(out: &mut impl Write, view: View, root: &[u8], finished: &Finished) -> io::Result<()> {
    let tree = match &finished.kept {
        Kept::Totals(t) => return line(out, t.allocated, !finished.unreadable.is_empty(), root),
        Kept::Tree(tree) => tree,
    };
    if let Some(depth) = view.depth {
        for dir in folders(tree, depth) {
            line(out, tree.totals(dir).allocated, partial(tree, dir), &tree.path(dir))?;
        }
    }
    if let Some(n) = view.top {
        if view.depth.is_some() {
            writeln!(out)?;
        }
        for f in largest(tree, n) {
            line(out, f.allocated, false, &f.path)?;
        }
    }
    Ok(())
}

/// The folders down to `depth` below the root, each followed by its own,
/// largest first.
fn folders(tree: &Tree, depth: usize) -> Vec<DirId> {
    let mut out = Vec::new();
    let mut stack = vec![(DirId::ROOT, 0)];
    while let Some((dir, level)) = stack.pop() {
        out.push(dir);
        if level < depth {
            // Smallest first onto the stack, so the largest comes off first;
            // ties by name, for the same output every time.
            let mut kids: Vec<DirId> = tree.children(dir).collect();
            kids.sort_by(|&a, &b| {
                let key = |d| (tree.totals(d).allocated, Reverse(tree.name(d)));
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

/// The `n` largest files anywhere in the tree, largest first.
fn largest(tree: &Tree, n: usize) -> Vec<Large> {
    let mut heap: BinaryHeap<Reverse<(u64, DirId, usize)>> = BinaryHeap::with_capacity(n + 1);
    let mut stack = vec![DirId::ROOT];
    while let Some(dir) = stack.pop() {
        stack.extend(tree.children(dir));
        // A finished folder's files come largest first, so the first one
        // too small to make the list ends the folder.
        for (i, f) in tree.files(dir).iter().enumerate() {
            if heap.len() == n && heap.peek().is_none_or(|Reverse(least)| f.allocated <= least.0) {
                break;
            }
            heap.push(Reverse((f.allocated, dir, i)));
            if heap.len() > n {
                heap.pop();
            }
        }
    }
    let mut found: Vec<(u64, DirId, usize)> = heap.into_iter().map(|Reverse(x)| x).collect();
    found.sort_by(|a, b| b.cmp(a));
    found
        .into_iter()
        .map(|(_, dir, i)| {
            let f = tree.files(dir)[i];
            let folder = tree.path(dir);
            Large {
                allocated: f.allocated,
                apparent: f.apparent,
                mtime: f.mtime,
                path: names::join([folder.as_slice(), f.name]),
            }
        })
        .collect()
}

fn json_scan(view: View, root: &[u8], finished: &Finished) -> Json {
    let mut scan = match &finished.kept {
        Kept::Totals(t) => json!({
            "path": names::escape(root),
            "allocated": t.allocated,
            "apparent": t.apparent,
            "items": t.items,
            "newest": t.newest,
            "complete": finished.unreadable.is_empty(),
        }),
        Kept::Tree(tree) => json_folder(tree, DirId::ROOT, view.depth.unwrap_or(0)),
    };
    if let (Kept::Tree(tree), Some(n)) = (&finished.kept, view.top) {
        let files: Vec<Json> = largest(tree, n)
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

fn json_folder(tree: &Tree, dir: DirId, depth: usize) -> Json {
    let t = tree.totals(dir);
    let mut folder = json!({
        "path": names::escape(&tree.path(dir)),
        "allocated": t.allocated,
        "apparent": t.apparent,
        "items": t.items,
        "newest": t.newest,
        "shared": tree.shared(dir),
        "complete": !partial(tree, dir),
    });
    if depth > 0 {
        let mut kids: Vec<DirId> = tree.children(dir).collect();
        kids.sort_by(|&a, &b| {
            let key = |d| (Reverse(tree.totals(d).allocated), tree.name(d));
            key(a).cmp(&key(b))
        });
        folder["folders"] = kids.into_iter().map(|k| json_folder(tree, k, depth - 1)).collect();
    }
    folder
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
