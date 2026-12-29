//! Safe filesystem helpers shared across workspace crates: atomic writes,
//! symlink-refusing opens, unique sibling creation, and home/hash helpers.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Creates `path`'s parent directory, if it has one. A bare name's parent
/// is the empty path, for which `fs::create_dir_all` does nothing and
/// returns `Ok`.
///
/// # Errors
///
/// If the parent directory cannot be created.
pub fn ensure_parent_dir(path: &Path) -> io::Result<()> {
    path.parent().map_or(Ok(()), fs::create_dir_all)
}

/// Writes `path` whole or not at all through `write`: a random mode-0600
/// temporary file in the same directory (`O_EXCL`), flushed, synced with
/// `sync_all`, then atomically renamed over `path`.
///
/// If `path` is a symlink, the symlink itself is replaced and its target is
/// never touched. Returns the bytes written.
///
/// # Errors
///
/// If creating, writing, syncing, or renaming fails.
pub fn write_atomic(path: &Path, write: impl FnOnce(&mut BufWriter<&File>) -> io::Result<()>) -> io::Result<u64> {
    ensure_parent_dir(path)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let tmp = tempfile::Builder::new().prefix(UNFINISHED).tempfile_in(parent)?;
    let mut out = BufWriter::new(tmp.as_file());
    write(&mut out)?;
    out.flush()?;
    drop(out);
    tmp.as_file().sync_all()?;
    let bytes = tmp.as_file().metadata()?.len();
    // Windows refuses to rename over a file another writer is replacing at
    // that moment, saying access is denied; a moment later it can.
    let mut tmp = tmp;
    let mut tries = 0u32;
    loop {
        match tmp.persist(path) {
            Ok(_) => return Ok(bytes),
            Err(e) if cfg!(windows) && e.error.kind() == io::ErrorKind::PermissionDenied && tries < 20 => {
                tmp = e.file;
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(5 << tries.min(4)));
            }
            Err(e) => return Err(e.error),
        }
    }
}

/// What [`write_atomic`] names a file until it is whole.
pub const UNFINISHED: &str = ".tss-tmp-";

/// A write untouched for this long was cut off: none under way waits so.
const CUT_OFF_AFTER: std::time::Duration = std::time::Duration::from_secs(3_600);

/// Removes from folder `dir` the files `torn` says by name are parts of
/// writes, once they have been left alone for an hour: a crash, or a
/// process ended part way, cut them off, and nothing else removes them.
/// How many bytes they held. One that can't be removed keeps none of the
/// others, and one gone meanwhile, as another tss removes them too, is gone.
///
/// # Errors
///
/// If `dir` can't be read, or some of them couldn't be removed: the first
/// one's reason.
pub fn remove_cut_off(dir: &Path, torn: impl Fn(&str) -> bool) -> io::Result<u64> {
    let (mut removed, mut failed) = (0, None);
    for e in fs::read_dir(dir)?.filter_map(Result::ok) {
        if !torn(&e.file_name().to_string_lossy()) {
            continue;
        }
        let Ok(meta) = e.metadata() else {
            continue;
        };
        let left_alone = meta
            .modified()
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > CUT_OFF_AFTER));
        if !meta.is_file() || !left_alone {
            continue;
        }
        match fs::remove_file(e.path()) {
            Ok(()) => removed += meta.len(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => failed = failed.or(Some(e)),
        }
    }
    failed.map_or(Ok(removed), Err)
}

/// Sets the time `path`, a file or a folder, was last modified. Windows
/// changes it only through a handle opened to write attributes, and opens
/// a folder only with `FILE_FLAG_BACKUP_SEMANTICS`; elsewhere reading is
/// enough.
///
/// # Errors
///
/// If `path` can't be opened or its time can't be set.
pub fn set_modified(path: &Path, at: std::time::SystemTime) -> io::Result<()> {
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES};
        options
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    #[cfg(not(windows))]
    options.read(true);
    options.open(path)?.set_modified(at)
}

/// Whether this process may write in `path`, as the system decides it for
/// its real user: `access(W_OK)`.
#[cfg(unix)]
pub fn may_write(path: &Path) -> bool {
    rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok()
}

