//! The interactive loop (plan, section 6.1). Each pass handles all pending
//! input first, so a key is never queued behind scan work; then applies the
//! scan's messages for at most 4 ms; then draws a frame if something visible
//! changed and a frame is due (PLAN_responsive-interface.md, 4): at once
//! after input, at most 10 a second while what is on screen changes, at
//! most 2 while changes show only in the path and status bars, and none
//! when nothing changes.
//! Between passes it sleeps on the scan's queue, which the thread reading
//! the keyboard wakes, so an idle tss uses no CPU; a loop going round and
//! round with nothing to do is logged and counted ([`Spin`]). Every job on
//! this thread is timed ([`crate::jobs`]).

use std::collections::VecDeque;
use std::io::{self, Stdout, Write, stdout};
use std::mem::ManuallyDrop;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, TryRecvError};
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, Event, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{self, BeginSynchronizedUpdate, EndSynchronizedUpdate};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::{debug, info, warn};
use tss_ingest::Finish;
use tss_scan::Message;
use tss_scan::queue::{self, Disconnected};

use base64::Engine as _;

use crate::app::{App, Request, Shown};
use crate::theme::Colours;
use crate::{frame, jobs};

/// The longest slice of scan work between looks at the keyboard.
const SLICE: Duration = Duration::from_millis(4);

/// While the tree changes what is on screen, a frame at most this often.
const SCAN_FRAME: f64 = 0.1;

/// While it changes only what the path and status bars show, at most this
/// often.
const ELSEWHERE_FRAME: f64 = 0.5;

/// More passes than this in a second that read no input, applied none of
/// the scan's messages, changed nothing and drew nothing, yet went straight
/// round again without waiting, are the loop spinning: a pass that works
/// takes milliseconds, and keys, frames and messages are fewer.
pub(crate) const SPIN_MOST: u32 = 1_000;

/// A wait shorter than this is going straight round again.
const NO_WAIT: Duration = Duration::from_millis(1);

/// Counts the loop's passes that did nothing and went straight round
/// again, a second at a time. More than [`SPIN_MOST`] in one is the loop
/// spinning, as when something says it is due at once and nothing then
/// sees to it: the log says so, with what woke it, and
/// [`crate::telemetry::Telemetry::spun`] counts it.
#[derive(Default)]
struct Spin {
    began: f64,
    idle: u32,
}

impl Spin {
    /// A pass ends; `idle` if it did nothing and is going straight round.
    fn pass(&mut self, app: &mut App, idle: bool) {
        if app.now - self.began >= 1.0 {
            self.began = app.now;
            self.idle = 0;
        }
        if !idle {
            return;
        }
        self.idle += 1;
        if self.idle == SPIN_MOST {
            app.telemetry.spun += 1;
            warn!(
                passes = SPIN_MOST,
                woken_for = app.next_wake().map(|(_, why)| why),
                "the interface loop is going round and round with nothing to do"
            );
        }
    }
}

/// The times of the jobs on the interface thread, and of the background
/// jobs, are logged this often, in seconds, and when the interface closes:
/// so a long session, or one killed, has them too.
const SUMMARY_EVERY: f64 = 300.0;

/// While a scan runs, or the thread is busy, a line this often, in
/// seconds, of what the interface thread did ([`Window`]).
const WINDOW: f64 = 5.0;

/// The interface thread's last few seconds, for the log: how busy it was
/// and with what, how fast it took in the scan's entries, and how many
/// waited for it. A scan whose threads wait for room in the queue while
/// this thread is busy is held back here, not by the disk.
struct Window {
    began: f64,
    applied: u64,
}

impl Window {
    /// Logs the last few seconds, if a line is due; `pending` holds the
    /// messages taken but not yet applied, and `queue` is how full the queue
    /// is behind them.
    fn tick(&mut self, app: &mut App, pending: &VecDeque<Message>, queue: queue::Load) {
        let secs = app.now - self.began;
        if secs < WINDOW {
            return;
        }
        let jobs = jobs::take_window();
        let applied = app.scanning_engine().progress().entries;
        let was = std::mem::replace(&mut self.applied, applied);
        self.began = app.now;
        let waited: f64 = jobs
            .iter()
            .filter(|j| j.0 == jobs::WAITING)
            .map(|j| j.1.as_secs_f64())
            .sum();
        let busy = (1.0 - waited / secs).clamp(0.0, 1.0);
        if !app.scanning() && busy < 0.2 {
            return;
        }
        let runs = |name: &str| jobs.iter().find(|j| j.0 == name).map_or(0, |j| j.2);
        let longest = jobs
            .iter()
            .filter(|j| j.0 != jobs::WAITING)
            .take(5)
            .map(|(name, took, n)| format!("{name} {:.0}ms/{n}", took.as_secs_f64() * 1e3))
            .collect::<Vec<_>>()
            .join(", ");
        let here: usize = pending
            .iter()
            .map(|m| match m {
                Message::Chunk { batch, .. } => batch.len(),
                _ => 1,
            })
            .sum();
        info!(
            seconds = secs,
            busy_pct = busy * 100.0,
            jobs = longest,
            applied_s = applied.saturating_sub(was) as f64 / secs,
            waiting_here = here,
            queued = queue.entries,
            scan_waiting_for_room = queue.senders_waiting,
            frames = runs("frame"),
            keys = runs("input"),
            "interface: the last few seconds"
        );
    }
}

