//! Scoped continuation of named child sessions. Hosts may persist the
//! association. Both local names and session IDs require the same verified binding.
use crate::{ToolContext, ToolError};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// A completed name and its explicit routing choice, without message content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildThreadSummary {
    /// The verified direct child. A name alone is not a stable identity.
    pub session_id: Uuid,
    pub label: String,
    pub agent: String,
    pub model: Option<String>,
}

/// Identity of the actual child invocation. A label with no explicit model
/// still belongs to one model, provider and mode. Endpoints can contain
/// private data, so this structure must never be logged or serialized.
#[derive(PartialEq, Eq)]
pub struct ChildRoute {
    pub provider: String,
    pub model_id: String,
    pub effort: Option<crate::ReasoningEffort>,
    pub mode: crate::AgentMode,
    pub endpoint: Option<(crate::ProviderKind, String)>,
}

/// The old worker's visible identity and a host-only revision. The host
/// must reject a changed source, destination or transcript before dispatch.
#[derive(PartialEq, Eq)]
pub struct ChildRouteReview {
    pub agent: String,
    pub model_id: String,
    pub mode: crate::AgentMode,
    pub revision: String,
}

/// An optional exact child ID must be checked inside the same transaction
/// as the resolved route and the binding to the caller.
pub struct ChildThreadRequest<'a> {
    pub label: &'a str,
    pub agent: &'a str,
    pub requested: Option<&'a str>,
    pub resume: bool,
    pub expected: Option<Uuid>,
    pub route: &'a ChildRoute,
    pub review: Option<&'a ChildRouteReview>,
}

/// Host storage for verified parent-local thread bindings.
pub trait ChildThreadResolver: Send + Sync {
    /// Return an exact review for a changed or previously unverified
    /// destination. Never acquire a lease while a decision is pending.
    fn review_route(
        &self,
        _ctx: &ToolContext,
        _request: &ChildThreadRequest<'_>,
    ) -> Result<Option<ChildRouteReview>, ToolError> {
        Ok(None)
    }
    /// Hosts that persist workers should bind even implicitly chosen models.
    /// The default preserves existing resolver implementations.
    fn claim_route(
        &self,
        ctx: &ToolContext,
        request: ChildThreadRequest<'_>,
    ) -> Result<ChildThreadClaim, ToolError> {
        if request.review.is_some() {
            return Err(ToolError::InvalidInput(
                "This host cannot reassign workers.".into(),
            ));
        }
        if let Some(session_id) = request.expected {
            return self.claim_session(
                ctx,
                &ChildThreadSummary {
                    session_id,
                    label: request.label.to_owned(),
                    agent: request.agent.to_owned(),
                    model: request.requested.map(str::to_owned),
                },
            );
        }
        self.claim(
            ctx,
            request.label,
            request.agent,
            request.requested,
            request.resume,
        )
    }
    /// Atomically reserve the requested name for a new or continued turn.
    fn claim(
        &self,
        ctx: &ToolContext,
        label: &str,
        agent: &str,
        model: Option<&str>,
        resume: bool,
    ) -> Result<ChildThreadClaim, ToolError>;
    /// Reserve exactly this completed binding after the permission check.
    /// A host must check the ID atomically with the usual scope and route
    /// checks so a recycled name can never redirect a follow-up.
    fn claim_session(
        &self,
        _ctx: &ToolContext,
        _child: &ChildThreadSummary,
    ) -> Result<ChildThreadClaim, ToolError> {
        Err(ToolError::InvalidInput(
            "This host cannot resume workers by session ID.".into(),
        ))
    }
    /// Return only completed labels in this parent.
    fn completed(&self, ctx: &ToolContext) -> Result<Vec<ChildThreadSummary>, ToolError>;
}

type Finish = Box<dyn FnOnce(Option<(Uuid, Uuid)>) -> Result<(), ToolError> + Send + Sync>;

/// Exclusive use of a named child. Dropping a claim without a clean final
/// answer invalidates the binding, even if the tool future was cancelled.
pub struct ChildThreadClaim {
    pub(super) existing: Option<Uuid>,
    finish: Option<Finish>,
}

