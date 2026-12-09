//! Arrays that grow a chunk at a time (plan, sections 5.4 and 5.6).
//!
//! A `Vec` that fills up moves everything into a block twice the size, so
//! while it copies it holds three times what it needs; with millions of
//! records that briefly costs tens of megabytes more than the tree itself.
//! A chunked array's first chunk grows like a `Vec` until it holds `N`, so
//! a small array stays small: a folder of three files doesn't reserve a
//! megabyte. Every later chunk is reserved whole and never moved. The `tss`
//! binary takes blocks of 64 KiB and more straight from the OS (`tss-os`'s
//! `Pages`), which backs a page only once it is written, so the unused end
//! of the last chunk costs address space, not memory.
//!
//! **Chunks can be shared with a clone** (PLAN_responsive-interface.md,
//! section 2.1, through [`Part`]): [`Chunked::share`] costs a pointer a
//! chunk, and a chunk is copied only when one of the arrays sharing it
//! writes to it. So a clone of a tree of millions of records, for a worker
//! to read whole, costs a few hundred pointer copies; while it lives the
//! tree it came from pays for each chunk it changes, once; and an array
//! nothing shares is written as fast as a plain one.

use std::ops::{Index, IndexMut};

use crate::part::Part;

/// An array of `T` in chunks of `N` (a power of two, so finding a chunk is
/// a shift). Cloned, it is copied whole; [`Chunked::share`] shares it.
#[derive(Debug, Clone)]
pub(crate) struct Chunked<T, const N: usize> {
    chunks: Vec<Part<Vec<T>>>,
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

    /// The value at `i`, if there is one.
    pub fn get(&self, i: usize) -> Option<T> {
        (i < self.len).then(|| self[i])
    }

    /// Chunk `i`, to write to: copied first if a clone shares it.
    #[inline]
    fn chunk_mut(&mut self, i: usize) -> &mut Vec<T> {
        self.chunks[i].get_mut()
    }

    /// The same values for a clone, sharing every chunk with this array.
    pub fn share(&mut self) -> Chunked<T, N> {
        Chunked {
            chunks: self.chunks.iter_mut().map(Part::share).collect(),
            len: self.len,
        }
    }

    pub fn push(&mut self, value: T) {
        self.extend_from_slice(&[value]);
    }

    pub fn extend_from_slice(&mut self, mut values: &[T]) {
        const { assert!(N.is_power_of_two(), "a chunk's size is a power of two") };
        while !values.is_empty() {
            if self.len.is_multiple_of(N) {
                let first = self.chunks.is_empty();
                self.chunks
                    .push(Part::Own(if first { Vec::new() } else { Vec::with_capacity(N) }));
            }
            let last = self.chunk_mut(self.chunks.len() - 1);
            let (now, rest) = values.split_at(values.len().min(N - last.len()));
            // Only the first chunk is ever short of room. It grows by
            // doubling, as a Vec does, but never past `N`.
            if last.capacity() - last.len() < now.len() {
                let grown = (last.capacity() * 2).max(last.len() + now.len()).max(4).min(N);
                last.reserve_exact(grown - last.len());
            }
            last.extend_from_slice(now);
            self.len += now.len();
            values = rest;
        }
    }

    /// Moves `other`'s values to the end of this array, freeing each of its
    /// chunks as soon as it is copied, so the two never both hold all of
    /// them.
    pub fn append<const M: usize>(&mut self, other: Chunked<T, M>) {
        for chunk in &other.chunks {
            self.extend_from_slice(chunk.get());
        }
    }

    /// Moves `other`'s chunks to the end of this array as they are, which
    /// costs nothing per value: this array must end at a chunk's end.
    ///
    /// # Panics
    ///
    /// If it doesn't.
    pub fn append_chunks(&mut self, other: Chunked<T, N>) {
        assert!(self.len.is_multiple_of(N), "the array ends part way through a chunk");
        self.chunks.extend(other.chunks);
        self.len += other.len;
    }

    /// Rearranges the values in place so that position `i` holds the value
    /// that was at `order[i]`. `order` must be a permutation of the indices;
    /// it is used up.
    pub fn permute(&mut self, order: &mut [u32]) {
        const DONE: u32 = u32::MAX;
        assert_eq!(order.len(), self.len, "one place for every value");
        // Each cycle of the permutation is followed once, holding only the
        // value its first move overwrites.
        for start in 0..order.len() {
            if order[start] == DONE {
                continue;
            }
            let held = self[start];
            let mut at = start;
            loop {
                let from = order[at] as usize;
                order[at] = DONE;
                if from == start {
                    self[at] = held;
                    break;
                }
                self[at] = self[from];
                at = from;
            }
        }
    }

