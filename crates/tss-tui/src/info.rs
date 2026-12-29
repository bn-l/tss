//! The info panel (plan, section 7.7): the chosen item's path, sizes, what
//! deleting it would free, its dates and flags in words, and for a folder,
//! its bytes and files by type and by extension. Everything it says can be
//! read whole: names go over several lines, and it scrolls.

use std::collections::{HashMap, HashSet};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_filter::FileClass;
use tss_scan::{DirId, names};
use tss_tree::{FileFlags, Tree};

use crate::app::App;
use crate::background::Cancel;
use crate::color::Rgb;
use crate::model::{self, Entry, Flags, Item};
use crate::panes;
use crate::text;
use crate::ui::{self, Ink};

/// Files the panel reads below a folder for its breakdown.
pub const MOST: usize = 200_000;

/// Extensions the panel lists.
const EXTENSIONS: usize = 5;

/// What a folder holds, by type and by extension.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Breakdown {
    /// Each type's bytes and files, the most bytes first.
    pub types: Vec<(FileClass, u64, u64)>,
    /// The extensions with the most bytes, lowercased, with their files:
    /// at most [`EXTENSIONS`], the most bytes first.
    pub extensions: Vec<(Vec<u8>, u64, u64)>,
    /// Files counted.
    pub files: u64,
    /// The folder holds more files than were counted.
    pub partial: bool,
}

/// The folder whose breakdown the panel shows, while it is `open`: `item`,
/// what it tells of, if that is one.
pub fn by_type_of(item: Item, open: bool) -> Option<DirId> {
    match item {
        Item::Dir(d) if open => Some(d),
        _ => None,
    }
}

/// `dir`'s breakdown, from up to `most` of the files below it: worked out
/// on a worker ([`crate::below`]). Like the panel's other figures it is of
/// all the folder holds, whatever the filter shows, as that is what deleting
/// it takes; and a file with several names there counts its bytes once.
pub fn breakdown(tree: &Tree, dir: DirId, most: usize, cancel: &Cancel) -> Option<Breakdown> {
    let mut types: Vec<(FileClass, u64, u64)> = FileClass::FILES.iter().map(|&c| (c, 0, 0)).collect();
    let mut extensions: HashMap<Vec<u8>, (u64, u64)> = HashMap::new();
    let (mut files, mut partial) = (0u64, false);
    let mut counted = HashSet::new();
    let mut stack = vec![dir];
    while let Some(d) = stack.pop() {
        if cancel.is_cancelled() {
            return None;
        }
        stack.extend(tree.children(d));
        let links = tree.links_in(d);
        let count = tree.file_count(d);
        let read = count.min(most - files as usize);
        tree.for_each_file(d, 0..read as u32, |f, name| {
            let again = f.flags.contains(FileFlags::HARD_LINKED)
                && links
                    .get(&model::name_hash(name))
                    .is_some_and(|&file| !counted.insert(file));
            let bytes = if again { 0 } else { f.allocated };
            let class = model::Kind::from(f.kind).class(name);
            if let Some(slot) = types.iter_mut().find(|s| s.0 == class) {
                slot.1 += bytes;
                slot.2 += 1;
            }
            if let Some(ext) = extension(name) {
                let slot = extensions.entry(ext.to_ascii_lowercase()).or_default();
                slot.0 += bytes;
                slot.1 += 1;
            }
        });
        files += read as u64;
        if read < count {
            partial = true;
            break;
        }
    }
    types.sort_by_key(|t| std::cmp::Reverse(t.1));
    let mut extensions: Vec<(Vec<u8>, u64, u64)> = extensions.into_iter().map(|(e, (b, n))| (e, b, n)).collect();
    // Ties in a steady order, so the list doesn't shuffle.
    extensions.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    extensions.truncate(EXTENSIONS);
    Some(Breakdown {
        types,
        extensions,
        files,
        partial,
    })
}

/// A file name's extension, after its last dot: none for a name without
/// one, one with only a leading dot (`.bashrc`), or a tail too long to be
/// an extension.
fn extension(name: &[u8]) -> Option<&[u8]> {
    let dot = name.iter().rposition(|&b| b == b'.')?;
    let ext = &name[dot + 1..];
    (dot > 0 && !ext.is_empty() && ext.len() <= 10).then_some(ext)
}

