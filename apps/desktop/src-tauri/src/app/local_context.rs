//! Main-window attachment picker. Only a native dialog supplies a path.
//! The immutable, bounded result goes back to the same composer for review.
use super::{AppRuntime, Inner, Runtime};
use crate::attachments::context::unsupported;
use opencode_integrations::config::{load_references, ConfigScope, ReferenceList};
use opencode_tui::{
    local_context::LocalContext,
    reference::{ReferenceRoot, ReferenceSelection},
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Weak,
};
use tauri_plugin_dialog::FilePath;
use uuid::Uuid;

mod management;
pub(super) use management::Management;
pub(crate) use management::ManagementView;

const STALE: &str = "The active chat changed. Pick the attachment again.";
const UNAVAILABLE: &str = "This reference is unavailable. Check its configuration and permissions.";
const CHOOSE: &str = "Choose a readable file or folder inside the reference.";
const BUSY: &str = "Another attachment picker is already open.";

#[derive(serde::Serialize)]
pub(crate) struct PickedContext {
    media_type: &'static str,
    name: String,
    data: String,
    size: usize,
}

impl From<LocalContext> for PickedContext {
    fn from(selection: LocalContext) -> Self {
        Self {
            name: selection.name().to_owned(),
            media_type: selection.media_type(),
            data: selection.text().to_owned(),
            size: selection.text().len(),
        }
    }
}

/// Only the picker and its reply callback hold strong references. Even
/// cancelling the caller leaves the slot occupied while the dialog is open.
pub(super) struct Owner {
    display: Weak<Runtime>,
    session: Option<(Uuid, i64)>,
    document: u64,
    valid: AtomicBool,
}

impl Owner {
    pub(super) fn document(&self) -> u64 {
        self.document
    }

    pub(super) fn invalidate(&self) {
        self.valid.store(false, Ordering::Release);
    }

    pub(super) fn owns(&self, state: &Inner) -> bool {
        !state.retired
            && !state.transitioning
            && !state.display_switching
            && self.valid.load(Ordering::Acquire)
            && state.runtime.as_ref().is_some_and(|runtime| {
                self.display.ptr_eq(&Arc::downgrade(runtime))
                    && state.session.as_ref().is_none_or(|session| {
                        session.workspace_path == runtime.workspace_key
                            && session.parent_id.is_none()
                    })
            })
            && state.session.as_ref().map(|s| (s.id, s.created_at)) == self.session
    }

    pub(super) fn check(&self, state: &Inner, app: &AppRuntime) -> Result<(), String> {
        if !self.owns(state) || self.document != app.review_window.load(Ordering::Acquire) {
            return Err(STALE.into());
        }
        if let Some((id, created)) = self.session {
            let runtime = state.runtime.as_ref().ok_or(STALE)?;
            let row = runtime
                .repository
                .get_session(id)
                .map_err(|_| STALE)?
                .ok_or(STALE)?;
            if row.created_at != created
                || row.workspace_path != runtime.workspace_key
                || row.parent_id.is_some()
            {
                return Err(STALE.into());
            }
        }
        Ok(())
    }
}

pub(crate) type PickReply = Box<dyn FnOnce(Option<FilePath>) + Send>;

impl AppRuntime {
    pub(super) async fn claim_picker(
        &self,
        workspace_path: &str,
        session_id: Option<Uuid>,
    ) -> Result<Arc<Owner>, String> {
        let mut state = self.inner.lock().await;
        let runtime = state.runtime.as_ref().ok_or(STALE)?;
        let session = state.session.as_ref().map(|s| (s.id, s.created_at));
        if workspace_path != runtime.workspace_key || session.map(|s| s.0) != session_id {
            return Err(STALE.into());
        }
        if state.context_picker.strong_count() > 0 {
            return Err(BUSY.into());
        }
        let owner = Arc::new(Owner {
            display: Arc::downgrade(runtime),
            session,
            document: self.review_window.load(Ordering::Acquire),
            valid: AtomicBool::new(true),
        });
        owner.check(&state, self)?;
        state.context_picker = Arc::downgrade(&owner);

        Ok(owner)
    }

