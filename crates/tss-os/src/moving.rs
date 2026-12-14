//! Moving a file on Windows, never over another, and by one mover only.
//! Windows moves a file through a handle opened on it, `MoveFileExW` too,
//! so two movers that both open it before either moves it are both told it
//! moved: the second only moves it on from where the first put it. Here the
//! mover opens it sharing no right to move it, which a second mover needs:
//! while the first holds it the second is refused, and after, finds it gone.

use std::fs::File;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_RENAME_INFO, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FileRenameInfo, SetFileInformationByHandle,
};

// The buffer below is of u64s, so it's aligned as FILE_RENAME_INFO is.
const _: () = assert!(align_of::<FILE_RENAME_INFO>() <= align_of::<u64>());

/// Moves `from` to `to` on the same volume, failing if `to` exists, `from`
/// is gone, or another mover holds it.
///
/// # Errors
///
/// If any is so, or Windows refuses the move.
pub fn without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    // A folder opens only with backup semantics; a link is moved itself,
    // not what it points to.
    let held = File::options()
        .access_mode(DELETE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(from)?;
    // FILE_RENAME_INFO ends in the new name, NUL included. Zeroed, it
    // replaces nothing and names no folder the new name is relative to.
    let name = crate::windir::encode_path_wide(to);
    let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let size = offset + size_of_val(name.as_slice());
    let too_long = |_| io::Error::from(io::ErrorKind::InvalidFilename);
    let name_bytes = u32::try_from(size_of_val(name.as_slice()) - 2).map_err(too_long)?;
    let mut info = vec![0u64; size.div_ceil(8)];
    let at = info.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: `info` holds `size` bytes, aligned for FILE_RENAME_INFO, so
    // there's room for the struct up to its name and the whole name after.
    unsafe {
        (&raw mut (*at).FileNameLength).write(name_bytes);
        name.as_ptr()
            .copy_to_nonoverlapping((&raw mut (*at).FileName).cast::<u16>(), name.len());
    }
    // SAFETY: the handle is open while `held` lives; `info` is a whole
    // FILE_RENAME_INFO of `size` bytes, as the call is told.
    let moved = unsafe {
        SetFileInformationByHandle(
            held.as_raw_handle(),
            FileRenameInfo,
            info.as_ptr().cast(),
            u32::try_from(size).map_err(too_long)?,
        )
    };
    if moved == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Barrier;

    use super::*;

    #[test]
    fn of_movers_let_go_on_one_file_at_once_only_one_is_told_it_moved_and_it_is_where_that_one_put_it() {
        // Arrange: four movers per file, two of them to one place.
        let dir = tempfile::tempdir().expect("a folder");
        for round in 0..50 {
            let from = dir.path().join(format!("f{round}"));
            fs::write(&from, format!("file {round}")).expect("a file");
            let to: Vec<PathBuf> = ["a", "a", "b", "c"]
                .iter()
                .map(|place| dir.path().join(format!("f{round}-{place}")))
                .collect();
            let start = Barrier::new(to.len());

            // Act
            let moved: Vec<bool> = std::thread::scope(|scope| {
                let movers: Vec<_> = to
                    .iter()
                    .map(|to| {
                        scope.spawn(|| {
                            start.wait();
                            without_replacing(&from, to).is_ok()
                        })
                    })
                    .collect();
                movers.into_iter().map(|m| m.join().expect("ran")).collect()
            });

            // Assert
            let told: Vec<usize> = (0..to.len()).filter(|&i| moved[i]).collect();
            let mut landed: Vec<&PathBuf> = to.iter().filter(|t| t.exists()).collect();
            landed.dedup();
            assert_eq!(told.len(), 1, "round {round}: told {told:?}, landed at {landed:?}");
            assert_eq!(landed, [&to[told[0]]], "round {round}");
            assert_eq!(
                fs::read_to_string(&to[told[0]]).expect("moved"),
                format!("file {round}")
            );
            assert!(!from.exists());
        }
    }

    #[test]
    fn a_move_onto_something_there_is_refused_and_one_from_nothing_finds_it_gone() {
        // Arrange
        let dir = tempfile::tempdir().expect("a folder");
        let (from, there, nothing) = (
            dir.path().join("from"),
            dir.path().join("there"),
            dir.path().join("nothing"),
        );
        fs::write(&from, "from").expect("a file");
        fs::write(&there, "there").expect("a file");

        // Act
        let onto = without_replacing(&from, &there);
        let gone = without_replacing(&nothing, &dir.path().join("somewhere"));

        // Assert
        assert_eq!(onto.expect_err("refused").kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(gone.expect_err("refused").kind(), io::ErrorKind::NotFound);
        assert_eq!(fs::read_to_string(&from).expect("left"), "from");
        assert_eq!(fs::read_to_string(&there).expect("left"), "there");
    }

    #[test]
    fn a_folder_moves_whole_with_what_is_in_it() {
        // Arrange
        let dir = tempfile::tempdir().expect("a folder");
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        fs::create_dir_all(from.join("inner")).expect("folders");
        fs::write(from.join("inner/x"), "x").expect("a file");

        // Act
        without_replacing(&from, &to).expect("moved");

        // Assert
        assert!(!from.exists());
        assert_eq!(fs::read_to_string(to.join("inner/x")).expect("moved with it"), "x");
    }
}
