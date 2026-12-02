//! Overlines in the live terminal. A terminal draws an overline (SGR 53)
//! along the very top edge of a cell, as thick as its light box lines, and
//! keeps it alongside whatever character the cell shows. Ratatui's cells have
//! no overline, so the map marks overlined cells with a spare modifier bit,
//! [`OVERLINE`], and [`OverlineBackend`] writes those cells again with the
//! overline on after ratatui's crossterm backend has drawn the frame.

use std::io::{self, Write};

use crossterm::cursor::MoveTo;
use crossterm::queue;
use crossterm::style::{Attribute, Colors, Print, ResetColor, SetAttribute, SetColors};
use ratatui::backend::{Backend, ClearType, CrosstermBackend, IntoCrossterm, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
use ratatui::style::Modifier;

/// A cell with a line along its top edge, in the cell's foreground colour.
/// A bit ratatui leaves unused: its own backends ignore it.
pub const OVERLINE: Modifier = Modifier::from_bits_retain(1 << 15);

/// The crossterm backend, plus overlines on cells marked [`OVERLINE`].
pub struct OverlineBackend<W: Write> {
    inner: CrosstermBackend<W>,
}

impl<W: Write> OverlineBackend<W> {
    pub fn new(writer: W) -> Self {
        OverlineBackend {
            inner: CrosstermBackend::new(writer),
        }
    }
}

impl<W: Write> Backend for OverlineBackend<W> {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let cells: Vec<(u16, u16, &Cell)> = content.collect();
        self.inner.draw(cells.iter().copied())?;
        let mut any = false;
        for &(x, y, cell) in cells.iter().filter(|(_, _, c)| c.modifier.contains(OVERLINE)) {
            any = true;
            queue!(self.inner, MoveTo(x, y), SetAttribute(Attribute::Reset))?;
            for (m, a) in [
                (Modifier::BOLD, Attribute::Bold),
                (Modifier::DIM, Attribute::Dim),
                (Modifier::ITALIC, Attribute::Italic),
                (Modifier::UNDERLINED, Attribute::Underlined),
                (Modifier::REVERSED, Attribute::Reverse),
            ] {
                if cell.modifier.contains(m) {
                    queue!(self.inner, SetAttribute(a))?;
                }
            }
            queue!(
                self.inner,
                SetColors(Colors::new(cell.fg.into_crossterm(), cell.bg.into_crossterm())),
                SetAttribute(Attribute::OverLined),
                Print(cell.symbol()),
            )?;
        }
        if any {
            queue!(self.inner, SetAttribute(Attribute::Reset), ResetColor)?;
        }
        Ok(())
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        self.inner.append_lines(n)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.inner.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> io::Result<Size> {
        self.inner.size()
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> io::Result<()> {
        Backend::flush(&mut self.inner)
    }
}
