//! Turns `strings.toml` into Rust (plan, section 8.9): each `[section]` a
//! struct, each key a field, so `[tab] tree` is `STRINGS.tab.tree` and a key
//! the code uses but the file lacks fails the build. `STRINGS_ASCII` holds
//! the same words with their symbols spelled out.

use std::fmt::Write as _;
use std::path::PathBuf;

#[path = "src/ascii_words.rs"]
mod ascii_words;

fn main() {
    println!("cargo::rerun-if-changed=strings.toml");
    println!("cargo::rerun-if-changed=src/ascii_words.rs");
    let source = std::fs::read_to_string("strings.toml").expect("strings.toml beside Cargo.toml");
    let table: toml::Table = source.parse().unwrap_or_else(|e| panic!("strings.toml: {e}"));
    let mut out = String::new();
    for (section, keys) in &table {
        let keys = keys
            .as_table()
            .unwrap_or_else(|| panic!("strings.toml: `{section}` must be a [section]"));
        writeln!(
            out,
            "/// The words of `[{section}]`.\n#[derive(Debug)]\npub struct {} {{",
            camel(section)
        )
        .unwrap();
        for (key, value) in keys {
            assert!(
                !KEYWORDS.contains(&key.as_str()),
                "strings.toml: {section}.{key}: a key is a field, so it can't be a Rust keyword"
            );
            let ty = match value {
                toml::Value::String(_) => "&'static str",
                toml::Value::Array(_) => "&'static [&'static str]",
                other => panic!("strings.toml: {section}.{key} is {other:?}, not text or a list of text"),
            };
            writeln!(out, "    pub {key}: {ty},").unwrap();
        }
        out.push_str("}\n\n");
    }
    out.push_str("/// Every word tss shows.\n#[derive(Debug)]\npub struct Strings {\n");
    for section in table.keys() {
        writeln!(out, "    pub {section}: {},", camel(section)).unwrap();
    }
    out.push_str("}\n\n");
    for (name, ascii) in [("STRINGS", false), ("STRINGS_ASCII", true)] {
        let text = |s: &str| {
            if !ascii {
                return s.to_owned();
            }
            let words = ascii_words::words(s);
            assert!(
                words.is_ascii(),
                "strings.toml: {words:?} has a symbol src/ascii_words.rs has no word for"
            );
            words
        };
        writeln!(out, "pub static {name}: Strings = Strings {{").unwrap();
        for (section, keys) in &table {
            writeln!(out, "    {section}: {} {{", camel(section)).unwrap();
            for (key, value) in keys.as_table().expect("checked above") {
                let literal = match value {
                    toml::Value::String(s) => format!("{:?}", text(s)),
                    toml::Value::Array(items) => {
                        let items: Vec<String> = items
                            .iter()
                            .map(|v| {
                                let s = v.as_str().unwrap_or_else(|| {
                                    panic!("strings.toml: {section}.{key} holds something not text")
                                });
                                format!("{:?}", text(s))
                            })
                            .collect();
                        format!("&[{}]", items.join(", "))
                    }
                    _ => unreachable!("checked above"),
                };
                writeln!(out, "        {key}: {literal},").unwrap();
            }
            out.push_str("    },\n");
        }
        out.push_str("};\n\n");
    }
    let dest = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("strings.rs");
    std::fs::write(dest, out).expect("write the generated strings");
}

/// Rust's keywords, strict and reserved, which can't name a field.
const KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate", "do", "dyn", "else",
    "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in", "let", "loop", "macro", "match", "mod",
    "move", "mut", "override", "priv", "pub", "ref", "return", "self", "static", "struct", "super", "trait", "true",
    "try", "type", "typeof", "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

/// `size_mode` as `SizeMode`.
fn camel(section: &str) -> String {
    section
        .split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect()
}
