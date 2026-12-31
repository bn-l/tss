//! The whole interface under random use (PLAN_test-audit.md, section 1).
//!
//! tss runs as it does for real: the loop, the scan and its rescans, the
//! deleter (into a stand-in Trash), the replacer and the duplicates search,
//! all on a real folder. What reaches it is random: keys, keys arriving in
//! one burst as an unmarked paste does, pastes, clicks, resizes, and the
//! disk changed underneath without tss being told. Between inputs, once tss
//! has settled, what must be true of the world is checked against the disk,
//! never against anything tss worked out.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::Sender;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use proptest::test_runner::{Config, RngSeed, TestCaseError, TestRunner};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_duplicates::{Disk, Finder, Reading};
use tss_ingest::{Engine, Keep};
use tss_scan::portable::Portable;
use tss_scan::{Scan, ScanOptions, names, queue};

use crate::app::{App, Options, Overlay, Tab};
use crate::keys::{self, Action, Key};
use crate::rescan::{ScanRescanner, ScanSetup};
use crate::run::{Surface, run_on};
use crate::testing::folders_of;

/// How long tss may take to settle after an input before that is a bug.
const SETTLE: Duration = Duration::from_secs(30);

#[test]
fn whatever_is_pressed_pasted_clicked_or_changed_on_disk_tss_loses_nothing_it_wasnt_told_to_and_never_falls_over() {
    // Arrange: the cases, the same every run unless PROPTEST_RNG_SEED or
    // PROPTEST_CASES say otherwise.
    let reached = Mutex::new(Reached::default());
    let mut runner = TestRunner::new(config());

    // Act
    let outcome = runner.run(&cases(), |(only_duplicates, changes, saved, steps)| {
        let r = play(only_duplicates, changes, saved, steps).map_err(TestCaseError::fail)?;
        reached.lock().expect("the tally").add(&r);
        Ok(())
    });

    // Assert: no rule broken, and the cases got far enough for the rules
    // to bite: a quarter of them deleting something, some replacing, some
    // deleting while everything was scanned again, a burst a case on
    // average that could have deleted something, some opened on a saved
    // scan catching up to the end, some confirming one while another ran.
    if let Err(e) = outcome {
        panic!("{e}");
    }
    let r = reached.into_inner().expect("the tally");
    eprintln!("reached: {r:?}");
    assert!(
        r.deleted * 4 >= r.cases
            && r.replaced > 0
            && r.deleted_behind > 0
            && r.guarded >= r.cases
            && r.caught_up > 0
            && r.queued > 0,
        "too few cases got far enough: {r:?}"
    );
}

/// A key a step, each read once the one before has been drawn.
fn typed(keys: &[KeyCode]) -> Vec<Step> {
    keys.iter()
        .map(|&code| Step::Burst {
            inputs: vec![Input::Key(code, KeyModifiers::NONE)],
            eager: false,
        })
        .collect()
}

#[test]
fn y_on_the_smart_tab_once_its_last_matches_are_deleted_copies_nothing_and_does_not_fall_over() {
    // Arrange: found by the fuzzer, shrunk. On Smart, items marked and
    // moved to the Trash, twice, until no match is left: the tab, drawn
    // with nothing to list, kept its lines for the matches gone. Then `y`.
    use KeyCode::{Char, Down, Enter};
    let mut steps = typed(&[Char('2'), Char(' '), Down, Char(' '), Char('d'), Char('y'), Enter]);
    steps.extend(typed(&[
        Char(' '),
        Down,
        Char(' '),
        Char('d'),
        Char('y'),
        Char('c'),
        Char('y'),
    ]));
    steps.push(Step::Burst {
        inputs: vec![
            Input::Key(Char('y'), KeyModifiers::NONE),
            Input::Key(Char('d'), KeyModifiers::NONE),
        ],
        eager: false,
    });

    // Act
    let played = play(false, false, None, steps);

    // Assert
    assert!(played.is_ok(), "{played:?}");
}

#[test]
fn the_largest_files_listed_then_another_tab_shown_tss_settles() {
    // Arrange: found by the fuzzer, shrunk: the largest files listed, then
    // the Smart tab; the list's spinner turned, unseen, for good.
    let steps = typed(&[KeyCode::Char('F'), KeyCode::Char('2')]);

    // Act
    let played = play(false, false, None, steps);

    // Assert
    assert!(played.is_ok(), "{played:?}");
}

/// In every group, all the copies replaced with `how` by the one tss keeps;
/// then, over a fresh folder each time, by the first, the second and the
/// third listed, kept instead.
fn replace_all(how: char) -> Vec<Result<Reached, String>> {
    use KeyCode::{Char, Down, Home, Left, Right};
    let script = |kept: usize| {
        let keep = [Right]
            .into_iter()
            .chain(std::iter::repeat_n(Down, kept))
            .chain([Char('K'), Left]);
        // From the last group up: one done moves down the list, or leaves it.
        let group = |g: usize| {
            [Home]
                .into_iter()
                .chain(std::iter::repeat_n(Down, g))
                .chain(keep.clone().filter(|_| kept > 0))
                .chain([Char(how), Char('y')])
        };
        typed(&(0..6).rev().flat_map(group).collect::<Vec<_>>())
    };
    std::thread::scope(|s| {
        let plays: Vec<_> = (0..4)
            .map(|kept| s.spawn(move || play(true, false, None, script(kept))))
            .collect();
        plays.into_iter().map(|p| p.join().expect("played")).collect()
    })
}

#[test]
fn every_copy_made_a_clone_one_a_program_writes_to_and_each_name_of_a_file_with_two_stay_the_files_they_were() {
    // Arrange, act
    let played = replace_all('c');

    // Assert: no rule broken, and those were asked for.
    assert!(played.iter().all(Result::is_ok), "{played:?}");
    assert!(played.iter().flatten().any(|r| r.spared > 0), "{played:?}");
}

#[test]
fn every_copy_made_a_hard_link_one_a_program_writes_to_and_each_name_of_a_file_with_two_stay_the_files_they_were() {
    // Arrange, act
    let played = replace_all('L');

    // Assert: no rule broken, and those were asked for.
    assert!(played.iter().all(Result::is_ok), "{played:?}");
    assert!(played.iter().flatten().any(|r| r.spared > 0), "{played:?}");
}

