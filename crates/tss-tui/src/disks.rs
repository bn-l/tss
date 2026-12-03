//! The disks overlay (`D`): mounted file systems with how full each is, to
//! pick one to scan, in the ways the studies compare.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::{App, Overlay};
use crate::color::Rgb;
use crate::theme::Theme;
use crate::ui::{self, Ink};
use crate::{panes, text, views};

/// How the disks overlay is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum View {
    /// A table in a box, as `df` and `gdu -d` print it.
    #[default]
    Table,
    /// A card for each disk.
    Cards,
    /// A drawer down the right, three lines a disk.
    Drawer,
    /// Over the whole tab, as `tss --disks` would open: where to scan.
    Start,
}

/// One mounted file system.
pub struct Disk {
    pub name: &'static str,
    pub mount: &'static str,
    /// Internal, external, network or disk image.
    pub kind: &'static str,
    pub fs: &'static str,
    pub size: u64,
    pub used: u64,
    /// Anything to know before scanning it.
    pub note: &'static str,
}

impl Disk {
    fn free(&self) -> u64 {
        self.size - self.used
    }

    fn frac(&self) -> f64 {
        self.used as f64 / self.size as f64
    }
}

/// The demo's disks. The scan is of `~`, on the first.
pub const DISKS: [Disk; 5] = [
    Disk {
        name: "Macintosh HD",
        mount: "/",
        kind: "internal",
        fs: "APFS",
        size: 994_662_584_320,
        used: 731_412_000_000,
        note: "scanned: ~",
    },
    Disk {
        name: "Backup",
        mount: "/Volumes/Backup",
        kind: "external",
        fs: "APFS",
        size: 1_999_844_147_200,
        used: 1_891_000_000_000,
        note: "Time Machine",
    },
    Disk {
        name: "Photos",
        mount: "/Volumes/Photos",
        kind: "external",
        fs: "exFAT",
        size: 1_000_068_874_240,
        used: 388_210_000_000,
        note: "",
    },
    Disk {
        name: "media",
        mount: "/Volumes/media",
        kind: "network",
        fs: "SMB",
        size: 7_999_999_999_000,
        used: 5_912_000_000_000,
        note: "not answering",
    },
    Disk {
        name: "Xcode",
        mount: "/Volumes/Xcode",
        kind: "disk image",
        fs: "HFS+",
        size: 12_884_901_888,
        used: 12_611_000_000,
        note: "read-only",
    },
];

/// Keys while the overlay is open.
pub fn key(app: &mut App, row: usize, k: KeyEvent) {
    let last = DISKS.len() - 1;
    let mut row = row.min(last);
    if app.tab_key(k.code) {
        return;
    }
    match k.code {
        KeyCode::Esc | KeyCode::Char('q' | 'D') => {
            app.overlay = None;
            return;
        }
        KeyCode::Up | KeyCode::Char('k') => row = row.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => row = (row + 1).min(last),
        KeyCode::Enter => {
            let d = &DISKS[row];
            app.say(format!("scan {}: demo, so only ~ is there", d.mount));
            app.overlay = None;
            return;
        }
        _ => {}
    }
    app.overlay = Some(Overlay::Disks { row });
}

/// Draws the overlay in the app's chosen view, `row` being the cursor's.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    match app.opts.shown.disks {
        View::Table => table(app, buf, area, row),
        View::Cards => cards(app, buf, area, row),
        View::Drawer => drawer(app, buf, area, row),
        View::Start => start(app, buf, area, row),
    }
}

const TITLE: &str = "Disks";
const KEYS: &str = "↑↓ choose  ↵ scan  esc close";

/// The bar's colour: the list's folder colour, or the warning colour when
/// less than a tenth is free.
fn fill(th: &Theme, d: &Disk) -> Rgb {
    if d.frac() >= 0.9 {
        th.warn
    } else {
        th.list_kind.map_or(th.dim, |(folder, _)| folder.to_rgb())
    }
}

fn note_ink(th: &Theme, d: &Disk, bg: Rgb) -> Ink {
    match d.note {
        "not answering" => Ink::new(th.error, bg),
        "scanned: ~" => Ink::new(th.accent, bg),
        _ => Ink::new(th.faint, bg),
    }
}

