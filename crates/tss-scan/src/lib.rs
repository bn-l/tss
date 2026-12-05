//! tss's scanner (plan, section 4): the interface every OS backend implements,
//! the backends, and the workers that run them. It knows nothing about the
//! tree the engine builds; it sends what it reads as messages.

mod backend;
mod entry;
mod ids;
mod message;
pub mod portable;
mod worker;

pub use backend::Backend;
pub use entry::{EntryBatch, EntryFlags, EntryKind, RawEntry};
pub use ids::{DirId, DirIds};
pub use message::{DirStatus, Message, Operation};
pub use worker::{Scan, ScanOptions, Step, Worker};
