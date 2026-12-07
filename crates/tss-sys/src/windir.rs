//! Reading a Windows directory a buffer at a time (plan, section 4.4):
//! `GetFileInformationByHandleEx` with `FileIdExtdDirectoryInfo` fills a
//! caller's buffer with as many entries as fit, each with its sizes,
//! attributes, times and file id, so no file is asked about on its own. It
//! is the documented call over `NtQueryDirectoryFileEx`, which the plan
//! names, and returns the same.
//!
//! The parser is safe code over a byte slice, here for every OS, so it is
//! tested and fuzzed wherever tss is built; the calls are Windows' alone.
//! Folders are opened relative to their parent's handle (`NtCreateFile`
//! with a root directory), as `openat` does, so no path length limit
//! applies however deep the tree. Reparse points (symbolic links,
//! junctions, mount points) are never followed unless asked.

/// Where `FILE_ID_EXTD_DIR_INFO`'s fields are, from `<winbase.h>`; checked
/// against `windows-sys`'s own layout where it is built for Windows.
const NEXT: usize = 0;
const LAST_WRITE: usize = 24;
const END_OF_FILE: usize = 40;
const ALLOCATION: usize = 48;
const ATTRIBUTES: usize = 56;
const NAME_LENGTH: usize = 60;
const EA_OR_TAG: usize = 64;
const REPARSE_TAG: usize = 68;
const FILE_ID: usize = 72;
const NAME: usize = 88;
const BOTH_FILE_ID: usize = 96;
const BOTH_NAME: usize = 104;
const FULL_NAME: usize = 68;

#[cfg(windows)]
const _: () = {
    use std::mem::offset_of;

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FULL_DIR_INFO as Full, FILE_ID_BOTH_DIR_INFO as Both, FILE_ID_EXTD_DIR_INFO as Info,
    };
    assert!(offset_of!(Info, NextEntryOffset) == NEXT);
    assert!(offset_of!(Info, LastWriteTime) == LAST_WRITE);
    assert!(offset_of!(Info, EndOfFile) == END_OF_FILE);
    assert!(offset_of!(Info, AllocationSize) == ALLOCATION);
    assert!(offset_of!(Info, FileAttributes) == ATTRIBUTES);
    assert!(offset_of!(Info, FileNameLength) == NAME_LENGTH);
    assert!(offset_of!(Info, ReparsePointTag) == REPARSE_TAG);
    assert!(offset_of!(Info, FileId) == FILE_ID);
    assert!(offset_of!(Info, FileName) == NAME);

    assert!(offset_of!(Both, NextEntryOffset) == NEXT);
    assert!(offset_of!(Both, LastWriteTime) == LAST_WRITE);
    assert!(offset_of!(Both, EndOfFile) == END_OF_FILE);
    assert!(offset_of!(Both, AllocationSize) == ALLOCATION);
    assert!(offset_of!(Both, FileAttributes) == ATTRIBUTES);
    assert!(offset_of!(Both, FileNameLength) == NAME_LENGTH);
    assert!(offset_of!(Both, EaSize) == EA_OR_TAG);
    assert!(offset_of!(Both, FileId) == BOTH_FILE_ID);
    assert!(offset_of!(Both, FileName) == BOTH_NAME);

    assert!(offset_of!(Full, NextEntryOffset) == NEXT);
    assert!(offset_of!(Full, LastWriteTime) == LAST_WRITE);
    assert!(offset_of!(Full, EndOfFile) == END_OF_FILE);
    assert!(offset_of!(Full, AllocationSize) == ALLOCATION);
    assert!(offset_of!(Full, FileAttributes) == ATTRIBUTES);
    assert!(offset_of!(Full, FileNameLength) == NAME_LENGTH);
    assert!(offset_of!(Full, EaSize) == EA_OR_TAG);
    assert!(offset_of!(Full, FileName) == FULL_NAME);
};

/// Which `FILE_INFO_BY_HANDLE_CLASS` layout a directory buffer holds:
/// `IdExtd` is preferred (NTFS/ReFS), falling back to `IdBoth` or `Full` on
/// filesystems like FAT32, exFAT, and older SMB shares.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadMode {
    #[default]
    IdExtd,
    IdBoth,
    Full,
}

