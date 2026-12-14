use std::thread;
use std::time::Instant;

use super::*;
use crate::{DirId, DirStatus, EntryBatch, RawEntry};

fn close(n: u32) -> Message {
    Message::Close {
        dir: DirId(n),
        status: DirStatus::Listed,
    }
}

fn chunk(entries: usize) -> Message {
    let mut batch = EntryBatch::default();
    for i in 0..entries {
        batch.push(format!("f{i}").as_bytes(), RawEntry::default());
    }
    Message::Chunk {
        dir: DirId::ROOT,
        batch,
        subdirs: Vec::new(),
    }
}

fn dirs(messages: &[Message]) -> Vec<u32> {
    messages
        .iter()
        .filter_map(|m| match m {
            Message::Close { dir, .. } => Some(dir.0),
            _ => None,
        })
        .collect()
}

const SOON: Duration = Duration::from_millis(50);

#[test]
fn every_message_comes_out_once_in_each_senders_order() {
    // Arrange: four senders, each sending its own run of numbers, through
    // a queue small enough that they keep waiting for room.
    let (send, receive) = bounded(8);
    let senders: Vec<_> = (0..4u32)
        .map(|s| {
            let send = send.clone();
            thread::spawn(move || {
                for i in 0..1_000 {
                    send.send(close(s * 10_000 + i)).expect("the receiver is there");
                }
            })
        })
        .collect();
    drop(send);

    // Act
    let mut got = Vec::new();
    let mut taken = Vec::new();
    while receive.take(&mut taken, Duration::from_secs(5)) != Err(Disconnected) {
        got.extend(dirs(&taken));
        taken.clear();
    }

    // Assert
    for s in senders {
        s.join().expect("a sender finished");
    }
    assert_eq!(got.len(), 4_000);
    for s in 0..4 {
        let own: Vec<u32> = got.iter().copied().filter(|d| d / 10_000 == s).collect();
        assert_eq!(
            own,
            (0..1_000).map(|i| s * 10_000 + i).collect::<Vec<_>>(),
            "sender {s}"
        );
    }
}

#[test]
fn a_full_queue_holds_its_senders_until_the_receiver_takes() {
    // Arrange: room for two entries, both used.
    let (send, receive) = bounded(2);
    send.send(close(1)).expect("room");
    send.send(close(2)).expect("room");
    let waiting = thread::spawn(move || {
        send.send(close(3)).expect("the receiver is there");
        Instant::now()
    });
    thread::sleep(SOON * 2);

    // Act
    let mut taken = Vec::new();
    let taking = Instant::now();
    receive.take(&mut taken, SOON).expect("messages");

    // Assert: the third went in only once the take had begun, however late
    // its thread started.
    assert_eq!(dirs(&taken), [1, 2]);
    assert!(waiting.join().expect("the sender finished") >= taking);
    taken.clear();
    receive.take(&mut taken, SOON).expect("the third");
    assert_eq!(dirs(&taken), [3]);
}

