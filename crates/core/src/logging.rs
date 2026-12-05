//! The log and the panic hook (plan, sections 6.4 and 12.7). The log goes to
//! a file, never to the terminal, through a writer on its own thread, so
//! logging never slows a scan.

use std::backtrace::Backtrace;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::level_filters::LevelFilter;
use tracing_appender::non_blocking::{NonBlockingBuilder, WorkerGuard};

/// Log lines that may wait for the log's writer thread.
const LOG_QUEUE: usize = 1_024;

/// Starts logging to `path` at `level`. Keep the guard until the process
/// ends: dropping it writes out what is still queued. If the log can't be
/// opened, says so on stderr and goes on without one.
pub fn start(path: &Path, level: LevelFilter) -> Option<WorkerGuard> {
    let opened = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| OpenOptions::new().create(true).append(true).open(path));
    match opened {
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
                .with_writer(writer)
                .with_ansi(false)
                .with_thread_names(true)
                .with_max_level(level)
                .init();
            Some(guard)
        }
        Err(e) => {
            eprintln!(
                "tss: can't write the log to {}: {e}; going on without it",
                path.display()
            );
            None
        }
    }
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
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let report = dir.join(format!("tss-crash-{secs}.txt"));
        let text = format!("{info}\n\n{}\n", Backtrace::force_capture());
        match fs::create_dir_all(&dir).and_then(|()| fs::write(&report, text)) {
            Ok(()) => eprintln!(
                "tss crashed: {info}\nA report with the details is in {}",
                report.display()
            ),
            Err(_) => eprintln!("tss crashed: {info}"),
        }
    }));
}
