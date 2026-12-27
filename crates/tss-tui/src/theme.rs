//! tss's theme (plan, section 7.4), in whatever the terminal can show.
//!
//! The interface is in Sonokai, the terminal's own colours. The ncdu bars
//! are the user's choice ([`Look`]): purple bars make the whole app purple,
//! the accent lavender too, and type-coloured bars give each file type its
//! own hue.
//!
//! The Light theme is the same look on the terminal's own light background
//! and text ([`Colours`]): the interface's shades are the background
//! darkened a step at a time, and every colour keeps its hue and chroma at
//! the lightness that sits as far from the light background as it does
//! from Sonokai's dark one.

pub use tss_config::{ColourScheme, NcduBars};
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
    /// Its own text and background, once it has said them (OSC 10 and 11):
    /// asked only for the Light theme.
    pub colours: Option<Colours>,
}

impl Terminal {
    /// Whether the theme changes anything here: with 16 colours or none,
    /// the terminal's own colours are used whatever is chosen.
    pub fn themed(&self) -> bool {
        matches!(self.palette, Palette::Rgb | Palette::Fixed256)
    }
}

/// A terminal's own text and background colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colours {
    pub text: Rgb,
    pub background: Rgb,
}

impl Colours {
    /// The background is light enough for the Light theme to take it:
    /// Auto's test.
    pub fn light(&self) -> bool {
        self.background.lightness() >= LIGHT_GROUND
    }
}

impl Look {
    /// Whether the look is drawn light on `terminal`: Light, or Auto on a
    /// terminal that says its background is light; never with 16 colours
    /// or none, where the terminal's own colours are used anyway.
    pub fn light_on(&self, terminal: &Terminal) -> bool {
        terminal.themed()
            && match self.scheme {
                ColourScheme::Light => true,
                ColourScheme::Auto => terminal.colours.is_some_and(|c| c.light()),
                ColourScheme::Dark => false,
            }
    }

    /// Whether the look needs the terminal's own colours: Light takes its
    /// background, and Auto asks whether it is light.
    pub fn needs_colours(&self, terminal: &Terminal) -> bool {
        terminal.themed() && self.scheme != ColourScheme::Dark && terminal.colours.is_none()
    }
}

/// What the user chose in the options (plan, section 8.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Look {
    pub ncdu: NcduBars,
    pub scheme: ColourScheme,
}

/// The Light theme's background where the terminal gives none that is
/// light, and its text where the terminal's doesn't read on it: near
/// white and near black, a little blue.
const PAPER: Lch = Lch::new(0.97, 0.006, 265.0);

/// The least lightness of a terminal background the Light theme takes as
/// its own: below it, it uses [`PAPER`], and Auto is Dark.
const LIGHT_GROUND: f64 = 0.75;
const INK: Lch = Lch::new(0.24, 0.02, 265.0);

/// How far a marked row with the cursor on it is mixed from the accent
/// towards the cursor's band, so the cursor shows.
const CURSOR_ON_MARK: f64 = 0.25;

/// How much lighter than the accent a marked row's ground is on the Light
/// theme: the accent mirrored is a deep purple, heavy across a whole row.
/// Its light text must still read on it, at 4.5 to 1 at least: dimmed by
/// [`MARKED_DIM`], 4.8 to 1 on a terminal's cream ground.
const MARK_LIGHTER: f64 = 0.08;

/// How far a marked row's secondary text is mixed towards its ground.
const MARKED_DIM: f64 = 0.15;

/// The least chroma a colour has on the Light theme's background, so it
/// still reads as a colour once darkened.
const LIGHT_CHROMA: f64 = 0.08;

/// How far below the Light theme's background the bars' colours are, at
/// least, and their least chroma: the bars are thin braille dots, which in
/// a mid colour read faintly on a light background, where light dots on a
/// dark one stand out.
const BAR_DEPTH: f64 = 0.68;
const BAR_CHROMA: f64 = 0.14;

/// How far the Light theme's unlit braille dots are mixed towards its
/// background: further than Dark's, so the lit dots stand out.
const LIGHT_UNLIT: f64 = 0.92;

/// How one list row is drawn ([`Theme::row`]): its ground and its inks.
/// On an inverted row, a marked one, everything is in its text colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowLook {
    pub bg: Rgb,
    pub text: Rgb,
    pub dim: Rgb,
    pub faint: Rgb,
    pub inverted: bool,
}