/// `FILE_ATTRIBUTE_*` and `IO_REPARSE_TAG_*` values the scan tells entries
/// apart by; checked against `windows-sys`'s where built for Windows.
pub const DIRECTORY: u32 = 0x10;
pub const REPARSE_POINT: u32 = 0x400;
pub const COMPRESSED: u32 = 0x800;
pub const OFFLINE: u32 = 0x1000;
pub const RECALL_ON_OPEN: u32 = 0x4_0000;
pub const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
pub const TAG_SYMLINK: u32 = 0xA000_000C;
pub const TAG_MOUNT_POINT: u32 = 0xA000_0003;

#[cfg(windows)]
const _: () = {
    use windows_sys::Win32::Storage::FileSystem as fs;
    use windows_sys::Win32::System::SystemServices as tags;
    assert!(fs::FILE_ATTRIBUTE_DIRECTORY == DIRECTORY);
    assert!(fs::FILE_ATTRIBUTE_REPARSE_POINT == REPARSE_POINT);
    assert!(fs::FILE_ATTRIBUTE_COMPRESSED == COMPRESSED);
    assert!(fs::FILE_ATTRIBUTE_OFFLINE == OFFLINE);
    assert!(fs::FILE_ATTRIBUTE_RECALL_ON_OPEN == RECALL_ON_OPEN);
    assert!(fs::FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS == RECALL_ON_DATA_ACCESS);
    assert!(tags::IO_REPARSE_TAG_SYMLINK == TAG_SYMLINK);
    assert!(tags::IO_REPARSE_TAG_MOUNT_POINT == TAG_MOUNT_POINT);
};

/// The name `.`, and `..`, in UTF-16 little-endian: every listing has them.
pub const DOT: &[u8] = b".\0";
pub const DOT_DOT: &[u8] = b".\0.\0";

/// Seconds from 1601, where Windows' times start, to 1970.
const EPOCH_GAP: i64 = 11_644_473_600;

/// Windows' 100-nanosecond ticks since 1601, as whole seconds since 1970.
pub fn unix_seconds(ticks: i64) -> i64 {
    ticks.div_euclid(10_000_000) - EPOCH_GAP
}

/// An entry of a directory, as the listing gave it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    /// The name, in UTF-16 code units, little-endian: how tss keeps
    /// Windows' names (`tss_scan::names`).
    pub name: &'a [u8],
    /// `FILE_ATTRIBUTE_*`.
    pub attributes: u32,
    /// The reparse point's tag, when `attributes` says it is one.
    pub reparse_tag: u32,
    pub size: u64,
    pub allocated: u64,
    /// Last written, in seconds since 1970.
    pub modified: i64,
    /// The file's id on its volume: NTFS's 64-bit index, or ReFS's 128.
    pub file_id: u128,
}

impl Entry<'_> {
    /// A symbolic link, junction or mount point, which the scan never
    /// goes through unless it follows links.
    pub fn is_link(&self) -> bool {
        self.attributes & REPARSE_POINT != 0 && matches!(self.reparse_tag, TAG_SYMLINK | TAG_MOUNT_POINT)
    }

    pub fn is_dir(&self) -> bool {
        self.attributes & DIRECTORY != 0
    }
}

/// Its data is elsewhere, such as a cloud file not downloaded, and reading
/// it would fetch it.
pub fn is_dataless(attributes: u32) -> bool {
    attributes & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

/// A record that doesn't hold together, and where it starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Malformed {
    pub at: usize,
    pub what: &'static str,
}

/// The entries the kernel put in `buf` (`FileIdExtdDirectoryInfo`), each linked
/// to the next by its offset, the last by none; every offset and length
/// checked, so a damaged buffer is an error, never a read outside it.
pub fn entries(buf: &[u8]) -> Entries<'_> {
    entries_with(buf, ReadMode::IdExtd)
}

/// As [`entries`], parsing the record layout described by `mode`.
pub fn entries_with(buf: &[u8], mode: ReadMode) -> Entries<'_> {
    Entries {
        buf,
        at: Some(0),
        mode,
    }
}

/// The entries of a buffer: see [`entries`].
#[derive(Debug)]
pub struct Entries<'a> {
    buf: &'a [u8],
    /// Where the next record starts; none once the last is read, or one
    /// was malformed.
    at: Option<usize>,
    mode: ReadMode,
}

impl<'a> Iterator for Entries<'a> {
    type Item = Result<Entry<'a>, Malformed>;

