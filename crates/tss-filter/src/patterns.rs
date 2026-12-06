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
        for pattern in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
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
            let glob = GlobBuilder::new(&rest.to_lowercase())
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
    pub fn file(&self, name: &[u8], dir: Option<&[u8]>) -> bool {
        let name = folded(name);
        if self.names.is_match_candidate(&Candidate::from_bytes(&name)) {
            return true;
        }
        match dir {
            Some(dir) if !self.paths.is_empty() => {
                let path = join(&folded(dir), &name);
                self.paths.is_match_candidate(&Candidate::from_bytes(&path))
            }
            _ => false,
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
