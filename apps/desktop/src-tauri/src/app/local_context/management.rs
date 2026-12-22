//! A management ticket authorizes exactly the configuration the user saw.
//! It does not grant the WebView access to a filesystem path.
use super::{AppRuntime, FilePath, Inner, Owner, PickReply, ReferenceList, STALE, UNAVAILABLE};
use crate::settings::references::{Prepared, CHANGED, FAILED, FOLDER, NAME};
use opencode_tui::reference::{ReferenceDocument, ReferenceFolder, ReferenceVersion};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(in crate::app) struct Management {
    ticket: Uuid,
    owner: Arc<Owner>,
    expires: Instant,
    version: ReferenceVersion,
    removable: Vec<String>,
}

#[derive(serde::Serialize)]
pub(crate) struct ManagementView {
    ticket: Uuid,
    #[serde(flatten)]
    listing: ReferenceList,
    removable: Vec<String>,
}

impl Management {
    pub(in crate::app) fn owns(&self, state: &Inner) -> bool {
        self.expires > Instant::now() && self.owner.owns(state)
    }

    fn check(state: &Inner, app: &AppRuntime, ticket: Uuid) -> Result<ReferenceVersion, String> {
        let review = state
            .reference_management
            .as_ref()
            .filter(|r| r.ticket == ticket && r.expires > Instant::now())
            .ok_or(CHANGED)?;
        review.owner.check(state, app)?;
        Ok(review.version)
    }

    fn publish(
        state: &mut Inner,
        owner: Arc<Owner>,
        document: &ReferenceDocument,
        listing: ReferenceList,
    ) -> ManagementView {
        let ticket = Uuid::new_v4();
        let catalog = document.catalog();
        let removable: Vec<_> = listing
            .references
            .iter()
            .filter(|r| catalog.can_remove(&r.name))
            .map(|r| r.name.clone())
            .collect();
        // A pending review must not occupy a dialog slot. The actual picker
        // gets a fresh owner, revoked alongside this one on every switch.
        state.context_picker = std::sync::Weak::new();
        state.reference_management = Some(Self {
            ticket,
            owner,
            expires: Instant::now() + Duration::from_secs(600),
            version: document.version(),
            removable: removable.clone(),
        });
        ManagementView {
            ticket,
            listing,
            removable,
        }
    }
}

impl AppRuntime {
    pub(crate) async fn get_reference_management(
        &self,
        workspace_path: &str,
        session_id: Option<Uuid>,
    ) -> Result<ManagementView, String> {
        let owner = self.claim_picker(workspace_path, session_id).await?;
        let paths = owner.display.upgrade().ok_or(STALE)?.loaded.paths.clone();
        self.inner.lock().await.reference_management = None;
        let (document, listing) = tokio::task::spawn_blocking(move || {
            let doc = ReferenceDocument::load(&paths)?;
            let listing = opencode_tui::reference::reference_listing(&paths, doc.catalog())?;
            Ok::<_, &'static str>((doc, listing))
        })
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| UNAVAILABLE)?;
        let mut state = self.inner.lock().await;
        owner.check(&state, self)?;
        Ok(Management::publish(&mut state, owner, &document, listing))
    }

    pub(crate) async fn add_global_reference_with(
        &self,
        workspace_path: &str,
        session_id: Option<Uuid>,
        ticket: Uuid,
        name: String,
        choose: impl FnOnce(PickReply),
    ) -> Result<Option<ManagementView>, String> {
        if name.len() > 80 || name.is_empty() {
            return Err(NAME.into());
        }
        let owner = self.claim_picker(workspace_path, session_id).await?;
        let version = Management::check(&*self.inner.lock().await, self, ticket)?;
        let paths = owner.display.upgrade().ok_or(STALE)?.loaded.paths.clone();
        let name = tokio::task::spawn_blocking(move || {
            let current = ReferenceDocument::load(&paths).map_err(|_| CHANGED)?;
            if current.version() != version {
                return Err(CHANGED);
            }
            if !current.catalog().can_add(&name) {
                return Err(NAME);
            }
            Ok(name)
        })
        .await
        .map_err(|_| FAILED)??;
        {
            let state = self.inner.lock().await;
            owner.check(&state, self)?;
            Management::check(&state, self, ticket)?;
        }
        let (send, receive) = tokio::sync::oneshot::channel();
        let hold = owner.clone();
        choose(Box::new(move |selected| {
            let _ = send.send(selected);
            drop(hold);
        }));
        let Some(chosen) = receive.await.map_err(|_| FOLDER)? else {
            return Ok(None);
        };
        let FilePath::Path(path) = chosen else {
            return Err(FOLDER.into());
        };
        self.save_reference(owner, ticket, name, Some(path))
            .await
            .map(Some)
    }

    pub(crate) async fn remove_global_reference(
        &self,
        workspace_path: &str,
        session_id: Option<Uuid>,
        ticket: Uuid,
        name: String,
    ) -> Result<ManagementView, String> {
        if name.len() > 80 || name.is_empty() {
            return Err(CHANGED.into());
        }
        let owner = self.claim_picker(workspace_path, session_id).await?;
        self.save_reference(owner, ticket, name, None).await
    }

    async fn save_reference(
        &self,
        owner: Arc<Owner>,
        ticket: Uuid,
        name: String,
        path: Option<std::path::PathBuf>,
    ) -> Result<ManagementView, String> {
        let version = {
            let state = self.inner.lock().await;
            owner.check(&state, self)?;
            if path.is_none()
                && !state
                    .reference_management
                    .as_ref()
                    .is_some_and(|r| r.removable.contains(&name))
            {
                return Err(CHANGED.into());
            }
            Management::check(&state, self, ticket)?
        };
        let runtime = owner.display.upgrade().ok_or(STALE)?;
        let app = self.handle.upgrade().ok_or(STALE)?;
        tokio::task::spawn_blocking(move || {
            let folder = path
                .as_deref()
                .map(ReferenceFolder::capture)
                .transpose()
                .map_err(|_| FOLDER)?;
            let paths = &runtime.loaded.paths;
            let live = &runtime.permission_requester;
            let prepared = Prepared::new(paths, live.clone(), version, name, folder)?;
            let mut state = app.inner.blocking_lock();
            owner.check(&state, &app)?;
            Management::check(&state, &app, ticket)?;
            let next = prepared.commit(paths, live.clone())?;
            let listing = opencode_tui::reference::reference_listing(paths, next.catalog())
                .map_err(|_| UNAVAILABLE)?;
            Ok(Management::publish(&mut state, owner, &next, listing))
        })
        .await
        .map_err(|_| FAILED)?
    }
}