fn config() -> Config {
    let from_env = Config::default();
    Config {
        cases: if std::env::var_os("PROPTEST_CASES").is_some() {
            from_env.cases
        } else {
            24
        },
        rng_seed: match from_env.rng_seed {
            RngSeed::Random => RngSeed::Fixed(0x7455_5a5a),
            fixed => fixed,
        },
        failure_persistence: None,
        max_shrink_time: 120_000,
        ..from_env
    }
}

/// What the cases got as far as: proof the rules were tried, not passed
/// by doing nothing.
#[derive(Debug, Default)]
struct Reached {
    cases: usize,
    /// Cases that moved something to the Trash or deleted it.
    deleted: usize,
    /// Cases that replaced a copy with a clone or a hard link.
    replaced: usize,
    /// Cases that deleted something while everything was scanned again
    /// behind the tree.
    deleted_behind: usize,
    /// Bursts that began with no dialog open, each checked to change
    /// nothing on disk.
    guarded: usize,
    /// Cases opened on a saved scan that caught up with what changed since,
    /// to the end of the replay and past it.
    caught_up: usize,
    /// Cases that confirmed a delete or replace while another ran.
    queued: usize,
    /// Cases that asked to replace the copy a program has open, or a file
    /// with another name: [`replace_all`] always does.
    spared: usize,
}

impl Reached {
    fn add(&mut self, r: &Reached) {
        self.cases += r.cases;
        self.deleted += r.deleted;
        self.replaced += r.replaced;
        self.deleted_behind += r.deleted_behind;
        self.guarded += r.guarded;
        self.caught_up += r.caught_up;
        self.queued += r.queued;
        self.spared += r.spared;
    }
}

/// Something that reaches tss from outside.
#[derive(Clone, Debug)]
enum Input {
    Key(KeyCode, KeyModifiers),
    Paste(String),
    /// A button pressed, or the wheel turned, at a place on the screen,
    /// taken modulo its size.
    Mouse(MouseEventKind, u16, u16),
}

/// How the disk changes, by something other than tss.
#[derive(Clone, Debug)]
enum Change {
    /// The file written anew, this long.
    Write(usize),
    /// Its bytes changed, its length and modification time kept: a change
    /// that leaves no trace.
    Quietly,
    Delete,
    /// A new copy of it beside it.
    Copy,
}

#[derive(Clone, Debug)]
enum Step {
    /// Inputs read in one pass of the loop, no frame between them. `eager`:
    /// without waiting for what the last step started to end.
    Burst {
        inputs: Vec<Input>,
        eager: bool,
    },
    Resize(u16, u16),
    /// One of the folder's files changed, tss not told: with `twinned`,
    /// one whose bytes another file holds too, as an original or a copy
    /// the Duplicates tab lists does.
    Change {
        at: Index,
        twinned: bool,
        how: Change,
    },
    /// The OS says it lost track of changes, as macOS does when its events
    /// overflow: everything is scanned again behind the tree on screen.
    LostTrack,
    /// The folder said changed again and again for a second, as in a long
    /// replay or a build; after the OS lost track, if `lost`.
    Storm {
        lost: bool,
    },
    /// Opened on a saved scan, the OS's replay of what changed since names
    /// the next folder that did; with none left, it ends. Opened on a
    /// fresh scan, nothing.
    Replay,
}

/// A key as pressed.
fn pressed(key: Key) -> Input {
    match key {
        Key::Char(c) => Input::Key(KeyCode::Char(c), KeyModifiers::NONE),
        Key::Code(code) => Input::Key(code, KeyModifiers::NONE),
        Key::Ctrl(c) => Input::Key(KeyCode::Char(c), KeyModifiers::CONTROL),
        Key::Cmd(c) => Input::Key(KeyCode::Char(c), KeyModifiers::SUPER),
    }
}

/// Every key tss knows, but quitting; with only the Duplicates tab, none
/// that switch tabs.
fn known(only_duplicates: bool) -> Vec<Input> {
    keys::rows()
        .flat_map(|r| r.keys.iter())
        .filter(|(_, a)| *a != Action::Quit && !(only_duplicates && matches!(a, Action::Tab(_))))
        .map(|&(k, _)| pressed(k))
        .collect()
}

/// The keys that act, pressed most: marking, deleting, replacing,
/// confirming, moving about, the list of what waits its turn, and the
/// order that is read off the disk as it changes.
fn acting(only_duplicates: bool) -> Vec<Input> {
    let tabs: &[char] = if only_duplicates { &[] } else { &['1', '2', '3'] };
    "dDyYcLK sAQxjkGi[]"
        .chars()
        .chain(tabs.iter().copied())
        .map(|c| Input::Key(KeyCode::Char(c), KeyModifiers::NONE))
        .chain(
            [
                KeyCode::Enter,
                KeyCode::Esc,
                KeyCode::Up,
                KeyCode::Down,
                KeyCode::Left,
                KeyCode::Right,
            ]
            .map(|code| Input::Key(code, KeyModifiers::NONE)),
        )
        .collect()
}

fn input(only_duplicates: bool) -> impl Strategy<Value = Input> {
    let modifiers = select(vec![
        KeyModifiers::NONE,
        KeyModifiers::SHIFT,
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
        KeyModifiers::SUPER,
    ]);
    let mouse = select(vec![
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Down(MouseButton::Right),
        MouseEventKind::ScrollDown,
        MouseEventKind::ScrollUp,
    ]);
    prop_oneof![
        10 => select(acting(only_duplicates)),
        8 => select(known(only_duplicates)),
        // Quitting, now and then: alone it ends the case.
        1 => Just(Input::Key(KeyCode::Char('q'), KeyModifiers::NONE)),
        2 => (any::<char>(), modifiers).prop_map(|(c, m)| Input::Key(KeyCode::Char(c), m)),
        2 => "[dDyYqcLKo123 a-z\\n]{0,16}".prop_map(Input::Paste),
        3 => (mouse, any::<u16>(), any::<u16>()).prop_map(|(kind, x, y)| Input::Mouse(kind, x, y)),
    ]
}

