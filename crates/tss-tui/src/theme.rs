//! Themes: a palette plus the style switches that decide how tiles, folders,
//! labels, the selection and the chrome are drawn. Named looks combine them;
//! the studies (`tss --studies`) show them side by side.

use tss_model::FileClass;

use crate::color::{Lch, Rgb};

/// The colours the screen is sent in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Palette {
    /// Any colour, sent as RGB.
    #[default]
    Rgb,
    /// The nearest of the 256-colour palette's fixed colours (16 to 255).
    Fixed256,
    /// The terminal's 16 colours.
    Ansi16,
    /// Black, white, grey and the terminal's background only.
    Mono,
    /// No colour: the terminal's own text and background, with what is
    /// highlighted in reverse video.
    None,
}

/// What the terminal can show (plan 6.4). tss draws the chosen look in
/// whatever of it the terminal can.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Terminal {
    pub palette: Palette,
    /// No braille, box lines or symbols: ASCII, and the half and full blocks
    /// every console font has.
    pub ascii: bool,
}

impl Terminal {
    /// Whether the Tree is shown: without colour its tiles can't be told apart.
    pub fn tree(self) -> bool {
        self.palette != Palette::None
    }

    /// What the screen shows in `mode`: Simple sends no colour, whatever the
    /// terminal can show.
    pub fn in_mode(self, mode: Mode) -> Terminal {
        match mode {
            Mode::Simple => Terminal {
                palette: Palette::None,
                ..self
            },
            Mode::Flashy => self,
        }
    }
}

/// How a tile's surface is shaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// One flat colour.
    Flat,
    /// Light top-left edge, dark bottom-right edge, a low dome.
    Bevel,
    /// A strong pillow lit from the top left, as in SpaceSniffer and WinDirStat.
    Cushion,
    /// A flat block with a hard shadow to the bottom right.
    Shadow,
    /// A dark tile lit from its edges, inside a bright box.
    Neon,
    /// Shade characters ░▒▓█ dithering a gradient, like ANSI art.
    Dither,
    /// Braille dots stippled on a dark ground, denser towards the light.
    Braille,
    /// Each file type filled with its own hatch pattern.
    Pattern,
    /// A CRT: every other subcell row dark, tiles glowing.
    Scanline,
    /// Glossy gel buttons with a bright top and rounded corners.
    Glass,
    /// A diagonal sweep from the type's hue into the next.
    Gradient,
    /// Mottled colour and ragged edges, like paint on paper.
    Watercolour,
    /// Each tile filled with its own name, faintly, over and over.
    Typeset,
    /// Every folder level padded and a step lighter: nested trays.
    Terraces,
    /// Colour by size instead of type: big things burn hot.
    Thermal,
    /// Dots on a darker ground: 0 fine, 1 bold, 2 staggered, 3 sparse.
    Dotted(u8),
    /// A light shade texture ░ over the tile's colour.
    Texture,
    /// Sparse marks, one character per file type, in characters no other
    /// texture uses (`@ & ^ x { " > o` in ASCII).
    Marks,
}

/// How an open folder shows its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Header {
    /// A full-width band.
    Bar,
    /// `/ name /` on the folder's own colour.
    Slash,
    /// A box around the folder with the name in its top line.
    Frame,
    /// A band only as wide as the name, like a folder tab.
    Tab,
    /// The name followed by a thin rule.
    Rule,
}

/// How files and closed folders are labelled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Label {
    /// Name, and the size underneath.
    TwoLine,
    /// The name only.
    NameOnly,
    /// Name and size on a darker chip.
    Chip,
    /// Name and size centred in the tile.
    Center,
}

/// How the selected tile is marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Select {
    /// A rounded line inside the tile.
    Outline,
    /// Heavy corner marks.
    Brackets,
    /// Everything else darkens.
    Spotlight,
    /// The tile takes the accent colour.
    Invert,
    /// A thick block frame.
    Thick,
}

/// The tab bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tabs {
    /// Filled pills, the active one in the accent colour.
    Filled,
    /// `/ 1 Tree /` titles; the active one bright.
    Slash,
    /// The digit on a key cap, the active name bright.
    Keycaps,
    /// Plain names, the active one underlined by a bar.
    Underline,
}

/// The key hints in the status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hints {
    /// `↵ zoom  ⌫ up` in faint text.
    Plain,
    /// Each key on its own chip.
    Chips,
}

/// The size bars in the ncdu list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bars {
    /// Smooth bars in the file type's colour.
    Eighths,
    /// `[#####     ]`, as ncdu draws them.
    Hash,
    /// Smooth grey bars, with a coloured dot before the name.
    Mono,
    /// Whole blocks, the tip in ░▒▓.
    Shade,
    /// Braille dots, two to a cell, on a dotted baseline.
    Braille,
    /// A heavy line on a thin track, as modern progress bars draw.
    Line,
    /// A row of dots, filled and empty.
    Dots,
    /// Cool to hot along the bar: big items reach red.
    Heat,
    /// The whole row is the bar: its background fills behind the text.
    Row,
    /// Split by file type: what fills each folder.
    Stack,
    /// The percentage written inside the bar.
    Label,
    /// A thin bar along the baseline.
    Thin,
    /// Classic, with the hashes in the file type's colour.
    HashColour,
    /// Classic, with a half step `:` at the tip for finer resolution.
    HashFine,
    /// Classic, the empty part dotted.
    HashDots,
    /// Classic as an arrow: `[=====>    ]`.
    HashArrow,
    /// Classic in htop's manner: `[||||||   31.4%]`, coloured.
    HashHtop,
    /// Classic between thin edges: `▕#####     ▏`.
    HashThin,
    /// ncdu 2 with both graph and percentage on: `[ 45.2% ##########]`.
    Ncdu2,
    /// Classic twice as wide, with a half step `:` at the tip.
    Wide,
    /// Classic with faint ticks at a quarter, half and three quarters.
    Ticks,
    /// Classic, the hashes coloured by share of the folder: grey when small,
    /// through green and yellow to red.
    HashHeat,
    /// Classic, the hashes on a tint of the row's type colour.
    HashTint,
    /// Each row's hashes where its bytes fall in the folder's total, after
    /// the rows above it, so the column reads as one bar cut into slices.
    Slice,
    /// Classic, the part that is caches marked `x` in the warning colour.
    Cache,
    /// No graph column: the row is underlined as far as its bar would reach.
    Underline,
    /// ncdu's brackets with braille for the hashes, the last cell filled dot
    /// by dot (eight steps a cell), over unlit dots: `[⣿⣿⣿⣷⣿⣿⣿]`.
    BrailleMatrix,
    /// The braille dot matrix, its last cell filled from the middle out:
    /// each column's middle dots first, then its top and bottom.
    BrailleMiddle,
    /// A slim ribbon of the middle braille dots (four steps a cell) running
    /// on from a faint dotted floor: `[⠶⠶⠶⠆⠤⠤⠤]`.
    BrailleRibbon,
    /// A quadrant checker for the hashes, a half cell at the tip: `[▚▚▚▘   ]`.
    Checker,
    /// A half block per cell, lit or unlit, like an LED bar graph; the last
    /// segment lit partway: `[▌▌▌▌▌▌▌]`.
    Led,
    /// Filled and hollow parallelograms: `[▰▰▰▰▱▱▱]`.
    Segments,
    /// ncdu 2's percentage and graph in one bracket, the graph in braille:
    /// `[ 45.2% ⣿⣿⣿⡇  ]`.
    Ncdu2Braille,
    /// ncdu's own hashes, with the part-filled last cell in braille (eight
    /// steps a cell): `[#####⡆    ]`.
    HashBraille,
    /// Braille, with the percentage just after the bar's tip, or on the bar's
    /// end when there is no room after it: `[⣿⣿⣿⣷ 13.3%   ]`.
    BraillePercent,
}

