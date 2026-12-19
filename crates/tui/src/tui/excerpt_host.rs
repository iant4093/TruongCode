//! Resolve the current policy on the host. Consent and file I/O run outside
//! the event loop, with a second ownership check between them.
use opencode_core::{PermissionAction, ToolContext};
use tokio::task::AbortHandle;
use uuid::Uuid;

use super::{Background, Host, Overlay};
use crate::tui::{
    editor,
    excerpt::{file, Action, Phase, Snippet, Ticket, STALE},
};

pub(super) enum Update {
    Allowed(file::Stamp),
    Loaded(Snippet),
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
    fn excerpt_context(&self, ticket: &Ticket) -> Result<ToolContext, &'static str> {
        let session = ticket.session;
        if !ticket.current(&self.state) || self.active_job.is_some() || self.runner.is_cancelled() {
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
        if !config.tools.iter().any(|tool| {
            tool.name() == "read"
                && tool.is_read_only()
                && tool.permission_action() == Some(PermissionAction::Read)
        }) {
            return Err("The current agent does not expose the read tool.");
        }
        // Completion candidates are indexed against the workspace root.
        // A chat-local /cd must never redirect an existing selection.
        Ok(ToolContext {
            session_id: session,
            message_id: Uuid::new_v4(),
            call_id: format!("excerpt-{}", ticket.id),
            workspace_root: config.workspace_root.clone(),
            working_dir: config.workspace_root.clone(),
            agent_mode: self.runner.mode(),
            cancel: config.cancel.child_token(),
            file_tracker: config.file_tracker.clone(),
            snapshots: config.snapshots.clone(),
            lsp_client: None,
            permission_requester: config.permission_requester.clone(),
            events: config.events.clone(),
        })
    }

    fn check_excerpt_text(&self, text: &[&str]) -> Result<(), &'static str> {
        let stored = self
            .secret_store
            .redaction_values(&self.runtime.workspace_root)
            .map_err(|_| "Could not check saved secrets. Your draft was kept.")?;
        let secrets = editor::protected_values(&self.runtime.loaded, stored)?;
        text.iter()
            .try_for_each(|value| editor::validate(value, &secrets))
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
            if !file::unchanged(&ctx, &ticket.path, snippet.stamp) {
                return self.fail_excerpt(id, STALE);
            }
            if let Err(error) = self
                .check_excerpt_text(&[&ticket.path, &snippet.plain, &snippet.content])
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
        let task = tokio::spawn(async move {
            let update = file::authorize(&context, ticket.path)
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
            Ok(Update::Allowed(stamp)) => {
                let Some(active) = &mut self.active_excerpt else {
                    return;
                };
                let ctx = active.ctx.clone();
                let sender = self.bg_tx.clone();
                let task = tokio::task::spawn_blocking(move || {
                    let update =
                        file::read(&ctx, &ticket.path, ticket.lines, stamp).map(Update::Loaded);
                    let _ = sender.send(Background::Excerpt { id, update });
                });
                active.task = task.abort_handle();
            }
            Ok(Update::Loaded(snippet)) => {
                if !self
                    .active_excerpt
                    .as_ref()
                    .is_some_and(|active| file::unchanged(&active.ctx, &ticket.path, snippet.stamp))
                {
                    return self.fail_excerpt(id, STALE);
                }
                self.active_excerpt = None;
                if let Err(error) =
                    self.check_excerpt_text(&[&ticket.path, &snippet.plain, &snippet.content])
                {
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
