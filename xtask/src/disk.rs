//! Listing a tree on disk, line for line as `tss_fakefs::listing` lists a
//! generated one.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use tss_fakefs::listing::{Line, What};

/// Every entry below `root`, by path. A folder nobody may list (mode 000) is
/// listed but not entered, whoever runs this, root included.
pub fn list(root: &Path) -> io::Result<Vec<Line>> {
    let mut lines = Vec::new();
    walk(root, &[], &mut lines)?;
    lines.sort();
    Ok(lines)
}

fn walk(dir: &Path, prefix: &[u8], out: &mut Vec<Line>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let path = if prefix.is_empty() {
            name.as_bytes().to_vec()
        } else {
            [prefix, b"/", name.as_bytes()].concat()
        };
        let meta = entry.metadata()?;
        let kind = meta.file_type();
        if kind.is_dir() {
            let unreadable = meta.permissions().mode() & 0o777 == 0;
            if !unreadable {
                walk(&entry.path(), &path, out)?;
            }
            out.push(Line {
                path,
                what: What::Dir { unreadable },
                mtime: Some(meta.mtime()),
            });
        } else if kind.is_symlink() {
            let target = fs::read_link(entry.path())?;
            out.push(Line {
                path,
                what: What::Symlink {
                    target: OsStr::as_bytes(target.as_os_str()).to_vec(),
                },
                mtime: None,
            });
        } else if kind.is_file() {
            out.push(Line {
                path,
                what: What::File {
                    size: meta.len(),
                    links: u32::try_from(meta.nlink()).unwrap_or(u32::MAX),
                },
                mtime: Some(meta.mtime()),
            });
        } else {
            return Err(io::Error::other(format!(
                "{} is neither a folder, a file nor a link",
                entry.path().display()
            )));
        }
    }
    Ok(())
}
