//! The interface's theme is the playground's accepted look (plan, section
//! 7.3: where the plan and the `accepted` pages differ, the pages win). For
//! every look the options offer, in every terminal, each colour and choice
//! must be the playground's.
//!
//! The playground still has the Tree tab, which tss no longer has. Its tree
//! colours follow the ncdu bars here: type-coloured with type-coloured bars,
//! purple with the others, as tss's look does. Its Simple mode is a terminal
//! without colour.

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
    [
        (t::NcduBars::Purple, p::NcduBars::Purple, p::TreeColours::Purple),
        (t::NcduBars::Type, p::NcduBars::Type, p::TreeColours::Type),
        (t::NcduBars::Classic, p::NcduBars::Classic, p::TreeColours::Purple),
    ]
    .into_iter()
    .map(|(ncdu, pn, pt)| {
        (
            Look {
                ncdu,
                scheme: t::ColourScheme::Dark,
            },
            p::LookChoice {
                mode: p::Mode::Flashy,
                tree: pt,
                ncdu: pn,
            },
        )
    })
    .collect()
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
            [false, true].map(|ascii| {
                (
                    t::Terminal {
                        palette: tp,
                        ascii,
                        colours: None,
                    },
                    p::Terminal { palette: pp, ascii },
                )
            })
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
            ];
            assert_eq!(ours_colours, colours(&theirs), "interface colours, {what}");
            assert_eq!(ours.classes, theirs.classes.map(lch), "file colours, {what}");
            assert_eq!(ours.folder, lch(theirs.closed_folder()), "folders, {what}");
            assert_eq!(
                ours.list_kind,
                theirs.list_kind.map(|(a, b)| (lch(a), lch(b))),
                "ncdu rows, {what}"
            );
            let bars = match theirs.style.bars {
                p::Bars::BrailleMiddle => Bars::Braille,
                p::Bars::Hash => Bars::Classic,
                other => panic!("the accepted look has no {other:?} bars"),
            };
            assert_eq!(ours.bars, bars, "bars, {what}");
            assert_eq!(
                format!("{:?}", ours.palette),
                format!("{:?}", theirs.palette),
                "palette, {what}"
            );
            assert_eq!(ours.ascii, theirs.ascii, "ASCII, {what}");
        }
    }
}