/// Logs the times of every job since last logged, and counts afresh.
fn summarise() {
    jobs::log();
    crate::background::log();
}

/// Where the loop draws its frames and carries out what the interface asks
/// for: the terminal, or, in benchmarks and tests, a buffer in memory.
pub trait Surface {
    /// Draws one frame of `app`, whole.
    ///
    /// # Errors
    ///
    /// If it can't be drawn.
    fn draw(&mut self, app: &mut App) -> io::Result<()>;

    /// Carries out what `app` asked for that needs the terminal.
    ///
    /// # Errors
    ///
    /// If the terminal can't be given back after a shell.
    fn carry_out(&mut self, app: &mut App) -> io::Result<()>;
}

/// Runs the interface in the terminal until the user quits, applying the
/// scan's `messages` as they come.
///
/// # Errors
///
/// If the terminal can't be set up or drawn to.
pub fn run(mut app: App, messages: queue::Receiver) -> io::Result<()> {
    // The interface goes before the scan's threads, however many keep the
    // processor busy: they use it all, and a key is still answered at once.
    // Threads it starts don't take its priority.
    tss_os::priority::set_this_thread(tss_os::priority::Priority::Interactive);
    // Asked before the thread reading the keyboard starts, the terminal's
    // answer can't be read by it, so nothing waits for that thread to
    // pause, and the first frame is drawn in the theme found. A terminal
    // that says nothing at all in the wait, not even that it can't say
    // its colours, won't answer the keyboard query either: that one isn't
    // asked, rather than waited on too.
    let mut silent = false;
    if app.wants_colours() {
        let (colours, timed_out) = terminal_colours(app.over_ssh);
        app.colours_answered(colours);
        silent = timed_out;
    }
    let screen = Screen::open(app.mouse, !silent)?;
    let input = read_input(messages.waker())?;
    let events = input.events.clone();
    #[cfg(unix)]
    told_to_end(&app.signalled, messages.waker())?;
    let mut terminal = OnTerminal { screen, input };
    let ran = run_on(app, messages, &events, &mut terminal);
    summarise();
    ran.map(drop)
}

/// The loop: runs the interface on `surface` until the user quits or
/// `events`, the keyboard and mouse, can give no more, applying the scan's
/// `messages` as they come. Returns the interface as it ended.
///
/// # Errors
///
/// If `surface` fails, as a terminal does once its window is closed or the
/// connection to it drops: what was under way is wound down first, as when
/// the user quits.
pub fn run_on(
    mut app: App,
    messages: queue::Receiver,
    events: &Receiver<(Instant, Event)>,
    surface: &mut impl Surface,
) -> io::Result<App> {
    let start = Instant::now();
    let ran = go_round(&mut app, start, messages, events, surface);
    if let Err(e) = &ran {
        warn!("the terminal can't be drawn to any more; closing: {e}");
    }
    app.quitting();
    info!(seconds = start.elapsed().as_secs_f64(), "the interface closed");
    // The peak of the whole run, which the OS keeps.
    if let Some(usage) = tss_os::usage::now() {
        crate::telemetry::log("memory as the interface closed", &usage, None);
    }
    ran.map(|()| app)
}

