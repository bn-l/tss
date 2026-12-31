//! `tss`: scans folders and shows what uses the space.
//!
//! In a terminal it opens the interface on the folder; with `-n`, `-s`,
//! `-d` or `-t`, or when its output isn't a terminal, it prints the
//! results instead. Exit codes follow `du`: 0 when everything was read, 1
//! when some folders couldn't be, 2 for errors such as an unreadable root.

// It panics once the terminal has gone: `logging::complain` doesn't.
#![deny(clippy::print_stderr)]

mod cli;
#[cfg(debug_assertions)]
mod demo;
mod logging;
mod output;
mod progress;
mod snapshots;

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::ArgMatches;
use eyre::WrapErr;
use tracing::{debug, error, info, warn};
use tss_config::settings::{
    BACKGROUND, COLOR, COLOR_MODE, DUPLICATES_MIN_SIZE, DUPLICATES_ORIGINAL, DUPLICATES_PARANOID, DUPLICATES_REFERENCE,
    DUPLICATES_SAME_LAYOUT, EXCLUSIVE_SIZE, FOLLOW_SYMLINKS, GLYPHS, MEMORY_LIMIT, MOUSE, NCDU_BARS,
    NCDU_FOLDERS_FIRST, NCDU_HIDDEN, NCDU_REVERSE, NCDU_SHOW_ADDED, NCDU_SHOW_ITEMS, NCDU_SHOW_MODIFIED, NCDU_SORT,
    ONE_FILE_SYSTEM, PROTECT, READ_ONLY, SCAN_EXCLUDE_FIRMLINKS, SCAN_EXCLUDE_KERNFS, SHOW_ONLY, SSH, STALL_TIMEOUT,
    TAB, THEME, THREADS,
};
use tss_config::{ConfigFile, Hidden, Locations, Settings, ShowOnly, StartTab, Threads};
use tss_ingest::{Engine, Finished, Keep, ScanError};
use tss_os::priority::Priority;
use tss_scan::{Backend, DirId, Message, Native, Scan, ScanOptions, Total, error_text, names, queue};
use tss_strings::{STRINGS, fill};
use tss_tui::rescan::{Backends, ScanRescanner, ScanSetup};

use cli::{Cli, Format};
use output::Printer;
use progress::Progress;

/// Entries the scan may queue ahead of the engine, at about 84 bytes each:
/// about 1.3 MB (plan, section 3.1). The engine takes everything waiting at
/// once, so a longer queue measured no faster.
const QUEUE: usize = 16_384;

/// Large blocks straight from the OS, so the tree's memory goes back to it
/// when freed (`tss_os::alloc`).
#[global_allocator]
static ALLOCATOR: tss_os::alloc::Pages = tss_os::alloc::Pages;

/// How often progress is shown.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// How long the estimate of a scan's total may walk (plan, section 4.7).
const ESTIMATE_FOR: Duration = Duration::from_secs(1);

fn main() -> ExitCode {
    let (cli, matches) = cli::parse();
    // Kept until tss ends, so an error that ends it is logged too.
    let mut log = None;
    match run(&cli, &matches, &mut log) {
        Ok(code) => code,
        Err(e) => {
            error!("{}", logging::nameless(&format!("{e:#}"), &cli));
            logging::complain(&fill(STRINGS.cli.error, &[("error", &format!("{e:#}"))]));
            ExitCode::from(2)
        }
    }
}

