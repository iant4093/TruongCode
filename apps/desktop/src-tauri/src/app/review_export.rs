//! Source-aware reviews and one-shot patch saves. Only the main workbench
//! can obtain an export ticket. A ticket stores identities and a digest,
//! never patch bytes, and never retains a retired runtime.

use std::{
    path::Path,
    sync::{atomic::Ordering, Arc, Weak},
};

use super::{AgentRunner, AppRuntime, Inner, Runtime, SessionRecord, SessionReview, Uuid};
use crate::{
    dto::ReviewPatchExport,
    file_identity::stamp,
    review_patch::{
        assemble_review_patch, resolve_patch_path, write_review_patch_guarded, ReviewPatch,
    },
    worktrees::WorkspaceDirectory,
};
use opencode_storage::review::ReviewSource;
use opencode_tui::cli::committed;

pub(super) mod context;
pub(crate) use context::ContextReply;
mod image;
mod paging;
pub(crate) use image::{ImageReply, IMAGE_UNAVAILABLE};
pub(crate) use paging::Direction;

const CHANGED: &str = "The review changed. Refresh Review and try again.";
pub(crate) const FOLDER_CHANGED: &str =
    "This folder is unavailable. Refresh Review and choose an untracked folder in this project.";

#[derive(serde::Serialize)]
pub struct Reply {
    #[serde(flatten)]
    pub(super) review: SessionReview,
    #[serde(skip_serializing_if = "Option::is_none")]
    review_ticket: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    page: Option<paging::Page>,
}

impl From<SessionReview> for Reply {
    fn from(review: SessionReview) -> Self {
        Self {
            review,
            review_ticket: None,
            page: None,
        }
    }
}

// All is an explicit choice. Missing, malformed and unknown file selectors
// must never silently turn a single-file export into a review-wide export.
#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Scope {
    All {},
    File { path: String },
}

impl Scope {
    fn path(&self) -> Option<&str> {
        match self {
            Self::All {} => None,
            Self::File { path } => Some(path),
        }
    }
}

#[derive(Default)]
pub(super) struct Slot {
    request: Uuid,
    loaded: Option<Arc<Approved>>,
    reservation: Uuid,
    // Set only after preflight. Taken exactly once on cancellation or save.
    scope: Option<Scope>,
}

struct Approved {
    plan: Plan,
    continuation: paging::Continuation,
    digest: blake3::Hash,
    context_paths: std::collections::HashSet<blake3::Hash>,
    committed_paths: std::collections::HashSet<blake3::Hash>,
    images: image::Images,
}

fn digest(review: &SessionReview) -> Result<blake3::Hash, String> {
    let mut hasher = blake3::Hasher::new();
    serde_json::to_writer(&mut hasher, review).map_err(|_| CHANGED)?;
    Ok(hasher.finalize())
}

type Chat = (Uuid, i64);

fn identity(session: &SessionRecord) -> Chat {
    (session.id, session.created_at)
}

// A moved branch can have exactly the same patch. Retain its native
// checkout and commit identities separately from the wire digest.
struct Comparison {
    agent: Option<String>,
    live_rules: Vec<opencode_core::PermissionRule>,
    receipt: std::sync::OnceLock<committed::Receipt>,
}

struct Working {
    paths: opencode_integrations::config::ConfigPaths,
    agent: Option<String>,
    live_rules: Vec<opencode_core::PermissionRule>,
    receipt: std::sync::OnceLock<committed::WorkingReceipt>,
}

fn agent(runtime: &Runtime, target: Option<Chat>) -> Result<Option<String>, String> {
    owner_agent(runtime, target, &runtime.workspace_key)
}

fn owner_agent(
    runtime: &Runtime,
    target: Option<Chat>,
    workspace: &str,
) -> Result<Option<String>, String> {
    let Some((id, created)) = target else {
        return Ok(None);
    };
    let (current, name) =
        committed::owner(&runtime.repository, workspace, id).map_err(|_| CHANGED)?;
    if current != created {
        return Err(CHANGED.into());
    }
    Ok(name)
}

#[derive(Clone)]
struct Plan {
    position: paging::Position,
    runtime: Weak<Runtime>,
    runner: Option<Weak<AgentRunner>>,
    document: u64,
    displayed: Option<Chat>,
    target: Option<Chat>,
    workspace: String,
    directory: String,
    marker: Option<String>,
    source: ReviewSource,
    base: Option<String>,
    ignore_whitespace: bool,
    request: Option<Uuid>,
    comparison: Option<Arc<Comparison>>,
    working: Option<Arc<Working>>,
}