/// Goes round the loop until it is to end.
fn go_round(
    app: &mut App,
    start: Instant,
    messages: queue::Receiver,
    events: &Receiver<(Instant, Event)>,
    surface: &mut impl Surface,
) -> io::Result<()> {
    let mut pending: VecDeque<Message> = VecDeque::new();
    let mut taken = Vec::new();
    let mut scan_open = true;
    let mut last_frame = f64::NEG_INFINITY;
    // What the tree's changes since the last frame show.
    let mut shown = Shown::Nothing;
    let mut timings = Timings::default();
    let mut summarised = 0.0;
    let mut window = Window {
        began: 0.0,
        applied: app.scanning_engine().progress().entries,
    };
    let mut spin = Spin::default();
    app.set_waker(messages.waker());
    if let Some(watch) = &app.watch {
        let waker = messages.waker();
        watch.wake_with(move || waker.wake());
    }
    loop {
        app.now = start.elapsed().as_secs_f64();
        if app.now - summarised >= SUMMARY_EVERY {
            summarised = app.now;
            summarise();
        }
        window.tick(app, &pending, messages.load());
        // Whether this pass did anything: read input, applied the scan's
        // messages, or changed the tree.
        let mut did = false;
        loop {
            match events.try_recv() {
                Ok((read, e)) => {
                    jobs::timed("input", || app.handle(&e));
                    timings.input(read, app.dirty);
                    did = true;
                }
                Err(TryRecvError::Empty) => break,
                // Nothing more can be read from the keyboard, so nothing
                // could ever quit: tss does now.
                Err(TryRecvError::Disconnected) => {
                    warn!("the keyboard can no longer be read; closing");
                    app.quit = true;
                    break;
                }
            }
        }
        if app.signalled.swap(false, Ordering::Relaxed) {
            info!("told to end by a signal: quitting, as q confirmed does");
            app.quit = true;
        }
        if app.quit {
            return Ok(());
        }
        surface.carry_out(app)?;
        // Told to end while a shell ran: seen to before anything is drawn.
        if app.signalled.load(Ordering::Relaxed) {
            continue;
        }
        // A shell, or the file manager, held the loop up for as long as it
        // ran: what follows goes by the clock as it is now.
        app.now = start.elapsed().as_secs_f64();
        jobs::timed("deleting", || crate::delete::poll(app));
        jobs::timed("replacing", || crate::duplicates::replacing::poll(app));
        crate::quitting::poll(app);
        // A big folder sorted aside, put in, may be the one on screen.
        if app.scanning_engine().take_aside() {
            shown = Shown::Screen;
        }
        // Each end is reported once, however soon after it started
        // (PLAN_responsive-interface.md, 5.1).
        if let Some(finish) = app.scanning_engine().take_finish() {
            let p = app.scanning_engine().progress();
            jobs::timed("scan finished", || app.scan_finished());
            // Only a scan of everything, not a snapshot opened (5.6).
            if finish == Finish::Everything {
                let (hard_linked, most_names) = app.tree().map_or((0, 0), tss_tree::Tree::hard_linked);
                // Since tss started, not how long this scan took: for a fresh
                // scan of everything, "scan: done" says that.
                info!(
                    since_start = start.elapsed().as_secs_f64(),
                    entries = p.entries,
                    unreadable = p.unreadable,
                    tree_bytes = app.tree().map_or(0, tss_tree::Tree::memory),
                    hard_linked,
                    most_names,
                    "the scan finished"
                );
            }
        }
        did |= jobs::timed("watch tick", || app.watch_tick());
        let slice = Instant::now();
        while slice.elapsed() < SLICE {
            if let Some(m) = pending.pop_front() {
                shown = shown.max(shown_by(app, &m));
                jobs::timed(kind(&m), || app.scanning_engine().apply(m));
                did = true;
                continue;
            }
            if !scan_open {
                break;
            }
            match messages.take(&mut taken, Duration::ZERO) {
                Err(Disconnected) => scan_open = false,
                Ok(()) if taken.is_empty() => break,
                Ok(()) => pending.extend(taken.drain(..)),
            }
        }
        // What is worked out from the tree follows its changes before
        // anything reads it: the frame, then the next pass's keys.
        jobs::timed("tick", || app.tick());
        shown = shown.max(app.changes_shown());
        // How long until a frame is due, if one is.
        let since = app.now - last_frame;
        let frame_in = match shown {
            _ if app.dirty => Some(0.0),
            Shown::Screen => Some(SCAN_FRAME - since),
            Shown::Elsewhere => Some(ELSEWHERE_FRAME - since),
            Shown::Nothing => None,
        };
        if frame_in.is_some_and(|d| d <= 0.0) {
            jobs::timed("frame", || surface.draw(app))?;
            timings.frame();
            last_frame = app.now;
            shown = Shown::Nothing;
            continue;
        }
        if !pending.is_empty() {
            continue;
        }
        let due_in = [frame_in, app.wake_in()].into_iter().flatten().reduce(f64::min);
        let wait = due_in.map_or(Duration::from_secs(3600), |d| Duration::from_secs_f64(d.max(0.0)));
        spin.pass(app, !did && wait < NO_WAIT);
        let waiting = Instant::now();
        if scan_open {
            let took = messages.take(&mut taken, wait);
            jobs::waited(waiting.elapsed());
            match took {
                Err(Disconnected) => scan_open = false,
                Ok(()) => pending.extend(taken.drain(..)),
            }
        } else {
            let got = events.recv_timeout(wait);
            jobs::waited(waiting.elapsed());
            match got {
                Ok((read, e)) => {
                    app.now = start.elapsed().as_secs_f64();
                    jobs::timed("input", || app.handle(&e));
                    timings.input(read, app.dirty);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }
}

/// A surface in memory, of a set size, that carries nothing out: the
/// loop's, in benchmarks and tests.
#[derive(Debug)]
pub struct Headless {
    buf: Buffer,
    /// When each frame was drawn.
    pub drawn: Vec<Instant>,
    /// When each pass of the loop was made.
    pub passes: Vec<Instant>,
    /// What the terminal says its colours are, when asked.
    colours: Option<Colours>,
}

impl Headless {
    pub fn new(area: Rect) -> Headless {
        Headless {
            buf: Buffer::empty(area),
            drawn: Vec::new(),
            passes: Vec::new(),
            colours: None,
        }
    }

    /// The same, saying its colours are `colours` when asked.
    pub fn saying(self, colours: Colours) -> Headless {
        Headless {
            colours: Some(colours),
            ..self
        }
    }

    /// The last frame drawn.
    pub fn buffer(&self) -> &Buffer {
        &self.buf
    }
}

impl Surface for Headless {
    fn draw(&mut self, app: &mut App) -> io::Result<()> {
        let area = self.buf.area;
        jobs::timed("frame build", || frame::render(app, &mut self.buf, area));
        self.drawn.push(Instant::now());
        Ok(())
    }

    fn carry_out(&mut self, app: &mut App) -> io::Result<()> {
        self.passes.push(Instant::now());
        for request in std::mem::take(&mut app.requests) {
            if let Request::Colours = request {
                app.colours_answered(self.colours);
            }
        }
        Ok(())
    }
}

/// The terminal, and the thread reading its keyboard and mouse.
struct OnTerminal {
    screen: Screen,
    input: Input,
}

impl Surface for OnTerminal {
    fn draw(&mut self, app: &mut App) -> io::Result<()> {
        self.screen.draw(app)?;
        // The test of the terminal given back after a panic, in a debug
        // build only.
        if cfg!(debug_assertions) && std::env::var_os("TSS_TEST_PANIC").is_some() {
            panic!("TSS_TEST_PANIC asked for a panic");
        }
        Ok(())
    }

    fn carry_out(&mut self, app: &mut App) -> io::Result<()> {
        carry_out(app, &mut self.screen, &self.input)
    }
}

/// How quickly the interface answers: from each key or click being read to
/// the end of the frame that shows its effect, recorded as the job "key to
/// frame".
#[derive(Debug, Default)]
struct Timings {
    /// The earliest input read and not yet answered by a frame.
    waiting: Option<Instant>,
}

impl Timings {
    /// Input read at `read` was handled; `drawing` if a frame is due for
    /// it. Only that input waits for a frame: a mouse moving over the
    /// screen, which the terminal reports at every step, asks for none.
    fn input(&mut self, read: Instant, drawing: bool) {
        if drawing {
            self.waiting = Some(self.waiting.map_or(read, |w| w.min(read)));
        }
    }

    /// A frame is on the terminal.
    fn frame(&mut self) {
        if let Some(read) = self.waiting.take() {
            jobs::record("key to frame", read.elapsed());
        }
    }
}

/// What applying `m` would show: the folder on screen changing, or only
/// the status bar's figures. A fresh scan of everything behind the tree
/// shows only there until it takes the tree's place.
fn shown_by(app: &App, m: &Message) -> Shown {
    let dir = match m {
        Message::Root { dir, .. }
        | Message::Chunk { dir, .. }
        | Message::Close { dir, .. }
        | Message::Stalled { dir, .. }
        | Message::Resumed { dir } => *dir,
        Message::Total { .. } => return Shown::Elsewhere,
    };
    match app.tree() {
        Some(tree) if app.incoming.is_none() => app.where_shown(tree, dir),
        _ => Shown::Elsewhere,
    }
}

/// Applying a scan message, as a job, by the message's kind.
fn kind(m: &Message) -> &'static str {
    match m {
        Message::Root { .. } => "apply root",
        Message::Chunk { .. } => "apply chunk",
        Message::Close { .. } => "apply close",
        Message::Stalled { .. } => "apply stalled",
        Message::Resumed { .. } => "apply resumed",
        Message::Total { .. } => "apply total",
    }
}

/// Reads the keyboard and mouse on a thread of its own, which only passes
/// events on and wakes the loop.
fn read_input(waker: queue::Waker) -> io::Result<Input> {
    let (send, events) = crossbeam_channel::unbounded();
    let paused = Arc::new(AtomicBool::new(false));
    let idle = Arc::new(AtomicBool::new(false));
    let (p, i) = (Arc::clone(&paused), Arc::clone(&idle));
    std::thread::Builder::new().name("tss-input".into()).spawn(move || {
        // A key is read at once, however busy the scan keeps the processor.
        tss_os::priority::set_this_thread(tss_os::priority::Priority::Interactive);
        // However the thread ends, it is idle from then on, so pausing
        // never waits for it.
        let _idle_at_end = SetOnDrop(Arc::clone(&i));
        let mut replies = crate::replies::Replies::default();
        loop {
            // Paused, it leaves the keyboard alone, to a shell.
            if p.load(Ordering::Acquire) {
                i.store(true, Ordering::Release);
                std::thread::sleep(POLL);
                continue;
            }
            i.store(false, Ordering::Release);
            let read = event::poll(POLL).and_then(|ready| ready.then(event::read).transpose());
            let typed = match read {
                Ok(Some(e)) => replies.pass(Instant::now(), e),
                Ok(None) => replies.quiet(),
                Err(e) => {
                    warn!("can't read the terminal: {e}");
                    return;
                }
            };
            if typed.is_empty() {
                continue;
            }
            for e in typed {
                if send.send(e).is_err() {
                    return;
                }
            }
            waker.wake();
        }
    })?;
    Ok(Input { events, paused, idle })
}

/// How long a terminal on another machine has to say its colours.
const COLOURS_OVER_SSH: Duration = Duration::from_secs(3);

/// How long the thread reading the keyboard waits at a time, so it notices
/// when it is paused.
const POLL: Duration = Duration::from_millis(50);

/// Sets its flag when dropped.
struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// The keyboard and mouse, as the thread reading them passes them on.
struct Input {
    /// Each event, with when it was read.
    events: Receiver<(Instant, Event)>,
    paused: Arc<AtomicBool>,
    /// The thread has seen it is paused.
    idle: Arc<AtomicBool>,
}

impl Input {
    /// Stops reading the keyboard, and waits until the thread has.
    fn pause(&self) {
        self.paused.store(true, Ordering::Release);
        while !self.idle.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn resume(&self) {
        self.paused.store(false, Ordering::Release);
    }
}

/// Sets `signalled` and wakes the loop when tss is told to end: SIGTERM, as
/// `kill` or a shutdown sends, or SIGHUP, as the terminal closes. Left to
/// itself, either ends tss at once, the terminal left as tss had set it,
/// and a delete or replace cut off part way.
#[cfg(unix)]
fn told_to_end(signalled: &Arc<AtomicBool>, waker: queue::Waker) -> io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGTERM};
    let mut signals = signal_hook::iterator::Signals::new([SIGTERM, SIGHUP])?;
    let signalled = Arc::clone(signalled);
    std::thread::Builder::new().name("tss-signals".into()).spawn(move || {
        for signal in signals.forever() {
            info!(signal, "told to end");
            signalled.store(true, Ordering::Relaxed);
            waker.wake();
        }
    })?;
    Ok(())
}

/// Runs `job`, which waits on a program of the system's, on a thread named
/// `name`, so the interface never waits for it. If it fails, the log says
/// it couldn't `what`, and the status bar says `failed` with the error, in
/// place of what the key said.
fn aside<E: std::fmt::Display>(
    app: &App,
    name: &str,
    what: &'static str,
    failed: &'static str,
    job: impl FnOnce() -> Result<(), E> + Send + 'static,
) {
    let (notes, waker) = (app.notes(), app.waker());
    let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
        if let Err(e) = job() {
            warn!("can't {what}: {}", tss_delete::logged(&e.to_string()));
            debug!("can't {what}: {e}");
            let said = tss_strings::fill(failed, &[("error", &e)]);
            if notes.send(said).is_ok()
                && let Some(w) = waker
            {
                w.wake();
            }
        }
    });
    if let Err(e) = spawned {
        warn!("can't start a thread to {what}: {e}");
    }
}

