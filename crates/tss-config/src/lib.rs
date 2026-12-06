//! tss's settings, each defined once, and where tss keeps its files.
//!
//! [`settings`] defines every setting: its flag, its key in the config file,
//! its help and its default; [`Settings`] holds their values for one run,
//! from the command line, the [`ConfigFile`] and the defaults, in that
//! order. [`Locations`] decides where the config file, the scan cache, the
//! log and deleted items go. Each `TSS_*` variable overrides one of them, so
//! a development run can keep all of tss's state inside the repo (plan,
//! section 2.2).

mod file;
mod locations;
pub mod settings;
pub mod value;

pub use file::{ConfigError, ConfigFile, save};
pub use locations::{LocationError, Locations, Platform};
pub use settings::{Setting, Settings};
pub use value::{
    Colour, ColourMode, Delete, Detail, Fps, Glyphs, Hidden, MemoryLimit, Mode, NcduBars, NcduSort, Original, Paths,
    ShowOnly, Size, StartTab, Threads, TreeColours, TreeLayout, Value,
};
