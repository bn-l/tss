//! The log and the panic hook (plan, sections 6.4 and 12.7). The log goes to
//! a file, never to the terminal, through a writer on its own thread, so
//! logging never slows a scan.

use std::backtrace::Backtrace;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use clap::ArgMatches;
use clap::parser::ValueSource;
use serde_json::Value as Json;
use tracing::info;
use tracing::level_filters::LevelFilter;
use tracing_appender::non_blocking::{NonBlockingBuilder, WorkerGuard};
use tss_config::{Locations, Settings};
use tss_scan::names;
use tss_strings::{STRINGS, fill};

use crate::cli::Cli;

/// Log lines that may wait for the log's writer thread.
const LOG_QUEUE: usize = 1_024;

/// A log past this many bytes is set aside as tss starts.
const LOG_MOST: u64 = 16 << 20;

/// Sets a log at `path` aside once it is past [`LOG_MOST`], as `tss.log.1`,
/// over the one set aside before it: the log never takes more than about
/// twice that and what one run writes. Another tss still writing to it goes
/// on doing so there. The file's size, if it was.
pub fn set_aside(path: &Path) -> Option<u64> {
    let len = fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file() && m.len() > LOG_MOST)?
        .len();
    let mut aside = path.as_os_str().to_owned();
    aside.push(".1");
    fs::rename(path, aside).ok().map(|()| len)
}

/// Starts logging to `path` at `level`. Keep the guard until the process
/// ends: dropping it writes out what is still queued. If the log can't be
/// opened, says so on stderr and goes on without one. The log names the
/// folders scanned, so only its owner may read it; and a link planted where
/// it goes is refused, not followed (plan, section 10.2).
pub fn start(path: &Path, level: LevelFilter) -> Option<WorkerGuard> {
    match tss_os::fs::open_append_nofollow(path) {
        Ok(file) => {
            // The default queue holds 128,000 lines, and is allocated and
            // written in full at the start: about 5 MB for a log that gets a
            // few lines a scan. A full queue makes the logger wait rather
            // than drop lines, so nothing logged is lost.
            let (writer, guard) = NonBlockingBuilder::default()
                .buffered_lines_limit(LOG_QUEUE)
                .lossy(false)
                .thread_name("tss-log")
                .finish(file);
            tracing_subscriber::fmt()
                .with_writer(move || OneLine(writer.clone()))
                .with_ansi(false)
                .with_thread_names(true)
                .with_max_level(level)
                .init();
            Some(guard)
        }
        Err(e) => {
            let said = fill(STRINGS.cli.log_failed, &[("path", &path.display()), ("error", &e)]);
            complain(&said);
            None
        }
    }
}

/// Writes each record, which the log's formatter hands over whole, as one
/// line with no control character in it: one from a name or a message
/// goes escaped, a newline as `\n`, an escape as `\u{1b}`. So every line
/// of the log is a record, a file named to look like one can't add a line,
/// and reading the log in a terminal can't set it doing anything.
struct OneLine<W>(W);

impl<W: Write> Write for OneLine<W> {
    fn write(&mut self, record: &[u8]) -> std::io::Result<usize> {
        let (body, end) = match record.strip_suffix(b"\n") {
            Some(body) => (body, "\n"),
            None => (record, ""),
        };
        let mut line = String::with_capacity(record.len() + 8);
        for c in String::from_utf8_lossy(body).chars() {
            match c {
                '\n' => line.push_str("\\n"),
                '\r' => line.push_str("\\r"),
                '\t' => line.push_str("\\t"),
                c if c.is_control() => line.push_str(&c.escape_unicode().to_string()),
                c => line.push(c),
            }
        }
        line.push_str(end);
        self.0.write_all(line.as_bytes())?;
        Ok(record.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// Says `what` on standard error, if anybody is there to be told: once the
/// terminal has gone, its window closed or its connection dropped,
/// `eprintln!` panics.
pub fn complain(what: &str) {
    let _ = writeln!(std::io::stderr(), "{what}");
}

/// Logs every panic. A panic on the main thread is a crash: it also writes
/// a report with a backtrace into `dir` and says where on stderr. A panic
/// on a scan thread is caught, and the folder it was reading is reported as
/// unreadable, so that one is only logged (section 4.6).
pub fn panic_hook(dir: PathBuf) {
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        tracing::error!(thread = name, "panic: {info}");
        if name != "main" {
            return;
        }
        let secs = tss_os::time::unix_now();
        let report = dir.join(format!("tss-crash-{secs}.txt"));
        let text = format!("{info}\n\n{}\n", Backtrace::force_capture());
        // A new file of its owner's alone, never one a link leads to.
        let written = fs::create_dir_all(&dir)
            .and_then(|()| tss_os::fs::create_new_private(&report))
            .and_then(|mut f| f.write_all(text.as_bytes()));
        match written {
            Ok(()) => complain(&fill(
                STRINGS.cli.crashed_report,
                &[("info", info), ("path", &report.display())],
            )),
            Err(_) => complain(&fill(STRINGS.cli.crashed, &[("info", info)])),
        }
    }));
}

