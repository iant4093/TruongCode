//! A project row can be inspected without starting a runtime for that project.
//! The originating list, inspection and eventual open have independent guards.
use super::*;
use crate::{
    tui::{
        app::excerpt_host::reference_protection, editor::ProtectedValues,
        palette::unsafe_character, state::diff::git_path,
    },
    worktrees::{browse_project_worktrees, ProjectWorktrees, WorkspaceDirectory},
};
use opencode_core::{
    permission::engine::{PermissionEngine, PermissionMode},
    secret_redaction::Redactor,
    EventBus, PermissionAction as Action, PermissionRequester, PermissionRule,
};
use opencode_integrations::config::load_config;
use opencode_tools::path_guard::DenyFilter;
use std::{fmt, sync::Arc};

const UNAVAILABLE: &str = "Worktrees unavailable · check access and Git metadata";
const CHANGED: &str = "Project changed · refresh the project list";

struct Permission {
    requester: Arc<dyn PermissionRequester>,
    filter: DenyFilter,
}

impl Permission {
    fn checked(requester: Arc<dyn PermissionRequester>, root: &Path) -> Option<Self> {
        if [
            "git",
            "git worktree",
            "git worktree list",
            "git worktree list --porcelain -z",
            "git config",
            "git config --no-includes --name-only --get-regexp",
            "git rev-parse",
            "git rev-parse --absolute-git-dir",
            "git rev-parse --verify HEAD^{commit}",
        ]
        .iter()
        .any(|cmd| requester.is_explicitly_denied(Action::Shell, cmd))
        {
            return None;
        }
        let filter = DenyFilter::for_workspace(requester.clone(), Action::Glob, root).ok()?;
        Some(Self { requester, filter })
    }
    fn allows(&self, root: &Path, relative: &str) -> bool {
        let path = root.join(relative);
        !self.filter.selection_blocked(&path, &path)
            && Path::new(relative)
                .ancestors()
                .filter_map(Path::to_str)
                .all(|part| {
                    part.is_empty()
                        || [Action::Read, Action::Glob]
                            .into_iter()
                            .all(|action| !self.requester.is_explicitly_denied(action, part))
                })
    }
}

type Rules = HashMap<PathBuf, Vec<PermissionRule>>;

fn policy_current(paths: &ConfigPaths, rules: &Rules) -> bool {
    rules.iter().all(|(path, expected)| {
        load_config(&project_paths(paths, path))
            .is_ok_and(|config| config.permission_rules() == expected)
    })
}

pub(super) struct Access {
    paths: ConfigPaths,
    anchor: (PathBuf, DirectoryId),
    events: EventBus,
    active: [Permission; 2],
    destinations: HashMap<PathBuf, Permission>,
    rules: Rules,
    protected: ProtectedValues,
    redactor: Redactor,
}

impl Access {
    fn new(host: &Host, owner: &Owner) -> Option<Self> {
        // Config paths can use an OS alias, such as /var on macOS or a short
        // Windows temporary directory. Pin the canonical runtime root.
        let paths = project_paths(&host.runtime.loaded.paths, &host.runtime.workspace_root);
        let runner = host.runner.config();
        let active = [
            Permission::checked(
                host.runtime.permission_engine.clone(),
                &paths.workspace_root,
            )?,
            Permission::checked(runner.permission_requester.clone(), &paths.workspace_root)?,
        ];
        let protected = reference_protection(&host.runtime, &host.secret_store).ok()?;
        let redactor = protected.output_redactor();
        let rules = HashMap::from([(
            paths.workspace_root.clone(),
            host.runtime.loaded.config.permission_rules().to_vec(),
        )]);
        Some(Self {
            paths,
            anchor: (PathBuf::from(&owner.anchor.workspace_path), owner.directory),
            events: runner.events.clone(),
            active,
            destinations: HashMap::new(),
            rules,
            protected,
            redactor,
        })
    }

