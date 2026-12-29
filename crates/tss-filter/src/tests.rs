use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use globset::{GlobBuilder, GlobMatcher};
use proptest::prelude::*;
use tss_fakefs::memfs::MemFs;
use tss_fakefs::{EntryId, Kind, NOW, Rng, Shape};
use tss_ingest::{Engine, Keep};
use tss_scan::{Scan, ScanOptions};
use tss_tree::{DirId, File, FileFlags, FileKind, Tree};

use super::filtered::ancestors;
use super::*;

fn file(name: &[u8], allocated: u64, mtime: i64) -> File<'_> {
    File {
        name: name.into(),
        kind: FileKind::File,
        flags: FileFlags::default(),
        allocated,
        apparent: allocated,
        mtime,
    }
}

fn keeps(filter: &Filter, name: &[u8], dir: &[u8]) -> bool {
    let m = filter.compile(NOW).expect("valid patterns");
    m.keeps(
        Within::default(),
        Some(&FolderPath::of(dir)),
        &file(name, 4096, NOW - 1),
    )
}

#[test]
fn plain_patterns_match_names_whatever_their_case() {
    // Arrange
    let f = Filter {
        include: "*.mp4, *.MKV".into(),
        ..Filter::default()
    };

    // Act
    let got = [
        keeps(&f, b"Holiday.MP4", b"videos"),
        keeps(&f, b"x.mkv", b""),
        keeps(&f, b"x.mp4.part", b"videos"),
    ];

    // Assert
    assert_eq!(got, [true, true, false]);
}

#[test]
fn a_star_stays_within_a_name_and_two_cross_folders() {
    // Arrange
    let one = Filter {
        include: "src/*.rs".into(),
        ..Filter::default()
    };
    let two = Filter {
        include: "src/**/*.rs".into(),
        ..Filter::default()
    };

    // Act
    let got = [
        keeps(&one, b"main.rs", b"src"),
        keeps(&one, b"main.rs", b"src/bin"),
        keeps(&two, b"main.rs", b"src/bin"),
        keeps(&two, b"main.rs", b"lib/src"),
    ];

    // Assert
    assert_eq!(got, [true, false, true, false]);
}

#[test]
fn a_leading_slash_anchors_a_name_to_the_top_folder() {
    // Arrange
    let f = Filter {
        exclude: "/notes.txt".into(),
        ..Filter::default()
    };

    // Act
    let got = [keeps(&f, b"notes.txt", b""), keeps(&f, b"notes.txt", b"a")];

    // Assert
    assert_eq!(got, [false, true]);
}

#[test]
fn empty_patterns_between_commas_are_nothing() {
    // Arrange
    let f = Filter {
        include: " , ,".into(),
        ..Filter::default()
    };

    // Act
    let m = f.compile(NOW).expect("valid");

    // Assert
    assert!(m.include.is_none());
    assert!(!f.is_active(), "only commas say nothing");
}

#[test]
fn a_bad_pattern_says_which_condition_and_which_pattern() {
    // Arrange
    let f = Filter {
        include: "*.rs".into(),
        exclude: "ok, [abc".into(),
        ..Filter::default()
    };

    // Act
    let err = f.compile(NOW).expect_err("an unclosed class");

    // Assert
    assert_eq!((err.field, err.pattern.as_str()), (Field::Exclude, "[abc"));
    assert!(err.to_string().contains("exclude"), "{err}");
}

#[test]
fn size_age_and_type_each_must_pass() {
    // Arrange
    let f = Filter {
        class: Some(FileClass::Video),
        larger_than: 1 << 20,
        older_than: 30,
        ..Filter::default()
    };
    let m = f.compile(NOW).expect("valid");
    let old = NOW - 31 * DAY;
    let keep = |name: &[u8], size: u64, mtime: i64| m.keeps(Within::default(), None, &file(name, size, mtime));

    // Act
    let got = [
        keep(b"a.mp4", 2 << 20, old),
        keep(b"a.mp4", 1 << 19, old),
        keep(b"a.mp4", 2 << 20, NOW - 29 * DAY),
        keep(b"a.txt", 2 << 20, old),
    ];

    // Assert
    assert_eq!(got, [true, false, false, false]);
}

