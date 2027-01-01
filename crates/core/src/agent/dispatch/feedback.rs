//! Feedback is local to a single executing tool future. Never replace
//! the policy object in ToolContext: its identity is itself part of
//! authorization, including for nested Explore workers.
use crate::agent::MessageStore;
use crate::permission::{
    engine::PermissionFeedback, PermissionAction, PermissionDecision, PermissionError,
    PermissionRequest, PermissionRequester,
};
use crate::tool::{ToolContext, ToolError};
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
    static TURN_WAIT:Cell<Option<(PermissionRequest,TurnWait)>>;
}

pub(super) struct Note {
    session: Uuid,
    owner: Uuid,
    call: String,
    action: Option<PermissionAction>,
    delegating: bool,
    cancel: CancellationToken,
    policy: Arc<dyn PermissionRequester>,
    store: Arc<dyn MessageStore>,
    message: OnceLock<PermissionFeedback>,
    collecting: Mutex<()>,
}

impl Note {
    pub(super) fn new(ctx: &ToolContext, name: &str, store: Arc<dyn MessageStore>) -> Arc<Self> {
        Arc::new(Self {
            session: ctx.session_id,
            owner: ctx.message_id,
            call: ctx.call_id.clone(),
            delegating: name == crate::agent::SUBAGENT_TOOL_NAME,
            action: match name {
                "read" => Some(PermissionAction::Read),
                "glob" => Some(PermissionAction::Glob),
                "grep" => Some(PermissionAction::Grep),
                _ => None,
            },
            cancel: ctx.cancel.clone(),
            policy: Arc::clone(&ctx.permission_requester),
            store,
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

    fn check_turn(&self) -> Result<(), PermissionError> {
        self.store
            .check_submitted_turn()
            .map_err(|_| PermissionError::Cancelled)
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

/// Capture before spawning a worker. Background tasks do not inherit
/// task locals. Keep just the turn store, never a policy, wait or tool note.
pub(in crate::agent) fn child_store(
    ctx: &ToolContext,
    idle: &Arc<dyn MessageStore>,
) -> Result<Arc<dyn MessageStore>, ToolError> {
    let Ok(note) = ACTIVE.try_with(Arc::clone) else {
        // Embedders can also invoke the tool directly outside dispatch.
        return Ok(Arc::clone(idle));
    };
    if !note.delegating
        || !note.owns(ctx)
        || note.cancel.is_cancelled()
        || ctx.cancel.is_cancelled()
    {
        return Err(ToolError::Cancelled);
    }
    note.check_turn().map_err(|_| ToolError::Cancelled)?;
    Ok(Arc::clone(&note.store))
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

    /// May read storage. The caller must release the permission queue first.
    pub(crate) fn current_turn(&self) -> bool {
        self.live().is_some_and(|note| note.check_turn().is_ok())
    }

    pub(crate) fn sibling(&self, other: &Self) -> bool {
        let (Some(a), Some(b)) = (self.live(), other.live()) else {
            return false;
        };
        a.session == b.session
            && a.owner == b.owner
            && a.call != b.call
            && a.action.is_some()
            && b.action.is_some()
            && Arc::ptr_eq(&a.policy, &b.policy)
            && Arc::ptr_eq(&a.store, &b.store)
    }

    pub(crate) fn is_live(&self) -> bool {
        self.live().is_some()
    }

    pub(crate) fn current(&self, snapshot: &Self) -> bool {
        self.0.ptr_eq(&snapshot.0) && self.is_live()
    }
}

/// A pending engine reply belongs to the exact request being forwarded.
/// The queue must neither keep its tool alive nor adopt another request
/// from the same policy. Batch read reviews remain a separate capability.
pub(crate) struct TurnWait(Weak<Note>);

impl TurnWait {
    pub(crate) fn capture(request: &PermissionRequest) -> Option<Self> {
        TURN_WAIT
            .try_with(|slot| {
                let (expected, wait) = slot.take()?;
                if expected != *request {
                    slot.set(Some((expected, wait)));
                    return None;
                }
                Some(wait)
            })
            .ok()
            .flatten()
    }

    /// The store may consult SQLite. Never call this with engine locks held.
    pub(crate) fn current(&self) -> bool {
        self.0.upgrade().is_some_and(|note| {
            !note.cancel.is_cancelled() && note.check_turn().is_ok() && !note.cancel.is_cancelled()
        })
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
        return TURN_WAIT
            .scope(Cell::new(None), policy.request(request))
            .await;
    };
    // A decision can arrive long after a rewind in a different client.
    // Check both paths without replacing the actual authorization policy.
    note.check_turn()?;
    let wait = Cell::new(Some((request.clone(), TurnWait(Arc::downgrade(&note)))));
    let claim = note.collecting.try_lock();
    if claim.is_err() || note.message.get().is_some() {
        let decision = TURN_WAIT.scope(wait, policy.request(request)).await?;
        note.check_turn()?;
        return Ok(decision);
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
    let (decision, message) = TURN_WAIT
        .scope(wait, async move {
            if review {
                REVIEW
                    .scope(
                        Cell::new(Some(request.clone())),
                        policy.request_for_tool(request),
                    )
                    .await
            } else {
                policy.request_for_tool(request).await
            }
        })
        .await?;
    note.check_turn()?;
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
            let store = Arc::new(crate::agent::InMemoryMessageStore::new());
            let a = Note::new(&first, "read", store.clone());
            let b = Note::new(&second, "read", store);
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

    #[tokio::test]
    async fn denying_step_reads_only_takes_live_waits_on_the_same_step_and_authority() {
        for case in [
            "together",
            "policy",
            "session",
            "message",
            "store",
            "call",
            "detached",
            "one-time",
            "withdrawn",
            "cancelled",
            "stale",
            "later",
        ] {
            let events = EventBus::new(16);
            let mut rx = events.subscribe();
            let engine = Arc::new(
                PermissionEngine::new(events.clone(), vec![], PermissionMode::Interactive).unwrap(),
            );
            let a = test_context(engine.clone(), events);
            let mut b = a.clone();
            b.call_id = "second".into();
            b.cancel = CancellationToken::new();
            let store = Arc::new(TestTurn::default());
            store.1.set(Arc::downgrade(&engine)).unwrap();
            let mut other = store.clone();
            match case {
                "policy" => {
                    b.permission_requester = Arc::new(AgentPermissionRequester::new(
                        engine.clone(),
                        AgentPermissionPolicy::new(PermissionScope::Project, []).unwrap(),
                    ))
                }
                "session" => b.session_id = Uuid::new_v4(),
                "message" => b.message_id = Uuid::new_v4(),
                "store" => other = Arc::new(TestTurn::default()),
                "call" => b.call_id = a.call_id.clone(),
                _ => {}
            }
            let first = Note::new(&a, "glob", store.clone());
            let second = Note::new(&b, "read", other);
            if case == "detached" {
                b.call_id.push('!');
            }
            let path = if case == "one-time" {
                "history://calls/example"
            } else {
                "different"
            };
            let mut one = Box::pin(first.scope(a.check_permission(PermissionAction::Glob, "*.rs")));
            let mut two = Box::pin(second.scope(b.check_permission(PermissionAction::Read, path)));
            assert!(futures::poll!(one.as_mut()).is_pending());
            if case != "later" {
                assert!(futures::poll!(two.as_mut()).is_pending());
            }
            let AgentEvent::PermissionRequested { request } = rx.try_recv().unwrap() else {
                panic!("first")
            };
            match case {
                "cancelled" => b.cancel.cancel(),
                "withdrawn" => store.0.store(true, std::sync::atomic::Ordering::SeqCst),
                "stale" => a.cancel.cancel(),
                _ => {}
            }
            assert!(!engine.decline_step_reads(request.id, Uuid::new_v4()));
            if matches!(case, "withdrawn" | "stale") {
                assert!(!engine.decline_step_reads(request.id, a.session_id));
                assert!(engine.is_prompt_pending(request.id));
                assert!(rx.try_recv().is_err());
                continue;
            }
            assert!(
                engine.decline_step_reads(request.id, a.session_id),
                "{case}"
            );
            assert!(!engine.decline_step_reads(request.id, a.session_id));
            assert!(matches!(one.await, Err(ToolError::PermissionDenied { .. })));
            assert_eq!(
                rx.try_recv().unwrap(),
                AgentEvent::PermissionResolved {
                    request_id: request.id,
                    decision: PermissionDecision::Deny
                }
            );
            if case != "together" {
                if case == "later" {
                    assert!(futures::poll!(two.as_mut()).is_pending());
                }
                let AgentEvent::PermissionRequested { request: next } = rx.try_recv().unwrap()
                else {
                    panic!("second {case}")
                };
                assert_eq!(next.target, path, "{case}");
                assert!(engine.respond(next.id, PermissionDecision::Deny).await);
                assert_eq!(
                    rx.try_recv().unwrap(),
                    AgentEvent::PermissionResolved {
                        request_id: next.id,
                        decision: PermissionDecision::Deny
                    }
                );
            }
            assert!(matches!(two.await, Err(ToolError::PermissionDenied { .. })));
            assert!(rx.try_recv().is_err());
            assert!(engine.rules().is_empty());
        }
    }

    #[derive(Default)]
    struct TestTurn(
        std::sync::atomic::AtomicBool,
        OnceLock<Weak<PermissionEngine>>,
    );
    impl MessageStore for TestTurn {
        fn load_messages(&self, _: Uuid) -> Result<Vec<crate::Message>, crate::agent::AgentError> {
            Ok(Vec::new())
        }
        fn save_message(&self, _: &crate::Message) -> Result<(), crate::agent::AgentError> {
            Ok(())
        }
        fn check_submitted_turn(&self) -> Result<(), crate::agent::AgentError> {
            if let Some(engine) = self.1.get().and_then(Weak::upgrade) {
                engine.assert_turn_check_unlocked();
            }
            if self.0.load(std::sync::atomic::Ordering::SeqCst) {
                Err(crate::agent::AgentError::Storage("withdrawn".into()))
            } else {
                Ok(())
            }
        }
    }

    fn test_context(policy: Arc<dyn PermissionRequester>, events: EventBus) -> ToolContext {
        ToolContext {
            session_id: Uuid::new_v4(),
            message_id: Uuid::new_v4(),
            call_id: "turn-check".into(),
            workspace_root: Default::default(),
            working_dir: Default::default(),
            agent_mode: AgentMode::Build,
            cancel: CancellationToken::new(),
            file_tracker: Arc::new(NoopFileTracker),
            snapshots: Arc::new(NoopSnapshotManager),
            lsp_client: None,
            permission_requester: policy,
            events,
        }
    }

    #[tokio::test]
    async fn child_launch_captures_only_the_matching_live_store_without_the_tool_note() {
        let events = EventBus::new(8);
        let policy = Arc::new(
            PermissionEngine::new(events.clone(), [], PermissionMode::Interactive).unwrap(),
        );
        let ctx = test_context(policy, events);
        let idle: Arc<dyn MessageStore> = Arc::new(TestTurn::default());
        let turn = Arc::new(TestTurn::default());
        let note = Note::new(&ctx, "subagent", turn.clone());
        let weak = Arc::downgrade(&note);
        assert!(Arc::ptr_eq(&child_store(&ctx, &idle).unwrap(), &idle));
        let launched = note
            .scope(async {
                for changed in ["session", "assistant", "call", "policy"] {
                    let mut other = ctx.clone();
                    match changed {
                        "session" => other.session_id = Uuid::new_v4(),
                        "assistant" => other.message_id = Uuid::new_v4(),
                        "call" => other.call_id.push('!'),
                        _ => {
                            other.permission_requester =
                                Arc::new(crate::agent::AllowAllPermissionRequester)
                        }
                    }
                    assert!(matches!(
                        child_store(&other, &idle),
                        Err(ToolError::Cancelled)
                    ));
                }
                child_store(&ctx, &idle).unwrap()
            })
            .await;
        let unrelated = Note::new(&ctx, "read", turn.clone());
        assert!(unrelated
            .scope(async { child_store(&ctx, &idle) })
            .await
            .is_err());
        turn.0.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(note
            .scope(async { child_store(&ctx, &idle) })
            .await
            .is_err());
        drop(note);
        assert!(weak.upgrade().is_none());
        assert!(launched.check_submitted_turn().is_err());
        idle.check_submitted_turn().unwrap();
    }

    #[tokio::test]
    async fn delayed_decisions_recheck_the_correct_turn_even_on_the_fallback_path() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        #[derive(Default)]
        struct Held {
            ordinary: AtomicUsize,
            tool: AtomicUsize,
            go: tokio::sync::Notify,
        }
        #[async_trait::async_trait]
        impl PermissionRequester for Held {
            async fn request(
                &self,
                _: PermissionRequest,
            ) -> Result<PermissionDecision, PermissionError> {
                self.ordinary.fetch_add(1, Ordering::SeqCst);
                self.go.notified().await;
                Ok(PermissionDecision::Allow)
            }
            async fn request_for_tool(
                &self,
                _: PermissionRequest,
            ) -> Result<(PermissionDecision, Option<PermissionFeedback>), PermissionError>
            {
                self.tool.fetch_add(1, Ordering::SeqCst);
                self.go.notified().await;
                Ok((PermissionDecision::Allow, None))
            }
        }
        for path in ["tool", "fallback", "unrelated"] {
            let policy = Arc::new(Held::default());
            let mut context = test_context(policy.clone(), EventBus::new(8));
            let store = Arc::new(TestTurn::default());
            let note = Note::new(&context, "read", store.clone());
            let _guard = if path == "fallback" {
                Some(note.collecting.lock().await)
            } else {
                None
            };
            if path == "unrelated" {
                context.call_id.push('-');
            }
            let mut check =
                Box::pin(note.scope(context.check_permission(PermissionAction::Read, "sample")));
            assert!(futures::poll!(check.as_mut()).is_pending());
            assert_eq!(
                policy.tool.load(Ordering::SeqCst),
                usize::from(path == "tool")
            );
            assert_eq!(
                policy.ordinary.load(Ordering::SeqCst),
                usize::from(path != "tool")
            );
            store.0.store(true, Ordering::SeqCst);
            policy.go.notify_one();
            if path == "unrelated" {
                check.await.unwrap();
            } else {
                assert!(matches!(check.await, Err(ToolError::Cancelled)));
            }
        }
    }

    #[tokio::test]
    async fn stale_approval_retires_one_wait_without_granting_or_dismissing_its_sibling() {
        use crate::{PermissionEffect, PermissionRule};
        use std::sync::atomic::{AtomicUsize, Ordering};
        for path in [
            "review",
            "forced",
            "fallback",
            "automatic",
            "once",
            "cancelled",
            "one-time",
            "paid",
        ] {
            let events = EventBus::new(16);
            let mut rx = events.subscribe();
            let saved = Arc::new(AtomicUsize::new(0));
            let observed = saved.clone();
            let engine = Arc::new(
                PermissionEngine::new(events.clone(), [], PermissionMode::Interactive)
                    .unwrap()
                    .with_approval_hook(Arc::new(move |_, _| {
                        observed.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })),
            );
            let policy: Arc<dyn PermissionRequester> = if path == "forced" {
                let ask = PermissionRule {
                    action: PermissionAction::Read,
                    pattern: "**".into(),
                    effect: PermissionEffect::Ask,
                    scope: PermissionScope::Project,
                };
                Arc::new(AgentPermissionRequester::new(
                    engine.clone(),
                    AgentPermissionPolicy::new(PermissionScope::Project, [ask]).unwrap(),
                ))
            } else {
                engine.clone()
            };
            let first = test_context(policy, events);
            let mut second = first.clone();
            second.call_id = "sibling".into();
            second.cancel = CancellationToken::new();
            let store = Arc::new(TestTurn::default());
            store.1.set(Arc::downgrade(&engine)).unwrap();
            let a = Note::new(&first, "read", store.clone());
            let b = Note::new(&second, "read", Arc::new(TestTurn::default()));
            let _fallback = if path == "fallback" {
                Some(a.collecting.lock().await)
            } else {
                None
            };
            let (action, target) = match path {
                "one-time" => (PermissionAction::Read, "history://calls/example"),
                "paid" => (PermissionAction::Subagent, "classify:openai/gpt-6-luna"),
                _ => (PermissionAction::Read, "sample.txt"),
            };
            let mut one = Box::pin(a.scope(first.check_permission(action, target)));
            let mut two = Box::pin(b.scope(second.check_permission(action, target)));
            assert!(futures::poll!(one.as_mut()).is_pending());
            assert!(futures::poll!(two.as_mut()).is_pending());
            let AgentEvent::PermissionRequested { request } = rx.try_recv().unwrap() else {
                panic!("first wait")
            };
            assert!(rx.try_recv().is_err());
            if path == "cancelled" {
                first.cancel.cancel();
            } else {
                store.0.store(true, Ordering::SeqCst);
            }
            if path == "one-time" {
                assert!(
                    !engine
                        .respond(request.id, PermissionDecision::AllowAlways)
                        .await
                );
                assert!(engine.is_prompt_pending(request.id));
            }
            if matches!(path, "one-time" | "paid") {
                assert!(
                    !engine
                        .respond_checked(request.id, PermissionDecision::Allow, true)
                        .await
                );
                assert!(engine.is_prompt_pending(request.id));
            }
            let decision = if matches!(path, "automatic" | "one-time" | "once") {
                PermissionDecision::Allow
            } else {
                PermissionDecision::AllowAlways
            };
            assert!(
                !engine
                    .respond_checked(request.id, decision, path == "automatic")
                    .await,
                "{path}"
            );
            assert!(!engine.respond(request.id, PermissionDecision::Allow).await);
            assert!(matches!(one.await, Err(ToolError::Cancelled)));
            assert_eq!(
                rx.try_recv().unwrap(),
                AgentEvent::PermissionResolved {
                    request_id: request.id,
                    decision: PermissionDecision::Deny
                }
            );
            assert_eq!(engine.evaluate(action, target), PermissionEffect::Ask);
            assert_eq!(saved.load(Ordering::SeqCst), 0);
            let AgentEvent::PermissionRequested { request: next } = rx.try_recv().unwrap() else {
                panic!("second wait")
            };
            assert_ne!(request.id, next.id);
            assert!(rx.try_recv().is_err());
            assert!(futures::poll!(two.as_mut()).is_pending());
            assert!(engine.respond(next.id, PermissionDecision::Allow).await);
            two.await.unwrap();
            assert_eq!(
                rx.try_recv().unwrap(),
                AgentEvent::PermissionResolved {
                    request_id: next.id,
                    decision: PermissionDecision::Allow
                }
            );
            assert!(rx.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn only_one_exact_forwarded_request_can_capture_a_wait_and_the_owner_is_weak() {
        let events = EventBus::new(12);
        let mut rx = events.subscribe();
        let engine = Arc::new(
            PermissionEngine::new(events.clone(), [], PermissionMode::Interactive).unwrap(),
        );
        let ctx = test_context(engine.clone(), events);
        let note = Note::new(&ctx, "read", Arc::new(TestTurn::default()));
        let request = PermissionRequest {
            id: Uuid::new_v4(),
            session_id: ctx.session_id,
            action: PermissionAction::Read,
            target: "review".into(),
            description: Some("original".into()),
        };
        let wait = Cell::new(Some((request.clone(), TurnWait(Arc::downgrade(&note)))));
        let mut pending = Box::pin(TURN_WAIT.scope(wait, async {
            for field in ["id", "session", "action", "target", "description"] {
                let mut other = request.clone();
                match field {
                    "id" => other.id = Uuid::new_v4(),
                    "session" => other.session_id = Uuid::new_v4(),
                    "action" => other.action = PermissionAction::Edit,
                    "target" => other.target.push('!'),
                    _ => other.description = None,
                }
                assert!(TurnWait::capture(&other).is_none());
            }
            let answer = engine.request(request.clone()).await;
            assert!(TurnWait::capture(&request).is_none());
            answer
        }));
        assert!(futures::poll!(pending.as_mut()).is_pending());
        assert!(matches!(
            rx.try_recv(),
            Ok(AgentEvent::PermissionRequested { .. })
        ));
        drop(note);
        assert!(
            !engine
                .respond(request.id, PermissionDecision::AllowAlways)
                .await
        );
        assert!(matches!(pending.await, Err(PermissionError::Cancelled)));
        assert_eq!(
            rx.try_recv().unwrap(),
            AgentEvent::PermissionResolved {
                request_id: request.id,
                decision: PermissionDecision::Deny
            }
        );
        let mut next = Box::pin(engine.request(request.clone()));
        assert!(futures::poll!(next.as_mut()).is_pending());
        assert!(
            engine
                .respond(request.id, PermissionDecision::AllowAlways)
                .await
        );
        assert_eq!(next.await.unwrap(), PermissionDecision::AllowAlways);
        assert_eq!(
            engine.evaluate(request.action, &request.target),
            crate::PermissionEffect::Allow
        );
    }

    #[tokio::test]
    async fn abandoned_tool_wait_cannot_revoke_a_reused_request_id_or_its_rule() {
        let events = EventBus::new(12);
        let engine = Arc::new(
            PermissionEngine::new(events.clone(), [], PermissionMode::Interactive).unwrap(),
        );
        let ctx = test_context(engine.clone(), events);
        let original = Arc::new(TestTurn::default());
        let note = Note::new(&ctx, "read", original.clone());
        let request = PermissionRequest {
            id: Uuid::new_v4(),
            session_id: ctx.session_id,
            action: PermissionAction::Read,
            target: "draft[1]".into(),
            description: None,
        };
        let mut pending = Box::pin(note.scope(permission_reply(&ctx, request.clone())));
        assert!(futures::poll!(pending.as_mut()).is_pending());
        drop(pending);
        original.0.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(
            !engine
                .respond(request.id, PermissionDecision::AllowAlways)
                .await
        );
        let fresh = Note::new(&ctx, "read", Arc::new(TestTurn::default()));
        let mut next = Box::pin(fresh.scope(permission_reply(&ctx, request.clone())));
        assert!(futures::poll!(next.as_mut()).is_pending());
        assert!(
            engine
                .respond(request.id, PermissionDecision::AllowAlways)
                .await
        );
        assert_eq!(next.await.unwrap(), PermissionDecision::AllowAlways);
        assert_eq!(
            engine.evaluate(request.action, &request.target),
            crate::PermissionEffect::Allow
        );
        assert_eq!(
            engine.evaluate(request.action, "draft1"),
            crate::PermissionEffect::Ask
        );
    }
}
