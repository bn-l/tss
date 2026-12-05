//! Names stored back to back, each after its length, with every 64th name's
//! offset recorded, so finding a name reads at most 63 lengths (plan,
//! section 5.4). Phase 8 compresses full blocks of them.

/// A name's length takes one byte, or three for names of 255 bytes or more
/// (Windows names, stored as UTF-16, run to 510).
const LONG: u8 = 255;

#[derive(Debug, Default)]
pub(crate) struct Names {
    bytes: Vec<u8>,
    marks: Vec<u32>,
    count: u32,
}

impl Names {
    /// Stores `name`, returning its index.
    pub fn push(&mut self, name: &[u8]) -> u32 {
        if self.count.is_multiple_of(64) {
            self.marks
                .push(u32::try_from(self.bytes.len()).expect("less than 4 GiB of names"));
        }
        match u8::try_from(name.len()) {
            Ok(len) if len < LONG => self.bytes.push(len),
            _ => {
                self.bytes.push(LONG);
                let len = u16::try_from(name.len()).expect("a name is shorter than 64 KiB");
                self.bytes.extend_from_slice(&len.to_le_bytes());
            }
        }
        self.bytes.extend_from_slice(name);
        self.count += 1;
        self.count - 1
    }

    pub fn get(&self, index: u32) -> &[u8] {
        let mut at = self.marks[(index / 64) as usize] as usize;
        for _ in 0..index % 64 {
            let (len, head) = self.length(at);
            at += head + len;
        }
        let (len, head) = self.length(at);
        &self.bytes[at + head..at + head + len]
    }

    /// A name's length at `at`, and how many bytes it took.
    fn length(&self, at: usize) -> (usize, usize) {
        match self.bytes[at] {
            LONG => (
                usize::from(u16::from_le_bytes([self.bytes[at + 1], self.bytes[at + 2]])),
                3,
            ),
            len => (usize::from(len), 1),
        }
    }

    /// Bytes held, spare capacity included.
    pub fn memory(&self) -> usize {
        self.bytes.capacity() + self.marks.capacity() * 4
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
}
