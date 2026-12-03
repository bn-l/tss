//! Tab 1: the treemap. Lays out the current folder with `tss-layout`, morphs
//! between layouts, and paints tiles as shaded cushions on a subcell canvas.

use std::collections::{HashMap, HashSet};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect as CellRect;
use ratatui::style::{Color, Modifier, Style};
use tss_layout::{Algorithm, Child, Params, Rect, Source, Tile, TileKey, TileKind};
use tss_model::analysis::Safety;
use tss_model::{FileClass, Flags, NodeId, SizeMode, TreeRead};

use crate::anim::{Camera, Fr, Motion, ease_out_cubic};
use crate::color::{Lch, Rgb};
use crate::overline::OVERLINE;
use crate::text;
use crate::theme::{Border, Glyphs, Grid, Header, Ink, Label, Mark, Select, SizeMark, Small, Surface, Theme};

pub type Key = TileKey<NodeId>;

/// What tile colours mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ColorBy {
    #[default]
    Type,
    Age,
    Depth,
    Smart,
    Dupes,
}

impl ColorBy {
    pub fn label(self) -> &'static str {
        match self {
            ColorBy::Type => "type",
            ColorBy::Age => "age",
            ColorBy::Depth => "depth",
            ColorBy::Smart => "smart",
            ColorBy::Dupes => "duplicates",
        }
    }

    pub fn next(self) -> ColorBy {
        match self {
            ColorBy::Type => ColorBy::Age,
            ColorBy::Age => ColorBy::Depth,
            ColorBy::Depth => ColorBy::Smart,
            ColorBy::Smart => ColorBy::Dupes,
            ColorBy::Dupes => ColorBy::Type,
        }
    }
}

/// Settings that change the layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapSettings {
    pub algorithm: Algorithm,
    pub detail: u16,
    pub size_mode: SizeMode,
    pub aspect: f64,
    /// Tile edges on whole cells (set from the theme's style).
    pub snap_rows: bool,
    /// Keep room inside open folders for a frame (set from the theme's style).
    pub framed: bool,
    /// Animate zooming in and out; other changes still morph.
    pub zoom_anim: bool,
    /// Children in scan order, not by size (set from the theme's style).
    pub stable: bool,
    /// The smallest tile drawn on its own, in columns and half rows; smaller
    /// ones join the "N smaller" tile (set from the theme's style).
    pub min_tile: (i32, i32),
}

impl Default for MapSettings {
    fn default() -> Self {
        MapSettings {
            algorithm: Algorithm::Squarified,
            detail: 3,
            size_mode: SizeMode::Disk,
            aspect: 1.05,
            snap_rows: false,
            framed: false,
            stable: false,
            zoom_anim: true,
            min_tile: (4, 2),
        }
    }
}

/// Facts the painter needs from the rest of the app.
pub struct PaintCtx<'a> {
    pub theme: &'a Theme,
    pub selected: Option<NodeId>,
    pub hover: Option<NodeId>,
    pub color_by: ColorBy,
    pub now: f64,
    /// "Now" for ages, in seconds since 1970.
    pub epoch_now: i64,
    pub size_mode: SizeMode,
    /// Matches of the Smart tab: safety, and whether ticked.
    pub smart: &'a HashMap<NodeId, (Safety, bool)>,
    /// Members of duplicate groups: true for the proposed original.
    pub dupes: &'a HashMap<NodeId, bool>,
    /// Nodes that a filter or search lights; everything else dims. None
    /// lights all.
    pub lit: Option<&'a HashSet<NodeId>>,
}

/// A tile as drawn in one frame, possibly between two layouts.
#[derive(Clone, Debug)]
struct DrawTile {
    key: Key,
    rect: Fr,
    depth: i32,
    alpha: f64,
    kind: TileKind<NodeId>,
    weight: u64,
    dissolve: bool,
    /// Draw this tile's text and use its position for the selection outline.
    labels: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct LayoutKey {
    version: u64,
    root: NodeId,
    cells: CellRect,
    settings: MapSettings,
    forced: Vec<NodeId>,
}

#[derive(Clone, Debug)]
struct Morph {
    from: Vec<DrawTile>,
    start: f64,
    dur: f64,
    camera: Camera,
    depth_delta: i32,
}

/// A camera move to apply to the next relayout.
#[derive(Clone, Copy, Debug)]
enum Pending {
    /// Zooming into a node whose tile was at `Fr`.
    ZoomIn(Fr),
    /// Zooming out of `NodeId` (the old root) to its parent.
    ZoomOut(NodeId),
    Dissolve(NodeId),
}

/// Direction for keyboard navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Default)]
pub struct Treemap {
    tiles: Vec<Tile<NodeId>>,
    cells: CellRect,
    key: Option<LayoutKey>,
    morph: Option<Morph>,
    drawn: Vec<DrawTile>,
    hit: Vec<i32>,
    flashes: HashMap<NodeId, f64>,
    weights: HashMap<Key, u64>,
    last_layout: f64,
    pending: Option<Pending>,
    canvas: Vec<Rgb>,
    /// The class holding most bytes in each closed folder on screen, for its colour.
    dominant: HashMap<NodeId, FileClass>,
    /// With `Small::Key`: the tag drawn on each tile too small for its name,
    /// in reading order, for the key beside the map.
    tags: Vec<(char, NodeId)>,
}

/// Reads children for the layout.
struct LayoutSource<'a, T: TreeRead> {
    stable: bool,
    tree: &'a T,
    mode: SizeMode,
    forced: &'a HashSet<NodeId>,
}

impl<T: TreeRead> Source for LayoutSource<'_, T> {
    type Key = NodeId;
    fn children(&self, key: NodeId, out: &mut Vec<Child<NodeId>>) {
        let start = out.len();
        for &c in self.tree.children(key) {
            let w = self.tree.size(c, self.mode);
            if w > 0 {
                out.push(Child {
                    key: c,
                    weight: w,
                    is_dir: self.tree.is_dir(c),
                });
            }
        }
        // Stable layouts keep the order the scan found things in, so blocks
        // grow where they are instead of being re-sorted by size.
        if !self.stable {
            out[start..].sort_by(|a, b| b.weight.cmp(&a.weight).then(a.key.cmp(&b.key)));
        }
    }
    fn force_open(&self, key: NodeId) -> bool {
        self.forced.contains(&key)
    }
    fn keep_closed(&self, key: NodeId) -> bool {
        let f = self.tree.flags(key);
        f.contains(Flags::FOLDED) || f.contains(Flags::UNREADABLE)
    }
}

impl Treemap {
    pub fn new() -> Treemap {
        Treemap::default()
    }

    /// The tags on tiles too small for their names, from the last render,
    /// with `Small::Key`.
    pub fn tags(&self) -> &[(char, NodeId)] {
        &self.tags
    }

