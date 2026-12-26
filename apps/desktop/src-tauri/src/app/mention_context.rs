//! Explicit attachment review from a workspace suggestion. Inserting a
//! mention is ordinary text editing and never invokes these commands.
//! Retain proof of the file and owner, never a copy of the source body.

use super::{
    local_context::{Owner, PickedContext},
    review_export::context::{visible_file, visible_path},
    AgentMode, AgentRunner, AppRuntime, EffortTarget, Inner, Runtime, Uuid, DEFAULT_AGENT_ID,
};
use crate::workspace_files::TreeOwner;
use opencode_core::{
    normalize_path,
    permission::engine::{PermissionEngine, PermissionMode},
    PermissionAction, PermissionDecision, PermissionRequest, PermissionRequester,
};
use opencode_integrations::{
    config::{load_config, load_custom_agents},
    env_secrets::EnvSecretStore,
};
use opencode_tools::path_guard::DenyFilter;
use opencode_tui::{
    local_context::{LocalContext, MAX_CONTEXT_BYTES},
    runtime::aside::Guard,
};
use std::{
    path::Path,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

const STALE: &str = "The file or chat changed. Review it again.";
const UNAVAILABLE: &str = "Choose a visible workspace text file.";
const DENIED: &str = "Read denied or canceled. No text was attached.";
const PRIVATE: &str = "This selection contains protected or unsupported text.";
const LIMIT: &str = "Choose a file up to 64 KiB or specify a line range.";
const RANGE: &str = "Choose up to 200 lines and 16 KiB from a file up to 1 MiB.";
const TTL: Duration = Duration::from_secs(300);

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    workspace: String,
    session_id: Option<Uuid>,
    path: String,
    lines: Option<String>,
}

#[derive(serde::Serialize)]
pub(crate) struct Preview {
    ticket: Uuid,
    path: String,
    lines: Option<String>,
    file: PickedContext,
}

struct Selection {
    owner: Arc<Owner>,
    root: Arc<TreeOwner>,
    runner: Option<Weak<AgentRunner>>,
    mode: AgentMode,
    chat: EffortTarget,
    target: Target,
}

pub(super) struct Review {
    selection: Arc<Selection>,
    ticket: Uuid,
    expires: Instant,
    file: Arc<Identity>,
    digest: blake3::Hash,
}

#[derive(PartialEq, Eq)]
struct Identity {
    stamp: String,
    size: u64,
    modified: std::time::SystemTime,
}

impl Review {
    pub(super) fn current(&self, state: &Inner) -> bool {
        Instant::now() < self.expires && self.selection.current(state)
    }
}

impl Selection {
    fn current(&self, state: &Inner) -> bool {
        self.owner.owns(state)
            && state.mode == self.mode
            && self.chat.agent == state.agent
            && self.chat.ensure_idle(state).is_ok()
            && match (&self.runner, &state.runner) {
                (Some(expected), Some(runner)) => {
                    expected.ptr_eq(&Arc::downgrade(runner))
                        && !runner.is_cancelled()
                        && Some(runner.session_id()) == self.chat.session_id
                }
                (None, None) => {
                    self.chat.session_id.is_none() && self.chat.agent == DEFAULT_AGENT_ID
                }
                _ => false,
            }
    }