/// A: a table in a box.
fn table(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    let th = &app.theme;
    let r = panes::centred(area, 136, DISKS.len() as u16 + 8);
    let inner = panes::boxed(th, buf, r, TITLE, th.accent);
    // Name, mounted on, kind, size, used, free, the bar and its percentage, note.
    let cols = [2u16, 16, 34, 50, 61, 72, 84];
    let head = ["Name", "Mounted on", "Kind", "Size", "Used", "Free", "Full"];
    let y0 = inner.y + 1;
    for (x, h) in cols.iter().zip(head) {
        ui::put(buf, inner.x + x, y0, h, 14, Ink::new(th.faint, th.panel));
    }
    for (i, d) in DISKS.iter().enumerate() {
        let y = y0 + 1 + i as u16;
        let bg = panes::cursor_row(th, buf, inner, y, i == row);
        let ink = Ink::new(th.text, bg);
        let dim = Ink::new(th.dim, bg);
        let x = |c: usize| inner.x + cols[c];
        ui::put(buf, x(0), y, d.name, 13, ink.bold());
        ui::put(buf, x(1), y, d.mount, 17, dim);
        ui::put(buf, x(2), y, &format!("{} {}", d.kind, d.fs), 17, dim);
        ui::put_right(buf, x(3) + 9, y, &text::size(d.size), ink);
        ui::put_right(buf, x(4) + 9, y, &text::size(d.used), ink);
        ui::put_right(buf, x(5) + 9, y, &text::size(d.free()), ink);
        views::wide_bar(th, buf, Rect::new(x(6), y, 16, 1), d.frac(), fill(th, d), bg);
        ui::put(buf, x(6) + 17, y, &format!("{:>3.0}%", d.frac() * 100.0), 4, dim);
        ui::put(
            buf,
            x(6) + 22,
            y,
            d.note,
            inner.right().saturating_sub(x(6) + 22),
            note_ink(th, d, bg),
        );
    }
    ui::put(
        buf,
        inner.x,
        inner.bottom().saturating_sub(1),
        KEYS,
        inner.width,
        Ink::new(th.faint, th.panel),
    );
}

/// B: a card for each disk, three to a row.
fn cards(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    let th = &app.theme;
    let (card_w, card_h, gap) = (34u16, 7u16, 2u16);
    let per_row = 3u16;
    let rows = (DISKS.len() as u16).div_ceil(per_row);
    let r = panes::centred(area, per_row * (card_w + gap) + 4, rows * (card_h + 1) + 4);
    let inner = panes::boxed(th, buf, r, TITLE, th.accent);
    for (i, d) in DISKS.iter().enumerate() {
        let (cx, cy) = (i as u16 % per_row, i as u16 / per_row);
        let card = Rect::new(
            inner.x + cx * (card_w + gap),
            inner.y + 1 + cy * (card_h + 1),
            card_w,
            card_h,
        );
        let border = if i == row {
            th.accent
        } else {
            th.faint.mix(th.panel, 0.4)
        };
        let s = panes::boxed(th, buf, card, "", border);
        let x = ui::put(buf, s.x, s.y, d.name, s.width, Ink::new(th.text, th.panel).bold());
        ui::put(
            buf,
            x + 2,
            s.y,
            &format!("{} {}", d.kind, d.fs),
            s.right().saturating_sub(x + 2),
            Ink::new(th.faint, th.panel),
        );
        views::wide_bar(
            th,
            buf,
            Rect::new(s.x, s.y + 2, s.width, 1),
            d.frac(),
            fill(th, d),
            th.panel,
        );
        let free = format!("{} free of {}", text::size(d.free()), text::size(d.size));
        ui::put(buf, s.x, s.y + 3, &free, s.width, Ink::new(th.dim, th.panel));
        ui::put(buf, s.x, s.y + 4, d.note, s.width, note_ink(th, d, th.panel));
    }
    ui::put(
        buf,
        inner.x,
        inner.bottom().saturating_sub(1),
        KEYS,
        inner.width,
        Ink::new(th.faint, th.panel),
    );
}

