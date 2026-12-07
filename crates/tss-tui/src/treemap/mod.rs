//! Tab 1, the treemap (plan, section 7): the folder on screen laid out with
//! `tss-layout`, every change morphing from the old layout to the new, and
//! tiles painted flat with a fine bevel, in the look the playground's
//! `accepted` pages settled.
//!
//! While the scan runs, the layout is stable: folders keep their rows and
//! tiles grow in place. When it ends, the map morphs once to a fresh
//! squarified layout. Zooming isn't animated; the view switches straight
//! to the new folder (section 7.5).

mod canvas;
mod paint;

use std::cell::RefCell;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect as Cells;
use tss_filter::FileClass;
use tss_layout::{
    Algorithm, Child, Direction, FRect, Grid, Layouter, Params, Rect, Rest, Source, Tile, TileKey, TileKind,
};
use tss_scan::{DirId, names};
use tss_tree::{DirFlags, Tree};

use crate::color::Rgb;
use crate::model::{self, Flags, Item, View};

pub use paint::PaintCtx;

pub type Key = TileKey<Item>;

/// How long a layout morphs to the next, in seconds.
const MORPH_SECS: f64 = 0.26;

/// How long a tile glows after its size changed, in seconds.
const FLASH_SECS: f64 = 0.7;

/// Layouts that only follow the scan's data come at most this often.
const DATA_LAYOUT_SECS: f64 = 0.1;

/// The settings that change the layout (plan, section 8.8).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapSettings {
    pub algorithm: Algorithm,
    /// Levels the map opens below the folder on screen.
    pub detail: u16,
    /// A subcell's height over its width, in pixels: half the cell's.
    pub aspect: f64,
    /// Closed folders take the colour of what fills most of them, which
    /// takes working out: in Type colouring, not in Purple. It follows the
    /// look, and isn't saved.
    pub folder_colours: bool,
}

impl Default for MapSettings {
    fn default() -> MapSettings {
        MapSettings {
            algorithm: Algorithm::Squarified,
            detail: 3,
            aspect: 1.05,
            folder_colours: false,
        }
    }
}

/// While a folder is being scanned, its colour is worked out again at most
/// this often.
const DOMINANT_SECS: f64 = 1.0;

/// What a tile shows of its item, gathered while laying out.
#[derive(Clone, Debug)]
pub(crate) struct Info {
    /// The name, made safe to print.
    pub name: Arc<str>,
    pub class: FileClass,
    pub flags: Flags,
}

/// A tile as drawn in one frame, maybe between two layouts.
#[derive(Clone, Debug)]
pub(crate) struct DrawTile {
    pub key: Key,
    pub rect: FRect,
    pub depth: i32,
    pub alpha: f64,
    pub kind: TileKind<Item>,
    pub weight: u64,
    pub dissolve: bool,
    /// Draw its text and use its place for the selection.
    pub labels: bool,
}

impl DrawTile {
    pub fn node(&self) -> Option<Item> {
        match self.key {
            TileKey::Node(n) => Some(n),
            TileKey::Rest(_) => None,
        }
    }

    pub fn is_dir(&self) -> bool {
        matches!(self.kind, TileKind::Dir { .. })
    }

    pub fn is_open(&self) -> bool {
        matches!(self.kind, TileKind::Dir { open: true, .. })
    }
}

/// What a layout was made from: when none of it changes, neither does the
/// layout.
#[derive(Clone, Debug, PartialEq)]
struct LayoutKey {
    version: u32,
    /// What the filter keeps.
    filter: u64,
    root: DirId,
    cells: Cells,
    settings: MapSettings,
    forced: Vec<DirId>,
    stable: bool,
}

#[derive(Clone, Debug)]
struct Morph {
    from: Vec<DrawTile>,
    start: f64,
}

/// What the next layout is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    /// A zoom: the view switches straight to the new folder.
    Zoom,
    /// The item is being deleted, and dissolves.
    Dissolve(Item),
}

