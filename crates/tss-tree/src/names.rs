//! Names stored back to back, each after its length, in blocks of up to 64
//! KiB (plan, section 5.4). Every 64th name's position is recorded, so
//! finding a name reads at most 63 lengths. A name never spans two blocks.
//! As with chunked arrays (`chunked.rs`), the first block grows as names
//! arrive, so a store of a few names stays a few bytes, and every later
//! block is reserved whole.
//!
//! **Packed stores** (file names) compress each block with zstd as the next
//! starts: real names shrink to 25–38% of their size (phase 2), the large
//! fixture's to 35%. A packed block is read through a small cache of
//! decompressed blocks, each shared with the names read from it, so a walk
//! over every name holds a few blocks at a time, never all of them.
//! Folder names, and those of a folder being listed, are few or brief, and
//! stay plain.

use std::sync::{Arc, Mutex, PoisonError};

use rayon::prelude::*;

use crate::chunked::Chunked;
use crate::part::Part;
use crate::snapshot::Invalid;

/// A name's length takes one byte, or three for names of 255 bytes or more
/// (Windows names, stored as UTF-16, run to 510).
const LONG: u8 = 255;

/// Bytes in a block.
const BLOCK: usize = 1 << 16;

/// Longest name a block can hold (leaving 3 bytes for the length prefix).
pub(crate) const MAX_NAME_LEN: usize = BLOCK - 3;

/// Decompressed blocks a packed store keeps for reading: 4 MiB at most.
/// Visible rows touch tens of blocks a frame.
const CACHED: usize = 64;

/// zstd's level for a full block: level 1 was hardly quicker (454 MB/s
/// against 418, on the large fixture's names) and packed less well.
const LEVEL: i32 = 3;

#[derive(Debug, Clone)]
enum Block {
    Plain(Vec<u8>),
    /// Full, and plain until the thread packing it hands its compressed
    /// copy back ([`Names::pack_aside`]): read as a plain block meanwhile.
    Sealed(Arc<[u8]>),
    Packed(Box<[u8]>),
}

impl Default for Block {
    fn default() -> Block {
        Block::Plain(Vec::new())
    }
}

/// Marks a chunk: 64 Ki of them, for 4 Mi names.
const MARKS: usize = 1 << 16;

/// Blocks' first names a chunk.
const STARTS: usize = 1 << 14;

/// A store of names. [`Names::share`] gives a clone sharing its blocks and
/// marks, a block copied only when one of them writes to it: only the last
/// block is ever written (PLAN_responsive-interface.md, section 2.1).
#[derive(Debug, Default)]
pub(crate) struct Names {
    blocks: Vec<Part<Block>>,
    /// Where every 64th name starts: its block, and its offset there.
    marks: Chunked<(u32, u16), MARKS>,
    /// Each block's first name.
    starts: Chunked<u32, STARTS>,
    count: u32,
    /// Blocks decompressed for reading, for a packed store; none for a
    /// plain one.
    cache: Option<Mutex<Cache>>,
    /// A packed store's own number, for [`LAST`].
    id: u64,
    /// The thread compressing its full blocks, where they are packed aside.
    packer: Option<Packer>,
}

/// A block handed to the packing thread: its store's number, its index,
/// and its bytes, plain going and packed coming back.
type ToPack = (u64, usize, Arc<[u8]>);
type PackedBlock = (u64, usize, Box<[u8]>);

/// The thread compressing a store's full blocks of names (PLAN_responsive-
/// interface.md, 3.10): compressing them where they filled took a fifth of
/// the time the engine spent putting a scan in.
#[derive(Debug)]
struct Packer {
    give: std::sync::mpsc::Sender<ToPack>,
    /// Behind a lock only so the tree can be shared between threads: only
    /// the store's owner takes from it.
    packed: Mutex<std::sync::mpsc::Receiver<PackedBlock>>,
}

impl Packer {
    fn start() -> std::io::Result<Packer> {
        let (give, take) = std::sync::mpsc::channel::<ToPack>();
        let (done, packed) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("tss-pack".into()).spawn(move || {
            for (id, i, bytes) in take {
                let p = zstd::bulk::compress(&bytes, LEVEL).expect("zstd compresses a block of names");
                if done.send((id, i, p.into_boxed_slice())).is_err() {
                    return;
                }
            }
        })?;
        Ok(Packer {
            give,
            packed: Mutex::new(packed),
        })
    }
}

