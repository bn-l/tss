//! Headless recording: drives the app with a virtual clock and a script of
//! keys, clicks and waits, and writes an asciinema v2 cast. Used to review the
//! look as pictures and animations, and later for golden-image tests.

use std::fmt::Write as _;
use std::io;
use std::path::PathBuf;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

use crate::app::{App, Options};
use crate::screen::Screen;

/// One step of a recording script.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Wait(f64),
    Key(KeyEvent),
    Click(u16, u16),
    DoubleClick(u16, u16),
    Hover(u16, u16),
    /// Writes a still of the current frame as its own cast, numbered.
    Shot,
}

/// What to record and where.
#[derive(Clone, Debug)]
pub struct RecordSpec {
    pub path: PathBuf,
    pub width: u16,
    pub height: u16,
    pub fps: f64,
    pub script: Vec<Step>,
    /// Write only the last frame (a still), not the animation.
    pub final_only: bool,
}

/// The longest wait a script may ask for, in seconds.
const MAX_WAIT: f64 = 600.0;

/// Parses `wait:1.5 key:Enter key:j click:40,12 dblclick:40,12 hover:10,5 shot`.
/// Steps are separated by spaces or commas between steps.
pub fn parse_script(s: &str) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    for tok in s.split_whitespace() {
        let (op, arg) = tok.split_once(':').unwrap_or((tok, ""));
        let xy = |a: &str| -> Result<(u16, u16), String> {
            let (x, y) = a.split_once(',').ok_or_else(|| format!("expected x,y in {tok}"))?;
            Ok((
                x.parse().map_err(|_| format!("bad x in {tok}"))?,
                y.parse().map_err(|_| format!("bad y in {tok}"))?,
            ))
        };
        out.push(match op {
            "wait" => Step::Wait(
                arg.parse()
                    .ok()
                    .filter(|w: &f64| (0.0..=MAX_WAIT).contains(w))
                    .ok_or_else(|| format!("bad seconds in {tok}: 0 to {MAX_WAIT}"))?,
            ),
            "key" => Step::Key(parse_key(arg).ok_or_else(|| format!("unknown key in {tok}"))?),
            "click" => {
                let (x, y) = xy(arg)?;
                Step::Click(x, y)
            }
            "dblclick" => {
                let (x, y) = xy(arg)?;
                Step::DoubleClick(x, y)
            }
            "hover" => {
                let (x, y) = xy(arg)?;
                Step::Hover(x, y)
            }
            "shot" if arg.is_empty() && !tok.contains(':') => Step::Shot,
            _ => return Err(format!("unknown step {tok}")),
        });
    }
    Ok(out)
}

fn parse_key(s: &str) -> Option<KeyEvent> {
    let (mods, name) = match s.strip_prefix("C-") {
        Some(rest) => (KeyModifiers::CONTROL, rest),
        None => (KeyModifiers::NONE, s),
    };
    let code = match name {
        "Enter" => KeyCode::Enter,
        "Esc" => KeyCode::Esc,
        "Tab" => KeyCode::Tab,
        "BackTab" => KeyCode::BackTab,
        "Backspace" => KeyCode::Backspace,
        "Up" => KeyCode::Up,
        "Down" => KeyCode::Down,
        "Left" => KeyCode::Left,
        "Right" => KeyCode::Right,
        "Space" => KeyCode::Char(' '),
        "Pipe" => KeyCode::Char('|'),
        "Plus" => KeyCode::Char('+'),
        "Minus" => KeyCode::Char('-'),
        "PageDown" => KeyCode::PageDown,
        "PageUp" => KeyCode::PageUp,
        c if c.chars().count() == 1 => KeyCode::Char(c.chars().next()?),
        _ => return None,
    };
    Some(KeyEvent::new(code, mods))
}

/// Runs the script and writes the cast. Returns the number of frames written.
pub fn record(opts: Options, spec: &RecordSpec) -> io::Result<usize> {
    let mut app = App::new(opts);
    record_screen(&mut app, spec)
}

