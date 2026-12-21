//! A draft has no durable owner yet. One explicit request for a review
//! reserves an empty primary. It stays off the display and is never
//! announced until the approved prompt and goal commit together.

use super::{
    AgentRunner, AppRuntime, AuxiliaryKind, Check, Inner, Owner, Runtime, SessionRecord, Target,
    BUSY, DENIED, STALE,
};
use crate::app::{
    build_runner, create_primary_chat, AgentMode, EffortTarget, NewSession, ReasoningEffort,
};
use opencode_storage::repository::SqliteRepository;
use serde::Deserialize;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DraftTarget {
    chat: EffortTarget,
    base_model: String,
    provider: String,
    mode: AgentMode,
    effort: String,
}

impl DraftTarget {
    fn matches(&self, state: &Inner, runtime: &Arc<Runtime>) -> bool {
        if state.retired
            || state.transitioning
            || state.display_switching
            || self.chat.session_id.is_some()
            || state.session.is_some()
            || state.runner.is_some()
            || self.mode != state.mode
            || runtime.model.id != self.base_model
            || self.chat.check(state, runtime).is_err()
        {
            return false;
        }
        let Some(model) = runtime.exact_primary_model(&self.chat.agent) else {
            return false;
        };
        let effort = state
            .draft_effort(runtime)
            .map(|choice| choice.effort)
            .unwrap_or_else(|| runtime.chat_effort(None, &self.chat.agent, model));
        model.id == self.chat.model
            && model.provider == self.provider
            && self.effort == effort.map_or("default", ReasoningEffort::as_str)
    }
}

pub(super) struct Reservation {
    draft: DraftTarget,
    db: SqliteRepository,
    row: SessionRecord,
    revision: Uuid,
    runner: Arc<AgentRunner>,
    committed: AtomicBool,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.committed.load(Ordering::Acquire)
            && self
                .db
                .discard_empty_goal_review(&self.row, self.revision)
                .is_err()
        {
            tracing::warn!("could not release unused first goal review");
        }
    }
}

impl Reservation {
    pub(super) fn current(&self, owner: &Owner, state: &Inner) -> bool {
        state.runtime.as_ref().is_some_and(|display| {
            owner.runtime.ptr_eq(&Arc::downgrade(display))
                && self.draft.matches(state, display)
                && owner.target.runner_matches(display, &self.runner)
        })
    }

    pub(super) fn pristine(&self) -> bool {
        self.db
            .get_session(self.row.id)
            .is_ok_and(|current| current.as_ref() == Some(&self.row))
            && self
                .db
                .chat_window_review_matches(self.row.id, self.revision)
                .unwrap_or(false)
    }
}

impl Owner {
    pub(super) fn reserve(
        app: &AppRuntime,
        state: &Inner,
        draft: DraftTarget,
        request: Uuid,
    ) -> Check<Self> {
        if state.busy
            || state.goal_review.is_some()
            || state.aside.is_some()
            || state.user_shell.is_some()
            || state.pending_new_session
            || state.check_worktree_removal().is_err()
        {
            return Err(BUSY);
        }
        let runtime = state.runtime.as_ref().ok_or(STALE)?;
        if !draft.matches(state, runtime) {
            return Err(STALE);
        }
        let model = runtime
            .exact_primary_model(&draft.chat.agent)
            .ok_or(STALE)?;
        if !runtime.allows_interactive_auxiliary(&draft.chat.agent, model, AuxiliaryKind::Goal) {
            return Err(DENIED);
        }
        let window = app.review_window.load(Ordering::Acquire);
        let row = create_primary_chat(
            runtime,
            &NewSession::new(runtime.workspace_key.clone(), runtime.model.id.clone())
                .with_mode(state.mode),
            &draft.chat.agent,
            state.draft_effort(runtime),
            false,
        )
        .map_err(|_| STALE)?;
        let db = runtime.repository.clone();
        let revision = db
            .review_empty_prompt(&row)
            .map_err(|_| STALE)?
            .ok_or(STALE)?;
        let mut chat = draft.chat.clone();
        chat.session_id = Some(row.id);
        let target = Target {
            chat,
            created_at: row.created_at,
            base_model: draft.base_model.clone(),
            provider: draft.provider.clone(),
            mode: draft.mode,
        };
        let runner = Arc::new(build_runner(runtime, &row, &draft.chat.agent, draft.mode));
        let owner = Owner {
            request,
            nonce: Uuid::new_v4(),
            window,
            session: row.id,
            target,
            runtime: Arc::downgrade(runtime),
            runner: Arc::downgrade(&runner),
            first: Some(Reservation {
                draft,
                row,
                db,
                revision,
                runner,
                committed: AtomicBool::new(false),
            }),
        };
        if !owner.owns(state) {
            return Err(STALE);
        }
        Ok(owner)
    }
}

pub(in crate::app) struct Adoption(pub(super) Arc<Owner>);

impl Adoption {
    pub(in crate::app) fn commit(self, app: &AppRuntime, state: &mut Inner) {
        let owner = self.0;
        let Some(first) = &owner.first else {
            return;
        };
        first.committed.store(true, Ordering::Release);
        let Some(runtime) = owner.runtime.upgrade() else {
            return;
        };
        if owner.window != app.review_window.load(Ordering::Acquire) || !owner.owns(state) {
            return;
        }
        let Ok(Some(row)) = first.db.get_session(first.row.id) else {
            return;
        };
        if !owner.target.matches(&row) {
            return;
        }
        state.session = Some(row.clone());
        state.runner = Some(first.runner.clone());
        state.draft_effort = None;
        runtime.announce_session(&row);
    }
}
