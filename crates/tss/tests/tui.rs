//! The interface, used the way a person uses it (plan, section 12.3): the
//! real tss in a pseudo-terminal, keys pressed, the screen read through a
//! terminal emulator, and the terminal checked once tss has gone.
#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, PtySize, native_pty_system};

#[path = "tui/ssh.rs"]
mod ssh;

const ROWS: u16 = 40;
const COLS: u16 = 140;

/// `--no-cache`, where tss keeps a scan cache (macOS); elsewhere it keeps
/// none, and has no such flag.
const NO_CACHE: &[&str] = if cfg!(target_os = "macos") {
    &["--no-cache"]
} else {
    &[]
};

/// What the pseudo-terminal says its text and background colours are when
/// asked: dark grey on a warm white, then its device attributes.
const OWN_COLOURS: &[u8] = b"\x1b]10;rgb:3030/3030/3030\x1b\\\x1b]11;rgb:fafa/f4f4/e6e6\x1b\\";

/// What the pseudo-terminal answers a device attributes query (DA1) with,
/// as every terminal answers one: tss's keyboard query and its colour
/// query each end with one, so a terminal without either feature answers
/// at once rather than leaving tss to wait.
const DEVICE: &[u8] = b"\x1b[?62;22c";

/// What a pseudo-terminal is asked, and what it answers.
type Answers = &'static [(&'static [u8], &'static [u8])];

/// As every terminal answers: where the cursor is, asked before the screen
/// is cleared, and its device attributes.
const PLAIN: Answers = &[(b"\x1b[6n", b"\x1b[1;1R"), (b"\x1b[c", DEVICE)];

/// The same, in one with the kitty keyboard protocol: its flags first, none
/// of which are set.
const WITH_KITTY: Answers = &[
    (b"\x1b[6n", b"\x1b[1;1R"),
    (b"\x1b[?u", b"\x1b[?0u"),
    (b"\x1b[c", DEVICE),
];

/// Runs tss, `$0`, as a shell runs a program, a job of its own, its id kept
/// in `$PID_FILE`; then reads a line from the terminal it left, as a
/// shell's prompt does.
const AS_A_SHELL: &str = r#"set -m
sh -c 'echo $$ > "$PID_FILE"; exec "$0" "$@"' "$0" "$@"
read -r line
echo "the shell read $line""#;

/// tss running in a pseudo-terminal, and what it has drawn.
struct Session {
    screen: Arc<Mutex<vt100::Parser>>,
    raw: Arc<Mutex<Vec<u8>>>,
    keys: Arc<Mutex<Box<dyn Write + Send>>>,
    /// The terminal is to close at the next thing tss draws.
    closing: Arc<AtomicBool>,
    child: Box<dyn Child + Send + Sync>,
    _dir: tempfile::TempDir,
}

impl Session {
    /// Starts tss on a small tree of its own, with `env` set.
    fn start(env: &[(&str, &str)]) -> Session {
        Session::start_with(&[], env, None)
    }

    /// The same, with `args` after the tree, in a terminal that says its
    /// colours are `colours` when asked (OSC 10 and 11 answers).
    fn start_with(args: &[&str], env: &[(&str, &str)], colours: Option<&'static [u8]>) -> Session {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let tree = Session::small_tree(&dir);
        let args: Vec<&str> = std::iter::once(tree.as_str()).chain(args.iter().copied()).collect();
        Session::run_saying(dir, &args, env, colours)
    }

    /// Starts tss on a small tree from a shell, with `env` set, so the
    /// terminal, one with the kitty keyboard protocol, outlives it.
    fn in_a_shell(env: &[(&str, &str)]) -> Session {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let tree = Session::small_tree(&dir);
        let mut cmd = Session::command(&dir, &[&tree], env);
        cmd.env("PID_FILE", dir.path().join("pid"));
        cmd.get_argv_mut()
            .splice(0..0, ["sh", "-c", AS_A_SHELL].map(Into::into));
        Session::in_terminal(cmd, dir, None, WITH_KITTY)
    }

    /// A small tree made in `dir`; its path.
    fn small_tree(dir: &tempfile::TempDir) -> String {
        let tree = dir.path().join("tree");
        for d in ["music/live", "music/studio", "video", "docs"] {
            fs::create_dir_all(tree.join(d)).expect("a folder");
        }
        for (i, f) in ["music/live/a.flac", "music/studio/b.flac", "video/c.mkv", "docs/d.pdf"]
            .iter()
            .enumerate()
        {
            fs::write(tree.join(f), vec![7u8; 40_000 * (i + 1)]).expect("a file");
        }
        tree.to_string_lossy().into_owned()
    }

    /// Starts tss in demo mode, with `args` after `--demo`.
    fn demo(args: &[&str]) -> Session {
        Session::demo_with(args, &[])
    }

    /// The same, with `env` set.
    fn demo_with(args: &[&str], env: &[(&str, &str)]) -> Session {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let args: Vec<&str> = std::iter::once("--demo").chain(args.iter().copied()).collect();
        Session::run(dir, &args, env)
    }

    /// Starts tss with `args` and `env`, its own files in `dir`.
    fn run(dir: tempfile::TempDir, args: &[&str], env: &[(&str, &str)]) -> Session {
        Session::run_saying(dir, args, env, None)
    }

    /// The same, in a terminal that says its colours are `colours` when
    /// asked; with none, one that doesn't say them.
    fn run_saying(
        dir: tempfile::TempDir,
        args: &[&str],
        env: &[(&str, &str)],
        colours: Option<&'static [u8]>,
    ) -> Session {
        Session::run_answering(dir, args, env, colours, true)
    }

    /// The same, in a terminal that answers a device attributes query only
    /// if `answers`: with not, one that answers nothing it is asked.
    fn run_answering(
        dir: tempfile::TempDir,
        args: &[&str],
        env: &[(&str, &str)],
        colours: Option<&'static [u8]>,
        answers: bool,
    ) -> Session {
        let cmd = Session::command(&dir, args, env);
        Session::in_terminal(cmd, dir, colours, if answers { PLAIN } else { &[] })
    }

    /// Starts tss in folder `from`, as [`Session::run`] does.
    fn run_in(from: &Path, args: &[&str], env: &[(&str, &str)]) -> Session {
        let dir = tempfile::tempdir().expect("state");
        let mut cmd = Session::command(&dir, args, env);
        cmd.cwd(from);
        Session::in_terminal(cmd, dir, None, PLAIN)
    }

    /// tss with `args` and `env`, its own files in `dir`.
    fn command(dir: &tempfile::TempDir, args: &[&str], env: &[(&str, &str)]) -> CommandBuilder {
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_tss"));
        cmd.args(args);
        let state = |name: &str| dir.path().join(name);
        cmd.env("TSS_CONFIG_PATH", state("config.json"));
        cmd.env("TSS_CACHE_DIR", state("cache"));
        cmd.env("TSS_LOG", state("tss.log"));
        cmd.env("TSS_TRASH_DIR", state("trash"));
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env_remove("NO_COLOR");
        // Whatever terminal the tests themselves run in.
        for name in ["TMUX", "SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"] {
            cmd.env_remove(name);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd
    }

    /// `cmd` in a pseudo-terminal that says its colours are `colours`, and
    /// answers what else it is asked as `answers` has it, keeping `dir` for
    /// as long as it is looked at.
    fn in_terminal(
        cmd: CommandBuilder,
        dir: tempfile::TempDir,
        colours: Option<&'static [u8]>,
        answers: Answers,
    ) -> Session {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: ROWS,
                cols: COLS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("a pseudo-terminal");
        let child = pair.slave.spawn_command(cmd).expect("tss starts");
        drop(pair.slave);
        let screen = Arc::new(Mutex::new(vt100::Parser::new(
            ROWS.try_into().expect("rows"),
            COLS.try_into().expect("columns"),
            0,
        )));
        let raw = Arc::new(Mutex::new(Vec::new()));
        let keys = Arc::new(Mutex::new(pair.master.take_writer().expect("the keyboard")));
        let mut reader = pair.master.try_clone_reader().expect("the screen");
        let (screen2, raw2, keys2) = (Arc::clone(&screen), Arc::clone(&raw), Arc::clone(&keys));
        let closing = Arc::new(AtomicBool::new(false));
        let closed = Arc::clone(&closing);
        std::thread::spawn(move || {
            let _master = pair.master;
            let mut buf = [0u8; 65_536];
            let (mut answered, mut said_colours) = (vec![0; answers.len()], false);
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 || closed.load(Ordering::Relaxed) {
                    break;
                }
                screen2.lock().expect("the screen").process(&buf[..n]);
                let mut raw = raw2.lock().expect("the output");
                raw.extend_from_slice(&buf[..n]);
                // Asked its colours, it says them if it has some to say.
                if !said_colours && raw.windows(6).any(|w| w == b"\x1b]11;?") {
                    if let Some(c) = colours {
                        let _ = keys2.lock().expect("the keyboard").write_all(c);
                    }
                    said_colours = true;
                }
                for ((query, answer), answered) in answers.iter().zip(&mut answered) {
                    let asked = raw.windows(query.len()).filter(|w| w == query).count();
                    for _ in *answered..asked {
                        let _ = keys2.lock().expect("the keyboard").write_all(answer);
                    }
                    *answered = asked;
                }
            }
        });
        Session {
            screen,
            raw,
            keys,
            closing,
            child,
            _dir: dir,
        }
    }

    fn text(&self) -> String {
        self.screen.lock().expect("the screen").screen().contents()
    }

    /// Everything tss has sent the terminal, as text.
    fn raw(&self) -> String {
        String::from_utf8_lossy(&self.raw.lock().expect("the output")).into_owned()
    }

    /// True if any cell on screen has a colour of its own.
    fn coloured(&self) -> bool {
        let parser = self.screen.lock().expect("the screen");
        let screen = parser.screen();
        (0..ROWS).any(|r| {
            (0..COLS).any(|c| {
                screen.cell(r, c).is_some_and(|cell| {
                    cell.fgcolor() != vt100::Color::Default || cell.bgcolor() != vt100::Color::Default
                })
            })
        })
    }

    /// What tss has logged.
    fn log(&self) -> String {
        fs::read_to_string(self._dir.path().join("tss.log")).unwrap_or_default()
    }

