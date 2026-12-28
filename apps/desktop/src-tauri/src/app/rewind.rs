//! One review per main window. Only the host sees the target identities,
//! old Git trees and transcript revision. A ticket can confirm that exact
//! review once. Opening a different chat or review discards it.
use super::{
    file_outline::displayable_path, parse_message_id, parse_session_id, require_primary,
    AgentRunner, AppRuntime, BackgroundShells, HistoryError, Inner, Runtime, SessionOwner,
    WorkspaceSnapshot,
};
use crate::workspace_files::TreeOwner;
use opencode_core::{normalize_path, FileTracker, PermissionAction};
use opencode_integrations::{config::load_config, env_secrets::EnvSecretStore};
use opencode_storage::{
    history::RewindReview,
    snapshots::{RewindAction, RewindPreview},
};
use opencode_tools::path_guard::DenyFilter;
use opencode_tui::runtime::aside::Guard;
use serde::Serialize;
use std::{
    path::Path,
    sync::{atomic::Ordering, Arc, Weak},
    time::{Duration, Instant},
};
use uuid::Uuid;

const BUSY: &str = "A turn is running in this workspace. Stop it first, then rewind.";
const CHANGED: &str = "The chat, files or permissions changed. Review the rewind again.";
const JOBS: &str = "Close running terminals and jobs in this workspace before rewinding files.";
const PROTECTED: &str = "Rewind is unavailable for one or more protected files.";
const TOO_LARGE: &str = "This selection is too large for Undo. Choose fewer turns and try again.";
const RESTORE: &str = "Could not restore the workspace snapshot; the transcript was not changed.";
const RECOVERY: &str = concat!(
    "Some files could not be restored. Keep the recovery folder in the workspace ",
    "and check the files before trying again."
);
const MAX_AGE: Duration = Duration::from_secs(300);

mod turn;
use turn::RedoPreview;
pub(super) use turn::TurnSlot;
pub(crate) use turn::{turn_ticket, KeepFiles, KeepTicket, Undone};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Permanent,
    Undo,
    KeepFiles,
}

#[derive(Debug, Serialize)]
pub(crate) struct Preview {
    ticket: Uuid,
    removed_messages: usize,
    files: Vec<FileEffect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    keeps_files: Option<bool>,
}

#[derive(Debug, Serialize)]
struct FileEffect {
    path: String,
    action: &'static str,
}

impl FileEffect {
    fn from_change((path, action): (&str, RewindAction)) -> Self {
        Self {
            path: path.to_owned(),
            action: match action {
                RewindAction::Restore => "restore",
                RewindAction::Recreate => "recreate",
                RewindAction::Remove => "remove",
                RewindAction::AlreadyAbsent => "absent",
            },
        }
    }
}

struct Owner {
    action: Action,
    prompt: Option<turn::KeepPrompt>,
    ticket: Uuid,
    session: SessionOwner,
    message: Uuid,
    root: Arc<TreeOwner>,
    runtime: Weak<Runtime>,
    runner: Weak<AgentRunner>,
    document: u64,
}

pub(super) struct Slot {
    owner: Arc<Owner>,
    ready: Option<(Instant, Arc<RewindPreview>)>,
}

impl Slot {
    pub(super) fn document(&self) -> u64 {
        self.owner.document
    }

    pub(super) fn current(&self, state: &Inner) -> bool {
        self.owner.current(state)
            && self
                .ready
                .as_ref()
                .is_none_or(|(at, _)| at.elapsed() < MAX_AGE)
    }
}

impl Owner {
    fn current(&self, state: &Inner) -> bool {
        !state.retired
            && !state.display_switching
            && state
                .session
                .as_ref()
                .is_some_and(|row| self.session.matches(row))
            && state
                .runtime
                .as_ref()
                .is_some_and(|rt| self.runtime.ptr_eq(&Arc::downgrade(rt)))
            && state.runner.as_ref().is_some_and(|runner| {
                self.runner.ptr_eq(&Arc::downgrade(runner)) && !runner.is_cancelled()
            })
            && !state.session_turn_busy(self.session.id)
    }

