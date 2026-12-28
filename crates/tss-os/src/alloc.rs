//! Allocators.
//!
//! [`Pages`] is the one `tss` runs on. Nearly all of a scan's memory is the
//! tree's large blocks: 1 MiB arrays of records and 64 KiB blocks of names
//! (plan, section 5). The system allocator keeps blocks of a size in areas
//! of their own and holds on to them once freed, so the blocks a folder
//! uses while it is being listed stay with the process after it closes,
//! where the tree's blocks can't use them. `Pages` takes blocks of 64 KiB or
//! more straight from the OS, which backs a page only once it is written,
//! and gives them back the moment they are freed. On the large fixture it
//! lowered tss's peak resident memory from 49.5–50.6 MiB to 48.6–48.7. It
//! counts the large blocks it holds ([`mapped`]), for the log to set beside
//! the process's footprint.
//!
//! [`Counting`] counts the bytes allocated, now and at the peak, so a tool
//! can measure a scan's heap exactly (section 12.8). Resident memory as the
//! OS reports it also moves with things outside the program, such as memory
//! pressure from others; this count doesn't. It is for measuring tools, not
//! for the `tss` binary.
//!
//! Installing either needs no `unsafe`:
//!
//! ```ignore
//! #[global_allocator]
//! static ALLOCATOR: tss_os::alloc::Pages = tss_os::alloc::Pages;
//! ```

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Large blocks from the OS, the rest from the system allocator.
pub struct Pages;

/// Blocks this size or larger come from the OS. Smaller ones would cost a
/// system call each, and the holding area of a folder of a few files makes
/// and frees them for every folder.
pub const LARGE: usize = 64 << 10;

/// The smallest page size of any platform tss runs on: the OS aligns every
/// block it maps to at least this.
#[cfg(unix)]
const PAGE: usize = 4 << 10;

/// True for a block `Pages` takes from the OS. Deciding by the layout alone
/// means a block is always freed where it came from.
#[cfg(unix)]
fn large(layout: Layout) -> bool {
    layout.size() >= LARGE && layout.align() <= PAGE
}

// SAFETY: a block is mapped from the OS exactly when `large` holds for its
// layout, and every method decides by that same test, so each block is
// freed by whichever of `munmap` and the system allocator made it. Mapped
// blocks are page-aligned, which meets any alignment `large` lets through,
// and they start zeroed.
#[cfg(unix)]
unsafe impl GlobalAlloc for Pages {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !large(layout) {
            // SAFETY: the caller's promises about `layout` are passed on.
            return unsafe { System.alloc(layout) };
        }
        let (rw, private) = (
            rustix::mm::ProtFlags::READ | rustix::mm::ProtFlags::WRITE,
            rustix::mm::MapFlags::PRIVATE,
        );
        // SAFETY: a null address asks the OS to choose where to map, so no
        // memory of ours is touched.
        match unsafe { rustix::mm::mmap_anonymous(std::ptr::null_mut(), layout.size(), rw, private) } {
            Ok(block) => {
                MAPPED.fetch_add(layout.size(), Ordering::Relaxed);
                block.cast()
            }
            Err(_) => std::ptr::null_mut(),
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if large(layout) {
            // SAFETY: as for `alloc`; a fresh mapping is already zeroed, and
            // writing the zeros would back every page of it.
            unsafe { self.alloc(layout) }
        } else {
            // SAFETY: the caller's promises about `layout` are passed on.
            unsafe { System.alloc_zeroed(layout) }
        }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if large(layout) {
            // SAFETY: `block` was mapped by `alloc` with this length, and
            // the caller is done with it. Unmapping can fail only for a
            // range that wasn't mapped, which `large` rules out.
            let _ = unsafe { rustix::mm::munmap(block.cast(), layout.size()) };
            MAPPED.fetch_sub(layout.size(), Ordering::Relaxed);
        } else {
            // SAFETY: `block` came from the system allocator with `layout`.
            unsafe { System.dealloc(block, layout) }
        }
    }

