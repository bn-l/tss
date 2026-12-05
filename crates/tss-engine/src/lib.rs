//! The engine (plan, sections 3.1 and 6.1): the one place a scan's results
//! are written. It applies the scanner's messages in the order they were
//! sent, records unreadable directories and stalled calls, and knows when
//! the scan is over. A run without a screen goes to the end with
//! [`Engine::run`]; the interface will apply messages between frames.

mod frontier;

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError};
use tracing::{info, warn};
use tss_scan::{Batches, DirId, DirStatus, EntryBatch, Message, Operation, RawEntry, Total, error_text, names};
use tss_tree::{Totals, Tree};

use frontier::Frontier;

/// What a scan keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// The whole tree, to browse or print.
    Tree,
    /// Only the root's totals (`-s`). Memory then grows only with the files
    /// that have several names, which must be remembered to count each once
    /// (plan, section 5.6).
    Totals,
}

/// A directory that couldn't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    pub path: Vec<u8>,
    pub error: i32,
    pub operation: Operation,
}

/// A scan's progress so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Progress {
    /// Entries read: files, directories and everything else.
    pub entries: u64,
    /// Bytes on disk counted so far.
    pub allocated: u64,
    pub unreadable: usize,
    /// What the scan is expected to come to, once a total is found.
    pub total: Option<Total>,
}

/// What a finished scan kept.
#[derive(Debug)]
pub enum Kept {
    Tree(Box<Tree>),
    Totals(Totals),
}

/// A finished scan.
#[derive(Debug)]
pub struct Finished {
    pub kept: Kept,
    /// Every directory that couldn't be read, in the order found.
    pub unreadable: Vec<Unreadable>,
}

/// Why a scan has no result.
#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    /// The root itself couldn't be read.
    #[error("{} {}: {}", .operation.doing(), names::escape(.path), error_text(*.error))]
    Root {
        path: Vec<u8>,
        error: i32,
        operation: Operation,
    },
    /// The scanner's threads ended before every directory was closed.
    #[error("the scanner stopped before the scan finished")]
    Stopped,
}

/// What the messages have built so far.
#[derive(Debug)]
enum Built {
    /// Nothing yet: the root hasn't opened.
    Nothing,
    Tree(Box<Tree>),
    Totals {
        totals: Totals,
        frontier: Frontier,
        /// (device, inode) of every file with several names counted so far.
        counted: HashSet<(u64, u64)>,
    },
}

/// Applies one scan's messages.
#[derive(Debug)]
pub struct Engine {
    root: Vec<u8>,
    keep: Keep,
    built: Built,
    /// Directories named but not yet closed, the root's included. The scan
    /// is over when none is left.
    open: u64,
    entries: u64,
    unreadable: Vec<Unreadable>,
    root_error: Option<(i32, Operation)>,
    /// Directories a call has been stuck on, since when.
    stalls: BTreeMap<DirId, Duration>,
    total: Option<Total>,
    /// Where applied batches go back to, for the workers to fill again.
    batches: Option<Batches>,
}

impl Engine {
    /// An engine for a scan of the root named `root`, keeping `keep`.
    pub fn new(root: &[u8], keep: Keep) -> Engine {
        Engine {
            root: root.to_vec(),
            keep,
            built: Built::Nothing,
            open: 1,
            entries: 0,
            unreadable: Vec::new(),
            root_error: None,
            stalls: BTreeMap::new(),
            total: None,
            batches: None,
        }
    }

    /// Hands every batch back to `batches` once it is applied, so the scan's
    /// workers fill the same batches again (plan, section 4.1).
    pub fn give_batches_back(&mut self, batches: Batches) {
        self.batches = Some(batches);
    }

    /// Applies one message.
    ///
    /// # Panics
    ///
    /// If the messages break the scanner's promises: a chunk before the
    /// root, or one for a directory never named or already closed.
    pub fn apply(&mut self, message: Message) {
        match message {
            Message::Root { entry } => self.root_opened(&entry),
            Message::Chunk { dir, batch, subdirs } => {
                self.entries += batch.len() as u64;
                self.open += subdirs.len() as u64;
                match &mut self.built {
                    Built::Tree(tree) => tree.apply_chunk(dir, &batch, &subdirs),
                    Built::Totals {
                        totals,
                        frontier,
                        counted,
                    } => {
                        add_up(totals, counted, &batch);
                        frontier.named(dir, &batch, &subdirs);
                    }
                    Built::Nothing => panic!("a chunk for {dir:?} before the root opened"),
                }
                if let Some(batches) = &self.batches {
                    batches.give(batch);
                }
            }
            Message::Close { dir, status } => self.close(dir, status),
            Message::Stalled { dir, since } => {
                warn!(path = %names::escape(&self.path(dir)), since = ?since, "a call has been stuck for a while");
                self.stalls.insert(dir, since);
            }
            Message::Resumed { dir } => {
                info!(path = %names::escape(&self.path(dir)), "a stuck call returned");
                self.stalls.remove(&dir);
            }
            Message::Total { total } => {
                info!(?total, "a total to measure progress against");
                self.total = Some(total);
            }
        }
    }

