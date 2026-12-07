//! Demo mode (plan, section 11.1): the interface on a generated tree, read
//! from memory by the real workers, scheduler and engine, at a set pace so
//! it fills in as a scan of a disk would. Nothing on disk is read or
//! changed: deleting only changes what is in memory, and the shell and the
//! file manager aren't offered.

use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use eyre::WrapErr;
use tracing::info;
use tss_config::Settings;
use tss_config::settings::{DELETE, THREADS};
use tss_config::{Delete, Threads};
use tss_engine::Keep;
use tss_scan::{Message, Total, names};
use tss_sim::memfs::{Fault, Faults, MemFs};
use tss_sim::{Kind, Paced, Shape, Tree};

use crate::cli::Cli;

/// The demo tree's name, as its path.
const ROOT: &str = "demo";

const SEED: u64 = 1;
const ENTRIES: u64 = 300_000;
const RATE: u64 = 150_000;

/// Runs the interface on the tree `cli`'s demo flags describe.
pub fn run(cli: &Cli, settings: &Settings, config: Option<PathBuf>) -> eyre::Result<ExitCode> {
    let shape = Shape {
        wide: cli.wide,
        ..Shape::new(cli.seed.unwrap_or(SEED), cli.entries.unwrap_or(ENTRIES))
    };
    let rate = cli.rate.unwrap_or(RATE);
    let made = Instant::now();
    let sim = Arc::new(tss_sim::generate(&shape));
    info!(
        seed = shape.seed,
        entries = sim.len(),
        rate,
        seconds = made.elapsed().as_secs_f64(),
        "generated the demo's tree"
    );
    let threads = match settings.get(&THREADS) {
        Threads::Auto => std::thread::available_parallelism().map_or(1, |n| n.get()),
        Threads::Count(n) => n.get(),
    };
    let rescans = Arc::clone(&sim);
    let backends = Box::new(move |path: &Path| -> io::Result<Paced<MemFs>> {
        let bytes = names::to_bytes(path.as_os_str());
        let inside = bytes.strip_prefix(ROOT.as_bytes()).unwrap_or(&bytes);
        let entry = rescans
            .find(inside)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{} isn't in the demo", path.display())))?;
        Ok(Paced::new(MemFs::new(Arc::clone(&rescans)).rooted_at(entry), rate))
    });
    let backend = Paced::new(MemFs::with_faults(Arc::clone(&sim), test_faults(&sim)), rate);
    let started = crate::start(
        backend,
        backends,
        Path::new(ROOT),
        ROOT.as_bytes(),
        settings,
        Keep::Tree,
        threads,
    )
    .map_err(|e| eyre::eyre!("{e}"))?;
    // The tree is known whole, so progress is measured against its size.
    // It goes to the engine itself: the queue fills before the interface
    // starts taking from it.
    let mut engine = started.engine;
    engine.apply(Message::Total {
        total: Total::Volume(visible_bytes(&sim)),
    });
    let options = crate::interface_options(cli, settings, config, true)?;
    let changes = tss_tui::delete::Changes {
        deleter: None,
        replacer: None,
        permanent: settings.get(&DELETE) == Delete::Permanent,
    };
    let generated = Generated(Arc::clone(&sim));
    let app = tss_tui::App::new(engine, options)
        .with_rescanner(Box::new(started.rescanner))
        .with_changes(changes)
        .with_finder(Box::new(move || {
            tss_duplicates::Finder::start(
                Arc::new(generated.clone()),
                tss_duplicates::order::readers(),
                tss_duplicates::Reading::default(),
            )
        }));
    tss_tui::run(app, started.receive).wrap_err("running the interface")?;
    Ok(ExitCode::SUCCESS)
}

/// In a debug build, `TSS_TEST_HANG` names a folder of the demo's tree
/// whose opening never returns, as on a hung network mount, for the
/// pseudo-terminal tests (plan, section 12.2).
fn test_faults(sim: &Tree) -> Faults {
    let mut faults = Faults::default();
    if cfg!(debug_assertions)
        && let Some(path) = std::env::var_os("TSS_TEST_HANG")
        && let Some(entry) = sim.find(names::to_bytes(&path))
    {
        info!(path = %path.to_string_lossy(), "a folder of the demo hangs, as asked");
        faults.set(entry, Fault::HangOnOpen);
    }
    faults
}

/// The demo's files' contents, for the Duplicates tab: read from the
/// generated tree, as its paths, under [`ROOT`], name them.
#[derive(Clone)]
struct Generated(Arc<Tree>);

impl tss_duplicates::Source for Generated {
    type File = (u64, tss_sim::Content);

    fn open(&self, path: &Path) -> io::Result<tss_duplicates::Opened<Self::File>> {
        let bytes = names::to_bytes(path.as_os_str());
        let inside = bytes.strip_prefix(ROOT.as_bytes()).unwrap_or(&bytes);
        let id = self
            .0
            .find(inside)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let inode = match self.0.entry(id).kind {
            Kind::HardLink(to) => to,
            _ => id,
        };
        let f = self
            .0
            .file(inode)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let identity = tss_duplicates::Identity {
            device: tss_sim::memfs::DEVICE,
            inode: inode.index() as u128,
        };
        Ok(tss_duplicates::Opened {
            file: (f.size, f.content.clone()),
            identity,
            len: Some(f.size),
            // Made up: nothing to remember.
            stamp: None,
        })
    }

    fn read_at(&self, (size, content): &mut Self::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        Ok(content.read_at(*size, offset, buf))
    }
}

/// Bytes on disk of every file a scan can reach, each counted once.
fn visible_bytes(sim: &Tree) -> u64 {
    sim.ids()
        .filter(|&id| !sim.is_hidden_by_unreadable(id))
        .filter_map(|id| match &sim.entry(id).kind {
            Kind::File(f) => Some(f.allocated()),
            _ => None,
        })
        .sum()
}