    /// Lays out `root` in `cells` if anything that affects the layout changed.
    /// Relayouts caused only by a running scan are limited to 10 a second.
    #[allow(clippy::too_many_arguments)]
    pub fn update<T: TreeRead>(
        &mut self,
        tree: &T,
        root: NodeId,
        cells: CellRect,
        s: MapSettings,
        forced: &HashSet<NodeId>,
        now: f64,
        scanning: bool,
        motion: Motion,
    ) {
        let mut f: Vec<NodeId> = forced.iter().copied().collect();
        f.sort_unstable();
        let key = LayoutKey {
            version: tree.version(),
            root,
            cells,
            settings: s,
            forced: f,
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        let only_data = self.key.as_ref().is_some_and(|k| {
            k.root == key.root && k.cells == key.cells && k.settings == key.settings && k.forced == key.forced
        });
        if only_data && self.pending.is_none() && now - self.last_layout < 0.1 {
            return;
        }
        let area = Rect::new(0, 0, cells.width as i32, cells.height as i32 * 2);
        let p = Params {
            algorithm: s.algorithm,
            detail: s.detail,
            aspect: s.aspect,
            snap_rows: s.snap_rows,
            stable: s.stable,
            inset_x: if s.framed { 1 } else { 0 },
            inset_bottom: if s.framed { 2 } else { 0 },
            min_w: s.min_tile.0,
            min_h: s.min_tile.1,
            ..Params::default()
        };
        let src = LayoutSource {
            stable: s.stable,
            tree,
            mode: s.size_mode,
            forced,
        };
        let tiles = tss_layout::layout(&src, root, tree.size(root, s.size_mode), area, &p);
        let first = self.key.is_none() || self.cells != cells;
        self.key = Some(key);
        self.cells = cells;
        self.last_layout = now;

        // Flash tiles whose size changed while nothing was being scanned.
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

        let pending = self.pending.take();
        let zooming = matches!(pending, Some(Pending::ZoomIn(_) | Pending::ZoomOut(_)));
        let dur = if zooming && !s.zoom_anim {
            0.0
        } else {
            motion.morph_secs()
        };
        if !first && dur > 0.0 && !self.drawn.is_empty() {
            let (camera, depth_delta, dissolve) = match pending {
                Some(Pending::ZoomIn(old)) => (Camera::between(old, Fr::from_rect(area)), -1, None),
                Some(Pending::ZoomOut(child)) => {
                    let to = tiles
                        .iter()
                        .find(|t| t.key == TileKey::Node(child))
                        .map(|t| Fr::from_rect(t.rect));
                    match to {
                        Some(to) => (Camera::between(Fr::from_rect(area), to), 1, None),
                        None => (Camera::IDENTITY, 0, None),
                    }
                }
                Some(Pending::Dissolve(n)) => (Camera::IDENTITY, 0, Some(n)),
                None => (Camera::IDENTITY, 0, None),
            };
            let mut from = std::mem::take(&mut self.drawn);
            if let Some(n) = dissolve {
                for d in &mut from {
                    if let TileKey::Node(k) | TileKey::Rest(k) = d.key
                        && tree_contains(tree, k, n)
                    {
                        d.dissolve = true;
                    }
                }
            }
            // Zooms take a little longer than data updates, so they read as camera moves.
            let dur = if camera.is_identity() { dur } else { dur * 1.35 };
            self.morph = Some(Morph {
                from,
                start: now,
                dur,
                camera,
                depth_delta,
            });
        } else {
            self.morph = None;
        }
        // Keep earlier answers so tiles leaving during a zoom keep their colour.
        if self.dominant.len() > 20_000 {
            self.dominant.clear();
        }
        for t in &tiles {
            if let (TileKind::Dir { open: false, .. }, TileKey::Node(n)) = (&t.kind, t.key)
                && let Some(c) = dominant_class(tree, n, s.size_mode)
            {
                self.dominant.insert(n, c);
            }
        }
        self.tiles = tiles;
        self.rebuild_hit();
    }

    pub fn zoom_in_hint(&mut self, node: NodeId) {
        let r = self
            .drawn
            .iter()
            .find(|d| d.key == TileKey::Node(node))
            .map(|d| d.rect)
            .or_else(|| {
                self.tiles
                    .iter()
                    .find(|t| t.key == TileKey::Node(node))
                    .map(|t| Fr::from_rect(t.rect))
            });
        if let Some(r) = r.filter(|r| r.w() > 0.0 && r.h() > 0.0) {
            self.pending = Some(Pending::ZoomIn(r));
        }
    }

    pub fn zoom_out_hint(&mut self, old_root: NodeId) {
        self.pending = Some(Pending::ZoomOut(old_root));
    }

    pub fn dissolve_hint(&mut self, node: NodeId) {
        self.pending = Some(Pending::Dissolve(node));
    }

    /// True while something on the map is moving or glowing.
    pub fn animating(&self, now: f64) -> bool {
        self.morph.as_ref().is_some_and(|m| now - m.start < m.dur)
            || self.flashes.values().any(|&t| now - t < FLASH_SECS)
    }

    pub fn tiles(&self) -> &[Tile<NodeId>] {
        &self.tiles
    }

    pub fn tile_of(&self, node: NodeId) -> Option<&Tile<NodeId>> {
        self.tiles.iter().find(|t| t.key == TileKey::Node(node))
    }

    fn rebuild_hit(&mut self) {
        let (w, h) = (self.cells.width as i32, self.cells.height as i32);
        self.hit = vec![-1; (w * h).max(0) as usize];
        for (i, t) in self.tiles.iter().enumerate() {
            let r = t.rect;
            for row in (r.y / 2)..=((r.bottom() - 1) / 2) {
                for col in r.x..r.right() {
                    if row >= 0 && row < h && col >= 0 && col < w {
                        self.hit[(row * w + col) as usize] = i as i32;
                    }
                }
            }
        }
    }

    /// The deepest tile under a screen cell.
    pub fn hit(&self, col: u16, row: u16) -> Option<usize> {
        let c = self.cells;
        if col < c.x || row < c.y || col >= c.x + c.width || row >= c.y + c.height {
            return None;
        }
        let i = (row - c.y) as usize * c.width as usize + (col - c.x) as usize;
        self.hit.get(i).copied().filter(|&v| v >= 0).map(|v| v as usize)
    }

    /// The node under a screen cell, or the folder whose small items are there.
    pub fn node_at(&self, col: u16, row: u16) -> Option<NodeId> {
        let i = self.hit(col, row)?;
        match self.tiles[i].key {
            TileKey::Node(n) => Some(n),
            TileKey::Rest(n) => Some(n),
        }
    }

    /// The tile next to `from` in direction `d`, at the same depth or shallower.
    pub fn neighbor(&self, from: NodeId, d: Dir) -> Option<NodeId> {
        let i = self.tiles.iter().position(|t| t.key == TileKey::Node(from))?;
        let t = &self.tiles[i];
        let r = t.rect;
        let (top, bottom) = (r.y / 2, (r.bottom() - 1) / 2);
        let probes: Vec<(i32, i32)> = match d {
            Dir::Left | Dir::Right => {
                let mid = (top + bottom) / 2;
                [mid, top, bottom]
                    .iter()
                    .flat_map(|&row| (1..4).map(move |k| (k, row)))
                    .collect()
            }
            Dir::Up | Dir::Down => {
                let mid = r.x + r.w / 2;
                [mid, r.x, r.right() - 1]
                    .iter()
                    .flat_map(|&col| (1..4).map(move |k| (k, col)))
                    .collect()
            }
        };
        for (k, along) in probes {
            let (col, row) = match d {
                Dir::Left => (r.x - k, along),
                Dir::Right => (r.right() - 1 + k, along),
                Dir::Up => (along, top - k),
                Dir::Down => (along, bottom + k),
            };
            if col < 0 || row < 0 || col >= self.cells.width as i32 || row >= self.cells.height as i32 {
                continue;
            }
            let Ok(mut j) = usize::try_from(self.hit[(row * self.cells.width as i32 + col) as usize]) else {
                continue;
            };
            while self.tiles[j].depth > t.depth {
                match self.tiles[j].parent {
                    Some(p) => j = p,
                    None => break,
                }
            }
            if j == i || self.is_ancestor(j, i) || self.tiles[j].depth == 0 {
                continue;
            }
            if let TileKey::Node(n) = self.tiles[j].key {
                return Some(n);
            }
        }
        None
    }

    fn is_ancestor(&self, a: usize, mut b: usize) -> bool {
        while let Some(p) = self.tiles[b].parent {
            if p == a {
                return true;
            }
            b = p;
        }
        false
    }

    /// The tiles to draw at `now`, interpolated during a morph.
    fn frame_tiles(&mut self, now: f64) -> Vec<DrawTile> {
        let target = self.tiles.iter().map(|t| DrawTile {
            key: t.key,
            rect: Fr::from_rect(t.rect),
            depth: t.depth as i32,
            alpha: 1.0,
            kind: t.kind.clone(),
            weight: t.weight,
            dissolve: false,
            labels: true,
        });
        let Some(m) = &self.morph else {
            return target.collect();
        };
        let p = (now - m.start) / m.dur;
        if p >= 1.0 {
            self.morph = None;
            return target.collect();
        }
        let e = ease_out_cubic(p);
        if !m.camera.is_identity() {
            // A zoom is a camera move: the old picture scales as one image, and
            // the new layout fades in over it. Tiles never fly about on their own.
            let start = if m.depth_delta < 0 { 0.45 } else { 0.1 };
            let f = ((p - start) / (1.0 - start)).clamp(0.0, 1.0);
            let fade = f * f * (3.0 - 2.0 * f);
            let travel = ease_out_cubic((p / 0.8).min(1.0));
            let mut out: Vec<DrawTile> = m
                .from
                .iter()
                .map(|d| DrawTile {
                    rect: d.rect.lerp(m.camera.apply(d.rect), travel),
                    labels: fade < 0.5,
                    ..d.clone()
                })
                .collect();
            out.sort_by_key(|d| d.depth);
            let mut fresh: Vec<DrawTile> = target
                .map(|mut t| {
                    t.alpha = fade;
                    t.labels = fade >= 0.5;
                    t
                })
                .collect();
            fresh.sort_by_key(|d| d.depth);
            out.extend(fresh);
            return out;
        }
        // In a stable layout every tile drifts a little as things grow; its
        // labels stay, since nothing jumps far enough to smear.
        let keep_labels = self.key.as_ref().is_some_and(|k| k.settings.stable);
        let from: HashMap<Key, &DrawTile> = m.from.iter().map(|d| (d.key, d)).collect();
        let keys: HashSet<Key> = self.tiles.iter().map(|t| t.key).collect();
        let mut out: Vec<DrawTile> = Vec::with_capacity(self.tiles.len() + m.from.len());
        for f in m.from.iter().filter(|f| !keys.contains(&f.key)) {
            out.push(DrawTile {
                depth: f.depth + m.depth_delta,
                alpha: if f.dissolve { 1.0 - e } else { f.alpha * (1.0 - e) },
                labels: !f.dissolve && e < 0.45,
                ..f.clone()
            });
        }
        for mut t in target {
            match from.get(&t.key) {
                Some(f) => {
                    // Text on a moving tile smears across its neighbours; show it
                    // only on tiles that stay put, or once they have nearly settled.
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

    /// Paints the map into `buf` at the cells given to the last `update`.
    pub fn render<T: TreeRead>(&mut self, buf: &mut Buffer, tree: &T, ctx: &PaintCtx) {
        let cells = self.cells;
        if cells.width == 0 || cells.height == 0 {
            return;
        }
        // Two pixels across and two down per cell, drawn with quadrant blocks.
        let (w, h) = (cells.width as i32 * QX, cells.height as i32 * 2);
        let draw = self.frame_tiles(ctx.now);
        let mut canvas = std::mem::take(&mut self.canvas);
        canvas.clear();
        canvas.resize((w * h) as usize, ctx.theme.bg);
        let rects: HashMap<NodeId, Fr> = draw
            .iter()
            .filter(|d| d.labels)
            .filter_map(|d| d.key_node().map(|n| (n, d.rect)))
            .collect();
        let mut painter = Painter {
            w,
            h,
            cols: cells.width as i32,
            tree,
            ctx,
            rects: &rects,
            flashes: &self.flashes,
            dominant: &self.dominant,
            root_weight: draw.iter().find(|d| d.depth == 0).map_or(1, |d| d.weight),
            sizes: Vec::new(),
        };
        // Ranked only among tiles with room for a label (six columns, two
        // rows), so the many tiny ones do not push every label to the top.
        let mut sizes: Vec<u64> = draw
            .iter()
            .filter(|d| d.labels && !d.dissolve && d.depth > 0 && d.is_leaf())
            .filter(|d| {
                let r = painter.shown(d.rect.to_rect(), d.depth);
                r.w >= 6 && r.h >= 4
            })
            .map(|d| d.weight)
            .collect();
        sizes.sort_unstable_by(|a, b| b.cmp(a));
        painter.sizes = sizes;
        let style = ctx.theme.style;
        let text = style.glyphs != Glyphs::Blocks;
        let quarter = style.quarter_rows && !text;
        let mut owner = vec![u32::MAX; canvas.len()];
        let mut fills = vec![false; canvas.len()];
        // Each pixel's colour before any bevel, for the bevel's edges across.
        let mut faces = if quarter {
            vec![ctx.theme.bg; canvas.len()]
        } else {
            Vec::new()
        };
        for (k, d) in draw.iter().enumerate() {
            painter.paint_tile(&mut canvas, &mut owner, &mut fills, &mut faces, k as u32, d);
        }
        // Tiles too small for the bevel's light edge, by index in `draw`.
        let plain: Vec<bool> = if quarter {
            draw.iter()
                .map(|d| painter.bevel_plain(painter.tile_cells(d)))
                .collect()
        } else {
            Vec::new()
        };
        // The canvas before seams and before the selection, for the edges
        // drawn a quarter row thick.
        let base = if quarter { canvas.clone() } else { Vec::new() };
        if matches!(
            style.border,
            Border::SeamSingle | Border::SeamMix | Border::SeamNeutral | Border::SeamDotted
        ) {
            painter.seams(&mut canvas, &owner, &fills);
        }
        let pre = if quarter { canvas.clone() } else { Vec::new() };
        let sel = ctx
            .selected
            .and_then(|s| rects.get(&s))
            .map(|r| painter.shown(r.to_rect(), 1));
        // An open folder cannot take the accent fill; it gets an outline instead.
        let sel_open = ctx.selected.is_some_and(|s| {
            draw.iter()
                .any(|d| d.key == TileKey::Node(s) && matches!(d.kind, TileKind::Dir { open: true, .. }))
        });
        if let Some(r) = sel {
            match style.select {
                Select::Outline => painter.shadow(&mut canvas, r),
                Select::Spotlight if !text => painter.spotlight(&mut canvas, r),
                Select::Spotlight => match style.mark {
                    // Edge lights the whole tile here; the cells its lines run
                    // through are split after the grid is drawn.
                    Mark::Spot | Mark::Edge => painter.spotlight(&mut canvas, r),
                    // Light only up to the grid lines along the right and bottom.
                    Mark::Inside | Mark::LinesInside => {
                        painter.spotlight(&mut canvas, Rect::new(r.x, r.y, (r.w - 1).max(1), (r.h - 2).max(1)))
                    }
                    _ => {}
                },
                Select::Thick => painter.thick(&mut canvas, r),
                Select::Brackets | Select::Invert => {}
            }
        }
        if quarter {
            let lit = sel.filter(|_| style.select == Select::Spotlight);
            let layers = Layers {
                base: &base,
                pre: &pre,
                canvas: &canvas,
                owner: &owner,
                fills: &fills,
                faces: &faces,
                plain: &plain,
            };
            let fine = painter.quarter_edges(&layers, lit);
            flush_fine(buf, cells, &fine, w);
            if style.diagonal_corners {
                painter.diagonal_corners(buf, cells, &fine, &draw);
            }
        } else {
            flush(buf, cells, &canvas, w, !text);
        }
        for d in draw.iter().filter(|d| !d.dissolve && d.alpha >= 0.5) {
            painter.lines(buf, cells, d);
        }
        if text {
            painter.grid(buf, cells, &draw, sel);
            // The light runs to the middle of the lines: each cell they run
            // through is split, the half inside the line in the colour of the
            // tile's cell inside it (lit), the half outside in the colour of
            // the cell beyond (dim).
            if let Some(r) = sel.filter(|_| style.select == Select::Spotlight && style.mark == Mark::Edge) {
                let (ring, [c0, c1, r0, r1], floor) = painter.edge_light(cells, &draw, r);
                let (cw, ch) = (cells.width as i32, cells.height as i32);
                let colour = |col: i32, row: i32| {
                    if col < 0 || row < 0 || col >= cw || row >= ch {
                        ctx.theme.bg
                    } else {
                        cell_bg(&canvas, w, col, row)
                    }
                };
                for (col, row) in ring {
                    // Which cell each quarter takes its colour from.
                    let from = |dx: i32, dy: i32| {
                        let x = match (col, dx) {
                            (c, 1) if c == c1 => c + 1,
                            (c, 1) if c == c0 - 1 => c0,
                            (c, _) => c,
                        };
                        let y = match (row, dy) {
                            (rr, 1) if rr == r1 && !floor => rr + 1,
                            (rr, 1) if rr == r0 - 1 && !floor => r0,
                            (rr, _) => rr,
                        };
                        colour(x, y)
                    };
                    let (bg, fg, mask) = two_colours([from(0, 0), from(1, 0), from(0, 1), from(1, 1)]);
                    if mask != 0 {
                        buf[(cells.x + col as u16, cells.y + row as u16)]
                            .set_symbol(quadrant(mask))
                            .set_fg(fg.to_color())
                            .set_bg(bg.to_color());
                    }
                }
            }
        }
        if let Some(r) = sel {
            let accent = ctx.theme.accent;
            match style.select {
                Select::Outline => boxed(buf, cells, r, accent, &ROUNDED),
                Select::Brackets => brackets(buf, cells, r, accent),
                Select::Thick => thick_sides(buf, cells, r, accent),
                Select::Invert if sel_open => boxed(buf, cells, r, accent, &ROUNDED),
                Select::Spotlight | Select::Invert => {}
            }
        }
        // Files and closed folders whose names do not fit.
        let mut nameless: Vec<&DrawTile> = Vec::new();
        for d in draw.iter().filter(|d| d.labels && !d.dissolve) {
            if painter.label(buf, cells, &canvas, d) {
                nameless.push(d);
            }
        }
        self.tags.clear();
        match style.small {
            Small::Peek => {
                if let Some(d) = nameless
                    .iter()
                    .find(|d| d.key_node().is_some() && d.key_node() == ctx.selected)
                {
                    painter.peek(buf, cells, d);
                }
            }
            Small::Key => self.tags = painter.tag(buf, cells, &canvas, &nameless),
            _ => {}
        }
        if text {
            text_pass(buf, cells, ctx.theme);
            if let Some(r) = sel {
                text_mark(buf, cells, r, ctx.theme);
            }
        }
        self.flashes.retain(|_, &mut t| ctx.now - t < FLASH_SECS);
        self.canvas = canvas;
        self.drawn = draw;
    }
}

/// The canvas at each stage, and what each pixel shows, for `quarter_edges`.
#[derive(Clone, Copy)]
struct Layers<'a> {
    /// Before seams.
    base: &'a [Rgb],
    /// After seams, before the selection.
    pre: &'a [Rgb],
    /// Finished.
    canvas: &'a [Rgb],
    /// Which tile, by index in the drawn list, each pixel shows.
    owner: &'a [u32],
    /// Whether each pixel is a tile's body.
    fills: &'a [bool],
    /// Each pixel's colour before any bevel.
    faces: &'a [Rgb],
    /// Tiles too small for the bevel's light edge, by index in the drawn list.
    plain: &'a [bool],
}

impl DrawTile {
    fn key_node(&self) -> Option<NodeId> {
        match self.key {
            TileKey::Node(n) => Some(n),
            TileKey::Rest(_) => None,
        }
    }
}

fn tree_contains<T: TreeRead>(tree: &T, a: NodeId, b: NodeId) -> bool {
    tree.is_within(a, b)
}

const FLASH_SECS: f64 = 0.7;

struct Painter<'a, T: TreeRead> {
    /// Canvas size in pixels: `QX` across per column, two down per row.
    w: i32,
    h: i32,
    /// Width in columns.
    cols: i32,
    tree: &'a T,
    ctx: &'a PaintCtx<'a>,
    rects: &'a HashMap<NodeId, Fr>,
    flashes: &'a HashMap<NodeId, f64>,
    dominant: &'a HashMap<NodeId, FileClass>,
    /// Size of the view's root, for colouring by share of it.
    root_weight: u64,
    /// Sizes of the files and closed folders on screen with room for a
    /// label, largest first, for marking the big ones (`Style::size_mark`).
    sizes: Vec<u64>,
}

impl<T: TreeRead> Painter<'_, T> {
    /// The canvas in pixels.
    fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    /// The map in layout units: columns across, half rows down.
    fn col_bounds(&self) -> Rect {
        Rect::new(0, 0, self.cols, self.h)
    }

    /// The part of a tile's rectangle that is drawn: all of it, or all but a
    /// gutter on the right and bottom.
    fn shown(&self, r: Rect, depth: i32) -> Rect {
        if self.ctx.theme.style.gutter && depth > 0 && r.w > 2 && r.h > 2 {
            Rect::new(r.x, r.y, r.w - 1, r.h - 1)
        } else {
            r
        }
    }

    fn boxed_surface(&self) -> bool {
        let st = self.ctx.theme.style;
        st.surface == Surface::Neon || (st.glyphs != Glyphs::Blocks && st.grid == Grid::Frames)
    }

    /// The tile's colour before shading.
    fn base(&self, d: &DrawTile) -> Lch {
        let th = self.ctx.theme;
        let n = match d.key {
            TileKey::Rest(_) => {
                let depth = d.depth.max(1) as u16 - 1;
                let body = th.folder_body(depth);
                return body.with_l(body.l + if th.is_dark() { 0.07 } else { -0.06 });
            }
            TileKey::Node(n) => n,
        };
        let open = matches!(d.kind, TileKind::Dir { open: true, .. });
        if th.style.select == Select::Invert && self.ctx.selected == Some(n) && !open {
            return Lch::from_rgb(th.accent);
        }
        if open {
            return th.folder_body(d.depth.max(0) as u16);
        }
        if self.ctx.lit.is_some_and(|lit| !lit.contains(&n)) {
            return th.dimmed();
        }
        if th.style.surface == Surface::Thermal && self.ctx.color_by == ColorBy::Type {
            let share = d.weight as f64 / self.root_weight.max(1) as f64;
            return heat(((share.max(1e-6).log10() + 3.2) / 3.2).clamp(0.0, 1.0));
        }
        if th.style.by_kind && self.ctx.color_by == ColorBy::Type {
            let base = if d.is_dir() {
                th.closed_folder()
            } else {
                th.class_lch(self.tree.class(n))
            };
            return base.with_l(base.l - th.style.level_contrast * d.depth.max(1) as f64);
        }
        match self.ctx.color_by {
            ColorBy::Type if d.is_dir() => match self.dominant.get(&n) {
                // A closed folder takes the hue of what fills it, a little darker and
                // quieter than a file, so folders and files stay distinguishable.
                Some(&c) if c != FileClass::Other => {
                    let base = th.class_lch(c);
                    base.with_l(base.l - 0.07).with_c(base.c * 0.72)
                }
                _ => th.closed_folder(),
            },
            ColorBy::Type => th.class_lch(self.tree.class(n)),
            ColorBy::Age => {
                let days = ((self.ctx.epoch_now - self.tree.mtime(n)) as f64 / 86_400.0).max(0.0);
                th.age_lch((days + 1.0).log10() / 3.2)
            }
            ColorBy::Depth => th.depth_lch(d.depth.max(0) as u16),
            ColorBy::Smart => match self.smart_of(n) {
                Some((s, ticked)) => {
                    let c = th.safety_lch(s);
                    if ticked {
                        c.with_l(c.l + 0.06).with_c(c.c + 0.03)
                    } else {
                        c.with_c(c.c * 0.7)
                    }
                }
                None => th.dimmed(),
            },
            ColorBy::Dupes => match self.dupe_of(n) {
                Some(_) => Lch::new(th.tile_l, 0.15, 330.0),
                None => th.dimmed(),
            },
        }
    }

    fn smart_of(&self, mut n: NodeId) -> Option<(Safety, bool)> {
        loop {
            if let Some(&v) = self.ctx.smart.get(&n) {
                return Some(v);
            }
            n = self.tree.parent(n)?;
        }
    }

    fn dupe_of(&self, mut n: NodeId) -> Option<bool> {
        loop {
            if let Some(&v) = self.ctx.dupes.get(&n) {
                return Some(v);
            }
            n = self.tree.parent(n)?;
        }
    }

    /// Lightness added for selection and hover.
    fn glow(&self, d: &DrawTile) -> f64 {
        let Some(n) = d.key_node() else {
            return 0.0;
        };
        if matches!(self.ctx.theme.style.select, Select::Invert | Select::Spotlight) {
            return if self.ctx.hover == Some(n) { 0.045 } else { 0.0 };
        }
        if self.ctx.selected == Some(n) {
            0.07
        } else if self.ctx.hover == Some(n) {
            0.045
        } else {
            0.0
        }
    }

    /// The deepest folder being scanned that contains `n`, and its rectangle.
    fn scanning_rect(&self, n: NodeId) -> Option<Fr> {
        let mut at = Some(n);
        while let Some(x) = at {
            if self.tree.flags(x).contains(Flags::SCANNING)
                && let Some(r) = self.rects.get(&x)
            {
                return Some(*r);
            }
            at = self.tree.parent(x);
        }
        None
    }

    /// A folder's title as shown: its name, and the names of a merged chain.
    fn title(&self, d: &DrawTile) -> String {
        let TileKey::Node(n) = d.key else {
            return String::new();
        };
        let mut name = text::sanitize(self.tree.name(n));
        if let TileKind::Dir { chain, .. } = &d.kind {
            for c in chain {
                name.push_str(" / ");
                name.push_str(&text::sanitize(self.tree.name(*c)));
            }
        }
        name
    }

    /// Paints one tile, recording in `owner` which tile each pixel shows, in
    /// `fills` whether it is a tile's body (not a title bar or folder ground),
    /// and in `faces`, unless it is empty, its colour before any bevel.
    fn paint_tile(
        &self,
        canvas: &mut [Rgb],
        owner: &mut [u32],
        fills: &mut [bool],
        faces: &mut [Rgb],
        k: u32,
        d: &DrawTile,
    ) {
        let rc = self.tile_cells(d);
        let plain = self.bevel_plain(rc);
        let r = px(rc);
        if r.is_empty() || d.alpha <= 0.01 {
            return;
        }
        let th = self.ctx.theme;
        let st = th.style;
        let base = self.base(d);
        let glow = self.glow(d);
        let flash = d.key_node().map_or(0.0, |n| self.ctx_flash(n));
        let shimmer_rect = match d.key {
            TileKey::Node(n) | TileKey::Rest(n) => self.scanning_rect(n),
        };
        let t = self.ctx.now;
        let dissolve_cut = if d.dissolve { 1.0 - d.alpha } else { -1.0 };
        let open_dir = matches!(d.kind, TileKind::Dir { open: true, .. });
        let header_y = match d.kind {
            TileKind::Dir { header: Some(_), .. } => Some(r.y + (r.y & 1)),
            _ => None,
        };
        // How much of the header row gets a band of its own colour.
        let band_w = match (header_y, st.header) {
            (Some(_), Header::Bar) => r.w,
            (Some(_), Header::Tab) => (text::width(&self.title(d)) as i32 + 2).min(r.w),
            _ => 0,
        };
        let header = (band_w > 0).then(|| {
            let hc = th.folder_header(d.depth.max(0) as u16);
            let hovered = self
                .ctx
                .hover
                .is_some_and(|h| d.key_node().is_some_and(|n| self.tree.is_within(h, n)));
            if hovered { hc.with_l(hc.l + 0.04) } else { hc }
        });
        // The colour the surface is shaded from.
        let body = if open_dir {
            match st.surface {
                // Each level a step lighter than the one around it.
                Surface::Terraces => base.with_l(th.folder_l + 0.035 * d.depth.max(0) as f64),
                _ => base,
            }
        } else {
            match st.surface {
                Surface::Neon => Lch::new(if th.is_dark() { 0.17 } else { 0.92 }, base.c * 0.6, base.h),
                Surface::Dither if th.ansi_on() => Lch::from_rgb(crate::theme::sonokai::BLACK),
                Surface::Dither => base.with_l(base.l - st.dither).with_c(base.c * 0.7),
                Surface::Dotted(_) => base.with_l(base.l - 0.16).with_c(base.c * 0.8),
                Surface::Braille => Lch::new(th.bg.lightness() - 0.05, base.c * 0.25, base.h),
                // With 16 colours a darker shade does not exist: black hatching on the colour.
                Surface::Pattern if th.ansi_on() => base,
                Surface::Pattern => base.with_l(base.l - 0.12).with_c(base.c * 0.85),
                _ => base,
            }
        };
        let rounded = st.round && rc.w >= 4 && rc.h >= 4;
        let ragged = st.surface == Surface::Watercolour && rc.w >= 4 && rc.h >= 4;
        let mut sweep: HashMap<(i32, i32), Rgb> = HashMap::new();
        let rw = d.rect.w().max(1.0);
        let rh = d.rect.h().max(1.0);
        // Big tiles get a softer dome, so their gradient does not band.
        let strength = if rc.w < 3 || rc.h < 2 {
            0.45
        } else {
            (1.0 - (rc.area() as f64 / 6000.0).min(0.4)).max(0.6)
        };
        let shadowed = st.surface == Surface::Shadow && d.depth > 0 && rc.w >= 3 && rc.h >= 3;
        let shadow_dl = if th.is_dark() { -0.12 } else { -0.07 };
        // Lightness is quantised to 1/400 and each step converted to sRGB once
        // per tile. Quantising also keeps still tiles byte-identical between
        // frames, so the terminal is sent only what changed.
        let mut lut: HashMap<(bool, i32), Rgb> = HashMap::new();
        let mut shade = |head: bool, l: f64| -> Rgb {
            let q = (l * 400.0).round() as i32;
            *lut.entry((head, q)).or_insert_with(|| {
                let c = if head { header.unwrap_or(body) } else { body };
                c.with_l(q as f64 / 400.0).to_rgb()
            })
        };
        let mut shadow_lut: HashMap<Rgb, Rgb> = HashMap::new();
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                if dissolve_cut >= 0.0 && hash01(x, y) < dissolve_cut {
                    continue;
                }
                let i = (y * self.w + x) as usize;
                // Distances to the tile's edges: across in pixels (`pl`, `pr`)
                // and in columns (`fl`, `fr`), down in half rows.
                let (pl, pr) = (x - r.x, r.right() - 1 - x);
                let ew = st.edge_w.max(1);
                let (fl, ft, fr, fb) = (pl / QX, y - r.y, pr / QX, r.bottom() - 1 - y);
                let edge = fl.min(ft).min(fr).min(fb);
                if !open_dir
                    && ((rounded && (fl == 0 || fr == 0) && (ft == 0 || fb == 0))
                        || (ragged && edge == 0 && hash01(x + 7, y + 3) < 0.45))
                {
                    continue;
                }
                if d.depth > 0 && !d.dissolve {
                    let gap = pr < ew || fb == 0;
                    match st.border {
                        Border::ThinGap if gap => continue,
                        Border::RoundGap if gap || ((pl == 0 || pr == ew) && (ft == 0 || fb == 1)) => continue,
                        Border::Grout if gap => {
                            canvas[i] = th.chrome;
                            continue;
                        }
                        Border::FineShadow if gap => {
                            if !((pr < ew && ft == 0) || (fb == 0 && pl < ew)) {
                                let under = canvas[i];
                                canvas[i] = *shadow_lut.entry(under).or_insert_with(|| under.lighten(shadow_dl));
                            }
                            continue;
                        }
                        _ => {}
                    }
                }
                if shadowed && (fr == 0 || fb == 0) {
                    // A hard shadow one subcell down and one column right; the
                    // two corners it skips show what is underneath.
                    if (fr == 0 && ft == 0) || (fb == 0 && fl == 0) {
                        continue;
                    }
                    let under = canvas[i];
                    canvas[i] = *shadow_lut.entry(under).or_insert_with(|| under.lighten(shadow_dl));
                    continue;
                }
                let in_header =
                    header.is_some() && header_y.is_some_and(|hy| y >= hy && y < hy + 2) && x < r.x + band_w;
                let mut l = if in_header {
                    header.map_or(body.l, |h| h.l)
                } else {
                    body.l
                };
                // The bevel's edge on this pixel: 1 light, -1 dark, and the
                // lightness it adds.
                let mut bev = 0i8;
                let mut edge_dl = 0.0;
                if !in_header && !open_dir {
                    let u = ((x as f64 + 0.5) / QX as f64 - d.rect.x0) / rw;
                    let v = (y as f64 + 0.5 - d.rect.y0) / rh;
                    match st.surface {
                        Surface::Flat => {}
                        Surface::Bevel => l += strength * cushion(u, v) + bevel(fl, ft, fr, fb),
                        Surface::Cushion => l += pillow(u, v),
                        Surface::Shadow => {
                            if ft == 0 {
                                l += 0.035;
                            }
                        }
                        Surface::Neon => {
                            // Dark under the box line (one column, one cell row),
                            // glowing just inside it.
                            let dx = fl.min(fr) - 1;
                            let dy = (ft.min(fb) - 2) / 2 * 2;
                            if dx >= 0 && dy >= 0 {
                                l += 0.22 * (-(dx.min(dy) as f64) / 1.3).exp();
                            }
                        }
                        Surface::Dither
                        | Surface::Braille
                        | Surface::Pattern
                        | Surface::Typeset
                        | Surface::Dotted(_)
                        | Surface::Texture
                        | Surface::Marks => {}
                        Surface::Scanline => {
                            l += 0.4 * cushion(u, v);
                            if y & 1 == 1 {
                                l -= 0.16;
                            }
                        }
                        Surface::Glass => {
                            let vv = (y as f64 + 0.5 - r.y as f64) / r.h.max(1) as f64;
                            l += if vv < 0.42 {
                                0.17 * (1.0 - vv / 0.42).powi(2)
                            } else {
                                -0.07 * (vv - 0.42) / 0.58
                            };
                            if fb == 0 {
                                l += 0.05;
                            }
                            if fl == 0 || fr == 0 {
                                l -= 0.03;
                            }
                        }
                        Surface::Watercolour => l += 0.07 * value_noise(x as f64 / QX as f64 * 0.21, y as f64 * 0.17),
                        Surface::Terraces | Surface::Thermal => {
                            l += strength * cushion(u, v) + bevel(fl, ft, fr, fb);
                        }
                        Surface::Gradient => {}
                    }
                    // Subtle edges where tiles meet. With `quarter_rows` the
                    // edges across are drawn later, a quarter row thick.
                    let rim = if th.is_dark() { 1.0 } else { 0.8 };
                    let (ft, fb) = if st.quarter_rows {
                        (i32::MAX, i32::MAX)
                    } else {
                        (ft, fb)
                    };
                    match st.border {
                        Border::Rim if edge == 0 => l -= 0.06 * rim,
                        Border::RimStrong if edge == 0 => l -= 0.11 * rim,
                        Border::Shade if fr == 0 || fb == 0 => l -= 0.08 * rim,
                        Border::Seam if pr < ew || fb == 0 => l -= 0.16 * rim,
                        Border::FineRim if pl < ew || pr < ew || ft == 0 || fb == 0 => l -= 0.07 * rim,
                        Border::FineBevel => {
                            let bv = st.bevel;
                            let light = !plain && (pl < ew || (ft == 0 && !bv.one_line));
                            let dark = (pr < ew && !bv.one_line) || fb == 0;
                            bev = if light && (!dark || (bv.full_left && pl < ew)) {
                                1
                            } else if dark {
                                -1
                            } else {
                                0
                            };
                            if !bv.neutral {
                                edge_dl = match bev {
                                    1 => bv.light,
                                    -1 => -bv.dark * rim,
                                    _ => 0.0,
                                };
                            }
                        }
                        Border::Highlight if pl < ew || ft == 0 => l += 0.07,
                        Border::Ticks if (pr == 0 && (fb == 0 || ft == 0)) || (fb == 0 && pl == 0) => l -= 0.18 * rim,
                        _ => {}
                    }
                }
                l += glow + flash;
                if let Some(sr) = shimmer_rect {
                    l += shimmer(sr, x as f64 / QX as f64, y, t);
                }
                let l_face = l;
                l += edge_dl;
                let rgb = if st.surface == Surface::Gradient && !in_header && !open_dir {
                    // A diagonal sweep into the next hue, darkening as it goes.
                    let u = ((x as f64 + 0.5) / QX as f64 - d.rect.x0) / rw;
                    let v = (y as f64 + 0.5 - d.rect.y0) / rh;
                    let sw = st.sweep;
                    let k = (((u + v) / 2.0).clamp(0.0, 1.0) * 32.0).round() as i32;
                    let f = k as f64 / 32.0;
                    let lift = sw.dark * 0.4;
                    let q = ((l + lift - sw.dark * f).clamp(0.0, 1.0) * 200.0).round() as i32;
                    *sweep.entry((k, q)).or_insert_with(|| {
                        let c = Lch::new(q as f64 / 200.0, body.c * sw.chroma, body.h + sw.hue * f).to_rgb();
                        if sw.fade > 0.0 { c.mix(th.bg, sw.fade * f) } else { c }
                    })
                } else {
                    shade(in_header, l.clamp(0.0, 1.0))
                };
                let (rgb, face) = if bev == 0 {
                    (rgb, rgb)
                } else if st.bevel.neutral {
                    (self.bevel_edge(rgb, bev > 0), rgb)
                } else if faces.is_empty() {
                    (rgb, rgb)
                } else {
                    (rgb, shade(in_header, l_face.clamp(0.0, 1.0)))
                };
                let under = canvas[i];
                let blend = |c: Rgb| if d.alpha >= 0.999 { c } else { under.mix(c, d.alpha) };
                canvas[i] = blend(rgb);
                if !faces.is_empty() {
                    faces[i] = blend(face);
                }
                owner[i] = k;
                fills[i] = !in_header && !open_dir;
            }
        }
    }

