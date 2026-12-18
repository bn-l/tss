//! Every job on the interface thread is timed (PLAN_responsive-interface.md,
//! rule 6). One over its budget is logged by name, at most once a second for
//! each name, and when the interface closes the log gets a summary of each.
//! Each job's time is also summed over a few seconds at a time
//! ([`take_window`]), so the log can say what the thread did when.
//!
//! The interface thread is the only one that records, so the record is the
//! thread's own. Each job keeps a histogram, not every time, so a tss left
//! open for days uses no more memory for this than one open for a minute.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use tracing::{info, warn};

/// What any one job on the interface thread may take (rule 1).
pub const BUDGET: Duration = Duration::from_millis(8);

/// Runs `job`, timing it as `name`.
pub fn timed<T>(name: &'static str, job: impl FnOnce() -> T) -> T {
    let began = Instant::now();
    let out = job();
    record(name, began.elapsed());
    out
}

/// The loop's time spent waiting for something to do, recorded as a job
/// that is never over budget: the rest of its time is busy.
pub const WAITING: &str = "waiting";

/// Records that the loop waited `took` for something to do.
pub fn waited(took: Duration) {
    record(WAITING, took);
}

/// Records that the job `name` took `took`, and logs it if it was over
/// [`BUDGET`].
pub fn record(name: &'static str, took: Duration) {
    JOBS.with_borrow_mut(|jobs| {
        let i = match jobs.iter().position(|j| j.name == name) {
            Some(i) => i,
            None => {
                jobs.push(Job::new(name));
                jobs.len() - 1
            }
        };
        jobs[i].add(took);
    });
}

/// What one job took since the last summary.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub name: &'static str,
    pub count: u64,
    pub p50: Duration,
    pub p99: Duration,
    pub max: Duration,
    /// All its runs together.
    pub total: Duration,
}

/// Each job's summary since the last, the longest in all first, and the
/// next begun. The window being summed ([`take_window`]) goes on as it was.
pub fn take() -> Vec<Summary> {
    let mut all: Vec<Summary> = JOBS.with_borrow_mut(|jobs| {
        jobs.iter_mut()
            .filter(|j| j.times.count > 0)
            .map(Job::take_summary)
            .collect()
    });
    all.sort_by_key(|s| std::cmp::Reverse(s.total));
    all
}

/// Each job's time and runs since the last window was taken, the longest
/// first, and a new window begun.
pub fn take_window() -> Vec<(&'static str, Duration, u64)> {
    JOBS.with_borrow_mut(|jobs| {
        let mut window: Vec<_> = jobs
            .iter_mut()
            .filter(|j| j.window_count > 0)
            .map(|j| {
                let taken = (j.name, j.window, j.window_count);
                (j.window, j.window_count) = (Duration::ZERO, 0);
                taken
            })
            .collect();
        window.sort_by_key(|&(_, took, _)| std::cmp::Reverse(took));
        window
    })
}

/// Logs each job's summary, and empties the record.
pub fn log() {
    let ms = |d: Duration| (d.as_secs_f64() * 1e4).round() / 10.0;
    for s in take() {
        info!(
            job = s.name,
            count = s.count,
            p50_ms = ms(s.p50),
            p99_ms = ms(s.p99),
            max_ms = ms(s.max),
            total_ms = ms(s.total),
            "time on the interface thread"
        );
    }
}

thread_local! {
    static JOBS: RefCell<Vec<Job>> = const { RefCell::new(Vec::new()) };
}

/// A slow job is logged at most this often for each name.
const SLOW_EVERY: Duration = Duration::from_secs(1);

struct Job {
    name: &'static str,
    times: Histogram,
    max: Duration,
    total: Duration,
    /// Its time and runs since the last window was taken.
    window: Duration,
    window_count: u64,
    /// When it was last logged as slow, and how many slow runs since went
    /// unlogged.
    slow_logged: Option<Instant>,
    slow_since: u64,
}

impl Job {
    fn new(name: &'static str) -> Job {
        Job {
            name,
            times: Histogram::default(),
            max: Duration::ZERO,
            total: Duration::ZERO,
            window: Duration::ZERO,
            window_count: 0,
            slow_logged: None,
            slow_since: 0,
        }
    }

    fn add(&mut self, took: Duration) {
        self.times.add(took);
        self.max = self.max.max(took);
        self.total += took;
        self.window += took;
        self.window_count += 1;
        if took <= BUDGET || self.name == WAITING {
            return;
        }
        if self.slow_logged.is_some_and(|at| at.elapsed() < SLOW_EVERY) {
            self.slow_since += 1;
            return;
        }
        warn!(
            job = self.name,
            ms = (took.as_secs_f64() * 1e4).round() / 10.0,
            more_since = self.slow_since,
            "a job held the interface thread up"
        );
        self.slow_logged = Some(Instant::now());
        self.slow_since = 0;
    }

    /// Its summary since the last, and the next begun.
    fn take_summary(&mut self) -> Summary {
        let times = std::mem::take(&mut self.times);
        Summary {
            name: self.name,
            count: times.count,
            p50: times.at(0.5),
            p99: times.at(0.99),
            max: std::mem::take(&mut self.max),
            total: std::mem::take(&mut self.total),
        }
    }
}