/// The treemap: its layout, what it morphs from, and what glows.
#[derive(Debug, Default)]
pub struct Treemap {
    layouter: Layouter<Item>,
    tiles: Vec<Tile<Item>>,
    infos: HashMap<Item, Info>,
    cells: Cells,
    key: Option<LayoutKey>,
    morph: Option<Morph>,
    drawn: Vec<DrawTile>,
    grid: Grid,
    flashes: HashMap<Item, f64>,
    weights: HashMap<Key, u64>,
    last_layout: f64,
    pending: Option<Pending>,
    canvas: Vec<Rgb>,
    /// The class holding most bytes in each closed folder on screen, for its
    /// colour where folders take the colour of what fills them.
    dominant: HashMap<DirId, Dominant>,
}

/// A folder's dominant class, as it was for its version and the filter's,
/// worked out at `at`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Dominant {
    pub class: Option<FileClass>,
    version: u32,
    filter: u64,
    at: f64,
}

/// The tree, as the layout reads it.
struct LayoutSource<'a> {
    view: View<'a>,
    forced: &'a HashSet<DirId>,
    infos: RefCell<HashMap<Item, Info>>,
}

impl Source for LayoutSource<'_> {
    type Key = Item;

    fn children(&self, key: Item, most: usize, out: &mut Vec<Child<Item>>) -> Rest {
        let Item::Dir(dir) = key else {
            return Rest::default();
        };
        let (entries, rest) = self.view.largest(dir, most);
        let mut infos = self.infos.borrow_mut();
        for e in entries.iter().filter(|e| e.allocated > 0) {
            out.push(Child {
                key: e.item,
                weight: e.allocated,
                is_dir: e.is_dir(),
            });
            infos.insert(e.item, info(e));
        }
        Rest {
            count: rest.count,
            weight: rest.allocated,
        }
    }

    fn force_open(&self, key: Item) -> bool {
        matches!(key, Item::Dir(d) if self.forced.contains(&d))
    }

    fn keep_closed(&self, key: Item) -> bool {
        matches!(key, Item::Dir(d) if self.view.tree.flags(d).contains(DirFlags::UNREADABLE))
    }
}

fn info(e: &model::Entry<'_>) -> Info {
    Info {
        name: names::escape(&e.name).into(),
        class: e.class(),
        flags: e.flags,
    }
}

impl Treemap {
    pub fn new() -> Treemap {
        Treemap::default()
    }