fn run(
    cli: &Cli,
    matches: &ArgMatches,
    log_kept: &mut Option<tracing_appender::non_blocking::WorkerGuard>,
) -> eyre::Result<ExitCode> {
    let locations = Locations::from_env()?;
    let log = cli.log_file.as_deref().unwrap_or(&locations.log);
    // One named by hand is the user's to keep as long as they like.
    let aside = cli.log_file.is_none().then(|| logging::set_aside(log)).flatten();
    *log_kept = logging::start(log, cli.log_level);
    if let Some(bytes) = aside {
        info!(
            bytes,
            "the log had grown large, so it was set aside and a new one begun"
        );
    }
    logging::panic_hook(log.parent().unwrap_or(Path::new(".")).to_owned());
    let open_files = tss_scan::raise_open_file_limit();
    info!(?open_files, "the open-file limit, after raising it");

    let file = match (cli.no_config, &cli.config) {
        (true, _) => None,
        (false, Some(path)) => Some(
            ConfigFile::read(path)?
                .ok_or_else(|| eyre::eyre!(fill(STRINGS.cli.no_config_file, &[("path", &path.display())])))?,
        ),
        (false, None) => ConfigFile::read(&locations.config)?,
    };
    let (mut settings, problems) = Settings::resolve(matches, file.as_ref());
    // `--tab` names the tab to start on; a `show-only` from the config file,
    // which would hide it, gives way. Both on the command line conflict.
    if Settings::given(matches, &TAB) && !Settings::given(matches, &SHOW_ONLY) {
        settings.set(&SHOW_ONLY, ShowOnly::All);
    }
    for w in &problems.warnings {
        warn!("{}", w.logged);
        logging::complain(&fill(STRINGS.cli.error, &[("error", &w.said)]));
    }
    if !problems.errors.is_empty() {
        for e in &problems.errors {
            error!("{}", e.logged);
        }
        let said: Vec<&str> = problems.errors.iter().map(|e| e.said.as_str()).collect();
        logging::complain(&fill(STRINGS.cli.error, &[("error", &said.join("\n"))]));
        return Ok(ExitCode::from(2));
    }
    logging::started(matches, &settings);
    // Settings tss once had: logged, never reported as a mistake.
    for note in file.as_ref().map(ConfigFile::retired_keys).unwrap_or_default() {
        info!("{note}");
    }

    if cli.recover {
        eyre::ensure!(!settings.get(&READ_ONLY), STRINGS.cli.recover_read_only);
        return recover(cli, &settings, &locations);
    }
    // A pattern that doesn't compile is refused before anything is read.
    let filter = cli.filter();
    let matcher = filter.compile(tss_os::time::unix_now())?;
    let shown = cli.interactive() && io::stdout().is_terminal();
    if !shown {
        check_flags(cli, filter.is_active())?;
    }
    // Changes made in the interface are saved, unless no config file is
    // to be read.
    let config = (!cli.no_config).then(|| cli.config.clone().unwrap_or_else(|| locations.config.clone()));
    if let Some(file) = &cli.input {
        return open_input(cli, &settings, file, shown, config, matcher);
    }
    #[cfg(debug_assertions)]
    if cli.demo {
        eyre::ensure!(shown, STRINGS.cli.demo_needs_terminal);
        return demo::run(cli, &settings, config);
    }
    if shown {
        return interact(cli, &settings, &locations, config);
    }
    let view = cli.view();
    // A filter needs the files, so even a summary keeps the tree then.
    let keep = if view.summary && !filter.is_active() {
        Keep::Totals
    } else {
        Keep::Tree
    };
    let mut progress = Progress::new(cli.progress);
    let matcher = filter.is_active().then_some(matcher);
    // With -o the scan goes to the file, and nothing to stdout.
    let mut printer = match &cli.output {
        Some(_) => None,
        None => match printer(cli, matcher)? {
            Some(printer) => Some(printer),
            None => return Ok(ExitCode::SUCCESS),
        },
    };
    let mut code = 0;
    for path in cli.paths() {
        let root = names::to_bytes(path.as_os_str()).into_owned();
        match scan(&path, &root, &settings, keep, &mut progress) {
            Ok(finished) => {
                let printed = match (&finished.kept, cli.duplicates, &cli.output) {
                    (tss_ingest::Kept::Tree(tree), _, Some(file)) => {
                        write_output(file, &path, &settings, tree)
                            .wrap_err_with(|| fill(STRINGS.cli.writing, &[("path", &file.display())]))?;
                        Ok(())
                    }
                    (tss_ingest::Kept::Tree(tree), true, None) => {
                        let cache = Arc::new(tss_duplicates::HashCache::at(hashes_file(&locations)));
                        let mut finder = tss_duplicates::Finder::start(
                            Arc::new(tss_duplicates::Disk),
                            tss_duplicates::order::readers(),
                            tss_duplicates::Reading {
                                cache: Some(Arc::clone(&cache)),
                                paranoid: settings.get(&DUPLICATES_PARANOID),
                                priority: readers_priority(&settings, Priority::Normal),
                                spinning: tss_duplicates::order::spinning(&path),
                            },
                        )
                        .wrap_err(STRINGS.cli.starting_readers)?;
                        let report = tss_duplicates::find(
                            tree,
                            DirId::ROOT,
                            settings.get(&DUPLICATES_MIN_SIZE).0,
                            settings.get(&DUPLICATES_SAME_LAYOUT),
                            &mut finder,
                        );
                        if let Err(e) = cache.save() {
                            warn!("can't save the hash cache: {e}");
                        }
                        let rank = output::Rank {
                            references: home_relative(&settings.get(&DUPLICATES_REFERENCE).0),
                            first: tss_tui::duplicates::first_of(settings.get(&DUPLICATES_ORIGINAL)),
                        };
                        // A copy that couldn't be read is said, as an
                        // unreadable folder is: its group may be missing.
                        for (path, why) in &report.failed {
                            code = code.max(1);
                            let path = names::escape(&names::to_bytes(path.as_os_str())).into_owned();
                            logging::complain(&fill(STRINGS.cli.couldnt_read, &[("path", &path), ("why", why)]));
                        }
                        printer
                            .as_mut()
                            .map_or(Ok(()), |p| p.duplicates(&root, tree, &report, &rank))
                    }
                    _ => printer.as_mut().map_or(Ok(()), |p| p.scan(&root, &finished)),
                };
                if quietly(printed)? {
                    return Ok(ExitCode::from(code));
                }
                if !finished.unreadable.is_empty() {
                    code = code.max(1);
                }
                say_unreadable(&finished.unreadable);
            }
            Err(e) => {
                error!("{}", logging::nameless(&e.to_string(), cli));
                logging::complain(&fill(STRINGS.cli.error, &[("error", &e)]));
                code = 2;
            }
        }
    }
    if let Some(printer) = printer {
        quietly(printer.end())?;
    }
    Ok(ExitCode::from(code))
}

