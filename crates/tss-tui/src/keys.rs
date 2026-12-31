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

use tss_strings::Strings;

/// Where keys apply: on a tab, or in what is open over the tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every tab.
    All,
    Ncdu,
    Smart,
    Duplicates,
    /// The delete and replace dialogs.
    Dialog,
    /// Asked whether to quit while a delete or replace runs.
    Quitting,
    Options,
    Filter,
    Errors,
    /// The delete or replace under way and those waiting their turn.
    Queue,
    Help,
}

impl Scope {
    /// In the order the help lists them.
    pub const ORDER: [Scope; 11] = [
        Scope::All,
        Scope::Ncdu,
        Scope::Smart,
        Scope::Duplicates,
        Scope::Dialog,
        Scope::Quitting,
        Scope::Options,
        Scope::Filter,
        Scope::Errors,
        Scope::Queue,
        Scope::Help,
    ];

    pub fn title(self, w: &Strings) -> &'static str {
        let k = &w.keys;
        match self {
            Scope::All => k.all,
            Scope::Ncdu => k.ncdu,
            Scope::Smart => k.smart,
            Scope::Duplicates => k.duplicates,
            Scope::Dialog => k.dialogs,
            Scope::Quitting => k.quitting,
            Scope::Options => k.options,
            Scope::Filter => k.filter,
            Scope::Errors => k.errors,
            Scope::Queue => k.queue,
            Scope::Help => k.help,
        }
    }

    /// What to know about the keys here, besides each row's words.
    pub fn note(self, w: &Strings) -> &'static str {
        let k = &w.keys;
        match self {
            Scope::Smart => k.smart_note,
            Scope::Duplicates => k.duplicates_note,
            Scope::Dialog => k.dialogs_note,
            Scope::Options => k.options_note,
            Scope::Filter => k.filter_note,
            Scope::Help => k.help_note,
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
    /// The list of the delete or replace under way and those waiting.
    Queue,
    Info,
    /// `[` and `]`: the info panel, half a page.
    InfoUp,
    InfoDown,
    /// Esc on any tab: closes the info panel when it's open, else clears
    /// every mark, which are the same on every tab.
    Dismiss,
    Rescan,
    Shell,
    Reveal,
    Help,
    Quit,
    Mark,
    Copy,
    /// `Y`: the open folder's path, or the folders holding what `y` copies.
    CopyFolder,
    Delete,
    /// `D`: deleting for good, once pressed twice more.
    DeleteForGood,
    /// `K` on the Duplicates tab: the chosen copy becomes its group's
    /// original.
    Original,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    /// `Ctrl-u` and `Ctrl-d`: half a page, as in vim and less.
    HalfPageUp,
    HalfPageDown,
    Home,
    End,
    Open,
    Parent,
    Sort(NcduSort),
    FoldersFirst,
    ShowItems,
    ShowModified,
    ShowAdded,
    ShowHidden,
    Largest,
    /// Opens or closes a group of copies.
    Expand,
    /// Ticks every suggested item on the Smart tab.
    TickSuggested,
    Pause,
    /// Marks the chosen copy's folder as holding originals.
    Reference,
    /// Changes which criterion chooses originals first.
    Rank,
    /// Replaces copies with clones or hard links of their original.
    Replace(How),
    Close,
    Retry,
    /// Calls off the chosen delete or replace waiting its turn.
    CallOff,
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
        }
    }

    /// The key as the help shows it.
    pub fn label(self, w: &Strings) -> String {
        let n = &w.key_names;
        let code = |c: KeyCode| -> String {
            match c {
                KeyCode::Up => n.up,
                KeyCode::Down => n.down,
                KeyCode::Left => n.left,
                KeyCode::Right => n.right,
                KeyCode::Enter => n.enter,
                KeyCode::Esc => n.esc,
                KeyCode::Backspace => n.backspace,
                KeyCode::PageUp => n.page_up,
                KeyCode::PageDown => n.page_down,
                KeyCode::Home => n.home,
                KeyCode::End => n.end,
                other => unreachable!("{other:?} is bound to nothing, so it has no name"),
            }
            .to_owned()
        };
        match self {
            Key::Char(' ') => n.space.into(),
            Key::Char(c) => c.to_string(),
            Key::Code(c) => code(c),
            Key::Ctrl(c) => tss_strings::fill(n.ctrl, &[("key", &c)]),
            Key::Cmd(c) => tss_strings::fill(n.cmd, &[("key", &c)]),
        }
    }

    /// Keys of one kind are listed together, apart from the others.
    fn kind(self) -> u8 {
        match self {
            Key::Char(' ') => 2,
            Key::Char(_) => 0,
            Key::Code(KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right) => 1,
            Key::Code(_) => 2,
            Key::Ctrl(_) | Key::Cmd(_) => 3,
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
    /// For what macOS alone has: elsewhere the keys do nothing.
    mac_only: bool,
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
            out.push_str(&format!("`{}`", key.label(w)));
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
use Key::{Char as C, Cmd, Code, Ctrl};
use KeyCode as K;

const fn row(scope: Scope, keys: &'static [(Key, Action)], what: fn(&Strings) -> &'static str) -> Row {
    Row {
        scope,
        keys,
        pointer: None,
        what,
        mac_only: false,
    }
}

/// `row`, on macOS alone.
const fn mac_only(row: Row) -> Row {
    Row { mac_only: true, ..row }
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
        mac_only: false,
    }
}

const ARROWS: &[(Key, Action)] = &[
    (Code(K::Up), A::Up),
    (Code(K::Down), A::Down),
    (C('j'), A::Down),
    (C('k'), A::Up),
];

const TABS: &[(Key, Action)] = &[(C('1'), A::Tab(0)), (C('2'), A::Tab(1)), (C('3'), A::Tab(2))];

// What every tab's list moves and sorts by, alike on each.
const PAGES: &[(Key, Action)] = &[(Code(K::PageUp), A::PageUp), (Code(K::PageDown), A::PageDown)];
const HALF_PAGES: &[(Key, Action)] = &[(Ctrl('u'), A::HalfPageUp), (Ctrl('d'), A::HalfPageDown)];
const ENDS: &[(Key, Action)] = &[
    (Code(K::Home), A::Home),
    (Code(K::End), A::End),
    (C('g'), A::Home),
    (C('G'), A::End),
];
const BY_SIZE: &[(Key, Action)] = &[(C('s'), A::Sort(NcduSort::Size))];
const BY_NAME: &[(Key, Action)] = &[(C('n'), A::Sort(NcduSort::Name))];
const BY_ITEMS: &[(Key, Action)] = &[(C('C'), A::Sort(NcduSort::Items))];
const BY_MODIFIED: &[(Key, Action)] = &[(C('M'), A::Sort(NcduSort::Modified))];
const BY_ADDED: &[(Key, Action)] = &[(C('A'), A::Sort(NcduSort::Added))];

/// The rows of the keys this OS has.
pub fn rows() -> impl Iterator<Item = &'static Row> {
    ROWS.iter().filter(|r| !r.mac_only || cfg!(target_os = "macos"))
}

