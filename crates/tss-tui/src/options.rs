//! The options (plan, section 8.8): a card floating at the right over the
//! dimmed tab, a ❯ before the chosen setting, each setting's choices side by
//! side with the one in force on a pill. `↑` `↓` choose a setting, `←` `→`
//! change it, and every change shows at once and is saved. The tab keys
//! keep working, so a change can be seen on every tab.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_config::settings::{NCDU_BARS, THEME};
use tss_config::{ColourScheme, NcduBars};

use crate::app::{App, Overlay};
use crate::keys::Action;
use crate::panes;
use crate::text;
use crate::theme::{Look, Palette};
use crate::ui::{self, Ink};

/// One thing the options set, in screen order, a section's together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Theme,
    NcduBars,
}

/// The drawer's width, in columns.
const WIDTH: u16 = 48;

impl Choice {
    const ALL: [Choice; 2] = [Choice::Theme, Choice::NcduBars];

    /// The settings that change something on this screen: with 16 colours
    /// or none, the terminal's own colours are used whatever the theme;
    /// without colour, or without braille, the bars are Classic whatever is
    /// chosen.
    pub fn shown(app: &App) -> Vec<Choice> {
        let term = app.terminal();
        Choice::ALL
            .into_iter()
            .filter(|c| match c {
                Choice::Theme => term.themed(),
                Choice::NcduBars => term.palette != Palette::None && !term.ascii,
            })
            .collect()
    }

    fn section(self, app: &App) -> &'static str {
        match self {
            Choice::Theme | Choice::NcduBars => app.words.options.style,
        }
    }

    fn label(self, app: &App) -> &'static str {
        match self {
            Choice::Theme => app.words.options.theme,
            Choice::NcduBars => app.words.options.ncdu_bars,
        }
    }

    fn about(self, app: &App) -> &'static str {
        match self {
            Choice::Theme => app.words.options.theme_about,
            Choice::NcduBars => app.words.options.ncdu_bars_about,
        }
    }

    fn choices(self, app: &App) -> Vec<&'static str> {
        match self {
            Choice::Theme => app.words.options.theme_choices.to_vec(),
            Choice::NcduBars => app.words.options.ncdu_bars_choices.to_vec(),
        }
    }

    /// Which choice is in force.
    fn current(self, app: &App) -> usize {
        match self {
            Choice::Theme => index_of(ColourScheme::ALL, app.look.scheme),
            Choice::NcduBars => index_of(NcduBars::ALL, app.look.ncdu),
        }
    }

    /// Puts choice `i` in force, and saves it.
    fn set(self, app: &mut App, i: usize) {
        match self {
            Choice::Theme => {
                let scheme = ColourScheme::ALL[i];
                app.set_look(Look { scheme, ..app.look });
                app.save(&THEME, &scheme);
            }
            Choice::NcduBars => {
                let bars = NcduBars::ALL[i];
                app.set_look(Look { ncdu: bars, ..app.look });
                app.save(&NCDU_BARS, &bars);
            }
        }
    }

    /// The next or previous choice: `←` and `→` stop at the ends.
    fn step(self, app: &mut App, forward: bool) {
        let (i, n) = (self.current(app), self.choices(app).len());
        let next = if forward {
            (i + 1).min(n - 1)
        } else {
            i.saturating_sub(1)
        };
        if next != i {
            self.set(app, next);
        }
    }
}

/// Where `v` is in `all`, or the first when it isn't there.
fn index_of<T: PartialEq>(all: &[T], v: T) -> usize {
    all.iter().position(|x| *x == v).unwrap_or(0)
}

/// What a key does while the options are open, the cursor on `row`.
pub fn key(app: &mut App, row: usize, action: Option<Action>) {
    let shown = Choice::shown(app);
    let last = shown.len().saturating_sub(1);
    let mut row = row.min(last);
    match action {
        Some(Action::Close) => {
            app.overlay = None;
            return;
        }
        Some(Action::Up) => row = row.saturating_sub(1),
        Some(Action::Down) => row = (row + 1).min(last),
        Some(Action::Left) => shown[row].step(app, false),
        Some(Action::Right) => shown[row].step(app, true),
        _ => {}
    }
    app.overlay = Some(Overlay::Options { row });
}

/// One line of the drawer.
#[derive(Clone, Copy)]
enum Line {
    Gap,
    Section(&'static str),
    /// The name, then the choices, of this one of the settings shown.
    Name(usize),
    Choices(usize),
}

/// Draws the options over `area`, the cursor on `row`.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    let th = &app.theme;
    let shown = Choice::shown(app);
    let cursor = row.min(shown.len().saturating_sub(1));
    let Some(&chosen) = shown.get(cursor) else {
        return;
    };
    let (inner, edge) = panes::drawer(th, buf, area, WIDTH, app.words.options.title);
    let foot = panes::Foot {
        about: chosen.about(app),
        keys: app.words.options.keys,
        ..panes::Foot::default()
    };
    let space = foot.draw(th, buf, inner, 2);
    let rows = panes::rows_in(space);
    let mut lines = Vec::new();
    // The chosen one's, with its section's name where that is just above.
    let mut kept = 0..0;
    for (i, c) in shown.iter().enumerate() {
        if i > 0 {
            lines.push(Line::Gap);
        }
        let mut from = lines.len();
        if i == 0 || shown[i - 1].section(app) != c.section(app) {
            lines.push(Line::Section(c.section(app)));
        }
        if usize::from(rows.height) < lines.len() + 2 - from {
            from = lines.len();
        }
        lines.extend([Line::Name(i), Line::Choices(i)]);
        if i == cursor {
            kept = from..lines.len();
        }
    }
    let seen = app.scroll.following(kept, lines.len(), usize::from(rows.height));
    let x = inner.x + panes::INDENT;
    let room = inner.right().saturating_sub(x);
    for (y, &line) in (rows.y..).zip(&lines[seen.clone()]) {
        match line {
            Line::Gap => {}
            Line::Section(name) => panes::section(th, buf, inner.x, y, name, inner.width),
            Line::Name(i) if i == cursor => {
                let ink = Ink::new(th.text, panes::pointer(th, buf, inner, y)).bold();
                ui::put(buf, x, y, shown[i].label(app), room, ink);
            }
            Line::Name(i) => {
                ui::put(buf, x, y, shown[i].label(app), room, Ink::new(th.text, th.panel));
            }
            Line::Choices(i) => pills(app, buf, Rect::new(x, y, room, 1), shown[i], i == cursor),
        }
    }
    panes::more(app, buf, space, edge, &seen, lines.len(), "");
}

/// A setting's choices on pills along `r`, the one in force lit; where they
/// don't all fit, that one alone.
fn pills(app: &App, buf: &mut Buffer, r: Rect, c: Choice, on: bool) {
    let th = &app.theme;
    let (choices, current) = (c.choices(app), c.current(app));
    let lit = if on {
        Ink::new(th.accent_text, th.accent).bold()
    } else {
        Ink::new(th.text, th.chrome_hi)
    };
    let wide = choices.iter().map(|c| text::width(c) + 3).sum::<usize>() - 1;
    if wide > usize::from(r.width) {
        ui::put(buf, r.x, r.y, &format!("‹ {} ›", choices[current]), r.width, lit);
        return;
    }
    let mut x = r.x;
    for (j, choice) in choices.iter().enumerate() {
        let ink = if j == current { lit } else { Ink::new(th.dim, th.panel) };
        x = ui::put(buf, x, r.y, &format!(" {choice} "), r.right().saturating_sub(x), ink) + 1;
    }
}