    /// Waits up to 60 s for the screen to stop showing `what`.
    fn wait_gone(&self, what: &str) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            if !self.text().contains(what) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("{what:?} never went:\n{}", self.text());
    }

    /// Waits up to 10 s for the screen to show `what`.
    fn wait_for(&self, what: &str) {
        self.wait_up_to(Duration::from_secs(10), what);
    }

    /// Waits up to `limit` for the screen to show `what`.
    fn wait_up_to(&self, limit: Duration, what: &str) {
        let start = Instant::now();
        while start.elapsed() < limit {
            if self.text().contains(what) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("{what:?} never showed:\n{}", self.text());
    }

    fn press(&self, keys: &[u8]) {
        self.keys.lock().expect("the keyboard").write_all(keys).expect("a key");
        std::thread::sleep(Duration::from_millis(120));
    }

    /// Closes the terminal, as closing its window does, or a connection
    /// that drops.
    fn hang_up(&self) {
        self.closing.store(true, Ordering::Relaxed);
        // Drawn again for it, tss shows the thread reading it the way out,
        // the terminal closing behind it.
        self.press(b"?");
        *self.keys.lock().expect("the keyboard") = Box::new(std::io::sink());
    }

    /// Kills the tss that [`Session::in_a_shell`] started, which has no say
    /// in it: alone, as Force Quit does, or its `whole_job`, as `kill -9 %1`
    /// at the prompt does.
    fn force_quit(&self, whole_job: bool) {
        let pid = fs::read_to_string(self._dir.path().join("pid")).expect("its id");
        let group = if whole_job { "-" } else { "" };
        let killed = std::process::Command::new("sh")
            .args(["-c", &format!("kill -9 {group}{}", pid.trim())])
            .status()
            .expect("sh runs");
        assert!(killed.success(), "tss wasn't killed");
    }

    /// How many times the terminal was told to leave the alternate screen.
    fn times_left(&self) -> usize {
        self.raw().matches("\x1b[?1049l").count()
    }

    /// Waits up to 5 s for the terminal to be on the main screen, if `main`,
    /// or else on the alternate one.
    fn wait_for_screen(&self, main: bool) {
        let start = Instant::now();
        while self.screen.lock().expect("the screen").screen().alternate_screen() == main {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "never on the {} screen:\n{}",
                if main { "main" } else { "alternate" },
                self.text()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits up to 5 s for tss to end; its exit code.
    fn end(&mut self) -> u32 {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if let Some(status) = self.child.try_wait().expect("its status") {
                std::thread::sleep(Duration::from_millis(100));
                return status.exit_code();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        panic!("tss didn't end:\n{}", self.text());
    }

    /// The terminal as tss left it: back on the main screen, the cursor
    /// showing, the mouse no longer reported.
    fn assert_given_back(&self) {
        let parser = self.screen.lock().expect("the screen");
        let s = parser.screen();
        assert!(!s.alternate_screen(), "still on the alternate screen");
        assert!(!s.hide_cursor(), "the cursor is still hidden");
        assert_eq!(
            s.mouse_protocol_mode(),
            vt100::MouseProtocolMode::None,
            "the mouse is still reported"
        );
        let raw = self.raw.lock().expect("the output");
        assert!(
            raw.windows(8).any(|w| w == b"\x1b[?1049h"),
            "never took the alternate screen"
        );
    }
}

#[test]
fn the_theme_follows_what_the_terminal_says_its_colours_are() {
    // Light forced, and Auto, the default, on a light terminal: its own
    // background. Auto on a terminal that doesn't say: Sonokai's dark one.
    let light = vt100::Color::Rgb(0xfa, 0xf4, 0xe6);
    let dark = vt100::Color::Rgb(0x2c, 0x2e, 0x34);
    /// tss's arguments, what the terminal says its colours are, the
    /// background expected, and what the log says.
    struct Case {
        args: &'static [&'static str],
        colours: Option<&'static [u8]>,
        ground: vt100::Color,
        logged: &'static str,
    }
    let said = "the terminal said its colours";
    let cases = [
        Case {
            args: &["--theme", "light"],
            colours: Some(OWN_COLOURS),
            ground: light,
            logged: said,
        },
        Case {
            args: &[],
            colours: Some(OWN_COLOURS),
            ground: light,
            logged: said,
        },
        Case {
            args: &[],
            colours: None,
            ground: dark,
            logged: "the terminal didn't say its colours",
        },
    ];
    for Case {
        args,
        colours,
        ground,
        logged,
    } in cases
    {
        // Arrange, act
        let mut s = Session::start_with(args, &[], colours);
        s.wait_for("items");
        let on_ground = |s: &Session| {
            let parser = s.screen.lock().expect("the screen");
            let screen = parser.screen();
            (0..ROWS)
                .flat_map(|r| (0..COLS).map(move |c| (r, c)))
                .filter(|&(r, c)| screen.cell(r, c).is_some_and(|cell| cell.bgcolor() == ground))
                .count()
        };
        let half = usize::from(ROWS) * usize::from(COLS) / 2;
        let start = Instant::now();
        while on_ground(&s) < half && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let painted = on_ground(&s);
        s.press(b"j");
        s.press(b"q");
        let code = s.end();

        // Assert: the keys still reach tss after the answer.
        let what = format!("{args:?}, said {}", colours.is_some());
        assert!(painted >= half, "{what}: {painted} cells on {ground:?}:\n{}", s.text());
        assert!(s.log().contains(logged), "{what}:\n{}", s.log());
        assert_eq!(code, 0, "{what}");
        s.assert_given_back();
    }
}

#[test]
fn a_session_browses_every_tab_and_the_help_and_quits_leaving_the_terminal_as_it_was() {
    // Arrange
    let mut s = Session::start(&[]);
    s.wait_for("items");
    s.wait_for("music");
    s.wait_for("Size");

    // Act and assert, a step at a time.
    s.press(b"j");
    s.press(b"2");
    s.wait_for("Nothing found to clean up");
    s.press(b"3");
    s.wait_for("No duplicates");
    s.press(b"?");
    s.wait_for("Keys");
    s.press(b"\x1b");
    s.press(b"1");
    s.press(b"q");
    let code = s.end();

    // Assert
    assert_eq!(code, 0, "{}", s.text());
    s.assert_given_back();
}

#[test]
fn with_no_color_or_a_dumb_terminal_nothing_on_screen_is_coloured_and_tss_still_works() {
    for env in [[("NO_COLOR", "1")], [("TERM", "dumb")]] {
        // Arrange
        let mut s = Session::start(&env);
        s.wait_for("music");

        // Act: about the tabs and back, then quit.
        s.press(b"3");
        s.wait_for("No duplicates");
        s.press(b"1");
        let coloured = s.coloured();
        s.press(b"q");
        let code = s.end();

        // Assert
        assert!(!coloured, "{env:?}: coloured:\n{}", s.text());
        assert_eq!(code, 0, "{env:?}");
        s.assert_given_back();
    }
}

#[test]
fn a_terminal_that_answers_nothing_it_is_asked_still_gets_the_interface_within_moments() {
    // Arrange: the theme Auto, so tss asks the terminal its colours, which
    // never says them, nor answers what it is.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = dir.path().join("tree");
    fs::create_dir_all(tree.join("docs")).expect("a folder");
    fs::write(tree.join("docs/a.pdf"), [1u8; 4_000]).expect("a file");
    let tree = tree.to_string_lossy().into_owned();

    // Act
    let mut s = Session::run_answering(dir, &[tree.as_str()], &[], None, false);
    s.wait_for("docs");
    s.press(b"q");
    let code = s.end();

    // Assert: it waited on the terminal once, for the second it gives one
    // here, and asked it nothing more, which would take two again. Timed
    // by the log, as a busy machine takes its time to start tss at all.
    let log = s.log();
    let [asked, given_up, opened] = [
        "over_ssh=",
        "the terminal didn't say its colours",
        "the interface opened",
    ]
    .map(|what| logged_at(&log, what));
    let (waited, then) = ((given_up - asked).rem_euclid(DAY), (opened - given_up).rem_euclid(DAY));
    assert!(waited < 2.0, "waited {waited} s for its colours:\n{log}");
    assert!(then < 1.0, "the interface took {then} s more to open:\n{log}");
    assert_eq!(code, 0);
    s.assert_given_back();
}

#[test]
fn after_a_panic_the_terminal_is_given_back_too() {
    // Arrange: a debug build panics on its first frame when asked.
    let mut s = Session::start(&[("TSS_TEST_PANIC", "1")]);

    // Act
    let code = s.end();

    // Assert
    assert_ne!(code, 0);
    s.assert_given_back();
}

/// The seconds in a day, as the times of a log just past midnight go by.
const DAY: f64 = 86_400.0;

/// When the first line holding `what` was logged, in seconds since
/// midnight.
fn logged_at(log: &str, what: &str) -> f64 {
    let line = log.lines().find(|l| l.contains(what));
    let time = line.and_then(|l| l.split(['T', 'Z']).nth(1)).map(|t| t.split(':'));
    time.unwrap_or_else(|| panic!("never logged {what:?}:\n{log}"))
        .fold(0.0, |sum, part| sum * 60.0 + part.parse::<f64>().expect("a time"))
}

/// The figure logged as `name=VALUE` on the line holding `what`.
fn logged(log: &str, what: &str, name: &str) -> Option<f64> {
    let line = log.lines().rev().find(|l| l.contains(what))?;
    let at = line.find(&format!(" {name}="))? + name.len() + 2;
    line[at..].split_whitespace().next()?.parse().ok()
}

#[test]
fn keys_are_answered_at_once_while_a_folder_too_big_to_sort_in_a_frame_closes() {
    // Arrange: a demo tree with a folder of 200,000 files, read slowly
    // enough to press keys all through it: over some seconds, as the status
    // bar says a scan runs only once it has for one. Read in little more
    // than one, it was often over first on a busy machine.
    let mut s = Session::demo(&["--entries", "5000", "--wide", "200000", "--rate", "60000"]);
    s.wait_for("scanning");

    // Act: keys while it is read, closes and is sorted, until it is done.
    let start = Instant::now();
    while s.text().contains("scanning") && start.elapsed() < Duration::from_secs(60) {
        s.press(b"l");
        s.press(b"h");
    }
    s.wait_gone("scanning");
    s.press(b"q");
    let code = s.end();

    // Assert: the folder was sorted aside, its close held nothing up, and
    // every key was answered, even in a debug build sharing the machine
    // with every other test. Sorted in place, the close takes most of a
    // second here.
    let log = s.log();
    assert_eq!(code, 0, "{}", s.text());
    assert!(log.contains("sorted a big folder's files aside"), "{log}");
    let slow_closes: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("held the interface thread up") && l.contains("job=\"apply close\""))
        .filter(|l| logged(l, "held the interface thread up", "ms").is_some_and(|ms| ms > 100.0))
        .collect();
    assert!(slow_closes.is_empty(), "{slow_closes:?}");
    let summary = log
        .lines()
        .filter(|l| l.contains("time on the interface thread") && l.contains("job=\"key to frame\""))
        .collect::<Vec<_>>()
        .join("\n");
    let worst = logged(&summary, "key to frame", "max_ms").expect("key-to-frame times logged");
    assert!(worst < 1_000.0, "a key waited {worst} ms:\n{log}");
}

#[test]
fn tab_tree_is_refused_naming_the_tabs_there_are_and_show_only_cant_go_with_tab() {
    // Act
    let mut tree = Session::demo(&["--tab", "tree"]);
    let tree_code = tree.end();
    let mut both = Session::demo(&["--show-only", "ncdu", "--tab", "duplicates"]);
    let both_code = both.end();

    // Assert
    let said = tree.text();
    assert_eq!(tree_code, 2, "{said}");
    assert!(said.contains("ncdu") && said.contains("duplicates"), "{said}");
    assert_eq!(both_code, 2, "{}", both.text());
    assert!(both.text().contains("--tab"), "{}", both.text());
}

#[test]
fn an_old_config_file_naming_the_tree_tabs_settings_loads_logging_each_and_mode_simple_still_means_no_colour() {
    // Arrange: a config file from before the Tree tab went.
    let dir = tempfile::tempdir().expect("a temporary folder");
    fs::write(
        dir.path().join("config.json"),
        r#"{"ui": {"mode": "simple", "fps": 30}, "tree": {"layout": "spacemonger", "detail": 4, "colors": "type"}}"#,
    )
    .expect("a config file");

    // Act
    let mut s = Session::run(dir, &["--demo"], &[]);
    s.wait_for("1 ncdu");
    let coloured = s.coloured();
    s.press(b"q");
    let code = s.end();

    // Assert: no mistake reported, one log line for each, and no colour.
    let (log, raw) = (s.log(), s.raw());
    assert_eq!(code, 0, "{}", s.text());
    assert!(!raw.contains("has no setting") && !raw.contains("no group"), "{raw}");
    for key in ["mode", "fps", "layout", "detail", "colors"] {
        let lines = log
            .lines()
            .filter(|l| l.contains(&format!("\"{key}\" in")) && l.contains("no longer has"))
            .count();
        assert_eq!(lines, 1, "{key}:\n{log}");
    }
    assert!(!coloured, "drawn in colour:\n{}", s.text());
}

#[test]
fn tab_on_the_command_line_wins_over_show_only_in_the_config_file() {
    // Arrange: a config file that shows the ncdu tab alone.
    let dir = tempfile::tempdir().expect("a temporary folder");
    fs::write(dir.path().join("config.json"), r#"{"ui": {"show-only": "ncdu"}}"#).expect("a config file");

    // Act
    let mut s = Session::run(dir, &["--demo", "--tab", "duplicates"], &[]);
    s.wait_for("Duplicates");
    let shown = s.text();
    s.press(b"q");
    let code = s.end();

    // Assert: every tab, the one asked for on top.
    assert_eq!(code, 0, "{shown}");
    assert!(
        shown.contains("1 ncdu") && shown.contains("2 Smart") && shown.contains("3 Duplicates"),
        "{shown}"
    );
}

#[test]
fn a_folder_that_never_answers_is_skipped_the_rest_is_read_and_q_still_quits_at_once() {
    // Arrange: a demo tree whose Music folder never opens, a call stuck for
    // good; given up on at three stall timeouts, 3 s.
    let mut s = Session::demo_with(
        &["--entries", "3000", "--rate", "0", "--stall-timeout", "1"],
        &[("TSS_TEST_HANG", "Music")],
    );

    // Act: the scan ends without Music; the errors say why. Its end is
    // waited for in the log: on a busy machine the scan can be over before
    // the first look at the screen, so "scanning" may never be seen.
    wait_logged(&s, "the scan finished");
    s.press(b"!");
    s.wait_for("Timed out");
    let errors = s.text();
    s.press(b"\x1b");
    let quitting = Instant::now();
    s.press(b"q");
    let code = s.end();

    // Assert: quitting didn't wait for the stuck call, and everything else
    // was read.
    let log = s.log();
    assert_eq!(code, 0, "{}", s.text());
    assert!(
        quitting.elapsed() < Duration::from_secs(3),
        "quitting took {:?}",
        quitting.elapsed()
    );
    assert!(errors.contains("Music") && errors.contains("no answer"), "{errors}");
    assert!(log.contains("a folder of the demo hangs"), "{log}");
    assert!(log.contains("gave up on a stuck folder"), "{log}");
    assert!(log.contains("the scan finished"), "{log}");
    s.assert_given_back();
}

#[test]
fn pasted_text_is_never_taken_as_keys_so_a_paste_full_of_them_deletes_changes_and_quits_nothing() {
    // Arrange: tss on its tree, the terminal asked to mark pastes as such.
    let mut s = Session::start(&[]);
    s.wait_for("music");
    let asked = s.raw().contains("\x1b[?2004h");

    // Act: a paste of keys that would trash the chosen folder (d, y),
    // delete it for good (D three times), open the options (o) and quit
    // (q), sent as a terminal sends a paste once asked to mark them.
    s.press(b"\x1b[200~dy DDD o q\n\x1b[201~");
    std::thread::sleep(Duration::from_millis(400));
    let after = s.text();
    let trash = s._dir.path().join("trash");
    let still_running = s.child.try_wait().expect("its status").is_none();
    let files = ["music/live/a.flac", "music/studio/b.flac", "video/c.mkv", "docs/d.pdf"];
    let kept = files.iter().all(|f| s._dir.path().join("tree").join(f).exists());
    s.press(b"q");
    let code = s.end();

    // Assert
    assert!(asked, "the terminal was never asked to mark pastes");
    assert!(still_running, "the paste's q quit tss:\n{after}");
    assert!(kept, "a file is gone:\n{after}");
    assert!(!trash.exists() || fs::read_dir(&trash).expect("the trash").next().is_none());
    for opened in ["Move to Trash", "Delete for good", "Options"] {
        assert!(!after.contains(opened), "{opened} opened:\n{after}");
    }
    assert!(after.contains("pasted text ignored"), "{after}");
    assert_eq!(code, 0);
    assert!(
        s.raw().contains("\x1b[?2004l"),
        "pastes are still marked after tss quit"
    );
    s.assert_given_back();
}

#[test]
fn keys_arriving_in_one_burst_as_an_unmarked_paste_does_never_confirm_a_delete() {
    // Arrange: tss on its tree, the scan done, the cursor on its first
    // folder.
    let mut s = Session::start(&[]);
    s.wait_for("music");
    s.wait_for("items");
    let tree = s._dir.path().join("tree");
    let trash = s._dir.path().join("trash");
    let folders = ["music", "video", "docs"];
    let trashed = |trash: &std::path::Path| trash.exists() && fs::read_dir(trash).expect("the trash").next().is_some();

    // Act: d and y in one write, as a terminal that doesn't mark pastes
    // sends a paste; then D three times in one; then, as typed, d, and y
    // once the dialog shows.
    s.press(b"dy");
    std::thread::sleep(Duration::from_millis(600));
    let after_trash = (s.text(), trashed(&trash));
    s.press(b"\x1b");
    s.press(b"DDD");
    std::thread::sleep(Duration::from_millis(600));
    let after_delete = (s.text(), folders.iter().all(|f| tree.join(f).exists()));
    s.press(b"\x1b");
    s.press(b"d");
    s.wait_for("Move to Trash");
    s.wait_for("y  move");
    s.press(b"y");
    std::thread::sleep(Duration::from_millis(600));
    let typed = trashed(&trash);
    s.press(b"q");
    let code = s.end();

    // Assert: each burst opened its dialog and went no further; typed, it
    // works.
    assert!(
        after_trash.0.contains("Move to Trash"),
        "d didn't open the dialog:\n{}",
        after_trash.0
    );
    assert!(
        !after_trash.1,
        "the burst's y moved something to the Trash:\n{}",
        after_trash.0
    );
    assert!(
        after_delete.0.contains("Delete for good"),
        "D didn't open the dialog:\n{}",
        after_delete.0
    );
    assert!(after_delete.1, "the burst's D deleted a folder:\n{}", after_delete.0);
    assert!(typed, "typed with a pause, d and y moved nothing");
    assert_eq!(code, 0);
}

#[test]
fn on_the_duplicates_tab_shift_l_and_c_replace_copies_on_disk_through_the_dialog_and_the_hashes_are_kept() {
    // Arrange: sub/c.bin and its copy sub/d.bin, the largest group; a.bin
    // and its copy b.bin. The older of each is the original. Written twice,
    // not copied: on APFS a copy is a clone. Linking in sub/ has it scanned
    // again, which c on the others doesn't wait for.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = dir.path().join("tree");
    fs::create_dir_all(tree.join("sub")).expect("the tree");
    let day_ago = std::time::SystemTime::now() - Duration::from_secs(86_400);
    for (name, byte, len) in [
        ("a.bin", 1u8, 2 << 20),
        ("b.bin", 1, 2 << 20),
        ("sub/c.bin", 2, 3 << 20),
        ("sub/d.bin", 2, 3 << 20),
    ] {
        fs::write(tree.join(name), vec![byte; len]).expect("a file");
    }
    for name in ["a.bin", "sub/c.bin"] {
        fs::File::open(tree.join(name))
            .and_then(|f| f.set_modified(day_ago))
            .expect("older");
    }
    let inode = |name: &str| std::os::unix::fs::MetadataExt::ino(&fs::metadata(tree.join(name)).expect("a file"));
    let state = dir.path().join("cache");
    let path = tree.to_string_lossy().into_owned();
    // At debug, the log says each time a folder is read again.
    let mut s = Session::run(dir, &["--tab", "duplicates", "--log-level", "debug", &path], &[]);
    // Done: hashing runs at background priority, slow on a busy machine.
    let start = Instant::now();
    while !s.text().contains("groups · read") && start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(50));
    }

    // Act: L on the first group, c.bin's; then c on what is first then,
    // a.bin's.
    s.press(b"L");
    s.wait_for("Replace with hard links");
    s.wait_for("y  replace");
    s.press(b"y");
    s.wait_for("with hard links ·");
    // c.bin's pair, one file now, leaves the list as it is built again:
    // until then a key on it does nothing.
    s.wait_for("· 1 groups ·");
    let read_again = |s: &Session| s.log().matches("a folder listed again").count();
    let before = read_again(&s);
    s.press(b"c");
    s.wait_for("Replace with clones");
    s.wait_for("y  replace");
    s.press(b"y");
    let start = Instant::now();
    let said = loop {
        let text = s.text();
        if let Some(said) = ["with clones ·", "can't clone"].into_iter().find(|w| text.contains(w)) {
            break said;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "c did nothing:\n{text}");
        std::thread::sleep(Duration::from_millis(20));
    };
    // The watch reads the folder the clone changed again, as a slow machine
    // does at once: the pair stays, as clones. Only on macOS is a clone
    // another file put in the copy's place: Linux makes one of the copy
    // itself, where the disk can, and the folder is as it was.
    if cfg!(target_os = "macos") {
        assert_eq!(said, "with clones ·");
        let start = Instant::now();
        while read_again(&s) == before {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "the folder was never read again:\n{}",
                s.log()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        s.wait_for("already clones, frees nothing");
    }
    let after = s.text();
    s.press(b"q");
    let code = s.end();

    // Assert: d.bin is c.bin now; b.bin a clone of a.bin where the disk
    // clones, a file of its own, its bytes as they were.
    assert_eq!(code, 0, "{after}");
    assert_eq!(inode("sub/d.bin"), inode("sub/c.bin"));
    assert_ne!(inode("b.bin"), inode("a.bin"));
    assert_eq!(fs::read(tree.join("b.bin")).expect("b.bin"), vec![1u8; 2 << 20]);
    assert!(state.join("hashes.bin").exists(), "the hashes are kept for next time");
    s.assert_given_back();
}

/// Waits up to 20 s for tss in `s` to have logged `what`.
fn wait_logged(s: &Session, what: &str) {
    let start = Instant::now();
    while !s.log().contains(what) && start.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(s.log().contains(what), "never logged {what:?}:\n{}", s.log());
}

/// The snapshots saved in the scan cache at `cache`.
fn snapshots(cache: &std::path::Path) -> Vec<std::path::PathBuf> {
    fs::read_dir(cache.join("scans")).map_or_else(
        |_| Vec::new(),
        |d| {
            d.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "tss"))
                .collect()
        },
    )
}

