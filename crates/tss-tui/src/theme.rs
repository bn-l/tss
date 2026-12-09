//! tss's theme (plan, section 7.4), as the playground's `accepted` and
//! `accepted-fallbacks` pages draw it, in whatever the terminal can show.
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
//!
//! xtask's `look` test checks every value of the Dark theme against the
//! playground's `Theme::for_terminal`, for every look in every terminal.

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

/// What the user chose in the options (plan, section 8.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Look {
    pub ncdu: NcduBars,
    pub scheme: ColourScheme,
}

/// The Light theme's background where the terminal gives none that is
/// light, and its text where the terminal's doesn't read on it: near
/// white and near black, a little blue, as the playground's light looks.
const PAPER: Lch = Lch::new(0.97, 0.006, 265.0);
const INK: Lch = Lch::new(0.24, 0.02, 265.0);

/// The least chroma a colour has on the Light theme's background, so it
/// still reads as a colour once darkened.
const LIGHT_CHROMA: f64 = 0.08;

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
    /// A folder's colour.
    pub folder: Lch,
    /// The ncdu rows' colours, folders then files, when they don't follow
    /// the file types.
    pub list_kind: Option<(Lch, Lch)>,
    pub bars: Bars,
    pub palette: Palette,
    pub ascii: bool,
}

impl Theme {
    /// The theme for `look`, as `terminal` can show it.
    pub fn new(look: Look, terminal: Terminal) -> Theme {
        use sonokai::*;
        let purple = look.ncdu != NcduBars::Type;
        let mut t = Theme::chosen(look, purple);
        if look.scheme == ColourScheme::Light && terminal.themed() {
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
    /// that far would be grey, so a colour has at least [`LIGHT_CHROMA`].
    fn on_light(self, own: Option<Colours>) -> Theme {
        let ground = own
            .map(|c| Lch::from_rgb(c.background))
            .filter(|g| g.l >= 0.75)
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
            error: mirror_rgb(self.error),
            good: mirror_rgb(self.good),
            warn: mirror_rgb(self.warn),
            classes: self.classes.map(mirror),
            folder: mirror(self.folder),
            list_kind: self.list_kind.map(|(folders, files)| (mirror(folders), mirror(files))),
            ..self
        }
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