/// Every key, by where it applies, in the help's order: those of one OS
/// too, as `hotkeys.md` lists them all ([`rows`] has this one's).
pub static ROWS: &[Row] = &[
    // Every tab.
    row(Scope::All, TABS, |w| w.keys.tabs),
    row(Scope::All, &[(C('o'), A::Options)], |w| w.keys.options_open),
    row(Scope::All, &[(C('f'), A::Filter)], |w| w.keys.filter_open),
    row(Scope::All, &[(C('x'), A::ClearFilter)], |w| w.keys.clear_filter),
    row(Scope::All, &[(C('!'), A::Errors)], |w| w.keys.errors_open),
    row(Scope::All, &[(C('Q'), A::Queue)], |w| w.keys.queue_open),
    row(Scope::All, &[(C('i'), A::Info)], |w| w.keys.info),
    row(Scope::All, &[(C('['), A::InfoUp), (C(']'), A::InfoDown)], |w| {
        w.keys.info_scroll
    }),
    row(Scope::All, &[(Code(K::Esc), A::Dismiss)], |w| w.keys.dismiss),
    row(Scope::All, &[(C('r'), A::Rescan)], |w| w.keys.rescan),
    row(Scope::All, &[(C('b'), A::Shell)], |w| w.keys.shell),
    row(Scope::All, &[(Ctrl('r'), A::Reveal), (Cmd('r'), A::Reveal)], |w| {
        w.keys.reveal
    }),
    row(Scope::All, &[(C('y'), A::Copy)], |w| w.keys.copy),
    row(Scope::All, &[(C('Y'), A::CopyFolder)], |w| w.keys.copy_folder),
    row(Scope::All, &[(C('?'), A::Help)], |w| w.keys.help_open),
    row(Scope::All, &[(C('q'), A::Quit), (Ctrl('c'), A::Quit)], |w| w.keys.quit),
    pointer(Scope::All, &[], |w| w.keys.click_tab, |w| w.keys.click_tab_does),
    pointer(Scope::All, &[], |w| w.keys.click_path, |w| w.keys.click_path_does),
    pointer(Scope::All, &[], |w| w.keys.click_unreadable, |w| w.keys.errors_open),
    pointer(Scope::All, &[], |w| w.keys.wheel, |w| w.keys.wheel_does),
    // The ncdu list.
    row(Scope::Ncdu, ARROWS, |w| w.keys.navigate),
    row(Scope::Ncdu, PAGES, |w| w.keys.page),
    row(Scope::Ncdu, HALF_PAGES, |w| w.keys.half_page),
    row(Scope::Ncdu, ENDS, |w| w.keys.first_last),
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
    row(Scope::Ncdu, BY_SIZE, |w| w.keys.sort_size),
    row(Scope::Ncdu, BY_NAME, |w| w.keys.sort_name),
    row(Scope::Ncdu, BY_ITEMS, |w| w.keys.sort_items),
    row(Scope::Ncdu, BY_MODIFIED, |w| w.keys.sort_modified),
    mac_only(row(Scope::Ncdu, BY_ADDED, |w| w.keys.sort_added)),
    row(Scope::Ncdu, &[(C('t'), A::FoldersFirst)], |w| w.keys.folders_first),
    row(Scope::Ncdu, &[(C('c'), A::ShowItems)], |w| w.keys.show_items),
    row(Scope::Ncdu, &[(C('m'), A::ShowModified)], |w| w.keys.show_modified),
    mac_only(row(Scope::Ncdu, &[(C('a'), A::ShowAdded)], |w| w.keys.show_added)),
    row(Scope::Ncdu, &[(C('e'), A::ShowHidden)], |w| w.keys.show_hidden),
    row(Scope::Ncdu, &[(C('F'), A::Largest)], |w| w.keys.largest),
    row(Scope::Ncdu, &[(C(' '), A::Mark)], |w| w.keys.mark),
    row(Scope::Ncdu, &[(C('d'), A::Delete)], |w| w.keys.delete_open),
    row(Scope::Ncdu, &[(C('D'), A::DeleteForGood)], |w| {
        w.keys.delete_open_for_good
    }),
    // The Smart tab.
    row(Scope::Smart, ARROWS, |w| w.keys.navigate),
    row(Scope::Smart, PAGES, |w| w.keys.page),
    row(Scope::Smart, HALF_PAGES, |w| w.keys.half_page),
    row(Scope::Smart, ENDS, |w| w.keys.first_last),
    row(Scope::Smart, BY_SIZE, |w| w.keys.sort_size),
    row(Scope::Smart, BY_NAME, |w| w.keys.sort_name),
    row(Scope::Smart, BY_ITEMS, |w| w.keys.sort_items),
    row(Scope::Smart, BY_MODIFIED, |w| w.keys.sort_modified),
    mac_only(row(Scope::Smart, BY_ADDED, |w| w.keys.sort_added)),
    row(Scope::Smart, &[(Code(K::Right), A::Expand), (C('l'), A::Expand)], |w| {
        w.keys.open_group_or_folder
    }),
    row(Scope::Smart, &[(Code(K::Left), A::Parent), (C('h'), A::Parent)], |w| {
        w.keys.close_group
    }),
    row(Scope::Smart, &[(Code(K::Enter), A::Open)], |w| w.keys.show_or_open),
    row(Scope::Smart, &[(C(' '), A::Mark)], |w| w.keys.tick),
    row(Scope::Smart, &[(C('S'), A::TickSuggested)], |w| w.keys.tick_suggested),
    row(Scope::Smart, &[(C('d'), A::Delete)], |w| w.keys.delete_ticked),
    row(Scope::Smart, &[(C('D'), A::DeleteForGood)], |w| {
        w.keys.delete_ticked_for_good
    }),
    // The Duplicates tab.
    row(Scope::Duplicates, ARROWS, |w| w.keys.navigate),
    row(Scope::Duplicates, PAGES, |w| w.keys.page),
    row(Scope::Duplicates, HALF_PAGES, |w| w.keys.half_page),
    row(Scope::Duplicates, ENDS, |w| w.keys.first_last),
    row(Scope::Duplicates, BY_SIZE, |w| w.keys.sort_size),
    row(Scope::Duplicates, BY_NAME, |w| w.keys.sort_name),
    row(Scope::Duplicates, BY_ITEMS, |w| w.keys.sort_items),
    row(Scope::Duplicates, BY_MODIFIED, |w| w.keys.sort_modified),
    mac_only(row(Scope::Duplicates, BY_ADDED, |w| w.keys.sort_added)),
    row(Scope::Duplicates, &[(Code(K::Enter), A::Open)], |w| w.keys.expand),
    row(Scope::Duplicates, &[(C(' '), A::Mark)], |w| w.keys.mark_copies),
    row(
        Scope::Duplicates,
        &[(Code(K::Right), A::Expand), (C('l'), A::Expand)],
        |w| w.keys.open_group_or_copy,
    ),
    row(
        Scope::Duplicates,
        &[(Code(K::Left), A::Parent), (C('h'), A::Parent)],
        |w| w.keys.close_copies,
    ),
    row(Scope::Duplicates, &[(C('p'), A::Pause)], |w| w.keys.pause),
    row(Scope::Duplicates, &[(C('R'), A::Reference)], |w| w.keys.reference),
    row(Scope::Duplicates, &[(C('O'), A::Rank)], |w| w.keys.rank),
    row(Scope::Duplicates, &[(C('K'), A::Original)], |w| w.keys.keep_copy),
    row(Scope::Duplicates, &[(C('c'), A::Replace(How::Clone))], |w| {
        w.keys.clone_copies
    }),
    row(Scope::Duplicates, &[(C('L'), A::Replace(How::Link))], |w| {
        w.keys.link_copies
    }),
    row(Scope::Duplicates, &[(C('d'), A::Delete)], |w| w.keys.delete_copies),
    row(Scope::Duplicates, &[(C('D'), A::DeleteForGood)], |w| {
        w.keys.delete_copies_for_good
    }),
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
    row(Scope::Dialog, ARROWS, |w| w.keys.scroll_line),
    row(Scope::Dialog, PAGES, |w| w.keys.scroll_page),
    row(Scope::Dialog, HALF_PAGES, |w| w.keys.scroll_half_page),
    row(Scope::Dialog, ENDS, |w| w.keys.top_bottom),
    // Asked whether to quit while a delete or replace runs.
    row(
        Scope::Quitting,
        &[
            (C('q'), A::Confirm),
            (C('y'), A::Confirm),
            (Code(K::Enter), A::Confirm),
            (Ctrl('c'), A::Confirm),
        ],
        |w| w.keys.stop_and_quit,
    ),
    row(Scope::Quitting, &[(C('n'), A::Keep), (Code(K::Esc), A::Keep)], |w| {
        w.keys.carry_on
    }),
    row(Scope::Quitting, ARROWS, |w| w.keys.scroll_line),
    row(Scope::Quitting, PAGES, |w| w.keys.scroll_page),
    row(Scope::Quitting, HALF_PAGES, |w| w.keys.scroll_half_page),
    row(Scope::Quitting, ENDS, |w| w.keys.top_bottom),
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
        &[
            (Code(K::Enter), A::Close),
            (C('q'), A::Close),
            (C('o'), A::Close),
            (Code(K::Esc), A::Close),
        ],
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
    row(Scope::Errors, PAGES, |w| w.keys.page),
    row(Scope::Errors, HALF_PAGES, |w| w.keys.half_page),
    row(Scope::Errors, ENDS, |w| w.keys.first_last),
    row(Scope::Errors, &[(C('r'), A::Retry)], |w| w.keys.retry),
    row(Scope::Errors, TABS, |w| w.keys.tabs_open),
    row(
        Scope::Errors,
        &[(C('q'), A::Close), (C('!'), A::Close), (Code(K::Esc), A::Close)],
        |w| w.keys.close,
    ),
    // The delete or replace under way and those waiting.
    row(Scope::Queue, ARROWS, |w| w.keys.choose_waiting),
    row(Scope::Queue, PAGES, |w| w.keys.page),
    row(Scope::Queue, HALF_PAGES, |w| w.keys.half_page),
    row(Scope::Queue, ENDS, |w| w.keys.first_last),
    row(Scope::Queue, &[(C('x'), A::CallOff)], |w| w.keys.call_off),
    row(Scope::Queue, TABS, |w| w.keys.tabs_open),
    row(
        Scope::Queue,
        &[(C('q'), A::Close), (C('Q'), A::Close), (Code(K::Esc), A::Close)],
        |w| w.keys.close,
    ),
    // The help. What is typed goes into its search, so no letter is a key
    // here.
    row(Scope::Help, &[(Code(K::Up), A::Up), (Code(K::Down), A::Down)], |w| {
        w.keys.scroll_line
    }),
    row(
        Scope::Help,
        &[(Code(K::PageUp), A::PageUp), (Code(K::PageDown), A::PageDown)],
        |w| w.keys.scroll_page,
    ),
    row(Scope::Help, &[(Code(K::Home), A::Home), (Code(K::End), A::End)], |w| {
        w.keys.top_bottom
    }),
    row(Scope::Help, &[(Code(K::Esc), A::Close)], |w| w.keys.help_esc),
    row(Scope::Help, &[(Code(K::Enter), A::Close)], |w| w.keys.close),
];

