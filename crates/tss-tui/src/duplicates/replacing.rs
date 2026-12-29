//! `c` and `l` on the Duplicates tab (plan, section 9.6): the chosen copy,
//! or every copy of the chosen group, replaced with a clone or a hard link
//! of its original, after a dialog says what that means. A folder's copies
//! are replaced file by file, each paired with the original's file at the
//! same path, so only folders laid out alike can be. The work runs on a
//! thread of its own (`tss_duplicates::replace` re-checks and compares
//! every file before it acts); in demo mode nothing on disk is touched.
//!
//! When it is done the tab shows the change at once: a linked copy is no
//! longer a copy, and a cloned one frees nothing more. A hard link changes
//! what the folders holding it total, so those are scanned again.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};

use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::{debug, info, warn};
use tss_duplicates::Candidate;
use tss_duplicates::replace::{How, Refused};
use tss_scan::{DirId, names};

use crate::app::{App, Overlay};
use crate::keys::{self, Action, Scope};
use crate::model::{self, Item};
use crate::panes;
use crate::text;
use crate::ui::Ink;

/// What the dialog offers to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub how: How,
    /// Each copy with the file it becomes a clone or link of.
    pub pairs: Vec<(Candidate, Candidate)>,
    /// Folders replaced, each with its original: for a folder group, or
    /// several.
    pub folders: Vec<(Candidate, Candidate)>,
    /// What replacing them frees.
    pub frees: u64,
}

impl Plan {
    /// What it acts on: every copy and original, and the folders replaced.
    pub fn items(&self) -> Vec<Item> {
        let file = |c: &Candidate| Item::File {
            dir: c.dir,
            name: model::name_hash(&c.name),
        };
        self.pairs
            .iter()
            .flat_map(|(copy, original)| [file(copy), file(original)])
            .chain(self.folders.iter().map(|(f, _)| Item::Dir(f.dir)))
            .collect()
    }

    /// What it replaces: every copy, and the folders of copies.
    pub fn replaced(&self) -> Vec<Item> {
        let file = |c: &Candidate| Item::File {
            dir: c.dir,
            name: model::name_hash(&c.name),
        };
        self.pairs
            .iter()
            .map(|(copy, _)| file(copy))
            .chain(self.folders.iter().map(|(f, _)| Item::Dir(f.dir)))
            .collect()
    }
}

/// What the replacing thread says.
enum Replaced {
    /// A pair replaced, or refused.
    Pair(usize, Result<(), Refused>),
    /// Once all are: the folders holding the copies, each with its own
    /// sizes after, and when it was modified: renaming a clone or a link
    /// into a folder changes when it was.
    Holders(Vec<crate::delete::Resized>),
}

/// Replacing under way: each pair's result, as it comes.
pub struct Replacing {
    plan: Plan,
    results: Receiver<Replaced>,
    /// The folders holding the copies, measured after.
    resized: Vec<crate::delete::Resized>,
    /// Set, the threads begin nothing more: tss is quitting.
    stop: Arc<AtomicBool>,
    ok: Vec<bool>,
    /// Not yet done, or refused: once the threads have ended, those never
    /// begun, stopped.
    left: usize,
    /// The threads have ended: everything they did is in.
    ended: bool,
    refused: usize,
    /// When it began, for the log.
    began: std::time::Instant,
}

impl Replacing {
    /// What it acts on.
    pub fn items(&self) -> Vec<Item> {
        self.plan.items()
    }

    /// What it replaces.
    pub fn replaced(&self) -> Vec<Item> {
        self.plan.replaced()
    }

    /// The copies it replaces.
    #[cfg(test)]
    pub fn copies(&self) -> impl Iterator<Item = &std::path::Path> {
        self.plan.pairs.iter().map(|(copy, _)| &*copy.path)
    }

    /// Begins nothing more: the pairs in hand are finished, the rest left
    /// as they are.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Waits for the threads to end, their results unread: for quitting
    /// with no interface left to show them.
    pub fn wait(self) {
        for _ in self.results.iter() {}
    }
}