/// A packed store's decompressed blocks, the most recently read last.
#[derive(Default)]
struct Cache {
    blocks: Vec<(usize, Arc<[u8]>)>,
}

/// A block read: its store's number, its index there, and its bytes.
type Noted = Option<(u64, usize, Arc<[u8]>)>;

/// Numbers for packed stores, each its own.
static IDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

thread_local! {
    /// The block this thread read last, and its store's number: a walk
    /// reads a block for folder after folder, and finds it here without
    /// taking the cache's lock, which every core would wait on.
    static LAST: std::cell::RefCell<Noted> = const { std::cell::RefCell::new(None) };

    /// Each thread decompresses with its own context, outside the cache's
    /// lock, so threads reading different blocks never wait on each other.
    static UNPACK: std::cell::RefCell<Option<zstd::bulk::Decompressor<'static>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// How many blocks this thread has decompressed, for tests of how often
    /// a walk reads one again.
    pub(crate) static UNPACKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Block `packed` decompressed, by this thread's context.
fn unpack(packed: &[u8]) -> std::io::Result<Vec<u8>> {
    #[cfg(test)]
    UNPACKED.set(UNPACKED.get() + 1);
    UNPACK.with_borrow_mut(|zstd| {
        let zstd = match zstd {
            Some(z) => z,
            None => zstd.insert(zstd::bulk::Decompressor::new()?),
        };
        zstd.decompress(packed, BLOCK)
    })
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache")
            .field("blocks", &self.blocks.len())
            .finish_non_exhaustive()
    }
}

/// A name read from a store: borrowed from it, or from a block it
/// decompressed, which the name shares. Reads as its bytes.
#[derive(Clone)]
pub struct Name<'a>(Held<'a>);

#[derive(Clone)]
enum Held<'a> {
    Borrowed(&'a [u8]),
    Shared { block: Arc<[u8]>, at: u32, len: u16 },
}

impl<'a> Name<'a> {
    /// The bytes as the store holds them, if it holds them plain.
    pub fn into_borrowed(self) -> Option<&'a [u8]> {
        match self.0 {
            Held::Borrowed(b) => Some(b),
            Held::Shared { .. } => None,
        }
    }
}

impl<'a> From<&'a [u8]> for Name<'a> {
    fn from(bytes: &'a [u8]) -> Name<'a> {
        Name(Held::Borrowed(bytes))
    }
}

impl std::ops::Deref for Name<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match &self.0 {
            Held::Borrowed(b) => b,
            Held::Shared { block, at, len } => &block[*at as usize..*at as usize + usize::from(*len)],
        }
    }
}

impl AsRef<[u8]> for Name<'_> {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl std::fmt::Debug for Name<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        <[u8] as std::fmt::Debug>::fmt(self, f)
    }
}

impl PartialEq for Name<'_> {
    fn eq(&self, other: &Name<'_>) -> bool {
        **self == **other
    }
}

impl Eq for Name<'_> {}

impl PartialEq<[u8]> for Name<'_> {
    fn eq(&self, other: &[u8]) -> bool {
        **self == *other
    }
}

impl PartialEq<&[u8]> for Name<'_> {
    fn eq(&self, other: &&[u8]) -> bool {
        **self == **other
    }
}

impl std::hash::Hash for Name<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (**self).hash(state);
    }
}

impl PartialOrd for Name<'_> {
    fn partial_cmp(&self, other: &Name<'_>) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Name<'_> {
    fn cmp(&self, other: &Name<'_>) -> std::cmp::Ordering {
        (**self).cmp(&**other)
    }
}

/// A block as read: borrowed when plain, shared from the cache when packed.
enum Read<'a> {
    Plain(&'a [u8]),
    Shared(Arc<[u8]>),
}

impl Read<'_> {
    fn bytes(&self) -> &[u8] {
        match self {
            Read::Plain(b) => b,
            Read::Shared(b) => b,
        }
    }
}

