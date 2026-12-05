//! tss's scanner (plan, section 4): the backend interface and its
//! implementations, workers as step functions, the watchdog, the threaded
//! runtime that runs them, and a total to measure progress against. It
//! knows nothing about the tree: it sends what it reads as [`Message`]s,
//! and the engine builds the tree.

mod backend;
mod batches;
mod entry;
mod ids;
mod message;
pub mod names;
pub mod portable;
mod runtime;
mod total;
mod watchdog;
mod worker;

pub use backend::Backend;
pub use batches::Batches;
pub use entry::{EntryBatch, EntryFlags, EntryKind, RawEntry};
pub use ids::{DirId, DirIds};
pub use message::{DirStatus, Message, Operation, error_text};
pub use runtime::{default_threads, start};
pub use total::{Total, estimate, volume};
pub use watchdog::Watchdog;
pub use worker::{Scan, ScanOptions, Slot, Step, Worker};
