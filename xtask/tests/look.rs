//! The interface's theme is the playground's accepted look (plan, section
//! 7.3: where the plan and the `accepted` pages differ, the pages win). For
//! every look the options offer, in every terminal, each colour and choice
//! must be the playground's.

use tss_playground::tui::color::{Lch as PLch, Rgb as PRgb};
use tss_playground::tui::theme as p;
use tss_tui::color::{Lch, Rgb};
use tss_tui::theme::{self as t, Bars, Look, Theme};

fn rgb(c: PRgb) -> Rgb {
    Rgb(c.0, c.1, c.2)
}

fn lch(c: PLch) -> Lch {
    Lch::new(c.l, c.c, c.h)
}

fn looks() -> Vec<(Look, p::LookChoice)> {
    let mut out = Vec::new();
    for (mode, pm) in [(t::Mode::Flashy, p::Mode::Flashy), (t::Mode::Simple, p::Mode::Simple)] {
        for (tree, pt) in [
            (t::TreeColours::Purple, p::TreeColours::Purple),
            (t::TreeColours::Type, p::TreeColours::Type),
        ] {
            for (ncdu, pn) in [
                (t::NcduBars::Purple, p::NcduBars::Purple),
                (t::NcduBars::Type, p::NcduBars::Type),
                (t::NcduBars::Classic, p::NcduBars::Classic),
            ] {
                out.push((
                    Look { mode, tree, ncdu },
                    p::LookChoice {
                        mode: pm,
                        tree: pt,
                        ncdu: pn,
                    },
                ));
            }
        }
    }
    out
}

fn terminals() -> Vec<(t::Terminal, p::Terminal)> {
    let palettes = [
        (t::Palette::Rgb, p::Palette::Rgb),
        (t::Palette::Fixed256, p::Palette::Fixed256),
        (t::Palette::Ansi16, p::Palette::Ansi16),
        (t::Palette::None, p::Palette::None),
    ];
    palettes
        .into_iter()
        .flat_map(|(tp, pp)| {
            [false, true].map(|ascii| (t::Terminal { palette: tp, ascii }, p::Terminal { palette: pp, ascii }))
        })
        .collect()
}

#[test]
fn every_look_in_every_terminal_has_the_playgrounds_colours_and_choices() {
    for (look, plook) in looks() {
        for (term, pterm) in terminals() {
            // Act
            let ours = Theme::new(look, term);
            let theirs = p::Theme::for_terminal(plook, pterm);

            // Assert
            let what = format!("{look:?} in {term:?}");
            let colours = |th: &p::Theme| {
                [
                    th.bg,
                    th.panel,
                    th.chrome,
                    th.chrome_hi,
                    th.text,
                    th.dim,
                    th.faint,
                    th.accent,
                    th.accent_text,
                    th.error,
                    th.good,
                    th.warn,
                    th.ink_dark,
                    th.ink_light,
                ]
                .map(rgb)
            };
            let ours_colours = [
                ours.bg,
                ours.panel,
                ours.chrome,
                ours.chrome_hi,
                ours.text,
                ours.dim,
                ours.faint,
                ours.accent,
                ours.accent_text,
                ours.error,
                ours.good,
                ours.warn,
                ours.ink_dark,
                ours.ink_light,
            ];
            assert_eq!(ours_colours, colours(&theirs), "interface colours, {what}");
            assert_eq!(ours.classes, theirs.classes.map(lch), "file colours, {what}");
            assert_eq!(
                [
                    ours.folder_h,
                    ours.folder_c,
                    ours.folder_l,
                    ours.folder_step,
                    ours.header_l,
                    ours.header_step
                ],
                [
                    theirs.folder_h,
                    theirs.folder_c,
                    theirs.folder_l,
                    theirs.folder_step,
                    theirs.header_l,
                    theirs.header_step
                ],
                "folder shades, {what}"
            );
            assert_eq!(ours.kind_folder, theirs.kind_folder.map(lch), "closed folders, {what}");
            assert_eq!(
                ours.list_kind,
                theirs.list_kind.map(|(a, b)| (lch(a), lch(b))),
                "ncdu rows, {what}"
            );
            assert_eq!(
                (ours.by_kind, ours.level_contrast),
                (theirs.style.by_kind, theirs.style.level_contrast),
                "colouring by kind, {what}"
            );
            let bars = match theirs.style.bars {
                p::Bars::BrailleMiddle => Bars::Braille,
                p::Bars::Hash => Bars::Classic,
                other => panic!("the accepted look has no {other:?} bars"),
            };
            assert_eq!(ours.bars, bars, "bars, {what}");
            assert_eq!(ours.lines, theirs.style.glyphs == p::Glyphs::Ascii, "map lines, {what}");
            assert_eq!(
                format!("{:?}", ours.palette),
                format!("{:?}", theirs.palette),
                "palette, {what}"
            );
            assert_eq!(ours.ascii, theirs.ascii, "ASCII, {what}");
        }
    }
}

#[test]
fn the_maps_constants_are_the_accepted_looks() {
    // Arrange
    let theirs = p::Theme::for_terminal(p::LookChoice::default(), p::Terminal::default());
    let s = theirs.style;

    // Assert: Spotlight, the fine bevel and the small items' dots.
    assert_eq!(Theme::SPOTLIGHT, s.spotlight);
    assert_eq!((Theme::BEVEL_LIGHT, Theme::BEVEL_DARK), (s.bevel.light, s.bevel.dark));
    assert_eq!(Theme::REST_DOTS, s.rest_dots);
    assert_eq!(Theme::REST_GLYPH, s.rest_glyph);
    assert!(s.bevel.full_left && s.bevel.text_below && s.quarter_rows);
    assert_eq!(s.border, p::Border::FineBevel);
    assert_eq!(s.surface, p::Surface::Flat);
    assert_eq!(s.select, p::Select::Spotlight);
}
