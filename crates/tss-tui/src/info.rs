//! The info panel (plan, section 7.7): the chosen item's path, sizes,
//! dates and flags in words, and for a folder, its bytes by type.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_filter::FileClass;
use tss_scan::names;

use crate::app::App;
use crate::model::{self, Flags, Item};
use crate::text;
use crate::ui::{self, Ink};

/// Entries the panel reads below a folder for its bytes by type.
const BY_TYPE: usize = 200_000;

pub fn draw(app: &App, buf: &mut Buffer, r: Rect) {
    let th = &app.theme;
    let w_ = &app.words.info;
    ui::panel(
        buf,
        r,
        w_.title,
        th.chrome_hi,
        th.panel,
        Ink::new(th.text, th.panel).bold(),
    );
    let Some(tree) = app.tree() else {
        return;
    };
    let item = app.selected.unwrap_or(Item::Dir(app.cwd));
    let Some(e) = model::entry(tree, item) else {
        return;
    };
    let x = r.x + 2;
    let w = r.width.saturating_sub(4);
    let mut y = r.y + 1;
    let mut line = |label: &str, value: String, ink: Ink, y: &mut u16| {
        if *y + 1 >= r.bottom() {
            return;
        }
        let label = if label.is_empty() || label == "• " {
            label.to_owned()
        } else {
            format!("{label:<15}")
        };
        let lx = ui::put(buf, x, *y, &label, w, Ink::new(th.faint, th.panel));
        ui::put(buf, lx, *y, &value, w.saturating_sub(lx - x), ink);
        *y += 1;
    };
    let name = names::escape(&e.name);
    line(
        "",
        text::truncate_middle(&name, usize::from(w)),
        Ink::new(th.text, th.panel).bold(),
        &mut y,
    );
    let dir = item.folder();
    let mut path = tree.path(dir);
    if let Item::File { .. } = item {
        path = names::join([path.as_slice(), &e.name]);
    }
    line(
        "",
        text::truncate_middle(&names::escape(&path), usize::from(w)),
        Ink::new(th.dim, th.panel),
        &mut y,
    );
    y += 1;
    let normal = Ink::new(th.text, th.panel);
    line(w_.disk, text::size(e.allocated), normal, &mut y);
    line(w_.apparent, text::size(e.apparent), normal, &mut y);
    if e.is_dir() {
        line(w_.items, text::count(e.items), normal, &mut y);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    line(
        if e.is_dir() { w_.newest } else { w_.modified },
        text::age(now.saturating_sub(e.mtime) / 86_400),
        normal,
        &mut y,
    );
    line(w_.file_type, class_name(app, e.class()).to_owned(), normal, &mut y);
    let notes = [
        (Flags::UNREADABLE, w_.unreadable),
        (Flags::ERROR_BELOW, w_.error_below),
        (Flags::HARD_LINKED, w_.hardlink),
        (Flags::COMPRESSED, w_.compressed),
        (Flags::DATALESS, w_.dataless),
        (Flags::FOLDED, w_.folded),
        (Flags::SCANNING, w_.scanning),
    ];
    let mut first = true;
    for (flag, note) in notes {
        if e.flags.contains(flag) {
            if first {
                y += 1;
                first = false;
            }
            let ink = if matches!(flag, Flags::UNREADABLE | Flags::ERROR_BELOW) {
                Ink::new(th.error, th.panel)
            } else {
                Ink::new(th.warn, th.panel)
            };
            line("• ", note.to_owned(), ink, &mut y);
        }
    }
    let Item::Dir(d) = item else {
        return;
    };
    if y + 4 >= r.bottom() {
        return;
    }
    y += 1;
    ui::put(buf, x, y, w_.by_type, w, Ink::new(th.faint, th.panel));
    y += 1;
    let version = tree.version(d);
    let by = {
        let mut cache = app.info_types.borrow_mut();
        match &*cache {
            Some(((cd, cv), cached)) if *cd == d && *cv == version => cached.clone(),
            _ => {
                let mut by: Vec<(FileClass, u64)> = FileClass::FILES.iter().map(|&c| (c, 0)).collect();
                let mut stack = vec![d];
                let mut seen = 0;
                'walk: while let Some(dir) = stack.pop() {
                    stack.extend(tree.children(dir));
                    for place in 0..tree.file_count(dir) as u32 {
                        seen += 1;
                        if seen > BY_TYPE {
                            break 'walk;
                        }
                        let f = model::file_entry(dir, &tree.file(dir, place));
                        if let Some(slot) = by.iter_mut().find(|s| s.0 == f.class()) {
                            slot.1 += f.allocated;
                        }
                    }
                }
                by.sort_by_key(|e| std::cmp::Reverse(e.1));
                *cache = Some(((d, version), by.clone()));
                by
            }
        }
    };
    let total = by.iter().map(|e| e.1).sum::<u64>().max(1);
    for (c, bytes) in by.into_iter().filter(|e| e.1 > 0).take(8) {
        if y + 1 >= r.bottom() {
            break;
        }
        let lx = ui::put(
            buf,
            x,
            y,
            &format!("{:<10}", class_name(app, c)),
            10,
            Ink::new(th.dim, th.panel),
        );
        let bw = w.saturating_sub(22).min(16);
        ui::bar(
            buf,
            lx,
            y,
            bw,
            bytes as f64 / total as f64,
            th.class_lch(c).to_rgb(),
            th.bg,
        );
        ui::put(
            buf,
            lx + bw + 1,
            y,
            &format!("{:>9}", text::size(bytes)),
            10,
            Ink::new(th.text, th.panel),
        );
        y += 1;
    }
}

/// What a file type is called.
pub fn class_name(app: &App, c: FileClass) -> &'static str {
    let w = &app.words.class;
    match c {
        FileClass::Video => w.video,
        FileClass::Image => w.images,
        FileClass::Audio => w.audio,
        FileClass::Archive => w.archives,
        FileClass::Code => w.code,
        FileClass::Document => w.documents,
        FileClass::Executable => w.programs,
        FileClass::Data => w.data,
        FileClass::Cache => w.caches,
        FileClass::System => w.system,
        FileClass::Other => w.other,
        FileClass::Folder => w.folders,
    }
}
