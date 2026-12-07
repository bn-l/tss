//! Which tile is under each cell, and which tile is next to another (plan,
//! section 7.6): the arrow keys move to whichever tile is next on screen in
//! that direction, not to the next item in a list (mapsize).

use crate::{Rect, Tile, TileKey};

/// A direction on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// The deepest tile under each cell of a layout, so finding the tile under
/// the mouse, or next to another, is a lookup.
#[derive(Clone, Debug, Default)]
pub struct Grid {
    cols: i32,
    rows: i32,
    /// Each cell's tile index plus one; 0 for none.
    cells: Vec<u32>,
}

impl Grid {
    /// The grid of `tiles`, laid out in `cols` by `rows` cells.
    pub fn new<K>(tiles: &[Tile<K>], cols: u16, rows: u16) -> Grid {
        let (cols_u, rows_u) = (usize::from(cols), usize::from(rows));
        let (cols, rows) = (i32::from(cols), i32::from(rows));
        let mut cells = vec![0; cols_u * rows_u];
        // Parents come first, so a deeper tile overwrites its parent.
        for (i, t) in tiles.iter().enumerate() {
            if t.rect.is_empty() {
                continue;
            }
            let (top, bottom) = cell_rows(t.rect);
            for row in top.max(0)..=bottom.min(rows - 1) {
                for col in t.rect.x.max(0)..t.rect.right().min(cols) {
                    cells[row as usize * cols_u + col as usize] = i as u32 + 1;
                }
            }
        }
        Grid { cols, rows, cells }
    }

    /// The deepest tile covering the cell at `col`, `row`.
    pub fn at(&self, col: i32, row: i32) -> Option<usize> {
        if col < 0 || row < 0 || col >= self.cols || row >= self.rows {
            return None;
        }
        self.cells[row as usize * self.cols as usize + col as usize]
            .checked_sub(1)
            .map(|i| i as usize)
    }

    /// The tile next to tile `from` in direction `d`: one no deeper than it,
    /// not around it, and not small items. First the tile just past its
    /// edge, at its middle or either end, as the eye looks; failing that,
    /// the nearest one anywhere that way, so every tile can be reached.
    pub fn neighbour<K: Copy>(&self, tiles: &[Tile<K>], from: usize, d: Direction) -> Option<usize> {
        let t = &tiles[from];
        let eligible = |j: usize| {
            j != from
                && tiles[j].depth > 0
                && tiles[j].depth <= t.depth
                && matches!(tiles[j].key, TileKey::Node(_))
                && !is_ancestor(tiles, j, from)
        };
        self.probe(tiles, from, d)
            .filter(|&j| eligible(j))
            .or_else(|| nearest(tiles, from, d, eligible))
    }

    /// The tile just past `from`'s edge in direction `d`, lifted to `from`'s
    /// depth.
    fn probe<K>(&self, tiles: &[Tile<K>], from: usize, d: Direction) -> Option<usize> {
        let t = &tiles[from];
        let r = t.rect;
        let (top, bottom) = cell_rows(r);
        let along: [i32; 3] = match d {
            Direction::Left | Direction::Right => [(top + bottom) / 2, top, bottom],
            Direction::Up | Direction::Down => [r.x + r.w / 2, r.x, r.right() - 1],
        };
        for a in along {
            for k in 1..4 {
                let (col, row) = match d {
                    Direction::Left => (r.x - k, a),
                    Direction::Right => (r.right() - 1 + k, a),
                    Direction::Up => (a, top - k),
                    Direction::Down => (a, bottom + k),
                };
                let Some(mut j) = self.at(col, row) else {
                    continue;
                };
                while tiles[j].depth > t.depth {
                    match tiles[j].parent {
                        Some(p) => j = p,
                        None => break,
                    }
                }
                if j != from
                    && !is_ancestor(tiles, j, from)
                    && tiles[j].depth > 0
                    && matches!(tiles[j].key, TileKey::Node(_))
                {
                    return Some(j);
                }
            }
        }
        None
    }
}

/// The first and last cell rows a tile covers any part of.
fn cell_rows(r: Rect) -> (i32, i32) {
    (r.y.div_euclid(2), (r.bottom() - 1).div_euclid(2))
}

/// True when tile `a` holds tile `b`.
fn is_ancestor<K>(tiles: &[Tile<K>], a: usize, b: usize) -> bool {
    std::iter::successors(tiles[b].parent, |&p| tiles[p].parent).any(|p| p == a)
}

/// Of the `eligible` tiles wholly past `from` in direction `d`, the nearest:
/// the smallest gap first, then one facing `from` over one off to the side,
/// then the one whose middle is closest to `from`'s, then the deepest.
fn nearest<K>(tiles: &[Tile<K>], from: usize, d: Direction, eligible: impl Fn(usize) -> bool) -> Option<usize> {
    let r = tiles[from].rect;
    (0..tiles.len())
        .filter(|&j| eligible(j))
        .filter_map(|j| {
            let o = tiles[j].rect;
            let (gap, overlap, offset) = match d {
                Direction::Right => (
                    o.x - r.right(),
                    span(r.y, r.bottom(), o.y, o.bottom()),
                    mid(o.y, o.h) - mid(r.y, r.h),
                ),
                Direction::Left => (
                    r.x - o.right(),
                    span(r.y, r.bottom(), o.y, o.bottom()),
                    mid(o.y, o.h) - mid(r.y, r.h),
                ),
                Direction::Down => (
                    o.y - r.bottom(),
                    span(r.x, r.right(), o.x, o.right()),
                    mid(o.x, o.w) - mid(r.x, r.w),
                ),
                Direction::Up => (
                    r.y - o.bottom(),
                    span(r.x, r.right(), o.x, o.right()),
                    mid(o.x, o.w) - mid(r.x, r.w),
                ),
            };
            (gap >= 0).then_some((gap, overlap <= 0, offset.abs(), std::cmp::Reverse(tiles[j].depth), j))
        })
        .min()
        .map(|(.., j)| j)
}

/// How far two ranges overlap; 0 or less when they don't.
fn span(a0: i32, a1: i32, b0: i32, b1: i32) -> i32 {
    a1.min(b1) - a0.max(b0)
}

/// Twice a range's middle, which keeps it whole.
fn mid(at: i32, len: i32) -> i32 {
    2 * at + len
}