/// The programs that put what they are given on the clipboard, besides the
/// terminal, and what to run them with. tmux keeps to itself what a program
/// in it sends the terminal (OSC 52), unless set not to, but passes on what
/// it is handed. The desktop's own clipboard is the user's only at this
/// machine: macOS's pasteboard; elsewhere that of Wayland or X11, whichever
/// `env` says runs, through the first of its programs that `there` finds.
fn copiers(
    in_tmux: bool,
    over_ssh: bool,
    env: impl Fn(&str) -> bool,
    there: impl Fn(&str) -> bool,
) -> Vec<(&'static str, &'static [&'static str])> {
    let mut out: Vec<(&str, &[&str])> = Vec::new();
    if in_tmux {
        out.push(("tmux", &["load-buffer", "-w", "-"]));
    }
    if over_ssh {
        return out;
    }
    if cfg!(target_os = "macos") {
        out.push(("pbcopy", &[]));
    } else if cfg!(unix) {
        let wayland: &[(&str, &[&str])] = &[("wl-copy", &[])];
        let x11: &[(&str, &[&str])] = &[
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ];
        let desktop = [("WAYLAND_DISPLAY", wayland), ("DISPLAY", x11)];
        let programs = desktop
            .iter()
            .filter(|(shown, _)| env(shown))
            .flat_map(|(_, programs)| *programs);
        out.extend(programs.copied().find(|(program, _)| there(program)));
    }
    out
}

/// Whether a program named `program` is on the `PATH`.
fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|d| tss_os::fs::may_run(&d.join(program))))
}

