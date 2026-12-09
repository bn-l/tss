//! The command line (plan, section 11.1). The settings' flags come from
//! `tss-config`, so they match the config file's keys; the flags here
//! describe one run and have no key.

use std::path::PathBuf;

use clap::{ArgMatches, Args, Command, FromArgMatches, ValueEnum};
use tracing::level_filters::LevelFilter;
use tss_config::{Size, Value};
use tss_filter::{FileClass, Filter};

/// The flags that describe one run.
#[derive(Debug, Args)]
pub struct Cli {
    /// Folders to scan [default: .]
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Print results instead of opening the interface [the default when the output isn't a terminal]
    #[arg(short = 'n', long, help_heading = "Without the UI")]
    pub non_interactive: bool,

    /// Totals only, without keeping the tree
    #[arg(short = 's', long, help_heading = "Without the UI", conflicts_with_all = ["depth", "top"])]
    pub summarize: bool,

    /// Print the folders down to depth N [default: 1]
    #[arg(short = 'd', long, value_name = "N", help_heading = "Without the UI")]
    pub depth: Option<usize>,

    /// Print the N largest files
    #[arg(short = 't', long, value_name = "N", help_heading = "Without the UI")]
    pub top: Option<usize>,

    #[arg(long, value_enum, default_value_t = Format::Text, help_heading = "Without the UI")]
    pub format: Format,

    /// Find duplicates and print the groups (reads file contents)
    #[arg(long, help_heading = "Without the UI", conflicts_with = "summarize")]
    pub duplicates: bool,

    /// Write the scan to FILE instead of printing it: a snapshot (.tss) or an ncdu export (.json, or .json.zst compressed)
    #[arg(short = 'o', long = "output", value_name = "FILE", help_heading = "Without the UI", conflicts_with_all = ["summarize", "duplicates"])]
    pub output: Option<PathBuf>,

    /// Open a snapshot or an ncdu or gdu export instead of scanning: view only
    #[arg(short = 'f', long = "input", value_name = "FILE", help_heading = "Without the UI", conflicts_with_all = ["paths", "demo", "duplicates", "output"])]
    pub input: Option<PathBuf>,

    /// How to show progress on stderr; auto shows a line when it is a terminal
    #[arg(long, value_enum, default_value_t = ProgressMode::Auto, help_heading = "Without the UI")]
    pub progress: ProgressMode,

    /// Read settings from FILE instead of the usual config file
    #[arg(long, value_name = "FILE", help_heading = "Other", conflicts_with = "no_config")]
    pub config: Option<PathBuf>,

    /// Read no config file
    #[arg(long, help_heading = "Other")]
    pub no_config: bool,

    /// Write the log to FILE instead of the usual place
    #[arg(long, value_name = "FILE", help_heading = "Other")]
    pub log_file: Option<PathBuf>,

    /// off, error, warn, info, debug or trace
    #[arg(long, value_name = "LEVEL", default_value_t = LevelFilter::INFO, help_heading = "Other")]
    pub log_level: LevelFilter,

    /// Finish or report deletions a crash interrupted
    #[arg(long, help_heading = "Changes")]
    pub recover: bool,

    /// Don't open a folder from the scan cache, nor save its scan there
    #[cfg(target_os = "macos")]
    #[arg(long, help_heading = "Scanning", conflicts_with = "refresh")]
    pub no_cache: bool,

    /// Scan afresh this once, not catching up from the scan cache, and save the result there
    #[cfg(target_os = "macos")]
    #[arg(long, help_heading = "Scanning")]
    pub refresh: bool,

    /// Don't follow changes after the scan
    #[arg(long, help_heading = "Scanning")]
    pub no_watch: bool,

    /// Show the interface on generated data, without reading the disk
    #[arg(long, help_heading = "Demo", conflicts_with = "paths")]
    pub demo: bool,

    /// The demo data's seed: the same seed, the same tree [default: 1]
    #[arg(long, value_name = "N", requires = "demo", help_heading = "Demo")]
    pub seed: Option<u64>,

    /// About how many entries the demo data has, up to 100,000,000 [default: 300000]
    #[arg(long, value_name = "N", requires = "demo", help_heading = "Demo", value_parser = clap::value_parser!(u64).range(1..=100_000_000))]
    pub entries: Option<u64>,

    /// Files in the demo's one very wide folder [default: a twelfth of the entries, at most 100000]
    #[arg(long, value_name = "N", requires = "demo", help_heading = "Demo")]
    pub wide: Option<u64>,

    /// Entries per second the demo's scan reads, 0 for all at once [default: 150000]
    #[arg(long, value_name = "N", requires = "demo", help_heading = "Demo")]
    pub rate: Option<u64>,

    /// video, images, audio, archives, code, documents, programs, data, caches, system or other
    #[arg(long = "type", value_name = "TYPE", help_heading = "Filter")]
    pub file_type: Option<FileClass>,

    /// Only names matching one of these, separated by commas
    #[arg(long, value_name = "PATTERNS", help_heading = "Filter")]
    pub include: Option<String>,

    /// Hide names matching any of these, separated by commas
    #[arg(long, value_name = "PATTERNS", help_heading = "Filter")]
    pub exclude: Option<String>,

    /// For example 250M or 1G
    #[arg(long, value_name = "SIZE", value_parser = |t: &str| Size::parse(t), help_heading = "Filter")]
    pub larger_than: Option<Size>,

    /// For example 30d, 6mo or 1y
    #[arg(long, value_name = "AGE", value_parser = tss_filter::parse_age, help_heading = "Filter")]
    pub older_than: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Text,
    Json,
    /// ncdu's export format, which ncdu, gdu and dfdu read
    NcduJson,
    /// The folders and files the text would show, as comma-separated values
    Csv,
    /// Folded stacks, for inferno or flamegraph.pl: an icicle chart of the tree
    Folded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ProgressMode {
    Auto,
    Bar,
    Json,
    None,
}

/// What to print about each scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    /// Only the totals (`-s`).
    pub summary: bool,
    /// Folders down to this depth.
    pub depth: Option<usize>,
    /// This many of the largest files.
    pub top: Option<usize>,
}

impl Cli {
    /// True unless a flag asks for printed results.
    pub fn interactive(&self) -> bool {
        !(self.non_interactive
            || self.duplicates
            || self.output.is_some()
            || self.summarize
            || self.depth.is_some()
            || self.top.is_some()
            || self.format != Format::Text)
    }