impl Bars {
    /// Cells the graph column takes in the ncdu list.
    pub fn width(self) -> u16 {
        match self {
            Bars::Row | Bars::Underline => 0,
            Bars::Ncdu2 | Bars::Ncdu2Braille => 19,
            Bars::Wide => 30,
            Bars::Ticks | Bars::Slice | Bars::BraillePercent => 22,
            _ => 16,
        }
    }

    /// Whether the graph writes the percentage itself, so the list leaves
    /// out its percentage column.
    pub fn has_percent(self) -> bool {
        matches!(
            self,
            Bars::Label | Bars::HashHtop | Bars::Ncdu2 | Bars::Ncdu2Braille | Bars::BraillePercent
        )
    }
}

/// How a tile's label shows how big the file is, beyond the size itself.
/// "Largest" is among the tiles on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeMark {
    /// Every label alike.
    None,
    /// The largest tenth of tiles in bold.
    BoldTop,
    /// Text at full strength on the largest tiles, fading to faint on the
    /// smallest.
    Fade,
    /// Name and size tinted by size: red on the largest, through orange to
    /// grey on the smallest.
    Hue,
    /// The largest tenth bold, the rest tinted by size.
    BoldTopHue,
    /// The size coloured by its unit, as eza does: bytes and KiB faint, MiB
    /// plain, GiB warm and bold.
    Units,
    /// The largest tenth of names in capitals.
    Caps,
    /// The ten largest numbered before the name, `1.` to `10.`.
    Rank,
    /// One to five `#` after the size, one per fifth of the size order.
    Hashes,
}

/// What a tile shows when its name does not fit, or would lose more than
/// `Style::small_cut` of its characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Small {
    /// Nothing: the tile stays clean, and longer names are cut with `…`.
    Blank,
    /// A shape for the file type in the middle of the tile (`/` for a folder).
    Icon,
    /// The file's extension, `.flac`, or a folder's `/`.
    Ext,
    /// The size, short: `5.7M`.
    Size,
    /// The extension and the size where the name would be (`.flac` over
    /// `12.1 MiB`, or `.flac 12M` on one row); the size alone where only it
    /// fits; nothing where the size does not fit.
    ExtSize,
    /// The name written down the tile, a letter a row.
    Down,
    /// When selected, a tag beside the tile with its full name and size.
    Peek,
    /// A number or letter, with a key beside the map.
    Key,
    /// Never drawn: tiles too small for a name join the "N smaller" tile.
    Fold,
}

/// How the tree is coloured: a setting the user chooses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TreeColours {
    /// Purple closed folders, lavender files, grey title bars.
    #[default]
    Purple,
    /// Each file type its own colour.
    Type,
}

/// How the ncdu list draws its bars: a setting the user chooses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NcduBars {
    /// ncdu's own `[#####     ]`.
    Classic,
    /// Braille, purple for folders and lavender for files.
    #[default]
    Purple,
    /// Braille in each row's type colour, as on the tree.
    Type,
}

/// How much the app shows: a setting the user chooses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// No colour and no Tree: the ncdu and Duplicates tabs only, as in a
    /// terminal without colour.
    Simple,
    /// The Tree and colour, as far as the terminal can show them.
    #[default]
    Flashy,
}

/// The look the user chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LookChoice {
    pub mode: Mode,
    pub tree: TreeColours,
    pub ncdu: NcduBars,
}

/// The style switches.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub surface: Surface,
    /// Leave a gap to the right of and below every tile.
    pub gutter: bool,
    pub header: Header,
    pub label: Label,
    pub select: Select,
    pub tabs: Tabs,
    pub hints: Hints,
    pub bars: Bars,
    /// Glyph that fills the "N smaller" tiles.
    pub rest_glyph: &'static str,
    /// Bold file names on tiles.
    pub bold_names: bool,
    /// A subtle edge marking where tiles meet.
    pub border: Border,
    /// Cut the corners of tiles, for rounded buttons.
    pub round: bool,
    /// How the sweep surface shifts hue and darkens.
    pub sweep: Sweep,
    /// Where the Duplicates size shows.
    pub badges: Badges,
    /// How the Duplicates tab presents the groups.
    pub dupes: DupesView,
    /// Keep children in the order the scan found them, so blocks grow in place.
    pub stable: bool,
    /// Colour by kind, as SpaceSniffer's Flat Colors: every closed folder in
    /// the folder colour, files by their class colour.
    pub by_kind: bool,
    /// Lightness taken off per level of nesting (SpaceSniffer's level contrast).
    pub level_contrast: f64,
    /// How much darker the ground is under the dither characters.
    pub dither: f64,
    /// Which characters the map may use.
    pub glyphs: Glyphs,
    /// With text glyphs: where colour goes.
    pub ink: Ink,
    /// How far Spotlight pulls the other tiles towards the background (0–1).
    pub spotlight: f64,
    /// With text glyphs: how the selected tile is marked.
    pub mark: Mark,
    /// With ASCII glyphs: the characters of the grid.
    pub grid: Grid,
    /// Width of vertical quarter-cell edges, in pixels (half columns). A pixel
    /// is half a column wide but half a row tall, so 2 makes vertical edges as
    /// thick as horizontal ones.
    pub edge_w: i32,
    /// Edges across drawn a quarter row thick with the lower one-quarter and
    /// three-quarter blocks (`▂` `▆`), so they are as thick as a half-column
    /// edge down. Tiles then start and end on whole rows.
    pub quarter_rows: bool,
    /// How `Border::FineBevel` shades its edges.
    pub bevel: Bevel,
    /// How much lighter than the tile the dots of "N smaller" tiles are.
    pub rest_dots: f64,
    /// How labels show which files are big.
    pub size_mark: SizeMark,
    /// What tiles too small for their name show.
    pub small: Small,
    /// With `small` other than `Blank`: a name cut by more than this share of
    /// its characters counts as not fitting.
    pub small_cut: f64,
    /// A small shape before each file's name, one per file type.
    pub icons: bool,
    /// Each tile's top left and bottom right corners cut on the diagonal with
    /// `◤` in the light edge's colour and `◢` in the dark one's.
    pub diagonal_corners: bool,
    /// With box lines: each line across is an overline (SGR 53) along the top
    /// edge of the row below the boundary, so it sits exactly on the tile edge
    /// and is as thick as the box lines down, which meet it. A terminal draws
    /// an overline in its cell's text colour, so text keeps off those rows.
    pub overline_across: bool,
}

/// The fine bevel: a light edge along each tile's top and left, a dark one
/// along its bottom and right.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bevel {
    /// Lightness added on the light edge, or with `neutral` how far it is
    /// mixed towards the terminal's white.
    pub light: f64,
    /// Lightness taken off on the dark edge, or with `neutral` how far it is
    /// mixed towards the terminal's black.
    pub dark: f64,
    /// Where the light left edge meets the dark bottom edge, the light edge
    /// keeps the corner, so it runs the full height of the tile.
    pub full_left: bool,
    /// In tiles at least four rows tall, text starts on the second row, so it
    /// does not cover the light top edge.
    pub text_below: bool,
    /// Tiles narrower (columns) or shorter (rows) than this get no light edge.
    pub plain_below: (i32, i32),
    /// One line per side instead of two: light down the left, dark along the
    /// bottom.
    pub one_line: bool,
    /// Edges mixed towards the terminal's white and black instead of shades of
    /// the tile, so they are the same on every colour.
    pub neutral: bool,
}

impl Bevel {
    /// The bevel of the first fine-bevel studies.
    pub const FIRST: Bevel = Bevel {
        light: 0.05,
        dark: 0.09,
        full_left: false,
        text_below: false,
        plain_below: (0, 0),
        one_line: false,
        neutral: false,
    };
}

