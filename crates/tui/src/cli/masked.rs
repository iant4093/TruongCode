//! Edit a private terminal answer without displaying its text, length or cursor.

use crate::tui::terminal::Prompt;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::io::{self, Write};
use zeroize::{Zeroize, Zeroizing};

pub(super) fn read_masked_input(prompt: Option<&str>, max_bytes: usize) -> io::Result<String> {
    read_checked_input(prompt, max_bytes, |_| Ok(()))
}

/// Keep validation and retries in one raw-mode scope. Only a rejected,
/// nonempty answer is available for editing, only on this question, and
/// never after a new answer starts. Validation messages must be public.
pub(super) fn read_checked_input(
    prompt: Option<&str>,
    max_bytes: usize,
    check: impl Fn(&str) -> Result<(), String>,
) -> io::Result<String> {
    let mut answer = Prompt::run(
        || Ok(()),
        |input| {
            let mut retry: Option<Zeroizing<String>> = None;
            loop {
                // Disable echo before the prompt, including for fast pastes.
                if let Some(prompt) = prompt {
                    write!(io::stderr(), "{prompt}")?;
                    io::stderr().flush()?;
                }
                let mut editor = Editor::new(max_bytes);
                let value = loop {
                    let Event::Key(key) = input.read()? else {
                        continue;
                    };
                    if key.kind == KeyEventKind::Release {
                        continue;
                    }
                    if key.code == KeyCode::Up
                        && key.kind == KeyEventKind::Press
                        && key.modifiers.is_empty()
                        && !editor.has_input()
                    {
                        if let Some(previous) = retry.take() {
                            editor.left = previous;
                            write!(io::stderr(), "Editing previous entry · Ctrl+U clears ")?;
                            io::stderr().flush()?;
                        }
                        continue;
                    }
                    if editor.handle(key)? {
                        break editor.finish()?;
                    }
                    if editor.has_input()
                        || (key.modifiers.contains(KeyModifiers::CONTROL)
                            && matches!(key.code, KeyCode::Char('u' | 'U')))
                    {
                        retry = None;
                    }
                };
                match check(&value) {
                    Ok(()) => return Ok(value),
                    Err(reason) => {
                        write!(io::stderr(), "\r\n{reason}\r\n")?;
                        retry = (!value.is_empty()).then_some(value);
                        if retry.is_some() {
                            write!(
                                io::stderr(),
                                "↑ Edit previous entry or type a new answer\r\n"
                            )?;
                        }
                    }
                }
            }
        },
    )?;
    // Keep the answer guarded until signals and terminal restoration succeed.
    Ok(std::mem::take(&mut *answer))
}

// The right side is stored in reverse scalar order. Inserting or deleting
// in the middle does not shift a long suffix with each keypress.
pub(super) struct Editor {
    left: Zeroizing<String>,
    right: Zeroizing<String>,
    max_bytes: usize,
    too_long: bool,
}

// A normal String reallocation could leave an old copy behind. Grow
// explicitly so the previous allocation is wiped by its guard.
fn push(side: &mut Zeroizing<String>, c: char) {
    if side.capacity() - side.len() < c.len_utf8() {
        let capacity = side.capacity().saturating_mul(2).max(16);
        let mut next = Zeroizing::new(String::with_capacity(capacity));
        next.push_str(side);
        *side = next;
    }
    side.push(c);
}

// Wipe removed scalars, including those moved to the other side, so
// deleted text does not stay in spare capacity of the returned string.
fn pop(side: &mut Zeroizing<String>) -> Option<char> {
    let c = side.chars().next_back()?;
    let index = side.len() - c.len_utf8();
    side[index..].zeroize();
    side.truncate(index);
    Some(c)
}

impl Editor {
    pub(super) fn new(max_bytes: usize) -> Self {
        Self {
            left: Zeroizing::default(),
            right: Zeroizing::default(),
            max_bytes,
            too_long: false,
        }
    }

    /// A choice shortcut must not replace any private input, including
    /// an oversized answer which still needs to be drained.
    pub(super) fn has_input(&self) -> bool {
        self.too_long || !self.left.is_empty() || !self.right.is_empty()
    }