    // Only read the policy layer of a known, direct checkout. Do not
    // construct RuntimeOptions, load credentials, or start integrations.
    fn check_root(&mut self, root: &Path) -> Option<()> {
        let text = normalize_path(root);
        if text.chars().any(|c| {
            unsafe_character(c)
                || matches!(
                    c,
                    '\u{00ad}' | '\u{200b}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fffd}'
                )
        }) || self.protected.contains_diff_value(&text)
            || self.redactor.redact(&text) != text
            || self
                .active
                .iter()
                .chain(self.destinations.values())
                .any(|policy| !policy.allows(root, "opencode.toml") || !policy.allows(root, ".git"))
        {
            return None;
        }
        if self.anchor.0 == root && directory_id(root).ok() != Some(self.anchor.1) {
            return None;
        }
        let folder = WorkspaceDirectory::open(root).ok()?;
        let config = load_config(&project_paths(&self.paths, root)).ok()?;
        let rules = config.permission_rules().to_vec();
        if self
            .rules
            .get(root)
            .is_some_and(|expected| expected != &rules)
        {
            return None;
        }
        let engine = PermissionEngine::new(
            self.events.clone(),
            rules.clone(),
            PermissionMode::Interactive,
        )
        .ok()?;
        let policy = Permission::checked(Arc::new(engine), root)?;
        if !folder.is_current()
            || ![
                ".",
                "opencode.toml",
                ".git",
                ".git/config",
                ".git/HEAD",
                ".git/refs",
                ".git/objects",
                ".git/index",
                ".git/worktrees",
                ".git/packed-refs",
            ]
            .iter()
            .all(|relative| {
                self.active
                    .iter()
                    .chain([&policy])
                    .all(|p| p.allows(root, relative))
            })
        {
            return None;
        }
        self.destinations.insert(root.to_owned(), policy);
        self.rules.insert(root.to_owned(), rules);
        Some(())
    }

    fn allows(&mut self, root: &Path, relative: &str) -> bool {
        if !self.destinations.contains_key(root) && self.check_root(root).is_none() {
            return false;
        }
        if relative.chars().any(unsafe_character)
            || self.protected.contains_diff_value(relative)
            || relative
                .strip_prefix(".git/refs/heads/")
                .is_some_and(|branch| !git_path(branch, &self.protected, &self.redactor))
        {
            return false;
        }
        self.active
            .iter()
            .chain(self.destinations.values())
            .all(|policy| policy.allows(root, relative))
    }

    pub(super) fn current(&self) -> bool {
        policy_current(&self.paths, &self.rules)
    }

    // A rejected removal may name examples of changes. Enforce the same
    // two-sided filters as a project inspection, including the selected
    // checkout's own read and glob rules. Never start another runtime.
    pub(super) fn for_removal(host: &Host, target: &WorkspaceTarget, name: &str) -> Option<Self> {
        let source = host.git_owner()?;
        let owner = Owner {
            anchor: source.clone(),
            source,
            epoch: host.state.transcript_epoch,
            agent: None,
            directory: host.workspaces.current?,
        };
        let root = &target.path;
        let main = Path::new(target.repository.as_ref()?);
        let mut access = Self::new(host, &owner)?;
        access.check_root(main)?;
        access.check_root(root)?;
        let destination = normalize_path(root);
        for policy in access.active.iter().chain(access.destinations.values()) {
            let denied = |action, value: &str| policy.requester.is_explicitly_denied(action, value);
            if denied(Action::Edit, &destination)
                || denied(Action::Edit, &format!(".git/worktrees/{name}"))
                || denied(Action::Read, &format!(".git/worktrees/{name}"))
                || [
                    "git status",
                    "git worktree remove",
                    "git ls-files",
                    &format!("git worktree remove {name}"),
                    &format!("git worktree remove -- {destination}"),
                ]
                .iter()
                .any(|cmd| denied(Action::Shell, cmd))
            {
                return None;
            }
        }
        access.current().then_some(access)
    }

    pub(super) fn show_change(&mut self, root: &Path, name: &str) -> bool {
        git_path(name, &self.protected, &self.redactor) && self.allows(root, name) && self.current()
    }
}

#[derive(PartialEq, Eq)]
struct Owner {
    source: SessionRecord,
    agent: Option<String>,
    epoch: u64,
    anchor: SessionRecord,
    directory: DirectoryId,
}

#[derive(PartialEq, Eq)]
struct Inventory {
    owner: Owner,
    origin: WorkspaceDirectory,
    review: ProjectWorktrees,
    rules: Rules,
}

pub(in crate::tui) struct ProjectReply {
    ticket: Uuid,
    result: Result<Inventory>,
}

#[derive(PartialEq, Eq)]
pub(in crate::tui) struct ProjectSelection {
    inventory: Arc<Inventory>,
    pub(super) destination: Option<SessionRecord>,
}

impl fmt::Debug for ProjectSelection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectSelection").finish_non_exhaustive()
    }
}

impl ProjectSelection {
    pub(super) fn current(&self) -> bool {
        self.inventory.origin.is_current() && self.inventory.review.current()
    }
}

