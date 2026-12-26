//! Feedback is local to a single executing tool future. Never replace
//! the policy object in ToolContext: its identity is itself part of
//! authorization, including for nested Explore workers.
use crate::permission::{
    engine::PermissionFeedback, PermissionDecision, PermissionError, PermissionRequest,
    PermissionRequester,
};
use crate::tool::ToolContext;
use std::{
    future::Future,
    sync::{Arc, OnceLock},
};
use tokio::sync::Mutex;
use uuid::Uuid;

tokio::task_local! {
    static ACTIVE:Arc<Note>;
}

pub(super) struct Note {
    session: Uuid,
    owner: Uuid,
    call: String,
    policy: Arc<dyn PermissionRequester>,
    message: OnceLock<PermissionFeedback>,
    collecting: Mutex<()>,
}

impl Note {
    pub(super) fn new(ctx: &ToolContext) -> Arc<Self> {
        Arc::new(Self {
            session: ctx.session_id,
            owner: ctx.message_id,
            call: ctx.call_id.clone(),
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
    let (decision, message) = policy.request_for_tool(request).await?;
    if let (PermissionDecision::Deny, Some(message)) = (decision, message) {
        let _ = note.message.set(message);
    }
    Ok(decision)
}
