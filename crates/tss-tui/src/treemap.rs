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
use crate::text;
use crate::theme::Theme;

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
}

impl Default for MapSettings {
    fn default() -> Self {
        MapSettings {
            algorithm: Algorithm::Squarified,
            detail: 3,
            size_mode: SizeMode::Disk,
            aspect: 1.05,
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
    /// Nodes that a filter or search lights; everything else dims. Empty lights all.
    pub lit: &'a HashSet<NodeId>,
    pub focused: bool,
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
}

/// Reads children for the layout.
struct LayoutSource<'a, T: TreeRead> {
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
        out[start..].sort_by(|a, b| b.weight.cmp(&a.weight).then(a.key.cmp(&b.key)));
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
            ..Params::default()
        };
        let src = LayoutSource {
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

        let dur = motion.morph_secs();
        let pending = self.pending.take();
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
                    t.labels = moved < 1.5 || e > 0.7;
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
        let (w, h) = (cells.width as i32, cells.height as i32 * 2);
        let draw = self.frame_tiles(ctx.now);
        let mut canvas = std::mem::take(&mut self.canvas);
        canvas.clear();
        canvas.resize((w * h) as usize, ctx.theme.bg);
        let rects: HashMap<NodeId, Fr> = draw
            .iter()
            .filter(|d| d.labels)
            .filter_map(|d| d.key_node().map(|n| (n, d.rect)))
            .collect();
        let painter = Painter {
            w,
            h,
            tree,
            ctx,
            rects: &rects,
            flashes: &self.flashes,
            dominant: &self.dominant,
        };
        for d in &draw {
            painter.paint_tile(&mut canvas, d);
        }
        if let Some(sel) = ctx.selected
            && let Some(r) = rects.get(&sel)
        {
            painter.shadow(&mut canvas, r.to_rect());
        }
        flush(buf, cells, &canvas, w);
        if let Some(sel) = ctx.selected
            && let Some(r) = rects.get(&sel)
        {
            outline(buf, cells, r.to_rect(), ctx.theme.accent, ctx.focused);
        }
        for d in draw.iter().filter(|d| d.labels && !d.dissolve) {
            painter.label(buf, cells, &canvas, d);
        }
        self.flashes.retain(|_, &mut t| ctx.now - t < FLASH_SECS);
        self.canvas = canvas;
        self.drawn = draw;
    }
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
    w: i32,
    h: i32,
    tree: &'a T,
    ctx: &'a PaintCtx<'a>,
    rects: &'a HashMap<NodeId, Fr>,
    flashes: &'a HashMap<NodeId, f64>,
    dominant: &'a HashMap<NodeId, FileClass>,
}

