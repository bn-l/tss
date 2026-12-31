//! The interface's state, shared by every tab (plan, section 8.1): the
//! folder on screen and the item chosen in it, which every tab shows, and
//! what each key and click does.

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use tracing::{debug, info, warn};
use tss_config::settings::{NCDU_REVERSE, NCDU_SORT};
use tss_config::{NcduSort, Setting, Value};
use tss_ingest::{Change, Engine};
use tss_scan::DirId;
use tss_tree::{DirFlags, Tree};

use crate::background::{Pass, Polled, Running};
use crate::filter::{self, FilterState};
use crate::keys::{self, Action, Key, Scope};
use crate::model::View;
use crate::model::{self, Item};
use crate::ncdu::{self, ListOptions, ListState};
use crate::queued::Claims;
use crate::theme::{Look, Terminal, Theme};
use crate::{delete, errors, options, panes};
use tss_strings::Strings;

/// The tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Ncdu,
    Smart,
    Duplicates,
}

impl Tab {
    /// Every tab, numbered from 1 in this order.
    pub const ALL: [Tab; 3] = [Tab::Ncdu, Tab::Smart, Tab::Duplicates];

    pub fn label(self, words: &'static Strings) -> &'static str {
        match self {
            Tab::Ncdu => words.tab.ncdu,
            Tab::Smart => words.tab.smart,
            Tab::Duplicates => words.tab.duplicates,
        }
    }
}

/// Starts scans of folders again (plan, section 8.7). Their results come
/// through the interface's own queue.
pub trait Rescanner {
    /// An id no folder has had.
    fn fresh(&self) -> DirId;

    /// Has `path` scanned again, its root given `root`, by a thread of the
    /// rescanner's: starting a scan, or a thousand, takes the interface's no
    /// time. One that can't be scanned is closed, as one that can't be read.
    ///
    /// # Errors
    ///
    /// If there is no thread to ask: then nothing comes of it.
    fn start(&self, path: PathBuf, root: DirId) -> std::io::Result<()>;

    /// Reads `dirs` and what is below them before anything else waiting,
    /// the user being there (plan, section 4.5).
    fn focus(&self, dirs: &[DirId]);

    /// Reads folder `path`'s own attributes and its listing, for a change
    /// seen while watching (plan, section 10.4), on a thread of the
    /// rescanner's, never the interface's, and gives them to `done` there.
    fn list(&self, path: PathBuf, done: Listed);

    /// Starts a fresh scan of everything, into the same queue, for an
    /// engine of its own; later rescans take their ids from it. `estimate`
    /// is its total until it finds one.
    ///
    /// # Errors
    ///
    /// If the scan's threads can't start.
    fn everything(&self, estimate: Option<u64>) -> std::io::Result<Engine>;
}

/// A folder's own attributes and its listing, read for a change seen while
/// watching.
pub type Listing = std::io::Result<(tss_scan::RawEntry, tss_scan::EntryBatch)>;

/// Who a folder's listing is given to, on the thread that read it.
pub type Listed = Box<dyn FnOnce(Listing) + Send>;

/// A folder read again, and its listing; and which tree it was read for,
/// counted in trees that have taken the one before's place
/// ([`App::replaced`]).
type Read = (u64, DirId, std::io::Result<(tss_scan::RawEntry, tss_tree::Staged)>);

/// A folder being read again, on the rescanner's threads.
#[derive(Clone, Copy, Debug)]
struct Reading {
    /// When it was asked for, in the interface's seconds.
    since: f64,
    /// It has taken longer than [`STALL_SECS`], and has been reported.
    stalled: bool,
    /// Read as one that changed, counted as such while catching up; else
    /// read to put the folder on screen right, counted only if it had.
    changed: bool,
}

/// A folder read again that hasn't answered in this long is reported as
/// stuck, as a scan's is, on a hung mount: the stall timeout's default.
const STALL_SECS: f64 = 10.0;

/// A replay naming more folders than this, or than a tenth of the tree's
/// if that is more, is read as one fresh scan of everything instead
/// (PLAN_responsive-interface.md, section 5.5): reading 7,000 of a home's
/// 575,000 folders one by one is far less than scanning them all.
const REPLAY_MOST: usize = 5_000;

/// While catching up, the most folders at and below the one on screen
/// read again to put it right, nearest first, before the replay names
/// what changed there; below them, what the replay names there is read
/// as it comes.
const VERIFY_MOST: usize = 2_000;

/// Folders read again at once to put the folder on screen right: enough
/// to keep the readers busy, few enough that another folder opened goes
/// first soon after.
const VERIFY_AT_ONCE: usize = 32;

/// Changed folders are gathered this long before they are read again
/// together (plan, section 10.4).
const GATHER_SECS: f64 = 0.5;

/// A scan says so in the status bar only once it has run this long, in
/// seconds: one of a folder that changed is often over in a moment, and
/// saying so made the bar flash.
pub const SCANNING_SHOWN_AFTER: f64 = 1.0;

/// The most folders a focus names: the rest of a vast subtree inherits it
/// as it is read.
const FOCUS_MOST: usize = 10_000;

/// Something only the loop can do, since it owns the terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Leave the interface for a shell in this folder, and come back.
    Shell(PathBuf),
    /// Put this text on the clipboard, through the terminal (OSC 52) and
    /// what else reaches it from here.
    Copy(String),
    /// Show this item in the file manager.
    Reveal(PathBuf),
    /// Ask the terminal for its own text and background colours, for the
    /// Light theme (plan, section 6.4); the answer goes to
    /// [`App::colours_answered`].
    Colours,
}

/// Something open over the tabs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Overlay {
    /// The keys, scrolled down this many lines.
    /// The help, scrolled down `scroll` lines, listing only the keys that
    /// match `search`.
    Help { scroll: usize, search: String },
    /// The options, the cursor on this row.
    Options { row: usize },
    /// What couldn't be read, the cursor on this problem.
    Errors { row: usize },
    /// The delete dialog, and what it asks.
    Delete {
        summary: delete::Summary,
        asking: delete::Asking,
    },
    /// The filter, the cursor on this row.
    Filter { row: usize },
    /// The dialog replacing duplicates with clones or hard links.
    Replace(crate::duplicates::replacing::Plan),
    /// Asking whether to quit while a delete or replace runs.
    Quit,
    /// The delete or replace under way and those waiting, the cursor on
    /// this waiting one; `taken`, opened by a key pressed on nothing but
    /// what they act on.
    Queue { row: usize, taken: bool },
}

/// Where things were on screen in the last frame, for the mouse.
#[derive(Clone, Debug, Default)]
pub struct Regions {
    pub tabs: Vec<(u16, u16, Tab)>,
    /// Each folder of the breadcrumb: its first and last column.
    pub crumbs: Vec<(u16, u16, DirId)>,
    /// The list's rows, and the first one shown.
    pub list: Option<(Rect, usize)>,
    /// How many lines of the help the last frame's box showed.
    pub help_rows: u16,
    /// The status bar's unreadable count: its first and last column, and
    /// its row.
    pub unreadable: Option<(u16, u16, u16)>,
    /// The info panel, while it shows.
    pub info: Option<Rect>,
    /// How wide the last frame was.
    pub width: u16,
}

/// How many rows a notch of the wheel moves by.
const WHEEL_ROWS: usize = 3;

/// What the interface starts with.
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub look: Look,
    /// What the terminal can show.
    pub terminal: Terminal,
    /// The terminal is on another machine (`--ssh`): this one's clipboard
    /// and screen are nobody's here.
    pub over_ssh: bool,
    pub tab: Tab,
    pub list: ListOptions,
    /// Report the mouse.
    pub mouse: bool,
    /// Where a change made in the interface is saved: the config file,
    /// unless `--no-config` was given (plan, section 11.2).
    pub config: Option<PathBuf>,
    /// Nothing may be deleted or changed (`--read-only`).
    pub read_only: bool,
    /// The filter the command line gives.
    pub filter: tss_filter::Filter,
    /// Showing generated data (`--demo`): nothing on disk is touched, so
    /// the shell and the file manager aren't offered.
    pub demo: bool,
    /// Showing a tree read from a file (`-f`), which may describe another
    /// machine: nothing is changed, scanned again, or opened (plan,
    /// section 10.3).
    pub view_only: bool,
    /// The one tab shown (`--show-only`); none, every tab.
    pub show_only: Option<Tab>,
    /// How the Duplicates tab looks for copies.
    pub duplicates: crate::duplicates::Settings,
    /// The cleanup rules the Smart tab matches; none, it matches nothing.
    pub smart: Option<std::sync::Arc<tss_smart::Rules>>,
}

/// A mark on something in a folder being scanned again, kept by where it is
/// until the scan brings it back (plan, section 8.5): the folder and all
/// below it get new ids.
#[derive(Clone, Debug)]
struct Carried {
    /// The folder scanned again: its parent, and its name there.
    parent: DirId,
    name: Vec<u8>,
    /// The folders from below it down to the item's, by name.
    below: Vec<Vec<u8>>,
    /// The file, by name; none for a folder.
    file: Option<Vec<u8>>,
}

/// The folder on screen and the item chosen, which a scan of a folder at
/// or above them took away, kept by where they are until the scan brings
/// them back, as marks are: the view goes back to them, unless the user
/// has moved on meanwhile.
#[derive(Clone, Debug)]
struct Returning {
    cwd: Option<Carried>,
    selected: Option<Carried>,
}

/// Where a carried mark is, so far.
enum Found {
    Here(Item),
    /// Not yet: the scan may still bring it.
    NotYet,
    Gone,
}

/// What a change to the tree would show (PLAN_responsive-interface.md, 4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shown {
    #[default]
    Nothing,
    /// Only the path and status bars' figures.
    Elsewhere,
    /// What is on screen: the folder there, or the item chosen.
    Screen,
}

/// How long a message stays in the status bar, in seconds.
const MESSAGE_SECS: f64 = 3.0;

/// What a delete or replace did stays on the status bar this long, in
/// seconds, whatever is pressed but Esc.
const OUTCOME_SECS: f64 = 5.0;

/// After a scan of everything, tss rests this many times as long as it took
/// before it scans everything again by itself, the OS having lost track of
/// changes once more: at most a quarter of the time goes on it. `r` on the
/// top folder doesn't wait.
const REST: f64 = 3.0;

/// Something deleted, by its name's hash, as [`Item::File`] has a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Gone {
    Dir(u64),
    File(u64),
}

/// Told of the tree once a scan of everything or catching up has finished,
/// and a last time as tss quits: to save a snapshot. It's given a cheap
/// clone ([`Tree::share`]), so the snapshot is taken off the interface
/// thread (PLAN_responsive-interface.md, 3.4).
pub type Finished = Box<dyn FnMut(Tree, Settled)>;

/// Works out what the interface opens on: a saved scan to catch up from,
/// which can take seconds to read, or a fresh scan. It runs on a thread of
/// its own once the interface is on screen, so nothing comes before it. A
/// saved scan's folders, read first, it shows at once through what it is
/// given: an engine of them alone, numbered as the tree it opens on.
pub type Open = Box<dyn FnOnce(&dyn Fn(Engine)) -> std::io::Result<Opened> + Send>;

/// What the thread working out what the interface opens on sends it.
enum Stage {
    /// A saved scan's folders, without their files.
    Outline(Box<Engine>),
    Opened(Box<std::io::Result<Opened>>),
}

/// How far working out what the interface opens on has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opening {
    /// A fresh scan is about to start.
    Scan,
    /// A saved scan is being read.
    Saved,
    /// A saved scan's folders are shown, their files being read.
    Folders,
}

/// What [`Open`] gives the interface to show.
pub struct Opened {
    pub engine: Engine,
    /// Scans folders again, into the queue the interface reads.
    pub rescanner: Box<dyn Rescanner + Send>,
    /// For live updates, and to catch up with what changed since a saved
    /// scan; none with `--no-watch` and a fresh scan.
    pub watch: Option<tss_watch::Watch>,
    pub origin: Origin,
    /// Starts what fills the tree in, once the interface has taken it in:
    /// a fresh scan's threads, whose first messages would otherwise come
    /// before the tree they belong to.
    pub begin: Option<Box<dyn FnOnce() -> std::io::Result<()> + Send>>,
}

/// Where the tree [`Opened`] holds comes from.
pub enum Origin {
    /// A saved scan, up to date at `since` (seconds since 1970) and to the
    /// OS's change cursor `cursor`, catching up with what changed since;
    /// with `then_stop`, the watch stops once caught up (`--no-watch`).
    Saved { since: i64, cursor: u64, then_stop: bool },
    /// A fresh scan, started after the OS's change cursor was `cursor`.
    Scan { cursor: Option<u64> },
}

/// What [`Finished`] is told beside the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settled {
    /// tss is quitting.
    pub quitting: bool,
    /// The OS's change cursor the tree is up to date to, where the OS keeps
    /// one (macOS): what a snapshot records, to catch up from next time.
    pub cursor: Option<u64>,
}

/// Catching up with what changed since a snapshot was saved (plan, section
/// 10.2): the OS replays its changes, and the folders they name are read
/// again, before anything acts on the tree or saves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatchUp {
    /// When the snapshot's tree was up to date: seconds since 1970.
    pub since: i64,
    /// Folders read again so far.
    pub folders: usize,
    /// The OS has replayed all it kept.
    pub(crate) history_done: bool,
}

/// Two clicks this close together are a double click.
const DOUBLE_CLICK_SECS: f64 = 0.4;

/// A fresh scan's folders matched to the tree's: each of the tree's that it
/// has too, with its id there; and what the Duplicates tab lists, there.
#[derive(Default)]
struct Matched {
    to: HashMap<DirId, DirId>,
    copies: Option<crate::duplicates::Carried>,
}

