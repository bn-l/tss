//! Name patterns (plan, section 8.4), as in a shell or `.gitignore`: `*`
//! is any letters but `/`, `**` any folders, and case never matters.
//!
//! - A plain pattern, `*.mp4`, matches a file's name.
//! - One with a `/` inside, `src/*.rs`, matches its path below the scan's
//!   root; so does one starting with `/`, `/notes.txt`, which only the top
//!   folder's file matches.
//! - One ending in `/`, `node_modules/`, is a folder and everything in it:
//!   it matches any folder of that name, or of that path when it has a `/`
//!   inside too.
//!
//! Each kind compiles into one `GlobSet`, so a file is tested against all
//! the patterns of a kind at once. Case is folded here, patterns once and
//! names as they are tested, rather than by `globset`: matching without
//! regard to case turns every glob into a regular expression, which made
//! filtering ten million files four times slower.

use std::borrow::Cow;

use globset::{Candidate, GlobBuilder, GlobSet, GlobSetBuilder};

/// One condition's patterns, compiled.
#[derive(Clone, Debug)]
pub(crate) struct Patterns {
    /// A file's name.
    names: GlobSet,
    /// A file's path below the root.
    paths: GlobSet,
    /// A folder's name.
    folder_names: GlobSet,
    /// A folder's path below the root.
    folder_paths: GlobSet,
}

/// A folder's path below the root, in lower case: worked out once for all
/// its files.
#[derive(Debug)]
pub(crate) struct FolderPath(Vec<u8>);

impl FolderPath {
    pub fn of(path: &[u8]) -> FolderPath {
        FolderPath(folded(path).into_owned())
    }
}

/// A pattern that doesn't compile, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Invalid {
    pub pattern: String,
    pub why: String,
}

impl Patterns {
    /// The patterns in `text`, separated by commas; `None` when it holds
    /// none.
    pub fn parse(text: &str) -> Result<Option<Patterns>, Invalid> {
        let mut sets: [GlobSetBuilder; 4] = std::array::from_fn(|_| GlobSetBuilder::new());
        let mut any = false;
        for pattern in split_patterns(text) {
            any = true;
            let (folder, rest) = match pattern.strip_suffix('/') {
                Some(f) => (true, f),
                None => (false, pattern),
            };
            let (anchored, rest) = match rest.strip_prefix('/') {
                Some(r) => (true, r),
                None => (false, rest),
            };
            let by_path = anchored || rest.contains('/');
            let set = match (folder, by_path) {
                (false, false) => 0,
                (false, true) => 1,
                (true, false) => 2,
                (true, true) => 3,
            };
            let glob = GlobBuilder::new(&fold_pattern(rest))
                .literal_separator(true)
                .build()
                .map_err(|e| Invalid {
                    pattern: pattern.to_owned(),
                    why: e.kind().to_string(),
                })?;
            sets[set].add(glob);
        }
        if !any {
            return Ok(None);
        }
        let [names, paths, folder_names, folder_paths] = sets.map(|s| {
            s.build().map_err(|e| Invalid {
                pattern: text.to_owned(),
                why: e.kind().to_string(),
            })
        });
        Ok(Some(Patterns {
            names: names?,
            paths: paths?,
            folder_names: folder_names?,
            folder_paths: folder_paths?,
        }))
    }

    /// True when telling a file or folder needs its path.
    pub fn needs_paths(&self) -> bool {
        !self.paths.is_empty() || !self.folder_paths.is_empty()
    }

    /// True when some pattern is a file's name or path.
    pub fn has_files(&self) -> bool {
        !self.names.is_empty() || !self.paths.is_empty()
    }

    /// True when some pattern is a folder's.
    pub fn has_folders(&self) -> bool {
        !self.folder_names.is_empty() || !self.folder_paths.is_empty()
    }

    /// Whether the folder `name`, at `path` below the root, matches a
    /// folder's pattern. `path` is asked for only when a pattern needs it.
    pub fn folder(&self, name: &[u8], path: impl FnOnce() -> Vec<u8>) -> bool {
        self.folder_names
            .is_match_candidate(&Candidate::from_bytes(&folded(name)))
            || !self.folder_paths.is_empty()
                && self
                    .folder_paths
                    .is_match_candidate(&Candidate::from_bytes(&folded(&path())))
    }

    /// Whether the file `name`, in the folder at `dir` below the root,
    /// matches a file's pattern. `dir` is there when [`Patterns::needs_paths`].
    pub fn file(&self, name: &[u8], dir: Option<&FolderPath>) -> bool {
        let name = folded(name);
        if self.names.is_match_candidate(&Candidate::from_bytes(&name)) {
            return true;
        }
        match dir {
            Some(dir) if !self.paths.is_empty() => {
                let path = join(&dir.0, &name);
                self.paths.is_match_candidate(&Candidate::from_bytes(&path))
            }
            _ => false,
        }
    }
}

