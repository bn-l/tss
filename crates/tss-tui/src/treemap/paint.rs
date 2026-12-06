//! Painting the map (plan, section 7.3), in the playground's accepted look
//! (the bevel studies' bevel-2 H):
//!
//! - Tiles are flat, each edged with a bevel a quarter of a cell thick:
//!   lighter along its top and left, darker along its right and bottom, by
//!   the same amount. Edges down are half a column wide, edges across a
//!   quarter of a row tall, so they look equally thick; the light left edge
//!   runs the full height of the tile.
//! - Open folders have a full-width title bar; files and closed folders
//!   show their name and, below it, their size.
//! - What is too small to draw is one tile of faint braille dots.
//! - Spotlight: every tile but the selected one is pulled towards the
//!   background.
//!
//! Where the bevel's shades or blocks can't be shown (16 colours, ASCII),
//! the tiles are whole cells with ASCII lines between them (`_` and `!`).

use std::collections::{BTreeSet, HashMap, HashSet};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect as Cells;
use ratatui::style::Color;
use tss_filter::FileClass;
use tss_layout::{FRect, Rect, TileKey, TileKind};
use tss_scan::DirId;
use tss_tree::{DirFlags, Tree};

use super::canvas::{QX, cell_bg, flush, flush_fine, put, put_raw, px, two_colours};
use super::{DrawTile, Info};
use crate::blocks::quadrant;
use crate::color::{Lch, Rgb};
use crate::model::{Flags, Item};
use crate::strings::{self, Strings};
use crate::text;
use crate::theme::{Theme, sonokai};

/// What the painter needs from the rest of the interface.
pub struct PaintCtx<'a> {
    pub theme: &'a Theme,
    pub words: &'static Strings,
    pub selected: Option<Item>,
    pub hover: Option<Item>,
    /// Seconds since the interface started.
    pub now: f64,
    /// What a filter lets through; everything else dims. `None` lets all
    /// through.
    pub lit: Option<&'a HashSet<Item>>,
    /// Marked items, whose names show a ●.
    pub marks: &'a BTreeSet<Item>,
}

/// Paints `draw` into `buf` at `cells`, on `canvas`, a buffer kept between
/// frames.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    buf: &mut Buffer,
    cells: Cells,
    draw: &[DrawTile],
    canvas: &mut Vec<Rgb>,
    tree: &Tree,
    infos: &HashMap<Item, Info>,
    flashes: &HashMap<Item, f64>,
    dominant: &HashMap<DirId, super::Dominant>,
    ctx: &PaintCtx<'_>,
) {
    let th = ctx.theme;
    // Two pixels across and two down per cell.
    let (w, h) = (i32::from(cells.width) * QX, i32::from(cells.height) * 2);
    canvas.clear();
    canvas.resize((w * h) as usize, th.bg);
    let rects: HashMap<Item, FRect> = draw
        .iter()
        .filter(|d| d.labels)
        .filter_map(|d| d.node().map(|n| (n, d.rect)))
        .collect();
    let painter = Painter {
        w,
        h,
        cols: i32::from(cells.width),
        tree,
        ctx,
        infos,
        rects: &rects,
        flashes,
        dominant,
    };
    let bevel = !th.lines;
    let mut owner = vec![u32::MAX; canvas.len()];
    let mut fills = vec![false; canvas.len()];
    // Each pixel's colour before the bevel, for its edges across.
    let mut faces = if bevel { vec![th.bg; canvas.len()] } else { Vec::new() };
    let mut shades = Shades::default();
    for (k, d) in draw.iter().enumerate() {
        painter.paint_tile(canvas, &mut owner, &mut fills, &mut faces, &mut shades, k as u32, d);
    }
    // The canvas before the selection, for the edges across.
    let before = if bevel { canvas.clone() } else { Vec::new() };
    let sel = ctx.selected.and_then(|s| rects.get(&s)).map(|r| painter.tile_cells(*r));
    if let Some(r) = sel {
        painter.spotlight(canvas, r);
    }
    if bevel {
        let fine = painter.quarter_edges(canvas, &before, &owner, &fills, &faces, sel);
        flush_fine(buf, cells, &fine, w);
    } else {
        flush(buf, cells, canvas, w, false);
        painter.grid(buf, cells, draw);
        if let Some(r) = sel {
            painter.edge_light(buf, cells, canvas, draw, r);
        }
    }
    for d in draw.iter().filter(|d| d.labels && !d.dissolve) {
        painter.label(buf, cells, canvas, d);
    }
    if !bevel {
        ascii_marks(buf, cells);
    }
}

