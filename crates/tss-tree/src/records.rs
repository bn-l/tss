//! The two record types (plan, sections 5.2 and 5.3), packed to their sizes.

use tss_scan::{DirId, EntryKind};

/// What a file record is. Folders have records of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    File,
    Symlink,
    /// A FIFO, socket or device.
    Other,
}

impl FileKind {
    pub(crate) fn from_entry(kind: EntryKind) -> FileKind {
        match kind {
            EntryKind::File => FileKind::File,
            EntryKind::Symlink => FileKind::Symlink,
            EntryKind::Other | EntryKind::Dir => FileKind::Other,
        }
    }
}

/// Facts about a file, five bits of its record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileFlags(u8);

impl FileFlags {
    /// The file has more than one name; its size counts once.
    pub const HARD_LINKED: FileFlags = FileFlags(1);
    /// A value didn't fit the record; the real ones are in a side table.
    pub const OVERFLOW: FileFlags = FileFlags(1 << 1);
    /// Stored compressed by the file system.
    pub const COMPRESSED: FileFlags = FileFlags(1 << 2);
    /// A cloud placeholder with no data on this disk.
    pub const DATALESS: FileFlags = FileFlags(1 << 3);
    /// Its attributes couldn't be read.
    pub const ERROR: FileFlags = FileFlags(1 << 4);

    pub const fn contains(self, other: FileFlags) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: FileFlags) {
        self.0 |= other.0;
    }
}

/// A file: 16 bytes (plan, section 5.2).
///
/// | bits | field |
/// |---|---|
/// | 40 | allocated size, in 512-byte units (up to 512 TiB) |
/// | 48 | apparent size in bytes (up to 256 TiB) |
/// | 3 | kind |
/// | 5 | flags |
/// | 32 | modification time, seconds since 1970 (until 2106) |
///
/// `lo` holds the allocated units, the kind, the flags and the time's low 16
/// bits; `hi` the apparent size and the time's high 16 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct FileRec {
    lo: u64,
    hi: u64,
}

const _: () = assert!(size_of::<FileRec>() == 16);

const ALLOC_UNITS_MAX: u64 = (1 << 40) - 1;
const APPARENT_MAX: u64 = (1 << 48) - 1;

impl FileRec {
    /// A record for these values. Any that doesn't fit is set to 0 here and
    /// the overflow flag is set; the caller keeps the real values.
    pub(crate) fn new(kind: FileKind, mut flags: FileFlags, allocated: u64, apparent: u64, mtime: i64) -> FileRec {
        let units = allocated / 512;
        let time = u32::try_from(mtime).ok();
        let fits =
            allocated.is_multiple_of(512) && units <= ALLOC_UNITS_MAX && apparent <= APPARENT_MAX && time.is_some();
        let (units, apparent, time) = if fits {
            (units, apparent, time.unwrap_or(0))
        } else {
            flags.insert(FileFlags::OVERFLOW);
            (0, 0, 0)
        };
        let kind = match kind {
            FileKind::File => 0u64,
            FileKind::Symlink => 1,
            FileKind::Other => 2,
        };
        let time = u64::from(time);
        FileRec {
            lo: units | kind << 40 | u64::from(flags.0 & 0x1f) << 43 | (time & 0xffff) << 48,
            hi: apparent | (time >> 16) << 48,
        }
    }

    /// The record as two words, for a snapshot.
    pub(crate) fn to_raw(self) -> (u64, u64) {
        (self.lo, self.hi)
    }

    /// The record two words from a snapshot hold, if they hold one: every
    /// bit is a field, so only the kind can be one there isn't.
    pub(crate) fn from_raw(lo: u64, hi: u64) -> Option<FileRec> {
        ((lo >> 40) & 0b111 <= 2).then_some(FileRec { lo, hi })
    }

    pub fn kind(&self) -> FileKind {
        match (self.lo >> 40) & 0b111 {
            0 => FileKind::File,
            1 => FileKind::Symlink,
            _ => FileKind::Other,
        }
    }

    pub fn flags(&self) -> FileFlags {
        FileFlags(((self.lo >> 43) & 0x1f) as u8)
    }

    /// Allocated bytes, in 512-byte units. Meaningless with [`FileFlags::OVERFLOW`].
    pub(crate) fn allocated(&self) -> u64 {
        (self.lo & ALLOC_UNITS_MAX) * 512
    }

    pub(crate) fn apparent(&self) -> u64 {
        self.hi & APPARENT_MAX
    }

    pub(crate) fn mtime(&self) -> i64 {
        i64::from((self.lo >> 48) as u32 | ((self.hi >> 48) as u32) << 16)
    }
}

/// A directory's state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirFlags(u16);

impl std::ops::BitOr for DirFlags {
    type Output = DirFlags;

    fn bitor(self, other: DirFlags) -> DirFlags {
        DirFlags(self.0 | other.0)
    }
}