    /// Without this a block grown is a new block, the old one copied to it:
    /// the system allocator can often grow a small one where it is, and
    /// Linux move a large one's pages, copying nothing.
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller promises a size that, rounded up to the
        // alignment, is in range.
        let now = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        match (large(layout), large(now)) {
            // SAFETY: `block` came from the system allocator with `layout`,
            // and the block of the new size is freed there too.
            (false, false) => unsafe { System.realloc(block, layout, new_size) },
            #[cfg(target_os = "linux")]
            (true, true) => {
                let may_move = rustix::mm::MremapFlags::MAYMOVE;
                // SAFETY: `block` was mapped by `alloc` with this length, and
                // the caller uses only what is returned from now on; if it
                // fails, the block is as it was.
                match unsafe { rustix::mm::mremap(block.cast(), layout.size(), new_size, may_move) } {
                    Ok(moved) => {
                        MAPPED.fetch_add(new_size, Ordering::Relaxed);
                        MAPPED.fetch_sub(layout.size(), Ordering::Relaxed);
                        moved.cast()
                    }
                    Err(_) => std::ptr::null_mut(),
                }
            }
            _ => {
                // SAFETY: the caller promises that the new size isn't zero.
                let new = unsafe { self.alloc(now) };
                if !new.is_null() {
                    // SAFETY: each block holds at least the smaller of the
                    // two sizes, the new one is apart from the old, and the
                    // caller is done with the old, which `layout` describes.
                    unsafe {
                        std::ptr::copy_nonoverlapping(block, new, layout.size().min(new_size));
                        self.dealloc(block, layout);
                    }
                }
                new
            }
        }
    }
}

/// Bytes of large blocks [`Pages`] holds from the OS now: the tree's
/// arrays and blocks of names, and every other buffer of 64 KiB or more.
/// What the process uses beyond them is small blocks, its code and its
/// threads' stacks. None on Windows, where `Pages` is the system's heap.
pub fn mapped() -> Option<usize> {
    cfg!(unix).then(|| MAPPED.load(Ordering::Relaxed))
}

static MAPPED: AtomicUsize = AtomicUsize::new(0);