impl Clone for Names {
    /// A copy of the store. It reads through a cache of its own; its packed
    /// blocks are this store's, so it keeps this store's number, and finds
    /// them in [`LAST`] too.
    fn clone(&self) -> Names {
        Names {
            blocks: self.blocks.clone(),
            marks: self.marks.clone(),
            starts: self.starts.clone(),
            count: self.count,
            cache: self.cache.as_ref().map(|_| Mutex::default()),
            id: self.id,
            packer: None,
        }
    }
}

impl Names {
    /// The same names for a clone, sharing every block and mark with this
    /// store; as with [`Clone`], it keeps this store's number.
    pub fn share(&mut self) -> Names {
        Names {
            blocks: self.blocks.iter_mut().map(Part::share).collect(),
            marks: self.marks.share(),
            starts: self.starts.share(),
            count: self.count,
            cache: self.cache.as_ref().map(|_| Mutex::default()),
            id: self.id,
            packer: None,
        }
    }

    /// A packed store compresses its full blocks on a thread of its own
    /// from now on, each read plain until it comes back.
    ///
    /// # Errors
    ///
    /// If the thread can't start: then they are packed here, as before.
    pub fn pack_aside(&mut self) -> std::io::Result<()> {
        if self.cache.is_some() && self.packer.is_none() {
            self.packer = Some(Packer::start()?);
        }
        Ok(())
    }

    /// Hands `other`'s packing thread to this store, which takes its place.
    pub fn take_packer(&mut self, other: &mut Names) {
        self.packer = other.packer.take();
    }

    /// Puts in the blocks the packing thread has compressed.
    fn take_packed(&mut self) {
        let Some(packer) = &self.packer else {
            return;
        };
        let done: Vec<_> = packer
            .packed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_iter()
            .collect();
        for (id, i, packed) in done {
            // One for a store this one took the place of is no longer wanted.
            if id == self.id && matches!(self.blocks.get(i).map(Part::get), Some(Block::Sealed(_))) {
                self.blocks[i] = Part::Own(Block::Packed(packed));
            }
        }
    }

    /// A store that compresses each block as the next starts.
    pub fn packed() -> Names {
        Names {
            cache: Some(Mutex::default()),
            id: IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            ..Names::default()
        }
    }

    /// Stores `name`, returning its index.
    pub fn push(&mut self, name: &[u8]) -> u32 {
        self.push_placed(name).0
    }

    /// Stores `name`, returning its index and where it is: its block, and
    /// its offset there, for [`Names::plain_at`] to find it at once.
    pub fn push_placed(&mut self, name: &[u8]) -> (u32, (u32, u16)) {
        assert!(name.len() <= MAX_NAME_LEN, "a name longer than a block");
        let head = if name.len() < usize::from(LONG) { 1 } else { 3 };
        let full = match self.blocks.last().map(Part::get) {
            Some(Block::Plain(b)) => b.len() + head + name.len() > BLOCK,
            Some(Block::Sealed(_) | Block::Packed(_)) | None => true,
        };
        if full {
            self.take_packed();
            self.pack_last();
            let first = self.blocks.is_empty();
            self.blocks.push(Part::Own(Block::Plain(if first {
                Vec::new()
            } else {
                Vec::with_capacity(BLOCK)
            })));
            self.starts.push(self.count);
        }
        let block = self.blocks.len() - 1;
        let Some(Block::Plain(bytes)) = self.blocks.last_mut().map(Part::get_mut) else {
            unreachable!("the last block is plain")
        };
        // Only the first block is ever short of room. It grows by doubling,
        // as a Vec does, but never past a block.
        if bytes.capacity() - bytes.len() < head + name.len() {
            let grown = (bytes.capacity() * 2).max(bytes.len() + head + name.len()).min(BLOCK);
            bytes.reserve_exact(grown - bytes.len());
        }
        let block = u32::try_from(block).expect("fewer than 2^32 blocks of names");
        let at = u16::try_from(bytes.len()).expect("a block holds 64 KiB");
        if self.count.is_multiple_of(64) {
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
        (self.count - 1, (block, at))
    }

    /// The name at `place` in a plain store, as [`Names::push_placed`]
    /// gave it: read at once, where [`Names::plain`] reads from the last
    /// mark.
    ///
    /// # Panics
    ///
    /// If the store is packed.
    pub fn plain_at(&self, (block, at): (u32, u16)) -> &[u8] {
        let Block::Plain(bytes) = self.blocks[block as usize].get() else {
            panic!("a plain store of names");
        };
        let (len, head) = length(bytes, usize::from(at));
        let from = usize::from(at) + head;
        &bytes[from..from + len]
    }

    /// In a packed store, compresses the last block, here or on the
    /// packing thread: no more names go in.
    fn pack_last(&mut self) {
        if self.cache.is_none() {
            return;
        }
        let i = self.blocks.len().saturating_sub(1);
        let Some(last) = self.blocks.last_mut() else {
            return;
        };
        let Block::Plain(bytes) = last.get() else {
            return;
        };
        if let Some(packer) = &self.packer {
            let sealed: Arc<[u8]> = Arc::from(bytes.as_slice());
            if packer.give.send((self.id, i, Arc::clone(&sealed))).is_ok() {
                *last = Part::Own(Block::Sealed(sealed));
                return;
            }
        }
        let packed = zstd::bulk::compress(bytes, LEVEL).expect("zstd compresses a block of names");
        *last = Part::Own(Block::Packed(packed.into_boxed_slice()));
    }

    /// How many names the store holds.
    pub fn len(&self) -> u32 {
        self.count
    }

    /// How many blocks hold them.
    #[cfg(test)]
    pub fn blocks(&self) -> usize {
        self.blocks.len()
    }

    pub fn get(&self, index: u32) -> Name<'_> {
        self.from(index).next().expect("a stored name")
    }