/// Splits comma-separated glob patterns while respecting `{...}` braces and
/// `[...]` character classes so patterns such as `*.{jpg,png}` stay intact.
pub(crate) fn split_patterns(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut brace_depth = 0usize;
    let mut in_class = false;
    let mut class_content_start = 0usize;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if cfg!(unix) && i + 1 < bytes.len() => i += 1,
            b'[' if !in_class => {
                in_class = true;
                class_content_start = i + 1;
                if bytes.get(i + 1).is_some_and(|&b| b == b'!' || b == b'^') {
                    class_content_start = i + 2;
                }
            }
            b']' if in_class && i > class_content_start => {
                in_class = false;
            }
            b'{' if !in_class => brace_depth += 1,
            b'}' if !in_class => brace_depth = brace_depth.saturating_sub(1),
            b',' if !in_class && brace_depth == 0 => {
                let part = text[start..i].trim();
                if !part.is_empty() {
                    parts.push(part);
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

/// Lowercases a glob pattern while splitting ASCII character ranges inside
/// `[...]` around `A..=Z` so ranges like `[A-_]` or `[Z-a]` never invert.
fn fold_pattern(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if cfg!(unix) && c == '\\' && i + 1 < chars.len() {
            out.push('\\');
            for lc in chars[i + 1].to_lowercase() {
                out.push(lc);
            }
            i += 2;
            continue;
        }
        if c != '[' {
            for lc in c.to_lowercase() {
                out.push(lc);
            }
            i += 1;
            continue;
        }
        // Inside a character class `[...]`: find the matching `]`.
        let mut j = i + 1;
        if j < chars.len() && (chars[j] == '!' || chars[j] == '^') {
            j += 1;
        }
        let content_start = j;
        while j < chars.len() {
            if cfg!(unix) && chars[j] == '\\' && j + 1 < chars.len() {
                j += 2;
                continue;
            }
            if chars[j] == ']' && j > content_start {
                break;
            }
            j += 1;
        }
        if j >= chars.len() {
            // Unclosed `[`: pass through so globset reports the syntax error.
            out.push('[');
            i += 1;
            continue;
        }
        // Emit `[` and optional negation `!`/`^`.
        out.push('[');
        let mut k = i + 1;
        if k < content_start {
            out.push(chars[k]);
            k += 1;
        }
        while k < j {
            let (lo, next_k) = next_class_char(&chars, k, j);
            if next_k + 1 < j && chars[next_k] == '-' {
                let (hi, after_hi) = next_class_char(&chars, next_k + 1, j);
                push_class_range(&mut out, lo, hi);
                k = after_hi;
            } else {
                for lc in lo.to_lowercase() {
                    push_class_char(&mut out, lc);
                }
                k = next_k;
            }
        }
        out.push(']');
        i = j + 1;
    }
    out
}

fn next_class_char(chars: &[char], k: usize, end: usize) -> (char, usize) {
    if cfg!(unix) && chars[k] == '\\' && k + 1 < end {
        (chars[k + 1], k + 2)
    } else {
        (chars[k], k + 1)
    }
}

fn push_class_char(out: &mut String, c: char) {
    if cfg!(unix) && matches!(c, '\\' | ']') {
        out.push('\\');
    }
    out.push(c);
}

fn push_ascii_span(out: &mut String, lo: u8, hi: u8) {
    if lo == hi {
        push_class_char(out, lo as char);
    } else {
        push_class_char(out, lo as char);
        out.push('-');
        push_class_char(out, hi as char);
    }
}

fn push_class_range(out: &mut String, lo: char, hi: char) {
    if lo.is_ascii() && hi.is_ascii() && lo <= hi {
        let lo_b = lo as u8;
        let hi_b = hi as u8;
        if hi_b < b'A' || lo_b > b'Z' {
            push_ascii_span(out, lo_b, hi_b);
            return;
        }
        if lo_b < b'A' {
            push_ascii_span(out, lo_b, b'A' - 1);
        }
        let u_lo = lo_b.max(b'A').to_ascii_lowercase();
        let u_hi = hi_b.min(b'Z').to_ascii_lowercase();
        push_ascii_span(out, u_lo, u_hi);
        if hi_b > b'Z' {
            push_ascii_span(out, b'Z' + 1, hi_b);
        }
    } else {
        let lo_lc: String = lo.to_lowercase().collect();
        let hi_lc: String = hi.to_lowercase().collect();
        let mut li = lo_lc.chars();
        let mut hi_it = hi_lc.chars();
        if let (Some(a), None, Some(b), None) = (li.next(), li.next(), hi_it.next(), hi_it.next())
            && a <= b
        {
            push_class_char(out, a);
            out.push('-');
            push_class_char(out, b);
        } else {
            push_class_char(out, lo);
            out.push('-');
            push_class_char(out, hi);
        }
    }
}

/// `name` in lower case, borrowed when it is already: a name that isn't
/// UTF-8 has only its ASCII letters folded.
fn folded(name: &[u8]) -> Cow<'_, [u8]> {
    if name.is_ascii() {
        return match name.iter().any(u8::is_ascii_uppercase) {
            true => Cow::Owned(name.to_ascii_lowercase()),
            false => Cow::Borrowed(name),
        };
    }
    match std::str::from_utf8(name) {
        Ok(s) => Cow::Owned(s.to_lowercase().into_bytes()),
        Err(_) => Cow::Owned(name.to_ascii_lowercase()),
    }
}

/// `dir/name`, or `name` alone at the root, whose path is empty.
pub(crate) fn join(dir: &[u8], name: &[u8]) -> Vec<u8> {
    if dir.is_empty() {
        return name.to_vec();
    }
    let mut path = Vec::with_capacity(dir.len() + 1 + name.len());
    path.extend_from_slice(dir);
    path.push(b'/');
    path.extend_from_slice(name);
    path
}