    /// A brightness pulse that fades after a size change.
    fn ctx_flash(&self, n: NodeId) -> f64 {
        match self.flashes.get(&n) {
            Some(&t0) => 0.17 * (-(self.ctx.now - t0) / 0.22).exp(),
            None => 0.0,
        }
    }

    /// Darkens the cells to the right of and below `r`.
    fn shadow(&self, canvas: &mut [Rgb], r: Rect) {
        let r = px(r);
        let dark = |c: Rgb| c.lighten(-0.09);
        for y in (r.y + 1)..=(r.bottom()) {
            for x in r.right()..r.right() + QX {
                if x < self.w && y < self.h && y >= 0 {
                    let i = (y * self.w + x) as usize;
                    canvas[i] = dark(canvas[i]);
                }
            }
        }
        let y = r.bottom();
        if y < self.h && y >= 0 {
            for x in (r.x + QX)..r.right() {
                if x >= 0 && x < self.w {
                    let i = (y * self.w + x) as usize;
                    canvas[i] = dark(canvas[i]);
                }
            }
        }
    }

    /// One seam per boundary between two tiles, on the upper or left tile, so
    /// it is never doubled. With `quarter_rows` only the seams down are drawn
    /// here; `quarter_edges` draws the ones across.
    fn seams(&self, canvas: &mut [Rgb], owner: &[u32], fills: &[bool]) {
        let th = self.ctx.theme;
        let dl = if th.is_dark() { -0.15 } else { -0.12 };
        let (w, h) = (self.w as usize, self.h as usize);
        let mut out = canvas.to_vec();
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if owner[i] == u32::MAX || !fills[i] {
                    continue;
                }
                // Dotted: every other pixel along a line, one quadrant per cell.
                if th.style.border == Border::SeamDotted && (x + y) % 2 == 1 {
                    continue;
                }
                let right = x + 1 < w && owner[i + 1] != owner[i] && owner[i + 1] != u32::MAX;
                let below = !th.style.quarter_rows && y + 1 < h && owner[i + w] != owner[i] && owner[i + w] != u32::MAX;
                if !(right || below) {
                    continue;
                }
                let other = if right { canvas[i + 1] } else { canvas[i + w] };
                let seam = |c: Rgb| match th.style.border {
                    Border::SeamMix => c.mix(other, 0.5).lighten(dl),
                    Border::SeamNeutral => c.lerp(th.chrome, 0.6),
                    _ => c.lighten(dl),
                };
                out[i] = seam(canvas[i]);
                // A vertical seam is `edge_w` pixels wide, so it is as thick as a
                // horizontal one.
                if right {
                    for k in 1..th.style.edge_w.max(1) as usize {
                        if x >= k && owner[i - k] == owner[i] && fills[i - k] {
                            out[i - k] = seam(canvas[i - k]);
                        }
                    }
                }
            }
        }
        canvas.copy_from_slice(&out);
    }

    /// A tile's cells as drawn: columns across, half rows down.
    fn tile_cells(&self, d: &DrawTile) -> Rect {
        self.shown(d.rect.to_rect(), d.depth).intersect(self.col_bounds())
    }

    /// Whether a tile is too small for the bevel's light edge.
    fn bevel_plain(&self, rc: Rect) -> bool {
        let (cols, rows) = self.ctx.theme.style.bevel.plain_below;
        rc.w < cols || rc.h / 2 < rows
    }

    /// The bevel's light or dark edge on a tile of colour `face`.
    fn bevel_edge(&self, face: Rgb, light: bool) -> Rgb {
        let th = self.ctx.theme;
        let bv = th.style.bevel;
        let rim = if th.is_dark() { 1.0 } else { 0.8 };
        match (bv.neutral, light) {
            (true, true) => face.mix(crate::theme::sonokai::FG, bv.light),
            (true, false) => face.mix(crate::theme::sonokai::BLACK, bv.dark),
            (false, true) => face.lighten(bv.light),
            (false, false) => face.lighten(-bv.dark * rim),
        }
    }

    /// Cuts each tile's top left and bottom right corners on the diagonal:
    /// `◤` in the light edge's colour, `◢` in the dark edge's, over the tile's
    /// face, read from the four-sub-row canvas.
    fn diagonal_corners(&self, buf: &mut Buffer, cells: CellRect, fine: &[Rgb], draw: &[DrawTile]) {
        let w = self.w as usize;
        let at = |col: i32, row: i32, sx: i32, sy: i32| fine[(4 * row + sy) as usize * w + (2 * col + sx) as usize];
        for d in draw.iter().filter(|d| d.depth > 0 && !d.dissolve && d.alpha >= 0.5) {
            if matches!(d.kind, TileKind::Dir { open: true, .. }) {
                continue;
            }
            let r = self.tile_cells(d);
            let (c0, c1) = (r.x, r.right() - 1);
            let (r0, r1) = (r.y / 2, r.bottom() / 2 - 1);
            if c1 - c0 < 2 || r1 - r0 < 1 || c0 < 0 || r0 < 0 || c1 >= cells.width as i32 || r1 >= cells.height as i32 {
                continue;
            }
            let mut cut = |col: i32, row: i32, sym: &str, fg: Rgb, bg: Rgb| {
                buf[(cells.x + col as u16, cells.y + row as u16)]
                    .set_symbol(sym)
                    .set_fg(fg.to_color())
                    .set_bg(bg.to_color());
            };
            cut(c0, r0, "◤", at(c0, r0, 0, 0), at(c0, r0, 1, 2));
            cut(c1, r1, "◢", at(c1, r1, 1, 3), at(c1, r1, 0, 0));
        }
    }

    /// The canvas at four sub-rows per cell (each pixel's top and bottom half),
    /// with the edges across a quarter row thick: the seam, or the bevel's dark
    /// edge, in the bottom sub-row of each tile's last pixel row, and the
    /// bevel's light edge in the top sub-row of its first. `lit` is the tile
    /// Spotlight lights, if any.
    fn quarter_edges(&self, layers: &Layers, lit: Option<Rect>) -> Vec<Rgb> {
        let Layers {
            base,
            pre,
            canvas,
            owner,
            fills,
            faces,
            plain,
        } = *layers;
        let th = self.ctx.theme;
        let st = th.style;
        let (w, h) = (self.w as usize, self.h as usize);
        let dl = if th.is_dark() { -0.15 } else { -0.12 };
        let lit = lit.map(px);
        let mut fine = Vec::with_capacity(w * h * 2);
        for y in 0..h {
            let row = &canvas[y * w..(y + 1) * w];
            fine.extend_from_slice(row);
            fine.extend_from_slice(row);
        }
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let k = owner[i];
                if k == u32::MAX || !fills[i] {
                    continue;
                }
                let left = x == 0 || owner[i - 1] != k;
                let right = x + 1 == w || owner[i + 1] != k;
                let top = y == 0 || owner[i - w] != k;
                let bottom = y + 1 == h || owner[i + w] != k;
                let (mut up, mut down) = (None, None);
                match st.border {
                    Border::FineBevel => {
                        let bv = st.bevel;
                        // The edges down, drawn by `paint_tile`: where one
                        // meets an edge across, it keeps the corner, except
                        // the light one when it does not run the full height.
                        let small = plain.get(k as usize).copied().unwrap_or(false);
                        let light_side = left && !small;
                        let dark_side = right && !bv.one_line;
                        if bottom && !dark_side && !(light_side && bv.full_left) {
                            down = Some(self.bevel_edge(faces[i], false));
                        }
                        if top && !bv.one_line && !small && !light_side && !dark_side {
                            up = Some(self.bevel_edge(faces[i], true));
                        }
                    }
                    Border::SeamSingle | Border::SeamMix | Border::SeamNeutral
                        if y + 1 < h && owner[i + w] != k && owner[i + w] != u32::MAX =>
                    {
                        // A pixel already in a seam down keeps it.
                        down = Some(if pre[i] != base[i] {
                            pre[i]
                        } else {
                            match st.border {
                                Border::SeamMix => base[i].mix(base[i + w], 0.5).lighten(dl),
                                Border::SeamNeutral => base[i].lerp(th.chrome, 0.6),
                                _ => base[i].lighten(dl),
                            }
                        });
                    }
                    _ => {}
                }
                // Whatever the selection did to the pixel, done to its edge too.
                let finish = |c: Rgb| {
                    if lit.is_some_and(|r| !r.contains(x as i32, y as i32)) {
                        c.lerp(th.bg, st.spotlight)
                    } else if canvas[i] != pre[i] {
                        canvas[i]
                    } else {
                        c
                    }
                };
                if let Some(c) = up {
                    fine[2 * y * w + x] = finish(c);
                }
                if let Some(c) = down {
                    fine[(2 * y + 1) * w + x] = finish(c);
                }
            }
        }
        fine
    }

    /// Darkens everything outside `r`.
    fn spotlight(&self, canvas: &mut [Rgb], r: Rect) {
        self.spotlight_px(canvas, px(r));
    }

    /// Darkens everything outside `r`, given in canvas pixels.
    fn spotlight_px(&self, canvas: &mut [Rgb], r: Rect) {
        let bg = self.ctx.theme.bg;
        for y in 0..self.h {
            for x in 0..self.w {
                if !r.contains(x, y) {
                    let i = (y * self.w + x) as usize;
                    canvas[i] = canvas[i].lerp(bg, self.ctx.theme.style.spotlight);
                }
            }
        }
    }

    /// Paints the top and bottom edges of a thick frame inside `r`.
    fn thick(&self, canvas: &mut [Rgb], r: Rect) {
        let accent = self.ctx.theme.accent;
        let r = px(r).intersect(self.bounds());
        for x in r.x..r.right() {
            for y in [r.y, r.bottom() - 1] {
                canvas[(y * self.w + x) as usize] = accent;
            }
        }
    }

    /// Line-drawn boxes: around tiles in the neon style, and around open
    /// folders with framed headers.
    fn lines(&self, buf: &mut Buffer, cells: CellRect, d: &DrawTile) {
        if d.depth <= 0 {
            return;
        }
        let th = self.ctx.theme;
        let st = th.style;
        let r = self.shown(d.rect.to_rect(), d.depth).intersect(self.col_bounds());
        if r.is_empty() {
            return;
        }
        let open = matches!(d.kind, TileKind::Dir { open: true, .. });
        let header = matches!(d.kind, TileKind::Dir { header: Some(_), .. });
        let chars = &ROUNDED;
        if open && header && st.header == Header::Frame {
            let colour = match st.surface {
                Surface::Neon => th.folder_body(0).with_l(0.62).with_c(0.12).to_rgb(),
                _ => th.dim.mix(th.bg, 0.25),
            };
            boxed(buf, cells, r, colour, chars);
            return;
        }
        if !open && matches!(st.border, Border::Hairline | Border::Eighth) {
            let line = self.base(d);
            let line = line.with_l(line.l - if th.is_dark() { 0.13 } else { 0.10 }).to_rgb();
            let (c0, c1) = (r.x, r.right() - 1);
            let (r0, r1) = ((r.y + 1) / 2, r.bottom() / 2 - 1);
            if c1 > c0 && r1 >= r0 {
                let (v, h, corner) = if st.border == Border::Hairline {
                    ("│", "─", "┘")
                } else {
                    ("▕", "▁", "▁")
                };
                for row in r0..r1 {
                    set_line(buf, cells, c1, row, v, line);
                }
                for col in c0..c1 {
                    set_line(buf, cells, col, r1, h, line);
                }
                set_line(buf, cells, c1, r1, corner, line);
            }
        }
        if !open && st.glyph_fill() {
            self.glyphs(buf, cells, d, r);
            return;
        }
        if !open && st.glyphs != Glyphs::Blocks {
            match st.grid {
                Grid::Frames => {
                    frame_tile(buf, cells, r, &DOUBLE, th);
                    return;
                }
                Grid::Corners => {
                    frame_tile(buf, cells, r, &CORNERS, th);
                    return;
                }
                _ => {}
            }
        }
        if !open && self.boxed_surface() {
            let base = self.base(d);
            let colour = base.with_l(0.80).with_c(base.c.max(0.14));
            boxed(buf, cells, r, colour.to_rgb(), chars);
        }
    }

    /// Fills a tile's cells with characters: shade dithering, braille
    /// stipple, a hatch for its type, or its own name.
    fn glyphs(&self, buf: &mut Buffer, cells: CellRect, d: &DrawTile, r: Rect) {
        let th = self.ctx.theme;
        let st = th.style;
        let base = self.base(d);
        let (r0, r1) = ((r.y + 1) / 2, r.bottom() / 2 - 1);
        if r1 < r0 || r.w < 1 {
            return;
        }
        let rows = (r1 - r0 + 1) as f64;
        let cols = r.w as f64;
        let fg = match st.surface {
            Surface::Typeset => base.to_rgb().mix(th.text_on(base.to_rgb()), 0.3),
            Surface::Pattern if th.ansi_on() => th.ink_dark,
            Surface::Dotted(_) => base.with_l(base.l + 0.02).to_rgb(),
            Surface::Texture => base.with_l(base.l + 0.06).to_rgb(),
            Surface::Pattern | Surface::Marks => base.with_l(base.l + 0.07).to_rgb(),
            _ => base.with_l(base.l + 0.04).to_rgb(),
        };
        let class = match d.key {
            TileKey::Node(n) if d.is_dir() => self.dominant.get(&n).copied().unwrap_or(FileClass::Other),
            TileKey::Node(n) => self.tree.class(n),
            TileKey::Rest(_) => FileClass::Folder,
        };
        let name: Vec<char> = match d.key {
            TileKey::Node(n) => text::sanitize(self.tree.name(n))
                .chars()
                .map(|c| {
                    if text::width(c.encode_utf8(&mut [0; 4])) == 1 {
                        c
                    } else {
                        '·'
                    }
                })
                .chain("   ".chars())
                .collect(),
            TileKey::Rest(_) => vec!['·', ' '],
        };
        for row in r0..=r1 {
            for col in r.x..r.right() {
                let u = (col - r.x) as f64 / cols;
                let v = (row - r0) as f64 / rows;
                // Light from the top left, falling off towards the bottom right.
                let light = (1.0 - ((u - 0.3).powi(2) + (v - 0.3).powi(2)) * 1.3).clamp(0.0, 1.0);
                let sym: String = match st.surface {
                    Surface::Dither => {
                        const SHADES: [&str; 5] = [" ", "░", "▒", "▓", "█"];
                        let bayer = [[0.0, 0.5], [0.75, 0.25]][(row & 1) as usize][(col & 1) as usize];
                        let q = (light * 4.0 + bayer - 0.35).round().clamp(0.0, 4.0) as usize;
                        SHADES[q].into()
                    }
                    Surface::Braille => {
                        let dots = (light * 8.0 + hash01(col, row) * 1.5 - 0.5).round().clamp(0.0, 8.0) as u32;
                        let mut bits = 0u32;
                        let mut order: [u32; 8] = [0, 1, 2, 3, 4, 5, 6, 7];
                        let mut h = (hash01(col * 3 + 1, row * 5 + 2) * 40320.0) as usize;
                        for i in (1..8).rev() {
                            order.swap(i, h % (i + 1));
                            h /= i + 1;
                        }
                        for &b in order.iter().take(dots as usize) {
                            bits |= 1 << b;
                        }
                        char::from_u32(0x2800 + bits).unwrap_or(' ').into()
                    }
                    Surface::Pattern if st.glyphs != Glyphs::Blocks => {
                        // Sparse ASCII hatching, every other column, dim.
                        if (col - r.x) % 2 == 1 {
                            continue;
                        }
                        ascii_pattern(class).into()
                    }
                    Surface::Pattern => pattern(class).into(),
                    Surface::Texture => "░".into(),
                    Surface::Marks => {
                        // Sparse, and clear of the tile's edges.
                        let (c, rr) = (col - r.x, row - r0);
                        if c % 3 != 1 || rr % 2 != 1 || col >= r.right() - 1 || row >= r1 {
                            continue;
                        }
                        marks(class, st.glyphs == Glyphs::Ascii).into()
                    }
                    Surface::Dotted(kind) => {
                        let (c, rr) = (col - r.x, row - r0);
                        match kind {
                            0 => "·",
                            1 => "∙",
                            2 if (c + rr) % 2 == 0 => "·",
                            3 if c % 3 == 0 && rr % 2 == 0 => "•",
                            _ => " ",
                        }
                        .into()
                    }
                    Surface::Typeset => {
                        let k = (col - r.x + (row - r0) * 5).rem_euclid(name.len() as i32) as usize;
                        name[k].into()
                    }
                    _ => return,
                };
                set_line(buf, cells, col, row, &sym, fg);
                if st.glyphs != Glyphs::Blocks
                    && col >= 0
                    && row >= 0
                    && col < cells.width as i32
                    && row < cells.height as i32
                {
                    buf[(cells.x + col as u16, cells.y + row as u16)]
                        .modifier
                        .insert(Modifier::DIM);
                }
            }
        }
    }

    /// Draws every tile's right and bottom edge as one grid of lines, with
    /// proper junctions where lines meet.
    fn grid(&self, buf: &mut Buffer, cells: CellRect, draw: &[DrawTile], sel: Option<Rect>) {
        if matches!(self.ctx.theme.style.grid, Grid::Frames | Grid::Corners) {
            return;
        }
        let (cw, ch) = (cells.width as i32, cells.height as i32);
        let (h, v) = self.grid_masks(cells, draw);
        let ascii = self.ctx.theme.style.glyphs == Glyphs::Ascii;
        let at = |g: &Vec<bool>, c: i32, r: i32| c >= 0 && r >= 0 && c < cw && r < ch && g[(r * cw + c) as usize];
        let on = |c: i32, r: i32| at(&h, c, r) || at(&v, c, r);
        let grid = self.ctx.theme.style.grid;
        let over = self.ctx.theme.style.overline_across && !ascii;
        let line_colour = |under: Rgb| under.lighten(if self.ctx.theme.is_dark() { -0.16 } else { -0.12 });
        for row in 0..ch {
            for col in 0..cw {
                if !on(col, row) {
                    continue;
                }
                // Lines across are overlines on the row below, drawn after this
                // pass; a cell here only takes a line down.
                if over && !at(&v, col, row) {
                    continue;
                }
                // A line down reaches the top and bottom of its cell, so a line
                // in the cell above or below it reaches out to meet it: a side
                // that starts just below a line across joins it with `┬`.
                let up = at(&v, col, row) && on(col, row - 1);
                let down = at(&v, col, row + 1);
                let left = at(&h, col - 1, row);
                let right = at(&h, col + 1, row);
                let sym = if over {
                    down_line(grid, !at(&v, col, row + 1))
                } else {
                    junction(up, down, left, right, ascii, grid)
                };
                let cell = &buf[(cells.x + col as u16, cells.y + row as u16)];
                let under = match cell.bg {
                    Color::Rgb(r, g, b) => Rgb(r, g, b),
                    _ => self.ctx.theme.bg,
                };
                let mut line = line_colour(under);
                if matches!(self.ctx.theme.style.mark, Mark::Lines | Mark::LinesInside)
                    && sel.is_some_and(|r| on_frame(r, col, row))
                {
                    line = self.ctx.theme.accent;
                }
                set_line(buf, cells, col, row, sym, line);
            }
        }
        if over {
            self.overlines(buf, cells, draw, &h, line_colour);
        }
    }

    /// The lines across as overlines: along the top edge of the cell below
    /// each cell a line across runs through, in a darker shade of that cell,
    /// as the lines down are of theirs. Title bars are left out: their text
    /// would colour the line, and the bar's own edge already marks the
    /// boundary. Dashed lines take every other column, starting at each run's
    /// left end and always including its right end, where it meets a line down.
    fn overlines(&self, buf: &mut Buffer, cells: CellRect, draw: &[DrawTile], h: &[bool], colour: impl Fn(Rgb) -> Rgb) {
        let (cw, ch) = (cells.width as i32, cells.height as i32);
        let at = |c: i32, r: i32| c >= 0 && r >= 0 && c < cw && r < ch && h[(r * cw + c) as usize];
        let mut title = vec![false; (cw * ch).max(0) as usize];
        for d in draw
            .iter()
            .filter(|d| matches!(d.kind, TileKind::Dir { header: Some(_), .. }))
        {
            let r = self.shown(d.rect.to_rect(), d.depth).intersect(self.col_bounds());
            let row = (r.y + (r.y & 1)) / 2;
            for col in r.x.max(0)..r.right().min(cw) {
                if row >= 0 && row < ch {
                    title[(row * cw + col) as usize] = true;
                }
            }
        }
        let dashed = self.ctx.theme.style.grid == Grid::Dashed;
        for row in 0..ch - 1 {
            let mut start = 0;
            for col in 0..cw {
                if !at(col, row) {
                    continue;
                }
                if !at(col - 1, row) {
                    start = col;
                }
                if title[((row + 1) * cw + col) as usize] {
                    continue;
                }
                if dashed && (col - start) % 2 == 1 && at(col + 1, row) {
                    continue;
                }
                let cell = &mut buf[(cells.x + col as u16, cells.y + row as u16 + 1)];
                let under = match cell.bg {
                    Color::Rgb(r, g, b) => Rgb(r, g, b),
                    _ => self.ctx.theme.bg,
                };
                cell.set_fg(colour(under).to_color());
                cell.modifier.insert(OVERLINE);
            }
        }
    }

    /// Which cells the grid's lines run through: across (each tile's bottom
    /// row) and down (each tile's right column).
    fn grid_masks(&self, cells: CellRect, draw: &[DrawTile]) -> (Vec<bool>, Vec<bool>) {
        let (cw, ch) = (cells.width as i32, cells.height as i32);
        let mut h = vec![false; (cw * ch).max(0) as usize];
        let mut v = vec![false; (cw * ch).max(0) as usize];
        for d in draw.iter().filter(|d| d.depth > 0 && !d.dissolve && d.alpha >= 0.5) {
            let r = self.shown(d.rect.to_rect(), d.depth).intersect(self.col_bounds());
            let (c0, c1) = (r.x, r.right() - 1);
            let (r0, r1) = (r.y / 2, (r.bottom() - 1) / 2);
            if c1 < c0 || r1 < r0 || c1 >= cw {
                continue;
            }
            for row in r0.max(0)..=r1.min(ch - 1) {
                v[(row * cw + c1) as usize] = true;
            }
            if r1 < ch {
                for col in c0.max(0)..=c1 {
                    h[(r1 * cw + col) as usize] = true;
                }
            }
        }
        (h, v)
    }

    /// For `Mark::Edge`: the cells the lines around `r` (a tile in columns and
    /// half rows) run through, and the tile's first and last column and row.
    /// The tile's own right column and bottom row carry its lines; the column
    /// to its left and the row above count only where a grid line runs there,
    /// never a title bar or the map's edge.
    /// Lines across drawn with `_` sit at the foot of their cells, so those
    /// cells are not split across: the light runs down to the `_`.
    fn edge_light(&self, cells: CellRect, draw: &[DrawTile], r: Rect) -> (Vec<(i32, i32)>, [i32; 4], bool) {
        let (cw, ch) = (cells.width as i32, cells.height as i32);
        let (h, v) = self.grid_masks(cells, draw);
        let at =
            |g: &Vec<bool>, c: i32, row: i32| c >= 0 && row >= 0 && c < cw && row < ch && g[(row * cw + c) as usize];
        let (c0, c1) = (r.x, r.right() - 1);
        let (r0, r1) = (r.y / 2, (r.bottom() - 1) / 2);
        let floor = matches!(self.ctx.theme.style.grid, Grid::Floors | Grid::Brackets | Grid::Leaning);
        let left = at(&v, c0 - 1, r0);
        let up = !floor && at(&h, c0, r0 - 1);
        let (ca, ra) = (c0 - left as i32, r0 - up as i32);
        let mut ring = Vec::new();
        if !floor {
            for col in ca..=c1 {
                ring.push((col, r1));
                if up {
                    ring.push((col, ra));
                }
            }
        }
        // Without split rows across, the columns run down to the last row.
        let end = if floor { r1 + 1 } else { r1 };
        for row in ra..end {
            ring.push((c1, row));
            if left {
                ring.push((ca, row));
            }
        }
        ring.retain(|&(c, row)| c >= 0 && row >= 0 && c < cw && row < ch);
        (ring, [c0, c1, r0, r1], floor)
    }

    /// Writes the tile's text: a folder's title and size, a file's name and
    /// size, or the count of small items.
    /// Where a tile's text may go, or `None` when it has no room for any.
    fn text_area(&self, buf: &Buffer, cells: CellRect, d: &DrawTile) -> Option<TextArea> {
        let r = self.shown(d.rect.to_rect(), d.depth).intersect(self.col_bounds());
        let th = self.ctx.theme;
        let st = th.style;
        // A tile too small for its name can still hold one character.
        let min_w = if d.is_leaf() && st.small != Small::Blank { 3 } else { 4 };
        // The view's root is named in the breadcrumb, not on the map.
        if r.w < min_w || d.depth <= 0 {
            return None;
        }
        let open = matches!(d.kind, TileKind::Dir { open: true, .. });
        let boxed = self.boxed_surface() && !open;
        let mut first_row = (r.y + 1) / 2;
        let mut last_row = r.bottom() / 2 - 1;
        let x = r.x + 1;
        let mut right = r.right() - 1;
        if boxed {
            first_row += 1;
            last_row -= 1;
            right -= 1;
        }
        if st.surface == Surface::Shadow {
            right -= 1;
        }
        // Text below the bevel's light top edge, in tiles tall enough for it.
        if st.border == Border::FineBevel && st.bevel.text_below && !open && r.h / 2 >= 4 {
            first_row += 1;
        }
        // The grid line runs along each tile's bottom row (a frame's bottom
        // is taken off above; corner marks leave the row's middle free). Drawn
        // as an overline, it is on the top of the first row instead, and text
        // there would colour it, so text starts a row lower.
        if st.glyphs != Glyphs::Blocks && !open && !matches!(st.grid, Grid::Frames | Grid::Corners) {
            if !st.overline_across {
                last_row -= 1;
            } else if (0..cells.width as i32).contains(&x)
                && (0..cells.height as i32).contains(&first_row)
                && buf[(cells.x + x as u16, cells.y + first_row as u16)]
                    .modifier
                    .contains(OVERLINE)
            {
                first_row += 1;
            }
        }
        // A gap or even edge along the bottom takes the last half row, and a
        // quarter-row edge the last row's bottom: text stays above them.
        let even_line = st.edge_w > 1 && matches!(st.border, Border::Seam | Border::FineBevel);
        if st.quarter_rows
            || even_line
            || matches!(
                st.border,
                Border::ThinGap
                    | Border::RoundGap
                    | Border::Grout
                    | Border::FineShadow
                    | Border::SeamSingle
                    | Border::SeamMix
                    | Border::SeamNeutral
            )
        {
            last_row = last_row.min((r.bottom() - 1) / 2 - 1);
        }
        (last_row >= first_row && right > x).then_some(TextArea {
            r,
            x,
            right,
            first: first_row,
            last: last_row,
        })
    }

    /// A tile's label. Returns whether it is a file or closed folder whose
    /// name does not fit (`Style::small`).
    fn label(&self, buf: &mut Buffer, cells: CellRect, canvas: &[Rgb], d: &DrawTile) -> bool {
        let Some(area) = self.text_area(buf, cells, d) else {
            return d.is_leaf() && d.depth > 0;
        };
        let TextArea {
            r,
            x,
            right,
            first: first_row,
            last: last_row,
        } = area;
        let th = self.ctx.theme;
        let st = th.style;
        let max = (right - x) as usize;
        match (&d.kind, d.key) {
            (TileKind::Dir { header: Some(_), .. }, TileKey::Node(n)) => {
                let row = (r.y + (r.y & 1)) / 2;
                self.header_label(buf, cells, canvas, d, n, r, row);
            }
            (TileKind::Dir { header: None, .. } | TileKind::File, TileKey::Node(n)) => {
                let full = text::sanitize(self.tree.name(n));
                let bg = cell_bg(canvas, self.w, x, first_row);
                let (mut fg, mut sub) = (th.text_on(bg), th.subtext_on(bg));
                let icon = (st.icons && !d.is_dir()).then(|| icon(self.tree.class(n)));
                let (rank, share) = self.size_rank(d.weight);
                let prefix = if st.size_mark == SizeMark::Rank && rank < 10 {
                    format!("{}.", rank + 1)
                } else {
                    String::new()
                };
                let room = max
                    .saturating_sub(if icon.is_some() { 2 } else { 0 })
                    .saturating_sub(text::width(&prefix));
                let cut = if d.is_dir() {
                    text::truncate_end(&full, room)
                } else {
                    text::truncate_middle(&full, room)
                };
                let fits = self.name_fits(&full, &cut);
                if !fits {
                    // Something else in the tile, or the cut name where it
                    // still says something; a name cut to a letter or two
                    // says nothing, so the tile stays clean. With the
                    // extension and size, a tile with no room for the size
                    // stays clean too.
                    let drew = self.small_label(buf, cells, canvas, d, n, &full, area);
                    let says_little = cut.is_empty() || (cut.ends_with('…') && text::width(&cut) < 5);
                    if drew || matches!(st.small, Small::Key | Small::ExtSize) || says_little {
                        return true;
                    }
                }
                let mut name = match icon {
                    Some(i) => format!("{prefix}{i} {cut}"),
                    None => format!("{prefix}{cut}"),
                };
                let mut size = text::size(d.weight);
                let f = self.tree.flags(n);
                if f.contains(Flags::UNREADABLE) {
                    size = "unreadable".into();
                } else if f.contains(Flags::FOLDED) {
                    size.push_str(" · folded");
                }
                let mut bold = d.is_dir() || st.bold_names;
                let mut size_bold = false;
                let top = share < TOP_SHARE;
                match st.size_mark {
                    SizeMark::None | SizeMark::Rank => {}
                    SizeMark::BoldTop => {
                        bold |= top;
                        size_bold = top;
                    }
                    SizeMark::Fade => {
                        fg = fg.mix(bg, 0.6 * share);
                        sub = sub.mix(bg, 0.6 * share);
                    }
                    SizeMark::Hue => {
                        fg = size_tint(fg, share);
                        sub = size_tint(sub, share);
                    }
                    SizeMark::BoldTopHue if top => {
                        bold = true;
                        size_bold = true;
                    }
                    SizeMark::BoldTopHue => {
                        fg = size_tint(fg, share);
                        sub = size_tint(sub, share);
                    }
                    SizeMark::Units => (sub, size_bold) = unit_ink(sub, bg, d.weight),
                    SizeMark::Caps if top => name = name.to_ascii_uppercase(),
                    SizeMark::Caps => {}
                    SizeMark::Hashes => {
                        // With the short size where the long one leaves no room.
                        let hashes = "#".repeat(5 - ((share * 5.0) as usize).min(4));
                        let long = format!("{size} {hashes}");
                        let short = format!("{} {hashes}", text::size_short(d.weight));
                        if let Some(s) = [long, short].into_iter().find(|s| text::width(s) <= max) {
                            size = s;
                        }
                    }
                }
                let two = last_row > first_row && text::width(&size) <= max;
                match st.label {
                    Label::TwoLine | Label::NameOnly => {
                        put(buf, cells, canvas, self.w, x, first_row, &name, fg, bold);
                        if two && st.label == Label::TwoLine {
                            put(buf, cells, canvas, self.w, x, first_row + 1, &size, sub, size_bold);
                        }
                    }
                    Label::Center => {
                        let mid = (first_row + last_row) / 2;
                        let row = if two && mid + 1 > last_row { mid - 1 } else { mid };
                        let row = row.max(first_row);
                        let cx = |s: &str| x + ((max as i32 - text::width(s) as i32) / 2).max(0);
                        put(buf, cells, canvas, self.w, cx(&name), row, &name, fg, bold);
                        if two && row < last_row {
                            put(buf, cells, canvas, self.w, cx(&size), row + 1, &size, sub, size_bold);
                        }
                    }
                    Label::Chip => {
                        let chip = bg.lighten(if th.is_dark() { -0.13 } else { -0.10 });
                        let ink = th.text_on(chip);
                        let name = text::truncate_middle(&name, max.saturating_sub(2));
                        put_on(buf, cells, x, first_row, &format!(" {name} "), ink, chip, bold);
                        if two && text::width(&size) + 2 <= max {
                            let s = format!(" {size} ");
                            put_on(buf, cells, x, first_row + 1, &s, ink.mix(chip, 0.25), chip, false);
                        }
                    }
                }
                return !fits;
            }
            (TileKind::Rest { count, .. }, _) => {
                let bg = cell_bg(canvas, self.w, r.x, first_row);
                let dot = bg.lighten(if th.is_dark() { st.rest_dots } else { -st.rest_dots });
                if st.rest_glyph != " " {
                    // On a text map the last column carries the line down.
                    let last_col = if st.glyphs == Glyphs::Blocks {
                        right.min(r.right() - 1)
                    } else {
                        right - 1
                    };
                    for row in first_row..=last_row {
                        for col in x.max(r.x)..=last_col {
                            put_raw(
                                buf,
                                cells,
                                col,
                                row,
                                st.rest_glyph,
                                dot,
                                cell_bg(canvas, self.w, col, row),
                            );
                        }
                    }
                }
                let label = format!("{} smaller", text::count(*count as u64));
                if text::width(&label) + 2 <= r.w as usize {
                    let mid = (first_row + last_row) / 2;
                    let lx = r.x + (r.w - text::width(&label) as i32) / 2;
                    put(buf, cells, canvas, self.w, lx, mid, &label, th.text_on(bg), false);
                }
            }
            _ => {}
        }
        false
    }

    /// Where a tile of `weight` ranks among the files and closed folders on
    /// screen: its index from the largest, and that index as a share of them
    /// (0 for the largest, near 1 for the smallest).
    fn size_rank(&self, weight: u64) -> (usize, f64) {
        let i = self.sizes.partition_point(|&s| s > weight);
        (i, i as f64 / self.sizes.len().max(1) as f64)
    }

    /// Whether the name as cut, `shown`, still says what `full` is. With
    /// `Small::Blank` a name cut to a few letters still counts (the tile is
    /// then left clean); with `Small::Peek` any cut name gets the tag; else a
    /// name losing more than `Style::small_cut` of its characters does not
    /// fit.
    fn name_fits(&self, full: &str, shown: &str) -> bool {
        let st = self.ctx.theme.style;
        if shown.is_empty() {
            return false;
        }
        // A file name is cut in the middle (`bo…lac`), a folder's at the end.
        if shown == full {
            return true;
        }
        match st.small {
            Small::Blank => return text::width(shown) >= 5,
            Small::Peek => return false,
            _ => {}
        }
        let kept = text::width(shown) - 1;
        kept as f64 >= (1.0 - st.small_cut) * text::width(full) as f64
    }

    /// What a file or closed folder shows in place of a name that does not
    /// fit, in the `Style::small` way. Returns whether it drew anything.
    #[allow(clippy::too_many_arguments)]
    fn small_label(
        &self,
        buf: &mut Buffer,
        cells: CellRect,
        canvas: &[Rgb],
        d: &DrawTile,
        n: NodeId,
        full: &str,
        a: TextArea,
    ) -> bool {
        use unicode_segmentation::UnicodeSegmentation;
        let th = self.ctx.theme;
        let max = (a.right - a.x) as usize;
        let mid = (a.first + a.last) / 2;
        let bg = cell_bg(canvas, self.w, a.x, mid);
        let centre = |s: &str| a.x + ((max as i32 - text::width(s) as i32) / 2).max(0);
        let mut show = |s: &str| {
            let fits = !s.is_empty() && text::width(s) <= max;
            if fits {
                put(buf, cells, canvas, self.w, centre(s), mid, s, th.subtext_on(bg), false);
            }
            fits
        };
        let ext = if d.is_dir() {
            "/".to_string()
        } else {
            extension(full).map_or_else(String::new, |e| format!(".{e}"))
        };
        match th.style.small {
            Small::Icon => show(if d.is_dir() { "/" } else { icon(self.tree.class(n)) }),
            // Without its dot when the dot does not fit.
            Small::Ext => show(&ext) || show(ext.trim_start_matches('.')),
            Small::Size => show(&text::size_short(d.weight)),
            Small::ExtSize => {
                // Where the name and size would be: the extension over the
                // size, or beside it on one row; the size alone where only it
                // fits; nothing where the size does not fit.
                let size_in = |room: usize| {
                    [text::size(d.weight), text::size_short(d.weight)]
                        .into_iter()
                        .find(|s| text::width(s) <= room)
                };
                let top = cell_bg(canvas, self.w, a.x, a.first);
                let (fg, sub) = (th.text_on(top), th.subtext_on(top));
                let ext_w = text::width(&ext);
                if a.last > a.first
                    && (1..=max).contains(&ext_w)
                    && let Some(size) = size_in(max)
                {
                    put(buf, cells, canvas, self.w, a.x, a.first, &ext, fg, d.is_dir());
                    put(buf, cells, canvas, self.w, a.x, a.first + 1, &size, sub, false);
                } else if ext_w > 0
                    && let Some(size) = size_in(max.saturating_sub(ext_w + 1))
                {
                    let after = put(buf, cells, canvas, self.w, a.x, a.first, &ext, fg, d.is_dir());
                    put(buf, cells, canvas, self.w, after + 1, a.first, &size, sub, false);
                } else if let Some(size) = size_in(max) {
                    put(buf, cells, canvas, self.w, a.x, a.first, &size, sub, false);
                } else {
                    return false;
                }
                true
            }
            Small::Down => {
                let rows = (a.last - a.first + 1) as usize;
                if rows < 3 {
                    return false;
                }
                let letters: Vec<&str> = full.graphemes(true).collect();
                let cut = letters.len() > rows;
                let col = centre("x");
                let fg = th.text_on(bg);
                for (i, &g) in letters.iter().take(rows).enumerate() {
                    let g = if cut && i + 1 == rows { "…" } else { g };
                    put(buf, cells, canvas, self.w, col, a.first + i as i32, g, fg, d.is_dir());
                }
                true
            }
            Small::Blank | Small::Peek | Small::Key | Small::Fold => false,
        }
    }

    /// With `Small::Peek`: a tag under the selected tile, or over it at the
    /// map's foot, with the full name and size its own label has no room for.
    fn peek(&self, buf: &mut Buffer, cells: CellRect, d: &DrawTile) {
        let Some(n) = d.key_node() else { return };
        let th = self.ctx.theme;
        let r = self.shown(d.rect.to_rect(), d.depth).intersect(self.col_bounds());
        let mut name = text::sanitize(self.tree.name(n));
        if d.is_dir() {
            name.push('/');
        }
        let size = format!("  {} ", text::size(d.weight));
        let (cw, ch) = (cells.width as i32, cells.height as i32);
        let name = text::truncate_middle(&name, (cw as usize).saturating_sub(text::width(&size) + 1));
        let w = (text::width(&name) + text::width(&size) + 1) as i32;
        let below = (r.bottom() + 1) / 2;
        let row = if below < ch { below } else { (r.y / 2 - 1).max(0) };
        let col = r.x.min(cw - w).max(0);
        let (ink, bg) = (th.bg, th.text);
        let x = put_on(buf, cells, col, row, &format!(" {name}"), ink, bg, true);
        put_on(buf, cells, x, row, &size, ink.mix(bg, 0.3), bg, false);
    }

    /// With `Small::Key`: a tag (1 to 9, then a to z) in the middle of each
    /// tile in `nameless`, in reading order. Returns the tags for the key.
    fn tag(&self, buf: &mut Buffer, cells: CellRect, canvas: &[Rgb], nameless: &[&DrawTile]) -> Vec<(char, NodeId)> {
        const TAGS: &str = "123456789abcdefghijklmnopqrstuvwxyz";
        let mut spots: Vec<(TextArea, NodeId)> = nameless
            .iter()
            .filter_map(|d| Some((self.text_area(buf, cells, d)?, d.key_node()?)))
            .collect();
        spots.sort_by_key(|(a, _)| ((a.first + a.last) / 2, a.x));
        spots
            .into_iter()
            .zip(TAGS.chars())
            .map(|((a, n), tag)| {
                let mid = (a.first + a.last) / 2;
                let col = a.x + ((a.right - a.x - 1) / 2).max(0);
                let bg = cell_bg(canvas, self.w, col, mid);
                put(
                    buf,
                    cells,
                    canvas,
                    self.w,
                    col,
                    mid,
                    &tag.to_string(),
                    self.ctx.theme.text_on(bg),
                    true,
                );
                (tag, n)
            })
            .collect()
    }

    /// An open folder's title row, in the header style.
    #[allow(clippy::too_many_arguments)]
    fn header_label(
        &self,
        buf: &mut Buffer,
        cells: CellRect,
        canvas: &[Rgb],
        d: &DrawTile,
        n: NodeId,
        r: Rect,
        row: i32,
    ) {
        let th = self.ctx.theme;
        let st = th.style;
        let name = self.title(d);
        let size = text::size(d.weight);
        let framed = st.header == Header::Frame;
        // Inside a frame the title sits in the top line, between corner and line.
        let (x0, x1) = if framed {
            (r.x + 2, r.right() - 2)
        } else {
            (r.x + 1, r.right() - 1)
        };
        let max = (x1 - x0).max(0) as usize;
        let (pre, post) = match st.header {
            Header::Slash => ("/ ", " /"),
            Header::Frame => (" ", " "),
            _ => ("", ""),
        };
        let deco = text::width(pre) + text::width(post);
        let size_w = text::width(&size) + if framed { 2 } else { 0 };
        let room = max.saturating_sub(deco);
        // The name matters more than the size: when both do not fit, drop the size.
        let with_size = text::width(&name) + size_w + 2 <= room
            || text::truncate_end(&name, room.saturating_sub(size_w + 2))
                .chars()
                .count()
                >= 8;
        let name_max = if with_size {
            room.saturating_sub(size_w + 2)
        } else {
            room
        };
        let shown = text::truncate_end(&name, name_max);
        if shown.ends_with('…') && text::width(&shown) < 5 {
            return;
        }
        let bg = cell_bg(canvas, self.w, x0, row);
        let fg = th.text_on(bg);
        let faint = th.subtext_on(bg).mix(bg, 0.35);
        let mut x = x0;
        if !pre.is_empty() {
            x = put(buf, cells, canvas, self.w, x, row, pre, faint, false);
        }
        x = put(buf, cells, canvas, self.w, x, row, &shown, fg, true);
        if !post.is_empty() {
            x = put(buf, cells, canvas, self.w, x, row, post, faint, false);
        }
        if with_size && size_w < max {
            let size_s = if framed { format!(" {size} ") } else { size.clone() };
            let sx = x1 - text::width(&size_s) as i32;
            if st.header == Header::Rule && sx > x + 2 {
                let rule = "─".repeat((sx - x - 2) as usize);
                let line = th.subtext_on(bg).mix(bg, 0.5);
                put(buf, cells, canvas, self.w, x + 1, row, &rule, line, false);
            }
            // The size can sit off the band (tab headers), so read the colour under it.
            let under = cell_bg(canvas, self.w, sx, row);
            put(
                buf,
                cells,
                canvas,
                self.w,
                sx,
                row,
                &size_s,
                th.subtext_on(under),
                false,
            );
        }
        let f = self.tree.flags(n);
        if f.contains(Flags::ERROR_BELOW) || f.contains(Flags::UNREADABLE) {
            put(buf, cells, canvas, self.w, x1, row, "!", th.error, true);
        }
    }
}

