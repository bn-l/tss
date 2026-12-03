use std::collections::HashMap;

use proptest::prelude::*;

use super::*;

/// A tiny in-memory tree: key -> (weight, children).
struct Tree(HashMap<u32, (u64, Vec<u32>)>);

impl Source for Tree {
    type Key = u32;
    fn children(&self, key: u32, out: &mut Vec<Child<u32>>) {
        let mut kids: Vec<Child<u32>> = self.0[&key]
            .1
            .iter()
            .map(|&c| Child {
                key: c,
                weight: self.0[&c].0,
                is_dir: !self.0[&c].1.is_empty(),
            })
            .filter(|c| c.weight > 0)
            .collect();
        kids.sort_by_key(|c| std::cmp::Reverse(c.weight));
        out.extend(kids);
    }
}

/// Flat folder 0 holding files 1..=n with the given weights.
fn flat(weights: &[u64]) -> Tree {
    let mut m = HashMap::new();
    let ids: Vec<u32> = (1..=weights.len() as u32).collect();
    m.insert(0, (weights.iter().sum(), ids.clone()));
    for (i, w) in weights.iter().enumerate() {
        m.insert(ids[i], (*w, vec![]));
    }
    Tree(m)
}

/// Asserts the children of the root exactly tile `area`: no gaps, no overlaps.
fn assert_tiles_cover(tiles: &[Tile<u32>], area: Rect) {
    let mut grid = vec![0u8; (area.w * area.h) as usize];
    for t in tiles.iter().filter(|t| t.parent == Some(0)) {
        for y in t.rect.y..t.rect.bottom() {
            for x in t.rect.x..t.rect.right() {
                assert!(area.contains(x, y), "tile {:?} leaves the area", t.rect);
                grid[((y - area.y) * area.w + (x - area.x)) as usize] += 1;
            }
        }
    }
    let bad = grid.iter().filter(|&&c| c != 1).count();
    assert_eq!(bad, 0, "{bad} subcells covered zero or several times");
}

proptest! {
    #[test]
    fn squarified_children_cover_the_area_exactly(
        weights in prop::collection::vec(1u64..1_000_000, 1..60),
        w in 20i32..240, h in 10i32..140,
    ) {
        // Arrange
        let tree = flat(&weights);
        let area = Rect::new(0, 0, w, h);
        let p = Params { min_w: 1, min_h: 1, ..Params::default() };

        // Act
        let tiles = layout(&tree, 0, weights.iter().sum(), area, &p);

        // Assert
        assert_tiles_cover(&tiles, area);
    }

    #[test]
    fn spacemonger_children_cover_the_area_exactly(
        weights in prop::collection::vec(1u64..1_000_000, 1..60),
        w in 20i32..240, h in 10i32..140,
    ) {
        // Arrange
        let tree = flat(&weights);
        let area = Rect::new(0, 0, w, h);
        let p = Params { algorithm: Algorithm::SpaceMonger, min_w: 1, min_h: 1, ..Params::default() };

        // Act
        let tiles = layout(&tree, 0, weights.iter().sum(), area, &p);

        // Assert
        assert_tiles_cover(&tiles, area);
    }

    #[test]
    fn areas_follow_weights(weights in prop::collection::vec(1_000u64..1_000_000, 2..12)) {
        // Arrange
        let tree = flat(&weights);
        let area = Rect::new(0, 0, 400, 200);
        let total: u64 = weights.iter().sum();
        let p = Params { min_w: 1, min_h: 1, ..Params::default() };

        // Act
        let tiles = layout(&tree, 0, total, area, &p);

        // Assert: within rounding of one subcell around the perimeter.
        for t in tiles.iter().filter(|t| t.parent == Some(0)) {
            let want = area.area() as f64 * t.weight as f64 / total as f64;
            let slack = 2.0 * (t.rect.w + t.rect.h) as f64 + 2.0;
            prop_assert!((t.rect.area() as f64 - want).abs() <= slack,
                "tile {:?} area {} want {want:.1}", t.rect, t.rect.area());
        }
    }
}

