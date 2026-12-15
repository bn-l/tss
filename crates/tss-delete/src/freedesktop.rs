//! The freedesktop.org Trash, which Linux and the BSDs use, as the `trash`
//! crate keeps it (5.4, `freedesktop.rs`).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use tss_os::identity::mount_at;

/// The home Trash: `$XDG_DATA_HOME/Trash`, by default
/// `~/.local/share/Trash`.
pub(crate) fn home_trash() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|d| d.is_absolute())
        .or_else(|| std::env::home_dir().map(|h| h.join(".local/share")))
        .map(|d| d.join("Trash"))
}

/// Whether trashing `path` would copy it into the home Trash. The crate
/// moves an item on the home Trash's mount there; one on another mount into
/// that mount's own Trash, at its top: `.Trash/<uid>` in a sticky `.Trash`,
/// or `.Trash-<uid>`, made if it isn't there. Where it may not use or make
/// that, it falls back to the home Trash, and across mounts that is a copy
/// of the whole item and then its removal: as slow as the item is big, with
/// nothing shown and no way to stop it, filling the home disk, hard links
/// made copies, a named pipe in it waited on for ever. The spec lets a
/// program refuse instead. Where it can't tell, false: the crate goes its
/// way.
pub(crate) fn copies_home(path: &Path) -> bool {
    let Some(above) = path.parent().and_then(|p| fs::canonicalize(p).ok()) else {
        return false;
    };
    let Some(home) = home_trash() else {
        return false;
    };
    let Some(home) = home.ancestors().find(|a| a.exists()) else {
        return false;
    };
    let (Ok(here), Ok(there)) = (mount_at(&above), mount_at(home)) else {
        return false;
    };
    if here == there {
        return false;
    }
    let top = above
        .ancestors()
        .take_while(|a| mount_at(a).is_ok_and(|m| m == here))
        .last()
        .unwrap_or(&above);
    let uid = tss_os::user::uid();
    let usable = |dir: &Path| fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) && tss_os::fs::may_write(dir);
    // `.Trash/<uid>`, if there, in a `.Trash` that is a sticky folder.
    let shared = top.join(".Trash");
    let users = shared.join(uid.to_string());
    if fs::symlink_metadata(&shared).is_ok_and(|m| m.is_dir() && m.permissions().mode() & 0o1000 != 0) && users.is_dir()
    {
        return !usable(&users);
    }
    // `.Trash-<uid>`: used if a folder, made if missing; anything else in
    // its place is an error the crate gives, not a copy.
    let own = top.join(format!(".Trash-{uid}"));
    match fs::symlink_metadata(&own) {
        Ok(m) if m.is_dir() => !usable(&own),
        Ok(_) => false,
        Err(_) => !tss_os::fs::may_write(top),
    }
}
