//! Studies: pages of lettered variants drawn side by side, each one a live
//! demo app with its own look, for picking how tss should look.
//!
//! `tss --studies` opens the index; `tss --studies looks-1` opens a page and
//! `tss --studies looks-1:B` opens variant B full screen.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_demo::DemoConfig;
use tss_model::FileClass;

use crate::anim::Motion;
use crate::app::{App, Options, Tab};
use crate::panes::{DrawerStyle, Mark, Shape};
use crate::screen::Screen;
use crate::text;
use crate::theme::{self, Bars, Header, Hints, Label, Look, Select, Style, Surface, Tabs, Theme};
use crate::ui::{self, Ink};

const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// One variant: a demo app with its own options, and keys pressed for it.
#[derive(Clone)]
pub struct Variant {
    pub name: String,
    pub notes: String,
    pub opts: Options,
    /// Keys pressed once, at these seconds after the page opens.
    pub keys: Vec<(f64, KeyCode)>,
    /// Keys pressed again every `.0` seconds, at offsets within the cycle.
    pub looped: Option<(f64, Vec<(f64, KeyCode)>)>,
}

impl Variant {
    fn new(name: &str, notes: &str, theme: Theme) -> Variant {
        Variant {
            name: name.into(),
            notes: notes.into(),
            opts: Options {
                demo: DemoConfig {
                    entries: 30_000,
                    rate: 9_000.0,
                    ..DemoConfig::default()
                },
                custom: Some(theme),
                ..Options::default()
            },
            // Select the folder beside the largest, so the selection style shows
            // without covering half the map.
            keys: vec![(0.15, KeyCode::Down), (0.3, KeyCode::Right)],
            looped: None,
        }
    }

    fn tab(mut self, tab: Tab) -> Variant {
        self.opts.tab = tab;
        if tab == Tab::Ncdu {
            // Stay at the top, where folders hold a mix of types; Right would
            // open a folder.
            self.keys = vec![(0.15, KeyCode::Down)];
        }
        self
    }

    fn bare(mut self) -> Variant {
        self.opts.bare = true;
        self
    }

    /// Nothing selected, so the whole map is seen as it is.
    fn no_select(mut self) -> Variant {
        self.keys.clear();
        self
    }
}

/// A page of variants.
pub struct Page {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub columns: u16,
    pub variants: Vec<Variant>,
    /// Letter of the first variant: pages of one study continue the lettering.
    pub first: usize,
    /// Added or changed since you last looked; listed first in the index.
    pub new: bool,
}

/// Marks pages as added or changed.
fn fresh(pages: Vec<Page>) -> Vec<Page> {
    pages.into_iter().map(|p| Page { new: true, ..p }).collect()
}

/// At most this many variants to a page.
const MAX_PER_PAGE: usize = 4;

/// Splits a study's variants over pages of at most `per_page`, and never more
/// than four, shared out evenly (9 become 3, 3 and 3, not 4, 4 and 1).
fn study(id: &str, title: &str, summary: &str, columns: u16, per_page: usize, variants: Vec<Variant>) -> Vec<Page> {
    let cap = per_page.clamp(1, MAX_PER_PAGE);
    let pages = variants.len().div_ceil(cap).max(1);
    let per_page = variants.len().div_ceil(pages).max(1);
    // Four or fewer sit best two by two (one column stays one column).
    let columns = columns.min(2);
    variants
        .chunks(per_page)
        .enumerate()
        .map(|(i, chunk)| Page {
            id: if pages > 1 {
                format!("{id}-{}", i + 1)
            } else {
                id.into()
            },
            title: if pages > 1 {
                format!("{title}, {} of {pages}", i + 1)
            } else {
                title.into()
            },
            summary: summary.into(),
            columns,
            variants: chunk.to_vec(),
            first: i * per_page,
            new: false,
        })
        .collect()
}

/// The style the detail studies start from, so only one thing changes at a time.
fn neutral_style() -> Style {
    Style {
        surface: Surface::Flat,
        gutter: false,
        header: Header::Bar,
        label: Label::TwoLine,
        select: Select::Outline,
        tabs: Tabs::Filled,
        hints: Hints::Plain,
        bars: Bars::Eighths,
        rest_glyph: "⠿",
        bold_names: false,
        ..Style::default()
    }
}

/// The terminal's colours with the neutral style.
fn neutral() -> Theme {
    let mut t = Theme::terminal();
    t.style = neutral_style();
    t
}

fn with(f: impl FnOnce(&mut Theme)) -> Theme {
    let mut t = neutral();
    f(&mut t);
    t
}

fn look_notes(look: Look) -> &'static str {
    match look {
        Look::Terminal => {
            "Your terminal's Sonokai colours: its background, text and six accents, tiles a touch softened, gaps, folder tabs."
        }
        Look::Current => {
            "What tss drew before: slate blue, even pastel colours, bevelled tiles, full-width folder bars."
        }
        Look::Workshop => {
            "Mid-grey interface, muted material colours, flat blocks with a hard drop shadow, / slash / titles, key chips."
        }
        Look::Mosaic => {
            "Near black, brighter flat tiles with dark gaps, folder names on tabs, the selection lit and the rest dimmed."
        }
        Look::Cushion => "SpaceSniffer and WinDirStat: strong pillow shading lit from the top left, warm folder bars.",
        Look::Dusk => {
            "Deep plum, warm sunset colours, soft bevels with gaps, folder tabs, a thick frame on the selection."
        }
        Look::Neon => "Black, dark tiles lit from their edges inside glowing rounded boxes; folders framed.",
        Look::Daylight => "Light: cool white, soft flat tiles with gaps, bold names, folder tabs, key chips.",
        Look::Quiet => "Grey on grey: one hue, colour kept for the selection and for meaning; names only, thin rules.",
    }
}

