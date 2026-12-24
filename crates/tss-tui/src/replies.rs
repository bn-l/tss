//! A terminal's answers that come too late to be answers: tss asks for its
//! colours before it reads the keyboard, and stops waiting after a while.
//! Over a slow connection the answer (`ESC ] 11 ; rgb:1b1b/2f2f/3d3d`, then
//! BEL or `ESC \`) comes after that, on the keyboard, where each of its
//! characters would be a key: `b` opens a shell, `r` scans again. None is
//! typed by hand, so whatever has exactly that shape is dropped.

use std::time::Instant;

use crossterm::event::{Event, KeyCode, KeyModifiers};

/// The most characters of colour an answer holds: four parts of four
/// digits, and the slashes between them.
const MOST_COLOUR: usize = 19;

/// Takes late answers out of what is read from the keyboard.
#[derive(Debug, Default)]
pub struct Replies {
    /// What may yet be the start of an answer, held until it is or isn't.
    held: Vec<(Instant, Event)>,
    /// Its characters after `ESC ]`.
    text: String,
    /// `ESC` alone came where an answer may end: `\` ends it.
    ending: bool,
}

impl Replies {
    /// What to hand on now that `event` was read at `read`: it, nothing
    /// while it may be of an answer, or, once it can't be, all that was
    /// held and it.
    pub fn pass(&mut self, read: Instant, event: Event) -> Vec<(Instant, Event)> {
        let Event::Key(key) = event else {
            // The window resized while an answer came is no part of it.
            return vec![(read, event)];
        };
        let typed = match key.code {
            KeyCode::Char(c) => Some(c),
            _ => None,
        };
        let plain = (key.modifiers - KeyModifiers::SHIFT).is_empty();
        let opens = typed == Some(']') && key.modifiers == KeyModifiers::ALT;
        if self.held.is_empty() {
            if !opens {
                return vec![(read, event)];
            }
            self.held.push((read, event));
            return Vec::new();
        }
        // An answer whole up to here, which this may end.
        if colour(&self.text).is_some_and(|c| !c.is_empty()) {
            let ends = match typed {
                Some('g') => key.modifiers == KeyModifiers::CONTROL,
                Some('\\') => key.modifiers == KeyModifiers::ALT || (self.ending && plain),
                _ => false,
            };
            if ends {
                tracing::debug!(answer = self.text, "the terminal's answer came too late; dropped");
                self.forget();
                return Vec::new();
            }
            if key.code == KeyCode::Esc && !self.ending {
                self.ending = true;
                self.held.push((read, event));
                return Vec::new();
            }
        }
        if let Some(c) = typed.filter(|_| plain && !self.ending) {
            self.text.push(c);
            if starts_one(&self.text) {
                self.held.push((read, event));
                return Vec::new();
            }
        }
        // No answer after all, though this key may start one.
        let mut out = self.forget();
        out.extend(self.pass(read, event));
        out
    }

    /// Nothing more has come for a moment: a key held that is only like the
    /// start of an answer is handed on. An answer cut in two by the
    /// connection is still waited for.
    pub fn quiet(&mut self) -> Vec<(Instant, Event)> {
        if self.text.len() < 3 { self.forget() } else { Vec::new() }
    }

    /// Starts afresh; what was held.
    fn forget(&mut self) -> Vec<(Instant, Event)> {
        self.text.clear();
        self.ending = false;
        std::mem::take(&mut self.held)
    }
}

/// The colour in `text`, an answer after its `ESC ]`, as far as it goes;
/// none if it hasn't come to one, or is no answer.
fn colour(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("10;").or_else(|| text.strip_prefix("11;"))?;
    let colour = rest.strip_prefix("rgb:").or_else(|| rest.strip_prefix("rgba:"))?;
    (colour.len() <= MOST_COLOUR && colour.chars().all(|c| c.is_ascii_hexdigit() || c == '/')).then_some(colour)
}