/// A tile's shades by lightness step, worked out once each per tile: an
/// entry counts only if stamped with the tile it was worked out for, so
/// nothing is cleared between tiles.
struct Shades {
    tile: u32,
    /// By header or body, then step: the tile it was for, and the colour.
    table: Vec<(u32, Rgb)>,
}

impl Default for Shades {
    fn default() -> Shades {
        Shades {
            tile: 0,
            table: vec![(0, Rgb(0, 0, 0)); 2 * (Shades::STEPS as usize + 1)],
        }
    }
}

impl Shades {
    /// Steps of lightness from black to white.
    const STEPS: u16 = 400;

    fn next_tile(&mut self) {
        self.tile += 1;
    }

    fn get(&mut self, head: bool, step: usize, make: impl FnOnce() -> Rgb) -> Rgb {
        let i = usize::from(head) * (Shades::STEPS as usize + 1) + step.min(Shades::STEPS as usize);
        let (tile, rgb) = &mut self.table[i];
        if *tile != self.tile {
            *rgb = make();
            *tile = self.tile;
        }
        *rgb
    }
}

/// The last answer worked out, kept for the next ask with the same input:
/// neighbouring pixels mostly ask the same.
struct Last<K, V>(Option<(K, V)>);

impl<K, V> Default for Last<K, V> {
    fn default() -> Self {
        Last(None)
    }
}

impl<K: PartialEq + Copy, V: Copy> Last<K, V> {
    fn get(&mut self, k: K, make: impl FnOnce() -> V) -> V {
        match self.0 {
            Some((at, v)) if at == k => v,
            _ => {
                let v = make();
                self.0 = Some((k, v));
                v
            }
        }
    }
}

struct Painter<'a> {
    /// The canvas in pixels: `QX` across a column, two down a row.
    w: i32,
    h: i32,
    cols: i32,
    tree: &'a Tree,
    ctx: &'a PaintCtx<'a>,
    infos: &'a HashMap<Item, Info>,
    /// Where each item's tile is this frame.
    rects: &'a HashMap<Item, FRect>,
    flashes: &'a HashMap<Item, f64>,
    dominant: &'a HashMap<DirId, super::Dominant>,
}

/// Where a tile's text may go: columns `x..right`, rows `first..=last`, in a
/// tile at `r` (columns and half rows).
#[derive(Clone, Copy)]
struct TextArea {
    r: Rect,
    x: i32,
    right: i32,
    first: i32,
    last: i32,
}