/// Opens the interface on the one folder given.
fn interact(
    cli: &Cli,
    settings: &Settings,
    locations: &Locations,
    config: Option<std::path::PathBuf>,
) -> eyre::Result<ExitCode> {
    let paths = cli.paths();
    let [path] = paths.as_slice() else {
        eyre::bail!(STRINGS.cli.one_folder);
    };
    let root = names::to_bytes(path.as_os_str()).into_owned();
    // Taken before anything is read, so a change made while the scan runs
    // is caught up with next time.
    let cursor = tss_watch::current_cursor();
    let started_at = tss_os::time::unix_now();
    let snapshots = snapshots::Snapshots::open(cli, settings, locations, path);
    let saved = snapshots.as_ref().is_some_and(snapshots::Snapshots::kept);
    let options = interface_options(cli, settings, config, false)?;
    let changes = tss_tui::delete::Changes {
        deleter: Some(Arc::new(deleter(settings, locations, path))),
        replacer: Some(Arc::new(tss_duplicates::replace::Replacer::new(
            protect(settings, path),
            tss_delete::Journal::at(locations.cache.join(REPLACE_JOURNAL)),
        ))),
        between: None,
    };
    // Held by each search, let go when none is under way.
    let hashes = Arc::new(tss_duplicates::HashStore::at(hashes_file(locations)));
    let reading = tss_duplicates::Reading {
        cache: None,
        paranoid: settings.get(&DUPLICATES_PARANOID),
        priority: readers_priority(settings, Priority::Utility),
        spinning: tss_duplicates::order::spinning(path),
    };
    // The interface opens before anything is read: what it shows, a saved
    // scan or a fresh one, is worked out once it is on screen, everything
    // read going into the queue it reads.
    let (send, receive) = queue::bounded(QUEUE);
    let open: tss_tui::Open = {
        let (path, backend, setup) = (path.clone(), native(settings), native_setup(settings, path, &root));
        let (snapshots, no_watch) = (snapshots.clone(), cli.no_watch);
        Box::new(move |outline| opened(&path, backend, setup, snapshots, no_watch, cursor, send, outline))
    };
    let app = tss_tui::App::new(Engine::new(&root, Keep::Tree), options).opening(open, saved);
    let saves: Saves = Arc::default();
    let mut save = snapshots.map(|s| s.saver(started_at, Arc::clone(&saves)));
    let app = app.on_finished(Box::new(move |tree, settled| {
        if let Some(save) = &mut save {
            save(tree, settled);
        }
        // What the scan's short-lived buffers leave the allocator holding
        // goes back to the OS while the tree is browsed (plan, section 12.8).
        if !settled.quitting {
            let freed = tss_os::alloc::release_freed();
            info!(
                freed,
                "memory the scan freed given back to the OS, where the allocator can"
            );
        }
    }));
    let held = Arc::clone(&hashes);
    let app = app.with_changes(changes).with_finder(Box::new(move || {
        tss_duplicates::Finder::start(
            Arc::new(tss_duplicates::Disk),
            tss_duplicates::order::readers(),
            tss_duplicates::Reading {
                cache: Some(held.hold()),
                ..reading.clone()
            },
        )
    }));
    let ran = tss_tui::run(app, receive).wrap_err(STRINGS.cli.running);
    // However it ended. A snapshot cut off by exiting would be lost: the
    // one before stays.
    for save in std::mem::take(&mut *saves.lock().unwrap_or_else(std::sync::PoisonError::into_inner)) {
        let _ = save.join();
    }
    // So would the hashes a search was saving as it stopped.
    hashes.settle(Duration::from_secs(10));
    ran.map(|()| ExitCode::SUCCESS)
}

