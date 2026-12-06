//! The map's canvas: pixels, two across and two down per cell (four down
//! for the fine bevel's edges across), turned into cells of quadrant blocks
//! in two colours each, and text written over them.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect as CellRect;
use ratatui::style::{Modifier, Style};
use tss_layout::Rect;

use crate::blocks::quadrant;
use crate::color::Rgb;
use crate::text;

/// Pixels across per column. Each cell is 2×2 pixels, drawn with a quadrant
/// block in at most two colours.
pub const QX: i32 = 2;

/// A layout rectangle (columns, half rows) in canvas pixels.
pub fn px(r: Rect) -> Rect {
    Rect::new(r.x * QX, r.y, r.w * QX, r.h)
}

pub fn far(a: Rgb, b: Rgb) -> i32 {
    let d = |x: u8, y: u8| (x as i32 - y as i32).pow(2);
    d(a.0, b.0) + d(a.1, b.1) + d(a.2, b.2)
}

/// The four pixels of a cell: top left, top right, bottom left, bottom right.
pub fn quad(canvas: &[Rgb], w: i32, col: i32, row: i32) -> [Rgb; 4] {
    let at = |x: i32, y: i32| canvas[(y * w + x) as usize];
    let (x, y) = (col * QX, row * 2);
    [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)]
}

/// Two colours and a quadrant for four pixels: the commonest colour is the
/// background, the one most unlike it the foreground, and each pixel takes
/// whichever of the two it is closer to. The background stays the larger
/// part, so text and lines drawn over the cell take the colour most of it shows.
pub fn two_colours(p: [Rgb; 4]) -> (Rgb, Rgb, u8) {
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
pub fn flush(buf: &mut Buffer, cells: CellRect, canvas: &[Rgb], w: i32, blocks: bool) {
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
pub fn flush_fine(buf: &mut Buffer, cells: CellRect, fine: &[Rgb], w: i32) {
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

/// The flat colour of a cell, for text drawn on it.
pub fn cell_bg(canvas: &[Rgb], w: i32, col: i32, row: i32) -> Rgb {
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
pub fn put(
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

pub fn put_raw(buf: &mut Buffer, cells: CellRect, col: i32, row: i32, sym: &str, fg: Rgb, bg: Rgb) {
    if col < 0 || row < 0 || col >= cells.width as i32 || row >= cells.height as i32 {
        return;
    }
    let pos = (cells.x + col as u16, cells.y + row as u16);
    buf[pos].set_symbol(sym).set_fg(fg.to_color()).set_bg(bg.to_color());
}
