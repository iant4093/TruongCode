//! A worktree selected from a menu is narrower than the native Open Folder
//! action. Preserve its actual directory and Git marker between list and open.
use super::{worktree_removal, AgentRunner, AppRuntime, Inner, Runtime, SessionOwner};
use crate::dto::WorkspaceSnapshot;
use crate::worktrees::{self, WorkspaceDirectory, WorktreeInfo, WorktreeList};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub(crate) const CHANGED: &str =
    "This checkout changed or is no longer available. Refresh worktrees and try again.";
const BUSY: &str = "Finish the current action before opening a checkout.";
pub(super) const MAX_AGE: Duration = Duration::from_secs(15 * 60);

#[derive(serde::Serialize)]
pub struct Listing {
    #[serde(flatten)]
    pub(super) list: WorktreeList,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) review_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) creation: Option<super::worktree_create::Preview>,
}

#[derive(Clone)]
pub(super) struct Owner {
    runtime: Weak<Runtime>,
    runner: Option<Weak<AgentRunner>>,
    session: Option<SessionOwner>,
    agent: String,
}

impl Owner {
    pub(super) fn capture(state: &Inner) -> Option<Self> {
        let runtime = state.runtime.as_ref()?;
        if state.transitioning || state.display_switching || state.retired {
            return None;
        }
        Some(Self {
            runtime: Arc::downgrade(runtime),
            runner: state.runner.as_ref().map(Arc::downgrade),
            session: state.session.as_ref().map(SessionOwner::capture),
            agent: state.agent.clone(),
        })
    }

    pub(super) fn stored(&self, runtime: &Runtime) -> bool {
        self.session
            .as_ref()
            .is_none_or(|owner| owner.read(runtime).is_ok())
    }

    pub(super) fn current(&self, state: &Inner) -> bool {
        !state.retired
            && state
                .runtime
                .as_ref()
                .is_some_and(|runtime| self.runtime.ptr_eq(&Arc::downgrade(runtime)))
            && self.agent == state.agent
            && match (&self.session, &state.session) {
                (Some(owner), Some(row)) => owner.matches(row),
                (None, None) => true,
                _ => false,
            }
            && match (&self.runner, &state.runner) {
                (Some(owner), Some(runner)) => owner.ptr_eq(&Arc::downgrade(runner)),
                (None, None) => true,
                _ => false,
            }
    }
}

#[derive(PartialEq, Eq)]
struct Row {
    facts: WorktreeInfo,
    id: String,
}

impl Row {
    fn path(&self) -> &Path {
        Path::new(&self.facts.path)
    }