    /// Name `index` of a plain store.
    ///
    /// # Panics
    ///
    /// If the store is packed.
    pub fn plain(&self, index: u32) -> &[u8] {
        self.get(index).into_borrowed().expect("a plain store of names")
    }

    /// The names from `index` on, in order, each read once: quicker than
    /// [`Names::get`] for each, which reads from the last mark every time.
    pub fn from(&self, index: u32) -> InOrder<'_> {
        let (block, at) = self.marks.get((index / 64) as usize).unwrap_or_default();
        let mut from = InOrder {
            names: self,
            block: block as usize,
            read: None,
            at: usize::from(at),
            left: self.count.saturating_sub(index - index % 64),
        };
        for _ in 0..index % 64 {
            from.step();
        }
        from
    }

    /// Block `i`'s bytes: a packed block decompressed, or found among those
    /// decompressed lately.
    fn read(&self, i: usize) -> Read<'_> {
        let packed = match self.blocks[i].get() {
            Block::Plain(bytes) => return Read::Plain(bytes),
            Block::Sealed(bytes) => return Read::Plain(bytes),
            Block::Packed(packed) => packed,
        };
        let last = LAST.with_borrow(|last| match last {
            Some((id, b, bytes)) if *id == self.id && *b == i => Some(Arc::clone(bytes)),
            _ => None,
        });
        if let Some(bytes) = last {
            return Read::Shared(bytes);
        }
        let bytes = self.cached(i, packed);
        LAST.set(Some((self.id, i, Arc::clone(&bytes))));
        Read::Shared(bytes)
    }

    /// Packed block `i`, `packed`, from the cache, or decompressed and put
    /// there.
    fn cached(&self, i: usize, packed: &[u8]) -> Arc<[u8]> {
        let cache = self.cache.as_ref().expect("a packed block is in a packed store");
        let found = |cache: &mut Cache| {
            let at = cache.blocks.iter().position(|(b, _)| *b == i)?;
            let hit = cache.blocks.remove(at);
            let bytes = Arc::clone(&hit.1);
            cache.blocks.push(hit);
            Some(bytes)
        };
        if let Some(bytes) = found(&mut cache.lock().unwrap_or_else(PoisonError::into_inner)) {
            return bytes;
        }
        let bytes: Arc<[u8]> = unpack(packed)
            .expect("a block of names this store packed decompresses")
            .into();
        let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
        // Another thread may have put it there meanwhile.
        if let Some(theirs) = found(&mut cache) {
            return theirs;
        }
        if cache.blocks.len() == CACHED {
            cache.blocks.remove(0);
        }
        cache.blocks.push((i, Arc::clone(&bytes)));
        bytes
    }

    /// Moves `other`'s names to the end of this store as they are, block by
    /// block: their indices follow on from this store's. This store must
    /// hold a whole number of 64 names, so `other`'s marks still fall every
    /// 64th name. Into a packed store, `other` should be packed already, so
    /// whoever built it compressed its blocks.
    ///
    /// # Panics
    ///
    /// If it doesn't.
    pub fn append(&mut self, other: Names) {
        assert!(
            self.count.is_multiple_of(64),
            "{} names: not a whole number of marks",
            self.count
        );
        self.pack_last();
        let base = u32::try_from(self.blocks.len()).expect("fewer than 2^32 blocks of names");
        for i in 0..other.marks.len() {
            let (block, at) = other.marks[i];
            self.marks.push((block + base, at));
        }
        for i in 0..other.starts.len() {
            self.starts.push(other.starts[i] + self.count);
        }
        let last = other.blocks.len().saturating_sub(1);
        for (i, block) in other.blocks.into_iter().enumerate() {
            self.blocks.push(block);
            if i < last {
                self.pack_last();
            }
        }
        self.count += other.count;
    }

    /// Frees every block wholly before `index` (respecting 64-name mark
    /// alignment so [`Names::from`] at any index `>= index` stays valid).
    pub fn drop_blocks_before(&mut self, index: u32) {
        let up_to = if index >= self.count {
            self.blocks.len()
        } else {
            self.marks
                .get((index / 64) as usize)
                .map_or(0, |(b, _)| b as usize)
                .min(self.blocks.len())
        };
        for block in &mut self.blocks[..up_to] {
            let empty = match block.get() {
                Block::Plain(v) => v.is_empty() && v.capacity() == 0,
                Block::Sealed(b) => b.is_empty(),
                Block::Packed(b) => b.is_empty(),
            };
            if !empty {
                *block = Part::default();
            }
        }
        if let Some(cache) = &self.cache {
            let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.blocks.retain(|(b, _)| *b >= up_to);
        }
        LAST.with_borrow_mut(|last| {
            if matches!(last, Some((id, b, _)) if *id == self.id && *b < up_to) {
                *last = None;
            }
        });
    }

    /// Bytes held: the blocks, plain ones' unused ends included, the
    /// decompressed blocks kept, and the marks.
    pub fn memory(&self) -> usize {
        let blocks = self
            .blocks
            .iter()
            .map(|b| match b.get() {
                Block::Plain(bytes) => bytes.capacity(),
                Block::Sealed(bytes) => bytes.len(),
                Block::Packed(packed) => packed.len(),
            })
            .sum::<usize>();
        let cached = self.cache.as_ref().map_or(0, |c| {
            let c = c.lock().unwrap_or_else(PoisonError::into_inner);
            c.blocks.iter().map(|(_, b)| b.len()).sum()
        });
        blocks + cached + self.marks.memory() + self.starts.memory()
    }

    /// The store as a snapshot holds it (`snapshot.rs`): its count of
    /// names and of blocks, then each block packed, after its length and
    /// its count of names. Packed blocks go as they are, so saving
    /// decompresses nothing; the last, still plain, and any not yet back
    /// from the packing thread, are packed for it.
    pub fn snapshot(&self) -> Vec<u8> {
        let plain: Vec<Option<Vec<u8>>> = self
            .blocks
            .iter()
            .map(|b| match b.get() {
                Block::Plain(bytes) => Some(bytes.as_slice()),
                Block::Sealed(bytes) => Some(&bytes[..]),
                Block::Packed(_) => None,
            })
            .map(|b| b.map(|b| zstd::bulk::compress(b, LEVEL).expect("zstd compresses a block of names")))
            .collect();
        let packed = |i: usize| -> &[u8] {
            match (self.blocks[i].get(), &plain[i]) {
                (Block::Packed(p), _) => p,
                (_, p) => p.as_deref().unwrap_or_default(),
            }
        };
        let mut out = Vec::with_capacity(8 + (0..self.blocks.len()).map(|i| 8 + packed(i).len()).sum::<usize>());
        out.extend_from_slice(&self.count.to_le_bytes());
        out.extend_from_slice(&(self.blocks.len() as u32).to_le_bytes());
        for i in 0..self.blocks.len() {
            let next = self.starts.get(i + 1).unwrap_or(self.count);
            let bytes = packed(i);
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(&(next - self.starts[i]).to_le_bytes());
            out.extend_from_slice(bytes);
        }
        out
    }

    /// A packed store from what [`Names::snapshot`] wrote, which is treated
    /// as hostile: each block is decompressed, on every core, to check it
    /// holds exactly the names it says, whole, and `check` is given each
    /// name with its index. The marks are worked out again, not read.
    ///
    /// # Errors
    ///
    /// The first thing found wrong, or what `check` said.
    pub fn from_snapshot(
        bytes: &[u8],
        check: impl Fn(u32, &[u8]) -> Result<(), Invalid> + Sync,
    ) -> Result<Names, Invalid> {
        let mut r = bytes;
        let mut take = |n: usize| -> Result<&[u8], Invalid> {
            if r.len() < n {
                return Err(Invalid("a section ends early"));
            }
            let (head, tail) = r.split_at(n);
            r = tail;
            Ok(head)
        };
        let u32_at = |b: &[u8]| u32::from_le_bytes(b.try_into().expect("4 bytes"));
        let count = u32_at(take(4)?);
        let n = u32_at(take(4)?) as usize;
        if n.saturating_mul(8) > bytes.len() {
            return Err(Invalid("a count larger than its section"));
        }
        let mut blocks: Vec<(u32, &[u8])> = Vec::with_capacity(n);
        let mut starts = Vec::with_capacity(n);
        let mut total = 0u32;
        for _ in 0..n {
            let len = u32_at(take(4)?) as usize;
            let names = u32_at(take(4)?);
            if names == 0 {
                return Err(Invalid("a block of no names"));
            }
            starts.push(total);
            total = total
                .checked_add(names)
                .ok_or(Invalid("more names than there can be"))?;
            blocks.push((names, take(len)?));
        }
        if !r.is_empty() || total != count {
            return Err(Invalid("a block of names more or fewer than it says"));
        }
        let marks: Vec<Vec<(u32, u16)>> = blocks
            .par_iter()
            .zip(&starts)
            .enumerate()
            .map(|(b, (&(names, packed), &first))| {
                let plain = unpack(packed).map_err(|_| Invalid("a block of names that doesn't decompress"))?;
                let mut marks = Vec::new();
                let mut at = 0;
                for i in first..first + names {
                    if at >= plain.len() || (plain[at] == LONG && at + 3 > plain.len()) {
                        return Err(Invalid("a block of names more or fewer than it says"));
                    }
                    let (len, head) = length(&plain, at);
                    let name = plain
                        .get(at + head..at + head + len)
                        .ok_or(Invalid("a name past its block's end"))?;
                    if i.is_multiple_of(64) {
                        marks.push((b as u32, at as u16));
                    }
                    check(i, name)?;
                    at += head + len;
                }
                if at == plain.len() {
                    Ok(marks)
                } else {
                    Err(Invalid("a block of names more or fewer than it says"))
                }
            })
            .collect::<Result<_, _>>()?;
        let mut store = Names::packed();
        store.blocks = blocks
            .into_iter()
            .map(|(_, p)| Part::Own(Block::Packed(p.into())))
            .collect();
        for m in &marks {
            store.marks.extend_from_slice(m);
        }
        store.starts.extend_from_slice(&starts);
        store.count = count;
        Ok(store)
    }
}

