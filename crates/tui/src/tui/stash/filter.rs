//! Private, paint-bound filtering over the same clipped text as a draft row.
//! A match is an index in the original store, never a new draft or ticket.
use crate::tui::{
    completions::fuzzy_match,
    input::picker_jump,
    palette::{erase_filter_grapheme, unsafe_character},
    state::wrap_index,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{style::Style, text::Span};
use zeroize::Zeroizing;

#[derive(Default, Clone, PartialEq, Eq)]
pub(in crate::tui) struct Filter {
    query: Option<Zeroizing<String>>,
    overflow: bool,
    width: Option<usize>,
    indices: Vec<usize>,
}

pub(in crate::tui) fn preview(text: &str, width: usize) -> String {
    let (mut label, clipped) = visible_text(text, width);
    if clipped {
        label.push('…');
    }
    label
}

// Match only source text. One scalar of lookahead detects a cluster
// crossing the existing 120-character limit without scanning the whole row.
fn visible_text(text: &str, width: usize) -> (String, bool) {
    const LIMIT: usize = 120;
    if width == 0 {
        return (String::new(), false);
    }
    let first: String = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .chars()
        .filter(|&c| !hidden(c))
        .take(LIMIT + 1)
        .collect();
    let mut label = String::new();
    let mut cells = 0;
    let mut chars = 0;
    let mut last = 0;
    for cluster in Span::raw(first.as_str()).styled_graphemes(Style::new()) {
        let size = Span::raw(cluster.symbol).width();
        chars += cluster.symbol.chars().count();
        if chars > LIMIT || cells + size > width {
            // Only reserve an ellipsis when the next cluster did not fit.
            if cells == width {
                label.truncate(last);
            }
            return (label, true);
        }
        if size > 0 {
            last = label.len();
            label.push_str(cluster.symbol);
            cells += size;
        }
    }
    (label, false)
}

fn hidden(c: char) -> bool {
    unsafe_character(c) || matches!(c, '\u{200b}' | '\u{2060}' | '\u{feff}')
}

impl Filter {
    pub(in crate::tui) fn active(&self) -> bool {
        self.query.is_some()
    }

    pub(in crate::tui) fn label(&self) -> String {
        if self.overflow {
            return "Search too long · Backspace to edit".into();
        }
        format!("/ {}", self.query.as_ref().map_or("", |q| q.as_str()))
    }

    pub(in crate::tui) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(in crate::tui) fn invalidate(&mut self) {
        self.indices.clear();
        self.width = None;
    }

    // Only real typed text in an explicitly opened filter is input. In
    // particular a typed 's' is no longer the memory review shortcut.
    pub(super) fn edit(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        let press = key.kind == KeyEventKind::Press;
        if key.kind == KeyEventKind::Release {
            return false;
        }
        if let Some(query) = &mut self.query {
            match key.code {
                KeyCode::Esc if plain && press => self.reset(),
                KeyCode::Char('u' | 'U') if ctrl && press => {
                    query.clear();
                    self.overflow = false;
                }
                KeyCode::Backspace if plain => {
                    if !self.overflow {
                        erase_filter_grapheme(query);
                    }
                    self.overflow = false;
                }
                KeyCode::Char(c) if (key.modifiers - KeyModifiers::SHIFT).is_empty() => {
                    if !self.overflow && !hidden(c) {
                        let accepted = query.len();
                        query.push(c);
                        // Keep the entire query visible at the smallest
                        // usable picker width. Never act on a silent prefix.
                        if query.len() > 128 || Span::raw(query.as_str()).width() > 32 {
                            // Undo only this rejected scalar, even if it would
                            // have joined the preceding accepted grapheme.
                            query.truncate(accepted);
                            self.overflow = true;
                        }
                    }
                }
                _ => return false,
            }
        } else if press
            && (plain && key.code == KeyCode::Char('/')
                || ctrl && matches!(key.code, KeyCode::Char('f' | 'F')))
        {
            self.query = Some(Zeroizing::new(String::new()));
        } else {
            return false;
        }
        self.invalidate();
        true
    }

    // Project on paint, after sizing the actual panel. Narrowing the
    // terminal cannot keep a match for text that no longer fits.
    pub(super) fn project<S: AsRef<str>>(
        &mut self,
        width: usize,
        rows: impl Iterator<Item = S>,
        selected: &mut usize,
    ) {
        let Some(query) = &self.query else { return };
        if self.width == Some(width) {
            return;
        }
        self.width = Some(width);
        self.indices.clear();
        if self.overflow {
            return;
        }
        for (i, text) in rows.enumerate() {
            if query.is_empty()
                || fuzzy_match(query, &visible_text(text.as_ref(), width).0).is_some()
            {
                self.indices.push(i);
            }
        }
        if !self.indices.contains(selected) {
            if let Some(&first) = self.indices.first() {
                *selected = first;
            }
        }
    }

    pub(in crate::tui) fn rows(&self) -> &[usize] {
        &self.indices
    }

    pub(in crate::tui) fn fits(&self, width: usize) -> bool {
        self.width == Some(width)
    }

    pub(in crate::tui) fn rank(&self, raw: usize) -> Option<usize> {
        if self.active() {
            self.indices.iter().position(|&i| i == raw)
        } else {
            Some(raw)
        }
    }

    fn move_to(
        &self,
        raw: usize,
        total: usize,
        by: impl Fn(usize, usize) -> Option<usize>,
    ) -> Option<usize> {
        if self.active() {
            let row = by(self.rank(raw)?, self.indices.len())?;
            self.indices.get(row).copied()
        } else {
            by(raw, total)
        }
    }

    pub(in crate::tui) fn step(&self, selected: usize, total: usize, delta: isize) -> usize {
        self.move_to(selected, total, |i, n| Some(wrap_index(i, n, delta)))
            .unwrap_or(selected)
    }

    pub(in crate::tui) fn jump(
        &self,
        selected: usize,
        total: usize,
        key: KeyEvent,
    ) -> Option<usize> {
        self.move_to(selected, total, |i, n| picker_jump(key, i, n))
    }
}
