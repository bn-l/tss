//! Every word tss shows (plan, section 8.9), from `strings.toml`, which the
//! build script turns into [`STRINGS`]: `[tab] ncdu` is `STRINGS.tab.ncdu`.
//! Every crate takes its words from here: the interface's, the command
//! line's, and the reasons a delete, a replace or a Smart rule gives.
//! [`STRINGS_ASCII`] holds the same words with their symbols spelled out,
//! for terminals without them.

use std::fmt::Display;

pub mod ascii_words;

include!(concat!(env!("OUT_DIR"), "/strings.rs"));

impl Strings {
    /// The words for a terminal with all its symbols, or with `ascii` only.
    pub fn for_terminal(ascii: bool) -> &'static Strings {
        if ascii { &STRINGS_ASCII } else { &STRINGS }
    }
}

/// `template` with each `{key}` replaced by its value, and `{s}` by "s"
/// unless the `count` is 1. In one pass over the template, so a value,
/// such as a file's name, is put in as it is, braces and all.
pub fn fill(template: &str, values: &[(&str, &dyn Display)]) -> String {
    let value = |key: &str| values.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string());
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let filled = after.find('}').and_then(|close| {
            let key = &after[..close];
            let said = match key {
                "s" => value("count").map(|n| if n == "1" { "" } else { "s" }.to_owned()),
                key => value(key),
            };
            said.map(|said| (said, close))
        });
        match filled {
            Some((said, close)) => {
                out.push_str(&said);
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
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
    fn a_name_holding_braces_is_put_in_as_it_is_and_nothing_is_filled_inside_it() {
        // Arrange: a file named like the template's own keys.
        let template = "not deleted: {name}: {why} ({count} item{s})";
        let name = "{why} {s} {count} {nope}.txt";

        // Act
        let said = fill(template, &[("name", &name), ("why", &"it was modified"), ("count", &1)]);

        // Assert
        assert_eq!(
            said,
            "not deleted: {why} {s} {count} {nope}.txt: it was modified (1 item)"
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