    /// Lays out `root` in `cells` if anything the layout depends on changed:
    /// the tree below it, the filter, the screen, the settings, or the
    /// folders `forced` open. While `scanning`, layouts that only follow the
    /// data come at most ten times a second, and keep each folder's rows.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        view: View<'_>,
        root: DirId,
        cells: Cells,
        settings: MapSettings,
        forced: &HashSet<DirId>,
        now: f64,
        scanning: bool,
    ) {
        let mut f: Vec<DirId> = forced.iter().copied().collect();
        f.sort_unstable();
        let tree = view.tree;
        let key = LayoutKey {
            version: tree.version(root),
            filter: view.stamp(),
            root,
            cells,
            settings,
            forced: f,
            stable: scanning,
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        let only_data = self.key.as_ref().is_some_and(|k| {
            (k.filter, k.root, k.cells, k.settings, &k.forced, k.stable)
                == (key.filter, key.root, key.cells, key.settings, &key.forced, key.stable)
        });
        if only_data && self.pending.is_none() && now - self.last_layout < DATA_LAYOUT_SECS {
            return;
        }
        let area = Rect::new(0, 0, i32::from(cells.width), i32::from(cells.height) * 2);
        let params = Params {
            algorithm: settings.algorithm,
            detail: settings.detail,
            aspect: settings.aspect,
            stable: scanning,
            ..Params::default()
        };
        let source = LayoutSource {
            view,
            forced,
            infos: RefCell::new(HashMap::new()),
        };
        let mut infos_root = HashMap::new();
        let top = view.dir_entry(root);
        infos_root.insert(Item::Dir(root), info(&top));
        let tiles = self
            .layouter
            .layout(&source, Item::Dir(root), top.allocated, area, &params);
        let first = self.key.is_none() || self.cells != cells;
        self.key = Some(key);
        self.cells = cells;
        self.last_layout = now;
        self.infos = source.infos.into_inner();
        self.infos.extend(infos_root);

        // Tiles whose size changed while nothing was being scanned flash.
        let mut weights = HashMap::with_capacity(tiles.len());
        for t in &tiles {
            if let (TileKey::Node(n), false) = (t.key, scanning)
                && let Some(&old) = self.weights.get(&t.key)
                && old.abs_diff(t.weight) as f64 > old as f64 * 0.002
            {
                self.flashes.insert(n, now);
            }
            weights.insert(t.key, t.weight);
        }
        self.weights = weights;

        match self.pending.take() {
            Some(Pending::Zoom) => self.morph = None,
            pending if !first && !self.drawn.is_empty() => {
                let mut from = std::mem::take(&mut self.drawn);
                if let Some(Pending::Dissolve(gone)) = pending {
                    for d in &mut from {
                        if let TileKey::Node(k) | TileKey::Rest(k) = d.key
                            && contains(tree, gone, k)
                        {
                            d.dissolve = true;
                        }
                    }
                }
                self.morph = Some(Morph { from, start: now });
            }
            _ => self.morph = None,
        }
        // Earlier answers stay, so a tile leaving keeps its colour.
        if self.dominant.len() > 20_000 {
            self.dominant.clear();
        }
        // Worked out again only for a folder that changed since, and while
        // one is being scanned, only now and then.
        for t in tiles.iter().filter(|_| settings.folder_colours) {
            if let (TileKind::Dir { open: false, .. }, TileKey::Node(Item::Dir(d))) = (&t.kind, t.key) {
                let (version, filter) = (tree.version(d), view.stamp());
                let scanning = tree.flags(d).contains(DirFlags::SCANNING);
                if self.dominant.get(&d).is_none_or(|k| {
                    (k.version, k.filter) != (version, filter) && (!scanning || now - k.at >= DOMINANT_SECS)
                }) {
                    let class = dominant_class(view, d);
                    self.dominant.insert(
                        d,
                        Dominant {
                            class,
                            version,
                            filter,
                            at: now,
                        },
                    );
                }
            }
        }
        self.grid = Grid::new(&tiles, cells.width, cells.height);
        self.tiles = tiles;
    }

    /// The tree was replaced by a fresh scan of the same folder, whose
    /// folders have new ids: `to` gives each item's. The next layout starts
    /// afresh, and what changed size since flashes.
    pub fn renumber(&mut self, to: impl Fn(Item) -> Option<Item>) {
        self.weights = std::mem::take(&mut self.weights)
            .into_iter()
            .filter_map(|(k, w)| {
                let k = match k {
                    TileKey::Node(i) => TileKey::Node(to(i)?),
                    TileKey::Rest(i) => TileKey::Rest(to(i)?),
                };
                Some((k, w))
            })
            .collect();
        self.flashes.clear();
        self.infos.clear();
        self.dominant.clear();
        // Nothing laid out for the old ids stays to be pointed at or drawn
        // before the next layout.
        self.tiles.clear();
        self.drawn.clear();
        self.grid = Grid::default();
        self.morph = None;
        self.key = None;
        self.pending = Some(Pending::Zoom);
    }

    /// The next layout is a zoom: no morph.
    pub fn zoomed(&mut self) {
        self.pending = Some(Pending::Zoom);
    }

    /// `item` is being deleted: in the next layout it dissolves.
    pub fn dissolve(&mut self, item: Item) {
        self.pending = Some(Pending::Dissolve(item));
    }

    /// True while something on the map moves or glows.
    pub fn animating(&self, now: f64) -> bool {
        self.morph.as_ref().is_some_and(|m| now - m.start < MORPH_SECS)
            || self.flashes.values().any(|&t| now - t < FLASH_SECS)
    }

    /// True once a morph has run its time but its settled frame, which
    /// ends it, hasn't been drawn.
    pub fn settling(&self, now: f64) -> bool {
        self.morph.as_ref().is_some_and(|m| now - m.start >= MORPH_SECS)
    }

    pub fn tiles(&self) -> &[Tile<Item>] {
        &self.tiles
    }

    /// Where the map is on screen.
    pub fn cells(&self) -> Cells {
        self.cells
    }

    /// The item under a screen cell: the deepest tile there, or the folder
    /// whose small items are there.
    pub fn item_at(&self, col: u16, row: u16) -> Option<Item> {
        let c = self.cells;
        if !c.contains(ratatui::layout::Position::new(col, row)) {
            return None;
        }
        let i = self.grid.at(i32::from(col - c.x), i32::from(row - c.y))?;
        match self.tiles[i].key {
            TileKey::Node(n) => Some(n),
            // The "smaller" tile stands for the folder it is in, if that
            // folder is a tile of its own; the folder on screen isn't, and
            // choosing it would leave nothing for the arrows to move from.
            TileKey::Rest(n) => self.tiles.iter().any(|t| t.key == TileKey::Node(n)).then_some(n),
        }
    }

    /// The tile next to `from`'s on screen, in direction `d`.
    pub fn neighbour(&self, from: Item, d: Direction) -> Option<Item> {
        let i = self.tiles.iter().position(|t| t.key == TileKey::Node(from))?;
        let j = self.grid.neighbour(&self.tiles, i, d)?;
        self.tiles[j].node()
    }

    /// The items on screen, largest first: where the selection goes when it
    /// has none.
    pub fn first(&self) -> Option<Item> {
        self.tiles.iter().find(|t| t.depth == 1).and_then(Tile::node)
    }

    /// The tiles to draw at `now`, between the last layout and this one
    /// while a morph runs.
    fn frame_tiles(&mut self, now: f64) -> Vec<DrawTile> {
        let target = self.tiles.iter().map(|t| DrawTile {
            key: t.key,
            rect: FRect::from(t.rect),
            depth: i32::from(t.depth),
            alpha: 1.0,
            kind: t.kind.clone(),
            weight: t.weight,
            dissolve: false,
            labels: true,
        });
        let Some(m) = &self.morph else {
            return target.collect();
        };
        let p = (now - m.start) / MORPH_SECS;
        if p >= 1.0 {
            self.morph = None;
            return target.collect();
        }
        let e = ease_out_cubic(p);
        // In a stable layout every tile drifts a little as things grow; its
        // labels stay, since nothing jumps far enough to smear.
        let keep_labels = self.key.as_ref().is_some_and(|k| k.stable);
        let from: HashMap<Key, &DrawTile> = m.from.iter().map(|d| (d.key, d)).collect();
        let keys: HashSet<Key> = self.tiles.iter().map(|t| t.key).collect();
        let mut out: Vec<DrawTile> = Vec::with_capacity(self.tiles.len() + m.from.len());
        for f in m.from.iter().filter(|f| !keys.contains(&f.key)) {
            out.push(DrawTile {
                alpha: if f.dissolve { 1.0 - e } else { f.alpha * (1.0 - e) },
                labels: !f.dissolve && e < 0.45,
                ..f.clone()
            });
        }
        for mut t in target {
            match from.get(&t.key) {
                Some(f) => {
                    // Text on a moving tile smears across its neighbours; it
                    // shows on tiles that stay put, or once they have nearly
                    // settled.
                    let moved = (f.rect.x0 - t.rect.x0)
                        .abs()
                        .max((f.rect.y0 - t.rect.y0).abs())
                        .max((f.rect.x1 - t.rect.x1).abs())
                        .max((f.rect.y1 - t.rect.y1).abs());
                    t.labels = keep_labels || moved < 1.5 || e > 0.7;
                    t.rect = f.rect.lerp(t.rect, e);
                    t.alpha = f.alpha + (1.0 - f.alpha) * e;
                }
                None => {
                    t.rect = t.rect.center_point().lerp(t.rect, e);
                    t.alpha = e;
                    t.labels = e > 0.55;
                }
            }
            out.push(t);
        }
        out.sort_by_key(|d| d.depth);
        out
    }

    /// Paints the map into `buf` where the last `update` laid it out.
    pub fn render(&mut self, buf: &mut Buffer, tree: &Tree, ctx: &PaintCtx<'_>) {
        if self.cells.width == 0 || self.cells.height == 0 {
            return;
        }
        let draw = self.frame_tiles(ctx.now);
        let mut canvas = std::mem::take(&mut self.canvas);
        paint::paint(
            buf,
            self.cells,
            &draw,
            &mut canvas,
            tree,
            &self.infos,
            &self.flashes,
            &self.dominant,
            ctx,
        );
        self.flashes.retain(|_, &mut t| ctx.now - t < FLASH_SECS);
        self.canvas = canvas;
        self.drawn = draw;
    }

    /// The words the map's tiles show, for tests.
    #[cfg(test)]
    pub(crate) fn info(&self, item: Item) -> Option<&Info> {
        self.infos.get(&item)
    }
}