pub struct App {
    pub engine: Engine,
    /// A fresh scan of everything behind the tree on screen, until it
    /// finishes and takes the tree's place: after the OS lost track of
    /// changes, or `r` on the top folder.
    pub incoming: Option<Engine>,
    /// The cursor to record once the fresh scan of everything takes the
    /// tree's place: taken as it started.
    incoming_cursor: Option<u64>,
    /// The fresh scan of everything has finished, and takes the tree's
    /// place once nothing acts on the tree's folders by their ids.
    incoming_done: bool,
    /// What tss deleted while a fresh scan of everything ran, by the folder
    /// that held it: that scan may have read it before, so it is taken out
    /// of the fresh tree as that takes the tree's place.
    gone_behind: HashMap<PathBuf, std::collections::HashSet<Gone>>,
    /// Folders tss itself changed while one ran, until each has been read
    /// again in the fresh tree ([`App::changed_behind`]).
    own_changes: std::collections::HashSet<PathBuf>,
    /// When the scan of everything under way began.
    whole_began: Option<f64>,
    /// How long the fresh scan of everything took, once it has finished,
    /// until it takes the tree's place.
    fresh_took: Option<f64>,
    /// Until when nothing scans everything again by itself: an OS that goes
    /// on losing track of changes would have it scanned back to back.
    rest_until: f64,
    /// The fresh scan of everything, finished, has its folders matched to
    /// the tree's on a worker before it takes the tree's place.
    adopting: Option<Running<Matched>>,
    /// Catching up with the changes since the snapshot on screen was saved.
    catch_up: Option<CatchUp>,
    /// The OS's change cursor the tree is up to date to.
    cursor: Option<u64>,
    /// The highest cursor among changes taken in but not yet in the tree.
    applying: Option<u64>,
    /// Told of the tree once each scan of everything finishes: to save a
    /// snapshot.
    finished: Option<Finished>,
    /// A scan of everything, or catching up, has finished since `finished`
    /// was last told: changes read in since are caught up with from the
    /// snapshot's cursor, so they aren't saved until tss quits.
    untold: bool,
    /// The OS's watch on the tree, for live updates (`--no-watch` none).
    pub watch: Option<tss_watch::Watch>,
    /// The watch is only there to catch up (`--no-watch`): it stops once
    /// caught up.
    watch_to_catch_up: bool,
    /// Wakes the loop: given to each fresh scan of everything as it starts.
    waker: Option<tss_scan::queue::Waker>,
    /// Folders seen changed, with when first seen, until read again.
    changed: HashMap<PathBuf, f64>,
    /// Folders whose whole subtree is to be read again, with when first
    /// seen: where the OS lost track of what changed below them.
    subtrees: HashMap<PathBuf, f64>,
    /// The OS lost track of changes anywhere: everything is to be scanned
    /// again.
    rescan_all: bool,
    /// Folders being read again, off the interface thread, and their
    /// listings as they come back (PLAN_responsive-interface.md, 3.3).
    reading: HashMap<DirId, Reading>,
    /// The search for files of one name that are another name of a file
    /// met with several ([`other_names`]).
    other_names: other_names::OtherNames,
    /// How many fresh scans of everything have taken the tree's place: a
    /// listing read for a tree since replaced names its folders by ids that
    /// mean others now, and is dropped.
    replaced: u64,
    /// Folders read while the OS replays what changed since a snapshot:
    /// all it replays happened before any was read, so each is read once.
    replay_read: std::collections::HashSet<DirId>,
    /// While the replay runs, the folders at and below the one on screen
    /// left to read again, nearest first, and the folder they were listed
    /// for: another opened lists its own instead.
    verify: (Option<DirId>, std::collections::VecDeque<DirId>),
    /// The folder on screen whose changes gathered were last looked
    /// through, to read at once those at or below it the replay named.
    priority_for: Option<DirId>,
    /// The replay named more folders than reading each is worth:
    /// everything is scanned again now, so what else it replays, all of
    /// it older, is dropped until it ends.
    replay_dropped: bool,
    listings: (crossbeam_channel::Sender<Read>, crossbeam_channel::Receiver<Read>),
    /// What a thread an action started says for the status bar once it
    /// knows, as the one putting paths on the clipboard does if it fails.
    notes: (crossbeam_channel::Sender<String>, crossbeam_channel::Receiver<String>),
    /// The info panel's breakdown by type and extension, for the folder it
    /// shows.
    pub info_breakdown: crate::below::Below<crate::info::Breakdown>,
    /// The folder the watch last followed, where it follows the screen.
    followed: Option<DirId>,
    /// A folded folder asked for, being scanned again: opened once back.
    reopen: Option<PathBuf>,
    pub theme: Theme,
    pub words: &'static Strings,
    pub look: Look,
    terminal: Terminal,
    pub tab: Tab,
    pub cwd: DirId,
    pub selected: Option<Item>,
    pub list: ListState,
    pub info: bool,
    pub overlay: Option<Overlay>,
    /// What the dialog open asks has been on screen: only then does a key
    /// confirm it. Keys typed ahead, `d` then `y` before any frame, confirm
    /// nothing.
    pub dialog_seen: Cell<bool>,
    /// How far what is open over the tabs is scrolled, the help apart.
    pub scroll: panes::Scroll,
    /// How far the info panel is, and the item that is for: another's
    /// starts at its top.
    pub info_scroll: panes::Scroll,
    pub(crate) info_of: Cell<Option<Item>>,
    /// Seconds since the interface started.
    pub now: f64,
    /// The process's memory, read once a second, for the status bar and
    /// the log (plan, section 5.6).
    pub telemetry: crate::telemetry::Telemetry,
    /// The room left on the volume of the folder on screen.
    pub space: crate::space::Space,
    /// What a key did, or why it couldn't, and when it was first drawn: its
    /// few seconds count from then, so one said as a shell or the file
    /// manager hands back, the loop's clock still where it was before, is
    /// seen for all of them.
    message: Option<(String, Option<f64>)>,
    /// What a delete or replace ended with, and when it was first drawn: on
    /// the status bar until a key is pressed, as after minutes of it a few
    /// seconds is easily missed; and for [`OUTCOME_SECS`] whatever is
    /// pressed, as the keys of someone moving about would have put it away
    /// unseen.
    outcome: Option<(String, Option<f64>)>,
    pub quit: bool,
    /// Told to end by a signal (SIGTERM, or SIGHUP as the terminal
    /// closes): tss quits as `q` confirmed does, a delete or replace under
    /// way stopping after the item in hand, and gives the terminal back.
    pub signalled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Asked to quit while a delete or replace ran: it is stopping after
    /// the item in hand, and tss quits once it has.
    pub stopping: bool,
    /// Deletes and replaces confirmed while another ran, each waiting its
    /// turn ([`crate::queued`]).
    pub(crate) queued: std::collections::VecDeque<crate::queued::Queued>,
    /// Folders a delete or replace needs scanned again, waiting for those
    /// still queued to be done ([`crate::queued::rescan_once_done`]).
    pub(crate) rescan_waiting: Vec<DirId>,
    pub regions: Regions,
    last_click: Option<(f64, u16, u16)>,
    /// Something changed that the next frame must show.
    pub dirty: bool,
    /// The step the tab bar's spinners were last drawn at.
    spun: u64,
    /// When the scan running began, in the interface's seconds.
    scanning_since: Option<(f64, u64)>,
    /// Where in the engine's feed the changes were last asked about
    /// ([`App::changes_shown`]).
    shown: Option<tss_ingest::Cursor>,
    config: Option<PathBuf>,
    /// Report the mouse.
    pub mouse: bool,
    /// The terminal is on another machine.
    pub over_ssh: bool,
    /// Items marked to act on together (plan, section 8.5).
    pub marks: BTreeSet<Item>,
    /// How many items the marks come to and their size, for the marks and
    /// the tree as they were: finding a file among its folder's takes time.
    marked_sum: Cell<Option<MarkedSum>>,
    /// For the loop to carry out.
    pub requests: Vec<Request>,
    rescanner: Option<Box<dyn Rescanner>>,
    pub read_only: bool,
    /// How deleting is set up; none, nothing can be deleted.
    pub changes: Option<delete::Changes>,
    /// The items of the delete dialog open, their identity on disk being
    /// captured.
    pub capturing: Option<std::sync::mpsc::Receiver<delete::Checked>>,
    /// A deletion under way.
    pub deleting: Option<delete::Deleting>,
    /// Duplicates being replaced, while they are.
    pub replacing: Option<crate::duplicates::replacing::Replacing>,
    pub filter: FilterState,
    pub demo: bool,
    pub view_only: bool,
    /// Marks in folders being scanned again, until they come back.
    carried: Vec<Carried>,
    /// The view a scan of a folder at or above it took away, to go back to.
    returning: Option<Returning>,
    pub show_only: Option<Tab>,
    /// The Smart tab.
    pub smart: crate::smart::Smart,
    /// The Duplicates tab, once opened.
    pub dupes: Option<crate::duplicates::Dupes>,
    pub dupes_settings: crate::duplicates::Settings,
    /// Starts its readers; none, it reads nothing.
    pub start_finder: Option<crate::duplicates::StartFinder>,
    /// Writes the settings changed here to the config file, once one is.
    saver: Option<crate::saving::Saver>,
    /// The terminal has been asked for its colours: once is enough, whether
    /// or not it answered.
    colours_asked: bool,
    /// What the interface opens on, to work out once it is on screen.
    open: Option<Open>,
    /// It, being worked out.
    opening: Option<crossbeam_channel::Receiver<Stage>>,
    /// A saved scan's folders are shown, their files still being read.
    outlined: bool,
    /// Keys or the mouse were used while they were.
    used_outline: bool,
    /// A saved scan is there to open: the status bar says so meanwhile.
    opening_saved: bool,
    /// A frame has been drawn.
    pub(crate) drawn: bool,
}

impl App {
    pub fn new(engine: Engine, options: Options) -> App {
        let terminal = options.terminal;
        let dated = tss_os::added::KEPT && !options.demo && !options.view_only;
        let list = ListState::new(options.list, dated);
        let mut app = App {
            engine,
            incoming: None,
            incoming_cursor: None,
            incoming_done: false,
            gone_behind: HashMap::new(),
            own_changes: std::collections::HashSet::new(),
            whole_began: None,
            fresh_took: None,
            rest_until: 0.0,
            adopting: None,
            catch_up: None,
            cursor: None,
            applying: None,
            finished: None,
            untold: true,
            watch: None,
            watch_to_catch_up: false,
            waker: None,
            changed: HashMap::new(),
            subtrees: HashMap::new(),
            reading: HashMap::new(),
            other_names: other_names::OtherNames::default(),
            replaced: 0,
            replay_read: std::collections::HashSet::new(),
            verify: (None, std::collections::VecDeque::new()),
            priority_for: None,
            replay_dropped: false,
            listings: crossbeam_channel::unbounded(),
            notes: crossbeam_channel::unbounded(),
            rescan_all: false,
            info_breakdown: crate::below::Below::default(),
            followed: None,
            reopen: None,
            theme: Theme::new(options.look, terminal),
            words: Strings::for_terminal(terminal.ascii),
            look: options.look,
            terminal,
            tab: options.tab,
            cwd: DirId::ROOT,
            selected: None,
            list,
            info: false,
            overlay: None,
            dialog_seen: Cell::new(false),
            scroll: panes::Scroll::default(),
            info_scroll: panes::Scroll::default(),
            info_of: Cell::new(None),
            now: 0.0,
            telemetry: crate::telemetry::Telemetry::default(),
            space: crate::space::Space::default(),
            message: None,
            outcome: None,
            quit: false,
            signalled: std::sync::Arc::default(),
            stopping: false,
            queued: std::collections::VecDeque::new(),
            rescan_waiting: Vec::new(),
            regions: Regions::default(),
            last_click: None,
            dirty: true,
            spun: 0,
            scanning_since: None,
            shown: None,
            config: options.config,
            mouse: options.mouse,
            over_ssh: options.over_ssh,
            marks: BTreeSet::new(),
            marked_sum: Cell::new(None),
            requests: Vec::new(),
            rescanner: None,
            read_only: options.read_only,
            changes: None,
            capturing: None,
            deleting: None,
            replacing: None,
            filter: FilterState::new(options.filter),
            demo: options.demo,
            view_only: options.view_only,
            carried: Vec::new(),
            returning: None,
            show_only: options.show_only,
            smart: crate::smart::Smart::new(options.smart.clone()),
            dupes: None,
            dupes_settings: options.duplicates.clone(),
            start_finder: None,
            saver: None,
            colours_asked: false,
            open: None,
            opening: None,
            opening_saved: false,
            outlined: false,
            used_outline: false,
            drawn: false,
        };
        if let Some(only) = app.show_only {
            app.tab = only;
        }
        app.share_order();
        app
    }

    /// The tabs shown, numbered from 1 in this order: the one `--show-only`
    /// names, or every one.
    pub fn tabs(&self) -> Vec<Tab> {
        match self.show_only {
            Some(only) => vec![only],
            None => Tab::ALL.to_vec(),
        }
    }

    /// The same interface, its tree up to date to the OS's change cursor
    /// `cursor`: taken before the scan started.
    pub fn with_cursor(mut self, cursor: Option<u64>) -> App {
        self.cursor = cursor;
        self
    }

    /// The same interface showing a snapshot's tree, up to date at `since`
    /// (seconds since 1970) and to the OS's change cursor `cursor`, while
    /// its watch, started from that cursor, replays what changed since.
    /// With `then_stop`, the watch stops once caught up (`--no-watch`).
    pub fn catching_up(mut self, since: i64, cursor: u64, then_stop: bool) -> App {
        self.catch_up_from(since, cursor, then_stop);
        self
    }

    fn catch_up_from(&mut self, since: i64, cursor: u64, then_stop: bool) {
        self.catch_up = Some(CatchUp {
            since,
            folders: 0,
            history_done: false,
        });
        self.cursor = Some(cursor);
        self.watch_to_catch_up = then_stop;
    }

    /// The same interface, on nothing until `open` has worked out what it
    /// opens on, which it starts doing once the interface is on screen.
    /// With `saved`, a saved scan is there to open, and the status bar
    /// says so meanwhile.
    pub fn opening(mut self, open: Open, saved: bool) -> App {
        self.open = Some(open);
        self.opening_saved = saved;
        self
    }

    /// How far working out what the interface opens on has got, until it
    /// has.
    pub fn still_opening(&self) -> Option<Opening> {
        if self.open.is_none() && self.opening.is_none() {
            None
        } else if self.outlined {
            Some(Opening::Folders)
        } else if self.opening_saved {
            Some(Opening::Saved)
        } else {
            Some(Opening::Scan)
        }
    }

    /// Once a frame is on screen, starts working out what the interface
    /// opens on, on a thread of its own; takes in what it sends, as it
    /// sends it.
    fn open_once_drawn(&mut self) {
        if self.drawn
            && let Some(open) = self.open.take()
        {
            let (give, take) = crossbeam_channel::unbounded();
            let waker = self.waker();
            let started = std::thread::Builder::new().name("tss-open".into()).spawn(move || {
                let send = |stage| {
                    let _ = give.send(stage);
                    if let Some(w) = &waker {
                        w.wake();
                    }
                };
                let got = open(&|outline| send(Stage::Outline(Box::new(outline))));
                send(Stage::Opened(Box::new(got)));
            });
            match started {
                Ok(_) => self.opening = Some(take),
                Err(e) => self.opened(Err(e)),
            }
        }
        loop {
            let stage = match self.opening.as_ref().map(crossbeam_channel::Receiver::try_recv) {
                None | Some(Err(crossbeam_channel::TryRecvError::Empty)) => return,
                Some(Ok(stage)) => stage,
                // The thread panicked, as the panic hook has logged: as it
                // would have before the interface opened, tss ends.
                Some(Err(crossbeam_channel::TryRecvError::Disconnected)) => {
                    panic!("what tss opens on couldn't be worked out")
                }
            };
            match stage {
                Stage::Outline(engine) => self.outlined(*engine),
                Stage::Opened(got) => {
                    self.opening = None;
                    let untouched = std::mem::take(&mut self.outlined) && !std::mem::take(&mut self.used_outline);
                    self.opened(*got);
                    // On its top row, as it would have opened with no
                    // folders shown first, unless someone moved meanwhile.
                    if untouched {
                        self.selected = None;
                    }
                    return;
                }
            }
        }
    }

