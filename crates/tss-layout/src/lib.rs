//! Treemap layouts in terminal subcells, for visible tiles only.
//!
//! A subcell is the top or bottom half of a terminal cell. Laying out on that
//! grid lets tile edges fall in the middle of a cell, which doubles the vertical
//! precision; the renderer draws such cells with the `▀` half block.
//!
//! [`layout`] walks down from a view root, splitting each open folder's content
//! among its children, and stops at four limits: the minimum tile, the detail
//! level, folders too small for a header, and folders the source does not open.
//! Work is bounded by the screen, not by the number of files.

pub mod split;

use std::fmt::Debug;
use std::hash::Hash;

pub use split::{FRect, PHI};

/// A rectangle in integer subcells: `x` and `w` in columns, `y` and `h` in half rows.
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
    fn to_f(self) -> FRect {
        FRect {
            x0: self.x as f64,
            y0: self.y as f64,
            x1: self.right() as f64,
            y1: self.bottom() as f64,
        }
    }
    /// Rounds each edge, not each size, so neighbours always meet exactly.
    /// With `rows` the top and bottom edges land on whole cells (even
    /// subcells), for styles that draw box lines around tiles.
    fn snapped(f: FRect, rows: bool) -> Rect {
        let r = |v: f64| (v + 0.5).floor() as i32;
        let ry = |v: f64| if rows { 2 * (v / 2.0 + 0.5).floor() as i32 } else { r(v) };
        let (x0, y0, x1, y1) = (r(f.x0), ry(f.y0), r(f.x1), ry(f.y1));
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
}

/// Which way children are split.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Algorithm {
    /// Squarified, aiming at the golden ratio. Best shapes.
    #[default]
    Squarified,
    /// SpaceMonger's balanced bisection. Largest item top-left.
    SpaceMonger,
}

/// A child as the source reports it.
#[derive(Clone, Copy, Debug)]
pub struct Child<K> {
    pub key: K,
    pub weight: u64,
    pub is_dir: bool,
}

/// What the layout reads. Implemented by the renderer over the real tree.
pub trait Source {
    type Key: Copy + Eq + Hash + Debug;
    /// Children of a folder with positive weights, sorted largest first.
    fn children(&self, key: Self::Key, out: &mut Vec<Child<Self::Key>>);
    /// Open this folder even below the detail level.
    fn force_open(&self, _key: Self::Key) -> bool {
        false
    }
    /// Never open this folder (folded, unreadable, still empty).
    fn keep_closed(&self, _key: Self::Key) -> bool {
        false
    }
}

/// How the layout is shaped.
#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub algorithm: Algorithm,
    /// A subcell's height divided by its width, in pixels. About 1.05 for most fonts.
    pub aspect: f64,
    /// Target aspect ratio for squarified rows.
    pub ratio: f64,
    /// Smallest tile drawn on its own, in columns and subcells.
    pub min_w: i32,
    pub min_h: i32,
    /// Folders are opened this many levels below the view root.
    pub detail: u16,
    /// A folder gets a header and children only if at least this big.
    pub header_min_w: i32,
    pub header_min_h: i32,
    /// A folder at least this big on screen opens whatever the detail level,
    /// so large folders never show as empty boxes (SpaceView does the same).
    pub open_min_w: i32,
    pub open_min_h: i32,
    /// Merge a folder holding one folder (plus less than this share of other
    /// data) into one tile titled `a / b`.
    pub chain_share: f64,
    /// Tile edges on whole cells only.
    pub snap_rows: bool,
    /// Room kept inside an open folder for a frame: columns on each side and
    /// subcells at the bottom.
    pub inset_x: i32,
    pub inset_bottom: i32,
    /// Children arrive in a fixed order (not by size): small ones are still
    /// gathered at the end, but the big ones keep their order.
    pub stable: bool,
}

impl Default for Params {
    fn default() -> Self {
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
            snap_rows: false,
            inset_x: 0,
            inset_bottom: 0,
            stable: false,
        }
    }
}

/// Identifies a tile across layouts, so the renderer can animate it.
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
        count: u32,
        weight: u64,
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

/// Lays out `root` in `area`. Tiles come parents first.
pub fn layout<S: Source>(src: &S, root: S::Key, weight: u64, area: Rect, p: &Params) -> Vec<Tile<S::Key>> {
    let mut l = Layouter {
        src,
        p,
        tiles: Vec::new(),
        kids: Vec::new(),
        weights: Vec::new(),
        frects: Vec::new(),
    };
    l.place(TileKey::Node(root), area, 0, None, weight, true);
    l.tiles
}

struct Layouter<'a, S: Source> {
    src: &'a S,
    p: &'a Params,
    tiles: Vec<Tile<S::Key>>,
    kids: Vec<Child<S::Key>>,
    weights: Vec<f64>,
    frects: Vec<FRect>,
}