/// How a text-glyph map marks the selected tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Spotlight as on the block map: the light covers whole cells, past the lines.
    Spot,
    /// Spotlight, the light stopping at the tile's lines.
    Inside,
    /// The lines around the tile in the accent colour; nothing dims.
    Lines,
    /// Accent lines, and the light stopping at them.
    LinesInside,
    /// The tile in reverse video.
    Reverse,
    /// The tile's title line in reverse video.
    ReverseTitle,
    /// The lines around the tile drawn with `#`.
    HashFrame,
    /// The tile's empty cells filled with `:`.
    ColonFill,
    /// Spotlight, the light running to the middle of the lines around the
    /// tile: the cells those lines run through are split with half blocks,
    /// lit on the tile's side and dim on the other.
    Edge,
}

/// The characters of an ASCII grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grid {
    /// `|`, `-` and `+`.
    Lines,
    /// `:` and `.`: a lighter, dotted grid.
    Dotted,
    /// `|` and `-`, corners rounded with `.` and `'`.
    Rounded,
    /// ASCII: `_` along each tile's bottom, `!` down its side.
    Floors,
    /// ASCII: `_` along each tile's bottom, `]` down its side.
    Brackets,
    /// ASCII: `_` along each tile's bottom, `/` down its side.
    Leaning,
    /// Dashed box lines: `┊` and `┈`.
    Dashed,
    /// Heavy box lines: `┃ ━ ╋`.
    Heavy,
    /// Double box lines: `║ ═ ╬`.
    Double,
    /// Double lines down, single across: `║ ─ ╫`.
    DoubleWalls,
    /// Each tile in its own double-line frame `╔═╗ ║ ╚═╝`, not a shared grid.
    Frames,
    /// Only each tile's corners, marked `⌜ ⌝ ⌞ ⌟`.
    Corners,
}

/// The characters the map is drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyphs {
    /// Quadrant and half blocks for quarter-cell detail.
    Blocks,
    /// Whole cells; edges as one grid of box-drawing lines; `…` and `·` allowed.
    Lines,
    /// ASCII only: `| - +` for the grid, `~` for cut names, `.` for small items.
    Ascii,
}

/// Where colour goes when the map is drawn with text glyphs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    /// Tiles filled with colour, as usual.
    Fill,
    /// No fills: names in their tile's colour on the terminal's background.
    Text,
    /// No colour at all.
    Plain,
}

/// A subtle edge where tiles meet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Border {
    None,
    /// A darker half-row and column all round each tile.
    Rim,
    /// The same, darker.
    RimStrong,
    /// Darker on the right and bottom only, so neighbours share one edge.
    Shade,
    /// A thin line in a darker shade along the right and bottom.
    Hairline,
    /// An eighth-of-a-cell line along the right and bottom.
    Eighth,
    /// A gap half a column wide and half a row high, showing the folder behind.
    ThinGap,
    /// The thin gap, with each tile's corners rounded off by a quarter cell.
    RoundGap,
    /// The thin gap filled with a darker grout.
    Grout,
    /// A quarter-cell line in a darker shade of the tile, right and bottom.
    Seam,
    /// A quarter-cell darker rim all round.
    FineRim,
    /// Quarter-cell edges: lighter top and left, darker right and bottom.
    FineBevel,
    /// A quarter-cell lighter edge along the top and left, as if lit.
    Highlight,
    /// A quarter-cell hard shadow down and to the right.
    FineShadow,
    /// One quarter-cell seam per boundary between two tiles, on the upper or
    /// left tile only, and none where a tile meets a folder's title bar.
    SeamSingle,
    /// The single seam in a darker mix of the two tiles' colours.
    SeamMix,
    /// The single seam in one neutral dark grey everywhere.
    SeamNeutral,
    /// The single seam drawn on every other pixel, so every line is made of
    /// single quarter blocks (▘ ▝ ▖ ▗), dashed.
    SeamDotted,
    /// No lines: a darker quarter block at three corners of each tile.
    Ticks,
}

/// The sweep surface: how far the hue turns, how much it darkens, and how
/// much it fades into the background, from top left to bottom right.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sweep {
    pub hue: f64,
    pub dark: f64,
    pub chroma: f64,
    pub fade: f64,
}

impl Sweep {
    pub const STRONG: Sweep = Sweep {
        hue: 55.0,
        dark: 0.20,
        chroma: 1.15,
        fade: 0.0,
    };
}

/// Where the Duplicates size shows, so it need not push the tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badges {
    /// Inside the tab, which grows to fit.
    InTab,
    /// On a row of their own under the tabs.
    Below,
    /// At the right end of the tab bar.
    BarRight,
    /// In the status bar.
    Status,
    /// Inside a tab of a fixed width, so nothing moves.
    Fixed,
    /// A dot on the tab; the size only on the tab itself.
    Dot,
}

/// How the Duplicates tab lays out the groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DupesView {
    /// One row per group, opening to its copies.
    List,
    /// Groups on the left, the chosen group's copies in detail on the right.
    Detail,
    /// A card per group.
    Cards,
    /// A treemap of the space each group wastes.
    Map,
    /// Which folders share copies with which.
    Pairs,
}

impl Style {
    /// Tile edges on whole cells, needed when box lines are drawn around tiles.
    pub fn snap_rows(&self) -> bool {
        self.glyph_fill()
            || self.surface == Surface::Neon
            || self.header == Header::Frame
            || matches!(self.border, Border::Hairline | Border::Eighth)
            || self.glyphs != Glyphs::Blocks
            || self.quarter_rows
    }

    /// Surfaces drawn with characters over the whole tile, not only colour.
    pub fn glyph_fill(&self) -> bool {
        matches!(
            self.surface,
            Surface::Dither
                | Surface::Braille
                | Surface::Pattern
                | Surface::Typeset
                | Surface::Dotted(_)
                | Surface::Texture
                | Surface::Marks
        )
    }

    /// Whether open folders get a box with room kept inside it.
    pub fn framed(&self) -> bool {
        self.header == Header::Frame || self.surface == Surface::Terraces
    }

    /// The smallest tile the layout draws on its own, in columns and half
    /// rows. Folding small tiles away keeps only tiles with room for a name
    /// of about ten letters on one row.
    pub fn min_tile(&self) -> (i32, i32) {
        if self.small == Small::Fold { (12, 4) } else { (4, 2) }
    }
}

impl Default for Style {
    fn default() -> Self {
        Style {
            surface: Surface::Bevel,
            gutter: false,
            header: Header::Bar,
            label: Label::TwoLine,
            select: Select::Outline,
            tabs: Tabs::Filled,
            hints: Hints::Plain,
            bars: Bars::Eighths,
            rest_glyph: "⠿",
            bold_names: false,
            border: Border::None,
            round: false,
            sweep: Sweep::STRONG,
            badges: Badges::InTab,
            dupes: DupesView::List,
            stable: false,
            by_kind: false,
            level_contrast: 0.0,
            dither: 0.30,
            glyphs: Glyphs::Blocks,
            ink: Ink::Fill,
            spotlight: 0.62,
            mark: Mark::Spot,
            grid: Grid::Lines,
            edge_w: 1,
            quarter_rows: false,
            bevel: Bevel::FIRST,
            rest_dots: 0.10,
            size_mark: SizeMark::None,
            small: Small::Blank,
            small_cut: 0.5,
            icons: false,
            diagonal_corners: false,
            overline_across: false,
        }
    }
}

/// The named looks, complete combinations of palette and style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// Your terminal's own colours (Sonokai).
    Terminal,
    Current,
    Workshop,
    Mosaic,
    Cushion,
    Dusk,
    Neon,
    Daylight,
    Quiet,
}