/// C: a drawer down the right, three lines a disk.
fn drawer(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    let th = &app.theme;
    let inner = panes::drawer(th, buf, area, 50, TITLE);
    let mut y = inner.y + 1;
    for (i, d) in DISKS.iter().enumerate() {
        if y + 3 > inner.bottom().saturating_sub(2) {
            break;
        }
        if i == row {
            for k in 0..3 {
                ui::put(
                    buf,
                    inner.x.saturating_sub(2),
                    y + k,
                    "▌",
                    1,
                    Ink::new(th.accent, th.panel),
                );
            }
        }
        let x = ui::put(buf, inner.x, y, d.name, inner.width, Ink::new(th.text, th.panel).bold());
        ui::put(
            buf,
            x + 2,
            y,
            d.mount,
            inner.right().saturating_sub(x + 2),
            Ink::new(th.faint, th.panel),
        );
        let bar_w = inner.width.saturating_sub(6);
        views::wide_bar(
            th,
            buf,
            Rect::new(inner.x, y + 1, bar_w, 1),
            d.frac(),
            fill(th, d),
            th.panel,
        );
        ui::put_right(
            buf,
            inner.right(),
            y + 1,
            &format!("{:.0}%", d.frac() * 100.0),
            Ink::new(th.dim, th.panel),
        );
        let mut line = format!(
            "{} free of {} · {} {}",
            text::size(d.free()),
            text::size(d.size),
            d.kind,
            d.fs
        );
        if !d.note.is_empty() {
            line = format!("{line} · ");
        }
        let x = ui::put(buf, inner.x, y + 2, &line, inner.width, Ink::new(th.dim, th.panel));
        ui::put(
            buf,
            x,
            y + 2,
            d.note,
            inner.right().saturating_sub(x),
            note_ink(th, d, th.panel),
        );
        y += 4;
    }
    ui::put(
        buf,
        inner.x,
        inner.bottom().saturating_sub(1),
        KEYS,
        inner.width,
        Ink::new(th.faint, th.panel),
    );
}

/// D: over the whole tab, where to scan, with long bars.
fn start(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    let th = &app.theme;
    let r = Rect::new(area.x, area.y + 1, area.width, area.height.saturating_sub(2));
    ui::fill(buf, r, th.bg);
    let w = r.width.saturating_sub(8).min(110);
    let x0 = r.x + (r.width - w) / 2;
    let mut y = r.y + 2;
    ui::put(buf, x0, y, "Where to scan?", w, Ink::new(th.text, th.bg).bold());
    ui::put_right(buf, x0 + w, y, KEYS, Ink::new(th.faint, th.bg));
    y += 2;
    let bar_w = w.saturating_sub(40);
    for (i, d) in DISKS.iter().enumerate() {
        if y + 3 > r.bottom() {
            break;
        }
        let on = i == row;
        let bg = if on { th.panel } else { th.bg };
        ui::fill(buf, Rect::new(x0, y, w, 3), bg);
        if on {
            for k in 0..3 {
                ui::put(buf, x0, y + k, "▌", 1, Ink::new(th.accent, bg));
            }
        }
        ui::put(buf, x0 + 3, y, d.name, 24, Ink::new(th.text, bg).bold());
        ui::put(buf, x0 + 3, y + 1, d.mount, 24, Ink::new(th.dim, bg));
        ui::put(
            buf,
            x0 + 3,
            y + 2,
            &format!("{} {}", d.kind, d.fs),
            24,
            Ink::new(th.faint, bg),
        );
        let bx = x0 + 30;
        views::wide_bar(th, buf, Rect::new(bx, y + 1, bar_w, 1), d.frac(), fill(th, d), bg);
        let free = format!("{} free of {}", text::size(d.free()), text::size(d.size));
        ui::put(buf, bx, y, &free, bar_w, Ink::new(th.dim, bg));
        ui::put(buf, bx, y + 2, d.note, bar_w, note_ink(th, d, bg));
        ui::put_right(
            buf,
            x0 + w - 1,
            y + 1,
            &format!("{:.0}%", d.frac() * 100.0),
            Ink::new(th.text, bg),
        );
        y += 4;
    }
}
