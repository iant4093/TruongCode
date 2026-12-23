//! Reviewed desktop fork. The ticket remembers the source and revision, never
//! a second copy of the transcript, recording data or the unsent draft.
use super::{
    build_runner, fork_title, request_draft, runtime_fits_session, AgentMode, AppRuntime,
    HistoryError, Inner, Runtime, SessionRecord, WorkspaceSnapshot, DEFAULT_AGENT_ID,
};
use crate::{dto::MessageDto, workspace_files::TreeOwner};
use opencode_storage::history::{starts_turn, ForkReview};
use serde::{Deserialize, Serialize};
use std::{
    sync::{atomic::Ordering, Arc, Weak},
    time::{Duration, Instant},
};
use uuid::Uuid;

const CHANGED: &str = "The chat or selection changed. Review the fork again.";
const BUSY: &str = "Finish the current action before forking this chat.";
const CREATED: &str = "The fork was created. Open it from Sessions.";
const AGE: Duration = Duration::from_secs(300);

// Omitting a broken selection must never silently turn it into a full copy.
fn nullable<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    workspace: String,
    session_id: Uuid,
    session_created_at: i64,
    #[serde(deserialize_with = "nullable")]
    message_id: Option<Uuid>,
    #[serde(deserialize_with = "nullable")]
    message_created_at: Option<i64>,
}

#[derive(Serialize)]
pub(crate) struct Preview {
    pub(crate) ticket: Uuid,
    copied_messages: usize,
    prompt: Option<MessageDto>,
}

struct Selection {
    chat: Arc<request_draft::Owner>,
    root: Arc<TreeOwner>,
    agent: String,
    mode: AgentMode,
    model: String,
    before: Option<(Uuid, i64)>,
}

pub(super) struct Slot {
    ticket: Uuid,
    prepared: Instant,
    selection: Selection,
    review: ForkReview,
    title: String,
}

impl Slot {
    pub(super) fn document(&self) -> u64 {
        self.selection.chat.document
    }
    pub(super) fn current(&self, state: &Inner) -> bool {
        self.prepared.elapsed() < AGE && self.selection.matches(state)
    }

    fn copy(&self, app: &AppRuntime, rt: &Arc<Runtime>) -> Result<SessionRecord, String> {
        let active = || {
            self.prepared.elapsed() < AGE
                && !app.watch_shutdown.load(Ordering::Acquire)
                && app.review_window.load(Ordering::Acquire) == self.document()
                && self.selection.root.current(rt)
        };
        if !active() {
            return Err(CHANGED.into());
        }
        if let Some((id, created)) = self.selection.before {
            // Credentials and the attachment policy must still permit the
            // reviewed draft. Storage verifies all row contents atomically.
            self.selection.chat.read(rt, id, created, None)?;
        }
        rt.repository
            .fork_session_copy_before_guarded(
                &self.review,
                self.selection.before.map(|(id, _)| id),
                &self.title,
                self.selection.mode,
                active,
            )
            .map(|(copy, _)| copy.session)
            .map_err(history_error)
    }
}

fn history_error(error: HistoryError) -> String {
    match error {
        HistoryError::ForkTooLarge => error.to_string(),
        HistoryError::StaleFork => CHANGED.into(),
        _ => "Could not copy the chat. Refresh and try again.".into(),
    }
}

impl Selection {
    fn matches(&self, state: &Inner) -> bool {
        self.chat.owns(state)
            && state.mode == self.mode
            && state.agent == self.agent
            && state
                .session
                .as_ref()
                .is_some_and(|row| row.model_id == self.model)
            && state.runner.as_ref().is_some_and(|runner| {
                runner.config().session_id == self.chat.session.id && runner.mode() == self.mode
            })
    }

    fn prepare(self, runtime: &Arc<Runtime>) -> Result<(Slot, Preview), String> {
        let source = self.chat.session.read(runtime)?;
        let agent = (self.agent != DEFAULT_AGENT_ID).then_some(self.agent.as_str());
        if source.model_id != self.model
            || !runtime_fits_session(runtime, &source, &self.agent)
            || agent.is_some_and(|name| runtime.custom_primary_agent(name).is_none())
            || !self.root.current(runtime)
        {
            return Err(CHANGED.into());
        }
        let (review, messages) = runtime
            .repository
            .review_fork(&source, agent)
            .map_err(history_error)?;
        let (copied_messages, prompt) = match self.before {
            None => (messages.len(), None),
            Some((id, created)) => {
                let (index, item) = messages
                    .iter()
                    .enumerate()
                    .find(|(_, message)| {
                        message.id == id && message.created_at == created && starts_turn(message)
                    })
                    .ok_or(CHANGED)?;
                let prompt = self.chat.read(runtime, id, created, Some(item))?;
                (index, Some(prompt))
            }
        };
        let ticket = Uuid::new_v4();
        let slot = Slot {
            ticket,
            prepared: Instant::now(),
            selection: self,
            review,
            title: fork_title(&source.title),
        };
        Ok((
            slot,
            Preview {
                ticket,
                copied_messages,
                prompt,
            },
        ))
    }
}

