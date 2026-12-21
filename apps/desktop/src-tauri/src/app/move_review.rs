//! One short-lived review for the selected destination. No target runtime,
//! startup script or provider is constructed until the user confirms.
use super::*;
use crate::dto::SessionMovePreview;
use opencode_storage::repository::SessionMoveReview;
use std::sync::Weak;

pub(super) const CHANGED: &str =
    "The chat, its history or the destination changed. Review the move again.";

#[derive(Default)]
pub(super) struct MoveSlot {
    latest: Option<Uuid>,
    prepared: Option<Prepared>,
}

pub(super) struct Prepared {
    pub(super) request: Option<Uuid>,
    display: Option<Uuid>,
    runtime: Weak<Runtime>,
    family: SessionMoveReview,
    location: MoveTargetLocation,
    directory: crate::worktrees::WorkspaceDirectory,
}

impl MoveSlot {
    fn begin(&mut self) -> Uuid {
        let id = Uuid::new_v4();
        self.latest = Some(id);
        self.prepared = None;
        id
    }

    pub(super) fn take(&mut self, id: Uuid) -> Result<Prepared, String> {
        if self.latest != Some(id) {
            return Err(CHANGED.to_owned());
        }
        self.latest = None;
        self.prepared.take().ok_or_else(|| CHANGED.to_owned())
    }
}

impl Prepared {
    pub(super) fn check(
        &self,
        active: &Arc<Runtime>,
        display: Option<&SessionRecord>,
        family: &SessionMoveReview,
    ) -> Result<(), String> {
        if !self.runtime.ptr_eq(&Arc::downgrade(active))
            || display.map(|s| s.id) != self.display
            || family != &self.family
            || !self.directory.is_current()
        {
            return Err(CHANGED.to_owned());
        }
        Ok(())
    }

    pub(super) fn check_target(
        &self,
        catalog: &MoveTargetCatalog,
        destination: &ValidatedMoveTarget,
        requested: &str,
    ) -> Result<(), String> {
        if requested != self.location.path
            || self.directory != destination.directory
            || !catalog
                .groups
                .iter()
                .flat_map(|g| &g.locations)
                .any(|loc| *loc == self.location)
        {
            return Err(CHANGED.to_owned());
        }
        Ok(())
    }
}

impl AppRuntime {
    pub(crate) async fn prepare_session_move(
        &self,
        session_id: &str,
        workspace_path: &str,
    ) -> Result<SessionMovePreview, String> {
        self.prepare_move(session_id, workspace_path, None).await
    }

    pub(crate) async fn prepare_proposed_move(
        &self,
        session_id: &str,
        workspace_path: &str,
        request: Uuid,
    ) -> Result<SessionMovePreview, String> {
        self.prepare_move(session_id, workspace_path, Some(request))
            .await
    }

    async fn prepare_move(
        &self,
        session_id: &str,
        workspace_path: &str,
        request: Option<Uuid>,
    ) -> Result<SessionMovePreview, String> {
        let id = parse_session_id(session_id)?;
        let (token, runtime, display, proposal) = {
            let mut state = self.inner.lock().await;
            let runtime = state
                .runtime
                .clone()
                .ok_or_else(|| state.unavailable_error())?;
            if state.retired || state.transitioning || state.display_switching {
                return Err(CHANGED.to_owned());
            }
            state.check_worktree_removal()?;
            let proposal = if let Some(ticket) = request {
                let offer = state
                    .proposed_move
                    .as_ref()
                    .filter(|p| p.id == ticket && p.ready_for(&state, id, workspace_path))
                    .ok_or_else(|| CHANGED.to_owned())?;
                Some(Arc::clone(&offer.target))
            } else {
                None
            };
            (
                state.move_slot.begin(),
                runtime,
                state.session.as_ref().map(|s| s.id),
                proposal,
            )
        };
        let data = self.paths_for(&runtime.workspace_root)?.data_dir;
        let dest = workspace_path.to_owned();
        let owner = Arc::clone(&runtime);
        let (family, location, directory) = tokio::task::spawn_blocking(move || {
            let family = owner
                .repository
                .review_session_move(id)
                .map_err(|_| "Could not review the chat and its history.".to_owned())?;
            require_primary(Some(family.root()))?;
            if let Some(target) = proposal {
                if !family.is_independent() || target.recheck().is_err() {
                    return Err(CHANGED.to_owned());
                }
            }
            let source = &family.root().workspace_path;
            let sessions = owner
                .repository
                .list_sessions()
                .map_err(|_| CHANGED.to_owned())?;
            let catalog = build_move_target_catalog(&sessions, &owner.workspace_key, source, &data);
            let target = validate_move_target(&dest, &catalog.allowed)?;
            if &target.key == source {
                return Err(MOVE_SESSION_SAME_WORKSPACE_ERROR.to_owned());
            }
            if target.key != dest {
                return Err(CHANGED.to_owned());
            }
            let location = catalog
                .groups
                .into_iter()
                .flat_map(|group| group.locations)
                .find(|loc| loc.path == dest && !loc.is_current)
                .ok_or_else(|| CHANGED.to_owned())?;
            Ok((family, location, target.directory))
        })
        .await
        .map_err(|_| CHANGED.to_owned())??;

        let mut state = self.inner.lock().await;
        if request.is_some_and(|ticket| {
            !state
                .proposed_move
                .as_ref()
                .is_some_and(|p| p.id == ticket && p.ready_for(&state, id, workspace_path))
        }) || state.move_slot.latest != Some(token)
            || state.retired
            || state.transitioning
            || state.display_switching
            || state
                .runtime
                .as_ref()
                .is_none_or(|current| !Arc::ptr_eq(current, &runtime))
            || state.session.as_ref().map(|s| s.id) != display
        {
            return Err(CHANGED.to_owned());
        }
        if family.sessions().any(|row| {
            state.session_turn_busy(row.id)
                || state
                    .user_shell
                    .as_ref()
                    .is_some_and(|(_, runner)| runner.config().session_id == row.id)
        }) {
            return Err(MOVE_SESSION_BUSY_ERROR.to_owned());
        }
        let preview = SessionMovePreview {
            review_id: token,
            session_id: id,
            title: family.root().title.clone(),
            source: family.root().workspace_path.clone(),
            destination: location.path.clone(),
            branch: location.branch.clone(),
            workers: family.sessions().count().saturating_sub(1),
            snapshots: family.snapshot_count(),
        };
        state.move_slot.prepared = Some(Prepared {
            request,
            display,
            runtime: Arc::downgrade(&runtime),
            family,
            location,
            directory,
        });
        Ok(preview)
    }

    pub(crate) async fn discard_session_move(&self, review_id: Uuid) {
        let mut state = self.inner.lock().await;
        if state
            .proposed_move
            .as_ref()
            .is_some_and(|p| p.id == review_id)
        {
            state.proposed_move = None;
        }
        let _ = state.move_slot.take(review_id);
    }
}
