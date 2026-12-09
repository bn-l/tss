//! All of tss's unsafe code and FFI (plan, section 3.2). Nothing else in the
//! workspace may use `unsafe`.
//!
//! So far: [`bulk`], which reads a directory's entries in batches with macOS's
//! `getattrlistbulk(2)`, names and sizes together, and parses the records it
//! returns. The parser is safe code over a byte slice that checks every offset.
//! And [`alloc`]: the allocator `tss` runs on, which takes large blocks
//! straight from the OS, and one that counts bytes, for measuring tools.
//! And [`priority`], which puts scan threads in the background, and
//! [`errno`], the names of the OS's error codes, and [`memory`], the
//! process's resident memory. On Linux, [`extents`]:
//! where a file's data lies, and sharing one file's data with another.
//! [`bulk::clone_id`] says which files are clones on macOS. [`windir`] reads
//! Windows directories a buffer at a time; its parser is built and tested
//! everywhere, its calls on Windows alone.

pub mod alloc;
#[cfg(target_os = "macos")]
pub mod bulk;
pub mod cpu;
pub mod disk;
pub mod errno;
#[cfg(target_os = "linux")]
pub mod extents;
pub mod fs;
#[cfg(target_os = "macos")]
pub mod fsevents;
pub mod identity;
pub mod memory;
pub mod priority;
pub mod processes;
pub mod time;
pub mod user;
pub mod windir;