impl Host {
    fn project_owner(&self, session: Uuid, anchor: &Path, directory: DirectoryId) -> Result<Owner> {
        let source = self.git_owner().ok_or(STALE)?;
        if source.id != session
            || !self
                .state
                .tabs
                .find(session)
                .is_some_and(|tab| tab.owns(&source))
        {
            return Err(STALE);
        }
        let selected = self
            .recent_workspace_chats()?
            .into_iter()
            .find(|row| Path::new(&row.workspace_path) == anchor)
            .ok_or(STALE)?;
        for record in [&source, &selected] {
            if self
                .runtime
                .repository
                .unarchived_session_owners(&[record.id], false)
                .map_err(|_| STORAGE)?
                != [(record.id, record.workspace_path.clone(), record.created_at)]
            {
                return Err(STALE);
            }
        }
        Ok(Owner {
            source,
            agent: self.active_agent.clone(),
            epoch: self.state.transcript_epoch,
            anchor: selected,
            directory,
        })
    }

    fn project_row_owner(&self, session: Uuid) -> Result<Owner> {
        let Overlay::Workspaces(menu) = &self.state.overlay else {
            return Err(STALE);
        };
        if menu.session != session || menu.checkout.is_some() || menu.review.is_some() {
            return Err(STALE);
        }
        let row = menu.project().ok_or(STALE)?;
        let owner = self.project_owner(session, &row.target.path, row.target.identity)?;
        if self.workspace_row(
            &row.target.path,
            row.target.identity,
            Some(&owner.anchor),
            None,
            None,
        )? != *row
        {
            return Err(STALE);
        }
        Ok(owner)
    }

