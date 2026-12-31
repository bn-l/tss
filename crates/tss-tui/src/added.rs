//! When items were put in the folders they are in ([`tss_os::added`]), for
//! the lists sorted by it or showing it. A scan doesn't read it, as every
//! file kept would take more memory for it: it is asked of the disk, on a
//! worker, for what a list holds and only once one needs it.
//!
//! The ncdu tab reads the folder on screen whole ([`Dates::read`]); the
//! Duplicates tab's copies may be anywhere, so each is asked about by
//! itself ([`Asked`]), as the Smart tab's few matches are.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use tracing::debug;
use tss_scan::{DirId, names};
use tss_tree::Tree;

use crate::background::Cancel;
use crate::model::{Item, name_hash};

/// When each item of one folder was put there, in nanoseconds since 1970.
#[derive(Debug, Default)]
pub struct Dates {
    /// By the hash of its name.
    by_name: HashMap<u64, i64>,
    /// The same for the same dates, and in practice only for them: rows are
    /// sorted again for others.
    pub print: u64,
    /// The folder was read to its end: one with no date has none to give.
    pub read: bool,
}

impl Dates {
    /// Those of what folder `dir` of `tree` holds on disk now.
    pub fn read(tree: &Tree, dir: DirId) -> Dates {
        let mut dates = Dates::default();
        let path = PathBuf::from(names::to_os(&tree.path(dir)));
        let read = tss_os::added::in_folder(&path, |name, at| {
            let name = name_hash(name);
            let mut hasher = DefaultHasher::new();
            (name, at).hash(&mut hasher);
            // Whatever order they come in.
            dates.print = dates.print.wrapping_add(hasher.finish());
            dates.by_name.insert(name, at);
        });
        dates.read = read.is_ok();
        if let Err(e) = read {
            debug!("can't read when a folder's items were added: {}", e.kind());
        }
        dates
    }

    /// The date of the item named `name`, if the disk gave one.
    pub fn of(&self, name: &[u8]) -> Option<i64> {
        self.by_name.get(&name_hash(name)).copied()
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}

/// When the item at `path` was put in its folder, if the disk says.
pub fn of(path: &Path) -> Option<i64> {
    tss_os::added::of(path).ok().flatten()
}

/// When items of one tree, wherever they are, were put in their folders:
/// each asked about once, and again only once something in its folder has
/// changed.
#[derive(Clone, Debug, Default)]
pub struct Asked(HashMap<Item, (u32, Option<i64>)>);

impl Asked {
    /// The dates of `items` of `tree`, each with its path: those known here
    /// already as they are. None if told to stop.
    pub fn about<'a>(
        &self,
        tree: &Tree,
        items: impl Iterator<Item = (Item, &'a Path)>,
        cancel: &Cancel,
    ) -> Option<Asked> {
        let mut out = HashMap::new();
        for (item, path) in items {
            if cancel.is_cancelled() {
                return None;
            }
            let holder = match item {
                Item::Dir(d) => tree.parent(d).unwrap_or(d),
                Item::File { dir, .. } => dir,
            };
            let version = tree.version(holder);
            let known = self.0.get(&item).filter(|(then, _)| *then == version);
            out.insert(item, known.copied().unwrap_or_else(|| (version, of(path))));
        }
        Some(Asked(out))
    }

    pub fn of(&self, item: Item) -> Option<i64> {
        self.0.get(&item).and_then(|(_, at)| *at)
    }
}
