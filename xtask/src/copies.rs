//! A tree of real copies, for timing duplicate finders on what a disk
//! holds: the fixture's files are mostly holes, read back as zeros from
//! memory, which times hashing alone. Here every byte is written, from a
//! seeded generator, and every copy is written again rather than cloned, so
//! each one is read from the disk.
//!
//! About 7.7 GB, in groups that each test one thing:
//! - `pairs`: 12 files of 64 MiB, each with a copy;
//! - `same-size`: 12 more of 64 MiB, all different, rejected at their start;
//! - `middle`: 2 pairs of 512 MiB that differ in one byte in the middle;
//! - `end`: 2 pairs of 256 MiB that differ in their last byte;
//! - `small` and `small-copy`: 400 files of 1 to 3 MiB, and a copy of the
//!   folder;
//! - `decoys`: 200 files the size of one in `small`, with other bytes.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use eyre::{Result, WrapErr};
use tss_fakefs::Rng;

/// The folder's name in `fixtures/`.
pub const NAME: &str = "copies";

const MIB: u64 = 1 << 20;

/// Bytes generated and written at a time.
const CHUNK: usize = 4 << 20;

/// One file to write: where, how long, the seed of its bytes, and the one
/// byte, if any, that differs from the others with that seed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub path: PathBuf,
    pub len: u64,
    pub seed: u64,
    pub flip: Option<u64>,
}

/// The files of the tree for `seed`.
pub fn plan(seed: u64) -> Vec<Planned> {
    let mut rng = Rng::new(seed);
    let mut files = Vec::new();
    let mut add = |path: String, len: u64, seed: u64, flip: Option<u64>| {
        files.push(Planned {
            path: path.into(),
            len,
            seed,
            flip,
        });
    };
    for i in 0..12 {
        let s = rng.next_u64();
        add(format!("pairs/{i:02}-a.bin"), 64 * MIB, s, None);
        add(format!("pairs/{i:02}-b.bin"), 64 * MIB, s, None);
    }
    for i in 0..12 {
        add(format!("same-size/{i:02}.bin"), 64 * MIB, rng.next_u64(), None);
    }
    for (group, len, at) in [("middle", 512 * MIB, 256 * MIB), ("end", 256 * MIB, 256 * MIB - 1)] {
        for i in 0..2 {
            let s = rng.next_u64();
            add(format!("{group}/{i}-a.bin"), len, s, None);
            add(format!("{group}/{i}-b.bin"), len, s, Some(at));
        }
    }
    let mut small = Vec::new();
    for i in 0..400 {
        let (len, s) = (rng.range(MIB, 3 * MIB), rng.next_u64());
        add(format!("small/{i:03}.bin"), len, s, None);
        add(format!("small-copy/{i:03}.bin"), len, s, None);
        small.push(len);
    }
    for i in 0..200 {
        let len = *rng.pick(&small);
        add(format!("decoys/{i:03}.bin"), len, rng.next_u64(), None);
    }
    files
}

/// Writes the tree for `seed` into `fixtures/copies`, replacing any there.
/// Returns its folder, and how many files and bytes it holds.
pub fn make(seed: u64) -> Result<(PathBuf, (usize, u64))> {
    let files = plan(seed);
    crate::fixture::replace(NAME, |dir| {
        fs::create_dir(dir).wrap_err_with(|| format!("making {}", dir.display()))?;
        for f in &files {
            let parent = dir.join(&f.path);
            let parent = parent.parent().expect("a planned file sits in a folder");
            fs::create_dir_all(parent).wrap_err_with(|| format!("making {}", parent.display()))?;
        }
        let next = AtomicUsize::new(0);
        let workers = std::thread::available_parallelism().map_or(4, |n| n.get());
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    s.spawn(|| -> Result<()> {
                        while let Some(f) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                            write(&dir.join(&f.path), f)?;
                        }
                        Ok(())
                    })
                })
                .collect();
            handles
                .into_iter()
                .try_for_each(|h| h.join().expect("a writer doesn't panic"))
        })?;
        Ok((files.len(), files.iter().map(|f| f.len).sum()))
    })
}

/// Writes `f`'s bytes to `path`: its seed's generator's output, the flipped
/// byte inverted.
fn write(path: &Path, f: &Planned) -> Result<()> {
    let mut out = File::create(path).wrap_err_with(|| format!("creating {}", path.display()))?;
    let mut rng = Rng::new(f.seed);
    let mut buf = vec![0u8; CHUNK];
    let mut at = 0u64;
    while at < f.len {
        let n = usize::try_from(f.len - at).map_or(CHUNK, |left| left.min(CHUNK));
        for word in buf[..n].chunks_mut(8) {
            word.copy_from_slice(&rng.next_u64().to_le_bytes()[..word.len()]);
        }
        if let Some(i) = f.flip.and_then(|flip| flip.checked_sub(at)).filter(|&i| i < n as u64) {
            buf[i as usize] ^= 0xFF;
        }
        out.write_all(&buf[..n])
            .wrap_err_with(|| format!("writing {}", path.display()))?;
        at += n as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plan_is_about_eight_gigabytes_of_pairs_near_pairs_and_decoys_and_never_changes_for_a_seed() {
        // Arrange / Act
        let files = plan(1);
        let bytes: u64 = files.iter().map(|f| f.len).sum();

        // Assert: the size asked for, the same plan twice, and each group as
        // its name says.
        assert!((7_000_000_000..8_000_000_000).contains(&bytes), "{bytes} bytes");
        assert_eq!(files, plan(1));
        let seeds = |dir: &str| -> Vec<(u64, Option<u64>)> {
            files
                .iter()
                .filter(|f| f.path.starts_with(dir))
                .map(|f| (f.seed, f.flip))
                .collect()
        };
        assert!(seeds("pairs").chunks(2).all(|p| p[0] == p[1]));
        assert!(seeds("middle").chunks(2).all(|p| p[0].0 == p[1].0 && p[1].1.is_some()));
        assert_eq!(seeds("small"), seeds("small-copy"));
        let same = seeds("same-size");
        assert!(same.iter().all(|s| same.iter().filter(|t| t == &s).count() == 1));
    }

    #[test]
    fn a_flipped_byte_is_the_only_difference_and_a_copy_is_byte_for_byte_the_same() {
        // Arrange: a pair and its near copy, longer than a chunk, flipped
        // past the first chunk.
        let dir = tempfile::tempdir().unwrap();
        let len = CHUNK as u64 + 1001;
        let plain = Planned {
            path: "a".into(),
            len,
            seed: 7,
            flip: None,
        };
        let flipped = Planned {
            flip: Some(len - 3),
            ..plain.clone()
        };

        // Act
        write(&dir.path().join("a"), &plain).unwrap();
        write(&dir.path().join("b"), &plain).unwrap();
        write(&dir.path().join("c"), &flipped).unwrap();

        // Assert
        let [a, b, c] = ["a", "b", "c"].map(|n| fs::read(dir.path().join(n)).unwrap());
        assert_eq!(a.len() as u64, len);
        assert_eq!(a, b);
        let differ: Vec<usize> = (0..a.len()).filter(|&i| a[i] != c[i]).collect();
        assert_eq!(differ, [len as usize - 3]);
    }
}
