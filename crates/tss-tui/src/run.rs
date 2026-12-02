//! The interactive loop: real clock, real terminal.

use std::io::{self, stdout};
use std::time::{Duration, Instant};

use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture};
use crossterm::execute;
use crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};

use crate::app::{App, Options};
use crate::overline::OverlineBackend;
use crate::screen::Screen;

/// Runs the UI until the user quits.
pub fn run(opts: Options) -> io::Result<()> {
    let mut app = App::new(opts);
    run_screen(&mut app)
}

/// Runs any screen in the terminal until it asks to quit.
pub fn run_screen(app: &mut dyn Screen) -> io::Result<()> {
    // Raw mode, the alternate screen and restoring them on a panic; drawing
    // goes through a backend that can also draw overlines.
    drop(ratatui::init());
    let mut terminal = ratatui::Terminal::new(OverlineBackend::new(stdout()))?;
    execute!(stdout(), EnableMouseCapture)?;
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture);
        tracing::error!(%info, "panic");
        prev(info);
    }));
    let size = terminal.size()?;
    tracing::info!(width = size.width, height = size.height, "terminal opened");
    let start = Instant::now();
    let result = (|| -> io::Result<()> {
        loop {
            let now = start.elapsed().as_secs_f64();
            app.tick(now);
            if app.wants_draw() {
                execute!(stdout(), BeginSynchronizedUpdate)?;
                terminal.draw(|f| {
                    let area = f.area();
                    app.draw(f.buffer_mut(), area);
                })?;
                execute!(stdout(), EndSynchronizedUpdate)?;
            }
            let wait = app.next_wake_in().clamp(0.0, 1.0);
            if event::poll(Duration::from_secs_f64(wait))? {
                app.handle(event::read()?);
                while event::poll(Duration::ZERO)? {
                    app.handle(event::read()?);
                }
            }
            if app.should_quit() {
                return Ok(());
            }
        }
    })();
    let _ = execute!(stdout(), DisableMouseCapture);
    ratatui::restore();
    tracing::info!(frames = app.frames(), "terminal closed");
    result
}
