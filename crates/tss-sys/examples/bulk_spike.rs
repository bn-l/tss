//! The phase 2 spike (plan, section 13): how fast `getattrlistbulk` reads a
//! whole tree at one thread count and buffer size, and whether it returns each
//! file's private size. Run it through `scripts/spike-bulk.sh`, which accepts
//! only fixture paths.
//!
//!   bulk_spike PATH THREADS BUFFER_KIB [--private-size]
//!
//! Prints one CSV line: threads, buffer KiB, private size asked, entries,
//! seconds, entries per second, files, files given a private size, folders
//! that couldn't be read.

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    macos::main()
}

#[cfg(not(target_os = "macos"))]
fn main() -> std::process::ExitCode {
    eprintln!("getattrlistbulk is macOS's.");
    std::process::ExitCode::from(2)
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::process::ExitCode;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::{Condvar, Mutex};
    use std::time::Instant;

    use tss_sys::bulk::{Directory, Kind};

    /// Folders waiting to be read, and how many workers are reading one.
    struct Queue {
        state: Mutex<(Vec<PathBuf>, usize)>,
        ready: Condvar,
    }

    #[derive(Default)]
    struct Counts {
        entries: AtomicU64,
        files: AtomicU64,
        private: AtomicU64,
        unreadable: AtomicU64,
    }

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().collect();
        let (Some(path), Some(Ok(threads)), Some(Ok(kib))) = (
            args.get(1),
            args.get(2).map(|a| a.parse::<usize>()),
            args.get(3).map(|a| a.parse::<usize>()),
        ) else {
            eprintln!("usage: bulk_spike PATH THREADS BUFFER_KIB [--private-size]");
            return ExitCode::from(2);
        };
        let private = args.get(4).is_some_and(|a| a == "--private-size");
        let queue = Queue {
            state: Mutex::new((vec![PathBuf::from(path)], 0)),
            ready: Condvar::new(),
        };
        let counts = Counts::default();
        let started = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..threads.max(1) {
                s.spawn(|| work(&queue, &counts, kib << 10, private));
            }
        });
        let seconds = started.elapsed().as_secs_f64();
        let entries = counts.entries.load(Relaxed);
        println!(
            "{threads},{kib},{private},{entries},{seconds:.3},{:.0},{},{},{}",
            entries as f64 / seconds,
            counts.files.load(Relaxed),
            counts.private.load(Relaxed),
            counts.unreadable.load(Relaxed)
        );
        ExitCode::SUCCESS
    }

    /// Takes folders off the queue and reads them, until none are left and
    /// no other worker can add more.
    fn work(queue: &Queue, counts: &Counts, buffer: usize, private: bool) {
        loop {
            let dir = {
                let mut state = queue.state.lock().expect("queue");
                loop {
                    if let Some(dir) = state.0.pop() {
                        state.1 += 1;
                        break dir;
                    }
                    if state.1 == 0 {
                        queue.ready.notify_all();
                        return;
                    }
                    state = queue.ready.wait(state).expect("queue");
                }
            };
            let children = read(&dir, counts, buffer, private);
            let mut state = queue.state.lock().expect("queue");
            state.0.extend(children);
            state.1 -= 1;
            queue.ready.notify_all();
        }
    }

    /// Reads one folder, counting its entries, and returns its subfolders.
    fn read(dir: &std::path::Path, counts: &Counts, buffer: usize, private: bool) -> Vec<PathBuf> {
        let mut children = Vec::new();
        let Ok(mut d) = Directory::open(dir, buffer, private) else {
            counts.unreadable.fetch_add(1, Relaxed);
            return children;
        };
        loop {
            match d.next_batch() {
                Ok(Some(batch)) => {
                    for entry in batch {
                        let Ok(e) = entry else {
                            counts.unreadable.fetch_add(1, Relaxed);
                            break;
                        };
                        counts.entries.fetch_add(1, Relaxed);
                        match e.kind {
                            Some(Kind::Dir) if !e.mount_point => children.push(dir.join(OsStr::from_bytes(e.name))),
                            Some(Kind::File) => {
                                counts.files.fetch_add(1, Relaxed);
                                if e.private_size.is_some() {
                                    counts.private.fetch_add(1, Relaxed);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Ok(None) => return children,
                Err(_) => {
                    counts.unreadable.fetch_add(1, Relaxed);
                    return children;
                }
            }
        }
    }
}