    fn next(&mut self) -> Option<Self::Item> {
        let at = self.at.take()?;
        let malformed = |what| Some(Err(Malformed { at, what }));
        let name_at = match self.mode {
            ReadMode::IdExtd => NAME,
            ReadMode::IdBoth => BOTH_NAME,
            ReadMode::Full => FULL_NAME,
        };
        let Some(head) = self.buf.get(at..).filter(|r| r.len() >= name_at) else {
            return malformed("a record shorter than its fixed part");
        };
        let u32_at = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().expect("4 bytes"));
        let u64_at = |i: usize| u64::from_le_bytes(head[i..i + 8].try_into().expect("8 bytes"));
        let (next, name_len) = (u32_at(NEXT) as usize, u32_at(NAME_LENGTH) as usize);
        if !name_len.is_multiple_of(2) {
            return malformed("a name of half a UTF-16 unit");
        }
        let Some(name_end) = name_at.checked_add(name_len) else {
            return malformed("a name past the buffer's end");
        };
        let Some(name) = head.get(name_at..name_end) else {
            return malformed("a name past the buffer's end");
        };
        if next != 0 {
            if next < name_end || !next.is_multiple_of(8) {
                return malformed("a next record inside this one, or misaligned");
            }
            let Some(next_at) = at.checked_add(next) else {
                return malformed("a next record past the buffer's end");
            };
            self.at = Some(next_at);
        }
        let attributes = u32_at(ATTRIBUTES);
        let (reparse_tag, file_id) = match self.mode {
            ReadMode::IdExtd => (
                u32_at(REPARSE_TAG),
                u128::from_le_bytes(head[FILE_ID..FILE_ID + 16].try_into().expect("16 bytes")),
            ),
            ReadMode::IdBoth => (
                if attributes & REPARSE_POINT != 0 {
                    u32_at(EA_OR_TAG)
                } else {
                    0
                },
                u128::from(u64_at(BOTH_FILE_ID)),
            ),
            ReadMode::Full => (
                if attributes & REPARSE_POINT != 0 {
                    u32_at(EA_OR_TAG)
                } else {
                    0
                },
                0,
            ),
        };
        Some(Ok(Entry {
            name,
            attributes,
            reparse_tag,
            // Sizes are signed; a negative one is no size.
            size: u64::try_from(u64_at(END_OF_FILE) as i64).unwrap_or(0),
            allocated: u64::try_from(u64_at(ALLOCATION) as i64).unwrap_or(0),
            modified: unix_seconds(u64_at(LAST_WRITE) as i64),
            file_id,
        }))
    }
}

#[cfg(windows)]
pub use calls::*;