impl ChildThreadClaim {
    /// The callback receives (child session, final assistant message) on
    /// success and None if the child may have left a partial transcript.
    pub fn new(
        existing: Option<Uuid>,
        finish: impl FnOnce(Option<(Uuid, Uuid)>) -> Result<(), ToolError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            existing,
            finish: Some(Box::new(finish)),
        }
    }

    pub(super) fn complete(mut self, child: Uuid, answer: Uuid) -> Result<(), ToolError> {
        match self.finish.take() {
            Some(finish) => finish(Some((child, answer))),
            None => Err(ToolError::Other("Child thread already released".into())),
        }
    }
}

impl Drop for ChildThreadClaim {
    fn drop(&mut self) {
        if let Some(finish) = self.finish.take() {
            let _ = finish(None);
        }
    }
}

type Resource = Box<dyn Send + Sync>;
type SessionResource = dyn Fn(Uuid) -> Resource + Send + Sync;

struct HostResources {
    child: Box<dyn Fn(Uuid, Uuid, bool) -> Resource + Send + Sync>,
    call: Box<SessionResource>,
    join: Box<SessionResource>,
}

#[derive(Clone, Default)]
pub(super) struct ActiveChildren {
    active: Arc<Mutex<HashMap<Uuid, Uuid>>>,
    resources: Arc<std::sync::OnceLock<HostResources>>,
}

impl ActiveChildren {
    pub(super) fn install<T: Send + Sync + 'static>(
        &self,
        child: impl Fn(Uuid, Uuid, bool) -> T + Send + Sync + 'static,
        call: impl Fn(Uuid) -> T + Send + Sync + 'static,
        join: impl Fn(Uuid) -> T + Send + Sync + 'static,
    ) -> bool {
        self.resources
            .set(HostResources {
                child: Box::new(move |p, c, parallel| Box::new(child(p, c, parallel))),
                call: Box::new(move |session| Box::new(call(session))),
                join: Box::new(move |session| Box::new(join(session))),
            })
            .is_ok()
    }

    /// Share host resources, never the parent's child membership or authority.
    pub(super) fn descendant(&self) -> Self {
        Self {
            resources: self.resources.clone(),
            ..Self::default()
        }
    }

    pub(super) fn executing(&self, session: Uuid) -> Option<Resource> {
        self.resources.get().map(|host| (host.call)(session))
    }

    pub(super) async fn joining<T>(
        &self,
        session: Uuid,
        work: impl std::future::Future<Output = T>,
    ) -> T {
        let Some(host) = self.resources.get() else {
            return work.await;
        };
        // Immediate results (including no pending jobs) never change the hold.
        tokio::pin!(work);
        tokio::select! {
            biased;
            ready=&mut work => return ready,
            _=std::future::ready(())=>{}
        }
        let _resource = (host.join)(session);
        work.await
    }

    pub(super) fn contains(&self, child: Uuid) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&child)
    }

    pub(super) fn contains_edge(&self, parent: Uuid, child: Uuid) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&child)
            == Some(&parent)
    }

    pub(super) fn enter(&self, parent: Uuid, child: Uuid, parallel: bool) -> ActiveChild {
        // Neither the host acquisition nor release runs under the activity lock.
        let resource = self
            .resources
            .get()
            .map(|host| (host.child)(parent, child, parallel));
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(child, parent);
        ActiveChild {
            children: self.clone(),
            child,
            _resource: resource,
        }
    }
}

pub(super) struct ActiveChild {
    children: ActiveChildren,
    child: Uuid,
    _resource: Option<Box<dyn Send + Sync>>,
}

impl Drop for ActiveChild {
    fn drop(&mut self) {
        self.children
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.child);
        // _resource drops once the child is gone, including failure and abort.
    }
}

#[cfg(test)]
mod active_tests {
    use super::*;

    #[test]
    fn activity_tracks_the_launch_parent_only_while_that_child_is_alive() {
        let active = ActiveChildren::default();
        let root = Uuid::new_v4();
        let general = Uuid::new_v4();
        let helper = Uuid::new_v4();
        let job = active.enter(root, general, true);
        {
            let _nested = active.enter(general, helper, false);
            assert!(active.contains(helper));
            assert!(active.contains_edge(root, general));
            assert!(active.contains_edge(general, helper));
            assert!(!active.contains_edge(root, helper));
            assert!(!active.contains_edge(helper, general));
            assert!(!active.descendant().contains_edge(general, helper));
        }
        assert!(!active.contains(helper));
        assert!(!active.contains_edge(general, helper));
        assert!(active.contains_edge(root, general));
        drop(job);
        assert!(!active.contains_edge(root, general));
    }
}
