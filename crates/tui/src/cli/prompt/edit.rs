use std::io::{self, Write};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use zeroize::Zeroizing;

use super::{keys::Input, output::checked, Keys, Kind, Output};
use crate::cli::masked::Editor;
use crate::reference::lines::unsafe_character;
use crate::tui::markdown::char_display_width;

const LIMIT: usize = 8192;

/// Show the current editing point even in a narrow terminal. No secret
/// field goes through this path.
fn preview(editor: &Editor, width: usize) -> String {
    let (before, after) = editor.halves();
    let mut left = String::new();
    let mut right = String::new();
    let mut room = width.saturating_sub(3);
    for c in before.chars().rev() {
        let Some(next) = room.checked_sub(char_display_width(c)) else {
            break;
        };
        room = next;
        left.push(c);
    }
    for c in after.chars().rev() {
        let Some(next) = room.checked_sub(char_display_width(c)) else {
            break;
        };
        room = next;
        right.push(c);
    }
    format!("› {}│{right}", left.chars().rev().collect::<String>())
}

impl<W: Write> Output<W> {
    /// Ask for a single line of required text. A rejected answer restarts
    /// this field with the supplied public hint. Use password for secrets.
    pub fn text(
        &mut self,
        keys: &mut Keys<'_>,
        label: &str,
        validate: impl Fn(&str) -> Option<&'static str>,
    ) -> io::Result<String> {
        let mut value = self.line(keys, label, false, validate)?;
        Ok(std::mem::take(&mut *value))
    }

    /// A nonempty answer, held in a zeroizing buffer. Its value, length,
    /// and cursor position are never printed, including during correction.
    pub fn password(&mut self, keys: &mut Keys<'_>, label: &str) -> io::Result<Zeroizing<String>> {
        self.line(keys, label, true, |_| None)
    }

    fn line(
        &mut self,
        keys: &mut Keys<'_>,
        label: &str,
        private: bool,
        validate: impl Fn(&str) -> Option<&'static str>,
    ) -> io::Result<Zeroizing<String>> {
        checked(label)?;
        loop {
            self.message(Kind::Step, label)?;
            let mut editor = Editor::new(LIMIT);
            let result = loop {
                if !private {
                    if let Some(width) = self.field_width() {
                        self.draw_field(&preview(&editor, width))?;
                    }
                }
                let key = match keys.read_or_resize() {
                    Ok(Input::Key(key)) => key,
                    Ok(Input::Resize(width)) => {
                        self.resize(width)?;
                        continue;
                    }
                    Err(err) => break Err(err),
                };
                if matches!(key, KeyEvent{code: KeyCode::Char(c),modifiers,..} if !modifiers.contains(KeyModifiers::CONTROL) && unsafe_character(c))
                {
                    break Err(io::ErrorKind::InvalidInput.into());
                }
                match editor.handle(key) {
                    Ok(true) => break editor.finish(),
                    Ok(false) => {}
                    Err(error) => break Err(error),
                }
            };
            self.clear()?;
            let value = match result {
                Ok(value) => value,
                Err(error) => {
                    if matches!(
                        error.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::UnexpectedEof
                    ) {
                        self.message(Kind::Cancelled, "Cancelled")?;
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    return Err(error);
                }
            };
            let problem = if value.trim().is_empty() {
                Some("A value is required.")
            } else {
                validate(&value)
            };
            if let Some(hint) = problem {
                self.message(Kind::Warning, hint)?;
            } else {
                return Ok(value);
            }
        }
    }
}
