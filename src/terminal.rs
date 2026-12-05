use std::io::{self, Write};

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    KeyCode, KeyEventKind, KeyModifiers,
};
use crossterm::terminal::{
    Clear, ClearType, DisableLineWrap, EnableLineWrap, EnterAlternateScreen, LeaveAlternateScreen,
    disable_raw_mode, enable_raw_mode,
};
use crossterm::{execute, queue};
use iocraft::{Canvas, FullscreenMouseEvent, KeyEvent, TerminalEvent};
use serde::{Serialize, de::DeserializeOwned};

pub(crate) struct Terminal;

impl Terminal {
    pub fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let terminal = Self;
        execute!(
            io::stdout(),
            EnterAlternateScreen,
            DisableLineWrap,
            Hide,
            EnableMouseCapture,
            EnableBracketedPaste,
        )?;
        Ok(terminal)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            DisableMouseCapture,
            Show,
            EnableLineWrap,
            LeaveAlternateScreen,
        );
        let _ = disable_raw_mode();
    }
}

pub(crate) fn dimensions() -> (u16, u16) {
    match crossterm::terminal::size() {
        Ok((columns, rows)) if columns != 0 && rows != 0 => (columns, rows),
        _ => (80, 24),
    }
}

pub(crate) fn encode(canvas: &Canvas) -> io::Result<String> {
    let mut output = Vec::new();
    canvas.write_ansi(&mut output)?;
    if output.ends_with(b"\r\n") {
        output.truncate(output.len() - 2);
    }
    String::from_utf8(output).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub(crate) fn paint(frame: &str) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    queue!(stdout, MoveTo(0, 0), Clear(ClearType::All))?;
    stdout.write_all(frame.as_bytes())?;
    stdout.flush()
}

pub(crate) fn draw(canvas: &Canvas) -> io::Result<()> {
    paint(&encode(canvas)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent as CrosstermKey, MouseButton, MouseEvent, MouseEventKind};

    #[test]
    fn encoding_avoids_scrolling_on_the_final_row() -> io::Result<()> {
        let canvas = Canvas::new(8, 2);
        let text = encode(&canvas)?;
        assert_eq!(text.matches("\r\n").count(), 1);
        assert!(!text.ends_with("\r\n"));
        Ok(())
    }
}
