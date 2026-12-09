//! The loop run as tss runs it, on a surface in memory, with a watch fed by
//! hand (PLAN_responsive-interface.md, section 0.3).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use tss_scan::{DirId, names, queue};
use tss_watch::{Changes, Reach, Watch, WatchFeed};

use super::*;
use crate::app::Options;
use crate::testing::{SimRescanner, scan};

const AREA: Rect = Rect::new(0, 0, 140, 40);

/// What a script running beside the loop can do: change folders, through
/// the watch, and press keys.
struct Hands {
    feed: WatchFeed,
    keys: Sender<(Instant, Event)>,
    waker: queue::Waker,
}

impl Hands {
    fn press(&self, code: KeyCode) {
        let key = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        self.keys.send((Instant::now(), key)).expect("the loop listens");
        self.waker.wake();
    }

    /// Moves the mouse over the screen, as a terminal reports every move.
    fn moved(&self, column: u16, row: u16) {
        let moved = Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
        self.keys.send((Instant::now(), moved)).expect("the loop listens");
        self.waker.wake();
    }

    /// Says folder `path` changed.
    fn changed(&self, path: &Path) {
        self.feed.send(Changes {
            dirs: [path.to_owned()].into(),
            ..Changes::default()
        });
    }
}

/// Runs the interface on a generated tree, `prepare`d, while `script` runs
/// beside it, then quits. Returns the interface as it ended, and when each
/// frame was drawn, counted from when the loop started.
fn run_beside(prepare: impl FnOnce(&mut App), script: impl FnOnce(&Hands) + Send + 'static) -> (App, Vec<Duration>) {
    let (engine, sim, ids) = scan(11, 4_000);
    let (send, receive) = queue::bounded(64);
    let (watch, feed) = Watch::manual(Path::new("home"), Reach::Whole);
    let rescanner = SimRescanner {
        sim,
        ids: Mutex::new(ids),
        sent: Arc::default(),
        focused: Arc::default(),
    };
    let mut app = App::new(engine, Options::default())
        .with_rescanner(Box::new(rescanner))
        .with_watch(watch);
    prepare(&mut app);
    let (keys, events) = crossbeam_channel::unbounded();
    let hands = Hands {
        feed,
        keys,
        waker: receive.waker(),
    };
    let beside = std::thread::spawn(move || {
        script(&hands);
        hands.press(KeyCode::Char('q'));
    });
    let mut surface = Headless::new(AREA);
    let started = Instant::now();
    let app = run_on(app, receive, &events, &mut surface).expect("the loop ran");
    beside.join().expect("the script ran");
    // The scan's queue stays open, as the rescanner keeps it in tss.
    drop(send);
    let drawn = surface.drawn.iter().map(|t| t.duration_since(started)).collect();
    (app, drawn)
}

/// The frames drawn from `from` to `to` seconds after the loop started.
fn between(drawn: &[Duration], from: f64, to: f64) -> usize {
    drawn.iter().filter(|d| (from..to).contains(&d.as_secs_f64())).count()
}

#[test]
fn with_nothing_changing_no_frame_is_drawn() {
    // Act: the first frames, then two seconds of nothing.
    let (_, drawn) = run_beside(|_| {}, |_| std::thread::sleep(Duration::from_millis(2_600)));

    // Assert
    assert!(!drawn.is_empty(), "the first frame");
    assert_eq!(between(&drawn, 0.6, 2.6), 0, "{drawn:?}");
}

#[test]
fn a_mouse_moving_over_the_screen_draws_nothing_and_isnt_timed_as_input_waiting_for_a_frame() {
    // Arrange: the record of this thread's jobs, empty.
    let _ = jobs::take();

    // Act: the mouse moves; a second later, a key.
    let script = |hands: &Hands| {
        std::thread::sleep(Duration::from_millis(600));
        hands.moved(10, 10);
        std::thread::sleep(Duration::from_millis(1_000));
        hands.press(KeyCode::Down);
        std::thread::sleep(Duration::from_millis(300));
    };
    let (_, drawn) = run_beside(|_| {}, script);
    let record = jobs::take();

    // Assert: no frame for the move, and the key's came at once: the
    // second before it isn't counted as input waiting.
    assert_eq!(between(&drawn, 0.7, 1.55), 0, "{drawn:?}");
    let waited = record
        .iter()
        .find(|s| s.name == "key to frame")
        .expect("the key's frame");
    assert!(waited.max < Duration::from_millis(100), "{waited:?}");
}