impl Look {
    pub const ALL: [Look; 8] = [
        Look::Current,
        Look::Workshop,
        Look::Mosaic,
        Look::Cushion,
        Look::Dusk,
        Look::Neon,
        Look::Daylight,
        Look::Quiet,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Look::Terminal => "terminal",
            Look::Current => "current",
            Look::Workshop => "workshop",
            Look::Mosaic => "mosaic",
            Look::Cushion => "cushion",
            Look::Dusk => "dusk",
            Look::Neon => "neon",
            Look::Daylight => "daylight",
            Look::Quiet => "quiet",
        }
    }

    pub fn from_name(s: &str) -> Option<Look> {
        Look::ALL
            .iter()
            .copied()
            .chain([Look::Terminal])
            .find(|l| l.name() == s)
    }
}

/// Colours for one terminal background, and the style switches.
#[derive(Clone, Debug)]
pub struct Theme {
    pub bg: Rgb,
    pub panel: Rgb,
    pub chrome: Rgb,
    pub chrome_hi: Rgb,
    pub text: Rgb,
    pub dim: Rgb,
    pub faint: Rgb,
    pub accent: Rgb,
    pub accent_text: Rgb,
    pub error: Rgb,
    pub good: Rgb,
    pub warn: Rgb,
    /// Lightness and chroma shared by file tiles in the even palettes.
    pub tile_l: f64,
    pub tile_c: f64,
    /// Base colour of each file class, in `FileClass::FILES` order.
    pub classes: [Lch; 11],
    /// Open folder body: hue, chroma, lightness at depth 0, change per level.
    pub folder_h: f64,
    pub folder_c: f64,
    pub folder_l: f64,
    pub folder_step: f64,
    /// Header band lightness at depth 0 and change per level.
    pub header_l: f64,
    pub header_step: f64,
    /// With `Style::by_kind`, the colour of every closed folder, apart from
    /// the open folders' title bars and ground; `None` derives it from those.
    pub kind_folder: Option<Lch>,
    /// The ncdu list's rows and bars coloured by kind, folders then files,
    /// whatever the map does; `None` colours them by type, as the map does.
    pub list_kind: Option<(Lch, Lch)>,
    /// Text colours for light and dark tiles.
    pub ink_dark: Rgb,
    pub ink_light: Rgb,
    pub style: Style,
    pub palette: Palette,
    /// Everything on screen in ASCII look-alikes (`Terminal::ascii`).
    pub ascii: bool,
    dark: bool,
}

/// The even palette: every class at one lightness and chroma, spread in hue.
pub fn even(l: f64, c: f64) -> [Lch; 11] {
    FileClass::FILES.map(|class| match class {
        FileClass::Other => Lch::new(l - 0.06, 0.02, 262.0),
        FileClass::System => Lch::new(l - 0.04, c * 0.45, 255.0),
        c2 => Lch::new(l, c, Theme::class_hue(c2)),
    })
}

/// Eight hues for the main file types at one lightness and chroma, and
/// greys (tinted `grey_h`) for caches, system files and the rest.
fn hues(l: f64, c: f64, h: [f64; 8], grey_h: f64) -> [Lch; 11] {
    [
        Lch::new(l, c, h[0]),
        Lch::new(l, c, h[1]),
        Lch::new(l, c, h[2]),
        Lch::new(l, c, h[3]),
        Lch::new(l, c, h[4]),
        Lch::new(l, c, h[5]),
        Lch::new(l, c, h[6]),
        Lch::new(l, c, h[7]),
        Lch::new(l - 0.04, 0.02, grey_h),
        Lch::new(l - 0.12, 0.015, grey_h),
        Lch::new(l - 0.08, 0.01, grey_h),
    ]
}

/// More tile palettes to choose from: name, description, colours.
pub fn palette_set() -> Vec<(&'static str, &'static str, [Lch; 11])> {
    let sonokai_calm = terminal_classes(0.75).map(|c| c.with_c(c.c * 0.7));
    vec![
        (
            "Frost",
            "Cool and northern: icy blues and teal, soft aurora red, yellow and violet.",
            hues(
                0.74,
                0.075,
                [22.0, 350.0, 300.0, 88.0, 150.0, 232.0, 258.0, 195.0],
                250.0,
            ),
        ),
        (
            "Ember",
            "Warm and retro: rust, brick, olive and amber, with aqua for documents.",
            hues(0.68, 0.11, [38.0, 12.0, 330.0, 82.0, 118.0, 195.0, 58.0, 100.0], 70.0),
        ),
        (
            "Pastel",
            "Light and sweet: rose, peach, lavender, mint and sky.",
            hues(
                0.84,
                0.075,
                [15.0, 345.0, 300.0, 80.0, 150.0, 245.0, 280.0, 190.0],
                270.0,
            ),
        ),
        (
            "Forest",
            "Mossy greens, bark and clay, a little berry and sky.",
            hues(0.70, 0.07, [42.0, 12.0, 335.0, 88.0, 135.0, 205.0, 165.0, 110.0], 120.0),
        ),
        (
            "Ocean",
            "Blues, teals and cyans, with coral for video.",
            hues(
                0.71,
                0.09,
                [28.0, 292.0, 268.0, 200.0, 165.0, 232.0, 252.0, 185.0],
                230.0,
            ),
        ),
        (
            "Jewel",
            "Deep and rich: ruby, amethyst, topaz, emerald, sapphire; light text.",
            hues(
                0.54,
                0.14,
                [22.0, 345.0, 305.0, 75.0, 155.0, 255.0, 280.0, 195.0],
                270.0,
            ),
        ),
        (
            "Sorbet",
            "Bright and fruity: raspberry, mango, lime, blueberry.",
            hues(
                0.78,
                0.13,
                [10.0, 340.0, 305.0, 75.0, 130.0, 240.0, 285.0, 175.0],
                300.0,
            ),
        ),
        (
            "Earth",
            "Browns, ochres, olive and clay; quiet and warm.",
            hues(0.64, 0.06, [42.0, 22.0, 68.0, 85.0, 112.0, 58.0, 32.0, 96.0], 70.0),
        ),
        (
            "Blue steps",
            "One blue in steps of lightness; types told apart by shade only.",
            {
                let ls = [0.80, 0.74, 0.68, 0.62, 0.77, 0.71, 0.65, 0.59, 0.55, 0.50, 0.52];
                ls.map(|l| Lch::new(l, 0.07, 245.0))
            },
        ),
        (
            "Two tone",
            "Media warm (video, images, audio), everything else cool.",
            {
                let (w, c) = (55.0, 235.0);
                [
                    Lch::new(0.70, 0.10, w),
                    Lch::new(0.76, 0.08, w),
                    Lch::new(0.64, 0.08, w),
                    Lch::new(0.74, 0.06, c),
                    Lch::new(0.68, 0.08, c),
                    Lch::new(0.78, 0.06, c),
                    Lch::new(0.62, 0.07, c),
                    Lch::new(0.70, 0.05, c),
                    Lch::new(0.62, 0.015, c),
                    Lch::new(0.56, 0.01, c),
                    Lch::new(0.58, 0.01, c),
                ]
            },
        ),
        (
            "Sonokai calm",
            "Your terminal's accents, softened and quietened.",
            sonokai_calm,
        ),
        (
            "Dim",
            "Low-key dark tiles with light text; colour as a tint.",
            hues(
                0.45,
                0.075,
                [25.0, 345.0, 300.0, 80.0, 145.0, 240.0, 275.0, 190.0],
                260.0,
            ),
        ),
    ]
}