impl RowLook {
    /// The same, a step fainter if the row's item is `going`: being
    /// deleted or replaced, or waiting to be.
    pub fn going(self, going: bool) -> RowLook {
        match going {
            true => RowLook {
                text: self.dim,
                dim: self.faint,
                ..self
            },
            false => self,
        }
    }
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
    /// The ground of a marked row, drawn inverted ([`Theme::row`]), its
    /// text in [`Theme::accent_text`].
    pub mark: Rgb,
    pub error: Rgb,
    pub good: Rgb,
    pub warn: Rgb,
    /// Each file class's colour, in [`FileClass::FILES`] order.
    pub classes: [Lch; 11],
    /// A folder's colour.
    pub folder: Lch,
    /// The ncdu rows' colours, folders then files, when they don't follow
    /// the file types.
    pub list_kind: Option<(Lch, Lch)>,
    pub bars: Bars,
    /// The colour of ncdu's `#` bars.
    pub classic_bar: Rgb,
    /// How far a braille bar's unlit dots are mixed towards the background.
    pub unlit: f64,
    pub palette: Palette,
    pub ascii: bool,
}

impl Theme {
    /// The theme for `look`, as `terminal` can show it.
    pub fn new(look: Look, terminal: Terminal) -> Theme {
        use sonokai::*;
        let purple = look.ncdu != NcduBars::Type;
        let mut t = Theme::chosen(look, purple);
        if look.light_on(&terminal) {
            t = t.on_light(terminal.colours);
        }
        let few = matches!(terminal.palette, Palette::Ansi16 | Palette::None);
        if terminal.ascii || terminal.palette == Palette::None {
            t.bars = Bars::Classic;
        }
        if few {
            // Stand-ins for the terminal's own colours, which go out as
            // palette numbers. Sonokai's bright magenta is its magenta, so
            // purple files are the terminal's white. There is one grey, for
            // secondary text.
            let c = Lch::from_rgb;
            (t.panel, t.chrome, t.chrome_hi, t.dim, t.faint) = (BG0, BG0, BLACK, GREY, GREY);
            t.classic_bar = GREY;
            t.classes = if purple {
                [c(FG); 11]
            } else {
                [
                    RED, PURPLE, PURPLE, YELLOW, GREEN, BLUE, ORANGE, GREEN, GREY, GREY, GREY,
                ]
                .map(c)
            };
            t.folder = if purple {
                c(PURPLE)
            } else {
                Lch::new(0.50, 0.03, Lch::from_rgb(BG0).h)
            };
            if look.ncdu == NcduBars::Purple {
                t.list_kind = Some((c(PURPLE), c(PURPLE)));
            }
            t.accent = if look.ncdu == NcduBars::Purple { PURPLE } else { YELLOW };
        }
        t.palette = terminal.palette;
        t.ascii = terminal.ascii;
        t
    }

    /// The look in full colour: `purple` files and folders, or each file
    /// type its own hue.
    fn chosen(look: Look, purple: bool) -> Theme {
        let mut t = Theme::interface();
        let violet = t.classes[FileClass::Audio as usize];
        let lavender = Lch::new(0.86, 0.04, violet.h);
        if purple {
            t.classes = [lavender; 11];
            t.folder = violet;
        }
        t.bars = match look.ncdu {
            NcduBars::Classic => Bars::Classic,
            NcduBars::Purple | NcduBars::Type => Bars::Braille,
        };
        if look.ncdu == NcduBars::Purple {
            t.list_kind = Some((lavender, lavender));
            t.accent = lavender.to_rgb();
            t.accent_text = sonokai::BLACK;
            t.mark = t.accent;
        }
        t
    }

