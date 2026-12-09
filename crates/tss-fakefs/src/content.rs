//! What a generated file contains.
//!
//! A seeded file starts with a header of random bytes drawn from its seed and
//! is zeros after that. On disk the zeros are a hole, so a file can report
//! hundreds of gigabytes while using one block. Two files hold the same bytes
//! exactly when they have the same seed and size, so planted duplicates copy
//! their original's seed, and nothing else is identical by accident.

use crate::rng::Rng;

/// Length of the random header at the start of a seeded file. One 4 KiB block,
/// so the header costs no more disk than any non-empty file does.
pub const HEADER_LEN: u64 = 4096;

/// The bytes of a file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Content {
    /// A random header from this seed, then zeros.
    Seeded(u64),
    /// Exactly these bytes, for files whose contents matter, such as a
    /// `CACHEDIR.TAG` that must carry its signature.
    Text(Box<[u8]>),
}

impl Content {
    /// Fills `buf` with the bytes of a `size`-byte file from `offset` on.
    /// Bytes past the end of the file are left as they are; the number of
    /// bytes filled is returned.
    pub fn read_at(&self, size: u64, offset: u64, buf: &mut [u8]) -> usize {
        let end = size.min(offset.saturating_add(buf.len() as u64));
        if offset >= end {
            return 0;
        }
        let n = (end - offset) as usize;
        let out = &mut buf[..n];
        match self {
            Content::Text(bytes) => {
                let start = offset as usize;
                out.copy_from_slice(&bytes[start..start + n]);
            }
            Content::Seeded(seed) => {
                out.fill(0);
                if offset < HEADER_LEN {
                    let header = header(*seed, size);
                    let from = offset as usize;
                    let to = (end.min(HEADER_LEN)) as usize;
                    out[..to - from].copy_from_slice(&header[from..to]);
                }
            }
        }
        n
    }

    /// The bytes that aren't zero: the whole of a text, or a seeded file's
    /// header. Everything after them is zeros, up to the file's size.
    pub fn leading(&self, size: u64) -> Vec<u8> {
        match self {
            Content::Text(bytes) => bytes.to_vec(),
            Content::Seeded(seed) => header(*seed, size),
        }
    }
}

/// The header of a seeded `size`-byte file: `min(size, HEADER_LEN)` bytes.
fn header(seed: u64, size: u64) -> Vec<u8> {
    let len = size.min(HEADER_LEN) as usize;
    let mut r = Rng::new(seed);
    let mut out = Vec::with_capacity(len.next_multiple_of(8));
    while out.len() < len {
        out.extend_from_slice(&r.next_u64().to_le_bytes());
    }
    out.truncate(len);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(c: &Content, size: u64) -> Vec<u8> {
        let mut buf = vec![0xAA; size as usize];
        let n = c.read_at(size, 0, &mut buf);
        assert_eq!(n as u64, size);
        buf
    }

    #[test]
    fn a_seeded_file_is_its_header_then_zeros() {
        // Arrange
        let c = Content::Seeded(42);

        // Act
        let bytes = whole(&c, 10_000);

        // Assert
        assert_eq!(&bytes[..HEADER_LEN as usize], c.leading(10_000).as_slice());
        assert!(bytes[HEADER_LEN as usize..].iter().all(|&b| b == 0));
        assert!(bytes[..64].iter().any(|&b| b != 0), "the header is random, not zeros");
    }

    #[test]
    fn reading_in_pieces_gives_the_same_bytes_as_reading_at_once() {
        // Arrange
        let c = Content::Seeded(7);
        let size = 9_000;
        let want = whole(&c, size);

        // Act: odd-sized reads that straddle the end of the header.
        let mut got = Vec::new();
        let mut offset = 0;
        while offset < size {
            let mut buf = [0u8; 1_000];
            let n = c.read_at(size, offset, &mut buf);
            got.extend_from_slice(&buf[..n]);
            offset += n as u64;
        }

        // Assert
        assert_eq!(got, want);
    }

    #[test]
    fn reads_past_the_end_fill_nothing() {
        // Arrange
        let c = Content::Text(b"Signature: x".to_vec().into_boxed_slice());
        let mut buf = [9u8; 4];

        // Act
        let n = c.read_at(12, 12, &mut buf);

        // Assert
        assert_eq!(n, 0);
        assert_eq!(buf, [9; 4]);
    }

    #[test]
    fn same_seed_and_size_is_the_same_file_and_anything_else_differs() {
        // Arrange
        let (a, b, c) = (Content::Seeded(1), Content::Seeded(1), Content::Seeded(2));

        // Act
        let (aa, bb, cc) = (whole(&a, 5_000), whole(&b, 5_000), whole(&c, 5_000));

        // Assert
        assert_eq!(aa, bb);
        assert_ne!(aa, cc);
    }

    #[test]
    fn a_short_file_is_a_prefix_of_a_longer_one_with_the_same_seed() {
        // Arrange: the header doesn't depend on the size, so a file cut short
        // is still its original's beginning.
        let c = Content::Seeded(3);

        // Act
        let (short, long) = (whole(&c, 100), whole(&c, 5_000));

        // Assert
        assert_eq!(short, long[..100]);
    }
}