impl DrawTile {
    fn is_dir(&self) -> bool {
        matches!(self.kind, TileKind::Dir { .. })
    }

    /// A file or closed folder: labelled with its own name and size.
    fn is_leaf(&self) -> bool {
        matches!(self.kind, TileKind::File | TileKind::Dir { header: None, .. })
    }
}

/// Where a tile's text may go: columns `x..right`, rows `first..=last`, in a
/// tile shown at `r` (columns and half rows).
#[derive(Clone, Copy)]
struct TextArea {
    r: Rect,
    x: i32,
    right: i32,
    first: i32,
    last: i32,
}

/// The share of the tiles on screen, largest first, that `SizeMark` treats
/// as the big ones.
const TOP_SHARE: f64 = 0.10;

/// Text tinted by a tile's place in the size order (`share` 0 for the
/// largest): red on the largest, through orange to grey on the smallest. Dark
/// text stays dark and light text light, a little nearer the middle so the
/// colour shows.
fn size_tint(ink: Rgb, share: f64) -> Rgb {
    let share = share.clamp(0.0, 1.0);
    let l = if Lch::from_rgb(ink).l < 0.5 { 0.34 } else { 0.86 };
    Lch::new(l, 0.15 * (1.0 - share) + 0.01, 25.0 + 50.0 * share).to_rgb()
}

