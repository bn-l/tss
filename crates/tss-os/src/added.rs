//! When an item was put in the folder it is in: created there, or moved
//! there from another folder. Finder shows it as Date Added. macOS alone
//! keeps it (`ATTR_CMN_ADDEDTIME`, `getattrlist(2)`); Linux and Windows
//! keep when a file was created, which a move leaves as it was.
//!
//! Every date is in nanoseconds since 1970: a download unpacked puts many
//! items in a folder within one second.

#![forbid(unsafe_code)]

use std::io;
use std::path::Path;

/// Whether this OS keeps them. Where it doesn't, nothing here has a date.
pub const KEPT: bool = cfg!(target_os = "macos");

/// When the item at `path` was put in its folder, a symlink not followed;
/// none if its disk doesn't say.
///
/// # Errors
///
/// If the item can't be asked about, as when it is gone.
#[cfg(target_os = "macos")]
pub fn of(path: &Path) -> io::Result<Option<i64>> {
    Ok(crate::bulk::added(path)?.and_then(nanos))
}

/// The same: no other OS says.
///
/// # Errors
///
/// Never.
#[cfg(not(target_os = "macos"))]
pub fn of(_: &Path) -> io::Result<Option<i64>> {
    Ok(None)
}

/// Gives `each` the name of every item of folder `dir`, and when it was put
/// there: only those whose disk says.
///
/// # Errors
///
/// If `dir` isn't a folder that can be read.
#[cfg(target_os = "macos")]
pub fn in_folder(dir: &Path, mut each: impl FnMut(&[u8], i64)) -> io::Result<()> {
    crate::bulk::added_in(dir, |name, at| {
        if let Some(at) = nanos(at) {
            each(name, at);
        }
    })
}

/// The same: no other OS says.
///
/// # Errors
///
/// Never.
#[cfg(not(target_os = "macos"))]
pub fn in_folder(_: &Path, _: impl FnMut(&[u8], i64)) -> io::Result<()> {
    Ok(())
}

/// `secs` and `ns` as one number; none for 1970 itself, which is how a disk
/// that has never noted the date says so.
#[cfg(target_os = "macos")]
fn nanos((secs, ns): (i64, i64)) -> Option<i64> {
    let at = secs.saturating_mul(1_000_000_000).saturating_add(ns);
    (at != 0).then_some(at)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::collections::HashMap;
    use std::os::unix::ffi::OsStrExt;
    use std::time::{Duration, SystemTime};

    use super::*;

    /// Every date in `dir`, by name.
    fn dates(dir: &Path) -> HashMap<Vec<u8>, i64> {
        let mut out = HashMap::new();
        in_folder(dir, |name, at| {
            out.insert(name.to_vec(), at);
        })
        .expect("the folder reads");
        out
    }

    #[test]
    fn an_items_date_is_when_it_came_into_its_folder_whatever_its_own_age_and_only_a_move_changes_it() {
        // Arrange: a file made in another folder and dated ten years back,
        // and one made here.
        let tmp = tempfile::tempdir().expect("a temporary folder");
        let (from, here) = (tmp.path().join("from"), tmp.path().join("here"));
        for d in [&from, &here] {
            std::fs::create_dir(d).expect("a folder");
        }
        let old = SystemTime::now() - Duration::from_secs(10 * 365 * 86_400);
        std::fs::write(from.join("old.txt"), b"old").expect("a file");
        crate::fs::set_modified(&from.join("old.txt"), old).expect("set back");
        std::fs::write(here.join("new.txt"), b"new").expect("a file");
        let before = dates(&here);

        // Act: the old one moved in; the one here written to.
        std::fs::rename(from.join("old.txt"), here.join("old.txt")).expect("moved");
        std::fs::write(here.join("new.txt"), b"new, and longer").expect("written");
        let after = dates(&here);

        // Assert
        let new = b"new.txt".as_slice();
        assert_eq!(before.len(), 1, "{before:?}");
        assert_eq!(after[new], before[new], "writing to a file changed when it was added");
        assert!(after[b"old.txt".as_slice()] > after[new], "{after:?}");
        let now = i64::try_from(crate::time::unix_nanos(SystemTime::now())).expect("before 2262");
        assert!(
            after.values().all(|&at| now - at < 600_000_000_000),
            "not within ten minutes of {now}: {after:?}"
        );
    }

    #[test]
    fn asked_one_by_one_items_have_the_dates_their_folder_gives_odd_names_folders_and_links_among_them() {
        // Arrange: more than one call's worth, with a link to a file that is
        // older and one that leads nowhere.
        let tmp = tempfile::tempdir().expect("a temporary folder");
        let dir = tmp.path().join("d");
        std::fs::create_dir(&dir).expect("a folder");
        std::fs::write(tmp.path().join("target"), b"x").expect("a file");
        for name in ["new\nline", "\u{1b}[31mred", "naïve", ".hidden", " ", "🦀"] {
            std::fs::write(dir.join(name), b"x").expect("a file");
        }
        std::fs::create_dir(dir.join("sub")).expect("a folder");
        std::os::unix::fs::symlink("../target", dir.join("link")).expect("a link");
        std::os::unix::fs::symlink("nowhere", dir.join("broken")).expect("a link");
        for i in 0..2_000 {
            std::fs::write(dir.join(format!("a file with quite a long name, number {i:04}")), b"").expect("a file");
        }

        // Act
        let all = dates(&dir);

        // Assert
        assert_eq!(all.len(), 2_009);
        for (name, at) in &all {
            let path = dir.join(std::ffi::OsStr::from_bytes(name));
            assert_eq!(of(&path).expect("there"), Some(*at), "{path:?}");
        }
        let target = of(&tmp.path().join("target")).expect("there");
        assert!(Some(all[b"link".as_slice()]) > target, "the link was followed");
    }

    #[test]
    fn what_is_gone_or_no_folder_is_an_error_and_a_pipe_in_a_folders_place_isnt_waited_on() {
        // Arrange
        let tmp = tempfile::tempdir().expect("a temporary folder");
        let (file, pipe) = (tmp.path().join("file"), tmp.path().join("pipe"));
        std::fs::write(&file, b"x").expect("a file");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.expect("mkfifo runs").success());
        let gone = tmp.path().join("gone");

        // Act and assert
        for path in [&file, &pipe, &gone] {
            let mut given = 0;
            assert!(in_folder(path, |_, _| given += 1).is_err(), "{path:?}");
            assert_eq!(given, 0, "{path:?}");
        }
        assert!(of(&gone).is_err());
        assert!(of(&pipe).expect("there").is_some());
        assert!(of(Path::new("a\0b")).is_err(), "a path with a NUL in it");
    }
}