    fn active(&self, app: &AppRuntime, rt: &Arc<Runtime>) -> bool {
        app.review_window.load(Ordering::Acquire) == self.document
            && !app.watch_shutdown.load(Ordering::Acquire)
            && self.root.current(rt)
            && self.runner.upgrade().is_some_and(|r| !r.is_cancelled())
    }

    fn review(&self, runtime: &Runtime) -> Result<RewindReview, String> {
        let row = self.session.read(runtime)?;
        let result = runtime
            .repository
            .review_rewind(&row, self.message)
            .map_err(|e| match e {
                HistoryError::MessageNotInSession { .. } => format!(
                    "message `{}` was not found in the active session",
                    self.message
                ),
                _ => CHANGED.to_owned(),
            })?;
        if runtime
            .repository
            .unarchived_session_owners(&[row.id], true)
            .map_err(|_| CHANGED)?
            != [(row.id, row.workspace_path, row.created_at)]
        {
            return Err(CHANGED.into());
        }
        if let Some(prompt) = &self.prompt {
            prompt.check(runtime, self.message)?;
        }
        Ok(result)
    }

    // This check is repeated under the storage transaction. Read the
    // filesystem and atomic window generation only. Never reenter the
    // repository, acquire the host mutex or issue a permission request.
    fn allowed(
        &self,
        app: &AppRuntime,
        rt: &Arc<Runtime>,
        review: &RewindReview,
    ) -> Result<(), String> {
        if !self.active(app, rt) {
            return Err(CHANGED.into());
        }
        if self.action != Action::KeepFiles && review.recorded_paths().next().is_none() {
            return Ok(());
        }
        let paths = &rt.loaded.paths;
        if paths
            .project_config
            .symlink_metadata()
            .is_ok_and(|m| !m.is_file())
        {
            return Err(PROTECTED.into());
        }
        let fresh = load_config(paths).map_err(|_| PROTECTED)?;
        if fresh.permission_rules() != rt.loaded.config.permission_rules() {
            return Err(CHANGED.into());
        }
        // The checkout and permission policy still bind this transaction.
        // No recorded filename, Git tree or file content is needed.
        if self.action == Action::KeepFiles {
            return Ok(());
        }
        let guard = Guard::new(rt, &EnvSecretStore::from_paths(paths)).map_err(|_| PROTECTED)?;
        let mut bytes = 0usize;
        for (i, name) in review.recorded_paths().enumerate() {
            bytes = bytes.saturating_add(name.len());
            if i >= 512 || bytes > 65536 {
                return Err(if self.action == Action::Undo {
                    TOO_LARGE
                } else {
                    PROTECTED
                }
                .into());
            }
            if !displayable_path(&self.session.workspace, name) || !guard.safe(name) {
                return Err(PROTECTED.into());
            }
        }
        let runner = self.runner.upgrade().ok_or(CHANGED)?;
        let logical = &rt.workspace_root;
        let root = logical.canonicalize().map_err(|_| CHANGED)?;
        for policy in [
            &rt.permission_requester,
            &runner.config().permission_requester,
        ] {
            if [
                "git ls-tree",
                "git cat-file",
                "git cat-file blob",
                "git check-attr",
            ]
            .into_iter()
            .any(|cmd| policy.is_explicitly_denied(PermissionAction::Shell, cmd))
            {
                return Err(PROTECTED.into());
            }
            let filters = [PermissionAction::Glob, PermissionAction::Edit]
                .map(|a| DenyFilter::for_workspace(policy.clone(), a, logical));
            let [Ok(read), Ok(write)] = filters else {
                return Err(PROTECTED.into());
            };
            for name in review.recorded_paths() {
                let physical = root.join(name);
                let file = logical.join(name);
                if read.selection_blocked(&file, &physical)
                    || write.selection_blocked(&file, &physical)
                    || Path::new(name).ancestors().any(|part| {
                        let rel = if part.as_os_str().is_empty() {
                            ".".into()
                        } else {
                            normalize_path(part)
                        };
                        [
                            PermissionAction::Read,
                            PermissionAction::Edit,
                            PermissionAction::Glob,
                        ]
                        .into_iter()
                        .any(|a| policy.is_explicitly_denied(a, &rel))
                    })
                {
                    return Err(PROTECTED.into());
                }
            }
        }
        for name in review.recorded_paths() {
            super::review_export::context::visible_target(&root, name, true).ok_or(PROTECTED)?;
        }
        if !self.active(app, rt) {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    async fn prepare(
        self: &Arc<Self>,
        app: &AppRuntime,
        rt: &Arc<Runtime>,
    ) -> Result<RewindPreview, String> {
        let plan = self.clone();
        let host = app.handle.upgrade().ok_or(CHANGED)?;
        let runtime = rt.clone();
        let review = tokio::task::spawn_blocking(move || {
            let review = plan.review(&runtime)?;
            plan.allowed(&host, &runtime, &review)?;
            Ok::<_, String>(review)
        })
        .await
        .map_err(|_| CHANGED)??;
        let _claim = reserve(rt, &review, self.action)?;
        let preview = if self.action == Action::KeepFiles {
            RewindPreview::messages_only(review)
        } else {
            rt.snapshot_manager
                .preview_rewind(&rt.repository, review)
                .await
                .map_err(|e| {
                    if self.action == Action::Undo
                        && opencode_storage::snapshots::turn_undo_too_large(&e)
                    {
                        TOO_LARGE
                    } else {
                        RESTORE
                    }
                })?
        };
        let plan = self.clone();
        let host = app.handle.upgrade().ok_or(CHANGED)?;
        let runtime = rt.clone();
        tokio::task::spawn_blocking(move || {
            if &plan.review(&runtime)? != preview.review() {
                return Err(CHANGED.into());
            }
            plan.allowed(&host, &runtime, preview.review())?;
            Ok(preview)
        })
        .await
        .map_err(|_| CHANGED)?
    }
}

// Use the same directory claim as checkout replacement. It also covers a
// local shell or terminal that has reserved the directory but has no PID yet.
fn reserve(
    rt: &Runtime,
    review: &RewindReview,
    action: Action,
) -> Result<Option<Arc<std::path::PathBuf>>, String> {
    if action != Action::KeepFiles && review.recorded_paths().next().is_none() {
        return Ok(None);
    }
    BackgroundShells::global()
        .reserve_worktree_removal(&rt.workspace_root)
        .map(Some)
        .ok_or_else(|| JOBS.into())
}

impl AppRuntime {
    /// Trusted in-process callers use the same checked preview and admission
    /// path as the main window. The IPC boundary always requires a ticket.
    pub async fn rewind_session_to_message(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        let preview = self.prepare_rewind(session_id, message_id, None).await?;
        self.confirm_rewind(session_id, message_id, Some(preview.ticket))
            .await
    }

    pub(crate) async fn prepare_rewind(
        &self,
        session_id: &str,
        message_id: &str,
        workspace: Option<&str>,
    ) -> Result<Preview, String> {
        self.prepare_history_change(session_id, message_id, workspace, Action::Permanent, None)
            .await
    }

    async fn prepare_history_change(
        &self,
        session_id: &str,
        message_id: &str,
        workspace: Option<&str>,
        action: Action,
        keep_files: Option<&KeepFiles>,
    ) -> Result<Preview, String> {
        let session = parse_session_id(session_id)?;
        let message = parse_message_id(message_id)?;
        let _permit = self.rewind_previews.try_acquire().map_err(|_| CHANGED)?;
        let (runtime, owner) = {
            let mut state = self.inner.lock().await;
            state.check_worktree_removal()?;
            if state.retired || state.transitioning || state.display_switching {
                return Err(CHANGED.into());
            }
            let runtime = state
                .runtime
                .clone()
                .ok_or_else(|| state.unavailable_error())?;
            if state.workspace_turn_busy(&runtime, &runtime.workspace_key) {
                return Err(BUSY.into());
            }
            let row = state
                .session
                .as_ref()
                .ok_or("There is no active session to rewind.")?;
            require_primary(Some(row))?;
            if row.id != session {
                return Err(format!(
                    "session `{session}` is not the active session; open it before rewinding"
                ));
            }
            if row.workspace_path != runtime.workspace_key
                || workspace.is_some_and(|w| w != runtime.workspace_key)
            {
                return Err(CHANGED.into());
            }
            let runner = state.runner.as_ref().ok_or(CHANGED)?;
            if runner.is_cancelled()
                || runner.config().session_id != session
                || runner.config().workspace_root != runtime.workspace_root
            {
                return Err(CHANGED.into());
            }
            let owner = Arc::new(Owner {
                action,
                prompt: keep_files
                    .map(|request| turn::KeepPrompt::capture(self, &state, session, request))
                    .transpose()?,
                session: SessionOwner::capture(row),
                message,
                ticket: Uuid::new_v4(),
                root: TreeOwner::capture(&runtime).ok_or(CHANGED)?,
                runtime: Arc::downgrade(&runtime),
                runner: Arc::downgrade(runner),
                document: self.review_window.load(Ordering::Acquire),
            });
            state.rewind = Some(Slot {
                owner: owner.clone(),
                ready: None,
            });
            (runtime, owner)
        };
        // The read-only preview does not lock the display while Git runs.
        // A newer request or a session switch can revoke this slot.
        let checked = match owner.prepare(self, &runtime).await {
            Ok(checked) => checked,
            Err(error) => {
                self.discard_rewind(owner.ticket).await;
                return Err(error);
            }
        };
        let reply = Preview {
            ticket: owner.ticket,
            removed_messages: checked.review().removed_messages(),
            files: checked.files().map(FileEffect::from_change).collect(),
            keeps_files: checked.keeps_files().then_some(true),
        };
        let mut state = self.inner.lock().await;
        if state.transitioning
            || state.workspace_turn_busy(&runtime, &runtime.workspace_key)
            || (action == Action::KeepFiles && state.turn_redo.is_some())
            || !owner.active(self, &runtime)
            || !state
                .rewind
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(&s.owner, &owner) && s.current(&state))
        {
            return Err(CHANGED.into());
        }
        state.rewind = Some(Slot {
            owner,
            ready: Some((Instant::now(), Arc::new(checked))),
        });
        Ok(reply)
    }

    pub(crate) async fn discard_rewind(&self, ticket: Uuid) {
        let mut state = self.inner.lock().await;
        if state
            .rewind
            .as_ref()
            .is_some_and(|s| s.owner.ticket == ticket)
        {
            state.rewind = None;
        }
    }

    pub(crate) async fn confirm_rewind(
        &self,
        session_id: &str,
        message_id: &str,
        ticket: Option<Uuid>,
    ) -> Result<WorkspaceSnapshot, String> {
        self.confirm_history_change(session_id, message_id, ticket, Action::Permanent)
            .await
            .map(|(snapshot, _)| snapshot)
    }

    async fn confirm_history_change(
        &self,
        session_id: &str,
        message_id: &str,
        ticket: Option<Uuid>,
        action: Action,
    ) -> Result<(WorkspaceSnapshot, Option<RedoPreview>), String> {
        let session = parse_session_id(session_id)?;
        let message = parse_message_id(message_id)?;
        let ticket = ticket.ok_or(CHANGED)?;
        let host = self.handle.upgrade().ok_or(CHANGED)?;
        // Once admitted, keep the transition and job claim until storage
        // finishes even if the WebView stops waiting for its response.
        tokio::spawn(async move {
            if let Err(reason) = host.begin_workspace_idle_transition(BUSY).await {
                host.discard_rewind(ticket).await;
                return Err(reason);
            }
            let result = host.apply_rewind(session, message, ticket, action).await;
            host.end_transition().await;
            let redo = result?;
            let snapshot = host.snapshot().await?;
            if snapshot
                .session
                .as_ref()
                .is_none_or(|row| row.id != session)
            {
                return Err(CHANGED.into());
            }
            Ok((snapshot, redo))
        })
        .await
        .map_err(|_| CHANGED)?
    }

    async fn apply_rewind(
        &self,
        session: Uuid,
        message: Uuid,
        ticket: Uuid,
        action: Action,
    ) -> Result<Option<RedoPreview>, String> {
        let (runtime, owner, at, preview) = {
            let mut state = self.inner.lock().await;
            if state
                .rewind
                .as_ref()
                .is_none_or(|s| s.owner.ticket != ticket)
            {
                return Err(CHANGED.into());
            }
            let slot = state.rewind.take().ok_or(CHANGED)?;
            if !slot.current(&state)
                || slot.owner.action != action
                || slot.owner.session.id != session
                || slot.owner.message != message
            {
                return Err(CHANGED.into());
            }
            let (at, preview) = slot.ready.ok_or(CHANGED)?;
            if preview.keeps_files() != (action == Action::KeepFiles)
                || (preview.keeps_files() && state.turn_redo.is_some())
            {
                return Err(CHANGED.into());
            }
            let rt = state.runtime.clone().ok_or(CHANGED)?;
            (rt, slot.owner, at, preview)
        };
        let _claim = reserve(&runtime, preview.review(), action)?;
        let host = self.handle.upgrade().ok_or(CHANGED)?;
        let plan = owner.clone();
        let checked = preview.clone();
        let rt = runtime.clone();
        tokio::task::spawn_blocking(move || {
            plan.session.read(&rt)?;
            if let Some(prompt) = &plan.prompt {
                prompt.check(&rt, plan.message)?;
            }
            plan.allowed(&host, &rt, checked.review())
        })
        .await
        .map_err(|_| CHANGED)??;
        let host = self.handle.upgrade().ok_or(CHANGED)?;
        let rt = runtime.clone();
        let checked = preview.clone();
        let plan = owner.clone();
        let allowed =
            move || at.elapsed() < MAX_AGE && plan.allowed(&host, &rt, checked.review()).is_ok();
        let manager = &runtime.snapshot_manager;
        let result = match action {
            Action::Permanent => manager
                .confirm_rewind(&runtime.repository, preview.clone(), allowed)
                .await
                .map(|o| (o, None)),
            Action::Undo | Action::KeepFiles => manager
                .undo_turn(&runtime.repository, preview.clone(), allowed)
                .await
                .map(|(o, redo)| (o, Some(redo))),
        };
        // Failed installs can change freshness even after compensation.
        if !preview.keeps_files() {
            runtime.file_tracker.clear();
        }
        let (outcome, redo) = result.map_err(restore_error)?;
        let mut state = self
            .refresh_restored_chat(&runtime, outcome.session)
            .await?;
        let Some(redo) = redo else {
            return Ok(None);
        };
        if !owner.current(&state) || !owner.active(self, &runtime) {
            return Err(CHANGED.into());
        }
        let slot = TurnSlot::new(owner, preview, redo);
        let reply = slot.preview();
        state.turn_redo = Some(slot);
        Ok(Some(reply))
    }

    async fn refresh_restored_chat(
        &self,
        runtime: &Runtime,
        row: opencode_storage::repository::SessionRecord,
    ) -> Result<tokio::sync::MutexGuard<'_, Inner>, String> {
        let session = row.id;
        self.sink.refresh_session(session);
        runtime
            .snapshot_history
            .clear_session(&runtime.snapshot_manager, session);
        let mut state = self.inner.lock().await;
        state.rewind = None;
        state.turn_redo = None;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".into());
        }
        if state.session.as_ref().is_some_and(|s| s.id == row.id) {
            state.session = Some(row);
            state.outlines = Default::default();
            state.copies = Default::default();
            state.tree_owner = None;
            state.review_export = Default::default();
        }
        Ok(state)
    }
}

fn restore_error(error: opencode_core::SnapshotError) -> &'static str {
    if opencode_storage::snapshots::turn_undo_too_large(&error) {
        TOO_LARGE
    } else if error
        .to_string()
        .contains("Could not restore every previous file. Recovery files are in ")
    {
        RECOVERY
    } else {
        CHANGED
    }
}
