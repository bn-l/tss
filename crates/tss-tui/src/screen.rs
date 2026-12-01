//! Something the terminal loop and the recorder can drive: the app, or the
//! studies browser that shows several apps at once.

use crossterm::event::Event;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::App;

pub trait Screen {
    /// Advances the clock to `now` seconds.
    fn tick(&mut self, now: f64);
    fn handle(&mut self, ev: Event);
    fn draw(&mut self, buf: &mut Buffer, area: Rect);
    /// True if the screen must be drawn now.
    fn wants_draw(&self) -> bool;
    /// Seconds until the screen next needs the clock.
    fn next_wake_in(&self) -> f64;
    fn should_quit(&self) -> bool;
    /// Frames drawn so far, for the log.
    fn frames(&self) -> u64;
}

impl Screen for App {
    fn tick(&mut self, now: f64) {
        App::tick(self, now);
    }
    fn handle(&mut self, ev: Event) {
        App::handle(self, ev);
    }
    fn draw(&mut self, buf: &mut Buffer, area: Rect) {
        crate::views::render(self, buf, area);
    }
    fn wants_draw(&self) -> bool {
        App::wants_draw(self)
    }
    fn next_wake_in(&self) -> f64 {
        App::next_wake_in(self)
    }
    fn should_quit(&self) -> bool {
        self.quit
    }
    fn frames(&self) -> u64 {
        self.frames
    }
}
