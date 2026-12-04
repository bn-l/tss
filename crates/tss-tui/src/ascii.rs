//! The ASCII fallback (`Terminal::ascii`): the interface's symbols as ASCII
//! look-alikes. Words replace the symbols in strings.md, where there is room
//! for them; anything drawn a character at a time gets a one-character
//! look-alike. The half and full blocks (`▀ ▄ ▌ ▐ █`) and shades stay: every
//! console font has them. Names keep their own characters.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

/// Symbols in strings.md and the words that replace them, pairs first.
const WORDS: [(&str, &str); 17] = [
    ("↑↓", "up/down"),
    ("←→", "left/right"),
    ("↑ ↓", "up down"),
    ("↑", "up"),
    ("↓", "down"),
    ("←", "left"),
    ("→", "right"),
    ("↵", "enter"),
    ("⌫", "backspace"),
    ("⌘", "cmd-"),
    ("·", "-"),
    ("–", "-"),
    ("≤", "<="),
    ("≥", ">="),
    ("⟳", "*"),
    ("★", "*"),
    ("›", ">"),
];

/// `s` with its symbols in words.
pub fn words(s: &str) -> String {
    WORDS.iter().fold(s.to_string(), |s, (from, to)| s.replace(from, to))
}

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
        '↑' => "^",
        '↓' | '▾' | '✓' => "v",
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
