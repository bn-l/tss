//! Writing a generated tree to disk, and keeping the fixture folder.
//!
//! During development tss and every other disk tool read only `fixtures/`
//! (plan, section 2.2). `cargo xtask fixture` and `cargo xtask gen` fill it
//! from `tss-fakefs` and mark it with [`MARKER`], which the scripts check before
//! running anything.
//!
//! On Windows a tree is written for benchmarks, simply: NTFS has holes only
//! in files marked sparse one by one, so files are written without their
//! length, and the folders the tree makes unreadable stay readable. The
//! number of entries, which is what a scan's work depends on, is the same.

use std::fs::{self, File};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use eyre::{Result, WrapErr, ensure};
use tss_fakefs::listing::{self, Line};
use tss_fakefs::{EntryId, Kind, Shape, Storage, Tree};

/// The file at the root of `fixtures/` that marks it as the fixture folder.
pub const MARKER: &str = ".tss-fixture";

/// What a written file holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Data {
    /// Its non-zero bytes, then a hole: for the fixture, whose contents the
    /// Duplicates tab reads.
    Bytes,
    /// Only its length, all of it a hole: for benchmark trees, which only
    /// scanning reads, so millions of files take almost no disk.
    Holes,
}

/// What writing a tree did besides what it was asked.
#[derive(Debug, Default)]
pub struct Written {
    pub entries: usize,
    /// Clones the file system couldn't make, written as plain copies.
    pub clones_copied: usize,
    /// Download origins the file system couldn't store.
    pub origins_dropped: usize,
}

/// The fixture folder: `fixtures/` in the repo.
pub fn folder() -> PathBuf {
    crate::repo_root().join("fixtures")
}

/// Writes the tree `shape` describes into `fixtures/<name>`, replacing any
/// there before, and checks it against the tree it came from.
pub fn make(name: &str, shape: &Shape, data: Data) -> Result<(PathBuf, Written)> {
    replace(name, |partial| {
        let tree = tss_fakefs::generate(shape);
        let written = write(&tree, partial, data)?;
        let want = listing::expected(&tree);
        // A tree of millions of entries is large; it isn't needed past here.
        drop(tree);
        check_listing(&want, partial)?;
        Ok(written)
    })
}

/// Fills `fixtures/<name>` with `fill`, which writes into the folder it's
/// given, one that doesn't exist yet. The tree is written beside the old one
/// and swapped in only once `fill` succeeds.
pub fn replace<T>(name: &str, fill: impl FnOnce(&Path) -> Result<T>) -> Result<(PathBuf, T)> {
    let fixtures = folder();
    fs::create_dir_all(&fixtures).wrap_err_with(|| format!("making {}", fixtures.display()))?;
    fs::write(
        fixtures.join(MARKER),
        "Generated trees from `cargo xtask fixture` and `cargo xtask gen`. During\n\
         development, tss and other disk tools read only folders inside this one.\n",
    )
    .wrap_err("writing the fixture marker")?;
    let target = fixtures.join(name);
    let partial = target.with_file_name(format!(
        ".{}.partial",
        target.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
    ));
    if partial.exists() {
        remove(&partial)?;
    }
    let filled = fill(&partial)?;
    if target.exists() {
        remove(&target)?;
    }
    fs::rename(&partial, &target).wrap_err_with(|| format!("moving the new fixture to {}", target.display()))?;
    Ok((target, filled))
}

