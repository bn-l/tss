//! Output for terminals with fewer colours. In 16 colours every colour on
//! screen becomes one of the terminal's own palette entries, sent as a
//! palette number, so the terminal draws it in whatever colours its theme
//! gives them. In 256 colours it becomes the nearest fixed palette colour;
//! with no colour, the terminal's own text and background.

use std::collections::HashMap;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};

use crate::color::{Lab, Rgb};
use crate::theme::Theme;
use crate::theme::sonokai::*;

fn distance(a: Lab, b: Lab) -> f64 {
    (a.l - b.l).powi(2) + (a.a - b.a).powi(2) + (a.b - b.b).powi(2)
}

fn rgb(c: Color) -> Option<Rgb> {
    match c {
        Color::Rgb(r, g, b) => Some(Rgb(r, g, b)),
        _ => None,
    }
}

/// The 256-colour palette's fixed colours, 16 to 255, as xterm defines them:
/// a 6×6×6 cube, then 24 greys. Entries 0 to 15 are the terminal theme's own.
fn fixed256() -> impl Iterator<Item = (u8, Rgb)> {
    const LEVEL: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let cube = (0..216usize).map(|i| (16 + i as u8, Rgb(LEVEL[i / 36], LEVEL[i / 6 % 6], LEVEL[i % 6])));
    let greys = (0..24u8).map(|i| (232 + i, Rgb(8 + 10 * i, 8 + 10 * i, 8 + 10 * i)));
    cube.chain(greys)
}

/// Sends every colour in `area` as the nearest of the 256-colour palette's
/// fixed colours. Where a block character's two colours differ but land on
/// one entry, such as a bevel's edge on its tile, the one further from that
/// entry (the edge) takes the nearest entry on its own side, lighter or
/// darker, so it still shows.
pub fn quantise_256(buf: &mut Buffer, area: Rect) {
    let palette: Vec<(u8, Lab)> = fixed256().map(|(i, c)| (i, Lab::from_rgb(c))).collect();
    let closest = |c: Lab, keep: &dyn Fn(&(u8, Lab)) -> bool| {
        palette
            .iter()
            .filter(|p| keep(p))
            .min_by(|x, y| distance(c, x.1).total_cmp(&distance(c, y.1)))
            .copied()
    };
    let mut cache: HashMap<Rgb, (u8, Lab)> = HashMap::new();
    let mut nearest = |c: Rgb| {
        *cache
            .entry(c)
            .or_insert_with(|| closest(Lab::from_rgb(c), &|_| true).expect("the palette is not empty"))
    };
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buf[(x, y)];
            let (fg, bg) = (rgb(cell.fg), rgb(cell.bg));
            let mut f = fg.map(&mut nearest);
            let mut b = bg.map(&mut nearest);
            if let (Some(fc), Some(bc), Some(e)) = (fg, bg, f)
                && b.is_some_and(|b| b.0 == e.0)
                && fc != bc
                && is_block(cell.symbol())
            {
                let (fl, bl) = (Lab::from_rgb(fc), Lab::from_rgb(bc));
                // Move the colour further from the shared entry, to its side.
                let (moved, other, slot) = if distance(fl, e.1) > distance(bl, e.1) {
                    (fl, bl, &mut f)
                } else {
                    (bl, fl, &mut b)
                };
                let lighter = moved.l > other.l;
                *slot = closest(moved, &|p| p.0 != e.0 && (p.1.l > e.1.l) == lighter).or(*slot);
            }
            if let Some((i, _)) = f {
                cell.set_fg(Color::Indexed(i));
            }
            if let Some((i, _)) = b {
                cell.set_bg(Color::Indexed(i));
            }
        }
    }
}

/// Block elements, which the bevel's edges are drawn with.
fn is_block(sym: &str) -> bool {
    sym.chars()
        .next()
        .is_some_and(|c| ('\u{2580}'..='\u{259F}').contains(&c))
}

/// No colour: every cell in the terminal's own text and background colours.
/// What sat on the accent or the selection's colour (the current tab, the
/// chosen row, the choice in force) is shown in reverse video instead, and
/// text nearer the background than the text colour, such as an example in an
/// empty field, in the faint style.
pub fn strip(buf: &mut Buffer, area: Rect, th: &Theme) {
    let lit = [th.accent.to_color(), th.chrome_hi.to_color()];
    let (text, ground) = (th.text.lightness(), th.bg.lightness());
    let faint = |c: Rgb| (c.lightness() - ground).abs() < (c.lightness() - text).abs();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buf[(x, y)];
            // On a highlight, dark text is there for contrast, not faint.
            if lit.contains(&cell.bg) {
                cell.modifier.insert(Modifier::REVERSED);
            } else if rgb(cell.fg).is_some_and(faint) {
                cell.modifier.insert(Modifier::DIM);
            }
            cell.set_fg(Color::Reset).set_bg(Color::Reset);
        }
    }
}

