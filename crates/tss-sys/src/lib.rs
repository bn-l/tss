//! All of tss's unsafe code and FFI (plan, section 3.2). Nothing else in the
//! workspace may use `unsafe`.
//!
//! So far: [`bulk`], which reads a directory's entries in batches with macOS's
//! `getattrlistbulk(2)`, names and sizes together, and parses the records it
//! returns. The parser is safe code over a byte slice that checks every offset.
//! And [`alloc`], an allocator that counts bytes, for measuring tools.

pub mod alloc;
#[cfg(target_os = "macos")]
pub mod bulk;