/// What the interface opens on, worked out once it is on screen: the saved
/// scan of `path`, or of a folder above it, catching up with what changed
/// since, its folders given to `outline` as soon as they are read; failing
/// that, a fresh scan with `backend`, the OS's change cursor `cursor` taken
/// before it. Each reads as `setup` says, into `send`.
#[allow(
    clippy::too_many_arguments,
    reason = "what it opens on, worked out on a thread of its own: each argument is taken there"
)]
fn opened(
    path: &Path,
    backend: Native,
    setup: ScanSetup<Native>,
    mut snapshots: Option<snapshots::Snapshots>,
    no_watch: bool,
    cursor: Option<u64>,
    send: queue::Sender,
    outline: &dyn Fn(Engine),
) -> std::io::Result<tss_tui::Opened> {
    // The snapshot, caught up with what changed since: nothing else is
    // scanned. With `--no-watch` the watch stops once caught up.
    let root = setup.root.clone();
    let outlined = |tree| outline(Engine::loaded(&root, tree));
    if let Some(r) = snapshots.as_mut().and_then(|s| s.reopen(path, &outlined)) {
        // Rescans take ids past every one the tree has.
        let next = DirId(u32::try_from(r.tree.dir_capacity()).unwrap_or(u32::MAX));
        return Ok(tss_tui::Opened {
            engine: Engine::loaded(&setup.root, r.tree),
            rescanner: Box::new(ScanRescanner::loaded(next, send, setup)),
            watch: Some(r.watch),
            origin: tss_tui::Origin::Saved {
                since: r.since,
                cursor: r.cursor,
                then_stop: no_watch,
            },
            begin: None,
        });
    }
    // Watching starts with the scan, so a change to a folder already read
    // isn't missed (plan, section 10.4).
    let watch = if no_watch {
        None
    } else {
        tss_watch::Watch::start(path)
            .inspect_err(|e| warn!("can't watch for changes: {e}"))
            .ok()
    };
    let options = setup.options.clone();
    let known = snapshots.as_ref().and_then(snapshots::Snapshots::estimate);
    let Started {
        scan,
        send,
        engine,
        threads,
        stall,
        rescanner,
        ..
    } = prepare(backend, setup, Keep::Tree, send);
    let path = path.to_owned();
    Ok(tss_tui::Opened {
        engine,
        rescanner: Box::new(rescanner),
        watch,
        origin: tss_tui::Origin::Scan { cursor },
        begin: Some(Box::new(move || {
            run_threads(&scan, threads, stall, &send).map_err(|e| std::io::Error::other(e.to_string()))?;
            find_total(&path, send, known, options);
            Ok(())
        })),
    })
}

/// The priority the duplicate finder's readers run at: `usual`, or the
/// background class with `--background` (PLAN_responsive-interface.md,
/// 6.2).
fn readers_priority(settings: &Settings, usual: Priority) -> Priority {
    if settings.get(&BACKGROUND) {
        Priority::Background
    } else {
        usual
    }
}

/// How the interface starts, as the settings and flags say.
fn interface_options(
    cli: &Cli,
    settings: &Settings,
    config: Option<std::path::PathBuf>,
    demo: bool,
) -> eyre::Result<tss_tui::Options> {
    let terminal = tss_tui::terminal::choose(
        |name| std::env::var(name).ok(),
        settings.get(&COLOR),
        settings.get(&COLOR_MODE),
        settings.get(&GLYPHS),
    );
    let show_only = match settings.get(&SHOW_ONLY) {
        ShowOnly::All => None,
        ShowOnly::Ncdu => Some(tss_tui::Tab::Ncdu),
        ShowOnly::Smart => Some(tss_tui::Tab::Smart),
        ShowOnly::Duplicates => Some(tss_tui::Tab::Duplicates),
    };
    let over_ssh = tss_tui::terminal::over_ssh(|name| std::env::var(name).ok(), settings.get(&SSH));
    info!(over_ssh, ?terminal, "the terminal");
    Ok(tss_tui::Options {
        look: tss_tui::theme::Look {
            ncdu: settings.get(&NCDU_BARS),
            scheme: settings.get(&THEME),
        },
        terminal,
        over_ssh,
        tab: match settings.get(&TAB) {
            StartTab::Ncdu => tss_tui::Tab::Ncdu,
            StartTab::Smart => tss_tui::Tab::Smart,
            StartTab::Duplicates => tss_tui::Tab::Duplicates,
        },
        list: tss_tui::ListOptions {
            sort: settings.get(&NCDU_SORT),
            reverse: settings.get(&NCDU_REVERSE),
            dirs_first: settings.get(&NCDU_FOLDERS_FIRST),
            show_count: settings.get(&NCDU_SHOW_ITEMS),
            show_mtime: settings.get(&NCDU_SHOW_MODIFIED),
            show_added: settings.get(&NCDU_SHOW_ADDED),
            hide_hidden: settings.get(&NCDU_HIDDEN) == Hidden::Hide,
        },
        mouse: settings.get(&MOUSE),
        config,
        read_only: settings.get(&READ_ONLY),
        filter: cli.filter(),
        demo,
        view_only: false,
        show_only,
        duplicates: tss_tui::duplicates::Settings {
            min_size: settings.get(&DUPLICATES_MIN_SIZE).0,
            references: home_relative(&settings.get(&DUPLICATES_REFERENCE).0),
            first: tss_tui::duplicates::first_of(settings.get(&DUPLICATES_ORIGINAL)),
            same_layout: settings.get(&DUPLICATES_SAME_LAYOUT),
        },
        // The rules look at the disk itself, which demo mode's paths aren't.
        smart: (!demo).then(|| Arc::new(tss_smart::Rules::here())),
    })
}

/// Deletes as asked each time (plan, section 8.6): to the Trash, or the
/// folder standing in for it during development, or for good; refusing
/// tss's protected paths, the scan's root and the config file's.
fn deleter(settings: &Settings, locations: &Locations, root: &Path) -> tss_delete::Deleter {
    let mode = match &locations.trash {
        Some(folder) => tss_delete::Mode::Folder(folder.clone()),
        None => tss_delete::Mode::Trash,
    };
    tss_delete::Deleter::new(
        mode,
        protect(settings, root),
        tss_delete::Journal::at(locations.cache.join(JOURNAL)),
    )
}