/// Names one after another: see [`Names::from`].
pub(crate) struct InOrder<'a> {
    names: &'a Names,
    block: usize,
    /// Block `block`, once read.
    read: Option<Read<'a>>,
    at: usize,
    left: u32,
}

impl InOrder<'_> {
    /// Moves on to the next name: where it is in the block now read.
    fn step(&mut self) -> Option<(usize, usize)> {
        if self.left == 0 {
            return None;
        }
        let read = self.read.get_or_insert_with(|| self.names.read(self.block));
        // A name that didn't fit at the end of a block starts the next.
        if self.at == read.bytes().len() {
            self.block += 1;
            self.at = 0;
            *read = self.names.read(self.block);
        }
        let (len, head) = length(read.bytes(), self.at);
        let start = self.at + head;
        self.at = start + len;
        self.left -= 1;
        Some((start, len))
    }

    /// The next name, lent until the next is asked for: quicker than
    /// [`Iterator::next`] for a walk over many, as no block is shared out.
    pub fn next_lent(&mut self) -> Option<&[u8]> {
        let (start, len) = self.step()?;
        Some(&self.read.as_ref()?.bytes()[start..start + len])
    }
}

impl<'a> Iterator for InOrder<'a> {
    type Item = Name<'a>;

    fn next(&mut self) -> Option<Name<'a>> {
        let (start, len) = self.step()?;
        Some(match self.read.as_ref()? {
            Read::Plain(bytes) => {
                let bytes: &'a [u8] = bytes;
                Name(Held::Borrowed(&bytes[start..start + len]))
            }
            Read::Shared(block) => Name(Held::Shared {
                block: Arc::clone(block),
                at: start as u32,
                len: len as u16,
            }),
        })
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

