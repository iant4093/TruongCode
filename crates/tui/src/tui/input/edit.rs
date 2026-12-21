//! Composer-only shortcuts. The parent dispatches modal, shell, leader,
//! tab and transcript keys first.
use super::{AppState, KeyCode, KeyEvent, KeyModifiers};

impl AppState {
    pub(super) fn edit_draft(&mut self, key: KeyEvent, windows: bool) -> bool {
        use KeyCode::*;
        let extend = key.modifiers.contains(KeyModifiers::SHIFT);
        let mods = key.modifiers - KeyModifiers::SHIFT;
        let ctrl = mods == KeyModifiers::CONTROL;
        let alt = mods == KeyModifiers::ALT;
        let command = mods == KeyModifiers::SUPER;
        match key.code {
            Char('a' | 'A') if command && !extend => self.composer.select_all(),
            _ if super::draft_undo_key(key, windows) => {
                if ctrl
                    && (key.kind != super::KeyEventKind::Press
                        || self.worker_parent.is_some()
                        || !self.prompt_available())
                {
                    return true;
                }
                self.composer.undo_edit(extend);
            }
            Char('-' | '_') if ctrl || alt => self.composer.undo_edit(false),
            Char('.') if (ctrl || alt) && !extend => self.composer.undo_edit(true),
            Char('a' | 'A' | 'e' | 'E') if ctrl || alt => {
                let end = matches!(key.code, Char('e' | 'E'));
                if ctrl {
                    self.composer.line_edge(end, extend);
                } else {
                    self.visual_edge(end, extend);
                }
            }
            Home | End if mods.is_empty() && extend => {
                self.composer.select_buffer_edge(key.code == End)
            }
            Left | Right if alt || ctrl || (extend && mods.is_empty()) => {
                self.composer
                    .horizontal(key.code == Right, alt || ctrl, extend);
            }
            Char('f' | 'F' | 'b' | 'B') if alt => {
                self.composer
                    .horizontal(matches!(key.code, Char('f' | 'F')), true, extend);
            }
            Up | Down if mods.is_empty() && extend => {
                self.vertical(key.code == Down, true);
            }
            Char('d' | 'D') if ctrl => {
                if extend {
                    self.composer.delete_line(None);
                } else {
                    self.composer.delete();
                }
            }
            Char('k' | 'K' | 'u' | 'U') if alt && !extend => {
                self.composer
                    .delete_line(Some(matches!(key.code, Char('k' | 'K'))));
            }
            Char('d' | 'D') if alt && !extend => self.composer.delete_word(true),
            Delete if ctrl || alt => self.composer.delete_word(true),
            Enter | Char('j' | 'J') if ctrl => self.composer.insert_char('\n'),
            _ => return false,
        }
        self.refresh_completion_overlay();
        true
    }
}

#[cfg(test)]
mod tests;