/// `paths`, each with `~` standing for the home folder.
fn home_relative(paths: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    let home = std::env::home_dir();
    paths
        .iter()
        .map(|p| tss_os::fs::expand_home(p, home.as_deref()))
        .collect()
}

/// The paths deleting refuses, for a scan of `root`.
fn protect(settings: &Settings, root: &Path) -> tss_delete::Protect {
    let extra = home_relative(&settings.get(&PROTECT).0);
    tss_delete::Protect::new(std::env::home_dir().as_deref(), root, &extra)
}

/// Where deletions are written down before they happen.
const JOURNAL: &str = "journal.jsonl";

/// Where replacements of duplicates are written down before they happen.
const REPLACE_JOURNAL: &str = "replace-journal.jsonl";

/// `-o`: writes `tree`, the scan of `path`, to `file`, as its extension
/// says: a snapshot (`.tss`), or an ncdu export (`.json`, or `.json.zst`
/// compressed).
fn write_output(file: &Path, path: &Path, settings: &Settings, tree: &tss_tree::Tree) -> eyre::Result<()> {
    let now = tss_os::time::unix_now();
    /// The ncdu export of `tree` into `out`, compressed if `packed`.
    fn export(tree: &tss_tree::Tree, out: &mut impl io::Write, packed: bool, now: i64) -> io::Result<()> {
        if packed {
            let mut packed = zstd::stream::write::Encoder::new(out, 3)?;
            tss_snapshot::ncdu::export(tree, &mut packed, now)?;
            packed.finish()?.flush()
        } else {
            tss_snapshot::ncdu::export(tree, out, now)
        }
    }
    match Written::of(file)? {
        Written::Snapshot => {
            let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
            let header = tss_snapshot::Header {
                tss: env!("CARGO_PKG_VERSION").into(),
                root: names::to_bytes(canonical.as_os_str()).into_owned(),
                options: result_options(settings),
                started: now,
                ended: now,
                cursor: None,
                volume_id: None,
                allocated: Some(tree.totals(DirId::ROOT).allocated),
            };
            tss_snapshot::save(file, &header, tree)?;
        }
        Written::Ncdu { packed } => {
            // A pipe or a device is written to as it is; a file whole or
            // not at all, its owner's alone, as tss's own files are.
            if std::fs::metadata(file).is_ok_and(|m| !m.is_file()) {
                let mut out = io::BufWriter::new(std::fs::File::create(file)?);
                export(tree, &mut out, packed, now)?;
                out.flush()?;
            } else {
                tss_os::fs::write_atomic(file, |out| export(tree, out, packed, now))?;
            }
            say_folded(tree);
        }
    }
    info!("the scan written");
    debug!(path = %file.display(), "the scan written");
    Ok(())
}

/// Says on stderr how many folders of `tree` an ncdu export left the
/// contents of out, folded to keep within the memory limit: it can only
/// give their sizes.
pub(crate) fn say_folded(tree: &tss_tree::Tree) {
    let count = tree
        .top_down(DirId::ROOT)
        .into_iter()
        .filter(|&d| tree.flags(d).contains(tss_tree::DirFlags::FOLDED))
        .count();
    if count > 0 {
        let said = fill(STRINGS.cli.export_folded, &[("count", &count)]);
        warn!("{said}");
        logging::complain(&fill(STRINGS.cli.error, &[("error", &said)]));
    }
}

/// What `-o` writes, told by the file's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Written {
    /// A snapshot, `.tss`.
    Snapshot,
    /// An ncdu export, `.json`, or compressed with zstd, `.json.zst`.
    Ncdu { packed: bool },
}

impl Written {
    fn of(file: &Path) -> eyre::Result<Written> {
        let name = file.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
        if name.ends_with(".tss") {
            Ok(Written::Snapshot)
        } else if name.ends_with(".json") {
            Ok(Written::Ncdu { packed: false })
        } else if name.ends_with(".json.zst") {
            Ok(Written::Ncdu { packed: true })
        } else {
            eyre::bail!(STRINGS.cli.output_kinds)
        }
    }
}

/// Refuses flags that can't go together, before anything is read: a scan
/// of a large tree shouldn't end in "can't print that".
fn check_flags(cli: &Cli, filtered: bool) -> eyre::Result<()> {
    if let Some(file) = &cli.output {
        eyre::ensure!(cli.paths().len() == 1, STRINGS.cli.output_one);
        Written::of(file)?;
        eyre::ensure!(!filtered, STRINGS.cli.output_unfiltered);
    }
    if cli.duplicates {
        eyre::ensure!(!filtered, STRINGS.cli.duplicates_unfiltered);
        eyre::ensure!(
            matches!(cli.format, Format::Text | Format::Json),
            STRINGS.cli.duplicates_formats
        );
    }
    if cli.view().summary {
        eyre::ensure!(
            !matches!(cli.format, Format::Folded | Format::NcduJson),
            STRINGS.cli.summary_whole
        );
    }
    if cli.format == Format::NcduJson {
        eyre::ensure!(cli.paths().len() == 1, STRINGS.cli.ncdu_one);
        eyre::ensure!(!filtered, STRINGS.cli.ncdu_unfiltered);
    }
    Ok(())
}

