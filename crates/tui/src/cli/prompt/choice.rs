//! A selection returns only data. All actions still require their own review.

use std::{
    collections::BTreeSet,
    io::{self, Write},
};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::text::Line;

use super::{keys::Input, output::checked, Keys, Kind, Output};
use crate::tui::markdown::{wrap_line, WrapMode};

#[derive(PartialEq, Eq)]
enum Mode {
    Single,
    Multiple,
    Search,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Invalid prompt choices.")
}

impl<W: Write> Output<W> {
    /// Pick one data value, returning its index in the original list.
    pub fn select(
        &mut self,
        keys: &mut Keys<'_>,
        label: &str,
        choices: &[&str],
    ) -> io::Result<usize> {
        self.pick(keys, label, choices, Mode::Single, &[])?
            .pop()
            .ok_or_else(invalid)
    }

    /// Choose at least one item. Space toggles a row, A toggles all rows.
    /// The returned indices follow the original list order.
    pub fn multiselect(
        &mut self,
        keys: &mut Keys<'_>,
        label: &str,
        choices: &[&str],
        initial: &[usize],
    ) -> io::Result<Vec<usize>> {
        self.pick(keys, label, choices, Mode::Multiple, initial)
    }

    /// Filter by a case-insensitive substring. Enter with no matches
    /// produces no selection. Escape interrupts the complete field.
    pub fn autocomplete(
        &mut self,
        keys: &mut Keys<'_>,
        label: &str,
        choices: &[&str],
    ) -> io::Result<Option<usize>> {
        Ok(self.pick(keys, label, choices, Mode::Search, &[])?.pop())
    }

    /// Read an ordinary yes/no value. This is not an approval mechanism.
    pub fn boolean(
        &mut self,
        keys: &mut Keys<'_>,
        label: &str,
        mut value: bool,
    ) -> io::Result<bool> {
        self.message(Kind::Step, label)?;
        loop {
            self.draw_field(if value {
                "› Yes   No"
            } else {
                "  Yes › No"
            })?;
            let Some(key) = self.choice_key(keys)? else {
                continue;
            };
            match key.code {
                KeyCode::Char('y' | 'Y') => return Ok(true),
                KeyCode::Char('n' | 'N') => return Ok(false),
                KeyCode::Enter => return Ok(value),
                KeyCode::Left
                | KeyCode::Right
                | KeyCode::Up
                | KeyCode::Down
                | KeyCode::Tab
                | KeyCode::Char('h' | 'l' | ' ') => value = !value,
                _ => {}
            }
        }
    }