/// Whether an answer may start with `text`.
fn starts_one(text: &str) -> bool {
    colour(text).is_some()
        || ["10;rgb:", "11;rgb:", "10;rgba:", "11;rgba:"]
            .iter()
            .any(|whole| whole.starts_with(text))
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyEvent;
    use proptest::prelude::*;

    use super::*;

    /// How a terminal ends an answer, as each reaches tss: BEL, `ESC \` in
    /// one read, and the same in two.
    const ENDS: [&[(KeyCode, KeyModifiers)]; 3] = [
        &[(KeyCode::Char('g'), KeyModifiers::CONTROL)],
        &[(KeyCode::Char('\\'), KeyModifiers::ALT)],
        &[
            (KeyCode::Esc, KeyModifiers::NONE),
            (KeyCode::Char('\\'), KeyModifiers::NONE),
        ],
    ];

    /// An answer to OSC `code`, as the keys it is read as.
    fn answer(code: u8, colour: &str, end: usize) -> Vec<Event> {
        let shift = |c: char| {
            if c.is_ascii_uppercase() {
                KeyModifiers::SHIFT
            } else {
                KeyModifiers::NONE
            }
        };
        let text = format!("{code};rgb:{colour}");
        std::iter::once((KeyCode::Char(']'), KeyModifiers::ALT))
            .chain(text.chars().map(|c| (KeyCode::Char(c), shift(c))))
            .chain(ENDS[end].iter().copied())
            .map(|(code, with)| Event::Key(KeyEvent::new(code, with)))
            .collect()
    }

    /// Everything `events` hands on, read one after another, and nothing
    /// more coming after.
    fn passed(events: &[Event]) -> Vec<Event> {
        let mut replies = Replies::default();
        let now = Instant::now();
        let mut out: Vec<Event> = events
            .iter()
            .flat_map(|e| replies.pass(now, e.clone()))
            .map(|(_, e)| e)
            .collect();
        out.extend(replies.quiet().into_iter().map(|(_, e)| e));
        out
    }

    /// A key a person may press, those an answer is made of often.
    fn any_key() -> impl Strategy<Value = Event> {
        let code = prop_oneof![
            4 => prop::sample::select("]10;rgb:af/09\\g".chars().collect::<Vec<_>>()).prop_map(KeyCode::Char),
            2 => any::<char>().prop_map(KeyCode::Char),
            1 => Just(KeyCode::Esc),
            1 => Just(KeyCode::Down),
        ];
        let with = prop_oneof![
            4 => Just(KeyModifiers::NONE),
            1 => Just(KeyModifiers::ALT),
            1 => Just(KeyModifiers::CONTROL),
        ];
        (code, with).prop_map(|(code, with)| Event::Key(KeyEvent::new(code, with)))
    }

    proptest! {
        #[test]
        fn answers_among_keys_are_dropped_and_every_key_is_handed_on_in_order(
            before in prop::collection::vec(any_key(), 0..12),
            between in prop::collection::vec(any_key(), 0..12),
            after in prop::collection::vec(any_key(), 0..12),
            colours in prop::collection::vec("[0-9a-fA-F]{1,4}/[0-9a-fA-F]{1,4}/[0-9a-fA-F]{1,4}", 2),
            ends in prop::collection::vec(0..ENDS.len(), 2),
        ) {
            // Act: the two answers among keys, and the keys alone.
            let [first, second] = [answer(10, &colours[0], ends[0]), answer(11, &colours[1], ends[1])];
            let all: Vec<Event> = [&before, &first, &between, &second, &after].into_iter().flatten().cloned().collect();
            let typed: Vec<Event> = [before, between, after].concat();

            // Assert
            prop_assert_eq!(passed(&all), typed);
        }
    }

    #[test]
    fn alt_and_a_bracket_pressed_alone_is_handed_on_once_nothing_follows() {
        // Arrange
        let mut replies = Replies::default();
        let now = Instant::now();
        let bracket = Event::Key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::ALT));

        // Act
        let at_once = replies.pass(now, bracket.clone());
        let after = replies.quiet();

        // Assert
        assert!(at_once.is_empty());
        assert_eq!(after, [(now, bracket)]);
    }
}
