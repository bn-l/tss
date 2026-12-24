//! A folder's own sizes are the same wherever they are read: in its
//! parent's listing, as a scan reads them, or from the folder itself, as
//! one read again is. Were they not, every folder read again would leave
//! the totals above it off by the difference.

use std::path::Path;

use tss_scan::portable::Portable;
use tss_scan::{Backend, EntryKind, listing};

/// `folder`'s own sizes, allocated and apparent, as its parent's listing
/// has them, and as the folder itself does.
fn both_ways<B: Backend>(backend: &B, folder: &Path) -> [(u64, u64); 2] {
    let name = folder.file_name().expect("a name").to_str().expect("ASCII");
    let (_, beside) = listing(backend, folder.parent().expect("a parent")).expect("the parent listed");
    let (_, listed) = beside
        .iter()
        .find(|(n, _)| *n == name.as_bytes())
        .expect("the folder in its parent's listing");
    let (own, _) = listing(backend, folder).expect("the folder listed");
    assert_eq!((listed.kind, own.kind), (EntryKind::Dir, EntryKind::Dir));
    [(listed.allocated, listed.apparent), (own.allocated, own.apparent)]
}

#[test]
fn a_folder_is_the_same_size_in_its_parents_listing_as_read_itself_however_full() {
    // Arrange: folders from empty to full enough that their entries take
    // room of their own, of files, of folders, and one emptied again.
    let tmp = tempfile::tempdir().expect("a temporary folder");
    let mut folders = Vec::new();
    for held in [0, 1, 12, 60, 900] {
        let files = tmp.path().join(format!("files-{held}"));
        let subfolders = tmp.path().join(format!("folders-{held}"));
        for at in [&files, &subfolders] {
            std::fs::create_dir(at).expect("a folder");
        }
        for i in 0..held {
            std::fs::write(files.join(format!("a file with a long name {i:03}.bin")), b"x").expect("a file");
            std::fs::create_dir(subfolders.join(format!("a folder with a long name {i:03}"))).expect("a folder");
        }
        folders.extend([files, subfolders]);
    }
    let emptied = tmp.path().join("emptied");
    std::fs::create_dir(&emptied).expect("a folder");
    for i in 0..900 {
        std::fs::write(emptied.join(format!("a file with a long name {i:03}.bin")), b"x").expect("a file");
    }
    for i in 0..900 {
        std::fs::remove_file(emptied.join(format!("a file with a long name {i:03}.bin"))).expect("removed");
    }
    folders.push(emptied);
    #[allow(
        clippy::default_constructed_unit_structs,
        reason = "the native backends keep state, but the DirInfo one on Windows is a unit struct"
    )]
    let native = tss_scan::Native::default();

    // Act
    let mut differ = Vec::new();
    for folder in &folders {
        for (backend, [listed, own]) in [
            ("portable", both_ways(&Portable, folder)),
            ("native", both_ways(&native, folder)),
        ] {
            if listed != own {
                let name = folder.file_name().expect("a name").display();
                differ.push(format!("{backend}, {name}: listed as {listed:?}, itself {own:?}"));
            }
        }
    }

    // Assert
    assert!(differ.is_empty(), "allocated and apparent bytes differ: {differ:#?}");
}
