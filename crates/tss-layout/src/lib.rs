//! Treemap layouts in terminal subcells, for visible tiles only (plan,
//! section 7.2).
//!
//! A subcell is the top or bottom half of a terminal cell. Laying out on that
//! grid lets a tile's edge fall in the middle of a cell, which doubles the
//! vertical precision, and subcells are nearly square, so shapes come out
//! right. The look tss settled on snaps edges to whole rows
//! ([`Params::snap_rows`]).
//!
//! [`Layouter::layout`] walks down from the folder on screen, splitting each
//! open folder's content among its children, and stops at four limits: the
//! minimum tile, the detail level, folders too small for a header, and
//! folders the source keeps closed. It asks a folder for no more children
//! than could get a tile of their own, so a folder of ten million files
//! costs what one of a hundred does. Work is bounded by the screen.
//!
//! [`Grid`] finds the tile under a cell and the tile next to another, for
//! the mouse and the arrow keys. This crate knows nothing of terminals.

mod grid;
pub mod split;

use std::collections::HashMap;
use std::fmt::Debug;
use std::hash::Hash;

pub use grid::{Direction, Grid};
pub use split::{FRect, PHI, Row};

/// A rectangle in integer subcells: `x` and `w` in columns, `y` and `h` in
/// half rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    pub const fn right(self) -> i32 {
        self.x + self.w
    }

    pub const fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub const fn area(self) -> i64 {
        self.w as i64 * self.h as i64
    }

    pub const fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub const fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    pub fn intersect(self, o: Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = self.right().min(o.right());
        let y1 = self.bottom().min(o.bottom());
        Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }

    /// Rounds each edge, not each size, so neighbours always meet exactly
    /// (mapsize). With `rows` the top and bottom edges land on whole cells
    /// (even subcells).
    fn snapped(f: FRect, rows: bool) -> Rect {
        const BOUND: f64 = (i32::MAX / 2) as f64;
        let clamp = |v: f64| if v.is_finite() { v.clamp(-BOUND, BOUND) } else { 0.0 };
        let r = |v: f64| (clamp(v) + 0.5).floor() as i32;
        let ry = |v: f64| {
            if rows {
                2 * (clamp(v) / 2.0 + 0.5).floor() as i32
            } else {
                r(v)
            }
        };
        let (x0, y0, x1, y1) = (r(f.x0), ry(f.y0), r(f.x1), ry(f.y1));
        Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }
}

impl From<Rect> for FRect {
    fn from(r: Rect) -> FRect {
        FRect {
            x0: f64::from(r.x),
            y0: f64::from(r.y),
            x1: f64::from(r.right()),
            y1: f64::from(r.bottom()),
        }
    }
}

impl FRect {
    /// The nearest rectangle in whole subcells, each edge rounded.
    pub fn rounded(self) -> Rect {
        Rect::snapped(self, false)
    }
}

/// Which way children are split.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Algorithm {
    /// Squarified, aiming at the golden ratio. Best shapes.
    #[default]
    Squarified,
    /// SpaceMonger's balanced bisection. Largest item top-left.
    SpaceMonger,
}

/// A child as the source reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Child<K> {
    pub key: K,
    pub weight: u64,
    pub is_dir: bool,
}

/// The children a source left out of a folder: how many, and how much they
/// weigh together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rest {
    pub count: u64,
    pub weight: u64,
}

/// What the layout reads: the tree, as the interface sees it.
pub trait Source {
    type Key: Copy + Eq + Hash + Debug;

    /// Appends to `out` up to `most` of `key`'s children with weights above
    /// 0, largest first, and returns what it left out. The layout asks for
    /// as many as could each get a tile, and one more.
    fn children(&self, key: Self::Key, most: usize, out: &mut Vec<Child<Self::Key>>) -> Rest;

    /// Opens this folder even below the detail level: the selection and the
    /// folders above it.
    fn force_open(&self, _key: Self::Key) -> bool {
        false
    }