/// What a colour became: the terminal's default background, or a palette entry.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ansi {
    DefaultBg,
    Index(u8),
}

/// The palette as the terminal shows it (Sonokai), used to find the nearest
/// entry. Bright 9–14 equal 1–6 in Sonokai, so only the normal ones are listed.
const PALETTE: [(Ansi, Rgb); 10] = [
    (Ansi::DefaultBg, BG0),
    (Ansi::Index(0), BLACK),
    (Ansi::Index(1), RED),
    (Ansi::Index(2), GREEN),
    (Ansi::Index(3), YELLOW),
    (Ansi::Index(4), BLUE),
    (Ansi::Index(5), PURPLE),
    (Ansi::Index(6), ORANGE),
    (Ansi::Index(7), FG),
    (Ansi::Index(8), GREY),
];

/// Black, white, grey and the background: the black-and-white subset.
const MONO: [(Ansi, Rgb); 4] = [
    (Ansi::DefaultBg, BG0),
    (Ansi::Index(0), BLACK),
    (Ansi::Index(7), FG),
    (Ansi::Index(8), GREY),
];

fn nearest(c: Rgb, palette: &[(Ansi, Rgb)], cache: &mut HashMap<Rgb, Ansi>) -> Ansi {
    *cache.entry(c).or_insert_with(|| {
        let a = Lab::from_rgb(c);
        palette
            .iter()
            .min_by(|x, y| distance(a, Lab::from_rgb(x.1)).total_cmp(&distance(a, Lab::from_rgb(y.1))))
            .map_or(Ansi::DefaultBg, |p| p.0)
    })
}

fn as_bg(a: Ansi) -> Color {
    match a {
        Ansi::DefaultBg => Color::Reset,
        Ansi::Index(i) => Color::Indexed(i),
    }
}

/// A foreground cannot be "the default background"; black is the closest.
fn as_fg(a: Ansi) -> Color {
    match a {
        Ansi::DefaultBg => Color::Indexed(0),
        Ansi::Index(i) => Color::Indexed(i),
    }
}

/// Replaces every RGB colour in `area` with the nearest palette entry; with
/// `mono`, the nearest of black, white, grey and the background.
pub fn quantise(buf: &mut Buffer, area: Rect, mono: bool) {
    let mut cache = HashMap::new();
    let palette: &[(Ansi, Rgb)] = if mono { &MONO } else { &PALETTE };
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buf[(x, y)];
            let fg = rgb(cell.fg).map(|c| nearest(c, palette, &mut cache));
            let bg = rgb(cell.bg).map(|c| nearest(c, palette, &mut cache));
            let mask = crate::treemap::quadrant_mask(cell.symbol());
            // Text that lands on its background's colour would vanish: black
            // or white, whichever shows on it.
            let fg = match (fg, bg) {
                (Some(f), Some(b)) if mask.is_none() && f == b => {
                    let light = palette.iter().any(|p| p.0 == b && p.1.lightness() > 0.55);
                    Some(if light { Ansi::Index(0) } else { Ansi::Index(7) })
                }
                _ => fg,
            };
            // Quarters in the default background cannot be a foreground: draw the
            // other quarters in the foreground instead.
            if let Some(m) = mask
                && fg == Some(Ansi::DefaultBg)
            {
                match bg {
                    Some(Ansi::DefaultBg) | None => {
                        cell.set_symbol(" ").set_fg(Color::Reset).set_bg(Color::Reset);
                    }
                    Some(b) => {
                        let other = crate::treemap::quadrant(!m & 15);
                        cell.set_symbol(other).set_fg(as_fg(b)).set_bg(Color::Reset);
                    }
                }
                continue;
            }
            if mask.is_some() && fg == bg {
                cell.set_symbol(" ");
            }
            if let Some(f) = fg {
                cell.set_fg(as_fg(f));
            }
            if let Some(b) = bg {
                cell.set_bg(as_bg(b));
            }
        }
    }
}
