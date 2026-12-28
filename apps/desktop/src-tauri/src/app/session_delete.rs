//! Deletion is confirmed against the exact reviewed chat, workers and
//! history. The UI gets only an opaque token. The main webview's existing
//! document generation invalidates old tokens even when page cleanup is lost.
use super::*;
use opencode_storage::repository::SessionDeleteReview;
use tokio::time::Instant;

const CHANGED: &str = "The chat or its workers changed. Refresh and review the deletion.";
const EXPIRED: &str = "This review expired. Close and review the deletion again.";
const BUSY: &str = "Turn is running in this session. Stop it first, then delete.";

/// Session metadata captured when the confirmation opened. No prompts,
/// provider responses or tool output are part of this payload.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionDeleteRequest {
    workspace: String,
    members: Vec<DeleteIdentity>,
    parents: Vec<DeleteIdentity>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteIdentity {
    id: Uuid,
    // A root must explicitly identify itself with null.
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    parent_id: Option<Uuid>,
    created_at: i64,
    updated_at: i64,
    title: String,
}

impl DeleteIdentity {
    fn matches(&self, row: &SessionRecord) -> bool {
        self.id == row.id
            && self.parent_id == row.parent_id
            && self.created_at == row.created_at
            && self.updated_at == row.updated_at
            && self.title == row.title
    }
}

impl SessionDeleteRequest {
    fn matches(&self, review: &SessionDeleteReview) -> bool {
        if self.workspace != review.root().workspace_path
            || self.members.len() != review.sessions().count()
            || self.parents.len() != review.ancestors().len()
        {
            return false;
        }
        let members: HashMap<_, _> = self
            .members
            .iter()
            .map(|member| (member.id, member))
            .collect();
        members.len() == self.members.len()
            && review
                .sessions()
                .all(|row| members.get(&row.id).is_some_and(|m| m.matches(row)))
            && self
                .parents
                .iter()
                .zip(review.ancestors())
                .all(|(m, row)| m.matches(row))
    }
}

struct Prepared {
    token: Uuid,
    document: u64,
    expires: Instant,
    review: SessionDeleteReview,
}

impl Prepared {
    fn current(&self, document: u64) -> bool {
        self.document == document && Instant::now() < self.expires
    }
}

#[derive(Default)]
pub(super) struct DeleteReviews {
    latest: Option<Uuid>,
    // At most one modal and one previously confirmed Undo window.
    modal: Option<Prepared>,
    undo: Option<Prepared>,
}

impl DeleteReviews {
    fn begin(&mut self, document: u64, pending: Option<Uuid>) -> Uuid {
        self.undo = pending
            .and_then(|token| self.take(token))
            .filter(|ticket| ticket.current(document));
        self.modal = None;
        let token = Uuid::new_v4();
        self.latest = Some(token);
        token
    }

    fn take(&mut self, token: Uuid) -> Option<Prepared> {
        if self.modal.as_ref().is_some_and(|slot| slot.token == token) {
            self.modal.take()
        } else if self.undo.as_ref().is_some_and(|slot| slot.token == token) {
            self.undo.take()
        } else {
            None
        }
    }
}

enum DeleteOrigin {
    Confirmed(Box<Prepared>),
    #[cfg(test)]
    Direct,
}

struct DeleteClaim {
    runtime: Arc<Runtime>,
    review: SessionDeleteReview,
    removes_active: bool,
}

fn read_review(runtime: &Runtime, id: Uuid) -> Result<SessionDeleteReview, String> {
    runtime.repository.review_session_delete(id, &runtime.workspace_key)
        .map_err(|error| match error {
            opencode_storage::repository::StorageError::SessionNotFound(_) =>
                format!("session `{id}` was not found"),
            opencode_storage::repository::StorageError::SessionDeleteBusy(_) => BUSY.to_owned(),
            _ => "The chat changed or belongs to a different workspace. Refresh and review the deletion.".to_owned(),
        })
}

