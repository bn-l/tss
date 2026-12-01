//! The demo tree as the tabs see it: the blueprint, revealed bit by bit by a
//! simulated scan, with totals kept current the way the real engine keeps them.

use tss_model::{Flags, Kind, NodeId, TreeRead};

use crate::blueprint::Blueprint;
use crate::rng::Rng;

#[derive(Debug)]
pub struct DemoTree {
    bp: Blueprint,
    present: Vec<bool>,
    deleted: Vec<bool>,
    children: Vec<Vec<NodeId>>,
    disk: Vec<u64>,
    apparent: Vec<u64>,
    items: Vec<u64>,
    mtime: Vec<i64>,
    flags: Vec<Flags>,
    /// Children still to be revealed, plus child folders still being scanned.
    pending: Vec<u32>,
    order: Vec<NodeId>,
    next: usize,
    version: u64,
}

impl DemoTree {
    /// A tree with only the root revealed. `seed` decides the reveal order.
    pub fn new(bp: Blueprint, seed: u64) -> DemoTree {
        let n = bp.nodes.len();
        let mut pending = vec![0u32; n];
        for (i, node) in bp.nodes.iter().enumerate() {
            let dirs = node
                .children
                .iter()
                .filter(|&&c| bp.nodes[c as usize].kind == Kind::Dir)
                .count();
            pending[i] = (node.children.len() + dirs) as u32;
        }
        let order = reveal_order(&bp, seed);
        let mut flags: Vec<Flags> = bp.nodes.iter().map(|b| b.flags).collect();
        // Every folder counts as being scanned until `finish` clears it, which
        // happens exactly once and settles its parent.
        for (i, node) in bp.nodes.iter().enumerate() {
            if node.kind == Kind::Dir {
                flags[i] = flags[i] | Flags::SCANNING;
            }
        }
        let mut t = DemoTree {
            present: vec![false; n],
            deleted: vec![false; n],
            children: vec![Vec::new(); n],
            disk: vec![0; n],
            apparent: vec![0; n],
            items: vec![0; n],
            mtime: vec![0; n],
            flags,
            pending,
            order,
            next: 0,
            version: 1,
            bp,
        };
        t.present[0] = true;
        t.mtime[0] = t.bp.nodes[0].mtime;
        t
    }

    pub fn blueprint(&self) -> &Blueprint {
        &self.bp
    }

    pub fn len(&self) -> usize {
        self.bp.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bp.nodes.is_empty()
    }

    pub fn is_present(&self, id: NodeId) -> bool {
        self.present.get(id as usize).copied().unwrap_or(false)
    }

    /// True once every node has been revealed.
    pub fn scan_done(&self) -> bool {
        self.next >= self.order.len()
    }

    /// Fraction of nodes revealed so far.
    pub fn progress(&self) -> f64 {
        if self.order.is_empty() {
            1.0
        } else {
            self.next as f64 / self.order.len() as f64
        }
    }

    /// Entries revealed so far.
    pub fn revealed(&self) -> usize {
        self.next
    }

    /// Reveals up to `n` more nodes, as a scan would report them.
    pub fn reveal(&mut self, n: usize) {
        let end = (self.next + n).min(self.order.len());
        while self.next < end {
            let id = self.order[self.next];
            self.next += 1;
            if self.deleted[id as usize] {
                continue;
            }
            self.reveal_one(id);
        }
        self.version += 1;
    }

    pub fn reveal_all(&mut self) {
        self.reveal(self.order.len());
    }

    fn reveal_one(&mut self, id: NodeId) {
        let i = id as usize;
        let b = &self.bp.nodes[i];
        let parent = b.parent.expect("only the root has no parent");
        let (d, a, m) = (b.disk, b.apparent, b.mtime);
        let own_items = if b.kind == Kind::Dir { b.own_items } else { 1 };
        self.present[i] = true;
        self.disk[i] = d;
        self.apparent[i] = a;
        self.items[i] = own_items;
        self.mtime[i] = m;
        self.children[parent as usize].push(id);
        let below = if b.kind == Kind::Dir { 1 + b.own_items } else { 1 };
        let mut at = Some(parent);
        while let Some(p) = at {
            let p = p as usize;
            self.disk[p] += d;
            self.apparent[p] += a;
            self.items[p] += below;
            self.mtime[p] = self.mtime[p].max(m);
            at = self.bp.nodes[p].parent;
        }
        self.settle(parent);
        if self.bp.nodes[i].kind == Kind::Dir && self.pending[i] == 0 {
            self.finish(id);
        }
    }

    /// One pending count of `dir` is resolved.
    fn settle(&mut self, dir: NodeId) {
        let p = &mut self.pending[dir as usize];
        *p = p.saturating_sub(1);
        if *p == 0 {
            self.finish(dir);
        }
    }

    /// `dir` has been scanned completely.
    fn finish(&mut self, dir: NodeId) {
        let f = &mut self.flags[dir as usize];
        if !f.contains(Flags::SCANNING) {
            return;
        }
        *f = f.without(Flags::SCANNING);
        if let Some(p) = self.bp.nodes[dir as usize].parent {
            self.settle(p);
        }
    }

