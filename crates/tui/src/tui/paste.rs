//! Consume bracketed paste as one editing operation. Never synthesize keys.

use opencode_integrations::env_secrets::MAX_ENV_SECRET_VALUE_BYTES;

use super::state::{AppState, NoticeKind};
use crate::questions::MAX_CUSTOM_ANSWER_CHARS;

pub(super) const MAX_PASTE_BYTES: usize = 64 * 1024;
const MAX_PASTE_LINES: usize = 1000;

// Share tab, newline and size semantics with an explicit Ctrl+V. Bound both
// the raw data and the expanded text, without ever returning a partial paste.
pub(super) fn normalize(text: &str) -> Option<zeroize::Zeroizing<String>> {
    if text.len() > MAX_PASTE_BYTES {
        return None;
    }
    let mut result = zeroize::Zeroizing::new(String::with_capacity(text.len()));
    let mut lines = 1;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' | '\r' => {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines += 1;
                result.push('\n');
            }
            '\t' => result.push_str("    "),
            ch if !ch.is_control() => result.push(ch),
            _ => {}
        }
        if result.len() > MAX_PASTE_BYTES || lines > MAX_PASTE_LINES {
            return None;
        }
    }
    Some(result)
}

impl AppState {
    /// Insert pasted text into the focused editor. A paste cannot confirm a
    /// request, invoke a shortcut, or submit a turn.
    pub fn handle_paste(&mut self, text: &str) {
        self.reset_interrupt();
        if let Some(review) = self
            .timeline_menu_mut()
            .and_then(|menu| menu.review.as_mut())
        {
            review.reset();
            review.paste_blocked = true;
            return;
        }
        if let super::state::Overlay::TurnRedo(menu) = &mut self.overlay {
            menu.reset();
            menu.paste_blocked = true;
            return;
        }
        if let super::state::Overlay::PendingSteers(menu) = &mut self.overlay {
            menu.invalidate();
            return;
        }
        if let super::state::Overlay::DirectoryCopy(menu) = &mut self.overlay {
            menu.paste_blocked = true;
            menu.disarm();
            return;
        }
        if matches!(self.overlay, super::state::Overlay::Credentials(_)) {
            if !self.credential_owner() {
                self.close_overlay();
            } else if let super::state::Overlay::Credentials(form) = &mut self.overlay {
                form.edit(text);
            }
            return;
        }
        if text.is_empty() || self.pending_secret.is_some() && self.pending_question.is_some() {
            return;
        }
        if let Some(secret) = self.pending_secret.as_mut() {
            self.painted_tool = None;
            if secret.submitting {
                return;
            }
            if text.len() > MAX_ENV_SECRET_VALUE_BYTES.saturating_sub(secret.value.len())
                || text.chars().any(char::is_control)
            {
                secret.error =
                    Some("Paste a single line of up to 16 KiB without control characters.".into());
                return;
            }
            secret.value.push_str(text);
            secret.error = None;
            return;
        }
        if self.reviewing_questions() {
            // A hidden Other editor must never receive review-screen input.
            self.question_page = None;
            return;
        }
        if let Some(form) = self.pending_question.as_mut() {
            self.question_page = None;
            if form.submitting
                || (!form.editing_custom && form.other_row() != Some(form.highlighted))
            {
                return;
            }
            let multiple = form.question().is_some_and(|q| q.multiple);
            let Some(draft) = form.drafts.get_mut(form.index) else {
                return;
            };
            if text.len() <= 4 * MAX_CUSTOM_ANSWER_CHARS
                && crate::questions::has_forbidden_control(text, false)
            {
                form.error = Some(crate::questions::UNSUPPORTED_ANSWER.into());
                return;
            }
            if text.len() > 4 * MAX_CUSTOM_ANSWER_CHARS
                || draft.custom.len() + text.chars().count() > MAX_CUSTOM_ANSWER_CHARS
            {
                form.error = Some(format!(
                    "Paste a single line of up to {MAX_CUSTOM_ANSWER_CHARS} characters."
                ));
                return;
            }
            if !form.editing_custom {
                if !multiple {
                    draft.selected.clear();
                }
                draft.cursor = draft.custom.len();
                form.editing_custom = true;
            }
            for ch in text.chars() {
                draft.insert_char(ch, MAX_CUSTOM_ANSWER_CHARS);
            }
            form.error = None;
            return;
        }
        if let super::state::Overlay::Debug(menu) = &mut self.overlay {
            menu.disarm();
            return;
        }
        if let super::state::Overlay::Lineage(menu) = &mut self.overlay {
            menu.disarm();
            return;
        }
        if let super::state::Overlay::Fork(menu) = &mut self.overlay {
            if self.pending_permission.is_none() {
                menu.edit(Some(text));
            }
            return;
        }
        if let super::state::Overlay::ToolOutput(menu) = &mut self.overlay {
            if self.pending_permission.is_none() {
                menu.append(text);
            }
            return;
        }
        if let super::state::Overlay::Export(menu) = &mut self.overlay {
            if self.pending_permission.is_none() {
                menu.paste(text);
            }
            return;
        }
        if matches!(self.overlay, super::state::Overlay::Excerpt(_)) {
            self.paste_excerpt_find(text);
            return;
        }
        if let super::state::Overlay::Settings(menu) = &mut self.overlay {
            if self.pending_permission.is_none() {
                menu.edit(Some(text));
            }
            return;
        }
        if matches!(self.overlay, super::state::Overlay::Palette(_)) {
            if self.pending_permission.is_none() {
                self.edit_palette_query(Some(text));
            }
            return;
        }
        if matches!(self.overlay, super::state::Overlay::Diagnostics(_)) {
            if self.pending_permission.is_none() {
                self.edit_diagnostic_query(Some(text));
            }
            return;
        }
        if let super::state::Overlay::Update(menu) = &mut self.overlay {
            menu.disarm();
            return;
        }
        if let super::state::Overlay::Approvals(menu) = &mut self.overlay {
            menu.disarm();
            return;
        }
        if let super::state::Overlay::Goal(menu) = &mut self.overlay {
            menu.error = Some("Type the objective here. Paste is disabled.");
            menu.invalidate();
            return;
        }
        if let super::state::Overlay::Aside(menu) = &mut self.overlay {
            menu.paste(text);
            return;
        }
        if matches!(
            self.overlay,
            super::state::Overlay::Diff(_)
                | super::state::Overlay::Todos(_)
                | super::state::Overlay::Handoffs(_)
        ) {
            return;
        }
        if let super::state::Overlay::Workers(menu) = &mut self.overlay {
            menu.disarm();
            return;
        }
        if let super::state::Overlay::Jobs(menu) = &mut self.overlay {
            menu.interrupt();
            return;
        }
        if let super::state::Overlay::Media(menu) = &mut self.overlay {
            menu.cancel_remove();
            return;
        }
        if matches!(self.overlay, super::state::Overlay::Agent { .. }) {
            if !text.is_empty() {
                self.edit_agent_query(Some(text));
            }
            return;
        }
        if matches!(self.overlay, super::state::Overlay::Model { .. }) {
            if self.pending_permission.is_none() {
                self.edit_model_query(Some(text));
            }
            return;
        }
        if matches!(self.overlay, super::state::Overlay::Queue(_)) {
            if matches!(&self.overlay,super::state::Overlay::Queue(menu) if menu.review.is_some()) {
                self.reject_queue_steer("Paste cancelled steering. Your queue stayed paused.");
                return;
            }
            if self.pending_permission.is_none() {
                self.edit_queue_query(Some(text));
            }
            return;
        }
        if matches!(self.overlay, super::state::Overlay::Tabs { .. }) {
            if self.pending_permission.is_none() {
                self.edit_tab_query(Some(text));
            }
            return;
        }
        if let super::state::Overlay::McpPrompt(menu) = &mut self.overlay {
            if self.pending_permission.is_none() && text.len() <= MAX_PASTE_BYTES {
                menu.edit(Some(text));
            }
            return;
        }
        if let super::state::Overlay::Mcp(menu) = &mut self.overlay {
            if self.pending_permission.is_none() && text.len() <= MAX_PASTE_BYTES {
                menu.edit(Some(text));
            }
            return;
        }
        if matches!(self.overlay, super::state::Overlay::Sessions { .. }) {
            if self.prompt_available() {
                if let Some(panel) = &mut self.saved_search {
                    panel.append(text);
                } else {
                    self.paste_session_filter(text);
                }
            }
            return;
        }
        if let super::state::Overlay::Workspaces(menu) = &mut self.overlay {
            if let Some(form) = menu.checkout.as_mut() {
                if self.pending_permission.is_none() {
                    form.append(text);
                }
            } else if self.pending_permission.is_none() {
                // The menu checks the byte limit before scanning and disarms
                // its previous selection even for an oversized paste.
                menu.edit(Some(text));
            }
            return;
        }
        if self.pending_permission.is_none()
            && matches!(
                self.overlay,
                super::state::Overlay::Navigation { .. } | super::state::Overlay::Skills { .. }
            )
        {
            if text.len() <= MAX_PASTE_BYTES {
                self.edit_navigation(Some(text));
            }
            return;
        }
        if self.pending_permission.is_some() || self.overlay.is_modal() {
            return;
        }
        let Some(text) = normalize(text) else {
            self.push_notice(
                NoticeKind::Error,
                "Paste exceeds 64 KiB or 1,000 lines. Paste a smaller selection.",
            );
            return;
        };
        self.close_overlay();
        if self.user_shell == super::state::UserShell::Off {
            if !self.composer.rejected_setup {
                self.composer.typed_goal = None;
                let directory_path = self.accepts_directory_paste();
                self.composer.typed_context = None;
                self.composer.copy_intent = None;
                if !self.view.paste_summary || !self.composer.reveal_matching_paste(&text) {
                    self.composer.insert_paste(&text);
                }
                self.discard_inline_credentials();
                if directory_path {
                    self.mark_directory_command(false);
                }
            }
        } else {
            self.composer.insert_str(&text);
        }
    }
}