/// Whether the file at `path` is a program this process may run. Windows
/// tells by a file's name alone, which is left to whoever asks.
pub fn may_run(path: &Path) -> bool {
    #[cfg(unix)]
    let allowed = rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok();
    #[cfg(not(unix))]
    let allowed = true;
    allowed && path.is_file()
}

/// A folder's mode before [`open_up`] changed it, to put back with
/// [`close_up`].
#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
pub struct WasMode(rustix::fs::Mode);

/// Lets this process's user, owning the open folder `dir`, write and search
/// in it, where its mode doesn't: what is in it can then be deleted, as a
/// downloaded site's or a module cache's read-only folders keep it. Changed
/// through the handle, never a path, so no link put in its place can turn
/// it onto another. The mode it had, if it was changed; none if it needn't
/// be, the folder is another user's, or they may not read it: what it holds
/// was never seen, and it couldn't be listed to be emptied.
///
/// # Errors
///
/// If its mode can't be read or set.
#[cfg(unix)]
pub fn open_up(dir: impl std::os::fd::AsFd) -> io::Result<Option<WasMode>> {
    use rustix::fs::Mode;
    let st = rustix::fs::fstat(&dir)?;
    let was = Mode::from_raw_mode(st.st_mode);
    let wanted = was | Mode::WUSR | Mode::XUSR;
    if wanted == was || !was.contains(Mode::RUSR) || st.st_uid != rustix::process::geteuid().as_raw() {
        return Ok(None);
    }
    set_mode(&dir, wanted)?;
    Ok(Some(WasMode(was)))
}

/// Puts back the mode the open folder `dir` had before [`open_up`].
///
/// # Errors
///
/// If it can't be set.
#[cfg(unix)]
pub fn close_up(dir: impl std::os::fd::AsFd, was: WasMode) -> io::Result<()> {
    Ok(set_mode(dir, was.0)?)
}

/// Sets the mode of the open folder `dir`. Linux doesn't by a handle opened
/// only to name it (`O_PATH`), as `cap-std` opens folders there: it does by
/// that handle's entry in `/proc`, which leads to the very folder open.
#[cfg(unix)]
fn set_mode(dir: impl std::os::fd::AsFd, mode: rustix::fs::Mode) -> rustix::io::Result<()> {
    let set = rustix::fs::fchmod(&dir, mode);
    #[cfg(target_os = "linux")]
    if set == Err(rustix::io::Errno::BADF) {
        use std::os::fd::AsRawFd;
        let entry = format!("/proc/self/fd/{}", dir.as_fd().as_raw_fd());
        return rustix::fs::chmod(entry, mode);
    }
    set
}

/// Opens `path` for appending, and reading what it holds, creating it with
/// mode 0600 on Unix and refusing symlinks (`O_NOFOLLOW`) so a pre-planted
/// link cannot redirect writes.
///
/// # Errors
///
/// If the parent directory cannot be created, `path` is a symlink, or the file
/// cannot be opened.
pub fn open_append_nofollow(path: &Path) -> io::Result<File> {
    ensure_parent_dir(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        if let Ok(meta) = fs::symlink_metadata(path)
            && meta.file_type().is_symlink()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to follow symbolic link",
            ));
        }
        OpenOptions::new().create(true).read(true).append(true).open(path)
    }
}

/// Opens an existing file for reading, refusing symbolic links (`O_NOFOLLOW`).
///
/// # Errors
///
/// If `path` is a symlink or cannot be opened.
pub fn open_read_nofollow(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(path)
    }
    #[cfg(not(unix))]
    {
        if fs::symlink_metadata(path)?.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to follow symbolic link",
            ));
        }
        File::open(path)
    }
}

/// Opens an existing file for reading without following symlinks and without
/// blocking on FIFOs or special devices (`O_NOFOLLOW | O_NONBLOCK` on Unix).
///
/// # Errors
///
/// If `path` is a symlink or cannot be opened.
pub fn open_read_nofollow_nonblock(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        open_read_nofollow(path)
    }
}

/// Opens an existing file for reading and writing without following symlinks
/// (`O_RDWR | O_NOFOLLOW` on Unix). Required for non-root Linux `FIDEDUPERANGE`.
///
/// # Errors
///
/// If `path` is a symlink or cannot be opened read-write.
pub fn open_read_write_nofollow(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        if fs::symlink_metadata(path)?.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to follow symbolic link",
            ));
        }
        OpenOptions::new().read(true).write(true).open(path)
    }
}

