//! What the interface's tests share: a generated tree, scanned by the real
//! workers on the in-memory file system into the real engine, and able to
//! be scanned again.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use tss_fakefs::memfs::MemFs;
use tss_fakefs::{Shape, Tree, run_scan};
use tss_ingest::{Engine, Keep};
use tss_scan::portable::Portable;
use tss_scan::{DirId, DirIds, Message, Scan, ScanOptions};

use crate::app::{App, Rescanner};

/// The screen the tests draw on.
pub const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 140,
    height: 40,
};

/// One pass of the loop: its tick, then a frame, as the loop draws one
/// after input, so the regions and the lists are what the user sees.
pub fn frame(app: &mut App) -> Buffer {
    app.tick();
    app.changes_shown();
    let mut buf = Buffer::empty(AREA);
    crate::frame::render(app, &mut buf, AREA);
    buf
}

/// Passes of the loop, the interface's clock going on, until `done` says
/// what a worker works out is in.
pub fn until(app: &mut App, done: impl Fn(&App) -> bool) {
    let start = std::time::Instant::now();
    loop {
        frame(app);
        if done(app) {
            return;
        }
        assert!(start.elapsed().as_secs() < 30, "the worker finished");
        std::thread::sleep(std::time::Duration::from_millis(2));
        app.now += 0.05;
    }
}

/// Passes of the loop until the delete dialog open has been drawn whole
/// and its items checked on disk: only then does a key confirm it.
pub fn until_asking(app: &mut App) {
    until(app, |a| {
        a.dialog_seen.get()
            && matches!(&a.overlay, Some(crate::app::Overlay::Delete { summary, .. }) if summary.captured.is_some())
    });
}

/// What the delete dialog asks about, once what was pressed has been
/// answered: none if no dialog opened.
pub fn asked_about(app: &mut App) -> Option<Vec<crate::model::Item>> {
    until(app, |a| !a.smart.rechecking() && a.capturing.is_none());
    match &app.overlay {
        Some(crate::app::Overlay::Delete { summary, .. }) => Some(summary.items.clone()),
        _ => None,
    }
}

/// `D` pressed three times, each once the dialog can take it: what is
/// marked, or chosen, goes for good.
pub fn delete_for_good(app: &mut App) {
    press(app, KeyCode::Char('D'));
    until_asking(app);
    press(app, KeyCode::Char('D'));
    until_asking(app);
    press(app, KeyCode::Char('D'));
}

/// `app`, whose deletes and replaces each wait at their first item while
/// what this gives is true.
pub fn hold_jobs(app: &mut App) -> Arc<std::sync::atomic::AtomicBool> {
    let hold = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let held = Arc::clone(&hold);
    app.changes = app.changes.take().map(|c| crate::delete::Changes {
        between: Some(Arc::new(move || {
            while held.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        })),
        ..c
    });
    hold
}

/// `app`, deleting into a stand-in Trash in `dir`, beside the folder
/// `home` it scanned there, as `d` and `y` do.
pub fn into_trash(app: App, dir: &std::path::Path) -> App {
    let deleter = tss_delete::Deleter::new(
        tss_delete::Mode::Folder(dir.join("trash")),
        tss_delete::Protect::new(None, &dir.join("home"), &[]),
        tss_delete::Journal::at(dir.join("journal.jsonl")),
    );
    app.with_changes(crate::delete::Changes {
        deleter: Some(Arc::new(deleter)),
        replacer: None,
        between: None,
    })
}