fn title_case(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// Every study page, in order.
pub fn catalogue() -> Vec<Page> {
    let looks = |tab: Tab| -> Vec<Variant> {
        Look::ALL
            .iter()
            .map(|&l| Variant::new(&title_case(l.name()), look_notes(l), Theme::look(l)).tab(tab))
            .collect()
    };
    let mut out = Vec::new();

    // Round 3: changes after the second look.
    use crate::theme::sonokai;
    use crate::theme::{Badges, Border, DupesView, Sweep};

    // The interface in your terminal's colours; tile colours stay separate.
    let chrome_accent = |accent: crate::color::Rgb| {
        let mut t = Theme::terminal_chrome();
        t.accent = accent;
        t.accent_text = sonokai::BLACK;
        t
    };
    out.extend(study(
        "terminal",
        "Interface in your terminal's colours",
        "Sonokai for the background, bars, text and highlights; the tiles keep the Current look's colours. Only the accent changes.",
        2,
        4,
        vec![
            Variant::new("Yellow accent", "Sonokai's yellow for the active tab, selection and highlights.", chrome_accent(sonokai::YELLOW)),
            Variant::new("Blue accent", "Sonokai's blue.", chrome_accent(sonokai::BLUE)),
            Variant::new("Green accent", "Sonokai's green.", chrome_accent(sonokai::GREEN)),
            Variant::new("Purple accent", "Sonokai's purple.", chrome_accent(sonokai::PURPLE)),
        ],
    ));

    // Subtle borders on flat tiles with full-width folder bars and no gaps.
    let bordered = |b: Border| {
        let mut t = neutral();
        t.style.border = b;
        t
    };
    let border_variant = |name: &str, notes: &str, b: Border| Variant::new(name, notes, bordered(b)).bare().no_select();
    out.extend(study(
        "borders",
        "Subtle borders",
        "Folder titles F (full-width bars, no gaps) with different edges where tiles meet. Nothing selected. Map only.",
        3,
        6,
        vec![
            border_variant(
                "None",
                "Folder titles F as you saw it: tiles touch, colour alone separates them.",
                Border::None,
            ),
            border_variant(
                "Rim",
                "A slightly darker half-row and column all round each tile.",
                Border::Rim,
            ),
            border_variant("Rim, stronger", "The same rim, a little darker.", Border::RimStrong),
            border_variant(
                "Shade",
                "Darker on the right and bottom only, so each edge is drawn once.",
                Border::Shade,
            ),
            border_variant(
                "Hairline",
                "A thin line in a darker shade of the tile along its right and bottom.",
                Border::Hairline,
            ),
            border_variant(
                "Eighth line",
                "A line an eighth of a cell thick along the right and bottom.",
                Border::Eighth,
            ),
        ],
    ));

    // Round 5.
    // The picked tree with quarter-cell edges and a softer Spotlight.
    // Spotlight a little softer than the picked 62%, as asked: one strength for all.
    let picks_edge = |b: Border| {
        let mut t = Theme::picks();
        t.style.surface = Surface::Flat;
        t.style.border = b;
        t.style.spotlight = 0.55;
        // A column across and half a row down: the same thickness both ways.
        t.style.edge_w = 2;
        t
    };
    let pe = |name: &str, notes: &str, b: Border| {
        let mut v = Variant::new(name, notes, picks_edge(b));
        v.opts.map.zoom_anim = false;
        v
    };
    // Quarter blocks: half a column down, a quarter row across, even both ways.
    let pq = |name: &str, notes: &str, b: Border| {
        let mut v = pe(name, notes, b);
        if let Some(t) = v.opts.custom.as_mut() {
            t.style.edge_w = 1;
            t.style.quarter_rows = true;
        }
        v
    };
    out.extend(study(
        "picks-edges",
        "Picks: even edges, softer Spotlight",
        "The picked Tree, the others dimmed 55% (picked: 62%). A to C: edges a column down and half a row across. D and E: quarter blocks, half a column down and a quarter row across (▂ ▆).",
        3,
        5,
        vec![
            pe("Thin gap", "A gap between tiles, the same thickness both ways, the folder showing through.", Border::ThinGap),
            pe("Single seam", "One darker line per boundary, never doubled, as thick across as down.", Border::SeamSingle),
            pe("Fine bevel", "Even edges: lighter top and left, darker right and bottom.", Border::FineBevel),
            pq("Quarter-block seam", "B's seam, thin: half a column down, a quarter row across.", Border::SeamSingle),
            pq(
                "Quarter-block fine bevel",
                "C's bevel, thin: half a column down, a quarter row across.",
                Border::FineBevel,
            ),
        ],
    ));

    // Round 7. Everything on the tree starts from bevel-2 H (`Theme::bevelled`).
    let hv = |name: &str, notes: &str, t: Theme| {
        let mut v = Variant::new(name, notes, t);
        v.opts.map.zoom_anim = false;
        v
    };
    let h_with = |f: &dyn Fn(&mut Theme)| {
        let mut t = Theme::bevelled();
        f(&mut t);
        t
    };

    // SpaceSniffer colouring around island coral, #c28775.
    let coral = Lch::new(0.678, 0.078, 37.7);
    let one = |c: Lch| [c; 11];
    // Each file type its own hue near coral's, from rose to sand.
    let mut near = [coral; 11];
    for (i, c) in near.iter_mut().enumerate() {
        *c = Lch::new(0.70 + 0.02 * (i % 3) as f64, 0.075, 8.0 + 8.0 * i as f64);
    }
    let coral_pairs: Vec<(&str, &str, Lch, [Lch; 11])> = vec![
        (
            "Coral and light coral",
            "Coral folders, the same coral lighter for files.",
            coral,
            one(coral.with_l(0.78)),
        ),
        (
            "Deep coral and coral",
            "Darker coral folders, coral files.",
            coral.with_l(0.56),
            one(coral),
        ),
        (
            "Coral and cream",
            "Coral folders, cream files.",
            coral,
            one(Lch::new(0.86, 0.035, 75.0)),
        ),
        (
            "Coral and peach",
            "Coral folders, peach files: coral shifted towards yellow.",
            coral,
            one(Lch::new(0.80, 0.075, 58.0)),
        ),
        (
            "Coral and rose",
            "Coral folders, rose files: coral shifted towards pink.",
            coral,
            one(Lch::new(0.76, 0.07, 12.0)),
        ),
        (
            "Dusty coral and coral",
            "Greyed coral folders, coral files.",
            Lch::new(0.62, 0.03, 38.0),
            one(coral),
        ),
        (
            "Grey and coral",
            "Neutral grey folders, coral files.",
            Lch::new(0.55, 0.012, 260.0),
            one(coral),
        ),
        (
            "Deep coral, typed files",
            "Darker coral folders; each file type a hue near coral, rose to sand.",
            coral.with_l(0.56),
            near,
        ),
    ];
    type Pair<'a> = (&'a str, &'a str, Lch, [Lch; 11]);
    let sniff_page = |pairs: &[Pair], make: &dyn Fn(Lch, [Lch; 11]) -> Theme| -> Vec<Variant> {
        pairs
            .iter()
            .map(|&(name, notes, folder, files)| hv(name, notes, make(folder, files)).bare().no_select())
            .collect()
    };
    let grey_titles = |folder: Lch, files: [Lch; 11]| Theme::sniff_plain_titles(Theme::bevelled(), folder, files);

    // Round 8: coral-grey-titles in H's purples: its audio colour (the lilac)
    // and its images' mauve, with a violet between the purple and H's
    // programs' colour (which reads as blue).
    let h_colour = |class: FileClass| Theme::bevelled().class_lch(class);
    let (purple, mauve) = (h_colour(FileClass::Audio), h_colour(FileClass::Image));
    let violet = Lch::new(0.62, 0.11, purple.h - 13.0);
    let lavender = Lch::new(0.86, 0.04, purple.h);
    // Each file type a shade from violet to mauve.
    let mut shades = [purple; 11];
    for (i, c) in shades.iter_mut().enumerate() {
        *c = Lch::new(0.70 + 0.02 * (i % 3) as f64, 0.09, violet.h - 1.0 + 5.0 * i as f64);
    }
    let purple_pairs: Vec<Pair> = vec![
        (
            "Purple and light purple",
            "H's purple (its audio colour) for folders, the same purple lighter for files.",
            purple,
            one(purple.with_l(0.80)),
        ),
        (
            "Deep purple and purple",
            "Darker purple folders, purple files.",
            purple.with_l(0.56),
            one(purple),
        ),
        (
            "Purple and lavender",
            "Purple folders, pale lavender files.",
            purple,
            one(lavender),
        ),
        (
            "Violet and purple",
            "Violet folders, a little bluer and deeper than the purple; purple files.",
            violet,
            one(purple),
        ),
        (
            "Purple and mauve",
            "Purple folders, H's mauve (its images) for files.",
            purple,
            one(mauve),
        ),
        (
            "Dusty purple and purple",
            "Greyed purple folders, purple files.",
            Lch::new(0.62, 0.035, purple.h),
            one(purple),
        ),
        (
            "Grey and purple",
            "Neutral grey folders, purple files.",
            Lch::new(0.55, 0.012, 260.0),
            one(purple),
        ),
        (
            "Deep purple, typed files",
            "Darker purple folders; each file type a shade from violet to H's mauve.",
            purple.with_l(0.56),
            shades,
        ),
    ];

    // Round 10: the whole app with a braille bar in the ncdu list, and
    // purple-grey-titles C's purple and lavender in a little more of it in
    // each variant.
    let accent = |mut t: Theme| {
        t.accent = lavender.to_rgb();
        t.accent_text = sonokai::BLACK;
        t
    };
    let bars_too = |t: Theme| {
        let mut t = accent(t);
        t.list_kind = Some((purple, lavender));
        t
    };
    let tiles_too = || bars_too(grey_titles(purple, one(lavender)));
    let chrome_too = || {
        let tint = |c: crate::color::Rgb, chroma: f64| Lch::new(Lch::from_rgb(c).l, chroma, purple.h).to_rgb();
        let mut t = tiles_too();
        t.bg = tint(t.bg, 0.02);
        t.panel = tint(t.panel, 0.025);
        t.chrome = tint(t.chrome, 0.03);
        t.chrome_hi = tint(t.chrome_hi, 0.04);
        t.dim = tint(t.dim, 0.015);
        t.faint = tint(t.faint, 0.02);
        t
    };
    let purple_apps = |bars: Bars| {
        let app = |name: &str, notes: &str, mut t: Theme| {
            t.style.bars = bars;
            hv(name, notes, t).tab(Tab::Ncdu)
        };
        vec![
            app(
                "Accent",
                "The accent in lavender: the active tab, the selected row's mark, highlights, the Duplicates ★. Tiles and bars keep H's type colours.",
                accent(Theme::bevelled()),
            ),
            app(
                "Accent and bars",
                "A, with the ncdu bars purple for folders and lavender for files. The Tree keeps H's type colours.",
                bars_too(Theme::bevelled()),
            ),
            app(
                "Accent, bars and tiles",
                "B, with the Tree coloured as purple-grey-titles C: purple closed folders, lavender files, H's grey title bars.",
                tiles_too(),
            ),
            app(
                "All purple",
                "C, with the interface's greys (background, tab and status bars, panels, the selected row) tinted purple.",
                chrome_too(),
            ),
        ]
    };
    // Round 13: the options drawer, its mark for the chosen setting and its
    // frame, with the cursor on the second setting.
    let drawer = |name: &str, notes: &str, style: DrawerStyle| {
        let mut v = hv(name, notes, Theme::chosen(theme::LookChoice::default())).tab(Tab::Ncdu);
        v.opts.shown.drawer = style;
        v.keys.extend([(1.0, KeyCode::Char('o')), (1.3, KeyCode::Down)]);
        v
    };
    let edge = |mark| DrawerStyle {
        mark,
        ..DrawerStyle::FIRST
    };
    let shaped = |shape, dim| DrawerStyle {
        shape,
        dim,
        ..DrawerStyle::FIRST
    };
    out.extend(study(
        "drawer-marks",
        "The drawer, marking the chosen setting without the bar",
        "settings-1 B's drawer, with something other than the bar on the left to show which setting the cursor is on (here ncdu bars). Full screen, ↑↓ move it.",
        2,
        4,
        vec![
            drawer("Band", "A lighter band behind the chosen setting, its name and choices.", edge(Mark::Band)),
            drawer("Accent name", "The chosen setting's name in the accent; nothing else marks it.", edge(Mark::Accent)),
            drawer("Pointer", "A heavy ❯ in the accent before the chosen setting's name, the names indented to make room.", edge(Mark::Pointer)),
            drawer("Frame", "A thin frame in the accent around the chosen setting.", edge(Mark::Outline)),
        ],
    ));
    out.extend(study(
        "drawers",
        "Other takes on the side drawer",
        "Different drawers for the options, each keeping today's bar mark so only the drawer changes. Full screen, ↑↓ move, ←→ change.",
        2,
        4,
        vec![
            drawer("Floating card", "A card with rounded corners, clear of the screen's edges, over the tab.", shaped(Shape::Floating, false)),
            drawer(
                "Title band",
                "The title on a band of the accent across the top; a quiet edge instead of the accent's line.",
                shaped(Shape::TitleBand, false),
            ),
            drawer(
                "Accordion",
                "One line a setting, its value on the right; only the chosen one opens to show its choices.",
                shaped(Shape::Accordion, false),
            ),
            drawer(
                "Dimmed tab",
                "Today's drawer with the tab beside it dimmed, so the drawer stands forward.",
                shaped(Shape::Edge, true),
            ),
        ],
    ));
    // Round 12: the overlays still to settle, on the chosen look (purple).
    let overlay = |name: &str, notes: &str, tab: Tab, set: &dyn Fn(&mut Options), keys: &[(f64, KeyCode)]| {
        let mut v = hv(name, notes, Theme::chosen(theme::LookChoice::default())).tab(tab);
        set(&mut v.opts);
        v.keys.extend_from_slice(keys);
        v
    };
    // Keys `gap` seconds apart from `at`.
    let typed = |at: f64, gap: f64, keys: &[KeyCode]| -> Vec<(f64, KeyCode)> {
        keys.iter()
            .enumerate()
            .map(|(i, &k)| (at + gap * i as f64, k))
            .collect()
    };
    use KeyCode::{Char, Down, Right};
    let errors_keys = typed(4.5, 0.2, &[Char('!'), Down, Down]);
    let errors = |name: &str, notes: &str, view: crate::errors::View| {
        let set = |o: &mut Options| {
            o.demo.private_folders = true;
            o.shown.errors = view;
        };
        overlay(name, notes, Tab::Ncdu, &set, &errors_keys)
    };
    out.extend(study(
        "errors",
        "Errors and warnings",
        "Opened with ! (or by clicking the unreadable count in the status bar). The demo locks the folders macOS keeps private without Full Disk Access, and adds a network share that timed out and three warnings from the log. Unreadable folders are grouped by their error's identifier (EPERM, EACCES). ↑↓ choose, r retries. A is picked.",
        2,
        4,
        vec![
            errors(
                "Panel",
                "A box in the middle: one row per problem under its group, what to do about the chosen one at the foot.",
                crate::errors::View::Panel,
            ),
            errors(
                "Drawer",
                "A drawer down the right, two lines a problem.",
                crate::errors::View::Drawer,
            ),
            errors(
                "Sheet",
                "A sheet along the bottom, one line a problem, like a list of compiler errors.",
                crate::errors::View::Sheet,
            ),
            errors(
                "Grouped",
                "A box in the middle with what each group means, and what to do about it, under its name.",
                crate::errors::View::Grouped,
            ),
        ],
    ));
    // Videos of 100 MiB or more: the type one step right, the size three.
    // Type first, then Include, Exclude, Bigger than and Older than.
    let rows_keys = typed(4.0, 0.15, &[Char('f'), Right, Down, Down, Down, Right, Right, Right]);
    let mut ticks = vec![Char('f'), Char(' ')];
    ticks.extend([Down; 13]);
    ticks.extend([Right; 3]);
    let ticks_keys = typed(4.0, 0.1, &ticks);
    let filter = |name: &str, notes: &str, view: crate::filter::View| {
        let keys = if view == crate::filter::View::Swatches {
            &ticks_keys
        } else {
            &rows_keys
        };
        let set = |o: &mut Options| {
            o.shown.filter = view;
            o.shown.drawer = DrawerStyle::FIRST;
        };
        overlay(name, notes, Tab::Tree, &set, keys)
    };
    out.extend(study(
        "filter",
        "The filter drawer",
        "Opened with f: a drawer like the options, with no language to learn. Include and Exclude take * patterns, separated by commas; everything else is picked. Here: videos of 100 MiB or more. The tab lights what passes and the ncdu list hides the rest (the map isn't re-measured yet), and the filter shows in the breadcrumb bar once the drawer closes. A is picked.",
        2,
        4,
        vec![
            filter("Steppers", "One line a condition, the value between arrows.", crate::filter::View::Steppers),
            filter(
                "Pills",
                "As the options drawer: each condition's choices side by side, the one in force on a pill.",
                crate::filter::View::Pills,
            ),
            filter(
                "Summary",
                "Steppers under what passes: how many files, how big, and their share as a bar.",
                crate::filter::View::Summary,
            ),
            filter(
                "Type swatches",
                "Steppers, with the types as a list to tick, each in its colour, so several can be kept.",
                crate::filter::View::Swatches,
            ),
        ],
    ));
    // Round 14: everything accepted so far, as the app now draws it.
    let accepted = |name: &str, notes: &str, tab: Tab, set: &dyn Fn(&mut Options), keys: &[(f64, KeyCode)]| {
        overlay(name, notes, tab, set, keys)
    };
    // Round 19: the accepted app in terminals that show less (plan 6.4).
    let fallback = |name: &str, notes: &str, terminal: theme::Terminal| {
        let set = |o: &mut Options| {
            o.custom = None;
            o.terminal = terminal;
        };
        let tab = if terminal.tree() { Tab::Tree } else { Tab::Ncdu };
        accepted(name, notes, tab, &set, &[])
    };
    let palette = |palette: theme::Palette| theme::Terminal { palette, ascii: false };
    out.extend(fresh(study(
        "accepted-fallbacks",
        "Everything accepted, in terminals that show less",
        "The accepted app as tss would draw it where the terminal has fewer colours or no braille. Each variant is the whole app: full screen, the number keys switch tabs, and o, f, !, i, d and ? open the rest. Mode, first in the options, is Flashy (the variant's look) or Simple (C's look). Changing the options keeps the variant's fallback.",
        2,
        4,
        vec![
            fallback(
                "256 colours",
                "The accepted look, each colour sent as the nearest of the 256-colour palette's fixed colours. A bevel edge that would land on its tile's colour takes the next lighter or darker one, so it still shows.",
                palette(theme::Palette::Fixed256),
            ),
            fallback(
                "16 colours",
                "The terminal's own 16 colours, so no bevel: the tree is drawn as in D, ASCII lines between the tiles. Purple folders are its magenta and files its white (in your theme bright magenta is the same as magenta).",
                palette(theme::Palette::Ansi16),
            ),
            fallback(
                "No colour",
                "No colour at all, as when NO_COLOR is set, and what Simple mode shows in any terminal. There is no Tree: ncdu and Duplicates are tabs 1 and 2, and tss opens on ncdu. The bars are Classic, since a braille bar needs colour to show its length. This terminal can't show Flashy, so there is nothing to set and o does nothing. The chosen row is in reverse video.",
                palette(theme::Palette::None),
            ),
            fallback(
                "ASCII",
                "No braille or box lines: the tree's lines in ASCII as on ascii-edge A, small items as dots, Classic ncdu bars, and symbols as words or look-alikes (enter, backspace, >). Half blocks stay. The options lose the ncdu bars, which are always Classic here.",
                theme::Terminal {
                    palette: theme::Palette::Rgb,
                    ascii: true,
                },
            ),
        ],
    )));
    out.extend(fresh(study(
        "accepted",
        "Everything accepted so far",
        "The app as it now draws: the purple look (tree, braille bars, lavender accent), the options and filter drawers as floating cards over the dimmed tab with a ❯ before the chosen row, the errors box and the filter's steppers. No colour or layout keys, and Tab doesn't change tabs; ? scrolls. Full screen, 1 to 3 switch tabs; o, ! and f open the rest. Mode, first in the options, switches between Flashy and Simple (no colour, no Tree).",
        2,
        4,
        vec![
            accepted(
                "The app",
                "As tss opens: the Tree tab, in purple and lavender. 2 shows the ncdu tab's lavender braille bars, 3 Duplicates.",
                Tab::Tree,
                &|_| {},
                &[],
            ),
            accepted(
                "Options",
                "o: a card floating over the dimmed tab (drawers A with D's dimming), a ❯ before the chosen setting (drawer-marks C).",
                Tab::Ncdu,
                &|_| {},
                &typed(1.0, 0.3, &[Char('o'), Down]),
            ),
            accepted(
                "Errors",
                "!: the box in the middle, unreadable folders under their error's identifier, then timeouts and warnings (errors A).",
                Tab::Ncdu,
                &|o: &mut Options| o.demo.private_folders = true,
                &errors_keys,
            ),
            accepted(
                "Filter",
                "f: the steppers (filter A), Type at the top, in the same floating card; here videos of 100 MiB or more, the tree lighting what passes.",
                Tab::Tree,
                &|_| {},
                &rows_keys,
            ),
        ],
    )));
    // Round 11: ways of showing the settings, on the chosen look (purple).
    let settings_view = |name: &str, notes: &str, view: crate::settings::View| {
        let mut v = hv(name, notes, Theme::chosen(theme::LookChoice::default())).tab(Tab::Ncdu);
        v.opts.shown.settings = view;
        v.opts.shown.drawer = DrawerStyle::FIRST;
        v.keys.push((1.0, KeyCode::Char('o')));
        v
    };
    out.extend(study(
        "settings",
        "The settings screen",
        "Ways of showing the settings, opened with o. Every change shows at once behind it, and 1 to 3 change tabs with it open. B, the drawer, is picked and is the app's settings screen.",
        2,
        2,
        vec![
            settings_view(
                "Panel",
                "A panel in the middle, one row per setting: ↑↓ choose, ←→ change, the description of the one chosen below.",
                crate::settings::View::Panel,
            ),
            settings_view(
                "Drawer",
                "A drawer down the right, each setting's choices side by side, the one in force on a pill; the tab stays in view beside it.",
                crate::settings::View::Drawer,
            ),
            settings_view(
                "Cards",
                "Cards previewing each tree colouring and bar style, drawn as the app draws them; the other settings as rows below.",
                crate::settings::View::Cards,
            ),
            settings_view(
                "Command palette",
                "Type to find any choice of any setting (\"bars\", \"apparent\"), ↵ to put it in force.",
                crate::settings::View::Palette,
            ),
        ],
    ));
    out.extend(study(
        "purple-app-middle",
        "The app in purple and lavender, braille tip from the middle out",
        "purple-app with the bar's last cell filled from the middle out (⠂ ⠆ ⠇ ⡇ ⡗ ⡷ ⡿ ⣿), not from the bottom up. Opens on ncdu; full screen, 1 to 3 switch tabs.",
        2,
        4,
        purple_apps(Bars::BrailleMiddle),
    ));
    out.extend(study(
        "purple-app",
        "The app in purple and lavender, with bars-hybrid A",
        "H with bars-hybrid A in the ncdu list, and purple-grey-titles C's purple and lavender in a little more of it each time. Opens on ncdu; full screen, 1 to 3 switch tabs.",
        2,
        4,
        purple_apps(Bars::BrailleMatrix),
    ));
    out.extend(study(
        "purple-grey-titles",
        "H's purples, H's grey title bars",
        "coral-grey-titles in shades of H's purples instead of coral: closed folders one colour, files another, each open folder's title bar and ground in H's muted grey. Map only.",
        2,
        4,
        sniff_page(&purple_pairs, &grey_titles),
    ));
    out.extend(study(
        "coral-grey-titles",
        "Coral colouring, H's grey title bars",
        "coral-1 and coral-2 with each open folder's title bar and ground in H's muted grey, so the coral is only on closed folders and files. Map only.",
        2,
        4,
        sniff_page(&coral_pairs, &grey_titles),
    ));
    out.extend(study(
        "coral",
        "SpaceSniffer colouring with island coral",
        "Closed folders one colour, files another (or by type), each level a little darker, all built on coral #c28775. On bevel-2 H. Map only.",
        2,
        4,
        sniff_page(&coral_pairs, &|folder, files| Theme::sniff_on(Theme::bevelled(), folder, files)),
    ));

    // Round 8: what tiles too small for their names show. Inside one album in
    // Music, with the demo's full 50,000 entries: a folder of many small
    // files. Opened by path, since arrow keys land elsewhere when the
    // variants are small.
    let small = |name: &str, notes: &str, s: theme::Small| {
        let mut v = hv(name, notes, h_with(&|t| t.style.small = s)).bare().no_select();
        v.opts.demo.entries = 50_000;
        v.opts.open = Some("Music/Humble Otter/Icy Estuary");
        v
    };
    // The selection walks over the small tiles, out and back, once Music is
    // open.
    let walking = |mut v: Variant| {
        v.keys = vec![(1.5, KeyCode::Down)];
        let steps = [
            KeyCode::Right,
            KeyCode::Down,
            KeyCode::Right,
            KeyCode::Down,
            KeyCode::Left,
            KeyCode::Up,
            KeyCode::Left,
            KeyCode::Up,
        ];
        v.looped = Some((
            10.0,
            steps
                .into_iter()
                .enumerate()
                .map(|(i, k)| (2.0 + i as f64, k))
                .collect(),
        ));
        v
    };
    // Round 9: the extension and size in place of a name that does not fit.
    out.extend(study(
        "small-ext-size",
        "Tiles too small for their names: extension and size (bevel-2 H)",
        "Where a name does not fit (it would lose more than half its letters), the extension and size, then the size alone, then nothing. Inside Music. Map only.",
        1,
        4,
        vec![small(
            "Extension and size",
            "The extension over the size (.flac / 12.1 MiB), or beside it on one row (.flac 12M); the size alone where only it fits; nothing where the size does not fit. / for a folder.",
            theme::Small::ExtSize,
        )],
    ));
    out.extend(study(
        "small-tiles",
        "Tiles too small for their names (bevel-2 H)",
        "What a tile shows when its name does not fit. From B on, a name that would lose more than half its letters counts as not fitting. Inside Music. Map only.",
        2,
        4,
        vec![
            small(
                "As it is",
                "H today: a tile too small for its name stays clean; a longer name is cut with ….",
                theme::Small::Blank,
            ),
            small(
                "Type shape",
                "A shape for the file type in the middle: ♪ audio, ◐ images, ▶ video, ■ archives; / for a folder.",
                theme::Small::Icon,
            ),
            small(
                "Extension",
                "The extension in place of the name: .flac, .mp3; / for a folder.",
                theme::Small::Ext,
            ),
            small("Size", "The size, short, in place of the name: 5.7M.", theme::Small::Size),
            small(
                "Down the tile",
                "Tall, narrow tiles write the name downwards, a letter a row.",
                theme::Small::Down,
            ),
            walking(small(
                "Peek",
                "The selected tile gets a tag under it with its full name and size. Here the selection walks the map.",
                theme::Small::Peek,
            )),
            small(
                "Numbered key",
                "A number or letter on each, and a key beside the map with the full names and sizes.",
                theme::Small::Key,
            ),
            small(
                "Fold them away",
                "Tiles too small for about ten letters join the \"N smaller\" tile, so every tile shown has a name.",
                theme::Small::Fold,
            ),
        ],
    ));

    // H's small-item dots, quieter.
    // Inside Music, the demo's full 50,000 entries: folders full of small
    // items, so the dots fill large tiles.
    let dots = |name: &str, notes: &str, contrast: f64| {
        let mut v = hv(name, notes, h_with(&|t| t.style.rest_dots = contrast)).bare();
        v.opts.demo.entries = 50_000;
        v.keys = vec![
            (1.15, KeyCode::Down),
            (1.3, KeyCode::Right),
            (1.45, KeyCode::Right),
            (1.6, KeyCode::Enter),
        ];
        v
    };
    out.extend(study(
        "dots-quiet",
        "Small-item dots, less contrast (bevel-2 H)",
        "The dots on \"N smaller\" tiles, closer to the tile's colour, inside Music. A is H before; B is picked and now H's. Map only.",
        2,
        4,
        vec![
            dots("H before", "Dots 0.10 lighter than the tile.", 0.10),
            dots("Quieter (picked)", "Dots 0.06 lighter than the tile.", 0.06),
            dots("Quiet", "Dots 0.04 lighter than the tile.", 0.04),
            dots("Faint", "Dots 0.025 lighter than the tile.", 0.025),
        ],
    ));

    // Text maps on H's colours.
    let text_map = |glyphs: theme::Glyphs, grid: theme::Grid, mark: theme::Mark| {
        h_with(&|t| {
            t.style.border = Border::None;
            t.style.quarter_rows = false;
            t.style.glyphs = glyphs;
            t.style.ink = theme::Ink::Fill;
            t.style.grid = grid;
            t.style.mark = mark;
        })
    };
    let tm = |name: &str, notes: &str, t: Theme| hv(name, notes, t).bare();
    // The ASCII and line sets, with the selection marked by `mark`.
    let ascii_set = |mark: theme::Mark| {
        let ascii = |grid: theme::Grid| text_map(theme::Glyphs::Ascii, grid, mark);
        vec![
            tm(
                "Floors and posts",
                "_ along each tile's bottom, ! down its side.",
                ascii(theme::Grid::Floors),
            ),
            tm(
                "Brackets",
                "_ along each tile's bottom, ] closing its side.",
                ascii(theme::Grid::Brackets),
            ),
            tm(
                "Leaning",
                "_ along each tile's bottom, / down its side.",
                ascii(theme::Grid::Leaning),
            ),
            tm(
                "Type marks",
                "A's lines; tiles marked by type: @ video, & images, ^ audio, x archives, { code.",
                {
                    let mut t = ascii(theme::Grid::Floors);
                    t.style.surface = Surface::Marks;
                    t
                },
            ),
        ]
    };
    let lines_set = |mark: theme::Mark| {
        let lines = |grid: theme::Grid| text_map(theme::Glyphs::Lines, grid, mark);
        vec![
            tm(
                "Dashed",
                "Fine dashed lines: ┊ down, ┈ across.",
                lines(theme::Grid::Dashed),
            ),
            tm("Heavy", "Heavy lines: ┃ ━ ╋.", lines(theme::Grid::Heavy)),
            tm("Double", "Double lines: ║ ═ ╬.", lines(theme::Grid::Double)),
            tm(
                "Double walls",
                "Double lines down, single across: ║ ─ ╫.",
                lines(theme::Grid::DoubleWalls),
            ),
        ]
    };
    out.extend(study(
        "ascii-more",
        "ASCII only, new characters",
        "Lines and marks in ASCII characters no earlier ASCII map used. H's colours; the light stops at the lines. Map only.",
        2,
        4,
        ascii_set(theme::Mark::Inside),
    ));
    out.extend(study(
        "lines-more",
        "ASCII and a bit of Unicode, new lines",
        "ASCII text with box lines no earlier map used. H's colours; the light stops at the lines. Map only.",
        2,
        4,
        lines_set(theme::Mark::Inside),
    ));
    // ascii-more and lines-more with the light running to the lines around
    // the selected tile. Listed first: the newest pages.
    let mut edge = study(
        "ascii-edge",
        "ASCII look, light to the lines",
        "ascii-more with the light running to the middle of the lines around the selected tile: the cells they run through are split, lit on the tile's side. Map only.",
        2,
        4,
        ascii_set(theme::Mark::Edge),
    );
    // lines-more with its lines across on the tile edges: an overline along
    // the top of the row below each boundary, as thin as the lines down and
    // meeting them. An overline is always single and thin, so the heavy and
    // double styles across cannot be drawn; the lines down keep their style.
    let over = |grid: theme::Grid| {
        let mut t = text_map(theme::Glyphs::Lines, grid, theme::Mark::Spot);
        t.style.overline_across = true;
        t
    };
    edge.extend(study(
        "lines-edge",
        "ASCII and a bit of Unicode, lines on the edges",
        "Lines across drawn by the terminal along the top edge of the row below each boundary: on the tile edge, as thin as the lines down, meeting them. Map only.",
        2,
        4,
        vec![
            tm(
                "Dashed",
                "Dashes half a row long down (╵), a column long across.",
                over(theme::Grid::Dashed),
            ),
            tm("Single", "│ down, a single line across.", over(theme::Grid::Lines)),
            tm(
                "Double walls",
                "║ down, a single line across.",
                over(theme::Grid::DoubleWalls),
            ),
        ],
    ));
    out.splice(0..0, edge);

    // Round 8: ascii-edge A with big files told apart.
    let sized = |name: &str, notes: &str, m: theme::SizeMark| {
        let mut t = text_map(theme::Glyphs::Ascii, theme::Grid::Floors, theme::Mark::Edge);
        t.style.size_mark = m;
        tm(name, notes, t)
    };
    out.extend(study(
        "ascii-sizes",
        "ASCII look, big files stand out",
        "ascii-edge A with how big a file is shown beyond its size. Largest means among the tiles on screen; the top tenth count as big. Folders stay bold. Map only.",
        2,
        4,
        vec![
            sized(
                "Top tenth bold",
                "The largest tenth of tiles in bold, name and size; the rest regular.",
                theme::SizeMark::BoldTop,
            ),
            sized(
                "Fading",
                "Text at full strength on the largest tiles, fading towards faint on the smallest.",
                theme::SizeMark::Fade,
            ),
            sized(
                "Coloured by size",
                "Name and size red on the largest, through orange to grey on the smallest.",
                theme::SizeMark::Hue,
            ),
            sized(
                "Bold top, coloured rest",
                "The largest tenth bold; the rest coloured by size as in C.",
                theme::SizeMark::BoldTopHue,
            ),
            sized(
                "Unit colours",
                "The size coloured by its unit, as eza does: KiB faint, MiB plain, GiB red and bold.",
                theme::SizeMark::Units,
            ),
            sized(
                "Capitals",
                "The largest tenth's names in CAPITALS, which shows without colour or bold.",
                theme::SizeMark::Caps,
            ),
            sized("Ranked", "The ten largest numbered 1. to 10. before the name.", theme::SizeMark::Rank),
            sized(
                "Hash marks",
                "One to five # after the size, one per fifth of the size order: ##### on the biggest.",
                theme::SizeMark::Hashes,
            ),
        ],
    ));
    out.extend(study(
        "unicode-more",
        "Unicode, new characters",
        "Frames, corner marks, shapes and triangles no earlier map used, on H. A and B are text maps in H's colours; C and D are H itself. Map only.",
        2,
        4,
        vec![
            tm(
                "Double frames",
                "Each tile in its own frame: ╔═╗ ║ ╚═╝.",
                text_map(theme::Glyphs::Lines, theme::Grid::Frames, theme::Mark::Spot),
            ),
            tm(
                "Corner marks",
                "Only each tile's corners: ⌜ ⌝ ⌞ ⌟.",
                text_map(theme::Glyphs::Lines, theme::Grid::Corners, theme::Mark::Spot),
            ),
            tm(
                "Type icons",
                "H, a shape before each file's name: ▶ video, ◐ images, ♪ audio, ■ archives.",
                h_with(&|t| t.style.icons = true),
            ),
            tm(
                "Triangle corners",
                "H, corners cut on the diagonal: ◤ light at the top left, ◢ dark at the bottom right.",
                h_with(&|t| t.style.diagonal_corners = true),
            ),
        ],
    ));

    // Round 8: ncdu's own bars, each with one improvement. No blocks.
    let ncdu_bar =
        |name: &str, notes: &str, bars: Bars| hv(name, notes, h_with(&|t| t.style.bars = bars)).tab(Tab::Ncdu);
    // Round 9: ncdu's bracketed column, its hashes redrawn with braille,
    // quadrants and Unicode shapes.
    out.extend(study(
        "bars-hybrid",
        "ncdu's bars in braille, quadrants and Unicode",
        "ncdu's bracketed [#####     ] column kept, its # redrawn in braille, quadrant blocks or Unicode shapes, in each row's type colour. On H, in the ncdu list.",
        2,
        4,
        vec![
            ncdu_bar(
                "Braille dot matrix",
                "Full braille cells for the hashes, the last cell lit dot by dot (eight steps a cell), over the unlit dots of the rest.",
                Bars::BrailleMatrix,
            ),
            ncdu_bar(
                "Braille ribbon",
                "A slim ribbon of the middle braille dots, four steps a cell, running on from a faint dotted floor.",
                Bars::BrailleRibbon,
            ),
            ncdu_bar(
                "Quadrant checker",
                "The hashes as a checker of quarter blocks (▚), crisp where # is blurred; half a cell at the tip (▘).",
                Bars::Checker,
            ),
            ncdu_bar(
                "LED segments",
                "A half block per cell, like an LED bar graph: lit, unlit, and the last segment lit partway.",
                Bars::Led,
            ),
            ncdu_bar(
                "Parallelograms",
                "Filled and hollow parallelograms: ▰▰▰▰▱▱▱.",
                Bars::Segments,
            ),
            ncdu_bar(
                "ncdu 2, braille",
                "ncdu 2's percentage and graph in one bracket, the graph in braille: eight steps a cell.",
                Bars::Ncdu2Braille,
            ),
            ncdu_bar(
                "Hashes, braille tip",
                "ncdu's own # in the type colour; only the part-filled last cell is braille, eight steps a cell.",
                Bars::HashBraille,
            ),
            ncdu_bar(
                "Braille, percentage at the tip",
                "Braille bars with the percentage a space after the tip, or on the bar's end where there is no room after it.",
                Bars::BraillePercent,
            ),
        ],
    ));
    out.extend(study(
        "bars-ncdu",
        "ncdu's bars, upgraded",
        "ncdu's [#####     ] kept as it is, with one improvement in each. On H, in the ncdu list.",
        2,
        4,
        vec![
            ncdu_bar(
                "ncdu 2",
                "Percentage and graph in one bracket, as ncdu 2 shows both: [ 45.2% ##########]. Under 1% the percentage is faint.",
                Bars::Ncdu2,
            ),
            ncdu_bar("Wide", "Twice as long, with : for a half step, so small differences show.", Bars::Wide),
            ncdu_bar(
                "Quarter ticks",
                "Faint | at a quarter, a half and three quarters, so lengths can be read off.",
                Bars::Ticks,
            ),
            ncdu_bar(
                "Heat",
                "The hashes coloured by share of the folder: grey under 1%, then green and yellow to red at a half.",
                Bars::HashHeat,
            ),
            ncdu_bar("Tinted", "The hashes in the row's type colour, on a dark tint of it.", Bars::HashTint),
            ncdu_bar(
                "Slices",
                "Each row's hashes where its bytes fall in the folder, after the rows above (- - -): the column reads as one bar cut into slices.",
                Bars::Slice,
            ),
            ncdu_bar(
                "Caches",
                "The part of each bar that is caches marked x, so what can safely go shows.",
                Bars::Cache,
            ),
            ncdu_bar(
                "Underlined",
                "No graph column: each row underlined as far as its bar would reach, in the row's type colour.",
                Bars::Underline,
            ),
        ],
    ));

    // Round 6.
    // Picks-edges E, the quarter-block fine bevel, with its bevel done better.
    let bevel = |name: &str, notes: &str, f: &dyn Fn(&mut theme::Bevel)| {
        let mut v = pq(name, notes, Border::FineBevel);
        if let Some(t) = v.opts.custom.as_mut() {
            f(&mut t.style.bevel);
        }
        v
    };
    // B's fix, kept in every variant after it.
    let joined = |b: &mut theme::Bevel| b.full_left = true;
    out.extend(study(
        "bevel",
        "Quarter-block bevel (picks-edges E), done better",
        "A is picks-edges E as it is. B joins the corners; C to G each make one more change to B; H is B, C and D together.",
        2,
        4,
        vec![
            bevel(
                "E as it is",
                "Light +0.05, dark −0.09. The light left edge stops a row short at the bottom.",
                &|_| {},
            ),
            bevel(
                "Corners joined",
                "The light left edge keeps the bottom-left corner and runs the full height.",
                &|b| joined(b),
            ),
            bevel("Brighter light", "B, with the light edge as strong as the dark: +0.09 and −0.09.", &|b| {
                joined(b);
                b.light = 0.09;
            }),
            bevel(
                "Text below the light",
                "B, with text starting on the second row of tiles four rows or taller, so the light top edge is unbroken.",
                &|b| {
                    joined(b);
                    b.text_below = true;
                },
            ),
            bevel("Small tiles plain", "B, with tiles under 4 columns or 2 rows given only the dark edge.", &|b| {
                joined(b);
                b.plain_below = (4, 2);
            }),
            bevel("One line per side", "B, with light only down the left and dark only along the bottom.", &|b| {
                joined(b);
                b.one_line = true;
            }),
            bevel(
                "Neutral light and dark",
                "B, with the edges mixed towards your terminal's white and black, not shades of each tile.",
                &|b| {
                    joined(b);
                    b.neutral = true;
                    b.light = 0.16;
                    b.dark = 0.30;
                },
            ),
            bevel("B, C and D", "Corners joined, brighter light, and text below the light edge.", &|b| {
                joined(b);
                b.light = 0.09;
                b.text_below = true;
            }),
        ],
    ));

    // Seams that never double up.
    let seamed = |b: Border| {
        let mut t = Theme::picks();
        t.style.surface = Surface::Flat;
        t.style.border = b;
        // A column down and half a row across, so the lines are even both ways.
        t.style.edge_w = 2;
        t
    };
    let sv = |name: &str, notes: &str, b: Border| Variant::new(name, notes, seamed(b)).bare().no_select();
    out.extend(study(
        "seam-colours",
        "Single seams: three colourings",
        "All four with even edges, a column down and half a row across. A is Edges D's seam on every tile's right and bottom; B to D draw one line per boundary. Map only.",
        2,
        4,
        vec![
            sv("Seam on every tile", "Edges D: on every tile's right and bottom, now even both ways.", Border::Seam),
            sv("Single seam", "One line per boundary, in a darker shade of the upper or left tile.", Border::SeamSingle),
            sv("Single seam, mixed", "One line per boundary in a darker mix of the two tiles' colours.", Border::SeamMix),
            sv("Single seam, neutral", "One line per boundary in the same dark grey everywhere.", Border::SeamNeutral),
        ],
    ));

    // SpaceSniffer's way of colouring, with colours chosen to work with it.
    use crate::color::Lch;
    let one = |c: Lch| [c; 11];
    let pastel = theme::even(0.70, 0.105);
    let sniff = |name: &str, notes: &str, folder: Lch, files: [Lch; 11]| {
        Variant::new(name, notes, Theme::sniff(folder, files))
            .bare()
            .no_select()
    };
    out.extend(study(
        "sniff",
        "SpaceSniffer colouring, new colours",
        "Every closed folder in one colour, files in another (or by type), each level a little darker. Eight colour pairs. Map only.",
        2,
        4,
        vec![
            sniff("Slate and sand", "Blue-grey folders, warm sand files.", Lch::new(0.50, 0.035, 250.0), one(Lch::new(0.76, 0.07, 80.0))),
            sniff("Graphite and teal", "Neutral grey folders, teal files.", Lch::new(0.47, 0.01, 260.0), one(Lch::new(0.70, 0.08, 190.0))),
            sniff("Plum and peach", "Plum folders, peach files.", Lch::new(0.46, 0.05, 320.0), one(Lch::new(0.77, 0.08, 50.0))),
            sniff("Navy and sky", "One blue: deep folders, pale files.", Lch::new(0.43, 0.06, 255.0), one(Lch::new(0.76, 0.07, 230.0))),
            sniff("Moss and cream", "Moss folders, cream files.", Lch::new(0.47, 0.05, 130.0), one(Lch::new(0.84, 0.045, 95.0))),
            sniff(
                "Sonokai",
                "Your terminal's grey for folders, its yellow, softened, for files.",
                Lch::new(0.50, 0.02, 270.0),
                one(Lch::from_rgb(sonokai::YELLOW.mix(sonokai::BG0, 0.2))),
            ),
            sniff("Grey folders, typed files", "Neutral folders; files in your picked colours by type.", Lch::new(0.48, 0.012, 260.0), pastel),
            sniff("Warm folders, typed files", "Warm grey folders; files in your picked colours by type.", Lch::new(0.50, 0.025, 60.0), pastel),
        ],
    ));

    // ASCII maps: highlights that do not spill past the lines.
    let ascii_map = |glyphs: theme::Glyphs, ink: theme::Ink, mark: theme::Mark| {
        let mut t = Theme::picks();
        t.style.surface = Surface::Flat;
        t.style.gutter = false;
        t.style.glyphs = glyphs;
        t.style.ink = ink;
        t.style.mark = mark;
        t.style.rest_glyph = if glyphs == theme::Glyphs::Ascii { "." } else { "·" };
        t
    };
    let sel_variants = |g: theme::Glyphs, what: &str| {
        let v = |name: &str, notes: &str, m: theme::Mark| {
            Variant::new(name, notes, ascii_map(g, theme::Ink::Fill, m)).bare()
        };
        vec![
            v(
                "Light past the lines",
                &format!("{what} as before: the light covers whole cells, past the lines."),
                theme::Mark::Spot,
            ),
            v(
                "Light inside the lines",
                "The light stops at the tile's lines; the lines stay dark.",
                theme::Mark::Inside,
            ),
            v(
                "Accent lines",
                "The lines around the tile turn yellow; nothing dims.",
                theme::Mark::Lines,
            ),
            v(
                "Accent lines, light inside",
                "Yellow lines around the tile, and the light inside them.",
                theme::Mark::LinesInside,
            ),
        ]
    };
    let mut sel_all = sel_variants(theme::Glyphs::Lines, "ASCII and a little Unicode");
    sel_all.extend(sel_variants(theme::Glyphs::Ascii, "ASCII only"));
    out.extend(study(
        "ascii-select",
        "ASCII: selection without bad CSS",
        "Page 1: ASCII and a little Unicode (A). Page 2: ASCII only (B). The folder beside the largest is selected. Map only.",
        2,
        4,
        sel_all,
    ));

    // Plain ASCII, no colour: selection marks, then other looks.
    let plain = |mark: theme::Mark| ascii_map(theme::Glyphs::Ascii, theme::Ink::Plain, mark);
    let plain_with = |f: &dyn Fn(&mut Theme)| {
        let mut t = plain(theme::Mark::ReverseTitle);
        f(&mut t);
        t
    };
    out.extend(study(
        "ascii-plain",
        "ASCII, no colour",
        "Page 1: four ways to show the selection without colour. Page 2: other looks, each with the title in reverse video. The folder beside the largest is selected. Map only.",
        2,
        4,
        vec![
            Variant::new("Reverse tile", "The whole tile in reverse video.", plain(theme::Mark::Reverse)).bare(),
            Variant::new("Reverse title", "Only the tile's first line in reverse video, like a selected row.", plain(theme::Mark::ReverseTitle))
                .bare(),
            Variant::new("# frame", "The lines around the tile redrawn with #.", plain(theme::Mark::HashFrame)).bare(),
            Variant::new("Colon fill", "The tile's empty cells filled with :.", plain(theme::Mark::ColonFill)).bare(),
            Variant::new(
                "Dotted grid",
                "A lighter grid of : and . instead of | - +.",
                plain_with(&|t| t.style.grid = theme::Grid::Dotted),
            )
            .bare(),
            Variant::new(
                "Rounded corners",
                "The grid's corners rounded with . and ' as ASCII art does.",
                plain_with(&|t| t.style.grid = theme::Grid::Rounded),
            )
            .bare(),
            Variant::new(
                "Type hatching",
                "Each tile sparsely filled with its type's character: % video, * images, ; code, = documents.",
                plain_with(&|t| t.style.surface = Surface::Pattern),
            )
            .bare(),
            Variant::new(
                "Ruled folder titles",
                "Each folder's title followed by a rule, so folders show without colour.",
                plain_with(&|t| t.style.header = Header::Rule),
            )
            .bare(),
        ],
    ));

    // Round 4.
    // Everything picked so far, on every tab.
    let picked = |name: &str, notes: &str, tab: Tab| {
        let mut v = Variant::new(name, notes, Theme::picks()).tab(tab);
        v.opts.map.zoom_anim = false;
        if tab == Tab::Dupes {
            v.opts.demo.rate = 0.0;
        }
        v
    };
    out.extend(study(
        "picks",
        "Your picks so far",
        "Sonokai interface with a yellow accent, Current tiles, Spotlight, name and size, pills, classic bars, size on Duplicates only, the Duplicates list, no zoom animation.",
        2,
        4,
        vec![
            picked("Tree", "The map; arrows move the Spotlight, ↵ zooms without animation.", Tab::Tree),
            picked("ncdu", "Classic [#####     ] bars.", Tab::Ncdu),
            picked("Duplicates", "The list, with the size in its tab.", Tab::Dupes),
        ],
    ));

    // Finer borders, a quarter cell thick, on flat tiles with full-width bars.
    let edged = |b: Border| {
        let mut t = Theme::picks();
        t.style.surface = Surface::Flat;
        t.style.gutter = false;
        t.style.border = b;
        t
    };
    let edge = |name: &str, notes: &str, b: Border| Variant::new(name, notes, edged(b)).bare().no_select();
    out.extend(study(
        "edges",
        "Finer borders, from quadrants",
        "Folder titles F with edges a quarter cell thick, drawn with quadrant blocks. The tiles are your picked colours. Map only.",
        2,
        4,
        vec![
            edge("Thin gap", "Half a column and half a row of gap, the folder showing through.", Border::ThinGap),
            edge("Rounded thin gap", "The thin gap, each tile's corners rounded off by a quarter cell.", Border::RoundGap),
            edge("Grout", "The thin gap filled with Sonokai's darkest grey.", Border::Grout),
            edge("Seam", "A quarter-cell line in a darker shade of the tile, right and bottom.", Border::Seam),
            edge("Fine rim", "A quarter-cell darker rim all round each tile.", Border::FineRim),
            edge("Fine bevel", "Quarter-cell edges: lighter top and left, darker right and bottom.", Border::FineBevel),
            edge("Lit edge", "A quarter-cell lighter edge along the top and left only.", Border::Highlight),
            edge("Fine shadow", "A quarter-cell hard shadow down and to the right.", Border::FineShadow),
        ],
    ));

    // No colour: greys for a dark look.
    let grey = |surface: Surface, gutter: bool, border: Border| {
        let mut t = Theme::greys();
        t.style.surface = surface;
        t.style.gutter = gutter;
        t.style.border = border;
        t.style.dither = 0.14;
        t
    };
    out.extend(study(
        "greys",
        "No colour: greys",
        "Tiles in greys with a trace of Sonokai's blue, each file type its own lightness; the interface in Sonokai.",
        2,
        4,
        vec![
            Variant::new(
                "Grey blocks",
                "Flat grey tiles with gaps, light names.",
                grey(Surface::Flat, true, Border::None),
            )
            .no_select(),
            Variant::new(
                "Grey blocks, thin gaps",
                "The same with quarter-cell gaps from quadrant blocks.",
                grey(Surface::Flat, false, Border::ThinGap),
            )
            .no_select(),
            Variant::new(
                "Grey blocks, dithered",
                "Each block shaded from lit to dark with ░▒▓, the steps kept small.",
                grey(Surface::Dither, true, Border::None),
            )
            .no_select(),
            Variant::new(
                "Grey blocks, textured",
                "Each block covered in a light ░ texture.",
                grey(Surface::Texture, true, Border::None),
            )
            .no_select(),
        ],
    ));

    // SpaceSniffer's colours, darkened, with the sweep.
    let sniff = |classes: bool, sweep: Option<Sweep>| {
        let mut t = Theme::spacesniffer_dark(classes);
        t.style.gutter = true;
        if let Some(sw) = sweep {
            t.style.surface = Surface::Gradient;
            t.style.sweep = sw;
        }
        t
    };
    let sw = Sweep {
        hue: 25.0,
        dark: 0.16,
        chroma: 1.1,
        fade: 0.0,
    };
    let picks_sweep = {
        let mut t = Theme::picks();
        t.style.surface = Surface::Gradient;
        t.style.gutter = true;
        t.style.sweep = Sweep { hue: 30.0, ..sw };
        t
    };
    out.extend(study(
        "spacesniffer",
        "SpaceSniffer's colours, dark",
        "SpaceSniffer colours by kind: tan folders, light blue files, darker at each level; or by file class. Here darkened for a dark terminal. Map only.",
        2,
        4,
        vec![
            Variant::new("Flat colours", "Tan folders, blue files, darker with depth; no sweep.", sniff(false, None)).bare().no_select(),
            Variant::new("Flat colours, sweep", "The same with a sweep across each tile.", sniff(false, Some(sw))).bare().no_select(),
            Variant::new(
                "File classes, sweep",
                "Its File Classes style, darkened: archives orange, documents green, programs blue.",
                sniff(true, Some(sw)),
            )
            .bare()
            .no_select(),
            Variant::new("Your colours, sweep", "Your picked tile colours with the same sweep.", picks_sweep).bare().no_select(),
        ],
    ));

    // Text characters only: a little Unicode, or none at all.
    let text_map = |glyphs: theme::Glyphs, ink: theme::Ink| {
        let mut t = Theme::picks();
        t.style.surface = Surface::Flat;
        t.style.gutter = false;
        t.style.glyphs = glyphs;
        t.style.ink = ink;
        t.style.rest_glyph = if glyphs == theme::Glyphs::Ascii { "." } else { "·" };
        t
    };
    let text_variant = |name: &str, notes: &str, g: theme::Glyphs, i: theme::Ink| {
        Variant::new(name, notes, text_map(g, i)).bare().no_select()
    };
    out.extend(study(
        "ascii",
        "ASCII trees",
        "Whole cells, no block characters; tile edges as one grid of lines. Map only.",
        2,
        4,
        vec![
            text_variant(
                "ASCII and a little Unicode",
                "Coloured tiles; edges drawn with box lines │ ─ ┼ ┴ ┘; … and · kept.",
                theme::Glyphs::Lines,
                theme::Ink::Fill,
            ),
            text_variant(
                "ASCII only",
                "Coloured tiles; edges | - +, cut names end in ~, small items as dots. Every character is ASCII.",
                theme::Glyphs::Ascii,
                theme::Ink::Fill,
            ),
            text_variant(
                "ASCII only, coloured text",
                "No fills: the grid in grey, names in their tile's colour on the terminal's background.",
                theme::Glyphs::Ascii,
                theme::Ink::Text,
            ),
            text_variant(
                "ASCII only, no colour",
                "No fills and no colour: plain text, as a terminal from 1980 would show it.",
                theme::Glyphs::Ascii,
                theme::Ink::Plain,
            ),
        ],
    ));

    // Black and white, from the terminal's palette.
    let mono = |surface: Surface, gutter: bool| {
        let mut t = Theme::ansi_mono(surface);
        t.style.gutter = gutter;
        t
    };
    out.extend(study(
        "mono",
        "Black and white, 16-colour",
        "Only black, white, grey and your terminal's background, sent as palette colours. Caches and system files are grey.",
        2,
        4,
        vec![
            Variant::new("Blocks", "White tiles, black names, gaps of terminal background.", mono(Surface::Flat, true)),
            Variant::new("Shade dither", "░▒▓█ in white over black.", mono(Surface::Dither, true)),
            Variant::new("Hatching", "Each type's hatch in black over white: the type shows without colour.", mono(Surface::Pattern, true)),
            Variant::new("Line boxes", "White rounded boxes on black.", mono(Surface::Neon, false)),
        ],
    ));

    // Gel, squared off.
    let gel = |round: bool, gutter: bool, border: Border| {
        let mut t = Theme::terminal();
        t.style.surface = Surface::Glass;
        t.style.round = round;
        t.style.gutter = gutter;
        t.style.border = border;
        t
    };
    out.extend(study(
        "gel",
        "Gel, squared off",
        "Gel F from the tree pages, without the cut corners, and without gaps. Map only.",
        2,
        4,
        vec![
            Variant::new(
                "As before",
                "Rounded corners and gaps, for comparison.",
                gel(true, true, Border::None),
            )
            .bare(),
            Variant::new(
                "Square corners",
                "No cut corners; gaps kept.",
                gel(false, true, Border::None),
            )
            .bare(),
            Variant::new(
                "No gaps, darker rim",
                "Tiles touch; a slightly darker rim all round marks each one.",
                gel(false, false, Border::Rim),
            )
            .bare(),
            Variant::new(
                "No gaps, shaded edge",
                "Tiles touch; darker right and bottom edges only.",
                gel(false, false, Border::Shade),
            )
            .bare(),
        ],
    ));

    // Calmer sweeps in your terminal's colours.
    let sweep = |classes: [crate::color::Lch; 11], sw: Sweep| {
        let mut t = Theme::terminal();
        t.classes = classes;
        t.style.surface = Surface::Gradient;
        t.style.gutter = true;
        t.style.sweep = sw;
        t
    };
    let calm = theme::terminal_classes(0.8).map(|c| c.with_c(c.c * 0.75));
    let cool = {
        use sonokai::*;
        let c = |x: crate::color::Rgb| crate::color::Lch::from_rgb(x.mix(BG0, 0.2));
        [
            c(BLUE),
            c(PURPLE),
            c(PURPLE.mix(BLUE, 0.5)),
            c(GREEN.mix(BLUE, 0.3)),
            c(GREEN),
            c(BLUE.mix(GREEN, 0.4)),
            c(PURPLE.mix(GREY, 0.3)),
            c(GREEN.mix(GREY, 0.3)),
            c(GREY),
            c(GREY_DIM),
            c(GREY.mix(BG4, 0.5)),
        ]
    };
    out.extend(study(
        "sweep",
        "Calmer sweeps",
        "Sweep G, toned down, in your terminal's colours. Map only.",
        2,
        4,
        vec![
            Variant::new(
                "Calm",
                "Sonokai softened; a gentle turn of hue and a little darkening.",
                sweep(
                    calm,
                    Sweep {
                        hue: 22.0,
                        dark: 0.11,
                        chroma: 0.95,
                        fade: 0.0,
                    },
                ),
            )
            .bare(),
            Variant::new(
                "Cool",
                "Only Sonokai's blue, green and purple, and greys.",
                sweep(
                    cool,
                    Sweep {
                        hue: 25.0,
                        dark: 0.12,
                        chroma: 0.95,
                        fade: 0.0,
                    },
                ),
            )
            .bare(),
            Variant::new(
                "Fade",
                "Each tile fades a little into the terminal's background towards its corner.",
                sweep(
                    calm,
                    Sweep {
                        hue: 12.0,
                        dark: 0.04,
                        chroma: 1.0,
                        fade: 0.35,
                    },
                ),
            )
            .bare(),
            Variant::new(
                "Same hue",
                "No turn of hue: each tile only darkens across.",
                sweep(
                    calm,
                    Sweep {
                        hue: 0.0,
                        dark: 0.14,
                        chroma: 1.0,
                        fade: 0.0,
                    },
                ),
            )
            .bare(),
        ],
    ));

    // Just for fun: blocks that stay put and subdivide as the scan finds more.
    let grow = |stable: bool| {
        let mut t = Theme::terminal();
        t.style.stable = stable;
        t.style.gutter = true;
        t
    };
    let grow_variant = |name: &str, notes: &str, stable: bool| {
        let mut v = Variant::new(name, notes, grow(stable)).bare().no_select();
        v.opts.demo.rate = 2_500.0;
        // Short morphs finish between relayouts, so labels stay readable while it grows.
        v.opts.motion = crate::anim::Motion::Millis(90);
        v.looped = Some((16.0, vec![(15.9, KeyCode::Char('r'))]));
        v
    };
    out.extend(study(
        "grow",
        "Grow in place (for fun)",
        "A slow scan, replayed every 16 seconds. Left: blocks keep the order the scan found them and grow where they are. Right: today's re-sorting by size.",
        2,
        2,
        vec![
            grow_variant("Grow in place", "Blocks never swap places; new ones split off the end and everything grows.", true),
            grow_variant("Re-sort by size", "Today: the layout is redone by size, so blocks jump as they grow.", false),
        ],
    ));

    // Variations on ncdu's classic bars.
    let classic = |b: Bars| {
        let mut t = Theme::terminal_chrome();
        t.style.bars = b;
        t
    };
    let classic_variant =
        |name: &str, notes: &str, b: Bars| Variant::new(name, notes, classic(b)).tab(Tab::Ncdu).bare();
    out.extend(study(
        "classic",
        "Classic bars, with niceties",
        "Variations on B Classic, in the interface's Sonokai colours.",
        3,
        9,
        vec![
            classic_variant(
                "Classic",
                "[#####     ] as ncdu draws them, for comparison.",
                Bars::Hash,
            ),
            classic_variant("Coloured", "The hashes in the file type's colour.", Bars::HashColour),
            classic_variant(
                "Half steps",
                "A : at the tip for half a step: twice the resolution.",
                Bars::HashFine,
            ),
            classic_variant(
                "Dotted track",
                "The empty part dotted, so the bar's length is always visible.",
                Bars::HashDots,
            ),
            classic_variant("Arrow", "[====>     ] with a bright tip.", Bars::HashArrow),
            classic_variant(
                "htop",
                "Coloured bars with the percentage inside at the right.",
                Bars::HashHtop,
            ),
            classic_variant(
                "Thin edges",
                "▕#####     ▏ thin edges instead of brackets.",
                Bars::HashThin,
            ),
        ],
    ));

    // Where the Duplicates size goes, so it does not push the tabs.
    let sizes = |b: Badges| {
        let mut t = Theme::terminal_chrome();
        t.style.badges = b;
        t
    };
    let size_variants = |tab: Tab| {
        let v = |name: &str, notes: &str, b: Badges| {
            let mut v = Variant::new(name, notes, sizes(b)).tab(tab);
            v.opts.demo.rate = 0.0;
            v
        };
        vec![
            v(
                "In the tab",
                "Today: the size inside the tab, which grows and pushes the others.",
                Badges::InTab,
            ),
            v(
                "Below the tab",
                "A row under the tabs, the size under its tab.",
                Badges::Below,
            ),
            v(
                "Right of the bar",
                "The size at the right end of the tab bar.",
                Badges::BarRight,
            ),
            v(
                "Status bar",
                "The size in the status bar at the bottom.",
                Badges::Status,
            ),
            v(
                "Fixed tabs",
                "Duplicates keeps a fixed width with room for its size, so nothing moves.",
                Badges::Fixed,
            ),
            v(
                "Dot",
                "A dot on the tab when there is something; the size only on the tab itself.",
                Badges::Dot,
            ),
        ]
    };
    out.extend(study(
        "sizes-dupes",
        "Tab sizes: Duplicates",
        "A Current in your terminal's colours, pills as before; only where the size shows changes.",
        2,
        6,
        size_variants(Tab::Dupes),
    ));

    // Different ways to present the Duplicates tab.
    let dupes = |view: DupesView| {
        let mut t = Theme::terminal_chrome();
        t.style.dupes = view;
        t
    };
    let dupes_variant = |name: &str, notes: &str, view: DupesView| {
        let mut v = Variant::new(name, notes, dupes(view)).tab(Tab::Dupes);
        v.opts.demo.rate = 0.0;
        v.keys = vec![(0.15, KeyCode::Down)];
        v
    };
    out.extend(study(
        "dupes",
        "Duplicates, presented differently",
        "Five ways to show the same groups. Hashing takes about 7 seconds; groups appear as it confirms them.",
        2,
        6,
        vec![
            dupes_variant(
                "List",
                "Today: a row per group, opening to its copies.",
                DupesView::List,
            ),
            dupes_variant(
                "Groups and detail",
                "Groups on the left; the chosen group's copies in full on the right.",
                DupesView::Detail,
            ),
            dupes_variant(
                "Cards",
                "A card per group: what it frees, how many copies, where they are.",
                DupesView::Cards,
            ),
            dupes_variant(
                "Waste map",
                "A treemap of the space each group wastes; the chosen one lit.",
                DupesView::Map,
            ),
            dupes_variant(
                "Folder pairs",
                "Which folders hold copies of which, by space wasted.",
                DupesView::Pairs,
            ),
        ],
    ));

    // More palettes.
    let palettes: Vec<Variant> = theme::palette_set()
        .into_iter()
        .map(|(name, notes, classes)| {
            let mut t = Theme::terminal_chrome();
            t.classes = classes;
            t.style = neutral_style();
            t.style.gutter = true;
            Variant::new(name, notes, t).bare().no_select()
        })
        .collect();
    out.extend(study(
        "palettes-more",
        "More tile colours",
        "Twelve more palettes, flat tiles with gaps, nothing selected. Map only.",
        3,
        6,
        palettes,
    ));

    // Only the terminal's 16 colours, sent as palette numbers.
    let ansi = |surface: Surface, gutter: bool| {
        let mut t = Theme::ansi(surface);
        t.style.gutter = gutter;
        t
    };
    out.extend(study(
        "ansi",
        "16 colours only",
        "Only the terminal's own palette: its six accents, black, grey, white and its background. Your theme draws them.",
        2,
        4,
        vec![
            Variant::new(
                "Blocks",
                "Flat tiles in the six accents with black names, gaps of terminal background, grey folder tabs.",
                ansi(Surface::Flat, true),
            ),
            Variant::new(
                "Shade dither",
                "░▒▓█ in the accent colour over black: shading made from characters, not colours.",
                ansi(Surface::Dither, true),
            ),
            Variant::new(
                "Black hatching",
                "Each type's own hatch drawn in black over its colour: ╱ video, ┼ code, ═ documents.",
                ansi(Surface::Pattern, true),
            ),
            Variant::new(
                "Line boxes",
                "Rounded boxes drawn in the accent colours on black.",
                ansi(Surface::Neon, false),
            ),
        ],
    ));

    // New ways to draw the tree, each in the terminal's colours.
    let tree = |surface: Surface, gutter: bool| {
        let mut t = Theme::terminal();
        t.style.surface = surface;
        t.style.gutter = gutter;
        t
    };
    out.extend(study(
        "tree",
        "Ways to draw the tree",
        "Twelve different ways to draw the map, all in your terminal's colours. Map only; ↵ to see one full screen.",
        2,
        4,
        vec![
            Variant::new(
                "Dither",
                "Shade characters ░▒▓█ dither each tile from lit to dark, like ANSI art.",
                tree(Surface::Dither, true),
            )
            .bare(),
            Variant::new(
                "Stipple",
                "Braille dots on a dark ground, dense where the light falls.",
                tree(Surface::Braille, true),
            )
            .bare(),
            Variant::new(
                "Hatching",
                "A hatch per file type: ╱ video, ┼ code, ═ documents, ≈ audio…",
                tree(Surface::Pattern, true),
            )
            .bare(),
            Variant::new(
                "Typeset",
                "Each tile written over with its own name, faintly, again and again.",
                tree(Surface::Typeset, true),
            )
            .bare(),
            Variant::new(
                "CRT",
                "Scanlines: every other half-row dark, tiles softly glowing.",
                tree(Surface::Scanline, false),
            )
            .bare(),
            Variant::new(
                "Gel",
                "Glossy buttons: a bright top, a darker body, rounded corners.",
                {
                    let mut t = tree(Surface::Glass, true);
                    t.style.round = true;
                    t
                },
            )
            .bare(),
            Variant::new(
                "Sweep",
                "Each tile sweeps diagonally into the next hue and darkens.",
                tree(Surface::Gradient, true),
            )
            .bare(),
            Variant::new(
                "Watercolour",
                "Mottled paint with ragged edges.",
                tree(Surface::Watercolour, false),
            )
            .bare(),
            Variant::new(
                "Trays",
                "Every folder level padded and a step lighter, like nested trays.",
                tree(Surface::Terraces, false),
            )
            .bare(),
            Variant::new(
                "Thermal",
                "Colour by size, not type: the biggest things burn yellow.",
                tree(Surface::Thermal, true),
            )
            .bare(),
            Variant::new(
                "Cushion",
                "Strong pillows lit from the top left, as SpaceSniffer draws.",
                tree(Surface::Cushion, false),
            )
            .bare(),
            Variant::new(
                "Neon",
                "Dark tiles lit from their edges inside glowing rounded boxes.",
                tree(Surface::Neon, false),
            )
            .bare(),
        ],
    ));

    // New ncdu bars, each in the terminal's colours.
    let bar = |b: Bars| {
        let mut t = Theme::terminal();
        t.style.bars = b;
        t
    };
    let bar_variant = |name: &str, notes: &str, b: Bars| Variant::new(name, notes, bar(b)).tab(Tab::Ncdu).bare();
    out.extend(study(
        "bars",
        "ncdu bars",
        "Twelve ways to draw the size bars in the ncdu list, in your terminal's colours.",
        2,
        6,
        vec![
            bar_variant(
                "Smooth",
                "Eighth blocks in the file type's colour (today's look).",
                Bars::Eighths,
            ),
            bar_variant("Classic", "[#####     ] as ncdu draws them.", Bars::Hash),
            bar_variant(
                "Grey and dot",
                "Grey bars; a coloured dot before each name.",
                Bars::Mono,
            ),
            bar_variant("Shaded", "Whole blocks with a ░▒▓ tip.", Bars::Shade),
            bar_variant("Braille", "Braille dots on a dotted baseline.", Bars::Braille),
            bar_variant("Line", "A heavy line on a thin track ━━━╸───.", Bars::Line),
            bar_variant("Dots", "A row of eight dots, filled and empty.", Bars::Dots),
            bar_variant("Heat", "Green to red along the bar: big items reach red.", Bars::Heat),
            bar_variant(
                "Whole row",
                "The row's own background is the bar, behind the text.",
                Bars::Row,
            ),
            bar_variant(
                "By type",
                "Split into what fills each folder: video, code, images…",
                Bars::Stack,
            ),
            bar_variant("Labelled", "The percentage written inside the bar.", Bars::Label),
            bar_variant("Underline", "A thin bar along the baseline.", Bars::Thin),
        ],
    ));

    // The complete looks again, recoloured with the terminal's palette.
    let mut recoloured: Vec<Variant> = vec![Variant::new("Terminal", look_notes(Look::Terminal), Theme::terminal())];
    recoloured.extend(Look::ALL.iter().filter(|&&l| l != Look::Daylight).map(|&l| {
        Variant::new(
            &title_case(l.name()),
            "The same look as on the looks pages, its interface in your terminal's colours.",
            Theme::look(l).in_terminal_colours(),
        )
    }));
    out.extend(study(
        "looks-terminal",
        "Complete looks in your colours",
        "The looks from the looks pages with the interface in Sonokai; each keeps its own tile colours.",
        2,
        4,
        recoloured,
    ));
    out.extend(study(
        "looks",
        "Complete looks: Tree",
        "Eight whole looks on the Tree tab. ↵ opens one full screen to try it; q comes back.",
        2,
        4,
        looks(Tab::Tree),
    ));
    out.extend(study(
        "looks-ncdu",
        "Complete looks: ncdu",
        "The same eight looks on the ncdu tab.",
        2,
        4,
        looks(Tab::Ncdu),
    ));
    out.extend(study(
        "looks-dupes",
        "Complete looks: Duplicates",
        "The same eight looks on the Duplicates tab.",
        2,
        4,
        looks(Tab::Dupes),
    ));

    let surface = |s: Surface, gutter: bool| {
        with(|t| {
            t.style.surface = s;
            t.style.gutter = gutter;
        })
    };
    out.extend(study(
        "surface",
        "Tile surfaces",
        "How a tile is shaded, on one charcoal theme with even colours. Map only.",
        3,
        6,
        vec![
            Variant::new(
                "Flat",
                "One colour per tile; neighbours of one colour merge.",
                surface(Surface::Flat, false),
            )
            .bare(),
            Variant::new(
                "Flat with gaps",
                "One colour, and a gap to the right and below each tile.",
                surface(Surface::Flat, true),
            )
            .bare(),
            Variant::new(
                "Bevel",
                "Light top-left edge, dark bottom-right edge (today's look).",
                surface(Surface::Bevel, false),
            )
            .bare(),
            Variant::new(
                "Cushion",
                "Strong pillows lit from the top left, as SpaceSniffer draws.",
                surface(Surface::Cushion, false),
            )
            .bare(),
            Variant::new(
                "Drop shadow",
                "Flat blocks casting a hard shadow down and to the right.",
                surface(Surface::Shadow, false),
            )
            .bare(),
            Variant::new(
                "Neon",
                "Dark tiles lit from the edges inside bright rounded boxes.",
                surface(Surface::Neon, false),
            )
            .bare(),
        ],
    ));

    let header = |h: Header| {
        with(|t| {
            t.style.header = h;
            t.style.gutter = true;
        })
    };
    out.extend(study(
        "headers",
        "Folder titles",
        "How an open folder shows its name, with gaps between tiles. Map only.",
        3,
        6,
        vec![
            Variant::new(
                "Bar",
                "A band across the folder's full width (today's look).",
                header(Header::Bar),
            )
            .bare(),
            Variant::new(
                "Tab",
                "A band only as wide as the name, like a folder tab.",
                header(Header::Tab),
            )
            .bare(),
            Variant::new(
                "Slash",
                "/ name / on the folder's own colour, no band.",
                header(Header::Slash),
            )
            .bare(),
            Variant::new("Rule", "The name, a thin line, then the size.", header(Header::Rule)).bare(),
            Variant::new(
                "Frame",
                "A rounded box around each open folder, the name in its top line.",
                header(Header::Frame),
            )
            .bare(),
            Variant::new(
                "Bar, no gaps",
                "Today's bar, with tiles touching as they do now.",
                with(|t| t.style.header = Header::Bar),
            )
            .bare(),
        ],
    ));

    let label = |l: Label| {
        with(|t| {
            t.style.label = l;
            t.style.gutter = true;
        })
    };
    out.extend(study(
        "labels",
        "Tile labels",
        "How files and closed folders are labelled. Map only.",
        2,
        4,
        vec![
            Variant::new(
                "Name and size",
                "Name on the first line, size below (today's look).",
                label(Label::TwoLine),
            )
            .bare(),
            Variant::new(
                "Name only",
                "Less text; sizes in the status bar and info panel.",
                label(Label::NameOnly),
            )
            .bare(),
            Variant::new(
                "Chips",
                "Name and size on a darker chip, readable on any colour.",
                label(Label::Chip),
            )
            .bare(),
            Variant::new(
                "Centred",
                "Name and size in the middle of the tile.",
                label(Label::Center),
            )
            .bare(),
        ],
    ));

    let select = |s: Select| {
        with(|t| {
            t.style.select = s;
            t.style.gutter = true;
        })
    };
    out.extend(study(
        "selection",
        "Selection",
        "How the selected tile stands out. Map only; one folder is selected.",
        3,
        6,
        vec![
            Variant::new(
                "Outline",
                "A rounded line inside the tile and a soft shadow (today's look).",
                select(Select::Outline),
            )
            .bare(),
            Variant::new("Brackets", "Heavy corner marks only.", select(Select::Brackets)).bare(),
            Variant::new("Spotlight", "Everything else darkens.", select(Select::Spotlight)).bare(),
            Variant::new(
                "Accent fill",
                "The tile takes the accent colour.",
                select(Select::Invert),
            )
            .bare(),
            Variant::new(
                "Thick frame",
                "A heavy block frame in the accent colour.",
                select(Select::Thick),
            )
            .bare(),
        ],
    ));

    let palette = |classes: [crate::color::Lch; 11]| {
        with(|t| {
            t.classes = classes;
            t.style.gutter = true;
        })
    };
    let dusk = Theme::look(Look::Dusk).classes;
    out.extend(study(
        "palettes",
        "Tile colours",
        "Colours of the file types, on one charcoal theme with gaps. Map only.",
        3,
        6,
        vec![
            Variant::new(
                "Even pastel",
                "Every type at one lightness, spread in hue (today's look).",
                palette(theme::even(0.70, 0.105)),
            )
            .bare(),
            Variant::new(
                "Vivid",
                "The same hues, darker and more saturated.",
                palette(theme::even(0.64, 0.16)),
            )
            .bare(),
            Variant::new("Soft", "Light, low saturation.", palette(theme::even(0.80, 0.07))).bare(),
            Variant::new(
                "Materials",
                "Muted copper, steel, teal, sand, olive and aluminium.",
                palette(theme::materials()),
            )
            .bare(),
            Variant::new(
                "Sunset",
                "Warm coral, rose, amber and violet, with cool accents.",
                palette(dusk),
            )
            .bare(),
            Variant::new(
                "One hue",
                "Blue-grey only; types differ a little in lightness.",
                palette(theme::quiet(true)),
            )
            .bare(),
        ],
    ));

    let ground = |look: Look| {
        let mut t = Theme::look(look);
        t.style = neutral_style();
        t.style.gutter = true;
        t.classes = if t.is_dark() {
            theme::even(0.70, 0.11)
        } else {
            theme::even(0.82, 0.085)
        };
        t
    };
    out.extend(study(
        "grounds",
        "Backgrounds",
        "The colour of the interface around the tiles; tiles stay the same.",
        3,
        6,
        vec![
            Variant::new("Slate", "Dark blue-grey (today's look).", ground(Look::Current)),
            Variant::new("Mid grey", "Neutral #303236.", ground(Look::Workshop)),
            Variant::new("Charcoal", "Near black, neutral.", ground(Look::Mosaic)),
            Variant::new("Black", "True black.", ground(Look::Neon)),
            Variant::new("Plum", "Deep warm purple.", ground(Look::Dusk)),
            Variant::new("Light", "Cool white.", ground(Look::Daylight)),
        ],
    ));

    let chrome = |tabs: Tabs, hints: Hints| {
        with(|t| {
            t.style.tabs = tabs;
            t.style.hints = hints;
            t.style.gutter = true;
        })
    };
    out.extend(study(
        "chrome",
        "Tab bar and key hints",
        "The top and bottom rows. The map is the same in each.",
        1,
        4,
        vec![
            Variant::new(
                "Pills",
                "Filled tabs, faint hints (today's look).",
                chrome(Tabs::Filled, Hints::Plain),
            ),
            Variant::new(
                "Slashes",
                "/ 1 Tree / titles; keys on chips.",
                chrome(Tabs::Slash, Hints::Chips),
            ),
            Variant::new(
                "Key caps",
                "Each tab's digit on a key cap; keys on chips.",
                chrome(Tabs::Keycaps, Hints::Chips),
            ),
            Variant::new(
                "Underline",
                "Plain names, the active one underlined.",
                chrome(Tabs::Underline, Hints::Plain),
            ),
        ],
    ));

    let motion = |name: &str, notes: &str, m: Motion| {
        let mut v = Variant::new(name, notes, with(|t| t.style.gutter = true)).bare();
        v.opts.motion = m;
        v.opts.demo.rate = 0.0;
        v.keys = vec![(0.1, KeyCode::Down)];
        v.looped = Some((3.0, vec![(0.6, KeyCode::Enter), (1.9, KeyCode::Backspace)]));
        v
    };
    out.extend(study(
        "motion",
        "Zoom speed",
        "Each map zooms into the selected folder and back out every 3 seconds.",
        3,
        6,
        vec![
            motion("0.15 s", "Snappy.", Motion::Millis(150)),
            motion("0.26 s", "Today's speed.", Motion::Full),
            motion("0.45 s", "Relaxed.", Motion::Millis(450)),
            motion("0.7 s", "Slow and showy.", Motion::Millis(700)),
            motion("Reduced", "A short cross-fade.", Motion::Reduced),
            motion("None", "Jumps straight to the new view.", Motion::None),
        ],
    ));
    // Pages added or changed since you last looked come first.
    out.sort_by_key(|p| !p.new);
    out
}

/// A variant's app and its progress through its keys.
struct Live {
    app: App,
    /// Page time when this app started; its scan and keys run from here.
    start: f64,
    next: usize,
    loop_next: usize,
    loop_cycle: u32,
}

impl Live {
    fn new(v: &Variant, start: f64) -> Live {
        Live {
            app: App::new(v.opts.clone()),
            start,
            next: 0,
            loop_next: 0,
            loop_cycle: 0,
        }
    }
}

/// The studies browser.
pub struct Studies {
    pages: Vec<Page>,
    at: Option<usize>,
    cursor: usize,
    focus: usize,
    full: bool,
    live: Vec<Live>,
    now: f64,
    offset: f64,
    frozen: Option<f64>,
    boxes: Vec<Rect>,
    index_top: (u16, usize),
    quit: bool,
    dirty: bool,
    frames: u64,
    last_click: Option<(f64, u16, u16)>,
    th: Theme,
}

impl Studies {
    /// Opens the index, or `start`: a page id, optionally with `:LETTER`.
    pub fn new(start: Option<&str>) -> Result<Studies, String> {
        let mut s = Studies {
            pages: catalogue(),
            at: None,
            cursor: 0,
            focus: 0,
            full: false,
            live: Vec::new(),
            now: 0.0,
            offset: 0.0,
            frozen: None,
            boxes: Vec::new(),
            index_top: (0, 0),
            quit: false,
            dirty: true,
            frames: 0,
            last_click: None,
            th: Theme::look(Look::Workshop),
        };
        if let Some(start) = start.filter(|s| !s.is_empty()) {
            let (id, letter) = match start.split_once(':') {
                Some((id, l)) => (id, Some(l)),
                None => (start, None),
            };
            let page = s.pages.iter().position(|p| p.id == id).ok_or_else(|| {
                let ids: Vec<&str> = s.pages.iter().map(|p| p.id.as_str()).collect();
                format!("no study page {id}; pages are: {}", ids.join(", "))
            })?;
            s.cursor = page;
            s.open(page);
            if let Some(l) = letter {
                let p = &s.pages[page];
                let i = l
                    .bytes()
                    .next()
                    .map(|b| b.to_ascii_uppercase())
                    .and_then(|b| LETTERS.iter().position(|&x| x == b))
                    .and_then(|i| i.checked_sub(p.first))
                    .filter(|&i| i < p.variants.len())
                    .ok_or_else(|| format!("page {id} has no variant {l}"))?;
                s.focus = i;
                s.full = true;
            }
        }
        Ok(s)
    }

    pub fn ids(&self) -> Vec<String> {
        self.pages.iter().map(|p| p.id.clone()).collect()
    }

    fn local(&self) -> f64 {
        self.frozen.unwrap_or(self.now - self.offset)
    }

    fn open(&mut self, page: usize) {
        tracing::info!(page = %self.pages[page].id, "study page opened");
        self.at = Some(page);
        self.live = self.pages[page].variants.iter().map(|v| Live::new(v, 0.0)).collect();
        self.offset = self.now;
        self.frozen = None;
        self.focus = self.focus.min(self.live.len().saturating_sub(1));
        self.full = false;
        self.dirty = true;
    }

    /// Starts one variant again from the beginning: a fresh scan and its keys.
    fn restart(&mut self, i: usize) {
        let Some(at) = self.at else {
            return;
        };
        let Some(v) = self.pages[at].variants.get(i) else {
            return;
        };
        tracing::info!(page = %self.pages[at].id, variant = i, "study variant restarted");
        let mut fresh = Live::new(v, self.local());
        if self.full {
            fresh.app.say("scan restarted · r again to replay · q back to the page");
        }
        self.live[i] = fresh;
        self.dirty = true;
    }

    fn turn(&mut self, by: isize) {
        let n = self.pages.len() as isize;
        let at = self.at.map_or(0, |a| a as isize);
        let next = (at + by).rem_euclid(n) as usize;
        self.cursor = next;
        self.focus = 0;
        self.open(next);
    }

    fn move_focus(&mut self, dx: isize, dy: isize) {
        let Some(page) = self.at.map(|a| &self.pages[a]) else {
            return;
        };
        let n = page.variants.len() as isize;
        let cols = page.columns as isize;
        let i = self.focus as isize + dx + dy * cols;
        if (0..n).contains(&i) {
            self.focus = i as usize;
        }
    }

    fn page_key(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc | KeyCode::Char('i') => {
                self.at = None;
                self.live.clear();
            }
            KeyCode::Char(']') | KeyCode::PageDown | KeyCode::Char('n') => self.turn(1),
            KeyCode::Char('[') | KeyCode::PageUp | KeyCode::Char('p') => self.turn(-1),
            KeyCode::Left | KeyCode::Char('h') => self.move_focus(-1, 0),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => self.move_focus(1, 0),
            KeyCode::BackTab => self.move_focus(-1, 0),
            KeyCode::Up | KeyCode::Char('k') => self.move_focus(0, -1),
            KeyCode::Down | KeyCode::Char('j') => self.move_focus(0, 1),
            KeyCode::Enter | KeyCode::Char('f') => self.go_full(),
            KeyCode::Char(' ') => {
                self.frozen = match self.frozen {
                    Some(t) => {
                        self.offset = self.now - t;
                        None
                    }
                    None => Some(self.now - self.offset),
                };
            }
            KeyCode::Char('r') => {
                if let Some(a) = self.at {
                    self.open(a);
                }
            }
            KeyCode::Char(c) if c.is_ascii_uppercase() => {
                if let Some(page) = self.at.map(|a| &self.pages[a])
                    && let Some(i) = LETTERS.iter().position(|&x| x == c as u8)
                    && let Some(i) = i.checked_sub(page.first).filter(|&i| i < page.variants.len())
                {
                    self.focus = i;
                }
            }
            _ => {}
        }
    }

    fn go_full(&mut self) {
        if let Some(l) = self.live.get_mut(self.focus) {
            self.full = true;
            l.app.say("studies: r replays the scan · q back to the page");
        }
    }

    fn index_key(&mut self, k: KeyEvent) {
        let n = self.pages.len();
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Down | KeyCode::Char('j') => self.cursor = (self.cursor + 1).min(n - 1),
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = n - 1,
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                self.focus = 0;
                self.open(self.cursor);
            }
            _ => {}
        }
    }

    fn mouse(&mut self, kind: MouseEventKind, col: u16, row: u16) {
        if kind != MouseEventKind::Down(MouseButton::Left) {
            return;
        }
        let double = self
            .last_click
            .is_some_and(|(t, c, r)| self.now - t < 0.4 && c == col && r == row);
        self.last_click = Some((self.now, col, row));
        if self.at.is_none() {
            let (top, first) = self.index_top;
            if row >= top {
                let i = first + (row - top) as usize;
                if i < self.pages.len() {
                    self.cursor = i;
                    if double {
                        self.focus = 0;
                        self.open(i);
                    }
                }
            }
            return;
        }
        if let Some(i) = self.boxes.iter().position(|b| b.contains((col, row).into())) {
            self.focus = i;
            if double {
                self.go_full();
            }
        }
    }

    fn draw_index(&mut self, buf: &mut Buffer, area: Rect) {
        let th = &self.th;
        ui::fill(buf, area, th.bg);
        let top = Rect::new(area.x, area.y, area.width, 1);
        ui::fill(buf, top, th.chrome);
        ui::put(
            buf,
            area.x + 1,
            area.y,
            "Studies",
            10,
            Ink::new(th.text, th.chrome).bold(),
        );
        ui::put_right(
            buf,
            area.right() - 1,
            area.y,
            "↑↓ choose   ↵ open   q quit",
            Ink::new(th.dim, th.chrome),
        );
        ui::put(
            buf,
            area.x + 2,
            area.y + 2,
            "Each page shows lettered variants side by side, each a live demo. Note the page and letter you like.",
            area.width.saturating_sub(4),
            Ink::new(th.dim, th.bg),
        );
        let list_top = area.y + 4;
        let rows = area.bottom().saturating_sub(list_top) as usize;
        let first = self.cursor.saturating_sub(rows.saturating_sub(1));
        self.index_top = (list_top, first);
        for (i, p) in self.pages.iter().enumerate().skip(first).take(rows) {
            let y = list_top + (i - first) as u16;
            let sel = i == self.cursor;
            let bg = if sel { th.chrome_hi } else { th.bg };
            ui::fill(buf, Rect::new(area.x, y, area.width, 1), bg);
            if sel {
                ui::put(buf, area.x + 1, y, "▌", 1, Ink::new(th.accent, bg));
            }
            if p.new {
                ui::put(buf, area.x + 3, y, "new", 3, Ink::new(th.good, bg).bold());
            }
            let mut x = ui::put(buf, area.x + 8, y, &format!("{:<16}", p.id), 16, Ink::new(th.faint, bg));
            x = ui::put(
                buf,
                x + 1,
                y,
                &format!("{:<30}", p.title),
                30,
                Ink::new(th.text, bg).bold(),
            );
            let a = LETTERS[p.first] as char;
            let b = LETTERS[p.first + p.variants.len() - 1] as char;
            x = ui::put(buf, x + 1, y, &format!("{a}–{b}  "), 6, Ink::new(th.accent, bg));
            let names: Vec<&str> = p.variants.iter().map(|v| v.name.as_str()).collect();
            ui::put(
                buf,
                x + 1,
                y,
                &names.join(" · "),
                area.right().saturating_sub(x + 2),
                Ink::new(th.dim, bg),
            );
        }
    }

    fn draw_page(&mut self, buf: &mut Buffer, area: Rect, at: usize) {
        let th = self.th.clone();
        let page = &self.pages[at];
        ui::fill(buf, area, th.bg);
        let top = Rect::new(area.x, area.y, area.width, 1);
        ui::fill(buf, top, th.chrome);
        let x = ui::put(buf, area.x + 1, area.y, "Studies / ", 10, Ink::new(th.dim, th.chrome));
        let x = ui::put(
            buf,
            x,
            area.y,
            &page.title,
            area.width / 2,
            Ink::new(th.text, th.chrome).bold(),
        );
        if page.new {
            ui::put(buf, x + 2, area.y, "new", 3, Ink::new(th.good, th.chrome).bold());
        }
        let paused = if self.frozen.is_some() { "PAUSED   " } else { "" };
        let right = format!(
            "{paused}[ ] page   ←→↑↓ choose   ↵ full screen   space pause   r replay   esc index   q quit   {} of {} ",
            at + 1,
            self.pages.len()
        );
        ui::put_right(buf, area.right(), area.y, &right, Ink::new(th.dim, th.chrome));
        let y1 = area.y + 1;
        let x = ui::put(buf, area.x + 1, y1, &page.id, 20, Ink::new(th.faint, th.bg));
        ui::put(
            buf,
            x + 3,
            y1,
            &page.summary,
            area.right().saturating_sub(x + 4),
            Ink::new(th.dim, th.bg),
        );

        let grid = Rect::new(area.x, area.y + 2, area.width, area.height.saturating_sub(2));
        let n = page.variants.len() as u16;
        let cols = page.columns.min(n).max(1);
        let rows = n.div_ceil(cols);
        let bw = (grid.width.saturating_sub(cols - 1)) / cols;
        let bh = (grid.height.saturating_sub(rows - 1)) / rows;
        self.boxes.clear();
        for (i, v) in page.variants.iter().enumerate() {
            let (c, r) = (i as u16 % cols, i as u16 / cols);
            let b = Rect::new(grid.x + c * (bw + 1), grid.y + r * (bh + 1), bw, bh);
            self.boxes.push(b);
            let focused = i == self.focus;
            let border = if focused { th.accent } else { th.faint };
            let letter = LETTERS[page.first + i] as char;
            let title_ink = if focused {
                Ink::new(th.accent, th.bg).bold()
            } else {
                Ink::new(th.text, th.bg).bold()
            };
            ui::panel(buf, b, &format!("{letter}  {}", v.name), border, th.bg, title_ink);
            if b.width < 8 || b.height < 6 {
                continue;
            }
            let inner = Rect::new(b.x + 1, b.y + 1, b.width - 2, b.height - 2);
            let notes = text::wrap(&v.notes, inner.width.saturating_sub(2) as usize);
            let notes: Vec<String> = notes.into_iter().take(2).collect();
            let nh = notes.len() as u16;
            for (k, line) in notes.iter().enumerate() {
                let y = inner.bottom() - nh + k as u16;
                ui::put(buf, inner.x + 1, y, line, inner.width - 2, Ink::new(th.dim, th.bg));
            }
            let app_area = Rect::new(inner.x, inner.y, inner.width, inner.height.saturating_sub(nh + 1));
            if let Some(l) = self.live.get_mut(i) {
                crate::views::render(&mut l.app, buf, app_area);
            }
        }
    }
}

