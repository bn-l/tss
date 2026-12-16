//! What a backend reads: one fixed-size record per entry, in batches whose
//! names share one buffer, so a worker allocates almost nothing per file
//! (plan, section 4.1).

use std::io;

/// What an entry is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EntryKind {
    #[default]
    File,
    Dir,
    Symlink,
    /// A FIFO, socket or device.
    Other,
}

/// Facts about an entry beyond its kind and sizes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct EntryFlags(u8);

impl EntryFlags {
    /// Another file system is mounted here.
    pub const MOUNT_POINT: EntryFlags = EntryFlags(1);
    /// Stored compressed by the file system (macOS `UF_COMPRESSED`).
    pub const COMPRESSED: EntryFlags = EntryFlags(1 << 1);
    /// A cloud placeholder whose data isn't on this disk (macOS `SF_DATALESS`).
    pub const DATALESS: EntryFlags = EntryFlags(1 << 2);
    /// The sizes are filled in. A backend that lists names before it stats
    /// them (Linux) leaves this off until [`crate::Backend::stat_batch`].
    pub const STATTED: EntryFlags = EntryFlags(1 << 3);
    /// The entry was gone by the time it was read: counted as vanished, not
    /// as an error (plan, section 4.6).
    pub const VANISHED: EntryFlags = EntryFlags(1 << 4);
    /// A folder of the running system's state rather than of files: `/proc`,
    /// `/sys`, `/dev` or `/run` at the top of `/`, or a pseudo file system
    /// mounted anywhere (Linux, plan section 4.6). Not entered with
    /// `--scan-exclude-kernfs`, which is on by default.
    pub const SYSTEM: EntryFlags = EntryFlags(1 << 5);
    /// A symbolic link followed to the folder it leads to (`-L`): the
    /// entry describes that folder.
    pub const FOLLOWED: EntryFlags = EntryFlags(1 << 6);
    /// A firmlink's target, met at its own place on the data volume while
    /// scanning `/`: the scan reaches it through the firmlink too (macOS,
    /// plan section 4.2). Not entered with `--scan-exclude-firmlinks`, which
    /// is on by default.
    pub const FIRMLINKED: EntryFlags = EntryFlags(1 << 7);

    pub const fn contains(self, other: EntryFlags) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: EntryFlags) {
        self.0 |= other.0;
    }
}

impl std::ops::BitOr for EntryFlags {
    type Output = EntryFlags;

    fn bitor(self, other: EntryFlags) -> EntryFlags {
        EntryFlags(self.0 | other.0)
    }
}

/// One entry, as a backend read it. Sizes are in bytes, times in seconds
/// since 1970.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawEntry {
    pub kind: EntryKind,
    pub flags: EntryFlags,
    /// The OS error met reading this entry, 0 for none. Its other fields
    /// may be missing then.
    pub error: i32,
    pub links: u32,
    pub mtime: i64,
    pub allocated: u64,
    pub apparent: u64,
    pub inode: u64,
    /// The device the entry is on: `st_dev` on Unix, the volume's serial
    /// number on Windows.
    pub device: u64,
}

impl RawEntry {
    /// An entry of `kind` that couldn't be read because of `error`. One that
    /// had gone is flagged as vanished.
    pub fn failed(kind: EntryKind, error: &io::Error) -> RawEntry {
        let mut flags = EntryFlags::default();
        if error.kind() == io::ErrorKind::NotFound {
            flags.insert(EntryFlags::VANISHED);
        }
        RawEntry {
            kind,
            flags,
            error: error.raw_os_error().unwrap_or(-1),
            ..RawEntry::default()
        }
    }

    /// Gone between being listed and being read.
    pub fn vanished(&self) -> bool {
        self.flags.contains(EntryFlags::VANISHED)
    }

    /// A directory the scan gives an id: every one that didn't vanish.
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Dir && !self.vanished()
    }

    /// A file with other names (hard links), whose size must be counted
    /// once however many of its names a scan meets.
    pub fn has_other_names(&self) -> bool {
        self.kind == EntryKind::File && self.links > 1 && self.flags.contains(EntryFlags::STATTED)
    }

    /// On another file system than one on `device`: one is mounted here, or
    /// it is on another device. What `-x` doesn't enter.
    pub fn other_file_system(&self, device: u64) -> bool {
        self.flags.contains(EntryFlags::MOUNT_POINT)
            || (self.flags.contains(EntryFlags::STATTED) && self.device != device)
    }
}

/// Entries read from one directory, their names back to back in one buffer.
#[derive(Clone, Debug, Default)]
pub struct EntryBatch {
    names: Vec<u8>,
    /// Where each entry's name starts in `names`, and its length.
    spans: Vec<(u32, u16)>,
    entries: Vec<RawEntry>,
}

impl EntryBatch {
    /// Adds an entry named `name`.
    ///
    /// # Panics
    ///
    /// If `name` is longer than 65,535 bytes, which no file system allows.
    pub fn push(&mut self, name: &[u8], entry: RawEntry) {
        let at = u32::try_from(self.names.len()).expect("a batch holds less than 4 GiB of names");
        let len = u16::try_from(name.len()).expect("a name is shorter than 64 KiB");
        self.names.extend_from_slice(name);
        self.spans.push((at, len));
        self.entries.push(entry);
    }

    /// The name of entry `i` of this batch.
    pub fn name(&self, i: usize) -> &[u8] {
        let (at, len) = self.spans[i];
        &self.names[at as usize..at as usize + usize::from(len)]
    }

    pub fn entries(&self) -> &[RawEntry] {
        &self.entries
    }

    pub fn entries_mut(&mut self) -> &mut [RawEntry] {
        &mut self.entries
    }

    /// Each entry with its name.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &RawEntry)> {
        self.entries.iter().enumerate().map(|(i, e)| (self.name(i), e))
    }

    /// The directories the scan gives ids, in order, with their names.
    pub fn dirs(&self) -> impl Iterator<Item = (&[u8], &RawEntry)> {
        self.iter().filter(|(_, e)| e.is_dir())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Bytes of names held.
    pub fn name_bytes(&self) -> usize {
        self.names.len()
    }

    /// Empties the batch, keeping its buffers for the next one.
    pub fn clear(&mut self) {
        self.names.clear();
        self.spans.clear();
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_back_as_they_went_in_whatever_their_bytes() {
        // Arrange
        let names: [&[u8]; 4] = [b"a.txt", b"", b"\xff\xfe raw", "日本語".as_bytes()];
        let mut batch = EntryBatch::default();

        // Act
        for (i, n) in names.iter().enumerate() {
            batch.push(
                n,
                RawEntry {
                    apparent: i as u64,
                    ..RawEntry::default()
                },
            );
        }

        // Assert
        let back: Vec<(&[u8], u64)> = batch.iter().map(|(n, e)| (n, e.apparent)).collect();
        assert_eq!(
            back,
            names
                .iter()
                .enumerate()
                .map(|(i, n)| (*n, i as u64))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_cleared_batch_is_empty_and_takes_new_entries() {
        // Arrange
        let mut batch = EntryBatch::default();
        batch.push(b"old", RawEntry::default());

        // Act
        batch.clear();
        batch.push(b"new", RawEntry::default());

        // Assert
        assert_eq!(batch.len(), 1);
        assert_eq!(batch.name(0), b"new");
    }
}