/// A key pressed, then a pass of the loop.
pub fn press(app: &mut App, code: KeyCode) {
    app.handle(&Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    frame(app);
}

/// What a frame shows, as text.
pub fn text(buf: &Buffer) -> String {
    buf.content().iter().map(|c| c.symbol()).collect()
}

/// What a frame shows, a string a row.
pub fn screen_rows(buf: &Buffer) -> Vec<String> {
    let area = buf.area;
    (area.top()..area.bottom())
        .map(|y| (area.left()..area.right()).map(|x| buf[(x, y)].symbol()).collect())
        .collect()
}

/// What a window `w` columns by `h` rows shows, after a pass of the loop.
pub fn window(app: &mut App, w: u16, h: u16) -> Buffer {
    app.tick();
    app.changes_shown();
    let area = Rect::new(0, 0, w, h);
    let mut buf = Buffer::empty(area);
    crate::frame::render(app, &mut buf, area);
    buf
}

/// A key pressed, and nothing drawn: [`press`] draws a tall screen.
pub fn key(app: &mut App, code: KeyCode) {
    app.handle(&Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

/// What a window `w` by `h` shows, now and each time `code` is pressed, up
/// to where pressing it changes nothing more.
pub fn screens(app: &mut App, w: u16, h: u16, code: KeyCode) -> Vec<Buffer> {
    let mut seen = vec![window(app, w, h)];
    for _ in 0..5_000 {
        key(app, code);
        let now = window(app, w, h);
        if seen.last() == Some(&now) {
            return seen;
        }
        seen.push(now);
    }
    panic!("{code:?} never came to the end");
}

/// A box on the screen.
#[derive(Debug, PartialEq)]
pub struct Boxed {
    /// What is inside its borders, a string a row.
    pub rows: Vec<String>,
    /// An arrow in it, or on its borders, says there is more above, or below.
    pub above: bool,
    pub below: bool,
}

impl Boxed {
    /// What it says, row after row, with no spaces and none of the marks
    /// beside it: words broken over rows are whole in it.
    pub fn squashed(&self) -> String {
        squashed(&self.rows.concat())
    }
}

/// The box titled `title` on each of [`screens`], each once: beside it, a
/// figure on the status bar may change by itself.
pub fn boxes(app: &mut App, (w, h): (u16, u16), code: KeyCode, title: &str) -> Vec<Boxed> {
    let mut seen: Vec<Boxed> = screens(app, w, h, code).iter().map(|b| boxed(b, title)).collect();
    seen.dedup();
    seen
}

/// The words of `said` that none of `seen` shows.
pub fn unshown<'a>(seen: &[Boxed], said: &'a str) -> Vec<&'a str> {
    let seen: Vec<String> = seen.iter().map(Boxed::squashed).collect();
    said.split_whitespace()
        .filter(|word| !seen.iter().any(|s| s.contains(word)))
        .collect()
}

/// `s` with no spaces in it.
pub fn squashed(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The box titled `title`.
pub fn boxed(buf: &Buffer, title: &str) -> Boxed {
    let area = buf.area;
    let line = |y: u16, from: u16, to: u16| (from..to).map(|x| buf[(x, y)].symbol()).collect::<String>();
    let top = format!("╭─ {title} ");
    let (left, y0) = (0..area.height)
        .flat_map(|y| (0..area.width).map(move |x| (x, y)))
        .find(|&(x, y)| buf[(x, y)].symbol() == "╭" && line(y, x, area.width).starts_with(&top))
        .unwrap_or_else(|| panic!("no box titled {title:?}:\n{}", screen_rows(buf).join("\n")));
    let right = (left..area.width)
        .find(|&x| buf[(x, y0)].symbol() == "╮")
        .expect("its corner");
    let y1 = (y0..area.height)
        .find(|&y| buf[(left, y)].symbol() == "╰")
        .expect("its foot");
    let all: String = (y0..=y1).map(|y| line(y, left, right + 1)).collect();
    Boxed {
        rows: (y0 + 1..y1).map(|y| line(y, left + 1, right)).collect(),
        above: all.contains('▲'),
        below: all.contains('▼'),
    }
}

/// Whether `row` shows a spinner.
pub fn spinning(row: &str) -> bool {
    ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
        .iter()
        .any(|s| row.contains(s))
}

/// An engine holding the whole scan of the tree generated from `seed`,
/// about `entries` entries.
pub fn scanned(seed: u64, entries: u64) -> Engine {
    scan(seed, entries).0
}

/// The same, with the generated tree and the scan's ids, for rescans.
pub fn scan(seed: u64, entries: u64) -> (Engine, Arc<Tree>, Arc<DirIds>) {
    let sim = Arc::new(tss_fakefs::generate(&Shape::new(seed, entries)));
    let scan = Scan::new(MemFs::new(Arc::clone(&sim)), PathBuf::from("/"), ScanOptions::default());
    let mut engine = Engine::new(b"home", Keep::Tree);
    run_scan(&scan, 2, seed, |m| engine.apply(m));
    assert!(engine.is_finished(), "the scan ended");
    (engine, sim, scan.ids())
}

/// Scans folders of the generated tree again, on the spot, keeping their
/// messages for the test to apply as the loop would.
pub struct SimRescanner {
    pub sim: Arc<Tree>,
    /// The ids of the scan rescans belong to: a fresh scan of everything's
    /// once one has started.
    pub ids: Mutex<Arc<DirIds>>,
    pub sent: Arc<Mutex<Vec<Message>>>,
    /// Each focus asked for.
    pub focused: Arc<Mutex<Vec<Vec<DirId>>>>,
}

impl SimRescanner {
    fn ids(&self) -> Arc<DirIds> {
        Arc::clone(&self.ids.lock().expect("the ids"))
    }

    /// Folder `path`'s own attributes and its listing.
    pub fn listing(&self, path: &std::path::Path) -> crate::app::Listing {
        let inside = path
            .strip_prefix("home")
            .map_err(|_| std::io::Error::other("not in the scan"))?;
        let entry = self
            .sim
            .find(tss_scan::names::to_bytes(inside.as_os_str()))
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
        tss_scan::listing(&MemFs::new(Arc::clone(&self.sim)).rooted_at(entry), path)
    }
}

impl Rescanner for SimRescanner {
    fn fresh(&self) -> DirId {
        self.ids().next()
    }

    fn everything(&self, _estimate: Option<u64>) -> std::io::Result<Engine> {
        // Scanned to its end on the spot: the loop then finds it finished.
        let scan = Scan::new(
            MemFs::new(Arc::clone(&self.sim)),
            PathBuf::from("/"),
            ScanOptions::default(),
        );
        let mut engine = Engine::new(b"home", Keep::Tree);
        run_scan(&scan, 2, 1, |m| engine.apply(m));
        *self.ids.lock().expect("the ids") = scan.ids();
        Ok(engine)
    }

    fn start(&self, path: PathBuf, root: DirId) -> std::io::Result<()> {
        // The tree's paths start with its root's name, `home`.
        let inside = path.strip_prefix("home").expect("a path in the scan");
        let entry = self
            .sim
            .find(tss_scan::names::to_bytes(inside.as_os_str()))
            .expect("a folder of the generated tree");
        let fs = MemFs::new(Arc::clone(&self.sim)).rooted_at(entry);
        let scan = Scan::under(fs, path, ScanOptions::default(), self.ids(), root);
        let mut sent = self.sent.lock().expect("the messages");
        run_scan(&scan, 1, 1, |m| sent.push(m));
        Ok(())
    }

    fn focus(&self, dirs: &[DirId]) {
        self.focused.lock().expect("the focuses").push(dirs.to_vec());
    }

    /// Read on the spot, on the caller's thread: the listing is in the
    /// interface's hands at its next look.
    fn list(&self, path: PathBuf, done: crate::app::Listed) {
        done(self.listing(&path));
    }
}

/// An engine holding a scan of the real folder `root`, read with the
/// portable backend, and the scan's ids, for rescans.
pub fn on_disk(root: &std::path::Path) -> (Engine, Arc<DirIds>) {
    let scan = Scan::new(Portable, root.to_owned(), ScanOptions::default());
    let mut engine = Engine::new(&tss_scan::names::to_bytes(root.as_os_str()), Keep::Tree);
    run_scan(&scan, 1, 1, |m| engine.apply(m));
    assert!(engine.is_finished(), "the scan ended");
    (engine, scan.ids())
}

/// Every folder of `tree` by its path below the top, with its totals: to
/// compare a tree with a scan of the same disk.
pub fn folders_of(tree: &tss_tree::Tree) -> std::collections::BTreeMap<Vec<u8>, tss_tree::Totals> {
    let mut out = std::collections::BTreeMap::new();
    let mut stack = vec![(DirId::ROOT, Vec::new())];
    while let Some((d, path)) = stack.pop() {
        for c in tree.children(d) {
            stack.push((c, tss_scan::names::join([path.as_slice(), tree.name(c)])));
        }
        out.insert(path, tree.totals(d));
    }
    out
}

/// Scans folders of a real folder again, on the spot, with the portable
/// backend, keeping their messages for the test to apply as the loop
/// would.
pub struct DiskRescanner {
    pub root: PathBuf,
    pub ids: Mutex<Arc<DirIds>>,
    pub sent: Arc<Mutex<Vec<Message>>>,
}

impl DiskRescanner {
    fn ids(&self) -> Arc<DirIds> {
        Arc::clone(&self.ids.lock().expect("the ids"))
    }
}

impl Rescanner for DiskRescanner {
    fn fresh(&self) -> DirId {
        self.ids().next()
    }

    fn start(&self, path: PathBuf, root: DirId) -> std::io::Result<()> {
        let scan = Scan::under(Portable, path, ScanOptions::default(), self.ids(), root);
        let mut sent = self.sent.lock().expect("the messages");
        run_scan(&scan, 1, 1, |m| sent.push(m));
        Ok(())
    }

    fn focus(&self, _: &[DirId]) {}

    fn list(&self, path: PathBuf, done: crate::app::Listed) {
        done(tss_scan::listing(&Portable, &path));
    }

    fn everything(&self, _estimate: Option<u64>) -> std::io::Result<Engine> {
        let (engine, ids) = on_disk(&self.root);
        *self.ids.lock().expect("the ids") = ids;
        Ok(engine)
    }
}
