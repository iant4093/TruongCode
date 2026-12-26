//! Resolve the current policy on the host. Consent and file I/O run outside
//! the event loop, with a second ownership check between them.
use opencode_core::{PermissionAction, ToolContext};
use tokio::task::AbortHandle;
use uuid::Uuid;

use super::{Background, EnvSecretStore, Host, Overlay, Runtime};
use crate::tui::{
    editor,
    excerpt::{file, Action, Phase, Snippet, Ticket, STALE},
};

#[path = "reference_host.rs"]
mod reference;

pub(super) enum Update {
    Reference(Box<reference::Ready>),
    Allowed(file::Stamp),
    Loaded(Snippet),
}

/// Keep the credential check on the host. Name-search workers never
/// receive either the auth store or the plaintext redaction values.
pub(super) fn reference_protection(
    runtime: &Runtime,
    store: &EnvSecretStore,
) -> Result<editor::ProtectedValues, &'static str> {
    let stored = store
        .redaction_values(&runtime.workspace_root)
        .map_err(|_| "Could not check saved secrets. Your draft was kept.")?;
    editor::protected_values(&runtime.loaded, stored)
}

pub(super) struct Active {
    id: Uuid,
    ctx: ToolContext,
    task: AbortHandle,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.ctx.cancel.cancel();
        self.task.abort();
    }
}

impl Host {
    // A path can become ignored or denied after its preview. The normal
    // insertion then verifies the exact stamp again before changing text.
    pub(super) async fn may_insert_excerpt(&mut self, id: Uuid) -> bool {
        let Overlay::Excerpt(review) = &self.state.overlay else {
            return false;
        };
        if review.ticket.id != id || review.armed != Some(Action::Insert) {
            return false;
        }
        let picked = self.picked_check(&review.ticket);
        // A parent ignore rule may change without affecting this folder's
        // identity or mtime. Rebuild the authorized listing off the event
        // loop, and require the exact same reviewed names in both directions.
        let current = if review.ticket.source.directory() && !review.ticket.named() {
            let (Ok(ctx), Phase::Preview(snippet)) =
                (self.excerpt_context(&review.ticket), &review.phase)
            else {
                self.fail_excerpt(id, STALE);
                return false;
            };
            let ticket = review.ticket.clone();
            let snippet = snippet.clone();
            super::search_host::run_metadata(move || {
                picked.is_none_or(|(_, check)| check())
                    && file::read(&ctx, &ticket.path, ticket.source, snippet.stamp)
                        .is_ok_and(|now| now.content == snippet.content)
            })
            .await
        } else if let Some((_, check)) = picked {
            super::search_host::run_metadata(check).await
        } else {
            true
        };
        if !current {
            self.fail_excerpt(id, STALE);
            return false;
        }
        true
    }

    fn picked_check(
        &self,
        ticket: &Ticket,
    ) -> Option<(file::Stamp, impl FnOnce() -> bool + Send + 'static)> {
        let stamp = ticket.picked?;
        let mut entry = ticket.path.clone();
        if stamp.directory {
            entry.push('/');
        }
        Some((stamp, self.context_picker_check(entry)))
    }

