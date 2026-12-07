//! `tss`: scans folders and shows what uses the space.
//!
//! In a terminal it opens the interface on the folder; with `-n`, `-s`,
//! `-d` or `-t`, or when its output isn't a terminal, it prints the
//! results instead. Exit codes follow `du`: 0 when everything was read, 1
//! when some folders couldn't be, 2 for errors such as an unreadable root.

mod cli;
mod demo;
mod logging;
mod output;
mod progress;
mod snapshots;

use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::ArgMatches;
use eyre::WrapErr;
use tracing::{error, info, warn};
use tss_config::settings::{
    BACKGROUND, COLOR, COLOR_MODE, DELETE, DUPLICATES_MIN_SIZE, DUPLICATES_ORIGINAL, DUPLICATES_PARANOID,
    DUPLICATES_REFERENCE, DUPLICATES_SAME_LAYOUT, EXCLUSIVE_SIZE, FOLLOW_SYMLINKS, FPS, GLYPHS, MEMORY_LIMIT, MODE,
    MOUSE, NCDU_BARS, NCDU_FOLDERS_FIRST, NCDU_HIDDEN, NCDU_REVERSE, NCDU_SHOW_ITEMS, NCDU_SHOW_MODIFIED, NCDU_SORT,
    ONE_FILE_SYSTEM, PROTECT, READ_ONLY, SCAN_EXCLUDE_FIRMLINKS, SCAN_EXCLUDE_KERNFS, SHOW_ONLY, STALL_TIMEOUT, TAB,
    THREADS, TREE_COLORS, TREE_DETAIL, TREE_LAYOUT,
};
use tss_config::{ConfigFile, Delete, Fps, Hidden, Locations, Settings, ShowOnly, StartTab, Threads};
use tss_engine::{Engine, Finished, Keep, ScanError};
use tss_scan::{Backend, DirId, DirIds, Message, Native, Scan, ScanOptions, Total, error_text, names, queue};

use cli::{Cli, Format};
use output::Printer;
use progress::Progress;

/// Entries the scan may queue ahead of the engine, at about 84 bytes each:
/// about 1.3 MB (plan, section 3.1). The engine takes everything waiting at
/// once, so a longer queue measured no faster.
const QUEUE: usize = 16_384;

