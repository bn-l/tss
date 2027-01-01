//! Gives the terminal back when tss can't: killed outright (SIGKILL), as by
//! Force Quit, or by a system short of memory, it has no say. Left as tss
//! had it, the terminal types out every click, and each key as the kitty
//! protocol has it, at the shell's prompt.

use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

/// Its input is tss's to close, and nothing is ever written there: it ends
/// as tss does, however tss does. Then what it was given goes to the
/// terminal, which a program in the background may be stopped for writing
/// to (`stty tostop`), unless it ignores that.
const SCRIPT: &str = r#"trap '' TTOU; read -r end; printf %s "$1""#;

/// A shell that waits for tss to end, for as long as tss has the terminal.
pub(super) struct Minder(Child);

impl Minder {
    /// Starts one, which writes `gives_back` to the terminal should tss end
    /// before this is dropped.
    pub(super) fn start(gives_back: &[u8]) -> io::Result<Minder> {
        Command::new("/bin/sh")
            .args(["-c", SCRIPT, "sh"])
            .arg(OsStr::from_bytes(gives_back))
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            // A group of its own: `kill %1` at the prompt kills all of
            // tss's, and a terminal may name its tab after the last program
            // in that group.
            .process_group(0)
            .spawn()
            .map(Minder)
    }
}

impl Drop for Minder {
    /// tss gives the terminal back itself. Killed, rather than let go, it
    /// writes nothing.
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