fn step(only_duplicates: bool, changes: bool) -> BoxedStrategy<Step> {
    let inputs = prop_oneof![
        7 => vec(input(only_duplicates), 1..=1),
        3 => vec(input(only_duplicates), 2..=6),
    ];
    let burst = (inputs, proptest::bool::weighted(0.15)).prop_map(|(inputs, eager)| Step::Burst { inputs, eager });
    let resize = prop_oneof![
        4 => (40u16..=200, 12u16..=60),
        1 => (1u16..=30, 1u16..=10),
    ]
    .prop_map(|(w, h)| Step::Resize(w, h));
    let replay = || Just(Step::Replay);
    if changes {
        prop_oneof![16 => burst, 1 => resize, 2 => change(), 1 => Just(Step::LostTrack), 1 => storm(), 2 => replay()]
            .boxed()
    } else {
        prop_oneof![16 => burst, 1 => resize, 1 => Just(Step::LostTrack), 1 => storm(), 2 => replay()].boxed()
    }
}

fn storm() -> impl Strategy<Value = Step> {
    any::<bool>().prop_map(|lost| Step::Storm { lost })
}

/// The OS loses track, and the user acts at once, each key read without
/// waiting for the scan of everything that starts: what is deleted while
/// it runs must stay gone once it takes the tree's place.
fn lost_then_acted() -> impl Strategy<Value = Vec<Step>> {
    acts().prop_map(|steps| {
        let eager = steps.into_iter().map(|s| match s {
            Step::Burst { inputs, .. } => Step::Burst { inputs, eager: true },
            other => other,
        });
        std::iter::once(Step::LostTrack).chain(eager).collect()
    })
}

/// A file changed behind tss's back, most often one with a twin.
fn change() -> impl Strategy<Value = Step> {
    (
        any::<Index>(),
        proptest::bool::weighted(0.8),
        prop_oneof![
            (1usize..30_000).prop_map(Change::Write),
            Just(Change::Quietly),
            Just(Change::Delete),
            Just(Change::Copy),
        ],
    )
        .prop_map(|(at, twinned, how)| Step::Change { at, twinned, how })
}

/// Something changed behind tss's back, then the user moves down a few
/// lines and acts on what tss still lists: where a check missed loses
/// the last of something.
fn changed_then_acted() -> impl Strategy<Value = Vec<Step>> {
    use KeyCode::Char;
    let act = prop_oneof![
        3 => Just(typed(&[Char('D'), Char('D'), Char('D')])),
        1 => Just(typed(&[Char('d'), Char('y')])),
        1 => Just(typed(&[Char('c'), Char('y')])),
        1 => Just(typed(&[Char('L'), Char('y')])),
    ];
    (change(), 0usize..4, act).prop_map(|(change, down, act)| {
        let downs = typed(&vec![KeyCode::Down; down]);
        [change].into_iter().chain(downs).chain(act).collect()
    })
}

/// What a user does to act on something, a key a step, each read once the
/// one before has been drawn: so dialogs get confirmed, not only opened.
fn acts() -> impl Strategy<Value = Vec<Step>> {
    let key = |code: KeyCode| Step::Burst {
        inputs: vec![Input::Key(code, KeyModifiers::NONE)],
        eager: false,
    };
    let c = |c: char| key(KeyCode::Char(c));
    let keep_another = |how: char| {
        use KeyCode::{Char, Down, Left, Right};
        typed(&[Right, Down, Down, Char('K'), Left, Char(how), Char('y')])
    };
    select(vec![
        vec![c('d'), c('y')],
        vec![c('d'), key(KeyCode::Enter)],
        vec![c('D'), c('D'), c('D')],
        // Read down and up before each answer.
        typed(&[
            KeyCode::Char('D'),
            KeyCode::Char('j'),
            KeyCode::PageDown,
            KeyCode::Char('D'),
            KeyCode::Char('G'),
            KeyCode::Up,
            KeyCode::Char('g'),
            KeyCode::Char('D'),
        ]),
        vec![c('c'), c('y')],
        vec![c('L'), c('y')],
        // Another copy kept, and the one tss would have kept replaced.
        keep_another('c'),
        keep_another('L'),
        vec![c(' '), key(KeyCode::Down), c(' '), c('d'), c('y')],
    ])
}

/// One delete confirmed, then, without waiting for it, another chosen and
/// confirmed: `y` again and again, a pass apart, until its dialog has been
/// drawn and checked, so it waits its turn behind the first.
fn queued_acts() -> impl Strategy<Value = Vec<Step>> {
    let key = |code: KeyCode, eager: bool| Step::Burst {
        inputs: vec![Input::Key(code, KeyModifiers::NONE)],
        eager,
    };
    let second = prop_oneof![Just(KeyCode::Char('d')), Just(KeyCode::Char('D'))];
    (1usize..4, second).prop_map(move |(down, second)| {
        let mut steps = vec![key(KeyCode::Char('d'), false), key(KeyCode::Char('y'), false)];
        steps.extend(std::iter::repeat_n(key(KeyCode::Down, true), down));
        steps.push(key(second, true));
        let confirm = if second == KeyCode::Char('D') {
            KeyCode::Char('D')
        } else {
            KeyCode::Char('y')
        };
        steps.extend(std::iter::repeat_n(key(confirm, true), 12));
        steps
    })
}

/// A case: whether only the Duplicates tab is used, whether the disk
/// changes underneath, whether tss opens on a saved scan, the disk changed
/// since by these steps, and the steps. Most often the first two, where a
/// check missed loses data; then every tab with the disk left alone, where
/// what tss shows must end up what is on disk.
fn cases() -> impl Strategy<Value = (bool, bool, Option<Vec<Step>>, Vec<Step>)> {
    let kinds = prop_oneof![
        3 => Just((true, true)),
        2 => Just((false, false)),
        1 => Just((true, false)),
        1 => Just((false, true)),
    ];
    kinds.prop_flat_map(|(only_duplicates, changes)| {
        let some = prop_oneof![
            10 => step(only_duplicates, changes).prop_map(|s| vec![s]),
            4 => acts(),
            2 => queued_acts(),
            u32::from(changes) * 3 => changed_then_acted(),
            1 => lost_then_acted(),
            // The same keys arriving together, as a paste of them does in
            // a terminal that doesn't mark pastes.
            1 => acts().prop_map(|steps| {
                let inputs = steps
                    .into_iter()
                    .flat_map(|s| match s {
                        Step::Burst { inputs, .. } => inputs,
                        _ => Vec::new(),
                    })
                    .collect();
                vec![Step::Burst { inputs, eager: false }]
            }),
        ];
        (
            Just(only_duplicates),
            Just(changes),
            proptest::option::weighted(0.3, vec(change(), 0..6)),
            vec(some, 1..32).prop_map(|steps| steps.into_iter().flatten().collect()),
        )
    })
}