    /// Shows a saved scan's folders, `engine`'s, while their files are
    /// read in: the tree that comes next numbers them as it does.
    fn outlined(&mut self, engine: Engine) {
        self.engine = engine;
        self.outlined = true;
        if let Some(waker) = self.waker() {
            self.set_waker(waker);
        }
        self.shown = None;
        self.dirty = true;
    }

    /// Takes in what the interface opens on: the tree, and what keeps it
    /// up to date.
    fn opened(&mut self, got: std::io::Result<Opened>) {
        self.dirty = true;
        let opened = match got {
            Ok(opened) => opened,
            Err(e) => {
                warn!("can't open the folder: {e}");
                self.say(e.to_string());
                return;
            }
        };
        self.engine = opened.engine;
        self.rescanner = Some(opened.rescanner);
        self.watch = opened.watch;
        match opened.origin {
            Origin::Saved {
                since,
                cursor,
                then_stop,
            } => self.catch_up_from(since, cursor, then_stop),
            // Numbered afresh: nothing shown or marked of a saved scan's
            // folders, if they were, is the same folder in it.
            Origin::Scan { cursor } => {
                self.whole_began = (!self.engine.is_finished()).then_some(self.now);
                self.cursor = cursor;
                self.cwd = DirId::ROOT;
                self.selected = None;
                self.marks.clear();
            }
        }
        // What wakes the loop, given to what is new.
        if let Some(waker) = self.waker() {
            self.set_waker(waker.clone());
            if let Some(watch) = &self.watch {
                watch.wake_with(move || waker.wake());
            }
        }
        self.shown = None;
        if let Some(begin) = opened.begin
            && let Err(e) = begin()
        {
            warn!("can't start the scan: {e}");
            self.say(e.to_string());
        }
    }

    /// Where catching up with a snapshot's changes has got to, while it
    /// does.
    pub fn catch_up(&self) -> Option<CatchUp> {
        self.catch_up
    }

    /// The same interface, telling `finished` of each scan's tree once it
    /// finishes.
    pub fn on_finished(mut self, finished: Finished) -> App {
        self.finished = Some(finished);
        self
    }

    /// The same interface, giving `waker` to each fresh scan of
    /// everything it starts, so the loop wakes for it.
    pub fn set_waker(&mut self, waker: tss_scan::queue::Waker) {
        self.engine.interactive(waker.clone());
        if let Some(incoming) = &mut self.incoming {
            incoming.interactive(waker.clone());
        }
        self.waker = Some(waker);
    }

    /// What wakes the loop, for work done elsewhere to say it is done.
    pub(crate) fn waker(&self) -> Option<tss_scan::queue::Waker> {
        self.waker.clone()
    }

    /// The engine the scan's messages go to: the fresh scan of everything
    /// behind the tree on screen, or the tree on screen.
    pub fn scanning_engine(&mut self) -> &mut Engine {
        self.incoming.as_mut().unwrap_or(&mut self.engine)
    }

    /// The scan has finished, or a change has been read in: a fresh scan
    /// of everything takes the tree's place, and whoever asked is told of
    /// the tree once a scan of everything, or catching up, has finished.
    pub fn scan_finished(&mut self) {
        let took = self.whole_began.take().map(|began| self.now - began);
        if let Some(took) = took {
            self.rest_until = self.now + REST * took;
        }
        if self.incoming.is_some() {
            self.fresh_took = took.or(self.fresh_took);
            self.incoming_done = true;
            if self.acting() {
                info!(
                    "the fresh scan of everything finished; it takes the tree's place once the dialog or job on it ends"
                );
            }
            self.adopt_once_free();
            return;
        }
        self.settle();
        self.after_tree_change();
        if self.catch_up.is_none() && std::mem::take(&mut self.untold) {
            self.tell(false);
        }
    }

    /// Tells whoever asked of a clone of the tree.
    fn tell(&mut self, quitting: bool) {
        let cursor = self.cursor;
        if let (Some(finished), Some(tree)) = (self.finished.as_mut(), self.engine.share_tree()) {
            finished(tree, Settled { quitting, cursor });
        }
    }

    /// Once every change taken in is in the tree, and nothing is being
    /// scanned, the tree is up to date to where those changes reached; and
    /// once the OS has replayed all it kept too, it has caught up.
    fn settle(&mut self) {
        let pending =
            !self.changed.is_empty() || !self.subtrees.is_empty() || self.rescan_all || !self.reading.is_empty();
        if pending || self.scanning() {
            return;
        }
        if let Some(applied) = self.applying.take() {
            self.cursor = self.cursor.max(Some(applied));
        }
        if self.catch_up.is_some_and(|c| c.history_done) {
            self.caught_up();
        }
    }

    /// The tree is no longer behind the snapshot it was opened from.
    fn caught_up(&mut self) {
        let Some(c) = self.catch_up.take() else {
            return;
        };
        self.replay_read.clear();
        self.verify = Default::default();
        self.priority_for = None;
        info!(
            folders = c.folders,
            cursor = self.cursor,
            "caught up with the changes since the snapshot"
        );
        if self.watch_to_catch_up {
            self.watch = None;
        }
        self.dirty = true;
    }

    /// A fresh scan of everything is done, and takes the tree's place once
    /// nothing acts on the tree.
    #[cfg(all(test, unix))]
    pub(crate) fn fresh_tree_ready(&self) -> bool {
        self.incoming_done || self.adopting.is_some()
    }

    /// What a scan still waits on, to say why the fuzzer found tss never
    /// settled.
    #[cfg(all(test, unix))]
    pub(crate) fn scan_waits_on(&self) -> String {
        format!(
            "the tree finished {}, a fresh one {}, done {}, its folders being matched {}, acting {}",
            self.engine.is_finished(),
            self.incoming.is_some(),
            self.incoming_done,
            self.adopting.is_some(),
            self.acting()
        )
    }

    /// What catching up still waits on, to say why the fuzzer found it
    /// not caught up.
    #[cfg(all(test, unix))]
    pub(crate) fn catch_up_waits_on(&self) -> String {
        format!(
            "{:?}: changed {:?}, subtrees {:?}, everything {}, reading {:?}, scanning {}, acting {}, due {:?}",
            self.catch_up,
            self.changed.keys().collect::<Vec<_>>(),
            self.subtrees.keys().collect::<Vec<_>>(),
            self.rescan_all,
            self.reading.keys().collect::<Vec<_>>(),
            self.scanning(),
            self.acting(),
            self.wakes()
        )
    }

    /// tss is quitting: whoever asked is told of the tree a last time, if
    /// it is settled: a snapshot of a tree half caught up would miss what
    /// the rest of the replay held.
    pub fn quitting(&mut self) {
        // Still under way only when quitting wasn't asked, as when the
        // keyboard is gone: it too stops after the item in hand, and tss
        // waits for it, so nothing is cut off part way. What waits its turn
        // never starts.
        crate::queued::call_off(self);
        if let Some(d) = self.deleting.take() {
            d.stop();
            d.wait();
        }
        if let Some(r) = self.replacing.take() {
            r.stop();
            r.wait();
        }
        if !self.scanning() && self.catch_up.is_none() {
            self.tell(true);
        }
        self.flush_settings();
    }

    /// Each frame: tells the engine what is on screen, so the memory limit
    /// never folds it, and opens a folded folder asked for once it is back.
    pub fn keep_view(&mut self) {
        if let Some(tree) = self.engine.tree() {
            let mut path: Vec<DirId> = std::iter::successors(Some(self.cwd), |&d| tree.parent(d)).collect();
            path.reverse();
            self.engine.in_view(path);
        }
        let Some(want) = &self.reopen else {
            return;
        };
        let back = self
            .tree()
            .and_then(|t| model::dir_at(t, want).filter(|&d| !t.flags(d).contains(DirFlags::FOLDED)));
        if let Some(dir) = back {
            self.reopen = None;
            self.open(dir, None);
        }
    }

    /// The same interface, its tree kept up to date as `watch` sees
    /// folders change.
    pub fn with_watch(mut self, watch: tss_watch::Watch) -> App {
        self.watch = Some(watch);
        self
    }

    /// Takes in what the watch has seen, and once changes have stopped
    /// coming for a moment and nothing is being scanned, reads each changed
    /// folder again (plan, section 10.4). True if the tree changed.
    pub fn watch_tick(&mut self) -> bool {
        crate::jobs::timed("watch: follow", || self.follow_screen());
        let read_in = self.take_listings();
        // With no watch (`--no-watch`), what tss itself asked to be read
        // again still is (PLAN_responsive-interface.md, 5.2).
        let changes = self.watch.as_ref().map(tss_watch::Watch::changed).unwrap_or_default();
        let live = &mut self.telemetry.live;
        live.said += changes.dirs.len() as u64;
        live.said_all_through += changes.subtrees.len() as u64;
        live.everything += u64::from(changes.rescan_all);
        // What the replay says once everything is being scanned again
        // happened before that scan: dropped, until the replay ends. A
        // batch ending it may hold changes since, so it is kept.
        let dropped = self.replay_dropped && !changes.history_done;
        self.replay_dropped &= !changes.history_done;
        let named: Vec<PathBuf> = if dropped {
            Vec::new()
        } else {
            changes.dirs.into_iter().collect()
        };
        for folder in &named {
            self.changed.entry(folder.clone()).or_insert(self.now);
        }
        for folder in changes.subtrees.into_iter().filter(|_| !dropped) {
            self.subtrees.entry(folder).or_insert(self.now);
        }
        if changes.rescan_all {
            if !self.rescan_all {
                let rest = (self.rest_until - self.now).max(0.0);
                warn!(
                    in_seconds = rest,
                    "the OS lost track of changes; everything is to be scanned again"
                );
                self.dirty = true;
            }
            self.rescan_all = true;
        }
        if let Some(c) = &mut self.catch_up {
            c.history_done |= changes.history_done;
        }
        self.applying = self.applying.max(changes.cursor);
        if self.catch_up.is_some_and(|c| !c.history_done) {
            let gathered = self.changed.len() + self.subtrees.len();
            if !self.replay_dropped && gathered > self.replay_most() {
                info!(
                    folders = gathered,
                    "the replay names more folders than reading each is worth: everything is scanned again now"
                );
                self.changed.clear();
                self.subtrees.clear();
                self.rescan_all = true;
                self.replay_dropped = true;
            }
            crate::jobs::timed("watch: on screen first", || {
                self.read_on_screen(&named);
                self.verify_on_screen();
            });
        }
        let busy = self.acting() || self.scanning();
        if busy || self.gathered_in() != Some(0.0) {
            // Caught up, perhaps, with nothing more to read.
            let was = self.catch_up.is_some();
            if !busy {
                self.settle();
            }
            if was && self.catch_up.is_none() {
                crate::jobs::timed("watch: caught up", || self.scan_finished());
                return true;
            }
            return read_in;
        }
        if self.everything_in() == Some(0.0) {
            self.scan_everything_again();
            self.dirty = true;
            return true;
        }
        // Each change is resolved to a folder the tree has before anything
        // is read, and each folder read once: a folder new since the scan
        // is read with the one above it, whose listing brings it in.
        let (whole, listed) = crate::jobs::timed("watch: resolve", || {
            let subtrees: Vec<PathBuf> = self.subtrees.drain().map(|(p, _)| p).collect();
            let folders: Vec<PathBuf> = self.changed.drain().map(|(p, _)| p).collect();
            let tree = self.engine.tree();
            let mut resolver = tree.map(model::Resolver::new);
            let mut nearest = |p: &PathBuf| resolver.as_mut().and_then(|r| r.nearest(p));
            let mut whole: Vec<DirId> = subtrees.iter().filter_map(&mut nearest).collect();
            whole.sort_unstable();
            whole.dedup();
            // A folder inside another read whole is read with it.
            if let Some(t) = tree {
                let set: std::collections::HashSet<DirId> = whole.iter().copied().collect();
                whole.retain(|&w| !std::iter::successors(t.parent(w), |&a| t.parent(a)).any(|a| set.contains(&a)));
            }
            // A folder below one read whole is read with it.
            let covered = |d: DirId| tree.is_some_and(|t| whole.iter().any(|&w| t.is_within(d, w)));
            let mut listed: Vec<DirId> = folders.iter().filter_map(nearest).filter(|&d| !covered(d)).collect();
            listed.sort_unstable();
            listed.dedup();
            (whole, listed)
        });
        // A replay naming a great many folders is read as one scan: its
        // folders' reads would add up to more.
        let most = self.replay_most();
        if whole.contains(&DirId::ROOT) || whole.len() + listed.len() > most {
            if whole.len() + listed.len() > most {
                info!(
                    folders = whole.len() + listed.len(),
                    "too many folders changed to read one by one"
                );
            }
            // Next time round, with nothing else being scanned.
            self.rescan_all = true;
            self.dirty = true;
            return true;
        }
        self.telemetry.live.scanned_again += whole.len() as u64;
        self.telemetry.live.read_again += listed.len() as u64;
        crate::jobs::timed("watch: scan again", || {
            for dir in whole {
                self.start_rescan(dir);
            }
        });
        crate::jobs::timed("watch: read again", || {
            for dir in listed {
                self.read_again(dir);
            }
        });
        crate::jobs::timed("watch: after change", || self.after_tree_change());
        true
    }

    /// Takes in the listings of folders read again since last asked, each
    /// in proportion to its folder, as many as a slice of the interface's
    /// time holds: those come back together after a burst of changes wait
    /// for the next pass, which comes at once ([`App::wake_in`]). Reports
    /// one taking longer than a stuck call would. True if the tree changed.
    fn take_listings(&mut self) -> bool {
        let began = std::time::Instant::now();
        let mut any = false;
        while began.elapsed() < crate::jobs::BUDGET
            && let Ok((tree, dir, listing)) = self.listings.1.try_recv()
        {
            // Read for a tree since replaced: its id names another folder now.
            if tree != self.replaced {
                debug!(?dir, "a listing read for a tree since replaced, dropped");
                continue;
            }
            let asked = self.reading.remove(&dir);
            if asked.as_ref().is_some_and(|r| r.stalled) {
                self.engine.apply(tss_scan::Message::Resumed { dir });
            }
            let changed = asked.is_none_or(|r| r.changed);
            crate::jobs::timed("watch: read in", || self.read_in(dir, listing, changed));
            any = true;
        }
        let waiting = |p: &PathBuf| self.changed.contains_key(p);
        if self.incoming.is_none() && self.reading.is_empty() && !self.own_changes.iter().any(waiting) {
            self.own_changes.clear();
        }
        let now = self.now;
        for (&dir, r) in &mut self.reading {
            if !r.stalled && now - r.since >= STALL_SECS {
                r.stalled = true;
                let since = std::time::Duration::from_secs_f64(r.since.max(0.0));
                self.engine.apply(tss_scan::Message::Stalled { dir, since });
            }
        }
        if any {
            crate::jobs::timed("watch: after change", || self.after_tree_change());
            // Read in without scanning anything: the tree has settled.
            if self.reading.is_empty() && !self.scanning() {
                crate::jobs::timed("watch: settled", || self.scan_finished());
            }
        }
        any
    }