/// Windows' own heap already takes large blocks straight from the OS.
#[cfg(not(unix))]
// SAFETY: every method passes its arguments unchanged to the system
// allocator and returns what it returns.
unsafe impl GlobalAlloc for Pages {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's promises about `layout` are passed on.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's promises about `layout` are passed on.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // SAFETY: `block` came from the system allocator with `layout`.
        unsafe { System.dealloc(block, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: `ptr` came from the system allocator with `layout`, and
        // `new_size` satisfies `GlobalAlloc::realloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// Gives the OS back the pages the system allocator holds freed: for when a
/// scan has finished, whose short-lived buffers (folders being listed,
/// batches of entries) leave it holding memory nothing reuses for a while.
/// Only glibc's allocator can: macOS's `malloc_zone_pressure_relief` gave
/// back nothing (phase 8), as what a scan frees is scattered among what it
/// keeps, not whole pages. True if it gave some back.
pub fn release_freed() -> bool {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: no arguments that point anywhere; glibc frees only what it
        // holds unused, in every arena.
        unsafe { libc::malloc_trim(0) == 1 }
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        false
    }
}

static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// The system allocator, counting.
pub struct Counting;

/// Bytes allocated now.
pub fn now() -> usize {
    NOW.load(Ordering::Relaxed)
}

/// The most bytes allocated at once so far.
pub fn peak() -> usize {
    PEAK.load(Ordering::Relaxed)
}

/// Starts the peak again from what is allocated now, to measure one step.
pub fn reset_peak() {
    PEAK.store(NOW.load(Ordering::Relaxed), Ordering::Relaxed);
}

fn grew(by: usize) {
    let now = NOW.fetch_add(by, Ordering::Relaxed).saturating_add(by);
    PEAK.fetch_max(now, Ordering::Relaxed);
}

// SAFETY: every method passes its arguments unchanged to the system
// allocator and returns what it returns; the counters only watch.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's promises about `layout` are passed on.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            grew(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as for `alloc`.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            grew(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        NOW.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: `ptr` was allocated by this allocator with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // While moving, both blocks exist, so the peak counts both on success.
        grew(new_size);
        // SAFETY: `ptr` was allocated by this allocator with `layout`, and
        // the caller's promises about `new_size` are passed on.
        let moved = unsafe { System.realloc(ptr, layout, new_size) };
        if moved.is_null() {
            // Realloc failed: the old block is still alive and the new one was never made.
            NOW.fetch_sub(new_size, Ordering::Relaxed);
        } else {
            NOW.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        moved
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Writes a known byte at each of `block`'s positions `from..to`.
    ///
    /// # Safety
    ///
    /// `block` must be valid for writes of `to` bytes.
    unsafe fn pattern(block: *mut u8, from: usize, to: usize) {
        for i in from..to {
            // SAFETY: `i` is below `to`, which the caller promises fits.
            unsafe { block.add(i).write((i % 251) as u8) };
        }
    }

    #[test]
    fn a_block_keeps_its_contents_as_it_grows_and_shrinks_across_the_threshold() {
        // Arrange: sizes below, at and above the threshold, so the block
        // moves from the system allocator to the OS's pages, from one
        // mapping to another, and back again.
        let sizes = [16, LARGE - 8, LARGE, 3 * LARGE + 5, 300 * LARGE, 2 * LARGE, 900, 24];
        let before = mapped();
        let mut layout = Layout::from_size_align(sizes[0], 8).expect("a valid layout");
        // SAFETY: a non-zero size; the block is freed below with the
        // layout it has by then.
        let mut block = unsafe { Pages.alloc(layout) };
        // SAFETY: the block holds `sizes[0]` bytes.
        unsafe { pattern(block, 0, sizes[0]) };

        for &size in &sizes[1..] {
            // Act
            // SAFETY: `block` came from `Pages` with `layout`, and `size`
            // is non-zero.
            block = unsafe { Pages.realloc(block, layout, size) };

            // Assert: everything written before the move is still there.
            assert!(!block.is_null());
            // SAFETY: the block holds at least the smaller of the two sizes,
            // all written.
            let kept = unsafe { std::slice::from_raw_parts(block, layout.size().min(size)) };
            assert!(
                kept.iter().enumerate().all(|(i, &b)| b == (i % 251) as u8),
                "from {} to {size}",
                layout.size()
            );
            // SAFETY: the block now holds `size` bytes.
            unsafe { pattern(block, layout.size(), size) };
            layout = Layout::from_size_align(size, 8).expect("a valid layout");
            // What it says it holds from the OS is this block alone.
            let expected = before.map(|b| b + if size >= LARGE { size } else { 0 });
            assert_eq!(mapped(), expected, "at {size}");
        }
        // SAFETY: `block` came from `Pages` with `layout`.
        unsafe { Pages.dealloc(block, layout) };
    }

    #[test]
    fn large_zeroed_blocks_are_zero_and_aligned() {
        // Arrange
        let layout = Layout::from_size_align(LARGE * 2, 4096).expect("a valid layout");

        // Act
        // SAFETY: the layout has a non-zero size, and the block is freed
        // below with the same layout.
        let block = unsafe { Pages.alloc_zeroed(layout) };

        // Assert
        assert!(!block.is_null());
        assert_eq!(block as usize % 4096, 0);
        // SAFETY: `block` holds `layout.size()` initialised bytes.
        let bytes = unsafe { std::slice::from_raw_parts(block, layout.size()) };
        assert!(bytes.iter().all(|&b| b == 0));
        // SAFETY: allocated just above with `layout`.
        unsafe { Pages.dealloc(block, layout) };
    }

    #[cfg(unix)]
    #[test]
    fn the_large_blocks_held_are_counted_until_they_are_freed() {
        // Arrange: a block far larger than the other tests here ever hold.
        let layout = Layout::from_size_align(64 << 20, 8).expect("a valid layout");

        // Act
        // SAFETY: a non-zero size; freed below with the same layout.
        let block = unsafe { Pages.alloc(layout) };
        let held = mapped().expect("counted on unix");
        // SAFETY: allocated just above with `layout`.
        unsafe { Pages.dealloc(block, layout) };
        let freed = mapped().expect("counted on unix");

        // Assert
        assert!(!block.is_null());
        assert!(held >= 64 << 20, "{held} bytes counted while held");
        assert!(freed < 64 << 20, "{freed} bytes counted once freed");
    }
}
