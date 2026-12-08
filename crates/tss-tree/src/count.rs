//! How many records the tree's passes over every hard-linked file visit, for
//! the tests that check the work a change does stays in proportion to it
//! (PLAN_responsive-interface.md, section 0.3). Only test builds, and those
//! of crates asking for the `counting` feature, count; others compile it
//! away.

#[cfg(any(test, feature = "counting"))]
thread_local! {
    static VISITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// `n` more records visited, on this thread.
#[inline]
pub(crate) fn visit(n: usize) {
    #[cfg(any(test, feature = "counting"))]
    VISITS.with(|v| v.set(v.get() + n as u64));
    #[cfg(not(any(test, feature = "counting")))]
    let _ = n;
}

/// Records visited on this thread since it last reset.
#[cfg(any(test, feature = "counting"))]
pub fn visits() -> u64 {
    VISITS.with(std::cell::Cell::get)
}

/// Starts counting again from nothing, on this thread.
#[cfg(any(test, feature = "counting"))]
pub fn reset() {
    VISITS.with(|v| v.set(0));
}