/// A size's colour and weight by its unit, as eza colours sizes: bytes and
/// KiB faint, MiB as they are, GiB and up warm and bold.
fn unit_ink(ink: Rgb, bg: Rgb, bytes: u64) -> (Rgb, bool) {
    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;
    if bytes < MIB {
        (ink.mix(bg, 0.45), false)
    } else if bytes < GIB {
        (ink, false)
    } else {
        (size_tint(ink, 0.0), true)
    }
}

/// A file name's extension, if it has a short one: `flac` from `a.flac`.
fn extension(name: &str) -> Option<&str> {
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty() && text::width(ext) <= 5).then_some(ext)
}

/// Lightness offset of a cushion lit from the top left: a little brighter near
/// the top-left corner, darker towards the bottom-right edge.
fn cushion(u: f64, v: f64) -> f64 {
    // A broad, low dome lit from the upper left: barely visible inside a big
    // tile, enough to stop it looking flat.
    let s = 0.9;
    let (nx, ny) = (-s * (1.0 - 2.0 * u), -s * (1.0 - 2.0 * v));
    let len = (nx * nx + ny * ny + 1.0).sqrt();
    let (lx, ly, lz) = (-0.41, -0.52, 0.75);
    let i = (nx * lx + ny * ly + lz) / len;
    (0.07 * (i - 0.75)).clamp(-0.05, 0.02)
}