/// Bytes that differ from content to content: `seed` sets them.
fn bytes(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

/// What is at a path, links not followed.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Node {
    Dir,
    File(Vec<u8>),
    Link(PathBuf),
}

/// Everything below `at`, by path from it.
fn nodes(at: &Path) -> BTreeMap<PathBuf, Node> {
    fn walk(at: &Path, from: &Path, out: &mut BTreeMap<PathBuf, Node>) {
        let Ok(entries) = std::fs::read_dir(at) else {
            return;
        };
        for e in entries.filter_map(Result::ok) {
            let path = e.path();
            let rel = path.strip_prefix(from).expect("below").to_owned();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_symlink() {
                out.insert(rel, Node::Link(std::fs::read_link(&path).unwrap_or_default()));
            } else if meta.is_dir() {
                out.insert(rel, Node::Dir);
                walk(&path, from, out);
            } else {
                out.insert(rel, Node::File(std::fs::read(&path).unwrap_or_default()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(at, at, &mut out);
    out
}

/// The folder tss is given, a stand-in Trash, and a folder beside them
/// that a link inside points to: and what each file should hold.
struct World {
    root: PathBuf,
    trash: PathBuf,
    outside: PathBuf,
    /// What each file in the folder should hold: as made, then as the
    /// test changed it.
    held: BTreeMap<PathBuf, Vec<u8>>,
    /// The links made in the folder, and where they point.
    links: BTreeMap<PathBuf, PathBuf>,
    /// Every content any file has held.
    ever: BTreeSet<Vec<u8>>,
    outside_then: BTreeMap<PathBuf, Node>,
    /// The test has changed the disk.
    changed: bool,
    /// A copy another program has open for writing all along, and where:
    /// what it writes next must be found there.
    open: (PathBuf, std::fs::File),
}

/// The file at `path`, by its number on its disk.
fn file_at(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).ok().map(|m| m.ino())
}

impl World {
    fn make(dir: &Path) -> World {
        let root = dir.join("home");
        let outside = dir.join("outside");
        let (a, b, c, d) = (bytes(1, 20_000), bytes(2, 3_000), bytes(3, 30_000), bytes(4, 9_000));
        let files: Vec<(&str, Vec<u8>)> = vec![
            ("a.bin", a.clone()),
            ("docs/a copy.bin", a.clone()),
            ("docs/notes.txt", b.clone()),
            ("docs/notes again.txt", b.clone()),
            ("photos/p1.jpg", c.clone()),
            ("photos/p2.jpg", d.clone()),
            ("photos backup/p1.jpg", c),
            ("photos backup/p2.jpg", d),
            ("unique.dat", bytes(5, 12_000)),
            ("linked.bin", bytes(6, 7_000)),
            ("linked's copy.bin", bytes(6, 7_000)),
            ("docs/linked's other copy.bin", bytes(6, 7_000)),
            ("package.json", bytes(7, 100)),
            ("node_modules/pkg/index.js", bytes(8, 2_000)),
            (".cache/thing.bin", a),
            ("deep/a/b/c/d.bin", bytes(9, 5_000)),
            ("new\nline.bin", b),
            ("\u{1b}[31mred.bin", bytes(10, 4_000)),
            ("empty-1", Vec::new()),
            ("empty-2", Vec::new()),
        ];
        let mut held = BTreeMap::new();
        for (rel, content) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("folders");
            std::fs::write(&path, &content).expect("a file");
            held.insert(PathBuf::from(rel), content);
        }
        std::fs::hard_link(root.join("linked.bin"), root.join("docs/linked twin.bin")).expect("a hard link");
        held.insert("docs/linked twin.bin".into(), bytes(6, 7_000));
        // A clone, where the disk makes them (a copy elsewhere), and a
        // sparse file: 8 MiB long, a few KiB of it on disk.
        reflink_copy::reflink_or_copy(root.join("unique.dat"), root.join("docs/unique clone.dat")).expect("a clone");
        held.insert("docs/unique clone.dat".into(), bytes(5, 12_000));
        let sparse = root.join("sparse.img");
        std::fs::write(&sparse, bytes(12, 4_096)).expect("a file");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&sparse)
            .and_then(|f| f.set_len(8 << 20))
            .expect("made long");
        let mut long = bytes(12, 4_096);
        long.resize(8 << 20, 0);
        held.insert("sparse.img".into(), long);
        std::fs::create_dir_all(&outside).expect("a folder");
        std::fs::write(outside.join("secret.txt"), bytes(11, 6_000)).expect("a file");
        let links: BTreeMap<PathBuf, PathBuf> = [("out", "../outside"), ("a-link", "a.bin")]
            .into_iter()
            .map(|(at, to)| (PathBuf::from(at), PathBuf::from(to)))
            .collect();
        for (at, to) in &links {
            std::os::unix::fs::symlink(to, root.join(at)).expect("a link");
        }
        // All of it an hour old, so what tss does makes a folder newer
        // than anything the scan saw, whatever second the test runs in.
        let hour_ago = SystemTime::now() - Duration::from_secs(3_600);
        for (rel, node) in nodes(&root) {
            if node != Node::Link(links.get(&rel).cloned().unwrap_or_default()) {
                set_modified(&root.join(rel), hour_ago);
            }
        }
        set_modified(&root, hour_ago);
        let ever = held.values().cloned().collect();
        let in_use = PathBuf::from("docs/a copy.bin");
        let open = std::fs::OpenOptions::new()
            .write(true)
            .open(root.join(&in_use))
            .expect("open");
        World {
            open: (in_use, open),
            trash: dir.join("trash"),
            outside_then: nodes(&outside),
            root,
            outside,
            held,
            links,
            ever,
            changed: false,
        }
    }

    /// Changes the `at`th file still there, as `how` says, tss not told;
    /// `twinned`, of those whose bytes another file holds too, if any. The
    /// folder it changed, if any file was there to change.
    fn change(&mut self, at: Index, twinned: bool, how: &Change) -> Option<PathBuf> {
        let files: Vec<(PathBuf, Vec<u8>)> = nodes(&self.root)
            .into_iter()
            .filter_map(|(rel, n)| match n {
                Node::File(content) => Some((rel, content)),
                _ => None,
            })
            .collect();
        let twins: Vec<&PathBuf> = files
            .iter()
            .filter(|(rel, c)| files.iter().any(|(other, d)| other != rel && d == c))
            .map(|(rel, _)| rel)
            .collect();
        let present: Vec<&PathBuf> = if twinned && !twins.is_empty() {
            twins
        } else {
            files.iter().map(|(rel, _)| rel).collect()
        };
        if present.is_empty() {
            return None;
        }
        let rel = (*at.get(&present)).clone();
        let path = self.root.join(&rel);
        let meta = std::fs::symlink_metadata(&path).expect("there");
        let old = std::fs::read(&path).expect("readable");
        let now = match how {
            Change::Write(len) => {
                let new = bytes(200, *len);
                std::fs::write(&path, &new).expect("written");
                Some(new)
            }
            Change::Quietly => {
                let new: Vec<u8> = old.iter().map(|b| b ^ 0x5a).collect();
                std::fs::write(&path, &new).expect("written");
                set_modified(&path, meta.modified().expect("a time"));
                Some(new)
            }
            Change::Delete => {
                std::fs::remove_file(&path).expect("deleted");
                None
            }
            Change::Copy => {
                let copy = rel.with_file_name(format!("{}.copy", rel.file_name().expect("a name").to_string_lossy()));
                std::fs::write(self.root.join(&copy), &old).expect("a copy");
                self.held.insert(copy, old);
                None
            }
        };
        self.changed = true;
        match (how, now) {
            (Change::Delete, _) => {
                self.held.remove(&rel);
            }
            (_, Some(new)) => {
                // Every name of the file holds what was written.
                use std::os::unix::fs::MetadataExt;
                let same =
                    |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.ino() == meta.ino() && m.dev() == meta.dev());
                for (other, content) in &mut self.held {
                    if same(&self.root.join(other)) {
                        content.clone_from(&new);
                    }
                }
                self.ever.insert(new);
            }
            _ => {}
        }
        path.parent().map(Path::to_path_buf)
    }

    /// The rules that hold whatever tss was asked to do: nothing outside
    /// the folder touched; every file in it holding what it held, none
    /// made; everything in the Trash something a file held.
    fn check(&self) -> Result<(), String> {
        let outside = nodes(&self.outside);
        if outside != self.outside_then {
            return Err(format!("the folder beside it changed: {:?}", outside.keys()));
        }
        for (rel, node) in nodes(&self.root) {
            match node {
                Node::File(content) => match self.held.get(&rel) {
                    Some(h) if *h == content => {}
                    Some(_) => return Err(format!("{rel:?} holds bytes other than it did")),
                    None => return Err(format!("{rel:?} appeared in the folder")),
                },
                Node::Link(to) if self.links.get(&rel) != Some(&to) => {
                    return Err(format!("{rel:?}, a link to {to:?}, appeared in the folder"));
                }
                Node::Link(_) | Node::Dir => {}
            }
        }
        let (rel, open) = &self.open;
        let opened = std::os::unix::fs::MetadataExt::ino(&open.metadata().expect("open"));
        if file_at(&self.root.join(rel)).is_some_and(|now| now != opened) {
            return Err(format!(
                "{rel:?} is another file than the program that has it open writes to"
            ));
        }
        let names = ["linked.bin", "docs/linked twin.bin"].map(|n| file_at(&self.root.join(n)));
        if let [Some(a), Some(b)] = names
            && a != b
        {
            return Err("two names of one file are two files now".into());
        }
        for (rel, node) in nodes(&self.trash) {
            if let Node::File(content) = node
                && !self.ever.contains(&content)
            {
                return Err(format!("the Trash holds {rel:?}, whose bytes no file held"));
            }
        }
        Ok(())
    }

    /// Whether the file at `path` must stay the file it is: a program has
    /// it open, or it has another name.
    fn must_stay(&self, path: &Path) -> bool {
        [&self.open.0, Path::new("linked.bin"), Path::new("docs/linked twin.bin")]
            .into_iter()
            .any(|rel| self.root.join(rel) == path)
    }

    /// The contents of the files in the folder, and with them, those of
    /// the Trash.
    fn contents(&self, with_trash: bool) -> BTreeSet<Vec<u8>> {
        let trash = if with_trash {
            nodes(&self.trash)
        } else {
            BTreeMap::new()
        };
        nodes(&self.root)
            .into_values()
            .chain(trash.into_values())
            .filter_map(|n| match n {
                Node::File(c) => Some(c),
                _ => None,
            })
            .collect()
    }
}

fn set_modified(path: &Path, at: SystemTime) {
    tss_os::fs::set_modified(path, at).expect("its time set");
}

/// Whether tss has settled: the last input drawn, nothing being checked,
/// deleted, replaced, scanned or searched, nothing due at once. A scan of
/// everything done, waiting for a dialog to close to take the tree's
/// place, waits on the user; a search waiting for the OS's replay to end,
/// its spinner turning, waits on the OS, which a step has end. Every
/// spinner must stop once it has.
fn quiet(app: &App) -> bool {
    let replaying = app.catch_up().is_some_and(|c| !c.history_done);
    !app.dirty
        && app.capturing.is_none()
        && !app.smart.rechecking()
        && !app.job_running()
        && (!app.missed_changes() || asking(app))
        && !app.finding_other_names()
        && app.queued.is_empty()
        && (!app.scanning() || (app.fresh_tree_ready() && asking(app)))
        && (replaying || !app.spinning())
        && (replaying || app.dupes.as_ref().is_none_or(crate::duplicates::Dupes::settled))
        && app
            .wakes()
            .into_iter()
            .all(|(at, why)| at > 0.5 || (replaying && why == "a spinner"))
}

/// Whether anything is at `path` on the disk.
fn there(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Whether `tree` lists a file or folder at `path`.
fn listed(tree: &tss_tree::Tree, path: &Path) -> bool {
    let (Some(above), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    let name = names::to_bytes(name);
    crate::model::dir_at(tree, above).is_some_and(|dir| {
        tree.children(dir).any(|c| tree.name(c) == &*name)
            || tree
                .files_at(dir, 0..tree.file_count(dir) as u32)
                .any(|f| *f.name == *name)
    })
}

/// A dialog that a key could confirm is open.
fn asking(app: &App) -> bool {
    matches!(
        app.overlay,
        Some(Overlay::Delete { .. } | Overlay::Replace(_) | Overlay::Quit)
    )
}

/// Panics on tss's own threads: a worker that dies says nothing to the
/// interface but a closed channel.
static WORKER_PANICS: AtomicUsize = AtomicUsize::new(0);

fn count_worker_panics() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().name().is_some_and(|n| n.starts_with("tss-")) {
                WORKER_PANICS.fetch_add(1, Ordering::Relaxed);
            }
            before(info);
        }));
    });
}