/// Muted workshop materials: copper, steel, teal, aluminium, sand, olive.
pub fn materials() -> [Lch; 11] {
    [
        Lch::new(0.66, 0.115, 48.0),  // video: copper
        Lch::new(0.64, 0.075, 350.0), // images: dusty rose
        Lch::new(0.62, 0.07, 295.0),  // audio: violet steel
        Lch::new(0.76, 0.085, 85.0),  // archives: sand
        Lch::new(0.66, 0.075, 178.0), // code: teal
        Lch::new(0.66, 0.06, 245.0),  // documents: steel blue
        Lch::new(0.58, 0.05, 275.0),  // programs: slate
        Lch::new(0.68, 0.075, 125.0), // data: olive
        Lch::new(0.72, 0.012, 250.0), // caches: aluminium
        Lch::new(0.56, 0.02, 250.0),  // system: dark steel
        Lch::new(0.62, 0.006, 250.0), // other: grey
    ]
}

/// One hue for everything; classes differ only a little in lightness.
pub fn quiet(dark: bool) -> [Lch; 11] {
    let base = if dark { 0.56 } else { 0.80 };
    let steps = [0.10, 0.07, 0.04, 0.02, 0.0, -0.02, -0.04, -0.06, -0.08, -0.10, -0.12];
    let mut out = [Lch::new(0.0, 0.0, 0.0); 11];
    for (i, s) in steps.iter().enumerate() {
        out[i] = Lch::new(base + s, 0.025, 240.0);
    }
    out
}

/// The colours of your terminal's dark theme, Sonokai, as Ghostty ships it,
/// plus Sonokai's background steps.
pub mod sonokai {
    use crate::color::Rgb;
    pub const BLACK: Rgb = Rgb::hex(0x181819);
    pub const BG_DIM: Rgb = Rgb::hex(0x222327);
    pub const BG0: Rgb = Rgb::hex(0x2c2e34);
    pub const BG1: Rgb = Rgb::hex(0x33353f);
    pub const BG2: Rgb = Rgb::hex(0x363944);
    pub const BG3: Rgb = Rgb::hex(0x3b3e48);
    pub const BG4: Rgb = Rgb::hex(0x414550);
    pub const FG: Rgb = Rgb::hex(0xe2e2e3);
    pub const RED: Rgb = Rgb::hex(0xfc5d7c);
    pub const ORANGE: Rgb = Rgb::hex(0xf39660);
    pub const YELLOW: Rgb = Rgb::hex(0xe7c664);
    pub const GREEN: Rgb = Rgb::hex(0x9ed072);
    pub const BLUE: Rgb = Rgb::hex(0x76cce0);
    pub const PURPLE: Rgb = Rgb::hex(0xb39df3);
    pub const GREY: Rgb = Rgb::hex(0x7f8490);
    pub const GREY_DIM: Rgb = Rgb::hex(0x595f6f);
}

/// File-type colours from the terminal palette. `strength` 1 uses them as
/// they are; lower values mix them towards the background.
pub fn terminal_classes(strength: f64) -> [Lch; 11] {
    use sonokai::*;
    let toward = 1.0 - strength;
    [
        RED,
        PURPLE,
        RED.mix(PURPLE, 0.5),
        YELLOW,
        GREEN,
        BLUE,
        ORANGE,
        GREEN.mix(BLUE, 0.5),
        GREY,
        GREY_DIM,
        GREY.mix(BG4, 0.5),
    ]
    .map(|c| Lch::from_rgb(c.mix(BG0, toward)))
}

impl Theme {
    /// Your terminal's colours: Sonokai's background, text and accents.
    pub fn terminal() -> Theme {
        use sonokai::*;
        let bg = Lch::from_rgb(BG0);
        Theme {
            bg: BG0,
            panel: BG1,
            chrome: BG_DIM,
            chrome_hi: BG4,
            text: FG,
            dim: FG.mix(GREY, 0.45),
            faint: GREY,
            accent: YELLOW,
            accent_text: BLACK,
            error: RED,
            good: GREEN,
            warn: ORANGE,
            tile_l: 0.78,
            tile_c: 0.12,
            classes: terminal_classes(0.85),
            folder_h: bg.h,
            folder_c: bg.c,
            folder_l: bg.l,
            folder_step: 0.012,
            header_l: Lch::from_rgb(BG4).l,
            header_step: 0.0,
            kind_folder: None,
            list_kind: None,
            ink_dark: BLACK,
            ink_light: FG,
            style: Style {
                surface: Surface::Bevel,
                gutter: true,
                header: Header::Tab,
                label: Label::TwoLine,
                select: Select::Outline,
                tabs: Tabs::Keycaps,
                hints: Hints::Chips,
                bars: Bars::Eighths,
                rest_glyph: "·",
                bold_names: false,
                ..Style::default()
            },
            ..Theme::base_dark()
        }
    }

    /// Only the terminal's 16 colours: tiles in its six accents, black text,
    /// grey bands, the terminal's own background around them.
    pub fn ansi(surface: Surface) -> Theme {
        use sonokai::*;
        let mut t = Theme::terminal();
        let c = |rgb: Rgb| Lch::from_rgb(rgb);
        t.classes = [
            c(RED),
            c(PURPLE),
            c(PURPLE),
            c(YELLOW),
            c(GREEN),
            c(BLUE),
            c(ORANGE),
            c(GREEN),
            c(GREY),
            c(GREY),
            c(GREY),
        ];
        t.panel = BG0;
        t.chrome = BLACK;
        t.chrome_hi = GREY;
        t.dim = GREY;
        t.faint = GREY;
        t.folder_step = 0.0;
        t.header_l = c(GREY).l;
        t.header_step = 0.0;
        t.folder_c = 0.0;
        t.palette = Palette::Ansi16;
        t.style.surface = surface;
        t.style.select = Select::Brackets;
        t
    }

    /// The current look with the interface in the terminal's colours.
    pub fn terminal_chrome() -> Theme {
        Theme::look(Look::Current).in_terminal_colours()
    }

    /// The picks with the tree chosen in the bevel studies (bevel-2 H): flat
    /// tiles with a quarter-block bevel, corners joined, the light edge as
    /// strong as the dark, text below the light edge, Spotlight at 55%, and
    /// the quieter small-item dots of dots-quiet B.
    pub fn bevelled() -> Theme {
        let mut t = Theme::picks();
        t.style.surface = Surface::Flat;
        t.style.border = Border::FineBevel;
        t.style.spotlight = 0.55;
        t.style.edge_w = 1;
        t.style.quarter_rows = true;
        t.style.rest_dots = 0.06;
        t.style.bevel = Bevel {
            light: 0.09,
            full_left: true,
            text_below: true,
            ..Bevel::FIRST
        };
        t
    }

    /// Everything picked in the studies so far: the interface in Sonokai with a
    /// yellow accent, the Current look's tiles, Spotlight selection, name and
    /// size labels, pill tabs, classic ncdu bars and the Duplicates list.
    pub fn picks() -> Theme {
        let mut t = Theme::terminal_chrome();
        t.accent = sonokai::YELLOW;
        t.accent_text = sonokai::BLACK;
        t.style.select = Select::Spotlight;
        t.style.label = Label::TwoLine;
        t.style.tabs = Tabs::Filled;
        t.style.bars = Bars::Hash;
        t.style.dupes = DupesView::List;
        t
    }

    /// Greys only, for a dark look: the interface in Sonokai, tiles in greys
    /// with a trace of Sonokai's blue, each file type its own lightness.
    pub fn greys() -> Theme {
        let mut t = Theme::picks();
        let g = |l: f64| Lch::new(l, 0.012, 262.0);
        t.classes = [
            g(0.58),
            g(0.54),
            g(0.50),
            g(0.62),
            g(0.47),
            g(0.56),
            g(0.44),
            g(0.52),
            g(0.39),
            g(0.35),
            g(0.41),
        ];
        t.tile_l = 0.52;
        t
    }