/// Runs `program` with `args`, `text` its input, to its end.
fn give(program: &str, args: &[&str], text: &str) -> io::Result<()> {
    let mut command = std::process::Command::new(program);
    // macOS's takes its input's encoding from the locale: UTF-8, whatever
    // tss was started with. Elsewhere bytes are bytes, and the locale named
    // here may not be there.
    if cfg!(target_os = "macos") {
        command.env("LC_ALL", "en_US.UTF-8");
    }
    let mut child = command
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let given = child.stdin.take().map_or(Ok(()), |mut i| i.write_all(text.as_bytes()));
    // One that ends without reading it all says more by how it ended.
    let status = child.wait()?;
    if status.success() {
        given
    } else {
        Err(io::Error::other(format!("{program} ended with {status}")))
    }
}

/// Puts `text` on the clipboard with each of [`copiers`]: whatever the
/// terminal does with OSC 52, the paths are there to paste. It is said to
/// have failed only if none took it.
fn clipboard(text: String, app: &App) {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let copiers = copiers(set("TMUX"), app.over_ssh, set, on_path);
    if copiers.is_empty() {
        return;
    }
    let copy = move || {
        let mut failed = None;
        let mut taken = false;
        for (program, args) in copiers {
            match give(program, args, &text) {
                Ok(()) => taken = true,
                Err(e) => {
                    info!(program, "it didn't take what was copied: {e}");
                    failed = Some(e);
                }
            }
        }
        failed.filter(|_| !taken).map_or(Ok(()), Err)
    };
    let what = "put the paths on the clipboard";
    aside(app, "tss-copy", what, app.words.message.copy_failed, copy);
}