/// `c` or `l`: opens the dialog for `pairs`, or says why not.
pub fn ask(app: &mut App, plan: Option<Plan>) {
    let w = &app.words.replace;
    if app.read_only {
        app.say(w.read_only);
        return;
    }
    if app.changes.is_none() {
        app.say(app.words.message.view_only);
        return;
    }
    if plan.as_ref().is_some_and(|p| app.taken(&p.items())) {
        crate::queued::already(app);
        return;
    }
    if plan.as_ref().is_some_and(|p| app.scanning_at(&p.items())) {
        app.say(w.scanning);
        return;
    }
    match plan {
        Some(plan) if !plan.pairs.is_empty() => {
            app.dialog_seen.set(false);
            app.overlay = Some(Overlay::Replace(plan));
        }
        _ => app.say(w.nothing),
    }
}

/// The keys while the dialog is open. Unseen, or with the tree changing
/// under it, it waits.
pub fn key(app: &mut App, k: KeyEvent) {
    let Some(Overlay::Replace(plan)) = app.overlay.clone() else {
        return;
    };
    match keys::action(Scope::Dialog, &k) {
        Some(Action::Keep) => app.overlay = None,
        Some(Action::Confirm) if app.dialog_seen.get() && !app.mutating_at(&plan.items()) => {
            app.overlay = None;
            crate::queued::start_or_queue(app, crate::queued::Queued::Replace(plan));
        }
        _ => {}
    }
}

/// Pairs a thread replaces with one wait for the journal to reach the
/// disk: on macOS each wait took 3.6 ms, two a pair, before.
const BATCH: usize = 64;

/// Threads replacing at most: each pair is read whole twice to compare it,
/// then cloned or linked, and the disk serves several at once.
const THREADS: usize = 8;

/// Replaces the copies on threads of their own, a core each at most. Pairs
/// that share an original stay on one thread, in order.
pub(crate) fn start(app: &mut App, plan: Plan) {
    let replacer = app.changes.as_ref().and_then(|c| c.replacer.clone());
    let between = app.changes.as_ref().and_then(|c| c.between.clone());
    let (send, results) = std::sync::mpsc::channel();
    let (pairs, how) = (plan.pairs.clone(), plan.how);
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(1, THREADS);
    let mut shares: Vec<Vec<usize>> = vec![Vec::new(); threads];
    let mut thread_of: std::collections::HashMap<PathBuf, usize> = std::collections::HashMap::new();
    for (i, (_, original)) in pairs.iter().enumerate() {
        let next = thread_of.len() % threads;
        shares[*thread_of.entry(original.path.clone()).or_insert(next)].push(i);
    }
    let mut holders: Vec<(DirId, PathBuf)> = pairs
        .iter()
        .filter_map(|(copy, _)| Some((copy.dir, copy.path.parent()?.to_owned())))
        .collect();
    holders.sort();
    holders.dedup();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let spawned = std::thread::Builder::new().name("tss-replace".into()).spawn(move || {
        std::thread::scope(|scope| {
            for share in shares.into_iter().filter(|s| !s.is_empty()) {
                // Kept to say why, should the thread not start.
                let (unstarted, said) = (share.clone(), send.clone());
                let (send, replacer, between, pairs) = (send.clone(), replacer.clone(), between.clone(), &pairs);
                let stopped = &*stopped;
                let worker = std::thread::Builder::new()
                    .name("tss-replace-pair".into())
                    .spawn_scoped(scope, move || {
                        let mut pause = between.as_ref().map(|between| || between());
                        for chunk in share.chunks(BATCH) {
                            if stopped.load(Ordering::Relaxed) {
                                return;
                            }
                            let Some(replacer) = &replacer else {
                                // Demo mode: nothing on disk is touched.
                                for &i in chunk {
                                    if let Some(pause) = &mut pause {
                                        pause();
                                    }
                                    if stopped.load(Ordering::Relaxed) || send.send(Replaced::Pair(i, Ok(()))).is_err()
                                    {
                                        return;
                                    }
                                }
                                continue;
                            };
                            let batch: Vec<(Candidate, Candidate)> = chunk.iter().map(|&i| pairs[i].clone()).collect();
                            let mut gone = false;
                            let pause = pause.as_mut().map(|p| p as &mut dyn FnMut());
                            replacer.replace_all(&batch, how, stopped, pause, |j, result| {
                                gone |= send.send(Replaced::Pair(chunk[j], result)).is_err();
                            });
                            if gone {
                                return;
                            }
                        }
                    });
                if let Err(e) = worker {
                    warn!("can't start a thread to replace copies: {e}");
                    for i in unstarted {
                        let refused = Refused::Failed(std::io::Error::other(e.to_string()));
                        let _ = said.send(Replaced::Pair(i, Err(refused)));
                    }
                }
            }
        });
        let resized = holders
            .iter()
            .filter_map(|(d, path)| {
                let (now, modified) = crate::delete::own_sizes(path)?;
                Some((*d, now, modified))
            })
            .collect();
        let _ = send.send(Replaced::Holders(resized));
    });
    if let Err(e) = spawned {
        warn!("can't start replacing: {e}");
        app.say(tss_strings::fill(app.words.replace.cant_start, &[("error", &e)]));
        return;
    }
    info!(
        files = plan.pairs.len(),
        mb = plan.pairs.iter().map(|(c, _)| c.allocated).sum::<u64>() / 1_000_000,
        how = ?plan.how,
        "replacing started"
    );
    app.replacing = Some(Replacing {
        ok: vec![false; plan.pairs.len()],
        stop,
        left: plan.pairs.len(),
        ended: false,
        refused: 0,
        began: std::time::Instant::now(),
        plan,
        results,
        resized: Vec::new(),
    });
}

