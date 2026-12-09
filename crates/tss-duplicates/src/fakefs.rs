//! Files' contents from a generated tree in memory (`tss-fakefs`), where there
//! is no disk to read: in demo mode, the benchmarks and the tests. Every
//! byte read is counted by the file it came from, so a test can check what
//! was read.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use tss_fakefs::{Content, EntryId, Tree};

use crate::source::{Identity, Opened, Source};

/// A generated tree's files, at the paths a scan of it names them by.
#[derive(Debug)]
pub struct FakeSource {
    sim: Arc<Tree>,
    /// The scanned folder's name, which every path starts with.
    root: Vec<u8>,
    /// No file is read past this many bytes.
    cap: u64,
    read: Mutex<HashMap<EntryId, u64>>,
}

impl FakeSource {
    /// The files of `sim`, scanned as the folder named `root`.
    pub fn new(sim: Arc<Tree>, root: &[u8]) -> FakeSource {
        FakeSource {
            sim,
            root: root.to_vec(),
            cap: u64::MAX,
            read: Mutex::default(),
        }
    }

    /// The same, every file cut at `cap` bytes: generated files claim real
    /// sizes, gigabytes of mostly zeros, too many to hash in a test.
    pub fn capped(mut self, cap: u64) -> FakeSource {
        self.cap = cap;
        self
    }

    /// The bytes read so far, by file.
    pub fn read(&self) -> HashMap<EntryId, u64> {
        self.read
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The file `path` names: its inode, a hard link's being the file it
    /// names, its size and its contents.
    pub fn file(&self, path: &Path) -> Option<(EntryId, u64, Content)> {
        let bytes = tss_scan::names::to_bytes(path.as_os_str());
        let inside = bytes.strip_prefix(self.root.as_slice())?;
        let id = self.sim.find(inside)?;
        let inode = match self.sim.entry(id).kind {
            tss_fakefs::Kind::HardLink(to) => to,
            _ => id,
        };
        let f = self.sim.file(inode)?;
        Some((inode, f.size, f.content.clone()))
    }
}

impl Source for FakeSource {
    type File = (EntryId, u64, Content);

    fn open(&self, path: &Path) -> io::Result<Opened<Self::File>> {
        let f = self
            .file(path)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        Ok(Opened {
            identity: Identity {
                device: tss_fakefs::memfs::DEVICE,
                inode: f.0.index() as u128,
            },
            len: Some(f.1.min(self.cap)),
            // Made up: nothing to remember.
            stamp: None,
            file: f,
        })
    }

    fn read_at(&self, (id, size, content): &mut Self::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let room = self.cap.saturating_sub(offset).min(buf.len() as u64) as usize;
        let n = content.read_at(*size, offset, &mut buf[..room]);
        *self
            .read
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(*id)
            .or_default() += n as u64;
        Ok(n)
    }
}