    pub(crate) async fn list_local_references(
        &self,
        workspace_path: &str,
        session_id: Option<Uuid>,
    ) -> Result<ReferenceList, String> {
        let owner = self.claim_picker(workspace_path, session_id).await?;
        let paths = owner.display.upgrade().ok_or(STALE)?.loaded.paths.clone();
        let listing = tokio::task::spawn_blocking(move || {
            let catalog = load_references(&paths).map_err(|_| UNAVAILABLE)?;
            opencode_tui::reference::reference_listing(&paths, &catalog)
        })
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| UNAVAILABLE)?;
        owner.check(&*self.inner.lock().await, self)?;
        Ok(listing)
    }

    pub(crate) async fn pick_local_reference_with(
        &self,
        workspace_path: &str,
        session_id: Option<Uuid>,
        name: String,
        expected_scope: Option<ConfigScope>,
        selection: impl Into<ReferenceSelection>,
        choose: impl FnOnce(&std::path::Path, PickReply),
    ) -> Result<Option<PickedContext>, String> {
        if name.is_empty() || name.len() > 80 {
            return Err(UNAVAILABLE.into());
        }
        let owner = self.claim_picker(workspace_path, session_id).await?;
        let (paths, live) = {
            let runtime = owner.display.upgrade().ok_or(STALE)?;
            (
                runtime.loaded.paths.clone(),
                runtime.permission_requester.clone(),
            )
        };
        let root = tokio::task::spawn_blocking(move || {
            ReferenceRoot::prepare(paths, live, &name, expected_scope)
        })
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| UNAVAILABLE)?;
        owner.check(&*self.inner.lock().await, self)?;

        let (send, receive) = tokio::sync::oneshot::channel();
        let guard = owner.clone();
        choose(
            root.directory(),
            Box::new(move |picked| {
                let _ = send.send(picked);
                drop(guard);
            }),
        );
        let Some(selected) = receive.await.map_err(|_| CHOOSE)? else {
            return Ok(None);
        };
        owner.check(&*self.inner.lock().await, self)?;
        let FilePath::Path(path) = selected else {
            return Err(CHOOSE.into());
        };
        let selection = selection.into();
        let selection = tokio::task::spawn_blocking(move || root.read_chosen(&path, selection))
            .await
            .map_err(|_| CHOOSE)?
            .map_err(|error| selection.line_error(error).unwrap_or(CHOOSE))?;
        owner.check(&*self.inner.lock().await, self)?;
        Ok(Some(selection.into()))
    }

    pub(crate) async fn pick_local_context_with(
        &self,
        workspace_path: &str,
        session_id: Option<Uuid>,
        directory: bool,
        choose: impl FnOnce(PickReply),
    ) -> Result<Option<PickedContext>, String> {
        let owner = self.claim_picker(workspace_path, session_id).await?;
        let (send, receive) = tokio::sync::oneshot::channel();
        let guard = owner.clone();
        choose(Box::new(move |selected| {
            let _ = send.send(selected);
            drop(guard);
        }));
        let invalid = unsupported(directory);
        let Some(picked) = receive.await.map_err(|_| invalid)? else {
            return Ok(None);
        };
        owner.check(&*self.inner.lock().await, self)?;
        let FilePath::Path(path) = picked else {
            return Err(invalid.into());
        };
        if !path.is_absolute() {
            return Err(invalid.into());
        }
        let selection =
            tokio::task::spawn_blocking(move || LocalContext::read_for_user(&path, directory))
                .await
                .map_err(|_| invalid)?
                .map_err(|_| invalid)?;
        owner.check(&*self.inner.lock().await, self)?;
        Ok(Some(selection.into()))
    }
}
