//! tss's settings, each defined once, and where tss keeps its files.
//!
//! [`Locations`] decides where the config file, the scan cache, the log and
//! deleted items go. Each `TSS_*` variable overrides one of them, so a
//! development run can keep all of tss's state inside the repo (plan,
//! section 2.2).

mod locations;

pub use locations::{LocationError, Locations, Platform};
