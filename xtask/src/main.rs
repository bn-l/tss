//! tss's development tasks: `cargo xtask <task>`.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use eyre::Result;
use xtask::fixture::Data;

/// tss's development tasks.
#[derive(Debug, Parser)]
#[command(name = "cargo xtask")]
enum Task {
    /// Write a generated home-like tree into fixtures/, the one folder disk
    /// tools may read during development, and check it against the tree it
    /// came from. Replaces the fixture of that size. On Windows, written for
    /// benchmarks only: files without their length, nothing locked.
    Fixture {
        /// small: about 50,000 entries, for quick runs; large: about a
        /// million, for scale.
        #[arg(long, value_enum, default_value_t = xtask::Size::Small)]
        size: xtask::Size,
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
    /// Write a benchmark tree into fixtures/NAME: tss-fakefs's generator, with
    /// every file a hole, so millions of files take almost no disk. Replaces
    /// a tree of that name. On Windows, files without their length.
    Gen {
        /// About how many entries the tree has.
        #[arg(long)]
        entries: u64,
        /// Files in the one very wide folder [default: a twelfth of the
        /// entries, at most 100,000].
        #[arg(long)]
        wide: Option<u64>,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// The folder's name in fixtures/ [default: gen-ENTRIES[-wide-WIDE]-seed-SEED].
        #[arg(long)]
        name: Option<String>,
    },
    /// Write fixtures/copies: about 7.7 GB of real bytes in copies, near
    /// copies and decoys, every copy written again, not cloned, for timing
    /// duplicate finders on reads from the disk. Replaces the tree there.
    /// macOS and Linux only.
    Copies {
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
    /// Print a tree on disk the way tss-fakefs lists a generated tree: one line
    /// per entry, by path. macOS and Linux only.
    List { path: PathBuf },
    /// Scan PATH with the native backend and the portable one, and report
    /// every directory where they disagree (plan, section 12.5). Exits 1 if
    /// any does. scripts/crosscheck.sh runs it on fixtures.
    Crosscheck { path: PathBuf },
    /// Print a scripts/bench.sh result as the table BENCHMARKS.md shows.
    BenchTable { json: PathBuf },
    /// Run PROGRAM with its ARGS, its output thrown away, and print the
    /// most memory it had resident, in bytes: its peak working set, which
    /// scripts/bench.sh measures this way where hyperfine can't. Windows
    /// only.
    PeakMemory {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<std::ffi::OsString>,
    },
    /// Write hotkeys.md from the key bindings and their words (plan, section
    /// 8.9). With --check, write nothing, and fail if the file is out of date.
    Hotkeys {
        #[arg(long)]
        check: bool,
    },
    /// Measure how well real file names compress, on public collections of
    /// them fetched into target/names (plan, section 5.4). macOS and Linux only.
    Names {
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
}

fn main() -> Result<ExitCode> {
    match Task::parse() {
        Task::BenchTable { json } => print!("{}", xtask::bench_table::table(&json)?),
        Task::Crosscheck { path } => {
            let report = xtask::crosscheck::compare(&path)?;
            for (dir, what) in &report.differences {
                println!("{dir}: {what}");
            }
            println!(
                "{} directories and {} files compared: {} differences.",
                report.dirs,
                report.files,
                report.differences.len()
            );
            if !report.differences.is_empty() {
                return Ok(ExitCode::from(1));
            }
        }
        Task::Hotkeys { check } => {
            let path = xtask::repo_root().join("hotkeys.md");
            let written = tss_tui::keys::markdown(&tss_strings::STRINGS);
            let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
            match (check, on_disk == written) {
                (_, true) => println!("{} matches the key bindings.", path.display()),
                (true, false) => {
                    eprintln!("{} is out of date: run `cargo xtask hotkeys`.", path.display());
                    return Ok(ExitCode::from(1));
                }
                (false, false) => {
                    std::fs::write(&path, written)?;
                    println!("Wrote {}.", path.display());
                }
            }
        }
        Task::Fixture { size, seed } => {
            let started = std::time::Instant::now();
            let (path, written) = xtask::fixture::make(size.name(), &size.shape(seed), Data::Bytes)?;
            report(&path, &written, started);
        }
        Task::Gen {
            entries,
            wide,
            seed,
            name,
        } => {
            let started = std::time::Instant::now();
            let name = name.unwrap_or_else(|| match wide {
                Some(w) => format!("gen-{entries}-wide-{w}-seed-{seed}"),
                None => format!("gen-{entries}-seed-{seed}"),
            });
            let shape = tss_fakefs::Shape {
                wide,
                names: tss_fakefs::NameRules::native(),
                ..tss_fakefs::Shape::new(seed, entries)
            };
            let (path, written) = xtask::fixture::make(&name, &shape, Data::Holes)?;
            report(&path, &written, started);
        }
        #[cfg(unix)]
        Task::Copies { seed } => {
            let started = std::time::Instant::now();
            let (path, (files, bytes)) = xtask::copies::make(seed)?;
            println!(
                "Wrote {files} files, {bytes} bytes, to {} in {:.1} s.",
                path.display(),
                started.elapsed().as_secs_f64()
            );
        }
        #[cfg(unix)]
        Task::Names { seed } => {
            for collection in xtask::names::collections(&xtask::names::folder())? {
                println!("{}", xtask::names::measure(&collection, seed)?);
            }
        }
        #[cfg(unix)]
        Task::List { path } => {
            print!("{}", tss_fakefs::listing::render(&xtask::disk::list(&path)?));
        }
        #[cfg(not(unix))]
        Task::Copies { .. } | Task::List { .. } | Task::Names { .. } => {
            eprintln!("This task runs on macOS and Linux only.");
            return Ok(ExitCode::from(2));
        }
        // The program's own exit status isn't this task's: the tools exit
        // non-zero on the fixture's unreadable folders, as bench.sh allows.
        #[cfg(windows)]
        Task::PeakMemory { command } => {
            let mut child = std::process::Command::new(&command[0])
                .args(&command[1..])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()?;
            child.wait()?;
            let peak = tss_os::usage::peak_resident_of(&child).ok_or_else(|| eyre::eyre!("Windows didn't say"))?;
            println!("{peak}");
        }
        #[cfg(not(windows))]
        Task::PeakMemory { .. } => {
            eprintln!("This task runs on Windows only; elsewhere hyperfine measures memory.");
            return Ok(ExitCode::from(2));
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Says what writing a tree did.
fn report(path: &std::path::Path, written: &xtask::fixture::Written, started: std::time::Instant) {
    println!(
        "Wrote {} entries to {} in {:.1} s, and checked them.",
        written.entries,
        path.display(),
        started.elapsed().as_secs_f64()
    );
    if written.clones_copied > 0 {
        println!(
            "This file system can't clone, so {} clones are plain copies.",
            written.clones_copied
        );
    }
    if written.origins_dropped > 0 {
        println!(
            "This file system keeps no extended attributes, so {} downloads have no origin.",
            written.origins_dropped
        );
    }
}
