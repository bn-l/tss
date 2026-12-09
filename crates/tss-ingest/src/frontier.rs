//! Paths without a tree. A scan that keeps only totals still reports each
//! unreadable directory by its path, so it keeps the name and parent of the
//! directories not yet finished. A directory leaves once it and everything
//! below it is closed, so memory grows with how many directories are open
//! at once, not with the size of the tree.

use std::collections::HashMap;

use tss_scan::{DirId, EntryBatch, names};

#[derive(Debug)]
struct Node {
    parent: Option<DirId>,
    name: Box<[u8]>,
    /// Its own listing, if still open, plus its unfinished subdirectories.
    left: u32,
}

#[derive(Debug)]
pub(crate) struct Frontier {
    nodes: HashMap<DirId, Node>,
}

impl Frontier {
    pub fn new(root: &[u8]) -> Frontier {
        let node = Node {
            parent: None,
            name: root.into(),
            left: 1,
        };
        Frontier {
            nodes: HashMap::from([(DirId::ROOT, node)]),
        }
    }

    /// Notes the subdirectories a chunk of `dir` names.
    pub fn named(&mut self, dir: DirId, batch: &EntryBatch, subdirs: &[DirId]) {
        for ((name, _), &id) in batch.dirs().zip(subdirs) {
            let node = Node {
                parent: Some(dir),
                name: name.into(),
                left: 1,
            };
            self.nodes.insert(id, node);
        }
        let open = self.nodes.get_mut(&dir).expect("a chunk's directory is open");
        open.left += u32::try_from(subdirs.len()).expect("a chunk names fewer than 2^32 directories");
    }

    /// `dir`'s listing ended: it, and any directory above it with nothing
    /// left unfinished, leaves.
    pub fn closed(&mut self, dir: DirId) {
        let mut at = Some(dir);
        while let Some(d) = at {
            let node = self.nodes.get_mut(&d).expect("a closed directory was open");
            node.left -= 1;
            if node.left > 0 {
                return;
            }
            at = node.parent;
            self.nodes.remove(&d);
        }
    }

    /// The path of `dir`, if it is still open in the frontier.
    pub fn path(&self, dir: DirId) -> Option<Vec<u8>> {
        if !self.nodes.contains_key(&dir) {
            return None;
        }
        let mut chain: Vec<&[u8]> = Vec::new();
        let mut at = Some(dir);
        while let Some(d) = at {
            let node = self.nodes.get(&d)?;
            chain.push(&node.name);
            at = node.parent;
        }
        chain.reverse();
        Some(names::join(chain))
    }

    /// Directories held: those not yet finished.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }
}
