//! Names stored back to back, each after its length, in blocks of up to 64
//! KiB (plan, section 5.4). Every 64th name's position is recorded, so
//! finding a name reads at most 63 lengths. A name never spans two blocks,
//! so phase 8 can compress each full block on its own. The first block
//! grows as names arrive, so a store of a few names stays a few bytes; every
//! later block is reserved whole, and none is ever moved.

/// A name's length takes one byte, or three for names of 255 bytes or more
/// (Windows names, stored as UTF-16, run to 510).
const LONG: u8 = 255;

/// Bytes in a block.
const BLOCK: usize = 1 << 16;

#[derive(Debug, Default)]
pub(crate) struct Names {
    blocks: Vec<Vec<u8>>,
    /// Where every 64th name starts: its block, and its offset there.
    marks: Vec<(u32, u16)>,
    count: u32,
}

impl Names {
    /// Stores `name`, returning its index.
    pub fn push(&mut self, name: &[u8]) -> u32 {
        let head = if name.len() < usize::from(LONG) { 1 } else { 3 };
        let full = self.blocks.last().is_none_or(|b| b.len() + head + name.len() > BLOCK);
        if full {
            let first = self.blocks.is_empty();
            self.blocks.push(if first { Vec::new() } else { Vec::with_capacity(BLOCK) });
        }
        let block = self.blocks.len() - 1;
        let bytes = &mut self.blocks[block];
        // Grow by doubling, as a Vec does, but never past a block.
        if bytes.capacity() - bytes.len() < head + name.len() {
            let grown = (bytes.capacity() * 2).max(bytes.len() + head + name.len()).min(BLOCK);
            bytes.reserve_exact(grown - bytes.len());
        }
        if self.count.is_multiple_of(64) {
            let block = u32::try_from(block).expect("fewer than 2^32 blocks of names");
            let at = u16::try_from(bytes.len()).expect("a block holds 64 KiB");
            self.marks.push((block, at));
        }
        match u8::try_from(name.len()) {
            Ok(len) if len < LONG => bytes.push(len),
            _ => {
                bytes.push(LONG);
                let len = u16::try_from(name.len()).expect("a name is shorter than 64 KiB");
                bytes.extend_from_slice(&len.to_le_bytes());
            }
        }
        bytes.extend_from_slice(name);
        self.count += 1;
        self.count - 1
    }

    pub fn get(&self, index: u32) -> &[u8] {
        let (block, at) = self.marks[(index / 64) as usize];
        let (mut block, mut at) = (block as usize, usize::from(at));
        let mut skip = index % 64;
        loop {
            // A name that didn't fit at the end of a block starts the next.
            if at == self.blocks[block].len() {
                block += 1;
                at = 0;
            }
            let (len, head) = length(&self.blocks[block], at);
            if skip == 0 {
                return &self.blocks[block][at + head..at + head + len];
            }
            at += head + len;
            skip -= 1;
        }
    }

    /// Bytes reserved: the blocks, the unused end of the last included,
    /// and the marks.
    pub fn memory(&self) -> usize {
        self.blocks.iter().map(Vec::capacity).sum::<usize>() + self.marks.capacity() * size_of::<(u32, u16)>()
    }
}

/// A name's length at `at` in `bytes`, and how many bytes it took.
fn length(bytes: &[u8], at: usize) -> (usize, usize) {
    match bytes[at] {
        LONG => (usize::from(u16::from_le_bytes([bytes[at + 1], bytes[at + 2]])), 3),
        len => (usize::from(len), 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_comes_back_whatever_its_length_and_position() {
        // Arrange: lengths around the one- and three-byte boundary, across
        // several marks.
        let names: Vec<Vec<u8>> = (0..300u32)
            .map(|i| vec![b'a' + (i % 26) as u8; (i as usize * 7) % 520])
            .collect();
        let mut store = Names::default();

        // Act
        let indices: Vec<u32> = names.iter().map(|n| store.push(n)).collect();

        // Assert
        assert_eq!(indices, (0..300).collect::<Vec<_>>());
        for (i, n) in names.iter().enumerate() {
            assert_eq!(store.get(i as u32), n.as_slice(), "name {i}");
        }
    }

    #[test]
    fn names_that_dont_fit_at_a_blocks_end_start_the_next_and_are_still_found() {
        // Arrange: enough long names to fill several 64 KiB blocks, none
        // of them dividing a block evenly.
        let names: Vec<Vec<u8>> = (0..1_000u32)
            .map(|i| vec![(i % 251) as u8; 300 + (i as usize % 211)])
            .collect();
        let mut store = Names::default();

        // Act
        for n in &names {
            store.push(n);
        }

        // Assert
        assert!(store.blocks.len() > 5, "the names span several blocks");
        assert!(
            store.blocks.iter().all(|b| b.capacity() <= BLOCK),
            "no block grows past its size"
        );
        for (i, n) in names.iter().enumerate() {
            assert_eq!(store.get(i as u32), n.as_slice(), "name {i}");
        }
    }
}
