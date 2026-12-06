//! Seeded file trees for tss.
//!
//! One generator makes every made-up tree tss uses: the tests', demo mode's,
//! the playground's, the fixture on disk and the benchmark trees
//! (plan, section 12.1). [`generate`] turns a [`Shape`] into a [`Tree`]; the
//! same shape always gives the same tree, on every platform.
//!
//! A [`Tree`] describes entries, not a disk: `cargo xtask fixture` writes one
//! to disk, and [`memfs`] serves one to the scanner as a file system.
//! [`listing`] turns a tree, or a disk, into text, so the two can be compared.
//! [`Paced`] holds any backend to a rate, as demo mode's `--rate` does.

mod content;
mod generate;
mod interleave;
pub mod listing;
pub mod memfs;
mod names;
mod paced;
mod rng;
mod tree;

pub use content::{Content, HEADER_LEN};
pub use generate::{NOW, Shape, generate};
pub use interleave::run_scan;
pub use names::{NameRules, Needs};
pub use paced::Paced;
pub use rng::Rng;
pub use tree::{BLOCK, Dir, Entry, EntryId, File, Kind, Planted, PlantedKind, Storage, Tree, blocks};