impl DeleteOrigin {
    fn claim(self, state: &Inner, id: Uuid, document: u64) -> Result<(DeleteClaim, bool), String> {
        let runtime = state
            .runtime
            .as_ref()
            .ok_or_else(|| state.unavailable_error())?;
        let (review, direct) = match self {
            DeleteOrigin::Confirmed(ticket) => {
                if !ticket.current(document) {
                    return Err(EXPIRED.to_owned());
                }
                if ticket.review.root().id != id
                    || ticket.review.root().workspace_path != runtime.workspace_key
                {
                    return Err(CHANGED.to_owned());
                }
                (ticket.review, false)
            }
            #[cfg(test)]
            DeleteOrigin::Direct => (read_review(runtime, id)?, true),
        };
        let (removes_active, allow_cancel) = check_activity(state, &review, direct)?;
        Ok((
            DeleteClaim {
                runtime: Arc::clone(runtime),
                review,
                removes_active,
            },
            allow_cancel,
        ))
    }
}

fn check_activity(
    state: &Inner,
    review: &SessionDeleteReview,
    direct: bool,
) -> Result<(bool, bool), String> {
    let id = review.root().id;
    let displayed = state.session.as_ref().map(|row| row.id);
    let allow_cancel = direct && displayed == Some(id) && state.running.contains_key(&id);
    let doomed: BTreeSet<_> = review.sessions().map(|row| row.id).collect();
    let removes_active = displayed.is_some_and(|active| doomed.contains(&active));
    let related =
        |owner| doomed.contains(&owner) || review.ancestors().iter().any(|row| row.id == owner);
    // A running parent can create or resume another worker, while a
    // busy descendant or pending handoff could be lost in the cascade.
    if state.running.iter().any(|(owner, turn)| {
        (related(*owner) && !(allow_cancel && *owner == id))
            || turn
                .command_parent
                .is_some_and(|parent| doomed.contains(&parent))
    }) || state.pending_turns.iter().copied().any(related)
        || state.goal_reservation().is_some_and(related)
        || state.auto_scheduled.iter().copied().any(related)
        || state
            .pending_handoffs
            .iter()
            .any(|(owner, token)| related(*owner) && token.strong_count() > 0)
        || state
            .user_shell
            .as_ref()
            .is_some_and(|(_, runner)| related(runner.config().session_id))
    {
        return Err(BUSY.to_owned());
    }

    Ok((removes_active, allow_cancel))
}

impl AppRuntime {
    pub(crate) async fn prepare_session_delete(
        &self,
        session_id: &str,
        request: SessionDeleteRequest,
        pending_review_id: Option<Uuid>,
    ) -> Result<Uuid, String> {
        let id = parse_session_id(session_id)?;
        let document = self.review_window.load(Ordering::Acquire);
        let (runtime, token) = {
            let mut state = self.inner.lock().await;
            if state.retired
                || state.transitioning
                || state.display_switching
                || self.review_window.load(Ordering::Acquire) != document
            {
                return Err(CHANGED.to_owned());
            }
            state.check_worktree_removal()?;
            let runtime = state
                .runtime
                .clone()
                .ok_or_else(|| state.unavailable_error())?;
            let token = state.delete_reviews.begin(document, pending_review_id);
            (runtime, token)
        };
        // Avoid holding the app lock while walking a long transcript.
        let source = Arc::clone(&runtime);
        let review = tokio::task::spawn_blocking(move || read_review(&source, id))
            .await
            .map_err(|_| CHANGED.to_owned())??;
        if !request.matches(&review) {
            return Err(CHANGED.to_owned());
        }
        let mut state = self.inner.lock().await;
        if state.retired
            || state.transitioning
            || state.display_switching
            || state.delete_reviews.latest != Some(token)
            || !state
                .runtime
                .as_ref()
                .is_some_and(|r| Arc::ptr_eq(r, &runtime))
            || self.review_window.load(Ordering::Acquire) != document
        {
            return Err(CHANGED.to_owned());
        }
        check_activity(&state, &review, false)?;
        state.delete_reviews.modal = Some(Prepared {
            token,
            document,
            review,
            expires: Instant::now() + std::time::Duration::from_secs(90),
        });
        Ok(token)
    }