/// Creates a brand-new private file (`O_CREAT | O_EXCL`, mode 0600 on Unix),
/// failing if `path` already exists or is a symlink.
///
/// # Errors
///
/// If the parent cannot be created, `path` already exists, or creation fails.
pub fn create_new_private(path: &Path) -> io::Result<File> {
    ensure_parent_dir(path)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Swaps the files at `a` and `b` in one step: whoever opens either path
/// finds one file or the other, never none. False, with nothing changed,
/// where the disk can't, as HFS+ can't.
///
/// # Errors
///
/// If either is gone, or may not be renamed.
pub fn swap(a: &Path, b: &Path) -> io::Result<bool> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        match renameat_with(CWD, a, CWD, b, RenameFlags::EXCHANGE).map_err(io::Error::from) {
            Ok(()) => Ok(true),
            // Linux's file systems say `EINVAL` to a flag they don't know.
            Err(e) if crate::errno::unsupported(&e) || e.kind() == io::ErrorKind::InvalidInput => Ok(false),
            Err(e) => Err(e),
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (a, b);
        Ok(false)
    }
}

/// Moves `from` to `to` on the same disk, failing if anything is at `to`:
/// in one step, so nothing another program puts there meanwhile is lost.
/// Where the disk can't move so, `to` is looked at first.
///
/// # Errors
///
/// [`io::ErrorKind::AlreadyExists`] if something is at `to`; anything else
/// if it can't be moved.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::moving::without_replacing(from, to)
    }
    #[cfg(not(windows))]
    {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use rustix::fs::{CWD, RenameFlags, renameat_with};
            match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(io::Error::from) {
                // Linux's file systems say `EINVAL` to a flag they don't know.
                Err(e) if crate::errno::unsupported(&e) || e.kind() == io::ErrorKind::InvalidInput => {}
                done => return done,
            }
        }
        if fs::symlink_metadata(to).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        fs::rename(from, to)
    }
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

