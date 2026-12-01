//! 16-colour output: every colour on screen becomes one of the terminal's own
//! palette entries, sent as a palette number, so the terminal draws it in
//! whatever colours its theme gives them.

use std::collections::HashMap;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::color::{Lab, Rgb};
use crate::theme::sonokai::*;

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
        let d = |p: Rgb| {
            let b = Lab::from_rgb(p);
            (a.l - b.l).powi(2) + (a.a - b.a).powi(2) + (a.b - b.b).powi(2)
        };
        palette
            .iter()
            .min_by(|x, y| d(x.1).total_cmp(&d(y.1)))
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
            let fg = match cell.fg {
                Color::Rgb(r, g, b) => Some(nearest(Rgb(r, g, b), palette, &mut cache)),
                _ => None,
            };
            let bg = match cell.bg {
                Color::Rgb(r, g, b) => Some(nearest(Rgb(r, g, b), palette, &mut cache)),
                _ => None,
            };
            let mask = crate::treemap::quadrant_mask(cell.symbol());
            // Quarters in the default background cannot be a foreground: draw the
            // other quarters in the foreground instead.
            if let Some(m) = mask
                && fg == Some(Ansi::DefaultBg)
            {
                match bg {
                    Some(Ansi::DefaultBg) | None => {
                        cell.set_symbol(" ").set_bg(Color::Reset);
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
