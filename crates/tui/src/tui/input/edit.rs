//! Composer-only shortcuts. The parent dispatches modal, shell, leader,
//! tab and transcript keys first.
use super::{AppState, KeyCode, KeyEvent, KeyModifiers};

impl AppState {
    /// The virtual key is unavailable here. Use the printable character
    /// crossterm supplied, never a guessed US keyboard position.
    pub(super) fn edit_altgr(&mut self, key: KeyEvent, ch: char) -> Vec<super::Effect> {
        use super::{Overlay, UserShell};

        let mut bytes = [0; 4];
        let text: &str = ch.encode_utf8(&mut bytes);
        if ch.is_whitespace()
            || crate::questions::has_forbidden_control(text, false)
            || ratatui::text::Span::raw(text).width() == 0
        {
            return Vec::new();
        }

        // An AltGr character is text. Do not re-dispatch it as an
        // unmodified key that could select or confirm a modal action.
        if self.pending_question.is_some() || self.pending_secret.is_some() {
            self.handle_paste(text);
        } else if self.pending_permission.is_some() || self.user_shell.running() {
            return Vec::new();
        } else if self.overlay.is_modal() {
            use super::SessionAction;
            // A visible rename field and goal objective deliberately use
            // separate key editors. Do not invoke their command modes.
            let typed = KeyEvent {
                modifiers: KeyModifiers::NONE,
                ..key
            };
            match &self.overlay {
                Overlay::Goal(menu) if menu.phase == crate::tui::goal::Phase::Edit => {
                    return self.goal_key(typed);
                }
                Overlay::Sessions {
                    action: SessionAction::Rename { .. },
                    ..
                } => {
                    return self.handle_sessions_overlay_key(typed);
                }
                Overlay::Queue(menu) if menu.review.is_none() => self.handle_paste(text),
                Overlay::Navigation { .. }
                    if self
                        .timeline_menu()
                        .is_none_or(|menu| menu.review.is_none()) =>
                {
                    self.handle_paste(text)
                }
                Overlay::Credentials(_)
                | Overlay::Agent { .. }
                | Overlay::Aside(_)
                | Overlay::Diagnostics(_)
                | Overlay::Excerpt(_)
                | Overlay::Export(_)
                | Overlay::Fork(_)
                | Overlay::Mcp(_)
                | Overlay::McpPrompt(_)
                | Overlay::Model { .. }
                | Overlay::Palette(_)
                | Overlay::Sessions {
                    action: SessionAction::Browse,
                    ..
                }
                | Overlay::Settings(_)
                | Overlay::Skills { .. }
                | Overlay::ToolOutput(_)
                | Overlay::Tabs { .. }
                | Overlay::Workspaces(_) => self.handle_paste(text),
                _ => {}
            }
        } else if self.user_shell == UserShell::Editing {
            self.composer.insert_char(ch);
        } else if self.prompt_available()
            && self.worker_parent.is_none()
            && !self.composer.rejected_setup
            && !self.discard_inline_credentials()
        {
            // A slash at the start must not mint a local-command receipt.
            // Preserve a deliberate, existing prefix while editing a path.
            if ch == '/'
                && self
                    .composer
                    .selection()
                    .map_or(self.composer.cursor(), |s| s.start)
                    == 0
            {
                self.handle_paste(text);
            } else {
                self.reset_interrupt();
                self.composer.insert_char(ch);
                self.note_direct_edit(key.kind);
                if self.overlay.is_completion() {
                    self.refresh_after_file_edit();
                }
            }
        }
        Vec::new()
    }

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
                self.undo_draft_edit(extend, key.kind == super::KeyEventKind::Press);
            }
            Char('-' | '_') if ctrl || alt => {
                self.undo_draft_edit(false, key.kind == super::KeyEventKind::Press)
            }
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
            Enter | Char('j' | 'J') if ctrl => self.insert_prompt_newline(key.kind),
            _ => return false,
        }
        self.refresh_completion_overlay();
        true
    }
}

#[cfg(test)]
mod tests;
