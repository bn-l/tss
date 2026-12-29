//! The info panel (plan, section 7.7): the chosen item's path, sizes, what
//! deleting it would free, its dates and flags in words, and for a folder,
//! its bytes and files by type and by extension.

use std::collections::{HashMap, HashSet};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_filter::FileClass;
use tss_scan::{DirId, names};
use tss_tree::{FileFlags, Tree};

use crate::app::App;
use crate::background::Cancel;
use crate::model::{self, Flags, Item};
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
    let item = app.info_item();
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
    // What deleting it frees: a folder's data less what names outside it
    // keep; nothing for a file whose other names keep its data.
    match item {
        Item::Dir(d) => {
            let shared = tree.shared(d);
            line(w_.frees, text::size(e.allocated.saturating_sub(shared)), normal, &mut y);
            if shared > 0 {
                let value = app.fill(w_.shared_value, &[("size", &text::size(shared))]);
                line(w_.shared, value, Ink::new(th.warn, th.panel), &mut y);
            }
        }
        Item::File { .. } if e.flags.contains(Flags::HARD_LINKED) => {
            line(
                w_.frees,
                w_.frees_nothing.to_owned(),
                Ink::new(th.warn, th.panel),
                &mut y,
            );
        }
        Item::File { .. } => {}
    }
    if e.is_dir() {
        line(w_.items, text::count(e.items), normal, &mut y);
    }
    let now = tss_os::time::unix_now();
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
    let Some(by) = app.info_breakdown.get((d, 0)) else {
        y += 1;
        ui::put(buf, x, y, w_.by_type, w, Ink::new(th.faint, th.panel));
        return;
    };
    let total = by.types.iter().map(|t| t.1).sum::<u64>().max(1);
    // A name, a bar, the bytes and the files, on one line.
    let row = |buf: &mut Buffer, name: &str, bytes: u64, files: u64, colour: crate::color::Rgb, y: &mut u16| {
        if *y + 1 >= r.bottom() {
            return;
        }
        let lx = ui::put(buf, x, *y, &format!("{name:<10}"), 10, Ink::new(th.dim, th.panel));
        let bw = w.saturating_sub(29).min(16);
        ui::bar(buf, lx, *y, bw, bytes as f64 / total as f64, colour, th.bg);
        let figures = format!("{:>9} {:>7}", text::size(bytes), text::count(files));
        ui::put(buf, lx + bw + 1, *y, &figures, 17, Ink::new(th.text, th.panel));
        *y += 1;
    };
    y += 1;
    ui::put(buf, x, y, w_.by_type, w, Ink::new(th.faint, th.panel));
    y += 1;
    for &(c, bytes, files) in by.types.iter().filter(|t| t.1 > 0).take(8) {
        row(buf, class_name(app, c), bytes, files, th.class_lch(c).to_rgb(), &mut y);
    }
    if !by.extensions.is_empty() && y + 3 < r.bottom() {
        y += 1;
        ui::put(buf, x, y, w_.by_extension, w, Ink::new(th.faint, th.panel));
        y += 1;
        for (ext, bytes, files) in &by.extensions {
            let name = format!(".{}", names::escape(ext));
            let class = FileClass::from_name(format!("x{name}").as_bytes());
            row(buf, &name, *bytes, *files, th.class_lch(class).to_rgb(), &mut y);
        }
    }
    if by.partial && y + 1 < r.bottom() {
        let said = app.fill(w_.partial, &[("count", &text::count(by.files))]);
        ui::put(buf, x, y + 1, &said, w, Ink::new(th.faint, th.panel));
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
