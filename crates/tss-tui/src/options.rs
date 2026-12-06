//! The options (plan, section 8.8): a card floating at the right over the
//! dimmed tab, a ❯ before the chosen setting, each setting's choices side by
//! side with the one in force on a pill. `↑` `↓` choose a setting, `←` `→`
//! change it, and every change shows at once and is saved. The tab keys
//! keep working, so a change can be seen on every tab.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_config::settings::{MODE, NCDU_BARS, TREE_COLORS, TREE_LAYOUT};
use tss_config::{Detail, Mode, NcduBars, TreeColours, TreeLayout};
use tss_layout::Algorithm;

use crate::app::{App, Overlay, Tab};
use crate::color::Rgb;
use crate::keys::Action;
use crate::panes;
use crate::theme::{Look, Palette};
use crate::ui::{self, Ink};

/// One thing the options set, in screen order, a section's together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Mode,
    TreeColours,
    NcduBars,
    Layout,
    Detail,
}

/// The drawer's width, in columns.
const WIDTH: u16 = 48;

impl Choice {
    const ALL: [Choice; 5] = [
        Choice::Mode,
        Choice::TreeColours,
        Choice::NcduBars,
        Choice::Layout,
        Choice::Detail,
    ];

    /// The settings that change something on this screen. A terminal
    /// without colour can't show Flashy, so there the mode is fixed, and so
    /// it is while the Tree is the only tab, which needs colour.
    /// Without colour (Simple, or such a terminal) there is no tree and the
    /// bars are Classic; without braille they are Classic too.
    pub fn shown(app: &App) -> Vec<Choice> {
        let term = app.terminal();
        Choice::ALL
            .into_iter()
            .filter(|c| match c {
                Choice::Mode => app.raw_terminal().palette != Palette::None && app.show_only != Some(Tab::Tree),
                Choice::TreeColours | Choice::Layout | Choice::Detail => term.tree(),
                Choice::NcduBars => term.palette != Palette::None && !term.ascii,
            })
            .collect()
    }

    fn section(self, app: &App) -> &'static str {
        match self {
            Choice::Mode | Choice::TreeColours | Choice::NcduBars => app.words.options.style,
            Choice::Layout | Choice::Detail => app.words.options.tree,
        }
    }

    fn label(self, app: &App) -> &'static str {
        let w = &app.words.options;
        match self {
            Choice::Mode => w.mode,
            Choice::TreeColours => w.tree_colours,
            Choice::NcduBars => w.ncdu_bars,
            Choice::Layout => w.layout,
            Choice::Detail => w.detail,
        }
    }

    fn about(self, app: &App) -> &'static str {
        let w = &app.words.options;
        match self {
            Choice::Mode => w.mode_about,
            Choice::TreeColours => w.tree_colours_about,
            Choice::NcduBars => w.ncdu_bars_about,
            Choice::Layout => w.layout_about,
            Choice::Detail => w.detail_about,
        }
    }

    fn choices(self, app: &App) -> Vec<&'static str> {
        let w = &app.words.options;
        match self {
            Choice::Mode => w.mode_choices.to_vec(),
            Choice::TreeColours => w.tree_colours_choices.to_vec(),
            Choice::NcduBars => w.ncdu_bars_choices.to_vec(),
            Choice::Layout => w.layout_choices.to_vec(),
            Choice::Detail => vec!["1", "2", "3", "4", "5", "6", "7", "8"],
        }
    }

    /// Which choice is in force.
    fn current(self, app: &App) -> usize {
        match self {
            Choice::Mode => index_of(Mode::ALL, app.look.mode),
            Choice::TreeColours => index_of(TreeColours::ALL, app.look.tree),
            Choice::NcduBars => index_of(NcduBars::ALL, app.look.ncdu),
            Choice::Layout => index_of(TreeLayout::ALL, layout_of(app.map_settings.algorithm)),
            Choice::Detail => usize::from(app.map_settings.detail.clamp(1, 8)) - 1,
        }
    }

    /// Puts choice `i` in force, and saves it.
    fn set(self, app: &mut App, i: usize) {
        let look = app.look;
        match self {
            Choice::Mode => {
                let mode = Mode::ALL[i];
                app.set_look(Look { mode, ..look });
                app.save(&MODE, &mode);
            }
            Choice::TreeColours => {
                let tree = TreeColours::ALL[i];
                app.set_look(Look { tree, ..look });
                app.save(&TREE_COLORS, &tree);
            }
            Choice::NcduBars => {
                let bars = NcduBars::ALL[i];
                app.set_look(Look { ncdu: bars, ..look });
                app.save(&NCDU_BARS, &bars);
            }
            Choice::Layout => {
                let layout = TreeLayout::ALL[i];
                app.map_settings.algorithm = algorithm_of(layout);
                app.save(&TREE_LAYOUT, &layout);
            }
            Choice::Detail => app.set_detail(Detail::new(i as u8 + 1)),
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

pub fn algorithm_of(layout: TreeLayout) -> Algorithm {
    match layout {
        TreeLayout::Squarified => Algorithm::Squarified,
        TreeLayout::SpaceMonger => Algorithm::SpaceMonger,
    }
}

fn layout_of(algorithm: Algorithm) -> TreeLayout {
    match algorithm {
        Algorithm::Squarified => TreeLayout::Squarified,
        Algorithm::SpaceMonger => TreeLayout::SpaceMonger,
    }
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