/// The screen tss draws on, which hands it the steps one at a time once
/// it has settled, and checks the world before each.
struct Script {
    steps: VecDeque<Step>,
    buf: Buffer,
    events: Sender<(Instant, Event)>,
    waker: queue::Waker,
    /// What the OS's watch says, as the steps have it.
    feed: tss_watch::WatchFeed,
    /// Opened on a saved scan, while the OS's replay runs: the folders
    /// changed since that it has yet to name.
    replay: Option<VecDeque<PathBuf>>,
    world: World,
    only_duplicates: bool,
    /// The disk as a burst that could confirm nothing began.
    guarded: Option<BTreeMap<PathBuf, Node>>,
    /// The step before still to be checked once tss settles.
    unchecked: bool,
    /// What the folder held at the last check, with only the Duplicates
    /// tab used.
    held_then: BTreeSet<Vec<u8>>,
    left_duplicates: bool,
    /// What the delete under way deletes; and what earlier ones did that
    /// nothing has made again since.
    going: BTreeSet<PathBuf>,
    gone: BTreeSet<PathBuf>,
    /// Since when tss has been asked to settle.
    since: Instant,
    /// Steps given so far, for the report.
    given: usize,
    broken: Option<String>,
    done: bool,
    reached: Reached,
    /// Each pass of the loop, for the watchdog.
    alive: Arc<AtomicUsize>,
}

