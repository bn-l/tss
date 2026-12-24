//! tss's scanner (plan, section 4): the backend interface and its
//! implementations, workers as step functions, the watchdog, the threaded
//! runtime that runs them, and a total to measure progress against. It
//! knows nothing about the tree: it sends what it reads as [`Message`]s,
//! and the engine builds the tree.

mod backend;
mod batches;
mod entry;
mod handles;
mod ids;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
mod message;
pub mod names;
pub mod portable;
pub mod queue;
mod report;
mod runtime;
mod total;
mod watchdog;
#[cfg(windows)]
pub mod windows;
mod worker;

pub use backend::{Backend, Child, listing};
pub use batches::Batches;
pub use entry::{EntryBatch, EntryFlags, EntryKind, RawEntry};
pub use handles::{open_file_limit, raise_open_file_limit};
pub use ids::{DirId, DirIds};
pub use message::{DirStatus, Message, Operation, error_text};
pub use runtime::{default_threads, start};
pub use total::{Total, estimate, volume};
pub use watchdog::Watchdog;
pub use worker::{Held, Scan, ScanOptions, Slot, Step, Worker};

// The fastest backend for the platform, which `tss` scans with (plan,
// section 4).
cfg_select! {
    target_os = "macos" => {
        pub use macos::Bulk as Native;
    }
    target_os = "linux" => {
        pub use linux::Getdents as Native;
    }
    windows => {
        pub use windows::DirInfo as Native;
    }
    _ => {
        pub use portable::Portable as Native;
    }
}
