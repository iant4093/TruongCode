//! A filter over the existing actions on a fully read prompt. Text entered
//! here is never interpreted as the underlying preview's shortcuts.
use super::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, Review};

// Enough for every complete action label, including the longest one,
// and the compact search title at the minimum preview width.
pub(in crate::tui) const QUERY_LIMIT: usize = 32;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::tui) enum Action {
    Jump,
    Copy,
    Fork,
    Undo,
    KeepFiles,
    Rewind,
    Restore { message: uuid::Uuid, created: i64 },
}

impl Action {
    pub(in crate::tui) fn label(self) -> &'static str {
        match self {
            Self::Jump => "Jump to prompt",
            Self::Copy => "Review prompt for copying",
            Self::Fork => "Fork before prompt",
            Self::Undo => "Review turn undo",
            Self::KeepFiles => "Undo messages (keep files)",
            Self::Rewind => "Review permanent rewind",
            Self::Restore { .. } => "Restore as draft",
        }
    }
}

#[derive(Clone, Default, PartialEq)]
pub(in crate::tui) struct Menu {
    pub(in crate::tui) query: String,
    pub(in crate::tui) rejected: bool,
    pub(in crate::tui) index: usize,
    restore: Option<Action>,
}

impl Menu {
    pub(in crate::tui) fn matches(&self) -> impl Iterator<Item = Action> + '_ {
        let query = self.query.trim().to_ascii_lowercase();
        [
            Action::Jump,
            Action::Copy,
            Action::Fork,
            Action::Undo,
            Action::Rewind,
        ]
        .into_iter()
        .chain(self.restore)
        .chain([Action::KeepFiles])
        .filter(move |action| {
            if self.rejected {
                return false;
            }
            // OpenCode calls the reversible choices Revert and Revert
            // (keep files). Never alias the permanent rewind.
            action.label().to_ascii_lowercase().contains(&query)
                || match action {
                    Action::Undo => query == "revert",
                    Action::KeepFiles => {
                        query.starts_with("revert")
                            && ("revert (keep files)".starts_with(&query)
                                || "revert keep files".starts_with(&query))
                    }
                    _ => false,
                }
        })
    }

    pub(super) fn navigate(&mut self, key: KeyCode) {
        match key {
            KeyCode::Home => self.index = 0,
            KeyCode::End => self.index = self.matches().count().saturating_sub(1),
            KeyCode::Up => self.index = self.index.saturating_sub(1),
            KeyCode::Down => {
                self.index = (self.index + 1).min(self.matches().count().saturating_sub(1));
            }
            _ => {}
        }
    }

    fn edit(&mut self, key: KeyEvent) {
        if key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('u' | 'U')) {
            self.query.clear();
            self.index = 0;
            self.rejected = false;
            return;
        }
        if self.rejected {
            return;
        }
        match key.code {
            KeyCode::Char(c)
                if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
            {
                if (c.is_ascii_graphic() || c == ' ') && self.query.len() < QUERY_LIMIT {
                    self.query.push(c);
                } else {
                    // Never activate a prefix after discarding input, even
                    // if a later arrow, Backspace or Enter is buffered.
                    self.rejected = true;
                    self.query.clear();
                }
                self.index = 0;
            }
            KeyCode::Backspace if key.modifiers.is_empty() => {
                self.query.pop();
                self.index = 0;
            }
            code if key.modifiers.is_empty() => self.navigate(code),
            _ => {}
        }
    }
}

pub(in crate::tui) enum Route {
    Shortcut,
    Consumed,
    Choose(Action),
}

impl Review {
    pub(in crate::tui) fn can_search(&self) -> bool {
        self.source.message.is_some()
            && self.fork.is_none()
            && self.rewind.is_none()
            && !self.paste_blocked
    }

    pub(in crate::tui) fn filter_key(&mut self, key: KeyEvent, restore: Option<Action>) -> Route {
        let ready = self.visible && self.page.complete() && self.can_search();
        let Some(menu) = &mut self.actions else {
            if key.code != KeyCode::Char('/') || !key.modifiers.is_empty() {
                return Route::Shortcut;
            }
            if ready && key.kind == KeyEventKind::Press {
                self.actions = Some(Menu {
                    restore,
                    ..Menu::default()
                });
                self.visible = false;
            }
            return Route::Consumed;
        };
        if key.kind != KeyEventKind::Press {
            return Route::Consumed;
        }
        if key.modifiers.is_empty() && key.code == KeyCode::Enter {
            let chosen = menu.matches().nth(menu.index);
            if let Some(action) = chosen.filter(|_| ready) {
                self.actions = None;
                // Copy only returns to the full prompt. Ctrl+Y must be
                // pressed there, after that preview has been painted.
                if action != Action::Copy {
                    return Route::Choose(action);
                }
                self.visible = false;
            }
        } else {
            if key.modifiers.is_empty() && matches!(key.code, KeyCode::Esc | KeyCode::Tab)
                || key.modifiers == KeyModifiers::CONTROL
                    && matches!(key.code, KeyCode::Char('c' | 'C'))
            {
                self.actions = None;
            } else {
                menu.edit(key);
            }
            self.visible = false;
        }
        Route::Consumed
    }
}
