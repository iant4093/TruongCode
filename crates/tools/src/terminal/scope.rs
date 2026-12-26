//! A host can bind terminal navigation to one live project allocation.
//! The manager has no access to the host object or to its file-reading API.

use super::TerminalManager;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

pub(super) struct Scope {
    owner: Weak<dyn Send + Sync>,
    directory: PathBuf,
}

fn identity<T: Send + Sync + 'static>(owner: &Arc<T>) -> Weak<dyn Send + Sync> {
    Arc::<T>::downgrade(owner)
}

impl TerminalManager {
    /// Bind the host's verified launch directory once. Keep only a weak
    /// identity so a terminal cannot prolong or replace a project's lifetime.
    pub fn bind_scope<T: Send + Sync + 'static>(&self, id: &str, owner: &Arc<T>, directory: &Path) {
        let mut state = self.shared.lock_state();
        if let Some(session) = state
            .sessions
            .iter_mut()
            .find(|s| s.info.id == id && s.scope.is_none())
        {
            session.scope = Some(Scope {
                owner: identity(owner),
                directory: directory.to_owned(),
            });
        }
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
