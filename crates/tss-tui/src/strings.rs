//! The words the interface shows, read from `strings.md` so they can be
//! read and edited in one place. The file is built into the binary.
//!
//! An entry is a `## name` heading and what follows it, up to the next
//! heading of one or two `#`. Its text is its lines joined by spaces; a list
//! of keys is its ``- `key` text`` lines, `### Title` starting a group; a
//! list of choices is its `- ` lines.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::LazyLock;

use tss_model::analysis::{CleanAction, Safety};
use tss_model::{FileClass, SizeMode};

const SOURCE: &str = include_str!("../strings.md");

struct Entry {
    lines: Vec<&'static str>,
    text: String,
}

static ENTRIES: LazyLock<HashMap<&'static str, Entry>> = LazyLock::new(|| parse(SOURCE));

fn parse(src: &'static str) -> HashMap<&'static str, Entry> {
    let mut out = HashMap::new();
    let mut name: Option<&'static str> = None;
    let mut lines: Vec<&'static str> = Vec::new();
    let mut close = |name: Option<&'static str>, lines: &mut Vec<&'static str>| {
        if let Some(n) = name {
            let text = lines
                .iter()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            out.insert(
                n,
                Entry {
                    lines: std::mem::take(lines),
                    text,
                },
            );
        }
        lines.clear();
    };
    for line in src.lines() {
        if let Some(n) = line.strip_prefix("## ") {
            close(name, &mut lines);
            name = Some(n.trim());
        } else if line.starts_with("# ") {
            close(name, &mut lines);
            name = None;
        } else if name.is_some() {
            lines.push(line);
        }
    }
    close(name, &mut lines);
    out
}

fn entry(name: &str) -> &'static Entry {
    ENTRIES
        .get(name)
        .unwrap_or_else(|| panic!("strings.md has no `## {name}`"))
}

/// The text of `name`.
pub fn s(name: &str) -> &'static str {
    &entry(name).text
}

/// The text of `name` with each `{key}` replaced by its value, and `{s}` by
/// "s" unless `count` is 1.
pub fn fill(name: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = s(name).to_string();
    for (key, value) in values {
        out = out.replace(&format!("{{{key}}}"), &value.to_string());
        if *key == "count" {
            let one = value.to_string() == "1";
            out = out.replace("{s}", if one { "" } else { "s" });
        }
    }
    out
}

/// The `- ` lines of `name`.
pub fn list(name: &str) -> Vec<&'static str> {
    entry(name)
        .lines
        .iter()
        .filter_map(|l| l.trim().strip_prefix("- "))
        .collect()
}

/// The keys of `name` and what they do; a group's title comes as
/// `(title, "")`, after a blank `("", "")` between groups.
pub fn keys(name: &str) -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    for line in entry(name).lines.iter().map(|l| l.trim()) {
        if let Some(title) = line.strip_prefix("### ") {
            if !out.is_empty() {
                out.push(("", ""));
            }
            out.push((title.trim(), ""));
        } else if let Some(rest) = line.strip_prefix("- `")
            && let Some((key, what)) = rest.split_once('`')
        {
            out.push((key, what.trim()));
        }
    }
    out
}

/// What a size mode is called.
pub fn size_mode(m: SizeMode) -> &'static str {
    s(match m {
        SizeMode::Disk => "size_mode.disk",
        SizeMode::Apparent => "size_mode.apparent",
        SizeMode::Count => "size_mode.count",
    })
}

/// What a file type is called.
pub fn class(c: FileClass) -> &'static str {
    s(match c {
        FileClass::Video => "class.video",
        FileClass::Image => "class.images",
        FileClass::Audio => "class.audio",
        FileClass::Archive => "class.archives",
        FileClass::Code => "class.code",
        FileClass::Document => "class.documents",
        FileClass::Executable => "class.programs",
        FileClass::Data => "class.data",
        FileClass::Cache => "class.caches",
        FileClass::System => "class.system",
        FileClass::Other => "class.other",
        FileClass::Folder => "class.folders",
    })
}

/// What a safety level is called.
pub fn safety(level: Safety) -> &'static str {
    s(match level {
        Safety::Safe => "smart.safe",
        Safety::Regenerable => "smart.regenerable",
        Safety::Review => "smart.review",
        Safety::Manual => "smart.manual",
        Safety::Protected => "smart.protected_level",
    })
}

/// What a cleanup does, or the tool's own command.
pub fn action(a: &CleanAction) -> String {
    match a {
        CleanAction::Trash => s("action.trash").into(),
        CleanAction::Delete => s("action.delete").into(),
        CleanAction::Native(cmd) => cmd.clone(),
        CleanAction::Evict => s("action.evict").into(),
        CleanAction::Report => s("action.report").into(),
    }
}