/// `-f`: opens the snapshot or export at `file` instead of scanning, in
/// the interface if `shown`, view only; else prints it as a scan.
fn open_input(
    cli: &Cli,
    settings: &Settings,
    file: &Path,
    shown: bool,
    config: Option<std::path::PathBuf>,
    matcher: tss_filter::Matcher,
) -> eyre::Result<ExitCode> {
    let (tree, opened) =
        tss_snapshot::open(file).wrap_err_with(|| fill(STRINGS.cli.opening, &[("path", &file.display())]))?;
    let kind = match &opened {
        tss_snapshot::Opened::Snapshot(_) => "a snapshot",
        tss_snapshot::Opened::Ncdu => "an ncdu export",
    };
    info!(kind, "opened a saved scan");
    debug!(path = %file.display(), ?opened, "opened a saved scan");
    let root = tree.path(DirId::ROOT);
    let engine = tss_ingest::Engine::loaded(&root, tree);
    if shown {
        let mut options = interface_options(cli, settings, config, false)?;
        options.read_only = true;
        options.view_only = true;
        // Nothing is scanned: the queue is closed from the start.
        let (_, receive) = tss_scan::queue::bounded(1);
        tss_tui::run(tss_tui::App::new(engine, options), receive).wrap_err(STRINGS.cli.running)?;
        return Ok(ExitCode::SUCCESS);
    }
    let finished = engine.finish().map_err(|e| eyre::eyre!("{e}"))?;
    let matcher = cli.filter().is_active().then_some(matcher);
    let Some(mut printer) = printer(cli, matcher)? else {
        return Ok(ExitCode::SUCCESS);
    };
    if !quietly(printer.scan(&root, &finished))? {
        quietly(printer.end())?;
    }
    say_unreadable(&finished.unreadable);
    Ok(ExitCode::from(u8::from(!finished.unreadable.is_empty())))
}

/// What prints the results on stdout; none if their reader has gone.
fn printer(cli: &Cli, matcher: Option<tss_filter::Matcher>) -> eyre::Result<Option<Printer<io::StdoutLock<'static>>>> {
    match Printer::new(io::stdout().lock(), cli.format, cli.view(), matcher) {
        Ok(printer) => Ok(Some(printer)),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(None),
        Err(e) => Err(e).wrap_err(STRINGS.cli.writing_results),
    }
}

/// Says on stderr, as `du` does, each folder that couldn't be read.
fn say_unreadable(unreadable: &[tss_ingest::Unreadable]) {
    for u in unreadable {
        let said = fill(
            STRINGS.cli.unreadable,
            &[
                ("doing", &u.operation.doing()),
                ("path", &names::escape(&u.path)),
                ("why", &error_text(u.error)),
            ],
        );
        logging::complain(&said);
    }
}

/// A hash of the settings that change what a scan finds, which a snapshot
/// must have been made with to stand in for a scan now. The memory limit
/// is among them: a tree folded under one has folders it hasn't kept.
fn result_options(settings: &Settings) -> u64 {
    let said = format!(
        "x={} L={} kernfs={} firmlinks={} exclusive={} limit={:?}",
        settings.get(&ONE_FILE_SYSTEM),
        settings.get(&FOLLOW_SYMLINKS),
        settings.get(&SCAN_EXCLUDE_KERNFS),
        settings.get(&SCAN_EXCLUDE_FIRMLINKS),
        settings.get(&EXCLUSIVE_SIZE),
        settings.get(&MEMORY_LIMIT).0,
    );
    tss_os::fs::fnv1a64(said.as_bytes())
}

/// Snapshots being saved, for tss to wait for before it exits.
type Saves = Arc<std::sync::Mutex<Vec<std::thread::JoinHandle<()>>>>;

/// Where the hashes the duplicates search remembers between runs are kept
/// (plan, section 9.4).
fn hashes_file(locations: &Locations) -> PathBuf {
    locations.cache.join("hashes.bin")
}

