use std::collections::{HashMap, HashSet};

use ratatui::buffer::Buffer;
use ratatui::style::Color;
use tss_scan::DirId;

use super::*;
use crate::color::Rgb;
use crate::model::View;
use crate::strings::STRINGS;
use crate::testing::scanned;
use crate::theme::{Look, Palette, Terminal, Theme};

const CELLS: Cells = Cells {
    x: 0,
    y: 0,
    width: 120,
    height: 40,
};

/// The map of the scanned tree's root, drawn with `theme`, with `selected`
/// chosen.
fn draw(tree: &Tree, theme: &Theme, selected: Option<Item>) -> (Treemap, Buffer) {
    let mut map = Treemap::new();
    map.update(
        View::new(tree, None, 0),
        DirId::ROOT,
        CELLS,
        MapSettings::default(),
        &HashSet::new(),
        0.0,
        false,
    );
    let mut buf = Buffer::empty(CELLS);
    let ctx = PaintCtx {
        theme,
        words: &STRINGS,
        selected,
        hover: None,
        now: 10.0,
        lit: None,
        marks: &std::collections::BTreeSet::new(),
    };
    map.render(&mut buf, tree, &ctx);
    (map, buf)
}

fn rgb(c: Color) -> Option<Rgb> {
    match c {
        Color::Rgb(r, g, b) => Some(Rgb(r, g, b)),
        _ => None,
    }
}

/// A file's tile at least `w` columns by `h` rows.
fn file_tile(map: &Treemap, w: i32, h: i32) -> Tile<Item> {
    map.tiles()
        .iter()
        .find(|t| matches!(t.kind, TileKind::File) && t.rect.w >= w && t.rect.h >= h * 2)
        .cloned()
        .expect("a big enough file")
}

#[test]
fn every_cell_of_the_map_is_painted_and_no_name_reaches_the_terminal_raw() {
    // Arrange
    let engine = scanned(3, 3_000);
    let tree = engine.tree().expect("a tree");

    // Act
    let (_, buf) = draw(tree, &Theme::new(Look::default(), Terminal::default()), None);

    // Assert
    for cell in buf.content() {
        assert!(rgb(cell.bg).is_some(), "a cell with no colour: {cell:?}");
        assert!(!cell.symbol().chars().any(char::is_control), "{:?}", cell.symbol());
    }
}

#[test]
fn a_tile_is_lit_along_its_left_edge_and_darker_inside_it() {
    // Arrange
    let engine = scanned(4, 3_000);
    let tree = engine.tree().expect("a tree");
    let (map, buf) = draw(tree, &Theme::new(Look::default(), Terminal::default()), None);
    let t = file_tile(&map, 8, 4);
    let row = t.rect.y as u16 / 2 + 2;

    // Act: the cell on its left edge, and one in the middle of it.
    let edge = &buf[(t.rect.x as u16, row)];
    let inside = &buf[((t.rect.x + t.rect.w / 2) as u16, row)];

    // Assert: the left half of the edge cell is the light edge, as bright
    // as the bevel makes it over the tile's face.
    assert_eq!(edge.symbol(), "▌", "{edge:?}");
    let (light, face) = (rgb(edge.fg).expect("colour"), rgb(inside.bg).expect("colour"));
    let lift = light.lightness() - face.lightness();
    assert!(
        (lift - Theme::BEVEL_LIGHT).abs() < 0.01,
        "{light:?} over {face:?}: {lift}"
    );
}

#[test]
fn spotlight_dims_every_tile_but_the_chosen_one() {
    // Arrange
    let engine = scanned(5, 3_000);
    let tree = engine.tree().expect("a tree");
    let theme = Theme::new(Look::default(), Terminal::default());
    let (map, plain) = draw(tree, &theme, None);
    let chosen = file_tile(&map, 8, 4);
    let other = map
        .tiles()
        .iter()
        .find(|t| t.depth > 0 && t.rect.intersect(chosen.rect).is_empty() && t.rect.w >= 6 && t.rect.h >= 6)
        .cloned()
        .expect("another tile");
    let middle = |t: &Tile<Item>| ((t.rect.x + t.rect.w / 2) as u16, (t.rect.y + t.rect.h / 2) as u16 / 2);

    // Act
    let (_, lit) = draw(tree, &theme, chosen.node());

    // Assert
    let at = |buf: &Buffer, p: (u16, u16)| rgb(buf[p].bg).expect("colour");
    assert_eq!(
        at(&lit, middle(&chosen)),
        at(&plain, middle(&chosen)),
        "the chosen tile changed"
    );
    let (before, after) = (at(&plain, middle(&other)), at(&lit, middle(&other)));
    assert!(after.lightness() < before.lightness() - 0.05, "{before:?} -> {after:?}");
}

