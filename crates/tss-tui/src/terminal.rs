//! What the terminal can show (plan, section 6.4), found once at start-up:
//! its colours from `COLORTERM`, `TERM` and `NO_COLOR`, whether it has more
//! than ASCII, and its cells' shape, for the treemap's sums.

use tss_config::{Colour, ColourMode, Glyphs};

use crate::theme::{Palette, Terminal};

/// What the terminal can show: what the environment says, unless the
/// settings say otherwise. `vars` looks a variable up, so tests can give
/// their own.
pub fn choose(vars: impl Fn(&str) -> Option<String>, colour: Colour, mode: ColourMode, glyphs: Glyphs) -> Terminal {
    let ignore_no_color = colour == Colour::Always;
    let found = detect(|name| {
        if ignore_no_color && name == "NO_COLOR" {
            None
        } else {
            vars(name)
        }
    });
    let palette = match mode {
        ColourMode::Auto => found.palette,
        ColourMode::Sixteen => Palette::Ansi16,
        ColourMode::Fixed256 => Palette::Fixed256,
        ColourMode::Truecolor => Palette::Rgb,
    };
    let ascii = match glyphs {
        Glyphs::Auto => found.ascii,
        Glyphs::Unicode => false,
        Glyphs::Ascii => true,
    };
    Terminal { palette, ascii }
}

/// What the environment says the terminal can show.
pub fn detect(vars: impl Fn(&str) -> Option<String>) -> Terminal {
    let set = |name: &str| vars(name).filter(|v| !v.is_empty());
    let term = set("TERM").unwrap_or_default();
    let palette = if set("NO_COLOR").is_some() || term == "dumb" {
        Palette::None
    } else if set("COLORTERM").is_some_and(|c| c == "truecolor" || c == "24bit") {
        Palette::Rgb
    } else if term.contains("256color") {
        Palette::Fixed256
    } else if term.contains("direct") {
        Palette::Rgb
    } else {
        Palette::Ansi16
    };
    // No terminal can say whether its font has braille, so tss draws ASCII
    // by itself only on the Linux text console.
    Terminal {
        palette,
        ascii: term == "linux",
    }
}

/// A subcell's height over its width, in pixels, from the terminal's own
/// sizes if it gives them; else from the usual cell of about 2.1 to 1.
pub fn aspect() -> f64 {
    crossterm::terminal::window_size()
        .ok()
        .filter(|w| w.width > 0 && w.height > 0 && w.columns > 0 && w.rows > 0)
        .map_or(2.1, |w| {
            (f64::from(w.height) / f64::from(w.rows)) / (f64::from(w.width) / f64::from(w.columns))
        })
        / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(vars: &[(&str, &str)]) -> Terminal {
        let vars: Vec<(String, String)> = vars.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        detect(move |name| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()))
    }

    #[test]
    fn the_environment_decides_the_colours_and_no_color_wins() {
        // Act
        let truecolor = with(&[("TERM", "xterm-ghostty"), ("COLORTERM", "truecolor")]);
        let fixed = with(&[("TERM", "xterm-256color")]);
        let sixteen = with(&[("TERM", "xterm")]);
        let none = with(&[
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("NO_COLOR", "1"),
        ]);
        let console = with(&[("TERM", "linux")]);

        // Assert
        assert_eq!(truecolor.palette, Palette::Rgb);
        assert_eq!(fixed.palette, Palette::Fixed256);
        assert_eq!(sixteen.palette, Palette::Ansi16);
        assert_eq!(none.palette, Palette::None);
        assert!(console.ascii && !sixteen.ascii);
    }

    #[test]
    fn the_settings_beat_what_the_environment_says() {
        // Arrange
        let env = |name: &str| match name {
            "TERM" => Some("xterm-256color".to_owned()),
            "NO_COLOR" => Some("1".to_owned()),
            _ => None,
        };

        // Act
        let plain = choose(env, Colour::Auto, ColourMode::Auto, Glyphs::Auto);
        let always = choose(env, Colour::Always, ColourMode::Auto, Glyphs::Auto);
        let forced = choose(env, Colour::Always, ColourMode::Sixteen, Glyphs::Ascii);

        // Assert
        assert_eq!(plain.palette, Palette::None);
        assert_eq!(always.palette, Palette::Fixed256);
        assert_eq!((forced.palette, forced.ascii), (Palette::Ansi16, true));
    }

    #[test]
    fn an_empty_no_color_is_no_no_color() {
        // Act, assert: the NO_COLOR convention asks for a value.
        assert_eq!(
            with(&[("TERM", "xterm-256color"), ("NO_COLOR", "")]).palette,
            Palette::Fixed256
        );
    }
}
