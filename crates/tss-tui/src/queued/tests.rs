//! Deletes confirmed while another runs, as they are used: each waits its
//! turn, the list shows them live, and quitting, `x`, the disk changing and
//! what they act on overlapping are answered; and one delete whose items
//! have the tree scan a folder again part way.

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode};
use tss_strings::STRINGS;

use super::*;
use crate::app::Options;
use crate::testing::{
    asked_about, delete_for_good, folders_of, frame, on_disk, press, screen_rows, text, until_asking,
};

/// A folder on disk holding junk0 to junk4, each a folder of one file, a
/// folder with an odd name, and linked/, holding a.bin and b.bin, each a
/// file of two names, and sib/; the interface over its scan, deleting into a stand-in
/// Trash beside it, each item let through only as `permit` sends, and
/// reading and scanning folders again on the spot, into `sent`.
struct Held {
    app: App,
    permit: Sender<()>,
    sent: Arc<Mutex<Vec<tss_scan::Message>>>,
    root: PathBuf,
    trash: PathBuf,
    _dir: tempfile::TempDir,
}

/// A folder named with a newline and a terminal's colour code in it; on
/// Windows, which has no such names, with what turns text around and the
/// colour code's other form.
const ODD: &str = if cfg!(windows) {
    "odd\u{202e}name\u{9b}31m"
} else {
    "odd\nname\u{1b}[31m"
};

fn held() -> Held {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let root = dir.path().join("home");
    for name in ["junk0", "junk1", "junk2", "junk3", "junk4", ODD] {
        std::fs::create_dir_all(root.join(name)).expect("a folder");
        std::fs::write(root.join(name).join("f.bin"), vec![7u8; 9_000]).expect("a file");
    }
    std::fs::create_dir_all(root.join("linked/sib")).expect("a folder");
    std::fs::write(root.join("linked/sib/f.bin"), vec![8u8; 5_000]).expect("a file");
    std::fs::write(root.join("linked/a.bin"), vec![9u8; 12_000]).expect("a file");
    std::fs::hard_link(root.join("linked/a.bin"), root.join("twin.bin")).expect("a hard link");
    std::fs::write(root.join("linked/b.bin"), vec![6u8; 14_000]).expect("a file");
    std::fs::hard_link(root.join("linked/b.bin"), root.join("twin2.bin")).expect("a hard link");
    let (permit, permits) = channel::<()>();
    let permits = Mutex::new(permits);
    let (engine, ids) = on_disk(&root);
    let trash = dir.path().join("trash");
    let sent: Arc<Mutex<Vec<tss_scan::Message>>> = Arc::default();
    let rescanner = crate::testing::DiskRescanner {
        root: root.clone(),
        ids: ids.into(),
        sent: Arc::clone(&sent),
    };
    let app = App::new(engine, Options::default())
        .with_rescanner(Box::new(rescanner))
        .with_changes(crate::delete::Changes {
            deleter: Some(Arc::new(tss_delete::Deleter::new(
                tss_delete::Mode::Folder(trash.clone()),
                tss_delete::Protect::new(None, &root, &[]),
                tss_delete::Journal::at(dir.path().join("journal.jsonl")),
            ))),
            replacer: None,
            between: Some(Arc::new(move || {
                let _ = permits.lock().expect("the permits").recv();
            })),
        });
    Held {
        app,
        permit,
        sent,
        root,
        trash,
        _dir: dir,
    }
}

impl Held {
    /// Folder `name` in the tree.
    fn item(&self, name: &str) -> Item {
        let tree = self.app.tree().expect("a tree");
        Item::Dir(crate::model::dir_at(tree, &self.root.join(name)).unwrap_or_else(|| panic!("{name} in the tree")))
    }

