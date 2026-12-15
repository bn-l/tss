//! `q` while a delete or replace runs: quitting then would cut it off part
//! way, so tss asks first. Asked again, the job begins nothing more: the
//! item in hand is finished, and the rest are left as they are, written
//! down as called off so `--recover` never acts on them; any waiting their
//! turn never start. tss quits once the job has ended, showing how far it
//! got until then.

use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tracing::info;

use crate::app::{App, Overlay};
use crate::keys::{self, Action, Scope};
use crate::panes;
use crate::text;
use crate::ui::Ink;

/// `q` or Ctrl-c: quits, or with a delete or replace under way, asks
/// first.
pub fn ask(app: &mut App) {
    if !app.job_running() {
        app.quit = true;
        return;
    }
    app.dialog_seen.set(false);
    app.overlay = Some(Overlay::Quit);
}

/// The keys while the question is open: one stops the job and quits only
/// once the question has been seen, so `q` pressed twice in a hurry, before
/// any frame, stops nothing.
pub fn key(app: &mut App, k: KeyEvent) {
    match keys::action(Scope::Quitting, &k) {
        Some(Action::Confirm) if app.dialog_seen.get() => {
            app.overlay = None;
            stop(app);
        }
        Some(Action::Keep) => app.overlay = None,
        _ => {}
    }
}

/// Stops the job under way after the item in hand; tss quits once it has
/// ended ([`poll`]).
fn stop(app: &mut App) {
    info!("asked to quit: the delete or replace under way stops after the item in hand");
    if let Some(d) = &app.deleting {
        d.stop();
    }
    if let Some(r) = &app.replacing {
        r.stop();
    }
    crate::queued::call_off(app);
    app.stopping = true;
}

/// Each pass of the loop: once a job stopped for quitting has ended, quits.
pub fn poll(app: &mut App) {
    if app.stopping && !app.job_running() {
        app.quit = true;
    }
}

/// Draws the question over `area`, with how far the job has got.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect) {
    let th = &app.theme;
    let w = &app.words.quit;
    let outer = 64.min(area.width.saturating_sub(4));
    let width = usize::from(outer.saturating_sub(6));
    let mut lines: Vec<(String, Ink)> = text::wrap(w.question, width)
        .into_iter()
        .map(|l| (l, Ink::new(th.text, th.panel).bold()))
        .collect();
    if let Some(job) = app.job() {
        lines.push((job, Ink::new(th.dim, th.panel)));
    }
    if !app.queued.is_empty() {
        let waiting = tss_strings::fill(w.waiting, &[("count", &app.queued.len())]);
        lines.push((waiting, Ink::new(th.warn, th.panel)));
    }
    lines.push((String::new(), Ink::new(th.dim, th.panel)));
    lines.extend(
        text::wrap(w.explain, width)
            .into_iter()
            .map(|l| (l, Ink::new(th.text, th.panel))),
    );
    let whole = panes::Dialog {
        title: w.title,
        width: outer,
        border: th.accent,
        lines: &lines,
        keys: w.keys,
        waiting: None,
        too_short: app.words.dialog.too_short,
    }
    .draw(th, buf, area);
    // Drawn whole: what it asks is on screen, so a key may answer it.
    app.dialog_seen.set(whole);
}