/// A strong pillow, as in Van Wijk and van de Wetering's cushion treemaps:
/// a parabolic bump lit from the top left, dark towards the bottom right.
fn pillow(u: f64, v: f64) -> f64 {
    let (nx, ny) = (4.0 * u - 2.0, 4.0 * v - 2.0);
    let len = (nx * nx + ny * ny + 1.0).sqrt();
    let (lx, ly, lz) = (-0.45, -0.55, 0.70);
    let i = (nx * lx + ny * ly + lz) / len;
    (0.21 * (i - 0.70)).clamp(-0.24, 0.07)
}

/// Cold to hot: deep purple, purple, red, orange, yellow, in the terminal's colours.
fn heat(t: f64) -> Lch {
    use crate::theme::sonokai::*;
    let stops = [BG4.mix(PURPLE, 0.35), PURPLE, RED, ORANGE, YELLOW];
    let x = t.clamp(0.0, 1.0) * (stops.len() - 1) as f64;
    let i = (x.floor() as usize).min(stops.len() - 2);
    Lch::from_rgb(stops[i].mix(stops[i + 1], x - i as f64))
}

/// Smooth noise in about [-1, 1], for paint-like mottling.
fn value_noise(x: f64, y: f64) -> f64 {
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let s = |t: f64| t * t * (3.0 - 2.0 * t);
    let n = |i: f64, j: f64| hash01(i as i32 * 17 + 3, j as i32 * 31 + 11) * 2.0 - 1.0;
    let top = n(x0, y0) + (n(x0 + 1.0, y0) - n(x0, y0)) * s(fx);
    let bot = n(x0, y0 + 1.0) + (n(x0 + 1.0, y0 + 1.0) - n(x0, y0 + 1.0)) * s(fx);
    top + (bot - top) * s(fy)
}