impl<T: TreeRead> Painter<'_, T> {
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
        if open {
            return th.folder_body(d.depth.max(0) as u16);
        }
        if !self.ctx.lit.is_empty() && !self.ctx.lit.contains(&n) {
            return th.dimmed();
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

    /// Lightness added for selection, hover, flashes and the scan shimmer.
    fn glow(&self, d: &DrawTile) -> f64 {
        let Some(n) = d.key_node() else {
            return 0.0;
        };
        let mut g = 0.0;
        if self.ctx.selected == Some(n) {
            g += 0.07;
        } else if self.ctx.hover == Some(n) {
            g += 0.045;
        }
        g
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

    fn paint_tile(&self, canvas: &mut [Rgb], d: &DrawTile) {
        let r = d.rect.to_rect().intersect(Rect::new(0, 0, self.w, self.h));
        if r.is_empty() || d.alpha <= 0.01 {
            return;
        }
        let th = self.ctx.theme;
        let base = self.base(d);
        let glow = self.glow(d);
        let flash = match d.key_node() {
            Some(n) => self.ctx_flash(n),
            None => 0.0,
        };
        let shimmer_rect = match d.key {
            TileKey::Node(n) | TileKey::Rest(n) => self.scanning_rect(n),
        };
        let t = self.ctx.now;
        let dissolve_cut = if d.dissolve { 1.0 - d.alpha } else { -1.0 };
        let open_dir = matches!(d.kind, TileKind::Dir { open: true, .. });
        let header_y = if let TileKind::Dir { header: Some(_), .. } = d.kind {
            Some(r.y + (r.y & 1))
        } else {
            None
        };
        let header = match d.key_node() {
            Some(_) if header_y.is_some() => {
                let hc = th.folder_header(d.depth.max(0) as u16);
                let hovered = self
                    .ctx
                    .hover
                    .is_some_and(|h| d.key_node().is_some_and(|n| self.tree.is_within(h, n)));
                Some(if hovered { hc.with_l(hc.l + 0.04) } else { hc })
            }
            _ => None,
        };
        let cushioned = !open_dir;
        let rw = d.rect.w().max(1.0);
        let rh = d.rect.h().max(1.0);
        // Big tiles get a softer cushion, so their gradient does not band.
        let strength = if r.w < 3 || r.h < 2 {
            0.45
        } else {
            (1.0 - (r.area() as f64 / 6000.0).min(0.4)).max(0.6)
        };
        // Lightness is quantised to 1/400 and each step converted to sRGB once
        // per tile. Quantising also keeps still tiles byte-identical between
        // frames, so the terminal is sent only what changed.
        let mut lut: HashMap<(bool, i32), Rgb> = HashMap::new();
        let mut shade = |head: bool, l: f64| -> Rgb {
            let q = (l * 400.0).round() as i32;
            *lut.entry((head, q)).or_insert_with(|| {
                let c = if head { header.unwrap_or(base) } else { base };
                c.with_l(q as f64 / 400.0).to_rgb()
            })
        };
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                if dissolve_cut >= 0.0 && hash01(x, y) < dissolve_cut {
                    continue;
                }
                let in_header = header.is_some() && header_y.is_some_and(|hy| y >= hy && y < hy + 2);
                let mut l = if in_header {
                    header.map_or(base.l, |h| h.l)
                } else {
                    base.l
                };
                if !in_header && cushioned {
                    let u = (x as f64 + 0.5 - d.rect.x0) / rw;
                    let v = (y as f64 + 0.5 - d.rect.y0) / rh;
                    let edge = bevel(x - r.x, y - r.y, r.right() - 1 - x, r.bottom() - 1 - y);
                    l += strength * cushion(u, v) + edge;
                }
                l += glow + flash;
                if let Some(sr) = shimmer_rect {
                    l += shimmer(sr, x, y, t);
                }
                let rgb = shade(in_header, l.clamp(0.0, 1.0));
                let i = (y * self.w + x) as usize;
                canvas[i] = if d.alpha >= 0.999 {
                    rgb
                } else {
                    canvas[i].mix(rgb, d.alpha)
                };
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
        let dark = |c: Rgb| c.lighten(-0.09);
        for y in (r.y + 1)..=(r.bottom()) {
            let x = r.right();
            if x < self.w && y < self.h && y >= 0 {
                let i = (y * self.w + x) as usize;
                canvas[i] = dark(canvas[i]);
            }
        }
        let y = r.bottom();
        if y < self.h && y >= 0 {
            for x in (r.x + 1)..r.right() {
                if x >= 0 && x < self.w {
                    let i = (y * self.w + x) as usize;
                    canvas[i] = dark(canvas[i]);
                }
            }
        }
    }

    /// Writes the tile's text: header title and size, a file's name and size,
    /// or the count of small items.
    fn label(&self, buf: &mut Buffer, cells: CellRect, canvas: &[Rgb], d: &DrawTile) {
        let r = d.rect.to_rect().intersect(Rect::new(0, 0, self.w, self.h));
        // The view's root is named in the breadcrumb, not on the map.
        if r.w < 4 || d.depth <= 0 {
            return;
        }
        let first_row = (r.y + 1) / 2;
        let last_row = r.bottom() / 2 - 1;
        if last_row < first_row {
            return;
        }
        let th = self.ctx.theme;
        let x = r.x + 1;
        let max = (r.w - 2).max(0) as usize;
        match (&d.kind, d.key) {
            (
                TileKind::Dir {
                    header: Some(_), chain, ..
                },
                TileKey::Node(n),
            ) => {
                let row = (r.y + (r.y & 1)) / 2;
                let mut name = text::sanitize(self.tree.name(n));
                for c in chain {
                    name.push_str(" / ");
                    name.push_str(&text::sanitize(self.tree.name(*c)));
                }
                let size = text::size(d.weight_for(self.ctx.size_mode));
                let bg = cell_bg(canvas, self.w, x, row);
                let fg = th.text_on(bg);
                let sub = th.subtext_on(bg);
                let size_w = text::width(&size);
                // The name matters more than the size: when both do not fit, drop the size.
                let with_size = text::width(&name) + size_w + 2 <= max
                    || text::truncate_end(&name, max.saturating_sub(size_w + 2))
                        .chars()
                        .count()
                        >= 8;
                let name_max = if with_size { max.saturating_sub(size_w + 2) } else { max };
                let shown = text::truncate_end(&name, name_max);
                let name_ok = !(shown.ends_with('…') && text::width(&shown) < 5);
                if name_ok {
                    put(buf, cells, canvas, self.w, x, row, &shown, fg, true);
                }
                if (with_size || !name_ok) && size_w < max {
                    let sx = r.right() - 1 - size_w as i32;
                    put(buf, cells, canvas, self.w, sx, row, &size, sub, false);
                }
                if self.tree.flags(n).contains(Flags::ERROR_BELOW) || self.tree.flags(n).contains(Flags::UNREADABLE) {
                    put(buf, cells, canvas, self.w, r.right() - 1, row, "!", th.error, true);
                }
            }
            (TileKind::Dir { header: None, .. } | TileKind::File, TileKey::Node(n)) => {
                let name = text::sanitize(self.tree.name(n));
                let bg = cell_bg(canvas, self.w, x, first_row);
                let fg = th.text_on(bg);
                let sub = th.subtext_on(bg);
                let name = if d.is_dir() {
                    text::truncate_end(&name, max)
                } else {
                    text::truncate_middle(&name, max)
                };
                // A name cut to one or two letters says nothing; leave the tile clean.
                if name.is_empty() || (name.ends_with('…') && text::width(&name) < 5) {
                    return;
                }
                put(buf, cells, canvas, self.w, x, first_row, &name, fg, d.is_dir());
                if last_row > first_row {
                    let mut size = text::size(d.weight_for(self.ctx.size_mode));
                    let f = self.tree.flags(n);
                    if f.contains(Flags::UNREADABLE) {
                        size = "unreadable".into();
                    } else if f.contains(Flags::FOLDED) {
                        size.push_str(" · folded");
                    }
                    if text::width(&size) <= max {
                        put(buf, cells, canvas, self.w, x, first_row + 1, &size, sub, false);
                    }
                }
            }
            (TileKind::Rest { count, .. }, _) => {
                let bg = cell_bg(canvas, self.w, r.x, first_row);
                let dot = bg.lighten(if th.is_dark() { 0.10 } else { -0.10 });
                for row in first_row..=last_row {
                    for col in r.x..r.right() {
                        put_raw(buf, cells, col, row, "⠿", dot, cell_bg(canvas, self.w, col, row));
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
    }
}

impl DrawTile {
    fn is_dir(&self) -> bool {
        matches!(self.kind, TileKind::Dir { .. })
    }
    fn weight_for(&self, _mode: SizeMode) -> u64 {
        self.weight
    }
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
fn shimmer(r: Fr, x: i32, y: i32, t: f64) -> f64 {
    let period = 1.6;
    let phase = (t % period) / period * 1.6 - 0.3;
    let u = (x as f64 + 0.5 - r.x0) / r.w().max(1.0);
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

/// Converts the subcell canvas into cells: equal halves become a space with a
/// background, different halves become `▀` with the top as foreground.
fn flush(buf: &mut Buffer, cells: CellRect, canvas: &[Rgb], w: i32) {
    for row in 0..cells.height as i32 {
        for col in 0..cells.width as i32 {
            let top = canvas[((row * 2) * w + col) as usize];
            let bot = canvas[((row * 2 + 1) * w + col) as usize];
            let cell = &mut buf[(cells.x + col as u16, cells.y + row as u16)];
            cell.reset();
            if top == bot {
                cell.set_symbol(" ").set_bg(top.to_color());
            } else {
                cell.set_symbol("▀").set_fg(top.to_color()).set_bg(bot.to_color());
            }
        }
    }
}

/// The flat colour of a cell, for text drawn on it.
fn cell_bg(canvas: &[Rgb], w: i32, col: i32, row: i32) -> Rgb {
    let h = canvas.len() as i32 / w;
    if col < 0 || col >= w || row * 2 + 1 >= h || row < 0 {
        return Rgb(0, 0, 0);
    }
    let top = canvas[((row * 2) * w + col) as usize];
    let bot = canvas[((row * 2 + 1) * w + col) as usize];
    if top == bot { top } else { top.mix(bot, 0.5) }
}

/// Writes `s` at a cell position, each cell on its own flat background.
#[allow(clippy::too_many_arguments)]
fn put(buf: &mut Buffer, cells: CellRect, canvas: &[Rgb], w: i32, col: i32, row: i32, s: &str, fg: Rgb, bold: bool) {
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
}

fn put_raw(buf: &mut Buffer, cells: CellRect, col: i32, row: i32, sym: &str, fg: Rgb, bg: Rgb) {
    if col < 0 || row < 0 || col >= cells.width as i32 || row >= cells.height as i32 {
        return;
    }
    let pos = (cells.x + col as u16, cells.y + row as u16);
    buf[pos].set_symbol(sym).set_fg(fg.to_color()).set_bg(bg.to_color());
}

/// Draws a rounded outline around the selected tile, inside its cells.
fn outline(buf: &mut Buffer, cells: CellRect, r: Rect, accent: Rgb, focused: bool) {
    let (c0, c1) = (r.x, r.right() - 1);
    let (r0, r1) = ((r.y + 1) / 2, r.bottom() / 2 - 1);
    if c1 - c0 < 1 || r1 - r0 < 1 {
        return;
    }
    let colour = if focused {
        accent
    } else {
        accent.mix(Rgb(128, 128, 128), 0.5)
    };
    let mut set = |col: i32, row: i32, sym: &str| {
        if col < 0 || row < 0 || col >= cells.width as i32 || row >= cells.height as i32 {
            return;
        }
        let cell = &mut buf[(cells.x + col as u16, cells.y + row as u16)];
        let bg = match cell.bg {
            Color::Rgb(..) => cell.bg,
            _ => Color::Reset,
        };
        let bg = if cell.symbol() == "▀" { cell.fg } else { bg };
        cell.set_symbol(sym).set_fg(colour.to_color()).set_bg(bg);
    };
    for col in (c0 + 1)..c1 {
        set(col, r0, "─");
        set(col, r1, "─");
    }
    for row in (r0 + 1)..r1 {
        set(c0, row, "│");
        set(c1, row, "│");
    }
    set(c0, r0, "╭");
    set(c1, r0, "╮");
    set(c0, r1, "╰");
    set(c1, r1, "╯");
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
