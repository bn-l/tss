use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::strings::STRINGS;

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
