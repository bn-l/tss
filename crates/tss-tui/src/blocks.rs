//! Quadrant blocks: a cell split into four pixels, each in the foreground
//! or the background colour. The map is painted with them, and the colour
//! fallbacks redraw them.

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

/// True for the block elements, `▀` to `▟`.
pub fn is_block(sym: &str) -> bool {
    sym.chars()
        .next()
        .is_some_and(|c| ('\u{2580}'..='\u{259F}').contains(&c))
}