    /// Never opens this folder: folded, unreadable, or not yet scanned.
    fn keep_closed(&self, _key: Self::Key) -> bool {
        false
    }
}

/// How the layout is shaped. The defaults are tss's settled look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub algorithm: Algorithm,
    /// A subcell's height divided by its width, in pixels: half a cell's.
    pub aspect: f64,
    /// Target aspect ratio for squarified rows.
    pub ratio: f64,
    /// Smallest tile drawn on its own, in columns and subcells.
    pub min_w: i32,
    pub min_h: i32,
    /// Folders are opened this many levels below the folder on screen.
    pub detail: u16,
    /// A folder gets a header and children only if at least this big.
    pub header_min_w: i32,
    pub header_min_h: i32,
    /// A folder at least this big on screen opens whatever the detail level,
    /// so large folders never show as empty boxes (SpaceView does the same).
    pub open_min_w: i32,
    pub open_min_h: i32,
    /// Merge a folder holding one folder (plus less than this share of other
    /// data) into one tile titled `a / b` (spacemapper, gdu).
    pub chain_share: f64,
    /// Tile edges on whole cells only.
    pub snap_rows: bool,
    /// Keep each folder's rows from the last layout while only sizes change,
    /// so tiles grow in place (resquarify). Squarified only.
    pub stable: bool,
}

impl Default for Params {
    fn default() -> Params {
        Params {
            algorithm: Algorithm::Squarified,
            aspect: 1.05,
            ratio: PHI,
            min_w: 4,
            min_h: 2,
            detail: 3,
            header_min_w: 12,
            header_min_h: 6,
            open_min_w: 20,
            open_min_h: 12,
            chain_share: 0.03,
            snap_rows: true,
            stable: false,
        }
    }
}

/// Identifies a tile across layouts, so the interface can animate it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TileKey<K> {
    Node(K),
    /// Everything in folder `K` too small to draw on its own.
    Rest(K),
}

/// What a tile is.
#[derive(Clone, Debug, PartialEq)]
pub enum TileKind<K> {
    File,
    /// A folder. `header` is the row its title goes in; `chain` lists folders
    /// merged into its title; `open` says whether its children were laid out.
    Dir {
        header: Option<Rect>,
        content: Rect,
        open: bool,
        chain: Vec<K>,
    },
    /// The "N smaller items" tile of a folder.
    Rest {
        count: u64,
    },
}

/// One laid-out tile.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile<K> {
    pub key: TileKey<K>,
    /// Index of the parent tile in the same layout.
    pub parent: Option<usize>,
    pub rect: Rect,
    pub depth: u16,
    pub weight: u64,
    pub kind: TileKind<K>,
}

impl<K: Copy> Tile<K> {
    /// The item the tile shows, or `None` for small items.
    pub fn node(&self) -> Option<K> {
        match self.key {
            TileKey::Node(k) => Some(k),
            TileKey::Rest(_) => None,
        }
    }

    pub fn is_dir(&self) -> bool {
        matches!(self.kind, TileKind::Dir { .. })
    }
}

/// A folder's rows in the last layout, by its children's keys, for the
/// stable layout.
#[derive(Clone, Debug)]
struct Rows<K> {
    keys: Vec<K>,
    rest: bool,
    rows: Vec<Row>,
}

/// Lays out treemaps, remembering each folder's rows for the next layout.
#[derive(Debug)]
pub struct Layouter<K> {
    last: HashMap<K, Rows<K>>,
    next: HashMap<K, Rows<K>>,
    kids: Vec<Child<K>>,
    weights: Vec<f64>,
    frects: Vec<FRect>,
    rows: Vec<Row>,
}

impl<K> Default for Layouter<K> {
    fn default() -> Layouter<K> {
        Layouter {
            last: HashMap::new(),
            next: HashMap::new(),
            kids: Vec::new(),
            weights: Vec::new(),
            frects: Vec::new(),
            rows: Vec::new(),
        }
    }
}