fn press(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

impl Screen for Studies {
    fn tick(&mut self, now: f64) {
        self.now = now;
        let local = self.local();
        let Some(at) = self.at else {
            return;
        };
        let page = &self.pages[at];
        for (i, l) in self.live.iter_mut().enumerate() {
            let v = &page.variants[i];
            let local = local - l.start;
            while let Some(&(t, code)) = v.keys.get(l.next)
                && t <= local
            {
                l.app.handle(press(code));
                l.next += 1;
            }
            // Scripted loops stop while you are trying a variant full screen.
            if let Some((every, keys)) = &v.looped
                && !(self.full && i == self.focus)
            {
                while let Some(&(t, code)) = keys.get(l.loop_next)
                    && l.loop_cycle as f64 * every + t <= local
                {
                    l.app.handle(press(code));
                    l.loop_next += 1;
                    if l.loop_next == keys.len() {
                        l.loop_next = 0;
                        l.loop_cycle += 1;
                    }
                }
            }
            l.app.tick(local);
        }
    }

    fn handle(&mut self, ev: Event) {
        self.dirty = true;
        if let Event::Key(k) = ev {
            if k.kind == KeyEventKind::Release {
                return;
            }
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
                self.quit = true;
                return;
            }
        }
        if self.full {
            if let Event::Key(k) = ev {
                match k.code {
                    KeyCode::Char('q') => {
                        self.full = false;
                        return;
                    }
                    KeyCode::Char('r') => {
                        self.restart(self.focus);
                        return;
                    }
                    _ => {}
                }
            }
            if let Some(l) = self.live.get_mut(self.focus) {
                l.app.handle(ev);
                l.app.quit = false;
            }
            return;
        }
        match ev {
            Event::Key(k) => match self.at {
                Some(_) => self.page_key(k),
                None => self.index_key(k),
            },
            Event::Mouse(m) => self.mouse(m.kind, m.column, m.row),
            _ => {}
        }
    }

    fn draw(&mut self, buf: &mut Buffer, area: Rect) {
        self.frames += 1;
        self.dirty = false;
        match self.at {
            None => self.draw_index(buf, area),
            Some(_) if self.full => {
                if let Some(l) = self.live.get_mut(self.focus) {
                    crate::views::render(&mut l.app, buf, area);
                }
            }
            Some(at) => self.draw_page(buf, area, at),
        }
    }

    fn wants_draw(&self) -> bool {
        if self.dirty {
            return true;
        }
        if self.frozen.is_some() {
            return false;
        }
        if self.full {
            return self.live.get(self.focus).is_some_and(|l| l.app.wants_draw());
        }
        self.live.iter().any(|l| l.app.wants_draw())
    }

    fn next_wake_in(&self) -> f64 {
        if self.dirty {
            return 0.0;
        }
        if self.frozen.is_some() {
            return 0.25;
        }
        let loops = self
            .at
            .is_some_and(|a| self.pages[a].variants.iter().any(|v| v.looped.is_some()));
        let base = if loops { 0.05 } else { 0.25 };
        self.live.iter().map(|l| l.app.next_wake_in()).fold(base, f64::min)
    }

    fn should_quit(&self) -> bool {
        self.quit
    }

    fn frames(&self) -> u64 {
        self.frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_has_a_unique_id_and_fits_the_alphabet() {
        // Arrange
        let pages = catalogue();

        // Act
        let mut ids: Vec<&str> = pages.iter().map(|p| p.id.as_str()).collect();
        ids.sort_unstable();
        let before = ids.len();
        ids.dedup();

        // Assert
        assert_eq!(ids.len(), before, "duplicate page ids");
        assert!(pages.iter().all(|p| p.first + p.variants.len() <= LETTERS.len()));
    }

    #[test]
    fn a_page_and_letter_open_that_variant_full_screen() {
        // Arrange: a page whose letters start after A.
        let page = Studies::new(None)
            .expect("index")
            .pages
            .into_iter()
            .find(|p| p.first > 0)
            .expect("a second page");
        let letter = char::from(LETTERS[page.first + 1]);

        // Act
        let s = Studies::new(Some(&format!("{}:{letter}", page.id))).expect("page exists");

        // Assert: that page, full screen, on its second variant.
        assert!(s.full);
        assert_eq!(s.pages[s.at.unwrap()].id, page.id);
        assert_eq!(s.focus, 1);
        assert_eq!(s.pages[s.at.unwrap()].variants[1].name, page.variants[1].name);
    }

    #[test]
    fn r_in_full_screen_replays_that_variant_from_the_start() {
        // Arrange
        let mut s = Studies::new(Some("looks-1:B")).expect("page exists");
        let mut t = 0.0;
        while t < 6.0 {
            t += 0.05;
            s.tick(t);
        }
        assert!(!s.live[s.focus].app.scanning(), "the scan should have finished");

        // Act
        s.handle(press(KeyCode::Char('r')));
        s.tick(t + 0.05);

        // Assert: still full screen, this variant scanning again, the others untouched.
        let app = &s.live[s.focus].app;
        assert!(s.full);
        assert!(app.scanning(), "r should restart the scan");
        assert!(app.demo.tree.progress() < 0.2, "progress {}", app.demo.tree.progress());
        assert!(
            s.live
                .iter()
                .enumerate()
                .all(|(i, l)| i == s.focus || !l.app.scanning())
        );
    }
}
