//! Progress on stderr while a scan runs, so stdout holds only the results:
//! a line rewritten in place for people, or a JSON object per update for
//! programs.

use std::io::{IsTerminal, Write};
use std::time::Duration;

use serde_json::json;
use tss_ingest::Engine;
use tss_scan::{Total, names};
use tss_strings::{STRINGS, fill};

use crate::cli::ProgressMode;
use crate::output::{count, size};

/// How long a path a progress line shows, in characters, so the line fits
/// on one row and can be rewritten in place.
const PATH_CHARS: usize = 40;

pub struct Progress {
    mode: ProgressMode,
    /// A line is on screen and must be cleared before anything else prints.
    shown: bool,
}

impl Progress {
    pub fn new(mode: ProgressMode) -> Progress {
        let mode = match mode {
            ProgressMode::Auto if std::io::stderr().is_terminal() => ProgressMode::Bar,
            ProgressMode::Auto => ProgressMode::None,
            other => other,
        };
        Progress { mode, shown: false }
    }

    /// True when anything is shown, so a total to measure against is worth
    /// finding.
    pub fn is_shown(&self) -> bool {
        self.mode != ProgressMode::None
    }

    /// Shows how the scan is going, `elapsed` after it started.
    pub fn show(&mut self, engine: &Engine, elapsed: Duration) {
        let p = engine.progress();
        let stalls = engine.stalls();
        let mut err = std::io::stderr().lock();
        // Progress is a courtesy: if stderr can't take it, the scan goes on.
        let _ = match self.mode {
            ProgressMode::Bar => {
                let w = &STRINGS.progress;
                let share = match p.total {
                    Some(Total::Volume(all)) => fill(
                        w.of_volume,
                        &[("percent", &percent(p.allocated, all)), ("total", &size(all))],
                    ),
                    Some(Total::Estimate { bytes, .. }) => fill(
                        w.of_estimate,
                        &[("percent", &percent(p.allocated, bytes)), ("total", &size(bytes))],
                    ),
                    None => String::new(),
                };
                let mut text = fill(
                    w.scanning,
                    &[
                        ("share", &share),
                        ("count", &count(p.entries)),
                        ("size", &size(p.allocated)),
                        ("seconds", &format!("{:.1}", elapsed.as_secs_f64())),
                    ],
                );
                if p.unreadable > 0 {
                    text.push_str(&fill(w.unreadable, &[("count", &count(p.unreadable as u64))]));
                }
                if let Some((path, since)) = stalls.first() {
                    text.push_str(&fill(
                        w.waiting,
                        &[
                            ("path", &shorten(&names::escape(path))),
                            ("seconds", &elapsed.saturating_sub(*since).as_secs()),
                        ],
                    ));
                }
                self.shown = true;
                // One line, whatever the width: a wrapped one would leave a
                // trail of lines behind, as each is only cleared to its end.
                let width = crossterm::terminal::size().map_or(80, |(cols, _)| usize::from(cols));
                let text = tss_tui::text::truncate_end(&text, width.saturating_sub(1));
                write!(err, "\r\x1b[2K{text}")
            }
            ProgressMode::Json => {
                let stalled: Vec<_> = stalls
                    .iter()
                    .map(|(path, since)| {
                        json!({ "path": names::escape(path), "seconds": elapsed.saturating_sub(*since).as_secs() })
                    })
                    .collect();
                let total = p.total.map(|t| match t {
                    Total::Volume(bytes) => json!({ "bytes": bytes, "from": "volume" }),
                    Total::Estimate { bytes, error } => json!({ "bytes": bytes, "error": error, "from": "estimate" }),
                });
                let update = json!({
                    "entries": p.entries,
                    "allocated": p.allocated,
                    "unreadable": p.unreadable,
                    "total": total,
                    "elapsed_ms": elapsed.as_millis() as u64,
                    "stalled": stalled,
                });
                writeln!(err, "{update}")
            }
            ProgressMode::Auto | ProgressMode::None => Ok(()),
        };
    }

    /// Clears the progress line, if one is showing.
    pub fn clear(&mut self) {
        if std::mem::replace(&mut self.shown, false) {
            let _ = write!(std::io::stderr(), "\r\x1b[2K");
        }
    }
}

/// How far `done` is through `total`, held at 99% until the scan ends,
/// since an estimate can be short.
fn percent(done: u64, total: u64) -> String {
    let share = (done as f64 / total.max(1) as f64 * 100.0).min(99.0);
    format!("{share:.0}%")
}

/// `text` cut to [`PATH_CHARS`] characters, keeping its end, which names
/// the folder.
fn shorten(text: &str) -> String {
    let chars = text.chars().count();
    if chars <= PATH_CHARS {
        return text.to_owned();
    }
    let tail: String = text.chars().skip(chars - (PATH_CHARS - 1)).collect();
    format!("…{tail}")
}