/// An ASCII character for each file type, to tell types apart without colour.
fn ascii_pattern(class: FileClass) -> &'static str {
    match class {
        FileClass::Video => "%",
        FileClass::Image => "*",
        FileClass::Audio => "~",
        FileClass::Archive => "#",
        FileClass::Code => ";",
        FileClass::Document => "=",
        FileClass::Executable => "$",
        FileClass::Data => ":",
        FileClass::Cache => ",",
        FileClass::System => "`",
        FileClass::Other | FileClass::Folder => " ",
    }
}

/// The sparse mark for a file type's tiles, in characters no other texture
/// uses: ASCII, or geometric shapes.
fn marks(class: FileClass, ascii: bool) -> &'static str {
    match (class, ascii) {
        (FileClass::Video, true) => "@",
        (FileClass::Image, true) => "&",
        (FileClass::Audio, true) => "^",
        (FileClass::Archive, true) => "x",
        (FileClass::Code, true) => "{",
        (FileClass::Document, true) => "\"",
        (FileClass::Executable, true) => ">",
        (FileClass::Data, true) => "o",
        (FileClass::Cache, true) => "v",
        (FileClass::System, true) => "<",
        (_, true) => " ",
        (c, false) => icon(c),
    }
}

/// A small shape for a file type, shown before its name.
fn icon(class: FileClass) -> &'static str {
    match class {
        FileClass::Video => "▶",
        FileClass::Image => "◐",
        FileClass::Audio => "♪",
        FileClass::Archive => "■",
        FileClass::Code => "◇",
        FileClass::Document => "▤",
        FileClass::Executable => "◆",
        FileClass::Data => "◈",
        FileClass::Cache => "○",
        FileClass::System => "◉",
        FileClass::Other | FileClass::Folder => "▫",
    }
}

/// The hatch that fills a file type's tiles.
fn pattern(class: FileClass) -> &'static str {
    match class {
        FileClass::Video => "╱",
        FileClass::Image => "╲",
        FileClass::Audio => "≈",
        FileClass::Archive => "#",
        FileClass::Code => "┼",
        FileClass::Document => "═",
        FileClass::Executable => "▚",
        FileClass::Data => "∙",
        FileClass::Cache => "░",
        FileClass::System => "·",
        FileClass::Other => " ",
        FileClass::Folder => "·",
    }
}

/// A one-subcell bevel: light along the top and left edges, dark along the
/// bottom and right. It separates neighbours of the same colour without
/// spending a cell on a border.
fn bevel(from_left: i32, from_top: i32, from_right: i32, from_bottom: i32) -> f64 {
    if from_right == 0 || from_bottom == 0 {
        -0.075
    } else if from_left == 0 || from_top == 0 {
        0.035
    } else {
        0.0
    }
}

/// A soft diagonal band of light sweeping across a folder being scanned.
fn shimmer(r: Fr, x: f64, y: i32, t: f64) -> f64 {
    let period = 1.6;
    let phase = (t % period) / period * 1.6 - 0.3;
    let u = (x + 0.25 - r.x0) / r.w().max(1.0);
    let v = (y as f64 + 0.5 - r.y0) / r.h().max(1.0);
    let d = (u + v) / 2.0 - phase;
    0.055 * (-(d / 0.10).powi(2)).exp()
}

/// A stable pseudo-random value in [0, 1) for a subcell, for dissolves.
fn hash01(x: i32, y: i32) -> f64 {
    let mut h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    h ^= h >> 29;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 32;
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// Pixels across per column. Each cell is 2×2 pixels, drawn with a quadrant
/// block in at most two colours.
const QX: i32 = 2;

/// A layout rectangle (columns, half rows) in canvas pixels.
fn px(r: Rect) -> Rect {
    Rect::new(r.x * QX, r.y, r.w * QX, r.h)
}

/// Quadrant blocks by which quarters are drawn in the foreground: bit 0 top
/// left, 1 top right, 2 bottom left, 3 bottom right.
const QUADRANTS: [&str; 16] = [
    " ", "▘", "▝", "▀", "▖", "▌", "▞", "▛", "▗", "▚", "▐", "▜", "▄", "▙", "▟", "█",
];

/// The quarters a quadrant block draws in the foreground, if it is one.
pub fn quadrant_mask(sym: &str) -> Option<u8> {
    QUADRANTS.iter().position(|&q| q == sym).map(|i| i as u8)
}

/// The quadrant block that draws the quarters in `mask`.
pub fn quadrant(mask: u8) -> &'static str {
    QUADRANTS[(mask & 15) as usize]
}

fn far(a: Rgb, b: Rgb) -> i32 {
    let d = |x: u8, y: u8| (x as i32 - y as i32).pow(2);
    d(a.0, b.0) + d(a.1, b.1) + d(a.2, b.2)
}

/// The four pixels of a cell: top left, top right, bottom left, bottom right.
fn quad(canvas: &[Rgb], w: i32, col: i32, row: i32) -> [Rgb; 4] {
    let at = |x: i32, y: i32| canvas[(y * w + x) as usize];
    let (x, y) = (col * QX, row * 2);
    [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)]
}

/// Two colours and a quadrant for four pixels: the commonest colour is the
/// background, the one most unlike it the foreground, and each pixel takes
/// whichever of the two it is closer to. The background stays the larger
/// part, so text and lines drawn over the cell take the colour most of it shows.
fn two_colours(p: [Rgb; 4]) -> (Rgb, Rgb, u8) {
    let count = |c: Rgb| p.iter().filter(|&&q| q == c).count();
    let bg = *p.iter().max_by_key(|&&c| count(c)).unwrap_or(&p[0]);
    let fg = *p.iter().max_by_key(|&&c| far(c, bg)).unwrap_or(&bg);
    let mut mask = 0u8;
    for (i, &c) in p.iter().enumerate() {
        if c != bg && far(c, fg) <= far(c, bg) {
            mask |= 1 << i;
        }
    }
    if mask.count_ones() > 2 {
        (fg, bg, !mask & 15)
    } else {
        (bg, fg, mask)
    }
}

/// Converts the pixel canvas into cells of quadrant blocks, or with
/// `blocks` off, into whole cells of the commonest colour.
fn flush(buf: &mut Buffer, cells: CellRect, canvas: &[Rgb], w: i32, blocks: bool) {
    for row in 0..cells.height as i32 {
        for col in 0..cells.width as i32 {
            let (bg, fg, mask) = two_colours(quad(canvas, w, col, row));
            let mask = if blocks { mask } else { 0 };
            let cell = &mut buf[(cells.x + col as u16, cells.y + row as u16)];
            cell.reset();
            if mask == 0 {
                cell.set_symbol(" ").set_bg(bg.to_color());
            } else {
                cell.set_symbol(quadrant(mask))
                    .set_fg(fg.to_color())
                    .set_bg(bg.to_color());
            }
        }
    }
}

/// A quadrant's quarters at four sub-rows per cell, where bit `2 * row + col`
/// is one sub-pixel: each quarter is two sub-rows of one column.
fn fine_mask(q: u8) -> u8 {
    let mut m = 0u8;
    for (bit, sub) in [(1, 0b0000_0101), (2, 0b0000_1010), (4, 0b0101_0000), (8, 0b1010_0000)] {
        if q & bit != 0 {
            m |= sub;
        }
    }
    m
}

/// Converts a canvas of four sub-rows per cell (from `quarter_edges`) into
/// cells: quadrant blocks, plus `▂` and `▆` for edges a quarter row thick.
/// Each cell takes the two colours that fit its eight sub-pixels best and the
/// nearest shape; where none fits exactly (a corner where a line down meets a
/// line across), the shape that gives more to the larger colour, so the two
/// lines stay joined.
fn flush_fine(buf: &mut Buffer, cells: CellRect, fine: &[Rgb], w: i32) {
    let mut shapes: Vec<(u8, &str)> = (0..16u8).map(|q| (fine_mask(q), quadrant(q))).collect();
    shapes.push((0b1100_0000, "▂"));
    shapes.push((0b1111_1100, "▆"));
    let w = w as usize;
    let mut distinct: Vec<Rgb> = Vec::with_capacity(8);
    for row in 0..cells.height as usize {
        for col in 0..cells.width as usize {
            let mut p = [Rgb(0, 0, 0); 8];
            for r in 0..4 {
                for c in 0..2 {
                    p[2 * r + c] = fine[(4 * row + r) * w + 2 * col + c];
                }
            }
            let cell = &mut buf[(cells.x + col as u16, cells.y + row as u16)];
            cell.reset();
            if p.iter().all(|&c| c == p[0]) {
                cell.set_symbol(" ").set_bg(p[0].to_color());
                continue;
            }
            distinct.clear();
            for &c in &p {
                if !distinct.contains(&c) {
                    distinct.push(c);
                }
            }
            let (mut a, mut b, mut least) = (p[0], p[0], i64::MAX);
            for (n, &x) in distinct.iter().enumerate() {
                for &y in &distinct[n + 1..] {
                    let e: i64 = p.iter().map(|&c| far(c, x).min(far(c, y)) as i64).sum();
                    if e < least {
                        (a, b, least) = (x, y, e);
                    }
                }
            }
            // Which sub-pixels are `b`.
            let mut target = 0u8;
            for (k, &c) in p.iter().enumerate() {
                if far(c, b) < far(c, a) {
                    target |= 1 << k;
                }
            }
            let b_larger = target.count_ones() >= 4;
            // Fewest wrong sub-pixels; then the larger colour gaining; then the
            // background being the larger part, as in `flush`.
            let score = |b_mask: u8, fg_bits: u32| {
                let miss = (b_mask ^ target).count_ones() as i32;
                let gain = if b_larger {
                    b_mask.count_ones()
                } else {
                    8 - b_mask.count_ones()
                } as i32;
                (miss * 16 - gain) * 2 + (fg_bits > 4) as i32
            };
            let mut best = (i32::MAX, 0u8, " ", true);
            for &(m, sym) in &shapes {
                for fg_is_b in [true, false] {
                    let b_mask = if fg_is_b { m } else { !m };
                    let s = score(b_mask, m.count_ones());
                    if s < best.0 {
                        best = (s, b_mask, sym, fg_is_b);
                    }
                }
            }
            let (_, b_mask, sym, fg_is_b) = best;
            match b_mask {
                0 => cell.set_symbol(" ").set_bg(a.to_color()),
                0xFF => cell.set_symbol(" ").set_bg(b.to_color()),
                _ => {
                    let (fg, bg) = if fg_is_b { (b, a) } else { (a, b) };
                    cell.set_symbol(sym).set_fg(fg.to_color()).set_bg(bg.to_color())
                }
            };
        }
    }
}

/// Whether a cell lies on the lines framing tile `r`: its own right column and
/// bottom row, and its neighbours' lines along its top and left.
fn on_frame(r: Rect, col: i32, row: i32) -> bool {
    let (c0, c1) = (r.x, r.right() - 1);
    let (r0, r1) = (r.y / 2, (r.bottom() - 1) / 2);
    let rows = (r0 - 1)..=r1;
    let cols = (c0 - 1)..=c1;
    ((col == c1 || col == c0 - 1) && rows.contains(&row)) || ((row == r1 || row == r0 - 1) && cols.contains(&col))
}

/// The cells inside tile `r`, short of its lines on the right and bottom.
fn inner_cells(r: Rect) -> (std::ops::Range<i32>, std::ops::Range<i32>) {
    let (c0, c1) = (r.x, r.right() - 1);
    let (r0, r1) = (r.y / 2, (r.bottom() - 1) / 2);
    (c0..c1, r0..r1)
}

/// The line character for a grid cell with arms up, down, left and right.
fn junction(up: bool, down: bool, left: bool, right: bool, ascii: bool, grid: Grid) -> &'static str {
    let vertical = up || down;
    let horizontal = left || right;
    if ascii {
        return match (grid, vertical, horizontal) {
            (Grid::Dotted, true, true) => ".",
            (Grid::Dotted, true, false) => ":",
            (Grid::Dotted, false, _) => ".",
            (Grid::Rounded, _, _) if (up ^ down) && (left ^ right) => {
                if up {
                    "'"
                } else {
                    "."
                }
            }
            (Grid::Floors, true, _) => "!",
            (Grid::Brackets, true, _) => "]",
            (Grid::Leaning, true, _) => "/",
            (Grid::Floors | Grid::Brackets | Grid::Leaning, false, _) => "_",
            (_, true, true) => "+",
            (_, true, false) => "|",
            _ => "-",
        };
    }
    let light = match (up, down, left, right) {
        (true, true, true, true) => "┼",
        (true, true, true, false) => "┤",
        (true, true, false, true) => "├",
        (true, false, true, true) => "┴",
        (false, true, true, true) => "┬",
        (true, false, true, false) => "┘",
        (true, false, false, true) => "└",
        (false, true, true, false) => "┐",
        (false, true, false, true) => "┌",
        (_, _, false, false) => "│",
        _ => "─",
    };
    restyle(light, grid)
}

/// The line down for a grid whose lines across are overlines: one character
/// from the top of the cell to the bottom, so it meets the overline at either
/// end. Dashed, it is the top half of each cell (`╵`), so dash and gap are
/// half a row each, and the whole of a line's last cell, where it meets the
/// line across below.
fn down_line(grid: Grid, last: bool) -> &'static str {
    match grid {
        Grid::Dashed if !last => "╵",
        Grid::Dashed => "│",
        _ => restyle("│", grid),
    }
}

