//! The command line (plan, section 11.1). The settings' flags come from
//! `tss-config`, so they match the config file's keys; the flags here
//! describe one run and have no key.

use std::path::PathBuf;

use clap::{ArgMatches, Args, Command, FromArgMatches, ValueEnum};
use tracing::level_filters::LevelFilter;
use tss_config::{Size, Value};
use tss_filter::{FileClass, Filter};
use tss_strings::STRINGS;

/// The flags that describe one run.
#[derive(Debug, Args)]
pub struct Cli {
    #[arg(help = STRINGS.flags.paths, value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    #[arg(help = STRINGS.flags.non_interactive, short = 'n', long, help_heading = STRINGS.flags.heading_without_ui)]
    pub non_interactive: bool,

    #[arg(help = STRINGS.flags.summarize, short = 's', long, help_heading = STRINGS.flags.heading_without_ui, conflicts_with_all = ["depth", "top"])]
    pub summarize: bool,

    #[arg(help = STRINGS.flags.depth, short = 'd', long, value_name = "N", help_heading = STRINGS.flags.heading_without_ui)]
    pub depth: Option<usize>,

    #[arg(help = STRINGS.flags.top, short = 't', long, value_name = "N", help_heading = STRINGS.flags.heading_without_ui)]
    pub top: Option<usize>,

    #[arg(long, value_enum, default_value_t = Format::Text, help_heading = STRINGS.flags.heading_without_ui)]
    pub format: Format,

    #[arg(help = STRINGS.flags.duplicates, long, help_heading = STRINGS.flags.heading_without_ui, conflicts_with = "summarize")]
    pub duplicates: bool,

    #[arg(help = STRINGS.flags.output, short = 'o', long = "output", value_name = "FILE", help_heading = STRINGS.flags.heading_without_ui, conflicts_with_all = ["summarize", "duplicates"])]
    pub output: Option<PathBuf>,

    #[arg(help = STRINGS.flags.input, short = 'f', long = "input", value_name = "FILE", help_heading = STRINGS.flags.heading_without_ui, conflicts_with_all = ["paths", "duplicates", "output"])]
    pub input: Option<PathBuf>,

    #[arg(help = STRINGS.flags.progress, long, value_enum, default_value_t = ProgressMode::Auto, help_heading = STRINGS.flags.heading_without_ui)]
    pub progress: ProgressMode,

    #[arg(help = STRINGS.flags.config, long, value_name = "FILE", help_heading = STRINGS.flags.heading_other, conflicts_with = "no_config")]
    pub config: Option<PathBuf>,

    #[arg(help = STRINGS.flags.no_config, long, help_heading = STRINGS.flags.heading_other)]
    pub no_config: bool,

    #[arg(help = STRINGS.flags.log_file, long, value_name = "FILE", help_heading = STRINGS.flags.heading_other)]
    pub log_file: Option<PathBuf>,

    #[arg(help = STRINGS.flags.log_level, long, value_name = "LEVEL", default_value_t = LevelFilter::INFO, help_heading = STRINGS.flags.heading_other)]
    pub log_level: LevelFilter,

    #[arg(help = STRINGS.flags.recover, long, help_heading = STRINGS.flags.heading_changes)]
    pub recover: bool,

    #[cfg(target_os = "macos")]
    #[arg(help = STRINGS.flags.no_cache, long, help_heading = STRINGS.flags.heading_scanning, conflicts_with = "refresh")]
    pub no_cache: bool,

    #[cfg(target_os = "macos")]
    #[arg(help = STRINGS.flags.refresh, long, help_heading = STRINGS.flags.heading_scanning)]
    pub refresh: bool,

    #[arg(help = STRINGS.flags.no_watch, long, help_heading = STRINGS.flags.heading_scanning)]
    pub no_watch: bool,

    // Demo mode, and what it is generated from, are for working on tss:
    // a release build leaves them out.
    #[cfg(debug_assertions)]
    #[arg(help = STRINGS.flags.demo, long, help_heading = STRINGS.flags.heading_demo, conflicts_with_all = ["paths", "input"])]
    pub demo: bool,

    #[cfg(debug_assertions)]
    #[arg(help = STRINGS.flags.seed, long, value_name = "N", requires = "demo", help_heading = STRINGS.flags.heading_demo)]
    pub seed: Option<u64>,

    #[cfg(debug_assertions)]
    #[arg(help = STRINGS.flags.entries, long, value_name = "N", requires = "demo", help_heading = STRINGS.flags.heading_demo, value_parser = clap::value_parser!(u64).range(1..=100_000_000))]
    pub entries: Option<u64>,

    #[cfg(debug_assertions)]
    #[arg(help = STRINGS.flags.wide, long, value_name = "N", requires = "demo", help_heading = STRINGS.flags.heading_demo)]
    pub wide: Option<u64>,

    #[cfg(debug_assertions)]
    #[arg(help = STRINGS.flags.rate, long, value_name = "N", requires = "demo", help_heading = STRINGS.flags.heading_demo)]
    pub rate: Option<u64>,

    #[arg(help = STRINGS.flags.file_type, long = "type", value_name = "TYPE", help_heading = STRINGS.flags.heading_filter)]
    pub file_type: Option<FileClass>,

    #[arg(help = STRINGS.flags.include, long, value_name = "PATTERNS", help_heading = STRINGS.flags.heading_filter)]
    pub include: Option<String>,

    #[arg(help = STRINGS.flags.exclude, long, value_name = "PATTERNS", help_heading = STRINGS.flags.heading_filter)]
    pub exclude: Option<String>,

    #[arg(help = STRINGS.flags.larger_than, long, value_name = "SIZE", value_parser = |t: &str| Size::parse(t), help_heading = STRINGS.flags.heading_filter)]
    pub larger_than: Option<Size>,

    #[arg(help = STRINGS.flags.older_than, long, value_name = "AGE", value_parser = tss_filter::parse_age, help_heading = STRINGS.flags.heading_filter)]
    pub older_than: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Text,
    Json,
    #[value(help = STRINGS.flags.format_ncdu_json)]
    NcduJson,
    #[value(help = STRINGS.flags.format_csv)]
    Csv,
    #[value(help = STRINGS.flags.format_folded)]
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
        .about(STRINGS.flags.about)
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
