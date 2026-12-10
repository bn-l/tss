//! tss's development tasks, run with `cargo xtask <task>` (see `main.rs`).
//!
//! The fixture is written on macOS and Linux only: a fixture's large files are
//! sparse, and Windows would write every byte of them.

pub mod bench_table;
#[cfg(unix)]
pub mod copies;
pub mod crosscheck;
#[cfg(unix)]
pub mod disk;
#[cfg(unix)]
pub mod fixture;
#[cfg(unix)]
pub mod names;
pub mod playground;

use std::path::{Path, PathBuf};

use tss_fakefs::{NameRules, Shape};

/// The repo's root folder.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask sits in the repo's root")
        .to_path_buf()
}

/// The two fixtures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Size {
    /// About 50,000 entries, for quick runs.
    Small,
    /// About a million entries, for scale.
    Large,
}

impl Size {
    pub fn name(self) -> &'static str {
        match self {
            Size::Small => "small",
            Size::Large => "large",
        }
    }

    /// The tree for this size and seed, with only the names this platform's
    /// usual file system takes.
    pub fn shape(self, seed: u64) -> Shape {
        let shape = match self {
            Size::Small => Shape::small(seed),
            Size::Large => Shape::large(seed),
        };
        Shape {
            names: NameRules::native(),
            ..shape
        }
    }
}