/// `--recover`: finishes or reports what a crash interrupted.
fn recover(cli: &Cli, settings: &Settings, locations: &Locations) -> eyre::Result<ExitCode> {
    let root = cli.paths().into_iter().next().unwrap_or_else(|| ".".into());
    let found = tss_delete::recover(&locations.cache.join(JOURNAL), &protect(settings, &root))
        .wrap_err(STRINGS.cli.reading_journal)?;
    // What was finished of the deletions is said even if the replacements
    // can't be recovered.
    let replacing = tss_duplicates::replace::recover(&locations.cache.join(REPLACE_JOURNAL))
        .wrap_err(STRINGS.cli.reading_replace_journal);
    let replaced = replacing.as_deref().unwrap_or_default();
    // Paths made safe to print: a name can hold what a terminal obeys.
    let shown = |p: &Path| names::escape(&names::to_bytes(p.as_os_str())).into_owned();
    let mut lines = Vec::new();
    if found.is_empty() && replaced.is_empty() {
        lines.push(STRINGS.cli.nothing_interrupted.to_owned());
    }
    let mut code = 0;
    for r in replaced {
        use tss_duplicates::replace::Ended;
        let path = shown(&r.copy);
        lines.push(match &r.ended {
            Ended::Undone => fill(STRINGS.cli.replace_undone, &[("path", &path)]),
            Ended::Done => fill(STRINGS.cli.replace_done, &[("path", &path)]),
            Ended::Kept(kept) => {
                code = 1;
                fill(STRINGS.cli.replace_kept, &[("path", &path), ("kept", &shown(kept))])
            }
            Ended::Failed(why) => {
                code = 1;
                fill(STRINGS.cli.left, &[("path", &path), ("why", why)])
            }
        });
    }
    for r in &found {
        let path = shown(&r.target.path);
        lines.push(match &r.result {
            Ok(()) => fill(STRINGS.cli.delete_finished, &[("path", &path)]),
            Err(tss_delete::Refused::Gone) => fill(STRINGS.cli.delete_gone, &[("path", &path)]),
            Err(why) => {
                code = 1;
                fill(STRINGS.cli.left, &[("path", &path), ("why", why)])
            }
        });
    }
    let mut out = io::stdout().lock();
    quietly(lines.iter().try_for_each(|l| writeln!(out, "{l}")))?;
    replacing?;
    Ok(ExitCode::from(code))
}

/// Treats stdout closing early, as when the output goes to `head`, as the
/// reader having seen enough: true if it did.
fn quietly(written: io::Result<()>) -> eyre::Result<bool> {
    match written {
        Ok(()) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(true),
        Err(e) => Err(e).wrap_err(STRINGS.cli.writing_results),
    }
}

/// Finds a total for the scan of `path` on a thread of its own, and sends
/// it as a message (plan, section 4.7): the volume's used space if `path`
/// is the top of a volume; else the last snapshot's total, `known`, if
/// there is one; else an estimate, read as the scan reads, with `options`.
/// Without one, progress shows no percentage, so failing to find one is
/// only logged.
#[allow(
    clippy::default_constructed_unit_structs,
    reason = "the native backends keep state, but the portable one, native elsewhere, is a unit struct"
)]
fn find_total(path: &Path, send: queue::Sender, known: Option<u64>, options: ScanOptions) {
    let path = path.to_owned();
    let found = std::thread::Builder::new().name("tss-total".into()).spawn(move || {
        // The walk reads the disk as the scan does, so it yields as the
        // scan's workers do.
        if options.background {
            tss_os::priority::background_this_thread();
        }
        let total = tss_scan::volume(&path)
            .map(Total::Volume)
            .or(known.map(|bytes| Total::Estimate { bytes, error: 0 }))
            .or_else(|| tss_scan::estimate(&Native::default(), &path, &options, ESTIMATE_FOR, 1));
        if let Some(total) = total {
            // The scan may be over already, with nobody left to tell.
            let _ = send.send(Message::Total { total });
        }
    });
    if let Err(e) = found {
        warn!("can't start the thread that finds a total: {e}");
    }
}

/// A scan of one folder, under way.
struct Started<B: Backend> {
    scan: Arc<Scan<B>>,
    /// Into the scan's queue, for a total found beside it.
    send: queue::Sender,
    engine: Engine,
    threads: usize,
    /// How long a call may take before the scan says it is stuck.
    stall: Duration,
    start: Instant,
    /// Scans folders again for the interface, into the same queue.
    rescanner: ScanRescanner<B>,
}

/// Starts scanning `path` on the disk, whose name as tss keeps it is
/// `root`, into the queue `send` goes into.
fn start_native(
    path: &Path,
    root: &[u8],
    settings: &Settings,
    keep: Keep,
    send: queue::Sender,
) -> Result<Started<Native>, ScanError> {
    start(native(settings), native_setup(settings, path, root), keep, send)
}

/// The native backend, as the settings say.
#[allow(
    clippy::default_constructed_unit_structs,
    reason = "the native backends keep state, but the portable one, native elsewhere, is a unit struct"
)]
fn native(settings: &Settings) -> Native {
    Native::default().exclusive_size(settings.get(&EXCLUSIVE_SIZE))
}

