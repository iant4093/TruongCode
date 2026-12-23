//! Verify native window ownership against the live display at open and
//! check the durable identity independently on each subsequent read.
use super::{
    session_control::Route, AgentMode, AgentRunner, AppRuntime, ExplicitPrompt, Inner, Runtime,
    SessionRecord, DEFAULT_AGENT_ID,
};
use crate::chat_window::{Owner, Snapshot, UNAVAILABLE};
use opencode_storage::repository::ChatWindowMessage;
use std::sync::{Arc, Weak};
use uuid::Uuid;

/// A local side question can never become a stored prompt, even through
/// an older client, a restored queue, or an external window.
fn local_command(text: &str, name: &str) -> bool {
    let separator = |c: char| {
        c.is_whitespace()
            || c.is_control()
            // Match format controls in the composer prefix check (Unicode
            // 17 Cf), retaining the reserved slot in the bidi isolate range.
            || matches!(c,
                '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}'
                | '\u{890}'..='\u{891}' | '\u{8e2}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}' | '\u{110bd}' | '\u{110cd}' | '\u{13430}'..='\u{1343f}'
                | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0001}'
                | '\u{e0020}'..='\u{e007f}'
            )
    };
    text.trim_start_matches(separator)
        .split(|c: char| separator(c) || c == '=')
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case(name))
}

pub(super) fn side_question(text: &str) -> bool {
    local_command(text, "/btw")
}

pub(super) fn goal_command(text: &str) -> bool {
    local_command(text, "/goal")
}

pub(super) fn setup_command(text: &str) -> bool {
    local_command(text, "/secret") || local_command(text, "/connect")
}

/// Setup commands may contain credentials. Never pass them through a
/// literal text transport, including when the caller bypasses the UI.
pub(crate) fn external_text(text: &str) -> bool {
    if text.len() > 2 * 1024 * 1024
        || goal_command(text)
        || side_question(text)
        || text.trim().is_empty()
        || text.contains('\0')
    {
        return false;
    }
    !setup_command(text)
}

#[derive(PartialEq)]
pub(crate) struct Review {
    revision: Uuid,
    session: SessionRecord,
    route: Route,
    directory: Option<String>,
}

fn active(state: &Inner, id: Uuid) -> bool {
    state
        .running
        .values()
        .any(|turn| turn.command_parent == Some(id))
        || state.session_turn_busy(id)
        || state
            .user_shell
            .as_ref()
            .is_some_and(|(owner, _)| *owner == id)
}

impl Review {
    fn new(runtime: &Runtime, row: &SessionRecord, revision: Uuid) -> Option<Self> {
        let db = &runtime.repository;
        if row.workspace_path != runtime.workspace_key || row.parent_id.is_some() {
            return None;
        }
        let directory = db.session_directory(row.id, &row.workspace_path).ok()?;
        let route = Route::stored(runtime, row).ok()?;
        if !db.chat_window_review_matches(row.id, revision).ok()?
            || route.agent().trim() != route.agent()
            || route.agent().len() > 64
            || route.model().len() > 512
        {
            return None;
        }
        Some(Self {
            session: row.clone(),
            directory,
            route,
            revision,
        })
    }

    pub(crate) fn owns(&self, owner: &Owner) -> bool {
        self.session.id == owner.id
            && self.session.workspace_path == owner.workspace
            && self.session.created_at == owner.created_at
    }
}

pub(super) struct WindowPermit {
    review: Review,
    lifetime: Weak<()>,
}

impl WindowPermit {
    pub(super) fn revision(&self) -> Option<Uuid> {
        self.lifetime.upgrade().map(|_| self.review.revision)
    }
    pub(super) fn agent(&self) -> String {
        self.review.route.agent().to_owned()
    }

    pub(super) fn matches(
        &self,
        state: &Inner,
        runtime: &Runtime,
        row: Option<&SessionRecord>,
        text: &str,
    ) -> bool {
        let target = &self.review.session;
        let Some(display) = state.runtime.as_ref() else {
            return false;
        };
        row == Some(target)
            && !active(state, target.id)
            && runtime.workspace_key == target.workspace_path
            && display.workspace_key == target.workspace_path
            && display.workspace_root == runtime.workspace_root
            && state
                .session
                .as_ref()
                .filter(|s| s.id == target.id)
                .is_none_or(|s| {
                    s.parent_id.is_none()
                        && s.created_at == target.created_at
                        && s.workspace_path == target.workspace_path
                        && s.model_id == target.model_id
                        && state.mode == target.mode
                        && state.agent == self.review.route.agent()
                })
            && display.loaded.config.permissions == runtime.loaded.config.permissions
            && runtime.can_forward_verbatim(text)
            && runtime
                .repository
                .get_session(target.id)
                .is_ok_and(|row| row.as_ref() == Some(target))
            && Review::new(runtime, target, self.review.revision).as_ref() == Some(&self.review)
            && self.lifetime.upgrade().is_some()
    }

