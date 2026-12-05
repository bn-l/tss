//! `tss`: scans folders and shows what uses the space.
//!
//! Until the interface arrives in phase 5, every run prints its results, as
//! `-n` asks. Exit codes follow `du`: 0 when everything was read, 1 when
//! some folders couldn't be, 2 for errors such as an unreadable root.

mod cli;
mod logging;
mod output;
mod progress;

use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::ArgMatches;
use eyre::WrapErr;
use tracing::{error, info, warn};
use tss_config::settings::{ONE_FILE_SYSTEM, STALL_TIMEOUT, THREADS};
use tss_config::{ConfigFile, Locations, Settings, Threads};
use tss_engine::{Engine, Finished, Keep, ScanError};
use tss_scan::portable::Portable;
use tss_scan::{Message, Scan, ScanOptions, Total, error_text, names};

use cli::Cli;
use output::Printer;
use progress::Progress;

/// Messages the scan may queue ahead of the engine. Each holds up to a
/// batch of entries, about 84 KB, so this caps the memory they take at
/// about 1.3 MB (plan, section 3.1). The engine keeps up, so a longer queue
/// measured no faster.
const QUEUE: usize = 16;

/// How often progress is shown.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// How long the estimate of a scan's total may walk (plan, section 4.7).
const ESTIMATE_FOR: Duration = Duration::from_secs(1);

fn main() -> ExitCode {
    let (cli, matches) = cli::parse();
    match run(&cli, &matches) {
        Ok(code) => code,
        Err(e) => {
            error!("{e:#}");
            eprintln!("tss: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: &Cli, matches: &ArgMatches) -> eyre::Result<ExitCode> {
    let locations = Locations::from_env()?;
    let log = cli.log_file.as_deref().unwrap_or(&locations.log);
    let _log = logging::start(log, cli.log_level);
    logging::panic_hook(log.parent().unwrap_or(Path::new(".")).to_owned());

    let file = match (cli.no_config, &cli.config) {
        (true, _) => None,
        (false, Some(path)) => {
            Some(ConfigFile::read(path)?.ok_or_else(|| eyre::eyre!("there's no config file at {}", path.display()))?)
        }
        (false, None) => ConfigFile::read(&locations.config)?,
    };
    let (settings, warnings) = Settings::resolve(matches, file.as_ref());
    for w in &warnings {
        warn!("{w}");
        eprintln!("tss: {w}");
    }

    let view = cli.view();
    let keep = if view.summary { Keep::Totals } else { Keep::Tree };
    let mut progress = Progress::new(cli.progress);
    let mut printer = Printer::new(io::stdout().lock(), cli.format, view)?;
    let mut code = 0;
    for path in cli.paths() {
        let root = names::to_bytes(path.as_os_str()).into_owned();
        match scan(&path, &root, &settings, keep, &mut progress) {
            Ok(finished) => {
                if quietly(printer.scan(&root, &finished))? {
                    return Ok(ExitCode::from(code));
                }
                if !finished.unreadable.is_empty() {
                    code = code.max(1);
                }
                for u in &finished.unreadable {
                    eprintln!(
                        "! {} {}: {}",
                        u.operation.doing(),
                        names::escape(&u.path),
                        error_text(u.error)
                    );
                }
            }
            Err(e) => {
                error!("{e}");
                eprintln!("tss: {e}");
                code = 2;
            }
        }
    }
    quietly(printer.end())?;
    Ok(ExitCode::from(code))
}

/// Treats stdout closing early, as when the output goes to `head`, as the
/// reader having seen enough: true if it did.
fn quietly(written: io::Result<()>) -> eyre::Result<bool> {
    match written {
        Ok(()) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(true),
        Err(e) => Err(e).wrap_err("writing the results"),
    }
}

/// Finds a total for the scan of `path` on a thread of its own, and sends
/// it as a message: the volume's used space if `path` is the top of a
/// volume, else an estimate (plan, section 4.7). Without one, progress
/// shows no percentage, so failing to find one is only logged.
fn find_total(path: &Path, send: crossbeam_channel::Sender<Message>) {
    let path = path.to_owned();
    let found = std::thread::Builder::new().name("tss-total".into()).spawn(move || {
        let total = tss_scan::volume(&path)
            .map(Total::Volume)
            .or_else(|| tss_scan::estimate(&Portable, &path, ESTIMATE_FOR, 1));
        if let Some(total) = total {
            // The scan may be over already, with nobody left to tell.
            let _ = send.send(Message::Total { total });
        }
    });
    if let Err(e) = found {
        warn!("can't start the thread that finds a total: {e}");
    }
}

/// Scans `path`, whose name as tss keeps it is `root`.
fn scan(
    path: &Path,
    root: &[u8],
    settings: &Settings,
    keep: Keep,
    progress: &mut Progress,
) -> Result<Finished, ScanError> {
    let threads = match settings.get(&THREADS) {
        Threads::Auto => tss_scan::default_threads(),
        Threads::Count(n) => n.get(),
    };
    let options = ScanOptions {
        one_file_system: settings.get(&ONE_FILE_SYSTEM),
    };
    let scan = Arc::new(Scan::new(Portable, path.to_owned(), options));
    let (send, receive) = crossbeam_channel::bounded(QUEUE);
    let start = Instant::now();
    find_total(path, send.clone());
    if let Err(e) = tss_scan::start(Arc::clone(&scan), threads, settings.get(&STALL_TIMEOUT), send) {
        error!("can't start the scan's threads: {e}");
        return Err(ScanError::Stopped);
    }
    let mut engine = Engine::new(root, keep);
    engine.give_batches_back(scan.batches());
    engine.run(&receive, PROGRESS_EVERY, |e| progress.show(e, start.elapsed()));
    progress.clear();
    let elapsed = start.elapsed();
    let p = engine.progress();
    info!(
        path = %names::escape(root),
        entries = p.entries,
        folders = scan.dirs(),
        unreadable = p.unreadable,
        threads,
        seconds = elapsed.as_secs_f64(),
        per_second = (p.entries as f64 / elapsed.as_secs_f64().max(1e-9)) as u64,
        tree_bytes = engine.tree().map_or(0, tss_tree::Tree::memory),
        "scan finished"
    );
    engine.finish()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_command_line_is_well_formed() {
        // Arrange, act and assert: clap checks every flag for clashes.
        super::cli::command().debug_assert();
    }
}