#[test]
fn where_shades_cant_be_shown_the_map_has_ascii_lines_and_no_blocks_or_braille() {
    for terminal in [
        Terminal {
            palette: Palette::Ansi16,
            ascii: false,
        },
        Terminal {
            palette: Palette::Rgb,
            ascii: true,
        },
    ] {
        // Arrange
        let engine = scanned(6, 3_000);
        let tree = engine.tree().expect("a tree");

        // Act
        let (_, buf) = draw(tree, &Theme::new(Look::default(), terminal), None);

        // Assert
        let symbols: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(symbols.contains('!') && symbols.contains('_'), "{terminal:?}: no lines");
        let fancy: Vec<char> = symbols
            .chars()
            .filter(|&c| ('\u{2800}'..='\u{28FF}').contains(&c) || ('\u{2500}'..='\u{257F}').contains(&c) || c == '…')
            .collect();
        assert!(fancy.is_empty(), "{terminal:?}: {fancy:?}");
    }
}

#[test]
fn the_tiles_show_the_names_the_tree_holds() {
    // Arrange
    let engine = scanned(7, 3_000);
    let tree = engine.tree().expect("a tree");

    // Act
    let (map, _) = draw(tree, &Theme::new(Look::default(), Terminal::default()), None);

    // Assert
    let t = file_tile(&map, 4, 1);
    let item = t.node().expect("a file");
    let want = model::entry(tree, item).expect("in the tree").name.to_vec();
    assert_eq!(map.info(item).map(|i| i.name.as_bytes().to_vec()), Some(want));
}

/// A tree whose folder `a/mixed` holds one 2 GiB video and 3,000 photos of
/// 1 MiB, nearly 3 GiB of them, and whose folder `a/films` holds videos
/// only.
fn mixed_tree() -> Tree {
    use tss_scan::{DirStatus, EntryBatch, EntryFlags, EntryKind, RawEntry};
    let raw = |kind, allocated: u64| RawEntry {
        kind,
        flags: EntryFlags::STATTED,
        allocated,
        apparent: allocated,
        links: 1,
        ..RawEntry::default()
    };
    let mut tree = Tree::new(b"top", &raw(EntryKind::Dir, 0));
    let (a, mixed, films) = (DirId(1), DirId(2), DirId(3));
    let mut top = EntryBatch::default();
    top.push(b"a", raw(EntryKind::Dir, 0));
    tree.apply_chunk(DirId::ROOT, &top, &[a]);
    let mut inside = EntryBatch::default();
    inside.push(b"mixed", raw(EntryKind::Dir, 0));
    inside.push(b"films", raw(EntryKind::Dir, 0));
    tree.apply_chunk(a, &inside, &[mixed, films]);
    let mut photos = EntryBatch::default();
    photos.push(b"holiday.mkv", raw(EntryKind::File, 2 << 30));
    for i in 0..3_000 {
        photos.push(format!("img{i}.jpg").as_bytes(), raw(EntryKind::File, 1 << 20));
    }
    tree.apply_chunk(mixed, &photos, &[]);
    let mut videos = EntryBatch::default();
    for i in 0..3 {
        videos.push(format!("film{i}.mp4").as_bytes(), raw(EntryKind::File, 1 << 30));
    }
    tree.apply_chunk(films, &videos, &[]);
    for d in [mixed, films, a, DirId::ROOT] {
        tree.close_dir(d, DirStatus::Listed);
    }
    tree
}

#[test]
fn a_closed_folder_takes_the_colour_of_what_fills_most_of_it_not_of_its_biggest_file() {
    // Arrange
    let tree = mixed_tree();
    let view = View::new(&tree, None, 0);

    // Act
    let got = [dominant_class(view, DirId(2)), dominant_class(view, DirId(3))];

    // Assert: 3,000 MiB of photos outweigh the 2 GiB video read first.
    assert_eq!(got, [Some(FileClass::Image), Some(FileClass::Video)]);
}

