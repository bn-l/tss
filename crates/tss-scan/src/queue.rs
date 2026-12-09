//! The queue from the scan's threads to the engine (plan, section 3.1).
//!
//! It is bounded by the entries it holds, not by its messages, so what
//! waits in it stays near `capacity` entries however big the batches. And
//! the engine takes everything waiting at once. A channel hands over one
//! message per call and, when it is full, wakes a waiting sender for each
//! one taken; on Linux, where a scan of the large fixture sends 126,000
//! messages in a quarter of a second, those wake-ups took 85% of the
//! engine's time and left the workers waiting on it for over half of
//! theirs. Here one wake-up serves however many messages were waiting.
//!
//! Messages keep the order they were sent in, whichever thread sent them,
//! which the engine relies on: a directory is named before anything from
//! inside it arrives (section 4.5).
//!
//! The interface's loop waits on the scan and on the keyboard at once
//! (section 6.1). It waits here, and the thread reading the keyboard calls
//! a [`Waker`], which ends the wait as a message would.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::Message;

/// A queue holding up to about `capacity` entries: a chunk weighs its
/// entries, any other message one. A single message heavier than that
/// still goes in, alone.
pub fn bounded(capacity: usize) -> (Sender, Receiver) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            messages: Vec::new(),
            entries: 0,
            senders: 1,
            receiver: true,
            waiting_for_room: 0,
            waiting_for_messages: false,
            woken: false,
        }),
        filled: Condvar::new(),
        drained: Condvar::new(),
        capacity,
        waited_ns: AtomicU64::new(0),
    });
    (Sender(Arc::clone(&shared)), Receiver(shared))
}

struct Shared {
    state: Mutex<State>,
    /// Signalled when messages arrive, or the last sender goes.
    filled: Condvar,
    /// Signalled when the receiver takes the messages, or goes.
    drained: Condvar,
    capacity: usize,
    /// Time senders have waited for room, all of theirs added up.
    waited_ns: AtomicU64,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("nothing panics holding the queue")
    }

    fn load(&self) -> Load {
        let state = self.lock();
        Load {
            entries: state.entries,
            senders_waiting: state.waiting_for_room,
            waited: Duration::from_nanos(self.waited_ns.load(Ordering::Relaxed)),
        }
    }
}

/// How full the queue is, and how long senders have waited for room in it,
/// for the log: a scan whose threads wait here is held back by whoever
/// takes the messages, not by the disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Load {
    /// Entries waiting to be taken.
    pub entries: usize,
    /// Senders waiting for room now.
    pub senders_waiting: usize,
    /// Time senders have waited for room so far, all of theirs added up.
    pub waited: Duration,
}

struct State {
    messages: Vec<Message>,
    entries: usize,
    senders: usize,
    receiver: bool,
    /// Who is asleep, so nobody is woken when nobody waits.
    waiting_for_room: usize,
    waiting_for_messages: bool,
    /// A [`Waker`] was called since the last blocking wait.
    woken: bool,
}

/// What a sender gets back when the receiver is gone.
#[derive(Debug)]
pub struct Gone(pub Message);

/// The receiver's answer when the queue is empty and every sender is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Disconnected;

/// Sends messages to the engine.
pub struct Sender(Arc<Shared>);

impl Sender {
    /// Queues `message`, first waiting for room while the queue is non-empty
    /// and at or above `capacity`.
    ///
    /// # Errors
    ///
    /// If the receiver is gone, with the message.
    pub fn send(&self, message: Message) -> Result<(), Gone> {
        let weight = match &message {
            Message::Chunk { batch, .. } => batch.len().max(1),
            _ => 1,
        };
        let mut state = self.0.lock();
        let full = |s: &State| s.receiver && !s.messages.is_empty() && s.entries >= self.0.capacity;
        if full(&state) {
            let began = Instant::now();
            while full(&state) {
                state.waiting_for_room += 1;
                state = self.0.drained.wait(state).expect("nothing panics holding the queue");
                state.waiting_for_room -= 1;
            }
            let waited = u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX);
            self.0.waited_ns.fetch_add(waited, Ordering::Relaxed);
        }
        if !state.receiver {
            return Err(Gone(message));
        }
        state.entries += weight;
        state.messages.push(message);
        // One wake-up is enough: the senders after this one find the
        // receiver already woken.
        if std::mem::replace(&mut state.waiting_for_messages, false) {
            self.0.filled.notify_one();
        }
        Ok(())
    }

    /// How full the queue is, for the log.
    pub fn load(&self) -> Load {
        self.0.load()
    }
}