    /// `name` chosen, and `d` and `y` pressed once the dialog can take them;
    /// with `for_good`, `D` thrice.
    fn delete(&mut self, name: &str, for_good: bool) {
        self.app.selected = Some(self.item(name));
        let key = if for_good { 'D' } else { 'd' };
        press(&mut self.app, KeyCode::Char(key));
        until_asking(&mut self.app);
        if for_good {
            press(&mut self.app, KeyCode::Char('D'));
            until_asking(&mut self.app);
            press(&mut self.app, KeyCode::Char('D'));
        } else {
            press(&mut self.app, KeyCode::Char('y'));
        }
    }

    /// Each of `names` marked, as Space with the cursor on it does.
    fn mark(&mut self, names: &[&str]) {
        for name in names {
            self.app.selected = Some(self.item(name));
            press(&mut self.app, KeyCode::Char(' '));
        }
    }

    /// The list's row showing `name`.
    fn row(&mut self, name: &str) -> String {
        let rows = screen_rows(&frame(&mut self.app));
        let row = rows.iter().find(|r| r.contains(name));
        row.unwrap_or_else(|| panic!("{name} shows")).clone()
    }

    /// One pass of the loop, as far as deleting and scanning go.
    fn pass(&mut self) {
        self.app.watch_tick();
        crate::delete::poll(&mut self.app);
        crate::duplicates::replacing::poll(&mut self.app);
        let sent: Vec<tss_scan::Message> = self.sent.lock().expect("the messages").drain(..).collect();
        for m in sent {
            self.app.scanning_engine().apply(m);
        }
        if self.app.scanning_engine().take_finish().is_some() {
            self.app.scan_finished();
        }
        frame(&mut self.app);
        self.app.now += 0.05;
    }