    /// A plain store, a packed one, and one packed on a thread of its own,
    /// to hold the same names.
    fn stores() -> [Names; 3] {
        let mut aside = Names::packed();
        aside.pack_aside().expect("the packing thread starts");
        [Names::default(), Names::packed(), aside]
    }

    #[test]
    fn blocks_packed_aside_read_plain_until_they_come_back_packed_and_save_either_way() {
        // Arrange: a store packing aside, and names for several blocks.
        let mut store = Names::packed();
        store.pack_aside().expect("the packing thread starts");
        let names: Vec<Vec<u8>> = (0..40_000u32)
            .map(|i| format!("file-{i:06}.dat").into_bytes())
            .collect();
        let half = names.len() / 2;

        // Act: half the names, saved at once while blocks may be sealed;
        // then, the packing thread given time, the rest.
        for n in &names[..half] {
            store.push(n);
        }
        let early = Names::from_snapshot(&store.snapshot(), |_, _| Ok(())).expect("read back");
        for n in &names[half..] {
            store.push(n);
        }
        let read_meanwhile: Vec<Vec<u8>> = (0..names.len() as u32).map(|i| store.get(i).to_vec()).collect();
        let start = std::time::Instant::now();
        let full = store.blocks.len() - 1;
        while store.blocks[..full]
            .iter()
            .any(|b| !matches!(b.get(), Block::Packed(_)))
        {
            assert!(start.elapsed().as_secs() < 10, "every full block came back packed");
            std::thread::sleep(std::time::Duration::from_millis(5));
            store.take_packed();
        }

        // Assert: every name, read while blocks were away, once they came
        // back, and saved early.
        assert!(full > 4, "the names span several blocks");
        assert_eq!(read_meanwhile, names);
        for (i, n) in names.iter().enumerate() {
            assert_eq!(store.get(i as u32), n.as_slice(), "name {i}");
        }
        for (i, n) in names[..half].iter().enumerate() {
            assert_eq!(early.get(i as u32), n.as_slice(), "saved name {i}");
        }
    }

