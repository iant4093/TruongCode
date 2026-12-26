//! A preview can offer a local outline without sending a single byte to a
//! language server. Only a subsequent explicit action, for this exact source
//! revision, may request permission and start the configured server.
use super::{
    file_copy,
    review_export::context::{visible_file, visible_path},
    AgentRunner, AppRuntime, Inner, Runtime, SessionOwner, Uuid,
};
use crate::{
    session_search::{SearchRequest, SearchTask},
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

mod definitions;
pub(crate) use definitions::{DefinitionLocations, LocationQuery, OpenedDefinition};

const MAX_PREVIEWS: usize = 32;
const CHANGED: &str = "The source or chat changed. Refresh the file to see its symbols.";
const REFUSED: &str = "Reading this file for a symbol lookup was not approved.";

#[derive(Clone)]
pub(super) struct Owner {
    pub(super) runtime: Weak<Runtime>,
    pub(super) session: SessionOwner,
    pub(super) runner: Weak<AgentRunner>,
    pub(super) document: u64,
}

impl Owner {
    fn capture(app: &AppRuntime, state: &Inner, path: &str, workspace: &str) -> Option<Self> {
        let owner = Self::displayed(app, state, workspace)?;
        displayable_path(workspace, path).then_some(owner)
    }

    pub(super) fn displayed(app: &AppRuntime, state: &Inner, workspace: &str) -> Option<Self> {
        let runtime = state.runtime.as_ref()?;
        let runner = state.runner.as_ref()?;
        let row = state.session.as_ref()?;
        if runtime.workspace_key != workspace
            || row.workspace_path != workspace
            || row.parent_id.is_some()
            || runner.config().session_id != row.id
            || runner.config().workspace_root != runtime.workspace_root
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

    fn outlines(&self, path: &str) -> bool {
        visible_path(path)
            && self.runtime.upgrade().is_some_and(|runtime| {
                runtime.loaded.config.lsp.navigation_enabled
                    && runtime.loaded.config.lsp.route(Path::new(path)).is_some()
            })
            && self
                .runner
                .upgrade()
                .is_some_and(|runner| runner.config().tools.iter().any(|t| t.name() == "lsp"))
    }

    pub(super) fn matches(&self, state: &Inner) -> bool {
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
    definitions: Option<definitions::Batch>,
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
            definitions: None,
        });
    }

    fn get(&mut self, ticket: Uuid, path: &str, workspace: &str) -> Result<&mut Issued, String> {
        self.0
            .iter_mut()
            .find(|item| {
                item.proof.ticket == ticket
                    && item.proof.path == path
                    && item.proof.owner.session.workspace == workspace
            })
            .ok_or_else(|| CHANGED.to_owned())
    }
}

fn viewer_path(workspace: &str, path: &str) -> bool {
    visible_path(path) && displayable_path(workspace, path)
}

pub(super) fn displayable_path(workspace: &str, path: &str) -> bool {
    if !super::review_export::context::visible_name(path)
        || workspace.encode_utf16().count() + 1 + path.encode_utf16().count() > 8192
        || workspace
            .chars()
            .chain(path.chars())
            .any(|ch| ch.is_control() || super::format_control(ch))
    {
        return false;
    }
    // A valid Unix name can be a device alias on a Windows workspace.
    let windows = workspace.starts_with("//") || workspace.as_bytes().get(1) == Some(&b':');
    !windows
        || !path.split('/').any(|name| {
            let lower = name.to_ascii_lowercase();
            let stem = lower.split('.').next().unwrap_or_default().trim_end();
            name.contains(['<', '>', '|', '"', '?', '*'])
                || stem
                    .strip_prefix("com")
                    .or_else(|| stem.strip_prefix("lpt"))
                    .is_some_and(|end| matches!(end, "¹" | "²" | "³"))
        })
}

fn eligible(file: &WorkspaceFileContent, path: &str) -> bool {
    file.path == path
        && !file.truncated
        && !file.binary
        && file.office.is_none()
        && !file.content.is_empty()
        && !file.content.contains('\0')
        && file.content.len() <= MAX_READ_BYTES
        && file.size == file.content.len() as u64
}

