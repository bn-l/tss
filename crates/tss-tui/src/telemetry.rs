//! What tss logs of its own use of the machine as it runs (plan, section
//! 5.6). Its memory is read once a second, for the status bar, and logged
//! with what tss was doing at each new high, every quarter GiB above the
//! last one logged, and once a minute: so a peak in the log can be traced
//! to its cause. The OS's own record of the peak catches one between two
//! readings. Nothing logged names a file or folder.

use tracing::info;
use tss_os::usage::Usage;

/// Memory is read at most this often, in seconds.
const READ_EVERY: f64 = 1.0;

/// A line is logged at least this often while tss runs, in seconds.
const LOG_EVERY: f64 = 60.0;

/// A new high is logged once memory is this far above the last one logged.
const RISE: u64 = 256 << 20;

/// What tss was doing as its memory was read: the parts of it that hold
/// the most.
#[derive(Clone, Debug, Default)]
pub struct Doing {
    /// The tree's own count of its memory, and a fresh scan's behind it.
    pub tree: u64,
    pub fresh: Option<u64>,
    /// Jobs running on clones of the tree, which the tree's changes may
    /// make copy what they share.
    pub jobs: usize,
    pub scanning: bool,
    /// Entries in the tree.
    pub entries: u64,
    /// What the Duplicates tab holds, if it is open.
    pub duplicates: Option<String>,
}

/// The process's memory, read as tss runs.
#[derive(Debug)]
pub struct Telemetry {
    /// The last reading, and when it was taken, in the interface's seconds.
    last: Option<(f64, Usage)>,
    /// The footprint last logged as a high, and when a line was last
    /// logged.
    high: u64,
    logged: f64,
}

impl Default for Telemetry {
    /// The first reading is logged: where memory starts.
    fn default() -> Telemetry {
        Telemetry {
            last: None,
            high: 0,
            logged: f64::NEG_INFINITY,
        }
    }
}

impl Telemetry {
    /// The last reading.
    pub fn usage(&self) -> Option<Usage> {
        self.last.map(|(_, u)| u)
    }

    /// Reads the process's use of the machine at `now` if a second has
    /// passed since the last reading, and logs it with what `doing` says
    /// at a new high or once a minute. True if it was read.
    pub fn read(&mut self, now: f64, doing: impl FnOnce() -> Doing) -> bool {
        if self.last.is_some_and(|(at, _)| now - at < READ_EVERY) {
            return false;
        }
        let Some(usage) = tss_os::usage::now() else {
            return false;
        };
        self.last = Some((now, usage));
        let high = usage.footprint >= self.high.saturating_add(RISE);
        if high || now - self.logged >= LOG_EVERY {
            let what = if high { "memory: a new high" } else { "memory" };
            log(what, &usage, Some(&doing()));
            self.high = self.high.max(usage.footprint);
            self.logged = now;
        }
        true
    }
}

/// Logs `usage`, with what tss was doing if known, as `what`: what isn't
/// known is left out, not logged as nothing.
pub fn log(what: &str, usage: &Usage, doing: Option<&Doing>) {
    let mib = |b: u64| b >> 20;
    info!(
        footprint_mib = mib(usage.footprint),
        peak_mib = mib(usage.peak),
        resident_mib = mib(usage.resident),
        large_blocks_mib = tss_os::alloc::mapped().map(|b| mib(b as u64)),
        cpu_s = usage.cpu.as_secs_f64(),
        disk_read_mib = usage.disk_read.map(mib),
        tree_mib = doing.map(|d| mib(d.tree)),
        fresh_tree_mib = doing.and_then(|d| d.fresh).map(mib),
        jobs_on_clones = doing.map(|d| d.jobs),
        scanning = doing.map(|d| d.scanning),
        entries = doing.map(|d| d.entries),
        duplicates = doing.and_then(|d| d.duplicates.as_deref()),
        "{what}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_read_once_a_second_at_most_and_kept_for_the_status_bar() {
        // Arrange
        let mut t = Telemetry::default();
        let mut asked = 0;

        // Act: readings at 0 s, 0.5 s and 1.2 s.
        let read: Vec<bool> = [0.0, 0.5, 1.2]
            .into_iter()
            .map(|now| {
                t.read(now, || {
                    asked += 1;
                    Doing::default()
                })
            })
            .collect();

        // Assert: the first read and logged, where memory starts; the
        // second too soon to read; the third read, not logged, as memory
        // rose by less than a quarter GiB in under a minute.
        assert_eq!(read, [true, false, true]);
        assert!(t.usage().is_some_and(|u| u.footprint > 0));
        assert_eq!(asked, 1, "what tss was doing, asked for the first line only");
    }
}