    fn check(&self, app: &AppRuntime, state: &Inner) -> Result<(), &'static str> {
        let runtime = state.runtime.as_ref().ok_or(STALE)?;
        self.owner.check(state, app).map_err(|_| STALE)?;
        if !self.current(state)
            || !self.chat.owns_paired_prompt(self.mode, state, runtime)
            || !self.root.current(runtime)
        {
            return Err(STALE);
        }
        if let Some(row) = &state.session {
            let owners = runtime
                .repository
                .unarchived_session_owners(&[row.id], false)
                .map_err(|_| STALE)?;
            if !matches!(owners.as_slice(),[(id,workspace,created)] if *id==row.id && workspace==&row.workspace_path && *created==row.created_at)
            {
                return Err(STALE);
            }
        }
        Ok(())
    }

    // Recheck both the live agent and freshly loaded restrictions in
    // case another client changed the project while the dialog was up.
    fn permitted(&self, runtime: &Runtime, root: &Path) -> Result<Guard, &'static str> {
        let loaded = &runtime.loaded;
        let paths = &loaded.paths;
        let path = &self.target.path;
        if paths
            .project_config
            .symlink_metadata()
            .is_ok_and(|meta| !meta.is_file())
            || !load_config(paths).is_ok_and(|current| current == loaded.config)
            || !load_custom_agents(paths)
                .is_ok_and(|current| current.agents == loaded.custom_agents)
        {
            return Err(STALE);
        }
        let approvals = runtime
            .repository
            .list_approvals(&runtime.workspace_key)
            .map_err(|_| DENIED)?;
        let configured = loaded
            .config
            .permission_rules()
            .iter()
            .cloned()
            .chain(approvals.iter().map(|r| r.to_rule()));
        let fresh = PermissionEngine::new(
            runtime.events.clone(),
            configured,
            PermissionMode::NonInteractive,
        )
        .map_err(|_| DENIED)?;
        let mut policies: Vec<Arc<dyn PermissionRequester>> =
            vec![Arc::new(fresh), runtime.permission_requester.clone()];
        if let Some(owner) = &self.runner {
            let runner = owner.upgrade().ok_or(STALE)?;
            if runner.config().workspace_root != runtime.workspace_root {
                return Err(STALE);
            }
            policies.push(runner.config().permission_requester.clone());
        }
        let logical = &runtime.workspace_root;
        for policy in policies {
            if policy.is_explicitly_denied(PermissionAction::Read, ".")
                || policy.is_explicitly_denied(PermissionAction::Glob, ".")
                || DenyFilter::for_workspace(policy, PermissionAction::Glob, logical)
                    .map_err(|_| DENIED)?
                    .selection_blocked(&logical.join(path), &root.join(path))
            {
                return Err(DENIED);
            }
        }
        let guard = Guard::new(runtime, &EnvSecretStore::from_paths(paths)).map_err(|_| PRIVATE)?;
        if !guard.allows_attachment(path)
            || !guard.allows_attachment(&normalize_path(&logical.join(path)))
        {
            return Err(PRIVATE);
        }
        Ok(guard)
    }

    async fn guarded<T: Send + 'static>(
        self: &Arc<Self>,
        app: &AppRuntime,
        check: impl FnOnce(&Self, &Path, &Guard) -> Result<T, &'static str> + Send + 'static,
    ) -> Result<T, String> {
        let selected = Arc::clone(self);
        let handle = app.handle.upgrade().ok_or(STALE)?;
        // Use the viewer's bounded worker pool and workspace generation.
        // Only static refusal messages leave the closure.
        let result = app
            .read_preview(
                &self.target.path,
                Some(&self.target.workspace),
                move |root, _| {
                    let runtime = {
                        let state = handle.inner.blocking_lock();
                        selected.check(&handle, &state)?;
                        state.runtime.clone().ok_or(STALE)?
                    };
                    let physical = root.canonicalize().map_err(|_| STALE)?;
                    let guard = selected.permitted(&runtime, &physical)?;
                    let value = check(&selected, &physical, &guard);
                    if value.is_ok() && guard != selected.permitted(&runtime, &physical)? {
                        return Err(STALE.to_owned());
                    }
                    Ok(value)
                },
            )
            .await
            .map_err(|e| match e.as_str() {
                DENIED => DENIED,
                PRIVATE => PRIVATE,
                _ => STALE,
            })??;
        self.check(app, &*app.inner.lock().await)?;
        Ok(result)
    }

    fn identity(&self, root: &Path) -> Result<Identity, &'static str> {
        let path = &self.target.path;
        let stamp = visible_file(root, path).ok_or(UNAVAILABLE)?;
        let meta = root.join(path).symlink_metadata().map_err(|_| STALE)?;
        if self.target.lines.is_none() && meta.len() > 64 * 1024 {
            return Err(LIMIT);
        }
        if meta.len() > MAX_CONTEXT_BYTES as u64 {
            return Err(RANGE);
        }
        Ok(Identity {
            stamp,
            size: meta.len(),
            modified: meta.modified().map_err(|_| STALE)?,
        })
    }

    async fn authorize(&self, app: &AppRuntime, runtime: &Runtime) -> Result<(), &'static str> {
        let Some(weak) = &self.runner else {
            // A new, empty composer has no session permission queue.
            // The user's explicit file selection grants this preview only.
            // Fresh workspace vetoes still apply before and after the read.
            return self.chat.session_id.is_none().then_some(()).ok_or(STALE);
        };
        let runner = weak.upgrade().ok_or(STALE)?;
        let request = PermissionRequest {
            id: Uuid::new_v4(),
            session_id: runner.session_id(),
            action: PermissionAction::Read,
            target: normalize_path(&runtime.workspace_root.join(&self.target.path)),
            description: Some("Preview the selected workspace file for a chat attachment.".into()),
        };
        let pending = runner.config().permission_requester.request(request);
        tokio::pin!(pending);
        let timeout = tokio::time::sleep(TTL);
        tokio::pin!(timeout);
        loop {
            tokio::select! {
                decision=&mut pending => return match decision {
                    Ok(PermissionDecision::Allow|PermissionDecision::AllowAlways)=>Ok(()),
                    _=>Err(DENIED),
                },
                _=&mut timeout=>return Err(STALE),
                _=tokio::time::sleep(Duration::from_millis(250))=>{
                    let state=app.inner.lock().await;
                    if !self.current(&state) || self.owner.document()!=app.review_window.load(std::sync::atomic::Ordering::Acquire){return Err(STALE)}
                }
            }
        }
    }

    async fn read(
        self: &Arc<Self>,
        app: &AppRuntime,
        file: Arc<Identity>,
    ) -> Result<(blake3::Hash, PickedContext), String> {
        self.guarded(app, move |selection, root, guard| {
            let exact = || selection.identity(root).is_ok_and(|meta| meta == *file);
            if !exact() {
                return Err(STALE);
            }
            let path = Path::new(&selection.target.path);
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or(UNAVAILABLE)?;
            let bytes = opencode_storage::guarded_file::read_regular_prefix(
                root,
                path,
                file.size as usize + 1,
            )
            .ok_or(UNAVAILABLE)?;
            if bytes.len() as u64 != file.size || !exact() {
                return Err(STALE);
            }
            let digest = blake3::hash(&bytes);
            let text = String::from_utf8(bytes).map_err(|_| PRIVATE)?;
            let excerpt =
                LocalContext::reviewed_text(name, text, selection.target.lines.as_deref(), guard)?;
            Ok((digest, excerpt.into()))
        })
        .await
    }
}

