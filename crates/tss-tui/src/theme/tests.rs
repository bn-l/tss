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
        // The bars are thin dots, which read faintly in a mid colour on a
        // light background: theirs are deep, but for rounding to whole RGB.
        let bars: Vec<Lch> = match th.list_kind {
            Some((folders, files)) => vec![folders, files],
            None => th.classes.iter().copied().chain([th.folder]).collect(),
        };
        assert!(bg - th.classic_bar.lightness() >= 0.6, "{look:?}: the # bars are faint");
        for c in bars {
            assert!(
                bg - c.to_rgb().lightness() >= BAR_DEPTH - 0.005,
                "{look:?}: a bar in {c:?} is faint"
            );
            let unlit = c.to_rgb().mix(th.bg, th.unlit).lightness();
            assert!(bg - unlit <= 0.06, "{look:?}: the unlit dots of {c:?} are dark");
            assert!(c.c >= 0.03 || th.list_kind.is_none(), "{look:?}: the purple went grey");
        }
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

#[test]
fn auto_is_light_on_a_light_terminal_and_dark_on_any_other() {
    // Arrange
    let auto = Look::default();
    let dark = Look {
        scheme: ColourScheme::Dark,
        ..auto
    };
    let light = Look {
        scheme: ColourScheme::Light,
        ..auto
    };
    let dark_terminal = Colours {
        text: Rgb(0xdd, 0xdd, 0xdd),
        background: Rgb(0x1e, 0x1e, 0x1e),
    };

    // Act, assert
    assert_eq!(auto.scheme, ColourScheme::Auto, "Auto is the default");
    assert_eq!(
        Theme::new(auto, truecolor(Some(SOLARIZED))),
        Theme::new(light, truecolor(Some(SOLARIZED)))
    );
    assert_eq!(
        Theme::new(auto, truecolor(Some(dark_terminal))),
        Theme::new(dark, truecolor(Some(dark_terminal)))
    );
    assert_eq!(Theme::new(auto, truecolor(None)), Theme::new(dark, truecolor(None)));
}

#[test]
fn a_marked_row_is_inverted_in_the_accents_colour_dark_in_light_and_the_cursor_still_shows() {
    for scheme in [ColourScheme::Dark, ColourScheme::Light] {
        for &ncdu in NcduBars::ALL {
            // Arrange
            let th = Theme::new(Look { ncdu, scheme }, truecolor(Some(SOLARIZED)));

            // Act
            let (plain, marked, both) = (th.row(false, false), th.row(false, true), th.row(true, true));

            // Assert
            let what = format!("{ncdu:?} in {scheme:?}");
            assert!(marked.inverted && both.inverted, "{what}");
            let hue = |c: Rgb| Lch::from_rgb(c).h;
            let apart = (hue(marked.bg) - hue(th.accent)).rem_euclid(360.0);
            assert!(
                apart.min(360.0 - apart) <= 10.0,
                "{what}: {:?} isn't the accent's colour, {:?}",
                marked.bg,
                th.accent
            );
            for row in [marked, both] {
                let contrast = (row.text.lightness() - row.bg.lightness()).abs();
                assert!(contrast >= 0.35, "{what}: the text doesn't read on {:?}", row.bg);
            }
            assert!(
                (both.bg.lightness() - marked.bg.lightness()).abs() >= 0.08,
                "{what}: the cursor hides on a marked row"
            );
            if scheme == ColourScheme::Light {
                assert!(
                    plain.bg.lightness() - marked.bg.lightness() >= 0.3,
                    "{what}: a marked row isn't dark"
                );
            }
        }
    }
}
