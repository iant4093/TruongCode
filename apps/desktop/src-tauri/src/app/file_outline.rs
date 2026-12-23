//! A preview can offer a local outline without sending a single byte to a
//! language server. Only a subsequent explicit action, for this exact source
//! revision, may request permission and start the configured server.
use super::{
    review_export::context::{visible_file, visible_path},
    AgentRunner, AppRuntime, Inner, Runtime, SessionOwner, Uuid,
};
use crate::{
    session_search::SearchRequest,
    workspace_files::{read_file, TreeOwner, WorkspaceFileContent, MAX_READ_BYTES},
};
use opencode_core::{normalize_path, PermissionAction, PermissionDecision, PermissionRequest};
use opencode_integrations::{config::load_config, lsp::DocumentOutline};
use opencode_tools::path_guard::DenyFilter;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc, Weak},
};
use tokio::sync::watch;

const MAX_PREVIEWS: usize = 32;
const CHANGED: &str = "The source or chat changed. Refresh the file to see its symbols.";
const REFUSED: &str = "Reading this file for a symbol lookup was not approved.";

struct Owner {
    runtime: Weak<Runtime>,
    session: SessionOwner,
    runner: Weak<AgentRunner>,
    document: u64,
}

impl Owner {
    fn capture(app: &AppRuntime, state: &Inner, path: &str, workspace: &str) -> Option<Self> {
        let runtime = state.runtime.as_ref()?;
        let runner = state.runner.as_ref()?;
        let row = state.session.as_ref()?;
        if !runtime.loaded.config.lsp.navigation_enabled
            || runtime.workspace_key != workspace
            || row.workspace_path != workspace
            || row.parent_id.is_some()
            || runner.config().session_id != row.id
            || runner.config().workspace_root != runtime.workspace_root
            || !runner.config().tools.iter().any(|t| t.name() == "lsp")
            || !visible_path(path)
            || runtime.loaded.config.lsp.route(Path::new(path)).is_none()
        {
            return None;
        }
        let owner = Self {
            runtime: Arc::downgrade(runtime),
            session: SessionOwner::capture(row),
            runner: Arc::downgrade(runner),
            document: app.review_window.load(Ordering::Acquire),
        };
        owner.matches(state).then_some(owner)
    }

    fn matches(&self, state: &Inner) -> bool {
        !state.retired
            && !state.transitioning
            && !state.display_switching
            && state
                .runtime
                .as_ref()
                .is_some_and(|r| self.runtime.ptr_eq(&Arc::downgrade(r)))
            && state
                .session
                .as_ref()
                .is_some_and(|row| self.session.matches(row))
            && state
                .runner
                .as_ref()
                .is_some_and(|r| self.runner.ptr_eq(&Arc::downgrade(r)) && !r.is_cancelled())
    }

