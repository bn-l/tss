//! Every key tss answers to, in one table (plan, sections 8.8 and 8.9):
//! what each key does where, and the words that say so. The handlers look
//! keys up here, and the help and `hotkeys.md` are written from here, so
//! neither can drift from what the keys do.
//!
//! Each row is one line of the help: some keys, each with what it does, and
//! the row's description from `strings.toml`. A row of the pointer's (a
//! click, the wheel) is there for the help; the mouse handler does it.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tss_config::NcduSort;
use tss_duplicates::replace::How;

use crate::strings::Strings;

/// Where keys apply: on a tab, or in what is open over the tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every tab.
    All,
    Tree,
    Ncdu,
    Duplicates,
    /// The delete and replace dialogs.
    Dialog,
    Options,
    Filter,
    Errors,
    Help,
}

impl Scope {
    /// In the order the help lists them.
    pub const ORDER: [Scope; 9] = [
        Scope::All,
        Scope::Tree,
        Scope::Ncdu,
        Scope::Duplicates,
        Scope::Dialog,
        Scope::Options,
        Scope::Filter,
        Scope::Errors,
        Scope::Help,
    ];

    pub fn title(self, w: &Strings) -> &'static str {
        let k = &w.keys;
        match self {
            Scope::All => k.all,
            Scope::Tree => k.tree,
            Scope::Ncdu => k.ncdu,
            Scope::Duplicates => k.duplicates,
            Scope::Dialog => k.dialogs,
            Scope::Options => k.options,
            Scope::Filter => k.filter,
            Scope::Errors => k.errors,
            Scope::Help => k.help,
        }
    }

    /// What to know about the keys here, besides each row's words.
    pub fn note(self, w: &Strings) -> &'static str {
        let k = &w.keys;
        match self {
            Scope::Duplicates => k.duplicates_note,
            Scope::Dialog => k.dialogs_note,
            Scope::Options => k.options_note,
            Scope::Filter => k.filter_note,
            _ => "",
        }
    }
}

/// What a key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// The tab with this number, counted from 0.
    Tab(u8),
    Options,
    Filter,
    Errors,
    Info,
    Rescan,
    Shell,
    Reveal,
    Help,
    Quit,
    Mark,
    ClearMarks,
    Copy,
    Delete,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    ZoomIn,
    ZoomOut,
    Back,
    Forward,
    Top,
    MoreDetail,
    LessDetail,
    Open,
    Parent,
    Sort(NcduSort),
    FoldersFirst,
    ShowItems,
    ShowModified,
    ShowHidden,
    Largest,
    /// Opens or closes a group of copies.
    Expand,
    Pause,
    /// Marks the chosen copy's folder as holding originals.
    Reference,
    /// Changes which criterion chooses originals first.
    Rank,
    /// Replaces copies with clones or hard links of their original.
    Replace(How),
    Close,
    Retry,
    Confirm,
    Keep,
    /// Sets a filter row back to any, or deletes a letter typed.
    Clear,
    /// Clears every filter condition.
    ClearFilter,
}

/// A key, as pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A character, Shift or not, with no other modifier.
    Char(char),
    /// A key with no character, with no modifier.
    Code(KeyCode),
    Ctrl(char),
    /// `⌘`, which only terminals with the kitty keyboard protocol pass on.
    Cmd(char),
    Alt(KeyCode),
}

impl Key {
    pub fn matches(self, k: &KeyEvent) -> bool {
        // Shift is part of the character: `C` comes with it.
        let held = k.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
        match self {
            Key::Char(c) => k.code == KeyCode::Char(c) && held.is_empty(),
            Key::Code(code) => k.code == code && held.is_empty(),
            Key::Ctrl(c) => k.code == KeyCode::Char(c) && held == KeyModifiers::CONTROL,
            Key::Cmd(c) => k.code == KeyCode::Char(c) && held == KeyModifiers::SUPER,
            Key::Alt(code) => k.code == code && held == KeyModifiers::ALT,
        }
    }

    /// The key as the help shows it.
    pub fn label(self) -> String {
        let code = |c: KeyCode| -> String {
            match c {
                KeyCode::Up => "↑".into(),
                KeyCode::Down => "↓".into(),
                KeyCode::Left => "←".into(),
                KeyCode::Right => "→".into(),
                KeyCode::Enter => "Enter".into(),
                KeyCode::Esc => "Esc".into(),
                KeyCode::Backspace => "Backspace".into(),
                KeyCode::PageUp => "Page Up".into(),
                KeyCode::PageDown => "Page Down".into(),
                KeyCode::Home => "Home".into(),
                KeyCode::End => "End".into(),
                other => format!("{other:?}"),
            }
        };
        match self {
            Key::Char(' ') => "Space".into(),
            Key::Char(c) => c.to_string(),
            Key::Code(c) => code(c),
            Key::Ctrl(c) => format!("Ctrl-{c}"),
            Key::Cmd(c) => format!("⌘{c}"),
            Key::Alt(c) => format!("Alt-{}", code(c)),
        }
    }

