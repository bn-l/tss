//! Every word tss shows (plan, section 8.9), from `strings.toml`, which the
//! build script turns into [`STRINGS`]: `[tab] tree` is `STRINGS.tab.tree`.
//! [`STRINGS_ASCII`] holds the same words with their symbols spelled out,
//! for terminals without them.

use std::fmt::Display;

include!(concat!(env!("OUT_DIR"), "/strings.rs"));

impl Strings {
    /// The words for a terminal with all its symbols, or with `ascii` only.
    pub fn for_terminal(ascii: bool) -> &'static Strings {
        if ascii { &STRINGS_ASCII } else { &STRINGS }
    }
}

/// `template` with each `{key}` replaced by its value, and `{s}` by "s"
/// unless the `count` is 1.
pub fn fill(template: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = template.to_owned();
    for (key, value) in values {
        let value = value.to_string();
        if *key == "count" {
            out = out.replace("{s}", if value == "1" { "" } else { "s" });
        }
        out = out.replace(&format!("{{{key}}}"), &value);
    }
    out
}

/// A key and what it does, from a line `` `key` what it does ``, with or
/// without a leading `- `.
pub fn key_line(line: &'static str) -> Option<(&'static str, &'static str)> {
    let line = line.trim();
    let rest = line.strip_prefix("- ").unwrap_or(line).strip_prefix('`')?;
    let (key, what) = rest.split_once('`')?;
    Some((key, what.trim()))
}

/// The keys of a list of `### Title` and `` - `key` what `` lines: each
/// key with what it does, and a group's title as `(title, "")`.
pub fn keys(lines: &'static [&'static str]) -> Vec<(&'static str, &'static str)> {
    lines
        .iter()
        .filter_map(|l| match l.trim().strip_prefix("### ") {
            Some(title) => Some((title.trim(), "")),
            None => key_line(l),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_is_filled_and_its_plural_follows_the_count() {
        // Arrange
        let template = "moved {count} item{s} ({size})";

        // Act
        let one = fill(template, &[("count", &1), ("size", &"4 KiB")]);
        let many = fill(template, &[("count", &"1,204"), ("size", &"9 GiB")]);

        // Assert
        assert_eq!(
            (one.as_str(), many.as_str()),
            ("moved 1 item (4 KiB)", "moved 1,204 items (9 GiB)")
        );
    }

    #[test]
    fn the_ascii_words_have_no_symbol_a_console_font_lacks() {
        // Arrange
        let normal = STRINGS.status.scanning;

        // Act
        let ascii = STRINGS_ASCII.status.scanning;

        // Assert
        assert!(normal.contains('⟳') && normal.contains('·'), "{normal}");
        assert!(ascii.is_ascii(), "{ascii}");
    }
}