/// Creates a new sibling entry beside `path` using `make`, choosing a bounded,
/// unique name (`<= 255` bytes) and retrying on `AlreadyExists`.
///
/// Intended for operations such as `hard_link` and `reflink` that require a
/// non-existent destination path (where `NamedTempFile` cannot pre-create it).
/// Because `AlreadyExists` is retried and never returned alongside a path,
/// callers know that an `Ok((temp, _))` return always created `temp` itself.
///
/// # Errors
///
/// The first error from `make` other than `AlreadyExists`, or `AlreadyExists`
/// after exhausting retries.
pub fn create_beside_unique<T>(path: &Path, mut make: impl FnMut(&Path) -> io::Result<T>) -> io::Result<(PathBuf, T)> {
    let mut last_err = None;
    for _ in 0..64 {
        let candidate = name_beside_unique(path);
        match make(&candidate) {
            Ok(val) => return Ok((candidate, val)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last_err = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::from(io::ErrorKind::AlreadyExists)))
}

/// A hidden name beside `path`, its own name with this process's id and a
/// number no other call gives: for a file made in its place and renamed
/// over it. Nothing is made; whoever makes it must refuse a name taken.
pub fn name_beside_unique(path: &Path) -> PathBuf {
    let pid = std::process::id();
    let base = path.file_name().map_or_else(|| OsString::from("item"), OsString::from);
    // Keep the filename well below NAME_MAX (255 bytes) even with our suffix.
    let prefix = truncate_prefix(&base, 180);
    let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let nonce = mix(seq ^ (u64::from(pid) << 32) ^ crate::time::unix_now() as u64);
    let mut name = OsString::from(".");
    name.push(&prefix);
    name.push(format!(".tss-{pid}-{nonce:08x}"));
    path.with_file_name(name)
}

fn truncate_prefix(name: &OsString, max_bytes: usize) -> OsString {
    if name.len() <= max_bytes {
        return name.clone();
    }
    let lossy = name.to_string_lossy();
    let mut end = 0;
    for (idx, ch) in lossy.char_indices() {
        if idx + ch.len_utf8() > max_bytes {
            break;
        }
        end = idx + ch.len_utf8();
    }
    OsString::from(&lossy[..end])
}

fn mix(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Expands a leading `~` component using `home`, if provided.
pub fn expand_home(path: &Path, home: Option<&Path>) -> PathBuf {
    match (path.strip_prefix("~"), home) {
        (Ok(rest), Some(home)) if rest.as_os_str().is_empty() => home.to_owned(),
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_owned(),
    }
}

/// Initial FNV-1a 64-bit offset basis.
pub const FNV1A64_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// Updates an in-progress 64-bit FNV-1a hash with `bytes`.
pub fn fnv1a64_update(hash: u64, bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(hash, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// 64-bit FNV-1a hash: stable across runs and platforms.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    fnv1a64_update(FNV1A64_OFFSET, bytes)
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Arc;

    use super::*;

    /// Files `names` in `dir`, last written two hours ago.
    fn left_alone(dir: &Path, names: &[&str]) {
        let then = std::time::SystemTime::now() - 2 * CUT_OFF_AFTER;
        for name in names {
            fs::write(dir.join(name), b"torn").expect("a file");
            set_modified(&dir.join(name), then).expect("its time");
        }
    }

    #[test]
    fn what_writes_cut_off_left_is_all_removed_though_another_tss_removes_some_of_it_first() {
        // Arrange: three torn files, and one that isn't; the first come to
        // is removed by another tss once it was listed.
        let dir = tempfile::tempdir().expect("tempdir");
        left_alone(dir.path(), &["a.torn", "b.torn", "c.torn", "kept"]);
        let first = std::cell::Cell::new(true);
        let torn = |name: &str| {
            let torn = name.ends_with(".torn");
            if torn && first.replace(false) {
                fs::remove_file(dir.path().join(name)).expect("the other tss removes it");
            }
            torn
        };

        // Act
        let removed = remove_cut_off(dir.path(), torn);

        // Assert
        assert_eq!(removed.expect("nothing went wrong"), 8);
        let left: Vec<_> = fs::read_dir(dir.path())
            .expect("the folder")
            .map(|e| e.expect("an entry").file_name())
            .collect();
        assert_eq!(left, ["kept"]);
    }

    #[cfg(windows)]
    #[test]
    fn a_torn_file_that_cant_be_removed_is_told_of_and_keeps_none_of_the_others() {
        use std::os::windows::fs::OpenOptionsExt;

        // Arrange: of three, the first and the last held open, nobody else
        // let near them.
        let dir = tempfile::tempdir().expect("tempdir");
        left_alone(dir.path(), &["a.torn", "b.torn", "c.torn"]);
        let hold = |name: &str| {
            OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(dir.path().join(name))
                .expect("held")
        };
        let held = [hold("a.torn"), hold("c.torn")];

        // Act
        let removed = remove_cut_off(dir.path(), |name| name.ends_with(".torn"));

        // Assert
        assert!(removed.is_err(), "{removed:?}");
        drop(held);
        let there = ["a.torn", "b.torn", "c.torn"].map(|n| dir.path().join(n).exists());
        assert_eq!(there, [true, false, true]);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_may_be_run_only_if_it_is_a_file_marked_so() {
        use std::os::unix::fs::PermissionsExt;

        // Arrange: a file marked as a program, one not, and a folder.
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, mode) in [("program", 0o755), ("text", 0o644)] {
            fs::write(dir.path().join(name), b"#!/bin/sh\n").expect("a file");
            fs::set_permissions(dir.path().join(name), fs::Permissions::from_mode(mode)).expect("its mode");
        }
        fs::create_dir(dir.path().join("folder")).expect("a folder");

        // Act
        let may = ["program", "text", "folder", "nothing"].map(|n| may_run(&dir.path().join(n)));

        // Assert
        assert_eq!(may, [true, false, false, false]);
    }

    #[test]
    fn ensure_parent_dir_handles_bare_filename() {
        // Arrange
        let bare = Path::new("bare.json");

        // Act & Assert
        ensure_parent_dir(bare).expect("bare filename has no parent to create");
    }

    #[test]
    fn write_atomic_replaces_symlink_without_touching_its_target() {
        // Arrange
        let dir = tempfile::tempdir().expect("tempdir");
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, b"precious").expect("victim");
        let target = dir.path().join("config.json");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&victim, &target).expect("symlink");

        // Act
        write_atomic(&target, |w| w.write_all(b"new data")).expect("write_atomic");

        // Assert
        assert_eq!(fs::read(&victim).expect("victim"), b"precious");
        assert_eq!(fs::read(&target).expect("target"), b"new data");
        assert!(!fs::symlink_metadata(&target).expect("meta").file_type().is_symlink());
    }

    #[test]
    #[cfg(unix)]
    fn open_append_nofollow_refuses_symlinks_and_uses_0600() {
        use std::os::unix::fs::PermissionsExt;

        // Arrange
        let dir = tempfile::tempdir().expect("tempdir");
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, b"untouched").expect("victim");
        let link = dir.path().join("journal.jsonl");
        std::os::unix::fs::symlink(&victim, &link).expect("symlink");
        let fresh = dir.path().join("fresh.log");

        // Act
        let refused = open_append_nofollow(&link);
        let ok = open_append_nofollow(&fresh).expect("fresh log");

        // Assert
        assert!(refused.is_err(), "symlink must be refused");
        assert_eq!(fs::read(&victim).expect("victim"), b"untouched");
        let mode = ok.metadata().expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn write_atomic_survives_concurrent_writers() {
        // Arrange
        let dir = tempfile::tempdir().expect("tempdir");
        let path = Arc::new(dir.path().join("shared.bin"));

        // Act
        let handles: Vec<_> = (0..8)
            .map(|t| {
                let path = Arc::clone(&path);
                std::thread::spawn(move || {
                    let payload = vec![b'a' + t as u8; 4096];
                    for _ in 0..10 {
                        write_atomic(&path, |w| w.write_all(&payload)).expect("concurrent write");
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("writer");
        }

        // Assert: file holds one whole writer's payload, never interleaved.
        let bytes = fs::read(&*path).expect("read");
        assert_eq!(bytes.len(), 4096);
        assert!(bytes.iter().all(|&b| b == bytes[0]));
    }

    #[test]
    fn create_beside_unique_retries_existing_and_bounds_length() {
        // Arrange
        let dir = tempfile::tempdir().expect("tempdir");
        let long_name = "x".repeat(250);
        let target = dir.path().join(long_name);

        // Act
        let (created, ()) = create_beside_unique(&target, |p| {
            OpenOptions::new().write(true).create_new(true).open(p).map(drop)
        })
        .expect("created");

        // Assert
        let len = created.file_name().expect("file_name").len();
        assert!(len <= 255, "filename length {len} exceeds 255");
        assert!(created.exists());
    }

    #[test]
    fn a_file_moved_where_there_must_be_none_never_takes_the_place_of_one_and_of_many_at_once_none_is_lost() {
        // Arrange: a file, and something of each kind already where it goes.
        let dir = tempfile::tempdir().expect("tempdir");
        let at = |n: &str| dir.path().join(n);
        fs::write(at("from"), b"moved").expect("a file");
        fs::write(at("file"), b"there first").expect("a file");
        fs::create_dir(at("folder")).expect("a folder");

        // Act and assert
        for taken in ["file", "folder"] {
            let e = rename_new(&at("from"), &at(taken)).expect_err("taken");
            assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{taken}");
        }
        assert_eq!(fs::read(at("file")).expect("there"), b"there first");
        rename_new(&at("from"), &at("free")).expect("moved");
        assert_eq!(fs::read(at("free")).expect("there"), b"moved");
        assert!(!at("from").exists());

        for round in 0..50 {
            // Arrange: four files to go to one place at once.
            let to = at(&format!("to{round}"));
            let from: Vec<PathBuf> = (0..4).map(|i| at(&format!("{round}-{i}"))).collect();
            for f in &from {
                fs::write(f, b"one of four").expect("a file");
            }
            let start = std::sync::Barrier::new(from.len());

            // Act
            let moved = std::thread::scope(|scope| {
                let movers: Vec<_> = from
                    .iter()
                    .map(|f| {
                        scope.spawn(|| {
                            start.wait();
                            rename_new(f, &to).is_ok()
                        })
                    })
                    .collect();
                movers
                    .into_iter()
                    .filter_map(|m| m.join().ok())
                    .filter(|&ok| ok)
                    .count()
            });

            // Assert: one is there, and the three others where they were.
            let left = from.iter().filter(|f| f.exists()).count();
            assert_eq!((moved, left, to.exists()), (1, 3, true), "round {round}");
        }
    }
}