fn git_marker(root: &Path, source: ReviewSource) -> Result<Option<String>, String> {
    // Session snapshots also work without a Git repository.
    if source == ReviewSource::Session {
        return Ok(None);
    }
    let path = root.join(".git");
    match path.symlink_metadata() {
        Ok(_) => stamp(&path, false, true)
            .map(Some)
            .ok_or_else(|| CHANGED.into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(CHANGED.into()),
    }
}

impl Plan {
    async fn capture(
        app: &AppRuntime,
        source: &str,
        base: Option<&str>,
        session_id: Option<&str>,
        ignore_whitespace: bool,
        expected_workspace: Option<&str>,
    ) -> Result<Self, String> {
        let source = match source.trim() {
            "session" => ReviewSource::Session,
            "uncommitted" => ReviewSource::Uncommitted,
            "branch" => ReviewSource::Branch,
            "committed" => ReviewSource::Committed,
            other => {
                return Err(format!(
                    "invalid review source `{other}` (expected session, uncommitted, branch or committed)"
                ))
            }
        };
        let compares_base = matches!(source, ReviewSource::Branch | ReviewSource::Committed);
        if source == ReviewSource::Session && ignore_whitespace {
            return Err(
                "Ignore whitespace applies to Uncommitted, Branch and Committed reviews.".into(),
            );
        }
        let requested = session_id
            .map(|raw| {
                Uuid::parse_str(raw.trim()).map_err(|err| {
                    if compares_base {
                        CHANGED.to_owned()
                    } else {
                        format!("invalid session id `{raw}`: {err}")
                    }
                })
            })
            .transpose()?;
        let document = app.review_window.load(Ordering::Acquire);
        let (runtime, runner, displayed, request) = {
            let mut state = app.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".into());
            }
            if state.transitioning || state.display_switching {
                return Err(CHANGED.into());
            }
            let runtime = state
                .runtime
                .clone()
                .ok_or_else(|| state.unavailable_error())?;
            let displayed = state.session.as_ref().map(identity);
            if source != ReviewSource::Session {
                state.check_local_root(&runtime).map_err(|_| CHANGED)?;
            }
            if compares_base && requested.is_some() && requested != displayed.map(|chat| chat.0) {
                return Err(CHANGED.into());
            }
            let request = if let Some(expected) = expected_workspace {
                if expected.is_empty()
                    || runtime.workspace_key != expected
                    || requested != displayed.map(|chat| chat.0)
                    || app.review_window.load(Ordering::Acquire) != document
                {
                    return Err(CHANGED.into());
                }
                // Invalidate an old save before the next read begins. An
                // earlier response must never replace a newer ticket.
                let id = Uuid::new_v4();
                state.review_export = Slot {
                    request: id,
                    ..Default::default()
                };
                Some(id)
            } else {
                None
            };
            (
                runtime,
                state.runner.as_ref().map(Arc::downgrade),
                displayed,
                request,
            )
        };
        let id = requested.or_else(|| displayed.map(|chat| chat.0));
        if source == ReviewSource::Session && id.is_none() {
            return Err("no active session to review".into());
        }
        let mut workspace = runtime.workspace_key.clone();
        let mut target = displayed;
        if let Some(id) = id.filter(|id| Some(*id) != displayed.map(|chat| chat.0)) {
            // Only the explicit legacy Git route may intentionally address
            // another project's chat. Never follow a moved displayed chat.
            let row = runtime
                .repository
                .get_session(id)
                .map_err(|_| CHANGED)?
                .ok_or_else(|| format!("session `{id}` was not found"))?;
            if source == ReviewSource::Session && row.workspace_path != workspace {
                return Err(format!("session `{id}` belongs to a different workspace"));
            }
            target = Some(identity(&row));
            workspace = row.workspace_path;
        }
        let comparison = if compares_base {
            Some(Arc::new(Comparison {
                agent: agent(&runtime, target)?,
                live_rules: runtime.permission_engine.rules(),
                receipt: std::sync::OnceLock::new(),
            }))
        } else {
            None
        };
        let root = Path::new(&workspace);
        let working = if source == ReviewSource::Uncommitted {
            // Legacy read-only requests may target another session's
            // repository. Never use the current project's rules in place
            // of the selected project's own config and agent restrictions.
            let canonical =
                opencode_tui::runtime::canonicalize_workspace(root).map_err(|_| CHANGED)?;
            if opencode_core::normalize_path(&canonical) != workspace {
                return Err(CHANGED.into());
            }
            Some(Arc::new(Working {
                paths: super::relocated_paths(&runtime.loaded.paths, &canonical),
                agent: owner_agent(&runtime, target, &workspace)?,
                live_rules: runtime.permission_engine.rules(),
                receipt: std::sync::OnceLock::new(),
            }))
        } else {
            None
        };
        Ok(Self {
            position: Default::default(),
            comparison,
            working,
            runtime: Arc::downgrade(&runtime),
            runner,
            document,
            displayed,
            target,
            directory: stamp(root, true, true).ok_or(CHANGED)?,
            marker: git_marker(root, source)?,
            workspace,
            source,
            base: base.filter(|_| compares_base).map(str::to_owned),
            ignore_whitespace,
            request,
        })
    }

    fn valid_display(&self, app: &AppRuntime, state: &Inner) -> Result<(), String> {
        if state.retired
            || state.transitioning
            || state.display_switching
            || state.runtime.as_ref().map(Arc::as_ptr) != Some(self.runtime.as_ptr())
            || state.runner.as_ref().map(Arc::as_ptr) != self.runner.as_ref().map(Weak::as_ptr)
            || state.session.as_ref().map(identity) != self.displayed
            || self.document != app.review_window.load(Ordering::Acquire)
            || self
                .request
                .is_some_and(|id| id != state.review_export.request)
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    fn valid_source(&self, runtime: &Runtime) -> Result<(), String> {
        let root = Path::new(&self.workspace);
        if stamp(root, true, true).as_ref() != Some(&self.directory)
            || git_marker(root, self.source)? != self.marker
        {
            return Err(CHANGED.into());
        }
        if let Some(comparison) = &self.comparison {
            if comparison.agent != agent(runtime, self.target)?
                || comparison.live_rules != runtime.permission_engine.rules()
                || comparison.receipt.get().is_some_and(|receipt| {
                    !receipt.current(&runtime.loaded.paths, comparison.agent.as_deref())
                })
            {
                return Err(CHANGED.into());
            }
        } else if let Some(working) = &self.working {
            if working.agent != owner_agent(runtime, self.target, &self.workspace)?
                || working.live_rules != runtime.permission_engine.rules()
                || working.receipt.get().is_some_and(|receipt| {
                    !receipt.current(&working.paths, working.agent.as_deref())
                })
            {
                return Err(CHANGED.into());
            }
        } else if let Some(target) = self.target {
            let current = runtime
                .repository
                .get_session(target.0)
                .ok()
                .flatten()
                .is_some_and(|row| {
                    identity(&row) == target && row.workspace_path == self.workspace
                });
            if !current {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }

    fn policies(
        &self,
        runtime: &Runtime,
    ) -> Result<Vec<Arc<dyn opencode_core::PermissionRequester>>, String> {
        let mut policies: Vec<Arc<dyn opencode_core::PermissionRequester>> =
            vec![runtime.permission_engine.clone()];
        if let Some(runner) = &self.runner {
            policies.push(
                runner
                    .upgrade()
                    .ok_or(CHANGED)?
                    .config()
                    .permission_requester
                    .clone(),
            );
        }
        Ok(policies)
    }

    async fn read(&self, app: &AppRuntime) -> Result<SessionReview, String> {
        let runtime = self.runtime.upgrade().ok_or(CHANGED)?;
        self.valid_display(app, &*app.inner.lock().await)?;
        let pin = WorkspaceDirectory::open(Path::new(&self.workspace)).map_err(|_| CHANGED)?;
        self.valid_source(&runtime)?;
        self.valid_display(app, &*app.inner.lock().await)?;
        let id = self.target.map_or_else(Uuid::nil, |chat| chat.0);
        let after = self.position.after().cloned();
        let review = if self.source == ReviewSource::Session {
            let (session, created_at) = self.target.ok_or(CHANGED)?;
            runtime
                .snapshot_manager
                .review_displayed_session_page(session, created_at, after)
                .await
                .map_err(|_| CHANGED.to_owned())
        } else if let Some(comparison) = self.comparison.clone() {
            let policies = self.policies(&runtime)?;
            let branch = self.source == ReviewSource::Branch;
            let runtime = runtime.clone();
            let base = self.base.clone();
            let ignore_whitespace = self.ignore_whitespace;
            tokio::task::spawn_blocking(move || {
                let compare = if branch {
                    committed::read_branch
                } else {
                    committed::read
                };
                let (review, receipt) = compare(
                    &runtime.loaded.paths,
                    id,
                    base.as_deref(),
                    opencode_storage::git_review::GitReviewOptions { ignore_whitespace }
                        .page(after.as_ref()),
                    comparison.agent.as_deref(),
                    runtime.events.clone(),
                    policies,
                )?;
                if comparison
                    .receipt
                    .get()
                    .is_some_and(|first| first != &receipt)
                {
                    return Err(CHANGED.into());
                }
                // The initial plan stays private until this read completes.
                // Every subsequent read must produce the same receipt.
                comparison.receipt.get_or_init(|| receipt);
                Ok(review)
            })
            .await
            .map_err(|_| CHANGED)?
        } else {
            let working = self.working.clone().ok_or(CHANGED)?;
            let policies = self.policies(&runtime)?;
            let ignore_whitespace = self.ignore_whitespace;
            let events = runtime.events.clone();
            tokio::task::spawn_blocking(move || {
                let (review, receipt) = committed::read_worktree(
                    &working.paths,
                    id,
                    opencode_storage::git_review::GitReviewOptions { ignore_whitespace }
                        .page(after.as_ref()),
                    working.agent.as_deref(),
                    events,
                    policies,
                )?;
                if working.receipt.get().is_some_and(|first| first != &receipt) {
                    return Err(CHANGED.into());
                }
                working.receipt.get_or_init(|| receipt);
                Ok(review)
            })
            .await
            .map_err(|_| CHANGED)?
        };
        #[cfg(test)]
        app.run_review_read_hook().await;
        if review.is_ok() && self.source != ReviewSource::Session {
            // Saved denials can change while the command is in flight.
            // Verify the original arguments without holding app locks.
            let policies = self.policies(&runtime)?;
            let comparison = self.comparison.clone();
            let working = self.working.clone();
            let allowed = tokio::task::spawn_blocking(move || match (comparison, working) {
                (Some(item), None) => item
                    .receipt
                    .get()
                    .is_some_and(|receipt| receipt.commands_permitted(&policies)),
                (None, Some(item)) => item
                    .receipt
                    .get()
                    .is_some_and(|receipt| receipt.commands_permitted(&policies)),
                _ => false,
            })
            .await
            .map_err(|_| CHANGED)?;
            if !allowed {
                return Err(CHANGED.into());
            }
        }
        if !pin.is_current() {
            return Err(CHANGED.into());
        }
        self.valid_source(&runtime)?;
        self.valid_display(app, &*app.inner.lock().await)?;
        let mut review = review?;
        // Returning to the start after changes disappear is also a partial
        // navigation result. Only a fresh review can claim full coverage.
        review.totals.truncated |= self.position.paged();
        Ok(review)
    }

    fn require_revision(&self, runtime: &Runtime) -> Result<(), String> {
        let current = if let Some(comparison) = &self.comparison {
            comparison.receipt.get().ok_or(CHANGED)?.revision_current(
                &runtime.loaded.paths,
                comparison.agent.as_deref(),
                runtime.events.clone(),
                self.policies(runtime)?,
            )
        } else if let Some(working) = &self.working {
            working.receipt.get().ok_or(CHANGED)?.revision_current(
                &working.paths,
                working.agent.as_deref(),
                runtime.events.clone(),
                self.policies(runtime)?,
            )
        } else {
            true
        };
        current.then_some(()).ok_or_else(|| CHANGED.into())
    }

    async fn save(
        &self,
        app: &AppRuntime,
        path: &str,
        patch: ReviewPatch,
        reservation: Option<Uuid>,
    ) -> Result<ReviewPatchExport, String> {
        // Disk flushes can take time on a user-selected volume. Do not block
        // a Tokio worker or reject a valid save on ordinary lock contention.
        let app = app.handle.upgrade().ok_or(CHANGED)?;
        let plan = self.clone();
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            let runtime = plan.runtime.upgrade().ok_or(CHANGED)?;
            let saved = write_review_patch_guarded(&path, &patch.text, || {
                let validate = || -> Result<_, String> {
                    let state = app.inner.blocking_lock();
                    plan.valid_display(&app, &state)?;
                    if reservation.is_some_and(|id| id != state.review_export.reservation) {
                        return Err(CHANGED.into());
                    }
                    plan.valid_source(&runtime)?;
                    Ok(state)
                };
                if plan.comparison.is_some() || plan.working.is_some() {
                    // Never hold the app lock while revalidating Git refs.
                    drop(validate()?);
                    plan.require_revision(&runtime)?;
                }
                validate()
            })?;
            Ok(ReviewPatchExport {
                path: saved.to_string_lossy().into_owned(),
                bytes: patch.text.len(),
                files: patch.files,
                binary: patch.binary,
                truncated: patch.truncated,
                skipped: patch.skipped,
            })
        })
        .await
        .map_err(|_| CHANGED)?
    }
}

impl Approved {
    async fn fresh_patch(&self, app: &AppRuntime, scope: &Scope) -> Result<ReviewPatch, String> {
        let review = self.plan.read(app).await.map_err(|_| CHANGED)?;
        if digest(&review)? != self.digest {
            return Err(CHANGED.into());
        }
        assemble_review_patch(&review.into_patch_files(), scope.path())
    }
}

impl AppRuntime {
    #[cfg(test)]
    async fn run_review_read_hook(&self) {
        let hook = self.inner.lock().await.review_read_hook.take();
        if let Some(hook) = hook {
            hook();
        }
    }

    #[cfg(test)]
    pub(crate) async fn after_review_read(&self, hook: impl FnOnce() + Send + Sync + 'static) {
        self.inner.lock().await.review_read_hook = Some(Box::new(hook));
    }

    pub(crate) async fn read_review(
        &self,
        source: &str,
        base: Option<&str>,
        session_id: Option<&str>,
        ignore_whitespace: bool,
        expected_workspace: Option<&str>,
    ) -> Result<Reply, String> {
        let plan = Plan::capture(
            self,
            source,
            base,
            session_id,
            ignore_whitespace,
            expected_workspace,
        )
        .await?;
        let review = plan.read(self).await?;
        // Image access requires the exact unfiltered command as submitted.
        // Plan capture normalizes source names and discards unrelated bases.
        let allow_images = source == "uncommitted" && base.is_none() && !ignore_whitespace;
        self.install_review(plan, review, allow_images).await
    }

    async fn install_review(
        &self,
        plan: Plan,
        review: SessionReview,
        allow_images: bool,
    ) -> Result<Reply, String> {
        let review_ticket = plan.request;
        let page = plan.position.metadata(&review, review_ticket);
        if review_ticket.is_some() {
            let digest = digest(&review)?;
            let context_paths = context::approved_paths(&review, plan.ignore_whitespace);
            let committed_paths = context::committed_paths(&review, plan.ignore_whitespace);
            let images = if allow_images && page.is_none() {
                image::approved_images(&plan, &review).await
            } else {
                Default::default()
            };
            // Detect a branch or HEAD movement after collecting the page,
            // including a same-tree commit while image approvals were read.
            if page.is_some() && (plan.comparison.is_some() || plan.working.is_some()) {
                let verify = plan.clone();
                tokio::task::spawn_blocking(move || {
                    let runtime = verify.runtime.upgrade().ok_or(CHANGED)?;
                    verify.require_revision(&runtime)
                })
                .await
                .map_err(|_| CHANGED)??;
            }
            let mut state = self.inner.lock().await;
            plan.valid_display(self, &state)?;
            state.review_export.loaded = Some(Arc::new(Approved {
                continuation: paging::Continuation::new(&review),
                plan,
                digest,
                context_paths,
                committed_paths,
                images,
            }));
        }
        Ok(Reply {
            review,
            review_ticket,
            page,
        })
    }

    /// This view supersedes any prior export or context ticket and never
    /// issues one. Its result is an untracked subset, not a project patch.
    pub(crate) async fn review_untracked_folder(
        self: &Arc<Self>,
        workspace: &str,
        session_id: Option<&str>,
        folder: String,
    ) -> Result<SessionReview, String> {
        use crate::workspace_files::TreeOwner;
        use opencode_storage::git_review::UntrackedFolder;

        let plan = Plan::capture(
            self,
            "uncommitted",
            None,
            session_id,
            false,
            Some(workspace),
        )
        .await
        .map_err(|_| FOLDER_CHANGED)?;
        let runtime = plan.runtime.upgrade().ok_or(FOLDER_CHANGED)?;
        let app = Arc::clone(self);
        let owner = plan.clone();
        #[cfg(test)]
        let hook = self.inner.lock().await.review_read_hook.take();
        let (review, pin) = tokio::task::spawn_blocking(move || {
            let display = owner.runtime.upgrade()?;
            let tree = TreeOwner::capture(&display)?;
            let current = || {
                let state = app.inner.blocking_lock();
                owner.valid_display(&app, &state).is_ok()
            };
            let agent = owner
                .runner
                .as_ref()
                .and_then(Weak::upgrade)
                .map(|runner| runner.config().permission_requester.clone());
            let session = owner.target.map_or_else(Uuid::nil, |chat| chat.0);
            owner.valid_source(&display).ok()?;
            tree.with_access(&display, agent, None, current, |allowed, shell| {
                let target =
                    UntrackedFolder::open(&display.workspace_root, &folder, allowed).ok()?;
                // WorkspaceDirectory uses conventional Windows drive and
                // UNC roots. Storage keeps its verbatim paths private.
                let pin = WorkspaceDirectory::open(&display.workspace_root.join(&folder)).ok()?;
                let review = target
                    .review(
                        session,
                        |path| allowed(path) && (path != "." || pin.is_current()),
                        shell,
                    )
                    .ok()?;
                #[cfg(test)]
                if let Some(hook) = hook {
                    hook();
                }
                target.is_direct().then_some((review, pin))
            })
        })
        .await
        .map_err(|_| FOLDER_CHANGED)?
        .ok_or(FOLDER_CHANGED)?;
        plan.valid_source(&runtime).map_err(|_| FOLDER_CHANGED)?;
        if !pin.is_current() {
            return Err(FOLDER_CHANGED.into());
        }
        plan.valid_display(self, &*self.inner.lock().await)
            .map_err(|_| FOLDER_CHANGED)?;
        Ok(review)
    }

    pub(crate) async fn prepare_review_export(
        &self,
        ticket: Uuid,
        scope: Scope,
    ) -> Result<Uuid, String> {
        let reservation = Uuid::new_v4();
        let approved = {
            let mut state = self.inner.lock().await;
            let slot = &mut state.review_export;
            if slot.request != ticket {
                return Err(CHANGED.into());
            }
            let approved = slot.loaded.clone().ok_or(CHANGED)?;
            slot.reservation = reservation;
            slot.scope = None;
            approved
        };
        // Reject stale reviews and invalid selections before opening a dialog.
        approved.fresh_patch(self, &scope).await?;
        let mut state = self.inner.lock().await;
        approved.plan.valid_display(self, &state)?;
        if state.review_export.reservation != reservation {
            return Err(CHANGED.into());
        }
        state.review_export.scope = Some(scope);
        Ok(reservation)
    }

    pub(crate) async fn export_reviewed_patch(
        &self,
        ticket: Uuid,
        path: Option<&str>,
    ) -> Result<Option<ReviewPatchExport>, String> {
        let (approved, scope) = {
            let mut state = self.inner.lock().await;
            let slot = &mut state.review_export;
            if slot.reservation != ticket {
                return Err(CHANGED.into());
            }
            (
                slot.loaded.clone().ok_or(CHANGED)?,
                slot.scope.take().ok_or(CHANGED)?,
            )
        };
        let Some(path) = path else { return Ok(None) };
        resolve_patch_path(path)?;
        // Only a destination comes back from the picker. Neither a new file
        // selector nor a different source can replace the reviewed selection.
        let patch = approved.fresh_patch(self, &scope).await?;
        approved
            .plan
            .save(self, path, patch, Some(ticket))
            .await
            .map(Some)
    }

    /// Direct explicit export for existing integrations. These callers may
    /// name an independent session, so guard that exact row before and after
    /// the live read and on both sides of the atomic write.
    pub async fn export_review_patch(
        &self,
        path: &str,
        source: Option<&str>,
        base: Option<&str>,
        session_id: Option<&str>,
        file: Option<&str>,
        ignore_whitespace: bool,
    ) -> Result<ReviewPatchExport, String> {
        resolve_patch_path(path)?;
        let plan = Plan::capture(
            self,
            source.unwrap_or("session"),
            base,
            session_id,
            ignore_whitespace,
            None,
        )
        .await?;
        let review = plan.read(self).await?;
        let patch = assemble_review_patch(&review.into_patch_files(), file)?;
        plan.save(self, path, patch, None).await
    }
}
