//! Explicit draft shortcut. Filtering only inspects already loaded alias
//! metadata. Neither typing nor completing a name visits its directory.
use super::{scope_label, unsafe_character, valid_relative, LocalReference};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::sync::Arc;
use zeroize::Zeroizing;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct Chooser {
    rows: Arc<[LocalReference]>,
    matches: Vec<usize>,
    query: Zeroizing<String>,
    selected: usize,
    navigated: bool,
}

impl Chooser {
    pub(in crate::tui) fn new(entries: Vec<LocalReference>, query: Zeroizing<String>) -> Self {
        let mut chooser = Self {
            rows: entries.into(),
            matches: Vec::new(),
            query,
            selected: 0,
            navigated: false,
        };
        chooser.filter();
        chooser
    }
    pub(super) fn edit(query: &mut String, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Backspace if key.modifiers.is_empty() => query.pop().is_some(),
            KeyCode::Char(ch)
                if !unsafe_character(ch)
                    && query.len() + ch.len_utf8() <= 2048
                    && (key.modifiers - KeyModifiers::SHIFT).is_empty() =>
            {
                #[cfg(windows)]
                let ch = if ch == '\\' { '/' } else { ch };
                query.push(ch);
                true
            }
            _ => false,
        }
    }

    pub(in crate::tui) fn query(&self) -> &str {
        &self.query
    }
    pub(in crate::tui) fn selected(&self) -> usize {
        self.selected
    }
    pub(in crate::tui) fn count(&self) -> usize {
        self.matches.len()
    }
    pub(in crate::tui) fn label(&self, index: usize) -> Option<String> {
        let row = self.rows.get(*self.matches.get(index)?)?;
        Some(format!("{} · {}", scope_label(row.scope), row.name))
    }

    fn highlighted(&self) -> Option<&str> {
        self.rows
            .get(*self.matches.get(self.selected)?)
            .map(|row| row.name.as_str())
    }

    fn filter(&mut self) {
        let prefix = self.query.to_lowercase();
        self.matches.clear();
        if !prefix.contains('/') {
            self.matches.extend(
                self.rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.name.to_lowercase().starts_with(&prefix))
                    .map(|(i, _)| i),
            );
        }
        self.selected = self
            .matches
            .iter()
            .position(|&i| self.rows[i].name == *self.query)
            .unwrap_or_default();
        self.navigated = false;
    }

    pub(in crate::tui) fn use_row(&self) -> bool {
        self.navigated || self.query.is_empty() || self.highlighted() == Some(self.query())
    }

    pub(in crate::tui) fn spec(&self) -> Option<&str> {
        // A typed exact name may refer to a hidden entry. Never replace
        // it with a suggested prefix unless the user selects a row.
        let path = if self.use_row() {
            self.highlighted()?
        } else {
            self.query()
        };
        valid_relative(path.strip_suffix('/').unwrap_or(path)).then_some(path)
    }

    pub(super) fn key(
        &mut self,
        key: KeyEvent,
        visible: &mut bool,
        page: usize,
    ) -> Option<(String, Option<Box<LocalReference>>)> {
        let plain = key.modifiers.is_empty();
        let confirm = plain && key.kind == KeyEventKind::Press && *visible;
        match key.code {
            KeyCode::Enter if confirm => {
                let path = self.spec()?;
                let name = path.split('/').next()?;
                let alias = self
                    .rows
                    .iter()
                    .find(|row| row.name == name)
                    .cloned()
                    .map(Box::new);
                return Some((path.to_owned(), alias));
            }
            KeyCode::Tab if confirm => {
                self.query = Zeroizing::new(format!("{}/", self.highlighted()?));
            }
            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
                if plain && self.count() > 0 =>
            {
                let n = self.count();
                self.selected = match key.code {
                    KeyCode::Up => (self.selected + n - 1) % n,
                    KeyCode::Down => (self.selected + 1) % n,
                    KeyCode::PageUp => self.selected.saturating_sub(page.max(1)),
                    _ => (self.selected + page.max(1)).min(n - 1),
                };
                self.navigated = true;
                *visible = false;
                return None;
            }
            _ if Self::edit(&mut self.query, key) => {}
            _ => return None,
        }
        *visible = false;
        self.filter();
        None
    }
}
