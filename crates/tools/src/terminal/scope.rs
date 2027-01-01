//! A host can bind terminal navigation to a live project allocation. A
//! project that permits parking must also supply a separate physical identity.
//! The manager has no access to the host object or to its file-reading API.

use super::TerminalManager;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

pub(super) struct Scope {
    owner: Weak<dyn Send + Sync>,
    directory: PathBuf,
    visit: Weak<()>,
    original: Option<String>,
}

fn identity<T: Send + Sync + 'static>(owner: &Arc<T>) -> Weak<dyn Send + Sync> {
    Arc::<T>::downgrade(owner)
}

impl TerminalManager {
    /// Bind the host's verified launch directory once. Keep only a weak
    /// identity so a terminal cannot prolong or replace a project's lifetime.
    pub fn bind_scope<T: Send + Sync + 'static>(&self, id: &str, owner: &Arc<T>, directory: &Path) {
        self.install_scope(id, owner, directory, Weak::new(), None);
    }

    /// A short-lived display visit is distinct from a runtime refresh in
    /// one project. The original stamp stays entirely inside the host.
    pub fn bind_workspace_scope<T: Send + Sync + 'static>(
        &self,
        id: &str,
        owner: &Arc<T>,
        directory: &Path,
        visit: &Arc<()>,
        original: Option<String>,
    ) {
        self.install_scope(
            id,
            owner,
            directory,
            Arc::downgrade(visit),
            original.filter(|s| !s.is_empty()),
        );
    }

    fn install_scope<T: Send + Sync + 'static>(
        &self,
        id: &str,
        owner: &Arc<T>,
        directory: &Path,
        visit: Weak<()>,
        original: Option<String>,
    ) {
        let mut state = self.shared.lock_state();
        if let Some(session) = state
            .sessions
            .iter_mut()
            .find(|s| s.info.id == id && s.scope.is_none())
        {
            session.scope = Some(Scope {
                owner: identity(owner),
                directory: directory.to_owned(),
                visit,
                original,
            });
        }
    }

    /// This also applies to the attachment step. The existing reader and
    /// writer checks still disallow I/O until the deferred reader is live.
    pub fn in_visit(&self, id: &str, visit: &Arc<()>) -> bool {
        self.shared
            .lock_state()
            .sessions
            .iter()
            .find(|s| s.info.id == id)
            .and_then(|s| s.scope.as_ref())
            .is_some_and(|scope| scope.visit.ptr_eq(&Arc::downgrade(visit)))
    }

    /// Only an attached session with an immutable launch stamp can be
    /// resumed. Recompute the stamp outside the PTY lock. Match the same
    /// unique live session again after verification, before granting input.
    pub fn resume_workspace_scope<T: Send + Sync + 'static>(
        &self,
        id: &str,
        owner: &Arc<T>,
        visit: &Arc<()>,
        verify: impl FnOnce(&Path) -> Option<String>,
    ) -> bool {
        let directory = self
            .shared
            .lock_state()
            .sessions
            .iter()
            .find(|s| s.info.id == id && s.pending.is_none())
            .and_then(|s| s.scope.as_ref())
            .filter(|scope| scope.original.is_some())
            .map(|scope| scope.directory.clone());
        let Some(proof) = directory.as_deref().and_then(verify) else {
            return false;
        };
        let mut state = self.shared.lock_state();
        let Some(scope) = state
            .sessions
            .iter_mut()
            .find(|s| s.info.id == id && s.pending.is_none())
            .and_then(|s| s.scope.as_mut())
            .filter(|scope| scope.original.as_ref() == Some(&proof))
        else {
            return false;
        };
        scope.owner = identity(owner);
        scope.visit = Arc::downgrade(visit);
        true
    }

    /// A deferred terminal is inaccessible until its caller has attached.
    /// The returned directory is a location hint. A host must still validate
    /// its workspace and confine and authorize individual file accesses.
    pub fn scope_directory<T: Send + Sync + 'static>(
        &self,
        id: &str,
        owner: &Arc<T>,
    ) -> Option<PathBuf> {
        let state = self.shared.lock_state();
        state
            .sessions
            .iter()
            .find(|s| s.info.id == id && s.pending.is_none())
            .and_then(|s| s.scope.as_ref())
            .filter(|scope| scope.owner.ptr_eq(&identity(owner)))
            .map(|scope| scope.directory.clone())
    }
}
