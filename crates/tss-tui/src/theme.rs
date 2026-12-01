//! Themes. Every colour is chosen in OKLCH: file classes share one lightness
//! and chroma and differ only in hue, so no class looks more important.

use tss_model::FileClass;
use tss_model::analysis::Safety;

use crate::color::{Lch, Rgb};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ThemeName {
    #[default]
    Dark,
    Light,
}

/// A palette for one terminal background.
#[derive(Clone, Debug)]
pub struct Theme {
    pub name: ThemeName,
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
    /// Lightness and chroma shared by file tiles.
    pub tile_l: f64,
    pub tile_c: f64,
    /// Folder body and header colours by depth.
    folder_h: f64,
    folder_l: f64,
    dark: bool,
}

impl Theme {
    pub fn new(name: ThemeName) -> Theme {
        match name {
            ThemeName::Dark => Theme {
                name,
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
                folder_h: 262.0,
                folder_l: 0.27,
                dark: true,
            },
            ThemeName::Light => Theme {
                name,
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
                folder_h: 262.0,
                folder_l: 0.86,
                dark: false,
            },
        }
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
            FileClass::Other => Lch::new(self.tile_l - 0.06, 0.02, 262.0),
            FileClass::System => Lch::new(self.tile_l - 0.04, 0.05, 255.0),
            FileClass::Folder => self.closed_folder(),
            c => Lch::new(self.tile_l, self.tile_c, Self::class_hue(c)),
        }
    }

    /// A folder too small to open: a muted slate cushion.
    pub fn closed_folder(&self) -> Lch {
        let l = if self.dark { 0.50 } else { 0.74 };
        Lch::new(l, 0.035, self.folder_h)
    }

    /// The body of an open folder at `depth`: what shows between and around children.
    pub fn folder_body(&self, depth: u16) -> Lch {
        let d = depth.min(6) as f64;
        let l = if self.dark {
            self.folder_l - 0.02 * d
        } else {
            self.folder_l - 0.035 * d
        };
        Lch::new(l, 0.02, self.folder_h)
    }

    /// The header band of an open folder at `depth`.
    pub fn folder_header(&self, depth: u16) -> Lch {
        let d = depth.min(6) as f64;
        let l = if self.dark { 0.38 - 0.025 * d } else { 0.78 - 0.035 * d };
        Lch::new(l, 0.035, self.folder_h)
    }

    /// Text colour that reads on `bg`.
    pub fn text_on(&self, bg: Rgb) -> Rgb {
        if bg.lightness() > 0.62 {
            Lch::new(0.18, 0.02, 265.0).to_rgb()
        } else {
            Lch::new(0.95, 0.01, 265.0).to_rgb()
        }
    }

    /// Secondary text (sizes) on `bg`.
    pub fn subtext_on(&self, bg: Rgb) -> Rgb {
        if bg.lightness() > 0.62 {
            Lch::new(0.32, 0.03, 265.0).to_rgb()
        } else {
            Lch::new(0.80, 0.02, 265.0).to_rgb()
        }
    }

    pub fn safety_lch(&self, s: Safety) -> Lch {
        let l = self.tile_l;
        match s {
            Safety::Safe => Lch::new(l, 0.13, 150.0),
            Safety::Regenerable => Lch::new(l, 0.11, 200.0),
            Safety::Review => Lch::new(l, 0.13, 75.0),
            Safety::Manual => Lch::new(l, 0.08, 290.0),
            Safety::Protected => Lch::new(l - 0.1, 0.01, 262.0),
        }
    }

    pub fn safety_rgb(&self, s: Safety) -> Rgb {
        self.safety_lch(s).with_l(if self.dark { 0.80 } else { 0.55 }).to_rgb()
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
