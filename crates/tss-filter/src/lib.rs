//! The filter (plan, section 8.4): what a file must be to be shown, by
//! type, name, size and age. There is no language: names take `*`
//! patterns, as in a shell or `.gitignore`, and the rest are fixed steps.
//!
//! Filters act on the view, never on the tree (section 5.7): [`Filtered`]
//! holds what a filter keeps of each folder apart from the tree, so changing
//! a filter never rescans.
//!
//! A file with several names counts once in the tree's totals, but here
//! once for each name the filter keeps: which names pass depends on the
//! names, and the tree keeps no record of which file each name is.

mod class;
mod filtered;
mod patterns;

pub use class::FileClass;
pub use filtered::{Changed, Filtered, InDir, Sums};
use patterns::{FolderPath, Patterns};
use tss_strings::{STRINGS, fill};
use tss_tree::{File, FileKind, Stats};

/// Seconds in a day.
const DAY: i64 = 86_400;

/// What a file must be to be shown. Left empty, everything is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Patterns separated by commas, one of which a file must match.
    pub include: String,
    /// Patterns separated by commas, none of which a file may match.
    pub exclude: String,
    /// The one type kept; `None` keeps every type.
    pub class: Option<FileClass>,
    /// Bytes on disk a file must have, at least; 0 keeps every size.
    pub larger_than: u64,
    /// Days since a file was last modified, at least; 0 keeps every age.
    pub older_than: u32,
}

/// The conditions typed in, rather than picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Include,
    Exclude,
}

/// A pattern that doesn't compile.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{}", fill(
    match field { Field::Include => STRINGS.values.bad_include, Field::Exclude => STRINGS.values.bad_exclude },
    &[("pattern", &format!("{pattern:?}")), ("why", why)],
))]
pub struct BadPattern {
    pub field: Field,
    pub pattern: String,
    pub why: String,
}

impl Filter {
    /// True when some condition is set.
    pub fn is_active(&self) -> bool {
        let says = |text: &str| !patterns::split_patterns(text).is_empty();
        says(&self.include)
            || says(&self.exclude)
            || self.class.is_some()
            || self.larger_than > 0
            || self.older_than > 0
    }

    /// The text of a typed condition.
    pub fn field(&self, field: Field) -> &str {
        match field {
            Field::Include => &self.include,
            Field::Exclude => &self.exclude,
        }
    }

    pub fn field_mut(&mut self, field: Field) -> &mut String {
        match field {
            Field::Include => &mut self.include,
            Field::Exclude => &mut self.exclude,
        }
    }

    /// The filter, ready to test files with; ages are measured back from
    /// `now`, in seconds since 1970.
    ///
    /// # Errors
    ///
    /// The first pattern that doesn't compile.
    pub fn compile(&self, now: i64) -> Result<Matcher, BadPattern> {
        let patterns = |field: Field| {
            Patterns::parse(self.field(field)).map_err(|e| BadPattern {
                field,
                pattern: e.pattern,
                why: e.why,
            })
        };
        Ok(Matcher {
            include: patterns(Field::Include)?,
            exclude: patterns(Field::Exclude)?,
            class: self.class,
            larger_than: self.larger_than,
            before: (self.older_than > 0).then(|| now - i64::from(self.older_than) * DAY),
        })
    }
}

/// A filter, compiled.
#[derive(Clone, Debug)]
pub struct Matcher {
    include: Option<Patterns>,
    exclude: Option<Patterns>,
    class: Option<FileClass>,
    larger_than: u64,
    /// Files modified at or after this, in seconds since 1970, are too new.
    before: Option<i64>,
}

/// What the folders above a file say about it: one of them matches an
/// Include folder pattern, or an Exclude one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Within {
    included: bool,
    excluded: bool,
}

impl Within {
    fn and(self, below: Within) -> Within {
        Within {
            included: self.included || below.included,
            excluded: self.excluded || below.excluded,
        }
    }
}

impl Matcher {
    /// True when some pattern needs paths, not just names.
    pub(crate) fn needs_paths(&self) -> bool {
        self.patterns().any(Patterns::needs_paths)
    }