#[test]
fn changes_only_outside_the_folder_on_screen_draw_at_most_two_frames_a_second() {
    // Arrange: a folder on screen, and another folder beside it, changing.
    let place: Arc<Mutex<Option<PathBuf>>> = Arc::default();
    let elsewhere = Arc::clone(&place);
    let prepare = move |app: &mut App| {
        let shown = {
            let tree = app.tree().expect("a tree");
            let tops: Vec<DirId> = tree
                .children(DirId::ROOT)
                .filter(|&d| tree.children(d).next().is_some())
                .collect();
            let other = tree.children(tops[1]).next().expect("a folder in another");
            *elsewhere.lock().expect("the place") = Some(PathBuf::from(names::to_os(&tree.path(other))));
            tops[0]
        };
        app.open(shown, None);
    };

    // Act: a change five times a second for two seconds.
    let script = move |hands: &Hands| {
        std::thread::sleep(Duration::from_millis(500));
        let path = place.lock().expect("the place").clone().expect("set before the loop");
        for _ in 0..10 {
            hands.changed(&path);
            std::thread::sleep(Duration::from_millis(200));
        }
        std::thread::sleep(Duration::from_millis(600));
    };
    let (_, drawn) = run_beside(prepare, script);

    // Assert: from when changes start to come in, half a second after the
    // first, to when the last has been read.
    let frames = between(&drawn, 1.0, 3.0);
    assert!(frames <= 4, "{frames} frames in two seconds: {drawn:?}");
}

#[test]
fn a_fresh_scan_of_everything_that_finishes_within_one_pass_is_still_noticed() {
    // Act: the OS loses track of changes; the fresh scan, of a small tree,
    // is done as soon as it starts.
    let script = |hands: &Hands| {
        std::thread::sleep(Duration::from_millis(300));
        hands.feed.send(Changes {
            rescan_all: true,
            ..Changes::default()
        });
        std::thread::sleep(Duration::from_millis(1_500));
    };
    let (app, _) = run_beside(|_| {}, script);

    // Assert: it took the tree's place, so nothing waits on it.
    assert!(app.incoming.is_none(), "the fresh scan never took the tree's place");
    assert!(!app.scanning());
}

#[test]
fn the_duplicates_search_runs_to_its_end_in_the_loop_and_the_tab_shows_what_it_found() {
    // Arrange: a.bin and its copy b.bin, on disk; the tab opened by key.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).expect("a folder");
    for f in ["a.bin", "b.bin"] {
        std::fs::write(root.join(f), vec![7u8; 2 << 20]).expect("a file");
    }
    let (engine, _) = crate::testing::on_disk(&root);
    let app = App::new(engine, Options::default()).with_finder(Box::new(|| {
        tss_duplicates::Finder::start(Arc::new(tss_duplicates::Disk), 2, tss_duplicates::Reading::default())
    }));
    let (send, receive) = queue::bounded(64);
    let (keys, events) = crossbeam_channel::unbounded();
    let waker = receive.waker();
    let press = move |code| {
        keys.send((Instant::now(), Event::Key(KeyEvent::new(code, KeyModifiers::NONE))))
            .expect("the loop listens");
        waker.wake();
    };
    let beside = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        press(KeyCode::Char('3'));
        std::thread::sleep(Duration::from_millis(3_000));
        press(KeyCode::Char('q'));
    });

    // Act
    let mut surface = Headless::new(AREA);
    let app = run_on(app, receive, &events, &mut surface).expect("the loop ran");
    beside.join().expect("the keys");
    drop(send);

    // Assert: done, and the last frame shows the group.
    let d = app.dupes.as_ref().expect("the tab");
    assert!(!d.busy(), "the search never finished");
    let shown: String = surface.buffer().content().iter().map(|c| c.symbol()).collect();
    assert!(shown.contains("file ×2"), "{shown}");
}
