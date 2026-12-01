//! Studies: pages of lettered variants drawn side by side, each one a live
//! demo app with its own look, for picking how tss should look.
//!
//! `tss --studies` opens the index; `tss --studies looks-1` opens a page and
//! `tss --studies looks-1:B` opens variant B full screen.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_demo::DemoConfig;

use crate::anim::Motion;
use crate::app::{App, Options, Tab};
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

/// Splits a study's variants over pages of `per_page`.
fn study(id: &str, title: &str, summary: &str, columns: u16, per_page: usize, variants: Vec<Variant>) -> Vec<Page> {
    let pages = variants.len().div_ceil(per_page).max(1);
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
    let picks_edge = |b: Border, spot: f64| {
        let mut t = Theme::picks();
        t.style.surface = Surface::Flat;
        t.style.border = b;
        t.style.spotlight = spot;
        t
    };
    let pe = |name: &str, notes: &str, b: Border, spot: f64| {
        let mut v = Variant::new(name, notes, picks_edge(b, spot));
        v.opts.map.zoom_anim = false;
        v
    };
    out.extend(fresh(study(
        "picks-edges",
        "Picks: quarter-cell edges, softer Spotlight",
        "The picked Tree with its edges drawn in quarter cells. Top row: the others dimmed 45% (was 62%). Bottom row: 35%.",
        3,
        6,
        vec![
            pe("Thin gap, 45%", "A quarter-cell gap between tiles, the folder showing through.", Border::ThinGap, 0.45),
            pe("Single seam, 45%", "One darker quarter-cell line per boundary, never doubled.", Border::SeamSingle, 0.45),
            pe("Fine bevel, 45%", "Quarter-cell edges: lighter top and left, darker right and bottom.", Border::FineBevel, 0.45),
            pe("Thin gap, 35%", "The same, the others dimmed less.", Border::ThinGap, 0.35),
            pe("Single seam, 35%", "The same, the others dimmed less.", Border::SeamSingle, 0.35),
            pe("Fine bevel, 35%", "The same, the others dimmed less.", Border::FineBevel, 0.35),
        ],
    )));

    // Seams that never double up.
    let seamed = |b: Border| {
        let mut t = Theme::picks();
        t.style.surface = Surface::Flat;
        t.style.border = b;
        t
    };
    let sv = |name: &str, notes: &str, b: Border| Variant::new(name, notes, seamed(b)).bare().no_select();
    out.extend(fresh(study(
        "seams",
        "Seams that don't double up",
        "Edges D Seam and three single seams: one line per boundary, and none where a tile meets a folder's title bar. Map only.",
        2,
        4,
        vec![
            sv("Seam, as before", "On every tile's right and bottom, so it doubles next to title bars.", Border::Seam),
            sv("Single seam", "One line per boundary, in a darker shade of the upper or left tile.", Border::SeamSingle),
            sv("Single seam, mixed", "One line per boundary in a darker mix of the two tiles' colours.", Border::SeamMix),
            sv("Single seam, neutral", "One line per boundary in the same dark grey everywhere.", Border::SeamNeutral),
        ],
    )));

    // SpaceSniffer's way of colouring, with colours chosen to work with it.
    use crate::color::Lch;
    let one = |c: Lch| [c; 11];
    let pastel = theme::even(0.70, 0.105);
    let sniff = |name: &str, notes: &str, folder: Lch, files: [Lch; 11]| {
        Variant::new(name, notes, Theme::sniff(folder, files))
            .bare()
            .no_select()
    };
    out.extend(fresh(study(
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
    )));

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
            Variant::new(&format!("{name}"), notes, ascii_map(g, theme::Ink::Fill, m)).bare()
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
    out.extend(fresh(study(
        "ascii-select",
        "ASCII: selection without bad CSS",
        "Page 1: ASCII and a little Unicode (A). Page 2: ASCII only (B). The folder beside the largest is selected. Map only.",
        2,
        4,
        sel_all,
    )));

    // Plain ASCII, no colour: selection marks, then other looks.
    let plain = |mark: theme::Mark| ascii_map(theme::Glyphs::Ascii, theme::Ink::Plain, mark);
    let plain_with = |f: &dyn Fn(&mut Theme)| {
        let mut t = plain(theme::Mark::ReverseTitle);
        f(&mut t);
        t
    };
    out.extend(fresh(study(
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
    )));

    // Round 4.
    // Everything picked so far, on all four tabs.
    let picked = |name: &str, notes: &str, tab: Tab| {
        let mut v = Variant::new(name, notes, Theme::picks()).tab(tab);
        v.opts.map.zoom_anim = false;
        if matches!(tab, Tab::Smart | Tab::Dupes) {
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
            picked("Smart", "No size in the Smart tab.", Tab::Smart),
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

    // Where the Smart and Duplicates sizes go, so they do not push the tabs.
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
                "A row under the tabs, each size under its own tab.",
                Badges::Below,
            ),
            v(
                "Right of the bar",
                "Both sizes at the right end of the tab bar.",
                Badges::BarRight,
            ),
            v(
                "Status bar",
                "Both sizes in the status bar at the bottom.",
                Badges::Status,
            ),
            v(
                "Fixed tabs",
                "Smart and Duplicates keep a fixed width with room for a size, so nothing moves.",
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
        "sizes-smart",
        "Tab sizes: Smart",
        "A Current in your terminal's colours, pills as before; only where the sizes show changes.",
        2,
        6,
        size_variants(Tab::Smart),
    ));
    out.extend(study(
        "sizes-dupes",
        "Tab sizes: Duplicates",
        "The same placements on the Duplicates tab.",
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
        "looks-smart",
        "Complete looks: Smart",
        "The same eight looks on the Smart tab.",
        2,
        4,
        looks(Tab::Smart),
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
            let notes = wrap(&v.notes, inner.width.saturating_sub(2) as usize);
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

/// Splits `s` into lines of at most `w` columns at spaces.
fn wrap(s: &str, w: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in s.split_whitespace() {
        if !line.is_empty() && text::width(&line) + 1 + text::width(word) > w {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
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
        // Arrange
        let start = "looks-2:F";

        // Act
        let s = Studies::new(Some(start)).expect("page exists");

        // Assert
        assert!(s.full);
        assert_eq!(s.pages[s.at.unwrap()].variants[s.focus].name, "Neon");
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
