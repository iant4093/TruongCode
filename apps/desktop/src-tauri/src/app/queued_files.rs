//! One-shot authority to follow the last displayed primary with files.
//! The queue and its payload live only in the workbench. Even a successful
//! parent does not confer permission to read paths or run tools.

use super::{
    chat_window, format_control, session_control::Route, AgentMode, AgentRunner, AppRuntime,
    AttachmentInput, DisplayedPrompt, Inner, RunningTurn, Runtime, SendPromptResult, SessionOwner,
};
use serde::Deserialize;
use std::{
    sync::{atomic::Ordering, Arc, Weak},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(super) const STALE: &str = "The queued files need review. Confirm the chat and send manually.";
const MAX_AGE: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    session_id: Uuid,
    workspace_path: String,
    created_at: i64,
    turn_id: Uuid,
    agent: String,
    mode: AgentMode,
    model: String,
    prompt: String,
    attachments: Vec<AttachmentInput>,
}

pub(super) fn plain(text: &str) -> bool {
    let start =
        text.trim_start_matches(|c: char| c.is_whitespace() || c.is_control() || format_control(c));
    !start.starts_with(['/', '!']) && (text.is_empty() || chat_window::external_text(text))
}

/// Keep weak identities, never a route (which can contain agent text),
/// checkout path, message, attachment, or an extra live runtime.
pub(super) struct Slot {
    display: Weak<Runtime>,
    runner: Weak<AgentRunner>,
    session: Uuid,
    created_at: i64,
    turn: Uuid,
    document: u64,
    mode: AgentMode,
    agent: String,
    ready: Option<Ready>,
}

struct Ready {
    expires_at: Instant,
    revision: Uuid,
    // Once claimed, only this invocation may finish admission. A rejected
    // or dropped future can never make the same receipt usable again.
    claim: Option<Weak<()>>,
}

impl Slot {
    pub(super) fn start(state: &Inner, session: Uuid, turn: Uuid, document: u64) -> Option<Self> {
        let row = state.session.as_ref()?;
        if row.id != session || row.parent_id.is_some() {
            return None;
        }
        Some(Self {
            display: Arc::downgrade(state.runtime.as_ref()?),
            runner: Arc::downgrade(state.runner.as_ref()?),
            session,
            created_at: row.created_at,
            turn,
            document,
            mode: state.mode,
            agent: state.agent.clone(),
            ready: None,
        })
    }

    pub(super) fn document(&self) -> u64 {
        self.document
    }

    fn displayed(&self, state: &Inner) -> bool {
        let (Some(runtime), Some(runner), Some(row)) =
            (&state.runtime, &state.runner, &state.session)
        else {
            return false;
        };
        !state.retired
            && !state.transitioning
            && !state.display_switching
            && self.display.as_ptr() == Arc::as_ptr(runtime)
            && self.runner.as_ptr() == Arc::as_ptr(runner)
            && !runner.is_cancelled()
            && row.id == self.session
            && row.created_at == self.created_at
            && row.parent_id.is_none()
            && row.workspace_path == runtime.workspace_key
            && state.agent == self.agent
            && state.mode == self.mode
            && row.mode == self.mode
    }

    pub(super) fn current(&self, state: &Inner) -> bool {
        self.displayed(state)
            && match &self.ready {
                None => state
                    .running
                    .get(&self.session)
                    .is_some_and(|turn| turn.id == self.turn),
                Some(ready) => {
                    Instant::now() < ready.expires_at
                        && !state.running.contains_key(&self.session)
                        && match &ready.claim {
                            None => !state.pending_turns.contains(&self.session),
                            Some(token) => token.strong_count() != 0,
                        }
                }
            }
    }

    fn accepts(&self, app: &AppRuntime, state: &Inner, request: &Request) -> bool {
        self.current(state)
            && self.document == app.review_window.load(Ordering::Acquire)
            && self.session == request.session_id
            && self.created_at == request.created_at
            && self.agent == request.agent
            && self.mode == request.mode
            && state.runtime.as_ref().is_some_and(|runtime| {
                runtime.workspace_key == request.workspace_path
                    && runtime
                        .exact_primary_model(&self.agent)
                        .is_some_and(|model| model.id == request.model)
            })
            && !request.attachments.is_empty()
            && plain(&request.prompt)
    }
}

