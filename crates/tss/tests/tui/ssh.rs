//! tss used over SSH, as on a server or a Mac in another room: the terminal
//! here, tss at the far end of a real connection, logged in as someone who
//! isn't logged in at that machine's screen. `scripts/ssh-test.sh` sets the
//! far end up, on GitHub's runners, and runs these.

use std::process::{Command, Stdio};

use super::*;

/// A folder of its own at the far end, in the home of who is logged in
/// there.
struct Far {
    config: String,
    folder: String,
}

impl Far {
    fn new() -> Far {
        let config = std::env::var("TSS_TEST_SSH").expect("TSS_TEST_SSH: scripts/ssh-test.sh sets it");
        let mut far = Far {
            config,
            folder: ".".into(),
        };
        far.folder = far.run("mktemp -d \"$HOME/tss-test.XXXXXX\"").trim().to_owned();
        far.run("mkdir -p tree/music tree/docs");
        far.run("head -c 900000 /dev/zero > tree/music/song.flac && head -c 4000 /dev/zero > tree/docs/a.pdf");
        far
    }

    /// What `command` prints, run by the shell there, in the folder.
    fn run(&self, command: &str) -> String {
        let ran = Command::new("ssh")
            .args(["-F", &self.config, "tss-remote"])
            .arg(format!("cd {} && {command}", self.folder))
            .stdin(Stdio::null())
            .output()
            .expect("ssh runs");
        let said = String::from_utf8_lossy(&ran.stdout).into_owned();
        assert!(
            ran.status.success(),
            "{command:?} there: {}\n{said}{}",
            ran.status,
            String::from_utf8_lossy(&ran.stderr)
        );
        said
    }

    /// tss on `tree` there, in a terminal here that has every colour and
    /// says so as Ghostty does; it answers what it is asked only if
    /// `answers`.
    fn tss(&self, answers: bool) -> Session {
        let mut cmd = CommandBuilder::new("ssh");
        cmd.args(["-F", &self.config, "-tt", "tss-remote"]);
        cmd.arg(format!(
            "/usr/local/bin/tss --log-file {0}/tss.log {0}/tree",
            self.folder
        ));
        cmd.env("TERM", "xterm-ghostty");
        cmd.env("COLORTERM", "truecolor");
        let answers = if answers { PLAIN } else { &[] };
        Session::in_terminal(cmd, tempfile::tempdir().expect("a temporary folder"), None, answers)
    }

    fn log(&self) -> String {
        self.run("cat tss.log")
    }

    /// Whether tss still runs on the folder.
    fn runs(&self) -> bool {
        // The brackets keep the shell looking for it from finding itself.
        let line = format!("[t]ss --log-file {}", self.folder);
        !self.run(&format!("ps -axo args | grep '{line}' || true")).is_empty()
    }
}

#[test]
#[ignore = "needs a machine to connect to: scripts/ssh-test.sh"]
fn over_a_real_connection_colours_copying_and_the_trash_work_with_nobody_at_the_far_screen() {
    // Arrange
    let far = Far::new();
    let music = format!("{}/tree/music", far.folder);
    let copied: String = far
        .run(&format!("printf %s '{music}' | base64"))
        .split_whitespace()
        .collect();
    let mut s = far.tss(true);
    s.wait_for("music");

    // Act: the largest folder's path copied, Ctrl-r on it, then d and y;
    // then the other moved too.
    s.press(b"y");
    s.wait_for("copied 1 path");
    s.press(b"\x12");
    s.wait_for("over SSH");
    s.press(b"d");
    s.wait_for("y  move");
    s.press(b"y");
    // The first thing an account ever moves to a Mac's Trash waits for macOS
    // to make its list of apps for it, up to half a minute.
    s.wait_up_to(Duration::from_secs(120), "moved 1 item");
    let first = far.run("ls tree");
    s.press(b"d");
    s.wait_for("y  move");
    let began = Instant::now();
    s.press(b"y");
    while !far.run("ls tree").trim().is_empty() && began.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let took = began.elapsed();
    s.press(b"q");
    let code = s.end();

    // Assert
    let log = far.log();
    assert!(log.contains("over_ssh=true"), "{log}");
    assert!(log.contains("palette: Rgb"), "not every colour:\n{log}");
    assert!(
        s.raw().contains(&format!("\x1b]52;c;{copied}\x07")),
        "the path wasn't sent here"
    );
    assert_eq!(first.trim(), "docs", "left after moving music to the Trash");
    assert_eq!(far.run("ls tree").trim(), "", "left after moving docs too");
    let trash = if cfg!(target_os = "macos") {
        ".Trash"
    } else {
        ".local/share/Trash/files"
    };
    let trashed = far.run(&format!("ls \"$HOME/{trash}\""));
    assert!(
        trashed.contains("music") && trashed.contains("docs"),
        "the Trash holds:\n{trashed}\n{log}"
    );
    assert!(
        took < Duration::from_secs(10),
        "moving another to the Trash took {took:?}:\n{log}"
    );
    assert_eq!(code, 0);
    s.assert_given_back();
}

#[test]
#[ignore = "needs a machine to connect to: scripts/ssh-test.sh"]
fn a_terminal_two_seconds_away_still_has_its_colours_used_and_one_further_isnt_typed_for() {
    for (away, said) in [
        (2, "the terminal said its colours"),
        (5, "the terminal didn't say its colours"),
    ] {
        // Arrange: a terminal that answers what tss asks it that many
        // seconds late.
        let far = Far::new();
        let mut s = far.tss(false);
        let start = Instant::now();
        while !s.raw().contains("\x1b]11;?") {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "never asked its colours:\n{}",
                s.text()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_secs(away));

        // Act
        s.press(&[OWN_COLOURS, DEVICE].concat());
        s.wait_for("music");
        std::thread::sleep(Duration::from_millis(500));
        let after = s.text();
        s.press(b"q");
        let code = s.end();

        // Assert: none of the answer was taken as keys, `b` for a shell
        // among them.
        let log = far.log();
        assert!(log.contains(said), "{away} s away:\n{log}");
        for sign in ["back from the shell", "Include", "scanning", "Cleanup"] {
            assert!(!after.contains(sign), "{away} s away, {sign:?} shows:\n{after}");
        }
        assert_eq!(code, 0, "{away} s away");
    }
}

#[test]
#[ignore = "needs a machine to connect to: scripts/ssh-test.sh"]
fn a_connection_that_drops_ends_tss_at_the_far_end_with_nothing_left_to_recover() {
    // Arrange
    let far = Far::new();
    let mut s = far.tss(true);
    s.wait_for("music");
    let ran = far.runs();

    // Act: the connection goes, as a laptop's does when it is closed.
    s.child.kill().expect("the connection ended");
    let start = Instant::now();
    while far.runs() && start.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(200));
    }

    // Assert
    assert!(ran, "tss was never seen running there");
    assert!(!far.runs(), "tss still runs there:\n{}", far.log());
    let log = far.log();
    assert!(log.contains("the interface closed"), "it was cut off:\n{log}");
    assert!(!log.contains("panic"), "it crashed:\n{log}");
    assert_eq!(
        far.run("ls tree").split_whitespace().collect::<Vec<_>>(),
        ["docs", "music"]
    );
    far.run("/usr/local/bin/tss --recover");
}