impl Proof {
    /// Fresh project settings can veto an older approval. An edit to either
    /// the effective server or the read rules requires a runtime refresh.
    fn permitted(
        &self,
        runtime: &Runtime,
        runner: &AgentRunner,
        root: &Path,
        path: &str,
    ) -> Option<()> {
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
            if filter.selection_blocked(&runtime.workspace_root.join(path), &root.join(path))
                || Path::new(path).ancestors().any(|part| {
                    let part = if part.as_os_str().is_empty() {
                        ".".into()
                    } else {
                        normalize_path(part)
                    };
                    policy.is_explicitly_denied(PermissionAction::Read, &part)
                })
            {
                return None;
            }
        }
        Some(())
    }

    async fn verify(self: &Arc<Self>, app: &AppRuntime) -> Result<(PathBuf, String), String> {
        let (path, file) = self.verify_file(app).await?;
        Ok((path, file.content))
    }

    async fn verify_file(
        self: &Arc<Self>,
        app: &AppRuntime,
    ) -> Result<(PathBuf, WorkspaceFileContent), String> {
        self.guarded(app, &self.path, |proof, root, path| {
            let exact = || visible_file(root, path).as_ref() == Some(&proof.stamp);
            if !exact() {
                return Err(CHANGED.into());
            }
            let file = read_file(root, path).map_err(|_| CHANGED)?;
            if !eligible(&file, path)
                || blake3::hash(file.content.as_bytes()) != proof.digest
                || !exact()
            {
                return Err(CHANGED.into());
            }
            Ok((root.join(path), file))
        })
        .await
    }

    /// Both pre-approval metadata checks and approved reads run off the UI
    /// thread, inside the same workspace, session and policy boundary.
    async fn guarded<T: Send + 'static>(
        self: &Arc<Self>,
        app: &AppRuntime,
        path: &str,
        read: impl FnOnce(&Self, &Path, &str) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let proof = self.clone();
        let handle = app.handle.upgrade().ok_or(CHANGED)?;
        let result = app
            .read_preview(
                path,
                Some(&self.owner.session.workspace),
                move |workspace, path| {
                    let runtime = proof.owner.runtime.upgrade().ok_or(CHANGED)?;
                    let runner = proof.owner.runner.upgrade().ok_or(CHANGED)?;
                    proof.owner.check(&handle, &handle.inner.blocking_lock())?;
                    proof.owner.session.read(&runtime).map_err(|_| CHANGED)?;
                    if !proof.root.current(&runtime) {
                        return Err(CHANGED.into());
                    }
                    let root = workspace.canonicalize().map_err(|_| CHANGED)?;
                    proof
                        .permitted(&runtime, &runner, &root, path)
                        .ok_or(REFUSED)?;
                    read(&proof, &root, path)
                },
            )
            .await?;
        self.owner.check(app, &*app.inner.lock().await)?;
        Ok(result)
    }

    async fn ask(&self, path: &str, description: &str) -> Result<bool, String> {
        let runtime = self.owner.runtime.upgrade().ok_or(CHANGED)?;
        let runner = self.owner.runner.upgrade().ok_or(CHANGED)?;
        let permission = PermissionRequest {
            id: Uuid::new_v4(),
            session_id: self.owner.session.id,
            action: PermissionAction::Read,
            target: normalize_path(&runtime.workspace_root.join(path)),
            description: Some(description.to_owned()),
        };
        let decision = runner
            .config()
            .permission_requester
            .request(permission)
            .await;
        Ok(matches!(
            decision,
            Ok(PermissionDecision::Allow | PermissionDecision::AllowAlways)
        ))
    }

    async fn request(self: &Arc<Self>, app: &AppRuntime) -> Result<DocumentOutline, String> {
        // Check for a changed file before displaying any approval dialog.
        self.verify(app).await?;
        if !self.ask(&self.path, "Send the displayed source to its configured local language server to list symbols.").await? {
            return Err(REFUSED.into());
        }
        let runtime = self.owner.runtime.upgrade().ok_or(CHANGED)?;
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
        let (mut file, proof, copy) = self
            .read_preview(path, Some(workspace), move |root, raw| {
                let before = owner.as_ref().and_then(|owner| {
                    let runtime = owner.runtime.upgrade()?;
                    let tree = TreeOwner::capture(&runtime)?;
                    let physical = root.canonicalize().ok()?;
                    let stamp = visible_file(&physical, raw)?;
                    let modified = file_copy::modified(&physical, raw);
                    Some((tree, physical, stamp, modified))
                });
                let (file, digest) = crate::workspace_files::read_preview(root, raw, |bytes| {
                    before.as_ref().map(|_| file_copy::Fingerprint::of(bytes))
                })?;
                let valid =
                    owner
                        .zip(before)
                        .and_then(|(owner, (tree, physical, stamp, modified))| {
                            if file.path != raw
                                || !tree.current(&owner.runtime.upgrade()?)
                                || visible_file(&physical, raw)? != stamp
                            {
                                return None;
                            }
                            Some((owner, tree, physical, stamp, modified))
                        });
                let Some((owner, tree, physical, stamp, modified)) = valid else {
                    return Ok((file, None, None));
                };
                let copy = modified
                    .zip(digest)
                    .filter(|(time, _)| file_copy::modified(&physical, raw) == Some(*time))
                    .and_then(|(time, digest)| {
                        file_copy::Proof::new(&owner, &tree, &physical, &stamp, &file, time, digest)
                    });
                let outline = (eligible(&file, raw) && owner.outlines(raw)).then(|| Proof {
                    ticket: Uuid::new_v4(),
                    owner,
                    path: raw.to_owned(),
                    root: tree,
                    stamp,
                    digest: blake3::hash(file.content.as_bytes()),
                });
                Ok((file, outline, copy))
            })
            .await?;
        let mut state = self.inner.lock().await;
        if let Some(proof) = proof.filter(|p| p.owner.check(self, &state).is_ok()) {
            file.outline_ticket = Some(proof.ticket);
            state.outlines.issue(proof);
        }
        if let Some(copy) = copy.filter(|p| p.current(self, &state)) {
            file.copy_ticket = Some(state.copies.issue(copy));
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
        let (mut lookup, ()) = self
            .viewer_lookup(ticket, path, workspace, request, |item| {
                Ok((item.lifetime.subscribe(), ()))
            })
            .await?;
        let source = lookup.source.clone();
        let result = lookup.run(source.request(self)).await?;
        lookup.finish(self).await.map(|_| result)
    }

    async fn viewer_lookup<T>(
        &self,
        ticket: Uuid,
        path: &str,
        workspace: &str,
        request: SearchRequest,
        lease: impl FnOnce(&mut Issued) -> Result<(watch::Receiver<()>, T), String>,
    ) -> Result<(Lookup, T), String> {
        let task = self.outline_requests.start(Some(("main", request)))?;
        let mut state = self.inner.lock().await;
        task.check()?;
        let item = state.outlines.get(ticket, path, workspace)?;
        let source = item.proof.clone();
        let (lifetime, token) = lease(item)?;
        let epoch = self.file_search_epoch.subscribe();
        source.owner.check(self, &state)?;
        Ok((
            Lookup {
                source,
                task,
                lifetime,
                epoch,
            },
            token,
        ))
    }
}

struct Lookup {
    source: Arc<Proof>,
    task: SearchTask,
    lifetime: watch::Receiver<()>,
    epoch: watch::Receiver<()>,
}

impl Lookup {
    async fn run<T>(
        &mut self,
        work: impl std::future::Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        tokio::select! {
            biased;
            _=self.task.cancelled()=>Err(CHANGED.into()),
            _=self.lifetime.changed()=>Err(CHANGED.into()),
            _=self.epoch.changed()=>Err(CHANGED.into()),
            result=async{
                let _permit=SLOTS.acquire().await.map_err(|_|CHANGED)?;
                work.await
            }=>result,
        }
    }

    // Hold the registry lock through publication. A replaced batch, evicted
    // preview or closed window can never repopulate an obsolete set of IDs.
    async fn finish<'a>(
        &self,
        app: &'a AppRuntime,
    ) -> Result<tokio::sync::MutexGuard<'a, Inner>, String> {
        let state = app.inner.lock().await;
        self.task.check()?;
        if self.lifetime.has_changed().unwrap_or(true) || self.epoch.has_changed().unwrap_or(true) {
            return Err(CHANGED.into());
        }
        self.source.owner.check(app, &state)?;
        Ok(state)
    }
}

#[cfg(test)]
mod tests;