    /// Sonokai's interface, with files of one lightness and chroma in a hue
    /// for each file type.
    fn interface() -> Theme {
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
            mark: YELLOW,
            error: RED,
            good: GREEN,
            warn: ORANGE,
            classes: FileClass::FILES.map(|class| match class {
                FileClass::Other => Lch::new(0.70 - 0.06, 0.02, 262.0),
                FileClass::System => Lch::new(0.70 - 0.04, 0.105 * 0.45, 255.0),
                c => Lch::new(0.70, 0.105, class_hue(c)),
            }),
            folder: Lch::new(0.50, bg.c.max(0.02) * 1.5, bg.h),
            list_kind: None,
            bars: Bars::Braille,
            classic_bar: FG.mix(GREY, 0.45),
            unlit: 0.8,
            palette: Palette::Rgb,
            ascii: false,
        }
    }

    /// This look on a light background: `own`'s, the terminal's, where it
    /// is light, else [`PAPER`]. Each shade of the interface is the
    /// background darkened a step; the text is the terminal's where it reads
    /// on that, else [`INK`]; and every colour keeps its hue and chroma, at
    /// the lightness as far below the light background as it was above
    /// Sonokai's dark one. A pale colour, such as the lavender, darkened
    /// that far would be grey, so a colour has at least [`LIGHT_CHROMA`];
    /// the bars' colours go deeper ([`BAR_DEPTH`]).
    fn on_light(self, own: Option<Colours>) -> Theme {
        let ground = own
            .filter(Colours::light)
            .map(|c| Lch::from_rgb(c.background))
            .unwrap_or(PAPER);
        let bg = ground.to_rgb();
        let text = own
            .map(|c| c.text)
            .filter(|t| ground.l - t.lightness() >= 0.35)
            .unwrap_or_else(|| INK.to_rgb());
        let dark = Lch::from_rgb(sonokai::BG0).l;
        let mirror = |c: Lch| {
            let c = if c.c >= 0.03 {
                c.with_c(c.c.max(LIGHT_CHROMA))
            } else {
                c
            };
            c.with_l((ground.l - (c.l - dark)).clamp(0.2, 0.9))
        };
        let mirror_rgb = |c: Rgb| mirror(Lch::from_rgb(c)).to_rgb();
        // The colours the bars are drawn in: deeper still.
        let deep = |c: Lch| {
            let c = mirror(c);
            let c = if c.c >= 0.03 { c.with_c(c.c.max(BAR_CHROMA)) } else { c };
            c.with_l(c.l.min(ground.l - BAR_DEPTH))
        };
        let shade = |by: f64| ground.with_l(ground.l - by).to_rgb();
        Theme {
            bg,
            panel: shade(0.03),
            chrome: shade(0.07),
            chrome_hi: shade(0.13),
            text,
            dim: text.mix(bg, 0.3),
            faint: text.mix(bg, 0.5),
            accent: mirror_rgb(self.accent),
            accent_text: bg,
            mark: {
                let m = mirror(Lch::from_rgb(self.mark));
                m.with_l(m.l + MARK_LIGHTER).to_rgb()
            },
            error: mirror_rgb(self.error),
            good: mirror_rgb(self.good),
            warn: mirror_rgb(self.warn),
            classes: self.classes.map(deep),
            folder: deep(self.folder),
            list_kind: self.list_kind.map(|(folders, files)| (deep(folders), deep(files))),
            classic_bar: shade(BAR_DEPTH),
            unlit: LIGHT_UNLIT,
            ..self
        }
    }

    /// How a list row is drawn: the cursor's on a lighter band, and a
    /// marked row inverted, on the accent, where the terminal can show it
    /// ([`Theme::inverts_marks`]), a step towards the cursor's band with
    /// the cursor on it, so the cursor still shows.
    pub fn row(&self, chosen: bool, marked: bool) -> RowLook {
        if marked && self.inverts_marks() {
            let bg = if chosen {
                self.mark.mix(self.chrome_hi, CURSOR_ON_MARK)
            } else {
                self.mark
            };
            let text = self.accent_text;
            RowLook {
                bg,
                text,
                dim: text.mix(bg, MARKED_DIM),
                faint: text.mix(bg, 0.45),
                inverted: true,
            }
        } else {
            RowLook {
                bg: if chosen { self.chrome_hi } else { self.bg },
                text: self.text,
                dim: self.dim,
                faint: self.faint,
                inverted: false,
            }
        }
    }

    /// A marked row is drawn inverted: with RGB or 256 colours. With 16
    /// colours a step from the accent comes out as one of the terminal's
    /// own colours, and with none every highlight is reverse video, as the
    /// cursor's is, so there a mark is a dot beside the row.
    pub fn inverts_marks(&self) -> bool {
        matches!(self.palette, Palette::Rgb | Palette::Fixed256)
    }

    /// The colour of an item of `class`.
    pub fn class_lch(&self, class: FileClass) -> Lch {
        match class {
            FileClass::Folder => self.folder,
            c => self.classes[c as usize],
        }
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

#[cfg(test)]
mod tests;