#[test]
fn the_load_says_what_waits_and_how_long_senders_waited_for_room() {
    // Arrange: a chunk of three entries fills a queue of room for three;
    // a fourth entry waits for room.
    let (send, receive) = bounded(3);
    send.send(chunk(3)).expect("room");
    let sender = send.clone();
    let waiting = thread::spawn(move || {
        let started = Instant::now();
        sender.send(close(4)).expect("the receiver is there");
        started.elapsed()
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while send.load().senders_waiting == 0 && Instant::now() < deadline {
        thread::yield_now();
    }

    // Act
    let while_full = receive.load();
    thread::sleep(SOON);
    let mut taken = Vec::new();
    receive.take(&mut taken, SOON).expect("the chunk");
    let waited = waiting.join().expect("the sender finished");
    let after = send.load();

    // Assert: three entries and one sender waiting while full; after, the
    // close waiting, and the time waited counted once, as long as it was.
    assert_eq!(
        (while_full.entries, while_full.senders_waiting, while_full.waited),
        (3, 1, Duration::ZERO)
    );
    assert_eq!((after.entries, after.senders_waiting), (1, 0));
    assert!(
        after.waited >= SOON && after.waited <= waited,
        "{after:?}, waited {waited:?}"
    );
}

#[test]
fn a_take_on_an_empty_queue_waits_then_comes_back_empty() {
    // Arrange
    let (_send, receive) = bounded(4);
    let started = Instant::now();

    // Act
    let mut taken = Vec::new();
    let result = receive.take(&mut taken, SOON);

    // Assert
    assert_eq!(result, Ok(()));
    assert!(taken.is_empty());
    assert!(started.elapsed() >= SOON);
}

#[test]
fn the_receiver_gets_every_message_before_hearing_the_senders_are_gone() {
    // Arrange
    let (send, receive) = bounded(4);
    send.send(close(7)).expect("room");
    drop(send);

    // Act
    let mut taken = Vec::new();
    let first = receive.take(&mut taken, SOON);
    let second = receive.take(&mut Vec::new(), SOON);

    // Assert
    assert_eq!((first, dirs(&taken)), (Ok(()), vec![7]));
    assert_eq!(second, Err(Disconnected));
}

#[test]
fn a_waiting_receiver_wakes_when_the_last_sender_goes() {
    // Arrange
    let (send, receive) = bounded(4);
    let gone = thread::spawn(move || {
        thread::sleep(SOON);
        drop(send);
    });

    // Act
    let result = receive.take(&mut Vec::new(), Duration::from_secs(30));

    // Assert
    gone.join().expect("the sender went");
    assert_eq!(result, Err(Disconnected));
}

#[test]
fn a_sender_waiting_for_room_gets_its_message_back_when_the_receiver_goes() {
    // Arrange
    let (send, receive) = bounded(1);
    send.send(close(1)).expect("room");
    let waiting = thread::spawn(move || send.send(close(2)));
    thread::sleep(SOON);

    // Act
    drop(receive);

    // Assert
    let back = waiting.join().expect("the sender finished");
    assert!(matches!(back, Err(Gone(Message::Close { dir: DirId(2), .. }))));
}

#[test]
fn a_chunk_heavier_than_the_whole_queue_still_goes_in_alone() {
    // Arrange
    let (send, receive) = bounded(10);

    // Act
    send.send(chunk(50)).expect("an empty queue takes anything");

    // Assert
    let mut taken = Vec::new();
    receive.take(&mut taken, SOON).expect("the chunk");
    assert!(matches!(&taken[..], [Message::Chunk { batch, .. }] if batch.len() == 50));
}

#[test]
fn a_waker_ends_a_wait_at_once_with_nothing_taken() {
    // Arrange
    let (_send, receive) = bounded(4);
    let waker = receive.waker();
    let pressed = thread::spawn(move || {
        thread::sleep(SOON);
        waker.wake();
    });
    let started = Instant::now();

    // Act
    let mut taken = Vec::new();
    let result = receive.take(&mut taken, Duration::from_secs(30));

    // Assert
    pressed.join().expect("the waking thread");
    assert_eq!(result, Ok(()));
    assert!(taken.is_empty());
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[test]
fn a_wake_before_a_take_ends_that_take_and_no_later_one() {
    // Arrange
    let (_send, receive) = bounded(4);
    receive.waker().wake();

    // Act
    let first = Instant::now();
    receive.take(&mut Vec::new(), Duration::from_secs(30)).expect("open");
    let first = first.elapsed();
    let second = Instant::now();
    receive.take(&mut Vec::new(), SOON).expect("open");
    let second = second.elapsed();

    // Assert
    assert!(first < Duration::from_secs(5), "{first:?}");
    assert!(second >= SOON, "the wake ended a second take too");
}

#[test]
fn a_wake_with_messages_waiting_still_hands_them_over() {
    // Arrange
    let (send, receive) = bounded(4);
    send.send(close(1)).expect("room");
    receive.waker().wake();

    // Act
    let mut taken = Vec::new();
    receive.take(&mut taken, SOON).expect("open");

    // Assert
    assert_eq!(dirs(&taken), [1]);
}

#[test]
fn zero_timeout_take_preserves_waker_for_subsequent_blocking_take() {
    // Arrange
    let (_send, receive) = bounded(4);
    receive.waker().wake();

    // Act: non-blocking poll first, then blocking wait.
    let mut taken = Vec::new();
    receive.take(&mut taken, Duration::ZERO).expect("open");
    let started = Instant::now();
    receive.take(&mut taken, Duration::from_millis(400)).expect("open");

    // Assert: the wake from before the zero-timeout poll must still end the blocking take immediately.
    assert!(
        started.elapsed() < Duration::from_millis(150),
        "zero-timeout take swallowed waker! waited {:?}",
        started.elapsed()
    );
}

#[test]
fn bounded_zero_capacity_still_accepts_a_single_message() {
    // Arrange
    let (send, receive) = bounded(0);

    // Act
    send.send(close(7)).expect("first message goes in even at capacity 0");
    drop(send);
    let mut taken = Vec::new();
    receive.take(&mut taken, SOON).expect("received");

    // Assert
    assert_eq!(dirs(&taken), [7]);
    assert_eq!(receive.take(&mut taken, SOON), Err(Disconnected));
}
