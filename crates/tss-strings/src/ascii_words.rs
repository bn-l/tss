//! The words that replace the interface's symbols for a terminal without
//! them (plan, section 7.4): shared by the build script, which makes the
//! ASCII copy of every string, and the interface.

/// Symbols in `strings.toml` and the words that replace them, pairs first.
pub const WORDS: [(&str, &str); 29] = [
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
    ("◆", "*"),
    ("●", "*"),
    ("○", "o"),
    ("ⓘ", "i"),
    ("“", "\""),
    ("”", "\""),
    ("…", "..."),
    ("×", "x"),
    ("›", ">"),
    ("▾", "v"),
    ("▴", "^"),
    // "done" says it without the tick.
    ("✔ ", ""),
    // The tick alone.
    ("✔", "ok"),
];

/// `s` with its symbols in words.
pub fn words(s: &str) -> String {
    WORDS.iter().fold(s.to_owned(), |s, (from, to)| s.replace(from, to))
}
