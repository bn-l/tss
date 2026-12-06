//! tss's one theme (plan, section 7.4), as the playground's `accepted` and
//! `accepted-fallbacks` pages draw it, in whatever the terminal can show.
//!
//! The interface is in Sonokai, the terminal's own colours. The tree's
//! colours and the ncdu bars are the user's choice ([`Look`]); when both are
//! purple, the accent is the lavender too, so the whole app is purple. In 16
//! colours, or ASCII, the map is drawn with lines between its tiles instead
//! of the fine bevel; without colour there is no map at all.
//!
//! xtask's `look` test checks every value here against the playground's
//! `Theme::for_terminal`, for every look in every terminal.

pub use tss_config::{Mode, NcduBars, TreeColours};
use tss_filter::FileClass;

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
    /// No colour: the terminal's own text and background, with what is
    /// chosen in reverse video.
    None,
}

/// What the terminal can show (plan, section 6.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Terminal {
    pub palette: Palette,
    /// No braille, box lines or symbols: ASCII, and the half and full blocks
    /// every console font has.
    pub ascii: bool,
}

impl Terminal {
    /// Whether the Tree can be shown: without colour its tiles can't be told
    /// apart.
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

/// What the user chose in the options (plan, section 8.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Look {
    pub mode: Mode,
    pub tree: TreeColours,
    pub ncdu: NcduBars,
}

/// How the ncdu bars are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bars {
    /// Braille, eight steps a cell, lit from the middle out.
    Braille,
    /// ncdu's `#`.
    Classic,
}

/// Sonokai, the terminal theme tss takes its interface colours from.
pub mod sonokai {
    use crate::color::Rgb;

    pub const BLACK: Rgb = Rgb::hex(0x18_1819);
    pub const BG_DIM: Rgb = Rgb::hex(0x22_2327);
    pub const BG0: Rgb = Rgb::hex(0x2c_2e34);
    pub const BG1: Rgb = Rgb::hex(0x33_353f);
    pub const BG4: Rgb = Rgb::hex(0x41_4550);
    pub const FG: Rgb = Rgb::hex(0xe2_e2e3);
    pub const RED: Rgb = Rgb::hex(0xfc_5d7c);
    pub const ORANGE: Rgb = Rgb::hex(0xf3_9660);
    pub const YELLOW: Rgb = Rgb::hex(0xe7_c664);
    pub const GREEN: Rgb = Rgb::hex(0x9e_d072);
    pub const BLUE: Rgb = Rgb::hex(0x76_cce0);
    pub const PURPLE: Rgb = Rgb::hex(0xb3_9df3);
    pub const GREY: Rgb = Rgb::hex(0x7f_8490);
}

/// The colours and choices one frame is drawn with.
#[derive(Clone, Debug, PartialEq)]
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
    /// Each file class's colour, in [`FileClass::FILES`] order.
    pub classes: [Lch; 11],
    /// Open folders' ground: hue, chroma, lightness at depth 0, and the
    /// change per level.
    pub folder_h: f64,
    pub folder_c: f64,
    pub folder_l: f64,
    pub folder_step: f64,
    /// Open folders' title bars: lightness at depth 0, change per level.
    pub header_l: f64,
    pub header_step: f64,
    /// Every closed folder's colour, with the purple tree.
    pub kind_folder: Option<Lch>,
    /// The ncdu rows' colours, folders then files, when they don't follow
    /// the file types.
    pub list_kind: Option<(Lch, Lch)>,
    /// Text on light and on dark tiles.
    pub ink_dark: Rgb,
    pub ink_light: Rgb,
    /// Closed folders and files coloured by kind, SpaceSniffer's way, each
    /// level `level_contrast` darker.
    pub by_kind: bool,
    pub level_contrast: f64,
    pub bars: Bars,
    /// The map drawn with ASCII lines between its tiles, where the fine
    /// bevel's shades or blocks can't be shown.
    pub lines: bool,
    pub palette: Palette,
    pub ascii: bool,
}

impl Theme {
    /// How far Spotlight pulls every tile but the selected one towards the
    /// background.
    pub const SPOTLIGHT: f64 = 0.55;
    /// The fine bevel: lightness added along each tile's top and left, and
    /// taken off along its bottom and right.
    pub const BEVEL_LIGHT: f64 = 0.09;
    pub const BEVEL_DARK: f64 = 0.09;
    /// How much lighter than their tile the small items' dots are.
    pub const REST_DOTS: f64 = 0.06;
    /// A folder folded by the memory limit is hatched: every
    /// `HATCH_EVERY`th diagonal of pixels across it this much darker
    /// (plan, section 5.6).
    pub const HATCH: f64 = 0.07;
    pub const HATCH_EVERY: i32 = 8;
    /// The dots of the small items' tile.
    pub const REST_GLYPH: &str = "⠿";

