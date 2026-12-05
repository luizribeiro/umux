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

use crate::QuitPolicy;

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

pub(crate) fn host_quit(policy: QuitPolicy, event: &Event) -> bool {
    policy == QuitPolicy::HostShortcut
        && matches!(event, Event::Key(key)
            if key.kind == KeyEventKind::Press &&
               key.code == KeyCode::Char('q') &&
               key.modifiers == KeyModifiers::CONTROL)
}

fn convert<T: DeserializeOwned>(value: impl Serialize) -> io::Result<T> {
    Ok(serde_json::from_value(serde_json::to_value(value)?)?)
}

pub(crate) fn to_iocraft(event: Event) -> io::Result<Option<TerminalEvent>> {
    Ok(Some(match event {
        Event::Key(event) => {
            let mut key = KeyEvent::new(convert(event.kind)?, convert(event.code)?);
            key.modifiers = convert(event.modifiers)?;
            TerminalEvent::Key(key)
        }
        Event::Mouse(event) => {
            let mut mouse =
                FullscreenMouseEvent::new(convert(event.kind)?, event.column, event.row);
            mouse.modifiers = convert(event.modifiers)?;
            TerminalEvent::FullscreenMouse(mouse)
        }
        Event::Paste(text) => TerminalEvent::BracketedPaste(text),
        Event::Resize(columns, rows) => TerminalEvent::Resize(columns, rows),
        _ => return Ok(None),
    }))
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
    fn application_quit_policy_leaves_ctrl_q_for_input() -> io::Result<()> {
        let event = Event::Key(CrosstermKey::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
        assert!(host_quit(QuitPolicy::default(), &event));
        assert!(!host_quit(QuitPolicy::Application, &event));
        assert!(matches!(to_iocraft(event)?, Some(TerminalEvent::Key(key))
            if key.code == iocraft::KeyCode::Char('q') &&
                key.modifiers == iocraft::KeyModifiers::CONTROL));
        Ok(())
    }

    #[test]
    fn input_preserves_modifiers_paste_and_coordinates() -> io::Result<()> {
        let event = Event::Key(CrosstermKey::new(KeyCode::Char('Ω'), KeyModifiers::ALT));
        assert!(matches!(to_iocraft(event)?, Some(TerminalEvent::Key(key))
            if key.code == iocraft::KeyCode::Char('Ω') &&
                key.modifiers == iocraft::KeyModifiers::ALT));
        let event = Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 12,
            row: 5,
            modifiers: KeyModifiers::SHIFT,
        });
        assert!(
            matches!(to_iocraft(event)?, Some(TerminalEvent::FullscreenMouse(mouse))
            if mouse.column == 12 && mouse.row == 5)
        );
        assert!(matches!(to_iocraft(Event::Paste(String::from("a\nb")))?,
            Some(TerminalEvent::BracketedPaste(text)) if text == "a\nb"));
        assert!(to_iocraft(Event::FocusLost)?.is_none());
        Ok(())
    }

    #[test]
    fn encoding_avoids_scrolling_on_the_final_row() -> io::Result<()> {
        let canvas = Canvas::new(8, 2);
        let text = encode(&canvas)?;
        assert_eq!(text.matches("\r\n").count(), 1);
        assert!(!text.ends_with("\r\n"));
        Ok(())
    }
}
