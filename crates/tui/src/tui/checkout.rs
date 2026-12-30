//! Local Git checkout review. The host owns the operation, while this
//! form stays separate from both the prompt and the worktree filter.
pub(super) mod remove;
mod stage;
use super::{
    state::{AppState, Effect, NoticeKind, Overlay},
    workspace::{WorkspaceAction, WorkspaceList},
};
use crate::worktrees::{validate_worktree_name, ReviewedWorktreeCreate, WORKTREE_NAME_MAX_CHARS};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::AgentMode;
use opencode_storage::repository::SessionRecord;
use stage::Stage;
use std::{path::PathBuf, sync::Arc};
use uuid::Uuid;

pub(super) const BLOCKED: &str =
    "Use an idle Build chat with no draft, attachments or queued prompts to create a worktree.";

// Keep the open directory handles with the preview. Dismissing the form
// drops them, and the host can only consume a uniquely held review.
#[derive(PartialEq)]
pub(super) struct Review {
    pub(super) plan: ReviewedWorktreeCreate,
    pub(super) source: SessionRecord,
    pub(super) source_branch: String,
    pub(super) draft: Option<zeroize::Zeroizing<String>>,
    pub(super) data: PathBuf,
}
impl Eq for Review {}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Form {
    pub(super) name: String,
    // Retain the last typed name while cycling suggestions. Deliberately
    // editing a suggestion starts a new name instead.
    pub(super) original_name: Option<String>,
    pub(super) removal: Option<Box<remove::Prompt>>,
    pub(super) stage: Option<Stage>,
    pub(super) review: Option<Arc<Review>>,
    pub(super) visible: bool,
    pub(super) ticket: Option<Uuid>,
    pub(super) error: Option<&'static str>,
    rejected: bool,
}

impl Form {
    pub(super) fn disarm(&mut self) {
        self.visible = false;
        self.ticket = None;
        if let Some(stage) = &mut self.stage {
            stage.discard = false;
        }
    }

    pub(super) fn append(&mut self, text: &str) {
        self.disarm();
        if let Some(removal) = self.removal.as_mut() {
            removal.review = None;
            removal.changes = None;
            self.error = Some("Paste cancelled removal. Press Esc to return.");
            return;
        }
        if self.stage.as_ref().is_some_and(|stage| stage.editing) {
            if self.review.take().is_some() {
                self.error = Some("Paste cancelled the review. Check the draft before continuing.");
                return;
            }
            self.insert_prompt(text);
            return;
        }
        if self.review.take().is_some() {
            self.rejected = true;
            self.error = Some("Paste cancelled the review. Press Backspace to edit the name.");
            return;
        }
        if self.rejected
            || self.name.len().saturating_add(text.len()) > WORKTREE_NAME_MAX_CHARS
            || if self.stage.is_some() {
                text.chars()
                    .any(|ch| super::palette::unsafe_character(ch) || matches!(ch, '/' | '\\'))
            } else {
                !text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            }
        {
            self.rejected = true;
            self.error = Some("Input rejected. Press Ctrl+U to clear and retry.");
            return;
        }
        self.original_name = None;
        self.name.push_str(text);
        self.error = None;
    }

    fn suggest_name(&mut self, restore: bool) {
        if self.rejected || self.review.is_some() || self.ticket.is_some() {
            return;
        }
        self.disarm();
        if restore {
            if let Some(original) = self.original_name.take() {
                self.name = original;
            }
        } else {
            if self.original_name.is_none() {
                self.original_name = Some(std::mem::take(&mut self.name));
            }
            self.name = Self::generated_name();
        }
        self.error = None;
    }

    fn generated_name() -> String {
        format!("work-{}", &Uuid::new_v4().simple().to_string()[..12])
    }

    fn edit_name(&mut self, clear: bool) {
        self.original_name = None;
        self.disarm();
        if clear {
            self.name.clear();
        } else if self.review.is_none() && !self.rejected {
            self.name.pop();
        }
        self.review = None;
        self.rejected = false;
        self.error = None;
    }

