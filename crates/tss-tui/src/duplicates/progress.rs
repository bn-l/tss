//! What the Duplicates search logs as it goes: each stage as it ends, with
//! how long it took and what it found, and every few seconds while files
//! are read, how fast, and what the readers spend their time on. So a slow
//! search says why: readers waiting on the disk show as many reads in
//! flight and an idle CPU; too little work for them shows as few readers
//! busy; the OS's own work on each file, as opening many small ones,
//! shows as CPU time spent in the kernel (`sys_pct`) and readers waiting
//! for a turn to open. Nothing logged names a file.

use std::time::{Duration, Instant};

use tracing::info;
use tss_duplicates::Stats;
use tss_os::usage::Usage;

/// While files are read, a line at most this often.
const EVERY: Duration = Duration::from_secs(5);

/// The search's clock, and the last reading of its readers.
#[derive(Debug)]
pub struct Progress {
    /// When the stage under way began.
    began: Instant,
    /// The last reading: when, the readers' counts, and the process's use.
    last: Option<(Instant, Stats, Option<Usage>)>,
    /// Each stage ended, and its seconds.
    took: Vec<(&'static str, f64)>,
}

impl Default for Progress {
    fn default() -> Progress {
        Progress {
            began: Instant::now(),
            last: None,
            took: Vec::new(),
        }
    }
}

/// The process's memory now, in MiB, for the line a stage logs as it ends:
/// so a jump between two of the memory log's lines shows which stage it
/// came in.
pub fn footprint_mib() -> Option<u64> {
    tss_os::usage::now().map(|u| u.footprint >> 20)
}

impl Progress {
    /// Stage `stage` ended: its seconds, noted, and the next one's clock
    /// started.
    pub fn ended(&mut self, stage: &'static str) -> f64 {
        let seconds = self.began.elapsed().as_secs_f64();
        self.took.push((stage, seconds));
        self.began = Instant::now();
        seconds
    }

    /// Each stage ended, and its seconds, as `Sizing 1.2s, Hashing 80.4s`.
    pub fn stages(&self) -> String {
        self.took
            .iter()
            .map(|(stage, s)| format!("{stage} {s:.1}s"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// While stage `stage` reads files: logs, every [`EVERY`], what the
    /// readers did since the last line, `stats` their counts now, of
    /// `to_read` bytes at most.
    pub fn reading(&mut self, stage: &'static str, stats: Stats, to_read: u64) {
        let now = Instant::now();
        if self.last.is_some_and(|(then, ..)| now.duration_since(then) < EVERY) {
            return;
        }
        let usage = tss_os::usage::now();
        let Some((then, was, used)) = self.last.replace((now, stats, usage)) else {
            return;
        };
        let secs = now.duration_since(then).as_secs_f64();
        let per_s = |n: u64| n as f64 / secs;
        // Average at once over the interval: calls in flight, readers busy.
        let at_once = |a: Duration, b: Duration| a.saturating_sub(b).as_secs_f64() / secs;
        let each_us =
            |t: Duration, was: Duration, n: u64| (n > 0).then(|| t.saturating_sub(was).as_secs_f64() * 1e6 / n as f64);
        let (opens, looks, reads) = (
            stats.opens - was.opens,
            stats.looks - was.looks,
            stats.reads - was.reads,
        );
        let mb = |b: u64| b as f64 / 1e6;
        let pct = |t: fn(&Usage) -> Duration| {
            usage
                .zip(used)
                .map(|(u, w)| t(&u).saturating_sub(t(&w)).as_secs_f64() / secs * 100.0)
        };
        let disk_mb_s = usage
            .zip(used)
            .and_then(|(u, w)| Some(mb(u.disk_read?.saturating_sub(w.disk_read?)) / secs));
        info!(
            stage,
            read_mb = mb(stats.read),
            to_read_mb = mb(to_read),
            mb_s = mb(stats.read - was.read) / secs,
            disk_mb_s,
            opens_s = per_s(opens),
            looks_s = per_s(looks),
            cache_hits_s = per_s(stats.cache_hits - was.cache_hits),
            cache_misses_s = per_s(stats.cache_misses - was.cache_misses),
            open_us = each_us(stats.open_time, was.open_time, opens),
            look_us = each_us(stats.look_time, was.look_time, looks),
            read_us = each_us(stats.read_time, was.read_time, reads),
            readers = stats.readers,
            readers_busy = at_once(stats.busy, was.busy),
            reads_in_flight = at_once(stats.read_time, was.read_time),
            opens_in_flight = at_once(stats.open_time, was.open_time),
            looks_in_flight = at_once(stats.look_time, was.look_time),
            waiting_to_open = at_once(stats.waited_to_open, was.waited_to_open),
            waiting_to_look = at_once(stats.waited_to_look, was.waited_to_look),
            jobs_left = stats.queued,
            cpu_pct = pct(|u| u.cpu),
            sys_pct = pct(|u| u.system),
            footprint_mib = usage.map(|u| u.footprint >> 20),
            "duplicates: reading"
        );
    }
}