    /// True when some pattern is a folder's.
    pub(crate) fn has_folders(&self) -> bool {
        self.patterns().any(Patterns::has_folders)
    }

    fn patterns(&self) -> impl Iterator<Item = &Patterns> {
        self.include.iter().chain(&self.exclude)
    }

    /// What the folder `name`, at `path` below the root, says of the files
    /// below it, itself alone.
    pub(crate) fn folder(&self, name: &[u8], path: impl Fn() -> Vec<u8>) -> Within {
        let matches = |p: &Option<Patterns>| p.as_ref().is_some_and(|p| p.folder(name, &path));
        Within {
            included: matches(&self.include),
            excluded: matches(&self.exclude),
        }
    }

    /// Whether `file`, in a folder `within` says that of, at `dir` below the
    /// root, passes. `dir` is there when [`Matcher::needs_paths`].
    pub(crate) fn keeps(&self, within: Within, dir: Option<&FolderPath>, file: &File<'_>) -> bool {
        self.keeps_stats(within, &file.stats()) && self.keeps_name(within, dir, file.kind, &file.name)
    }

    /// The tests a file's record alone can pass: its size and age, and its
    /// folder's.
    pub(crate) fn keeps_stats(&self, within: Within, file: &Stats) -> bool {
        !(within.excluded
            || file.allocated < self.larger_than
            || self.before.is_some_and(|before| file.mtime >= before))
    }

    /// The tests of a file's name: its type and the patterns. Without
    /// [`Matcher::needs_names`], none reads `name`.
    pub(crate) fn keeps_name(&self, within: Within, dir: Option<&FolderPath>, kind: FileKind, name: &[u8]) -> bool {
        if let Some(class) = self.class {
            let is = match kind {
                FileKind::File => FileClass::from_name(name),
                FileKind::Symlink | FileKind::Other => FileClass::Other,
            };
            if is != class {
                return false;
            }
        }
        let included = within.included || self.include.as_ref().is_none_or(|p| p.file(name, dir));
        included && !self.exclude.as_ref().is_some_and(|p| p.file(name, dir))
    }

    /// True when some test reads files' names: their type, or a pattern of
    /// a file's name or path.
    pub(crate) fn needs_names(&self) -> bool {
        self.class.is_some() || self.patterns().any(Patterns::has_files)
    }
}

/// An age given as `30d`, `2w`, `6mo` or `1y`, in whole days: a month is
/// a twelfth of a year of 365.25 days.
///
/// # Errors
///
/// What is wrong with `text`.
pub fn parse_age(text: &str) -> Result<u32, String> {
    let t = text.trim();
    let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(t.len());
    let (number, unit) = t.split_at(split);
    let n: f64 = number
        .parse()
        .map_err(|_| fill(STRINGS.values.not_age, &[("value", &format!("{text:?}"))]))?;
    let days = match &*unit.trim().to_ascii_lowercase() {
        "d" | "day" | "days" => 1.0,
        "w" | "week" | "weeks" => 7.0,
        "mo" | "month" | "months" => 365.25 / 12.0,
        "y" | "year" | "years" => 365.25,
        "" => {
            return Err(fill(
                STRINGS.values.age_unit_missing,
                &[("value", &format!("{text:?}"))],
            ));
        }
        _ => {
            let unit = format!("{:?}", unit.trim());
            return Err(fill(STRINGS.values.not_age_unit, &[("value", &unit)]));
        }
    };
    if !n.is_finite() || n < 0.0 {
        return Err(fill(STRINGS.values.not_age, &[("value", &format!("{text:?}"))]));
    }
    let scaled = n * days;
    if scaled > 0.0 && scaled < 1.0 {
        return Err(fill(STRINGS.values.age_too_short, &[("value", &format!("{text:?}"))]));
    }
    let total = scaled.floor();
    if !(0.0..=f64::from(u32::MAX)).contains(&total) {
        return Err(fill(STRINGS.values.age_too_long, &[("value", &format!("{text:?}"))]));
    }
    Ok(total as u32)
}

#[cfg(test)]
mod tests;
