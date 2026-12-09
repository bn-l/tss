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
use crate::color::Rgb;
use crate::keys::Action;
use crate::panes;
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

/// Draws the options over `area`, the cursor on `row`.
pub fn draw(app: &App, buf: &mut Buffer, area: Rect, row: usize) {
    let th = &app.theme;
    let shown = Choice::shown(app);
    let Some(&chosen) = shown.get(row.min(shown.len().saturating_sub(1))) else {
        return;
    };
    let cursor = row.min(shown.len() - 1);
    let inner = panes::drawer(th, buf, area, WIDTH, app.words.options.title);
    let x0 = inner.x + panes::INDENT;
    let limit = panes::foot_top(inner, chosen.about(app));
    // Each setting takes its name, its choices and a gap.
    const ROWS: u16 = 3;
    let first = first_shown(app, &shown, cursor, limit.saturating_sub(inner.y) + 1);
    let mut y = inner.y;
    let mut section = "";
    for (i, &c) in shown.iter().enumerate().skip(first) {
        let heading = if c.section(app) != section { 2 } else { 0 };
        if y + heading + ROWS - 1 > limit {
            break;
        }
        if c.section(app) != section {
            section = c.section(app);
            y += 1;
            panes::section(th, buf, inner.x, y, section, inner.width);
            y += 1;
        }
        let on = i == cursor;
        let bg = if on {
            panes::pointer(th, buf, inner, y)
        } else {
            th.panel
        };
        let label = if on {
            Ink::new(th.text, bg).bold()
        } else {
            Ink::new(th.text, bg)
        };
        ui::put(buf, x0, y, c.label(app), inner.right().saturating_sub(x0), label);
        y += 1;
        pills(
            app,
            buf,
            Rect::new(x0, y, inner.right().saturating_sub(x0), 1),
            c,
            on,
            bg,
        );
        y += 2;
    }
    panes::foot(th, buf, inner, chosen.about(app), app.words.options.keys);
}

/// The first of `shown` to draw, so the cursor's fits in `room` rows.
fn first_shown(app: &App, shown: &[Choice], cursor: usize, room: u16) -> usize {
    let height = |first: usize| -> u16 {
        (first..=cursor)
            .map(|i| {
                let new_section = i == first || shown[i - 1].section(app) != shown[i].section(app);
                3 + if new_section { 2 } else { 0 }
            })
            .sum()
    };
    (0..=cursor).find(|&f| height(f) <= room).unwrap_or(cursor)
}

/// A setting's choices on pills along `r`, the one in force lit.
fn pills(app: &App, buf: &mut Buffer, r: Rect, c: Choice, on: bool, bg: Rgb) {
    let th = &app.theme;
    let current = c.current(app);
    let mut x = r.x;
    for (j, choice) in c.choices(app).iter().enumerate() {
        let ink = match (j == current, on) {
            (true, true) => Ink::new(th.accent_text, th.accent).bold(),
            (true, false) => Ink::new(th.text, th.chrome_hi),
            (false, _) => Ink::new(th.dim, bg),
        };
        x = ui::put(buf, x, r.y, &format!(" {choice} "), r.right().saturating_sub(x), ink) + 1;
    }
}