impl AppRuntime {
    pub(crate) async fn preview_workspace_context(
        &self,
        target: Target,
    ) -> Result<Preview, String> {
        if !visible_path(&target.path)
            || target.path.contains('#')
            || !super::file_outline::displayable_path(&target.workspace, &target.path)
        {
            return Err(UNAVAILABLE.into());
        }
        if target
            .lines
            .as_ref()
            .is_some_and(|lines| !LocalContext::valid_review_lines(lines))
        {
            return Err(RANGE.into());
        }
        let owner = self
            .claim_picker(&target.workspace, target.session_id)
            .await
            .map_err(|_| STALE)?;
        let (runtime, selection) = {
            let mut state = self.inner.lock().await;
            let runtime = state.runtime.clone().ok_or(STALE)?;
            state.check_local_root(&runtime).map_err(|_| STALE)?;
            let selection = Arc::new(Selection {
                owner,
                root: TreeOwner::capture(&runtime).ok_or(STALE)?,
                runner: state.runner.as_ref().map(Arc::downgrade),
                mode: state.mode,
                chat: EffortTarget::current(
                    &state,
                    &runtime,
                    runtime.effective_model_for_agent(&state.agent).id,
                ),
                target,
            });
            selection.check(self, &state)?;
            state.mention_context = None;
            (runtime, selection)
        };
        let identity = Arc::new(
            selection
                .guarded(self, |s, root, _| s.identity(root))
                .await?,
        );
        selection.authorize(self, &runtime).await?;
        let (digest, file) = selection.read(self, identity.clone()).await?;
        let mut state = self.inner.lock().await;
        selection.check(self, &state)?;
        let preview = Preview {
            ticket: Uuid::new_v4(),
            path: selection.target.path.clone(),
            lines: selection.target.lines.clone(),
            file,
        };
        // A displayed review must not occupy the native file picker slot.
        // The review itself is invalidated on chat and document changes.
        state.context_picker = Weak::new();
        state.mention_context = Some(Review {
            ticket: preview.ticket,
            selection,
            expires: Instant::now().checked_add(TTL).ok_or(STALE)?,
            file: identity,
            digest,
        });
        Ok(preview)
    }

    pub(crate) async fn attach_workspace_context(
        &self,
        ticket: Uuid,
    ) -> Result<PickedContext, String> {
        let review = {
            let mut state = self.inner.lock().await;
            if state.context_picker.strong_count() != 0 {
                return Err(STALE.into());
            }
            let review = state
                .mention_context
                .take_if(|r| r.ticket == ticket)
                .ok_or(STALE)?;
            if !review.current(&state) {
                return Err(STALE.into());
            }
            review.selection.check(self, &state)?;
            state.context_picker = Arc::downgrade(&review.selection.owner);
            review
        };
        let (digest, file) = review.selection.read(self, review.file.clone()).await?;
        if digest != review.digest || Instant::now() >= review.expires {
            return Err(STALE.into());
        }
        Ok(file)
    }

    pub(crate) async fn discard_workspace_context(&self, ticket: Uuid) {
        self.inner
            .lock()
            .await
            .mention_context
            .take_if(|r| r.ticket == ticket);
    }
}

#[cfg(test)]
mod tests;
