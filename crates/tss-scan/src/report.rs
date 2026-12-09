//! What a scan logs as it goes (PLAN_responsive-interface.md, rule 6): every
//! few seconds, how fast it reads entries and folders, how many of its
//! threads are in a call to the kernel and how long each kind of call takes,
//! how many folders wait, and the process's CPU and disk; and a line when it
//! ends. So a slow scan says why: threads all in calls that each take long
//! are waiting on the disk or a slow file system; few threads in calls with
//! folders waiting are held back by handles, or, if they wait for room in
//! the queue, by whoever takes the entries; few in calls with none waiting
//! are at the tree's narrow end. Nothing logged names a folder.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tracing::info;
use tss_os::usage::Usage;

use crate::queue::Load;
use crate::worker::Standing;
use crate::{DirId, Slot};

/// While a scan runs, a line at most this often.
const EVERY: Duration = Duration::from_secs(5);

/// A scan of part of the tree ending sooner than this logs nothing: the
/// watch has many read again.
const QUIET: Duration = Duration::from_secs(2);

/// The calls, by [`crate::Operation`], as the log names them.
const KINDS: [&str; 3] = ["open", "list", "stat"];

/// What the workers have done, summed.
#[derive(Clone, Copy, Debug, Default)]
struct Done {
    standing: Standing,
    calls: [u64; 3],
    call_ns: [u64; 3],
    /// Entries read with `stat` instead of in bulk (macOS).
    stats_instead: u64,
    /// The queue to whoever takes the entries.
    queue: Load,
}

impl Done {
    fn now(standing: Standing, slots: &[Arc<Slot>], queue: Load) -> Done {
        let mut done = Done {
            standing,
            stats_instead: stats_instead(),
            queue,
            ..Done::default()
        };
        for s in slots {
            let (calls, ns) = s.counts();
            for k in 0..KINDS.len() {
                done.calls[k] += calls[k];
                done.call_ns[k] += ns[k];
            }
        }
        done
    }
}

#[cfg(target_os = "macos")]
fn stats_instead() -> u64 {
    crate::macos::stats_instead()
}

#[cfg(not(target_os = "macos"))]
fn stats_instead() -> u64 {
    0
}

/// A scan's log: when it began, and the last line's figures.
pub(crate) struct Report {
    began: (Instant, Option<Usage>, Load),
    last: (Instant, Done, Option<Usage>),
    threads: usize,
}

impl Report {
    /// A scan's log, its threads sending to a queue whose load is `queue`:
    /// one that may have carried other scans' entries before.
    pub fn new(threads: usize, queue: Load) -> Report {
        let (now, usage) = (Instant::now(), tss_os::usage::now());
        let last = Done {
            queue,
            ..Done::default()
        };
        Report {
            began: (now, usage, queue),
            last: (now, last, usage),
            threads,
        }
    }

    /// Logs where the scan stands, if a line is due: `standing`, the
    /// workers' `slots` and the `queue` they send to say.
    pub fn tick(&mut self, standing: Standing, slots: &[Arc<Slot>], queue: Load) {
        let now = Instant::now();
        if now.duration_since(self.last.0) < EVERY {
            return;
        }
        let (done, usage) = (Done::now(standing, slots, queue), tss_os::usage::now());
        let (then, was, used) = std::mem::replace(&mut self.last, (now, done, usage));
        let secs = now.duration_since(then).as_secs_f64();
        let per_s = |a: u64, b: u64| a.saturating_sub(b) as f64 / secs;
        let in_calls: f64 = (0..KINDS.len())
            .map(|k| per_s(done.call_ns[k], was.call_ns[k]) / 1e9)
            .sum();
        let each_us = |k: usize| {
            let n = done.calls[k].saturating_sub(was.calls[k]);
            (n > 0).then(|| done.call_ns[k].saturating_sub(was.call_ns[k]) as f64 / 1e3 / n as f64)
        };
        let busy_now = slots.iter().filter(|s| s.call().is_some()).count();
        let s = done.standing;
        info!(
            root = ?s.root,
            seconds = now.duration_since(self.began.0).as_secs_f64(),
            entries = s.entries,
            entries_s = per_s(s.entries, was.standing.entries),
            folders = s.folders,
            folders_s = per_s(s.folders, was.standing.folders),
            folders_found = s.found,
            folders_waiting = s.waiting,
            threads = self.threads,
            threads_working = s.workers,
            in_calls = in_calls,
            in_a_call_now = busy_now,
            open_us = each_us(0),
            list_us = each_us(1),
            stat_us = each_us(2),
            stats_s = per_s(done.calls[2], was.calls[2]),
            stats_instead = done.stats_instead,
            handles = s.handles,
            waiting_for_handles = s.at_cap,
            queued = done.queue.entries,
            waiting_for_room = done.queue.waited.saturating_sub(was.queue.waited).as_secs_f64() / secs,
            waiting_for_room_now = done.queue.senders_waiting,
            cpu_pct = usage.zip(used).map(|(u, w)| u.cpu.saturating_sub(w.cpu).as_secs_f64() / secs * 100.0),
            sys_pct = usage
                .zip(used)
                .map(|(u, w)| u.system.saturating_sub(w.system).as_secs_f64() / secs * 100.0),
            disk_mb_s = usage
                .zip(used)
                .and_then(|(u, w)| Some(u.disk_read?.saturating_sub(w.disk_read?) as f64 / 1e6 / secs)),
            footprint_mib = usage.map(|u| u.footprint >> 20),
            "scan: reading"
        );
    }

