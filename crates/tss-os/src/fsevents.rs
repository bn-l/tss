//! macOS FSEvents stream wrapper with historical replay from a saved event id
//! (plan, section 10.2 & `PLAN_scan-cache-and-keys.md` §5).
//!
//! All `unsafe` CoreServices / CoreFoundation FFI lives here so `tss-watch`
//! remains 100% safe code.

use std::ffi::{CStr, OsStr, c_void};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use objc2_core_foundation as cf;
use objc2_core_services as fs;

/// Current host-wide FSEvents event id.
pub fn current_event_id() -> u64 {
    // SAFETY: `FSEventsGetCurrentEventId` takes no arguments and returns the current u64 event id.
    unsafe { fs::FSEventsGetCurrentEventId() }
}

/// The FSEvents history UUID for the volume holding `path`, or `None` on
/// volumes without an FSEvents history (e.g. network shares or virtual mounts).
pub fn volume_uuid(path: &Path) -> Option<String> {
    let dev = std::fs::metadata(path).ok()?.dev() as libc::dev_t;
    // SAFETY: `FSEventsCopyUUIDForDevice` accepts any `dev_t` and returns a retained CFUUID or null.
    let uuid = unsafe { fs::FSEventsCopyUUIDForDevice(dev) }?;
    let s = cf::CFUUID::new_string(None, Some(&uuid))?;
    Some(s.to_string())
}

/// Why FSEvents can't say what changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    /// The kernel dropped events before the system's service took them.
    KernelDropped,
    /// The service dropped events before this program took them.
    UserDropped,
    /// The events' numbers started over.
    IdsWrapped,
    /// The watched folder was moved, deleted or put in place.
    RootChanged,
}

impl Lost {
    /// What an event's flags say was lost, if anything was.
    fn of(flags: fs::FSEventStreamEventFlags) -> Option<Lost> {
        [
            (fs::kFSEventStreamEventFlagKernelDropped, Lost::KernelDropped),
            (fs::kFSEventStreamEventFlagUserDropped, Lost::UserDropped),
            (fs::kFSEventStreamEventFlagEventIdsWrapped, Lost::IdsWrapped),
            (fs::kFSEventStreamEventFlagRootChanged, Lost::RootChanged),
        ]
        .into_iter()
        .find_map(|(flag, lost)| (flags & flag != 0).then_some(lost))
    }
}

/// One notification delivered by an FSEvents stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A single directory's listing may have changed (directory-level FSEvents).
    Dir { path: PathBuf, id: u64 },
    /// A directory's entire subtree must be scanned again (`MustScanSubDirs`, `Mount`, `Unmount`).
    Subtree { path: PathBuf, id: u64 },
    /// Changes went by unsaid, so everything is to be read again.
    RescanAll { id: u64, lost: Lost },
    /// All historical events since the requested `since` cursor have been delivered.
    HistoryDone { id: u64 },
}