    /// The theme for `look`, as `terminal` can show it.
    pub fn new(look: Look, terminal: Terminal) -> Theme {
        use sonokai::*;
        let mut t = Theme::chosen(look);
        let term = terminal.in_mode(look.mode);
        let few = matches!(term.palette, Palette::Ansi16 | Palette::None);
        t.lines = term.ascii || few;
        if term.ascii || term.palette == Palette::None {
            t.bars = Bars::Classic;
        }
        if few {
            // Stand-ins for the terminal's own colours, which go out as
            // palette numbers. Sonokai's bright magenta is its magenta, so
            // purple files are the terminal's white. There is one grey, for
            // secondary text.
            let c = Lch::from_rgb;
            (t.panel, t.chrome, t.chrome_hi, t.dim, t.faint) = (BG0, BG0, BLACK, GREY, GREY);
            (t.header_l, t.header_step, t.folder_step, t.folder_c) = (c(GREY).l, 0.0, 0.0, 0.0);
            t.level_contrast = 0.0;
            t.classes = match look.tree {
                TreeColours::Purple => [c(FG); 11],
                TreeColours::Type => [
                    RED, PURPLE, PURPLE, YELLOW, GREEN, BLUE, ORANGE, GREEN, GREY, GREY, GREY,
                ]
                .map(c),
            };
            if look.tree == TreeColours::Purple {
                t.kind_folder = Some(c(PURPLE));
            }
            if look.ncdu == NcduBars::Purple {
                t.list_kind = Some((c(PURPLE), c(PURPLE)));
            }
            let both = look.tree == TreeColours::Purple && look.ncdu == NcduBars::Purple;
            t.accent = if both { PURPLE } else { YELLOW };
        }
        t.palette = term.palette;
        t.ascii = term.ascii;
        t
    }

    /// The look in full colour.
    fn chosen(look: Look) -> Theme {
        let mut t = Theme::interface();
        let purple = t.classes[FileClass::Audio as usize];
        let lavender = Lch::new(0.86, 0.04, purple.h);
        if look.tree == TreeColours::Purple {
            t.classes = [lavender; 11];
            t.kind_folder = Some(purple);
            t.by_kind = true;
            t.level_contrast = 0.03;
        }
        t.bars = match look.ncdu {
            NcduBars::Classic => Bars::Classic,
            NcduBars::Purple | NcduBars::Type => Bars::Braille,
        };
        if look.ncdu == NcduBars::Purple {
            t.list_kind = Some((lavender, lavender));
        }
        if look.tree == TreeColours::Purple && look.ncdu == NcduBars::Purple {
            t.accent = lavender.to_rgb();
            t.accent_text = sonokai::BLACK;
        }
        t
    }

    /// Sonokai's interface, with tiles of one lightness and chroma in a hue
    /// for each file type, and open folders shaded from the background.
    fn interface() -> Theme {
        use sonokai::*;
        let bg = Lch::from_rgb(BG0);
        // The studies set folders' lightness against a darker background;
        // it moves with the background's.
        let shift = |l: f64| l - Lch::new(0.17, 0.012, 265.0).to_rgb().lightness() + BG0.lightness();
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
            classes: FileClass::FILES.map(|class| match class {
                FileClass::Other => Lch::new(0.70 - 0.06, 0.02, 262.0),
                FileClass::System => Lch::new(0.70 - 0.04, 0.105 * 0.45, 255.0),
                c => Lch::new(0.70, 0.105, class_hue(c)),
            }),
            folder_h: bg.h,
            folder_c: bg.c,
            folder_l: shift(0.27),
            folder_step: -0.02,
            header_l: shift(0.38),
            header_step: -0.025,
            kind_folder: None,
            list_kind: None,
            ink_dark: BLACK,
            ink_light: FG,
            by_kind: false,
            level_contrast: 0.0,
            bars: Bars::Braille,
            lines: false,
            palette: Palette::Rgb,
            ascii: false,
        }
    }

    /// True when output is limited to the terminal's 16 colours.
    pub fn ansi(&self) -> bool {
        self.palette == Palette::Ansi16
    }

    /// The colour of a tile of `class`.
    pub fn class_lch(&self, class: FileClass) -> Lch {
        match class {
            FileClass::Folder => self.closed_folder(),
            c => self.classes[c as usize],
        }
    }

    /// A folder too small to open.
    pub fn closed_folder(&self) -> Lch {
        if self.by_kind {
            return self
                .kind_folder
                .unwrap_or(Lch::new(self.folder_l + 0.16, self.folder_c * 1.6, self.folder_h));
        }
        Lch::new(0.50, self.folder_c.max(0.02) * 1.5, self.folder_h)
    }

    /// The ground of an open folder at `depth`, between and around its
    /// children.
    pub fn folder_body(&self, depth: u16) -> Lch {
        let d = f64::from(depth.min(6));
        Lch::new(self.folder_l + self.folder_step * d, self.folder_c, self.folder_h)
    }

    /// The title bar of an open folder at `depth`.
    pub fn folder_header(&self, depth: u16) -> Lch {
        let d = f64::from(depth.min(6));
        Lch::new(self.header_l + self.header_step * d, self.folder_c * 1.6, self.folder_h)
    }

    /// Text that reads on `bg`.
    pub fn text_on(&self, bg: Rgb) -> Rgb {
        // In 16 colours the grey bands take black text too.
        let light = if self.ansi() { 0.55 } else { 0.62 };
        if bg.lightness() > light {
            self.ink_dark
        } else {
            self.ink_light
        }
    }

    /// Secondary text, such as a size, on `bg`.
    pub fn subtext_on(&self, bg: Rgb) -> Rgb {
        if self.ansi() {
            // No shades between: black on light tiles, the palette's grey on dark.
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

    /// A tile a filter pushes into the background.
    pub fn dimmed(&self) -> Lch {
        Lch::new(0.30, 0.012, 262.0)
    }
}

/// The hue of each file class, spread around the wheel.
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