/// Writes `tree` into `dir`, which must not exist yet.
///
/// A file claiming gigabytes uses one block at most, as `data` says. Clones
/// are made with the file system's clone call, and written as copies where
/// it has none.
pub fn write(tree: &Tree, dir: &Path, data: Data) -> Result<Written> {
    fs::create_dir(dir).wrap_err_with(|| format!("making {}", dir.display()))?;
    let at = |id: EntryId| dir.join(native(&tree.path(id)));
    let mut written = Written::default();
    for id in tree.ids().skip(1) {
        let path = at(id);
        write_entry(tree, id, &path, &at, data, &mut written)
            .wrap_err_with(|| format!("writing {}", path.display()))?;
        written.entries += 1;
    }
    // A folder's time changes as entries go into it, so folders get theirs
    // last, the deepest first; then the unreadable ones are locked.
    let dirs: Vec<EntryId> = tree
        .ids()
        .skip(1)
        .filter(|&id| matches!(tree.entry(id).kind, Kind::Dir(_)))
        .collect();
    for &id in dirs.iter().rev() {
        let path = at(id);
        set_mtime(&open_dir(&path)?, tree.entry(id).mtime).wrap_err_with(|| format!("dating {}", path.display()))?;
    }
    #[cfg(unix)]
    for &id in dirs.iter().rev() {
        if matches!(&tree.entry(id).kind, Kind::Dir(d) if d.unreadable) {
            fs::set_permissions(at(id), fs::Permissions::from_mode(0o000))?;
        }
    }
    Ok(written)
}

fn write_entry(
    tree: &Tree,
    id: EntryId,
    path: &Path,
    at: &dyn Fn(EntryId) -> PathBuf,
    data: Data,
    written: &mut Written,
) -> io::Result<()> {
    let entry = tree.entry(id);
    match &entry.kind {
        Kind::Dir(_) => fs::create_dir(path),
        Kind::File(f) => {
            let cloned = match f.storage {
                Storage::CloneOf(original) => {
                    let cloned = clone(&at(original), path);
                    written.clones_copied += usize::from(!cloned);
                    cloned
                }
                _ => false,
            };
            write_file(path, f, cloned, data, entry.mtime)?;
            if let Some(url) = &f.origin
                && !set_origin(path, url)?
            {
                written.origins_dropped += 1;
            }
            Ok(())
        }
        Kind::HardLink(to) => fs::hard_link(at(*to), path),
        Kind::Symlink(target) => symlink(&native(target), path),
    }
}

/// A path of the generated tree, `/` between its names, as a path here: its
/// bytes on Unix; on Windows, where the generator made only valid Unicode
/// names, as text with Windows's separator.
#[cfg(unix)]
fn native(bytes: &[u8]) -> PathBuf {
    PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes))
}

#[cfg(windows)]
fn native(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).replace('/', "\\"))
}

/// Makes `path` a clone of `original`; false where the file system has no
/// clones, as on NTFS.
#[cfg(unix)]
fn clone(original: &Path, path: &Path) -> bool {
    reflink_copy::reflink(original, path).is_ok()
}

#[cfg(windows)]
fn clone(_original: &Path, _path: &Path) -> bool {
    false
}

#[cfg(unix)]
fn symlink(target: &Path, path: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}

/// Windows has links to files and links to folders: a link to a folder is
/// made as one when its folder is already written, else as a link to a file.
#[cfg(windows)]
fn symlink(target: &Path, path: &Path) -> io::Result<()> {
    if path.parent().is_some_and(|p| p.join(target).is_dir()) {
        std::os::windows::fs::symlink_dir(target, path)
    } else {
        std::os::windows::fs::symlink_file(target, path)
    }
}