/// A running macOS FSEvents stream on its own CFRunLoop thread.
pub struct Stream {
    runloop: cf::CFRetained<cf::CFRunLoop>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

// SAFETY: `CFRunLoop` stop/wakeup calls are documented thread-safe by Apple.
unsafe impl Send for Stream {}

struct CallbackState {
    on_event: Box<dyn Fn(Event) + Send + 'static>,
}

struct SendRunLoop(cf::CFRetained<cf::CFRunLoop>);
// SAFETY: Moving a retained `CFRunLoop` reference to the owning thread to call `stop`/`wake_up` is thread-safe.
unsafe impl Send for SendRunLoop {}

struct SendStream(fs::FSEventStreamRef);
// SAFETY: `stream` is created and moved to the FSEvents thread before scheduling; only that thread touches it.
unsafe impl Send for SendStream {}

impl Stream {
    /// Starts a directory-level FSEvents stream watching `canonical_root`,
    /// replaying events after `since` (or starting at now when `since` is `None`).
    ///
    /// # Errors
    ///
    /// If `canonical_root` cannot be converted for CoreFoundation or the
    /// stream cannot be created or started.
    pub fn start(
        canonical_root: &Path,
        since: Option<u64>,
        latency: Duration,
        on_event: impl Fn(Event) + Send + 'static,
    ) -> io::Result<Stream> {
        let cf_path = path_to_cfstring(canonical_root)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path cannot be represented for FSEvents"))?;
        let paths: cf::CFRetained<cf::CFMutableArray<cf::CFString>> = cf::CFMutableArray::empty();
        paths.append(&cf_path);

        let state = Box::into_raw(Box::new(CallbackState {
            on_event: Box::new(on_event),
        }));
        let context = fs::FSEventStreamContext {
            version: 0,
            info: state.cast(),
            retain: None,
            release: Some(release_state),
            copyDescription: None,
        };
        let since_when = since.unwrap_or_else(current_event_id);
        let flags: fs::FSEventStreamCreateFlags =
            fs::kFSEventStreamCreateFlagNoDefer | fs::kFSEventStreamCreateFlagWatchRoot;

        // SAFETY: `paths` is a valid CFArray of CFString; `context` points to a heap-allocated
        // `CallbackState` whose ownership transfers to the stream via `release_state` on success.
        let stream = unsafe {
            fs::FSEventStreamCreate(
                cf::kCFAllocatorDefault,
                Some(callback),
                (&raw const context).cast_mut(),
                paths.as_opaque(),
                since_when,
                latency.as_secs_f64(),
                flags,
            )
        };
        if stream.is_null() {
            // SAFETY: stream creation failed, so `release_state` will not be called and we still own `state`.
            unsafe { release_state(state.cast()) };
            return Err(io::Error::other("FSEventStreamCreate returned null"));
        }

        let send_stream = SendStream(stream);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let (ready_tx, ready_rx) = mpsc::channel::<io::Result<SendRunLoop>>();

        let spawned = thread::Builder::new().name("tss-fsevents".into()).spawn(move || {
            // Ahead of the threads scanning: left waiting behind them, the
            // system's service drops events, and everything must be scanned
            // again. It only ever notes names, briefly.
            crate::priority::set_this_thread(crate::priority::Priority::Interactive);
            let send_stream = send_stream;
            let stream = send_stream.0;
            let Some(runloop) = cf::CFRunLoop::current() else {
                // SAFETY: `stream` was created above and never started; invalidate/release frees it and its context.
                unsafe {
                    fs::FSEventStreamInvalidate(stream);
                    fs::FSEventStreamRelease(stream);
                }
                let _ = ready_tx.send(Err(io::Error::other("no CFRunLoop on FSEvents thread")));
                return;
            };
            // SAFETY: `kCFRunLoopDefaultMode` is a constant global CFStringRef from CoreFoundation.
            let Some(mode) = (unsafe { cf::kCFRunLoopDefaultMode }) else {
                // SAFETY: same as above.
                unsafe {
                    fs::FSEventStreamInvalidate(stream);
                    fs::FSEventStreamRelease(stream);
                }
                let _ = ready_tx.send(Err(io::Error::other("missing kCFRunLoopDefaultMode")));
                return;
            };
            // SAFETY: `stream` is valid and owned exclusively by this thread; `runloop` is this thread's runloop.
            let started = unsafe {
                #[allow(deprecated)]
                fs::FSEventStreamScheduleWithRunLoop(stream, &runloop, mode);
                fs::FSEventStreamStart(stream)
            };
            if !started {
                // SAFETY: `stream` failed to start; clean up before exiting.
                unsafe {
                    fs::FSEventStreamInvalidate(stream);
                    fs::FSEventStreamRelease(stream);
                }
                let _ = ready_tx.send(Err(io::Error::other("FSEventStreamStart failed")));
                return;
            }
            if ready_tx.send(Ok(SendRunLoop(runloop))).is_err() {
                // SAFETY: receiver dropped; stop and release cleanly.
                unsafe {
                    fs::FSEventStreamStop(stream);
                    fs::FSEventStreamInvalidate(stream);
                    fs::FSEventStreamRelease(stream);
                }
                return;
            }
            while !stop_thread.load(Ordering::Acquire) {
                let res = cf::CFRunLoop::run_in_mode(Some(mode), 0.5, false);
                if res == cf::CFRunLoopRunResult::Finished {
                    break;
                }
            }
            // SAFETY: this thread exclusively owns `stream`; stop, invalidate, and release it.
            unsafe {
                fs::FSEventStreamStop(stream);
                fs::FSEventStreamInvalidate(stream);
                fs::FSEventStreamRelease(stream);
            }
        });

        let handle = match spawned {
            Ok(h) => h,
            Err(e) => {
                // SAFETY: thread failed to spawn so we still own `stream` (which owns `state`).
                unsafe {
                    fs::FSEventStreamInvalidate(stream);
                    fs::FSEventStreamRelease(stream);
                }
                return Err(e);
            }
        };

        match ready_rx.recv() {
            Ok(Ok(SendRunLoop(runloop))) => Ok(Stream {
                runloop,
                stop,
                thread: Some(handle),
            }),
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                let _ = handle.join();
                Err(io::Error::other("FSEvents thread exited before starting"))
            }
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.runloop.stop();
        self.runloop.wake_up();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

unsafe extern "C-unwind" fn release_state(info: *const c_void) {
    if !info.is_null() {
        // SAFETY: `info` was created with `Box::into_raw(Box::new(CallbackState { .. }))`
        // and Apple calls `release` once when the stream is deallocated.
        let state = unsafe { Box::from_raw(info.cast::<CallbackState>().cast_mut()) };
        // What it holds is the caller's to drop: a panic there mustn't go on
        // into the system's code, which has no way to unwind.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(state)));
    }
}

unsafe extern "C-unwind" fn callback(
    _stream_ref: fs::ConstFSEventStreamRef,
    info: *mut c_void,
    num_events: usize,
    event_paths: NonNull<c_void>,
    event_flags: NonNull<fs::FSEventStreamEventFlags>,
    event_ids: NonNull<fs::FSEventStreamEventId>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if info.is_null() {
            return;
        }
        // SAFETY: `info` is the live `CallbackState` owned by the stream until release;
        // CoreServices passes `num_events` C-string pointers, flags, and ids (without UseCFTypes).
        let state = unsafe { &*(info as *const CallbackState) };
        // SAFETY: `event_paths` is a `const char* const*` array of length `num_events`.
        let paths =
            unsafe { std::slice::from_raw_parts(event_paths.as_ptr().cast::<*const libc::c_char>(), num_events) };
        // SAFETY: `event_flags` has length `num_events`.
        let flags = unsafe { std::slice::from_raw_parts(event_flags.as_ptr(), num_events) };
        // SAFETY: `event_ids` has length `num_events`.
        let ids = unsafe { std::slice::from_raw_parts(event_ids.as_ptr(), num_events) };

        for i in 0..num_events {
            let f = flags[i];
            let id = ids[i];
            if f & fs::kFSEventStreamEventFlagHistoryDone != 0 {
                (state.on_event)(Event::HistoryDone { id });
                continue;
            }
            if let Some(lost) = Lost::of(f) {
                (state.on_event)(Event::RescanAll { id, lost });
                continue;
            }
            let raw_path = paths[i];
            if raw_path.is_null() {
                continue;
            }
            // SAFETY: each entry of `event_paths` is a NUL-terminated POSIX path string.
            let bytes = unsafe { CStr::from_ptr(raw_path) }.to_bytes();
            let path = PathBuf::from(OsStr::from_bytes(bytes));
            if f & (fs::kFSEventStreamEventFlagMustScanSubDirs
                | fs::kFSEventStreamEventFlagMount
                | fs::kFSEventStreamEventFlagUnmount)
                != 0
            {
                (state.on_event)(Event::Subtree { path, id });
            } else {
                (state.on_event)(Event::Dir { path, id });
            }
        }
    }));
}

