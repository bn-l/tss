use std::collections::{HashMap, HashSet, VecDeque};

use proptest::prelude::*;

use super::*;

/// A tiny in-memory tree: key -> (weight, children).
#[derive(Clone)]
struct Tree(HashMap<u32, (u64, Vec<u32>)>);

impl Source for Tree {
    type Key = u32;

    fn children(&self, key: u32, most: usize, out: &mut Vec<Child<u32>>) -> Rest {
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
        kids.sort_by_key(|c| (std::cmp::Reverse(c.weight), c.key));
        let left = kids.split_off(most.min(kids.len()));
        out.extend(kids);
        Rest {
            count: left.len() as u64,
            weight: left.iter().map(|c| c.weight).sum(),
        }
    }
}

/// The same tree, giving every child whatever the layout asks for.
struct Everything(Tree);

impl Source for Everything {
    type Key = u32;

    fn children(&self, key: u32, _most: usize, out: &mut Vec<Child<u32>>) -> Rest {
        self.0.children(key, usize::MAX, out)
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

fn lay<S: Source<Key = u32>>(src: &S, weight: u64, area: Rect, p: &Params) -> Vec<Tile<u32>> {
    Layouter::default().layout(src, 0, weight, area, p)
}

/// Every child of the root, down to single subcells.
fn fine() -> Params {
    Params {
        min_w: 1,
        min_h: 1,
        snap_rows: false,
        ..Params::default()
    }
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
        rows in any::<bool>(),
    ) {
        // Arrange
        let tree = flat(&weights);
        let area = Rect::new(0, 0, w, h * 2);
        let p = Params { snap_rows: rows, ..fine() };

        // Act
        let tiles = lay(&tree, weights.iter().sum(), area, &p);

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
        let p = Params { algorithm: Algorithm::SpaceMonger, ..fine() };

        // Act
        let tiles = lay(&tree, weights.iter().sum(), area, &p);

        // Assert
        assert_tiles_cover(&tiles, area);
    }

    #[test]
    fn with_rows_snapped_every_edge_lies_on_a_whole_row(
        weights in prop::collection::vec(1u64..1_000_000, 1..40),
        w in 20i32..240, h in 10i32..70,
    ) {
        // Arrange
        let tree = flat(&weights);

        // Act
        let tiles = lay(&tree, weights.iter().sum(), Rect::new(0, 0, w, h * 2), &Params::default());

        // Assert
        for t in &tiles {
            prop_assert!(t.rect.y % 2 == 0 && t.rect.h % 2 == 0, "{:?}", t.rect);
        }
    }

    #[test]
    fn areas_follow_weights(weights in prop::collection::vec(1_000u64..1_000_000, 2..12)) {
        // Arrange
        let tree = flat(&weights);
        let area = Rect::new(0, 0, 400, 200);
        let total: u64 = weights.iter().sum();

        // Act
        let tiles = lay(&tree, total, area, &fine());

        // Assert: within rounding of one subcell around the perimeter.
        for t in tiles.iter().filter(|t| t.parent == Some(0)) {
            let want = area.area() as f64 * t.weight as f64 / total as f64;
            let slack = 2.0 * f64::from(t.rect.w + t.rect.h) + 2.0;
            prop_assert!((t.rect.area() as f64 - want).abs() <= slack,
                "tile {:?} area {} want {want:.1}", t.rect, t.rect.area());
        }
    }

    #[test]
    fn asking_for_the_largest_few_lays_out_as_giving_every_child(
        weights in prop::collection::vec(1u64..1_000_000, 1..3_000),
        w in 20i32..240, h in 10i32..70,
    ) {
        // Arrange
        let tree = flat(&weights);
        let area = Rect::new(0, 0, w, h * 2);
        let total = weights.iter().sum();

        // Act
        let few = lay(&tree, total, area, &Params::default());
        let all = lay(&Everything(tree), total, area, &Params::default());

        // Assert
        prop_assert_eq!(few, all);
    }

    #[test]
    fn in_the_stable_layout_tiles_move_little_while_sizes_grow(
        weights in prop::collection::vec(1_000u64..1_000_000, 2..12),
        growth in prop::collection::vec(0.0f64..0.05, 12),
    ) {
        // Arrange: a layout, then every size grown by up to 5%.
        let area = Rect::new(0, 0, 200, 100);
        let p = Params { stable: true, ..fine() };
        let mut layouter = Layouter::default();
        let before = layouter.layout(&flat(&weights), 0, weights.iter().sum(), area, &p);
        let grown: Vec<u64> = weights.iter().zip(&growth).map(|(&w, g)| w + (w as f64 * g) as u64).collect();

        // Act
        let after = layouter.layout(&flat(&grown), 0, grown.iter().sum(), area, &p);

        // Assert: no edge moves more than a tenth of the area, and a little
        // for rounding.
        let at = |tiles: &[Tile<u32>], key| tiles.iter().find(|t| t.key == key).map(|t| t.rect);
        for t in before.iter().filter(|t| t.parent == Some(0)) {
            let (a, b) = (t.rect, at(&after, t.key).expect("still shown"));
            for (from, to, room) in [(a.x, b.x, area.w), (a.right(), b.right(), area.w), (a.y, b.y, area.h), (a.bottom(), b.bottom(), area.h)] {
                prop_assert!((from - to).abs() <= room / 10 + 2, "{:?} moved to {:?}", a, b);
            }
        }
    }

    #[test]
    fn the_arrow_keys_reach_every_tile_from_any_tile(
        weights in prop::collection::vec(1u64..1_000_000, 1..40),
        w in 20i32..200, h in 10i32..60,
        algorithm in prop_oneof![Just(Algorithm::Squarified), Just(Algorithm::SpaceMonger)],
    ) {
        // Arrange
        let tree = flat(&weights);
        let (cols, rows) = (w as u16, h as u16);
        let p = Params { algorithm, ..Params::default() };
        let tiles = lay(&tree, weights.iter().sum(), Rect::new(0, 0, w, h * 2), &p);
        let grid = Grid::new(&tiles, cols, rows);
        let shown: HashSet<usize> = (0..tiles.len())
            .filter(|&i| tiles[i].depth == 1 && matches!(tiles[i].key, TileKey::Node(_)))
            .collect();

        for &start in &shown {
            // Act: every tile one press at a time from `start`.
            let mut seen = HashSet::from([start]);
            let mut queue = VecDeque::from([start]);
            while let Some(i) = queue.pop_front() {
                for d in [Direction::Left, Direction::Right, Direction::Up, Direction::Down] {
                    if let Some(j) = grid.neighbour(&tiles, i, d)
                        && seen.insert(j)
                    {
                        queue.push_back(j);
                    }
                }
            }

            // Assert
            prop_assert_eq!(&seen, &shown, "from tile {}", start);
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
    let tiles = lay(&tree, weights.iter().sum(), area, &Params::default());

    // Assert
    let rest: Vec<_> = tiles
        .iter()
        .filter(|t| matches!(t.kind, TileKind::Rest { .. }))
        .collect();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].kind, TileKind::Rest { count: 50 });
    assert_eq!(rest[0].weight, 50_000);
}

#[test]
fn a_folder_of_ten_million_files_is_asked_for_only_what_can_be_drawn() {
    // Arrange: a source that would give ten million children, counting how
    // many it was asked for.
    struct Huge(std::cell::Cell<usize>);
    impl Source for Huge {
        type Key = u32;
        fn children(&self, key: u32, most: usize, out: &mut Vec<Child<u32>>) -> Rest {
            if key != 0 {
                return Rest::default();
            }
            let n = most.min(10_000_000);
            self.0.set(self.0.get().max(n));
            out.extend((0..n as u32).map(|i| Child {
                key: i + 1,
                weight: 10_000_000 - u64::from(i),
                is_dir: false,
            }));
            Rest {
                count: 10_000_000 - n as u64,
                weight: (1..=(10_000_000 - n as u64)).sum(),
            }
        }
    }
    let src = Huge(std::cell::Cell::new(0));

    // Act
    let tiles = Layouter::default().layout(
        &src,
        0,
        (1..=10_000_000u64).sum(),
        Rect::new(0, 0, 250, 140),
        &Params::default(),
    );

    // Assert: no more than the screen has room for, and the rest in one tile.
    assert!(src.0.get() <= 250 * 140 / 8 + 1, "asked for {}", src.0.get());
    assert!(
        tiles
            .iter()
            .any(|t| matches!(t.kind, TileKind::Rest { count } if count > 9_000_000))
    );
}

#[test]
fn spacemonger_puts_the_largest_item_top_left() {
    // Arrange
    let tree = flat(&[500, 300, 120, 60, 20]);
    let area = Rect::new(0, 0, 120, 60);
    let p = Params {
        algorithm: Algorithm::SpaceMonger,
        ..fine()
    };

    // Act
    let tiles = lay(&tree, 1000, area, &p);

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
    let tiles = lay(&tree, 2000, Rect::new(0, 0, 120, 60), &Params::default());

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
    let p = Params {
        snap_rows: false,
        ..Params::default()
    };

    // Act
    let tiles = lay(&tree, 2000, Rect::new(0, 0, 40, 60), &p);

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

#[test]
fn the_stable_layout_starts_afresh_when_a_folder_shows_other_children() {
    // Arrange
    let area = Rect::new(0, 0, 200, 100);
    let p = Params { stable: true, ..fine() };
    let mut layouter = Layouter::default();
    layouter.layout(&flat(&[500, 300, 200]), 0, 1000, area, &p);

    // Act: a fourth child appears.
    let tiles = layouter.layout(&flat(&[500, 300, 200, 400]), 0, 1400, area, &p);

    // Assert: every child has a tile, and they still cover the area.
    assert_eq!(tiles.iter().filter(|t| t.parent == Some(0)).count(), 4);
    assert_tiles_cover(&tiles, area);
}

#[test]
fn the_grid_finds_the_deepest_tile_under_a_cell() {
    // Arrange: a folder holding two files, beside a file.
    let mut m = HashMap::new();
    m.insert(0, (2000, vec![1, 2]));
    m.insert(1, (1000, vec![3, 4]));
    m.insert(2, (1000, vec![]));
    m.insert(3, (500, vec![]));
    m.insert(4, (500, vec![]));
    let tiles = lay(&Tree(m), 2000, Rect::new(0, 0, 80, 40), &Params::default());
    let grid = Grid::new(&tiles, 80, 20);

    // Act
    let under: HashSet<TileKey<u32>> = (0..20)
        .flat_map(|row| (0..80).map(move |col| (col, row)))
        .filter_map(|(col, row)| grid.at(col, row))
        .map(|i| tiles[i].key)
        .collect();

    // Assert: the files, and the folder's header row, but never the root.
    for key in [TileKey::Node(1), TileKey::Node(2), TileKey::Node(3), TileKey::Node(4)] {
        assert!(under.contains(&key), "{key:?} under no cell");
    }
    assert!(!under.contains(&TileKey::Node(0)));
    assert_eq!(grid.at(80, 0), None);
    assert_eq!(grid.at(-1, 0), None);
}

#[test]
fn switching_spacemonger_to_squarified_with_stable_does_not_panic_and_produces_tiles() {
    // Arrange: run SpaceMonger first, then switch to Squarified with stable = true.
    let tree = flat(&[500, 300, 200]);
    let area = Rect::new(0, 0, 120, 60);
    let mut layouter = Layouter::default();
    let sm = Params {
        algorithm: Algorithm::SpaceMonger,
        stable: true,
        ..fine()
    };
    let sq = Params {
        algorithm: Algorithm::Squarified,
        stable: true,
        ..fine()
    };

    // Act
    let first = layouter.layout(&tree, 0, 1000, area, &sm);
    let second = layouter.layout(&tree, 0, 1000, area, &sq);

    // Assert
    assert_eq!(first.iter().filter(|t| t.parent == Some(0)).count(), 3);
    assert_eq!(second.iter().filter(|t| t.parent == Some(0)).count(), 3);
    assert_tiles_cover(&second, area);
}

#[test]
fn extreme_dynamic_range_zero_weights_and_empty_grid_tiles_stay_finite_and_valid() {
    // Case 1: squarify and resquarify with huge dynamic range (1e17 vs 1.0) and zero tail.
    let weights = [1e17, 1.0, 0.0];
    let r = FRect {
        x0: 0.0,
        y0: 0.0,
        x1: 100.0,
        y1: 50.0,
    };
    let mut out = Vec::new();
    let mut rows = Vec::new();
    split::squarify(&weights, r, 1.0, PHI, &mut out, &mut rows);
    assert_eq!(out.len(), weights.len());
    for fr in &out {
        assert!(
            fr.x0.is_finite() && fr.y0.is_finite() && fr.x1.is_finite() && fr.y1.is_finite(),
            "non-finite rect from squarify: {fr:?}"
        );
    }
    let mut out2 = Vec::new();
    split::resquarify(&[1e17, 1.0, 0.0], &rows, r, &mut out2);
    assert_eq!(out2.len(), weights.len());
    for fr in &out2 {
        assert!(
            fr.x0.is_finite() && fr.y0.is_finite() && fr.x1.is_finite() && fr.y1.is_finite(),
            "non-finite rect from resquarify: {fr:?}"
        );
    }

    // Case 2: Grid ignores empty odd-y tiles (h == 0) instead of overwriting the cell above.
    let tiles = vec![
        Tile {
            key: TileKey::Node(1u32),
            parent: None,
            rect: Rect::new(0, 0, 10, 4),
            depth: 1,
            weight: 100,
            kind: TileKind::File,
        },
        Tile {
            key: TileKey::Node(2u32),
            parent: None,
            rect: Rect::new(0, 1, 10, 0), // odd y, h == 0!
            depth: 1,
            weight: 1,
            kind: TileKind::File,
        },
    ];
    let grid = Grid::new(&tiles, 10, 2);
    assert_eq!(grid.at(0, 0), Some(0), "empty odd-y tile must not overwrite cell row 0");
}
