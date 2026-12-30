//! Premium processing belongs to one reviewed draft. Keep the capability in
//! the modal, never in session preferences, runner defaults or draft history.
use std::sync::Arc;

use super::{Host, NoticeKind, Overlay, TurnSource, Uuid};
use crate::tui::state::{FastReview, FastScope};

const STALE: &str =
    "Fast review expired. Check the current chat, agent and model, then review the draft again.";
const UNAVAILABLE: &str =
    "Fast mode is unavailable for the selected model and provider. No request was made.";

impl Host {
    fn fast_scope(&self, session: Uuid) -> Result<FastScope, &'static str> {
        let chat = self.check_workspace_owner(session).map_err(|_| STALE)?;
        if self.runner.is_cancelled()
            || self.mcp_runner_stale()
            || self.state.active_agent != self.active_agent
            || self.state.model_id != self.runtime.model.id
            || chat.model_id != self.runtime.model.id
            || self
                .runtime
                .repository
                .get_session_agent(session)
                .map_err(|_| STALE)?
                != self.active_agent
        {
            return Err(STALE);
        }
        let agent = self.state.active_agent_label();
        let model = self.runtime.exact_primary_model(agent).ok_or(STALE)?;
        let config = self.runner.config();
        let provider = self
            .runtime
            .custom_primary_agent(agent)
            .map_or(&self.runtime.provider, |custom| &custom.provider);
        let catalog = &self.runtime.loaded.catalog;
        if model != &config.model
            || !Arc::ptr_eq(provider, &config.provider)
            || self.state.displayed_model() != model.id
            || !self
                .state
                .agents
                .iter()
                .any(|row| row.primary && row.id == agent && row.model == model.id)
            || catalog
                .models
                .iter()
                .filter(|entry| entry.id == model.id)
                .count()
                != 1
            || catalog.model(&model.id) != Some(model)
            || catalog
                .providers
                .iter()
                .filter(|p| p.id == model.provider)
                .count()
                != 1
            || self
                .state
                .catalog_models
                .iter()
                .find(|row| row.id == model.id)
                != Some(model)
        {
            return Err(STALE);
        }
        if !self.runtime.supports_fast_model(model) || !self.runner.supports_fast_mode() {
            return Err(UNAVAILABLE);
        }
        Ok(FastScope {
            owner: self.state.tabs.find(session).ok_or(STALE)?.identity(),
            epoch: self.state.transcript_epoch,
            batch: self.state.pending_files.batch_id(),
            root: config.workspace_root.clone(),
            directory: config.working_dir.clone(),
            agent: agent.to_owned(),
            mode: self.runner.mode(),
            base_model: self.runtime.model.id.clone(),
            model: model.clone(),
            effort: config.reasoning_effort,
        })
    }

    pub(super) fn review_fast(&mut self, session: Uuid, slash: bool) {
        if (self.runner.is_cancelled() || self.mcp_runner_stale())
            && self.check_workspace_owner(session).is_ok()
        {
            self.rebuild_runner();
        }
        let scope = match self.fast_scope(session) {
            Ok(scope) => scope,
            Err(message) => {
                self.state.push_notice(NoticeKind::Warning, message);
                return;
            }
        };
        let text = self.state.composer.text();
        let body = if slash {
            if !self.state.has_fast_command() {
                return;
            }
            // A selected palette row may come from a partial slash query.
            match self.state.fast_prompt(&text) {
                Some(prompt) => prompt,
                None if text.starts_with('/') && !text.contains(char::is_whitespace) => "",
                None => return,
            }
        } else {
            &text
        };
        if body.trim_start().starts_with(['/', '!']) {
            self.state.push_notice(
                NoticeKind::Warning,
                "Fast mode accepts a direct prompt or staged attachments. Commands cannot use it.",
            );
            return;
        }
        if body.trim().is_empty() && !self.state.has_files() {
            // Complete a bare typed command, never replace the user's
            // whitespace, protected input or a pasted block.
            if slash
                && !text.contains(char::is_whitespace)
                && self.state.composer.plain_queue_input()
            {
                let end = self.state.composer.chars().len();
                self.state.composer.replace_token(0, end, "/fast ");
            }
            self.state.push_notice(NoticeKind::Info, "Write a prompt, then use Ctrl+X F to review one Fast turn at an estimated 2× token cost.");
            return;
        }
        if !self.state.files_compatible() {
            return;
        }
        if slash {
            self.state.composer.cancel_fast_prefix();
        }
        self.state.overlay = Overlay::Fast(Box::new(FastReview {
            id: Uuid::new_v4(),
            screen: None,
            claimed: false,
            editor: super::ReviewDraft(self.state.composer.projection_revision()),
            scope,
            draft: body.to_owned(),
            files: self.state.pending_files.iter().cloned().collect(),
        }));
    }

    pub(super) fn confirm_fast(&mut self, id: Uuid) {
        if !matches!(&self.state.overlay, Overlay::Fast(review)
            if review.id == id && review.claimed && review.screen.is_some())
        {
            return;
        }
        // Take the modal first. Even a stale or rejected confirmation is
        // single-use and cannot fall through to a normal turn.
        let Overlay::Fast(review) = std::mem::replace(&mut self.state.overlay, Overlay::None)
        else {
            return;
        };
        if self.state.directory_blurred
            || !review.current(&self.state)
            || self.fast_scope(review.scope.owner.id).as_ref() != Ok(&review.scope)
            || self.state.composer.text() != review.draft
            || !self.state.pending_files.iter().eq(review.files.iter())
        {
            self.state.push_notice(NoticeKind::Warning, STALE);
            return;
        }
        drop(review);
        if let Some((prompt, review)) = self.take_reviewed_prompt() {
            self.start_submission_after(prompt, TurnSource::ConfirmedFast, None, Some(review));
        }
    }
}