/// Where a list's cursor at row `cursor` goes with `action`, the list's
/// last row being `last` and `page` rows showing; none if `action` doesn't
/// move it.
pub fn moved(action: Action, cursor: usize, last: usize, page: usize) -> Option<usize> {
    let page = page.max(1);
    let half = (page / 2).max(1);
    let to = match action {
        Action::Down => cursor + 1,
        Action::Up => cursor.saturating_sub(1),
        Action::PageDown => cursor + page,
        Action::PageUp => cursor.saturating_sub(page),
        Action::HalfPageDown => cursor + half,
        Action::HalfPageUp => cursor.saturating_sub(half),
        Action::Home => 0,
        Action::End => last,
        _ => return None,
    };
    Some(to.min(last))
}

/// `k` typed into the line of text `line`, as in the help's search and the
/// filter's patterns: a letter added; Backspace deletes one; with Ctrl or
/// ⌘, or as Ctrl-u, it clears the line. False if `k` is none of those, for
/// the keys to say what it does.
pub fn typed(line: &mut String, k: &KeyEvent) -> bool {
    let held = k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER);
    match k.code {
        KeyCode::Backspace if held => line.clear(),
        KeyCode::Backspace => {
            line.pop();
        }
        KeyCode::Char('u') if k.modifiers == KeyModifiers::CONTROL => line.clear(),
        KeyCode::Char(c) if !held && !k.modifiers.contains(KeyModifiers::ALT) => line.push(c),
        _ => return false,
    }
    true
}

/// What `k` does in `scope`, if anything.
pub fn action(scope: Scope, k: &KeyEvent) -> Option<Action> {
    rows()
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
            let only = if r.mac_only {
                format!(" {}", w.keys.mac_only)
            } else {
                String::new()
            };
            out.push_str(&format!("| {} | {}{only} |\n", r.label(w), (r.what)(w)));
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