    /// SpaceSniffer's way of colouring: every closed folder in `folder`, files
    /// in `files` (one colour, or one per type), darker at each level.
    pub fn sniff(folder: Lch, files: [Lch; 11]) -> Theme {
        Theme::sniff_on(Theme::picks(), folder, files)
    }

    /// The purple look's colours: H's purple (its audio colour) for closed
    /// folders, and a pale lavender of the same hue for files.
    pub fn purple_pair() -> (Lch, Lch) {
        let purple = Theme::bevelled().class_lch(FileClass::Audio);
        (purple, Lch::new(0.86, 0.04, purple.h))
    }

    /// The app's one theme, in the look the user chose. The rest of the app
    /// takes the lavender accent only when both the tree and the bars are
    /// purple.
    pub fn chosen(look: LookChoice) -> Theme {
        let (purple, lavender) = Theme::purple_pair();
        let mut t = match look.tree {
            TreeColours::Purple => Theme::sniff_plain_titles(Theme::bevelled(), purple, [lavender; 11]),
            TreeColours::Type => Theme::bevelled(),
        };
        t.style.bars = match look.ncdu {
            NcduBars::Classic => Bars::Hash,
            NcduBars::Purple | NcduBars::Type => Bars::BrailleMiddle,
        };
        // Purple bars are all one colour, the lavender, folders and files alike.
        if look.ncdu == NcduBars::Purple {
            t.list_kind = Some((lavender, lavender));
        }
        if look.tree == TreeColours::Purple && look.ncdu == NcduBars::Purple {
            t.accent = lavender.to_rgb();
            t.accent_text = sonokai::BLACK;
        }
        t
    }

    /// The chosen look as `term` can show it, in the chosen mode. In 256
    /// colours it stays as it is, its colours sent as the nearest palette
    /// numbers. Where the bevel's shades or blocks can't be drawn (ASCII, 16
    /// colours), the tree is ascii-edge A: ASCII lines between the tiles.
    /// Without colour (Simple mode, or a terminal without it) there is no
    /// tree. Braille bars need braille and colour, so without either they
    /// are Classic.
    pub fn for_terminal(look: LookChoice, term: Terminal) -> Theme {
        let mut t = Theme::chosen(look);
        let term = term.in_mode(look.mode);
        let palette = term.palette;
        let few = matches!(palette, Palette::Ansi16 | Palette::Mono | Palette::None);
        if term.ascii || few {
            let st = &mut t.style;
            st.border = Border::None;
            st.quarter_rows = false;
            st.ink = Ink::Fill;
            (st.glyphs, st.grid, st.mark) = (Glyphs::Ascii, Grid::Floors, Mark::Edge);
        }
        if term.ascii || palette == Palette::None {
            t.style.bars = Bars::Hash;
        }
        if few {
            // Stand-ins for the terminal's own colours, which go out as
            // palette numbers. Sonokai's bright magenta is its magenta, so
            // purple files are the terminal's white, not bright magenta.
            // There is one grey, for secondary text, so the bars are the
            // terminal's background and pills and chosen rows black.
            use sonokai::*;
            let c = Lch::from_rgb;
            let both = look.tree == TreeColours::Purple && look.ncdu == NcduBars::Purple;
            let ansi = Theme::ansi(Surface::Flat);
            (t.panel, t.chrome, t.chrome_hi, t.dim, t.faint) = (BG0, BG0, BLACK, GREY, GREY);
            (t.header_l, t.header_step, t.folder_step, t.folder_c) = (ansi.header_l, 0.0, 0.0, 0.0);
            t.style.level_contrast = 0.0;
            t.classes = match look.tree {
                TreeColours::Purple => [c(FG); 11],
                TreeColours::Type => ansi.classes,
            };
            if look.tree == TreeColours::Purple {
                t.kind_folder = Some(c(PURPLE));
            }
            if look.ncdu == NcduBars::Purple {
                t.list_kind = Some((c(PURPLE), c(PURPLE)));
            }
            t.accent = if both { PURPLE } else { YELLOW };
        }
        t.palette = palette;
        t.ascii = term.ascii;
        t
    }

    /// SpaceSniffer's way of colouring closed folders and files on `base`,
    /// leaving open folders' title bars and ground as `base` has them.
    pub fn sniff_plain_titles(base: Theme, folder: Lch, files: [Lch; 11]) -> Theme {
        let mut t = base;
        t.classes = files;
        t.kind_folder = Some(folder);
        t.style.by_kind = true;
        t.style.level_contrast = 0.03;
        t
    }

    /// SpaceSniffer's way of colouring on `base`: closed folders one colour,
    /// files another (or by type), each level a little darker.
    pub fn sniff_on(base: Theme, folder: Lch, files: [Lch; 11]) -> Theme {
        let mut t = base;
        t.classes = files;
        t.folder_h = folder.h;
        t.folder_c = folder.c / 1.6;
        t.folder_l = folder.l - 0.16;
        t.folder_step = -0.02;
        t.header_l = folder.l - 0.06;
        t.header_step = -0.02;
        t.style.by_kind = true;
        t.style.level_contrast = 0.03;
        t
    }

    /// SpaceSniffer's colours, darkened for a dark terminal: folders tan, files
    /// light blue (or, with `classes`, its File Classes colours), all darker
    /// at each level of nesting.
    pub fn spacesniffer_dark(classes: bool) -> Theme {
        let mut t = Theme::picks();
        let file = Lch::new(0.58, 0.075, 235.0);
        t.classes = if classes {
            [
                Lch::new(0.56, 0.11, 22.0),
                Lch::new(0.57, 0.10, 340.0),
                Lch::new(0.55, 0.09, 300.0),
                Lch::new(0.62, 0.11, 58.0),
                Lch::new(0.58, 0.08, 178.0),
                Lch::new(0.60, 0.10, 140.0),
                Lch::new(0.56, 0.09, 250.0),
                Lch::new(0.60, 0.08, 112.0),
                Lch::new(0.50, 0.015, 250.0),
                Lch::new(0.45, 0.015, 250.0),
                Lch::new(0.47, 0.01, 250.0),
            ]
        } else {
            [file; 11]
        };
        t.folder_h = 85.0;
        t.folder_c = 0.045;
        t.folder_l = 0.36;
        t.folder_step = -0.03;
        t.header_l = 0.47;
        t.header_step = -0.03;
        t.style.by_kind = true;
        t.style.level_contrast = 0.03;
        t
    }

    /// The same look with the terminal's colours for the interface; the tile
    /// colours stay the look's own.
    pub fn in_terminal_colours(&self) -> Theme {
        let t = Theme::terminal();
        let shift = |l: f64| l - self.bg.lightness() + t.bg.lightness();
        Theme {
            bg: t.bg,
            panel: t.panel,
            chrome: t.chrome,
            chrome_hi: t.chrome_hi,
            text: t.text,
            dim: t.dim,
            faint: t.faint,
            accent: t.accent,
            accent_text: t.accent_text,
            error: t.error,
            good: t.good,
            warn: t.warn,
            folder_h: t.folder_h,
            folder_c: t.folder_c,
            folder_l: shift(self.folder_l),
            header_l: shift(self.header_l),
            ink_dark: t.ink_dark,
            ink_light: t.ink_light,
            ..self.clone()
        }
    }