/// What the status bar says while copies are replaced: how many of how
/// many files.
pub fn progress(app: &App) -> Option<String> {
    let r = app.replacing.as_ref()?;
    let w = &app.words.status;
    let template = match r.plan.how {
        How::Clone => w.cloning,
        How::Link => w.linking,
    };
    let count = r.plan.pairs.len();
    Some(tss_strings::fill(
        template,
        &[
            ("done", &text::count((count - r.left) as u64)),
            ("count", &text::count(count as u64)),
        ],
    ))
}

/// Takes in what the thread has done; once it is all done, shows it on the
/// tab and says so. True while replacing goes on.
pub fn poll(app: &mut App) -> bool {
    let Some(mut r) = app.replacing.take() else {
        return false;
    };
    loop {
        match r.results.try_recv() {
            Ok(Replaced::Holders(resized)) => r.resized = resized,
            Ok(Replaced::Pair(i, result)) => {
                r.left -= 1;
                app.dirty = true;
                match result {
                    Ok(()) => r.ok[i] = true,
                    Err(why) => {
                        r.refused += 1;
                        let name = names::escape(&r.plan.pairs[i].0.name).into_owned();
                        warn!("not replaced: {}", why.logged());
                        debug!(path = %r.plan.pairs[i].0.path.display(), "not replaced: {why}");
                        let said = tss_strings::fill(app.words.replace.refused, &[("name", &name), ("why", &why)]);
                        app.say(said);
                    }
                }
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                r.ended = true;
                break;
            }
        }
    }
    if !r.ended {
        app.replacing = Some(r);
        return true;
    }
    finish(app, &r);
    crate::queued::next(app);
    false
}