impl Clone for Sender {
    fn clone(&self) -> Sender {
        self.0.lock().senders += 1;
        Sender(Arc::clone(&self.0))
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.senders -= 1;
        if state.senders == 0 && state.waiting_for_messages {
            self.0.filled.notify_one();
        }
    }
}

/// Takes the engine's messages.
pub struct Receiver(Arc<Shared>);

impl Receiver {
    /// Non-blocking drain: moves every message currently waiting into `into`
    /// without consuming a pending [`Waker`] signal.
    ///
    /// # Errors
    ///
    /// If no message is waiting and every sender is gone.
    pub fn try_take(&self, into: &mut Vec<Message>) -> Result<(), Disconnected> {
        let mut state = self.0.lock();
        if state.messages.is_empty() {
            return if state.senders == 0 { Err(Disconnected) } else { Ok(()) };
        }
        std::mem::swap(into, &mut state.messages);
        state.entries = 0;
        if state.waiting_for_room > 0 {
            self.0.drained.notify_all();
        }
        Ok(())
    }

    /// Moves every message waiting into `into`, which should be empty, in
    /// the order they were sent. If none is waiting, waits up to `timeout`
    /// for one, or for a [`Waker`]; after that, `into` stays empty.
    ///
    /// A zero `timeout` behaves like [`Receiver::try_take`] and preserves any
    /// pending [`Waker`] signal for the next blocking call.
    ///
    /// # Errors
    ///
    /// If no message is waiting and every sender is gone.
    pub fn take(&self, into: &mut Vec<Message>, timeout: Duration) -> Result<(), Disconnected> {
        if timeout.is_zero() {
            return self.try_take(into);
        }
        let mut state = self.0.lock();
        if state.messages.is_empty() {
            if state.senders == 0 {
                return Err(Disconnected);
            }
            if std::mem::replace(&mut state.woken, false) {
                return Ok(());
            }
            state.waiting_for_messages = true;
            state = self
                .0
                .filled
                .wait_timeout_while(state, timeout, |s| s.messages.is_empty() && s.senders > 0 && !s.woken)
                .expect("nothing panics holding the queue")
                .0;
            state.waiting_for_messages = false;
            state.woken = false;
            if state.messages.is_empty() {
                return if state.senders == 0 { Err(Disconnected) } else { Ok(()) };
            }
        }
        // The emptied vector goes back, so the queue keeps its capacity.
        std::mem::swap(into, &mut state.messages);
        state.entries = 0;
        if state.waiting_for_room > 0 {
            self.0.drained.notify_all();
        }
        Ok(())
    }
}

impl Receiver {
    /// Something another thread can call to end a [`Receiver::take`] that
    /// is waiting, or the next one, early.
    pub fn waker(&self) -> Waker {
        Waker(Arc::clone(&self.0))
    }

    /// How full the queue is, for the log.
    pub fn load(&self) -> Load {
        self.0.load()
    }
}

/// Ends the receiver's wait, as a message would, for a thread with news of
/// its own: a key pressed, say.
#[derive(Clone)]
pub struct Waker(Arc<Shared>);

impl std::fmt::Debug for Waker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Waker")
    }
}

impl Waker {
    pub fn wake(&self) {
        let mut state = self.0.lock();
        state.woken = true;
        if state.waiting_for_messages {
            self.0.filled.notify_one();
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.receiver = false;
        if state.waiting_for_room > 0 {
            self.0.drained.notify_all();
        }
    }
}

#[cfg(test)]
mod tests;
