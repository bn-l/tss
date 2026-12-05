use std::collections::{HashMap, HashSet};

use super::*;
use crate::listing;
use crate::tree::BLOCK;

fn tree(seed: u64, entries: u64) -> Tree {
    generate(&Shape::new(seed, entries))
}

fn file_ids(t: &Tree) -> impl Iterator<Item = EntryId> + '_ {
    t.ids().filter(|&id| matches!(t.entry(id).kind, Kind::File(_)))
}

fn file(t: &Tree, id: EntryId) -> &File {
    t.file(id).expect("a file")
}

/// Every file below `dir`, by its path relative to `dir`, with its bytes.
fn contents_below(t: &Tree, dir: EntryId) -> Vec<(Vec<u8>, u64, Content)> {
    let base = t.path(dir).len() + 1;
    let mut out: Vec<(Vec<u8>, u64, Content)> = t
        .ids()
        .filter(|&id| id != dir && is_below(t, id, dir))
        .filter_map(|id| {
            t.file(id)
                .map(|f| (t.path(id)[base..].to_vec(), f.size, f.content.clone()))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn is_below(t: &Tree, id: EntryId, dir: EntryId) -> bool {
    let mut at = t.entry(id).parent;
    while let Some(p) = at {
        if p == dir {
            return true;
        }
        at = t.entry(p).parent;
    }
    false
}

// Each check below panics, naming what is wrong. The fixed-seed tests run
// one each; the property test at the end runs them all on random shapes.

/// Parents come before their children, and each child is listed once, by its parent.
fn assert_parents_and_children_agree(t: &Tree) {
    let mut listed = vec![0usize; t.len()];
    for id in t.ids() {
        for &c in t.children(id) {
            listed[c.index()] += 1;
            assert_eq!(t.entry(c).parent, Some(id), "child {} names another parent", c.index());
        }
    }

    assert_eq!(t.entry(EntryId::ROOT).parent, None);
    for id in t.ids().skip(1) {
        let parent = t.entry(id).parent.expect("only the root has no parent");
        assert!(parent < id, "entry {} comes before its parent", id.index());
        assert_eq!(
            listed[id.index()],
            1,
            "entry {} is listed {} times",
            id.index(),
            listed[id.index()]
        );
    }
}

/// Every name fits every file system and is unique in its folder, ignoring case.
fn assert_names_are_unique_and_valid(t: &Tree) {
    for id in t.ids() {
        let mut seen = HashSet::new();
        for &c in t.children(id) {
            let name = &t.entry(c).name;
            let shown = String::from_utf8_lossy(name);
            assert!(!name.is_empty() && name.len() <= 255, "bad length: {shown}");
            assert!(!name.contains(&b'/') && !name.contains(&0), "can't be a name: {shown}");
            assert!(&**name != b"." && &**name != b"..", "can't be a name: {shown}");
            assert!(
                seen.insert(name.to_ascii_lowercase()),
                "{shown} twice in {:?}",
                t.path(id).escape_ascii().to_string()
            );
        }
    }
}

/// Hard links name files, and every file counts its names.
fn assert_links_are_counted(t: &Tree) {
    let mut names = vec![0u32; t.len()];
    for id in t.ids() {
        match t.entry(id).kind {
            Kind::File(_) => names[id.index()] += 1,
            Kind::HardLink(to) => {
                assert!(
                    matches!(t.entry(to).kind, Kind::File(_)),
                    "a link to something not a file"
                );
                names[to.index()] += 1;
            }
            _ => {}
        }
    }

    for id in file_ids(t) {
        assert_eq!(file(t, id).links, names[id.index()], "{}", t.path(id).escape_ascii());
    }
}

/// Symbolic links resolve, by their names alone, to somewhere inside the tree.
fn assert_symlinks_stay_inside(t: &Tree) {
    // link's folder, never climbing above the root.
    for id in t.ids() {
        let Kind::Symlink(target) = &t.entry(id).kind else {
            continue;
        };
        assert!(!target.starts_with(b"/"), "{} is absolute", target.escape_ascii());
        let mut depth = t
            .path(t.entry(id).parent.expect("in a folder"))
            .split(|&b| b == b'/')
            .filter(|p| !p.is_empty())
            .count();
        for part in target.split(|&b| b == b'/') {
            match part {
                b"" | b"." => {}
                b".." => {
                    assert!(depth > 0, "{} climbs out of the tree", t.path(id).escape_ascii());
                    depth -= 1;
                }
                _ => depth += 1,
            }
        }
    }
}

#[test]
fn the_same_shape_always_gives_the_same_tree() {
    // Arrange
    let shape = Shape::new(42, 8_000);

    // Act
    let (a, b) = (generate(&shape), generate(&shape));

    // Assert: the same entries, and the same bytes in every file.
    assert_eq!(listing::expected(&a), listing::expected(&b));
    let seeds = |t: &Tree| file_ids(t).map(|id| file(t, id).content.clone()).collect::<Vec<_>>();
    assert_eq!(seeds(&a), seeds(&b));
}

#[test]
fn different_seeds_give_different_trees() {
    // Act
    let (a, b) = (tree(1, 5_000), tree(2, 5_000));

    // Assert
    assert_ne!(listing::expected(&a), listing::expected(&b));
}

#[test]
fn parents_come_first_and_parent_and_child_links_agree() {
    assert_parents_and_children_agree(&tree(3, 10_000));
}

#[test]
fn trees_come_out_near_the_size_asked_for() {
    for want in [5_000u64, 20_000, 50_000] {
        // Act
        let got = tree(9, want).len() as u64;

        // Assert
        assert!(
            got * 4 >= want * 3 && got * 4 <= want * 5,
            "asked for {want} entries, got {got}"
        );
    }
}

#[test]
fn names_are_unique_in_their_folder_whatever_their_case_and_fit_every_file_system() {
    assert_names_are_unique_and_valid(&tree(4, 30_000));
}

#[test]
fn most_folders_are_small_and_most_bytes_are_in_a_few_files() {
    // Arrange: research 04 found 90% of folders hold 20 entries or fewer,
    // and the bytes on a disk sit mostly in its largest files.
    let t = tree(5, 50_000);

    // Act
    let folders: Vec<usize> = t
        .ids()
        .filter(|&id| matches!(t.entry(id).kind, Kind::Dir(_)))
        .map(|id| t.children(id).len())
        .collect();
    let small = folders.iter().filter(|&&n| n <= 20).count();
    let mut sizes: Vec<u64> = file_ids(&t).map(|id| file(&t, id).size).collect();
    sizes.sort_unstable_by(|a, b| b.cmp(a));
    let total: u64 = sizes.iter().sum();
    let top: u64 = sizes[..sizes.len() / 100].iter().sum();

    // Assert
    assert!(
        small * 100 >= folders.len() * 85,
        "{small} of {} folders hold 20 or fewer",
        folders.len()
    );
    assert!(top * 2 > total, "the largest 1% of files hold {top} of {total} bytes");
}

#[test]
fn every_case_the_views_and_scanner_must_handle_is_planted() {
    // Arrange
    let t = tree(6, 20_000);
    let files: Vec<&File> = file_ids(&t).map(|id| file(&t, id)).collect();
    let has = |storage: fn(&Storage) -> bool| files.iter().any(|f| storage(&f.storage));
    let unreadable: Vec<EntryId> = t
        .ids()
        .filter(|&id| matches!(&t.entry(id).kind, Kind::Dir(d) if d.unreadable))
        .collect();
    let symlinks: Vec<EntryId> = t
        .ids()
        .filter(|&id| matches!(t.entry(id).kind, Kind::Symlink(_)))
        .collect();
    let tag = t.find("projects").map(|p| {
        t.ids()
            .filter(|&id| is_below(&t, id, p) && &*t.entry(id).name == b"CACHEDIR.TAG")
            .count()
    });

    // Assert
    let kinds: Vec<PlantedKind> = t.planted().iter().map(|p| p.kind).collect();
    assert!(kinds.contains(&PlantedKind::Folder), "a duplicate folder");
    assert!(
        t.planted()
            .iter()
            .filter(|p| p.kind == PlantedKind::File && !p.clones)
            .count()
            >= 3,
        "duplicate files"
    );
    assert!(t.planted().iter().any(|p| p.clones), "files that are already clones");
    assert!(has(|s| matches!(s, Storage::CloneOf(_))), "a clone");
    assert!(has(|s| matches!(s, Storage::Sparse { .. })), "a sparse file");
    assert!(has(|s| *s == Storage::Dataless), "a cloud placeholder");
    assert!(has(|s| *s == Storage::Compressed), "a compressed file");
    assert!(files.iter().any(|f| f.links > 1), "hard links");
    assert!(files.iter().any(|f| f.size == 0), "empty files");
    assert!(files.iter().any(|f| f.origin.is_some()), "downloads with an origin");
    assert!(unreadable.len() >= 2, "unreadable folders: {}", unreadable.len());
    assert!(
        unreadable.iter().all(|&u| !t.children(u).is_empty()),
        "every unreadable folder hides something"
    );
    assert!(
        symlinks
            .iter()
            .any(|&s| matches!(&t.entry(s).kind, Kind::Symlink(to) if &**to == b".")),
        "a symbolic link loop"
    );
    assert!(tag.is_some_and(|n| n >= 1), "a Rust target folder with CACHEDIR.TAG");
    for snapshot in ["2026-11-01", "2026-11-29"] {
        assert!(
            t.find(&format!("Backups/snapshots/{snapshot}")).is_some(),
            "the {snapshot} snapshot"
        );
    }
    for (name, _) in crate::names::odd() {
        assert!(
            t.ids().any(|id| *t.entry(id).name == *name),
            "{} is planted",
            name.escape_ascii()
        );
    }
}

#[test]
fn the_wide_folder_holds_exactly_as_many_files_as_asked() {
    // Arrange
    let shape = Shape {
        wide: Some(1_234),
        ..Shape::new(7, 5_000)
    };

    // Act
    let t = generate(&shape);

    // Assert
    let wide = t
        .find("Library/Caches/com.example.thumbnails/large")
        .expect("the wide folder");
    assert_eq!(t.children(wide).len(), 1_234);
}

#[test]
fn planted_copies_are_identical_to_their_originals() {
    // Arrange
    let t = tree(8, 20_000);

    // Act and assert
    for p in t.planted() {
        let original = p.members[0];
        for &copy in &p.members[1..] {
            match p.kind {
                PlantedKind::File => {
                    let (a, b) = (file(&t, original), file(&t, copy));
                    assert_eq!((a.size, &a.content), (b.size, &b.content));
                    assert_eq!(p.clones, b.storage == Storage::CloneOf(original));
                }
                PlantedKind::Folder => {
                    let (a, b) = (contents_below(&t, original), contents_below(&t, copy));
                    assert!(!a.is_empty(), "the folder holds files");
                    assert_eq!(a, b, "the copy differs");
                }
            }
        }
    }
}

#[test]
fn nothing_large_is_a_duplicate_unless_it_was_planted() {
    // Arrange: files of a mebibyte or more, the Duplicates tab's minimum.
    let t = tree(10, 30_000);
    let mut planted: HashSet<EntryId> = HashSet::new();
    for p in t.planted() {
        for &m in &p.members {
            planted.insert(m);
            planted.extend(t.ids().filter(|&id| is_below(&t, id, m)));
        }
    }

    // Act: group large files by their bytes. Hard links are one file.
    let mut groups: HashMap<(u64, Content), Vec<EntryId>> = HashMap::new();
    for id in file_ids(&t) {
        let f = file(&t, id);
        if f.size >= 1 << 20 {
            groups.entry((f.size, f.content.clone())).or_default().push(id);
        }
    }

    // Assert
    for members in groups.values().filter(|m| m.len() > 1) {
        let unplanted: Vec<String> = members
            .iter()
            .filter(|m| !planted.contains(m))
            .map(|&m| t.path(m).escape_ascii().to_string())
            .collect();
        assert!(unplanted.is_empty(), "duplicates nobody planted: {unplanted:?}");
    }
}

#[test]
fn hard_links_name_files_and_every_file_counts_its_names() {
    assert_links_are_counted(&tree(11, 20_000));
}

#[test]
fn symbolic_links_never_lead_out_of_the_tree() {
    assert_symlinks_stay_inside(&tree(12, 20_000));
}

#[test]
fn odd_names_are_planted_only_where_the_file_system_takes_them() {
    for rules in [NameRules::ANY, NameRules::APFS, NameRules::WINDOWS] {
        // Arrange
        let shape = Shape {
            names: rules,
            ..Shape::new(13, 3_000)
        };

        // Act
        let t = generate(&shape);

        // Assert
        for (name, needs) in crate::names::odd() {
            let planted = t.ids().any(|id| *t.entry(id).name == *name);
            assert_eq!(planted, rules.allows(needs), "{} under {rules:?}", name.escape_ascii());
        }
    }
}

#[test]
fn every_file_takes_the_space_its_storage_says() {
    // Arrange
    let t = tree(14, 10_000);

    // Act and assert
    for id in file_ids(&t) {
        let f = file(&t, id);
        let allocated = f.allocated();
        assert_eq!(allocated % BLOCK, 0, "whole blocks");
        match f.storage {
            Storage::Full | Storage::CloneOf(_) => assert!(allocated >= f.size && allocated < f.size + BLOCK),
            Storage::Sparse { .. } | Storage::Compressed => assert!(allocated < f.size.max(1)),
            Storage::Dataless => assert_eq!(allocated, 0),
        }
    }
}

#[test]
fn every_time_is_before_the_generators_present() {
    // Arrange
    let t = tree(15, 10_000);

    // Act
    let late: Vec<String> = t
        .ids()
        .filter(|&id| t.entry(id).mtime > NOW)
        .map(|id| t.path(id).escape_ascii().to_string())
        .collect();

    // Assert
    assert!(late.is_empty(), "{late:?}");
}

mod properties {
    use proptest::prelude::*;

    use super::*;

    fn rules() -> impl Strategy<Value = NameRules> {
        prop_oneof![Just(NameRules::ANY), Just(NameRules::APFS), Just(NameRules::WINDOWS)]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]

        #[test]
        fn any_shape_gives_a_sound_tree(
            seed: u64,
            entries in 0u64..6_000,
            wide in proptest::option::of(0u64..3_000),
            names in rules(),
        ) {
            // Act
            let t = generate(&Shape { seed, entries, wide, names });

            // Assert
            assert_parents_and_children_agree(&t);
            assert_names_are_unique_and_valid(&t);
            assert_links_are_counted(&t);
            assert_symlinks_stay_inside(&t);
        }
    }
}