/// How waiting for a shell ended.
enum Shell {
    Ended,
    /// tss is to end itself, the shell told to.
    ToldToEnd,
}

/// How long a shell told to end has to, before tss ends without it.
const SHELL_ENDS_IN: Duration = Duration::from_secs(3);

/// The user's shell, as the environment `var` has it, else the system's.
/// `SHELL` is set on Windows only in a shell brought there from Unix, such
/// as Git's, whose user means it; but it may name a place only that shell
/// knows, as `/usr/bin/bash`, so it is taken only if it is `there`, with its
/// `.exe` or without, for Windows to run.
fn shell_of(
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
    there: impl Fn(&std::path::Path) -> bool,
) -> std::ffi::OsString {
    let set = |name: &str| var(name).filter(|v| !v.is_empty());
    if cfg!(windows) {
        let runs = |shell: &std::ffi::OsString| {
            let mut whole = shell.clone();
            whole.push(".exe");
            there(shell.as_ref()) || there(whole.as_ref())
        };
        set("SHELL")
            .filter(runs)
            .or_else(|| set("COMSPEC"))
            .unwrap_or_else(|| "cmd.exe".into())
    } else {
        set("SHELL").unwrap_or_else(|| "/bin/sh".into())
    }
}

/// Runs the user's shell in `dir` until it ends, or tss is `told` to. The
/// shell is told then too, as its terminal closing tells it, so whatever
/// runs in it is, another tss perhaps, and the terminal is tss's to give
/// back.
fn shell_in(dir: &std::path::Path, told: &AtomicBool) -> io::Result<Shell> {
    let shell = shell_of(|name| std::env::var_os(name), std::path::Path::is_file);
    info!("a shell opened");
    debug!(shell = %shell.to_string_lossy(), "a shell opened");
    let mut child = std::process::Command::new(&shell).current_dir(dir).spawn()?;
    while !told.load(Ordering::Relaxed) {
        if child.try_wait()?.is_some() {
            return Ok(Shell::Ended);
        }
        std::thread::sleep(POLL);
    }
    info!("told to end while a shell runs: it is told too");
    if let Err(e) = tss_os::processes::hang_up(&child) {
        info!("the shell can't be told to end: {e}");
    }
    let asked = Instant::now();
    while child.try_wait()?.is_none() && asked.elapsed() < SHELL_ENDS_IN {
        std::thread::sleep(POLL);
    }
    Ok(Shell::ToldToEnd)
}

