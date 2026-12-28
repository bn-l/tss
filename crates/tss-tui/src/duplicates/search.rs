//! The search itself: files grouped by size on a worker, read by the
//! [`Finder`]'s readers, folders that could be copies found and matched on
//! workers, each step begun and taken in on a pass of the loop. What it has
//! found and how far it has got are kept apart from the list the tab shows
//! ([`super::Dupes`]), so it can be run again behind that list.

use std::sync::Arc;

use tracing::{info, warn};
use tss_duplicates::folders::{self, Running as InRunning, ToRead};
use tss_duplicates::{Candidate, Finder, Found, Group, Job, Mix, SizeGroups};
use tss_ingest::Engine;
use tss_scan::queue::Waker;
use tss_tree::DirFlags;

use super::results::{Edit, Matched, Results};
use super::{Dupes, StartFinder, progress};
use crate::app::App;
use crate::background::{self, Polled, Running};

/// How far the search has got.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    /// The folder is still being scanned.
    #[default]
    Waiting,
    /// Its files are being grouped by size, on a worker.
    Sizing,
    /// Size groups are with the readers.
    Hashing,
    /// Folders that could be copies are being found, on a worker.
    Finding,
    /// The small files of folders that may have a copy are with the readers.
    Folders,
    /// Folders are being matched, on a worker.
    Matching,
    Done,
}

impl Stage {
    /// Its name, for the log.
    pub fn name(self) -> &'static str {
        match self {
            Stage::Waiting => "Waiting",
            Stage::Sizing => "Sizing",
            Stage::Hashing => "Hashing",
            Stage::Finding => "Finding",
            Stage::Folders => "Folders",
            Stage::Matching => "Matching",
            Stage::Done => "Done",
        }
    }
}

/// Why the search read no file.
#[derive(Debug)]
pub enum Unread {
    /// The scan was opened from a file (`-f`): its files may be on
    /// another machine.
    OpenedFromFile,
    /// The readers couldn't start.
    CantStart(String),
}

/// One search of the folder.
#[derive(Default)]
pub struct Search {
    pub stage: Stage,
    pub finder: Option<Finder>,
    /// The most there could be to free, from sizes alone, and what telling
    /// would read of how many files at most.
    pub bound: u64,
    pub to_read: u64,
    pub candidates: usize,
    /// Folders folded by the memory limit, left out.
    pub folded: usize,
    /// Files that couldn't be read, or changed length meanwhile.
    pub failed: usize,
    /// Jobs with the readers, and the most their size groups could waste.
    pub out: usize,
    pub unsettled: u64,
    /// The groups of copies found, and every file's hash read.
    pub results: Results,
    /// The folders that could be copies, while their small files are read;
    /// those files not yet given to the readers; and how many in all have
    /// been read, of how many.
    pub possible: Vec<tss_scan::DirId>,
    pub small: ToRead,
    pub small_read: usize,
    pub small_total: usize,
    /// Bytes read, kept once the readers have gone.
    pub read: u64,
    /// Files the hash cache answered for, kept so too.
    pub remembered: u64,
    /// The changes made while folders are matched: made again to what the
    /// matching finds.
    pub while_matching: Vec<Edit>,
    pub sizing: Option<Running<(SizeGroups, Mix)>>,
    pub finding: Option<Running<InRunning>>,
    pub matching: Option<Running<Matched>>,
    /// What it logs as it goes.
    pub progress: progress::Progress,
    /// When it began, once its folder's scan was over.
    pub began: Option<std::time::Instant>,
    /// Why no file could be read, if none could: then sizes alone tell
    /// what may be copies, and the tab says so, not that there are none.
    pub unread: Option<Unread>,
}

impl Search {
    /// Begins it again, from the start, with its readers: they finish what
    /// they have in hand, so nothing is read twice ([`Finder::start_over`]).
    /// Gives what it had found.
    pub fn start_over(&mut self) -> Results {
        if let Some(finder) = &mut self.finder {
            finder.start_over();
        }
        let again = Search {
            finder: self.finder.take(),
            // Said until the sizes are known again.
            bound: self.bound,
            ..Search::default()
        };
        std::mem::replace(self, again).results
    }

    /// Bytes read so far.
    pub fn read(&self) -> u64 {
        self.finder.as_ref().map_or(self.read, Finder::read)
    }
}