/// Large blocks straight from the OS, so the tree's memory goes back to it
/// when freed (`tss_sys::alloc`).
#[global_allocator]
static ALLOCATOR: tss_sys::alloc::Pages = tss_sys::alloc::Pages;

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
    let open_files = tss_scan::raise_open_file_limit();
    info!(?open_files, "the open-file limit, after raising it");

    let file = match (cli.no_config, &cli.config) {
        (true, _) => None,
        (false, Some(path)) => {
            Some(ConfigFile::read(path)?.ok_or_else(|| eyre::eyre!("there's no config file at {}", path.display()))?)
        }
        (false, None) => ConfigFile::read(&locations.config)?,
    };
    let (mut settings, warnings) = Settings::resolve(matches, file.as_ref());
    // `--tab` names the tab to start on; a `show-only` from the config file,
    // which would hide it, gives way. Both on the command line conflict.
    if Settings::given(matches, &TAB) && !Settings::given(matches, &SHOW_ONLY) {
        settings.set(&SHOW_ONLY, ShowOnly::All);
    }
    for w in &warnings {
        warn!("{w}");
        eprintln!("tss: {w}");
    }

    if cli.recover {
        eyre::ensure!(
            !settings.get(&READ_ONLY),
            "--recover finishes deletions a crash interrupted, which --read-only forbids"
        );
        return recover(cli, &settings, &locations);
    }
    // A pattern that doesn't compile is refused before anything is read.
    let filter = cli.filter();
    let matcher = filter.compile(tss_sys::time::unix_now())?;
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
    if cli.demo {
        eyre::ensure!(
            shown,
            "demo mode shows the interface, so it needs a terminal and no -n, -s, -d, -t or --format"
        );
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
                    (tss_engine::Kept::Tree(tree), _, Some(file)) => {
                        write_output(file, &path, &settings, tree)
                            .wrap_err_with(|| format!("writing {}", file.display()))?;
                        Ok(())
                    }
                    (tss_engine::Kept::Tree(tree), true, None) => {
                        let cache = Arc::new(hash_cache(&locations));
                        let finder = tss_duplicates::Finder::start(
                            Arc::new(tss_duplicates::Disk),
                            tss_duplicates::order::readers(),
                            tss_duplicates::Reading {
                                cache: Some(Arc::clone(&cache)),
                                paranoid: settings.get(&DUPLICATES_PARANOID),
                                spinning: tss_duplicates::order::spinning(&path),
                            },
                        )
                        .wrap_err("starting the threads that read files")?;
                        let report = tss_duplicates::find(
                            tree,
                            DirId::ROOT,
                            settings.get(&DUPLICATES_MIN_SIZE).0,
                            settings.get(&DUPLICATES_SAME_LAYOUT),
                            &finder,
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
                            eprintln!(
                                "! couldn't read {}: {why}",
                                names::escape(&names::to_bytes(path.as_os_str()))
                            );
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
                error!("{e}");
                eprintln!("tss: {e}");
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
        eyre::bail!("the interface shows one folder at a time; give one, or print several with -n");
    };
    let root = names::to_bytes(path.as_os_str()).into_owned();
    // Taken before anything is read, so a change made while the scan runs
    // is caught up with next time.
    let cursor = tss_watch::current_cursor();
    let started_at = tss_sys::time::unix_now();
    let mut snapshots = snapshots::Snapshots::open(cli, settings, locations, path);
    let reopened = snapshots.as_mut().and_then(|s| s.reopen(path));
    let options = interface_options(cli, settings, config, false)?;
    let changes = tss_tui::delete::Changes {
        deleter: Some(Arc::new(deleter(settings, locations, path))),
        replacer: Some(Arc::new(tss_duplicates::replace::Replacer::new(
            protect(settings, path),
            tss_delete::Journal::at(locations.cache.join(REPLACE_JOURNAL)),
        ))),
        permanent: settings.get(&DELETE) == Delete::Permanent,
    };
    let hashes = Arc::new(hash_cache(locations));
    let reading = tss_duplicates::Reading {
        cache: Some(Arc::clone(&hashes)),
        paranoid: settings.get(&DUPLICATES_PARANOID),
        spinning: tss_duplicates::order::spinning(path),
    };
    let (app, rescanner, receive) = match reopened {
        // The snapshot, caught up with what changed since: nothing else is
        // scanned. With `--no-watch` the watch stops once caught up.
        Some(r) => {
            let (rescanner, receive) = rescans_of_loaded(&r.tree, path, &root, settings);
            let app = tss_tui::App::new(Engine::loaded(&root, r.tree), options)
                .with_watch(r.watch)
                .catching_up(r.since, r.cursor, cli.no_watch);
            (app, rescanner, receive)
        }
        None => {
            // Watching starts with the scan, so a change to a folder already
            // read isn't missed (plan, section 10.4).
            let watch = if cli.no_watch {
                None
            } else {
                tss_watch::Watch::start(path)
                    .inspect_err(|e| warn!("can't watch for changes: {e}"))
                    .ok()
            };
            let started = start_native(path, &root, settings, Keep::Tree).map_err(|e| eyre::eyre!("{e}"))?;
            let known = snapshots.as_ref().and_then(snapshots::Snapshots::estimate);
            find_total(path, started.send.clone(), known, scan_options(settings));
            let app = tss_tui::App::new(started.engine, options).with_cursor(cursor);
            let app = match watch {
                Some(watch) => app.with_watch(watch),
                None => app,
            };
            (app, started.rescanner, started.receive)
        }
    };
    let saves: Saves = Arc::default();
    let mut save = snapshots.map(|s| s.saver(started_at, Arc::clone(&saves)));
    let app = app.on_finished(Box::new(move |tree, settled| {
        if let Some(save) = &mut save {
            save(tree, settled);
        }
        // What the scan's short-lived buffers leave the allocator holding
        // goes back to the OS while the tree is browsed (plan, section 12.8).
        if !settled.quitting {
            let freed = tss_sys::alloc::release_freed();
            info!(
                freed,
                "memory the scan freed given back to the OS, where the allocator can"
            );
        }
    }));
    let app = app
        .with_rescanner(Box::new(rescanner))
        .with_changes(changes)
        .with_finder(Box::new(move || {
            tss_duplicates::Finder::start(
                Arc::new(tss_duplicates::Disk),
                tss_duplicates::order::readers(),
                reading.clone(),
            )
        }));
    tss_tui::run(app, receive).wrap_err("running the interface")?;
    // A snapshot cut off by exiting would be lost: the one before stays.
    for save in std::mem::take(&mut *saves.lock().unwrap_or_else(std::sync::PoisonError::into_inner)) {
        let _ = save.join();
    }
    save_hashes(&hashes);
    Ok(ExitCode::SUCCESS)
}

/// Waits, a while at most, for the Duplicates tab's readers to finish
/// saving the hashes they found, each on a thread of its own as they stop,
/// then saves whatever is left: exiting part way through would lose them.
fn save_hashes(hashes: &Arc<tss_duplicates::HashCache>) {
    let until = Instant::now() + Duration::from_secs(10);
    while Arc::strong_count(hashes) > 1 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Err(e) = hashes.save() {
        warn!("can't save the hash cache: {e}");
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
    info!(?terminal, "the terminal");
    let show_only = match settings.get(&SHOW_ONLY) {
        ShowOnly::All => None,
        ShowOnly::Tree => Some(tss_tui::Tab::Tree),
        ShowOnly::Ncdu => Some(tss_tui::Tab::Ncdu),
        ShowOnly::Duplicates => Some(tss_tui::Tab::Duplicates),
    };
    // The Tree needs colour (plan, section 11.1).
    if show_only == Some(tss_tui::Tab::Tree) && !terminal.in_mode(settings.get(&MODE)).tree() {
        eyre::bail!("the Tree needs colour, so it can't be the only tab with --mode simple or in this terminal");
    }
    // Over ssh a frame can be hundreds of kilobytes (section 6.2).
    let ssh = std::env::var_os("SSH_CONNECTION").is_some();
    let fps = settings
        .get(&FPS)
        .get()
        .min(if ssh { Fps::SSH.get() } else { u16::MAX });
    Ok(tss_tui::Options {
        look: tss_tui::theme::Look {
            mode: settings.get(&MODE),
            tree: settings.get(&TREE_COLORS),
            ncdu: settings.get(&NCDU_BARS),
        },
        terminal,
        map: tss_tui::treemap::MapSettings {
            algorithm: tss_tui::options::algorithm_of(settings.get(&TREE_LAYOUT)),
            detail: u16::from(settings.get(&TREE_DETAIL).levels()),
            aspect: tss_tui::terminal::aspect(),
            ..tss_tui::treemap::MapSettings::default()
        },
        tab: match settings.get(&TAB) {
            StartTab::Tree => tss_tui::Tab::Tree,
            StartTab::Ncdu => tss_tui::Tab::Ncdu,
            StartTab::Duplicates => tss_tui::Tab::Duplicates,
        },
        list: tss_tui::ListOptions {
            sort: settings.get(&NCDU_SORT),
            reverse: settings.get(&NCDU_REVERSE),
            dirs_first: settings.get(&NCDU_FOLDERS_FIRST),
            show_count: settings.get(&NCDU_SHOW_ITEMS),
            show_mtime: settings.get(&NCDU_SHOW_MODIFIED),
            hide_hidden: settings.get(&NCDU_HIDDEN) == Hidden::Hide,
        },
        mouse: settings.get(&MOUSE),
        config,
        read_only: settings.get(&READ_ONLY),
        filter: cli.filter(),
        demo,
        view_only: false,
        show_only,
        fps,
        duplicates: tss_tui::duplicates::Settings {
            min_size: settings.get(&DUPLICATES_MIN_SIZE).0,
            references: home_relative(&settings.get(&DUPLICATES_REFERENCE).0),
            first: tss_tui::duplicates::first_of(settings.get(&DUPLICATES_ORIGINAL)),
            same_layout: settings.get(&DUPLICATES_SAME_LAYOUT),
        },
    })
}

/// Deletes as the settings say (plan, section 8.6): to the Trash, or the
/// folder standing in for it during development, or for good; refusing
/// tss's protected paths, the scan's root and the config file's.
fn deleter(settings: &Settings, locations: &Locations, root: &Path) -> tss_delete::Deleter {
    let mode = match (settings.get(&DELETE), &locations.trash) {
        (Delete::Permanent, _) => tss_delete::Mode::Permanent,
        (Delete::Trash, Some(folder)) => tss_delete::Mode::Folder(folder.clone()),
        (Delete::Trash, None) => tss_delete::Mode::Trash,
    };
    tss_delete::Deleter::new(mode, protect(settings, root), journal(locations))
}

/// `paths`, each with `~` standing for the home folder.
fn home_relative(paths: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    let home = std::env::home_dir();
    paths
        .iter()
        .map(|p| tss_sys::fs::expand_home(p, home.as_deref()))
        .collect()
}

/// The paths deleting refuses, for a scan of `root`.
fn protect(settings: &Settings, root: &Path) -> tss_delete::Protect {
    let extra = home_relative(&settings.get(&PROTECT).0);
    tss_delete::Protect::new(std::env::home_dir().as_deref(), root, &extra)
}

/// Where deletions are written down before they happen.
fn journal(locations: &Locations) -> tss_delete::Journal {
    tss_delete::Journal::at(locations.cache.join("journal.jsonl"))
}

/// Where replacements of duplicates are written down before they happen.
const REPLACE_JOURNAL: &str = "replace-journal.jsonl";

/// `-o`: writes `tree`, the scan of `path`, to `file`, as its extension
/// says: a snapshot (`.tss`), or an ncdu export (`.json`, or `.json.zst`
/// compressed).
fn write_output(file: &Path, path: &Path, settings: &Settings, tree: &tss_tree::Tree) -> eyre::Result<()> {
    let now = tss_sys::time::unix_now();
    /// The ncdu export of `tree` into `out`, compressed if `packed`.
    fn export(tree: &tss_tree::Tree, out: &mut impl io::Write, packed: bool, now: i64) -> io::Result<()> {
        if packed {
            let mut packed = zstd::stream::write::Encoder::new(out, 3)?;
            tss_store::ncdu::export(tree, &mut packed, now)?;
            packed.finish()?.flush()
        } else {
            tss_store::ncdu::export(tree, out, now)
        }
    }
    match Written::of(file)? {
        Written::Snapshot => {
            let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
            let header = tss_store::Header {
                tss: env!("CARGO_PKG_VERSION").into(),
                root: names::to_bytes(canonical.as_os_str()).into_owned(),
                options: result_options(settings),
                started: now,
                ended: now,
                cursor: None,
                volume_id: None,
                allocated: Some(tree.totals(DirId::ROOT).allocated),
            };
            tss_store::save(file, &header, tree)?;
        }
        Written::Ncdu { packed } => {
            // A pipe or a device is written to as it is; a file whole or
            // not at all, its owner's alone, as tss's own files are.
            if std::fs::metadata(file).is_ok_and(|m| !m.is_file()) {
                let mut out = io::BufWriter::new(std::fs::File::create(file)?);
                export(tree, &mut out, packed, now)?;
                out.flush()?;
            } else {
                tss_sys::fs::write_atomic(file, |out| export(tree, out, packed, now))?;
            }
        }
    }
    info!(path = %file.display(), "the scan written");
    Ok(())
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
            eyre::bail!("-o writes a snapshot (.tss) or an ncdu export (.json or .json.zst)")
        }
    }
}