/// Carries out what the app asked for that needs the terminal.
fn carry_out(app: &mut App, screen: &mut Screen, input: &Input) -> io::Result<()> {
    for request in std::mem::take(&mut app.requests) {
        match request {
            Request::Copy(text) => {
                // OSC 52: the terminal puts it on the clipboard, over ssh too.
                let encoded = base64::engine::general_purpose::STANDARD.encode(&text);
                let mut out = stdout();
                write!(out, "\x1b]52;c;{encoded}\x07")?;
                out.flush()?;
                // Not every terminal does, or allows it.
                clipboard(text, app);
            }
            Request::Reveal(path) => {
                // `open -R` returns once Finder has the request, which a
                // busy Finder takes its time over.
                let reveal =
                    move || opener::reveal(&path).inspect_err(|_| debug!(path = %path.display(), "can't reveal"));
                let failed = app.words.message.reveal_failed;
                aside(app, "tss-reveal", "reveal", failed, reveal);
            }
            Request::Colours => {
                // The answer comes back on the keyboard, so its thread
                // must not read it first.
                input.pause();
                let (colours, _) = terminal_colours(app.over_ssh);
                input.resume();
                app.colours_answered(colours);
            }
            Request::Shell(dir) => {
                input.pause();
                screen.suspend();
                let ran = shell_in(&dir, &app.signalled);
                if matches!(ran, Ok(Shell::ToldToEnd)) {
                    return Ok(());
                }
                screen.resume()?;
                input.resume();
                match ran {
                    Ok(_) => app.say(app.words.message.shell),
                    Err(e) => {
                        warn!("can't run a shell: {e}");
                        let said = tss_strings::fill(app.words.message.shell_failed, &[("error", &e)]);
                        app.say(said);
                    }
                }
            }
        }
    }
    Ok(())
}

/// The terminal's own text and background colours, asked for with OSC 10
/// and 11 (plan, section 6.4); none if it doesn't answer. And whether it
/// said nothing at all in the wait, longer for one on another machine: only
/// a terminal that answers nothing it is asked is ever waited on that long.
fn terminal_colours(over_ssh: bool) -> (Option<Colours>, bool) {
    let mut asked = terminal_colorsaurus::QueryOptions::default();
    if over_ssh {
        asked.timeout = COLOURS_OVER_SSH;
    }
    match terminal_colorsaurus::color_palette(asked) {
        Ok(palette) => {
            let rgb = |c: terminal_colorsaurus::Color| {
                let (r, g, b) = c.scale_to_8bit();
                crate::color::Rgb(r, g, b)
            };
            let colours = Colours {
                text: rgb(palette.foreground),
                background: rgb(palette.background),
            };
            info!(?colours, "the terminal said its colours");
            (Some(colours), false)
        }
        // Many terminals don't, which is no fault: Auto is then Dark, and
        // Light uses its own background.
        Err(e) => {
            info!("the terminal didn't say its colours: {e}");
            (None, matches!(e, terminal_colorsaurus::Error::Timeout(_)))
        }
    }
}

/// The terminal while the interface owns it: raw, on the alternate
/// screen, pastes marked, with clicks reported. It is given back as it was
/// when this is dropped, on a panic, and should tss be killed.
struct Screen {
    /// Never dropped: it would show the cursor again, as [`Screen`]'s own
    /// drop does, and panic if the terminal has gone.
    terminal: ManuallyDrop<Terminal<CrosstermBackend<Stdout>>>,
    kitty_keys: bool,
    mouse: bool,
    /// Given back for a while, to a shell: not to be given back again.
    suspended: bool,
    /// Gives it back should tss be killed, for as long as tss has it.
    #[cfg(unix)]
    minder: Option<minder::Minder>,
}

