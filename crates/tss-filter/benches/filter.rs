//! How long a filter takes to work out what it keeps of a tree of ten
//! million files (plan, section 12.8): each change of the filter costs one
//! of these, so it must feel instant.
//!
//!   cargo bench -p tss-filter --bench filter

use std::sync::LazyLock;

use divan::Bencher;
use divan::counter::ItemsCount;
use tss_filter::{FileClass, Filter, Filtered};
use tss_scan::{DirStatus, EntryBatch, EntryFlags, EntryKind, RawEntry};
use tss_tree::{DirId, Tree};

fn main() {
    divan::main();
}

/// Folders at the top, folders in each, and files in each of those.
const TOP: u32 = 1_000;
const EACH: u32 = 100;
const FILES: u32 = 100;
const NOW: i64 = 1_800_000_000;

fn raw(kind: EntryKind, n: u64) -> RawEntry {
    RawEntry {
        kind,
        flags: EntryFlags::STATTED,
        allocated: (n % 97 + 1) * 4096,
        apparent: (n % 97 + 1) * 4000,
        mtime: NOW - (n % 1000) as i64 * 86_400,
        links: 1,
        inode: n,
        ..RawEntry::default()
    }
}

/// Ten million files in a hundred thousand folders, a tenth of them named
/// `node_modules` or `src`, with a mix of extensions.
static TREE: LazyLock<Tree> = LazyLock::new(|| {
    const EXTS: [&str; 8] = ["rs", "mp4", "jpg", "txt", "json", "o", "log", "pdf"];
    let mut tree = Tree::new(b"top", &raw(EntryKind::Dir, 0));
    let mut next = 1u32;
    let mut n = 0u64;
    let mut batch = EntryBatch::default();
    let tops: Vec<DirId> = (0..TOP).map(|i| DirId(next + i)).collect();
    next += TOP;
    for i in 0..TOP {
        batch.push(format!("project{i}").as_bytes(), raw(EntryKind::Dir, 0));
    }
    tree.apply_chunk(DirId::ROOT, &batch, &tops);
    tree.close_dir(DirId::ROOT, DirStatus::Listed);
    for top in tops {
        let mut batch = EntryBatch::default();
        let kids: Vec<DirId> = (0..EACH).map(|i| DirId(next + i)).collect();
        next += EACH;
        for i in 0..EACH {
            let name = match i % 10 {
                0 => "node_modules".to_owned(),
                1 => "src".to_owned(),
                _ => format!("dir{i}"),
            };
            batch.push(name.as_bytes(), raw(EntryKind::Dir, 0));
        }
        tree.apply_chunk(top, &batch, &kids);
        tree.close_dir(top, DirStatus::Listed);
        for kid in kids {
            let mut batch = EntryBatch::default();
            for _ in 0..FILES {
                n += 1;
                let name = format!("file{n}.{}", EXTS[(n % 8) as usize]);
                batch.push(name.as_bytes(), raw(EntryKind::File, n));
            }
            tree.apply_chunk(kid, &batch, &[]);
            tree.close_dir(kid, DirStatus::Listed);
        }
    }
    tree.finish();
    tree
});

fn filtered(bencher: Bencher, filter: Filter) {
    let tree = &*TREE;
    let matcher = filter.compile(NOW).expect("valid patterns");
    bencher
        .counter(ItemsCount::new(u64::from(TOP * EACH * FILES)))
        .bench(|| Filtered::new(tree, matcher.clone()));
}

#[divan::bench(sample_count = 10)]
fn names(bencher: Bencher) {
    filtered(
        bencher,
        Filter {
            include: "*.rs, *.mp4, *.JSON".into(),
            ..Filter::default()
        },
    );
}

#[divan::bench(sample_count = 10)]
fn a_folder_excluded(bencher: Bencher) {
    filtered(
        bencher,
        Filter {
            exclude: "node_modules/".into(),
            ..Filter::default()
        },
    );
}

#[divan::bench(sample_count = 10)]
fn paths(bencher: Bencher) {
    filtered(
        bencher,
        Filter {
            include: "**/src/*.rs".into(),
            ..Filter::default()
        },
    );
}

#[divan::bench(sample_count = 10)]
fn type_size_and_age(bencher: Bencher) {
    filtered(
        bencher,
        Filter {
            class: Some(FileClass::Video),
            larger_than: 100 * 4096,
            older_than: 30,
            ..Filter::default()
        },
    );
}
