//! What the terminal can show (plan, section 6.4), found once at start-up:
//! its colours from `COLORTERM`, `TERM` and `NO_COLOR`, and whether it has
//! more than ASCII.

use tss_config::{Colour, ColourMode, Glyphs, OverSsh};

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
    let palette = match (colour, mode) {
        (Colour::Never, _) => Palette::None,
        (_, ColourMode::Auto) => found.palette,
        (_, ColourMode::Sixteen) => Palette::Ansi16,
        (_, ColourMode::Fixed256) => Palette::Fixed256,
        (_, ColourMode::Truecolor) => Palette::Rgb,
    };
    let ascii = match glyphs {
        Glyphs::Auto => found.ascii,
        Glyphs::Unicode => false,
        Glyphs::Ascii => true,
    };
    Terminal {
        palette,
        ascii,
        colours: None,
    }
}

/// Terminals that show every colour and name themselves in `TERM`, alone
/// or after `xterm-`: `ssh` passes `TERM` on but not `COLORTERM`.
const EVERY_COLOUR: &[&str] = &["alacritty", "contour", "foot", "ghostty", "kitty", "rio", "wezterm"];

/// Whether the terminal is on another machine: as `set` says, or as `sshd`
/// does, in the environment of whoever logs in. `sudo` drops what it says,
/// and tmux keeps it from when a pane was opened, hence the setting.
pub fn over_ssh(vars: impl Fn(&str) -> Option<String>, set: OverSsh) -> bool {
    match set {
        OverSsh::Yes => true,
        OverSsh::No => false,
        OverSsh::Auto => ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
            .iter()
            .any(|name| vars(name).is_some_and(|v| !v.is_empty())),
    }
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
    } else if term.contains("direct") || term.split('-').any(|part| EVERY_COLOUR.contains(&part)) {
        Palette::Rgb
    } else {
        Palette::Ansi16
    };
    // No terminal can say whether its font has braille, so tss draws ASCII
    // by itself only on the Linux text console.
    Terminal {
        palette,
        ascii: term == "linux",
        colours: None,
    }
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
    fn terminals_known_for_every_colour_have_them_by_name_as_ssh_passes_on_no_colorterm() {
        // Arrange: each as its own documentation has it set TERM.
        let every_colour = [
            "xterm-ghostty",
            "xterm-kitty",
            "wezterm",
            "alacritty",
            "alacritty-direct",
            "foot",
            "foot-extra",
            "contour",
            "rio",
        ];
        // Not ones only named alike, nor the plain ones.
        let others = [
            ("xterm", Palette::Ansi16),
            ("footpath", Palette::Ansi16),
            ("tmux-256color", Palette::Fixed256),
        ];

        // Act
        let wrong: Vec<(&str, Palette)> = every_colour
            .iter()
            .map(|&term| (term, Palette::Rgb))
            .chain(others)
            .filter(|&(term, palette)| with(&[("TERM", term)]).palette != palette)
            .collect();

        // Assert
        assert!(wrong.is_empty(), "not found out: {wrong:?}");
        assert_eq!(
            with(&[("TERM", "xterm-kitty"), ("NO_COLOR", "1")]).palette,
            Palette::None
        );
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
        let never = choose(|_| None, Colour::Never, ColourMode::Truecolor, Glyphs::Auto);

        // Assert: `never` wins over a colour count given too.
        assert_eq!(plain.palette, Palette::None);
        assert_eq!(always.palette, Palette::Fixed256);
        assert_eq!((forced.palette, forced.ascii), (Palette::Ansi16, true));
        assert_eq!(never.palette, Palette::None);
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