#[test]
fn in_purple_no_folders_colour_is_worked_out_and_in_type_colouring_each_closed_ones_is() {
    // Arrange: 300 small folders of photos, too small to open.
    use tss_scan::{DirStatus, EntryBatch, EntryFlags, EntryKind, RawEntry};
    let raw = |kind, allocated: u64| RawEntry {
        kind,
        flags: EntryFlags::STATTED,
        allocated,
        apparent: allocated,
        links: 1,
        ..RawEntry::default()
    };
    let mut tree = Tree::new(b"top", &raw(EntryKind::Dir, 0));
    let folders: Vec<DirId> = (1..=300).map(DirId).collect();
    let mut top = EntryBatch::default();
    for i in 0..300 {
        top.push(format!("album{i}").as_bytes(), raw(EntryKind::Dir, 0));
    }
    tree.apply_chunk(DirId::ROOT, &top, &folders);
    for &d in &folders {
        let mut photos = EntryBatch::default();
        photos.push(b"a.jpg", raw(EntryKind::File, 1 << 20));
        tree.apply_chunk(d, &photos, &[]);
        tree.close_dir(d, DirStatus::Listed);
    }
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    let settings = |folder_colours| MapSettings {
        folder_colours,
        ..MapSettings::default()
    };
    let (mut purple, mut typed) = (Treemap::new(), Treemap::new());

    // Act
    purple.update(
        View::new(&tree, None, 0),
        DirId::ROOT,
        CELLS,
        settings(false),
        &HashSet::new(),
        0.0,
        false,
    );
    typed.update(
        View::new(&tree, None, 0),
        DirId::ROOT,
        CELLS,
        settings(true),
        &HashSet::new(),
        0.0,
        false,
    );

    // Assert
    let closed: Vec<DirId> = typed
        .tiles()
        .iter()
        .filter_map(|t| match (&t.kind, t.key) {
            (TileKind::Dir { open: false, .. }, TileKey::Node(Item::Dir(d))) => Some(d),
            _ => None,
        })
        .collect();
    assert!(!closed.is_empty(), "closed folders on the map");
    assert!(purple.dominant.is_empty());
    for d in closed {
        assert_eq!(
            typed.dominant.get(&d).and_then(|x| x.class),
            Some(FileClass::Image),
            "{d:?}"
        );
    }
}

/// How far `a` is from `b`, corner by corner.
fn apart(a: FRect, b: FRect) -> f64 {
    (a.x0 - b.x0).abs() + (a.y0 - b.y0).abs() + (a.x1 - b.x1).abs() + (a.y1 - b.y1).abs()
}

#[test]
fn a_morph_moves_every_tile_steadily_to_its_place_and_ends() {
    // Arrange: the map squarified, drawn, then laid out SpaceMonger's way,
    // which moves nearly every tile.
    let engine = scanned(5, 3_000);
    let tree = engine.tree().expect("a tree");
    let theme = Theme::new(Look::default(), Terminal::default());
    let marks = std::collections::BTreeSet::new();
    let ctx = |now| PaintCtx {
        theme: &theme,
        words: &STRINGS,
        selected: None,
        hover: None,
        now,
        lit: None,
        marks: &marks,
    };
    let settings = |algorithm| MapSettings {
        algorithm,
        detail: 2,
        ..MapSettings::default()
    };
    let mut map = Treemap::new();
    let view = View::new(tree, None, 0);
    map.update(
        view,
        DirId::ROOT,
        CELLS,
        settings(Algorithm::Squarified),
        &HashSet::new(),
        0.0,
        false,
    );
    map.render(&mut Buffer::empty(CELLS), tree, &ctx(0.0));
    map.update(
        view,
        DirId::ROOT,
        CELLS,
        settings(Algorithm::SpaceMonger),
        &HashSet::new(),
        1.0,
        false,
    );
    let target: HashMap<Key, FRect> = map.tiles().iter().map(|t| (t.key, FRect::from(t.rect))).collect();

    // Act: frames on a virtual clock, through the morph and past it.
    let frames: Vec<Vec<DrawTile>> = (0..=20).map(|i| map.frame_tiles(1.0 + f64::from(i) * 0.02)).collect();

    // Assert: tiles move, every one that stays gets no farther from its
    // place, and each frame after the morph is the layout itself.
    let moving = frames[1]
        .iter()
        .filter(|d| target.get(&d.key).is_some_and(|&g| apart(d.rect, g) > 1.0))
        .count();
    assert!(moving > 10, "only {moving} tiles move");
    for (key, &goal) in &target {
        let mut last = f64::INFINITY;
        for f in &frames {
            if let Some(d) = f.iter().find(|d| d.key == *key) {
                let now = apart(d.rect, goal);
                assert!(now <= last + 1e-9, "{key:?} moved away: {last} then {now}");
                last = now;
            }
        }
        assert!(last < 1e-9, "{key:?} isn't in place at the end");
    }
    assert!(!map.animating(1.0 + MORPH_SECS + FLASH_SECS));
    let settled = frames.last().expect("frames");
    assert_eq!(settled.len(), map.tiles().len(), "nothing left over from before");
    assert!(settled.iter().all(|d| d.alpha >= 1.0));
}

