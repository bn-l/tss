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

/// The interface as a run ended, and when each frame was drawn and each
/// pass of the loop made, counted from when the loop started.
struct Ran {
    app: App,
    drawn: Vec<Duration>,
    passes: Vec<Duration>,
}

/// The interface on a generated tree, its folders read again on the spot,
/// and the hand feeding its watch.
fn generated() -> (App, WatchFeed) {
    let (engine, sim, ids) = scan(11, 4_000);
    let (watch, feed) = Watch::manual(Path::new("home"), Reach::Whole);
    let rescanner = SimRescanner {
        sim,
        ids: Mutex::new(ids),
        sent: Arc::default(),
        focused: Arc::default(),
    };
    let app = App::new(engine, Options::default())
        .with_rescanner(Box::new(rescanner))
        .with_watch(watch);
    (app, feed)
}

/// Runs the interface on a generated tree, `prepare`d, while `script` runs
/// beside it, then quits. Whatever the script does, the loop must never
/// have gone round and round with nothing to do.
fn run_beside(prepare: impl FnOnce(&mut App), script: impl FnOnce(&Hands) + Send + 'static) -> Ran {
    let (mut app, feed) = generated();
    prepare(&mut app);
    run_with(app, feed, script)
}

/// As [`run_beside`], on `app`, its watch fed through `feed`.
fn run_with(app: App, feed: WatchFeed, script: impl FnOnce(&Hands) + Send + 'static) -> Ran {
    let (send, receive) = queue::bounded(64);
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
    assert_eq!(
        app.telemetry.spun, 0,
        "the loop went round and round with nothing to do"
    );
    let since = |at: &[Instant]| at.iter().map(|t| t.duration_since(started)).collect();
    Ran {
        drawn: since(&surface.drawn),
        passes: since(&surface.passes),
        app,
    }
}

/// The frames drawn from `from` to `to` seconds after the loop started.
fn between(drawn: &[Duration], from: f64, to: f64) -> usize {
    drawn.iter().filter(|d| (from..to).contains(&d.as_secs_f64())).count()
}

#[test]
fn with_nothing_changing_no_frame_is_drawn() {
    // Act: the first frames, then two seconds of nothing.
    let drawn = run_beside(|_| {}, |_| std::thread::sleep(Duration::from_millis(2_600))).drawn;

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
    let drawn = run_beside(|_| {}, script).drawn;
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
    let drawn = run_beside(prepare, script).drawn;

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
    let app = run_beside(|_| {}, script).app;

    // Assert: it took the tree's place, so nothing waits on it.
    assert!(app.incoming.is_none(), "the fresh scan never took the tree's place");
    assert!(!app.scanning());
}

#[test]
fn while_changes_keep_coming_after_the_os_lost_track_the_loop_sleeps_until_each_comes_rather_than_spin() {
    // Act: the OS loses track of changes, and a folder goes on changing
    // every 50 ms for a second and a half, as in a long replay or a build.
    let script = |hands: &Hands| {
        std::thread::sleep(Duration::from_millis(300));
        hands.feed.send(Changes {
            rescan_all: true,
            ..Changes::default()
        });
        for _ in 0..30 {
            hands.changed(Path::new("home"));
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(1_000));
    };
    let ran = run_beside(|_| {}, script);

    // Assert: woken for each change and each frame, about 30 times, not
    // thousands; and once they stopped, everything scanned again.
    let passes = between(&ran.passes, 0.4, 1.8);
    assert!(passes < 300, "{passes} passes of the loop in 1.4 seconds");
    assert!(ran.app.incoming.is_none() && !ran.app.scanning());
}

#[test]
fn the_replay_ending_while_folders_below_the_one_on_screen_wait_to_be_read_again_doesnt_spin() {
    // Arrange: opened on a saved scan, catching up; a first pass has asked
    // for the first of the folders on screen to be read again, the rest
    // waiting; then the replay ends.
    let (app, feed) = generated();
    let mut app = app.catching_up(0, 10, false);
    app.watch_tick();
    feed.send(Changes {
        history_done: true,
        ..Changes::default()
    });

    // Act: the loop runs on, for a second.
    let ran = run_with(app, feed, |_| std::thread::sleep(Duration::from_millis(1_000)));

    // Assert: caught up, and the loop never spun (checked by `run_with`).
    assert!(ran.app.catch_up().is_none(), "never caught up");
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

/// Folders named `junk…` still in `root`.
fn junk_left(root: &Path) -> usize {
    std::fs::read_dir(root)
        .expect("the folder")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("junk"))
        .count()
}