    #[test]
    fn every_name_comes_back_whatever_its_length_and_position() {
        for mut store in stores() {
            // Arrange: lengths around the one- and three-byte boundary,
            // across several marks.
            let names: Vec<Vec<u8>> = (0..300u32)
                .map(|i| vec![b'a' + (i % 26) as u8; (i as usize * 7) % 520])
                .collect();

            // Act
            let indices: Vec<u32> = names.iter().map(|n| store.push(n)).collect();

            // Assert
            assert_eq!(indices, (0..300).collect::<Vec<_>>());
            for (i, n) in names.iter().enumerate() {
                assert_eq!(store.get(i as u32), n.as_slice(), "name {i}");
            }
        }
    }

    #[test]
    fn names_that_dont_fit_at_a_blocks_end_start_the_next_and_are_still_found() {
        for mut store in stores() {
            // Arrange: enough long names to fill several 64 KiB blocks, none
            // of them dividing a block evenly.
            let names: Vec<Vec<u8>> = (0..1_000u32)
                .map(|i| vec![(i % 251) as u8; 300 + (i as usize % 211)])
                .collect();

            // Act
            for n in &names {
                store.push(n);
            }

            // Assert
            assert!(store.blocks.len() > 5, "the names span several blocks");
            assert!(
                store.blocks.iter().all(|b| match b.get() {
                    Block::Plain(bytes) => bytes.capacity() <= BLOCK,
                    Block::Sealed(bytes) => bytes.len() <= BLOCK,
                    Block::Packed(_) => true,
                }),
                "no block grows past its size"
            );
            for (i, n) in names.iter().enumerate() {
                assert_eq!(store.get(i as u32), n.as_slice(), "name {i}");
            }
        }
    }

