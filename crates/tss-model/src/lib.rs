//! The read-only view of a scanned tree that every tss tab draws from.
//!
//! The renderer never sees how a tree is stored. In phase 0 the demo data
//! implements [`TreeRead`]; from phase 3 the real arena tree implements the same
//! trait, so nothing in the renderer changes when it arrives.

pub mod analysis;
mod class;

pub use class::FileClass;

/// Index of a node. Stable for the life of the tree: deleted nodes leave a gap.
pub type NodeId = u32;

/// What a node is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Dir,
    File,
    Symlink,
    /// FIFOs, sockets, devices.
    Other,
}

/// Which size the views measure with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SizeMode {
    /// Allocated bytes on disk.
    #[default]
    Disk,
    /// File lengths as programs see them.
    Apparent,
    /// Number of items.
    Count,
}

impl SizeMode {
    pub fn label(self) -> &'static str {
        match self {
            SizeMode::Disk => "disk usage",
            SizeMode::Apparent => "apparent size",
            SizeMode::Count => "item count",
        }
    }
}

/// Facts about a node that change how it is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Flags(u16);

impl Flags {
    pub const NONE: Flags = Flags(0);
    /// This directory could not be read.
    pub const UNREADABLE: Flags = Flags(1);
    /// Something below this directory could not be read.
    pub const ERROR_BELOW: Flags = Flags(1 << 1);
    /// A file with more than one name; counted once.
    pub const HARDLINK: Flags = Flags(1 << 2);
    /// Stored compressed by the file system (allocated < apparent).
    pub const COMPRESSED: Flags = Flags(1 << 3);
    /// A cloud placeholder whose data is not on this disk.
    pub const DATALESS: Flags = Flags(1 << 4);
    /// Dropped from memory by the memory limit; totals kept.
    pub const FOLDED: Flags = Flags(1 << 5);
    /// Still being scanned.
    pub const SCANNING: Flags = Flags(1 << 6);
    /// On another file system, not entered.
    pub const OTHER_FS: Flags = Flags(1 << 7);
    /// Excluded by a pattern.
    pub const EXCLUDED: Flags = Flags(1 << 8);

    pub const fn contains(self, other: Flags) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Flags) -> Flags {
        Flags(self.0 | other.0)
    }

    pub const fn without(self, other: Flags) -> Flags {
        Flags(self.0 & !other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for Flags {
    type Output = Flags;
    fn bitor(self, rhs: Flags) -> Flags {
        self.union(rhs)
    }
}

/// Read access to a scanned tree.
///
/// Sizes of directories are totals of everything below them, kept current as
/// the scan proceeds.
pub trait TreeRead {
    fn root(&self) -> NodeId;
    fn parent(&self, id: NodeId) -> Option<NodeId>;
    /// Raw name bytes. Not necessarily UTF-8; sanitise before printing.
    fn name(&self, id: NodeId) -> &[u8];
    fn kind(&self, id: NodeId) -> Kind;
    fn disk(&self, id: NodeId) -> u64;
    fn apparent(&self, id: NodeId) -> u64;
    /// Entries below a directory, or 1 for anything else.
    fn items(&self, id: NodeId) -> u64;
    /// Modification time in seconds since 1970; for a directory, the newest below it.
    fn mtime(&self, id: NodeId) -> i64;
    fn flags(&self, id: NodeId) -> Flags;
    /// Children in no particular order. Empty for non-directories.
    fn children(&self, id: NodeId) -> &[NodeId];
    /// Bumps whenever anything in the tree changes.
    fn version(&self) -> u64;

    fn size(&self, id: NodeId, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::Disk => self.disk(id),
            SizeMode::Apparent => self.apparent(id),
            SizeMode::Count => self.items(id),
        }
    }

    fn is_dir(&self, id: NodeId) -> bool {
        self.kind(id) == Kind::Dir
    }

    /// Ancestors from the root down to `id`, inclusive.
    fn path_ids(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = vec![id];
        let mut at = id;
        while let Some(p) = self.parent(at) {
            out.push(p);
            at = p;
        }
        out.reverse();
        out
    }

    /// True when `a` is `b` or lies below it.
    fn is_within(&self, a: NodeId, b: NodeId) -> bool {
        let mut at = Some(a);
        while let Some(x) = at {
            if x == b {
                return true;
            }
            at = self.parent(x);
        }
        false
    }

    /// The file class used for colour, judged by name for files.
    fn class(&self, id: NodeId) -> FileClass {
        match self.kind(id) {
            Kind::Dir => FileClass::Folder,
            Kind::Symlink | Kind::Other => FileClass::Other,
            Kind::File => FileClass::from_name(self.name(id)),
        }
    }
}
