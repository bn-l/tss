use super::*;

/// Every look the options offer, in the Light theme.
fn light_looks() -> impl Iterator<Item = Look> {
    NcduBars::ALL.iter().map(|&ncdu| Look {
        ncdu,
        scheme: ColourScheme::Light,
    })
}

fn truecolor(colours: Option<Colours>) -> Terminal {
    Terminal {
        palette: Palette::Rgb,
        ascii: false,
        colours,
    }
}

/// Solarized Light's background and text: a tinted light background, and
/// text of low contrast that still reads.
const SOLARIZED: Colours = Colours {
    text: Rgb(0x65, 0x7b, 0x83),
    background: Rgb(0xfd, 0xf6, 0xe3),
};

#[test]
fn light_takes_the_terminals_background_and_text_and_every_colour_reads_on_it() {
    for look in light_looks() {
        // Act
        let th = Theme::new(look, truecolor(Some(SOLARIZED)));

        // Assert
        let bg = th.bg.lightness();
        assert_eq!((th.bg, th.text), (SOLARIZED.background, SOLARIZED.text), "{look:?}");
        let shades = [th.panel, th.chrome, th.chrome_hi].map(Rgb::lightness);
        assert!(
            bg > shades[0] && shades[0] > shades[1] && shades[1] > shades[2],
            "{look:?}: {shades:?}"
        );
        let inks = [th.dim, th.faint, th.accent, th.error, th.good, th.warn];
        for ink in inks.into_iter().chain(th.classes.map(Lch::to_rgb)) {
            assert!(
                bg - ink.lightness() >= 0.2,
                "{look:?}: {ink:?} doesn't read on {:?}",
                th.bg
            );
        }
        assert!(
            th.accent_text.lightness() - th.accent.lightness() >= 0.4,
            "{look:?}: the accent's text doesn't read on it"
        );
    }
}

#[test]
fn light_keeps_each_colours_hue_so_purple_stays_purple_and_types_keep_theirs() {
    for look in light_looks() {
        // Act
        let dark = Theme::new(
            Look {
                scheme: ColourScheme::Dark,
                ..look
            },
            truecolor(None),
        );
        let light = Theme::new(look, truecolor(Some(SOLARIZED)));

        // Assert
        for (d, l) in dark.classes.iter().zip(light.classes) {
            assert!((d.h - l.h).abs() < 1e-9, "{look:?}: a type changed hue");
        }
        if let (Some((_, d)), Some((_, l))) = (dark.list_kind, light.list_kind) {
            assert!(
                (d.h - l.h).abs() < 1e-9 && l.c >= LIGHT_CHROMA,
                "{look:?}: the purple went grey"
            );
        }
        let hue = |c: Rgb| Lch::from_rgb(c).h;
        assert!(
            (hue(dark.accent) - hue(light.accent)).abs() < 8.0,
            "{look:?}: the accent changed hue"
        );
    }
}

#[test]
fn a_terminal_that_says_nothing_or_whose_background_is_dark_gets_paper_and_ink() {
    // Arrange
    let dark_terminal = Colours {
        text: Rgb(0xdd, 0xdd, 0xdd),
        background: Rgb(0x1e, 0x1e, 0x1e),
    };
    let unreadable_text = Colours {
        text: Rgb(0xee, 0xee, 0xee),
        background: Rgb(0xff, 0xff, 0xff),
    };
    let light = Look {
        scheme: ColourScheme::Light,
        ..Look::default()
    };

    // Act
    let silent = Theme::new(light, truecolor(None));
    let dark = Theme::new(light, truecolor(Some(dark_terminal)));
    let pale = Theme::new(light, truecolor(Some(unreadable_text)));

    // Assert
    assert_eq!((silent.bg, silent.text), (PAPER.to_rgb(), INK.to_rgb()));
    assert_eq!((dark.bg, dark.text), (PAPER.to_rgb(), INK.to_rgb()));
    assert_eq!((pale.bg, pale.text), (unreadable_text.background, INK.to_rgb()));
}

#[test]
fn the_theme_changes_nothing_with_16_colours_or_none() {
    for palette in [Palette::Ansi16, Palette::None] {
        for look in light_looks() {
            // Arrange
            let terminal = Terminal {
                palette,
                ascii: false,
                colours: Some(SOLARIZED),
            };

            // Act
            let light = Theme::new(look, terminal);
            let dark = Theme::new(
                Look {
                    scheme: ColourScheme::Dark,
                    ..look
                },
                terminal,
            );

            // Assert
            assert_eq!(light, dark, "{look:?} in {palette:?}");
        }
    }
}