    /// Passes until `done`, letting an item through now and then.
    fn until(&mut self, done: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !done(&self.app) {
            assert!(start.elapsed() < Duration::from_secs(10), "never came about");
            let _ = self.permit.send(());
            self.pass();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Lets the delete under way, of one item, through, and passes until it
    /// has ended: the next waiting, if any, then starts, held.
    fn let_one(&mut self) {
        let was = self.app.deleting.as_ref().map(crate::delete::Deleting::items);
        self.permit.send(()).expect("the delete listens");
        let start = Instant::now();
        while self.app.deleting.as_ref().map(crate::delete::Deleting::items) == was {
            assert!(start.elapsed() < Duration::from_secs(10), "the delete never ended");
            self.pass();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Passes until the delete under way is deleting `name`, letting none
    /// through.
    fn under_way(&mut self, name: &str) -> bool {
        let item = self.item(name);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            self.pass();
            if self.app.deleting.as_ref().is_some_and(|d| d.items() == [item]) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        false
    }

    /// What the screen shows.
    fn shown(&mut self) -> String {
        text(&frame(&mut self.app))
    }

    fn there(&self, name: &str) -> bool {
        self.root.join(name).exists()
    }

    fn in_trash(&self, name: &str) -> bool {
        self.trash.join(name).exists()
    }

    /// The tree as a scan of the disk now finds it.
    fn right(&self) -> bool {
        folders_of(self.app.tree().expect("a tree")) == folders_of(on_disk(&self.root).0.tree().expect("a tree"))
    }
}

#[test]
fn a_delete_confirmed_while_another_runs_waits_its_turn_and_the_list_shows_each_live_until_all_done() {
    // Arrange: junk0 being moved to the Trash, held at its first item.
    let mut h = held();
    h.delete("junk0", false);
    assert!(h.under_way("junk0"), "junk0's delete never started");

    // Act: junk1 to the Trash, and junk2 for good, each confirmed while it
    // runs; the list opened; then each let through in turn.
    h.app.selected = Some(h.item("junk1"));
    press(&mut h.app, KeyCode::Char('d'));
    until_asking(&mut h.app);
    let dialog = h.shown();
    press(&mut h.app, KeyCode::Char('y'));
    let said = h.app.message().unwrap_or_default().to_owned();
    h.delete("junk2", true);
    press(&mut h.app, KeyCode::Char('Q'));
    let listed = h.shown();
    h.let_one();
    let after_one = h.shown();
    let trashed_first = h.in_trash("junk0");
    h.let_one();
    h.let_one();
    let done = h.shown();

    // Assert: the dialog said it would wait, the status bar that it does;
    // the list showed the one under way and each waiting, by name, and
    // then said all was done; each went in turn, as asked.
    assert!(dialog.contains("Another delete or replace"), "{dialog}");
    assert!(said.contains("queued"), "{said}");
    assert!(
        listed.contains(STRINGS.queue.under_way) && listed.contains("trashing"),
        "{listed}"
    );
    assert!(
        listed.contains("move junk1") && listed.contains("delete junk2"),
        "{listed}"
    );
    assert!(
        trashed_first && after_one.contains("delete junk2") && !after_one.contains("move junk1"),
        "{after_one}"
    );
    assert!(done.contains(STRINGS.queue.all_done), "{done}");
    assert!(h.in_trash("junk0") && h.in_trash("junk1"));
    assert!(!h.there("junk2") && !h.in_trash("junk2") && h.there("junk3"));
    assert!(h.right(), "the tree isn't as the disk is");
}

#[test]
fn with_marked_folders_being_deleted_shift_d_on_another_asks_about_that_one_which_goes_next() {
    // Arrange: junk0 and junk1 marked and being deleted for good, held at
    // the first.
    let mut h = held();
    h.mark(&["junk0", "junk1"]);
    delete_for_good(&mut h.app);
    assert!(h.app.deleting.is_some(), "the delete never started");

    // Act: the cursor on junk2, which isn't marked, and D.
    let junk2 = h.item("junk2");
    h.app.selected = Some(junk2);
    press(&mut h.app, KeyCode::Char('D'));
    let asked = asked_about(&mut h.app);
    let dialog = h.shown();

    // Assert: a dialog, about junk2 alone, that says it will wait.
    assert_eq!(asked, Some(vec![junk2]), "{dialog}");
    assert!(dialog.contains("Delete 1 item"), "{dialog}");
    assert!(dialog.contains("Another delete or replace"), "{dialog}");

    // Act: D twice more; then all let through.
    press(&mut h.app, KeyCode::Char('D'));
    until_asking(&mut h.app);
    press(&mut h.app, KeyCode::Char('D'));
    let waiting: Vec<Vec<Item>> = h.app.queued.iter().map(Queued::items).collect();
    h.until(|a| !a.job_running() && a.queued.is_empty());

    // Assert: it waited its turn and went, and nothing else did.
    assert_eq!(waiting, [vec![junk2]]);
    assert!(!h.there("junk0") && !h.there("junk1") && !h.there("junk2"));
    assert!(h.there("junk3") && h.there("junk4"));
    assert!(h.right(), "the tree isn't as the disk is");
}

#[test]
fn others_marked_while_marked_ones_are_deleted_are_asked_about_without_those() {
    // Arrange: junk0 and junk1 marked and being deleted.
    let mut h = held();
    h.mark(&["junk0", "junk1"]);
    delete_for_good(&mut h.app);

    // Act: Space on junk1, being deleted, then on junk2 and junk3; then d.
    h.mark(&["junk1"]);
    let said = h.app.message().unwrap_or_default().to_owned();
    h.mark(&["junk2", "junk3"]);
    let marked = h.app.marks.clone();
    press(&mut h.app, KeyCode::Char('d'));
    let asked = asked_about(&mut h.app);

    // Assert: what is being deleted can't be marked, and says so; the
    // dialog is about the two new ones.
    let new = std::collections::BTreeSet::from([h.item("junk2"), h.item("junk3")]);
    assert_eq!(said, STRINGS.queue.taken);
    assert_eq!(marked, new);
    assert_eq!(asked.map(|a| a.into_iter().collect()), Some(new));
}

#[test]
fn a_marked_folder_holding_what_is_being_deleted_is_left_out_and_the_rest_asked_about() {
    // Arrange: linked/sib being deleted.
    let mut h = held();
    h.delete("linked/sib", true);
    assert!(h.under_way("linked/sib"));

    // Act: linked/, which holds it, and junk0 marked; then d.
    h.mark(&["linked", "junk0"]);
    press(&mut h.app, KeyCode::Char('d'));
    let asked = asked_about(&mut h.app);
    let dialog = h.shown();

    // Assert: a dialog about junk0, saying one was left out, and why.
    assert_eq!(asked, Some(vec![h.item("junk0")]), "{dialog}");
    assert!(dialog.contains("1 left out"), "{dialog}");
}

#[test]
fn shift_d_on_what_is_being_deleted_opens_the_list_that_shows_it_going_and_says_why() {
    // Arrange: junk0 being deleted, junk1 waiting.
    let mut h = held();
    h.delete("junk0", true);
    assert!(h.under_way("junk0"));
    h.delete("junk1", true);

    for name in ["junk0", "junk1"] {
        // Act
        h.app.selected = Some(h.item(name));
        press(&mut h.app, KeyCode::Char('D'));
        let opened = matches!(h.app.overlay, Some(Overlay::Queue { .. }));
        let shown = h.shown();
        press(&mut h.app, KeyCode::Esc);

        // Assert: the list, never nothing; Esc closes it.
        assert!(opened, "{name}: {shown}");
        assert!(shown.contains(STRINGS.queue.title), "{name}: {shown}");
        assert!(shown.contains("delete junk1"), "{name}: {shown}");
        assert!(shown.contains("lready being deleted"), "{name}: {shown}");
        assert!(h.app.overlay.is_none(), "{name}");
    }
}

#[test]
fn the_rows_of_what_is_being_deleted_and_what_waits_say_so_until_they_are_gone() {
    // Arrange: junk0 and junk1 marked and being deleted; junk2 waiting.
    let mut h = held();
    h.mark(&["junk0", "junk1"]);
    delete_for_good(&mut h.app);
    h.delete("junk2", true);

    // Act
    let rows = ["junk0", "junk1", "junk2", "junk3"].map(|name| h.row(name));
    h.app.selected = Some(h.item("junk0"));
    press(&mut h.app, KeyCode::Enter);
    let inside = h.row("f.bin");

    // Assert: a file in one being deleted says so too.
    assert!(rows[0].contains("deleting") && rows[1].contains("deleting"), "{rows:?}");
    assert!(rows[2].contains("waiting"), "{rows:?}");
    assert!(
        !rows[3].contains("deleting") && !rows[3].contains("waiting"),
        "{rows:?}"
    );
    assert!(inside.contains("deleting"), "{inside}");
}

#[test]
fn what_a_delete_under_way_or_waiting_acts_on_cant_be_deleted_again_and_tss_says_so() {
    // Arrange: junk0 being deleted, junk1 waiting.
    let mut h = held();
    h.delete("junk0", false);
    assert!(h.under_way("junk0"));
    h.delete("junk1", false);

    // Act: d on junk0, on the file inside it, on junk1, then on junk3.
    let mut asked = Vec::new();
    let file = {
        let Item::Dir(d) = h.item("junk0") else { unreachable!() };
        Item::file(d, b"f.bin")
    };
    for item in [h.item("junk0"), file, h.item("junk1"), h.item("junk3")] {
        h.app.selected = Some(item);
        press(&mut h.app, KeyCode::Char('d'));
        let dialog = matches!(h.app.overlay, Some(Overlay::Delete { .. }));
        asked.push((dialog, h.app.message().unwrap_or_default().to_owned()));
        h.app.overlay = None;
    }

    // Assert: refused, saying why, but for junk3.
    let taken = STRINGS.queue.taken;
    assert_eq!(
        asked,
        [
            (false, taken.to_owned()),
            (false, taken.to_owned()),
            (false, taken.to_owned()),
            (true, String::new())
        ]
    );
}

#[test]
fn x_in_the_list_calls_off_the_chosen_waiting_one_and_it_never_runs_while_a_paste_calls_off_nothing() {
    // Arrange: junk0 under way; junk1 and junk2 waiting; the list open.
    let mut h = held();
    h.delete("junk0", false);
    assert!(h.under_way("junk0"));
    h.delete("junk1", false);
    h.delete("junk2", false);
    press(&mut h.app, KeyCode::Char('Q'));

    // Act: a paste holding x; then the second chosen, and x.
    h.app.handle(&Event::Paste("xxQq".into()));
    let after_paste = h.app.queued.len();
    press(&mut h.app, KeyCode::Down);
    press(&mut h.app, KeyCode::Char('x'));
    let said = h.app.message().unwrap_or_default().to_owned();
    let listed = h.shown();
    let left: Vec<Vec<Item>> = h.app.queued.iter().map(Queued::items).collect();
    let junk1 = h.item("junk1");
    h.until(|a| !a.job_running() && a.queued.is_empty());

    // Assert: the status bar says which was called off; the list holds
    // the other.
    assert_eq!(after_paste, 2, "a paste called something off");
    assert!(said.contains("called off") && said.contains("junk2"), "{said}");
    assert_eq!(left, [vec![junk1]]);
    assert!(listed.contains("move junk1"), "{listed}");
    assert!(h.in_trash("junk1") && h.there("junk2") && !h.in_trash("junk2"));
}

#[test]
fn quitting_while_others_wait_says_so_and_calls_them_off_so_none_starts() {
    // Arrange: junk0 under way, junk1 waiting.
    let mut h = held();
    h.delete("junk0", false);
    assert!(h.under_way("junk0"));
    h.delete("junk1", false);

    // Act: q; drawn; q again; then the job let finish.
    press(&mut h.app, KeyCode::Char('q'));
    let asked = h.shown();
    press(&mut h.app, KeyCode::Char('q'));
    let waiting = h.app.queued.len();
    h.until(|a| !a.job_running());
    crate::quitting::poll(&mut h.app);

    // Assert: it said what waits won't start; nothing did, and tss quits.
    assert!(asked.contains("1 more waiting won't start"), "{asked}");
    assert_eq!(waiting, 0);
    assert!(h.app.quit && h.there("junk1") && !h.in_trash("junk1"));
}

#[test]
fn one_waiting_whose_folder_went_meanwhile_is_refused_as_gone_and_the_tree_follows_the_disk() {
    // Arrange: junk0 under way, junk1 waiting.
    let mut h = held();
    h.delete("junk0", false);
    assert!(h.under_way("junk0"));
    h.delete("junk1", false);

    // Act: junk1 deleted behind tss's back before its turn.
    std::fs::remove_dir_all(h.root.join("junk1")).expect("deleted");
    h.until(|a| !a.job_running() && a.queued.is_empty());
    for _ in 0..5 {
        h.app.watch_tick();
        h.pass();
        h.app.now += 1.0;
    }

    // Assert: refused, and the tree as the disk has it.
    assert!(!h.in_trash("junk1"));
    assert!(h.right(), "the tree isn't as the disk is");
}

#[test]
fn one_waiting_inside_a_folder_the_one_before_needs_scanned_again_still_goes_and_the_tree_ends_as_the_disk_is() {
    // Arrange: linked/a.bin, a file of two names, being deleted, held:
    // taking it out has linked/ read again. linked/sib waiting its turn.
    let mut h = held();
    let file = {
        let Item::Dir(d) = h.item("linked") else { unreachable!() };
        Item::file(d, b"a.bin")
    };
    h.app.selected = Some(file);
    press(&mut h.app, KeyCode::Char('d'));
    until_asking(&mut h.app);
    press(&mut h.app, KeyCode::Char('y'));
    h.delete("linked/sib", false);

    // Act: both let go, and the loop goes on until all is done.
    h.until(|a| !a.job_running() && a.queued.is_empty() && !a.scanning());
    let said = h.app.message().unwrap_or_default().to_owned();
    for _ in 0..5 {
        h.pass();
    }

    // Assert: sib went, by its own number; and the tree is as the disk is.
    assert!(!h.there("linked/a.bin") && h.there("twin.bin"));
    assert!(!said.contains("called off"), "{said}");
    assert!(!h.there("linked/sib") && h.in_trash("sib"));
    assert!(h.right(), "the tree isn't as the disk is");
}

#[test]
fn two_files_of_several_names_deleted_together_from_one_folder_both_leave_the_tree_however_slow_the_delete() {
    // Arrange: linked/a.bin and linked/b.bin, each a file of two names, in
    // one delete: taking such a file out of the tree has its folder read
    // again, and what holds the other must still name it.
    let mut h = held();
    let Item::Dir(linked) = h.item("linked") else {
        unreachable!()
    };
    let both = vec![Item::file(linked, b"a.bin"), Item::file(linked, b"b.bin")];
    crate::delete::ask_for(&mut h.app, both, Vec::new(), crate::delete::Asking::Trash);
    until_asking(&mut h.app);
    press(&mut h.app, KeyCode::Char('y'));

    // Act: the first let through; the loop goes round a while, as it does
    // while a delete is slow; then the rest, and on until all is in.
    h.permit.send(()).expect("the delete listens");
    for _ in 0..40 {
        h.pass();
        std::thread::sleep(Duration::from_millis(2));
    }
    h.until(|a| !a.job_running() && !a.scanning());
    for _ in 0..5 {
        h.pass();
    }

    // Assert: both gone, their other names kept; the tree as the disk is.
    assert!(!h.there("linked/a.bin") && !h.there("linked/b.bin"));
    assert!(h.there("twin.bin") && h.there("twin2.bin"));
    assert!(h.right(), "the tree isn't as the disk is");
}

#[test]
fn the_list_draws_at_any_size_its_odd_names_made_safe() {
    // Arrange: junk0 under way; the odd name and junk1 waiting.
    let mut h = held();
    h.delete("junk0", false);
    assert!(h.under_way("junk0"));
    h.delete(ODD, false);
    h.delete("junk1", false);
    press(&mut h.app, KeyCode::Char('Q'));

    // Act: drawn at every size from one cell up.
    let mut shown = Vec::new();
    for (w, ht) in [(1, 1), (5, 2), (20, 6), (40, 8), (80, 24), (200, 60)] {
        let area = ratatui::layout::Rect::new(0, 0, w, ht);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        crate::frame::render(&mut h.app, &mut buf, area);
        shown.push(text(&buf));
    }

    // Assert: no control character reaches the screen; at 80 columns, the
    // odd name shows, escaped.
    for s in &shown {
        assert!(!s.chars().any(|c| c.is_control()), "{s:?}");
    }
    let wide = &shown[4];
    assert!(wide.contains("odd") && wide.contains("move junk1"), "{wide}");
}

#[test]
fn the_list_and_the_question_before_quitting_scroll_in_a_window_too_short_for_them() {
    // Arrange: one under way, five waiting.
    use crate::testing::{boxed, boxes, key, unshown, window};
    let mut h = held();
    h.delete("junk0", false);
    assert!(h.under_way("junk0"));
    for name in ["junk1", "junk2", "junk3", "junk4", ODD] {
        h.delete(name, false);
    }

    // Act: the list, to its end; then the question `q` asks, to its end,
    // and answered.
    key(&mut h.app, KeyCode::Char('Q'));
    let title = STRINGS.queue.title;
    let first = boxed(&window(&mut h.app, 60, 12), title);
    key(&mut h.app, KeyCode::End);
    let end = boxed(&window(&mut h.app, 60, 12), title);
    key(&mut h.app, KeyCode::Esc);
    key(&mut h.app, KeyCode::Char('q'));
    let asked = boxes(&mut h.app, (44, 11), KeyCode::Down, STRINGS.quit.title);
    key(&mut h.app, KeyCode::Char('q'));

    // Assert
    assert_eq!((first.above, first.below), (false, true), "{first:#?}");
    assert_eq!((end.above, end.below), (true, false), "{end:#?}");
    assert_eq!(unshown(&asked, STRINGS.quit.explain), Vec::<&str>::new());
    assert!(asked[0].below && !asked[asked.len() - 1].below, "{asked:#?}");
    assert!(h.app.stopping, "q didn't answer it");
}