    /// The scan ended: logs what it did in all, unless it was a quick read
    /// of part of the tree.
    pub fn end(&self, standing: Standing, slots: &[Arc<Slot>], queue: Load, peak_handles: usize) {
        let took = self.began.0.elapsed();
        if standing.root != DirId::ROOT && took < QUIET {
            return;
        }
        let done = Done::now(standing, slots, queue);
        let usage = tss_os::usage::now();
        let secs = took.as_secs_f64();
        let each_us = |k: usize| (done.calls[k] > 0).then(|| done.call_ns[k] as f64 / 1e3 / done.calls[k] as f64);
        let used = usage.zip(self.began.1);
        info!(
            root = ?standing.root,
            seconds = secs,
            entries = standing.entries,
            entries_s = standing.entries as f64 / secs.max(1e-3),
            folders = standing.folders,
            threads = self.threads,
            opens = done.calls[0],
            lists = done.calls[1],
            stats = done.calls[2],
            open_us = each_us(0),
            list_us = each_us(1),
            stat_us = each_us(2),
            stats_instead = done.stats_instead,
            peak_handles,
            waited_for_room_s = done.queue.waited.saturating_sub(self.began.2.waited).as_secs_f64(),
            cpu_s = used.map(|(u, w)| u.cpu.saturating_sub(w.cpu).as_secs_f64()),
            sys_s = used.map(|(u, w)| u.system.saturating_sub(w.system).as_secs_f64()),
            disk_read_mb = used.and_then(|(u, w)| Some(u.disk_read?.saturating_sub(w.disk_read?) / 1_000_000)),
            footprint_mib = usage.map(|u| u.footprint >> 20),
            "scan: done"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portable::Portable;
    use crate::{Message, Scan, ScanOptions, Step};

    #[test]
    fn what_the_log_reports_is_what_the_scan_sent_and_every_folder_took_its_calls() {
        // Arrange: a folder of folders and files, on disk.
        let dir = tempfile::tempdir().expect("a temporary folder");
        for d in ["a/b/c", "a/d", "e"] {
            std::fs::create_dir_all(dir.path().join(d)).expect("folders");
            std::fs::write(dir.path().join(d).join("f.txt"), b"bytes").expect("a file");
        }
        let scan = Scan::new(Portable, dir.path().to_path_buf(), ScanOptions::default());
        let (mut entries, mut closed) = (0u64, 0u64);

        // Act: one worker, stepped to the end.
        let mut worker = scan.worker(1);
        while worker.step(&scan, &mut |m| match m {
            Message::Chunk { batch, .. } => entries += batch.len() as u64,
            Message::Close { .. } => closed += 1,
            _ => {}
        }) != Step::Done
        {}
        let done = Done::now(scan.standing(), &scan.slots(), Load::default());

        // Assert: the counts are the messages'; each of the six folders,
        // the root among them, was opened and listed, in calls that took
        // some time.
        let s = done.standing;
        assert_eq!((s.entries, s.folders, s.root), (entries, closed, DirId::ROOT));
        assert_eq!((closed, s.waiting), (6, 0));
        assert!(done.calls[0] >= closed && done.calls[1] >= closed, "{done:?}");
        assert!(done.call_ns[1] > 0, "{done:?}");
    }
}