    fn base_dark() -> Theme {
        Theme {
            bg: Lch::new(0.17, 0.012, 265.0).to_rgb(),
            panel: Lch::new(0.205, 0.014, 265.0).to_rgb(),
            chrome: Lch::new(0.235, 0.018, 265.0).to_rgb(),
            chrome_hi: Lch::new(0.30, 0.025, 265.0).to_rgb(),
            text: Lch::new(0.93, 0.01, 265.0).to_rgb(),
            dim: Lch::new(0.70, 0.02, 265.0).to_rgb(),
            faint: Lch::new(0.50, 0.02, 265.0).to_rgb(),
            accent: Lch::new(0.84, 0.15, 82.0).to_rgb(),
            accent_text: Lch::new(0.20, 0.03, 82.0).to_rgb(),
            error: Lch::new(0.68, 0.19, 25.0).to_rgb(),
            good: Lch::new(0.78, 0.14, 150.0).to_rgb(),
            warn: Lch::new(0.80, 0.14, 75.0).to_rgb(),
            tile_l: 0.70,
            tile_c: 0.105,
            classes: even(0.70, 0.105),
            folder_h: 262.0,
            folder_c: 0.02,
            folder_l: 0.27,
            folder_step: -0.02,
            header_l: 0.38,
            header_step: -0.025,
            kind_folder: None,
            list_kind: None,
            ink_dark: Lch::new(0.18, 0.02, 265.0).to_rgb(),
            ink_light: Lch::new(0.95, 0.01, 265.0).to_rgb(),
            style: Style::default(),
            palette: Palette::Rgb,
            ascii: false,
            dark: true,
        }
    }

    fn current_light() -> Theme {
        Theme {
            bg: Lch::new(0.97, 0.006, 265.0).to_rgb(),
            panel: Lch::new(0.94, 0.008, 265.0).to_rgb(),
            chrome: Lch::new(0.90, 0.012, 265.0).to_rgb(),
            chrome_hi: Lch::new(0.84, 0.02, 265.0).to_rgb(),
            text: Lch::new(0.22, 0.02, 265.0).to_rgb(),
            dim: Lch::new(0.42, 0.02, 265.0).to_rgb(),
            faint: Lch::new(0.62, 0.02, 265.0).to_rgb(),
            accent: Lch::new(0.62, 0.17, 60.0).to_rgb(),
            accent_text: Lch::new(0.98, 0.01, 60.0).to_rgb(),
            error: Lch::new(0.55, 0.20, 25.0).to_rgb(),
            good: Lch::new(0.55, 0.14, 150.0).to_rgb(),
            warn: Lch::new(0.62, 0.15, 70.0).to_rgb(),
            tile_l: 0.80,
            tile_c: 0.10,
            classes: even(0.80, 0.10),
            folder_h: 262.0,
            folder_c: 0.02,
            folder_l: 0.86,
            folder_step: -0.035,
            header_l: 0.78,
            header_step: -0.035,
            kind_folder: None,
            dark: false,
            ..Theme::base_dark()
        }
    }

    /// A neutral grey interface; colour is kept for things that mean something.
    fn grey_ui(bg: u32) -> Theme {
        let g = |h: u32| Rgb::hex(h);
        Theme {
            bg: g(bg),
            panel: g(bg).lighten(0.02),
            chrome: g(bg).lighten(-0.03),
            chrome_hi: g(0x4a4e55),
            text: g(0xd6d9dd),
            dim: g(0xa6abb1),
            faint: g(0x6b7076),
            accent: g(0xf0d060),
            accent_text: g(0x26272a),
            error: g(0xff7a6e),
            good: g(0x8fd492),
            warn: g(0xf0c060),
            folder_h: 250.0,
            folder_c: 0.006,
            ink_dark: g(0x1e1f22),
            ink_light: g(0xf0f1f3),
            ..Theme::base_dark()
        }
    }

    /// A complete named look.
    pub fn look(look: Look) -> Theme {
        match look {
            Look::Terminal => Theme::terminal(),
            Look::Current => Theme::base_dark(),
            Look::Workshop => {
                let mut t = Theme::grey_ui(0x303236);
                t.classes = materials();
                t.tile_l = 0.66;
                t.folder_l = 0.255;
                t.folder_step = -0.012;
                t.header_l = 0.255;
                t.header_step = -0.012;
                t.style = Style {
                    surface: Surface::Shadow,
                    gutter: true,
                    header: Header::Slash,
                    label: Label::TwoLine,
                    select: Select::Brackets,
                    tabs: Tabs::Slash,
                    hints: Hints::Chips,
                    bars: Bars::Mono,
                    rest_glyph: "·",
                    bold_names: false,
                    ..Style::default()
                };
                t
            }
            Look::Mosaic => {
                let mut t = Theme::grey_ui(0x17181a);
                t.chrome = Rgb::hex(0x1f2023);
                t.chrome_hi = Rgb::hex(0x34363b);
                t.classes = even(0.68, 0.13);
                t.folder_l = 0.16;
                t.folder_step = 0.0;
                t.header_l = 0.27;
                t.header_step = -0.02;
                t.accent = Lch::new(0.88, 0.12, 95.0).to_rgb();
                t.style = Style {
                    surface: Surface::Flat,
                    gutter: true,
                    header: Header::Tab,
                    label: Label::TwoLine,
                    select: Select::Spotlight,
                    tabs: Tabs::Keycaps,
                    hints: Hints::Chips,
                    bars: Bars::Eighths,
                    rest_glyph: " ",
                    bold_names: true,
                    ..Style::default()
                };
                t
            }
            Look::Cushion => {
                let mut t = Theme::base_dark();
                t.bg = Lch::new(0.14, 0.01, 265.0).to_rgb();
                t.classes = even(0.62, 0.13);
                t.folder_l = 0.30;
                t.folder_c = 0.03;
                t.folder_h = 70.0;
                t.header_l = 0.44;
                t.header_step = -0.03;
                t.style = Style {
                    surface: Surface::Cushion,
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
                };
                t
            }
            Look::Dusk => {
                // Deep plum evening with warm, glowing tiles.
                let mut t = Theme::base_dark();
                let hue = 310.0;
                t.bg = Lch::new(0.19, 0.035, hue).to_rgb();
                t.panel = Lch::new(0.22, 0.04, hue).to_rgb();
                t.chrome = Lch::new(0.16, 0.03, hue).to_rgb();
                t.chrome_hi = Lch::new(0.30, 0.05, hue).to_rgb();
                t.text = Lch::new(0.95, 0.015, 60.0).to_rgb();
                t.dim = Lch::new(0.74, 0.04, 330.0).to_rgb();
                t.faint = Lch::new(0.52, 0.05, 320.0).to_rgb();
                t.accent = Lch::new(0.85, 0.15, 75.0).to_rgb();
                t.accent_text = Lch::new(0.20, 0.04, 60.0).to_rgb();
                t.classes = [
                    Lch::new(0.70, 0.15, 35.0),  // video: coral
                    Lch::new(0.70, 0.13, 355.0), // images: rose
                    Lch::new(0.64, 0.12, 305.0), // audio: violet
                    Lch::new(0.80, 0.12, 80.0),  // archives: amber
                    Lch::new(0.72, 0.10, 175.0), // code: sea green
                    Lch::new(0.68, 0.09, 240.0), // documents: dusk blue
                    Lch::new(0.60, 0.10, 280.0), // programs: indigo
                    Lch::new(0.76, 0.11, 110.0), // data: lime gold
                    Lch::new(0.62, 0.05, 330.0), // caches: mauve
                    Lch::new(0.52, 0.04, 300.0), // system
                    Lch::new(0.56, 0.03, 310.0), // other
                ];
                t.folder_h = hue;
                t.folder_c = 0.035;
                t.folder_l = 0.17;
                t.folder_step = 0.0;
                t.header_l = 0.27;
                t.header_step = -0.015;
                t.style = Style {
                    surface: Surface::Bevel,
                    gutter: true,
                    header: Header::Tab,
                    label: Label::TwoLine,
                    select: Select::Thick,
                    tabs: Tabs::Keycaps,
                    hints: Hints::Plain,
                    bars: Bars::Eighths,
                    rest_glyph: "⠿",
                    bold_names: false,
                    ..Style::default()
                };
                t
            }
            Look::Neon => {
                let mut t = Theme::base_dark();
                t.bg = Rgb::hex(0x07070a);
                t.panel = Rgb::hex(0x101016);
                t.chrome = Rgb::hex(0x0d0d12);
                t.chrome_hi = Rgb::hex(0x24243a);
                t.text = Rgb::hex(0xf2f2ff);
                t.dim = Lch::new(0.72, 0.05, 300.0).to_rgb();
                t.faint = Lch::new(0.48, 0.06, 300.0).to_rgb();
                t.accent = Lch::new(0.86, 0.17, 140.0).to_rgb();
                t.classes = even(0.78, 0.19);
                t.folder_h = 300.0;
                t.folder_c = 0.03;
                t.folder_l = 0.10;
                t.folder_step = 0.0;
                t.header_l = 0.10;
                t.header_step = 0.0;
                t.style = Style {
                    surface: Surface::Neon,
                    gutter: false,
                    header: Header::Frame,
                    label: Label::TwoLine,
                    select: Select::Spotlight,
                    tabs: Tabs::Underline,
                    hints: Hints::Plain,
                    bars: Bars::Eighths,
                    rest_glyph: "·",
                    bold_names: true,
                    ..Style::default()
                };
                t
            }
            Look::Daylight => {
                // A clean light look: cool white, soft tiles, gaps between them.
                let mut t = Theme::current_light();
                t.bg = Lch::new(0.975, 0.004, 250.0).to_rgb();
                t.panel = Lch::new(0.955, 0.006, 250.0).to_rgb();
                t.chrome = Lch::new(0.93, 0.008, 250.0).to_rgb();
                t.chrome_hi = Lch::new(0.87, 0.012, 250.0).to_rgb();
                t.text = Lch::new(0.24, 0.02, 260.0).to_rgb();
                t.dim = Lch::new(0.46, 0.02, 260.0).to_rgb();
                t.faint = Lch::new(0.66, 0.015, 260.0).to_rgb();
                t.accent = Lch::new(0.58, 0.19, 265.0).to_rgb();
                t.accent_text = Lch::new(0.98, 0.01, 265.0).to_rgb();
                t.classes = even(0.82, 0.085);
                t.folder_h = 250.0;
                t.folder_c = 0.006;
                t.folder_l = 0.975;
                t.folder_step = -0.012;
                t.header_l = 0.90;
                t.header_step = -0.02;
                t.style = Style {
                    surface: Surface::Flat,
                    gutter: true,
                    header: Header::Tab,
                    label: Label::TwoLine,
                    select: Select::Outline,
                    tabs: Tabs::Underline,
                    hints: Hints::Chips,
                    bars: Bars::Eighths,
                    rest_glyph: "·",
                    bold_names: true,
                    ..Style::default()
                };
                t
            }
            Look::Quiet => {
                let mut t = Theme::grey_ui(0x26282b);
                t.classes = quiet(true);
                t.folder_l = 0.23;
                t.folder_step = -0.01;
                t.header_l = 0.30;
                t.header_step = -0.02;
                t.accent = Lch::new(0.80, 0.14, 60.0).to_rgb();
                t.style = Style {
                    surface: Surface::Flat,
                    gutter: true,
                    header: Header::Rule,
                    label: Label::NameOnly,
                    select: Select::Invert,
                    tabs: Tabs::Underline,
                    hints: Hints::Plain,
                    bars: Bars::Mono,
                    rest_glyph: " ",
                    bold_names: false,
                    ..Style::default()
                };
                t
            }
        }
    }