    /// Keys of one kind are listed together, apart from the others.
    fn kind(self) -> u8 {
        match self {
            Key::Char(' ') => 2,
            Key::Char(_) => 0,
            Key::Code(KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right) => 1,
            Key::Code(_) => 2,
            Key::Ctrl(_) | Key::Cmd(_) | Key::Alt(_) => 3,
        }
    }
}

/// One line of the help.
pub struct Row {
    pub scope: Scope,
    /// Each key, and what it does.
    pub keys: &'static [(Key, Action)],
    /// For a row of the pointer's: what it does it with.
    pub pointer: Option<fn(&Strings) -> &'static str>,
    pub what: fn(&Strings) -> &'static str,
}

impl Row {
    /// The keys as the help lists them: "`↑` `↓`, `j` `k`".
    pub fn label(&self, w: &Strings) -> String {
        let mut out = String::new();
        let mut last = None;
        for (i, (key, _)) in self.keys.iter().enumerate() {
            if i > 0 {
                out.push_str(if last == Some(key.kind()) { " " } else { ", " });
            }
            out.push_str(&format!("`{}`", key.label()));
            last = Some(key.kind());
        }
        if let Some(pointer) = self.pointer {
            let words = pointer(w);
            if out.is_empty() {
                // First in the cell: a capital.
                let mut chars = words.chars();
                out.extend(chars.next().map(|c| c.to_ascii_uppercase()));
                out.push_str(chars.as_str());
            } else {
                out.push_str(", ");
                out.push_str(words);
            }
        }
        out
    }
}

use Action as A;
use Key::{Alt, Char as C, Cmd, Code, Ctrl};
use KeyCode as K;

const fn row(scope: Scope, keys: &'static [(Key, Action)], what: fn(&Strings) -> &'static str) -> Row {
    Row {
        scope,
        keys,
        pointer: None,
        what,
    }
}

const fn pointer(
    scope: Scope,
    keys: &'static [(Key, Action)],
    pointer: fn(&Strings) -> &'static str,
    what: fn(&Strings) -> &'static str,
) -> Row {
    Row {
        scope,
        keys,
        pointer: Some(pointer),
        what,
    }
}

const ARROWS: &[(Key, Action)] = &[
    (Code(K::Up), A::Up),
    (Code(K::Down), A::Down),
    (C('j'), A::Down),
    (C('k'), A::Up),
];

const TABS: &[(Key, Action)] = &[(C('1'), A::Tab(0)), (C('2'), A::Tab(1)), (C('3'), A::Tab(2))];

