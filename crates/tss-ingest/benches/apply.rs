//! How fast the engine applies a scan's messages, on one core (plan,
//! section 12.8). Phase 3's gate is at least 3 million entries a second, so
//! the engine is never what holds a scan back.
//!
//!   cargo bench -p tss-ingest --bench apply

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use divan::Bencher;
use divan::counter::ItemsCount;
use tss_fakefs::memfs::MemFs;
use tss_fakefs::{Shape, run_scan};
use tss_ingest::{Engine, Keep};
use tss_scan::{Message, Scan, ScanOptions};

fn main() {
    divan::main();
}

/// A generated tree of about 300,000 entries, scanned once, its messages
/// kept in the order sent.
static MESSAGES: LazyLock<(Vec<Message>, usize)> = LazyLock::new(|| {
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(1, 300_000)));
    let scan = Scan::new(MemFs::new(sim), PathBuf::from("/"), ScanOptions::default());
    let mut messages = Vec::new();
    run_scan(&scan, 4, 1, |m| messages.push(m));
    let entries = messages
        .iter()
        .map(|m| match m {
            Message::Chunk { batch, .. } => batch.len(),
            _ => 0,
        })
        .sum();
    (messages, entries)
});

fn apply(bencher: Bencher, keep: Keep) {
    let (messages, entries) = &*MESSAGES;
    bencher
        .counter(ItemsCount::new(*entries))
        .with_inputs(|| messages.clone())
        .bench_values(|messages| {
            let mut engine = Engine::new(b"top", keep);
            for m in messages {
                engine.apply(m);
            }
            engine
        });
}

#[divan::bench(sample_count = 20)]
fn whole_tree(bencher: Bencher) {
    apply(bencher, Keep::Tree);
}

#[divan::bench(sample_count = 20)]
fn totals_only(bencher: Bencher) {
    apply(bencher, Keep::Totals);
}

/// Files in the wide folder read again: about the 443,000 small files of
/// one folder on `/` (10 Dec), read again every 10 s or so as it changed.
const WIDE: u64 = 500_000;

/// The wide folder's listing, its file `grown` that much larger, each
/// file of `links` names.
fn wide_listing(grown: u64, links: u32) -> tss_scan::EntryBatch {
    let mut batch = tss_scan::EntryBatch::default();
    for f in 0..WIDE {
        let size = 4_096 + (f * 7_919) % 60_000 + if f == 3 { grown } else { 0 };
        batch.push(
            format!("cache-entry-{f:012}.dat").as_bytes(),
            tss_scan::RawEntry {
                kind: tss_scan::EntryKind::File,
                flags: tss_scan::EntryFlags::STATTED,
                inode: 10 + f,
                links,
                device: 1,
                // On disk in whole blocks, as every real file is: a size
                // that isn't a multiple of 512 doesn't fit a file's record.
                allocated: size.next_multiple_of(4_096),
                apparent: size,
                mtime: 1_700_000_000,
                ..tss_scan::RawEntry::default()
            },
        );
    }
    batch
}

/// An engine over a tree whose one folder holds [`WIDE`] files, each of
/// `links` names, their others in a folder beside it; and that folder.
fn wide_engine(links: u32) -> (Engine, tss_scan::DirId) {
    let dir = |inode| tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        flags: tss_scan::EntryFlags::STATTED,
        inode,
        device: 1,
        ..tss_scan::RawEntry::default()
    };
    let ids = tss_scan::DirIds::default();
    let mut tree = tss_tree::Tree::new(b"top", &dir(1));
    let (wide, twins) = (ids.next(), ids.next());
    let mut top = tss_scan::EntryBatch::default();
    top.push(b"wide", dir(2));
    top.push(b"twins", dir(3));
    tree.apply_chunk(tss_scan::DirId::ROOT, &top, &[wide, twins]);
    tree.apply_chunk(wide, &wide_listing(0, links), &[]);
    tree.close_dir(wide, tss_tree::DirStatus::Listed);
    if links > 1 {
        tree.apply_chunk(twins, &wide_listing(0, links), &[]);
    }
    tree.close_dir(twins, tss_tree::DirStatus::Listed);
    tree.close_dir(tss_scan::DirId::ROOT, tss_tree::DirStatus::Listed);
    tree.finish();
    (Engine::loaded(b"top", tree), wide)
}

/// Putting a wide folder's listing, read again, into the tree: what it
/// holds the interface thread for, its files of one name each, or each
/// with a second name elsewhere, as a package store's and the projects
/// using it are. Its files are staged on the thread that read the listing,
/// and sorted aside, as tss does both: neither is counted.
#[divan::bench(args = [1, 2], sample_count = 10)]
fn relist_wide(bencher: Bencher, links: u32) {
    let own = tss_scan::RawEntry {
        kind: tss_scan::EntryKind::Dir,
        flags: tss_scan::EntryFlags::STATTED,
        inode: 2,
        device: 1,
        ..tss_scan::RawEntry::default()
    };
    let listing = wide_listing(1 << 20, links);
    bencher
        .counter(ItemsCount::new(WIDE as usize))
        .with_inputs(|| (wide_engine(links), tss_tree::Staged::of(&listing)))
        .bench_local_values(|((mut engine, wide), staged)| {
            engine
                .relist_staged(wide, &own, staged)
                .expect("a tree")
                .expect("read again");
            engine
        });
}
