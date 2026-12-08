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
use std::sync::mpsc::{Receiver, TryRecvError};

use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::warn;
use tss_duplicates::Candidate;
use tss_duplicates::replace::{How, Refused};
use tss_scan::{DirId, names};

use crate::app::{App, Overlay};
use crate::keys::{self, Action, Scope};
use crate::panes;
use crate::strings;
use crate::text;
use crate::ui::{self, Ink};

/// What the dialog offers to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub how: How,
    /// Each copy with the file it becomes a clone or link of.
    pub pairs: Vec<(Candidate, Candidate)>,
    /// For a folder group: the folders replaced, and their original.
    pub folders: Vec<Candidate>,
    pub original: Option<Candidate>,
    /// What replacing them frees.
    pub frees: u64,
}

/// Replacing under way: each pair's result, as it comes.
pub struct Replacing {
    plan: Plan,
    results: Receiver<(usize, Result<(), Refused>)>,
    ok: Vec<bool>,
    left: usize,
}

/// `c` or `l`: opens the dialog for `pairs`, or says why not.
pub fn ask(app: &mut App, plan: Option<Plan>) {
    let w = &app.words.replace;
    if app.read_only {
        app.say(w.read_only);
        return;
    }
    if app.changes.is_none() {
        return;
    }
    if app.replacing.is_some() {
        app.say(w.busy);
        return;
    }
    if app.mutating() {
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
        Some(Action::Confirm) if app.dialog_seen.get() && !app.mutating() => {
            app.overlay = None;
            start(app, plan);
        }
        _ => {}
    }
}

/// Replaces the copies on a thread of their own.
fn start(app: &mut App, plan: Plan) {
    let replacer = app.changes.as_ref().and_then(|c| c.replacer.clone());
    let (send, results) = std::sync::mpsc::channel();
    let (pairs, how) = (plan.pairs.clone(), plan.how);
    let spawned = std::thread::Builder::new().name("tss-replace".into()).spawn(move || {
        for (i, (copy, original)) in pairs.iter().enumerate() {
            let result = replacer.as_ref().map_or(Ok(()), |r| r.replace(copy, original, how));
            if send.send((i, result)).is_err() {
                return;
            }
        }
    });
    if let Err(e) = spawned {
        warn!("can't start replacing: {e}");
        app.say(e.to_string());
        return;
    }
    app.replacing = Some(Replacing {
        ok: vec![false; plan.pairs.len()],
        left: plan.pairs.len(),
        plan,
        results,
    });
}

/// Takes in what the thread has done; once it is all done, shows it on the
/// tab and says so. True while replacing goes on.
pub fn poll(app: &mut App) -> bool {
    let Some(mut r) = app.replacing.take() else {
        return false;
    };
    loop {
        match r.results.try_recv() {
            Ok((i, result)) => {
                r.left -= 1;
                app.dirty = true;
                match result {
                    Ok(()) => r.ok[i] = true,
                    Err(why) => {
                        let name = names::escape(&r.plan.pairs[i].0.name).into_owned();
                        warn!(path = %r.plan.pairs[i].0.path.display(), "not replaced: {why}");
                        let said = strings::fill(app.words.replace.refused, &[("name", &name), ("why", &why)]);
                        app.say(said);
                    }
                }
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                r.left = 0;
                break;
            }
        }
    }
    if r.left > 0 {
        app.replacing = Some(r);
        return true;
    }
    finish(app, &r);
    false
}

/// Shows what was replaced on the tab, says so, and scans again the
/// folders whose totals a hard link changed.
fn finish(app: &mut App, r: &Replacing) {
    let done: Vec<&(Candidate, Candidate)> = r
        .plan
        .pairs
        .iter()
        .zip(&r.ok)
        .filter(|(_, ok)| **ok)
        .map(|(p, _)| p)
        .collect();
    if done.is_empty() {
        return;
    }
    // A folder counts once every one of its files is replaced.
    let whole: Vec<&Candidate> = r
        .plan
        .folders
        .iter()
        .filter(|f| {
            r.plan
                .pairs
                .iter()
                .zip(&r.ok)
                .all(|((copy, _), ok)| *ok || !copy.path.starts_with(&f.path))
        })
        .collect();
    let freed: u64 = done.iter().map(|(copy, _)| copy.allocated).sum();
    if let (Some(d), Some(tree)) = (app.dupes.as_mut(), app.engine.tree()) {
        match r.plan.how {
            How::Link => {
                d.unlist(
                    tree,
                    done.iter().map(|(copy, _)| copy.path.as_path()),
                    whole.iter().map(|f| f.dir),
                );
            }
            How::Clone => {
                d.cloned(done.iter().map(|(c, o)| (c, o)));
                if let Some(original) = &r.plan.original {
                    d.cloned(whole.iter().map(|&f| (f, original)));
                }
            }
        }
    }
    let template = match r.plan.how {
        How::Clone => app.words.replace.cloned,
        How::Link => app.words.replace.linked,
    };
    let said = strings::fill(template, &[("count", &done.len()), ("size", &text::size(freed))]);
    app.say(said);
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
        let Some(tree) = app.tree() else {
            return;
        };
        let tops: Vec<DirId> = holders
            .iter()
            .copied()
            .filter(|&h| !holders.iter().any(|&o| o != h && tree.is_within(h, o)))
            .collect();
        for h in tops {
            app.rescan_subtree(h);
        }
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
    let question = strings::fill(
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
    let frees = strings::fill(w.frees, &[("size", &text::size(plan.frees))]);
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
    let height = 5 + lines.len() as u16;
    let r = panes::centred(area, outer, height);
    // Drawn whole: what it asks is on screen, so a key may confirm it.
    app.dialog_seen.set(r.width >= outer && r.height >= height);
    if r.width < 8 || r.height < 6 {
        return;
    }
    ui::panel(buf, r, title, th.accent, th.panel, Ink::new(th.accent, th.panel).bold());
    let (x, mut y) = (r.x + 3, r.y + 2);
    for (line, ink) in &lines {
        ui::put(buf, x, y, line, width, *ink);
        y += 1;
    }
    let mut kx = x;
    for (i, (key, what)) in w.keys.iter().filter_map(|k| strings::key_line(k)).enumerate() {
        let ink = if i == 0 {
            Ink::new(th.accent_text, th.accent).bold()
        } else {
            Ink::new(th.text, th.chrome_hi).bold()
        };
        kx = ui::put(buf, kx, r.bottom() - 2, &format!(" {key} "), 10, ink);
        kx = ui::put(
            buf,
            kx,
            r.bottom() - 2,
            &format!(" {what}  "),
            20,
            Ink::new(th.dim, th.panel),
        );
    }
}
