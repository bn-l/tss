use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use tss_strings::STRINGS;

#[test]
fn no_key_does_two_things_in_one_place() {
    for scope in Scope::ORDER {
        // Arrange
        let keys: Vec<(Key, Action)> = ROWS
            .iter()
            .filter(|r| r.scope == scope)
            .flat_map(|r| r.keys.iter().copied())
            .collect();

        // Act and assert
        for (i, (k, a)) in keys.iter().enumerate() {
            for (k2, a2) in &keys[i + 1..] {
                assert!(k != k2 || a == a2, "{scope:?}: {k:?} is both {a:?} and {a2:?}");
            }
        }
    }
}

#[test]
fn every_tabs_list_moves_by_the_same_keys_vims_among_them() {
    // Arrange
    let key = |code, modifiers| KeyEvent::new(code, modifiers);
    let moves = [
        (key(KeyCode::Char('g'), KeyModifiers::NONE), Action::Home),
        (key(KeyCode::Char('G'), KeyModifiers::SHIFT), Action::End),
        (key(KeyCode::Home, KeyModifiers::NONE), Action::Home),
        (key(KeyCode::End, KeyModifiers::NONE), Action::End),
        (key(KeyCode::Char('d'), KeyModifiers::CONTROL), Action::HalfPageDown),
        (key(KeyCode::Char('u'), KeyModifiers::CONTROL), Action::HalfPageUp),
        (key(KeyCode::PageDown, KeyModifiers::NONE), Action::PageDown),
        (key(KeyCode::PageUp, KeyModifiers::NONE), Action::PageUp),
        (key(KeyCode::Char('j'), KeyModifiers::NONE), Action::Down),
        (key(KeyCode::Char('k'), KeyModifiers::NONE), Action::Up),
    ];

    for scope in [Scope::Ncdu, Scope::Smart, Scope::Duplicates] {
        // Act
        let got: Vec<Option<Action>> = moves.iter().map(|(k, _)| action(scope, k)).collect();

        // Assert
        let wanted: Vec<Option<Action>> = moves.iter().map(|&(_, a)| Some(a)).collect();
        assert_eq!(got, wanted, "{scope:?}");
    }
}

#[test]
fn a_key_is_found_with_its_modifiers_and_only_with_them() {
    // Arrange
    let key = |code, modifiers| KeyEvent::new(code, modifiers);

    // Act
    let got = [
        action(Scope::All, &key(KeyCode::Char('r'), KeyModifiers::NONE)),
        action(Scope::All, &key(KeyCode::Char('r'), KeyModifiers::CONTROL)),
        action(Scope::All, &key(KeyCode::Char('r'), KeyModifiers::SUPER)),
        action(Scope::All, &key(KeyCode::Char('d'), KeyModifiers::CONTROL)),
        action(Scope::Ncdu, &key(KeyCode::Char('C'), KeyModifiers::SHIFT)),
        action(Scope::Ncdu, &key(KeyCode::Char('s'), KeyModifiers::ALT)),
    ];

    // Assert: Ctrl-d is no delete, Alt-s no sort, and Shift is part of the
    // letter.
    assert_eq!(
        got,
        [
            Some(Action::Rescan),
            Some(Action::Reveal),
            Some(Action::Reveal),
            None,
            Some(Action::Sort(tss_config::NcduSort::Items)),
            None,
        ]
    );
}

#[test]
fn the_keys_read_as_people_write_them() {
    // Arrange
    let navigate = ROWS.iter().find(|r| r.scope == Scope::Ncdu).expect("a row");
    let quit = ROWS
        .iter()
        .find(|r| r.keys.contains(&(Key::Char('q'), Action::Quit)))
        .expect("quit");

    // Act
    let labels = [navigate.label(&STRINGS), quit.label(&STRINGS)];

    // Assert
    assert_eq!(labels, ["`↑` `↓`, `j` `k`", "`q`, `Ctrl-c`"]);
}

#[test]
fn the_tab_keys_name_every_tab() {
    // Act
    let said = STRINGS.keys.tabs;

    // Assert
    for tab in crate::app::Tab::ALL {
        assert!(said.contains(tab.label(&STRINGS)), "{tab:?} missing from {said:?}");
    }
}

#[test]
fn a_key_for_what_macos_alone_has_is_in_the_list_of_keys_everywhere_and_said_to_be_its_alone() {
    // Act
    let md = markdown(&STRINGS);

    // Assert: on each tab, and pressed it does something on macOS only.
    let lines: Vec<&str> = md.lines().filter(|l| l.starts_with("| `A` |")).collect();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines.iter().all(|l| l.contains("macOS only.")), "{lines:?}");
    assert_eq!(md.matches("macOS only.").count(), 4, "`a` alone besides");
    for scope in [Scope::Ncdu, Scope::Smart, Scope::Duplicates] {
        let does = action(scope, &KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT));
        assert_eq!(does.is_some(), cfg!(target_os = "macos"), "{scope:?}: {does:?}");
    }
}

#[test]
fn the_list_of_keys_has_every_place_and_row() {
    // Act
    let md = markdown(&STRINGS);

    // Assert
    for scope in Scope::ORDER {
        assert!(md.contains(&format!("## {}\n", scope.title(&STRINGS))), "{scope:?}");
    }
    let rows = md
        .lines()
        .filter(|l| l.starts_with("| ") && !l.starts_with("| Key"))
        .count();
    assert_eq!(rows, ROWS.len());
}