#[test]
fn small_children_are_gathered_into_one_rest_tile() {
    // Arrange: one big file and fifty files each too small for a tile, though
    // together they fill a visible area.
    let mut weights = vec![1_000_000u64];
    weights.extend(std::iter::repeat_n(1_000, 50));
    let tree = flat(&weights);
    let area = Rect::new(0, 0, 80, 40);

    // Act
    let tiles = layout(&tree, 0, weights.iter().sum(), area, &Params::default());

    // Assert
    let rest: Vec<_> = tiles
        .iter()
        .filter(|t| matches!(t.kind, TileKind::Rest { .. }))
        .collect();
    assert_eq!(rest.len(), 1);
    assert!(matches!(rest[0].kind, TileKind::Rest { count: 50, .. }));
}

#[test]
fn spacemonger_puts_the_largest_item_top_left() {
    // Arrange
    let tree = flat(&[500, 300, 120, 60, 20]);
    let area = Rect::new(0, 0, 120, 60);
    let p = Params {
        algorithm: Algorithm::SpaceMonger,
        min_w: 1,
        min_h: 1,
        ..Params::default()
    };

    // Act
    let tiles = layout(&tree, 0, 1000, area, &p);

    // Assert
    let largest = tiles.iter().find(|t| t.key == TileKey::Node(1)).expect("largest tile");
    assert_eq!((largest.rect.x, largest.rect.y), (0, 0));
}

#[test]
fn chains_of_single_folders_merge_into_one_tile() {
    // Arrange: 0 -> 1 (dir) -> 2 (dir) -> 3, 4 (files); plus a sibling file 5 at the root.
    let mut m = HashMap::new();
    m.insert(0, (2000, vec![1, 5]));
    m.insert(1, (1000, vec![2]));
    m.insert(2, (1000, vec![3, 4]));
    m.insert(3, (600, vec![]));
    m.insert(4, (400, vec![]));
    m.insert(5, (1000, vec![]));
    let tree = Tree(m);

    // Act
    let tiles = layout(&tree, 0, 2000, Rect::new(0, 0, 120, 60), &Params::default());

    // Assert
    let t1 = tiles.iter().find(|t| t.key == TileKey::Node(1)).expect("folder tile");
    assert!(matches!(&t1.kind, TileKind::Dir { chain, open: true, .. } if chain == &vec![2]));
    assert!(
        tiles.iter().all(|t| t.key != TileKey::Node(2)),
        "the merged folder has no tile of its own"
    );
    assert!(tiles.iter().any(|t| t.key == TileKey::Node(3)));
}

#[test]
fn headers_start_on_a_whole_row() {
    // Arrange: a file 39 subcells tall above a folder, so the folder starts
    // on an odd subcell, half way down a cell.
    let mut m = HashMap::new();
    m.insert(0, (2000, vec![1, 2]));
    m.insert(1, (1300, vec![]));
    m.insert(2, (700, vec![3, 4]));
    m.insert(3, (350, vec![]));
    m.insert(4, (350, vec![]));
    let tree = Tree(m);

    // Act
    let tiles = layout(&tree, 0, 2000, Rect::new(0, 0, 40, 60), &Params::default());

    // Assert
    let folder = tiles
        .iter()
        .find(|t| t.key == TileKey::Node(2))
        .expect("the folder's tile");
    assert_eq!(
        folder.rect.y % 2,
        1,
        "the folder should start on an odd subcell: {:?}",
        folder.rect
    );
    let TileKind::Dir { header: Some(h), .. } = &folder.kind else {
        panic!("the folder should open with a header: {:?}", folder.kind);
    };
    assert_eq!(h.y % 2, 0, "its header starts mid-cell: {h:?}");
}