    /// Reads folder `dir`, changed, again, in place; folders new in it are
    /// scanned in, those gone taken out. One folded away by the memory
    /// limit, or unreadable when last read, is scanned again instead; one
    /// still being scanned is read once its scan ends; one tss never reads
    /// inside (another file system, excluded) is left.
    pub(crate) fn read_again(&mut self, dir: DirId) {
        self.read_again_as(dir, true);
    }

    /// Reads folder `dir` again, tss itself having just changed it: that it
    /// was read while a replay runs, as each folder is once, says nothing.
    pub(crate) fn read_after_change(&mut self, dir: DirId) {
        self.replay_read.remove(&dir);
        self.read_again(dir);
    }

    /// Takes the files at `places` of folder `dir`, deleted, out of the
    /// tree. True if some have other names, so the folder is to be read
    /// again to take those out ([`App::read_after_change`]): what counts
    /// them now takes its listing to tell.
    #[must_use]
    pub(crate) fn forget_files(&mut self, dir: DirId, places: Vec<u32>) -> bool {
        let Some(tree) = self.engine.tree() else {
            return false;
        };
        let (linked, alone): (Vec<u32>, Vec<u32>) = places
            .into_iter()
            .partition(|&p| tree.file(dir, p).flags.contains(tss_tree::FileFlags::HARD_LINKED));
        (!alone.is_empty() && !self.engine.forget_files(dir, &alone)) || !linked.is_empty()
    }

    /// Whether a folder is being read again, its listing yet to come.
    #[cfg(all(test, unix))]
    pub(crate) fn reading_again(&self) -> bool {
        !self.reading.is_empty()
    }

    /// As [`App::read_again`]; `changed` false, to check it, counted only
    /// if it had changed.
    fn read_again_as(&mut self, dir: DirId, changed: bool) {
        let (Some(rescanner), Some(tree)) = (&self.rescanner, self.engine.tree()) else {
            return;
        };
        // Gone already, with a folder above it read again earlier.
        if !tree.is_live(dir) {
            return;
        }
        let replaying = self.catch_up.is_some_and(|c| !c.history_done);
        if replaying && self.replay_read.contains(&dir) {
            return;
        }
        let flags = tree.flags(dir);
        let own_path = PathBuf::from(tss_scan::names::to_os(&tree.path(dir)));
        if flags.intersects(DirFlags::OTHER_FS | DirFlags::EXCLUDED | DirFlags::FIRMLINK) {
            return;
        }
        if flags.intersects(DirFlags::FOLDED | DirFlags::UNREADABLE) {
            self.rescan_subtree(dir);
            return;
        }
        // Still being scanned, or being read already: read again once it
        // is in, as what is being read may be from before this change.
        if flags.contains(DirFlags::SCANNING) || !flags.contains(DirFlags::LISTED) || self.reading.contains_key(&dir) {
            self.changed.insert(own_path, self.now);
            return;
        }
        self.reading.insert(
            dir,
            Reading {
                since: self.now,
                stalled: false,
                changed,
            },
        );
        if replaying {
            self.replay_read.insert(dir);
        }
        if let Some(c) = self.catch_up.as_mut().filter(|_| changed) {
            c.folders += 1;
        }
        let (send, waker, tree) = (self.listings.0.clone(), self.waker.clone(), self.replaced);
        rescanner.list(
            own_path,
            Box::new(move |listing| {
                // Made ready here, on the thread that read it: putting a wide
                // folder in again then costs the interface a millisecond.
                let staged = listing.map(|(own, batch)| (own, tss_tree::Staged::of(&batch)));
                if send.send((tree, dir, staged)).is_ok()
                    && let Some(w) = waker
                {
                    w.wake();
                }
            }),
        );
    }

    /// A replay naming more folders than this is read as one scan of
    /// everything: [`REPLAY_MOST`], or a tenth of the tree's folders.
    fn replay_most(&self) -> usize {
        REPLAY_MOST.max(self.engine.tree().map_or(0, |t| t.dir_capacity() / 10))
    }

    /// Whether the folder on screen is put right first: while the replay
    /// runs and what it names is read folder by folder, and nothing acts on
    /// the tree. Whatever waits for that to be done says so here, and only
    /// here, or the loop would be woken for it with nothing to see to it.
    fn on_screen_first(&self) -> bool {
        self.catch_up.is_some_and(|c| !c.history_done)
            && !self.replay_dropped
            && self.incoming.is_none()
            && !self.acting()
    }

    /// While the replay runs, reads at once what it names at or below the
    /// folder on screen, not with the rest once it ends: everything it
    /// replays is older than a read now, so each is read once. Those
    /// gathered before are looked through again when another folder opens.
    fn read_on_screen(&mut self, named: &[PathBuf]) {
        if !self.on_screen_first() {
            self.priority_for = None;
            return;
        }
        let Some(here) = self.os_path(Item::Dir(self.cwd)) else {
            return;
        };
        let mine: Vec<PathBuf> = if self.priority_for == Some(self.cwd) {
            named
                .iter()
                .filter(|p| p.starts_with(&here) && self.changed.contains_key(*p))
                .cloned()
                .collect()
        } else {
            self.changed.keys().filter(|p| p.starts_with(&here)).cloned().collect()
        };
        self.priority_for = Some(self.cwd);
        if mine.is_empty() {
            return;
        }
        let mut dirs: Vec<DirId> = match self.engine.tree() {
            Some(tree) => {
                let mut resolver = model::Resolver::new(tree);
                mine.iter().filter_map(|p| resolver.nearest(p)).collect()
            }
            None => return,
        };
        for p in &mine {
            self.changed.remove(p);
        }
        dirs.sort_unstable();
        dirs.dedup();
        for dir in dirs {
            self.read_again(dir);
        }
    }

    /// While the replay runs, reads again the folders at and below the one
    /// on screen, nearest first, [`VERIFY_AT_ONCE`] at a time: it is right
    /// as soon as they are in, whatever the replay has yet to name. Each is
    /// read once while the replay runs; another folder opened lists its
    /// own, what was asked for already going on.
    fn verify_on_screen(&mut self) {
        if !self.on_screen_first() {
            return;
        }
        let Some(tree) = self.engine.tree() else {
            return;
        };
        if self.verify.0 != Some(self.cwd) {
            // Nothing tss reads inside, or that a read would scan whole.
            let not =
                DirFlags::FOLDED | DirFlags::UNREADABLE | DirFlags::OTHER_FS | DirFlags::EXCLUDED | DirFlags::FIRMLINK;
            let mut listed = std::collections::VecDeque::new();
            let mut next = std::collections::VecDeque::from([self.cwd]);
            while listed.len() < VERIFY_MOST
                && let Some(d) = next.pop_front()
            {
                if !tree.flags(d).intersects(not) {
                    listed.push_back(d);
                    next.extend(tree.children(d));
                }
            }
            self.verify = (Some(self.cwd), listed);
        }
        while self.reading.len() < VERIFY_AT_ONCE
            && let Some(d) = self.verify.1.pop_front()
        {
            let Some(tree) = self.engine.tree() else {
                return;
            };
            let flags = tree.flags(d);
            let fresh = flags.contains(DirFlags::SCANNING) || !flags.contains(DirFlags::LISTED);
            if tree.is_live(d) && !fresh && !self.replay_read.contains(&d) && !self.reading.contains_key(&d) {
                self.read_again_as(d, false);
            }
        }
    }