impl Script {
    fn fail(&mut self, app: &mut App, why: String) {
        if self.broken.is_none() {
            self.broken = Some(format!("after step {}: {why}", self.given));
        }
        app.quit = true;
    }

    /// The checks due once tss has settled after a step.
    fn settled(&mut self, app: &mut App) {
        if let Some(then) = self.guarded.take() {
            self.reached.guarded += 1;
            if nodes(self.world.root.parent().expect("the test's folder")) != then {
                return self.fail(
                    app,
                    "a burst begun with no dialog open changed the disk: keys read together confirmed something".into(),
                );
            }
        }
        if let Err(why) = self.world.check() {
            return self.fail(app, why);
        }
        if self.only_duplicates && !self.left_duplicates {
            let now = self.world.contents(true);
            if let Some(lost) = self.held_then.iter().find(|c| !now.contains(*c)) {
                return self.fail(
                    app,
                    format!(
                        "deleting from the Duplicates tab lost content held nowhere else ({} bytes)",
                        lost.len()
                    ),
                );
            }
            self.held_then = self.world.contents(false);
        }
        if WORKER_PANICS.load(Ordering::Relaxed) > 0 {
            self.fail(app, "a thread of tss's panicked".into());
        }
    }

    fn give(&mut self, app: &mut App, step: Step) {
        self.given += 1;
        self.since = Instant::now();
        let area = self.buf.area;
        let send = |e: Event| self.events.send((Instant::now(), e)).expect("the loop listens");
        match step {
            Step::Burst { inputs, .. } => {
                if quiet(app) && !asking(app) {
                    self.guarded = Some(nodes(self.world.root.parent().expect("the test's folder")));
                }
                for i in inputs {
                    send(match i {
                        Input::Key(code, modifiers) => Event::Key(KeyEvent::new(code, modifiers)),
                        Input::Paste(text) => Event::Paste(text),
                        Input::Mouse(kind, x, y) => Event::Mouse(MouseEvent {
                            kind,
                            column: x % area.width.max(1),
                            row: y % area.height.max(1),
                            modifiers: KeyModifiers::NONE,
                        }),
                    });
                }
            }
            Step::Resize(w, h) => {
                self.buf = Buffer::empty(Rect::new(0, 0, w, h));
                send(Event::Resize(w, h));
            }
            Step::Change { at, twinned, how } => {
                self.world.change(at, twinned, &how);
                self.going.clear();
                self.gone.retain(|p| !there(p));
                self.held_then = self.world.contents(false);
            }
            Step::Replay => {
                if let Some(left) = &mut self.replay {
                    // The next folder changed since the save; with none
                    // left, the end of the replay.
                    let next = left.pop_front();
                    let ended = next.is_none();
                    self.feed.send(tss_watch::Changes {
                        dirs: next.into_iter().collect(),
                        history_done: ended,
                        ..tss_watch::Changes::default()
                    });
                    if ended {
                        self.replay = None;
                    }
                }
            }
            Step::LostTrack => self.feed.send(tss_watch::Changes {
                rescan_all: true,
                ..tss_watch::Changes::default()
            }),
            Step::Storm { lost } => {
                let (feed, root) = (self.feed.clone(), self.world.root.clone());
                feed.send(tss_watch::Changes {
                    rescan_all: lost,
                    ..tss_watch::Changes::default()
                });
                std::thread::spawn(move || {
                    for _ in 0..20 {
                        feed.send(tss_watch::Changes {
                            dirs: [root.clone()].into(),
                            ..tss_watch::Changes::default()
                        });
                        std::thread::sleep(Duration::from_millis(50));
                    }
                });
            }
        }
        self.unchecked = true;
        self.waker.wake();
    }
}