    pub(super) fn inspect_project_worktrees(&mut self, session: Uuid, ticket: Uuid) {
        let Overlay::Workspaces(menu) = &mut self.state.overlay else {
            return;
        };
        if menu.session != session || menu.requested != Some(ticket) {
            return;
        }
        menu.requested = None;
        menu.scope_error = Some(UNAVAILABLE);
        if self.active_job.is_none()
            && self.turn_runner.is_none()
            && self.state.tab_idle()
            && (self.runner.is_cancelled() || self.mcp_runner_stale())
        {
            self.rebuild_runner();
        }
        let Ok(owner) = self.project_row_owner(session) else {
            return;
        };
        let Some(mut access) = Access::new(self, &owner) else {
            return;
        };
        let Ok(permit) = self.git_reviews.clone().try_acquire_owned() else {
            return;
        };
        let Overlay::Workspaces(menu) = &mut self.state.overlay else {
            return;
        };
        let cancel = Arc::downgrade(menu.inspecting.insert(Arc::new(ticket)));
        menu.scope_error = None;
        let sender = self.bg_tx.clone();
        let token = self.runner.cancel_token();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let inspect = || -> Result<Inventory> {
                let active = || cancel.strong_count() != 0 && !token.is_cancelled();
                if !active() || !access.current() {
                    return Err(CHANGED);
                }
                let origin =
                    WorkspaceDirectory::open(&access.paths.workspace_root).map_err(|_| CHANGED)?;
                let data = access.paths.data_dir.clone();
                let folder = Path::new(&owner.anchor.workspace_path);
                let review = browse_project_worktrees(folder, &data, |root, path| {
                    active() && access.allows(root, path)
                })
                .map_err(|_| UNAVAILABLE)?;
                if !active()
                    || !origin.is_current()
                    || !review.current()
                    || !access.current()
                    || directory_id(folder)? != owner.directory
                {
                    return Err(CHANGED);
                }
                Ok(Inventory {
                    owner,
                    origin,
                    review,
                    rules: access.rules,
                })
            };
            let result = inspect();
            if cancel.strong_count() != 0 {
                let _ = sender.send(super::super::Background::ProjectWorktrees(Box::new(
                    ProjectReply { ticket, result },
                )));
            }
        });
    }

    fn project_tree_rows(&self, inventory: Inventory) -> Result<Vec<WorkspaceRow>> {
        if self.project_row_owner(self.session_id)? != inventory.owner
            || !inventory.origin.is_current()
            || !inventory.review.current()
        {
            return Err(CHANGED);
        }
        let chats = self.recent_workspace_chats()?;
        let inventory = Arc::new(inventory);
        let mut rows = Vec::new();
        for tree in inventory.review.entries() {
            let path = Path::new(&tree.path);
            let destination = chats.iter().find(|s| s.workspace_path == tree.path);
            let branch = tree.branch.as_deref().unwrap_or("detached");
            let mut row = self.workspace_row(
                path,
                directory_id(path)?,
                destination,
                Some(branch.to_owned()),
                Some(inventory.review.repo_root().to_owned()),
            )?;
            if tree.is_main {
                row.label.push_str(" · main checkout");
            }
            if tree.locked {
                row.label.push_str(" · locked");
            }
            row.resume = if destination.is_some() {
                "Resume chat"
            } else {
                "New chat"
            }
            .to_owned();
            row.target.project = Some(Arc::new(ProjectSelection {
                inventory: inventory.clone(),
                destination: destination.cloned(),
            }));
            rows.push(row);
        }
        Ok(rows)
    }

    pub(in crate::tui::app) async fn finish_project_worktrees(&mut self, reply: ProjectReply) {
        let Overlay::Workspaces(menu) = &self.state.overlay else {
            return;
        };
        if menu.inspecting.as_deref() != Some(&reply.ticket) {
            return;
        }
        let paths = self.runtime.loaded.paths.clone();
        let token = self.runner.cancel_token();
        let checked = tokio::task::spawn_blocking(move || {
            let inventory = reply.result?;
            if token.is_cancelled()
                || !inventory.origin.is_current()
                || !inventory.review.current()
                || !policy_current(&paths, &inventory.rules)
            {
                return Err(CHANGED);
            }
            Ok(inventory)
        })
        .await
        .unwrap_or(Err(UNAVAILABLE));
        let rows = checked.and_then(|inventory| self.project_tree_rows(inventory));
        let Overlay::Workspaces(menu) = &mut self.state.overlay else {
            return;
        };
        menu.invalidate();
        let rows = match rows {
            Ok(rows) if !rows.is_empty() => rows,
            _ => {
                if let Some(parent) = menu.projects.take() {
                    *menu = *parent;
                }
                menu.scope_error = Some(UNAVAILABLE);
                return;
            }
        };
        let query = if menu.projects.is_some() {
            menu.query.as_str()
        } else {
            ""
        };
        let selected = menu.selection().map(|row| row.target.path.clone());
        let next = WorkspaceMenu::new(
            menu.session,
            WorkspaceList::Worktrees,
            rows,
            query,
            selected,
        );
        let mut previous = std::mem::replace(menu, next);
        menu.projects = Some(
            previous
                .projects
                .take()
                .unwrap_or_else(|| Box::new(previous)),
        );
    }

    pub(super) async fn validate_project_tree(
        &self,
        selection: &ProjectSelection,
        target: &WorkspaceTarget,
    ) -> Result<()> {
        let inventory = selection.inventory.clone();
        let owner = &inventory.owner;
        if target.chat.is_some()
            || target.repository.as_deref() != Some(inventory.review.repo_root())
            || !inventory
                .review
                .entries()
                .iter()
                .any(|item| Path::new(&item.path) == target.path)
            || self.project_owner(
                self.session_id,
                Path::new(&owner.anchor.workspace_path),
                owner.directory,
            )? != *owner
        {
            return Err(STALE);
        }
        let mut access = Access::new(self, owner).ok_or(STALE)?;
        let token = self.runner.cancel_token();
        tokio::task::spawn_blocking(move || {
            if token.is_cancelled() || !access.current() || !inventory.origin.is_current() {
                return Err(STALE);
            }
            inventory
                .review
                .recheck(|root, relative| !token.is_cancelled() && access.allows(root, relative))
                .map_err(|_| STALE)?;
            if token.is_cancelled() || inventory.rules != access.rules || !access.current() {
                return Err(STALE);
            }
            Ok(())
        })
        .await
        .map_err(|_| STALE)?
    }
}

#[cfg(test)]
impl Host {
    pub(in crate::tui::app) fn test_known_checkout_policy(&self, root: &Path) {
        let owner = self.project_row_owner(self.session_id).unwrap();
        let mut access = Access::new(self, &owner).unwrap();
        assert_eq!(access.paths.workspace_root, self.runtime.workspace_root);
        assert!(access.current());
        let data = access.paths.data_dir.clone();
        let review = browse_project_worktrees(root, &data, |_, _| true).unwrap();
        assert!(review.current());
        for entry in review.entries() {
            let target = Path::new(&entry.path);
            let config = project_paths(&access.paths, target);
            let _ = load_config(&config).unwrap();
            assert!(access.check_root(target).is_some(), "root {}", entry.name);
        }
        review
            .recheck(|folder, relative| {
                assert!(access.allows(folder, relative), "blocked {relative}");
                true
            })
            .unwrap();
        assert!(access.current());
        assert!(self
            .project_tree_rows(Inventory {
                owner,
                origin: WorkspaceDirectory::open(&access.paths.workspace_root).unwrap(),
                review,
                rules: access.rules,
            })
            .is_ok());
    }
}
