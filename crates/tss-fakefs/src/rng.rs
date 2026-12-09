//! A seeded random number generator whose output never changes.
//!
//! The same seed must give the same tree on every platform and every Rust
//! version, years apart, because a failing test prints its seed for replay.
//! So this is SplitMix64 (Steele, Lea and Flood, 2014), written out here
//! rather than taken from a crate whose output could change between versions.

/// SplitMix64. Cheap to copy and to fork.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[0, 1)`.
    pub fn f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform in `[lo, hi)`; `lo` when the range is empty.
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        if hi <= lo {
            return lo;
        }
        lo + self.next_u64() % (hi - lo)
    }

    /// True with probability `p`.
    pub fn chance(&mut self, p: f64) -> bool {
        self.f64() < p
    }

    /// One item of a non-empty slice.
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.range(0, items.len() as u64) as usize]
    }

    /// One item of a non-empty slice of `(item, weight)`, chosen in
    /// proportion to the weights.
    pub fn weighted<'a, T>(&mut self, items: &'a [(T, u32)]) -> &'a T {
        let total: u64 = items.iter().map(|(_, w)| u64::from(*w)).sum();
        let mut x = self.range(0, total);
        for (item, w) in items {
            if x < u64::from(*w) {
                return item;
            }
            x -= u64::from(*w);
        }
        &items[items.len() - 1].0
    }

    /// A standard normal sample (Box–Muller).
    pub fn normal(&mut self) -> f64 {
        let u1 = self.f64().max(1e-12);
        let u2 = self.f64();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// A log-normal size around `median` bytes, spread by `sigma` in natural-log
    /// units, kept within `[min, max]`. File sizes are heavy-tailed this way
    /// (research 04).
    pub fn size(&mut self, median: f64, sigma: f64, min: u64, max: u64) -> u64 {
        let v = (median.ln() + sigma * self.normal()).exp();
        (v as u64).clamp(min, max)
    }

    /// A new generator seeded from this one, so one part of a tree can change
    /// how many draws it makes without shifting every part after it.
    pub fn fork(&mut self) -> Rng {
        Rng::new(self.next_u64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sequence_for_a_seed_never_changes() {
        // Arrange: the first draws for seed 0, as SplitMix64 defines them
        // (state starts at the seed xor the golden ratio).
        let mut r = Rng::new(0);

        // Act
        let got: Vec<u64> = (0..3).map(|_| r.next_u64()).collect();

        // Assert: pinned, so a change to the generator can't slip through.
        assert_eq!(
            got,
            [0x6E78_9E6A_A1B9_65F4, 0x06C4_5D18_8009_454F, 0xF88B_B8A8_724C_81EC]
        );
    }

    #[test]
    fn ranges_stay_within_their_bounds() {
        // Arrange
        let mut r = Rng::new(7);

        // Act
        let draws: Vec<u64> = (0..10_000).map(|_| r.range(3, 9)).collect();

        // Assert
        assert!(draws.iter().all(|&x| (3..9).contains(&x)));
        assert!((3..9).all(|v| draws.contains(&v)), "every value turns up");
    }

    #[test]
    fn weighted_choice_never_picks_a_zero_weight() {
        // Arrange
        let mut r = Rng::new(11);

        // Act
        let items = [('a', 0), ('b', 3), ('c', 0), ('d', 1)];
        let picks: Vec<char> = (0..5_000).map(|_| *r.weighted(&items)).collect();

        // Assert
        assert!(picks.iter().all(|&c| c == 'b' || c == 'd'), "{picks:?}");
        assert!(picks.contains(&'b') && picks.contains(&'d'));
    }

    #[test]
    fn sizes_stay_within_their_bounds() {
        // Arrange
        let mut r = Rng::new(1);

        // Act
        let sizes: Vec<u64> = (0..10_000).map(|_| r.size(1e6, 3.0, 10, 1 << 30)).collect();

        // Assert
        assert!(sizes.iter().all(|&s| (10..=1 << 30).contains(&s)));
    }
}