fn path_to_cfstring(path: &Path) -> Option<cf::CFRetained<cf::CFString>> {
    if let Some(s) = path.to_str() {
        return Some(cf::CFString::from_str(s));
    }
    let url = cf::CFURL::from_file_path(path)?;
    url.file_system_path(cf::CFURLPathStyle::CFURLPOSIXPathStyle)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn dropped_events_come_flagged_to_scan_everything_below_too_and_are_told_apart() {
        // Arrange: as CoreServices documents them, a drop names who dropped
        // beside the flag that says to read all below again.
        let below = fs::kFSEventStreamEventFlagMustScanSubDirs;

        // Act, assert
        assert_eq!(
            Lost::of(below | fs::kFSEventStreamEventFlagKernelDropped),
            Some(Lost::KernelDropped)
        );
        assert_eq!(
            Lost::of(below | fs::kFSEventStreamEventFlagUserDropped),
            Some(Lost::UserDropped)
        );
        assert_eq!(
            Lost::of(below | fs::kFSEventStreamEventFlagRootChanged),
            Some(Lost::RootChanged)
        );
        assert_eq!(Lost::of(below), None, "a folder to read again, nothing lost");
    }

    #[test]
    fn replays_history_and_reports_file_growth_against_folder() {
        // Arrange: create a folder & file, take cursor, then append to file three levels down.
        let dir = tempfile::tempdir().expect("tempdir");
        let root = std::fs::canonicalize(dir.path()).expect("canonical");
        let deep = root.join("a/b/c");
        std::fs::create_dir_all(&deep).expect("deep");
        let file = deep.join("grow.bin");
        std::fs::write(&file, b"initial").expect("write");
        assert!(volume_uuid(&root).is_some());
        let cursor = current_event_id();

        // Act: grow the file after taking the cursor, then start a replay stream.
        std::fs::write(&file, b"initial plus more bytes").expect("grow");
        let (tx, rx) = mpsc::channel();
        let _stream = Stream::start(&root, Some(cursor), Duration::from_millis(50), move |ev| {
            let _ = tx.send(ev);
        })
        .expect("stream");

        let mut saw_deep = false;
        let mut saw_done = false;
        // The growth can come in the history or, where the system hasn't
        // stored it yet (as on GitHub's runners), just after it, live.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !(saw_done && saw_deep) && std::time::Instant::now() < deadline {
            if let Ok(ev) = rx.recv_timeout(Duration::from_millis(100)) {
                match ev {
                    Event::Dir { path, .. } | Event::Subtree { path, .. }
                        if path == deep || deep.starts_with(&path) =>
                    {
                        saw_deep = true;
                    }
                    Event::HistoryDone { .. } => saw_done = true,
                    _ => {}
                }
            }
        }

        // Assert
        assert!(saw_done, "HistoryDone should arrive");
        assert!(saw_deep, "growing a file must be reported against its folder");
    }
}