/// Waits up to five seconds for `done`.
fn until(done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Six folders, `junk0` to `junk5`, being moved to a stand-in Trash, one at
/// a time as a permit lets each through.
struct Going {
    dir: tempfile::TempDir,
    root: PathBuf,
    journal: PathBuf,
    permit: std::sync::mpsc::Sender<()>,
    app: App,
}

impl Going {
    fn six() -> Going {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let root = dir.path().join("home");
        for i in 0..6 {
            std::fs::create_dir_all(root.join(format!("junk{i}"))).expect("a folder");
            std::fs::write(root.join(format!("junk{i}/f")), vec![i; 9_000]).expect("a file");
        }
        let journal = dir.path().join("journal.jsonl");
        let (permit, permits) = std::sync::mpsc::channel::<()>();
        let permits = Mutex::new(permits);
        let (engine, _) = crate::testing::on_disk(&root);
        let mut app = App::new(engine, Options::default()).with_changes(crate::delete::Changes {
            deleter: Some(Arc::new(tss_delete::Deleter::new(
                tss_delete::Mode::Folder(dir.path().join("trash")),
                tss_delete::Protect::new(None, &root, &[]),
                tss_delete::Journal::at(journal.clone()),
            ))),
            replacer: None,
            between: Some(Arc::new(move || {
                let _ = permits.lock().expect("the permits").recv();
            })),
        });
        let items: Vec<crate::model::Item> = {
            let tree = app.tree().expect("a tree");
            (0..6)
                .filter_map(|i| crate::model::dir_at(tree, &root.join(format!("junk{i}"))))
                .map(crate::model::Item::Dir)
                .collect()
        };
        crate::delete::ask_for(&mut app, items, Vec::new(), crate::delete::Asking::Trash);
        let mut buf = Buffer::empty(AREA);
        let start = Instant::now();
        while app.deleting.is_none() && start.elapsed() < Duration::from_secs(5) {
            app.tick();
            crate::frame::render(&mut app, &mut buf, AREA);
            app.handle(&Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.deleting.is_some(), "the delete never started");
        Going {
            dir,
            root,
            journal,
            permit,
            app,
        }
    }
}

/// A surface in memory until it goes, as a terminal does when its window
/// is closed or the connection to it drops: nothing can be drawn then.
struct Closing {
    surface: Headless,
    gone: Arc<AtomicBool>,
}

impl Surface for Closing {
    fn draw(&mut self, app: &mut App) -> io::Result<()> {
        if self.gone.load(Ordering::Relaxed) {
            return Err(io::Error::other("the terminal is gone"));
        }
        self.surface.draw(app)
    }

    fn carry_out(&mut self, app: &mut App) -> io::Result<()> {
        self.surface.carry_out(app)
    }
}

#[test]
fn a_terminal_gone_during_a_delete_stops_it_after_the_item_in_hand_and_leaves_nothing_to_recover() {
    // Arrange
    let going = Going::six();
    let (root, permit) = (going.root.clone(), going.permit);
    let gone = Arc::new(AtomicBool::new(false));
    let mut surface = Closing {
        surface: Headless::new(AREA),
        gone: Arc::clone(&gone),
    };
    let (send, receive) = queue::bounded(64);
    let (keys, events) = crossbeam_channel::unbounded();
    let waker = receive.waker();

    // Act: two folders go; then the terminal does, found out at the next
    // frame, a key's; then the delete is let on.
    let beside = std::thread::spawn(move || {
        permit.send(()).expect("a permit");
        permit.send(()).expect("a permit");
        until(|| junk_left(&root) == 4);
        gone.store(true, Ordering::Relaxed);
        let down = Event::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        keys.send((Instant::now(), down)).expect("the loop listens");
        waker.wake();
        std::thread::sleep(Duration::from_millis(300));
        for _ in 0..4 {
            let _ = permit.send(());
        }
        keys
    });
    let ran = run_on(going.app, receive, &events, &mut surface);
    let at_the_end = junk_left(&going.root);
    let left_open = std::fs::read_to_string(&going.journal).unwrap_or_default();
    drop(beside.join().expect("the script ran"));
    std::thread::sleep(Duration::from_millis(300));
    drop(send);

    // Assert: the loop says why it ended, the delete ended before it did,
    // and nothing went on without it.
    assert!(ran.is_err(), "the loop went on without a terminal");
    assert_eq!(at_the_end, 4, "folders left as tss ended");
    assert_eq!(junk_left(&going.root), 4, "folders left after tss ended");
    assert_eq!(left_open, "", "left for --recover");
}

#[test]
fn q_during_a_delete_asks_first_then_stops_after_the_item_in_hand_and_leaves_the_rest_alone_for_good() {
    // Arrange: six folders being moved to a stand-in Trash, one at a time
    // as a gate lets each through; the dialog confirmed before the loop.
    let going = Going::six();
    let (dir, root, journal, permit) = (going.dir, going.root, going.journal, going.permit);
    let app = going.app;
    let (send, receive) = queue::bounded(64);
    let (keys, events) = crossbeam_channel::unbounded();
    let waker = receive.waker();
    let press = move |code| {
        keys.send((Instant::now(), Event::Key(KeyEvent::new(code, KeyModifiers::NONE))))
            .expect("the loop listens");
        waker.wake();
    };
    let (ended, loop_ended) = std::sync::mpsc::channel::<()>();
    let watched = root.clone();
    let beside = std::thread::spawn(move || {
        // Two go; then `q`, and `Esc` to carry on; a third goes.
        permit.send(()).expect("a permit");
        permit.send(()).expect("a permit");
        until(|| junk_left(&watched) == 4);
        press(KeyCode::Char('q'));
        std::thread::sleep(Duration::from_millis(500));
        press(KeyCode::Esc);
        permit.send(()).expect("a permit");
        until(|| junk_left(&watched) == 3);
        let after_carrying_on = junk_left(&watched);
        // `q`, and `q` again once it has been seen: stop. The thread, let
        // on, finds it must stop before the fourth.
        press(KeyCode::Char('q'));
        std::thread::sleep(Duration::from_millis(500));
        press(KeyCode::Char('q'));
        std::thread::sleep(Duration::from_millis(300));
        let stopped_at = Instant::now();
        permit.send(()).expect("a permit");
        // Should tss not quit by itself, it is let finish, to end the test.
        if loop_ended.recv_timeout(Duration::from_secs(5)).is_err() {
            for _ in 0..3 {
                let _ = permit.send(());
            }
            press(KeyCode::Char('q'));
            std::thread::sleep(Duration::from_millis(500));
            press(KeyCode::Char('q'));
        }
        (after_carrying_on, stopped_at)
    });

    // Act
    let mut surface = Headless::new(AREA);
    let app = run_on(app, receive, &events, &mut surface).expect("the loop ran");
    let quit_at = Instant::now();
    let _ = ended.send(());
    let (after_carrying_on, stopped_at) = beside.join().expect("the script ran");
    drop(send);

    // Assert: `q` then `Esc` carried on; `q` twice stopped it after the
    // third, and tss quit by itself once the thread had ended; the rest
    // are where they were, and the journal holds nothing for `--recover`.
    assert_eq!(after_carrying_on, 3);
    assert!(
        quit_at.duration_since(stopped_at) < Duration::from_secs(3),
        "tss quit only {:?} after the job stopped",
        quit_at.duration_since(stopped_at)
    );
    assert!(app.deleting.is_none());
    assert_eq!(junk_left(&root), 3);
    assert_eq!(junk_left(&dir.path().join("trash")), 3);
    let unfinished = tss_delete::Journal::at(journal.clone())
        .interrupted()
        .expect("readable");
    assert!(unfinished.is_empty(), "{unfinished:?}");
    assert_eq!(std::fs::metadata(&journal).expect("the journal").len(), 0);
}

#[test]
fn what_is_copied_goes_to_tmux_anywhere_and_to_the_desktop_only_where_the_user_sits() {
    // Arrange
    let programs = |over_ssh, shown: &[&str], there: &[&str]| {
        copiers(true, over_ssh, |name| shown.contains(&name), |p| there.contains(&p))
            .into_iter()
            .map(|(program, _)| program)
            .collect::<Vec<_>>()
    };
    let (both, all) = (["WAYLAND_DISPLAY", "DISPLAY"], ["wl-copy", "xclip", "xsel"]);

    // Act
    let remote = programs(true, &both, &all);
    let here = [
        programs(false, &both, &all),
        programs(false, &both, &["xclip", "xsel"]),
        programs(false, &["DISPLAY"], &all),
        programs(false, &["DISPLAY"], &["xsel"]),
        programs(false, &[], &all),
        programs(false, &both, &[]),
    ];

    // Assert: over SSH, the desktop is somebody else's.
    assert_eq!(remote, ["tmux"]);
    let expected: [&[&str]; 6] = if cfg!(target_os = "macos") {
        [&["tmux", "pbcopy"]; 6]
    } else if cfg!(windows) {
        [&["tmux"]; 6]
    } else {
        [
            &["tmux", "wl-copy"],
            &["tmux", "xclip"],
            &["tmux", "xclip"],
            &["tmux", "xsel"],
            &["tmux"],
            &["tmux"],
        ]
    };
    assert_eq!(here, expected);
}

#[test]
fn the_shell_opened_is_the_user_s_or_the_system_s_where_none_is_named() {
    // Arrange
    let shell = |set: &[(&str, &str)]| {
        let found = shell_of(
            |name| set.iter().find(|(n, _)| *n == name).map(|(_, v)| v.into()),
            |path| path == std::path::Path::new(r"C:\Git\bash.exe"),
        );
        found.to_string_lossy().into_owned()
    };
    let system = ("COMSPEC", r"C:\cmd.exe");

    // Act: the third as a shell from Unix names itself, which means nothing
    // to Windows.
    let got = [
        shell(&[("SHELL", r"C:\Git\bash.exe"), system]),
        shell(&[("SHELL", r"C:\Git\bash"), system]),
        shell(&[("SHELL", "/usr/bin/bash"), system]),
        shell(&[("SHELL", ""), system]),
        shell(&[]),
    ];

    // Assert
    let expected = if cfg!(windows) {
        [
            r"C:\Git\bash.exe",
            r"C:\Git\bash",
            r"C:\cmd.exe",
            r"C:\cmd.exe",
            "cmd.exe",
        ]
    } else {
        [
            r"C:\Git\bash.exe",
            r"C:\Git\bash",
            "/usr/bin/bash",
            "/bin/sh",
            "/bin/sh",
        ]
    };
    assert_eq!(got, expected);
}
