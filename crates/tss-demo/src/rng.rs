//! A small seeded random generator (SplitMix64), so the same seed always draws
//! the same demo, with no dependency whose output could change between versions.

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

    /// Uniform in [0, 1).
    pub fn f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform in [lo, hi).
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        if hi <= lo {
            return lo;
        }
        lo + self.next_u64() % (hi - lo)
    }

    pub fn chance(&mut self, p: f64) -> bool {
        self.f64() < p
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.range(0, items.len() as u64) as usize]
    }

    /// A standard normal sample (Box–Muller).
    pub fn normal(&mut self) -> f64 {
        let u1 = self.f64().max(1e-12);
        let u2 = self.f64();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// A log-normal size around `median` bytes, spread by `sigma` (natural log units),
    /// clamped to `[min, max]`.
    pub fn size(&mut self, median: f64, sigma: f64, min: u64, max: u64) -> u64 {
        let v = (median.ln() + sigma * self.normal()).exp();
        (v as u64).clamp(min, max)
    }

    /// A child generator, so one part of the demo does not shift another's draws.
    pub fn fork(&mut self) -> Rng {
        Rng::new(self.next_u64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_sequence() {
        // Arrange
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);

        // Act
        let xs: Vec<u64> = (0..5).map(|_| a.next_u64()).collect();
        let ys: Vec<u64> = (0..5).map(|_| b.next_u64()).collect();

        // Assert
        assert_eq!(xs, ys);
    }

    #[test]
    fn sizes_stay_within_bounds() {
        // Arrange
        let mut r = Rng::new(1);

        // Act
        let sizes: Vec<u64> = (0..10_000).map(|_| r.size(1e6, 3.0, 10, 1 << 30)).collect();

        // Assert
        assert!(sizes.iter().all(|&s| (10..=1 << 30).contains(&s)));
    }
}
