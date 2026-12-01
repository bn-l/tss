//! Colour in OKLab and OKLCH, perceptual spaces where changing lightness does
//! not shift hue. Everything is computed there and converted to sRGB at the end.

use ratatui::style::Color;

/// An sRGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn hex(v: u32) -> Rgb {
        Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    pub fn to_color(self) -> Color {
        Color::Rgb(self.0, self.1, self.2)
    }

    /// Mixes towards `o` by `t` (0 keeps self, 1 gives `o`), in OKLab.
    pub fn mix(self, o: Rgb, t: f64) -> Rgb {
        let a = Lab::from_rgb(self);
        let b = Lab::from_rgb(o);
        Lab {
            l: a.l + (b.l - a.l) * t,
            a: a.a + (b.a - a.a) * t,
            b: a.b + (b.b - a.b) * t,
        }
        .to_rgb()
    }

    /// Adds `dl` to OKLab lightness.
    pub fn lighten(self, dl: f64) -> Rgb {
        let mut c = Lab::from_rgb(self);
        c.l = (c.l + dl).clamp(0.0, 1.0);
        c.to_rgb()
    }

    /// Straight blend in sRGB: cheap, for large areas such as a spotlight.
    pub fn lerp(self, o: Rgb, t: f64) -> Rgb {
        let f = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * t).round() as u8;
        Rgb(f(self.0, o.0), f(self.1, o.1), f(self.2, o.2))
    }

    pub fn lightness(self) -> f64 {
        Lab::from_rgb(self).l
    }
}

/// A colour in OKLab.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lab {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

/// A colour in OKLCH: lightness 0–1, chroma about 0–0.37, hue in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lch {
    pub l: f64,
    pub c: f64,
    pub h: f64,
}

impl Lch {
    pub const fn new(l: f64, c: f64, h: f64) -> Lch {
        Lch { l, c, h }
    }

    pub fn from_rgb(c: Rgb) -> Lch {
        let lab = Lab::from_rgb(c);
        Lch {
            l: lab.l,
            c: lab.a.hypot(lab.b),
            h: lab.b.atan2(lab.a).to_degrees().rem_euclid(360.0),
        }
    }

    pub fn to_lab(self) -> Lab {
        let r = self.h.to_radians();
        Lab {
            l: self.l,
            a: self.c * r.cos(),
            b: self.c * r.sin(),
        }
    }

    /// Converts to sRGB, lowering chroma until the colour fits the gamut.
    pub fn to_rgb(self) -> Rgb {
        let mut c = self;
        for _ in 0..24 {
            if let Some(rgb) = c.to_lab().to_rgb_checked() {
                return rgb;
            }
            c.c *= 0.85;
        }
        c.to_lab().to_rgb()
    }

    pub fn with_l(self, l: f64) -> Lch {
        Lch {
            l: l.clamp(0.0, 1.0),
            ..self
        }
    }

    pub fn with_c(self, c: f64) -> Lch {
        Lch { c: c.max(0.0), ..self }
    }
}

impl Lab {
    pub fn from_rgb(c: Rgb) -> Lab {
        let lin = |v: u8| {
            let v = v as f64 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let (r, g, b) = (lin(c.0), lin(c.1), lin(c.2));
        let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
        let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
        let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
        Lab {
            l: 0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s,
            a: 1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s,
            b: 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s,
        }
    }

    fn linear(self) -> (f64, f64, f64) {
        let l = (self.l + 0.396_337_777_4 * self.a + 0.215_803_757_3 * self.b).powi(3);
        let m = (self.l - 0.105_561_345_8 * self.a - 0.063_854_172_8 * self.b).powi(3);
        let s = (self.l - 0.089_484_177_5 * self.a - 1.291_485_548 * self.b).powi(3);
        (
            4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
            -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
            -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701 * s,
        )
    }

    fn to_rgb_checked(self) -> Option<Rgb> {
        let (r, g, b) = self.linear();
        let ok = |v: f64| (-0.0005..=1.0005).contains(&v);
        (ok(r) && ok(g) && ok(b)).then(|| encode(r, g, b))
    }

    /// Converts to sRGB, clipping anything out of gamut.
    pub fn to_rgb(self) -> Rgb {
        let (r, g, b) = self.linear();
        encode(r, g, b)
    }
}

fn encode(r: f64, g: f64, b: f64) -> Rgb {
    let f = |v: f64| {
        let v = v.clamp(0.0, 1.0);
        let v = if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (v * 255.0).round() as u8
    };
    Rgb(f(r), f(g), f(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_round_trips_through_oklab() {
        // Arrange
        let colours = [Rgb(0, 0, 0), Rgb(255, 255, 255), Rgb(200, 30, 90), Rgb(18, 160, 220)];

        // Act
        let back: Vec<Rgb> = colours.iter().map(|&c| Lab::from_rgb(c).to_rgb()).collect();

        // Assert
        assert_eq!(back, colours);
    }

    #[test]
    fn out_of_gamut_colours_lose_chroma_not_hue() {
        // Arrange
        let loud = Lch::new(0.7, 0.4, 140.0);

        // Act
        let rgb = loud.to_rgb();

        // Assert: still green, not clipped to some other hue.
        assert!(rgb.1 > rgb.0 && rgb.1 > rgb.2, "{rgb:?}");
    }
}
