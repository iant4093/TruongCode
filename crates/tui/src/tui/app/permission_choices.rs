//! Bind permission navigation to an actual, completely visible tool
//! request. Never convert arrows or synthetic input into approval letters.
use super::{Host, PermissionDecision};
use crate::tui::state::permission::Choice;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

impl Host {
    pub(super) fn permission_rule_key(&mut self, key: KeyEvent) -> bool {
        let preview = self.state.previewing_rule();
        let toggle = matches!(key.code, KeyCode::Char('p' | 'P'))
            && (key.modifiers - KeyModifiers::SHIFT).is_empty();
        let back = preview && key.code == KeyCode::Esc && key.modifiers.is_empty();
        if self.state.pending_secret.is_some()
            || self.state.pending_question.is_some()
            || !(toggle || back)
            || self.state.keymap.permission_shortcut(key)
            || (!preview && !self.state.offers_rule_preview())
        {
            return false;
        }
        if key.kind == KeyEventKind::Press
            && (preview
                || (self.can_grant_tool()
                    && self.state.feedback_request().is_some_and(|id| {
                        self.state.feedback_offer == self.active_job.map(|job| (id, job))
                            && self
                                .runtime
                                .permission_engine
                                .can_deny_with_feedback(id, self.session_id)
                    })))
        {
            self.state.set_rule_preview(!preview);
        }
        true
    }

    pub(super) async fn permission_choice_key(&mut self, key: KeyEvent) -> bool {
        let Some(view) = self.state.permission_view else {
            return false;
        };
        let Some(menu) = view.menu else {
            return false;
        };
        // During the handoff to a new selection the previous menu can
        // still be in the viewport. Never let queued Enter or Save keys
        // consume the new choice or fall through to an ordinary grant.
        if self.state.permission_selection.is_some()
            && !self.state.tool_frame_current()
            && !matches!(key.code, KeyCode::Esc | KeyCode::Char('n' | 'N'))
        {
            return true;
        }
        let confirm = menu.choice == Some(Choice::Confirm);
        let arrow = matches!(key.code, KeyCode::Left | KeyCode::Right);
        if !(confirm || arrow || key.code == KeyCode::Enter && menu.choice.is_some()) {
            if key.kind != KeyEventKind::Release {
                self.state.permission_selection = None;
            }
            return false;
        }
        // A form or secret shown in the meantime owns all keys.
        if self.state.pending_question.is_some() || self.state.pending_secret.is_some() {
            self.state.permission_selection = None;
            return false;
        }
        if key.kind != KeyEventKind::Press
            || !(key.modifiers - KeyModifiers::SHIFT).is_empty()
            || (!key.modifiers.is_empty() && !matches!(key.code, KeyCode::Char(_)))
        {
            return true;
        }
        if !self.can_grant_tool()
            || self.state.permission_menu(menu.screen) != Some(menu)
            || self.state.feedback_request() != Some(view.id)
            || self.active_job.is_none()
            || self.state.feedback_offer != self.active_job.map(|job| (view.id, job))
            || !self
                .runtime
                .permission_engine
                .can_deny_with_feedback(view.id, self.session_id)
        {
            self.state.invalidate_permission_frame();
            return true;
        }

        let decision = if confirm {
            match key.code {
                KeyCode::Char('s' | 'S') => PermissionDecision::AllowAlways,
                KeyCode::Char('n' | 'N') => PermissionDecision::Deny,
                KeyCode::Esc => {
                    self.state.select_permission(menu, Choice::Always);
                    return true;
                }
                _ => return true,
            }
        } else if arrow {
            let next = menu
                .choice
                .unwrap_or(Choice::Once)
                .step(key.code == KeyCode::Right);
            self.state.select_permission(menu, next);
            return true;
        } else {
            match menu.choice {
                Some(Choice::Once) => PermissionDecision::Allow,
                Some(Choice::Deny) => PermissionDecision::Deny,
                Some(Choice::Always) => {
                    self.state.select_permission(menu, Choice::Confirm);
                    return true;
                }
                _ => return true,
            }
        };
        self.state.permission_selection = None;
        self.state.suppress_repeat = true;
        for effect in self.state.answer_permission(decision) {
            self.execute_effect(effect).await;
        }
        true
    }
}
