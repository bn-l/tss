//! A tree as text, one line per entry, so a tree written to disk can be
//! compared with the tree it was written from, and two writes of one seed
//! with each other.
//!
//! The listing holds what any file system keeps exactly: names, kinds,
//! apparent sizes, link counts, link targets and modification times. It
//! leaves out allocated sizes, which a disk decides for itself, and doesn't
//! enter a folder planted unreadable.

use std::fmt;

use crate::tree::{EntryId, Kind, Tree};

/// One entry of a listing.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Line {
    /// The path from the tree's root, names separated by `/`.
    pub path: Vec<u8>,
    pub what: What,
    /// Seconds since 1970. `None` for symbolic links, whose own time can't
    /// be set portably.
    pub mtime: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum What {
    Dir { unreadable: bool },
    File { size: u64, links: u32 },
    Symlink { target: Vec<u8> },
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}\t", self.path.escape_ascii())?;
        match &self.what {
            What::Dir { unreadable: false } => write!(f, "dir")?,
            What::Dir { unreadable: true } => write!(f, "dir unreadable")?,
            What::File { size, links: 1 } => write!(f, "file {size}")?,
            What::File { size, links } => write!(f, "file {size} links={links}")?,
            What::Symlink { target } => write!(f, "symlink -> {}", target.escape_ascii())?,
        }
        match self.mtime {
            Some(t) => write!(f, "\t{t}"),
            None => Ok(()),
        }
    }
}

/// What listing the disk should give once `tree` is written to it: every
/// entry but the root, and nothing inside an unreadable folder, by path.
pub fn expected(tree: &Tree) -> Vec<Line> {
    let mut lines: Vec<Line> = tree
        .ids()
        .filter(|&id| id != EntryId::ROOT && !tree.is_hidden_by_unreadable(id))
        .map(|id| line(tree, id))
        .collect();
    lines.sort();
    lines
}

fn line(tree: &Tree, id: EntryId) -> Line {
    let entry = tree.entry(id);
    let (what, mtime) = match &entry.kind {
        Kind::Dir(d) => (
            What::Dir {
                unreadable: d.unreadable,
            },
            Some(entry.mtime),
        ),
        Kind::File(_) | Kind::HardLink(_) => {
            let file = tree.file(id).expect("a file or a link to one");
            // A hard link is another name for the same file, with its time.
            let inode = match entry.kind {
                Kind::HardLink(to) => tree.entry(to),
                _ => entry,
            };
            (
                What::File {
                    size: file.size,
                    links: file.links,
                },
                Some(inode.mtime),
            )
        }
        Kind::Symlink(target) => (
            What::Symlink {
                target: target.to_vec(),
            },
            None,
        ),
    };
    Line {
        path: tree.path(id),
        what,
        mtime,
    }
}

/// The listing as text, one line each, ending in a newline.
pub fn render(lines: &[Line]) -> String {
    lines.iter().map(|l| format!("{l}\n")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_escape_every_byte_that_isnt_printable_ascii() {
        // Arrange
        let line = Line {
            path: b"Downloads/line\nbreak \xff\x1b.txt".to_vec(),
            what: What::File { size: 12, links: 2 },
            mtime: Some(5),
        };

        // Act
        let text = line.to_string();

        // Assert
        assert_eq!(text, "Downloads/line\\nbreak \\xff\\x1b.txt\tfile 12 links=2\t5");
    }

    #[test]
    fn symbolic_links_show_their_target_and_no_time() {
        // Arrange
        let line = Line {
            path: b"a/self-link".to_vec(),
            what: What::Symlink { target: b".".to_vec() },
            mtime: None,
        };

        // Act
        let text = line.to_string();

        // Assert
        assert_eq!(text, "a/self-link\tsymlink -> .");
    }
}
