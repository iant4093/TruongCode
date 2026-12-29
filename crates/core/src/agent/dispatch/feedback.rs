//! Feedback is local to a single executing tool future. Never replace
//! the policy object in ToolContext: its identity is itself part of
//! authorization, including for nested Explore workers.
use crate::permission::{
    engine::PermissionFeedback, PermissionAction, PermissionDecision, PermissionError,
    PermissionRequest, PermissionRequester,
};
use crate::tool::ToolContext;
use std::{
    cell::Cell,
    future::Future,
    sync::{Arc, OnceLock, Weak},
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

tokio::task_local! {
    static ACTIVE:Arc<Note>;
    static REVIEW:Cell<Option<PermissionRequest>>;
}

pub(super) struct Note {
    session: Uuid,
    owner: Uuid,
    call: String,
    action: Option<PermissionAction>,
    cancel: CancellationToken,
    policy: Arc<dyn PermissionRequester>,
    message: OnceLock<PermissionFeedback>,
    collecting: Mutex<()>,
}

impl Note {
    pub(super) fn new(ctx: &ToolContext, name: &str) -> Arc<Self> {
        Arc::new(Self {
            session: ctx.session_id,
            owner: ctx.message_id,
            call: ctx.call_id.clone(),
            action: match name {
                "read" => Some(PermissionAction::Read),
                "glob" => Some(PermissionAction::Glob),
                "grep" => Some(PermissionAction::Grep),
                _ => None,
            },
            cancel: ctx.cancel.clone(),
            policy: Arc::clone(&ctx.permission_requester),
            message: OnceLock::new(),
            collecting: Mutex::new(()),
        })
    }
    pub(super) async fn scope<T>(self: &Arc<Self>, tool: impl Future<Output = T>) -> T {
        ACTIVE.scope(Arc::clone(self), tool).await
    }
    fn owns(&self, ctx: &ToolContext) -> bool {
        self.session == ctx.session_id
            && self.owner == ctx.message_id
            && self.call == ctx.call_id
            && Arc::ptr_eq(&self.policy, &ctx.permission_requester)
    }

    pub(super) fn include(&self, output: String) -> String {
        match self.message.get() {
            Some(note) => format!(
                "The user denied permission and left this note:\n{}\n\n{output}",
                note.as_str()
            ),
            None => output,
        }
    }
}

/// The policy can own its engine, so never keep a strong reference to
/// the executing tool in the engine's own queue.
#[derive(Clone)]
pub(crate) struct ReadReview(Weak<Note>);

impl ReadReview {
    pub(crate) fn capture(request: &PermissionRequest) -> Option<Self> {
        // A forwarding policy may narrow or replace a request. Only the
        // original unmodified check can identify a duplicate.
        let original = REVIEW.try_with(Cell::take).ok()??;
        if original != *request {
            return None;
        }
        ACTIVE.try_with(|note| Self(Arc::downgrade(note))).ok()
    }

    fn live(&self) -> Option<Arc<Note>> {
        self.0
            .upgrade()
            .filter(|n| !n.cancel.is_cancelled() && n.message.get().is_none())
    }

    pub(crate) fn sibling(&self, other: &Self) -> bool {
        let (Some(a), Some(b)) = (self.live(), other.live()) else {
            return false;
        };
        a.session == b.session
            && a.owner == b.owner
            && a.call != b.call
            && a.action == b.action
            && Arc::ptr_eq(&a.policy, &b.policy)
    }

    pub(crate) fn is_live(&self) -> bool {
        self.live().is_some()
    }

    pub(crate) fn current(&self, snapshot: &Self) -> bool {
        self.0.ptr_eq(&snapshot.0) && self.is_live()
    }
}

/// Direct checks outside dispatch, detached tasks and a different tool
/// context are ordinary decisions. A call may submit only one note.
pub(crate) async fn permission_reply(
    ctx: &ToolContext,
    request: PermissionRequest,
) -> Result<PermissionDecision, PermissionError> {
    let policy = &ctx.permission_requester;
    let Some(note) = ACTIVE
        .try_with(Arc::clone)
        .ok()
        .filter(|n| n.owns(ctx) && request.session_id == n.session)
    else {
        return policy.request(request).await;
    };
    let Ok(_claim) = note.collecting.try_lock() else {
        return policy.request(request).await;
    };
    if note.message.get().is_some() {
        return policy.request(request).await;
    }
    let review = note.action == Some(request.action)
        && !note.owner.is_nil()
        && !note.session.is_nil()
        && !request.id.is_nil()
        && !note.call.is_empty()
        && note.call.trim() == note.call
        && !note.call.contains(char::is_control)
        && !request.target.trim().is_empty()
        && request.target.len() <= 4096
        && request.description.as_ref().is_none_or(|s| s.len() <= 4096);
    let (decision, message) = if review {
        REVIEW
            .scope(
                Cell::new(Some(request.clone())),
                policy.request_for_tool(request),
            )
            .await?
    } else {
        policy.request_for_tool(request).await?
    };
    if let (PermissionDecision::Deny, Some(message)) = (decision, message) {
        let _ = note.message.set(message);
    }
    Ok(decision)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent::{NoopFileTracker, NoopSnapshotManager},
        permission::engine::{
            AgentPermissionPolicy, AgentPermissionRequester, PermissionEngine, PermissionMode,
        },
        AgentEvent, AgentMode, EventBus, PermissionScope, ToolError,
    };

    #[tokio::test]
    async fn unrelated_invalid_and_cancelled_checks_keep_independent_queue_slots() {
        for case in [
            "session",
            "assistant",
            "policy",
            "scope",
            "call",
            "nil",
            "cancelled",
            "withdrawn",
            "one-time",
            "stale",
        ] {
            let events = EventBus::new(16);
            let mut rx = events.subscribe();
            let engine = Arc::new(
                PermissionEngine::new(events.clone(), [], PermissionMode::Interactive).unwrap(),
            );
            let first = ToolContext {
                session_id: Uuid::new_v4(),
                message_id: Uuid::new_v4(),
                call_id: "a".into(),
                workspace_root: Default::default(),
                working_dir: Default::default(),
                agent_mode: AgentMode::Build,
                cancel: CancellationToken::new(),
                file_tracker: Arc::new(NoopFileTracker),
                snapshots: Arc::new(NoopSnapshotManager),
                lsp_client: None,
                permission_requester: engine.clone(),
                events,
            };
            let mut second = first.clone();
            second.call_id = "b".into();
            second.cancel = CancellationToken::new();
            match case {
                "session" => second.session_id = Uuid::new_v4(),
                "assistant" => second.message_id = Uuid::new_v4(),
                // Equivalent rules on the same base engine still do not
                // make two distinct policy objects the same permission.
                "policy" => {
                    second.permission_requester = Arc::new(AgentPermissionRequester::new(
                        engine.clone(),
                        AgentPermissionPolicy::new(PermissionScope::Project, []).unwrap(),
                    ))
                }
                "call" => second.call_id = first.call_id.clone(),
                "nil" => second.message_id = Uuid::nil(),
                _ => {}
            }
            let target = if case == "one-time" {
                "history://calls/example"
            } else {
                "same"
            };
            let a = Note::new(&first, "read");
            let b = Note::new(&second, "read");
            if case == "scope" {
                second.call_id.push('!');
            }
            let mut one = Box::pin(a.scope(first.check_permission(PermissionAction::Read, target)));
            let mut two =
                Box::pin(b.scope(second.check_permission(PermissionAction::Read, target)));
            assert!(futures::poll!(one.as_mut()).is_pending());
            assert!(futures::poll!(two.as_mut()).is_pending());
            let AgentEvent::PermissionRequested { request } = rx.try_recv().unwrap() else {
                panic!("first")
            };
            if case == "cancelled" {
                second.cancel.cancel();
            }
            if case == "withdrawn" {
                drop(two);
                assert!(engine.decline_reviewed(request.id, first.session_id));
                assert!(matches!(one.await, Err(ToolError::PermissionDenied { .. })));
                assert!(matches!(
                    rx.try_recv(),
                    Ok(AgentEvent::PermissionResolved { .. })
                ));
                assert!(rx.try_recv().is_err());
                continue;
            }
            if case == "stale" {
                drop(one);
                assert!(!engine.decline_reviewed(request.id, first.session_id));
            } else {
                assert!(engine.decline_reviewed(request.id, first.session_id));
                assert!(matches!(one.await, Err(ToolError::PermissionDenied { .. })));
            }
            assert_eq!(
                rx.try_recv().unwrap(),
                AgentEvent::PermissionResolved {
                    request_id: request.id,
                    decision: PermissionDecision::Deny
                }
            );
            assert!(futures::poll!(two.as_mut()).is_pending(), "{case}");
            let AgentEvent::PermissionRequested { request } = rx.try_recv().unwrap() else {
                panic!("second")
            };
            assert!(engine.decline_reviewed(request.id, second.session_id));
            assert!(matches!(two.await, Err(ToolError::PermissionDenied { .. })));
        }
    }
}
