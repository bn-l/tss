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