impl Painter<'_> {
    /// The map in layout units: columns across, half rows down.
    fn col_bounds(&self) -> Rect {
        Rect::new(0, 0, self.cols, self.h)
    }

    /// A tile's cells as drawn: columns across, half rows down.
    fn tile_cells(&self, r: FRect) -> Rect {
        r.rounded().intersect(self.col_bounds())
    }

    fn class(&self, n: Item) -> FileClass {
        self.infos.get(&n).map_or(FileClass::Other, |i| i.class)
    }

    fn flags(&self, n: Item) -> Flags {
        self.infos.get(&n).map_or(Flags::default(), |i| i.flags)
    }

    /// The tile's colour before shading.
    fn base(&self, d: &DrawTile) -> Lch {
        let th = self.ctx.theme;
        let n = match d.key {
            TileKey::Rest(_) => {
                let body = th.folder_body(d.depth.max(1) as u16 - 1);
                return body.with_l(body.l + 0.07);
            }
            TileKey::Node(n) => n,
        };
        if d.is_open() {
            return th.folder_body(d.depth.max(0) as u16);
        }
        if self.ctx.lit.is_some_and(|lit| !lit.contains(&n)) {
            return th.dimmed();
        }
        if th.by_kind {
            let base = if d.is_dir() {
                th.closed_folder()
            } else {
                th.class_lch(self.class(n))
            };
            return base.with_l(base.l - th.level_contrast * f64::from(d.depth.max(1)));
        }
        if !d.is_dir() {
            return th.class_lch(self.class(n));
        }
        match n {
            // A closed folder takes the hue of what fills it, a little darker
            // and quieter than a file, so folders and files stay apart.
            Item::Dir(dir) => match self.dominant.get(&dir).and_then(|d| d.class) {
                Some(c) if c != FileClass::Other => {
                    let base = th.class_lch(c);
                    base.with_l(base.l - 0.07).with_c(base.c * 0.72)
                }
                _ => th.closed_folder(),
            },
            Item::File { .. } => th.closed_folder(),
        }
    }

    /// The deepest folder being scanned that holds `n`, and its rectangle.
    fn scanning_rect(&self, n: Item) -> Option<FRect> {
        let start = match n {
            Item::Dir(d) | Item::File { dir: d, .. } => d,
        };
        std::iter::successors(Some(start), |&d| self.tree.parent(d))
            .filter(|&d| self.tree.flags(d).contains(DirFlags::SCANNING))
            .find_map(|d| self.rects.get(&Item::Dir(d)).copied())
    }

    /// A brightness pulse that fades after a size changed.
    fn flash(&self, n: Item) -> f64 {
        self.flashes
            .get(&n)
            .map_or(0.0, |&t0| 0.17 * (-(self.ctx.now - t0) / 0.22).exp())
    }

    /// A folder's title: its name, and the names of a chain merged into it.
    fn title(&self, d: &DrawTile) -> String {
        let Some(n) = d.node() else {
            return String::new();
        };
        let name = |i: Item| {
            self.infos
                .get(&i)
                .map_or_else(String::new, |info| info.name.to_string())
        };
        let mut title = name(n);
        if let TileKind::Dir { chain, .. } = &d.kind {
            for &c in chain {
                title.push_str(" / ");
                title.push_str(&name(c));
            }
        }
        title
    }

    /// Paints one tile, recording in `owner` which tile each pixel shows, in
    /// `fills` whether it is a tile's body (not a title bar or a folder's
    /// ground), and in `faces`, unless it is empty, its colour before the
    /// bevel.
    #[allow(clippy::too_many_arguments)]
    fn paint_tile(
        &self,
        canvas: &mut [Rgb],
        owner: &mut [u32],
        fills: &mut [bool],
        faces: &mut [Rgb],
        shades: &mut Shades,
        k: u32,
        d: &DrawTile,
    ) {
        let r = px(self.tile_cells(d.rect));
        if r.is_empty() || d.alpha <= 0.01 {
            return;
        }
        let th = self.ctx.theme;
        let body = self.base(d);
        let glow = match d.node() {
            Some(n) if self.ctx.hover == Some(n) => 0.045,
            _ => 0.0,
        };
        let flash = d.node().map_or(0.0, |n| self.flash(n));
        let hatched = d.node().is_some_and(|n| self.flags(n).contains(Flags::FOLDED));
        let shimmer_rect = match d.key {
            TileKey::Node(n) | TileKey::Rest(n) => self.scanning_rect(n),
        };
        let t = self.ctx.now;
        let dissolve_cut = if d.dissolve { 1.0 - d.alpha } else { -1.0 };
        let open = d.is_open();
        let header_y = match d.kind {
            TileKind::Dir { header: Some(_), .. } => Some(r.y + (r.y & 1)),
            _ => None,
        };
        let header = header_y.map(|_| {
            let hc = th.folder_header(d.depth.max(0) as u16);
            let hovered = self
                .ctx
                .hover
                .zip(d.node())
                .is_some_and(|(h, n)| super::contains(self.tree, n, h));
            if hovered { hc.with_l(hc.l + 0.04) } else { hc }
        });
        let bevel = !th.lines;
        // Lightness is quantised to 1/400 and each step converted to sRGB
        // once per tile. That also keeps a still tile byte-identical between
        // frames, so the terminal is sent only what changed (section 6.3).
        shades.next_tile();
        let mut shade = |head: bool, l: f64| -> Rgb {
            let q = (l * f64::from(Shades::STEPS)).round() as usize;
            shades.get(head, q, || {
                let c = if head { header.unwrap_or(body) } else { body };
                c.with_l(q as f64 / f64::from(Shades::STEPS)).to_rgb()
            })
        };
        // A fading tile over the same ground blends to the same colour.
        let mut blended = Last::default();
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                if dissolve_cut >= 0.0 && hash01(x, y) < dissolve_cut {
                    continue;
                }
                let i = (y * self.w + x) as usize;
                let in_header = header_y.is_some_and(|hy| y >= hy && y < hy + 2);
                let mut l = match (in_header, header) {
                    (true, Some(hc)) => hc.l,
                    _ => body.l,
                };
                // The bevel's edges down, on this pixel: 1 light (left), -1
                // dark (right). The light one keeps the corner it shares
                // with the dark one along the foot, so it runs the tile's
                // full height. The edges across come in `quarter_edges`.
                let (from_left, from_right) = (x - r.x, r.right() - 1 - x);
                let bev: i8 = match () {
                    _ if !bevel || in_header || open => 0,
                    _ if from_left == 0 => 1,
                    _ if from_right == 0 => -1,
                    _ => 0,
                };
                if hatched && !in_header && (x + y).rem_euclid(Theme::HATCH_EVERY) == 0 {
                    l -= Theme::HATCH;
                }
                l += glow + flash;
                if let Some(sr) = shimmer_rect {
                    l += shimmer(sr, f64::from(x) / f64::from(QX), y, t);
                }
                let face = shade(in_header, l.clamp(0.0, 1.0));
                let rgb = match bev {
                    1 => shade(in_header, (l + Theme::BEVEL_LIGHT).clamp(0.0, 1.0)),
                    -1 => shade(in_header, (l - Theme::BEVEL_DARK).clamp(0.0, 1.0)),
                    _ => face,
                };
                let under = canvas[i];
                let mut blend = |c: Rgb| {
                    if d.alpha >= 0.999 {
                        c
                    } else {
                        blended.get((under, c), || under.mix(c, d.alpha))
                    }
                };
                canvas[i] = blend(rgb);
                if !faces.is_empty() {
                    faces[i] = blend(face);
                }
                owner[i] = k;
                fills[i] = !in_header && !open;
            }
        }
    }

    /// The canvas at four sub-rows per cell, with the bevel's edges across a
    /// quarter row thick: the dark edge in the bottom sub-row of each tile's
    /// last pixel row, the light edge in the top sub-row of its first. `lit`
    /// is the tile Spotlight lights, if any.
    fn quarter_edges(
        &self,
        canvas: &[Rgb],
        before: &[Rgb],
        owner: &[u32],
        fills: &[bool],
        faces: &[Rgb],
        lit: Option<Rect>,
    ) -> Vec<Rgb> {
        let th = self.ctx.theme;
        let (w, h) = (self.w as usize, self.h as usize);
        let lit = lit.map(px);
        let mut fine = Vec::with_capacity(w * h * 2);
        for y in 0..h {
            let row = &canvas[y * w..(y + 1) * w];
            fine.extend_from_slice(row);
            fine.extend_from_slice(row);
        }
        // Pixels along an edge share their face, so its edge colour.
        let (mut darker, mut lighter) = (Last::default(), Last::default());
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
                // Where an edge across meets an edge down, the edge down
                // keeps the corner.
                let down =
                    (bottom && !right && !left).then(|| darker.get(faces[i], || faces[i].lighten(-Theme::BEVEL_DARK)));
                let up =
                    (top && !left && !right).then(|| lighter.get(faces[i], || faces[i].lighten(Theme::BEVEL_LIGHT)));
                // Whatever the selection did to the pixel, done to its edge too.
                let finish = |c: Rgb| {
                    if lit.is_some_and(|r| !r.contains(x as i32, y as i32)) {
                        c.lerp(th.bg, Theme::SPOTLIGHT)
                    } else if canvas[i] != before[i] {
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

    /// Pulls everything outside `r` towards the background.
    fn spotlight(&self, canvas: &mut [Rgb], r: Rect) {
        let r = px(r);
        let bg = self.ctx.theme.bg;
        for y in 0..self.h {
            for x in 0..self.w {
                if !r.contains(x, y) {
                    let i = (y * self.w + x) as usize;
                    canvas[i] = canvas[i].lerp(bg, Theme::SPOTLIGHT);
                }
            }
        }
    }

    /// The cells the lines between tiles run through: across (each tile's
    /// bottom row) and down (each tile's right column).
    fn grid_masks(&self, cells: Cells, draw: &[DrawTile]) -> (Vec<bool>, Vec<bool>) {
        let (cw, ch) = (i32::from(cells.width), i32::from(cells.height));
        let mut across = vec![false; (cw * ch).max(0) as usize];
        let mut down = vec![false; (cw * ch).max(0) as usize];
        for d in draw.iter().filter(|d| d.depth > 0 && !d.dissolve && d.alpha >= 0.5) {
            let r = self.tile_cells(d.rect);
            let (c0, c1) = (r.x, r.right() - 1);
            let (r0, r1) = (r.y / 2, (r.bottom() - 1) / 2);
            if c1 < c0 || r1 < r0 || c1 >= cw {
                continue;
            }
            for row in r0.max(0)..=r1.min(ch - 1) {
                down[(row * cw + c1) as usize] = true;
            }
            if r1 < ch {
                for col in c0.max(0)..=c1 {
                    across[(r1 * cw + col) as usize] = true;
                }
            }
        }
        (across, down)
    }

    /// Every tile's right and bottom edge as one grid of ASCII lines: `!`
    /// down, `_` across, a shade darker than the cell they are in (black,
    /// in 16 colours).
    fn grid(&self, buf: &mut Buffer, cells: Cells, draw: &[DrawTile]) {
        let th = self.ctx.theme;
        let (cw, ch) = (i32::from(cells.width), i32::from(cells.height));
        let (across, down) = self.grid_masks(cells, draw);
        let at = |g: &[bool], c: i32, r: i32| c >= 0 && r >= 0 && c < cw && r < ch && g[(r * cw + c) as usize];
        let on = |c: i32, r: i32| at(&across, c, r) || at(&down, c, r);
        for row in 0..ch {
            for col in 0..cw {
                if !on(col, row) {
                    continue;
                }
                // A line down reaches the top and bottom of its cell, so it
                // meets a line in the cell above, and runs into a line down
                // below: there the cell is `!`; elsewhere `_`.
                let vertical = (at(&down, col, row) && on(col, row - 1)) || at(&down, col, row + 1);
                let cell = &mut buf[(cells.x + col as u16, cells.y + row as u16)];
                let under = match cell.bg {
                    Color::Rgb(r, g, b) => Rgb(r, g, b),
                    _ => th.bg,
                };
                let line = if th.ansi() {
                    sonokai::BLACK
                } else {
                    under.lighten(-0.16)
                };
                cell.set_symbol(if vertical { "!" } else { "_" })
                    .set_fg(line.to_color());
            }
        }
    }

    /// Spotlight on the lines: the light runs to the middle of the lines
    /// around the selected tile `r`. Each cell they run through is split with
    /// half blocks, the half inside the line in the colour of the tile's
    /// cell beside it (lit), the half outside in the colour of the cell
    /// beyond (dim). Lines across sit at the foot of their cells, as `_`, so
    /// those cells aren't split: the light runs down to the `_`.
    fn edge_light(&self, buf: &mut Buffer, cells: Cells, canvas: &[Rgb], draw: &[DrawTile], r: Rect) {
        let th = self.ctx.theme;
        let (cw, ch) = (i32::from(cells.width), i32::from(cells.height));
        let (_, down) = self.grid_masks(cells, draw);
        let at = |c: i32, row: i32| c >= 0 && row >= 0 && c < cw && row < ch && down[(row * cw + c) as usize];
        let (c0, c1) = (r.x, r.right() - 1);
        let (r0, r1) = (r.y / 2, (r.bottom() - 1) / 2);
        let left = at(c0 - 1, r0);
        let ca = c0 - i32::from(left);
        let mut ring = Vec::new();
        for row in r0..=r1 {
            ring.push((c1, row));
            if left {
                ring.push((ca, row));
            }
        }
        ring.retain(|&(c, row)| c >= 0 && row >= 0 && c < cw && row < ch);
        let colour = |col: i32, row: i32| {
            if col < 0 || row < 0 || col >= cw || row >= ch {
                th.bg
            } else {
                cell_bg(canvas, self.w, col, row)
            }
        };
        for (col, row) in ring {
            // Which cell each quarter takes its colour from.
            let from = |dx: i32| {
                let x = match (col, dx) {
                    (c, 1) if c == c1 => c + 1,
                    (c, 1) if c == c0 - 1 => c0,
                    (c, _) => c,
                };
                colour(x, row)
            };
            let (bg, fg, mask) = two_colours([from(0), from(1), from(0), from(1)]);
            if mask != 0 {
                buf[(cells.x + col as u16, cells.y + row as u16)]
                    .set_symbol(quadrant(mask))
                    .set_fg(fg.to_color())
                    .set_bg(bg.to_color());
            }
        }
    }

    /// Where a tile's text may go, or `None` when it has no room for any.
    fn text_area(&self, d: &DrawTile) -> Option<TextArea> {
        let r = self.tile_cells(d.rect);
        // The folder on screen is named in the breadcrumb, not on the map.
        if r.w < 4 || d.depth <= 0 {
            return None;
        }
        let open = d.is_open();
        let mut first = (r.y + 1) / 2;
        let mut last = r.bottom() / 2 - 1;
        let (x, right) = (r.x + 1, r.right() - 1);
        if self.ctx.theme.lines {
            // The line across runs along each tile's bottom row.
            if !open {
                last -= 1;
            }
        } else {
            // Text below the bevel's light top edge, in tiles tall enough,
            // and clear of the dark edge at the foot of the last row.
            if !open && r.h / 2 >= 4 {
                first += 1;
            }
            last = last.min((r.bottom() - 1) / 2 - 1);
        }
        (last >= first && right > x).then_some(TextArea {
            r,
            x,
            right,
            first,
            last,
        })
    }

    /// A tile's label: a folder's title, a file's or closed folder's name
    /// and size, or the count of small items.
    fn label(&self, buf: &mut Buffer, cells: Cells, canvas: &[Rgb], d: &DrawTile) {
        let Some(area) = self.text_area(d) else {
            return;
        };
        let TextArea {
            r,
            x,
            right,
            first,
            last,
        } = area;
        let th = self.ctx.theme;
        let words = self.ctx.words;
        let max = (right - x) as usize;
        match (&d.kind, d.key) {
            (TileKind::Dir { header: Some(_), .. }, TileKey::Node(n)) => {
                let row = (r.y + (r.y & 1)) / 2;
                self.header_label(buf, cells, canvas, d, n, r, row);
            }
            (TileKind::Dir { header: None, .. } | TileKind::File, TileKey::Node(n)) => {
                let full = self.infos.get(&n).map_or_else(String::new, |i| i.name.to_string());
                let bg = cell_bg(canvas, self.w, x, first);
                let (fg, sub) = (th.text_on(bg), th.subtext_on(bg));
                let cut = if d.is_dir() {
                    text::truncate_end(&full, max)
                } else {
                    text::truncate_middle(&full, max)
                };
                // A name cut to a letter or two says nothing, so the tile
                // stays clean.
                let fits = !cut.is_empty() && (cut == full || text::width(&cut) >= 5);
                if !fits && (cut.is_empty() || (cut.ends_with('…') && text::width(&cut) < 5)) {
                    return;
                }
                let size = if self.flags(n).contains(Flags::UNREADABLE) {
                    words.map.unreadable.to_owned()
                } else {
                    text::size(d.weight)
                };
                let x = if self.ctx.marks.contains(&n) {
                    put(buf, cells, canvas, self.w, x, first, "● ", self.ctx.theme.accent, true)
                } else {
                    x
                };
                put(buf, cells, canvas, self.w, x, first, &cut, fg, d.is_dir());
                if last > first && text::width(&size) <= max {
                    put(buf, cells, canvas, self.w, x, first + 1, &size, sub, false);
                }
            }
            (TileKind::Rest { count }, _) => {
                let bg = cell_bg(canvas, self.w, r.x, first);
                let dot = bg.lighten(Theme::REST_DOTS);
                // On the lines' map the last column carries the line down.
                let last_col = if th.lines { right - 1 } else { right.min(r.right() - 1) };
                for row in first..=last {
                    for col in x.max(r.x)..=last_col {
                        put_raw(
                            buf,
                            cells,
                            col,
                            row,
                            Theme::REST_GLYPH,
                            dot,
                            cell_bg(canvas, self.w, col, row),
                        );
                    }
                }
                let label = strings::fill(words.map.smaller, &[("count", &text::count(*count))]);
                if text::width(&label) + 2 <= r.w as usize {
                    let mid = (first + last) / 2;
                    let lx = r.x + (r.w - text::width(&label) as i32) / 2;
                    put(buf, cells, canvas, self.w, lx, mid, &label, th.text_on(bg), false);
                }
            }
            _ => {}
        }
    }

    /// An open folder's title bar: its name in bold, its size at the right,
    /// and `!` when something in it couldn't be read.
    #[allow(clippy::too_many_arguments)]
    fn header_label(&self, buf: &mut Buffer, cells: Cells, canvas: &[Rgb], d: &DrawTile, n: Item, r: Rect, row: i32) {
        let th = self.ctx.theme;
        let name = self.title(d);
        let size = text::size(d.weight);
        let (x0, x1) = (r.x + 1, r.right() - 1);
        let max = (x1 - x0).max(0) as usize;
        let size_w = text::width(&size);
        // The name matters more than the size: when both don't fit, the
        // size goes.
        let with_size = text::width(&name) + size_w + 2 <= max
            || text::truncate_end(&name, max.saturating_sub(size_w + 2))
                .chars()
                .count()
                >= 8;
        let name_max = if with_size { max.saturating_sub(size_w + 2) } else { max };
        let shown = text::truncate_end(&name, name_max);
        if shown.ends_with('…') && text::width(&shown) < 5 {
            return;
        }
        let bg = cell_bg(canvas, self.w, x0, row);
        put(buf, cells, canvas, self.w, x0, row, &shown, th.text_on(bg), true);
        if with_size && size_w < max {
            let sx = x1 - size_w as i32;
            let under = cell_bg(canvas, self.w, sx, row);
            put(buf, cells, canvas, self.w, sx, row, &size, th.subtext_on(under), false);
        }
        let f = self.flags(n);
        if f.contains(Flags::ERROR_BELOW) || f.contains(Flags::UNREADABLE) {
            put(buf, cells, canvas, self.w, x1, row, "!", th.error, true);
        }
    }
}

/// The map's own lines, ellipses and dots in ASCII, on the lines' map
/// (ascii-edge A). The look is ASCII, not ASCII only: a name's letters and
/// the half blocks stay.
fn ascii_marks(buf: &mut Buffer, cells: Cells) {
    for row in 0..cells.height {
        for col in 0..cells.width {
            let cell = &mut buf[(cells.x + col, cells.y + row)];
            let ascii = match cell.symbol() {
                "…" => "~",
                "·" | "⠿" | "•" | "∙" => ".",
                "│" | "▏" | "▕" => "|",
                "─" | "━" => "-",
                "┼" | "┤" | "├" | "┴" | "┬" | "┘" | "└" | "┐" | "┌" | "╭" | "╮" | "╰" | "╯" => {
                    "+"
                }
                _ => continue,
            };
            cell.set_symbol(ascii);
        }
    }
}

/// A soft diagonal band of light sweeping across a folder being scanned,
/// once every 1.6 seconds.
fn shimmer(r: FRect, x: f64, y: i32, t: f64) -> f64 {
    let period = 1.6;
    let phase = (t % period) / period * 1.6 - 0.3;
    let u = (x + 0.25 - r.x0) / r.w().max(1.0);
    let v = (f64::from(y) + 0.5 - r.y0) / r.h().max(1.0);
    let d = (u + v) / 2.0 - phase;
    0.055 * (-(d / 0.10).powi(2)).exp()
}

/// A steady pseudo-random value in [0, 1) for a pixel, for dissolves.
fn hash01(x: i32, y: i32) -> f64 {
    let mut h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    h ^= h >> 29;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 32;
    (h >> 11) as f64 / (1u64 << 53) as f64
}