    fn submit(&mut self) -> Option<Uuid> {
        if self.rejected || self.ticket.is_some() {
            return None;
        }
        if self.stage.as_ref().is_some_and(|stage| !stage.editing) {
            self.stage_name();
            return None;
        }
        if self.review.is_some() {
            if !self.visible {
                return None;
            }
        } else if !self.name.is_empty() && validate_worktree_name(&self.name).is_err() {
            self.error =
                Some("Choose a valid name. Avoid .., reserved names, trailing dots and .lock.");
            return None;
        }
        let ticket = Uuid::new_v4();
        self.ticket = Some(ticket);
        Some(ticket)
    }
}

impl AppState {
    pub(super) fn checking_out(&self) -> bool {
        matches!(&self.overlay, Overlay::Workspaces(menu) if menu.checkout.is_some())
    }

    pub(super) fn can_create_checkout(&self) -> bool {
        self.mode == AgentMode::Build
            && self.active_agent.is_none()
            && self.worker_parent.is_none()
            && self.tab_idle()
            && !self.composer.has_recall_draft()
            && self.session_id.is_some_and(|session| {
                !self.tab_has_draft(session) && !self.followups.running(session)
            })
    }

    pub(super) fn open_checkout(&mut self, stage: bool) {
        let ready = self.can_create_checkout();
        let Overlay::Workspaces(menu) = &mut self.overlay else {
            return;
        };
        if menu.list != WorkspaceList::Worktrees
            || menu.projects.is_some()
            || menu.review.is_some()
            || menu.checkout.is_some()
        {
            return;
        }
        self.suppress_repeat = true;
        if !ready || self.session_id != Some(menu.session) {
            self.close_overlay();
            self.push_notice(NoticeKind::Warning, BLOCKED);
            return;
        }
        menu.checkout = Some(Box::new(Form {
            stage: stage.then(Stage::default),
            ..Form::default()
        }));
    }

    pub(super) fn checkout_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let ready = self.can_create_checkout();
        let Overlay::Workspaces(menu) = &mut self.overlay else {
            return Vec::new();
        };
        let Some(form) = menu.checkout.as_mut() else {
            return Vec::new();
        };
        let press = key.kind == KeyEventKind::Press;
        if press
            && (key.code == KeyCode::Esc
                || key.modifiers == KeyModifiers::CONTROL
                    && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            if !form.keep_draft() {
                menu.checkout = None;
            }
            self.suppress_repeat = true;
            return Vec::new();
        }
        if !ready || self.session_id != Some(menu.session) {
            self.close_overlay();
            self.push_notice(NoticeKind::Warning, BLOCKED);
            return Vec::new();
        }
        if form.removal.is_some() {
            return self.removal_key(key);
        }
        if form.stage_key(key) {
            self.suppress_repeat = press && key.code == KeyCode::Enter;
            return Vec::new();
        }
        // The staged first message owns Tab while it has focus.
        if press && form.review.is_none() {
            let restore = form.original_name.is_some()
                && (key.code == KeyCode::BackTab
                    && (key.modifiers - KeyModifiers::SHIFT).is_empty()
                    || key.code == KeyCode::Tab && key.modifiers == KeyModifiers::SHIFT);
            if restore
                || self
                    .keymap
                    .modal_shortcut(super::keymap::Action::WorktreeGenerate, key)
            {
                form.suggest_name(restore);
                self.suppress_repeat = true;
                return Vec::new();
            }
        }
        match key.code {
            KeyCode::Char('u' | 'U') if key.modifiers == KeyModifiers::CONTROL && press => {
                form.edit_name(true)
            }
            KeyCode::Backspace if key.modifiers.is_empty() => form.edit_name(false),
            KeyCode::Char(ch)
                if form.review.is_none() && (key.modifiers - KeyModifiers::SHIFT).is_empty() =>
            {
                form.append(&ch.to_string())
            }
            KeyCode::Enter if press && key.modifiers.is_empty() => {
                self.suppress_repeat = true;
                if let Some(ticket) = form.submit() {
                    return vec![Effect::Workspace {
                        session: menu.session,
                        action: WorkspaceAction::Checkout(ticket),
                    }];
                }
            }
            _ => {}
        }
        Vec::new()
    }
}