/// Logs how tss was started: each flag given on the command line, and every
/// setting in force, whether from a flag, the config file or its default.
/// Nothing names a file or folder: any value holding one is put as
/// `(a path)`.
pub fn started(matches: &ArgMatches, settings: &Settings) {
    // Arguments only: clap names groups of them among the ids too.
    let command = crate::cli::command();
    let flags: Vec<String> = matches
        .ids()
        .map(clap::Id::as_str)
        .filter(|id| command.get_arguments().any(|a| a.get_id() == *id))
        .filter(|id| matches.value_source(id) == Some(ValueSource::CommandLine))
        .map(|id| {
            let names = names_files(&command, id);
            let values: Vec<String> = matches
                .try_get_raw(id)
                .ok()
                .flatten()
                .map(|raw| {
                    raw.map(|v| match names {
                        true => A_PATH.to_owned(),
                        false => no_path(&v.to_string_lossy()),
                    })
                    .collect()
                })
                .unwrap_or_default();
            match values.as_slice() {
                [] => id.to_owned(),
                [one] if one == "true" => id.to_owned(),
                _ => format!("{id}={}", values.join(",")),
            }
        })
        .collect();
    let settings: Vec<String> = settings
        .in_force()
        .into_iter()
        .map(|(key, value)| format!("{key}={}", without_paths(value)))
        .collect();
    info!(flags = %flags.join(" "), settings = %settings.join(" "), "how tss was started");
}

/// What stands in the log for a file or folder.
const A_PATH: &str = "(a path)";

/// `text`, an error said to the user, for the log: each file or folder this
/// run names, on the command line or for its own, put as `(a path)`, and each
/// pattern of its filter.
pub fn nameless(text: &str, cli: &Cli) -> String {
    let own = Locations::from_env()
        .map(|l| [Some(l.config), Some(l.cache), Some(l.log), l.trash])
        .unwrap_or_default();
    let given = [&cli.config, &cli.output, &cli.input, &cli.log_file];
    let named = own
        .into_iter()
        .chain(given.map(Clone::clone))
        .flatten()
        .chain(cli.paths())
        .flat_map(|p| [std::path::absolute(&p).unwrap_or_default(), p])
        // `.`, `..` and `/` name nothing.
        .filter(|p| p.file_name().is_some())
        .flat_map(|p| {
            let escaped = names::escape(&names::to_bytes(p.as_os_str())).into_owned();
            [p.display().to_string(), escaped]
        });
    let patterns = [&cli.include, &cli.exclude]
        .into_iter()
        .flatten()
        .flat_map(|p| p.split(',').chain([p.as_str()]))
        .map(|p| p.trim().to_owned());
    let mut named: Vec<String> = named.chain(patterns).filter(|n| !n.is_empty()).collect();
    // One in another's path would leave the rest of that.
    named.sort_by_key(|n| std::cmp::Reverse(n.len()));
    named.iter().fold(text.to_owned(), |text, name| unnamed(&text, name))
}

/// `text` with `name` put as `(a path)` wherever it is: one that is a single
/// word only where it stands as one, so a folder named `a` costs no word its
/// letters.
fn unnamed(text: &str, name: &str) -> String {
    let word = !name.contains(['/', '\\']);
    let goes_on = |c: Option<char>| word && c.is_some_and(|c| c.is_alphanumeric() || "/\\._-".contains(c));
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(name) {
        let (before, after) = (&rest[..at], &rest[at + name.len()..]);
        out.push_str(before);
        let part = goes_on(out.chars().next_back()) || goes_on(after.chars().next());
        out.push_str(if part { name } else { A_PATH });
        rest = after;
    }
    out + rest
}

/// Whether the value of flag `id` names files or folders, however it is
/// written: `notes`, a folder beside the one tss runs in, no less than
/// `/home/me/notes`; and so do the patterns of a filter.
fn names_files(command: &clap::Command, id: &str) -> bool {
    let path = std::any::TypeId::of::<std::path::PathBuf>();
    let patterns = ["include", "exclude"];
    patterns.contains(&id)
        || tss_config::settings::DUPLICATES_REFERENCE.long == id
        || command
            .get_arguments()
            .any(|a| a.get_id() == id && a.get_value_parser().type_id() == path)
}

/// `text`, unless it holds a path: then `(a path)`.
fn no_path(text: &str) -> String {
    if text.contains(['/', '\\']) {
        A_PATH.to_owned()
    } else {
        text.to_owned()
    }
}

/// `value` with each string in it that holds a path put as `(a path)`. The
/// only settings that are lists are lists of folders.
fn without_paths(value: Json) -> Json {
    match value {
        Json::String(s) => Json::String(no_path(&s)),
        Json::Array(items) => Json::Array(items.iter().map(|_| Json::String(A_PATH.to_owned())).collect()),
        Json::Object(fields) => Json::Object(fields.into_iter().map(|(k, v)| (k, without_paths(v))).collect()),
        other => other,
    }
}