    /// Puts in folder `dir`'s `listing`, read again: folders new in it are
    /// scanned in, those gone taken out. Gone itself, its parent is read.
    fn read_in(&mut self, dir: DirId, listing: std::io::Result<(tss_scan::RawEntry, tss_tree::Staged)>, changed: bool) {
        let (Some(rescanner), Some(tree)) = (&self.rescanner, self.engine.tree()) else {
            return;
        };
        // Taken out meanwhile, by a scan of a folder above it.
        if !tree.is_live(dir) {
            return;
        }
        let before = tree.totals(dir);
        let own_path = PathBuf::from(tss_scan::names::to_os(&tree.path(dir)));
        let (own, staged) = match listing {
            Ok(listed) => listed,
            // Gone: its parent's listing no longer has it.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match tree.parent(dir) {
                    Some(parent) => self.read_again(parent),
                    None => warn!("the top folder is gone"),
                }
                return;
            }
            // With -x, a disk mounted on it since: scanned again, it is left
            // out, as a scan of everything leaves it out.
            Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
                self.rescan_subtree(dir);
                return;
            }
            Err(e) => {
                tracing::debug!(path = %own_path.display(), "a changed folder can't be read: {e}");
                return;
            }
        };
        match self.engine.relist_staged(dir, &own, staged) {
            Ok(Some(relisted)) => {
                // Read to check it, it had changed after all.
                let differs = !relisted.gone.is_empty()
                    || !relisted.new.is_empty()
                    || self.engine.tree().is_some_and(|t| t.totals(dir) != before);
                if let Some(c) = self.catch_up.as_mut().filter(|_| !changed && differs) {
                    c.folders += 1;
                }
                if let Some(tree) = self.engine.tree() {
                    let gone = &relisted.gone;
                    self.marks
                        .retain(|m| !gone.iter().any(|&g| tree.is_within(m.folder(), g)));
                    if self.selected.is_some_and(|s| {
                        model::entry(tree, s).is_none() || gone.iter().any(|&g| tree.is_within(s.folder(), g))
                    }) {
                        self.selected = None;
                    }
                }
                // While everything is scanned again, that scan brings the
                // folders new here: scanned now, they would be numbered by
                // it, and go into its tree.
                let new = if self.incoming.is_some() {
                    Vec::new()
                } else {
                    relisted.new
                };
                for (name, _) in new {
                    let fresh = rescanner.fresh();
                    match self.engine.graft(dir, &name, fresh) {
                        Ok(at) => {
                            let os = PathBuf::from(tss_scan::names::to_os(&at));
                            if let Err(e) = rescanner.start(os, fresh) {
                                self.engine.cancel_graft(fresh);
                                warn!("can't scan a new folder: {e}");
                            }
                        }
                        Err(e) => warn!("can't add a new folder: {e}"),
                    }
                }
            }
            // Still settling from a scan: read once it has.
            Ok(None) => {
                self.replay_read.remove(&dir);
                self.changed.insert(own_path, self.now);
            }
            Err(e) => warn!("a changed folder can't be read in: {e}"),
        }
    }

    /// Scans `dir` and everything below it again; the top folder's is a
    /// fresh scan of everything, started next time round, once nothing
    /// else is being scanned. It is for something known to be wrong there,
    /// so it doesn't rest first ([`REST`]).
    pub(crate) fn rescan_subtree(&mut self, dir: DirId) {
        if dir == DirId::ROOT {
            self.rescan_all = true;
            self.rest_until = self.now;
        } else if self.incoming.is_some() {
            // What a scan reads goes to the fresh scan of everything, by its
            // own ids: this folder is read once that takes the tree's place.
            if let Some(path) = self.os_path(Item::Dir(dir)) {
                self.subtrees.insert(path, self.now);
            }
        } else {
            self.start_rescan(dir);
        }
    }

    /// Where the watch covers only what it is told, has it follow the
    /// folder on screen, those above, and those in it.
    fn follow_screen(&mut self) {
        let (Some(watch), Some(tree)) = (self.watch.as_mut(), self.engine.tree()) else {
            return;
        };
        if watch.reach() == tss_watch::Reach::Whole || self.followed == Some(self.cwd) {
            return;
        }
        let os = |d: DirId| PathBuf::from(tss_scan::names::to_os(&tree.path(d)));
        let mut dirs: Vec<PathBuf> = std::iter::successors(Some(self.cwd), |&d| tree.parent(d))
            .map(os)
            .collect();
        dirs.extend(tree.children(self.cwd).map(os));
        watch.follow(&dirs);
        self.followed = Some(self.cwd);
    }

    /// Matches the fresh scan of everything's folders to the tree's, on a
    /// worker given both (PLAN_responsive-interface.md, 3.7): what is on
    /// screen, chosen and marked follows onto it as it takes their place,
    /// and so does what the Duplicates tab lists.
    fn match_folders(&mut self) {
        if self.adopting.is_some() {
            return;
        }
        let Some(fresh) = &mut self.incoming else {
            return;
        };
        let (Some(was), Some(now)) = (self.engine.share_tree(), fresh.share_tree()) else {
            self.adopt(Matched::default());
            return;
        };
        let cursor = fresh.feed_now();
        let copies = self.dupes.as_ref().map(|d| d.carry(self.filter.in_force().1));
        self.adopting = Some(crate::background::start(
            "matching a fresh scan's folders",
            now,
            cursor,
            self.waker.clone(),
            move |now, cancel| {
                let to = model::same_folders(&was, now);
                let copies = copies.and_then(|c| c.onto(&was, now, &to, cancel));
                Some(Matched { to, copies })
            },
        ));
    }

    /// Takes in the fresh scan of everything once its folders are matched
    /// to the tree's, and nothing that began meanwhile acts on the tree's.
    fn take_matched(&mut self) {
        let Some(job) = self.adopting.as_ref().filter(|_| !self.acting()) else {
            return;
        };
        let matched = match job.poll() {
            Polled::Done(matched) => matched,
            Polled::GaveUp => Matched::default(),
            Polled::Running => return,
        };
        self.adopting = None;
        // Something listed was deleted, or replaced, while they were
        // matched: matched again, without it.
        if let (Some(d), Some(copies)) = (&self.dupes, &matched.copies)
            && !d.stands(copies)
        {
            self.match_folders();
            return;
        }
        self.adopt(matched);
        self.take_out_gone();
        self.scan_finished();
    }

    /// Takes what tss deleted while the fresh scan ran out of its tree, now
    /// on screen, before anyone sees it: that scan may have read it first.
    /// Something made in its place since comes back as its folder is read
    /// again ([`App::changed_behind`]).
    fn take_out_gone(&mut self) {
        let mut taken = 0;
        for (holder, gone) in std::mem::take(&mut self.gone_behind) {
            let Some(tree) = self.engine.tree() else {
                return;
            };
            let Some(holder) = model::dir_at(tree, &holder) else {
                continue;
            };
            let folders: Vec<DirId> = tree
                .children(holder)
                .filter(|&d| gone.contains(&Gone::Dir(model::name_hash(tree.name(d)))))
                .collect();
            let files: Vec<u32> = (0..)
                .zip(tree.files_at(holder, 0..tree.file_count(holder) as u32))
                .filter(|(_, f)| gone.contains(&Gone::File(model::name_hash(&f.name))))
                .map(|(place, _)| place)
                .collect();
            taken += folders.len() + files.len();
            for d in folders {
                if let Err(e) = self.engine.forget(d) {
                    warn!("deleted while everything was scanned again, but can't take it out of the fresh tree: {e}");
                }
            }
            if !files.is_empty() && self.forget_files(holder, files) {
                self.read_after_change(holder);
            }
        }
        if taken > 0 {
            info!(
                items = taken,
                "deleted while everything was scanned again, so taken out of the fresh tree"
            );
        }
    }

    /// The fresh scan of everything takes the tree's place, what was on
    /// screen, chosen and marked following its folders as they are matched.
    fn adopt(&mut self, Matched { to, copies }: Matched) {
        let Some(fresh) = self.incoming.take() else {
            return;
        };
        self.fresh_took = None;
        let old = std::mem::replace(&mut self.engine, fresh);
        // Listings still out are of the old tree: the fresh scan read their
        // folders after they were asked for.
        self.replaced += 1;
        self.reading.clear();
        // The fresh scan's folders are matched to the view's below.
        self.returning = None;
        // Marks waiting for a folder being scanned again: the fresh scan has
        // read it, so they are looked for in what it found.
        self.carried = std::mem::take(&mut self.carried)
            .into_iter()
            .filter_map(|c| {
                Some(Carried {
                    parent: *to.get(&c.parent)?,
                    ..c
                })
            })
            .collect();
        crate::background::free(old);
        self.cursor = self.incoming_cursor.take().or(self.cursor);
        self.untold = true;
        self.dirty = true;
        // Whatever the snapshot was behind on, the fresh scan has read. What
        // a replay still names is told to be older by its number from here
        // on ([`tss_watch::Watch::read_to`]): waiting for its end, which may
        // itself be lost, would drop every change since.
        self.caught_up();
        self.replay_dropped = false;
        // Both tabs' lists stay on screen, worked out again behind them.
        let seen = self.engine.feed_now();
        if let Some(d) = &mut self.dupes
            && !d.tree_replaced(&to, seen, copies)
        {
            self.dupes = None;
        }
        self.filter.tree_replaced();
        self.smart.tree_replaced(&self.engine, &to);
        // What it found is folders by the old tree's ids; the fresh scan
        // met every name itself.
        self.other_names = other_names::OtherNames::default();
        info!("the fresh scan of everything took the tree's place");
        let Some(now) = self.engine.tree() else {
            return;
        };
        let item = |i: Item| -> Option<Item> {
            let moved = match i {
                Item::Dir(d) => Item::Dir(*to.get(&d)?),
                Item::File { dir, name } => Item::File {
                    dir: *to.get(&dir)?,
                    name,
                },
            };
            model::entry(now, moved).map(|_| moved)
        };
        self.cwd = to.get(&self.cwd).copied().unwrap_or(DirId::ROOT);
        self.selected = self.selected.and_then(item);
        self.marks = std::mem::take(&mut self.marks).into_iter().filter_map(item).collect();
    }

    /// The same interface, able to delete as `changes` says; told, until
    /// the first key, of what an earlier run left unfinished.
    pub fn with_changes(mut self, changes: delete::Changes) -> App {
        let unfinished = changes.unfinished();
        if unfinished > 0 {
            warn!(
                unfinished,
                "an earlier delete or replace never finished: tss --recover finishes or reports it"
            );
            let said = tss_strings::fill(self.words.message.interrupted, &[("count", &unfinished)]);
            self.say_until_key(said);
        }
        self.changes = Some(changes);
        self
    }

    /// The same interface, its Duplicates tab reading files with what
    /// `start` starts.
    pub fn with_finder(mut self, start: crate::duplicates::StartFinder) -> App {
        self.start_finder = Some(start);
        self
    }

    /// The same interface, able to scan folders again with `rescanner`.
    pub fn with_rescanner(mut self, rescanner: Box<dyn Rescanner>) -> App {
        self.rescanner = Some(rescanner);
        self
    }

    /// Scans folder `dir` again (`r`). What is shown of it goes, and fills
    /// in again as the scan reads it. The top folder's is a fresh scan of
    /// everything behind the tree on screen.
    pub fn rescan(&mut self, dir: DirId) {
        self.rescan_each(vec![dir]);
    }

    /// Scans folders `dirs` again, as [`App::rescan`] does each, and says
    /// which: one inside another of them is scanned with it.
    pub fn rescan_each(&mut self, mut dirs: Vec<DirId>) {
        let words = &self.words.message;
        if self.view_only {
            self.say(words.view_only);
            return;
        }
        let Some(tree) = self.tree() else {
            return;
        };
        dirs.sort_unstable();
        dirs.dedup();
        let outer: Vec<DirId> = dirs
            .iter()
            .copied()
            .filter(|&d| !dirs.iter().any(|&o| o != d && tree.is_within(d, o)))
            .collect();
        let said = match outer.as_slice() {
            [] => {
                self.say(words.nothing_to_rescan);
                return;
            }
            [one] => {
                let path = tss_scan::names::escape(&tree.path(*one)).into_owned();
                tss_strings::fill(words.rescanning, &[("path", &path)])
            }
            many => tss_strings::fill(words.rescanning_many, &[("count", &many.len())]),
        };
        // While everything is scanned again, that scan reads them.
        let items: Vec<Item> = outer.iter().copied().map(Item::Dir).collect();
        if self.incoming.is_some() || self.mutating_at(&items) {
            self.say(words.rescan_busy);
            return;
        }
        for dir in outer {
            if dir == DirId::ROOT {
                self.scan_everything_again();
            } else {
                self.start_rescan(dir);
            }
        }
        self.say(said);
    }

    /// True while anything changes the tree or the disk: a scan, catching
    /// up, deleting or replacing. Whatever else would change either waits.
    pub fn mutating(&self) -> bool {
        self.scanning() || self.catch_up.is_some() || self.job_running() || !self.queued.is_empty()
    }

    /// True while what `items` are may still change: one of them, or one
    /// they hold or are inside, being deleted or replaced, or waiting to
    /// be; or one of them, or something inside it, being scanned or read
    /// again. A delete or replace of something else only has them wait
    /// their turn ([`crate::queued`]). A scan elsewhere, as of a folder new anywhere
    /// on a disk that never stops changing, holds them up no longer
    /// (PLAN_responsive-interface.md, 5.7); nor does catching up with a
    /// saved scan, or a fresh scan of everything behind the tree, which
    /// waits to take its place: a file changed since the tree saw it isn't
    /// deleted.
    pub fn mutating_at(&self, items: &[Item]) -> bool {
        let Some(tree) = self.tree() else {
            return true;
        };
        let read_again = |dir: DirId| tree.is_live(dir) && self.reading.keys().any(|&r| tree.is_within(r, dir));
        self.taken(items) || self.scanning_at(items) || items.iter().any(|i| read_again(i.folder()))
    }

    /// True while one of `items`, or something inside it, is being scanned:
    /// what it holds isn't all known.
    pub fn scanning_at(&self, items: &[Item]) -> bool {
        let Some(tree) = self.tree() else {
            return true;
        };
        items.iter().any(|&item| {
            let dir = item.folder();
            if !tree.is_live(dir) {
                return false;
            }
            let flags = tree.flags(dir);
            let scanned = match item {
                Item::Dir(_) => flags.contains(DirFlags::SCANNING),
                Item::File { .. } => false,
            };
            scanned || !flags.contains(DirFlags::LISTED)
        })
    }

    /// Starts a fresh scan of everything behind the tree on screen, which
    /// takes its place once it finishes (plan, section 10.4). The tree's
    /// total is the scan's estimate.
    fn scan_everything_again(&mut self) {
        if self.incoming.is_some() {
            return;
        }
        // It covers whatever was waiting to be read again.
        self.changed.clear();
        self.subtrees.clear();
        self.rescan_all = false;
        self.gone_behind.clear();
        self.own_changes.clear();
        let Some(rescanner) = &self.rescanner else {
            return;
        };
        let estimate = self.tree().map(|t| t.totals(DirId::ROOT).allocated);
        let cursor = tss_watch::current_cursor();
        match rescanner.everything(estimate) {
            Ok(mut fresh) => {
                if let Some(waker) = &self.waker {
                    fresh.interactive(waker.clone());
                }
                info!("scanning everything again behind the tree on screen");
                self.incoming = Some(fresh);
                self.incoming_cursor = cursor;
                self.whole_began = Some(self.now);
                if let (Some(watch), Some(cursor)) = (&self.watch, cursor) {
                    watch.read_to(cursor);
                }
                // The fresh scan reads whatever was still to be replayed.
                if let Some(c) = &mut self.catch_up {
                    c.history_done = true;
                }
            }
            Err(e) => {
                warn!("can't scan everything again: {e}");
                self.say(e.to_string());
            }
        }
        self.dirty = true;
    }

    /// Scans folder `dir`, not the top one, again.
    fn start_rescan(&mut self, dir: DirId) {
        let Some(rescanner) = &self.rescanner else {
            return;
        };
        let fresh = rescanner.fresh();
        let above = self.tree().and_then(|t| t.parent(dir));
        let carried = self.carry_marks(dir);
        let view = Returning {
            cwd: self.carry(dir, Item::Dir(self.cwd)),
            selected: self.selected.and_then(|s| self.carry(dir, s)),
        };
        match self.engine.rescan(dir, fresh) {
            Ok(path) => {
                if let Some(c) = &mut self.catch_up {
                    c.folders += 1;
                }
                if let (Some(d), Some(tree), Some(above)) = (self.dupes.as_mut(), self.engine.tree(), above) {
                    d.before_rescan(tree, above, dir);
                }
                for (mark, carried) in carried {
                    self.marks.remove(&mark);
                    self.carried.push(carried);
                }
                let tree = self.engine.tree().expect("a tree, since it rescans");
                // The folder on screen may have gone with it: then the view
                // waits where it fills in again, and goes back once it has.
                let top = std::iter::successors(Some(self.cwd), |&d| tree.parent(d)).last();
                if top != Some(DirId::ROOT) {
                    self.cwd = above.unwrap_or(DirId::ROOT);
                    self.list.scroll = 0;
                }
                if self
                    .selected
                    .is_some_and(|s| model::entry(tree, s).is_none_or(|_| !tree.is_within(s.folder(), DirId::ROOT)))
                {
                    self.selected = None;
                }
                if view.cwd.is_some() || view.selected.is_some() {
                    self.returning = Some(view);
                }
                let os = PathBuf::from(tss_scan::names::to_os(&path));
                if let Err(e) = self.rescanner.as_ref().expect("checked above").start(os, fresh) {
                    // Else the tree would wait for it forever.
                    self.engine.cancel_graft(fresh);
                    warn!("can't start a scan: {e}");
                    self.say(e.to_string());
                }
            }
            Err(e) => self.say(e.to_string()),
        }
        self.dirty = true;
    }

    /// The marks at or below `dir`, each with where it is from `dir`'s
    /// parent down.
    fn carry_marks(&self, dir: DirId) -> Vec<(Item, Carried)> {
        self.marks
            .iter()
            .filter_map(|&m| Some((m, self.carry(dir, m)?)))
            .collect()
    }

    /// Where `item` is from `dir`'s parent down; none if it isn't at or
    /// below `dir`, or `dir` is the top.
    fn carry(&self, dir: DirId, item: Item) -> Option<Carried> {
        let tree = self.tree()?;
        let parent = tree.parent(dir)?;
        if !tree.is_within(item.folder(), dir) {
            return None;
        }
        let file = match item {
            Item::Dir(_) => None,
            Item::File { .. } => Some(model::entry(tree, item)?.name.to_vec()),
        };
        let mut below: Vec<Vec<u8>> = std::iter::successors(Some(item.folder()), |&d| tree.parent(d))
            .take_while(|&d| d != dir)
            .map(|d| tree.name(d).to_vec())
            .collect();
        below.reverse();
        Some(Carried {
            parent,
            name: tree.name(dir).to_vec(),
            below,
            file,
        })
    }

    /// Goes back to the folder and item a scan of a folder at or above them
    /// took away, as it brings each back; one it won't, the view stays.
    fn take_back_view(&mut self) {
        let Some(mut view) = self.returning.take() else {
            return;
        };
        let Some(tree) = self.engine.tree() else {
            return;
        };
        let scanning = !self.engine.is_finished();
        if let Some(cwd) = &view.cwd {
            match find_carried(tree, cwd, scanning) {
                Found::Here(Item::Dir(d)) => {
                    self.cwd = d;
                    self.list.scroll = 0;
                    self.dirty = true;
                    view.cwd = None;
                }
                Found::NotYet => {
                    self.returning = Some(view);
                    return;
                }
                Found::Here(Item::File { .. }) | Found::Gone => return,
            }
        }
        if let Some(chosen) = &view.selected {
            match find_carried(tree, chosen, scanning) {
                Found::Here(item) => {
                    self.selected = Some(item);
                    self.dirty = true;
                }
                Found::NotYet => self.returning = Some(view),
                Found::Gone => {}
            }
        }
    }

    /// Puts back each carried mark the scan has brought back, and drops
    /// any it won't.
    pub fn take_back_marks(&mut self) {
        if self.carried.is_empty() {
            return;
        }
        let Some(tree) = self.engine.tree() else {
            return;
        };
        let scanning = !self.engine.is_finished();
        let mut waiting = Vec::new();
        for c in std::mem::take(&mut self.carried) {
            match find_carried(tree, &c, scanning) {
                Found::Here(item) => {
                    self.marks.insert(item);
                }
                Found::NotYet => waiting.push(c),
                Found::Gone => {}
            }
        }
        self.carried = waiting;
    }

    /// What the screen can show.
    pub fn terminal(&self) -> Terminal {
        self.terminal
    }

    /// Saves a change made in the interface to the config file, so the
    /// next run starts with it, on a thread of its own. A failure is said
    /// and logged; the change still holds for this run.
    pub fn save<T: Value>(&mut self, setting: &'static Setting<T>, value: &T) {
        let Some(path) = self.config.clone() else {
            return;
        };
        if self.saver.is_none() {
            match crate::saving::Saver::start() {
                Ok(s) => self.saver = Some(s),
                Err(e) => warn!("can't start the thread that saves settings, so saving here: {e}"),
            }
        }
        let sent = self
            .saver
            .as_ref()
            .is_some_and(|s| s.save(path.clone(), setting, value.clone()));
        if !sent && let Err(e) = tss_config::save(&path, setting, value) {
            warn!("{}", e.logged());
            self.say(e.to_string());
        }
    }

    /// Waits until every setting saved is written: before tss exits, and
    /// in tests.
    pub fn flush_settings(&self) {
        if let Some(s) = &self.saver {
            s.flush();
        }
    }

    pub fn tree(&self) -> Option<&Tree> {
        self.engine.tree()
    }

    /// The tree as the tabs show it, through the filter.
    pub fn view(&self) -> Option<View<'_>> {
        Some(self.filter.view(self.engine.tree()?))
    }

    /// Puts a filter's conditions in force at once (plan, section 8.4). A
    /// chosen item the filter now hides gives way to the nearest folder
    /// above it that shows.
    pub fn set_filter(&mut self, conditions: tss_filter::Filter) {
        let mut pass = Pass {
            scanning: self.engine.scanning_everything(),
            engine: &mut self.engine,
            waker: self.waker.clone(),
            now: self.now,
        };
        self.filter.set(conditions, &mut pass);
        self.keep_selection_shown();
        self.dirty = true;
    }

    /// Brings what the filter keeps up to date with the tree's changes
    /// (PLAN_responsive-interface.md, 3.5).
    pub fn refresh_filter(&mut self) {
        let mut pass = Pass {
            scanning: self.engine.scanning_everything(),
            engine: &mut self.engine,
            waker: self.waker.clone(),
            now: self.now,
        };
        let refreshed = self.filter.refresh(&mut pass);
        if refreshed != crate::filter::Refreshed::Nothing {
            self.keep_selection_shown();
        }
        self.dirty |= refreshed == crate::filter::Refreshed::Whole;
    }

    /// Moves the selection off an item that doesn't show to the nearest
    /// folder above it, below the one on screen, that does.
    fn keep_selection_shown(&mut self) {
        let (Some(view), Some(sel)) = (self.view(), self.selected) else {
            return;
        };
        if view.shows(sel) {
            return;
        }
        let tree = view.tree;
        let start = match sel {
            Item::Dir(d) => tree.parent(d),
            Item::File { dir, .. } => Some(dir),
        };
        let cwd = self.cwd;
        let nearest = std::iter::successors(start, |&d| tree.parent(d))
            .take_while(|&d| d != cwd && tree.is_within(d, cwd))
            .find(|&d| view.shows(Item::Dir(d)))
            .map(Item::Dir);
        self.selected = nearest;
    }

    /// True while a scan runs: the first, a rescan, or a fresh one of
    /// everything behind the tree on screen, until it takes the tree's
    /// place; or while what the interface opens on is worked out, a saved
    /// scan's folders perhaps shown already. Nothing on disk is changed
    /// meanwhile.
    pub fn scanning(&self) -> bool {
        !self.engine.is_finished() || self.incoming.is_some() || self.still_opening().is_some()
    }

    /// Whether the status bar says a scan runs: one has run
    /// [`SCANNING_SHOWN_AFTER`] or longer.
    pub fn scanning_shown(&self) -> bool {
        self.scanning()
            && self
                .scanning_since
                .is_some_and(|(at, _)| self.now - at >= SCANNING_SHOWN_AFTER)
    }

    /// Entries a second the scan under way reads, `read` so far: since that
    /// scan began, not since tss did, and without those the tree held
    /// before. A fresh one of everything keeps the rate it ended at until it
    /// takes the tree's place.
    pub fn scan_rate(&self, read: u64) -> f64 {
        let (took, before) = match (&self.incoming, self.whole_began, self.scanning_since) {
            (Some(_), began, _) => {
                let so_far = began.map_or(self.now, |began| self.now - began);
                (self.fresh_took.unwrap_or(so_far), 0)
            }
            (None, _, Some((since, before))) => (self.now - since, before),
            _ => (self.now, 0),
        };
        read.saturating_sub(before) as f64 / took.max(0.1)
    }

    /// The item the info panel tells of: the one chosen on the tab shown,
    /// or else the folder on screen.
    pub fn info_item(&self) -> Item {
        let chosen = match self.tab {
            Tab::Ncdu => self.selected,
            Tab::Smart => self.smart.chosen_item(),
            Tab::Duplicates => self.dupes.as_ref().and_then(crate::duplicates::Dupes::chosen_item),
        };
        chosen.unwrap_or(Item::Dir(self.cwd))
    }

    /// Whether something shown is still being worked out, a spinner
    /// turning by it: the Smart tab's matches or the Duplicates tab's
    /// search, by its name whatever tab shows; a delete or replace; marked
    /// items checked again; the largest files; or the filter.
    pub fn spinning(&self) -> bool {
        self.dupes.as_ref().is_some_and(|d| !d.done())
            || crate::smart::spinning(self)
            || self.smart.rechecking()
            || self.deleting.is_some()
            || self.replacing.is_some()
            || self.list.working()
            || self.filter.running()
    }

    /// Each pass of the loop: what has run its time goes. A message past
    /// its few seconds clears, with a frame to show it gone; the Duplicates
    /// tab's readers and workers are listened to whichever tab shows, and
    /// what they bring is drawn, as the tab bar shows it on every tab.
    pub fn tick(&mut self) {
        crate::jobs::timed("tick: opening", || self.open_once_drawn());
        if self.scanning() {
            let read = self.engine.progress().entries;
            self.scanning_since.get_or_insert((self.now, read));
        } else {
            self.scanning_since = None;
        }
        self.telemetry.read(self.now, || crate::telemetry::Doing {
            tree: self.engine.tree().map_or(0, |t| t.memory() as u64),
            fresh: self.incoming.as_ref().and_then(Engine::tree).map(|t| t.memory() as u64),
            jobs: crate::background::running(),
            scanning: !self.engine.is_finished() || self.incoming.is_some(),
            entries: self.engine.progress().entries,
            duplicates: self.dupes.as_ref().map(crate::duplicates::Dupes::summary),
        });
        if self.space.take() {
            self.dirty = true;
        }
        if let Some(tree) = self.engine.tree() {
            let (cwd, waker) = (self.cwd, self.waker());
            let path = || PathBuf::from(tss_scan::names::to_os(&tree.path(cwd)));
            self.space.ask(self.now, tree.dir_device(cwd), path, waker);
        }
        while let Ok(note) = self.notes.1.try_recv() {
            self.say(note);
        }
        if let Some((_, at @ None)) = &mut self.outcome {
            *at = Some(self.now);
        }
        match &mut self.message {
            Some((_, at @ None)) => *at = Some(self.now),
            Some((_, Some(at))) if self.now - *at >= MESSAGE_SECS => {
                self.message = None;
                self.dirty = true;
            }
            _ => {}
        }
        if crate::jobs::timed("tick: duplicates", || crate::duplicates::poll(self)) {
            self.dirty = true;
        }
        if crate::jobs::timed("tick: smart", || crate::smart::poll(self)) {
            self.dirty = true;
        }
        crate::jobs::timed("tick: other names", || self.find_other_names());
        if self.spinning() {
            let step = crate::ui::spin_step(self.now);
            self.dirty |= std::mem::replace(&mut self.spun, step) != step;
        }
        let failed = self
            .saver
            .as_ref()
            .map(crate::saving::Saver::failures)
            .unwrap_or_default();
        for failure in failed {
            self.say(failure);
        }
        crate::jobs::timed("tick: delete dialog", || crate::delete::take_captured(self));
        crate::jobs::timed("tick: adopting", || {
            self.adopt_once_free();
            self.take_matched();
        });
        crate::jobs::timed("tick: carried marks", || {
            self.take_back_marks();
            self.take_back_view();
        });
        crate::jobs::timed("tick: keep view", || self.keep_view());
        crate::jobs::timed("tick: filter", || self.refresh_filter());
        crate::jobs::timed("tick: below", || self.refresh_below());
    }

    /// Brings the figures worked out from everything below a folder up to
    /// date, while they show: the largest files, the bytes by type, and when
    /// the open folder's items were added.
    fn refresh_below(&mut self) {
        let undated = self.list.undated(self.cwd);
        let of = crate::info::by_type_of(self.info_item(), self.info).map(|d| (d, 0));
        let mut pass = Pass {
            scanning: self.engine.scanning_everything(),
            engine: &mut self.engine,
            waker: self.waker.clone(),
            now: self.now,
        };
        let on_screen = (self.tab == Tab::Ncdu).then_some(self.cwd);
        let filter = &self.filter;
        let listed = self.list.refresh(
            &mut pass,
            on_screen,
            || filter.filtered().map(|f| f.matcher().clone()),
            filter.stamp(),
        );
        let types = self.info_breakdown.refresh(
            &mut pass,
            "info: by type",
            of,
            || {
                let dir = of.map_or(DirId::ROOT, |(d, _)| d);
                move |tree: &Tree, cancel: &crate::background::Cancel| {
                    crate::info::breakdown(tree, dir, crate::info::MOST, cancel)
                }
            },
            |_, _, _| {},
        );
        self.dirty |= listed || types;
        // The dates of a folder just opened are in, and its rows in their
        // order: the cursor is on the first, unless it was moved meanwhile.
        if undated && !self.list.undated(self.cwd) {
            if self.selected == self.list.unasked {
                self.selected = None;
            }
            let holds_any = |t: &Tree| t.children(self.cwd).next().is_some() || t.file_count(self.cwd) > 0;
            if self.list.none_added(self.cwd) && self.tree().is_some_and(holds_any) {
                self.say(self.words.message.none_added);
            }
        }
    }

    /// Where a thread says something for the status bar.
    pub fn notes(&self) -> crossbeam_channel::Sender<String> {
        self.notes.0.clone()
    }

    /// A message for the status bar, for a few seconds once drawn, or
    /// until the next key.
    pub fn say(&mut self, message: impl Into<String>) {
        self.message = Some((message.into(), None));
        self.dirty = true;
    }

    /// What a delete or replace did, marked done, on the status bar until a
    /// key is pressed, and for a few seconds whatever is.
    pub fn say_done(&mut self, outcome: impl Into<String>) {
        self.say_until_key(format!("{} {}", self.words.status.done_mark, outcome.into()));
    }

    /// `said` on the status bar, where a delete's progress goes, until a key
    /// is pressed once it has been there for [`OUTCOME_SECS`].
    pub fn say_until_key(&mut self, said: impl Into<String>) {
        self.outcome = Some((said.into(), None));
        self.dirty = true;
    }

    /// A delete or replace is under way.
    pub fn job_running(&self) -> bool {
        self.deleting.is_some() || self.replacing.is_some()
    }

    /// Whether one of `items` is, or holds or is inside, what the delete or
    /// replace under way, or one waiting its turn, acts on.
    pub fn taken(&self, items: &[Item]) -> bool {
        let claims = Claims::of(self);
        self.tree()
            .is_some_and(|tree| items.iter().any(|&i| claims.overlap(tree, i)))
    }

    /// Those of `items` nothing under way or waiting acts on, and how many
    /// the rest are.
    pub fn untaken(&self, items: Vec<Item>) -> (Vec<Item>, usize) {
        let Some(tree) = self.tree() else {
            return (items, 0);
        };
        let (claims, all) = (Claims::of(self), items.len());
        let free: Vec<Item> = items.into_iter().filter(|&i| !claims.overlap(tree, i)).collect();
        let taken = all - free.len();
        (free, taken)
    }

    /// Marks `items`, but for any being deleted or replaced, or waiting to
    /// be; with nothing else among them, says so.
    pub(crate) fn mark(&mut self, items: impl IntoIterator<Item = Item>) {
        let claims = Claims::of(self);
        let (taken, free): (Vec<Item>, Vec<Item>) = match self.tree() {
            Some(tree) => items.into_iter().partition(|&i| claims.fate(tree, i).is_some()),
            None => return,
        };
        if free.is_empty() && !taken.is_empty() {
            self.say(self.words.queue.taken);
        }
        self.marks.extend(free);
    }

    /// A dialog asks about items by the tree's ids, or is about to, once
    /// they are checked again; or a delete or replace acts on them: nothing
    /// changes the tree's folders under them.
    fn acting(&self) -> bool {
        matches!(self.overlay, Some(Overlay::Delete { .. } | Overlay::Replace(_)))
            || self.smart.rechecking()
            || self.job_running()
            || !self.queued.is_empty()
    }

    /// In how many seconds the changes gathered from the watch are to be
    /// read in: once they have stopped coming, the newest
    /// [`GATHER_SECS`] old; at once if a replay has ended, as it arrives
    /// all at once and says when it is over. None with none gathered.
    fn gathered_in(&self) -> Option<f64> {
        let folders = (!self.changed.is_empty() || !self.subtrees.is_empty()).then(|| self.settled_in());
        folders.into_iter().chain(self.everything_in()).reduce(f64::min)
    }

    /// In how many seconds everything is to be scanned again, the OS having
    /// lost track of changes: once they have stopped coming, and tss has
    /// rested since the last such scan ([`REST`]). None if it hasn't.
    fn everything_in(&self) -> Option<f64> {
        self.rescan_all
            .then(|| self.settled_in().max(self.rest_until - self.now).max(0.0))
    }

    /// Whether changes went by that neither the OS named nor a scan has yet
    /// read: the tree isn't live until everything is scanned again.
    pub fn missed_changes(&self) -> bool {
        self.rescan_all && self.incoming.is_none()
    }

    /// In how many seconds the changes gathered will have stopped coming.
    fn settled_in(&self) -> f64 {
        if self.catch_up.is_some_and(|c| c.history_done) {
            return 0.0;
        }
        let newest = self
            .changed
            .values()
            .chain(self.subtrees.values())
            .copied()
            .reduce(f64::max);
        newest.map_or(0.0, |at| (GATHER_SECS - (self.now - at)).max(0.0))
    }

    /// The fresh scan of everything, finished, takes the tree's place once
    /// nothing acts on the tree's folders by their ids.
    fn adopt_once_free(&mut self) {
        if self.incoming_done && !self.acting() {
            self.incoming_done = false;
            self.match_folders();
        }
    }

    /// Folder `dir` changed by tss itself, as a delete does, while a fresh
    /// scan of everything runs behind the tree: that scan may have read it
    /// before, so it is read again once the scan takes the tree's place.
    pub(crate) fn changed_behind(&mut self, dir: DirId) {
        if self.incoming.is_none() {
            return;
        }
        if let Some(path) = self.os_path(Item::Dir(dir)) {
            self.own_changes.insert(path.clone());
            self.changed.insert(path, self.now);
        }
    }

    /// The fresh tree has yet to learn of changes tss itself made while it
    /// was scanned: a search of it for duplicates would find copies that are
    /// links by now, and lose others with them as their folders are read.
    pub(crate) fn behind_own_changes(&self) -> bool {
        self.incoming.is_none() && !self.own_changes.is_empty()
    }

    /// `item` was deleted by tss: if a fresh scan of everything runs behind
    /// the tree, it is taken out of that one's too, and its folder read
    /// again after ([`App::changed_behind`]).
    pub(crate) fn deleted_behind(&mut self, item: Item) {
        let Some(tree) = self.tree().filter(|_| self.incoming.is_some()) else {
            return;
        };
        let (holder, gone) = match item {
            Item::Dir(d) => (tree.parent(d), Gone::Dir(model::name_hash(tree.name(d)))),
            Item::File { dir, name } => (Some(dir), Gone::File(name)),
        };
        let Some(holder) = holder else {
            return;
        };
        if let Some(path) = self.os_path(Item::Dir(holder)) {
            self.gone_behind.entry(path).or_default().insert(gone);
        }
        self.changed_behind(holder);
    }

    /// What the status bar says of a delete or replace: under way, how far
    /// it has got, and that it is stopping, if asked to; ended, what it did
    /// ([`App::say_done`]).
    pub fn job(&self) -> Option<String> {
        crate::delete::progress(self)
            .or_else(|| crate::duplicates::replacing::progress(self))
            .map(|p| match self.stopping {
                true => tss_strings::fill(self.words.status.stopping, &[("job", &p)]),
                false => p,
            })
            .map(|p| match self.queued.len() {
                0 => p,
                n => format!("{p} {}", tss_strings::fill(self.words.status.waiting, &[("count", &n)])),
            })
            .map(|p| format!("{} {p}", crate::ui::spinner(self.now, self.theme.ascii)))
            .or_else(|| self.outcome.as_ref().map(|(said, _)| said.clone()))
    }

    /// The status bar's message, while it lasts.
    pub fn message(&self) -> Option<&str> {
        self.message
            .as_ref()
            .filter(|(_, at)| at.is_none_or(|at| self.now - at < MESSAGE_SECS))
            .map(|(m, _)| m.as_str())
    }

    /// When the next frame is due for something that changes by itself: a
    /// message running out, or the scan's progress.
    pub fn wake_in(&self) -> Option<f64> {
        self.next_wake().map(|(due, _)| due)
    }

    /// As [`App::wake_in`], with what the wake is for: what the log names
    /// should the loop spin, woken at once again and again for it.
    pub fn next_wake(&self) -> Option<(f64, &'static str)> {
        self.wakes().into_iter().min_by(|a, b| a.0.total_cmp(&b.0))
    }

    /// Each wake due, in seconds, with what it is for.
    pub(crate) fn wakes(&self) -> Vec<(f64, &'static str)> {
        let mut wakes = Vec::new();
        let mut due = |s: f64, why: &'static str| wakes.push((s, why));
        // Quitting once a job stopped for it has ended: at once.
        if self.quit {
            due(0.0, "quitting");
        }
        if self.job_running() {
            due(0.05, "a delete or replace");
        }
        // Changes gathered are read in once they have stopped coming, and
        // only once nothing holds them up.
        if !self.acting()
            && !self.scanning()
            && let Some(gathered) = self.gathered_in()
        {
            due(gathered, "changes gathered");
        }
        // Listings left for the next pass, read in a slice at a time, and
        // the same for the Duplicates tab's readers.
        if !self.listings.1.is_empty() {
            due(0.0, "listings left");
        }
        // Folders below the one on screen to read again, and room to ask.
        if self.on_screen_first() && !self.verify.1.is_empty() && self.reading.len() < VERIFY_AT_ONCE {
            due(0.0, "the folder on screen read again");
        }
        if self.dupes.as_ref().is_some_and(crate::duplicates::Dupes::behind) {
            due(0.0, "the duplicates search");
        }
        // Files of several names met, whose other names to look for.
        if let Some(at) = self.other_names_due() {
            due(at, "other names");
        }
        // A scan running long enough for the status bar to say so.
        if let Some((at, _)) = self.scanning_since.filter(|_| self.scanning())
            && !self.scanning_shown()
        {
            due((at + SCANNING_SHOWN_AFTER - self.now).max(0.0), "the scan shown");
        }
        // The tab bar's spinners turn, whatever shows.
        if self.spinning() {
            due(
                crate::ui::SPIN_STEP - self.now.rem_euclid(crate::ui::SPIN_STEP),
                "a spinner",
            );
        }
        // Figures out of date, waiting for their pace.
        for (wake, why) in [
            (self.smart.wake_in(self.now), "the Smart tab"),
            (self.info_breakdown.wake_in(self.now), "the info panel"),
            (self.list.wake_in(self.now), "the largest files"),
            (self.list.dates_wake_in(self.now), "the dates added"),
            (self.space.wake_in(self.now), "the room left"),
        ] {
            if let Some(wake) = wake {
                due(wake, why);
            }
        }
        // A message's end: `tick` clears it; or its start, once drawn.
        if let Some((_, at)) = &self.message {
            let left = at.map_or(0.0, |at| MESSAGE_SECS - (self.now - at));
            due(left.max(0.0), "a message");
        }
        wakes
    }

    /// What the tree's changes since last asked would show: the folder on
    /// screen, or only the path and status bars (PLAN_responsive-
    /// interface.md, 4).
    pub fn changes_shown(&mut self) -> Shown {
        let now = self.engine.feed_now();
        let since = self.shown.replace(now);
        let (Some(since), Some(tree)) = (since, self.engine.tree()) else {
            return Shown::Screen;
        };
        let Some(changes) = self.engine.changes_since(since) else {
            return Shown::Screen;
        };
        changes
            .map(|c| match c {
                Change::Removed { dir, .. } if dir == self.cwd => Shown::Screen,
                Change::Removed { parent: d, .. }
                | Change::Scanning(d)
                | Change::Scanned(d)
                | Change::Listed(d)
                | Change::Folded(d)
                | Change::Files(d) => self.where_shown(tree, d),
            })
            .max()
            .unwrap_or(Shown::Nothing)
    }

    /// Whether a change to folder `dir` of `tree` shows on screen, in the
    /// folder there or below it, or only in the path and status bars.
    pub fn where_shown(&self, tree: &Tree, dir: DirId) -> Shown {
        if tree.is_live(dir) && tree.is_within(dir, self.cwd) {
            Shown::Screen
        } else {
            Shown::Elsewhere
        }
    }

    /// Opens folder `dir` in every tab, choosing `select` in it. If it is
    /// still being scanned, it is read first.
    pub fn open(&mut self, dir: DirId, select: Option<Item>) {
        // A folder folded by the memory limit is scanned again, and opened
        // as soon as it is back.
        if let Some(tree) = self.tree()
            && tree.flags(dir).contains(DirFlags::FOLDED)
        {
            let path = PathBuf::from(tss_scan::names::to_os(&tree.path(dir)));
            self.rescan(dir);
            self.reopen = Some(path);
            return;
        }
        if dir != self.cwd {
            self.cwd = dir;
            self.list.scroll = 0;
            self.focus_scan();
        }
        self.selected = select;
        self.dirty = true;
    }

    /// Asks the scan to read the folder on screen first: it, and the
    /// folders below it not yet listed.
    fn focus_scan(&self) {
        let (Some(tree), Some(rescanner)) = (self.tree(), &self.rescanner) else {
            return;
        };
        let mut unread = Vec::new();
        let mut stack = vec![self.cwd];
        while let Some(d) = stack.pop() {
            // A finished folder has nothing waiting below it.
            if !tree.flags(d).contains(DirFlags::SCANNING) {
                continue;
            }
            if !tree.flags(d).contains(DirFlags::LISTED) {
                unread.push(d);
                if unread.len() == FOCUS_MOST {
                    break;
                }
            }
            stack.extend(tree.children(d));
        }
        if !unread.is_empty() {
            rescanner.focus(&unread);
        }
    }

    /// Opens the folder above, choosing the one left.
    pub fn go_up(&mut self) {
        let Some(up) = self.tree().and_then(|t| t.parent(self.cwd)) else {
            self.say(self.words.message.at_top);
            return;
        };
        let left = self.cwd;
        self.open(up, Some(Item::Dir(left)));
    }

    /// After the tree changed: the folder on screen, the chosen item and the
    /// marks keep only what is still in it.
    /// The view goes up to the nearest folder that is.
    pub(crate) fn after_tree_change(&mut self) {
        let Some(tree) = self.engine.tree() else {
            return;
        };
        if !tree.is_live(self.cwd) {
            self.cwd = std::iter::successors(Some(self.cwd), |&d| tree.parent(d))
                .find(|&d| tree.is_live(d))
                .unwrap_or(DirId::ROOT);
            self.list.scroll = 0;
        }
        let shown = |i: Item| model::entry(tree, i).is_some();
        self.selected = self.selected.filter(|&s| shown(s));
        self.marks.retain(|&m| shown(m));
    }

    /// Applies one input event.
    pub fn handle(&mut self, event: &Event) {
        self.used_outline |= self.outlined && matches!(event, Event::Key(_) | Event::Mouse(_));
        // Moved on: the view a scan took away isn't gone back to.
        if matches!(event, Event::Key(k) if k.kind != KeyEventKind::Release)
            || matches!(event, Event::Mouse(m) if !matches!(m.kind, MouseEventKind::Moved))
        {
            self.returning = None;
        }
        match event {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.key(*k),
            Event::Mouse(m) => self.mouse(*m),
            Event::Paste(text) => self.paste(text),
            Event::Resize(..) => self.dirty = true,
            _ => {}
        }
    }

    /// Text pasted, which the terminal marks as such: typed into the filter
    /// drawer's row if the cursor is on one that takes typing, else let be.
    /// Never taken as keys, whatever letters it holds.
    fn paste(&mut self, text: &str) {
        self.dirty = true;
        if let Some(Overlay::Filter { row }) = self.overlay
            && crate::filter::paste(self, row, text)
        {
            return;
        }
        if let Some(Overlay::Help { scroll, search }) = &mut self.overlay {
            search.extend(
                text.lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !c.is_control()),
            );
            *scroll = 0;
            return;
        }
        info!(chars = text.chars().count(), "a paste, let be");
        self.say(self.words.message.paste_ignored);
    }

    /// One key, looked up in the table of bindings (`keys`): first in
    /// whatever is open over the tabs, then on the tab, then on every tab.
    fn key(&mut self, k: KeyEvent) {
        self.dirty = true;
        let read = |at: Option<f64>| at.is_some_and(|at| self.now - at >= OUTCOME_SECS);
        if k.code == KeyCode::Esc || self.outcome.as_ref().is_some_and(|&(_, at)| read(at)) {
            self.outcome = None;
        }
        self.message = None;
        // Ctrl-c quits whatever is open, asking first while a delete or
        // replace runs; asked, it answers.
        if Key::Ctrl('c').matches(&k) && self.overlay != Some(Overlay::Quit) {
            crate::quitting::ask(self);
            return;
        }
        match self.overlay.clone() {
            Some(Overlay::Quit) => crate::quitting::key(self, k),
            Some(Overlay::Options { row }) => match keys::action(Scope::Options, &k) {
                Some(Action::Tab(n)) => self.switch_tab(n),
                action => options::key(self, row, action),
            },
            Some(Overlay::Errors { row }) => match keys::action(Scope::Errors, &k) {
                Some(Action::Tab(n)) => self.switch_tab(n),
                action => errors::key(self, row, action),
            },
            Some(Overlay::Queue { row, taken }) => match keys::action(Scope::Queue, &k) {
                Some(Action::Tab(n)) => self.switch_tab(n),
                action => crate::queued::key(self, row, taken, action),
            },
            Some(Overlay::Filter { row }) => filter::key(self, row, k),
            Some(Overlay::Delete { .. }) => delete::key(self, k),
            Some(Overlay::Replace(_)) => crate::duplicates::replacing::key(self, k),
            Some(Overlay::Help { scroll, search }) => self.help_key(scroll, search, k),
            None => {
                let on_tab = match self.tab {
                    Tab::Ncdu => keys::action(Scope::Ncdu, &k),
                    Tab::Smart => keys::action(Scope::Smart, &k),
                    Tab::Duplicates => keys::action(Scope::Duplicates, &k),
                };
                if let Some(action) = on_tab.or_else(|| keys::action(Scope::All, &k)) {
                    self.act(action);
                }
            }
        }
    }

    /// Switches to the tab numbered `n` from 0, when more than one shows.
    pub fn switch_tab(&mut self, n: u8) {
        let tabs = self.tabs();
        if tabs.len() < 2 {
            self.say(self.words.message.one_tab);
        } else if let Some(&t) = tabs.get(usize::from(n)) {
            self.tab = t;
        }
    }

    /// Whether the info panel shows: asked for, in a window wide enough.
    pub fn info_shown(&self) -> bool {
        self.info && self.regions.width > crate::frame::INFO_NEEDS
    }

    /// What an action does with nothing open over the tabs.
    fn act(&mut self, action: Action) {
        match action {
            Action::Quit => crate::quitting::ask(self),
            Action::Help => {
                self.overlay = Some(Overlay::Help {
                    scroll: 0,
                    search: String::new(),
                });
            }
            Action::Info if !self.info && self.regions.width <= crate::frame::INFO_NEEDS => {
                self.say(self.words.message.info_narrow);
            }
            Action::Info => self.info = !self.info,
            // With it closed, Smart scrolls what it says under its list.
            Action::InfoUp | Action::InfoDown if !self.info_shown() && self.tab != Tab::Smart => {
                self.say(self.words.message.info_closed);
            }
            Action::InfoUp if self.info_scroll.act(Action::HalfPageUp) => {}
            Action::InfoDown if self.info_scroll.act(Action::HalfPageDown) => {}
            Action::InfoUp | Action::InfoDown => self.say(self.words.message.info_end),
            Action::Dismiss if self.info_shown() => self.info = false,
            Action::Dismiss if self.marks.is_empty() => self.say(self.words.message.no_marks),
            Action::Dismiss => {
                let said = tss_strings::fill(self.words.message.marks_cleared, &[("count", &self.marks.len())]);
                self.marks.clear();
                self.say(said);
            }
            Action::Errors => self.overlay = Some(Overlay::Errors { row: 0 }),
            Action::Queue => self.overlay = Some(Overlay::Queue { row: 0, taken: false }),
            Action::Filter => self.overlay = Some(Overlay::Filter { row: 0 }),
            // Without colour there's nothing to set.
            Action::Options if options::Choice::shown(self).is_empty() => {
                self.say(self.words.message.no_options);
            }
            Action::Options => self.overlay = Some(Overlay::Options { row: 0 }),
            Action::Tab(n) => self.switch_tab(n),
            // The folder of what the row stands for; on Smart and
            // Duplicates, a group's line stands for every item in it.
            Action::Rescan => {
                let dirs = match self.tab {
                    Tab::Ncdu => vec![self.selected.map_or(self.cwd, Item::folder)],
                    Tab::Smart => crate::smart::under_cursor(self).into_iter().map(Item::folder).collect(),
                    Tab::Duplicates => crate::duplicates::under_cursor(self)
                        .into_iter()
                        .map(Item::folder)
                        .collect(),
                };
                self.rescan_each(dirs);
            }
            Action::Reveal => {
                let item = match self.tab {
                    Tab::Ncdu => self.selected,
                    Tab::Smart => crate::smart::under_cursor(self).first().copied(),
                    Tab::Duplicates => crate::duplicates::under_cursor(self).first().copied(),
                };
                let item = item.unwrap_or(Item::Dir(self.cwd));
                if self.view_only {
                    self.say(self.words.message.view_only);
                } else if self.demo {
                    self.say(self.words.message.reveal);
                } else if self.over_ssh {
                    self.say(self.words.message.reveal_over_ssh);
                } else if let Some(path) = self.os_path(item) {
                    // Said now; the loop says otherwise if it can't.
                    self.requests.push(Request::Reveal(path));
                    self.say(self.words.message.revealed);
                }
            }
            Action::Shell => {
                if self.view_only {
                    self.say(self.words.message.view_only);
                } else if self.demo {
                    self.say(self.words.message.shell_demo);
                } else if let Some(path) = self.os_path(Item::Dir(self.cwd)) {
                    self.requests.push(Request::Shell(path));
                }
            }
            Action::Delete if self.tab == Tab::Ncdu => delete::ask(self, delete::Asking::Trash),
            Action::DeleteForGood if self.tab == Tab::Ncdu => delete::ask(self, delete::Asking::ForGood(1)),
            // Space marks or unmarks, then moves on to the next row, so
            // rows are marked one after another.
            Action::Mark if self.tab == Tab::Ncdu => {
                if let Some(item) = self.selected
                    && !self.marks.remove(&item)
                {
                    self.mark([item]);
                }
                crate::ncdu::act(self, Action::Down);
            }
            Action::ClearFilter if !self.filter.conditions().is_active() => self.say(self.words.message.no_filter),
            Action::ClearFilter => self.set_filter(tss_filter::Filter::default()),
            Action::Copy => {
                let paths = self.copied();
                self.copy(&paths);
            }
            Action::CopyFolder => {
                let folders = match self.tab {
                    Tab::Ncdu => self.os_path(Item::Dir(self.cwd)).into_iter().collect(),
                    Tab::Smart | Tab::Duplicates => {
                        let mut holding: Vec<PathBuf> = self
                            .copied()
                            .iter()
                            .filter_map(|p| p.parent())
                            .map(PathBuf::from)
                            .collect();
                        holding.sort();
                        holding.dedup();
                        holding
                    }
                };
                self.copy(&folders);
            }
            action => match self.tab {
                Tab::Ncdu => ncdu::act(self, action),
                Tab::Smart => crate::smart::act(self, action),
                Tab::Duplicates => crate::duplicates::act(self, action),
            },
        }
    }

    /// The help's keys, scrolled down `scroll` lines.
    /// A key in the help: typed into its search, which starts the list
    /// again from its top, or as the help's keys say. Esc clears the search
    /// first, and closes the help only with nothing searched for.
    fn help_key(&mut self, scroll: usize, mut search: String, k: KeyEvent) {
        let page = usize::from(self.regions.help_rows.max(1));
        let scroll = if keys::typed(&mut search, &k) {
            0
        } else {
            match keys::action(Scope::Help, &k) {
                Some(Action::Close) if k.code == KeyCode::Esc && !search.is_empty() => {
                    search.clear();
                    0
                }
                Some(Action::Close) => {
                    self.overlay = None;
                    return;
                }
                Some(Action::Down) => scroll.saturating_add(1),
                Some(Action::Up) => scroll.saturating_sub(1),
                Some(Action::PageDown) => scroll.saturating_add(page),
                Some(Action::PageUp) => scroll.saturating_sub(page),
                Some(Action::Home) => 0,
                Some(Action::End) => usize::MAX,
                _ => scroll,
            }
        };
        self.overlay = Some(Overlay::Help { scroll, search });
    }

    /// Opens `dialog`, at its top and not yet seen.
    pub(crate) fn open_dialog(&mut self, dialog: Overlay) {
        self.dialog_seen.set(false);
        self.scroll.top();
        self.overlay = Some(dialog);
    }

    /// The wheel turned a notch at `at`: over the info panel, that scrolls;
    /// else it does what the arrow keys do, in whatever they move.
    fn wheel(&mut self, down: bool, at: Position) {
        if self.overlay.is_none() && self.regions.info.is_some_and(|r| r.contains(at)) {
            let way = if down { Action::Down } else { Action::Up };
            for _ in 0..WHEEL_ROWS {
                self.dirty |= self.info_scroll.act(way);
            }
            return;
        }
        // A drawer has a few rows, each to stop at.
        let rows = match self.overlay {
            Some(Overlay::Options { .. } | Overlay::Filter { .. }) => 1,
            _ => WHEEL_ROWS,
        };
        let code = if down { KeyCode::Down } else { KeyCode::Up };
        for _ in 0..rows {
            self.key(KeyEvent::from(code));
        }
    }

    fn mouse(&mut self, m: MouseEvent) {
        if let MouseEventKind::ScrollDown | MouseEventKind::ScrollUp = m.kind {
            self.wheel(m.kind == MouseEventKind::ScrollDown, Position::new(m.column, m.row));
            return;
        }
        // What is open over the tabs takes the keys alone: a click on the
        // tab behind a dialog must not change what the dialog acts on.
        if self.overlay.is_some() {
            return;
        }
        let (col, row) = (m.column, m.row);
        if m.kind == MouseEventKind::Down(MouseButton::Left) {
            self.dirty = true;
            let double = self
                .last_click
                .is_some_and(|(t, c, r)| self.now - t < DOUBLE_CLICK_SECS && (c, r) == (col, row));
            self.last_click = Some((self.now, col, row));
            if row == 0
                && let Some(&(_, _, tab)) = self.regions.tabs.iter().find(|&&(a, b, _)| (a..b).contains(&col))
            {
                self.tab = tab;
                return;
            }
            if row == 1
                && let Some(&(_, _, dir)) = self.regions.crumbs.iter().find(|&&(a, b, _)| (a..b).contains(&col))
            {
                self.open(dir, None);
                return;
            }
            if self
                .regions
                .unreadable
                .is_some_and(|(a, b, y)| y == row && (a..b).contains(&col))
            {
                self.overlay = Some(Overlay::Errors { row: 0 });
                return;
            }
            if self.tab == Tab::Ncdu
                && let Some((r, first)) = self.regions.list
                && r.contains(Position::new(col, row))
            {
                ncdu::click(self, first + usize::from(row - r.y), double);
            }
        }
    }

    /// What an action acts on: the marked items, or the chosen one when
    /// nothing is marked.
    pub fn acted_on(&self) -> Vec<Item> {
        if self.marks.is_empty() {
            self.selected.into_iter().collect()
        } else {
            self.marks.iter().copied().collect()
        }
    }

    /// The paths `y` copies: what the cursor is on, marks or not; on Smart
    /// and Duplicates, a group's line stands for every item in it.
    fn copied(&mut self) -> Vec<PathBuf> {
        // What the cursor is on, whatever is marked.
        let items = match self.tab {
            Tab::Ncdu => self.selected.into_iter().collect(),
            Tab::Smart => crate::smart::under_cursor(self),
            Tab::Duplicates => crate::duplicates::under_cursor(self),
        };
        items.into_iter().filter_map(|i| self.os_path(i)).collect()
    }

    /// Puts `paths` on the clipboard, a line each, and says how many. A
    /// path holding a control character, or that isn't UTF-8, goes as
    /// bash and zsh read `$'…'`: one line, nothing in it a terminal or a
    /// line editor acts on, and pasted into a shell, that path. The rest go
    /// as they are, for a file manager or an editor.
    fn copy(&mut self, paths: &[PathBuf]) {
        use shell_quote::{Bash, QuoteRefExt};
        if paths.is_empty() {
            self.say(self.words.message.nothing_to_copy);
            return;
        }
        let lines: Vec<String> = paths
            .iter()
            // Whole, as where it is pasted `.` is another folder. Demo
            // mode's lie nowhere.
            .map(|p| match std::path::absolute(p) {
                Ok(whole) if !self.demo => whole,
                _ => p.clone(),
            })
            .map(|p| match p.to_str() {
                Some(text) if !text.chars().any(char::is_control) => text.to_owned(),
                _ => tss_scan::names::to_bytes(p.as_os_str()).as_ref().quoted(Bash),
            })
            .collect();
        let said = tss_strings::fill(self.words.message.copied, &[("count", &paths.len())]);
        self.requests.push(Request::Copy(lines.join("\n")));
        self.say(said);
    }

    /// `item`'s path, as the OS takes it.
    pub fn os_path(&self, item: Item) -> Option<PathBuf> {
        let tree = self.tree()?;
        let path = match item {
            Item::Dir(d) => tree.path(d),
            Item::File { dir, .. } => {
                let e = model::entry(tree, item)?;
                tss_scan::names::join([tree.path(dir).as_slice(), &e.name])
            }
        };
        Some(PathBuf::from(tss_scan::names::to_os(&path)))
    }

    /// Changes how every tab's list is sorted: again to reverse. Both are
    /// saved, and the status bar says how it is sorted now.
    pub fn sort_by(&mut self, by: NcduSort) {
        if by == NcduSort::Added && !self.list.dated {
            self.say(self.words.message.no_added);
            return;
        }
        let reverse = self.list.sort == by && !self.list.reverse;
        (self.list.sort, self.list.reverse) = (by, reverse);
        // Both each time: what was in force may not be what is saved, with
        // a flag given or where nothing has a date added.
        self.save(&NCDU_SORT, &by);
        self.save(&NCDU_REVERSE, &reverse);
        self.share_order();
        let m = &self.words.message;
        let how = match (by, reverse) {
            (NcduSort::Size, false) => m.by_size,
            (NcduSort::Size, true) => m.by_size_reverse,
            (NcduSort::Name, false) => m.by_name,
            (NcduSort::Name, true) => m.by_name_reverse,
            (NcduSort::Items, false) => m.by_items,
            (NcduSort::Items, true) => m.by_items_reverse,
            (NcduSort::Modified, false) => m.by_modified,
            (NcduSort::Modified, true) => m.by_modified_reverse,
            (NcduSort::Added, false) => m.by_added,
            (NcduSort::Added, true) => m.by_added_reverse,
        };
        self.say(tss_strings::fill(m.sorted, &[("how", &how)]));
    }

    /// The Smart and Duplicates tabs' lists put in the order the ncdu
    /// list's settings hold.
    fn share_order(&mut self) {
        let order = self.list.order();
        self.smart.set_order(order);
        if let Some(d) = &mut self.dupes {
            d.set_order(order);
        }
    }

    /// How many items the marks come to and how big they are, as deleting
    /// them would count them; none with nothing marked. Worked out again
    /// only once the marks or the tree change.
    pub fn marked(&self) -> Option<(usize, u64)> {
        use std::hash::{Hash, Hasher};
        if self.marks.is_empty() {
            return None;
        }
        let mut hasher = std::hash::DefaultHasher::new();
        self.marks.hash(&mut hasher);
        let key = (self.engine.feed_now(), hasher.finish());
        if let Some((k, sum)) = self.marked_sum.get()
            && k == key
        {
            return Some(sum);
        }
        let summary = crate::delete::summarise(self, self.marks.iter().copied().collect())?;
        let sum = (summary.items.len(), summary.size);
        self.marked_sum.set(Some((key, sum)));
        Some(sum)
    }

    /// The chosen item, if it is still there.
    pub fn chosen(&self) -> Option<model::Entry<'_>> {
        let tree = self.tree()?;
        model::entry(tree, self.selected?)
    }

    /// Puts the look `look` in force.
    pub fn set_look(&mut self, look: Look) {
        self.look = look;
        self.theme = Theme::new(look, self.terminal);
        self.dirty = true;
        self.ask_colours();
    }

    /// The look needs the terminal's own colours, and it hasn't been asked
    /// for them: the loop asks as it starts ([`crate::run::run`]).
    pub fn wants_colours(&self) -> bool {
        self.look.needs_colours(&self.terminal) && !self.colours_asked
    }

    /// Asks the terminal for its own colours, if the look now in force
    /// wants them ([`App::wants_colours`]).
    fn ask_colours(&mut self) {
        if self.wants_colours() {
            self.colours_asked = true;
            self.requests.push(Request::Colours);
        }
    }

    /// The terminal's answer to its colours being asked: its own text and
    /// background, or none if it didn't say. The theme is drawn with them.
    pub fn colours_answered(&mut self, colours: Option<crate::theme::Colours>) {
        self.colours_asked = true;
        self.terminal.colours = colours;
        self.theme = Theme::new(self.look, self.terminal);
        self.dirty = true;
    }

    /// Fills a template from the interface's words.
    pub fn fill(&self, template: &str, values: &[(&str, &dyn std::fmt::Display)]) -> String {
        tss_strings::fill(template, values)
    }
}

