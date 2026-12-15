//! How long a cached scan takes to reopen (plan, phase 7: a 10M-entry scan
//! in under 1 s): a generated tree scanned in memory, saved as a snapshot,
//! then read back and rebuilt, timed; and its largest folder opened from
//! it, as a folder inside one scanned before is: its folders, then all of
//! it.
//!
//!   cargo run --release -p tss-snapshot --example reopen -- [ENTRIES]
//!
//! Nothing is written to disk.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use tss_fakefs::memfs::MemFs;
use tss_fakefs::{Shape, run_scan};
use tss_scan::{Message, Scan, ScanOptions};
use tss_snapshot::Header;
use tss_tree::{DirId, Tree};

fn main() {
    let entries: u64 = std::env::args()
        .nth(1)
        .map_or(10_000_000, |n| n.parse().expect("ENTRIES is a number"));
    let started = Instant::now();
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(1, entries)));
    let scan = Scan::new(MemFs::new(sim), PathBuf::from("/"), ScanOptions::default());
    let mut tree = None;
    run_scan(&scan, 8, 1, |m| match m {
        Message::Root { entry, .. } => tree = Some(Tree::new(b"/home/someone", &entry)),
        Message::Chunk { dir, batch, subdirs } => tree.as_mut().expect("the root").apply_chunk(dir, &batch, &subdirs),
        Message::Close { dir, status } => tree.as_mut().expect("the root").close_dir(dir, status),
        Message::Stalled { .. } | Message::Resumed { .. } | Message::Total { .. } => {}
    });
    let mut tree = tree.expect("the root opened");
    tree.finish();
    let items = tree.totals(DirId::ROOT).items;
    eprintln!(
        "scanned {items} entries in memory in {:.1} s",
        started.elapsed().as_secs_f64()
    );

    let header = Header {
        tss: env!("CARGO_PKG_VERSION").into(),
        root: b"/home/someone".to_vec(),
        options: 0,
        started: 0,
        ended: 0,
        cursor: None,
        volume_id: None,
        allocated: None,
    };
    // In memory, not on disk: a 10M-entry snapshot is over 100 MB. Reading
    // a cached file adds what the page cache takes to hand it over.
    let t = Instant::now();
    let sections = tree.to_sections().expect("finished");
    let encoded = t.elapsed();
    let bytes = tss_snapshot::encode(&header, &sections).expect("encoded");
    let packed = t.elapsed();
    drop(sections);
    drop(tree);

    let t = Instant::now();
    let (_, read) = tss_snapshot::decode(&bytes).expect("decoded");
    let unpacked = t.elapsed();
    let back = Tree::from_sections(&read).expect("valid");
    let total = t.elapsed();
    assert_eq!(back.totals(DirId::ROOT).items, items);
    println!(
        "{items} entries: packed in {:.2} s ({:.2} s to encode), {:.0} MB; reopened in {:.2} s ({:.2} s to decompress, {:.2} s to check and rebuild)",
        packed.as_secs_f64(),
        encoded.as_secs_f64(),
        bytes.len() as f64 / 1e6,
        total.as_secs_f64(),
        unpacked.as_secs_f64(),
        (total - unpacked).as_secs_f64(),
    );

    // A folder inside opened from it, as the home folder opens from a kept
    // scan of `/`: the largest at the top, taken from the sections read,
    // its folders shown first, then all of it.
    let top = back
        .children(DirId::ROOT)
        .max_by_key(|&d| back.totals(d).items)
        .expect("a folder at the top");
    let t = Instant::now();
    let part = read
        .part([back.name(top)], b"/home/someone/top")
        .expect("sound sections")
        .expect("read whole");
    let taken = t.elapsed();
    let outline = Tree::outline(&part).expect("valid");
    let outlined = t.elapsed();
    let whole = Tree::from_sections(&part).expect("valid");
    let opened = t.elapsed();
    assert_eq!(outline.totals(DirId::ROOT), back.totals(top));
    assert_eq!(whole.totals(DirId::ROOT), back.totals(top));
    println!(
        "its largest folder, {} entries: its folders in {:.2} s ({:.2} s to take it out), all of it in {:.2} s",
        whole.totals(DirId::ROOT).items,
        outlined.as_secs_f64(),
        taken.as_secs_f64(),
        opened.as_secs_f64(),
    );
}