/// A folder, opened so its time can be set.
#[cfg(unix)]
fn open_dir(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// A folder, opened so its time can be set: Windows opens a folder only
/// with FILE_FLAG_BACKUP_SEMANTICS.
#[cfg(windows)]
fn open_dir(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    File::options().write(true).custom_flags(0x0200_0000).open(path)
}

/// Writes a file as `data` says and leaves the rest a hole. A clone already
/// holds its bytes, so only its time is set.
fn write_file(path: &Path, f: &tss_fakefs::File, cloned: bool, data: Data, mtime: i64) -> io::Result<()> {
    if !cloned {
        let mut file = File::create_new(path)?;
        if data == Data::Bytes {
            file.write_all(&f.content.leading(f.size))?;
        }
    }
    // Extended through a second open: APFS fills a gap of up to 16 MiB with
    // real zeros when a file grows while it still holds unsynced writes from
    // the same open, and leaves it a hole after the file has been closed.
    let file = File::options().write(true).open(path)?;
    if !cloned && cfg!(unix) {
        file.set_len(f.size)?;
    }
    set_mtime(&file, mtime)
}

fn set_mtime(file: &File, mtime: i64) -> io::Result<()> {
    let secs = u64::try_from(mtime).map_err(|_| io::Error::other("a time before 1970"))?;
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
}

/// Stores where a file was downloaded from, as the OS does for downloads.
/// Returns false where the file system keeps no such attributes.
#[cfg(unix)]
fn set_origin(path: &Path, url: &str) -> io::Result<bool> {
    #[cfg(target_os = "macos")]
    let (name, value) = {
        let mut value = Vec::new();
        plist::to_writer_binary(&mut value, &[url]).map_err(io::Error::other)?;
        ("com.apple.metadata:kMDItemWhereFroms", value)
    };
    #[cfg(not(target_os = "macos"))]
    let (name, value) = ("user.xdg.origin.url", url.as_bytes().to_vec());
    match xattr::set(path, name, &value) {
        Ok(()) => Ok(true),
        Err(e)
            if e.raw_os_error()
                .is_some_and(|code| code == libc::ENOTSUP || code == libc::EOPNOTSUPP) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

#[cfg(windows)]
fn set_origin(_path: &Path, _url: &str) -> io::Result<bool> {
    Ok(false)
}

/// Checks the tree on disk in `dir` against `tree`, entry by entry.
pub fn check(tree: &Tree, dir: &Path) -> Result<()> {
    check_listing(&listing::expected(tree), dir)
}

/// Checks the tree on disk in `dir` against the listing it should have.
#[cfg(unix)]
fn check_listing(want: &[Line], dir: &Path) -> Result<()> {
    let got = crate::disk::list(dir).wrap_err_with(|| format!("listing {}", dir.display()))?;
    if want == got {
        return Ok(());
    }
    use std::collections::BTreeSet;
    let (want_set, got_set): (BTreeSet<&Line>, BTreeSet<&Line>) = (want.iter().collect(), got.iter().collect());
    let show = |lines: std::collections::btree_set::Difference<'_, &Line>| {
        lines.take(10).map(|l| format!("\n  {l}")).collect::<String>()
    };
    eyre::bail!(
        "{} doesn't match the generated tree ({} entries generated, {} on disk).\nMissing or different:{}\nNot expected:{}",
        dir.display(),
        want.len(),
        got.len(),
        show(want_set.difference(&got_set)),
        show(got_set.difference(&want_set))
    )
}

/// On Windows the tree is written without its lengths, and nothing lists
/// it here, so there is nothing to check it against.
#[cfg(windows)]
fn check_listing(_want: &[Line], _dir: &Path) -> Result<()> {
    Ok(())
}

/// Deletes a fixture, first unlocking any folder written unreadable. Refuses
/// anything that isn't inside the marked fixture folder.
pub fn remove(dir: &Path) -> Result<()> {
    let fixtures = folder();
    let inside = dir.canonicalize().ok().zip(fixtures.canonicalize().ok());
    ensure!(
        dir.file_name().is_some() && inside.as_ref().is_some_and(|(d, f)| d.starts_with(f) && d != f),
        "refusing to delete {}: it isn't inside {}",
        dir.display(),
        fixtures.display()
    );
    ensure!(
        fixtures.join(MARKER).is_file(),
        "refusing to delete anything: {} has no {MARKER}",
        fixtures.display()
    );
    remove_written(dir)
}

/// Deletes a tree [`write`] made, unlocking its unreadable folders first.
pub fn remove_written(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    unlock(dir).wrap_err_with(|| format!("unlocking {}", dir.display()))?;
    fs::remove_dir_all(dir).wrap_err_with(|| format!("deleting {}", dir.display()))
}

#[cfg(unix)]
fn unlock(dir: &Path) -> io::Result<()> {
    if fs::symlink_metadata(dir)?.permissions().mode() & 0o777 == 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755))?;
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            unlock(&entry.path())?;
        }
    }
    Ok(())
}