/// Compare the saved route, idle runner and actual turn. Neither fallback
/// agent selection nor a same-named replacement provider is acceptable.
pub(super) fn same_route(state: &Inner, runtime: &Runtime, runner: &AgentRunner) -> bool {
    let (Some(display), Some(idle), Some(row)) = (&state.runtime, &state.runner, &state.session)
    else {
        return false;
    };
    if display.workspace_key != runtime.workspace_key
        || state.check_local_root(runtime).is_err()
        || !SessionOwner::capture(row)
            .read(runtime)
            .is_ok_and(|saved| saved.mode == row.mode && saved.model_id == row.model_id)
    {
        return false;
    }
    Route::stored(display, row).is_ok_and(|route| {
        route.matches_runner(row, &state.agent, state.mode, idle)
            && route.matches_runner(row, &state.agent, state.mode, runner)
            && Route::stored(runtime, row).is_ok_and(|actual| actual == route)
    })
}

pub(super) fn finish(state: &mut Inner, turn: &RunningTurn, completed: bool) {
    let Some(mut slot) = state.queued_files.take_if(|slot| slot.turn == turn.id) else {
        return;
    };
    if !completed
        || turn.document != slot.document
        || turn.runner.is_cancelled()
        || turn.steered.load(Ordering::Acquire)
        || turn.runtime.permission_tracker.is_denied()
        || turn.goal.is_some()
        || turn.command_parent.is_some()
        || !slot.displayed(state)
        || !same_route(state, &turn.runtime, &turn.runner)
    {
        return;
    }
    let Ok(Some(revision)) = turn.runtime.repository.review_chat_revision(
        slot.session,
        &turn.runtime.workspace_key,
        slot.created_at,
    ) else {
        return;
    };
    slot.ready = Some(Ready {
        expires_at: Instant::now() + MAX_AGE,
        revision,
        claim: None,
    });
    state.queued_files = Some(slot);
}

pub(super) struct Permit {
    token: Arc<()>,
    visible: Box<dyn Fn() -> bool + Send + Sync>,
}

impl Permit {
    pub(super) fn matches(&self, app: &AppRuntime, state: &Inner) -> bool {
        let (Some(slot), Some(display)) = (&state.queued_files, &state.runtime) else {
            return false;
        };
        let Some(ready) = &slot.ready else {
            return false;
        };
        ready
            .claim
            .as_ref()
            .is_some_and(|claim| claim.as_ptr() == Arc::as_ptr(&self.token))
            && slot.current(state)
            && state.check_local_root(display).is_ok()
            && display.handoff_settings_current()
            && display
                .repository
                .chat_window_review_matches(slot.session, ready.revision)
                .unwrap_or(false)
            && (self.visible)()
            && slot.document == app.review_window.load(Ordering::Acquire)
    }
}

impl AppRuntime {
    pub(crate) async fn send_queued_files(
        &self,
        request: Request,
        visible: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<SendPromptResult, String> {
        let token = Arc::new(());
        {
            let mut state = self.inner.lock().await;
            let mut slot = state
                .queued_files
                .take_if(|slot| {
                    slot.turn == request.turn_id
                        && slot
                            .ready
                            .as_ref()
                            .is_some_and(|ready| ready.claim.is_none())
                })
                .ok_or(STALE)?;
            if !slot.accepts(self, &state, &request) || !visible() {
                return Err(STALE.into());
            }
            slot.ready.as_mut().ok_or(STALE)?.claim = Some(Arc::downgrade(&token));
            state.queued_files = Some(slot);
        }
        let permit = Permit {
            token,
            visible: Box::new(visible),
        };
        self.start_guarded_turn(
            None,
            Some(&request.prompt),
            request.attachments,
            None,
            Some(DisplayedPrompt::QueuedFiles(Box::new(permit))),
            None,
        )
        .await
    }
}

#[cfg(test)]
impl AppRuntime {
    pub(crate) async fn expire_queued_files(&self) {
        let mut state = self.inner.lock().await;
        state
            .queued_files
            .as_mut()
            .unwrap()
            .ready
            .as_mut()
            .unwrap()
            .expires_at = Instant::now();
    }
}