/// The marks' count and size, for the tree as the feed's cursor had it and
/// the marks as their hash.
type MarkedSum = ((tss_ingest::Cursor, u64), (usize, u64));

/// Where carried mark `c` is in `tree`, `scanning` or not.
fn find_carried(tree: &Tree, c: &Carried, scanning: bool) -> Found {
    let child = |d: DirId, name: &[u8]| tree.children(d).find(|&x| tree.name(x) == name);
    // Not found in a folder still being read, it may yet come.
    let missing = |d: DirId| {
        if tree.flags(d).contains(DirFlags::SCANNING) {
            Found::NotYet
        } else {
            Found::Gone
        }
    };
    // Deleted meanwhile, or scanned again itself.
    if !tree.is_live(c.parent) {
        return Found::Gone;
    }
    let Some(mut at) = child(c.parent, &c.name) else {
        return if scanning { Found::NotYet } else { Found::Gone };
    };
    for name in &c.below {
        match child(at, name) {
            Some(d) => at = d,
            None => return missing(at),
        }
    }
    match &c.file {
        None => Found::Here(Item::Dir(at)),
        Some(name) => {
            let here = tree
                .files_at(at, 0..tree.file_count(at) as u32)
                .any(|f| f.name == name.as_slice());
            if here {
                Found::Here(Item::file(at, name))
            } else if tree.flags(at).contains(DirFlags::LISTED) {
                Found::Gone
            } else {
                Found::NotYet
            }
        }
    }
}

mod other_names;

#[cfg(test)]
mod added_tests;
#[cfg(test)]
mod catch_up_tests;
#[cfg(test)]
mod feedback_tests;
#[cfg(test)]
mod reach_tests;
#[cfg(test)]
mod tests;