    pub fn view(&self) -> View {
        View {
            summary: self.summarize,
            depth: match (self.summarize, self.depth, self.top) {
                (true, ..) => None,
                (false, None, None) => Some(1),
                (false, depth, _) => depth,
            },
            top: self.top,
        }
    }

    /// The filter the flags give (plan, section 8.4).
    pub fn filter(&self) -> Filter {
        Filter {
            include: self.include.clone().unwrap_or_default(),
            exclude: self.exclude.clone().unwrap_or_default(),
            class: self.file_type,
            larger_than: self.larger_than.map_or(0, |s| s.0),
            older_than: self.older_than.unwrap_or(0),
        }
    }

    /// The folders to scan.
    pub fn paths(&self) -> Vec<PathBuf> {
        if self.paths.is_empty() {
            vec![PathBuf::from(".")]
        } else {
            self.paths.clone()
        }
    }
}

/// The whole command line: the settings' flags first, so `--help` lists
/// scanning first, then the flags of one run.
pub fn command() -> Command {
    let settings = Command::new("tss")
        .version(env!("CARGO_PKG_VERSION"))
        .about("A fast disk-usage analyser")
        .args(tss_config::settings::args())
        // One tab shown is the tab opened on.
        .mut_arg("show-only", |a| a.conflicts_with("tab"));
    Cli::augment_args(settings)
}

/// Parses this process's command line, exiting with help or an error when
/// clap says to.
pub fn parse() -> (Cli, ArgMatches) {
    let matches = command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    (cli, matches)
}