/// Moves the search on: starts what can start, and takes in what is done.
pub fn advance(app: &mut App) -> bool {
    let waker = app.waker();
    // A saved scan opened names files as they were when it was saved: it is
    // searched once caught up with what changed since, as a scan once done.
    let behind = app.catch_up().is_some() || app.behind_own_changes();
    let (Some(d), engine) = (app.dupes.as_mut(), &mut app.engine) else {
        return false;
    };
    match d.search.stage {
        Stage::Waiting => {
            // In the first scan the folder's own part of it is enough. Later,
            // what is scanned again may be anywhere below it.
            let scanning = match engine.tree() {
                Some(t) if engine.scanning_everything() => t.flags(d.top).contains(DirFlags::SCANNING),
                Some(_) => !engine.is_finished(),
                None => true,
            };
            if behind || scanning {
                return false;
            }
            let (top, min) = (d.top, d.min_size);
            d.search.sizing = background::start_on("duplicates: grouping by size", engine, waker, move |t, _| {
                let sizes = tss_duplicates::size_groups(t, top, min);
                let mix = Mix::of(sizes.groups.iter().flatten());
                Some((sizes, mix))
            });
            d.search.progress = progress::Progress::default();
            d.search.stage = Stage::Sizing;
            d.search.began.get_or_insert_with(std::time::Instant::now);
            false
        }
        Stage::Sizing => match d.search.sizing.as_ref().map(Running::poll) {
            Some(Polled::Done((sizes, mix))) => {
                d.search.sizing = None;
                (d.search.bound, d.search.to_read, d.search.candidates, d.search.folded) =
                    (sizes.bound, sizes.to_read, sizes.candidates, sizes.folded);
                if let Some(last) = &mut d.last {
                    last.only_sizes(&sizes.groups);
                }
                let (seconds, groups) = (d.search.progress.ended("Sizing"), sizes.groups.len());
                start(d, sizes.groups, app.start_finder.as_ref());
                info!(
                    seconds,
                    candidates = d.search.candidates,
                    size_groups = groups,
                    bound_mb = d.search.bound / 1_000_000,
                    to_read_mb = d.search.to_read / 1_000_000,
                    folded = d.search.folded,
                    readers = d.search.finder.as_ref().map(|f| f.stats().readers),
                    spinning = d.search.finder.as_ref().is_some_and(Finder::spinning),
                    sizes = %mix,
                    footprint_mib = progress::footprint_mib(),
                    "duplicates: files grouped by size, reading them"
                );
                true
            }
            Some(Polled::Running) => false,
            Some(Polled::GaveUp) | None => {
                d.search.sizing = None;
                d.search.stage = Stage::Waiting;
                false
            }
        },
        Stage::Hashing | Stage::Folders => take_in(d, engine, waker),
        Stage::Finding => match d.search.finding.as_ref().map(Running::poll) {
            Some(Polled::Done(running)) => {
                d.search.finding = None;
                info!(
                    seconds = d.search.progress.ended("Finding"),
                    folders = running.folders.len(),
                    small_files = running.small,
                    read_folders = running.read.len(),
                    sizes = %running.mix,
                    footprint_mib = progress::footprint_mib(),
                    "duplicates: folders that may be copies found, reading their small files"
                );
                d.search.small = running.to_read(d.min_size);
                (d.search.small_read, d.search.small_total) = (0, running.small);
                d.search.possible = running.folders;
                d.search.stage = Stage::Folders;
                take_in(d, engine, waker);
                true
            }
            Some(Polled::Running) => false,
            Some(Polled::GaveUp) | None => {
                d.search.finding = None;
                d.search.stage = Stage::Hashing;
                false
            }
        },
        Stage::Matching => match d.search.matching.as_ref().map(Running::poll) {
            Some(Polled::Done(matched)) => {
                d.search.matching = None;
                d.search.results.put_matched(matched);
                // What changed while the folders were matched is taken off
                // what they matched as.
                if let Some(tree) = engine.tree() {
                    for edit in std::mem::take(&mut d.search.while_matching) {
                        let taken = d.search.results.apply(tree, &edit);
                        d.take_off(&taken);
                    }
                }
                d.search.stage = Stage::Done;
                d.relist();
                d.search.progress.ended("Matching");
                let (groups, folders) = d.search.results.counts();
                let seconds = d.search.began.map_or(0.0, |b| b.elapsed().as_secs_f64());
                info!(
                    seconds,
                    groups,
                    folders,
                    hashes = d.search.results.hashes.len(),
                    read = d.search.read,
                    mb_s = d.search.read as f64 / 1e6 / seconds.max(1e-3),
                    unreadable = d.search.failed,
                    stages = d.search.progress.stages(),
                    footprint_mib = progress::footprint_mib(),
                    "the duplicates search finished"
                );
                true
            }
            Some(Polled::Running) => false,
            Some(Polled::GaveUp) | None => {
                d.search.matching = None;
                d.search.while_matching.clear();
                d.search.stage = Stage::Folders;
                false
            }
        },
        Stage::Done => false,
    }
}