    /// True when output is limited to the terminal's 16 colours.
    pub fn ansi_on(&self) -> bool {
        matches!(self.palette, Palette::Ansi16 | Palette::Mono)
    }

    /// Black and white from the terminal's palette: white tiles, grey for
    /// caches and system files, black text, the terminal's background around.
    pub fn ansi_mono(surface: Surface) -> Theme {
        use sonokai::*;
        let mut t = Theme::ansi(surface);
        let (w, g) = (Lch::from_rgb(FG), Lch::from_rgb(GREY));
        t.classes = [w, w, w, w, w, w, w, w, g, g, g];
        t.accent = FG;
        t.good = FG;
        t.warn = FG;
        t.error = FG;
        t.palette = Palette::Mono;
        t
    }

    pub fn is_dark(&self) -> bool {
        self.dark
    }

    /// Hue of each file class, spread around the wheel.
    pub fn class_hue(class: FileClass) -> f64 {
        match class {
            FileClass::Video => 32.0,
            FileClass::Image => 335.0,
            FileClass::Audio => 298.0,
            FileClass::Archive => 72.0,
            FileClass::Code => 150.0,
            FileClass::Document => 238.0,
            FileClass::Executable => 268.0,
            FileClass::Data => 110.0,
            FileClass::Cache => 195.0,
            FileClass::System => 255.0,
            FileClass::Other | FileClass::Folder => 262.0,
        }
    }

    /// Base colour of a file tile.
    pub fn class_lch(&self, class: FileClass) -> Lch {
        match class {
            FileClass::Folder => self.closed_folder(),
            c => self.classes[c as usize],
        }
    }

    /// A folder too small to open: a muted cushion.
    pub fn closed_folder(&self) -> Lch {
        if self.style.by_kind {
            return self
                .kind_folder
                .unwrap_or(Lch::new(self.folder_l + 0.16, self.folder_c * 1.6, self.folder_h));
        }
        let l = if self.dark { 0.50 } else { 0.74 };
        Lch::new(l, self.folder_c.max(0.02) * 1.5, self.folder_h)
    }

    /// The body of an open folder at `depth`: what shows between and around children.
    pub fn folder_body(&self, depth: u16) -> Lch {
        let d = depth.min(6) as f64;
        Lch::new(self.folder_l + self.folder_step * d, self.folder_c, self.folder_h)
    }

    /// The header band of an open folder at `depth`.
    pub fn folder_header(&self, depth: u16) -> Lch {
        let d = depth.min(6) as f64;
        Lch::new(self.header_l + self.header_step * d, self.folder_c * 1.6, self.folder_h)
    }

    /// Text colour that reads on `bg`.
    pub fn text_on(&self, bg: Rgb) -> Rgb {
        // In 16 colours the grey bands take black text too.
        let light = if self.ansi_on() { 0.55 } else { 0.62 };
        if bg.lightness() > light {
            self.ink_dark
        } else {
            self.ink_light
        }
    }

    /// Secondary text (sizes) on `bg`.
    pub fn subtext_on(&self, bg: Rgb) -> Rgb {
        if self.ansi_on() {
            // No in-between shades: black on light tiles, the palette's grey on dark.
            return if bg.lightness() > 0.55 {
                self.ink_dark
            } else {
                sonokai::GREY
            };
        }
        if bg.lightness() > 0.62 {
            self.ink_dark.mix(bg, 0.3)
        } else {
            self.ink_light.mix(bg, 0.25)
        }
    }

    /// A tile pushed into the background by a filter or colour mode.
    pub fn dimmed(&self) -> Lch {
        if self.dark {
            Lch::new(0.30, 0.012, 262.0)
        } else {
            Lch::new(0.86, 0.01, 262.0)
        }
    }

    /// Age heat: 0 = changed today (warm), 1 = untouched for years (cold).
    pub fn age_lch(&self, coldness: f64) -> Lch {
        let t = coldness.clamp(0.0, 1.0);
        let h = 70.0 + t * (250.0 - 70.0);
        let c = 0.14 - 0.05 * t;
        Lch::new(self.tile_l - 0.08 * t, c, h)
    }

    pub fn depth_lch(&self, depth: u16) -> Lch {
        let d = depth.min(8) as f64;
        Lch::new(self.tile_l - 0.045 * d, 0.09, 225.0 + 12.0 * d)
    }
}