#[cfg(windows)]
mod calls {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;

    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_REPARSE_POINT,
        FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
    };
    use windows_sys::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED, HANDLE,
        INVALID_HANDLE_VALUE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, STATUS_OBJECT_NAME_NOT_FOUND,
        UNICODE_STRING,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FULL_DIR_INFO,
        FILE_ID_BOTH_DIR_INFO, FILE_ID_EXTD_DIR_INFO, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
        FILE_REMOTE_PROTOCOL_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO,
        FileFullDirectoryInfo, FileIdBothDirectoryInfo, FileIdExtdDirectoryInfo, FileIdInfo, FileRemoteProtocolInfo,
        FileStandardInfo, GetFileInformationByHandle, GetFileInformationByHandleEx, OPEN_EXISTING, SYNCHRONIZE,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    /// What is asked of a folder opened: to list it and read its
    /// attributes.
    const LISTING: u32 = FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    const SHARED: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

    /// What a handle's file says of itself.
    #[derive(Clone, Copy, Debug)]
    pub struct Own {
        pub attributes: u32,
        pub size: u64,
        pub allocated: u64,
        pub links: u32,
        pub modified: i64,
        /// The volume's serial number: which file system it is on.
        pub volume: u64,
        /// The file's 128-bit id (`FileIdInfo`, falling back to 64-bit file index).
        pub file_id: u128,
    }

    /// Encodes `path` as NUL-terminated UTF-16, adding the `\\?\` (or `\\?\UNC\`)
    /// extended-length prefix when needed so paths past `MAX_PATH` open cleanly.
    pub(crate) fn encode_path_wide(path: &Path) -> Vec<u16> {
        let raw: Vec<u16> = path.as_os_str().encode_wide().collect();
        let already_prefixed = raw.starts_with(&[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16])
            || raw.starts_with(&[b'\\' as u16, b'\\' as u16, b'.' as u16, b'\\' as u16]);
        if raw.len() < 248 || already_prefixed {
            let mut out = raw;
            out.push(0);
            return out;
        }
        let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let units: Vec<u16> = abs.as_os_str().encode_wide().collect();
        let mut out = Vec::with_capacity(units.len() + 9);
        if units.starts_with(&[b'\\' as u16, b'\\' as u16]) {
            out.extend([
                b'\\' as u16,
                b'\\' as u16,
                b'?' as u16,
                b'\\' as u16,
                b'U' as u16,
                b'N' as u16,
                b'C' as u16,
                b'\\' as u16,
            ]);
            out.extend_from_slice(&units[2..]);
        } else {
            out.extend([b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16]);
            out.extend_from_slice(&units);
        }
        out.push(0);
        out
    }

    /// Opens the folder at `path`, following it if it is a link: the root
    /// of a scan, named as given.
    ///
    /// # Errors
    ///
    /// If it can't be opened.
    pub fn open_root(path: &Path) -> io::Result<OwnedHandle> {
        let wide = encode_path_wide(path);
        // SAFETY: `wide` is a NUL-terminated path that outlives the call;
        // no security attributes or template are passed.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                LISTING,
                SHARED,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a handle just opened, owned by nothing else.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    /// Opens `name`, UTF-16 little-endian, inside the folder `parent`: a
    /// folder if `folder`, anything otherwise. A reparse point is opened
    /// itself, not what it leads to, unless `follow`.
    ///
    /// # Errors
    ///
    /// If it can't be opened, or isn't a folder when one is asked for.
    pub fn open_in(parent: BorrowedHandle<'_>, name: &[u8], folder: bool, follow: bool) -> io::Result<OwnedHandle> {
        let mut units: Vec<u16> = name.as_chunks::<2>().0.iter().map(|&u| u16::from_le_bytes(u)).collect();
        let bytes = u16::try_from(units.len() * 2).map_err(|_| io::Error::from(io::ErrorKind::InvalidFilename))?;
        let object = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: units.as_mut_ptr(),
        };
        let mut options = FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT;
        if folder {
            options |= FILE_DIRECTORY_FILE;
        }
        if !follow {
            options |= FILE_OPEN_REPARSE_POINT;
        }
        let access = if folder {
            LISTING
        } else {
            FILE_READ_ATTRIBUTES | SYNCHRONIZE
        };
        // Try case-sensitive first (handles Windows per-directory case sensitivity
        // cleanly), falling back to case-insensitive only on NAME_NOT_FOUND.
        for attr_flags in [0u32, OBJ_CASE_INSENSITIVE] {
            let attributes = OBJECT_ATTRIBUTES {
                Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
                RootDirectory: parent.as_raw_handle(),
                ObjectName: &raw const object,
                Attributes: attr_flags,
                SecurityDescriptor: std::ptr::null(),
                SecurityQualityOfService: std::ptr::null(),
            };
            let mut handle: HANDLE = std::ptr::null_mut();
            let mut status = IO_STATUS_BLOCK::default();
            // SAFETY: `object`, `units` and `attributes` outlive the call, and
            // `attributes` names the open `parent` as its root; `handle` and
            // `status` are written by the call alone; no allocation size or
            // extended attributes are passed.
            let r = unsafe {
                NtCreateFile(
                    &raw mut handle,
                    access,
                    &raw const attributes,
                    &raw mut status,
                    std::ptr::null(),
                    0,
                    SHARED,
                    FILE_OPEN,
                    options,
                    std::ptr::null(),
                    0,
                )
            };
            if r >= 0 {
                // SAFETY: a handle just opened, owned by nothing else.
                return Ok(unsafe { OwnedHandle::from_raw_handle(handle) });
            }
            if r != STATUS_OBJECT_NAME_NOT_FOUND || attr_flags == OBJ_CASE_INSENSITIVE {
                // SAFETY: only maps a status code to an error number.
                return Err(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(r) } as i32));
            }
        }
        unreachable!("loop returns on the second iteration")
    }

    /// The next of the open folder `dir`'s entries, read on from where the
    /// last call stopped into `buf`, which `u64`s keep aligned as the
    /// records need; none at the end. Downgrades `mode` automatically when
    /// the filesystem doesn't support `FileIdExtdDirectoryInfo` (e.g. FAT32,
    /// exFAT, older SMB).
    ///
    /// # Errors
    ///
    /// If the listing fails.
    pub fn read<'a>(
        dir: BorrowedHandle<'_>,
        buf: &'a mut [u64],
        mode: &mut super::ReadMode,
    ) -> io::Result<Option<super::Entries<'a>>> {
        let len = u32::try_from(size_of_val(buf)).unwrap_or(u32::MAX);
        loop {
            let class = match *mode {
                super::ReadMode::IdExtd => FileIdExtdDirectoryInfo,
                super::ReadMode::IdBoth => FileIdBothDirectoryInfo,
                super::ReadMode::Full => FileFullDirectoryInfo,
            };
            // SAFETY: `buf` is writable for `len` bytes, 8-byte aligned as the
            // directory-info structs need, and `dir` is open for the call.
            let ok = unsafe {
                GetFileInformationByHandleEx(dir.as_raw_handle(), class, buf.as_mut_ptr().cast(), len)
            };
            if ok != 0 {
                // SAFETY: `buf`'s memory, `len` bytes, is initialised, and any byte
                // is a valid `u8`; the view borrows `buf` as long as it lives.
                let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), len as usize) };
                return Ok(Some(super::entries_with(bytes, *mode)));
            }
            let e = io::Error::last_os_error();
            let raw = e.raw_os_error();
            if raw == Some(ERROR_NO_MORE_FILES as i32) || raw == Some(ERROR_FILE_NOT_FOUND as i32) {
                return Ok(None);
            }
            let unsupported = raw == Some(ERROR_INVALID_PARAMETER as i32) || raw == Some(ERROR_NOT_SUPPORTED as i32);
            if unsupported {
                match *mode {
                    super::ReadMode::IdExtd => {
                        *mode = super::ReadMode::IdBoth;
                        continue;
                    }
                    super::ReadMode::IdBoth => {
                        *mode = super::ReadMode::Full;
                        continue;
                    }
                    super::ReadMode::Full => return Err(e),
                }
            }
            return Err(e);
        }
    }

    /// What the open `file` says of itself.
    ///
    /// # Errors
    ///
    /// If it can't be asked.
    pub fn own(file: BorrowedHandle<'_>) -> io::Result<Own> {
        let mut by_handle = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `by_handle` is the struct the call fills, and `file` is
        // open for the call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut by_handle) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut standard = FILE_STANDARD_INFO::default();
        // SAFETY: `standard` is the struct this class fills, its size given.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileStandardInfo,
                (&raw mut standard).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut id_info = FILE_ID_INFO::default();
        // SAFETY: `id_info` is filled by `FileIdInfo` when supported (NTFS/ReFS).
        let has_id = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&raw mut id_info).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        } != 0;
        let (volume, file_id) = if has_id {
            (
                id_info.VolumeSerialNumber,
                u128::from_le_bytes(id_info.FileId.Identifier),
            )
        } else {
            (
                u64::from(by_handle.dwVolumeSerialNumber),
                (u128::from(by_handle.nFileIndexHigh) << 32) | u128::from(by_handle.nFileIndexLow),
            )
        };
        let written = by_handle.ftLastWriteTime;
        let ticks = (i64::from(written.dwHighDateTime) << 32) | i64::from(written.dwLowDateTime);
        Ok(Own {
            attributes: by_handle.dwFileAttributes,
            size: u64::try_from(standard.EndOfFile).unwrap_or(0),
            allocated: u64::try_from(standard.AllocationSize).unwrap_or(0),
            links: standard.NumberOfLinks,
            modified: super::unix_seconds(ticks),
            volume,
            file_id,
        })
    }

    /// True when the open `file` is on a network share: only a remote
    /// file system answers for its protocol.
    pub fn remote(file: BorrowedHandle<'_>) -> bool {
        let mut info = FILE_REMOTE_PROTOCOL_INFO::default();
        // SAFETY: `info` is the struct this class fills, its size given.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileRemoteProtocolInfo,
                (&raw mut info).cast(),
                size_of::<FILE_REMOTE_PROTOCOL_INFO>() as u32,
            )
        };
        ok != 0
    }

    // The buffer the kernel fills is read as directory-info records, which
    // need 8-byte alignment: `read` takes `u64`s for it.
    const _: () = {
        assert!(align_of::<FILE_ID_EXTD_DIR_INFO>() <= align_of::<u64>());
        assert!(align_of::<FILE_ID_BOTH_DIR_INFO>() <= align_of::<u64>());
        assert!(align_of::<FILE_FULL_DIR_INFO>() <= align_of::<u64>());
    };
}

#[cfg(test)]
mod tests;