    pub(crate) async fn discard_session_delete(&self, review_id: Uuid) {
        self.inner.lock().await.delete_reviews.take(review_id);
    }

    /// Consume the ticket even when the workspace or activity check fails.
    pub(crate) async fn delete_reviewed_session(
        &self,
        session_id: &str,
        review_id: Uuid,
    ) -> Result<WorkspaceSnapshot, String> {
        let ticket = self
            .inner
            .lock()
            .await
            .delete_reviews
            .take(review_id)
            .ok_or_else(|| EXPIRED.to_owned())?;
        self.delete_session_scoped(session_id, DeleteOrigin::Confirmed(Box::new(ticket)))
            .await
    }

    /// Legacy native lifecycle tests explicitly stop a displayed active turn.
    /// This entry point is never linked into the WebView command surface.
    #[cfg(test)]
    pub async fn delete_session(&self, session_id: &str) -> Result<WorkspaceSnapshot, String> {
        self.delete_session_scoped(session_id, DeleteOrigin::Direct)
            .await
    }

    async fn delete_session_scoped(
        &self,
        session_id: &str,
        origin: DeleteOrigin,
    ) -> Result<WorkspaceSnapshot, String> {
        let id = parse_session_id(session_id)?;
        let DeleteClaim {
            runtime,
            review,
            removes_active,
        } = self
            .begin_checked_transition(|state| {
                origin.claim(state, id, self.review_window.load(Ordering::Acquire))
            })
            .await?;
        let result: Result<(), String> = async {
            // Reserve the writer and recheck every affected row before any
            // job is stopped. A rejected transaction leaves all shells alive.
            runtime
                .repository
                .delete_session_if_current(&review, None)
                .map_err(|_| "The chat changed. Refresh and review the deletion.".to_owned())?;
            let doomed: Vec<_> = review.sessions().map(|row| row.id).collect();
            let _ = opencode_core::background_shells::global()
                .shutdown_sessions(&doomed, std::time::Duration::from_secs(3))
                .await;
            for removed in doomed {
                self.sink.refresh_session(removed);
                runtime
                    .snapshot_history
                    .clear_session(&runtime.snapshot_manager, removed);
            }
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if removes_active {
                let mut remaining: Vec<SessionRecord> = runtime
                    .repository
                    .list_sessions_for_workspace(&runtime.workspace_key, None)
                    .map_err(|error| format!("failed to list sessions: {error}"))?
                    .into_iter()
                    .filter(|session| session.parent_id.is_none())
                    .collect();
                remaining.sort_by(|left, right| {
                    right
                        .updated_at
                        .cmp(&left.updated_at)
                        .then_with(|| right.created_at.cmp(&left.created_at))
                        .then_with(|| left.id.cmp(&right.id))
                });
                match remaining.into_iter().next() {
                    Some(next) => {
                        // T65: fall back to the next session's persisted agent.
                        let agent = persisted_agent(&runtime, &next);
                        let runner = build_runner(&runtime, &next, &agent, next.mode);
                        state.mode = next.mode;
                        state.session = Some(next);
                        state.runner = Some(Arc::new(runner));
                        state.agent = agent;
                    }
                    None => {
                        // Clean new-thread state; the next prompt creates a
                        // fresh session with the current mode/model.
                        state.draft_effort = None;
                        state.session = None;
                        state.runner = None;
                        (state.mode, state.agent) =
                            super::initial_chat_profile(&runtime, state.mode);
                    }
                }
            }
            state.sync_running_summary();
            Ok(())
        }
        .await;
        self.end_transition().await;
        result?;
        self.snapshot().await
    }
}