    fn excerpt_context(&self, ticket: &Ticket) -> Result<ToolContext, &'static str> {
        let session = ticket.session;
        if !ticket.current(&self.state)
            || self.active_job.is_some()
            || self.runner.is_cancelled()
            || ticket.picked.is_some() && !self.workspace_identity_matches()
        {
            return Err(STALE);
        }
        let row = self.prompt_owner(session).ok_or(STALE)?;
        let config = self.runner.config();
        if self.active_agent != self.state.active_agent
            || self.runner.mode() != self.state.mode
            || row.mode != self.state.mode
            || config.model.id != ticket.model
            || row.model_id != self.state.model_id
            || self
                .runtime
                .repository
                .get_session_agent(session)
                .map_err(|_| STALE)?
                != self.active_agent
        {
            return Err(STALE);
        }
        if ticket.source.context() {
            if !self
                .state
                .tabs
                .find(session)
                .is_some_and(|tab| tab.owns(&row))
                || !self.live_tabs.is_empty()
                || self
                    .runtime
                    .repository
                    .unarchived_session_owners(&[session], false)
                    .map_err(|_| STALE)?
                    != [(session, row.workspace_path.clone(), row.created_at)]
            {
                return Err(STALE);
            }
            if ticket.source.directory()
                && !config.tools.iter().any(|tool| {
                    tool.name() == "list"
                        && tool.is_read_only()
                        && tool.permission_action() == Some(PermissionAction::Read)
                })
            {
                return Err("The current agent does not expose the list tool.");
            }
        }
        if !config.tools.iter().any(|tool| {
            tool.name() == "read"
                && tool.is_read_only()
                && tool.permission_action() == Some(PermissionAction::Read)
        }) {
            return Err("The current agent does not expose the read tool.");
        }
        Ok(crate::tui::file_search::workspace_context(
            &self.runner,
            format!("excerpt-{}", ticket.id),
        ))
    }

    pub(super) fn check_excerpt_text(&self, text: &[&str]) -> Result<(), &'static str> {
        let secrets = reference_protection(&self.runtime, &self.secret_store)?;
        text.iter()
            .try_for_each(|value| editor::validate(value, &secrets))
    }

    fn validate_snippet(&self, ticket: &Ticket, snippet: &Snippet) -> Result<(), &'static str> {
        let values = [
            ticket.path.as_str(),
            snippet.plain.as_ref(),
            snippet.content.as_ref(),
        ];
        if !ticket.source.context() {
            return self.check_excerpt_text(&values);
        }
        self.validate_context_text(&values)
    }

    fn validate_context_text(&self, values: &[&str]) -> Result<(), &'static str> {
        let secrets = reference_protection(&self.runtime, &self.secret_store)?;
        for &text in values {
            // Validate CRLF text as displayed. Keep the approved UTF-8 source
            // and its original line endings for the actual insertion.
            let rendered = zeroize::Zeroizing::new(text.replace("\r\n", "\n"));
            if !crate::tui::aside::printable(&rendered)
                || secrets.contains_diff_value(text)
                || secrets.contains_diff_value(&rendered)
            {
                return Err("Local context contains protected text or hidden controls.");
            }
            editor::validate(&rendered, &secrets)?;
        }
        Ok(())
    }

    fn fail_excerpt(&mut self, id: Uuid, error: &'static str) {
        if self
            .active_excerpt
            .as_ref()
            .is_some_and(|active| active.id == id)
        {
            self.active_excerpt = None;
        }
        if let Overlay::Excerpt(review) = &mut self.state.overlay {
            if review.ticket.id == id {
                let error = if review.ticket.source.inline() && error == STALE {
                    "Reference, draft or chat changed. Use Ctrl+X @ again."
                } else if review.ticket.named() && error == STALE {
                    "Reference, workspace or chat changed. Run /reference again."
                } else {
                    error
                };
                review.ticket.reference = None;
                review.phase = Phase::Failed(error);
                review.visible = false;
                review.armed = None;
            }
        }
    }

    pub(super) fn excerpt_action(&mut self, id: Uuid, action: Action) {
        if action == Action::Cancel {
            if self
                .active_excerpt
                .as_ref()
                .is_some_and(|active| active.id == id)
            {
                self.active_excerpt = None;
            }
            return;
        }
        let Overlay::Excerpt(review) = &mut self.state.overlay else {
            return;
        };
        if review.ticket.id != id
            || review.armed.take() != Some(action)
            || self.active_excerpt.is_some()
        {
            return;
        }
        let ticket = review.ticket.clone();
        if ticket.named() {
            return self.reference_action(ticket, action);
        }
        let snippet = match (&review.phase, action) {
            (Phase::Confirm, Action::Read) => None,
            (Phase::Preview(snippet), Action::Insert) => Some(snippet.clone()),
            _ => return,
        };
        // A previous Ctrl+C spends the runner's cancellation token.
        // A new read gets a fresh runner. Never revive an old preview.
        if action == Action::Read && self.active_job.is_none() && self.runner.is_cancelled() {
            self.rebuild_runner();
        }
        let ctx = match self.excerpt_context(&ticket) {
            Ok(ctx) => ctx,
            Err(error) => return self.fail_excerpt(id, error),
        };
        if let Some(snippet) = snippet {
            if !file::unchanged(&ctx, &ticket.path, &snippet) {
                return self.fail_excerpt(id, STALE);
            }
            if let Err(error) = self
                .validate_snippet(&ticket, &snippet)
                .and_then(|()| self.state.insert_excerpt(&snippet.content))
            {
                self.fail_excerpt(id, error);
            }
            return;
        }
        if let Err(error) = self.check_excerpt_text(&[&ticket.path]) {
            return self.fail_excerpt(id, error);
        }
        if let Overlay::Excerpt(review) = &mut self.state.overlay {
            review.phase = Phase::Reading;
        }
        let sender = self.bg_tx.clone();
        let context = ctx.clone();
        let picked = self.picked_check(&ticket);
        let task = tokio::spawn(async move {
            let update = file::authorize(&context, ticket.path, ticket.source, picked)
                .await
                .map(Update::Allowed);
            let _ = sender.send(Background::Excerpt { id, update });
        });
        self.active_excerpt = Some(Active {
            id,
            ctx,
            task: task.abort_handle(),
        });
    }

    pub(super) fn excerpt_update(&mut self, id: Uuid, update: Result<Update, &'static str>) {
        if self
            .active_excerpt
            .as_ref()
            .is_none_or(|active| active.id != id)
        {
            return;
        }
        // The grant and its corresponding modal dismissal travel on the
        // normal event bus. Consume both before checking prompt ownership.
        self.drain_events();
        let Overlay::Excerpt(review) = &self.state.overlay else {
            self.active_excerpt = None;
            return;
        };
        let ticket = review.ticket.clone();
        if ticket.id != id
            || !matches!(review.phase, Phase::Reading)
            || self.excerpt_context(&ticket).is_err()
        {
            return self.fail_excerpt(id, STALE);
        }
        match update {
            Err(error) => self.fail_excerpt(id, error),
            Ok(Update::Reference(ready)) if ticket.named() => {
                if let Err(error) = self.reference_update(&ticket, *ready) {
                    self.fail_excerpt(id, error);
                }
            }
            Ok(Update::Reference(_)) => self.fail_excerpt(id, STALE),
            Ok(_) if ticket.named() => self.fail_excerpt(id, STALE),
            Ok(Update::Allowed(stamp)) => {
                let picked = self.picked_check(&ticket);
                let Some(active) = &mut self.active_excerpt else {
                    return;
                };
                let ctx = active.ctx.clone();
                let sender = self.bg_tx.clone();
                let task = tokio::task::spawn_blocking(move || {
                    let update = if picked
                        .is_some_and(|(expected, current)| expected != stamp || !current())
                    {
                        Err(STALE)
                    } else {
                        file::read(&ctx, &ticket.path, ticket.source, stamp).map(Update::Loaded)
                    };
                    let _ = sender.send(Background::Excerpt { id, update });
                });
                active.task = task.abort_handle();
            }
            Ok(Update::Loaded(snippet)) => {
                if !self
                    .active_excerpt
                    .as_ref()
                    .is_some_and(|active| file::unchanged(&active.ctx, &ticket.path, &snippet))
                {
                    return self.fail_excerpt(id, STALE);
                }
                self.active_excerpt = None;
                if let Err(error) = self.validate_snippet(&ticket, &snippet) {
                    return self.fail_excerpt(id, error);
                }
                if let Overlay::Excerpt(review) = &mut self.state.overlay {
                    review.phase = Phase::Preview(snippet);
                    review.visible = false;
                    review.offset = 0;
                    review.armed = None;
                }
            }
        }
    }
}