    fn check(&self, app: &AppRuntime, state: &Inner) -> Result<(), String> {
        if self.document != app.review_window.load(Ordering::Acquire) || !self.matches(state) {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

struct Proof {
    ticket: Uuid,
    owner: Owner,
    path: String,
    root: Arc<TreeOwner>,
    stamp: String,
    digest: blake3::Hash,
}

struct Issued {
    proof: Arc<Proof>,
    // The only sender belongs to the registry. Eviction, reload and session
    // changes drop it, waking every in-flight lookup on this ticket.
    lifetime: watch::Sender<()>,
}

#[derive(Default)]
pub(super) struct Tickets(VecDeque<Issued>);

impl Tickets {
    pub(super) fn current(&self, state: &Inner) -> bool {
        self.0.iter().all(|item| item.proof.owner.matches(state))
    }

    pub(super) fn disconnect(&mut self, previous: u64) {
        self.0.retain(|item| item.proof.owner.document != previous);
    }

    fn issue(&mut self, proof: Proof) {
        if self.0.len() >= MAX_PREVIEWS {
            self.0.pop_front();
        }
        self.0.push_back(Issued {
            proof: Arc::new(proof),
            lifetime: watch::channel(()).0,
        });
    }

    fn get(
        &self,
        ticket: Uuid,
        path: &str,
        workspace: &str,
    ) -> Result<(Arc<Proof>, watch::Receiver<()>), String> {
        let item = self
            .0
            .iter()
            .find(|item| {
                item.proof.ticket == ticket
                    && item.proof.path == path
                    && item.proof.owner.session.workspace == workspace
            })
            .ok_or(CHANGED)?;
        Ok((item.proof.clone(), item.lifetime.subscribe()))
    }
}

fn eligible(file: &WorkspaceFileContent, path: &str) -> bool {
    file.path == path
        && !file.truncated
        && !file.binary
        && file.office.is_none()
        && !file.content.is_empty()
        && file.content.len() <= MAX_READ_BYTES
        && file.size == file.content.len() as u64
}

impl Proof {
    /// Fresh project settings can veto an older approval. An edit to either
    /// the effective server or the read rules requires a runtime refresh.
    fn permitted(&self, runtime: &Runtime, runner: &AgentRunner, root: &Path) -> Option<()> {
        let fresh = load_config(&runtime.loaded.paths).ok()?;
        if fresh.lsp != runtime.loaded.config.lsp
            || fresh.permission_rules() != runtime.loaded.config.permission_rules()
            || !fresh.lsp.navigation_enabled
        {
            return None;
        }
        for policy in [
            &runtime.permission_requester,
            &runner.config().permission_requester,
        ] {
            let filter = DenyFilter::for_workspace(
                policy.clone(),
                PermissionAction::Read,
                &runtime.workspace_root,
            )
            .ok()?;
            if filter.selection_blocked(
                &runtime.workspace_root.join(&self.path),
                &root.join(&self.path),
            ) || Path::new(&self.path).ancestors().any(|part| {
                let part = if part.as_os_str().is_empty() {
                    ".".into()
                } else {
                    normalize_path(part)
                };
                policy.is_explicitly_denied(PermissionAction::Read, &part)
            }) {
                return None;
            }
        }
        Some(())
    }

    async fn verify(self: &Arc<Self>, app: &AppRuntime) -> Result<(PathBuf, String), String> {
        let proof = self.clone();
        let app_handle = app.handle.upgrade().ok_or(CHANGED)?;
        let checked = app
            .read_preview(
                &self.path,
                Some(&self.owner.session.workspace),
                move |workspace, path| {
                    let runtime = proof.owner.runtime.upgrade().ok_or(CHANGED)?;
                    let runner = proof.owner.runner.upgrade().ok_or(CHANGED)?;
                    proof
                        .owner
                        .check(&app_handle, &app_handle.inner.blocking_lock())?;
                    proof.owner.session.read(&runtime).map_err(|_| CHANGED)?;
                    if !proof.root.current(&runtime) {
                        return Err(CHANGED.into());
                    }
                    let root = workspace.canonicalize().map_err(|_| CHANGED)?;
                    proof.permitted(&runtime, &runner, &root).ok_or(REFUSED)?;
                    let exact = || visible_file(&root, path).as_ref() == Some(&proof.stamp);
                    if !exact() {
                        return Err(CHANGED.into());
                    }
                    let file = read_file(&root, path).map_err(|_| CHANGED)?;
                    if !eligible(&file, path)
                        || blake3::hash(file.content.as_bytes()) != proof.digest
                        || !exact()
                    {
                        return Err(CHANGED.into());
                    }
                    Ok((root.join(path), file.content))
                },
            )
            .await?;
        self.owner.check(app, &*app.inner.lock().await)?;
        Ok(checked)
    }

    async fn request(self: &Arc<Self>, app: &AppRuntime) -> Result<DocumentOutline, String> {
        // Check for a changed file before displaying any approval dialog.
        self.verify(app).await?;
        let runtime = self.owner.runtime.upgrade().ok_or(CHANGED)?;
        let runner = self.owner.runner.upgrade().ok_or(CHANGED)?;
        let permission=PermissionRequest{
            id:Uuid::new_v4(),
            session_id:self.owner.session.id,
            action:PermissionAction::Read,
            target:normalize_path(&runtime.workspace_root.join(&self.path)),
            description:Some("Send the displayed source to its configured local language server to list symbols.".into()),
        };
        let decision = runner
            .config()
            .permission_requester
            .request(permission)
            .await;
        if !matches!(
            decision,
            Ok(PermissionDecision::Allow | PermissionDecision::AllowAlways)
        ) {
            return Err(REFUSED.into());
        }
        let (path, text) = self.verify(app).await?;
        let result = runtime.lsp.preview_symbols(&path, &text).await;
        self.verify(app).await?;
        result.map_err(|e| e.to_string())
    }
}

impl AppRuntime {
    pub(super) async fn preview_with_outline(
        &self,
        path: &str,
        workspace: &str,
    ) -> Result<WorkspaceFileContent, String> {
        let owner = Owner::capture(self, &*self.inner.lock().await, path, workspace);
        let (mut file, proof) = self
            .read_preview(path, Some(workspace), move |root, raw| {
                let before = owner.as_ref().and_then(|owner| {
                    let runtime = owner.runtime.upgrade()?;
                    let tree = TreeOwner::capture(&runtime)?;
                    let physical = root.canonicalize().ok()?;
                    let stamp = visible_file(&physical, raw)?;
                    Some((tree, physical, stamp))
                });
                let file = read_file(root, raw)?;
                let proof = owner
                    .zip(before)
                    .and_then(|(owner, (tree, physical, stamp))| {
                        if !eligible(&file, raw)
                            || !tree.current(&owner.runtime.upgrade()?)
                            || visible_file(&physical, raw)? != stamp
                        {
                            return None;
                        }
                        Some(Proof {
                            ticket: Uuid::new_v4(),
                            owner,
                            path: raw.to_owned(),
                            root: tree,
                            stamp,
                            digest: blake3::hash(file.content.as_bytes()),
                        })
                    });
                Ok((file, proof))
            })
            .await?;
        if let Some(proof) = proof {
            let mut state = self.inner.lock().await;
            if proof.owner.check(self, &state).is_ok() {
                file.outline_ticket = Some(proof.ticket);
                state.outlines.issue(proof);
            }
        }
        Ok(file)
    }

    pub(crate) async fn viewer_symbols(
        &self,
        ticket: Uuid,
        path: &str,
        workspace: &str,
        request: SearchRequest,
    ) -> Result<DocumentOutline, String> {
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let task = self.outline_requests.start(Some(("main", request)))?;
        let (proof, mut lifetime) = self
            .inner
            .lock()
            .await
            .outlines
            .get(ticket, path, workspace)?;
        let mut epoch = self.file_search_epoch.subscribe();
        let result = tokio::select! {
            biased;
            _=task.cancelled()=>return Err(CHANGED.into()),
            _=lifetime.changed()=>return Err(CHANGED.into()),
            _=epoch.changed()=>return Err(CHANGED.into()),
            result=async{
                let _permit=SLOTS.acquire().await.map_err(|_|CHANGED)?;
                proof.request(self).await
            }=>result,
        };
        task.check()?;
        if lifetime.has_changed().unwrap_or(true) || epoch.has_changed().unwrap_or(true) {
            return Err(CHANGED.into());
        }
        proof.owner.check(self, &*self.inner.lock().await)?;
        result
    }
}

#[cfg(test)]
mod tests;