/// A light box-drawing character in the grid's line style.
fn restyle(light: &'static str, grid: Grid) -> &'static str {
    const LIGHT: [&str; 11] = ["┼", "┤", "├", "┴", "┬", "┘", "└", "┐", "┌", "│", "─"];
    const HEAVY: [&str; 11] = ["╋", "┫", "┣", "┻", "┳", "┛", "┗", "┓", "┏", "┃", "━"];
    const DOUBLE: [&str; 11] = ["╬", "╣", "╠", "╩", "╦", "╝", "╚", "╗", "╔", "║", "═"];
    const WALLS: [&str; 11] = ["╫", "╢", "╟", "╨", "╥", "╜", "╙", "╖", "╓", "║", "─"];
    let i = LIGHT.iter().position(|&c| c == light).unwrap_or(9);
    match grid {
        Grid::Heavy => HEAVY[i],
        Grid::Double => DOUBLE[i],
        Grid::DoubleWalls => WALLS[i],
        Grid::Dashed if light == "│" => "┊",
        Grid::Dashed if light == "─" => "┈",
        _ => light,
    }
}

/// The ASCII look of the map's own lines, ellipsis and dots. Anything else,
/// such as a file name's letters or the light's half blocks, is kept: the
/// style is an ASCII look, not ASCII only.
fn to_ascii(s: &str) -> &str {
    match s {
        "…" => "~",
        "·" | "⠿" | "•" | "∙" => ".",
        "│" | "▏" | "▕" => "|",
        "─" | "━" => "-",
        "┼" | "┤" | "├" | "┴" | "┬" | "┘" | "└" | "┐" | "┌" | "╭" | "╮" | "╰" | "╯" => "+",
        s => s,
    }
}

/// After a text-glyph map is drawn: moves colour from fills to text when
/// asked, and in the ASCII style gives the map's lines and dots their ASCII
/// look.
fn text_pass(buf: &mut Buffer, cells: CellRect, th: &Theme) {
    let st = th.style;
    for row in 0..cells.height {
        let mut col = 0;
        while col < cells.width {
            let pos = (cells.x + col, cells.y + row);
            let sym = buf[pos].symbol().to_string();
            let is_fill = sym == " " || quadrant_mask(&sym).is_some();
            let is_line = matches!(to_ascii(&sym), "|" | "-" | "+") && !sym.is_ascii()
                || (st.glyphs == Glyphs::Ascii && matches!(sym.as_str(), "|" | "-" | "+"));
            let under = match buf[pos].bg {
                Color::Rgb(r, g, b) => Rgb(r, g, b),
                _ => th.bg,
            };
            if st.ink != Ink::Fill {
                let cell = &mut buf[pos];
                if is_fill {
                    cell.set_symbol(" ").set_bg(th.bg.to_color());
                } else if is_line {
                    cell.set_fg(th.faint.to_color()).set_bg(th.bg.to_color());
                } else {
                    let ink = match st.ink {
                        Ink::Text => {
                            let c = Lch::from_rgb(under);
                            if c.l < 0.62 { c.with_l(0.76).to_rgb() } else { under }
                        }
                        _ => th.text,
                    };
                    cell.set_fg(ink.to_color()).set_bg(th.bg.to_color());
                }
            }
            if st.glyphs == Glyphs::Ascii {
                let ascii = to_ascii(&sym);
                if ascii != sym {
                    buf[pos].set_symbol(ascii);
                }
            }
            col += 1;
        }
    }
}

/// Marks the selected tile on a text-glyph map with characters or reverse
/// video, which show without colour.
fn text_mark(buf: &mut Buffer, cells: CellRect, r: Rect, th: &Theme) {
    let (cols, rows) = inner_cells(r);
    let (cw, ch) = (cells.width as i32, cells.height as i32);
    let inside = |c: i32, w: i32| c >= 0 && c < w;
    let at = |c: i32, row: i32| (cells.x + c as u16, cells.y + row as u16);
    match th.style.mark {
        Mark::Reverse => {
            for row in rows.filter(|&y| inside(y, ch)) {
                for col in cols.clone().filter(|&x| inside(x, cw)) {
                    buf[at(col, row)].modifier.insert(Modifier::REVERSED);
                }
            }
        }
        Mark::ReverseTitle => {
            if inside(rows.start, ch) {
                for col in cols.filter(|&x| inside(x, cw)) {
                    buf[at(col, rows.start)].modifier.insert(Modifier::REVERSED);
                }
            }
        }
        Mark::ColonFill => {
            for row in rows.filter(|&y| inside(y, ch)) {
                for col in cols.clone().filter(|&x| inside(x, cw)) {
                    if buf[at(col, row)].symbol() == " " {
                        buf[at(col, row)].set_symbol(":");
                    }
                }
            }
        }
        Mark::HashFrame => {
            for row in 0..ch {
                for col in 0..cw {
                    let lineish = matches!(buf[at(col, row)].symbol(), "|" | "-" | "+" | ":" | "." | "'");
                    if lineish && on_frame(r, col, row) {
                        buf[at(col, row)].set_symbol("#").modifier.insert(Modifier::BOLD);
                    }
                }
            }
        }
        _ => {}
    }
}

/// The flat colour of a cell, for text drawn on it.
fn cell_bg(canvas: &[Rgb], w: i32, col: i32, row: i32) -> Rgb {
    let h = canvas.len() as i32 / w;
    if col < 0 || (col + 1) * QX > w || row * 2 + 1 >= h || row < 0 {
        return Rgb(0, 0, 0);
    }
    let (bg, fg, mask) = two_colours(quad(canvas, w, col, row));
    if mask.count_ones() == 2 { bg.mix(fg, 0.5) } else { bg }
}

/// Writes `s` at a cell position, each cell on its own flat background.
/// Returns the column after the text.
#[allow(clippy::too_many_arguments)]
fn put(
    buf: &mut Buffer,
    cells: CellRect,
    canvas: &[Rgb],
    w: i32,
    col: i32,
    row: i32,
    s: &str,
    fg: Rgb,
    bold: bool,
) -> i32 {
    use unicode_segmentation::UnicodeSegmentation;
    let mut x = col;
    for g in s.graphemes(true) {
        let gw = text::width(g).max(1) as i32;
        if x + gw > cells.width as i32 || x < 0 || row < 0 || row >= cells.height as i32 {
            break;
        }
        let bg = cell_bg(canvas, w, x, row);
        let pos = (cells.x + x as u16, cells.y + row as u16);
        let mut style = Style::default().fg(fg.to_color()).bg(bg.to_color());
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        buf[pos].set_symbol(g).set_style(style);
        for k in 1..gw {
            let p = (cells.x + (x + k) as u16, cells.y + row as u16);
            buf[p]
                .set_symbol("")
                .set_style(Style::default().bg(cell_bg(canvas, w, x + k, row).to_color()));
        }
        x += gw;
    }
    x
}

/// Writes `s` on a fixed background colour. Returns the column after the text.
#[allow(clippy::too_many_arguments)]
fn put_on(buf: &mut Buffer, cells: CellRect, col: i32, row: i32, s: &str, fg: Rgb, bg: Rgb, bold: bool) -> i32 {
    use unicode_segmentation::UnicodeSegmentation;
    let mut x = col;
    let mut style = Style::default().fg(fg.to_color()).bg(bg.to_color());
    if bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    for g in s.graphemes(true) {
        let gw = text::width(g).max(1) as i32;
        if x + gw > cells.width as i32 || x < 0 || row < 0 || row >= cells.height as i32 {
            break;
        }
        buf[(cells.x + x as u16, cells.y + row as u16)]
            .set_symbol(g)
            .set_style(style);
        for k in 1..gw {
            buf[(cells.x + (x + k) as u16, cells.y + row as u16)]
                .set_symbol("")
                .set_style(style);
        }
        x += gw;
    }
    x
}

fn put_raw(buf: &mut Buffer, cells: CellRect, col: i32, row: i32, sym: &str, fg: Rgb, bg: Rgb) {
    if col < 0 || row < 0 || col >= cells.width as i32 || row >= cells.height as i32 {
        return;
    }
    let pos = (cells.x + col as u16, cells.y + row as u16);
    buf[pos].set_symbol(sym).set_fg(fg.to_color()).set_bg(bg.to_color());
}

/// Corner, edge and side characters for a box.
struct BoxChars {
    tl: &'static str,
    tr: &'static str,
    bl: &'static str,
    br: &'static str,
    h: &'static str,
    v: &'static str,
}

const DOUBLE: BoxChars = BoxChars {
    tl: "╔",
    tr: "╗",
    bl: "╚",
    br: "╝",
    h: "═",
    v: "║",
};

/// Corner marks only: the sides are left as they are.
const CORNERS: BoxChars = BoxChars {
    tl: "⌜",
    tr: "⌝",
    bl: "⌞",
    br: "⌟",
    h: "",
    v: "",
};

/// Draws a tile's own frame inside its cells, each line a shade darker than
/// the cell it sits on, so it dims with the tile under Spotlight.
fn frame_tile(buf: &mut Buffer, cells: CellRect, r: Rect, k: &BoxChars, th: &Theme) {
    let (c0, c1) = (r.x, r.right() - 1);
    let (r0, r1) = ((r.y + 1) / 2, r.bottom() / 2 - 1);
    if c1 <= c0 || r1 <= r0 {
        return;
    }
    let dl = if th.is_dark() { -0.16 } else { -0.12 };
    let mut mark = |col: i32, row: i32, sym: &str| {
        if sym.is_empty() || col < 0 || row < 0 || col >= cells.width as i32 || row >= cells.height as i32 {
            return;
        }
        let under = match buf[(cells.x + col as u16, cells.y + row as u16)].bg {
            Color::Rgb(r, g, b) => Rgb(r, g, b),
            _ => th.bg,
        };
        set_line(buf, cells, col, row, sym, under.lighten(dl));
    };
    for col in c0 + 1..c1 {
        mark(col, r0, k.h);
        mark(col, r1, k.h);
    }
    for row in r0 + 1..r1 {
        mark(c0, row, k.v);
        mark(c1, row, k.v);
    }
    mark(c0, r0, k.tl);
    mark(c1, r0, k.tr);
    mark(c0, r1, k.bl);
    mark(c1, r1, k.br);
}

const ROUNDED: BoxChars = BoxChars {
    tl: "╭",
    tr: "╮",
    bl: "╰",
    br: "╯",
    h: "─",
    v: "│",
};

/// Sets a line character on a cell, keeping the colour already painted there.
fn set_line(buf: &mut Buffer, cells: CellRect, col: i32, row: i32, sym: &str, colour: Rgb) {
    if col < 0 || row < 0 || col >= cells.width as i32 || row >= cells.height as i32 {
        return;
    }
    let cell = &mut buf[(cells.x + col as u16, cells.y + row as u16)];
    let bg = match cell.bg {
        Color::Rgb(..) => cell.bg,
        _ => Color::Reset,
    };
    cell.set_symbol(sym).set_fg(colour.to_color()).set_bg(bg);
}

/// Draws a box around the cells fully inside `r`.
fn boxed(buf: &mut Buffer, cells: CellRect, r: Rect, colour: Rgb, k: &BoxChars) {
    let (c0, c1) = (r.x, r.right() - 1);
    let (r0, r1) = ((r.y + 1) / 2, r.bottom() / 2 - 1);
    if c1 - c0 < 1 || r1 < r0 {
        return;
    }
    if r1 == r0 {
        set_line(buf, cells, c0, r0, k.v, colour);
        set_line(buf, cells, c1, r0, k.v, colour);
        return;
    }
    for col in (c0 + 1)..c1 {
        set_line(buf, cells, col, r0, k.h, colour);
        set_line(buf, cells, col, r1, k.h, colour);
    }
    for row in (r0 + 1)..r1 {
        set_line(buf, cells, c0, row, k.v, colour);
        set_line(buf, cells, c1, row, k.v, colour);
    }
    set_line(buf, cells, c0, r0, k.tl, colour);
    set_line(buf, cells, c1, r0, k.tr, colour);
    set_line(buf, cells, c0, r1, k.bl, colour);
    set_line(buf, cells, c1, r1, k.br, colour);
}

/// Heavy corner marks around the selection.
fn brackets(buf: &mut Buffer, cells: CellRect, r: Rect, colour: Rgb) {
    let (c0, c1) = (r.x, r.right() - 1);
    let (r0, r1) = ((r.y + 1) / 2, r.bottom() / 2 - 1);
    if c1 - c0 < 1 || r1 - r0 < 1 {
        boxed(buf, cells, r, colour, &ROUNDED);
        return;
    }
    let arm = ((c1 - c0) / 4).clamp(1, 3);
    for k in 1..=arm {
        set_line(buf, cells, c0 + k, r0, "━", colour);
        set_line(buf, cells, c1 - k, r0, "━", colour);
        set_line(buf, cells, c0 + k, r1, "━", colour);
        set_line(buf, cells, c1 - k, r1, "━", colour);
    }
    set_line(buf, cells, c0, r0, "┏", colour);
    set_line(buf, cells, c1, r0, "┓", colour);
    set_line(buf, cells, c0, r1, "┗", colour);
    set_line(buf, cells, c1, r1, "┛", colour);
}

/// The left and right edges of the thick frame, as half blocks.
fn thick_sides(buf: &mut Buffer, cells: CellRect, r: Rect, colour: Rgb) {
    let (c0, c1) = (r.x, r.right() - 1);
    let (r0, r1) = (r.y / 2, (r.bottom() - 1) / 2);
    for row in r0..=r1 {
        set_line(buf, cells, c0, row, "▌", colour);
        set_line(buf, cells, c1, row, "▐", colour);
    }
}

/// The class holding most bytes below `dir`, from at most a few thousand entries.
pub fn dominant_class<T: TreeRead>(tree: &T, dir: NodeId, mode: SizeMode) -> Option<FileClass> {
    let mut by = [0u64; 12];
    let mut stack = vec![dir];
    let mut seen = 0usize;
    'walk: while let Some(d) = stack.pop() {
        for &c in tree.children(d) {
            seen += 1;
            if seen > 4_000 {
                break 'walk;
            }
            if tree.is_dir(c) {
                stack.push(c);
            } else {
                by[tree.class(c) as usize] += tree.size(c, mode);
            }
        }
    }
    let (i, &best) = by.iter().enumerate().max_by_key(|e| e.1)?;
    (best > 0).then(|| FileClass::FILES.get(i).copied().unwrap_or(FileClass::Other))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FACE: Rgb = Rgb(200, 120, 110);
    const LINE: Rgb = Rgb(120, 70, 65);

    /// One cell's eight sub-pixels, top row first, left then right.
    fn one_cell(sub: [Rgb; 8]) -> Buffer {
        let mut buf = Buffer::empty(CellRect::new(0, 0, 1, 1));
        flush_fine(&mut buf, CellRect::new(0, 0, 1, 1), &sub, 2);
        buf
    }

    #[test]
    fn the_ascii_look_keeps_letters_and_blocks_it_does_not_draw_itself() {
        // Arrange: a name's letters, an emoji, and the light's half block.
        let kept = ["é", "日", "🎉", "▌"];

        // Act
        let shown: Vec<&str> = kept.iter().map(|s| to_ascii(s)).collect();

        // Assert
        assert_eq!(shown, kept);
    }

    #[test]
    fn the_ascii_look_draws_lines_ellipses_and_dots_in_ascii() {
        // Arrange
        let drawn = ["│", "─", "┼", "…", "·"];

        // Act
        let shown: Vec<&str> = drawn.iter().map(|s| to_ascii(s)).collect();

        // Assert
        assert_eq!(shown, ["|", "-", "+", "~", "."]);
    }

    #[test]
    fn a_line_along_the_bottom_quarter_is_a_lower_quarter_block() {
        // Arrange
        let sub = [FACE, FACE, FACE, FACE, FACE, FACE, LINE, LINE];

        // Act
        let buf = one_cell(sub);

        // Assert
        let cell = &buf[(0, 0)];
        assert_eq!(cell.symbol(), "▂");
        assert_eq!(cell.fg, LINE.to_color());
        assert_eq!(cell.bg, FACE.to_color());
    }

    #[test]
    fn where_a_line_down_meets_a_line_across_the_corner_stays_joined() {
        // Arrange: the right half is a line down, the bottom quarter a line
        // across. No block draws that shape exactly.
        let sub = [FACE, LINE, FACE, LINE, FACE, LINE, LINE, LINE];

        // Act
        let buf = one_cell(sub);

        // Assert: the line keeps both arms (right half and bottom left), so
        // the two lines meet instead of leaving a gap.
        let cell = &buf[(0, 0)];
        let mask = quadrant_mask(cell.symbol()).expect("a quadrant block");
        let shows = |q: u8| if mask & (1 << q) != 0 { cell.fg } else { cell.bg };
        let [top_left, top_right, bottom_left, bottom_right] = [0, 1, 2, 3].map(shows);
        assert_eq!(top_left, FACE.to_color());
        assert_eq!(top_right, LINE.to_color());
        assert_eq!(bottom_left, LINE.to_color());
        assert_eq!(bottom_right, LINE.to_color());
    }
}