impl<S: Source> Layouter<'_, S> {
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
        let idx = self.tiles.len();
        let TileKey::Node(k) = key else {
            self.tiles.push(Tile {
                key,
                parent,
                rect,
                depth,
                weight,
                kind: TileKind::Rest { count: 0, weight },
            });
            return;
        };
        if !is_dir {
            self.tiles.push(Tile {
                key,
                parent,
                rect,
                depth,
                weight,
                kind: TileKind::File,
            });
            return;
        }
        let is_root = depth == 0;
        let roomy = rect.w >= self.p.open_min_w && rect.h >= self.p.open_min_h;
        let wants_open = (depth < self.p.detail || roomy || self.src.force_open(k)) && !self.src.keep_closed(k);
        let big = is_root || (rect.w >= self.p.header_min_w && rect.h >= self.p.header_min_h);
        // Only a folder that opens gets a header; a closed one is labelled like a file.
        let (header, content) = if is_root || !(wants_open && big) {
            (None, rect)
        } else {
            let hy = rect.y + (rect.y & 1);
            let header = Rect::new(rect.x, hy, rect.w, 2);
            let (ix, ib) = (self.p.inset_x, self.p.inset_bottom);
            (
                Some(header),
                Rect::new(
                    rect.x + ix,
                    hy + 2,
                    (rect.w - 2 * ix).max(0),
                    (rect.bottom() - hy - 2 - ib).max(0),
                ),
            )
        };
        self.tiles.push(Tile {
            key,
            parent,
            rect,
            depth,
            weight,
            kind: TileKind::Dir {
                header,
                content,
                open: false,
                chain: Vec::new(),
            },
        });
        if !(wants_open && big) || content.h < self.p.min_h {
            return;
        }
        // Merge chains of folders that each hold just one folder.
        let mut at = k;
        let mut chain = Vec::new();
        let mut kids = std::mem::take(&mut self.kids);
        loop {
            kids.clear();
            self.src.children(at, &mut kids);
            if is_root || kids.is_empty() || !kids[0].is_dir || self.src.keep_closed(kids[0].key) {
                break;
            }
            let total: u64 = kids.iter().map(|c| c.weight).sum();
            let rest = total - kids[0].weight;
            if (rest as f64) > self.p.chain_share * total as f64 {
                break;
            }
            at = kids[0].key;
            chain.push(at);
        }
        if let TileKind::Dir { chain: c, open, .. } = &mut self.tiles[idx].kind {
            *c = chain;
            *open = !kids.is_empty();
        }
        if kids.is_empty() {
            self.kids = kids;
            return;
        }
        let total: u64 = kids.iter().map(|c| c.weight).sum();
        let area = content.w as f64 * content.h as f64;
        let min_area = (self.p.min_w * self.p.min_h) as f64;
        if self.p.stable {
            // Big enough ones first, in their own order; the small ones after.
            let big = |c: &Child<S::Key>| area * c.weight as f64 / total.max(1) as f64 >= min_area;
            kids.sort_by_key(|c| !big(c));
        }
        let mut shown = kids
            .iter()
            .take_while(|c| area * c.weight as f64 / total as f64 >= min_area)
            .count();
        // A single leftover is drawn as itself rather than as "1 smaller item".
        if kids.len() - shown == 1 {
            shown += 1;
        }
        let rest: u64 = kids[shown..].iter().map(|c| c.weight).sum();
        let rest_count = (kids.len() - shown) as u32;
        self.weights.clear();
        self.weights.extend(kids[..shown].iter().map(|c| c.weight as f64));
        if rest_count > 0 {
            self.weights.push(rest as f64);
        }
        let fr = content.to_f();
        let mut frects = std::mem::take(&mut self.frects);
        match self.p.algorithm {
            Algorithm::Squarified => split::squarify(&self.weights, fr, self.p.aspect, self.p.ratio, &mut frects),
            Algorithm::SpaceMonger => split::bisect(&self.weights, fr, self.p.aspect, &mut frects),
        }
        let placed: Vec<(Child<S::Key>, Rect)> = kids[..shown]
            .iter()
            .zip(frects.iter())
            .map(|(c, f)| (*c, Rect::snapped(*f, self.p.snap_rows)))
            .collect();
        let rest_rect = (rest_count > 0).then(|| Rect::snapped(frects[shown], self.p.snap_rows));
        self.frects = frects;
        self.kids = kids;
        for (c, r) in placed {
            self.place(TileKey::Node(c.key), r, depth + 1, Some(idx), c.weight, c.is_dir);
        }
        if let Some(r) = rest_rect.filter(|r| !r.is_empty()) {
            self.tiles.push(Tile {
                key: TileKey::Rest(at),
                parent: Some(idx),
                rect: r,
                depth: depth + 1,
                weight: rest,
                kind: TileKind::Rest {
                    count: rest_count,
                    weight: rest,
                },
            });
        }
    }
}

#[cfg(test)]
mod tests;