/// Shows what was replaced on the tab, says so, takes in the folders
/// holding the copies as they are now, and scans again those whose totals
/// a hard link changed.
fn finish(app: &mut App, r: &Replacing) {
    for &(dir, now, modified) in &r.resized {
        if app.tree().is_some_and(|t| t.is_within(dir, DirId::ROOT)) {
            app.engine.resize(dir, now, modified);
        }
    }
    let done: Vec<&(Candidate, Candidate)> = r
        .plan
        .pairs
        .iter()
        .zip(&r.ok)
        .filter(|(_, ok)| **ok)
        .map(|(p, _)| p)
        .collect();
    // A scan of everything running behind the tree may have read the
    // copies' folders before: each is read again once that scan takes its
    // place. A link's ends are scanned again below in any case.
    for (copy, _) in &done {
        app.changed_behind(copy.dir);
    }
    let freed: u64 = done.iter().map(|(copy, _)| copy.allocated).sum();
    info!(
        replaced = done.len(),
        refused = r.refused,
        stopped = r.left,
        mb = freed / 1_000_000,
        how = ?r.plan.how,
        seconds = r.began.elapsed().as_secs_f64(),
        "replacing finished"
    );
    if done.is_empty() {
        app.say_done(tss_strings::fill(
            app.words.replace.refused_all,
            &[("count", &r.refused)],
        ));
        return;
    }
    app.space.refresh();
    // A folder counts once every one of its files is replaced.
    let whole: Vec<&(Candidate, Candidate)> = r
        .plan
        .folders
        .iter()
        .filter(|(f, _)| {
            r.plan
                .pairs
                .iter()
                .zip(&r.ok)
                .all(|((copy, _), ok)| *ok || !copy.path.starts_with(&f.path))
        })
        .collect();
    let total = |app: &App| app.dupes.as_ref().map(|d| d.total() / 1_000_000);
    let before = total(app);
    if let (Some(d), Some(tree)) = (app.dupes.as_mut(), app.engine.tree()) {
        match r.plan.how {
            How::Link => {
                d.unlist(
                    tree,
                    done.iter().map(|(copy, _)| copy),
                    whole.iter().map(|(f, _)| f.dir),
                );
            }
            How::Clone => {
                d.cloned(done.iter().map(|(c, o)| (c, o)));
                d.cloned(whole.iter().map(|(f, o)| (f, o)));
            }
        }
    }
    info!(
        before_mb = before,
        after_mb = total(app),
        "in duplicates, as the tab says: links are off it at once, clones once its list is built again"
    );
    let template = match r.plan.how {
        How::Clone => app.words.replace.cloned,
        How::Link => app.words.replace.linked,
    };
    let mut said = tss_strings::fill(template, &[("count", &done.len()), ("size", &text::size(freed))]);
    if r.refused > 0 {
        said.push_str(" · ");
        said.push_str(&tss_strings::fill(
            app.words.delete.refused_count,
            &[("count", &r.refused)],
        ));
    }
    app.say_done(said);
    if r.plan.how == How::Link {
        // Both ends of each new link: the original's folder didn't count a
        // file with other names when it was scanned, so it is read again
        // as much as the copy's, the top folder too.
        let mut holders: Vec<DirId> = done
            .iter()
            .flat_map(|(copy, original)| [copy.dir, original.dir])
            .collect();
        holders.sort_unstable();
        holders.dedup();
        crate::queued::rescan_once_done(app, holders);
    }
    app.after_tree_change();
}

/// The folder paths a plan's copies are in, as said in the dialog.
fn where_(plan: &Plan) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = plan
        .pairs
        .iter()
        .filter_map(|(c, _)| c.path.parent().map(PathBuf::from))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Draws the dialog over `area`.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, plan: &Plan) {
    let th = &app.theme;
    let w = &app.words.replace;
    let outer = 66.min(area.width.saturating_sub(4));
    let width = outer.saturating_sub(6);
    let demo = app.changes.as_ref().is_some_and(|c| c.replacer.is_none());
    let (title, about) = match plan.how {
        How::Clone => (w.title_clone, w.about_clone),
        How::Link => (w.title_link, w.about_link),
    };
    let folders = where_(plan).len();
    let mut lines: Vec<(String, Ink)> = Vec::new();
    let question = match plan.how {
        How::Clone => w.question_clone,
        How::Link => w.question_link,
    };
    let size: u64 = plan.pairs.iter().map(|(c, _)| c.size).sum();
    let question = tss_strings::fill(
        question,
        &[
            ("count", &plan.pairs.len()),
            ("size", &text::size(size)),
            ("folders", &folders),
        ],
    );
    for l in text::wrap(&question, usize::from(width)) {
        lines.push((l, Ink::new(th.text, th.panel).bold()));
    }
    let frees = tss_strings::fill(w.frees, &[("size", &text::size(plan.frees))]);
    lines.push((frees, Ink::new(th.dim, th.panel)));
    lines.push((String::new(), Ink::new(th.dim, th.panel)));
    for para in [about, w.checked] {
        for l in text::wrap(para, usize::from(width)) {
            lines.push((l, Ink::new(th.text, th.panel)));
        }
    }
    if demo {
        for l in text::wrap(app.words.delete.demo, usize::from(width)) {
            lines.push((l, Ink::new(th.warn, th.panel)));
        }
    }
    let whole = panes::Dialog {
        title,
        width: outer,
        border: th.accent,
        lines: &lines,
        keys: w.keys,
        waiting: app.mutating_at(&plan.items()).then_some(app.words.dialog.settling),
        too_short: app.words.dialog.too_short,
    }
    .draw(th, buf, area);
    // Drawn whole: what it asks is on screen, so a key may confirm it.
    app.dialog_seen.set(whole);
}
