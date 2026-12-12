//! A generated file tree: every entry, in an order where parents come before
//! their children, and the duplicates planted in it.

use crate::content::Content;

/// Bytes in one block, the unit file systems allocate in.
pub const BLOCK: u64 = 4096;

/// Position of an entry in [`Tree::entries`]. The root is always entry 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryId(u32);

impl EntryId {
    pub const ROOT: EntryId = EntryId(0);

    pub fn index(self) -> usize {
        self.0 as usize
    }

    pub(crate) fn from_index(i: usize) -> EntryId {
        EntryId(u32::try_from(i).expect("a generated tree has fewer than 2^32 entries"))
    }
}

/// One name in the tree.
#[derive(Clone, Debug)]
pub struct Entry {
    /// Raw bytes, not necessarily UTF-8. The root's name is empty.
    pub name: Box<[u8]>,
    /// `None` only for the root.
    pub parent: Option<EntryId>,
    pub kind: Kind,
    /// Modification time, in seconds since 1970.
    pub mtime: i64,
}

/// What a name refers to.
#[derive(Clone, Debug)]
pub enum Kind {
    Dir(Dir),
    File(File),
    /// Another name for a [`Kind::File`] entry, made with `link(2)`.
    HardLink(EntryId),
    /// A symbolic link. Its target is relative and never leads out of the tree.
    Symlink(Box<[u8]>),
}

#[derive(Clone, Debug, Default)]
pub struct Dir {
    /// Listed in the order they were made, which is not sorted.
    pub children: Vec<EntryId>,
    /// Nobody may list it: mode 000 on disk, a permission error in memory.
    /// What's inside still exists and still uses space.
    pub unreadable: bool,
}

#[derive(Clone, Debug)]
pub struct File {
    /// Apparent size: the length programs see.
    pub size: u64,
    pub content: Content,
    pub storage: Storage,
    /// Where the file was downloaded from. On disk this becomes the attribute
    /// the OS keeps for downloads (`kMDItemWhereFroms` on macOS,
    /// `user.xdg.origin.url` on Linux).
    pub origin: Option<Box<str>>,
    /// Names this file has: 1, plus one for each [`Kind::HardLink`] to it.
    pub links: u32,
}

/// How a file's bytes sit on the disk it claims to be on. The in-memory file
/// system reports exactly this; a fixture on a real disk can't reproduce most
/// of it and writes every file as its non-zero bytes followed by a hole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    /// Every block is allocated.
    Full,
    /// Mostly holes, as in a virtual machine's disk image: only this many
    /// bytes are allocated.
    Sparse { allocated: u64 },
    /// Compressed by the file system, to about a third.
    Compressed,
    /// A cloud placeholder: the data isn't on this disk at all.
    Dataless,
    /// A clone (APFS `clonefile`, a reflink) of an earlier file: both report
    /// their full size, but the data is stored once.
    CloneOf(EntryId),
}

impl File {
    /// Bytes allocated on disk, as `stat` reports them.
    pub fn allocated(&self) -> u64 {
        match self.storage {
            Storage::Full | Storage::CloneOf(_) => blocks(self.size),
            Storage::Sparse { allocated } => blocks(allocated),
            // Compressed data that fits in less than a block is kept in an
            // attribute, as APFS does, so the file allocates nothing.
            Storage::Compressed => match self.size / 3 {
                packed if packed < BLOCK => 0,
                packed => blocks(packed),
            },
            Storage::Dataless => 0,
        }
    }
}

/// `bytes` rounded up to whole blocks.
pub fn blocks(bytes: u64) -> u64 {
    bytes.div_ceil(BLOCK) * BLOCK
}

/// Copies the generator planted on purpose: the answers a duplicate finder
/// must give.
#[derive(Clone, Debug)]
pub struct Planted {
    pub kind: PlantedKind,
    /// The original first, then its copies.
    pub members: Vec<EntryId>,
    /// The copies are clones of the original, so removing them frees nothing.
    pub clones: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlantedKind {
    File,
    Folder,
}

/// A whole generated tree.
#[derive(Clone, Debug)]
pub struct Tree {
    pub(crate) entries: Vec<Entry>,
    pub(crate) planted: Vec<Planted>,
}

impl Tree {
    /// Every entry; parents come before their children, and entry 0 is the root.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entry(&self, id: EntryId) -> &Entry {
        &self.entries[id.index()]
    }

    /// The ids of every entry, in order.
    pub fn ids(&self) -> impl Iterator<Item = EntryId> + use<> {
        (0..self.entries.len()).map(EntryId::from_index)
    }

    pub fn planted(&self) -> &[Planted] {
        &self.planted
    }

    /// The children of a folder; nothing for anything else.
    pub fn children(&self, id: EntryId) -> &[EntryId] {
        match &self.entry(id).kind {
            Kind::Dir(d) => &d.children,
            _ => &[],
        }
    }

    /// The file a name refers to: itself, or what a hard link points at.
    pub fn file(&self, id: EntryId) -> Option<&File> {
        match &self.entry(id).kind {
            Kind::File(f) => Some(f),
            Kind::HardLink(to) => self.file(*to),
            _ => None,
        }
    }

    /// The path from the root, with `/` between names. The root's path is empty.
    pub fn path(&self, id: EntryId) -> Vec<u8> {
        let mut parts = Vec::new();
        let mut at = Some(id);
        while let Some(x) = at.filter(|&x| x != EntryId::ROOT) {
            parts.push(&*self.entry(x).name);
            at = self.entry(x).parent;
        }
        parts.reverse();
        parts.join(&b'/')
    }

    /// The entry at `path` (names separated by `/`), if there is one. A
    /// name needn't be UTF-8.
    pub fn find(&self, path: impl AsRef<[u8]>) -> Option<EntryId> {
        // At `/`, and on Windows at `\` too, as paths there are written: no
        // generated name holds either.
        path.as_ref()
            .split(|&b| b == b'/' || (cfg!(windows) && b == b'\\'))
            .filter(|p| !p.is_empty())
            .try_fold(EntryId::ROOT, |at, part| {
                self.children(at)
                    .iter()
                    .copied()
                    .find(|&c| &*self.entry(c).name == part)
            })
    }

    /// True when `id` is inside a folder nobody may list.
    pub fn is_hidden_by_unreadable(&self, id: EntryId) -> bool {
        let mut at = self.entry(id).parent;
        while let Some(p) = at {
            if matches!(&self.entry(p).kind, Kind::Dir(d) if d.unreadable) {
                return true;
            }
            at = self.entry(p).parent;
        }
        false
    }
}
