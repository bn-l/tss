//! The `tss` binary: command line, logging, and the choice between the
//! interactive UI and a headless recording.

use std::path::PathBuf;

use clap::{Parser, ValueEnum};
use eyre::{Result, WrapErr, bail};
use tss_demo::DemoConfig;
use tss_layout::Algorithm;
use tss_model::SizeMode;
use tss_tui::anim::Motion;
use tss_tui::app::{Options, Tab};
use tss_tui::record::{self, RecordSpec};
use tss_tui::studies::Studies;
use tss_tui::theme::{Look, Theme, ThemeName};
use tss_tui::treemap::{ColorBy, MapSettings};

/// A fast disk-usage analyser with an animated treemap.
///
/// Phase 0: only the demo works. `tss --demo` shows the whole interface on
/// generated data and reads no files.
#[derive(Debug, Parser)]
#[command(name = "tss", version, about, long_about = None)]
struct Cli {
    /// Folder to scan (scanning arrives in phase 3; use --demo for now)
    path: Option<PathBuf>,

    /// Show the interface on generated data, without reading the disk
    #[arg(long)]
    demo: bool,
    /// Seed for the demo data
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Roughly how many entries the demo tree has
    #[arg(long, default_value_t = 50_000)]
    entries: u64,
    /// Entries per second revealed by the simulated scan (0 = all at once)
    #[arg(long, default_value_t = 12_000.0)]
    rate: f64,
    /// Turn off the demo's live size changes after the scan
    #[arg(long)]
    no_live: bool,

    /// Tab to open on
    #[arg(long, value_enum, default_value_t = TabArg::Ncdu)]
    tab: TabArg,
    /// Show Tree and ncdu together when the terminal is large enough
    #[arg(long, value_enum, default_value_t = OnOff::Off)]
    split: OnOff,
    /// Treemap layout
    #[arg(long, value_enum, default_value_t = LayoutArg::Squarified)]
    layout: LayoutArg,
    /// What tile colours mean
    #[arg(long, value_enum, default_value_t = ColorArg::Type)]
    color_by: ColorArg,
    /// Treemap levels below the current folder
    #[arg(long, default_value_t = 3)]
    detail: u16,
    /// Apparent size instead of disk usage
    #[arg(long)]
    apparent: bool,
    /// How much animation
    #[arg(long, value_enum, default_value_t = MotionArg::Full)]
    motion: MotionArg,
    /// Animation frame cap
    #[arg(long, default_value_t = 60)]
    fps: u32,
    /// Colour theme
    #[arg(long, value_enum, default_value_t = ThemeArg::Dark)]
    theme: ThemeArg,
    /// A complete look from the studies (overrides --theme)
    #[arg(long, value_enum)]
    look: Option<LookArg>,
    /// Open the look studies: pages of variants side by side. Optionally a
    /// page to start on, and a letter to open full screen: looks-1:B
    #[arg(long, num_args = 0..=1, default_missing_value = "", value_name = "PAGE[:LETTER]")]
    studies: Option<String>,
    /// A subcell's height divided by its width in pixels (cell height / 2 / cell width)
    #[arg(long, default_value_t = 1.05)]
    aspect: f64,

    /// Log file [default: $TSS_LOG, or ~/Library/Logs/tss/tss.log on macOS]
    #[arg(long)]
    log_file: Option<PathBuf>,
    /// Log level: error, warn, info, debug, trace
    #[arg(long, default_value = "info")]
    log_level: String,