    fn root_opened(&mut self, entry: &RawEntry) {
        self.built = match self.keep {
            Keep::Tree => Built::Tree(Box::new(Tree::new(&self.root, entry))),
            Keep::Totals => Built::Totals {
                totals: Totals {
                    allocated: entry.allocated,
                    apparent: entry.apparent,
                    items: 0,
                    newest: entry.mtime,
                },
                frontier: Frontier::new(&self.root),
                counted: HashSet::new(),
            },
        };
    }

    fn close(&mut self, dir: DirId, status: DirStatus) {
        self.open = self.open.checked_sub(1).expect("no more closes than directories");
        if let DirStatus::Unreadable { error, operation } = status {
            let path = self.path(dir);
            warn!(
                path = %names::escape(&path),
                error = %error_text(error),
                operation = operation.doing(),
                "unreadable directory"
            );
            if dir == DirId::ROOT {
                self.root_error = Some((error, operation));
            }
            self.unreadable.push(Unreadable { path, error, operation });
        }
        match &mut self.built {
            Built::Tree(tree) => tree.close_dir(dir, status),
            Built::Totals { frontier, .. } => frontier.closed(dir),
            Built::Nothing => {}
        }
    }

    /// The path of `dir`, which hasn't finished.
    fn path(&self, dir: DirId) -> Vec<u8> {
        match &self.built {
            Built::Tree(tree) => tree.path(dir),
            Built::Totals { frontier, .. } => frontier.path(dir),
            Built::Nothing => self.root.clone(),
        }
    }

    /// True once every directory found has been closed.
    pub fn is_finished(&self) -> bool {
        self.open == 0
    }

    /// The tree so far, when the engine keeps one and the root has opened.
    pub fn tree(&self) -> Option<&Tree> {
        match &self.built {
            Built::Tree(tree) => Some(tree.as_ref()),
            _ => None,
        }
    }

    pub fn progress(&self) -> Progress {
        let allocated = match &self.built {
            Built::Tree(tree) => tree.totals(DirId::ROOT).allocated,
            Built::Totals { totals, .. } => totals.allocated,
            Built::Nothing => 0,
        };
        Progress {
            entries: self.entries,
            allocated,
            unreadable: self.unreadable.len(),
            total: self.total,
        }
    }

    /// Each directory a call is stuck on, by path, with when it got stuck,
    /// counted from the start of the scan.
    pub fn stalls(&self) -> Vec<(Vec<u8>, Duration)> {
        self.stalls.iter().map(|(&d, &since)| (self.path(d), since)).collect()
    }

    /// Applies `messages` until the scan is over, or until every sender has
    /// gone. Calls `progress` every `every` meanwhile.
    pub fn run(&mut self, messages: &Receiver<Message>, every: Duration, mut progress: impl FnMut(&Engine)) {
        let mut next = Instant::now() + every;
        while !self.is_finished() {
            match messages.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(m) => self.apply(m),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if Instant::now() >= next {
                progress(self);
                next = Instant::now() + every;
            }
        }
    }

    /// The scan's result.
    ///
    /// # Errors
    ///
    /// If the root couldn't be read, or the scan isn't over.
    pub fn finish(self) -> Result<Finished, ScanError> {
        if let Some((error, operation)) = self.root_error {
            return Err(ScanError::Root {
                path: self.root,
                error,
                operation,
            });
        }
        if !self.is_finished() {
            return Err(ScanError::Stopped);
        }
        let kept = match self.built {
            Built::Tree(mut tree) => {
                tree.finish();
                Kept::Tree(tree)
            }
            Built::Totals { totals, .. } => Kept::Totals(totals),
            Built::Nothing => return Err(ScanError::Stopped),
        };
        Ok(Finished {
            kept,
            unreadable: self.unreadable,
        })
    }
}

/// Adds a chunk's entries to `totals`, each file with several names once.
fn add_up(totals: &mut Totals, counted: &mut HashSet<(u64, u64)>, batch: &EntryBatch) {
    for (_, e) in batch.iter().filter(|(_, e)| !e.vanished()) {
        totals.items += 1;
        totals.newest = totals.newest.max(e.mtime);
        if !e.has_other_names() || counted.insert((e.device, e.inode)) {
            totals.allocated = totals.allocated.saturating_add(e.allocated);
            totals.apparent = totals.apparent.saturating_add(e.apparent);
        }
    }
}

#[cfg(test)]
mod tests;