/// What each rescan reads with: the native backend, as the settings say.
#[allow(
    clippy::default_constructed_unit_structs,
    reason = "the native backends keep state, but the portable one, native elsewhere, is a unit struct"
)]
fn native_backends(settings: &Settings, top: &Path) -> Backends<Native> {
    let exclusive = settings.get(&EXCLUSIVE_SIZE);
    // A folder of the data volume scanned again below a scan of `/` marks
    // the firmlinks' targets in it, as that scan did: found once, for every
    // folder read again.
    #[cfg(target_os = "macos")]
    {
        let ready = Native::default().exclusive_size(exclusive).below(top);
        Arc::new(move |_: &Path| Ok(ready.clone()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = top;
        Arc::new(move |_: &Path| Ok(Native::default().exclusive_size(exclusive)))
    }
}

/// The threads a scan reads with.
fn threads(settings: &Settings) -> usize {
    match settings.get(&THREADS) {
        Threads::Auto => tss_scan::default_threads(),
        Threads::Count(n) => n.get(),
    }
}

/// What every scan of the tree reads with, as the settings say.
fn scan_options(settings: &Settings) -> ScanOptions {
    ScanOptions {
        one_file_system: settings.get(&ONE_FILE_SYSTEM),
        follow_symlinks: settings.get(&FOLLOW_SYMLINKS),
        background: settings.get(&BACKGROUND),
        exclude_kernfs: settings.get(&SCAN_EXCLUDE_KERNFS),
        exclude_firmlinks: settings.get(&SCAN_EXCLUDE_FIRMLINKS),
        // A scan of the folder stays on its own; rescans are told the
        // folder's ([`ScanRescanner`]).
        stay_on: None,
    }
}

/// What every scan of `path` on the disk, whose name as tss keeps it is
/// `root`, reads with, as the settings say.
fn native_setup(settings: &Settings, path: &Path, root: &[u8]) -> ScanSetup<Native> {
    scan_setup(settings, native_backends(settings, path), threads(settings), path, root)
}

/// What every scan of `path`, whose name as tss keeps it is `root`, reads
/// with, as the settings say: rescans with what `backends` gives.
fn scan_setup<B>(settings: &Settings, backends: Backends<B>, threads: usize, path: &Path, root: &[u8]) -> ScanSetup<B> {
    ScanSetup {
        options: scan_options(settings),
        threads,
        stall: settings.get(&STALL_TIMEOUT),
        backends,
        path: path.to_owned(),
        root: root.to_owned(),
        limit: settings.get(&MEMORY_LIMIT).0,
    }
}

/// Starts scanning with `backend` as `setup` says, into the queue `send`
/// goes into; rescans read as it says too.
fn start<B>(backend: B, setup: ScanSetup<B>, keep: Keep, send: queue::Sender) -> Result<Started<B>, ScanError>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    let mut started = prepare(backend, setup, keep, send);
    started.start = Instant::now();
    run_threads(&started.scan, started.threads, started.stall, &started.send)?;
    Ok(started)
}

/// A scan with `backend` as `setup` says, into the queue `send` goes into,
/// set up but not yet reading: [`run_threads`] starts it.
fn prepare<B>(backend: B, setup: ScanSetup<B>, keep: Keep, send: queue::Sender) -> Started<B>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    let scan = Arc::new(Scan::new(backend, setup.path.clone(), setup.options.clone()));
    let (threads, stall) = (setup.threads, setup.stall);
    let mut engine = Engine::new(&setup.root, keep).with_limit(setup.limit);
    engine.give_batches_back(scan.batches());
    let rescanner = ScanRescanner::after(&scan, send.clone(), setup);
    Started {
        scan,
        send,
        engine,
        threads,
        stall,
        start: Instant::now(),
        rescanner,
    }
}

/// Starts `scan` reading on `threads` threads, into `send`.
fn run_threads<B>(scan: &Arc<Scan<B>>, threads: usize, stall: Duration, send: &queue::Sender) -> Result<(), ScanError>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    tss_scan::start(Arc::clone(scan), threads, stall, send.clone()).map_err(|e| {
        error!("can't start the scan's threads: {e}");
        ScanError::Stopped
    })
}

/// Scans `path`, whose name as tss keeps it is `root`, to the end.
fn scan(
    path: &Path,
    root: &[u8],
    settings: &Settings,
    keep: Keep,
    progress: &mut Progress,
) -> Result<Finished, ScanError> {
    // Without the interface nothing is scanned again, so the queue ends
    // with the scan.
    let (send, receive) = queue::bounded(QUEUE);
    let Started {
        scan,
        send,
        mut engine,
        threads,
        start,
        ..
    } = start_native(path, root, settings, keep, send)?;
    // The estimate reads the tree too, so it runs only for progress that
    // someone sees. The queue ends once every sender is gone.
    if progress.is_shown() {
        find_total(path, send, None, scan_options(settings));
    } else {
        drop(send);
    }
    engine.run(&receive, PROGRESS_EVERY, |e| progress.show(e, start.elapsed()));
    progress.clear();
    let elapsed = start.elapsed();
    let p = engine.progress();
    debug!(path = %names::escape(root), "scanned");
    info!(
        entries = p.entries,
        folders = scan.dirs(),
        unreadable = p.unreadable,
        threads,
        seconds = elapsed.as_secs_f64(),
        per_second = (p.entries as f64 / elapsed.as_secs_f64().max(1e-9)) as u64,
        tree_bytes = engine.tree().map_or(0, tss_tree::Tree::memory),
        peak_handles = scan.peak_handles(),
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