/// One line of the panel.
enum Line {
    Text(String, Ink),
    /// A label, and its value in a column of its own.
    Figure(&'static str, String, Ink),
    /// A type or an extension: its name, bytes and files, on a bar of its
    /// share of the folder's bytes.
    Share(String, u64, u64, Rgb),
}

/// The labels' column.
const LABELS: usize = 15;

/// Everything the panel says of `item`, in lines `w` columns wide: names,
/// notes and values too long for one go over as many as they take.
fn lines(app: &App, tree: &Tree, item: Item, e: &Entry<'_>, w: usize) -> Vec<Line> {
    let th = &app.theme;
    let words = &app.words.info;
    let ink = |colour| Ink::new(colour, th.panel);
    let mut out: Vec<Line> = Vec::new();
    let over = |said: &str, ink: Ink| {
        text::wrap(said, w)
            .into_iter()
            .map(move |l| Line::Text(l, ink))
            .collect::<Vec<_>>()
    };
    let gap = || Line::Text(String::new(), ink(th.text));
    out.extend(over(&names::escape(&e.name), ink(th.text).bold()));
    let mut path = tree.path(item.folder());
    if let Item::File { .. } = item {
        path = names::join([path.as_slice(), &e.name]);
    }
    out.extend(over(&names::escape(&path), ink(th.dim)));
    out.push(gap());
    let mut figures = vec![
        (words.disk, text::size(e.allocated), th.text),
        (words.apparent, text::size(e.apparent), th.text),
    ];
    // What deleting it frees: a folder's data less what names outside it
    // keep; nothing for a file whose other names keep its data.
    match item {
        Item::Dir(d) => {
            let shared = tree.shared(d);
            let frees = text::size(e.allocated.saturating_sub(shared));
            figures.push((words.frees, frees, th.text));
            if shared > 0 {
                let value = app.fill(words.shared_value, &[("size", &text::size(shared))]);
                figures.push((words.shared, value, th.warn));
            }
        }
        Item::File { .. } if e.flags.contains(Flags::HARD_LINKED) => {
            figures.push((words.frees, words.frees_nothing.to_owned(), th.warn));
        }
        Item::File { .. } => {}
    }
    if e.is_dir() {
        figures.push((words.items, text::count(e.items), th.text));
    }
    let changed = if e.is_dir() { words.newest } else { words.modified };
    let age = tss_os::time::unix_now().saturating_sub(e.mtime) / 86_400;
    figures.push((changed, text::age(age), th.text));
    figures.push((words.file_type, class_name(app, e.class()).to_owned(), th.text));
    for (label, value, colour) in figures {
        if LABELS + text::width(&value) <= w {
            out.push(Line::Figure(label, value, ink(colour)));
        } else {
            // Under its label, where there is no room beside it.
            out.push(Line::Text(label.to_owned(), ink(th.faint)));
            let value = text::wrap(&value, w.saturating_sub(2));
            out.extend(value.into_iter().map(|l| Line::Text(format!("  {l}"), ink(colour))));
        }
    }
    let notes: Vec<Line> = [
        (Flags::UNREADABLE, words.unreadable, th.error),
        (Flags::ERROR_BELOW, words.error_below, th.error),
        (Flags::HARD_LINKED, words.hardlink, th.warn),
        (Flags::COMPRESSED, words.compressed, th.warn),
        (Flags::DATALESS, words.dataless, th.warn),
        (Flags::FOLDED, words.folded, th.warn),
        (Flags::SCANNING, words.scanning, th.warn),
    ]
    .into_iter()
    .filter(|&(flag, ..)| e.flags.contains(flag))
    .flat_map(|(_, note, colour)| {
        let lines = text::wrap(note, w.saturating_sub(2));
        lines.into_iter().enumerate().map(move |(i, l)| {
            let mark = if i == 0 { "•" } else { " " };
            Line::Text(format!("{mark} {l}"), ink(colour))
        })
    })
    .collect();
    if !notes.is_empty() {
        out.push(gap());
        out.extend(notes);
    }
    let Item::Dir(d) = item else {
        return out;
    };
    out.push(gap());
    out.push(Line::Text(words.by_type.to_owned(), ink(th.faint)));
    let Some(by) = app.info_breakdown.get((d, 0)) else {
        return out;
    };
    out.extend(by.types.iter().filter(|t| t.1 > 0).map(|&(c, bytes, files)| {
        let colour = th.class_lch(c).to_rgb();
        Line::Share(class_name(app, c).to_owned(), bytes, files, colour)
    }));
    if !by.extensions.is_empty() {
        out.push(gap());
        out.push(Line::Text(words.by_extension.to_owned(), ink(th.faint)));
        out.extend(by.extensions.iter().map(|(ext, bytes, files)| {
            let name = format!(".{}", names::escape(ext));
            let class = FileClass::from_name(format!("x{name}").as_bytes());
            Line::Share(name, *bytes, *files, th.class_lch(class).to_rgb())
        }));
    }
    if by.partial {
        let said = app.fill(words.partial, &[("count", &text::count(by.files))]);
        out.push(gap());
        out.extend(over(&said, ink(th.faint)));
    }
    out
}

/// Draws the panel in `r`: as much of it as fits, scrolled as `[` and `]`
/// or the wheel left it, its edges saying how much more there is.
pub fn draw(app: &App, buf: &mut Buffer, r: Rect) {
    let th = &app.theme;
    let title = Ink::new(th.text, th.panel).bold();
    ui::panel(buf, r, app.words.info.title, th.chrome_hi, th.panel, title);
    let Some(tree) = app.tree().filter(|_| r.width > 4 && r.height > 2) else {
        return;
    };
    let item = app.info_item();
    let Some(e) = model::entry(tree, item) else {
        return;
    };
    if app.info_of.replace(Some(item)) != Some(item) {
        app.info_scroll.top();
    }
    let at = Rect::new(r.x + 2, r.y + 1, r.width - 4, r.height - 2);
    let lines = lines(app, tree, item, &e, usize::from(at.width));
    let shown = app.info_scroll.window(lines.len(), usize::from(at.height));
    let total = app
        .info_breakdown
        .get((item.folder(), 0))
        .map_or(1, |by| by.types.iter().map(|t| t.1).sum::<u64>().max(1));
    let faint = Ink::new(th.faint, th.panel);
    for (y, line) in (at.y..).zip(&lines[shown.clone()]) {
        match line {
            Line::Text(said, ink) => {
                ui::put(buf, at.x, y, said, at.width, *ink);
            }
            Line::Figure(label, value, ink) => {
                let x = ui::put(buf, at.x, y, &format!("{label:<LABELS$}"), at.width, faint);
                ui::put(buf, x, y, value, at.right().saturating_sub(x), *ink);
            }
            Line::Share(name, bytes, files, colour) => {
                // A name, a bar, the bytes and the files; the bar, then the
                // files, left out where there is no room.
                let x = ui::put(buf, at.x, y, &format!("{name:<10}"), 10, Ink::new(th.dim, th.panel));
                let wide = at.width.saturating_sub(29).min(16);
                ui::bar(buf, x, y, wide, *bytes as f64 / total as f64, *colour, th.bg);
                let figures = match at.width {
                    0..28 => format!("{:>9}", text::size(*bytes)),
                    _ => format!("{:>9} {:>7}", text::size(*bytes), text::count(*files)),
                };
                let x = x + wide + 1;
                let room = at.right().saturating_sub(x);
                ui::put(buf, x, y, &figures, room, Ink::new(th.text, th.panel));
            }
        }
    }
    let ink = Ink::new(th.accent, th.panel).bold();
    if let Some(said) = panes::above(app.words, &shown) {
        ui::put_right(buf, r.right() - 2, r.y, &format!(" {said} "), ink);
    }
    if let Some(said) = panes::below(app.words, &shown, lines.len()) {
        let said = format!(" {said} · {} ", app.words.info.scroll);
        let x = (r.right() - 2).saturating_sub(text::width(&said) as u16).max(r.x + 1);
        ui::put(buf, x, r.bottom() - 1, &said, r.right() - 1 - x, ink);
    }
    panes::edge(buf, r.right() - 1, (at.y, at.height), &shown, lines.len(), th.accent);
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