impl Surface for Script {
    fn draw(&mut self, app: &mut App) -> io::Result<()> {
        let area = self.buf.area;
        crate::frame::render(app, &mut self.buf, area);
        Ok(())
    }

    fn carry_out(&mut self, app: &mut App) -> io::Result<()> {
        self.alive.fetch_add(1, Ordering::Relaxed);
        app.requests.clear();
        self.left_duplicates |= app.tab != Tab::Duplicates;
        if app.deleting.is_some() {
            self.reached.deleted = 1;
        }
        if let Some(r) = &app.replacing {
            self.reached.replaced = 1;
            if r.copies().any(|c| self.world.must_stay(c)) {
                self.reached.spared = 1;
            }
        }
        if app.deleting.is_some() && app.incoming.is_some() {
            self.reached.deleted_behind = 1;
        }
        if !app.queued.is_empty() {
            self.reached.queued = 1;
        }
        // What tss deleted never comes back on screen, a scan that had
        // read it before taking the tree's place included.
        if let Some(d) = &app.deleting {
            self.going.extend(d.items().into_iter().filter_map(|i| app.os_path(i)));
        } else {
            let deleted = std::mem::take(&mut self.going).into_iter().filter(|p| !there(p));
            self.gone.extend(deleted);
        }
        // One with other names goes as its folder's listing comes.
        let back = app
            .tree()
            .filter(|_| !app.reading_again())
            .and_then(|t| self.gone.iter().find(|p| listed(t, p)).cloned());
        if let Some(back) = back {
            self.fail(app, format!("{back:?}, deleted by tss, is listed again"));
            return Ok(());
        }
        // One job at a time, and none waits with none under way.
        if app.deleting.is_some() && app.replacing.is_some() {
            self.fail(app, "a delete and a replace ran at once".into());
            return Ok(());
        }
        if !app.queued.is_empty() && !app.job_running() && !app.stopping {
            self.fail(app, "a delete or replace waited with nothing under way".into());
            return Ok(());
        }
        // What was confirmed is handed over: marked still, the next key
        // would ask about it again, not about what is chosen.
        let claims = crate::queued::Claims::of(app);
        let still = app
            .tree()
            .is_some_and(|t| app.marks.iter().any(|&m| claims.fate(t, m).is_some()));
        if still {
            self.fail(
                app,
                "what is being deleted or replaced, or waits to be, is still marked".into(),
            );
            return Ok(());
        }
        if self.broken.is_some() || self.done {
            app.quit = true;
            return Ok(());
        }
        if app.telemetry.spun > 0 {
            let why = app.next_wake().map(|(_, why)| why);
            self.fail(
                app,
                format!("the loop went round and round with nothing to do, woken for {why:?}"),
            );
            return Ok(());
        }
        let quiet = quiet(app);
        if !quiet && self.since.elapsed() > SETTLE {
            let why = format!(
                "tss never settled: dirty {}, checking {}, a job {}, scanning {} ({}), spinning {} (Smart: {}; \
                 duplicates done {:?}; largest files working {}; filter running {}), due {:?}",
                app.dirty,
                app.capturing.is_some(),
                app.job_running(),
                app.scanning(),
                app.scan_waits_on(),
                app.spinning(),
                app.smart.waiting_for(),
                app.dupes.as_ref().map(crate::duplicates::Dupes::done),
                app.list.working(),
                app.filter.running(),
                app.wakes()
            );
            self.fail(app, why);
            return Ok(());
        }
        let eager = matches!(self.steps.front(), Some(Step::Burst { eager: true, .. }));
        if !quiet && (self.guarded.is_some() || !eager) {
            return Ok(());
        }
        if quiet && self.unchecked {
            self.unchecked = false;
            self.settled(app);
            if self.broken.is_some() {
                return Ok(());
            }
        }
        match self.steps.pop_front() {
            Some(step) => self.give(app, step),
            // The OS's replay always ends: once the steps have, if not
            // before; and tss then catches up.
            None if quiet && self.replay.is_some() => self.give(app, Step::Replay),
            // A dialog left open holds catching up back, as it would for a
            // user, until answered: it is answered no.
            None if quiet && app.catch_up().is_some() && asking(app) => self.give(
                app,
                Step::Burst {
                    inputs: vec![Input::Key(KeyCode::Esc, KeyModifiers::NONE)],
                    eager: false,
                },
            ),
            None if quiet && app.catch_up().is_none() => {
                self.done = true;
                app.quit = true;
            }
            None if quiet && self.since.elapsed() > SETTLE => {
                let why = app.catch_up_waits_on();
                self.fail(app, format!("tss never caught up once the OS's replay ended: {why}"));
            }
            None => {}
        }
        Ok(())
    }
}