/// Refuses flags that can't go together, before anything is read: a scan
/// of a large tree shouldn't end in "can't print that".
fn check_flags(cli: &Cli, filtered: bool) -> eyre::Result<()> {
    if let Some(file) = &cli.output {
        eyre::ensure!(cli.paths().len() == 1, "-o writes one folder's scan: give one PATH");
        Written::of(file)?;
    }
    if cli.duplicates {
        eyre::ensure!(
            matches!(cli.format, Format::Text | Format::Json),
            "--duplicates prints text or json"
        );
    }
    if cli.view().summary {
        eyre::ensure!(
            !matches!(cli.format, Format::Folded | Format::NcduJson),
            "-s prints totals, and folded stacks and ncdu exports need the whole tree: leave out -s"
        );
    }
    if cli.format == Format::NcduJson {
        eyre::ensure!(cli.paths().len() == 1, "an ncdu export holds one folder: give one PATH");
        eyre::ensure!(!filtered, "an ncdu export holds everything, so it can't be filtered");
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
    let (tree, opened) = tss_store::open(file).wrap_err_with(|| format!("opening {}", file.display()))?;
    info!(path = %file.display(), ?opened, "opened a saved scan");
    let root = tree.path(DirId::ROOT);
    let engine = tss_engine::Engine::loaded(&root, tree);
    if shown {
        let mut options = interface_options(cli, settings, config, false)?;
        options.read_only = true;
        options.view_only = true;
        // Nothing is scanned: the queue is closed from the start.
        let (_, receive) = tss_scan::queue::bounded(1);
        tss_tui::run(tss_tui::App::new(engine, options), receive).wrap_err("running the interface")?;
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
        Err(e) => Err(e).wrap_err("writing the results"),
    }
}

/// Says on stderr, as `du` does, each folder that couldn't be read.
fn say_unreadable(unreadable: &[tss_engine::Unreadable]) {
    for u in unreadable {
        eprintln!(
            "! {} {}: {}",
            u.operation.doing(),
            names::escape(&u.path),
            error_text(u.error)
        );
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
    tss_sys::fs::fnv1a64(said.as_bytes())
}

/// Snapshots being saved, for tss to wait for before it exits.
type Saves = Arc<std::sync::Mutex<Vec<std::thread::JoinHandle<()>>>>;

/// The hashes the Duplicates tab remembers between runs (plan, section 9.4).
fn hash_cache(locations: &Locations) -> tss_duplicates::HashCache {
    tss_duplicates::HashCache::at(locations.cache.join("hashes.bin"))
}

/// `--recover`: finishes or reports what a crash interrupted.
fn recover(cli: &Cli, settings: &Settings, locations: &Locations) -> eyre::Result<ExitCode> {
    let root = cli.paths().into_iter().next().unwrap_or_else(|| ".".into());
    let found = tss_delete::recover(&locations.cache.join("journal.jsonl"), &protect(settings, &root))
        .wrap_err("reading the journal of deletions")?;
    let replaced = tss_duplicates::replace::recover(&locations.cache.join(REPLACE_JOURNAL))
        .wrap_err("reading the journal of replaced duplicates")?;
    // Paths made safe to print: a name can hold what a terminal obeys.
    let shown = |p: &Path| names::escape(&names::to_bytes(p.as_os_str())).into_owned();
    let mut lines = Vec::new();
    if found.is_empty() && replaced.is_empty() {
        lines.push("Nothing was interrupted.".to_owned());
    }
    for r in &replaced {
        let path = shown(&r.copy);
        lines.push(if r.removed {
            format!("left {path} as it was, and removed the unfinished replacement beside it")
        } else {
            format!("{path} was replaced, or left as it was")
        });
    }
    let mut code = 0;
    for r in &found {
        let path = shown(&r.target.path);
        lines.push(match &r.result {
            Ok(()) => format!("finished deleting {path}"),
            Err(tss_delete::Refused::Gone) => format!("{path} was deleted already"),
            Err(why) => {
                code = 1;
                format!("left {path}: {why}")
            }
        });
    }
    let mut out = io::stdout().lock();
    quietly(lines.iter().try_for_each(|l| writeln!(out, "{l}")))?;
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

/// The backend a rescan of a path reads with.
type Backends<B> = Box<dyn Fn(&Path) -> io::Result<B>>;

/// A scan of one folder, under way.
struct Started<B: Backend> {
    scan: Arc<Scan<B>>,
    /// Into the scan's queue, for a total found beside it.
    send: queue::Sender,
    receive: queue::Receiver,
    engine: Engine,
    threads: usize,
    start: Instant,
    /// Scans folders again for the interface, into the same queue.
    rescanner: Rescanner<B>,
}

/// Starts scans of folders again for the interface (plan, section 8.7):
/// with the first scan's settings, its ids, and into its queue.
struct Rescanner<B: Backend> {
    /// The ids of the scan rescans belong to: a fresh scan of everything's
    /// once one has started.
    ids: std::sync::Mutex<Arc<DirIds>>,
    send: queue::Sender,
    options: ScanOptions,
    threads: usize,
    stall: Duration,
    backends: Backends<B>,
    /// The first scan and every rescan still running, for the user's focus.
    scans: std::sync::Mutex<Vec<Arc<Scan<B>>>>,
    /// The scanned folder, and its name as tss keeps it.
    path: std::path::PathBuf,
    root: Vec<u8>,
    limit: Option<u64>,
}

impl<B: Backend> Rescanner<B> {
    fn ids(&self) -> Arc<DirIds> {
        Arc::clone(&self.ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    /// Keeps `scan` for the user's focus, with whichever others still run.
    fn keep(&self, scan: Arc<Scan<B>>) {
        let mut scans = self.scans.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        scans.retain(|s| !s.is_done());
        scans.push(scan);
    }
}

impl<B> tss_tui::Rescanner for Rescanner<B>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    fn fresh(&self) -> DirId {
        self.ids().next()
    }

    fn start(&self, path: std::path::PathBuf, root: DirId) -> io::Result<()> {
        let backend = (self.backends)(&path)?;
        let scan = Arc::new(Scan::under(backend, path, self.options.clone(), self.ids(), root));
        tss_scan::start(Arc::clone(&scan), self.threads, self.stall, self.send.clone())?;
        self.keep(scan);
        Ok(())
    }

    fn focus(&self, dirs: &[DirId]) {
        let mut scans = self.scans.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        scans.retain(|s| !s.is_done());
        for s in scans.iter() {
            s.focus(dirs);
        }
    }

    fn list(&self, path: &Path) -> io::Result<(tss_scan::RawEntry, tss_scan::EntryBatch)> {
        tss_scan::listing(&(self.backends)(path)?, path)
    }

    fn everything(&self, estimate: Option<u64>) -> io::Result<Engine> {
        let backend = (self.backends)(&self.path)?;
        let scan = Arc::new(Scan::new(backend, self.path.clone(), self.options.clone()));
        tss_scan::start(Arc::clone(&scan), self.threads, self.stall, self.send.clone())?;
        *self.ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = scan.ids();
        if let Some(bytes) = estimate {
            // Its messages go to the fresh engine, this first among them.
            let _ = self.send.send(Message::Total {
                total: Total::Estimate { bytes, error: 0 },
            });
        }
        let mut engine = Engine::new(&self.root, Keep::Tree).with_limit(self.limit);
        engine.give_batches_back(scan.batches());
        self.keep(scan);
        Ok(engine)
    }
}

/// Starts scanning `path` on the disk, whose name as tss keeps it is
/// `root`.
fn start_native(path: &Path, root: &[u8], settings: &Settings, keep: Keep) -> Result<Started<Native>, ScanError> {
    start(
        native(settings),
        native_backends(settings),
        path,
        root,
        settings,
        keep,
        threads(path, settings),
    )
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
fn native_backends(settings: &Settings) -> Backends<Native> {
    let exclusive = settings.get(&EXCLUSIVE_SIZE);
    Box::new(move |_| Ok(Native::default().exclusive_size(exclusive)))
}

/// The threads a scan of `path` reads with.
fn threads(path: &Path, settings: &Settings) -> usize {
    match settings.get(&THREADS) {
        Threads::Auto => tss_scan::default_threads(path),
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
    }
}

/// Rescans for a tree read back from a snapshot, with nothing scanned:
/// ids past every one the tree has, and a queue of their own.
fn rescans_of_loaded(
    tree: &tss_tree::Tree,
    path: &Path,
    root: &[u8],
    settings: &Settings,
) -> (Rescanner<Native>, queue::Receiver) {
    let (send, receive) = queue::bounded(QUEUE);
    let next = DirId(u32::try_from(tree.dir_capacity()).unwrap_or(u32::MAX));
    let rescanner = Rescanner {
        ids: std::sync::Mutex::new(Arc::new(DirIds::starting_at(next))),
        send,
        options: scan_options(settings),
        threads: threads(path, settings),
        stall: settings.get(&STALL_TIMEOUT),
        backends: native_backends(settings),
        scans: std::sync::Mutex::default(),
        path: path.to_owned(),
        root: root.to_owned(),
        limit: settings.get(&MEMORY_LIMIT).0,
    };
    (rescanner, receive)
}

/// Starts scanning `path` with `backend` on `threads` threads, whose name
/// as tss keeps it is `root`; rescans read with what `backends` gives.
fn start<B>(
    backend: B,
    backends: Backends<B>,
    path: &Path,
    root: &[u8],
    settings: &Settings,
    keep: Keep,
    threads: usize,
) -> Result<Started<B>, ScanError>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    let options = scan_options(settings);
    let scan = Arc::new(Scan::new(backend, path.to_owned(), options.clone()));
    let (send, receive) = queue::bounded(QUEUE);
    let rescanner = Rescanner {
        ids: std::sync::Mutex::new(scan.ids()),
        send: send.clone(),
        options,
        threads,
        stall: settings.get(&STALL_TIMEOUT),
        backends,
        scans: std::sync::Mutex::new(vec![Arc::clone(&scan)]),
        path: path.to_owned(),
        root: root.to_owned(),
        limit: settings.get(&MEMORY_LIMIT).0,
    };
    let start = Instant::now();
    if let Err(e) = tss_scan::start(Arc::clone(&scan), threads, settings.get(&STALL_TIMEOUT), send.clone()) {
        error!("can't start the scan's threads: {e}");
        return Err(ScanError::Stopped);
    }
    let mut engine = Engine::new(root, keep).with_limit(settings.get(&MEMORY_LIMIT).0);
    engine.give_batches_back(scan.batches());
    Ok(Started {
        scan,
        send,
        receive,
        engine,
        threads,
        start,
        rescanner,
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
    let Started {
        scan,
        send,
        receive,
        mut engine,
        threads,
        start,
        rescanner: _,
    } = start_native(path, root, settings, keep)?;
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
    info!(
        path = %names::escape(root),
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