    pub(super) fn matches_runner(
        &self,
        agent: &str,
        mode: AgentMode,
        runner: &AgentRunner,
    ) -> bool {
        self.review
            .route
            .matches_runner(&self.review.session, agent, mode, runner)
    }
}

impl AppRuntime {
    pub(crate) fn window_repository(
        &self,
    ) -> Option<opencode_storage::repository::SqliteRepository> {
        self.shared_repository()
    }

    pub(crate) async fn check_window_origin(
        &self,
        owner: &Owner,
        displayed: bool,
    ) -> Result<(), String> {
        let state = self.inner.lock().await;
        let runtime = state.runtime.as_ref().ok_or(UNAVAILABLE)?;
        if state.retired
            || state.transitioning
            || state.display_switching
            || (displayed
                && (runtime.workspace_key != owner.workspace
                    || state.session.as_ref().is_none_or(|s| {
                        s.id != owner.id
                            || s.workspace_path != owner.workspace
                            || s.parent_id.is_some()
                            || s.created_at != owner.created_at
                    })))
        {
            return Err(UNAVAILABLE.into());
        }
        let owners = runtime
            .repository
            .unarchived_session_owners(&[owner.id], false)
            .map_err(|_| UNAVAILABLE)?;
        if !matches!(owners.as_slice(), [(_,path,at)] if path == &owner.workspace && *at == owner.created_at)
        {
            return Err(UNAVAILABLE.into());
        }
        Ok(())
    }

    pub(crate) async fn send_window_prompt(
        self: &Arc<Self>,
        review: Review,
        lifetime: Weak<()>,
        text: String,
    ) -> Result<(), String> {
        let app = self.clone();
        let id = review.session.id;
        // The native send owns reservation cleanup even if the child closes.
        tokio::spawn(async move {
            let guard = WindowPermit { review, lifetime };
            app.start_guarded_turn(
                Some(id),
                Some(&text),
                vec![],
                None,
                None,
                Some(ExplicitPrompt::Window(Box::new(guard))),
            )
            .await
            .map(|_| ())
            .map_err(|_| UNAVAILABLE)
        })
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(str::to_owned)
    }

    pub(crate) async fn chat_window_snapshot(
        &self,
        owner: &Owner,
        live: Option<ChatWindowMessage>,
    ) -> Result<(Snapshot, Option<Review>), String> {
        let runtime = self.require_runtime().await.map_err(|_| UNAVAILABLE)?;
        let track = {
            let state = self.inner.lock().await;
            runtime.workspace_key == owner.workspace
                && !state.retired
                && !state.transitioning
                && !state.display_switching
                && !active(&state, owner.id)
        };
        let target = owner.clone();
        let (mut history, mut review) = tokio::task::spawn_blocking(move || {
            let db = &runtime.repository;
            let history = if track {
                db.review_chat_window(target.id, &target.workspace, target.created_at)
                    .or_else(|_| {
                        db.chat_window_history(target.id, &target.workspace, target.created_at)
                    })
            } else {
                db.chat_window_history(target.id, &target.workspace, target.created_at)
            }
            .map_err(|_| UNAVAILABLE)?
            .ok_or(UNAVAILABLE)?;
            let review = history
                .revision
                .and_then(|revision| Review::new(&runtime, &history.session, revision));
            Ok::<_, &str>((history, review))
        })
        .await
        .map_err(|_| UNAVAILABLE)??;
        let state = self.inner.lock().await;
        if state.retired {
            return Err(UNAVAILABLE.into());
        }
        let busy = active(&state, owner.id);
        if let Some(live) = live.filter(|_| busy) {
            history.include_stream(live);
        }
        if busy
            || state.transitioning
            || state.display_switching
            || state
                .runtime
                .as_ref()
                .is_none_or(|r| r.workspace_key != owner.workspace)
        {
            review = None;
        }
        let mut snapshot = Snapshot::new(history, busy);
        if let Some(offer) = &review {
            let agent = offer.route.agent();
            snapshot.agent = (agent != DEFAULT_AGENT_ID).then(|| agent.to_owned());
            snapshot.model_id = offer.route.model().to_owned();
        }
        // During a custom command the effective model and mode may differ
        // from the saved defaults. Report what is actually running.
        if let Some(turn) = state.running.get(&owner.id) {
            let model = &turn.runner.config().model.id;
            if model.len() <= 512 && !model.chars().any(char::is_control) {
                snapshot.model_id = model.clone();
            }
            snapshot.mode = turn.runner.mode();
        }
        Ok((snapshot, review))
    }
}