    #[test]
    fn reading_on_from_any_name_gives_every_later_one_in_order_across_blocks() {
        for mut store in stores() {
            // Arrange: names spanning several blocks and many marks.
            let names: Vec<Vec<u8>> = (0..700u32)
                .map(|i| vec![(i % 251) as u8; 1 + (i as usize * 13) % 400])
                .collect();
            for n in &names {
                store.push(n);
            }

            for start in [0, 1, 63, 64, 65, 300, 699, 700, 1_000] {
                // Act
                let got: Vec<Name<'_>> = store.from(start).collect();

                // Assert
                let want: Vec<&[u8]> = names.iter().skip(start as usize).map(Vec::as_slice).collect();
                assert_eq!(got, want, "from {start}");
            }
        }
    }

    #[test]
    fn a_store_appended_block_by_block_reads_on_as_one() {
        for (mut a, mut b) in [(Names::default(), Names::default()), (Names::packed(), Names::packed())] {
            // Arrange: 128 names, then 500 more across several blocks.
            let first: Vec<Vec<u8>> = (0..128u32)
                .map(|i| vec![b'a' + (i % 26) as u8; 1 + i as usize % 9])
                .collect();
            let second: Vec<Vec<u8>> = (0..500u32)
                .map(|i| vec![(i % 251) as u8; 200 + i as usize % 300])
                .collect();
            first.iter().for_each(|n| _ = a.push(n));
            second.iter().for_each(|n| _ = b.push(n));

            // Act
            a.append(b);
            let pushed = a.push(b"after");

            // Assert
            let all: Vec<&[u8]> = first
                .iter()
                .chain(&second)
                .map(Vec::as_slice)
                .chain([&b"after"[..]])
                .collect();
            assert_eq!(pushed, 628);
            assert_eq!(a.from(0).collect::<Vec<_>>(), all);
            for (i, n) in all.iter().enumerate() {
                assert_eq!(a.get(i as u32), *n, "name {i}");
            }
        }
    }

    /// Names much like real ones: words, numbers and extensions.
    fn file_names(n: u32) -> Vec<Vec<u8>> {
        let words = ["report", "IMG", "invoice", "backup", "notes", "track", "final", "draft"];
        let exts = ["pdf", "jpg", "txt", "flac", "rs", "json"];
        (0..n)
            .map(|i| {
                let w = words[(i * 7 % 8) as usize];
                let e = exts[(i * 5 % 6) as usize];
                format!("{w}_{:05}-{}.{e}", u64::from(i) * 2_654_435_761 % 100_000, i % 13).into_bytes()
            })
            .collect()
    }

    #[test]
    fn a_packed_store_holds_its_names_in_well_under_the_bytes_of_a_plain_one() {
        // Arrange
        let names = file_names(100_000);
        let [mut plain, mut packed, _] = stores();

        // Act
        for n in &names {
            plain.push(n);
            packed.push(n);
        }

        // Assert: every block but the last is packed, at under half its size.
        assert!(
            packed.blocks[..packed.blocks.len() - 1]
                .iter()
                .all(|b| matches!(b.get(), Block::Packed(_)))
        );
        assert!(
            packed.memory() * 2 < plain.memory(),
            "packed {} bytes, plain {}",
            packed.memory(),
            plain.memory()
        );
        assert!(packed.from(0).eq(names.iter().map(Vec::as_slice)));
    }

    #[test]
    fn reading_every_name_keeps_only_a_few_blocks_decompressed() {
        // Arrange: far more blocks than the cache keeps.
        let mut store = Names::packed();
        for n in file_names(2_000_000) {
            store.push(&n);
        }
        assert!(store.blocks.len() > 2 * CACHED, "{} blocks", store.blocks.len());

        // Act: every name read, each kept a moment, as a view would.
        let bytes: usize = store.from(0).map(|n| n.len()).sum();

        // Assert
        let cache = store.cache.as_ref().expect("packed").lock().expect("not poisoned");
        assert!(bytes > 0);
        assert!(cache.blocks.len() <= CACHED);
    }
}