    pub(super) fn finish(mut self) -> io::Result<Zeroizing<String>> {
        if self.too_long {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Input was too long.",
            ));
        }
        self.end();
        Ok(self.left)
    }

    // Used by ordinary (unmasked) command prompts only. Borrow the two
    // halves so drawing never needs to duplicate the entire answer.
    pub(super) fn halves(&self) -> (&str, &str) {
        (&self.left, &self.right)
    }

    fn end(&mut self) {
        while let Some(c) = pop(&mut self.right) {
            push(&mut self.left, c);
        }
    }

    pub(super) fn handle(&mut self, key: KeyEvent) -> io::Result<bool> {
        if key.kind == KeyEventKind::Release {
            return Ok(false);
        }
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let code = match key.code {
            KeyCode::Char(c) if control => match c.to_ascii_lowercase() {
                'c' | 'd' => KeyCode::Esc,
                'a' => KeyCode::Home,
                'e' => KeyCode::End,
                'b' => KeyCode::Left,
                'f' => KeyCode::Right,
                'k' => {
                    self.right.zeroize();
                    return Ok(false);
                }
                'u' => {
                    self.left.zeroize();
                    self.right.zeroize();
                    return Ok(false);
                }
                _ => return Ok(false),
            },
            code => code,
        };
        match code {
            KeyCode::Esc => {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Secret entry cancelled",
                ));
            }
            KeyCode::Enter => return Ok(true),
            // Drain the rest of an oversized paste through Enter, so no
            // prefix can be submitted or spill into the next question.
            _ if self.too_long => {}
            KeyCode::Left => {
                if let Some(c) = pop(&mut self.left) {
                    push(&mut self.right, c);
                }
            }
            KeyCode::Right => {
                if let Some(c) = pop(&mut self.right) {
                    push(&mut self.left, c);
                }
            }
            KeyCode::Home => {
                while let Some(c) = pop(&mut self.left) {
                    push(&mut self.right, c);
                }
            }
            KeyCode::End => self.end(),
            KeyCode::Backspace => {
                pop(&mut self.left);
            }
            KeyCode::Delete => {
                pop(&mut self.right);
            }
            KeyCode::Char(c) => {
                let len = self.left.len().saturating_add(self.right.len());
                if len.saturating_add(c.len_utf8()) > self.max_bytes {
                    self.left.zeroize();
                    self.right.zeroize();
                    self.too_long = true;
                } else {
                    push(&mut self.left, c);
                }
            }
            _ => {}
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(editor: &mut Editor, code: KeyCode) {
        assert!(!editor
            .handle(KeyEvent::new(code, KeyModifiers::NONE))
            .unwrap());
    }

    fn control(editor: &mut Editor, c: char) {
        assert!(!editor
            .handle(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
            .unwrap());
    }

    #[test]
    fn unicode_cursor_edits_rejoin_both_sides_at_submission() {
        let mut edit = Editor::new(64);
        for c in "old".chars() {
            press(&mut edit, KeyCode::Char(c));
        }
        control(&mut edit, 'b');
        control(&mut edit, 'u');
        assert!(edit.left.is_empty() && edit.right.is_empty());
        for c in "α🦀東京".chars() {
            press(&mut edit, KeyCode::Char(c));
        }
        control(&mut edit, 'a');
        control(&mut edit, 'f');
        press(&mut edit, KeyCode::Delete);
        press(&mut edit, KeyCode::Char('β'));
        control(&mut edit, 'e');
        control(&mut edit, 'b');
        control(&mut edit, 'k');
        press(&mut edit, KeyCode::Backspace);
        press(&mut edit, KeyCode::Char('🌔'));
        press(&mut edit, KeyCode::Left);
        press(&mut edit, KeyCode::Char('c'));
        assert!(edit.finish().unwrap().as_str() == "αβc🌔");
    }

    #[test]
    fn input_limit_counts_both_sides_and_an_overflow_drains_without_returning_a_prefix() {
        let mut edit = Editor::new(5);
        press(&mut edit, KeyCode::Char('🦀'));
        press(&mut edit, KeyCode::Home);
        press(&mut edit, KeyCode::Char('a'));
        assert!(!edit.too_long);
        press(&mut edit, KeyCode::Char('b'));
        assert!(edit.too_long && edit.left.is_empty() && edit.right.is_empty());
        control(&mut edit, 'u');
        press(&mut edit, KeyCode::Char('z'));
        assert!(edit.left.is_empty() && edit.right.is_empty());
        assert!(edit
            .handle(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap());
        assert!(matches!(edit.finish(), Err(error) if error.kind() == io::ErrorKind::InvalidInput));
    }
}