/// Fast start, gentle stop.
pub fn ease_out_cubic(t: f64) -> f64 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// True when `item` is `of` or inside it.
fn contains(tree: &Tree, of: Item, item: Item) -> bool {
    match (of, item) {
        (Item::Dir(o), Item::Dir(d) | Item::File { dir: d, .. }) => tree.is_within(d, o),
        (Item::File { .. }, _) => of == item,
    }
}

/// The class holding most bytes below `dir` of what shows, estimated from
/// a few hundred entries read largest first: the biggest folders are opened
/// before smaller ones, and in each its biggest files are read. The rest of
/// a folder's own bytes are in files no bigger than those, so they go to the
/// classes in proportion to how many of the files read each has: a folder of
/// one film and thousands of photos is the photos'.
fn dominant_class(view: View<'_>, dir: DirId) -> Option<FileClass> {
    /// Entries read in all, and files read in each folder.
    const LOOK: usize = 160;
    const FILES_EACH: usize = 16;
    let tree = view.tree;
    let mut by = [0f64; 12];
    let mut open = BinaryHeap::from([(view.allocated(dir), dir)]);
    let mut seen = 0usize;
    while seen < LOOK {
        let Some((size, d)) = open.pop() else {
            break;
        };
        let mut in_folders = 0u64;
        for c in view.children(d).take(LOOK) {
            let allocated = view.allocated(c);
            in_folders = in_folders.saturating_add(allocated);
            open.push((allocated, c));
            seen += 1;
        }
        let places = view.largest_files(d, FILES_EACH);
        seen += places.len();
        let (mut bytes, mut files) = ([0u64; 12], [0u32; 12]);
        // The places come largest first, mostly a run from the start, read
        // in one go; a folder's files still arriving may come in any order.
        let run = places
            .first()
            .zip(places.last())
            .filter(|_| places.windows(2).all(|w| w[1] == w[0] + 1));
        let mut count = |f: &tss_tree::File<'_>| {
            let class = model::file_entry(d, f).class() as usize;
            bytes[class] += f.allocated;
            files[class] += 1;
        };
        match run {
            Some((&a, &b)) => tree.files_at(d, a..b + 1).for_each(|f| count(&f)),
            None => places.iter().for_each(|&p| count(&tree.file(d, p))),
        }
        let read: u64 = bytes.iter().sum();
        let rest = size.saturating_sub(in_folders).saturating_sub(read) as f64;
        for ((total, &b), &n) in by.iter_mut().zip(&bytes).zip(&files) {
            *total += b as f64 + rest * f64::from(n) / places.len().max(1) as f64;
        }
    }
    let (i, &best) = by.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
    (best > 0.0).then(|| FileClass::FILES.get(i).copied().unwrap_or(FileClass::Other))
}

#[cfg(test)]
mod tests;
