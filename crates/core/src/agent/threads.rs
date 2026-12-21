//! Scoped continuation of named child sessions. Hosts may persist the
//! association. Both local names and session IDs require the same verified binding.
use crate::{ToolContext, ToolError};
use std::collections::HashSet;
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

/// Host storage for verified parent-local thread bindings.
pub trait ChildThreadResolver: Send + Sync {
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
    active: Arc<Mutex<HashSet<Uuid>>>,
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
            .contains(&child)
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
            .insert(child);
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