    fn choice_key(&mut self, keys: &mut Keys<'_>) -> io::Result<Option<KeyEvent>> {
        let result = keys.read_or_resize();
        if !matches!(result, Ok(Input::Resize(_))) {
            self.clear()?;
        }
        match result {
            Ok(Input::Key(key))
                if key.code == KeyCode::Esc
                    || (key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(key.code, KeyCode::Char('c' | 'C' | 'd' | 'D'))) => {}
            Ok(Input::Key(key)) => {
                return Ok((!key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER))
                .then_some(key))
            }
            Ok(Input::Resize(columns)) => {
                self.resize(columns)?;
                return Ok(None);
            }
            Err(error)
                if !matches!(
                    error.kind(),
                    io::ErrorKind::UnexpectedEof | io::ErrorKind::Interrupted
                ) =>
            {
                return Err(error)
            }
            Err(_) => {}
        }
        self.message(Kind::Cancelled, "Cancelled")?;
        Err(io::ErrorKind::Interrupted.into())
    }

    fn pick(
        &mut self,
        keys: &mut Keys<'_>,
        label: &str,
        choices: &[&str],
        mode: Mode,
        initial: &[usize],
    ) -> io::Result<Vec<usize>> {
        if choices.len() > 4096
            || initial.len() > choices.len()
            || initial.iter().any(|&i| i >= choices.len())
            || (choices.is_empty() && mode != Mode::Search)
        {
            return Err(invalid());
        }
        let mut budget = 256usize * 1024;
        for value in choices {
            if value.trim().is_empty() || value.contains('\n') || value.len() > 1024 {
                return Err(invalid());
            }
            budget = budget.checked_sub(value.len()).ok_or_else(invalid)?;
            checked(value)?;
        }
        self.message(Kind::Step, label)?;
        if self.field_width().is_some() {
            self.message(
                Kind::Info,
                match mode {
                    Mode::Search => "Type to filter · ↑↓ Move · Enter Select",
                    Mode::Multiple => "↑↓ Move · Space Toggle · A All · Enter Done",
                    Mode::Single => "↑↓ Move · Enter Select",
                },
            )?;
        }
        let mut chosen: BTreeSet<_> = initial.iter().copied().collect();
        let mut cursor = 0usize;
        let mut query = String::new();
        let mut matches: Vec<_> = (0..choices.len()).collect();
        let names = (mode == Mode::Search)
            .then(|| choices.iter().map(|s| s.to_lowercase()).collect::<Vec<_>>());
        loop {
            let count = matches.len();
            let current = matches.get(cursor).copied();
            let mut line = if let Some(index) = current {
                let marker = if mode != Mode::Multiple {
                    "›"
                } else if chosen.contains(&index) {
                    "☑"
                } else {
                    "☐"
                };
                format!("{marker} {}/{count} {}", cursor + 1, choices[index])
            } else {
                String::from("No matches")
            };
            if !query.is_empty() {
                line.push_str(" · ");
                line.push_str(&query);
            }
            if let Some(width) = self.field_width() {
                if Line::raw(&line).width() > width {
                    let head = wrap_line(Line::raw(line), width - 1, WrapMode::Hard, &[])
                        .into_iter()
                        .next()
                        .unwrap_or_default();
                    line = format!("{head}…");
                }
                self.draw_field(&line)?;
            } else if current.is_none() {
                self.message(Kind::Info, &line)?;
            }
            let Some(key) = self.choice_key(keys)? else {
                continue;
            };
            let mut filter = false;
            match key.code {
                KeyCode::Enter if mode == Mode::Multiple && chosen.is_empty() => {
                    self.message(Kind::Warning, "Please select at least one item.")?
                }
                KeyCode::Enter if mode == Mode::Multiple => {
                    return Ok(chosen.into_iter().collect())
                }
                KeyCode::Enter => return Ok(current.into_iter().collect()),
                KeyCode::Backspace if names.is_some() => filter = query.pop().is_some(),
                KeyCode::Char(ch) if names.is_some() => {
                    if query.len() + ch.len_utf8() > 256
                        || crate::reference::lines::unsafe_character(ch)
                    {
                        return Err(invalid());
                    }
                    query.push(ch);
                    filter = true;
                }
                _ if count == 0 => {}
                KeyCode::Char(' ') if mode == Mode::Multiple => {
                    if let Some(index) = current {
                        if !chosen.remove(&index) {
                            chosen.insert(index);
                        }
                    }
                }
                KeyCode::Char('a' | 'A') if mode == Mode::Multiple => {
                    if chosen.len() == count {
                        chosen.clear();
                    } else {
                        chosen.extend(matches.iter().copied());
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    cursor = cursor.checked_sub(1).unwrap_or(count - 1)
                }
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => cursor = (cursor + 1) % count,
                KeyCode::Home => cursor = 0,
                KeyCode::End => cursor = count - 1,
                KeyCode::PageUp => cursor = cursor.saturating_sub(8),
                KeyCode::PageDown => cursor = (cursor + 8).min(count - 1),
                _ => {}
            }
            if let Some(names) = names.as_ref().filter(|_| filter) {
                let term = query.to_lowercase();
                matches.clear();
                matches.extend(
                    names
                        .iter()
                        .enumerate()
                        .filter_map(|(i, name)| name.contains(&term).then_some(i)),
                );
                cursor = 0;
            }
        }
    }
}