#[test]
fn a_folded_folder_is_hatched_on_the_diagonals_and_nowhere_else() {
    // Arrange: the biggest folder at the top folded, as the memory limit
    // folds one.
    let finished = scanned(6, 3_000).finish().expect("finished");
    let tss_engine::Kept::Tree(mut tree) = finished.kept else {
        unreachable!("kept the tree")
    };
    let big = tree
        .children(DirId::ROOT)
        .max_by_key(|&d| tree.totals(d).allocated)
        .expect("a folder at the top");
    assert!(tree.fold(big));

    // Act
    let (map, buf) = draw(&tree, &Theme::new(Look::default(), Terminal::default()), None);

    // Assert: in the tile's lower half, clear of its edges and its name,
    // a cell holds a darker pixel exactly where a hatch diagonal crosses it
    // ((x + y) % 8 == 0 for pixels, 2 by 2 a cell).
    let t = map
        .tiles()
        .iter()
        .find(|t| t.node() == Some(Item::Dir(big)))
        .expect("the folded folder's tile");
    let (left, right) = (t.rect.x as u16 + 1, (t.rect.x + t.rect.w) as u16 - 1);
    let (top, bottom) = (
        (t.rect.y + t.rect.h / 2) as u16 / 2,
        (t.rect.y + t.rect.h) as u16 / 2 - 1,
    );
    assert!(
        right > left + 4 && bottom > top + 2,
        "a tile big enough to look inside: {:?}",
        t.rect
    );
    let mut hatched = 0;
    for y in top..bottom {
        for x in left..right {
            let cell = &buf[(x, y)];
            let on = matches!((u32::from(x) + u32::from(y)) % 4, 0 | 3);
            let (fg, bg) = (rgb(cell.fg), rgb(cell.bg).expect("colour"));
            let two = cell.symbol() != " " && fg.is_some_and(|fg| fg != bg);
            assert_eq!(two, on, "cell ({x}, {y}): {cell:?}");
            if two {
                let drop = (fg.expect("colour").lightness() - bg.lightness()).abs();
                assert!((drop - Theme::HATCH).abs() < 0.02, "cell ({x}, {y}): {drop}");
                hatched += 1;
            }
        }
    }
    assert!(hatched > 3, "{hatched} hatched cells");
}

#[test]
fn dominant_class_handles_staged_folder_with_out_of_order_largest_places() {
    // Arrange: an open (staged) subfolder whose second file is larger than its first,
    // so largest_files returns [1, 0] (previously panicked with `0 - 1` underflow in debug!).
    let dir_e = tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        flags: tss_scan::EntryFlags::STATTED,
        inode: 1,
        device: 1,
        ..tss_scan::RawEntry::default()
    };
    let mut tree = tss_tree::Tree::new(b"root", &dir_e);
    let mut root_b = tss_scan::EntryBatch::default();
    root_b.push(b"sub", tss_scan::RawEntry { inode: 2, ..dir_e });
    tree.apply_chunk(DirId::ROOT, &root_b, &[DirId(1)]);
    let mut sub_b = tss_scan::EntryBatch::default();
    sub_b.push(
        b"small.txt",
        tss_scan::RawEntry {
            kind: tss_scan::EntryKind::File,
            flags: tss_scan::EntryFlags::STATTED,
            links: 1,
            allocated: 4096,
            apparent: 100,
            inode: 3,
            device: 1,
            ..tss_scan::RawEntry::default()
        },
    );
    sub_b.push(
        b"big.jpg",
        tss_scan::RawEntry {
            kind: tss_scan::EntryKind::File,
            flags: tss_scan::EntryFlags::STATTED,
            links: 1,
            allocated: 65536,
            apparent: 60000,
            inode: 4,
            device: 1,
            ..tss_scan::RawEntry::default()
        },
    );
    // Keep DirId(1) STAGED (not closed) so largest_files returns [1, 0]!
    tree.apply_chunk(DirId(1), &sub_b, &[]);

    // Act & Assert
    let view = View::new(&tree, None, 0);
    assert_eq!(dominant_class(view, DirId(1)), Some(FileClass::Image));
}