    /// The index of the first value for which `pred` is false, in an array
    /// where it is true of a prefix, as [`slice::partition_point`].
    pub fn partition_point(&self, pred: impl Fn(&T) -> bool) -> usize {
        let (mut low, mut high) = (0, self.len);
        while low < high {
            let mid = low + (high - low) / 2;
            if pred(&self[mid]) {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        low
    }

    /// Grows the array to `len`, filling with `fill`. Never shrinks it.
    pub fn grow_to(&mut self, len: usize, fill: T) {
        while self.len < len {
            self.push(fill);
        }
    }

    /// Frees every chunk wholly before `index`, reclaiming its memory while
    /// keeping indices at or after `index` valid.
    pub fn drop_chunks_before(&mut self, index: usize) {
        let up_to = (index / N).min(self.chunks.len());
        for chunk in &mut self.chunks[..up_to] {
            if !chunk.get().is_empty() || chunk.get().capacity() > 0 {
                *chunk = Part::default();
            }
        }
    }

    /// Bytes reserved, the unused end of the last chunk included; a chunk a
    /// clone shares counts in full for each.
    pub fn memory(&self) -> usize {
        self.chunks.iter().map(|c| c.get().capacity()).sum::<usize>() * size_of::<T>()
            + self.chunks.capacity() * size_of::<Part<Vec<T>>>()
    }
}

impl<T: Copy, const N: usize> Index<usize> for Chunked<T, N> {
    type Output = T;

    #[inline]
    fn index(&self, i: usize) -> &T {
        &self.chunks[i / N].get()[i % N]
    }
}

impl<T: Copy, const N: usize> IndexMut<usize> for Chunked<T, N> {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut T {
        &mut self.chunk_mut(i / N)[i % N]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values<const N: usize>(a: &Chunked<u32, N>) -> Vec<u32> {
        (0..a.len()).map(|i| a[i]).collect()
    }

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
        assert_eq!(values(&a), [0, 3, 6, 9, 12, 99, 18, 21, 24, 27, 7, 7, 7]);
        // Four chunks of four, the last holding one value.
        assert_eq!(
            a.memory(),
            4 * 4 * 4 + a.chunks.capacity() * size_of::<Part<Vec<u32>>>()
        );
    }

    #[test]
    fn a_small_array_stays_small_and_its_first_chunk_stops_at_n() {
        // Arrange
        let mut small: Chunked<u32, 1024> = Chunked::default();
        let mut grown: Chunked<u32, 1024> = Chunked::default();
        grown.push(1);

        // Act: three values; then a run that would carry a doubling Vec
        // past the chunk size.
        small.extend_from_slice(&[1, 2, 3]);
        grown.extend_from_slice(&[2; 700]);
        grown.extend_from_slice(&[3; 700]);

        // Assert
        assert_eq!(small.chunks[0].get().capacity(), 4);
        assert_eq!(grown.chunks[0].get().capacity(), 1024);
        assert_eq!(grown.len(), 1401);
    }

    #[test]
    fn appending_moves_every_value_across_chunk_sizes() {
        // Arrange: chunks of 4 receiving chunks of 2, from a partly filled
        // last chunk, so the two never line up.
        let mut a: Chunked<u32, 4> = Chunked::default();
        a.extend_from_slice(&[1, 2, 3]);
        let mut b: Chunked<u32, 2> = Chunked::default();
        b.extend_from_slice(&[10, 11, 12, 13, 14]);

        // Act
        a.append(b);

        // Assert
        assert_eq!(values(&a), [1, 2, 3, 10, 11, 12, 13, 14]);
        assert_eq!(a.chunks.iter().map(|c| c.get().len()).collect::<Vec<_>>(), [4, 4]);
    }

    #[test]
    fn permuting_puts_each_value_where_the_order_says() {
        // Arrange: a permutation with a fixed point, a 2-cycle and a longer
        // cycle, across chunks.
        let mut a: Chunked<u32, 2> = Chunked::default();
        a.extend_from_slice(&[100, 101, 102, 103, 104, 105, 106]);
        let order = [3, 1, 6, 0, 2, 5, 4];
        let mut used = order;

        // Act
        a.permute(&mut used);

        // Assert
        assert_eq!(values(&a), order.map(|i| 100 + i));
    }

    #[test]
    fn partition_point_matches_a_slices() {
        // Arrange
        let mut a: Chunked<u32, 4> = Chunked::default();
        let sorted: Vec<u32> = (0..23).map(|i| i * 2).collect();
        a.extend_from_slice(&sorted);

        for probe in [0, 1, 2, 21, 44, 45, 100] {
            // Act
            let found = a.partition_point(|&v| v < probe);

            // Assert
            assert_eq!(found, sorted.partition_point(|&v| v < probe), "probe {probe}");
        }
    }

    #[test]
    fn a_clone_keeps_its_values_while_the_original_changes_and_only_the_chunk_written_is_copied() {
        // Arrange: three chunks of four.
        let mut a: Chunked<u32, 4> = Chunked::default();
        a.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

        // Act: a clone, then the original writes to its middle chunk and
        // grows a fourth.
        let clone = a.share();
        a[5] = 50;
        a.push(13);

        // Assert
        assert_eq!(values(&clone), [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        assert_eq!(values(&a), [1, 2, 3, 4, 5, 50, 7, 8, 9, 10, 11, 12, 13]);
        let shared: Vec<bool> = (0..3)
            .map(|i| std::ptr::eq(a.chunks[i].get().as_ptr(), clone.chunks[i].get().as_ptr()))
            .collect();
        assert_eq!(shared, [true, false, true], "only the chunk written to is copied");
    }

    #[test]
    fn whole_chunks_move_across_and_the_array_grows_on_after_them() {
        // Arrange: two full chunks, and an array of a chunk and a half.
        let mut a: Chunked<u32, 4> = Chunked::default();
        a.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let mut b: Chunked<u32, 4> = Chunked::default();
        b.extend_from_slice(&[10, 11, 12, 13, 14, 15]);

        // Act
        a.append_chunks(b);
        a.extend_from_slice(&[20, 21, 22]);

        // Assert
        assert_eq!(values(&a), [1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 14, 15, 20, 21, 22]);
        assert_eq!(
            a.chunks.iter().map(|c| c.get().len()).collect::<Vec<_>>(),
            [4, 4, 4, 4, 1]
        );
    }
}