impl DirFlags {
    /// Still being listed or still has subdirectories being listed.
    pub const SCANNING: DirFlags = DirFlags(1);
    /// It couldn't be read, or reading it failed part way.
    pub const UNREADABLE: DirFlags = DirFlags(1 << 1);
    /// Something below it couldn't be read.
    pub const ERROR_BELOW: DirFlags = DirFlags(1 << 2);
    /// Its own listing is finished; its files are in the arena, sorted.
    pub const LISTED: DirFlags = DirFlags(1 << 3);
    /// On another file system, and not entered.
    pub const OTHER_FS: DirFlags = DirFlags(1 << 4);
    /// Excluded by a pattern, or a pseudo file system the scan leaves out,
    /// and not entered.
    pub const EXCLUDED: DirFlags = DirFlags(1 << 5);
    /// A firmlink's target, not entered here: its files are counted
    /// through the firmlink (macOS).
    pub const FIRMLINK: DirFlags = DirFlags(1 << 6);
    /// Folded by the memory limit: its totals are kept, its contents not
    /// (plan, section 5.6). Opening it scans it again.
    pub const FOLDED: DirFlags = DirFlags(1 << 7);

    pub const fn bits(self) -> u16 {
        self.0
    }

    pub(crate) const fn from_bits(bits: u16) -> DirFlags {
        DirFlags(bits)
    }

    pub const fn contains(self, other: DirFlags) -> bool {
        self.0 & other.0 == other.0
    }

    /// Any of `other`'s flags set.
    pub const fn intersects(self, other: DirFlags) -> bool {
        self.0 & other.0 != 0
    }

    pub fn insert(&mut self, other: DirFlags) {
        self.0 |= other.0;
    }

    pub fn remove(&mut self, other: DirFlags) {
        self.0 &= !other.0;
    }
}

/// No directory, for a link that leads nowhere.
pub(crate) const NONE: u32 = u32::MAX;

/// A directory: 72 bytes (plan, section 5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct DirRec {
    pub(crate) parent: u32,
    pub(crate) first_child: u32,
    pub(crate) next_sibling: u32,
    /// Its files: a range of the file arena, once it is listed.
    pub(crate) files_start: u32,
    pub(crate) files_len: u32,
    /// Its own name's index in the folder names. A file's name has the
    /// file's own index in the file names, as the two are stored in step.
    pub(crate) name_at: u32,
    /// Newest modification time at or below it, seconds since 1970.
    pub(crate) newest: u32,
    pub(crate) allocated: u64,
    pub(crate) apparent: u64,
    /// Entries below it.
    pub(crate) items: u64,
    pub(crate) inode: u64,
    pub(crate) device: u16,
    pub(crate) flags: DirFlags,
    /// Bumps whenever it or anything below it changes.
    pub(crate) version: u32,
}

const _: () = assert!(size_of::<DirRec>() == 72);

impl DirRec {
    pub(crate) const EMPTY: DirRec = DirRec {
        parent: NONE,
        first_child: NONE,
        next_sibling: NONE,
        files_start: 0,
        files_len: 0,
        name_at: 0,
        newest: 0,
        allocated: 0,
        apparent: 0,
        items: 0,
        inode: 0,
        device: 0,
        flags: DirFlags(0),
        version: 0,
    };

    pub(crate) fn parent(&self) -> Option<DirId> {
        (self.parent != NONE).then_some(DirId(self.parent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_record_gives_back_what_went_in() {
        // Arrange
        let cases = [
            (FileKind::File, FileFlags::default(), 4096, 4000, 1_796_169_600),
            (FileKind::Symlink, FileFlags::COMPRESSED, 0, 12, 0),
            (FileKind::Other, FileFlags::DATALESS, 512, 1, u32::MAX as i64),
            (
                FileKind::File,
                FileFlags::HARD_LINKED,
                ALLOC_UNITS_MAX * 512,
                APPARENT_MAX,
                65_536,
            ),
        ];

        for (kind, flags, allocated, apparent, mtime) in cases {
            // Act
            let r = FileRec::new(kind, flags, allocated, apparent, mtime);

            // Assert
            assert_eq!(
                (r.kind(), r.flags(), r.allocated(), r.apparent(), r.mtime()),
                (kind, flags, allocated, apparent, mtime)
            );
        }
    }

    #[test]
    fn values_that_dont_fit_set_the_overflow_flag() {
        for (allocated, apparent, mtime) in [
            (17, 17, 100),
            (511, 1, 0),
            (ALLOC_UNITS_MAX * 512 + 1, 0, 0),
            (0, APPARENT_MAX + 1, 0),
            (0, 0, -1),
            (0, 0, u32::MAX as i64 + 1),
        ] {
            // Act
            let r = FileRec::new(FileKind::File, FileFlags::default(), allocated, apparent, mtime);

            // Assert
            assert!(
                r.flags().contains(FileFlags::OVERFLOW),
                "{allocated} {apparent} {mtime}"
            );
        }
    }
}
