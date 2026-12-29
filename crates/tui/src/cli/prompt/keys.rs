use std::io::{self, IsTerminal};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::tui::terminal::Prompt;

/// An explicit input source for ordinary data prompts. Interactive
/// confirmations and account operations own their own trusted inputs.
pub struct Keys<'a>(Source<'a>);

pub(super) enum Input {
    Key(KeyEvent),
    Resize(u16),
}

enum Source<'a> {
    Terminal(&'a Prompt),
    Script(&'a str),
}

impl<'a> Keys<'a> {
    /// Interpret a caller-provided sequence as keystrokes. A carriage
    /// return submits a field. A line feed alone never accepts an answer.
    pub fn scripted(sequence: &'a str) -> Self {
        Self(Source::Script(sequence))
    }

    /// Wait for a manual dismissal while the caller displays a status.
    /// The caller chooses the final wording and command exit status.
    pub fn wait_for_cancel(&mut self) -> io::Result<()> {
        loop {
            let key = self.read()?;
            if key.code == KeyCode::Esc
                || (key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('c' | 'C' | 'd' | 'D')))
            {
                return Ok(());
            }
        }
    }

    pub(super) fn read(&mut self) -> io::Result<KeyEvent> {
        loop {
            if let Input::Key(key) = self.read_or_resize()? {
                return Ok(key);
            }
        }
    }

    pub(super) fn read_or_resize(&mut self) -> io::Result<Input> {
        loop {
            let key = match &mut self.0 {
                Source::Terminal(input) => match input.read()? {
                    Event::Resize(width, _) => return Ok(Input::Resize(width)),
                    Event::Key(key)
                        if key.kind == KeyEventKind::Press
                            || key.kind == KeyEventKind::Repeat
                                && !matches!(key.code, KeyCode::Esc | KeyCode::Enter) =>
                    {
                        key
                    }
                    _ => continue,
                },
                Source::Script(seq) => {
                    let Some(c) = seq.chars().next() else {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    };
                    *seq = &seq[c.len_utf8()..];
                    let code = match c {
                        '\n' => continue,
                        '\r' => KeyCode::Enter,
                        '\x08' | '\x7f' => KeyCode::Backspace,
                        '\t' => KeyCode::Tab,
                        '\x1b' => escape(seq),
                        '\x01'..='\x1a' => {
                            return Ok(Input::Key(KeyEvent::new(
                                KeyCode::Char(char::from(b'a' - 1 + c as u8)),
                                KeyModifiers::CONTROL,
                            )));
                        }
                        ch if ch.is_control() => return Err(io::ErrorKind::InvalidData.into()),
                        ch => KeyCode::Char(ch),
                    };
                    KeyEvent::new(code, KeyModifiers::NONE)
                }
            };
            return Ok(Input::Key(key));
        }
    }
}

fn escape(sequence: &mut &str) -> KeyCode {
    for (prefix, code) in [
        ("[A", KeyCode::Up),
        ("[B", KeyCode::Down),
        ("[C", KeyCode::Right),
        ("[D", KeyCode::Left),
        ("[H", KeyCode::Home),
        ("[F", KeyCode::End),
        ("[3~", KeyCode::Delete),
        ("[5~", KeyCode::PageUp),
        ("[6~", KeyCode::PageDown),
    ] {
        if let Some(rest) = sequence.strip_prefix(prefix) {
            *sequence = rest;
            return code;
        }
    }
    KeyCode::Esc
}

/// Acquire a real keyboard for a sequence of prompts. Disable echo before
/// showing the first field. Restore the terminal even on cancellation.
pub fn keyboard<T>(run: impl FnOnce(&mut Keys<'_>) -> io::Result<T>) -> io::Result<T> {
    if !io::stdin().is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "A terminal keyboard is required.",
        ));
    }
    Prompt::run(|| Ok(()), |input| run(&mut Keys(Source::Terminal(input))))
}
