//! All of tss's unsafe code and FFI (plan, section 3.2). Nothing else in the
//! workspace may use `unsafe`.
//!
//! So far: [`bulk`], which reads a directory's entries in batches with macOS's
//! `getattrlistbulk(2)`, names and sizes together, and parses the records it
//! returns. The parser is safe code over a byte slice that checks every offset.
//! And [`alloc`]: the allocator `tss` runs on, which takes large blocks
//! straight from the OS and counts them, and one that counts bytes, for
//! measuring tools. And [`priority`], which puts scan threads in the
//! background, [`errno`], the names of the OS's error codes, and [`usage`],
//! what the process uses of the machine: memory, CPU time, disk reads;
//! [`space`], the room left on a volume. On Linux, [`extents`]: where a
//! file's data lies, and sharing one file's data with another.
//! [`bulk::clone_id`] says which files are clones on macOS. [`windir`] reads
//! Windows directories a buffer at a time; its parser is built and tested
//! everywhere, its calls on Windows alone. [`snapshot`]: what a file is at
//! a moment, and comparing two files byte for byte. On Windows, [`changed`]:
//! when an open file last changed, and [`moving`]: moving a file by one
//! mover only, never over another. [`writers`]: who may still write to a
//! file. [`added`]: when an item was put in its folder, which macOS alone
//! keeps.

pub mod added;
pub mod alloc;
#[cfg(target_os = "macos")]
pub mod bulk;
#[cfg(windows)]
pub mod changed;
pub mod disk;
pub mod errno;
#[cfg(target_os = "linux")]
pub mod extents;
pub mod fs;
#[cfg(target_os = "macos")]
pub mod fsevents;
pub mod identity;
#[cfg(target_os = "macos")]
pub mod mac_attributes;
#[cfg(windows)]
pub mod moving;
pub mod priority;
pub mod processes;
pub mod snapshot;
pub mod space;
pub mod time;
pub mod usage;
pub mod user;
pub mod windir;
pub mod writers;