/// Hands the size groups to the readers, largest first: those the search
/// had, run again, or new ones.
fn start(d: &mut Dupes, groups: Vec<Vec<Candidate>>, start: Option<&StartFinder>) {
    let mut finder = match d.search.finder.take().map(Ok).or_else(|| start.map(|s| s())) {
        Some(Ok(f)) => f,
        Some(Err(e)) => {
            warn!("can't start reading files for duplicates: {e}");
            d.search.unread = Some(Unread::CantStart(e.to_string()));
            d.search.stage = Stage::Done;
            return;
        }
        None => {
            d.search.unread = Some(Unread::OpenedFromFile);
            d.search.stage = Stage::Done;
            return;
        }
    };
    let mut groups = groups;
    if finder.spinning() {
        tss_duplicates::order::by_place(&mut groups);
    }
    d.search.out = groups.len();
    d.search.unsettled = d.search.bound;
    for g in groups {
        finder.give(Job::Group(g));
    }
    d.search.finder = Some(finder);
    d.search.stage = Stage::Hashing;
}

/// What the readers found since last asked; on to the folders once every
/// size group is in, and to matching them once their small files are.
///
/// What they found, and the next jobs, are each taken in or handed out for
/// at most half a slice of the interface's time: at 100,000 small files a
/// second the rest waits for the next pass, which comes at once
/// ([`Dupes::behind`]).
fn take_in(d: &mut Dupes, engine: &mut Engine, waker: Option<Waker>) -> bool {
    let Some(finder) = &mut d.search.finder else {
        return false;
    };
    d.search
        .progress
        .reading(d.search.stage.name(), finder.stats(), d.search.to_read);
    let slice = crate::jobs::BUDGET / 2;
    let began = std::time::Instant::now();
    let mut changed = false;
    while began.elapsed() < slice
        && let Some(f) = finder.try_found()
    {
        changed = true;
        match f {
            Found::Group { size, bound, result } => {
                d.search.out -= 1;
                d.search.unsettled = d.search.unsettled.saturating_sub(bound);
                d.search.failed += result.failed.len();
                d.search.results.add_groups(result.groups);
                match &mut d.last {
                    Some(last) => last.looked_at(size),
                    None => d.stale = true,
                }
            }
            Found::Hashed { hashed, failed } => {
                d.search.out -= 1;
                d.search.small_read += hashed.len() + failed.len();
                d.search.failed += failed.len();
                d.search.results.add_hashes(hashed);
            }
        }
    }
    // Small files are listed a few jobs ahead of the readers, from the tree
    // as it is now.
    if d.search.stage == Stage::Folders
        && let (Some(finder), Some(tree)) = (&mut d.search.finder, engine.tree())
    {
        let began = std::time::Instant::now();
        while d.search.out < tss_duplicates::AHEAD * finder.readers()
            && began.elapsed() < slice
            && let Some(job) = d.search.small.next_job(tree)
        {
            finder.give(Job::Whole(job));
            d.search.out += 1;
        }
    }
    if d.search.out == 0 && d.search.stage == Stage::Hashing {
        let read = d.search.finder.as_ref().map_or(0, Finder::read);
        info!(
            seconds = d.search.progress.ended("Hashing"),
            read_mb = read / 1_000_000,
            groups = d.search.results.counts().0,
            unreadable = d.search.failed,
            footprint_mib = progress::footprint_mib(),
            "duplicates: files of a size read"
        );
        let (top, min, files) = (d.top, d.min_size, d.search.results.files());
        d.search.finding = background::start_on("duplicates: finding folders", engine, waker, move |t, _| {
            let groups: Vec<Arc<Group>> = files.values().cloned().collect();
            Some(folders::running(t, top, &groups, min))
        });
        d.search.stage = Stage::Finding;
        return true;
    }
    if d.search.out == 0 && d.search.stage == Stage::Folders && d.search.small.is_empty() {
        if let Some(f) = d.search.finder.take() {
            (d.search.read, d.search.remembered) = (f.read(), f.stats().cache_hits);
        }
        info!(
            seconds = d.search.progress.ended("Folders"),
            read_mb = d.search.read / 1_000_000,
            hashes = d.search.results.hashes.len(),
            unreadable = d.search.failed,
            footprint_mib = progress::footprint_mib(),
            "duplicates: small files read, matching folders"
        );
        let (possible, hashes, same_layout) = (
            std::mem::take(&mut d.search.possible),
            d.search.results.take_hashes(),
            d.same_layout,
        );
        let files = d.search.results.files();
        d.search.matching = background::start_on("duplicates: matching folders", engine, waker, move |t, _| {
            let stored = tss_duplicates::StoredAs::of(files.values().map(|g| &**g));
            let groups = folders::folder_groups(t, &possible, &hashes, same_layout, &stored);
            Some(Matched::new(groups, hashes))
        });
        d.search.stage = Stage::Matching;
        changed = true;
    }
    changed
}