    fn verify(&self, list: &WorktreeList) -> Option<()> {
        let mut rows = list.worktrees.iter().filter(|r| r.path == self.facts.path);
        let fresh = rows.next()?;
        worktree_removal::verify_row(Some(&self.facts), fresh).ok()?;
        (rows.next().is_none()
            && fresh.is_current == self.facts.is_current
            && fresh.name == self.facts.name
            && worktrees::identity(&fresh.path).ok()? == self.id)
            .then_some(())
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Rows {
    main: String,
    current: String,
    items: HashMap<String, Row>,
}

impl Rows {
    /// Keep only bounded metadata for paths named by Git. No Git invocation
    /// in another checkout, config reads or initialization at listing time.
    pub(super) fn capture(list: &WorktreeList) -> Option<Self> {
        if !(2..=512).contains(&list.worktrees.len()) {
            return None;
        }
        let mut items = HashMap::new();
        let mut current = None;
        let mut main = None;
        let mut bytes: usize = 0;
        for row in &list.worktrees {
            let path = &row.path;
            bytes = bytes.checked_add(
                path.len()
                    + row.name.len()
                    + row.branch.as_ref().map_or(0, String::len)
                    + row.head.as_ref().map_or(0, String::len),
            )?;
            if bytes > 2 * 1024 * 1024
                || path.trim() != path
                || !Path::new(path).is_absolute()
                || path.chars().any(char::is_control)
                || row.is_main && main.replace(path.clone()).is_some()
                || row.is_current && current.replace(path.clone()).is_some()
            {
                return None;
            }
            if row.prunable {
                continue;
            }
            let Ok(id) = worktrees::identity(path) else {
                continue;
            };
            let entry = Row {
                facts: row.clone(),
                id,
            };
            if items.insert(path.clone(), entry).is_some() {
                return None;
            }
        }
        let current = current?;
        let main = main?;
        (main == list.repo_root
            && items.contains_key(&current)
            && items.contains_key(&main)
            && items.len() >= 2)
            .then_some(Self {
                main,
                current,
                items,
            })
    }

    fn identities_match(&self, target: &str) -> bool {
        [self.main.as_str(), self.current.as_str(), target]
            .into_iter()
            .all(|path| {
                self.items
                    .get(path)
                    .is_some_and(|entry| worktrees::identity(path).is_ok_and(|id| id == entry.id))
            })
    }

    fn verify(&self, root: &Path, data: &Path, target: &str) -> Option<()> {
        let main = self.items.get(&self.main)?;
        let current = self.items.get(&self.current)?;
        let selected = self.items.get(target)?;
        if selected.facts.is_current || !root.starts_with(current.path()) {
            return None;
        }
        let list = worktrees::list_worktrees(root, data).ok()?;
        if list.repo_root != self.main {
            return None;
        }
        for row in [main, current, selected] {
            row.verify(&list)?;
        }
        // A registered path may now belong to a different repository. Ask
        // Git at the target too, and compare both physical identities.
        let receipt = worktrees::current_draft_checkout(selected.path(), target, data).ok()?;
        (receipt.repo_root == self.main
            && receipt.project_id == main.id
            && receipt.checkout_id == selected.id)
            .then_some(())
    }
}

pub(super) struct Review {
    id: Uuid,
    expires: Instant,
    owner: Owner,
    rows: Arc<Rows>,
}

impl Review {
    pub(super) fn current(&self, state: &Inner) -> bool {
        Instant::now() < self.expires && self.owner.current(state)
    }
}

// The palette re-lists on explicit activation. Keep its original ticket
// only for an identical, unexpired set of physical directories and facts.
pub(super) fn register(
    state: &mut Inner,
    previous: Option<Review>,
    owner: Owner,
    rows: Rows,
) -> Option<Uuid> {
    if state.transitioning || state.display_switching || !owner.current(state) {
        return None;
    }
    let review = previous
        .filter(|r| r.current(state) && *r.rows == rows)
        .unwrap_or_else(|| Review {
            id: Uuid::new_v4(),
            expires: Instant::now() + MAX_AGE,
            owner,
            rows: Arc::new(rows),
        });
    let id = review.id;
    state.worktree_review = Some(review);
    Some(id)
}

async fn verify(
    rows: Arc<Rows>,
    runtime: Arc<Runtime>,
    data: PathBuf,
    target: String,
) -> Result<Vec<WorkspaceDirectory>, String> {
    tokio::task::spawn_blocking(move || {
        let selected = rows.items.get(&target)?;
        let paths = [
            runtime.workspace_root.as_path(),
            Path::new(&rows.main),
            Path::new(&rows.current),
            selected.path(),
        ];
        let guards: Vec<_> = paths
            .into_iter()
            .map(WorkspaceDirectory::open)
            .collect::<Result<_, _>>()
            .ok()?;
        rows.verify(&runtime.workspace_root, &data, &target)?;
        Some(guards)
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(|| CHANGED.to_owned())
}

impl AppRuntime {
    pub(crate) async fn open_worktree(
        &self,
        workspace: &str,
        id: Uuid,
        path: &str,
        visible: impl Fn() -> bool,
    ) -> Result<WorkspaceSnapshot, String> {
        if !visible() {
            return Err(CHANGED.into());
        }
        let (review, runtime, mode) = {
            let mut state = self.inner.lock().await;
            if state.worktree_review.as_ref().is_none_or(|r| r.id != id) {
                return Err(CHANGED.into());
            }
            let review = state.worktree_review.take().ok_or(CHANGED)?;
            let runtime = state.open_in_runtime(workspace).cloned().ok_or(CHANGED)?;
            if !review.current(&state)
                || review
                    .rows
                    .items
                    .get(path)
                    .is_none_or(|row| row.facts.is_current)
            {
                return Err(CHANGED.into());
            }
            state.check_local_root(&runtime).map_err(|_| CHANGED)?;
            if state.user_shell.is_some() || state.busy {
                return Err(BUSY.into());
            }
            let session = review.owner.session.as_ref().map(|row| row.id);
            Self::claim_idle_transition(&mut state, session.as_slice(), BUSY)?;
            (review, runtime, state.mode)
        };
        let result = async {
            let data = self.paths_for(&runtime.workspace_root)?.data_dir;
            let check = || {
                verify(
                    review.rows.clone(),
                    runtime.clone(),
                    data.clone(),
                    path.to_owned(),
                )
            };
            let pins = check().await?;
            let current = async || {
                if !visible()
                    || !pins.iter().all(WorkspaceDirectory::is_current)
                    || !review.rows.identities_match(path)
                {
                    return false;
                }
                let state = self.inner.lock().await;
                state.transitioning
                    && review.current(&state)
                    && state.check_local_root(&runtime).is_ok()
                    && review
                        .owner
                        .session
                        .as_ref()
                        .is_none_or(|owner| owner.read(&runtime).is_ok())
            };
            if !current().await {
                return Err(CHANGED.into());
            }
            let built = self
                .build_preferred(
                    Path::new(path),
                    Some(runtime.model.id.clone()),
                    super::ChatStart::Fresh(mode),
                )
                .await?;
            if built.workspace_key != path || check().await.is_err() || !current().await {
                built.shutdown().await;
                return Err(CHANGED.into());
            }
            self.install_runtime(built).await?;
            self.snapshot().await
        }
        .await;
        self.end_transition().await;
        result
    }

    #[cfg(test)]
    pub(crate) async fn expire_worktree_review(&self) {
        if let Some(review) = self.inner.lock().await.worktree_review.as_mut() {
            review.expires = Instant::now();
        }
    }
}