impl AppRuntime {
    pub(crate) async fn prepare_session_fork(&self, request: Request) -> Result<Preview, String> {
        let before = match (request.message_id, request.message_created_at) {
            (Some(id), Some(created)) => Some((id, created)),
            (None, None) => None,
            _ => return Err(CHANGED.into()),
        };
        let (selection, rt) = {
            let mut state = self.inner.lock().await;
            let rt = state.runtime.clone().ok_or(CHANGED)?;
            state.check_local_root(&rt)?;
            let chat = Arc::new(
                request_draft::Owner::capture(
                    &state,
                    self,
                    &request.workspace,
                    request.session_id,
                    request.session_created_at,
                )
                .ok_or(CHANGED)?,
            );
            if state.request_draft.strong_count() != 0 || !chat.current(&state, self) {
                return Err(BUSY.into());
            }
            let selection = Selection {
                chat,
                root: TreeOwner::capture(&rt).ok_or(CHANGED)?,
                agent: state.agent.clone(),
                mode: state.mode,
                model: state.session.as_ref().ok_or(CHANGED)?.model_id.clone(),
                before,
            };
            if !selection.matches(&state) {
                return Err(CHANGED.into());
            }
            // Share the single in-flight request read. An abandoned preparation
            // releases this weak lease automatically, even during validation.
            state.fork_review = None;
            state.request_draft = Arc::downgrade(&selection.chat);
            (selection, rt)
        };
        let (slot, preview) = tokio::task::spawn_blocking(move || selection.prepare(&rt))
            .await
            .map_err(|_| CHANGED)??;
        let mut state = self.inner.lock().await;
        if !state
            .request_draft
            .ptr_eq(&Arc::downgrade(&slot.selection.chat))
            || !slot.selection.chat.current(&state, self)
            || !slot.current(&state)
        {
            return Err(CHANGED.into());
        }
        state.request_draft = Weak::new();
        state.fork_review = Some(slot);
        Ok(preview)
    }

    pub(crate) async fn discard_session_fork(&self, ticket: Uuid) {
        let mut state = self.inner.lock().await;
        if state
            .fork_review
            .as_ref()
            .is_some_and(|slot| slot.ticket == ticket)
        {
            state.fork_review = None;
        }
    }

    pub(crate) async fn confirm_session_fork(
        &self,
        ticket: Uuid,
    ) -> Result<WorkspaceSnapshot, String> {
        let host = self.handle.upgrade().ok_or(CHANGED)?;
        // Losing a WebView response must not strand the transition flag.
        tokio::spawn(async move {
            let (slot, rt) = {
                let mut state = host.inner.lock().await;
                if state
                    .fork_review
                    .as_ref()
                    .is_none_or(|slot| slot.ticket != ticket)
                {
                    return Err(CHANGED.into());
                }
                let slot = state.fork_review.take().ok_or(CHANGED)?;
                let rt = state.runtime.clone().ok_or(CHANGED)?;
                if !slot.current(&state)
                    || !slot.selection.chat.current(&state, &host)
                    || state.request_draft.strong_count() != 0
                {
                    return Err(CHANGED.into());
                }
                Self::claim_idle_transition(&mut state, &[slot.selection.chat.session.id], BUSY)?;
                (slot, rt)
            };
            let result = host.open_reviewed_fork(rt, slot).await;
            host.end_transition().await;
            let id = result?;
            let snapshot = host.snapshot().await.map_err(|_| CREATED)?;
            if snapshot.session.as_ref().is_none_or(|s| s.id != id) {
                return Err(CREATED.into());
            }
            Ok(snapshot)
        })
        .await
        .map_err(|_| CHANGED)?
    }

    async fn open_reviewed_fork(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        slot: Slot,
    ) -> Result<Uuid, String> {
        let host = self.clone();
        let rt = runtime.clone();
        let agent = slot.selection.agent.clone();
        let fork = tokio::task::spawn_blocking(move || slot.copy(&host, &rt))
            .await
            .map_err(|_| CHANGED)??;
        let runner = build_runner(&runtime, &fork, &agent, fork.mode);
        let id = fork.id;
        {
            let mut state = self.inner.lock().await;
            if state.retired {
                drop(state);
                let _ = runtime.repository.delete_session(id);
                return Err(CHANGED.into());
            }
            state.runner = Some(Arc::new(runner));
            state.mode = fork.mode;
            state.session = Some(fork.clone());
            state.agent = agent;
            state.sync_running_summary();
        }
        runtime.announce_session(&fork);
        Ok(id)
    }
}