#[test]
fn ages_read_in_days_weeks_months_and_years() {
    // Arrange
    let texts = ["30d", "2w", "6mo", "1y", "5y", "1.5y"];
    let shouted = ["30D", "2 Weeks", "6MO", "1Y", "5 YEARS", "1.5Y"];

    // Act
    let days = |texts: [&str; 6]| texts.map(|t| parse_age(t).expect(t));
    let got = [days(texts), days(shouted)];

    // Assert: the same as the drawer's steps, in small letters or capitals;
    // `M` is no month, as `m` isn't.
    assert_eq!(got, [[30, 14, 182, 365, 1826, 547]; 2]);
    for bad in ["30", "3m", "3M", "", "d", "D", "-1d"] {
        assert!(parse_age(bad).is_err(), "{bad:?} read as an age");
    }
}

/// A generated tree, scanned by the real workers into a real tree.
fn scanned(seed: u64, entries: u64) -> (Arc<tss_fakefs::Tree>, Engine) {
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(seed, entries)));
    let scan = Scan::new(MemFs::new(Arc::clone(&sim)), PathBuf::from("/"), ScanOptions::default());
    let mut engine = Engine::new(b"home", Keep::Tree);
    tss_fakefs::run_scan(&scan, 2, seed, |m| engine.apply(m));
    assert!(engine.is_finished(), "the scan ended");
    (sim, engine)
}

/// One pattern, as the filter's rules say it reads, matched on its own.
struct Rule {
    glob: GlobMatcher,
    folder: bool,
    by_path: bool,
}

fn rules(text: &str) -> Vec<Rule> {
    text.split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| {
            let folder = p.ends_with('/');
            let p = p.trim_end_matches('/');
            let by_path = p.contains('/');
            let p = p.trim_start_matches('/');
            let glob = GlobBuilder::new(p)
                .case_insensitive(true)
                .literal_separator(true)
                .build()
                .expect("a valid pattern")
                .compile_matcher();
            Rule { glob, folder, by_path }
        })
        .collect()
}

/// Whether any of `rules` matches the file `id` of `sim`, or a folder
/// above it below the root, tested one pattern and one folder at a time.
fn any_matches(sim: &tss_fakefs::Tree, rules: &[Rule], id: EntryId) -> bool {
    let e = sim.entry(id);
    let mut folders = Vec::new();
    let mut at = e.parent;
    while let Some(p) = at.filter(|&p| p != EntryId::ROOT) {
        folders.push(p);
        at = sim.entry(p).parent;
    }
    rules.iter().any(|r| match (r.folder, r.by_path) {
        (false, false) => r.glob.is_match_candidate(&globset::Candidate::from_bytes(&e.name)),
        (false, true) => r
            .glob
            .is_match_candidate(&globset::Candidate::from_bytes(&sim.path(id))),
        (true, false) => folders.iter().any(|&f| {
            r.glob
                .is_match_candidate(&globset::Candidate::from_bytes(&sim.entry(f).name))
        }),
        (true, true) => folders
            .iter()
            .any(|&f| r.glob.is_match_candidate(&globset::Candidate::from_bytes(&sim.path(f)))),
    })
}

/// What `filter` keeps of each folder of `sim`, by its path below the
/// root, worked out from the generated tree itself.
fn expected(sim: &tss_fakefs::Tree, filter: &Filter) -> HashMap<Vec<u8>, Sums> {
    let (include, exclude) = (rules(&filter.include), rules(&filter.exclude));
    let mut out: HashMap<Vec<u8>, Sums> = HashMap::new();
    for id in sim.ids() {
        let e = sim.entry(id);
        if sim.is_hidden_by_unreadable(id) {
            continue;
        }
        let (kind, allocated, apparent, mtime) = match &e.kind {
            Kind::Dir(_) => continue,
            Kind::File(f) => (FileKind::File, f.allocated(), f.size, e.mtime),
            Kind::HardLink(to) => {
                let f = sim.file(*to).expect("a file");
                (FileKind::File, f.allocated(), f.size, sim.entry(*to).mtime)
            }
            Kind::Symlink(target) => (FileKind::Symlink, 0, target.len() as u64, e.mtime),
        };
        let class = match kind {
            FileKind::File => FileClass::from_name(&e.name),
            _ => FileClass::Other,
        };
        let passes = allocated >= filter.larger_than
            && (filter.older_than == 0 || mtime < NOW - i64::from(filter.older_than) * DAY)
            && filter.class.is_none_or(|c| c == class)
            && (include.is_empty() || any_matches(sim, &include, id))
            && !any_matches(sim, &exclude, id);
        if !passes {
            continue;
        }
        let kept = tss_tree::Stats {
            kind,
            flags: tss_tree::FileFlags::default(),
            allocated,
            apparent,
            mtime,
        };
        let mut at = e.parent;
        while let Some(p) = at {
            out.entry(sim.path(p)).or_default().count(&kept);
            at = sim.entry(p).parent;
        }
    }
    out
}

