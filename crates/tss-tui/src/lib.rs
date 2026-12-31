//! tss's terminal interface (plan, sections 6 to 9): the ncdu, Smart and
//! Duplicates tabs, the overlays, and the loop that applies the scan's
//! results and draws.

pub mod added;
pub mod ansi;
mod app;
pub mod ascii;
pub mod background;
pub mod below;
pub mod blocks;
pub mod color;
pub mod delete;
pub mod duplicates;
pub mod errors;
pub mod filter;
pub mod frame;
pub mod help;
pub mod info;
pub mod jobs;
pub mod keys;
pub mod model;
pub mod ncdu;
pub mod options;
pub mod panes;
pub mod queued;
pub mod quitting;
pub mod replies;
pub mod rescan;
pub mod run;
pub mod saving;
pub mod smart;
pub mod space;
pub mod telemetry;
pub mod terminal;
pub mod text;
pub mod theme;
pub mod ui;

#[cfg(all(test, unix))]
mod fuzz;
#[cfg(test)]
mod testing;

pub use app::{App, CatchUp, Finished, Open, Opened, Opening, Options, Origin, Rescanner, Settled, Tab};
pub use ncdu::ListOptions;
pub use run::run;