/// Runs the script against any screen and writes the cast.
pub fn record_screen(app: &mut dyn Screen, spec: &RecordSpec) -> io::Result<usize> {
    let mut term = Terminal::new(TestBackend::new(spec.width, spec.height)).unwrap_or_else(|e| match e {});
    let dt = 1.0 / spec.fps.max(1.0);
    let mut t = 0.0;
    let mut frames: Vec<(f64, String)> = Vec::new();
    let mut shots = 0usize;
    let draw = |app: &mut dyn Screen,
                term: &mut Terminal<TestBackend>,
                t: f64,
                frames: &mut Vec<(f64, String)>|
     -> io::Result<()> {
        app.tick(t);
        term.draw(|f| {
            let area = f.area();
            app.draw(f.buffer_mut(), area);
        })
        .unwrap_or_else(|e| match e {});
        frames.push((t, ansi(term.backend().buffer())));
        Ok(())
    };
    draw(app, &mut term, t, &mut frames)?;
    for step in &spec.script {
        match step {
            Step::Wait(secs) => {
                let end = t + secs;
                while t + dt <= end + 1e-9 {
                    t += dt;
                    draw(app, &mut term, t, &mut frames)?;
                }
            }
            Step::Key(k) => {
                app.handle(Event::Key(*k));
                t += dt;
                draw(app, &mut term, t, &mut frames)?;
            }
            Step::Click(x, y) | Step::DoubleClick(x, y) => {
                let clicks = if matches!(step, Step::DoubleClick(..)) { 2 } else { 1 };
                for _ in 0..clicks {
                    app.handle(Event::Mouse(mouse(MouseEventKind::Down(MouseButton::Left), *x, *y)));
                }
                t += dt;
                draw(app, &mut term, t, &mut frames)?;
            }
            Step::Hover(x, y) => {
                app.handle(Event::Mouse(mouse(MouseEventKind::Moved, *x, *y)));
                t += dt;
                draw(app, &mut term, t, &mut frames)?;
            }
            Step::Shot => {
                shots += 1;
                let path = numbered(&spec.path, shots);
                write_cast(&path, spec, &frames[frames.len() - 1..])?;
            }
        }
    }
    let out: &[(f64, String)] = if spec.final_only {
        &frames[frames.len() - 1..]
    } else {
        &frames
    };
    write_cast(&spec.path, spec, out)?;
    Ok(out.len())
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn numbered(path: &std::path::Path, n: usize) -> PathBuf {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("shot");
    path.with_file_name(format!("{stem}-{n:02}.cast"))
}

fn write_cast(path: &std::path::Path, spec: &RecordSpec, frames: &[(f64, String)]) -> io::Result<()> {
    let mut s = format!(
        "{{\"version\": 2, \"width\": {}, \"height\": {}, \"timestamp\": 0, \"env\": {{\"TERM\": \"xterm-256color\"}}}}\n",
        spec.width, spec.height
    );
    let t0 = frames.first().map_or(0.0, |f| f.0);
    for (t, data) in frames {
        let _ = writeln!(s, "[{:.4}, \"o\", \"{}\"]", t - t0, json_escape(data));
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, s)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// The whole screen as escape sequences, written from the top left.
pub fn ansi(buf: &Buffer) -> String {
    let mut s = String::with_capacity(buf.area.area() as usize * 24);
    s.push_str("\x1b[?25l\x1b[H");
    for y in 0..buf.area.height {
        let _ = write!(s, "\x1b[{};1H", y + 1);
        let mut last: Option<(Color, Color, Modifier)> = None;
        for x in 0..buf.area.width {
            let c = &buf[(x, y)];
            let sym = c.symbol();
            if sym.is_empty() {
                continue;
            }
            let style = (c.fg, c.bg, c.modifier);
            if last != Some(style) {
                s.push_str("\x1b[0");
                // Every attribute the interface uses, so recordings match the terminal.
                for (m, code) in [
                    (Modifier::BOLD, ";1"),
                    (Modifier::DIM, ";2"),
                    (Modifier::ITALIC, ";3"),
                    (Modifier::UNDERLINED, ";4"),
                    (Modifier::REVERSED, ";7"),
                    (crate::overline::OVERLINE, ";53"),
                ] {
                    if style.2.contains(m) {
                        s.push_str(code);
                    }
                }
                sgr(&mut s, style.0, true);
                sgr(&mut s, style.1, false);
                s.push('m');
                last = Some(style);
            }
            s.push_str(sym);
        }
    }
    s.push_str("\x1b[0m");
    s
}

fn sgr(s: &mut String, c: Color, fg: bool) {
    match c {
        Color::Rgb(r, g, b) => {
            let _ = write!(s, ";{};2;{r};{g};{b}", if fg { 38 } else { 48 });
        }
        Color::Reset => {}
        Color::Indexed(i) => {
            let _ = write!(s, ";{};5;{i}", if fg { 38 } else { 48 });
        }
        other => {
            let _ = other;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_parse_into_steps() {
        // Arrange
        let s = "wait:1.5 key:Enter key:j click:40,12 shot";

        // Act
        let steps = parse_script(s).expect("valid script");

        // Assert
        assert_eq!(steps.len(), 5);
        assert_eq!(steps[0], Step::Wait(1.5));
        assert_eq!(steps[3], Step::Click(40, 12));
    }

    #[test]
    fn bad_steps_are_reported_not_run() {
        // Arrange: steps that can't be run, or would never end.
        let bad = [
            "wait:abc",
            "wait:",
            "wait:inf",
            "wait:-inf",
            "wait:NaN",
            "wait:1e400",
            "wait:-1",
            "wait:1e9",
            "shot:extra",
            "key:",
            "key:NoSuchKey",
            "click:1",
            "click:a,b",
            "click:99999,1",
            "hover:",
            "frobnicate",
        ];

        for step in bad {
            // Act
            let got = parse_script(&format!("wait:1 {step} key:q"));

            // Assert
            let err = got.expect_err(step);
            assert!(err.contains(step), "{step}: the error doesn't say which step: {err}");
        }
    }

    #[test]
    fn good_steps_are_read_as_written() {
        // Arrange
        let s = "wait:0 wait:1.5 key:Enter click:40,12 dblclick:3,4 hover:0,0 shot";

        // Act
        let steps = parse_script(s).expect("all good");

        // Assert
        assert_eq!(steps.len(), 7);
        assert!(matches!(steps[1], Step::Wait(w) if w == 1.5));
        assert!(matches!(steps[3], Step::Click(40, 12)));
    }
}
