//! Batches the engine hands back once it has applied them, for workers to
//! fill again (plan, section 4.1). A scan then allocates its batches once,
//! as it starts, instead of three buffers for every message.

use crossbeam_channel::{Receiver, Sender};

use crate::EntryBatch;

/// The pool of empty batches one scan's workers and engine share.
#[derive(Clone, Debug)]
pub struct Batches {
    give: Sender<EntryBatch>,
    take: Receiver<EntryBatch>,
}

impl Batches {
    /// A pool holding up to `capacity` empty batches; more given back are
    /// dropped.
    pub fn new(capacity: usize) -> Batches {
        let (give, take) = crossbeam_channel::bounded(capacity);
        Batches { give, take }
    }

    /// An empty batch: one given back, if any is waiting, else a new one.
    pub fn take(&self) -> EntryBatch {
        self.take.try_recv().unwrap_or_default()
    }

    /// Hands back a batch that has been applied, emptied, keeping its
    /// buffers.
    pub fn give(&self, mut batch: EntryBatch) {
        batch.clear();
        // A full pool means enough batches are waiting; this one goes.
        let _ = self.give.try_send(batch);
    }

    /// Frees the batches waiting: for when the scan has gone quiet, so
    /// their buffers, up to 64 batches' worth, don't sit idle until it is
    /// asked for more.
    pub fn drain(&self) {
        let freed = self.take.try_iter().count();
        tracing::debug!(freed, "spare batches freed");
    }

    /// How many empty batches are waiting.
    pub fn waiting(&self) -> usize {
        self.take.len()
    }
}