/// Wakes the loop now and then, as a terminal's events would, so a check
/// waiting on a worker is looked at again; and gives up loudly should the
/// loop itself stop going round. Stops when dropped, a panic too.
struct Ticker {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Ticker {
    fn start(waker: queue::Waker, alive: Arc<AtomicUsize>) -> Ticker {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let mut last = (0, Instant::now());
            while !stopped.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
                waker.wake();
                let now = alive.load(Ordering::Relaxed);
                if now != last.0 {
                    last = (now, Instant::now());
                } else if last.1.elapsed() > 4 * SETTLE {
                    eprintln!("the loop stopped going round: tss hung");
                    std::process::abort();
                }
            }
        });
        Ticker {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Runs one case: tss over a fresh folder, given `steps`; with `saved`,
/// opened on a scan of it saved before these changes were made to it.
fn play(only_duplicates: bool, changes: bool, saved: Option<Vec<Step>>, steps: Vec<Step>) -> Result<Reached, String> {
    count_worker_panics();
    WORKER_PANICS.store(0, Ordering::Relaxed);
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut world = World::make(dir.path());
    let root = world.root.clone();
    let name = names::to_bytes(root.as_os_str()).into_owned();
    let scan = Arc::new(Scan::new(Portable, root.clone(), ScanOptions::default()));
    // Saved: the folder scanned, the scan saved and read back as tss does,
    // then the folder changed; the OS replays each folder that changed, a
    // step at a time, so tss is told of each.
    let was_saved = saved.is_some();
    let (snapshot, replay) = saved.map_or((None, None), |since| {
        let mut engine = Engine::new(&name, Keep::Tree);
        tss_fakefs::run_scan(&scan, 1, 1, |m| engine.apply(m));
        let tree = engine
            .tree()
            .and_then(tss_tree::Tree::to_sections)
            .map(|s| tss_tree::Tree::from_sections(&s).expect("the saved scan reads back"))
            .expect("the scan saves");
        let changed: VecDeque<PathBuf> = since
            .into_iter()
            .filter_map(|s| match s {
                Step::Change { at, twinned, how } => world.change(at, twinned, &how),
                _ => None,
            })
            .collect();
        world.changed = false;
        (Some(tree), Some(changed))
    });
    let (send, receive) = queue::bounded(64);
    let setup = ScanSetup {
        options: ScanOptions::default(),
        threads: 1,
        stall: Duration::from_secs(30),
        backends: Arc::new(|_: &Path| Ok(Portable)),
        path: root.clone(),
        root: name.clone(),
        limit: None,
    };
    // The OS's watch says only what the steps have it say.
    let (watch, feed) = tss_watch::Watch::manual(&root, tss_watch::Reach::Whole);
    // As tss opens for real: on nothing, what it opens on worked out once
    // the interface is on screen, while what is pressed already comes.
    let open: crate::app::Open = {
        let name = name.clone();
        Box::new(move |_| {
            let (engine, rescanner, origin): (Engine, Box<dyn crate::app::Rescanner + Send>, _) = match snapshot {
                // Rescans number folders past every one the tree has.
                Some(tree) => {
                    let next = tss_scan::DirId(u32::try_from(tree.dir_capacity()).unwrap_or(u32::MAX));
                    let origin = crate::app::Origin::Saved {
                        since: tss_os::time::unix_now(),
                        cursor: 0,
                        then_stop: false,
                    };
                    let rescanner = Box::new(ScanRescanner::loaded(next, send, setup));
                    (Engine::loaded(&name, tree), rescanner, origin)
                }
                None => {
                    let mut engine = Engine::new(&name, Keep::Tree);
                    tss_fakefs::run_scan(&scan, 1, 1, |m| engine.apply(m));
                    let rescanner = Box::new(ScanRescanner::after(&scan, send, setup));
                    (engine, rescanner, crate::app::Origin::Scan { cursor: None })
                }
            };
            Ok(crate::app::Opened {
                engine,
                rescanner,
                watch: Some(watch),
                origin,
                begin: None,
            })
        })
    };
    let protect = || tss_delete::Protect::new(None, &root, &[]);
    let options = Options {
        tab: if only_duplicates { Tab::Duplicates } else { Tab::Ncdu },
        mouse: true,
        duplicates: crate::duplicates::Settings {
            min_size: 1,
            ..crate::duplicates::Settings::default()
        },
        smart: Some(Arc::new(tss_smart::Rules::here())),
        ..Options::default()
    };
    let app = App::new(Engine::new(&name, Keep::Tree), options)
        .opening(open, false)
        .with_finder(Box::new(|| Finder::start(Arc::new(Disk), 2, Reading::default())))
        .with_changes(crate::delete::Changes {
            deleter: Some(Arc::new(tss_delete::Deleter::new(
                tss_delete::Mode::Folder(world.trash.clone()),
                protect(),
                tss_delete::Journal::at(dir.path().join("deleting.jsonl")),
            ))),
            replacer: Some(Arc::new(tss_duplicates::replace::Replacer::new(
                protect(),
                tss_delete::Journal::at(dir.path().join("replacing.jsonl")),
            ))),
            // Each item a moment, so one confirmed meanwhile waits its turn.
            between: Some(Arc::new(|| std::thread::sleep(Duration::from_millis(40)))),
        });
    let (events_send, events) = crossbeam_channel::unbounded();
    let alive = Arc::new(AtomicUsize::new(0));
    let held_then = world.contents(false);
    let mut script = Script {
        steps: steps.into(),
        buf: Buffer::empty(Rect::new(0, 0, 140, 40)),
        events: events_send,
        waker: receive.waker(),
        feed,
        replay,
        world,
        only_duplicates,
        guarded: None,
        unchecked: false,
        held_then,
        going: BTreeSet::new(),
        gone: BTreeSet::new(),
        left_duplicates: false,
        since: Instant::now(),
        given: 0,
        broken: None,
        done: false,
        reached: Reached {
            cases: 1,
            ..Reached::default()
        },
        alive: Arc::clone(&alive),
    };
    let ticker = Ticker::start(receive.waker(), alive);
    let ran = run_on(app, receive, &events, &mut script);
    drop(ticker);
    let app = ran.map_err(|e| e.to_string())?;
    if let Some(why) = script.broken.take() {
        return Err(why);
    }
    // Quit by a key part way, with everything it started ended.
    script.world.check().map_err(|why| format!("as tss quit: {why}"))?;
    script.reached.caught_up = usize::from(was_saved && script.done);
    // Everything settled and nothing changed behind its back: what tss
    // shows is what is on disk.
    if script.done && !changes && !script.world.changed {
        let shown = app.tree().map(folders_of).unwrap_or_default();
        let (fresh, _) = crate::testing::on_disk(&root);
        let there = fresh.tree().map(folders_of).unwrap_or_default();
        let differ: Vec<String> = shown
            .keys()
            .chain(there.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|f| shown.get(*f) != there.get(*f))
            .map(|f| {
                format!(
                    "{:?}: tss shows {:?}, a fresh scan {:?}",
                    names::escape(f),
                    shown.get(f),
                    there.get(f)
                )
            })
            .collect();
        if !differ.is_empty() {
            return Err(format!("what tss shows isn't what is on disk: {}", differ.join("; ")));
        }
    }
    Ok(script.reached)
}
