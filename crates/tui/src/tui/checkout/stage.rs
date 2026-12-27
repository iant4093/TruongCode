//! Ctrl+A keeps the first message separate from the current chat. Neither
//! staging nor editing grants permission to create a checkout or send a turn.
use super::{validate_worktree_name, Form, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, Uuid};
use crate::tui::fork_picker::{editable_text, unsafe_character};
use ratatui::{style::Style, text::Span};
use zeroize::Zeroizing;

#[derive(Clone, Default, PartialEq, Eq)]
pub(in crate::tui) struct Stage {
    pub(in crate::tui) editing: bool,
    pub(in crate::tui) discard: bool,
    rejected: bool,
    pub(in crate::tui) text: Zeroizing<String>,
    // A byte offset at a grapheme boundary.
    pub(in crate::tui) caret: usize,
}

impl Stage {
    fn boundary(&self, position: usize, right: bool) -> usize {
        let mut start = 0;
        for cell in Span::raw(self.text.as_str()).styled_graphemes(Style::new()) {
            let end = start + cell.symbol.len();
            if position < end {
                return if right && position > start {
                    end
                } else {
                    start
                };
            }
            start = end;
        }
        self.text.len()
    }

    fn step(&mut self, forward: bool, remove: bool) {
        let next = if forward {
            self.boundary(self.caret + 1, true)
        } else {
            self.boundary(self.caret.saturating_sub(1), false)
        };
        if remove {
            let start = self.caret.min(next);
            self.text.replace_range(start..self.caret.max(next), "");
            self.caret = self.boundary(start, true);
        } else {
            self.caret = next;
        }
    }
}

impl Form {
    pub(super) fn stage_name(&mut self) {
        let Some(stage) = &mut self.stage else { return };
        let name = if self.name.trim().is_empty() {
            format!("work-{}", &Uuid::new_v4().simple().to_string()[..12])
        } else {
            self.name
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("-")
                .to_ascii_lowercase()
        };
        if name.is_empty() || validate_worktree_name(&name).is_err() {
            self.error = Some("Choose a name with letters or digits. Avoid reserved names.");
            return;
        }
        self.name = name;
        self.error = None;
        stage.editing = true;
    }

    pub(super) fn insert_prompt(&mut self, text: &str) {
        let Some(stage) = &mut self.stage else { return };
        if stage.text.len().saturating_add(text.len()) > 8192
            || text.chars().any(|ch| unsafe_character(ch) || ch == '\t')
        {
            stage.rejected = true;
            self.error = Some("Use up to 8 KiB of plain text without tabs or control characters.");
            return;
        }
        stage.rejected = false;
        stage.text.insert_str(stage.caret, text);
        stage.caret = stage.boundary(stage.caret + text.len(), true);
        self.error = None;
    }

    // Escape returns from the final review first. Require a separate,
    // deliberate cancellation before abandoning a nonempty first message.
    pub(super) fn keep_draft(&mut self) -> bool {
        let Some(stage) = &mut self.stage else {
            return false;
        };
        if self.review.take().is_some() {
            self.error = None;
            self.disarm();
            return true;
        }
        if stage.text.is_empty() || stage.discard {
            return false;
        }
        stage.discard = true;
        self.error = Some("Press Esc again to discard this draft.");
        true
    }

    pub(super) fn stage_key(&mut self, key: KeyEvent) -> bool {
        let Some(stage) = &mut self.stage else {
            return false;
        };
        stage.discard = false;
        if !stage.editing {
            return false;
        }
        let plain = key.modifiers.is_empty();
        let press = key.kind == KeyEventKind::Press;
        if self.review.is_some() {
            if key.code == KeyCode::Backspace && plain && press {
                self.review = None;
                self.disarm();
                return true;
            }
            return key.code != KeyCode::Enter;
        }
        self.error = None;
        match key.code {
            KeyCode::Char('u' | 'U') if key.modifiers == KeyModifiers::CONTROL && press => {
                stage.rejected = false;
                stage.text = Zeroizing::new(String::new());
                stage.caret = 0;
            }
            KeyCode::Tab if plain && press => stage.editing = false,
            KeyCode::Left | KeyCode::Right | KeyCode::Delete | KeyCode::Backspace if plain => {
                stage.step(
                    matches!(key.code, KeyCode::Right | KeyCode::Delete),
                    matches!(key.code, KeyCode::Delete | KeyCode::Backspace),
                );
            }
            KeyCode::Home if plain => stage.caret = 0,
            KeyCode::End if plain => stage.caret = stage.text.len(),
            KeyCode::Char(ch) if (key.modifiers - KeyModifiers::SHIFT).is_empty() => {
                self.insert_prompt(&ch.to_string())
            }
            KeyCode::Enter if key.modifiers == KeyModifiers::SHIFT && press => {
                self.insert_prompt("\n")
            }
            KeyCode::Enter if plain && press => {
                if stage.rejected {
                    self.error =
                        Some("Input was rejected. Edit the message or press Ctrl+U to start over.");
                } else if stage.text.trim().is_empty() || !editable_text(&stage.text) {
                    self.error =
                        Some("Enter a plain message. Use Ctrl+N for a worktree without a draft.");
                } else {
                    return false;
                }
            }
            _ => {}
        }
        true
    }
}