/// Every key, by where it applies, in the help's order.
pub static ROWS: &[Row] = &[
    // Every tab.
    row(Scope::All, TABS, |w| w.keys.tabs),
    row(Scope::All, &[(C('o'), A::Options)], |w| w.keys.options_open),
    row(Scope::All, &[(C('f'), A::Filter)], |w| w.keys.filter_open),
    row(Scope::All, &[(C('x'), A::ClearFilter)], |w| w.keys.clear_filter),
    row(Scope::All, &[(C('!'), A::Errors)], |w| w.keys.errors_open),
    row(Scope::All, &[(C('i'), A::Info)], |w| w.keys.info),
    row(Scope::All, &[(C('r'), A::Rescan)], |w| w.keys.rescan),
    row(Scope::All, &[(C('b'), A::Shell)], |w| w.keys.shell),
    row(Scope::All, &[(Ctrl('r'), A::Reveal), (Cmd('r'), A::Reveal)], |w| {
        w.keys.reveal
    }),
    row(Scope::All, &[(C('?'), A::Help)], |w| w.keys.help_open),
    row(Scope::All, &[(C('q'), A::Quit), (Ctrl('c'), A::Quit)], |w| w.keys.quit),
    pointer(Scope::All, &[], |w| w.keys.click_tab, |w| w.keys.click_tab_does),
    pointer(Scope::All, &[], |w| w.keys.click_path, |w| w.keys.click_path_does),
    pointer(Scope::All, &[], |w| w.keys.click_unreadable, |w| w.keys.errors_open),
    // The Tree.
    row(
        Scope::Tree,
        &[
            (Code(K::Left), A::Left),
            (Code(K::Right), A::Right),
            (Code(K::Up), A::Up),
            (Code(K::Down), A::Down),
            (C('h'), A::Left),
            (C('j'), A::Down),
            (C('k'), A::Up),
            (C('l'), A::Right),
        ],
        |w| w.keys.tree_move,
    ),
    pointer(Scope::Tree, &[], |w| w.keys.click, |w| w.keys.tree_click),
    pointer(
        Scope::Tree,
        &[(Code(K::Enter), A::ZoomIn)],
        |w| w.keys.double_click,
        |w| w.keys.zoom_in,
    ),
    pointer(
        Scope::Tree,
        &[
            (Code(K::Backspace), A::ZoomOut),
            (C('u'), A::ZoomOut),
            (Code(K::Esc), A::ZoomOut),
        ],
        |w| w.keys.right_click,
        |w| w.keys.zoom_out,
    ),
    pointer(Scope::Tree, &[], |w| w.keys.wheel, |w| w.keys.wheel_does),
    row(
        Scope::Tree,
        &[
            (C('['), A::Back),
            (C(']'), A::Forward),
            (Alt(K::Left), A::Back),
            (Alt(K::Right), A::Forward),
        ],
        |w| w.keys.history,
    ),
    row(Scope::Tree, &[(C('g'), A::Top)], |w| w.keys.top),
    row(
        Scope::Tree,
        &[
            (C('+'), A::MoreDetail),
            (C('='), A::MoreDetail),
            (C('-'), A::LessDetail),
        ],
        |w| w.keys.detail,
    ),
    row(Scope::Tree, &[(C('y'), A::Copy)], |w| w.keys.tree_copy),
    row(Scope::Tree, &[(C('d'), A::Delete)], |w| w.keys.tree_delete),
    // The ncdu list.
    row(Scope::Ncdu, ARROWS, |w| w.keys.navigate),
    row(
        Scope::Ncdu,
        &[(Code(K::PageUp), A::PageUp), (Code(K::PageDown), A::PageDown)],
        |w| w.keys.page,
    ),
    row(Scope::Ncdu, &[(Code(K::Home), A::Home), (Code(K::End), A::End)], |w| {
        w.keys.first_last
    }),
    pointer(Scope::Ncdu, &[], |w| w.keys.click, |w| w.keys.list_click),
    pointer(
        Scope::Ncdu,
        &[(Code(K::Enter), A::Open), (Code(K::Right), A::Open), (C('l'), A::Open)],
        |w| w.keys.double_click,
        |w| w.keys.open,
    ),
    row(
        Scope::Ncdu,
        &[
            (Code(K::Left), A::Parent),
            (C('h'), A::Parent),
            (C('<'), A::Parent),
            (Code(K::Backspace), A::Parent),
        ],
        |w| w.keys.parent,
    ),
    row(Scope::Ncdu, &[(C('s'), A::Sort(NcduSort::Size))], |w| w.keys.sort_size),
    row(Scope::Ncdu, &[(C('n'), A::Sort(NcduSort::Name))], |w| w.keys.sort_name),
    row(Scope::Ncdu, &[(C('C'), A::Sort(NcduSort::Items))], |w| {
        w.keys.sort_items
    }),
    row(Scope::Ncdu, &[(C('M'), A::Sort(NcduSort::Modified))], |w| {
        w.keys.sort_modified
    }),
    row(Scope::Ncdu, &[(C('t'), A::FoldersFirst)], |w| w.keys.folders_first),
    row(Scope::Ncdu, &[(C('c'), A::ShowItems)], |w| w.keys.show_items),
    row(Scope::Ncdu, &[(C('m'), A::ShowModified)], |w| w.keys.show_modified),
    row(Scope::Ncdu, &[(C('e'), A::ShowHidden)], |w| w.keys.show_hidden),
    row(Scope::Ncdu, &[(C('F'), A::Largest)], |w| w.keys.largest),
    row(Scope::Ncdu, &[(C(' '), A::Mark)], |w| w.keys.mark),
    row(Scope::Ncdu, &[(Code(K::Esc), A::ClearMarks)], |w| w.keys.clear_marks),
    row(Scope::Ncdu, &[(C('y'), A::Copy)], |w| w.keys.copy),
    row(Scope::Ncdu, &[(C('d'), A::Delete)], |w| w.keys.delete_open),
    // The Duplicates tab.
    row(Scope::Duplicates, ARROWS, |w| w.keys.navigate),
    row(
        Scope::Duplicates,
        &[
            (Code(K::Enter), A::Expand),
            (C(' '), A::Expand),
            (Code(K::Right), A::Expand),
        ],
        |w| w.keys.expand,
    ),
    row(Scope::Duplicates, &[(C('p'), A::Pause)], |w| w.keys.pause),
    row(Scope::Duplicates, &[(C('R'), A::Reference)], |w| w.keys.reference),
    row(Scope::Duplicates, &[(C('O'), A::Rank)], |w| w.keys.rank),
    row(Scope::Duplicates, &[(C('c'), A::Replace(How::Clone))], |w| {
        w.keys.clone_copies
    }),
    row(Scope::Duplicates, &[(C('l'), A::Replace(How::Link))], |w| {
        w.keys.link_copies
    }),
    row(Scope::Duplicates, &[(C('d'), A::Delete)], |w| w.keys.delete_copies),
    // The delete and replace dialogs.
    row(
        Scope::Dialog,
        &[(C('y'), A::Confirm), (Code(K::Enter), A::Confirm)],
        |w| w.keys.confirm,
    ),
    row(
        Scope::Dialog,
        &[(C('n'), A::Keep), (C('q'), A::Keep), (Code(K::Esc), A::Keep)],
        |w| w.keys.keep,
    ),
    // The options.
    row(Scope::Options, ARROWS, |w| w.keys.choose_setting),
    row(
        Scope::Options,
        &[
            (Code(K::Left), A::Left),
            (Code(K::Right), A::Right),
            (C('h'), A::Left),
            (C('l'), A::Right),
        ],
        |w| w.keys.change_setting,
    ),
    row(Scope::Options, TABS, |w| w.keys.tabs_open),
    row(
        Scope::Options,
        &[(C('q'), A::Close), (C('o'), A::Close), (Code(K::Esc), A::Close)],
        |w| w.keys.close,
    ),
    // The filter.
    row(Scope::Filter, ARROWS, |w| w.keys.choose_row),
    row(
        Scope::Filter,
        &[
            (Code(K::Left), A::Left),
            (Code(K::Right), A::Right),
            (C('h'), A::Left),
            (C('l'), A::Right),
        ],
        |w| w.keys.change_row,
    ),
    row(Scope::Filter, &[(Code(K::Backspace), A::Clear)], |w| w.keys.clear_row),
    row(Scope::Filter, &[(C('x'), A::ClearFilter)], |w| w.keys.clear_filter),
    row(Scope::Filter, TABS, |w| w.keys.tabs_typing),
    row(
        Scope::Filter,
        &[(C('q'), A::Close), (C('f'), A::Close), (Code(K::Esc), A::Close)],
        |w| w.keys.close_typing,
    ),
    // The errors.
    row(Scope::Errors, ARROWS, |w| w.keys.choose_problem),
    row(Scope::Errors, &[(C('r'), A::Retry)], |w| w.keys.retry),
    row(Scope::Errors, TABS, |w| w.keys.tabs_open),
    row(
        Scope::Errors,
        &[(C('q'), A::Close), (C('!'), A::Close), (Code(K::Esc), A::Close)],
        |w| w.keys.close,
    ),
    // The help.
    row(Scope::Help, ARROWS, |w| w.keys.scroll_line),
    row(
        Scope::Help,
        &[
            (C(' '), A::PageDown),
            (Code(K::PageUp), A::PageUp),
            (Code(K::PageDown), A::PageDown),
        ],
        |w| w.keys.scroll_page,
    ),
    row(Scope::Help, &[(Code(K::Home), A::Home), (Code(K::End), A::End)], |w| {
        w.keys.top_bottom
    }),
    row(
        Scope::Help,
        &[
            (C('?'), A::Close),
            (C('q'), A::Close),
            (Code(K::Esc), A::Close),
            (Code(K::Enter), A::Close),
        ],
        |w| w.keys.close,
    ),
];

/// What `k` does in `scope`, if anything.
pub fn action(scope: Scope, k: &KeyEvent) -> Option<Action> {
    ROWS.iter()
        .filter(|r| r.scope == scope)
        .flat_map(|r| r.keys)
        .find(|(key, _)| key.matches(k))
        .map(|&(_, a)| a)
}

/// Every key as `hotkeys.md` lists it, written from the table.
pub fn markdown(w: &Strings) -> String {
    let mut out = format!("# {}\n\n{}\n", w.keys.title, w.keys.intro);
    for scope in Scope::ORDER {
        out.push_str(&format!(
            "\n## {}\n\n| {} | {} |\n|---|---|\n",
            scope.title(w),
            w.keys.key,
            w.keys.does
        ));
        for r in ROWS.iter().filter(|r| r.scope == scope) {
            out.push_str(&format!("| {} | {} |\n", r.label(w), (r.what)(w)));
        }
        let note = scope.note(w);
        if !note.is_empty() {
            out.push_str(&format!("\n{note}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests;