    /// Removes `id` and everything below it, as a delete would.
    pub fn delete(&mut self, id: NodeId) {
        let i = id as usize;
        let Some(parent) = self.bp.nodes[i].parent else {
            return;
        };
        if !self.present[i] {
            return;
        }
        let (d, a) = (self.disk[i], self.apparent[i]);
        let below = if self.bp.nodes[i].kind == Kind::Dir {
            1 + self.items[i]
        } else {
            1
        };
        let mut at = Some(parent);
        while let Some(p) = at {
            let p = p as usize;
            self.disk[p] = self.disk[p].saturating_sub(d);
            self.apparent[p] = self.apparent[p].saturating_sub(a);
            self.items[p] = self.items[p].saturating_sub(below);
            at = self.bp.nodes[p].parent;
        }
        self.children[parent as usize].retain(|&c| c != id);
        let was_scanning = self.flags[i].contains(Flags::SCANNING);
        let mut stack = vec![id];
        while let Some(x) = stack.pop() {
            self.deleted[x as usize] = true;
            self.present[x as usize] = false;
            stack.extend(self.bp.nodes[x as usize].children.iter().copied());
        }
        if was_scanning {
            self.flags[i] = self.flags[i].without(Flags::SCANNING);
            self.settle(parent);
        }
        self.version += 1;
    }

    /// Changes a revealed file's size, as a live update would.
    pub fn resize(&mut self, id: NodeId, apparent: u64) {
        let i = id as usize;
        if !self.present[i] || self.bp.nodes[i].kind != Kind::File {
            return;
        }
        let disk = apparent.div_ceil(4096) * 4096;
        let (old_d, old_a) = (self.disk[i], self.apparent[i]);
        self.disk[i] = disk;
        self.apparent[i] = apparent;
        let mut at = self.bp.nodes[i].parent;
        while let Some(p) = at {
            let p = p as usize;
            self.disk[p] = (self.disk[p] + disk).saturating_sub(old_d);
            self.apparent[p] = (self.apparent[p] + apparent).saturating_sub(old_a);
            at = self.bp.nodes[p].parent;
        }
        self.version += 1;
    }

    /// A random revealed file, for live changes.
    pub fn random_file(&self, r: &mut Rng) -> Option<NodeId> {
        for _ in 0..64 {
            let id = r.range(1, self.bp.nodes.len() as u64) as NodeId;
            if self.present[id as usize] && self.bp.nodes[id as usize].kind == Kind::File {
                return Some(id);
            }
        }
        None
    }
}

/// Parents before children; shallow folders mostly first, with some jitter so
/// the map fills in unevenly, as a real scan does.
fn reveal_order(bp: &Blueprint, seed: u64) -> Vec<NodeId> {
    let mut r = Rng::new(seed ^ 0x5EED);
    let mut prio = vec![0f64; bp.nodes.len()];
    let mut out: Vec<NodeId> = Vec::with_capacity(bp.nodes.len());
    for i in 1..bp.nodes.len() {
        let p = bp.nodes[i].parent.expect("non-root has a parent") as usize;
        let jitter = r.f64() * 2.5;
        prio[i] = (prio[p] + 0.001).max(bp.nodes[i].depth as f64 + jitter);
        out.push(i as NodeId);
    }
    out.sort_by(|&a, &b| prio[a as usize].total_cmp(&prio[b as usize]));
    out
}

impl TreeRead for DemoTree {
    fn root(&self) -> NodeId {
        0
    }
    fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.bp.nodes[id as usize].parent
    }
    fn name(&self, id: NodeId) -> &[u8] {
        &self.bp.nodes[id as usize].name
    }
    fn kind(&self, id: NodeId) -> Kind {
        self.bp.nodes[id as usize].kind
    }
    fn disk(&self, id: NodeId) -> u64 {
        self.disk[id as usize]
    }
    fn apparent(&self, id: NodeId) -> u64 {
        self.apparent[id as usize]
    }
    fn items(&self, id: NodeId) -> u64 {
        self.items[id as usize]
    }
    fn mtime(&self, id: NodeId) -> i64 {
        self.mtime[id as usize]
    }
    fn flags(&self, id: NodeId) -> Flags {
        self.flags[id as usize]
    }
    fn children(&self, id: NodeId) -> &[NodeId] {
        &self.children[id as usize]
    }
    fn version(&self) -> u64 {
        self.version
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blueprint::generate;

    fn leaf_sum(t: &DemoTree, id: NodeId) -> u64 {
        let own = if t.kind(id) == Kind::Dir {
            t.blueprint().nodes[id as usize].disk
        } else {
            t.disk(id)
        };
        own + t.children(id).iter().map(|&c| leaf_sum(t, c)).sum::<u64>()
    }

    #[test]
    fn totals_equal_the_sum_of_leaves_during_the_scan() {
        // Arrange
        let mut t = DemoTree::new(generate(5, 6_000), 5);

        // Act
        t.reveal(2_500);

        // Assert
        assert_eq!(t.disk(0), leaf_sum(&t, 0));
    }

    #[test]
    fn everything_is_finished_after_a_full_reveal() {
        // Arrange
        let mut t = DemoTree::new(generate(6, 6_000), 6);

        // Act
        t.reveal_all();

        // Assert
        let scanning = (0..t.len() as NodeId)
            .filter(|&i| t.flags(i).contains(Flags::SCANNING))
            .count();
        assert_eq!(scanning, 0);
        assert!(t.scan_done());
    }

    #[test]
    fn deleting_during_the_scan_keeps_totals_and_finishes() {
        // Arrange
        let mut t = DemoTree::new(generate(8, 6_000), 8);
        t.reveal(800);
        let victim = *t
            .children(0)
            .iter()
            .find(|&&c| t.kind(c) == Kind::Dir)
            .expect("a folder");

        // Act
        t.delete(victim);
        t.reveal_all();

        // Assert
        assert_eq!(t.disk(0), leaf_sum(&t, 0));
        assert!(!t.flags(0).contains(Flags::SCANNING), "root still scanning");
        assert!(!t.is_present(victim));
    }
}
