//! The ASCII fallback (plan, section 7.4): the interface's symbols as ASCII
//! look-alikes. The words in `strings.toml` have their own ASCII copies
//! (`STRINGS_ASCII`); anything drawn a character at a time gets a
//! one-character look-alike here. The half and full blocks and the shades
//! stay: every console font has them. Letters are never changed, whatever
//! their alphabet, but a symbol listed here is swapped wherever it is
//! drawn, a file's name too: the font would show nothing in its place. What
//! is copied, printed or acted on is the name itself.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

/// One character's ASCII look-alike, or `None` to keep it.
fn look_alike(c: char) -> Option<&'static str> {
    Some(match c {
        '─' | '━' | '┄' | '┅' | '┈' | '┉' | '╌' | '╍' | '═' | '╴' | '╶' | '╸' | '╺' => "-",
        '│' | '┃' | '┆' | '┇' | '┊' | '┋' | '╎' | '╏' | '║' | '╵' | '╷' | '╹' | '╻' => "|",
        '\u{2500}'..='\u{257F}' => "+",
        '\u{2800}' => " ",
        '\u{2801}'..='\u{28FF}' => ".",
        '←' | '◂' | '‹' => "<",
        '→' | '▸' | '›' | '❯' | '▶' => ">",
        '↑' | '▲' => "^",
        '↓' | '▼' | '▾' | '✓' => "v",
        '★' | '⟳' | '◆' | '•' | '●' => "*",
        '·' | '–' | '—' | '−' | '▱' => "-",
        '…' => "~",
        '≤' => "<",
        '≥' => ">",
        '×' => "x",
        '○' | '◇' => "o",
        '■' | '▪' | '▰' => "#",
        // Blocks every console font lacks, as the nearest it has.
        '▏' | '▎' | '▁' | '▂' | '▔' | '▕' | '▖' | '▗' | '▘' | '▝' => " ",
        '▍' | '▋' => "▌",
        '▃' | '▅' | '▆' => "▄",
        '▊' | '▉' | '▇' | '▙' | '▛' | '▜' | '▟' => "█",
        '▚' | '▞' => "▒",
        _ => return None,
    })
}

/// Swaps every symbol drawn in `area` for its ASCII look-alike.
pub fn pass(buf: &mut Buffer, area: Rect) {
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buf[(x, y)];
            let mut chars = cell.symbol().chars();
            if let (Some(c), None) = (chars.next(), chars.next())
                && let Some(s) = look_alike(c)
            {
                cell.set_symbol(s);
            }
        }
    }
}