#[cfg(target_os = "macos")]
#[test]
fn a_folder_opened_again_catches_up_reading_only_what_changed_and_ends_as_a_fresh_scan_sees_it() {
    // Arrange: forty folders, and a cache shared by the runs. A first run
    // saves its scan.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = std::fs::canonicalize(dir.path()).expect("its real path").join("tree");
    for d in 0..40 {
        let folder = tree.join(format!("d{d:02}"));
        fs::create_dir_all(&folder).expect("a folder");
        fs::write(folder.join("f.bin"), vec![1u8; 10_000]).expect("a file");
    }
    fs::create_dir_all(tree.join("deep/a/b")).expect("folders");
    fs::write(tree.join("deep/a/b/grows.bin"), vec![1u8; 10_000]).expect("a file");
    fs::write(tree.join("big.bin"), vec![1u8; 3_000_000]).expect("the largest file");
    let cache = dir.path().join("cache");
    let cache_env = cache.to_string_lossy().into_owned();
    let path = tree.to_string_lossy().into_owned();
    let mut first = Session::run(
        tempfile::tempdir().expect("state"),
        &[&path],
        &[("TSS_CACHE_DIR", &cache_env)],
    );
    wait_logged(&first, "the scan finished");
    first.press(b"q");
    assert_eq!(first.end(), 0);
    let saved = snapshots(&cache);

    // Act: a file added, a folder deleted, a file three levels down grown
    // in place, a folder renamed; then tss on the folder again.
    fs::write(tree.join("d00/new.bin"), vec![2u8; 200_000]).expect("a new file");
    fs::remove_dir_all(tree.join("d01")).expect("a folder deleted");
    fs::OpenOptions::new()
        .append(true)
        .open(tree.join("deep/a/b/grows.bin"))
        .and_then(|mut f| f.write_all(&vec![3u8; 500_000]))
        .expect("grown in place");
    fs::rename(tree.join("d02"), tree.join("renamed")).expect("renamed");
    // macOS takes about a second to record a change in its history; one
    // made less than that before tss starts arrives as a live change, just
    // after catching up, and this test is of the replay.
    std::thread::sleep(Duration::from_secs(2));
    let mut second = Session::run(
        tempfile::tempdir().expect("state"),
        &["--tab", "ncdu", &path],
        &[("TSS_CACHE_DIR", &cache_env)],
    );
    wait_logged(&second, "caught up with the changes since the snapshot");
    let log = second.log();
    // Once caught up, deleting works: the largest row is big.bin.
    second.wait_for("big.bin");
    second.press(b"d");
    second.wait_for("Move 1 item");
    // Offered once the item has been checked on disk; until then `y` does
    // nothing.
    second.wait_for("y  move");
    second.press(b"y");
    second.wait_for("moved 1 item");
    second.press(b"q");
    assert_eq!(second.end(), 0);

    // Assert: it caught up from the snapshot, not by scanning again, and
    // read only the few folders the changes named; what it saved is what a
    // fresh scan finds.
    assert_eq!(saved.len(), 1, "the first run saved its scan");
    assert!(log.contains("catching up with the changes since the snapshot"), "{log}");
    assert!(!log.contains("scanning afresh"), "{log}");
    let folders: usize = log
        .lines()
        .find(|l| l.contains("caught up with the changes"))
        .and_then(|l| l.split("folders=").nth(1))
        .and_then(|n| n.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .expect("how many folders it read");
    assert!((1..=6).contains(&folders), "read {folders} of 44 folders:\n{log}");
    assert!(!tree.join("big.bin").exists(), "deleted");
    let reopened = every_folder(&[std::ffi::OsStr::new("-f"), saved[0].as_os_str()]);
    let fresh = every_folder(&[tree.as_os_str()]);
    assert_eq!(reopened, fresh);
}

#[cfg(target_os = "macos")]
#[test]
fn a_folder_inside_one_scanned_before_opens_from_that_scan_and_catches_up_with_what_changed_in_it() {
    // Arrange: a tree with a folder in it holding a dozen folders, as a
    // home folder is in `/`. A first run saves the tree's scan.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = std::fs::canonicalize(dir.path()).expect("its real path").join("tree");
    let inner = tree.join("home");
    for d in 0..10 {
        let folder = inner.join(format!("d{d}"));
        fs::create_dir_all(&folder).expect("a folder");
        fs::write(folder.join("f.bin"), vec![1u8; 10_000]).expect("a file");
    }
    fs::create_dir_all(inner.join("deep/x/y")).expect("folders");
    fs::write(inner.join("deep/x/y/grows.bin"), vec![1u8; 10_000]).expect("a file");
    fs::create_dir_all(tree.join("elsewhere")).expect("a folder outside");
    fs::write(tree.join("elsewhere/f.bin"), vec![1u8; 50_000]).expect("a file outside");
    let cache = dir.path().join("cache");
    scanned_once(&tree, &cache, &[]);

    // Act: inside the folder, a file added, a folder deleted and a file
    // three levels down grown; outside it, a file added. Then tss on the
    // folder, after macOS has recorded the changes (see above).
    fs::write(inner.join("d0/new.bin"), vec![2u8; 200_000]).expect("a new file");
    fs::remove_dir_all(inner.join("d1")).expect("a folder deleted");
    fs::OpenOptions::new()
        .append(true)
        .open(inner.join("deep/x/y/grows.bin"))
        .and_then(|mut f| f.write_all(&vec![3u8; 500_000]))
        .expect("grown in place");
    fs::write(tree.join("elsewhere/new.bin"), vec![4u8; 70_000]).expect("a file added outside");
    std::thread::sleep(Duration::from_secs(2));
    let mut second = Session::run(
        tempfile::tempdir().expect("state"),
        &[&inner.to_string_lossy()],
        &[("TSS_CACHE_DIR", &cache.to_string_lossy())],
    );
    wait_logged(&second, "caught up with the changes since the snapshot");
    second.press(b"q");
    assert_eq!(second.end(), 0);
    let log = second.log();

    // Assert: it opened from the tree's scan and caught up, reading only
    // the few folders the changes named; what it saved of the folder is
    // what a fresh scan of it finds.
    assert!(log.contains("catching up with the changes since the snapshot"), "{log}");
    assert!(!log.contains("scanning afresh"), "{log}");
    let folders: usize = log
        .lines()
        .find(|l| l.contains("caught up with the changes"))
        .and_then(|l| l.split("folders=").nth(1))
        .and_then(|n| n.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .expect("how many folders it read");
    assert!((1..=6).contains(&folders), "read {folders} of 14 folders:\n{log}");
    let inner_bytes = inner.as_os_str().as_encoded_bytes();
    let saved = snapshots(&cache)
        .into_iter()
        .find(|f| tss_snapshot::read(f).is_ok_and(|(h, _)| h.root == inner_bytes))
        .expect("the folder's own scan saved");
    let reopened = every_folder(&[std::ffi::OsStr::new("-f"), saved.as_os_str()]);
    let fresh = every_folder(&[inner.as_os_str()]);
    assert_eq!(reopened, fresh);
}

#[cfg(target_os = "linux")]
#[test]
fn on_linux_no_scan_is_kept_and_there_is_no_cache_flag() {
    // Arrange
    let mut s = Session::start(&[]);

    // Act
    wait_logged(&s, "the scan finished");
    s.press(b"q");
    s.end();
    let flag = std::process::Command::new(env!("CARGO_BIN_EXE_tss"))
        .args(["--no-cache", "-n", "."])
        .output()
        .expect("tss runs");

    // Assert
    assert!(snapshots(&s._dir.path().join("cache")).is_empty());
    assert!(!s._dir.path().join("cache/scans").exists());
    assert_eq!(flag.status.code(), Some(2), "{}", String::from_utf8_lossy(&flag.stderr));
}

#[test]
fn a_tree_opened_from_a_file_is_shown_but_nothing_in_it_is_changed_opened_or_scanned_again() {
    // Arrange: an export of a small tree.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = dir.path().join("tree");
    fs::create_dir_all(tree.join("music")).expect("a folder");
    fs::write(tree.join("music/a.flac"), vec![1u8; 300_000]).expect("a file");
    let export = dir.path().join("scan.json");
    let made = std::process::Command::new(env!("CARGO_BIN_EXE_tss"))
        .args(["--progress", "none", "--no-config", "-o"])
        .arg(&export)
        .arg(&tree)
        .env("TSS_CACHE_DIR", dir.path().join("cache"))
        .env("TSS_LOG", dir.path().join("log"))
        .status()
        .expect("tss runs");
    assert!(made.success());
    let file = export.to_string_lossy().into_owned();

    // Act: open it, then ask to delete, rescan and open a shell.
    let mut s = Session::run(
        tempfile::tempdir().expect("state"),
        &["--tab", "ncdu", "-f", &file],
        &[],
    );
    s.wait_for("music");
    s.press(b"d");
    let delete = s.text();
    // Rescan before the shell, so each says view only on its own.
    s.press(b"r");
    let rescan = s.text();
    s.press(b"b");
    let shell = s.text();
    s.press(b"q");
    let code = s.end();

    // Assert
    assert_eq!(code, 0, "{rescan}");
    assert!(delete.contains("read-only"), "{delete}");
    assert!(shell.contains("view only"), "{shell}");
    assert!(rescan.contains("view only"), "{rescan}");
    s.assert_given_back();
}

#[test]
fn a_file_written_into_the_watched_folder_shows_on_screen_within_a_second() {
    // Arrange: tss on a small tree, the scan done.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = std::fs::canonicalize(dir.path()).expect("its real path").join("tree");
    fs::create_dir_all(tree.join("music")).expect("a folder");
    fs::write(tree.join("music/a.flac"), vec![1u8; 300_000]).expect("a file");
    let path = tree.to_string_lossy().into_owned();
    // At debug, the log names each folder read again.
    let mut s = Session::run(
        tempfile::tempdir().expect("state"),
        &[NO_CACHE, &["--log-level", "debug", path.as_str()]].concat(),
        &[],
    );
    s.wait_for("2 items");
    // The breadcrumb says the count too, and may be read before the status
    // bar of the same frame has come.
    s.wait_for("● live");
    let live = s.text();

    // Act: a file at the top, again if it took too long, as a machine busy
    // with other tests now and then does; then a folder with a file in it.
    let second = Duration::from_secs(1);
    let mut items = 2;
    let mut shown = Vec::new();
    while shown.len() < 3 && shown.last().is_none_or(|&took| took >= second) {
        items += 1;
        let written = Instant::now();
        fs::write(tree.join(format!("new-{items}.bin")), vec![2u8; 3_000_000]).expect("a file");
        while !s.text().contains(&format!("{items} items")) && written.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        shown.push(written.elapsed());
    }
    eprintln!("a change shown after {shown:?}");
    fs::create_dir_all(tree.join("video")).expect("a folder");
    fs::write(tree.join("video/clip.mkv"), vec![3u8; 1_000_000]).expect("a file");
    let all = format!("{} items", items + 2);
    let start = Instant::now();
    while !s.text().contains(&all) && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let after = s.text();
    let log = s.log();
    s.press(b"q");
    let code = s.end();

    // Assert
    assert_eq!(code, 0, "{after}");
    assert!(live.contains("● live"), "{live}");
    assert!(shown.iter().any(|&took| took < second), "shown after {shown:?}");
    assert!(after.contains(&all), "the new folder scanned in:\n{after}");
    assert!(log.contains("a folder listed again"), "{log}");
    s.assert_given_back();
}

#[test]
fn keys_are_answered_at_once_while_hundreds_of_folders_moved_into_a_watched_one_are_read_in() {
    // Arrange: tss on a tree whose pkgs/ holds one folder, the scan done;
    // beside the tree, 1,000 folders of 10 folders each, made ahead, as an
    // install unpacks them.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = std::fs::canonicalize(dir.path()).expect("its real path");
    let (tree, made) = (root.join("tree"), root.join("made"));
    fs::create_dir_all(tree.join("pkgs/old")).expect("a folder");
    let names: Vec<String> = (0..1_000).map(|p| format!("p{p}")).collect();
    for name in &names {
        for s in 0..10 {
            fs::create_dir_all(made.join(name).join(format!("s{s}"))).expect("a folder");
        }
    }
    let path = tree.to_string_lossy().into_owned();
    let mut s = Session::run(
        tempfile::tempdir().expect("state"),
        &[NO_CACHE, &[path.as_str()]].concat(),
        &[],
    );
    s.wait_for("2 items");
    s.wait_for("● live");

    // Act: all moved into pkgs/ at once; keys pressed until they are in.
    for name in &names {
        fs::rename(made.join(name), tree.join("pkgs").join(name)).expect("moved in");
    }
    let start = Instant::now();
    while !s.text().contains("11,002 items") && start.elapsed() < Duration::from_secs(60) {
        s.press(b"j");
        s.press(b"k");
    }
    let after = s.text();
    s.press(b"q");
    let code = s.end();

    // Assert: every folder read in, and no key waited for it.
    assert_eq!(code, 0, "{after}");
    assert!(after.contains("11,002 items"), "{after}");
    let log = s.log();
    let summary = log
        .lines()
        .filter(|l| l.contains("time on the interface thread") && l.contains("job=\"key to frame\""))
        .collect::<Vec<_>>()
        .join("\n");
    let worst = logged(&summary, "key to frame", "max_ms").expect("key-to-frame times logged");
    assert!(worst < 1_000.0, "a key waited {worst} ms:\n{log}");
    s.assert_given_back();
}

#[test]
fn a_delete_killed_part_way_is_finished_by_recover_and_no_file_is_lost_or_kept_twice() {
    for (round, delay_ms) in [0u64, 3, 8, 20].into_iter().enumerate() {
        // Arrange: a folder of 60 files, all marked in the ncdu list.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let tree = dir.path().join("tree");
        fs::create_dir_all(tree.join("big")).expect("a folder");
        let names: Vec<String> = (0..60).map(|i| format!("f{i:02}.bin")).collect();
        for n in &names {
            fs::write(tree.join("big").join(n), vec![7u8; 10_000]).expect("a file");
        }
        let path = tree.join("big").to_string_lossy().into_owned();
        let state = tempfile::tempdir().expect("state");
        let state_path = state.path().to_owned();
        let args = [&["--tab", "ncdu", "--no-watch"], NO_CACHE, &[path.as_str()]].concat();
        let mut s = Session::run(state, &args, &[]);
        s.wait_for("f00.bin");
        s.press(&b" ".repeat(60));
        s.press(b"d");
        s.wait_for("Move 60 items");

        // Act: confirmed, then killed a moment later; then recovered, twice.
        s.keys.lock().expect("the keyboard").write_all(b"y").expect("a key");
        std::thread::sleep(Duration::from_millis(delay_ms));
        let pid = s.child.process_id().expect("its id");
        // The shell's own kill: a system may have no kill program (the
        // Linux container hasn't), and nothing gentler than SIGKILL will do.
        let killed = std::process::Command::new("sh")
            .args(["-c", &format!("kill -9 {pid}")])
            .status()
            .expect("sh runs");
        assert!(killed.success(), "round {round}: tss wasn't killed");
        let _ = s.child.wait();
        let recover = || {
            std::process::Command::new(env!("CARGO_BIN_EXE_tss"))
                .args(["--progress", "none", "--recover"])
                .arg(&tree)
                .env("TSS_CACHE_DIR", state_path.join("cache"))
                .env("TSS_TRASH_DIR", state_path.join("trash"))
                .env("TSS_LOG", state_path.join("recover.log"))
                .env("TSS_CONFIG_PATH", state_path.join("config.json"))
                .output()
                .expect("tss runs")
        };
        let first = recover();
        let second = recover();

        // Assert: each file in the folder or in the Trash, once; recovering
        // again finds nothing.
        for n in &names {
            let kept = tree.join("big").join(n).exists();
            let trashed = state_path.join("trash").join(n).exists();
            assert!(kept != trashed, "round {round}: {n} kept {kept}, trashed {trashed}");
        }
        let said = String::from_utf8_lossy(&first.stdout);
        assert!(first.status.success(), "round {round}: {said}");
        assert_eq!(
            String::from_utf8_lossy(&second.stdout),
            "Nothing was interrupted.\n",
            "round {round}"
        );
    }
}

#[test]
fn told_to_end_by_a_signal_mid_delete_tss_stops_after_the_item_in_hand_gives_the_terminal_back_and_leaves_nothing_to_recover()
 {
    for (round, signal) in ["TERM", "HUP"].into_iter().enumerate() {
        // Arrange: 60 files marked, their move to the Trash confirmed.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let tree = dir.path().join("tree");
        fs::create_dir_all(tree.join("big")).expect("a folder");
        let names: Vec<String> = (0..60).map(|i| format!("f{i:02}.bin")).collect();
        for n in &names {
            fs::write(tree.join("big").join(n), vec![7u8; 10_000]).expect("a file");
        }
        let path = tree.join("big").to_string_lossy().into_owned();
        let state = tempfile::tempdir().expect("state");
        let state_path = state.path().to_owned();
        let args = [&["--tab", "ncdu", "--no-watch"], NO_CACHE, &[path.as_str()]].concat();
        let mut s = Session::run(state, &args, &[]);
        s.wait_for("f00.bin");
        s.press(&b" ".repeat(60));
        s.press(b"d");
        s.wait_for("Move 60 items");
        s.keys.lock().expect("the keyboard").write_all(b"y").expect("a key");
        std::thread::sleep(Duration::from_millis(5));

        // Act: the signal, as `kill` or the terminal closing sends it.
        let pid = s.child.process_id().expect("its id");
        let sent = std::process::Command::new("sh")
            .args(["-c", &format!("kill -{signal} {pid}")])
            .status()
            .expect("sh runs");
        assert!(sent.success(), "round {round}: no signal sent");
        let code = s.end();

        // Assert: it ended by itself, the terminal as it was; each file in
        // the folder or the Trash, once; nothing for --recover.
        assert_eq!(code, 0, "round {round}: {}", s.text());
        if signal == "TERM" {
            s.assert_given_back();
        }
        for n in &names {
            let kept = tree.join("big").join(n).exists();
            let trashed = state_path.join("trash").join(n).exists();
            assert!(kept != trashed, "round {round}: {n} kept {kept}, trashed {trashed}");
        }
        let recovered = std::process::Command::new(env!("CARGO_BIN_EXE_tss"))
            .args(["--progress", "none", "--recover"])
            .arg(&tree)
            .env("TSS_CACHE_DIR", state_path.join("cache"))
            .env("TSS_TRASH_DIR", state_path.join("trash"))
            .env("TSS_LOG", state_path.join("recover.log"))
            .env("TSS_CONFIG_PATH", state_path.join("config.json"))
            .output()
            .expect("tss runs");
        assert_eq!(
            String::from_utf8_lossy(&recovered.stdout),
            "Nothing was interrupted.\n",
            "round {round}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn started_in_a_folder_and_sorted_by_date_added_tss_lists_the_last_arrival_first_as_it_comes_and_next_time_too() {
    // Arrange: a small file moved into the folder after a big one was made
    // there; its bytes are older.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let dir = fs::canonicalize(dir.path()).expect("its real path");
    let home = dir.join("downloads");
    fs::create_dir(&home).expect("a folder");
    let arrives = |name: &str| {
        fs::write(dir.join(name), b"small").expect("a file");
        fs::rename(dir.join(name), home.join(name)).expect("moved in");
    };
    fs::write(dir.join("small.txt"), b"small").expect("a file");
    fs::write(home.join("big.bin"), vec![1u8; 500_000]).expect("a file");
    fs::rename(dir.join("small.txt"), home.join("small.txt")).expect("moved in");
    let config = dir.join("config.json").to_string_lossy().into_owned();
    let env = [("TSS_CONFIG_PATH", config.as_str())];
    // The names on screen, from the top.
    let order = |s: &Session| -> Vec<String> {
        let names = ["big.bin", "small.txt", "third.txt"];
        let text = s.text();
        text.lines()
            .filter_map(|l| names.iter().find(|n| l.contains(*n)))
            .map(|n| (*n).to_owned())
            .collect()
    };
    let comes_to = |s: &Session, wanted: &[&str]| {
        let start = Instant::now();
        while order(s) != wanted {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "never {wanted:?}:\n{}",
                s.text()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    // Act and assert: by size, then by date added, the first run's choice.
    let mut s = Session::run_in(&home, NO_CACHE, &env);
    comes_to(&s, &["big.bin", "small.txt"]);
    s.press(b"A");
    comes_to(&s, &["small.txt", "big.bin"]);
    assert!(s.text().contains("date added, newest first"), "{}", s.text());
    s.press(b"q");
    assert_eq!(s.end(), 0, "{}", s.text());

    // The next opens so, and a file moved in while it is open goes first.
    let mut s = Session::run_in(&home, NO_CACHE, &env);
    comes_to(&s, &["small.txt", "big.bin"]);
    s.wait_for("live");
    arrives("third.txt");
    comes_to(&s, &["third.txt", "small.txt", "big.bin"]);
    s.press(b"q");
    assert_eq!(s.end(), 0, "{}", s.text());
}

/// Every folder's totals as `tss -n --format json -d 64` prints them, by
/// path: a scan of `path`, or with `-f`, a saved one.
#[cfg(target_os = "macos")]
fn every_folder(args: &[&std::ffi::OsStr]) -> Vec<(String, serde_json::Value, serde_json::Value, serde_json::Value)> {
    let dir = tempfile::tempdir().expect("state");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_tss"))
        .args(["--progress", "none", "-n", "--format", "json", "-d", "64"])
        .args(args)
        .env("TSS_CACHE_DIR", dir.path().join("cache"))
        .env("TSS_LOG", dir.path().join("log"))
        .env("TSS_CONFIG_PATH", dir.path().join("config.json"))
        .output()
        .expect("tss runs");
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let mut out = Vec::new();
    let mut stack = vec![json[0].clone()];
    while let Some(f) = stack.pop() {
        out.push((
            f["path"].as_str().unwrap_or_default().to_owned(),
            f["allocated"].clone(),
            f["apparent"].clone(),
            f["items"].clone(),
        ));
        stack.extend(f["folders"].as_array().cloned().unwrap_or_default());
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[cfg(target_os = "macos")]
#[test]
fn a_folder_changed_during_the_scan_is_in_the_saved_scan_and_a_reopened_one_as_a_fresh_scan_has_it() {
    // Arrange: a tree of some thousands of files.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = std::fs::canonicalize(dir.path()).expect("its real path").join("tree");
    for d in 0..30 {
        let folder = tree.join(format!("d{d:02}"));
        fs::create_dir_all(&folder).expect("a folder");
        for f in 0..100 {
            fs::write(folder.join(format!("f{f:03}.bin")), vec![1u8; 2_000]).expect("a file");
        }
    }
    let cache = dir.path().join("cache");
    let cache_env = cache.to_string_lossy().into_owned();
    let path = tree.to_string_lossy().into_owned();
    let saved = || {
        let found = fs::read_dir(cache.join("scans"))
            .expect("the cache")
            .filter_map(Result::ok)
            .find(|e| e.path().extension().is_some_and(|x| x == "tss"));
        found.expect("a saved scan").path()
    };

    // Act: while the scan runs, d00 changes: files added and taken away.
    let mut s = Session::run(
        tempfile::tempdir().expect("state"),
        &[&path],
        &[("TSS_CACHE_DIR", &cache_env)],
    );
    for f in 0..20 {
        fs::write(tree.join("d00").join(format!("new{f}.bin")), vec![2u8; 50_000]).expect("a file");
        fs::remove_file(tree.join("d00").join(format!("f{f:03}.bin"))).expect("removed");
    }
    let start = Instant::now();
    while !s.log().contains("the scan finished") && start.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(20));
    }
    // The changes stop; they are read in.
    std::thread::sleep(Duration::from_millis(1_500));
    s.press(b"q");
    assert_eq!(s.end(), 0);
    let first = every_folder(&[std::ffi::OsStr::new("-f"), saved().as_os_str()]);
    let fresh = every_folder(&[tree.as_os_str()]);
    // Reopened from the cache, it catches up with what changed since.
    let mut again = Session::run(
        tempfile::tempdir().expect("state"),
        &[&path],
        &[("TSS_CACHE_DIR", &cache_env)],
    );
    wait_logged(&again, "caught up with the changes since the snapshot");
    again.press(b"q");
    assert_eq!(again.end(), 0);
    let reopened = every_folder(&[std::ffi::OsStr::new("-f"), saved().as_os_str()]);

    // Assert: both saved scans as a fresh scan has every folder.
    assert_eq!(first, fresh, "saved after the changes");
    assert_eq!(reopened, fresh, "saved after reopening");
}

/// tss on the folder `path`, `args` before it and the scan cache at
/// `cache`, until a scan of everything has finished; then it quits. Its log.
#[cfg(target_os = "macos")]
fn scanned_once(path: &std::path::Path, cache: &std::path::Path, args: &[&str]) -> String {
    let path = path.to_string_lossy().into_owned();
    let cache = cache.to_string_lossy().into_owned();
    let args: Vec<&str> = args.iter().copied().chain([path.as_str()]).collect();
    let mut s = Session::run(tempfile::tempdir().expect("state"), &args, &[("TSS_CACHE_DIR", &cache)]);
    wait_logged(&s, "the scan finished");
    s.press(b"q");
    assert_eq!(s.end(), 0, "{}", s.text());
    s.log()
}

/// A small tree to scan, in `dir`, by its real path.
#[cfg(target_os = "macos")]
fn small_tree(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let tree = fs::canonicalize(dir.path()).expect("its real path").join("tree");
    fs::create_dir_all(tree.join("a")).expect("a folder");
    fs::write(tree.join("a/f.bin"), vec![1u8; 10_000]).expect("a file");
    tree
}

#[cfg(target_os = "macos")]
#[test]
fn the_interface_is_on_screen_before_a_saved_scan_is_looked_for_or_read() {
    // Arrange: a folder, scanned fresh the first time and its scan saved.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = small_tree(&dir);
    let cache = dir.path().join("cache");
    let first = scanned_once(&tree, &cache, &[]);

    // Act: tss on it again, which opens the saved scan.
    let mut again = Session::run(
        tempfile::tempdir().expect("state"),
        &[&tree.to_string_lossy()],
        &[("TSS_CACHE_DIR", &cache.to_string_lossy())],
    );
    wait_logged(&again, "caught up with the changes since the snapshot");
    again.press(b"q");
    assert_eq!(again.end(), 0, "{}", again.text());
    let second = again.log();

    // Assert: each time, the interface opened first.
    let at = |log: &str, what: &str| {
        log.find(what)
            .unwrap_or_else(|| panic!("never logged {what:?}:\n{log}"))
    };
    assert!(
        at(&first, "the interface opened") < at(&first, "scan cache miss"),
        "{first}"
    );
    assert!(
        at(&second, "the interface opened") < at(&second, "scan cache hit"),
        "{second}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn each_reason_a_folder_opened_again_is_scanned_afresh_is_logged() {
    // Arrange: a first run, which finds no snapshot and saves one.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = small_tree(&dir);
    let cache = dir.path().join("cache");
    let first = scanned_once(&tree, &cache, &[]);
    let saved = snapshots(&cache);
    assert_eq!(saved.len(), 1, "the first run saved its scan");
    let file = &saved[0];
    // The saved snapshot's header changed by `edit`, the rest as it was.
    let with_header = |edit: &dyn Fn(&mut tss_snapshot::Header)| {
        let (mut header, sections) = tss_snapshot::read(file).expect("the snapshot reads");
        edit(&mut header);
        tss_snapshot::write(file, &header, &sections).expect("written back");
    };

    // Act: each reason in turn; each run saves its own scan again.
    let refreshed = scanned_once(&tree, &cache, &["--refresh"]);
    with_header(&|h| h.cursor = None);
    let no_place = scanned_once(&tree, &cache, &[]);
    with_header(&|h| h.volume_id = Some("another volume".into()));
    let other_volume = scanned_once(&tree, &cache, &[]);
    with_header(&|h| h.cursor = Some(u64::MAX));
    let ahead = scanned_once(&tree, &cache, &[]);
    let whole = fs::read(file).expect("the snapshot");
    fs::write(file, &whole[..whole.len() / 2]).expect("cut short");
    let damaged = scanned_once(&tree, &cache, &[]);

    // Assert
    for (log, why) in [
        (&first, "scan cache miss"),
        (&refreshed, "scanning afresh: --refresh"),
        (
            &no_place,
            "scanning afresh: the snapshot records no place in a change history",
        ),
        (
            &other_volume,
            "scanning afresh: the volume's change history isn't the one the snapshot was made in",
        ),
        (
            &ahead,
            "scanning afresh: the snapshot is ahead of the volume's change history",
        ),
        (&damaged, "a cached snapshot rejected"),
    ] {
        assert!(log.contains(why), "never logged {why:?}:\n{log}");
        assert!(!log.contains("catching up with the changes"), "{log}");
    }
    // Which history each was, so a history started over shows as one.
    let now = tss_watch::volume_id(&tree).expect("the volume keeps a history");
    for id in [r#"snapshot="another volume""#, &format!(r#"now="{now}""#)] {
        assert!(other_volume.contains(id), "never logged {id}:\n{other_volume}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn no_cache_neither_reads_nor_writes_the_scan_cache() {
    // Arrange: a snapshot saved by a run with the cache.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = small_tree(&dir);
    let cache = dir.path().join("cache");
    scanned_once(&tree, &cache, &[]);
    let saved = snapshots(&cache);
    let before = fs::read(&saved[0]).expect("the snapshot");
    let modified = fs::metadata(&saved[0]).and_then(|m| m.modified()).expect("its time");
    let empty = dir.path().join("empty-cache");

    // Act
    let over_saved = scanned_once(&tree, &cache, &["--no-cache"]);
    let over_empty = scanned_once(&tree, &empty, &["--no-cache"]);

    // Assert: nothing read, nothing written, the snapshot as it was.
    for log in [&over_saved, &over_empty] {
        for line in ["scan cache", "snapshot written", "scanning afresh", "catching up"] {
            assert!(!log.contains(line), "logged {line:?}:\n{log}");
        }
    }
    assert_eq!(snapshots(&cache), saved);
    assert_eq!(fs::read(&saved[0]).expect("the snapshot"), before);
    assert_eq!(
        fs::metadata(&saved[0]).and_then(|m| m.modified()).expect("its time"),
        modified
    );
    assert!(!empty.exists(), "nothing made where the cache would be");
}

/// Sets the modified time of everything at and below `root` `days` back.
fn age_all(root: &std::path::Path, days: u64) {
    let then = std::time::SystemTime::now() - Duration::from_secs(days * 86_400);
    for e in fs::read_dir(root).expect("a folder").flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            age_all(&e.path(), days);
        } else {
            fs::File::open(e.path())
                .and_then(|f| f.set_modified(then))
                .expect("aged");
        }
    }
    fs::File::open(root).and_then(|f| f.set_modified(then)).expect("aged");
}

/// Waits until the Smart tab has finished matching.
fn smart_done(s: &Session) {
    let start = Instant::now();
    while !s.text().contains("✔ done") && start.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(s.text().contains("✔ done"), "Smart never finished:\n{}", s.text());
}

#[test]
fn smart_finds_what_lies_in_known_places_of_the_home_folder_when_the_scan_is_given_relatively() {
    // Arrange: a home folder holding an archive in Downloads beside the
    // folder it was extracted into, and a link to nothing. Rules find both
    // by where they lie: in the home folder's Downloads, and anywhere in it.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let home = fs::canonicalize(dir.path()).expect("its real path").join("home");
    fs::create_dir_all(home.join("Downloads/photos")).expect("the folders");
    fs::write(home.join("Downloads/photos.zip"), vec![5u8; 2 << 20]).expect("the archive");
    fs::write(home.join("Downloads/photos/a.jpg"), vec![6u8; 4_000]).expect("a photo");
    std::os::unix::fs::symlink(home.join("gone"), home.join("old-link")).expect("a broken link");
    let home_s = home.to_string_lossy().into_owned();

    // Act and assert: the home folder, each way it can be given.
    for (said, from, path) in ways_to(&home) {
        println!("tss given {said}");
        let args: Vec<&str> = NO_CACHE
            .iter()
            .copied()
            .chain(["--tab", "smart"])
            .chain(path.iter().map(String::as_str))
            .collect();
        let mut s = Session::run_in(&from, &args, &[("HOME", &home_s)]);
        smart_done(&s);
        s.wait_for("Archives already extracted");
        s.press(b"q");
        assert_eq!(s.end(), 0, "{}", s.text());
    }

    // Act and assert: tss started in the home folder with no path, which
    // is `.`, and with a path below it given relatively. tss starts in the
    // folder HOME names.
    for (args, expect) in [
        (&[][..], &["Archives already extracted", "Broken links"][..]),
        (&["Downloads"][..], &["Archives already extracted"][..]),
    ] {
        let args: Vec<&str> = NO_CACHE
            .iter()
            .copied()
            .chain(["--tab", "smart"])
            .chain(args.iter().copied())
            .collect();
        let mut s = Session::run(tempfile::tempdir().expect("state"), &args, &[("HOME", &home_s)]);
        smart_done(&s);
        // Each waited for: the rest of the frame can arrive after the tick.
        for what in expect {
            s.wait_for(what);
        }
        s.press(b"q");
        assert_eq!(s.end(), 0, "{}", s.text());
    }
}

#[test]
fn smart_never_suggests_what_git_tracks_in_a_repository_above_the_folder_tss_was_started_in() {
    // Arrange: a repository whose sub/proj tracks its node_modules, large
    // and old enough to be suggested were it not tracked; tss started in
    // sub, below the repository's top, scanning `.`.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let repo = fs::canonicalize(dir.path()).expect("its real path").join("repo");
    let proj = repo.join("sub/proj");
    fs::create_dir_all(proj.join("node_modules/x")).expect("the folders");
    fs::write(proj.join("package.json"), b"{}").expect("package.json");
    fs::write(proj.join("package-lock.json"), b"{}").expect("the lockfile");
    fs::write(proj.join("node_modules/x/blob.bin"), vec![7u8; 53_000_000]).expect("a dependency");
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(&repo)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["add", "-A", "-f"]);
    git(&["commit", "-q", "-m", "all of it"]);
    age_all(&repo.join("sub"), 60);
    let sub = repo.join("sub").to_string_lossy().into_owned();
    let args: Vec<&str> = NO_CACHE.iter().copied().chain(["--tab", "smart"]).collect();
    let mut s = Session::run(tempfile::tempdir().expect("state"), &args, &[("HOME", &sub)]);
    smart_done(&s);

    // Act: mark everything suggested.
    s.press(b"S");

    // Assert
    s.wait_for("nothing is suggested");
    s.press(b"q");
    assert_eq!(s.end(), 0, "{}", s.text());
}

/// Every way to have tss scan folder `home`: what to call it, the folder
/// tss is started in, and the path it is given, if any. What tss decides by
/// where something lies, it must decide alike for all of them: it is mostly
/// started with no path at all, and scans `.`.
fn ways_to(home: &Path) -> Vec<(&'static str, PathBuf, Vec<String>)> {
    let beside = home.parent().expect("the folder above it");
    let link = beside.join("link");
    if !link.is_symlink() {
        std::os::unix::fs::symlink(home, &link).expect("a link");
    }
    let given = |said, from: &Path, path: &str| (said, from.to_owned(), vec![path.to_owned()]);
    let mut ways = vec![
        ("no path, started in it", home.to_owned(), Vec::new()),
        given("`.`", home, "."),
        given("`..`", &home.join("Downloads"), ".."),
        given("its name", beside, "home"),
        given("its whole path", beside, &home.to_string_lossy()),
        given("a link to it", beside, "link"),
    ];
    if cfg!(target_os = "macos") {
        ways.push(given("its name in capitals", beside, "HOME"));
    }
    ways
}

/// Where the system's Trash keeps what is moved there, in a home folder.
const HOME_TRASH: &str = if cfg!(target_os = "macos") {
    ".Trash"
} else {
    ".local/share/Trash/files"
};

/// tss, on the ncdu tab, with home folder `home` and the system's own Trash
/// there, not the stand-in the tests have elsewhere: what these tests delete
/// is in that Trash already, so nothing reaches the user's.
fn in_home(home: &Path, from: &Path, path: &[String]) -> Session {
    let args: Vec<&str> = NO_CACHE
        .iter()
        .copied()
        .chain(["--tab", "ncdu", "--no-watch"])
        .chain(path.iter().map(String::as_str))
        .collect();
    let env = [
        ("HOME", home.to_str().expect("a plain path")),
        ("TSS_TRASH_DIR", ""),
        ("XDG_DATA_HOME", ""),
    ];
    Session::run_in(from, &args, &env)
}

#[test]
fn d_on_what_is_in_the_trash_deletes_it_for_good_whichever_way_tss_is_given_the_folder() {
    for way in 0.. {
        // Arrange: a home folder with a folder in its Trash, the largest
        // there is, and tss on it one way of all there are.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let home = fs::canonicalize(dir.path()).expect("its real path").join("home");
        let old = home.join(HOME_TRASH).join("old");
        fs::create_dir_all(&old).expect("a folder in the Trash");
        fs::write(old.join("big.bin"), vec![7u8; 400_000]).expect("a file in it");
        fs::create_dir_all(home.join("Downloads")).expect("a folder");
        fs::write(home.join("Downloads/new.bin"), vec![7u8; 9_000]).expect("a file");
        let Some((said, from, path)) = ways_to(&home).into_iter().nth(way) else {
            break;
        };
        println!("tss given {said}");
        let mut s = in_home(&home, &from, &path);
        // All read, so the largest is first; the cursor may have stayed on
        // what was before.
        s.wait_for(&format!("{} items", HOME_TRASH.split('/').count() + 4));
        s.press(b"g");

        // Act: down into the Trash, and `d` on what is there; then `y`.
        for _ in HOME_TRASH.split('/') {
            s.press(b"\r");
        }
        s.wait_for("old");
        s.press(b"d");
        s.wait_for("Delete 1 item");
        s.wait_for("in the Trash already");
        s.wait_for("y  delete");
        s.press(b"y");
        s.wait_for("deleted 1 item");
        s.press(b"q");
        let code = s.end();

        // Assert: gone, for good, and nothing else with it.
        assert_eq!(code, 0, "{said}");
        assert!(!old.exists(), "{said}: still there");
        let left = fs::read_dir(home.join(HOME_TRASH)).expect("the Trash").count();
        assert_eq!(left, 0, "{said}: it was moved within the Trash");
        assert!(home.join("Downloads/new.bin").exists(), "{said}");
    }
}

#[test]
fn d_on_the_trash_itself_empties_it_and_leaves_the_folder() {
    // Arrange: a home folder whose Trash holds a folder and two files; as
    // Linux keeps it, those in `files`, with `info` beside it.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let home = fs::canonicalize(dir.path()).expect("its real path").join("home");
    let kept = home.join(HOME_TRASH);
    fs::create_dir_all(kept.join("old")).expect("a folder in the Trash");
    fs::write(kept.join("old/big.bin"), vec![7u8; 400_000]).expect("a file in it");
    fs::write(kept.join("note.txt"), b"a note").expect("a file");
    fs::write(kept.join(".hidden"), b"hidden").expect("a file");
    fs::create_dir_all(home.join("Downloads")).expect("a folder");
    fs::write(home.join("Downloads/new.bin"), vec![7u8; 9_000]).expect("a file");
    let (trash, above, holds, all) = if cfg!(target_os = "macos") {
        (kept, 0, 3, 7)
    } else {
        let trash = home.join(".local/share/Trash");
        fs::create_dir_all(trash.join("info")).expect("a folder");
        (trash, 2, 2, 11)
    };
    let mut s = in_home(&home, &home, &[]);
    s.wait_for(&format!("{all} items"));
    s.press(b"g");

    // Act: `d` on the Trash folder; then `y`.
    for _ in 0..above {
        s.press(b"\r");
    }
    s.wait_for("Trash");
    s.press(b"d");
    s.wait_for(&format!("Delete {holds} items"));
    s.wait_for("in the Trash already");
    s.wait_for("y  delete");
    s.press(b"y");
    s.wait_for(&format!("deleted {holds} items"));
    s.press(b"q");
    let code = s.end();

    // Assert
    assert_eq!(code, 0);
    assert_eq!(fs::read_dir(&trash).expect("the Trash, still there").count(), 0);
    assert!(home.join("Downloads/new.bin").exists());
}

/// What sshd sets for whoever logs in: where from, and to (addresses kept
/// for documentation).
const SSH: (&str, &str) = ("SSH_CONNECTION", "192.0.2.1 50000 192.0.2.2 22");

/// Programs standing in for the system's, in a folder of their own that
/// goes first in `PATH`: each keeps what it was run with, and, but for
/// `open`, what it was given, for the test to read.
struct StandIns(tempfile::TempDir);

impl StandIns {
    /// `programs`, each with what it ends with.
    fn new(programs: &[(&str, i32)]) -> StandIns {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("a temporary folder");
        for (name, code) in programs {
            let at = dir.path().join(name);
            let given = if *name == "open" { "" } else { "cat;" };
            let kept = dir.path().join(format!("{name}.ran"));
            let script = format!(
                "#!/bin/sh\n{{ echo \"$@\"; {given} }} > '{0}.part'\n/bin/mv '{0}.part' '{0}'\nexit {code}\n",
                kept.display()
            );
            fs::write(&at, script).expect("a program");
            fs::set_permissions(&at, fs::Permissions::from_mode(0o755)).expect("made to run");
        }
        StandIns(dir)
    }

    fn path(&self) -> String {
        let path = std::env::var("PATH").unwrap_or_default();
        format!("{}:{path}", self.0.path().display())
    }

    /// What `name` was run with and given, once it has been; none if it
    /// hasn't within a moment.
    fn ran(&self, name: &str) -> Option<String> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            if let Ok(said) = fs::read_to_string(self.0.path().join(format!("{name}.ran"))) {
                return Some(said);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }
}

/// Over SSH, going by the environment or `--ssh`, what is copied goes to
/// the terminal, on the user's own machine, and nothing goes to the far
/// machine's clipboard or screen.
fn copied_and_shown(setting: &str, ssh: bool, far: bool) {
    // Arrange
    let programs = StandIns::new(&[("pbcopy", 0), ("open", 0)]);
    let path = programs.path();
    let mut env = vec![("PATH", path.as_str())];
    env.extend(ssh.then_some(SSH));
    let mut s = Session::start_with(&["--ssh", setting], &env, None);
    s.wait_for("music");

    // Act: y, then Ctrl-r.
    s.press(b"y");
    s.wait_for("copied 1 path");
    s.press(b"\x12");
    s.wait_for(if far { "over SSH" } else { "shown in the file manager" });
    let (copied, shown) = (programs.ran("pbcopy"), programs.ran("open"));
    s.press(b"q");
    let code = s.end();

    // Assert
    let case = format!("--ssh {setting}, {}", if ssh { "over ssh" } else { "not over ssh" });
    assert!(s.raw().contains("\x1b]52;c;"), "{case}: the terminal wasn't given it");
    assert_eq!(copied.is_some(), !far, "{case}: pbcopy given {copied:?}");
    assert_eq!(shown.is_some(), !far, "{case}: open run with {shown:?}");
    assert_eq!(code, 0);
}

#[test]
fn over_ssh_copying_goes_through_the_terminal_alone_and_nothing_opens_on_the_far_screen() {
    std::thread::scope(|on| {
        on.spawn(|| copied_and_shown("auto", true, true));
        on.spawn(|| copied_and_shown("yes", false, true));
        // Here `open` and `pbcopy` are the system's own.
        if cfg!(target_os = "macos") {
            on.spawn(|| copied_and_shown("auto", false, false));
            on.spawn(|| copied_and_shown("no", true, false));
        }
    });
}

#[test]
fn in_tmux_what_is_copied_is_handed_to_tmux_which_passes_no_programs_own_on() {
    for (code, said) in [(0, "copied 1 path"), (1, "can't put the paths on the clipboard")] {
        // Arrange: over SSH, in a tmux that takes it, then in one that
        // doesn't.
        let programs = StandIns::new(&[("tmux", code), ("pbcopy", 0)]);
        let path = programs.path();
        let env = [("PATH", path.as_str()), ("TMUX", "/tmp/tmux-501/default,1,0"), SSH];
        let mut s = Session::start(&env);
        s.wait_for("music");

        // Act
        s.press(b"y");
        let given = programs.ran("tmux");
        s.wait_for(said);
        s.press(b"q");
        let ended = s.end();

        // Assert: tmux told to set the clipboard too, and given the path.
        let tree = s._dir.path().join("tree");
        let given = given.unwrap_or_else(|| panic!("tmux ending with {code} wasn't run"));
        let (with, text) = given.split_once('\n').expect("what it was run with");
        assert_eq!(with, "load-buffer -w -");
        assert!(std::path::Path::new(text).starts_with(&tree), "given {text:?}");
        assert_eq!(ended, 0);
    }
}

#[test]
fn the_terminals_colours_said_too_late_are_never_taken_as_keys() {
    // Arrange: a terminal that says nothing until tss has stopped waiting,
    // as one far away does; `b` in what it says would open a shell, `f`
    // the filter, `r` scan again, and `1` to `3` change tabs.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = dir.path().join("tree");
    fs::create_dir_all(tree.join("docs")).expect("a folder");
    fs::write(tree.join("docs/a.pdf"), [1u8; 4_000]).expect("a file");
    let tree = tree.to_string_lossy().into_owned();
    let mut s = Session::run_answering(dir, &[tree.as_str()], &[("SHELL", "/usr/bin/true")], None, false);
    s.wait_for("docs");
    s.wait_for("items");

    // Act: both said at once, ended each way there is; then one that
    // comes in two parts.
    s.press(OWN_COLOURS);
    s.press(b"\x1b]10;rgb:ffff/ffff/ffff\x07\x1b]11;rgb:1b1b/2f2f/3d3d\x07\x1b[?62;22c");
    s.press(b"\x1b]11;rgb:1b1b/2f");
    s.press(b"2f/3d3d\x1b\\");
    std::thread::sleep(Duration::from_millis(400));
    let after = s.text();
    let log = s.log();
    let running = s.child.try_wait().expect("its status").is_none();
    // The keys after it are keys again.
    s.press(b"f");
    s.wait_for("Include");
    s.press(b"\x1b");
    s.press(b"q");
    let code = s.end();

    // Assert
    assert!(running, "tss ended:\n{after}");
    for sign in ["back from the shell", "Include", "scanning", "not in", "Cleanup"] {
        assert!(!after.contains(sign), "{sign:?} shows:\n{after}");
    }
    assert!(!log.contains("shell"), "a shell was opened:\n{log}");
    assert_eq!(code, 0);
}

#[test]
fn a_terminal_that_closes_ends_tss_without_a_crash_and_what_it_saves_as_it_ends_is_whole() {
    // Arrange: a folder moved to the Trash since the scan was saved, so it
    // is saved again as tss ends.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let tree = fs::canonicalize(dir.path()).expect("its real path").join("tree");
    for d in 0..40 {
        fs::create_dir_all(tree.join(format!("d{d:02}"))).expect("a folder");
        fs::write(tree.join(format!("d{d:02}/f.bin")), vec![1u8; 10_000 * (40 - d)]).expect("a file");
    }
    let state = tempfile::tempdir().expect("state");
    let state_path = state.path().to_owned();
    let path = tree.to_string_lossy().into_owned();
    let mut s = Session::run(state, &["--tab", "ncdu", &path], &[]);
    wait_logged(&s, "the scan finished");
    s.wait_for("d00");
    s.press(b"d");
    s.wait_for("y  move");
    s.press(b"y");
    s.wait_for("moved 1 item");

    // Act
    s.hang_up();
    let start = Instant::now();
    let status = loop {
        if let Some(status) = s.child.try_wait().expect("its status") {
            break status;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "still running:\n{}", s.log());
        std::thread::sleep(Duration::from_millis(20));
    };

    // Assert
    assert_eq!(status.signal(), None, "tss crashed as it ended:\n{}", s.log());
    assert!(s.log().contains("the interface closed"), "{}", s.log());
    assert!(!s.log().contains("panic"), "{}", s.log());
    assert!(!tree.join("d00").exists(), "d00 wasn't moved");
    #[cfg(target_os = "macos")]
    {
        let saved = snapshots(&state_path.join("cache"));
        let saved = saved.first().expect("the scan was saved");
        let reopened = every_folder(&[std::ffi::OsStr::new("-f"), saved.as_os_str()]);
        assert_eq!(reopened, every_folder(&[tree.as_os_str()]), "the saved scan");
    }
    #[cfg(not(target_os = "macos"))]
    drop(state_path);
}

#[test]
fn told_to_end_while_a_shell_it_opened_runs_tss_has_the_shell_end_and_ends_itself() {
    use std::os::unix::fs::PermissionsExt;
    // Arrange: a shell that says it is up, runs for up to half a minute, and
    // ends when its terminal is said to close, saying so.
    let dir = tempfile::tempdir().expect("a temporary folder");
    let shell = dir.path().join("shell");
    let said = |what: &str| dir.path().join(format!("shell.{what}")).exists();
    fs::write(
        &shell,
        "#!/bin/sh\ntrap 'echo told > \"$0.told\"; exit 0' HUP\necho up > \"$0.up\"\ni=0\nwhile [ $i -lt 600 ]; do sleep 0.05; i=$((i + 1)); done\n",
    )
    .expect("a shell");
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).expect("made to run");
    let mut s = Session::start(&[("SHELL", &shell.to_string_lossy())]);
    s.wait_for("music");
    s.press(b"b");
    let start = Instant::now();
    while !said("up") && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(said("up"), "the shell never started:\n{}", s.text());

    // Act
    let pid = s.child.process_id().expect("its id");
    let sent = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .expect("kill runs");
    assert!(sent.success(), "no signal sent");
    let code = s.end();

    // Assert: both ended, and the terminal, the shell's when tss was told,
    // was never taken back from it.
    assert_eq!(code, 0, "{}", s.log());
    assert!(said("told"), "the shell wasn't told:\n{}", s.log());
    let raw = s.raw();
    let (left, entered) = (raw.rfind("\x1b[?1049l"), raw.rfind("\x1b[?1049h"));
    assert!(left > entered, "tss took the screen again");
    s.assert_given_back();
}

/// A shell for `b`, in a folder of its own: it says it is up, by a file,
/// then runs `then`.
fn a_shell(then: &str) -> (tempfile::TempDir, String) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("a temporary folder");
    let shell = dir.path().join("shell");
    fs::write(&shell, format!("#!/bin/sh\necho up > \"$0.up\"\n{then}\n")).expect("a shell");
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).expect("made to run");
    let path = shell.to_string_lossy().into_owned();
    (dir, path)
}

/// Waits up to 10 s for the shell [`a_shell`] made to be up.
fn wait_until_up(shell: &str) {
    let start = Instant::now();
    while !Path::new(&format!("{shell}.up")).exists() {
        assert!(start.elapsed() < Duration::from_secs(10), "the shell never started");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn killed_outright_tss_leaves_the_terminal_as_it_was_and_the_shell_reads_what_is_typed() {
    // Killed on its first screen, alone and with its whole job; and once a
    // shell opened from it has ended, tss having taken the terminal a second
    // time.
    for (after_a_shell, whole_job) in [(false, false), (false, true), (true, false)] {
        // Arrange
        let (_shells, shell) = a_shell("exit 0");
        let s = Session::in_a_shell(&[("SHELL", &shell)]);
        s.wait_for("music");
        if after_a_shell {
            s.press(b"b");
            wait_until_up(&shell);
            s.wait_for_screen(false);
            s.wait_for("music");
        }
        let before = s.raw().len();

        // Act
        s.force_quit(whole_job);

        // Assert: everything tss took is given back, what the emulator
        // doesn't keep track of too, and the shell has the terminal.
        s.wait_for_screen(true);
        s.assert_given_back();
        let since = s.raw().split_off(before);
        for (given_back, what) in [
            ("\x1b[?2004l", "pastes are still marked"),
            ("\x1b[<1u", "keys still come as the kitty protocol has them"),
            ("\x1b[0m", "text still comes in tss's colours"),
        ] {
            assert!(
                since.contains(given_back),
                "after a shell, {after_a_shell}, the whole job, {whole_job}: {what}: {since:?}"
            );
        }
        s.press(b"hello\n");
        s.wait_for("the shell read hello");
    }
}

#[test]
fn killed_outright_while_a_shell_it_opened_runs_tss_leaves_that_shells_screen_alone() {
    // Arrange: the terminal is the shell's, given back to it already.
    let (_shells, shell) =
        a_shell("i=0; while [ ! -e \"$0.end\" ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i + 1)); done");
    let s = Session::in_a_shell(&[("SHELL", &shell)]);
    s.wait_for("music");
    s.press(b"b");
    wait_until_up(&shell);
    let before = s.times_left();

    // Act
    s.force_quit(false);
    std::thread::sleep(Duration::from_millis(500));

    // Assert
    let after = s.times_left();
    fs::write(format!("{shell}.end"), "").expect("the shell told to end");
    assert_eq!((before, after), (1, 1), "the shell's screen was changed under it");
    s.assert_given_back();
}

#[test]
fn quit_as_usual_tss_gives_the_terminal_back_once_and_writes_nothing_over_the_shell_after() {
    // Arrange
    let s = Session::in_a_shell(&[]);
    s.wait_for("music");

    // Act
    s.press(b"q");
    s.wait_for_screen(true);
    s.press(b"hello\n");
    s.wait_for("the shell read hello");

    // Assert
    assert_eq!(s.times_left(), 1, "{:?}", s.raw());
    s.assert_given_back();
}

#[test]
fn the_terminal_tells_tss_of_clicks_and_the_wheel_but_not_of_every_move_of_the_mouse() {
    // Arrange
    let (_shells, shell) = a_shell("exit 0");
    let mut s = Session::start(&[("SHELL", &shell)]);
    s.wait_for("music");
    let told_of = |s: &Session| {
        let parser = s.screen.lock().expect("the screen");
        let screen = parser.screen();
        (screen.mouse_protocol_mode(), screen.mouse_protocol_encoding())
    };
    let at_first = told_of(&s);

    // Act: a shell opened and ended, tss takes the mouse again; then a click
    // on the Smart tab.
    s.press(b"b");
    wait_until_up(&shell);
    s.wait_for_screen(false);
    s.wait_for("music");
    let after_a_shell = told_of(&s);
    let tabs = s.text().lines().next().expect("the tabs").to_owned();
    let at = tabs.find("Smart").expect("the Smart tab");
    let column = tabs[..at].chars().count() + 1;
    s.press(format!("\x1b[<0;{column};1M\x1b[<0;{column};1m").as_bytes());
    s.wait_for("Nothing found to clean up");
    s.press(b"q");
    let code = s.end();

    // Assert
    let clicks = (
        vt100::MouseProtocolMode::PressRelease,
        vt100::MouseProtocolEncoding::Sgr,
    );
    assert_eq!((at_first, after_a_shell), (clicks, clicks));
    assert_eq!(code, 0, "{}", s.log());
    s.assert_given_back();
}
