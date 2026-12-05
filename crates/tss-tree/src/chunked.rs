//! Arrays that grow a chunk at a time (plan, sections 5.4 and 5.6).
//!
//! A `Vec` that fills up moves everything into a block twice the size, so
//! while it copies it holds three times what it needs; with millions of
//! records that briefly costs tens of megabytes more than the tree itself.
//! A chunked array's first chunk grows like a `Vec` until it holds `N`, so
//! a small array stays small: a folder of three files doesn't reserve a
//! megabyte. Every later chunk is reserved whole, since the array is big by
//! then, and is never moved; the OS backs its pages only as they are
//! written.

use std::ops::{Index, IndexMut};

/// An array of `T` in chunks of `N` (a power of two, so finding a chunk is
/// a shift).
#[derive(Debug)]
pub(crate) struct Chunked<T, const N: usize> {
    chunks: Vec<Vec<T>>,
    len: usize,
}

impl<T, const N: usize> Default for Chunked<T, N> {
    fn default() -> Self {
        Chunked {
            chunks: Vec::new(),
            len: 0,
        }
    }
}

impl<T: Copy, const N: usize> Chunked<T, N> {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn push(&mut self, value: T) {
        const { assert!(N.is_power_of_two(), "a chunk's size is a power of two") };
        if self.len.is_multiple_of(N) {
            self.chunks.push(if self.len == 0 { Vec::new() } else { Vec::with_capacity(N) });
        }
        self.chunks.last_mut().expect("a chunk with room").push(value);
        self.len += 1;
    }

    /// Grows the array to `len`, filling with `fill`. Never shrinks it.
    pub fn grow_to(&mut self, len: usize, fill: T) {
        while self.len < len {
            self.push(fill);
        }
    }

    /// Bytes reserved, the unused part of the last chunk included.
    pub fn memory(&self) -> usize {
        let last = self.chunks.last().map_or(0, Vec::capacity);
        (self.chunks.len().saturating_sub(1) * N + last) * size_of::<T>() + self.chunks.capacity() * size_of::<Vec<T>>()
    }
}

impl<T, const N: usize> Index<usize> for Chunked<T, N> {
    type Output = T;

    fn index(&self, i: usize) -> &T {
        &self.chunks[i / N][i % N]
    }
}

impl<T, const N: usize> IndexMut<usize> for Chunked<T, N> {
    fn index_mut(&mut self, i: usize) -> &mut T {
        &mut self.chunks[i / N][i % N]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_stay_where_they_were_put_across_chunks() {
        // Arrange
        let mut a: Chunked<u32, 4> = Chunked::default();

        // Act
        for i in 0..10 {
            a.push(i * 3);
        }
        a[5] = 99;
        a.grow_to(13, 7);

        // Assert
        let all: Vec<u32> = (0..a.len()).map(|i| a[i]).collect();
        assert_eq!(all, [0, 3, 6, 9, 12, 99, 18, 21, 24, 27, 7, 7, 7]);
        // Three full chunks and a last one holding one value; a Vec of u32
        // starts with room for 4.
        assert_eq!(
            a.memory(),
            (3 * 4 + 4) * 4 + a.chunks.capacity() * size_of::<Vec<u32>>()
        );
    }
}