/// Names safe to make patterns of: no pattern's own characters in them.
fn plain(name: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(name).ok()?;
    (!s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "._- ".contains(c)) && s.trim() == s)
        .then(|| s.to_owned())
}

/// Patterns drawn from what is in `sim`, so they match something.
fn patterns(sim: &tss_fakefs::Tree, rng: &mut Rng) -> String {
    let dirs: Vec<EntryId> = sim
        .ids()
        .filter(|&id| id != EntryId::ROOT && matches!(sim.entry(id).kind, Kind::Dir(_)))
        .filter(|&id| sim.path(id).split(|&b| b == b'/').all(|n| plain(n).is_some()))
        .collect();
    let files: Vec<EntryId> = sim
        .ids()
        .filter(|&id| !matches!(sim.entry(id).kind, Kind::Dir(_)) && plain(&sim.entry(id).name).is_some())
        .collect();
    let count = rng.range(1, 4);
    (0..count)
        .map(|_| {
            let name = |id: EntryId| plain(&sim.entry(id).name).expect("plain");
            let path = |id: EntryId| String::from_utf8(sim.path(id)).expect("plain");
            match rng.range(0, 8) {
                0 => "*.rs".to_owned(),
                1 => "*.JPG".to_owned(),
                2 if !files.is_empty() => {
                    let n = name(*rng.pick(&files));
                    format!("{}*", &n[..n.len().min(2)])
                }
                3 if !dirs.is_empty() => format!("{}/", name(*rng.pick(&dirs))),
                4 if !dirs.is_empty() => format!("{}/", path(*rng.pick(&dirs))),
                5 if !files.is_empty() => format!("**/{}", name(*rng.pick(&files))),
                6 if !files.is_empty() => format!("/{}", path(*rng.pick(&files))),
                _ => "*a*".to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn any_filter(sim: &tss_fakefs::Tree, seed: u64) -> Filter {
    let mut rng = Rng::new(seed);
    Filter {
        include: if rng.chance(0.6) {
            patterns(sim, &mut rng)
        } else {
            String::new()
        },
        exclude: if rng.chance(0.5) {
            patterns(sim, &mut rng)
        } else {
            String::new()
        },
        class: rng.chance(0.3).then(|| *rng.pick(&FileClass::FILES)),
        larger_than: *rng.pick(&[0, 0, 4096, 1 << 20, 10 << 20]),
        older_than: *rng.pick(&[0, 0, 7, 30, 365]),
    }
}

/// Every folder of `tree`, by its path below the root.
fn folders(tree: &Tree) -> Vec<(DirId, Vec<u8>)> {
    let mut out = vec![(DirId::ROOT, Vec::new())];
    let mut i = 0;
    while i < out.len() {
        let (d, path) = out[i].clone();
        for c in tree.children(d) {
            out.push((c, patterns::join(&path, tree.name(c))));
        }
        i += 1;
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Every folder's filtered totals match what the generated tree says
    /// the filter keeps, worked out a pattern and a folder at a time, and
    /// each folder's own test keeps the files that make its totals.
    #[test]
    fn filtered_totals_match_the_generated_tree(tree_seed in 0u64..6, filter_seed: u64) {
        // Arrange
        let (sim, engine) = scanned(tree_seed, 3_000);
        let tree = engine.tree().expect("a tree");
        let filter = any_filter(&sim, filter_seed);
        let matcher = filter.compile(NOW).expect("patterns made to be valid");

        // Act
        let filtered = Filtered::new(tree, matcher);

        // Assert
        let want = expected(&sim, &filter);
        for (d, path) in folders(tree) {
            let got = filtered.sums(d);
            prop_assert_eq!(
                got,
                want.get(&path).copied().unwrap_or_default(),
                "{:?} under {:?}",
                String::from_utf8_lossy(&path),
                filter
            );
            let test = filtered.in_dir(tree, d);
            let mut own = Sums::default();
            for place in 0..tree.file_count(d) as u32 {
                let f = tree.file(d, place);
                if test.keeps(&f) {
                    own.count(&f.stats());
                }
            }
            let mut below = own;
            for c in tree.children(d) {
                below.add(filtered.sums(c));
            }
            prop_assert_eq!(below, got, "a folder's own files and its folders' totals");
        }
    }
}

#[test]
fn a_folder_made_since_keeps_nothing_until_filtered_again() {
    // Arrange
    let (_, engine) = scanned(3, 500);
    let tree = engine.tree().expect("a tree");
    let filtered = Filtered::new(tree, Filter::default().compile(NOW).expect("valid"));

    // Act
    let got = filtered.sums(DirId(tree.dir_capacity() as u32 + 10));

    // Assert
    assert_eq!(got, Sums::default());
}

#[test]
fn ds_store_braces_char_ranges_and_sub_day_age_are_handled_correctly() {
    // .DS_Store is classified as System, not Other.
    assert_eq!(FileClass::from_name(b".DS_Store"), FileClass::System);
    assert_eq!(FileClass::from_name(b".ds_store"), FileClass::System);

    // Brace expansion with commas must not be split on the inner comma.
    let brace = Filter {
        include: "*.{jpg,png}, *.mp4".into(),
        ..Filter::default()
    };
    let m = brace.compile(NOW).expect("brace pattern must compile");
    assert!(m.keeps_name(Within::default(), None, FileKind::File, b"photo.JPG"));
    assert!(m.keeps_name(Within::default(), None, FileKind::File, b"icon.png"));
    assert!(m.keeps_name(Within::default(), None, FileKind::File, b"clip.mp4"));
    assert!(!m.keeps_name(Within::default(), None, FileKind::File, b"note.txt"));

    // Character range spanning uppercase into punctuation like [A-_] must not invert on case-folding.
    let range = Filter {
        include: "[A-_]*".into(),
        ..Filter::default()
    };
    let m = range.compile(NOW).expect("[A-_] must compile without inverting range");
    assert!(m.keeps_name(Within::default(), None, FileKind::File, b"_under"));
    assert!(m.keeps_name(Within::default(), None, FileKind::File, b"Hello"));

    // Positive sub-day age that would floor to 0 must be rejected, not silently disable the filter.
    assert!(parse_age("0.5d").is_err(), "0.5d must not silently floor to 0");
}

#[test]
fn folded_directories_propagate_folded_count_up_to_ancestors_unless_excluded() {
    // Arrange: a tree with root -> parent -> folded_child, then fold folded_child.
    let dir = |ino: u64| tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        flags: tss_scan::EntryFlags::STATTED,
        inode: ino,
        device: 1,
        ..tss_scan::RawEntry::default()
    };
    let mut tree = Tree::new(b"root", &dir(1));
    let mut b1 = tss_scan::EntryBatch::default();
    b1.push(b"parent", dir(2));
    tree.apply_chunk(DirId::ROOT, &b1, &[DirId(1)]);
    let mut b2 = tss_scan::EntryBatch::default();
    b2.push(b"folded_child", dir(3));
    tree.apply_chunk(DirId(1), &b2, &[DirId(2)]);
    let mut b3 = tss_scan::EntryBatch::default();
    b3.push(
        b"big.bin",
        tss_scan::RawEntry {
            kind: tss_scan::EntryKind::File,
            flags: tss_scan::EntryFlags::STATTED,
            links: 1,
            allocated: 4096,
            apparent: 4096,
            inode: 4,
            device: 1,
            ..tss_scan::RawEntry::default()
        },
    );
    tree.apply_chunk(DirId(2), &b3, &[]);
    tree.close_dir(DirId(2), tss_scan::DirStatus::Listed);
    tree.close_dir(DirId(1), tss_scan::DirStatus::Listed);
    tree.close_dir(DirId::ROOT, tss_scan::DirStatus::Listed);
    tree.finish();
    assert!(tree.fold(DirId(2)));

    // Act 1: filter by extension (*.rs) — folded_child has unknown contents so folded == 1 up to root.
    let matcher = Filter {
        include: "*.rs".into(),
        ..Filter::default()
    }
    .compile(NOW)
    .expect("valid");
    let filtered = Filtered::new(&tree, matcher);
    assert_eq!(filtered.sums(DirId(2)).folded, 1);
    assert_eq!(filtered.sums(DirId(1)).folded, 1);
    assert_eq!(filtered.sums(DirId::ROOT).folded, 1);

    // Act 2: exclude folded_child/ explicitly — folded count drops to 0.
    let excl = Filter {
        exclude: "folded_child/".into(),
        ..Filter::default()
    }
    .compile(NOW)
    .expect("valid");
    let filtered_excl = Filtered::new(&tree, excl);
    assert_eq!(filtered_excl.sums(DirId(2)).folded, 0);
    assert_eq!(filtered_excl.sums(DirId(1)).folded, 0);
    assert_eq!(filtered_excl.sums(DirId::ROOT).folded, 0);
}

/// Each of `steps` takes a folder, or a folder's first file, out of
/// `engine`'s tree: what changed, as [`Filtered::follow`] takes it.
fn take_out(engine: &mut Engine, steps: &[(bool, u32)]) -> Vec<Changed> {
    let mut out = Vec::new();
    for &(whole, pick) in steps {
        let tree = engine.tree().expect("a tree");
        let below_root: Vec<DirId> = tree.top_down(DirId::ROOT).into_iter().skip(1).collect();
        let Some(&dir) = below_root.get(pick as usize % below_root.len().max(1)) else {
            break;
        };
        let parent = tree.parent(dir).expect("below the root");
        let files = tree.file_count(dir);
        if whole {
            engine.forget(dir).expect("taken out");
            out.push(Changed {
                folders: vec![parent],
                below: Vec::new(),
            });
        } else if files > 0 && engine.forget_files(dir, &[0]) {
            out.push(Changed {
                folders: vec![dir],
                below: Vec::new(),
            });
        }
    }
    out
}

#[test]
fn a_folder_s_newest_file_is_of_those_kept_and_follows_one_taken_out_all_the_way_up() {
    // Arrange: root/a/b, each folder with an old file, `b` with the newest
    // too; and one newer still that the filter leaves out, in `a`.
    let entry = |kind, inode, mtime| tss_scan::RawEntry {
        kind,
        flags: tss_scan::EntryFlags::STATTED,
        inode,
        mtime,
        links: 1,
        device: 1,
        ..tss_scan::RawEntry::default()
    };
    let (dir, file) = (tss_scan::EntryKind::Dir, tss_scan::EntryKind::File);
    let (a, b) = (DirId(1), DirId(2));
    let mut tree = Tree::new(b"root", &entry(dir, 1, 900));
    for (holder, files, folder) in [
        (DirId::ROOT, &[("x.rs", 100)][..], Some(("a", a))),
        (a, &[("y.rs", 200), ("newest.txt", 800)][..], Some(("b", b))),
        (b, &[("new.rs", 500), ("z.rs", 300)][..], None),
    ] {
        let mut batch = tss_scan::EntryBatch::default();
        for &(name, mtime) in files {
            batch.push(name.as_bytes(), entry(file, 10 + mtime as u64, mtime));
        }
        if let Some((name, _)) = folder {
            batch.push(name.as_bytes(), entry(dir, 2, 900));
        }
        let ids: Vec<DirId> = folder.iter().map(|f| f.1).collect();
        tree.apply_chunk(holder, &batch, &ids);
    }
    for d in [b, a, DirId::ROOT] {
        tree.close_dir(d, tss_scan::DirStatus::Listed);
    }
    let matcher = |include: &str| {
        let filter = Filter {
            include: include.into(),
            ..Filter::default()
        };
        filter.compile(NOW).expect("valid")
    };
    let newest = |f: &Filtered| [DirId::ROOT, a, b].map(|d| f.sums(d).newest());
    let mut filtered = Filtered::new(&tree, matcher("*.rs"));
    let none = Filtered::new(&tree, matcher("*.mp4"));

    // Act: the newest file kept taken out, then all of them there.
    let before = newest(&filtered);
    let changed = Changed {
        folders: vec![b],
        below: Vec::new(),
    };
    let mut after = Vec::new();
    for name in [&b"new.rs"[..], b"z.rs"] {
        let place = tree.files(b).iter().position(|f| *f.name == *name).expect("there");
        assert!(tree.remove_files(b, &[place as u32]));
        assert!(filtered.follow(&tree, &changed, u64::MAX));
        after.push(newest(&filtered));
    }

    // Assert
    assert_eq!(newest(&none), [None; 3]);
    assert_eq!(before, [Some(500); 3]);
    assert_eq!(after, [[Some(300); 3], [Some(200), Some(200), None]]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// A view followed through folders and files taken out matches one
    /// worked out afresh, folder by folder.
    #[test]
    fn a_view_followed_through_changes_matches_one_worked_out_afresh(
        tree_seed in 0u64..6,
        filter_seed: u64,
        steps in proptest::collection::vec(any::<(bool, u32)>(), 1..8),
    ) {
        // Arrange
        let (sim, mut engine) = scanned(tree_seed, 3_000);
        let matcher = any_filter(&sim, filter_seed).compile(NOW).expect("patterns made to be valid");
        let mut filtered = Filtered::new(engine.tree().expect("a tree"), matcher.clone());

        // Act
        for changed in take_out(&mut engine, &steps) {
            prop_assert!(filtered.follow(engine.tree().expect("a tree"), &changed, u64::MAX));
        }

        // Assert
        let tree = engine.tree().expect("a tree");
        let fresh = Filtered::new(tree, matcher);
        for d in tree.top_down(DirId::ROOT) {
            prop_assert_eq!(filtered.sums(d), fresh.sums(d), "folder {:?}", d);
        }
    }
}

#[test]
fn following_one_folder_works_out_only_it_and_a_folder_scanned_again_works_out_all_below_it() {
    // Arrange: a folder three levels down, with folders below it.
    let (_, engine) = scanned(4, 3_000);
    let tree = engine.tree().expect("a tree");
    let matcher = Filter {
        larger_than: 1,
        ..Filter::default()
    }
    .compile(NOW)
    .expect("valid");
    let mut filtered = Filtered::new(tree, matcher);
    let deep = tree
        .top_down(DirId::ROOT)
        .into_iter()
        .find(|&d| ancestors(tree, d).count() == 4 && tree.children(d).next().is_some())
        .expect("a folder three levels down with folders in it");
    let below = tree.top_down(deep).len() as u64;

    // Act
    let before = filtered.worked_out();
    let one = Changed {
        folders: vec![deep],
        below: Vec::new(),
    };
    let followed_one = filtered.follow(tree, &one, u64::MAX);
    let after_one = filtered.worked_out();
    let all = Changed {
        folders: Vec::new(),
        below: vec![deep],
    };
    let followed_all = filtered.follow(tree, &all, u64::MAX);
    let after_all = filtered.worked_out();

    // Assert
    assert!(followed_one && followed_all);
    assert_eq!(after_one - before, 1);
    assert_eq!(after_all - after_one, below);
}

#[test]
fn a_change_bigger_than_asked_for_is_left_alone_and_stopping_gives_nothing() {
    // Arrange
    let (_, engine) = scanned(2, 3_000);
    let tree = engine.tree().expect("a tree");
    let matcher = Filter::default().compile(NOW).expect("valid");
    let mut filtered = Filtered::new(tree, matcher.clone());
    let everything = Changed {
        folders: Vec::new(),
        below: vec![DirId::ROOT],
    };

    // Act
    let before = filtered.worked_out();
    let followed = filtered.follow(tree, &everything, tree.totals(DirId::ROOT).items - 1);
    let stopped = Filtered::unless(tree, matcher, || true);

    // Assert
    assert!(!followed);
    assert_eq!(filtered.worked_out(), before, "nothing worked out");
    assert!(stopped.is_none());
}