/// Times in microseconds, to within about 3%: the same number of buckets for
/// each doubling.
#[derive(Default)]
struct Histogram {
    buckets: Vec<u64>,
    count: u64,
}

/// Buckets per doubling, a power of two.
const STEPS: u64 = 32;

impl Histogram {
    fn add(&mut self, took: Duration) {
        let b = bucket(u64::try_from(took.as_micros()).unwrap_or(u64::MAX));
        if self.buckets.len() <= b {
            self.buckets.resize(b + 1, 0);
        }
        self.buckets[b] += 1;
        self.count += 1;
    }

    /// The time below which a share `q` of the times fall.
    fn at(&self, q: f64) -> Duration {
        let want = ((self.count as f64 * q).ceil() as u64).max(1);
        let mut seen = 0;
        for (b, &n) in self.buckets.iter().enumerate() {
            seen += n;
            if seen >= want {
                return Duration::from_micros(lowest(b));
            }
        }
        Duration::ZERO
    }
}

/// The bucket of a time of `us` microseconds.
fn bucket(us: u64) -> usize {
    if us < STEPS {
        return us as usize;
    }
    // How many times `us` halves before it is below 2 × STEPS.
    let shift = u64::from(63 - us.leading_zeros()) - STEPS.trailing_zeros() as u64;
    ((shift + 1) * STEPS + ((us >> shift) - STEPS)) as usize
}

/// The least time, in microseconds, bucket `b` holds.
fn lowest(b: usize) -> u64 {
    let b = b as u64;
    if b < STEPS {
        return b;
    }
    let shift = b / STEPS - 1;
    (STEPS + b % STEPS) << shift
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bucket_holds_the_times_from_its_lowest_up_to_the_next_ones() {
        // Arrange
        let times = [0, 1, 31, 32, 63, 64, 65, 127, 128, 1_000, 8_000, 3_600_000_000];

        // Act
        let found: Vec<(u64, u64, u64)> = times
            .iter()
            .map(|&us| (us, lowest(bucket(us)), lowest(bucket(us) + 1)))
            .collect();

        // Assert
        for (us, low, next) in found {
            assert!(low <= us, "{us} µs is in a bucket from {low}");
            assert!(us < next, "{us} µs is in a bucket below {next}");
            assert!(us - low <= us / 32 + 1, "{us} µs is within 3% of {low}");
        }
    }

    #[test]
    fn the_summary_gives_each_jobs_count_quantiles_and_total() {
        // Arrange
        let _ = take();
        for ms in 1..=100 {
            record("job", Duration::from_millis(ms));
        }
        record("other", Duration::from_micros(10));

        // Act
        let all = take();

        // Assert
        let job = &all[0];
        assert_eq!(job.name, "job", "the longest in all comes first");
        assert_eq!(job.count, 100);
        let near = |d: Duration, ms: f64| (d.as_secs_f64() * 1e3 - ms).abs() <= ms * 0.04;
        assert!(near(job.p50, 50.0), "p50 {:?}", job.p50);
        assert!(near(job.p99, 99.0), "p99 {:?}", job.p99);
        assert_eq!(job.max, Duration::from_millis(100));
        assert_eq!(job.total, Duration::from_millis(5050));
        assert_eq!(all[1].name, "other");
        assert!(take().is_empty(), "the record is emptied");
    }

    #[test]
    fn a_window_holds_each_jobs_time_since_the_last_one_the_longest_first() {
        // Arrange
        let _ = take();
        record("a", Duration::from_millis(3));
        let _ = take_window();
        record("a", Duration::from_millis(2));
        record("a", Duration::from_millis(2));
        record("b", Duration::from_millis(5));

        // Act
        let window = take_window();

        // Assert: only what came after the last window, and the whole
        // record's summary untouched by taking it.
        assert_eq!(
            window,
            [("b", Duration::from_millis(5), 1), ("a", Duration::from_millis(4), 2)]
        );
        assert!(take_window().is_empty());
        let all = take();
        assert_eq!(all.iter().find(|s| s.name == "a").map(|s| s.count), Some(3));
    }

    #[test]
    fn a_summary_logged_part_way_through_a_window_leaves_the_window_whole() {
        // Arrange: five seconds of a loop mostly waiting, the summary of
        // the last few minutes logged near their end.
        let _ = take();
        let _ = take_window();
        waited(Duration::from_millis(4_800));
        record("tick", Duration::from_millis(100));

        // Act
        log();
        waited(Duration::from_millis(100));
        let window = take_window();

        // Assert: the window still says the loop mostly waited, and the
        // next summary starts afresh.
        assert_eq!(
            window,
            [
                (WAITING, Duration::from_millis(4_900), 2),
                ("tick", Duration::from_millis(100), 1)
            ]
        );
        let after: Vec<_> = take().into_iter().map(|s| (s.name, s.count)).collect();
        assert_eq!(after, [(WAITING, 1)], "only what came after the summary");
    }
}