impl<K: Copy + Eq + Hash + Debug> Layouter<K> {
    /// Lays out `root`, which weighs `weight`, in `area`. Tiles come
    /// parents first, so a later tile is never below an earlier one.
    pub fn layout<S: Source<Key = K>>(
        &mut self,
        src: &S,
        root: K,
        weight: u64,
        area: Rect,
        p: &Params,
    ) -> Vec<Tile<K>> {
        let mut pass = Pass {
            src,
            p,
            tiles: Vec::new(),
            l: self,
        };
        pass.place(TileKey::Node(root), area, 0, None, weight, true);
        let tiles = pass.tiles;
        self.last = std::mem::take(&mut self.next);
        tiles
    }
}

/// One layout in progress.
struct Pass<'a, S: Source> {
    src: &'a S,
    p: &'a Params,
    tiles: Vec<Tile<S::Key>>,
    l: &'a mut Layouter<S::Key>,
}

impl<S: Source> Pass<'_, S> {
    fn place(
        &mut self,
        key: TileKey<S::Key>,
        rect: Rect,
        depth: u16,
        parent: Option<usize>,
        weight: u64,
        is_dir: bool,
    ) {
        if rect.is_empty() {
            return;
        }
        let TileKey::Node(k) = key else {
            unreachable!("small items are placed by their folder");
        };
        let tile = |kind| Tile {
            key,
            parent,
            rect,
            depth,
            weight,
            kind,
        };
        if !is_dir {
            self.tiles.push(tile(TileKind::File));
            return;
        }
        let idx = self.tiles.len();
        let p = self.p;
        let is_root = depth == 0;
        let roomy = rect.w >= p.open_min_w && rect.h >= p.open_min_h;
        let wants_open = (depth < p.detail || roomy || self.src.force_open(k)) && !self.src.keep_closed(k);
        let big = is_root || (rect.w >= p.header_min_w && rect.h >= p.header_min_h);
        // Only a folder that opens gets a header; a closed one is labelled
        // like a file. The header starts on a whole row and never exceeds rect.
        let (header, content) = if is_root || !(wants_open && big) {
            (None, rect)
        } else {
            let hy = rect.y + (rect.y & 1);
            let hh = (rect.bottom() - hy).clamp(0, 2);
            if hh == 0 {
                (None, rect)
            } else {
                (
                    Some(Rect::new(rect.x, hy, rect.w, hh)),
                    Rect::new(rect.x, hy + hh, rect.w, (rect.bottom() - hy - hh).max(0)),
                )
            }
        };
        self.tiles.push(tile(TileKind::Dir {
            header,
            content,
            open: false,
            chain: Vec::new(),
        }));
        let min_w = p.min_w.max(1);
        let min_h = p.min_h.max(1);
        if !(wants_open && big) || content.w < min_w || content.h < min_h {
            return;
        }
        let area = content.w as f64 * content.h as f64;
        let min_area = f64::from(min_w) * f64::from(min_h);
        let most = ((area / min_area) as usize).saturating_add(1);

        // Merge chains of folders that each hold just one folder.
        let mut at = k;
        let mut chain = Vec::new();
        let mut kids = std::mem::take(&mut self.l.kids);
        let rest = loop {
            kids.clear();
            let rest = self.src.children(at, most, &mut kids);
            if is_root || kids.is_empty() || !kids[0].is_dir || self.src.keep_closed(kids[0].key) {
                break rest;
            }
            let total: u64 = kids.iter().map(|c| c.weight).fold(rest.weight, u64::saturating_add);
            if total == 0 || total.saturating_sub(kids[0].weight) as f64 > p.chain_share * total as f64 {
                break rest;
            }
            at = kids[0].key;
            chain.push(at);
        };
        if let TileKind::Dir { chain: c, open, .. } = &mut self.tiles[idx].kind {
            *c = chain;
            *open = !kids.is_empty();
        }
        if kids.is_empty() {
            self.l.kids = kids;
            return;
        }
        let total = kids.iter().map(|c| c.weight).fold(rest.weight, u64::saturating_add);
        if total == 0 {
            self.l.kids = kids;
            return;
        }
        let mut shown = kids
            .iter()
            .take_while(|c| area * c.weight as f64 / total as f64 >= min_area)
            .count();
        // A single leftover is drawn as itself rather than as "1 smaller item".
        if kids.len() - shown == 1 && rest.count == 0 {
            shown += 1;
        }
        let small = Rest {
            count: ((kids.len() - shown) as u64).saturating_add(rest.count),
            weight: kids[shown..]
                .iter()
                .map(|c| c.weight)
                .fold(rest.weight, u64::saturating_add),
        };
        kids.truncate(shown);
        let frects = self.split(at, &mut kids, small.count > 0, small.weight, content);
        let rest_rect = (small.count > 0).then(|| Rect::snapped(frects[shown], p.snap_rows));
        let placed: Vec<(Child<S::Key>, Rect)> = kids
            .iter()
            .zip(&frects)
            .map(|(c, f)| (*c, Rect::snapped(*f, p.snap_rows)))
            .collect();
        self.l.frects = frects;
        self.l.kids = kids;
        for (c, r) in placed {
            self.place(TileKey::Node(c.key), r, depth + 1, Some(idx), c.weight, c.is_dir);
        }
        if let Some(r) = rest_rect.filter(|r| !r.is_empty()) {
            self.tiles.push(Tile {
                key: TileKey::Rest(at),
                parent: Some(idx),
                rect: r,
                depth: depth + 1,
                weight: small.weight,
                kind: TileKind::Rest { count: small.count },
            });
        }
    }

    /// Splits `content` among `kids`, and the small items after them if
    /// `rest`. With the stable layout, a folder showing the same children
    /// as last time keeps last time's rows, and `kids` its order.
    fn split(
        &mut self,
        folder: S::Key,
        kids: &mut [Child<S::Key>],
        rest: bool,
        rest_weight: u64,
        content: Rect,
    ) -> Vec<FRect> {
        let p = self.p;
        let l = &mut *self.l;
        let fr = FRect::from(content);
        let mut frects = std::mem::take(&mut l.frects);
        let expected_items = kids.len() + usize::from(rest);
        let same = |r: &Rows<S::Key>| {
            !r.rows.is_empty()
                && r.rows.last().is_some_and(|last| last.end == expected_items)
                && r.rest == rest
                && r.keys.len() == kids.len()
                && kids.iter().all(|c| r.keys.contains(&c.key))
        };
        let earlier = (p.stable && p.algorithm == Algorithm::Squarified)
            .then(|| l.last.get(&folder))
            .flatten()
            .filter(|r| same(r));
        if let Some(earlier) = earlier {
            kids.sort_by_key(|c| earlier.keys.iter().position(|&k| k == c.key));
        }
        l.weights.clear();
        l.weights.extend(kids.iter().map(|c| c.weight as f64));
        if rest {
            l.weights.push(rest_weight as f64);
        }
        let rows = match (p.algorithm, earlier) {
            (Algorithm::Squarified, Some(earlier)) => {
                split::resquarify(&l.weights, &earlier.rows, fr, &mut frects);
                earlier.rows.clone()
            }
            (Algorithm::Squarified, None) => {
                split::squarify(&l.weights, fr, p.aspect, p.ratio, &mut frects, &mut l.rows);
                l.rows.clone()
            }
            (Algorithm::SpaceMonger, _) => {
                split::bisect(&l.weights, fr, p.aspect, &mut frects);
                Vec::new()
            }
        };
        if p.algorithm == Algorithm::Squarified && !rows.is_empty() {
            l.next.insert(
                folder,
                Rows {
                    keys: kids.iter().map(|c| c.key).collect(),
                    rest,
                    rows,
                },
            );
        }
        frects
    }
}

#[cfg(test)]
mod tests;
