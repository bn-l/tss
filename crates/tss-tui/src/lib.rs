//! The tss terminal interface: four tabs over one location, a treemap drawn
//! with shaded half-block cushions, the ncdu list, and the Smart and
//! Duplicates tabs. In phase 0 it draws demo data from `tss-demo`.

pub mod anim;
pub mod ansi;
pub mod app;
pub mod color;
pub mod disks;
pub mod errors;
pub mod filter;
pub mod overline;
pub mod panes;
pub mod record;
pub mod run;
pub mod screen;
pub mod search;
pub mod settings;
pub mod studies;
pub mod text;
pub mod theme;
pub mod treemap;
pub mod ui;
mod views;
mod views_dupes;
mod views_tabs;

pub use app::{Options, Tab};
pub use views::render;