impl Screen {
    /// Takes the terminal; asks whether it has the kitty keyboard protocol
    /// only if `ask_keys`.
    fn open(mouse: bool, ask_keys: bool) -> io::Result<Screen> {
        terminal::enable_raw_mode()?;
        // From here, a step that fails gives back what the ones before it
        // took, as dropping a `Screen` does.
        let mut taken = Taken {
            kitty_keys: false,
            mouse: false,
            armed: true,
        };
        execute!(stdout(), terminal::EnterAlternateScreen)?;
        // Pasted text comes marked as such, so its letters are never taken
        // as keys: unmarked, a paste with `d` and `y` in it would trash.
        execute!(stdout(), EnableBracketedPaste)?;
        let terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
        if mouse {
            execute!(stdout(), ReportClicks)?;
            taken.mouse = true;
        }
        // The kitty keyboard protocol, where the terminal has it, is how
        // ⌘-keys reach tss: other terminals keep them (section 8.7).
        let kitty_keys = ask_keys && terminal::supports_keyboard_enhancement().unwrap_or(false);
        if kitty_keys {
            execute!(
                stdout(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )?;
            taken.kitty_keys = true;
        }
        let size = terminal.size()?;
        taken.armed = false;
        // The loop's own panic ends tss, so the terminal is given back. A
        // scan thread's is caught where it happens and tss goes on, so the
        // terminal stays as it is.
        let earlier = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().name() == Some("main") {
                give_back(&mut stdout(), kitty_keys, mouse);
                restore();
            }
            earlier(info);
        }));
        info!(
            width = size.width,
            height = size.height,
            kitty_keys,
            mouse,
            "the interface opened"
        );
        Ok(Screen {
            terminal: ManuallyDrop::new(terminal),
            kitty_keys,
            mouse,
            suspended: false,
            #[cfg(unix)]
            minder: minded(kitty_keys, mouse),
        })
    }

    /// Gives the terminal back for a while, as it was.
    fn suspend(&mut self) {
        self.suspended = true;
        // Hidden with each frame drawn; nothing else shows it again, and a
        // shell would be typed in without one.
        let _ = self.terminal.show_cursor();
        give_back(&mut stdout(), self.kitty_keys, self.mouse);
        restore();
        #[cfg(unix)]
        drop(self.minder.take());
    }

    /// Takes the terminal again after `suspend`, and redraws all of it.
    fn resume(&mut self) -> io::Result<()> {
        self.suspended = false;
        terminal::enable_raw_mode()?;
        execute!(stdout(), terminal::EnterAlternateScreen, EnableBracketedPaste)?;
        if self.mouse {
            execute!(stdout(), ReportClicks)?;
        }
        if self.kitty_keys {
            execute!(
                stdout(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )?;
        }
        #[cfg(unix)]
        {
            self.minder = minded(self.kitty_keys, self.mouse);
        }
        self.terminal.clear()
    }

    /// One frame, sent whole, so the terminal never shows half of it.
    fn draw(&mut self, app: &mut App) -> io::Result<()> {
        execute!(stdout(), BeginSynchronizedUpdate)?;
        let drawn = self.terminal.draw(|f| {
            let area = f.area();
            jobs::timed("frame build", || frame::render(app, f.buffer_mut(), area));
        });
        // Ended whether or not the frame went out, so the terminal never
        // waits on a frame that won't come.
        execute!(stdout(), EndSynchronizedUpdate)?;
        drawn.map(drop)
    }
}

/// What `Screen::open` has taken of the terminal so far, given back if it
/// fails part way.
struct Taken {
    kitty_keys: bool,
    mouse: bool,
    armed: bool,
}

impl Drop for Taken {
    fn drop(&mut self) {
        if self.armed {
            give_back(&mut stdout(), self.kitty_keys, self.mouse);
            restore();
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if self.suspended {
            return;
        }
        let _ = self.terminal.show_cursor();
        give_back(&mut stdout(), self.kitty_keys, self.mouse);
        restore();
    }
}

/// Gives the terminal back as raw mode and the alternate screen found it.
/// One that has gone, its window closed or its connection dropped, can't
/// be, nor told so: `ratatui::restore` prints why, which panics then, and
/// again in the panic's own hook, which ends tss there and then.
fn restore() {
    if let Err(e) = ratatui::try_restore() {
        info!("the terminal couldn't be given back: {e}");
    }
}

/// Turns off what `Screen::open` turned on, so the shell gets back the
/// terminal it had: a frame cut off part way is ended too.
fn give_back(out: &mut impl Write, kitty_keys: bool, mouse: bool) {
    let _ = execute!(out, EndSynchronizedUpdate, DisableBracketedPaste);
    if kitty_keys {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    if mouse {
        let _ = execute!(out, DisableMouseCapture);
    }
}

/// Has the terminal given back should tss be killed outright: all that
/// [`give_back`] and [`restore`] send it, and its own text colours, a frame
/// cut off part way having left tss's. Only raw mode stays, which a shell
/// ends itself after a program that was killed. Where it can't be had, tss
/// runs without.
#[cfg(unix)]
fn minded(kitty_keys: bool, mouse: bool) -> Option<minder::Minder> {
    let mut gives_back = Vec::new();
    give_back(&mut gives_back, kitty_keys, mouse);
    let _ = execute!(
        gives_back,
        crossterm::style::ResetColor,
        terminal::LeaveAlternateScreen,
        crossterm::cursor::Show
    );
    minder::Minder::start(&gives_back)
        .inspect_err(|e| warn!("nothing will give the terminal back should tss be killed: {e}"))
        .ok()
}

/// Asks the terminal to report clicks and the wheel, all that tss uses.
/// crossterm's `EnableMouseCapture` asks for every move of the mouse too,
/// each of which would wake the loop for nothing.
struct ReportClicks;

impl crossterm::Command for ReportClicks {
    fn write_ansi(&self, f: &mut impl std::fmt::Write) -> std::fmt::Result {
        // Presses and releases, the wheel's among them; then how each is
        // put, as crossterm has it: SGR, or else rxvt's.
        f.write_str("\x1b[?1000h\x1b[?1015h\x1b[?1006h")
    }

    // A console there reports the mouse whole or not at all.
    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        event::EnableMouseCapture.execute_winapi()
    }

    #[cfg(windows)]
    fn is_ansi_code_supported(&self) -> bool {
        event::EnableMouseCapture.is_ansi_code_supported()
    }
}

#[cfg(unix)]
mod minder;

#[cfg(test)]
mod tests;
