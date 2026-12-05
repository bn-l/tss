//! The command line (plan, section 11.1). The settings' flags come from
//! `tss-config`, so they match the config file's keys; the flags here
//! describe one run and have no key.

use std::path::PathBuf;

use clap::{ArgMatches, Args, Command, FromArgMatches, ValueEnum};
use tracing::level_filters::LevelFilter;

/// The flags that describe one run.
#[derive(Debug, Args)]
pub struct Cli {
    /// Folders to scan [default: .]
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Print results instead of opening the interface (until it exists, every run prints)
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Text,
    Json,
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
        .args(tss_config::settings::args());
    Cli::augment_args(settings)
}

/// Parses this process's command line, exiting with help or an error when
/// clap says to.
pub fn parse() -> (Cli, ArgMatches) {
    let matches = command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    (cli, matches)
}