    /// Record a scripted session to an asciinema cast instead of opening the UI
    #[arg(long, hide = true)]
    record: Option<PathBuf>,
    /// Size of the recorded screen, as COLSxROWS
    #[arg(long, hide = true, default_value = "200x56")]
    size: String,
    /// Script for the recording: wait:1.5 key:Enter click:40,12 shot ...
    #[arg(long, hide = true, default_value = "wait:3")]
    script: String,
    /// Record only the last frame
    #[arg(long, hide = true)]
    still: bool,
    /// Frames per second of the recording
    #[arg(long, hide = true, default_value_t = 30.0)]
    record_fps: f64,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum TabArg {
    Tree,
    Ncdu,
    Smart,
    Dupes,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum OnOff {
    On,
    Off,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum LayoutArg {
    Squarified,
    Spacemonger,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ColorArg {
    Type,
    Age,
    Depth,
    Smart,
    Dupes,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum MotionArg {
    Full,
    Reduced,
    None,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum LookArg {
    Current,
    Workshop,
    Mosaic,
    Cushion,
    Dusk,
    Neon,
    Daylight,
    Quiet,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ThemeArg {
    Dark,
    Light,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let _log = init_logging(&cli)?;
    tracing::info!(version = env!("CARGO_PKG_VERSION"), ?cli, "starting");
    if let Some(start) = &cli.studies {
        let mut studies = Studies::new(Some(start)).map_err(|e| eyre::eyre!(e))?;
        if let Some(path) = &cli.record {
            let spec = record_spec(&cli, path)?;
            let n = record::record_screen(&mut studies, &spec)
                .wrap_err_with(|| format!("recording to {}", path.display()))?;
            println!("{} frames → {}", n, path.display());
            return Ok(());
        }
        tss_tui::run::run_screen(&mut studies).wrap_err("running the studies")?;
        return Ok(());
    }
    if !cli.demo {
        let what = cli
            .path
            .as_ref()
            .map_or_else(|| "this folder".to_string(), |p| p.display().to_string());
        bail!("scanning {what} is not built yet (phase 3). Run `tss --demo` to see the interface on generated data.");
    }
    let opts = options(&cli);
    if let Some(path) = &cli.record {
        let spec = record_spec(&cli, path)?;
        let n = record::record(opts, &spec).wrap_err_with(|| format!("recording to {}", path.display()))?;
        tracing::info!(frames = n, path = %path.display(), "recorded");
        println!("{} frames → {}", n, path.display());
        return Ok(());
    }
    tss_tui::run::run(opts).wrap_err("running the terminal UI")?;
    Ok(())
}

fn record_spec(cli: &Cli, path: &std::path::Path) -> Result<RecordSpec> {
    let (width, height) = parse_size(&cli.size)?;
    let script = record::parse_script(&cli.script).map_err(|e| eyre::eyre!(e))?;
    Ok(RecordSpec {
        path: path.to_path_buf(),
        width,
        height,
        fps: cli.record_fps,
        script,
        final_only: cli.still,
    })
}

fn options(cli: &Cli) -> Options {
    Options {
        demo: DemoConfig {
            seed: cli.seed,
            entries: cli.entries,
            rate: cli.rate,
            live_changes: !cli.no_live,
        },
        tab: match cli.tab {
            TabArg::Tree => Tab::Tree,
            TabArg::Ncdu => Tab::Ncdu,
            TabArg::Smart => Tab::Smart,
            TabArg::Dupes => Tab::Dupes,
        },
        split: matches!(cli.split, OnOff::On),
        theme: match cli.theme {
            ThemeArg::Dark => ThemeName::Dark,
            ThemeArg::Light => ThemeName::Light,
        },
        motion: match cli.motion {
            MotionArg::Full => Motion::Full,
            MotionArg::Reduced => Motion::Reduced,
            MotionArg::None => Motion::None,
        },
        map: MapSettings {
            algorithm: match cli.layout {
                LayoutArg::Squarified => Algorithm::Squarified,
                LayoutArg::Spacemonger => Algorithm::SpaceMonger,
            },
            detail: cli.detail.max(1),
            size_mode: if cli.apparent {
                SizeMode::Apparent
            } else {
                SizeMode::Disk
            },
            aspect: cli.aspect.clamp(0.4, 3.0),
            // Picked in the studies: zooming jumps straight to the new view.
            zoom_anim: false,
            ..MapSettings::default()
        },
        color_by: match cli.color_by {
            ColorArg::Type => ColorBy::Type,
            ColorArg::Age => ColorBy::Age,
            ColorArg::Depth => ColorBy::Depth,
            ColorArg::Smart => ColorBy::Smart,
            ColorArg::Dupes => ColorBy::Dupes,
        },
        fps: cli.fps.clamp(5, 240),
        custom: cli.look.map(|l| {
            Theme::look(match l {
                LookArg::Current => Look::Current,
                LookArg::Workshop => Look::Workshop,
                LookArg::Mosaic => Look::Mosaic,
                LookArg::Cushion => Look::Cushion,
                LookArg::Dusk => Look::Dusk,
                LookArg::Neon => Look::Neon,
                LookArg::Daylight => Look::Daylight,
                LookArg::Quiet => Look::Quiet,
            })
        }),
        bare: false,
        open: None,
    }
}

fn parse_size(s: &str) -> Result<(u16, u16)> {
    let (w, h) = s
        .split_once('x')
        .ok_or_else(|| eyre::eyre!("size must look like 200x56, got {s}"))?;
    Ok((w.parse().wrap_err("columns")?, h.parse().wrap_err("rows")?))
}

/// Logs go to a file, never to the terminal the UI owns.
fn init_logging(cli: &Cli) -> Result<tracing_appender::non_blocking::WorkerGuard> {
    let path = cli
        .log_file
        .clone()
        .or_else(|| std::env::var_os("TSS_LOG").map(PathBuf::from))
        .unwrap_or_else(default_log_path);
    let dir = path.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&dir).wrap_err_with(|| format!("creating log folder {}", dir.display()))?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .wrap_err_with(|| format!("opening log file {}", path.display()))?;
    let (writer, guard) = tracing_appender::non_blocking(file);
    let filter = tracing_subscriber::EnvFilter::try_new(&cli.log_level).wrap_err("bad --log-level")?;
    tracing_subscriber::fmt()
        .with_writer(writer)
        .with_ansi(false)
        .with_env_filter(filter)
        .init();
    Ok(guard)
}

fn default_log_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    if cfg!(target_os = "macos") {
        home.join("Library/Logs/tss/tss.log")
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/state"))
            .join("tss/tss.log")
    }
}
