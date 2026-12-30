//! Stage workspace runtimes with the same loader and broker wiring as startup.
//! The old host remains live until the destination has been checked twice.
//! No process-wide directory changes, worktree setup commands or key copying.
#[path = "workspace_host/chats.rs"]
mod chats;
#[path = "workspace_host/checkout.rs"]
mod checkout;
#[path = "workspace_host/launch.rs"]
mod launch;
#[path = "workspace_host/move_session.rs"]
mod move_session;
#[path = "workspace_host/older.rs"]
mod older;
pub(super) use older::OlderReply;
#[path = "workspace_host/projects.rs"]
mod projects;
pub(super) use projects::ProjectReply;
pub(in crate::tui) use projects::ProjectSelection;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use opencode_core::{background_shells::BackgroundShells, normalize_path};
use opencode_integrations::{config::ConfigPaths, mcp::McpServerOutcome};
use opencode_storage::snapshot_history::SnapshotHistory;
use uuid::Uuid;

use super::{Host, NoticeKind, Overlay, Runtime, SessionRecord};
use crate::{
    runtime::canonicalize_workspace,
    tui::{
        markdown::sanitize,
        state::WorkspaceInput,
        workspace::{
            DirectoryId, WorkspaceAction, WorkspaceList, WorkspaceMenu, WorkspaceRow,
            WorkspaceTarget,
        },
    },
    worktrees::{list_worktrees, WorktreeList},
};

const BUSY: &str =
    "Workspace changes require an idle primary chat. Finish the current action first.";
const JOBS: &str =
    "A background shell is still running in this project. Wait for it to finish or stop it first.";
const STALE: &str = "The folder or selected chat changed. Check the path and reopen the picker.";
const STORAGE: &str = "Could not read saved chats. Your current workspace is unchanged.";
const CONFIG: &str = "Could not load the workspace. Check configuration, model and credentials. Your current workspace is unchanged.";
const GIT: &str = "Could not read Git worktrees. Open a Git checkout or use /projects.";

type Result<T> = std::result::Result<T, &'static str>;

pub(super) struct Workspaces {
    current: Option<DirectoryId>,
    launch: Option<(PathBuf, crate::worktrees::WorkspaceDirectory)>,
    parked: HashMap<PathBuf, Parked>,
}

struct Parked {
    directory: DirectoryId,
    // None when the last active chat has moved out of this project.
    session: Option<Uuid>,
    model: String,
    input: WorkspaceInput,
    history: SnapshotHistory,
}

impl Workspaces {
    pub(super) fn is_current(&self, root: &Path) -> bool {
        self.current.is_some() && self.current == directory_id(root).ok()
    }

    /// Neither the checkout itself nor a subdirectory may be parked.
    pub(super) fn parked_checkout(&self, checkout: &Path) -> bool {
        self.parked.keys().any(|path| path.starts_with(checkout))
    }

    /// A model-requested move must not touch parked inputs or revive a
    /// workspace's cached redo history. Use the manual picker in that case.
    pub(super) fn parked_for_move(&self, dest: &Path, id: Uuid) -> bool {
        self.parked.contains_key(dest)
            || self.parked.values().any(|saved| saved.session == Some(id))
    }

    fn inherit(&mut self, old: &mut Self) {
        self.launch = old.launch.take();
        self.parked = std::mem::take(&mut old.parked);
    }

    pub(super) fn new(root: &Path) -> Self {
        Self {
            current: directory_id(root).ok(),
            launch: crate::worktrees::WorkspaceDirectory::open(root)
                .ok()
                .map(|pin| (root.to_owned(), pin)),
            parked: HashMap::new(),
        }
    }
}

pub(in crate::tui) fn directory_id(path: &Path) -> Result<DirectoryId> {
    if !path.is_absolute()
        || path
            .to_str()
            .is_none_or(|p| p.chars().any(char::is_control))
        || Path::new(&normalize_path(path)) != path
        || canonicalize_workspace(path).map_err(|_| STALE)? != path
    {
        return Err(STALE);
    }
    let meta = path.symlink_metadata().map_err(|_| STALE)?;
    if !meta.is_dir() {
        return Err(STALE);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(DirectoryId {
            device: meta.dev(),
            file: meta.ino(),
        })
    }
    #[cfg(windows)]
    {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        // NTFS can retain a timestamp when a directory is recreated. Compare
        // the volume and file index from an actual directory handle instead.
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|_| STALE)?;
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: the handle is owned for the call and info is writable.
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), info.as_mut_ptr()) } == 0 {
            return Err(STALE);
        }
        // SAFETY: the successful call initialized the full record.
        let info = unsafe { info.assume_init() };
        let mask = FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT;
        if info.dwFileAttributes & mask != FILE_ATTRIBUTE_DIRECTORY {
            return Err(STALE);
        }
        Ok(DirectoryId {
            device: u64::from(info.dwVolumeSerialNumber),
            file: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        })
    }
}

// Rebind only project-scoped paths. Global config, auth, data and the model
// catalog may have been supplied explicitly by the caller.
pub(super) fn project_paths(trusted: &ConfigPaths, path: &Path) -> ConfigPaths {
    let project = ConfigPaths::from_roots("", "", path);
    ConfigPaths {
        workspace_root: project.workspace_root,
        project_config: project.project_config,
        project_opencode_dir: project.project_opencode_dir,
        project_commands_dir: project.project_commands_dir,
        project_skills_dir: project.project_skills_dir,
        project_agents_dir: project.project_agents_dir,
        project_agent_alias_dir: project.project_agent_alias_dir,
        project_system_prompt: project.project_system_prompt,
        ..trusted.clone()
    }
}

fn one_line(text: &str) -> String {
    sanitize(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl Host {
    // Parked completions stay readable when returning to a project. Retire
    // only those completed logs on exit, never kill a newly launched job.
    pub(super) fn release_parked_shells(&self) {
        let registry = BackgroundShells::global();
        for path in self.workspaces.parked.keys() {
            if let Ok(rows) = self
                .runtime
                .repository
                .list_sessions_for_workspace(&normalize_path(path), None)
            {
                for row in rows {
                    let entries = registry.list(row.id);
                    if !entries.is_empty()
                        && entries
                            .iter()
                            .all(|job| job.workspace_root() == path && job.status().is_finished())
                    {
                        registry.remove_finished(row.id);
                    }
                }
            }
        }
    }

    fn scope_owner(&self, session: Uuid) -> Result<SessionRecord> {
        let owner = self.check_workspace_owner(session)?;
        if owner.model_id != self.state.model_id
            || self.state.workspace_root != self.runtime.workspace_root
            || !self
                .state
                .tabs
                .find(session)
                .is_some_and(|tab| tab.owns(&owner))
            || self.state.active_agent != self.active_agent
            || self
                .runtime
                .repository
                .get_session_agent(session)
                .map_err(|_| STORAGE)?
                != self.active_agent
        {
            return Err(STALE);
        }
        Ok(owner)
    }

    /// Ctrl+A changes the source of the list only. Rebuild from metadata
    /// with no message lookup, config adoption, draft transfer or activation.
    pub(super) fn change_session_scope(&mut self, session: Uuid, all: bool) {
        if self.state.session_id != Some(session) || !self.state.can_change_session_scope() {
            return;
        }
        let (query, focus) = match &self.state.overlay {
            Overlay::Sessions { query, .. } if all => (
                query.clone(),
                self.state.selected_session_record().map(|s| s.id),
            ),
            Overlay::Workspaces(menu) if !all => (
                menu.query.clone(),
                menu.selection().and_then(|r| r.target.session),
            ),
            _ => return,
        };
        if !crate::tui::sessions::transferable_query(&query) {
            const LIMIT: &str = "Ctrl+A needs a plain filter of at most 80 characters.";
            if let Overlay::Workspaces(menu) = &mut self.state.overlay {
                menu.scope_error = Some(LIMIT);
            } else {
                self.state.sessions_refresh_failed(LIMIT.into());
            }
            return;
        }
        self.delete_review = None;
        self.state.close_overlay();
        let outcome = self.load_session_scope(session, all, query, focus);
        if let Err(message) = outcome {
            self.state.push_notice(NoticeKind::Warning, message);
        }
    }

    fn load_session_scope(
        &mut self,
        session: Uuid,
        all: bool,
        query: String,
        focus: Option<Uuid>,
    ) -> Result<()> {
        self.scope_owner(session)?;
        if all {
            self.state.overlay = Overlay::Workspaces(self.chat_menu(
                WorkspaceList::Chats { focus },
                &query,
                Some(self.runtime.workspace_root.clone()),
            )?);
            self.resolve_chat_lookup();
        } else {
            let (rows, markers) = self.session_rows().map_err(|_| STORAGE)?;
            self.state.open_sessions(rows);
            self.state.set_session_archives(markers);
            self.load_session_pins(false);
            self.state.restore_local_scope(session, query, focus);
        }
        Ok(())
    }

    pub(super) async fn open_scoped_session(&mut self, ticket: Uuid, id: Uuid) {
        let Some(view) = self
            .state
            .local_scope
            .as_ref()
            .filter(|view| view.ticket == ticket && view.painted == Some(id))
        else {
            return;
        };
        let session = view.session;
        if !self.state.can_change_session_scope() {
            return;
        }
        let Some(expected) = self
            .state
            .selected_session_record()
            .filter(|row| row.id == id)
            .cloned()
        else {
            return;
        };
        let Overlay::Sessions { sessions, .. } = &self.state.overlay else {
            return;
        };
        let Some(source) = sessions.iter().find(|s| s.id == session).cloned() else {
            return;
        };
        let archived = self.state.session_is_archived(id);
        self.state.close_overlay();
        if let Err(message) = self.load_scoped_session(&source, &expected, archived).await {
            self.state.push_notice(NoticeKind::Warning, message);
        }
    }

    async fn load_scoped_session(
        &mut self,
        source: &SessionRecord,
        expected: &SessionRecord,
        archived: bool,
    ) -> Result<()> {
        let check = || {
            if self.scope_owner(source.id)? != *source
                || expected.workspace_path != self.runtime.workspace_key
                || self
                    .runtime
                    .repository
                    .get_session(expected.id)
                    .map_err(|_| STORAGE)?
                    .as_ref()
                    != Some(expected)
                || self
                    .runtime
                    .repository
                    .session_archives()
                    .map_err(|_| STORAGE)?
                    .get(&expected.id)
                    .copied()
                    .unwrap_or(false)
                    != archived
                || !self.directory_policy_current()
            {
                return Err(STALE);
            }
            Ok(())
        };
        check()?;
        let messages =
            super::load_replay(&self.runtime.repository, expected, self.options.mini_replay)
                .map_err(|_| STORAGE)?;
        check()?;
        self.activate_session(expected.clone(), &messages).await;
        Ok(())
    }

    pub(super) async fn workspace_action(&mut self, session: Uuid, action: WorkspaceAction) {
        if let Err(message) = self.try_workspace_action(session, action).await {
            self.state.push_notice(NoticeKind::Warning, message);
        }
    }

    async fn try_workspace_action(&mut self, session: Uuid, action: WorkspaceAction) -> Result<()> {
        // The action's owner checks need the displayed form or project row
        // and its one-use ticket to stay present until consumption.
        if !matches!(
            action,
            WorkspaceAction::Checkout(_)
                | WorkspaceAction::ProjectWorktrees(_)
                | WorkspaceAction::OlderChats(_)
        ) {
            self.check_workspace_owner(session)?;
        }
        match action {
            WorkspaceAction::OlderChats(ticket) => {
                self.start_older_chats(session, ticket);
                Ok(())
            }
            WorkspaceAction::ProjectWorktrees(ticket) => {
                self.inspect_project_worktrees(session, ticket);
                Ok(())
            }
            WorkspaceAction::Checkout(ticket) => self.checkout_action(session, ticket).await,
            WorkspaceAction::Browse {
                list,
                query,
                selected,
            } => {
                if list.is_chats() {
                    self.state.overlay =
                        Overlay::Workspaces(self.chat_menu(list, &query, selected)?);
                    self.resolve_chat_lookup();
                    return Ok(());
                }
                let rows = self.workspace_rows(&list).await?;
                if rows.is_empty() && list == WorkspaceList::Move {
                    return Err(
                        "No other project or worktree is available. Open another project first.",
                    );
                }
                if rows.is_empty() {
                    return Err(
                        "No available folders. Use /open <folder> to preview a local directory.",
                    );
                }
                self.state.overlay =
                    Overlay::Workspaces(WorkspaceMenu::new(session, list, rows, &query, selected));
                self.resolve_chat_lookup();
                Ok(())
            }
            WorkspaceAction::ReviewMove(target)
                if target.chat.is_some() || target.project.is_some() =>
            {
                Err(STALE)
            }
            WorkspaceAction::ReviewMove(target) => self.review_move(session, target).await,
            WorkspaceAction::Move(review) => Box::pin(self.commit_move(session, *review)).await,
            WorkspaceAction::Switch(target) => {
                if self.runtime.workspace_root == target.path {
                    if target.project.is_some() {
                        self.validate_target(&target).await?;
                    }
                    if target.chat.is_some() {
                        return self.open_local_chat(target).await;
                    }
                    self.state.push_notice(
                        NoticeKind::Info,
                        "Already in this workspace. Use /reload to refresh its configuration.",
                    );
                    return Ok(());
                }
                self.replace_workspace(target, false).await
            }
            WorkspaceAction::Reload => {
                let target = WorkspaceTarget {
                    path: self.runtime.workspace_root.clone(),
                    identity: self.workspaces.current.ok_or(STALE)?,
                    session: Some(self.session_id),
                    repository: None,
                    chat: None,
                    project: None,
                };
                self.replace_workspace(target, true).await
            }
        }
    }

    pub(super) fn workspace_shells_idle(&self) -> bool {
        checkout::check_shells(&self.runtime.repository, &self.runtime.workspace_key).is_ok()
    }

    /// A handle opened after a path check can already refer to another
    /// workspace. Compare its own identity to the one this host opened.
    pub(super) fn pin_workspace_directory(&self) -> Option<crate::worktrees::WorkspaceDirectory> {
        let root = crate::worktrees::WorkspaceDirectory::open(&self.runtime.workspace_root).ok()?;
        let (device, file) = root.identity();
        (self.state.workspace_root == self.runtime.workspace_root
            && self.workspaces.current == Some(DirectoryId { device, file }))
        .then_some(root)
    }

    pub(super) fn workspace_identity_matches(&self) -> bool {
        self.state.workspace_root == self.runtime.workspace_root
            && self.workspaces.is_current(&self.runtime.workspace_root)
    }

    pub(super) fn check_workspace_owner(&self, session: Uuid) -> Result<SessionRecord> {
        if self.session_id != session
            || self.runner.config().session_id != session
            || !self.state.workspace_idle(session)
            || !self.state.overlay.is_none()
            || self.active_job.is_some()
            || self.turn_runner.is_some()
            || self.subtask.is_some()
            || self.terminal_action.is_some()
            || self.quitting
        {
            return Err(BUSY);
        }
        if !self.workspace_identity_matches() {
            return Err(STALE);
        }
        let current = self
            .runtime
            .repository
            .get_session(session)
            .map_err(|_| STORAGE)?
            .ok_or(STALE)?;
        if current.workspace_path != self.runtime.workspace_key
            || current.parent_id.is_some()
            || self.runner.config().workspace_root != self.runtime.workspace_root
            || self.runner.mode() != self.state.mode
            || current.mode != self.state.mode
        {
            return Err(STALE);
        }
        Ok(current)
    }

    async fn worktree_inventory(&self) -> Result<WorktreeList> {
        let active = self.runtime.workspace_root.clone();
        let data = self.runtime.loaded.paths.data_dir.clone();
        tokio::task::spawn_blocking(move || list_worktrees(&active, &data))
            .await
            .map_err(|_| GIT)?
            .map_err(|_| GIT)
    }

    // A parked draft is only ever offered with its original live session.
    // New projects use the most recent unarchived root, never a worker.
    fn recent_workspace_chats(&self) -> Result<Vec<SessionRecord>> {
        let repository = &self.runtime.repository;
        let flags = repository.session_archives().map_err(|_| STORAGE)?;
        let mut seen = HashSet::new();
        let mut chats = repository.list_sessions().map_err(|_| STORAGE)?;
        chats.retain(|row| {
            if row.parent_id.is_some() {
                return false;
            }
            let path = Path::new(&row.workspace_path);
            if path == self.runtime.workspace_root {
                return row.id == self.session_id;
            }
            if let Some(active) = self
                .workspaces
                .parked
                .get(path)
                .and_then(|saved| saved.session)
            {
                return row.id == active;
            }
            flags.get(&row.id) != Some(&true) && seen.insert(row.workspace_path.clone())
        });
        Ok(chats)
    }

    fn workspace_row(
        &self,
        path: &Path,
        identity: DirectoryId,
        session: Option<&SessionRecord>,
        branch: Option<String>,
        repository: Option<String>,
    ) -> Result<WorkspaceRow> {
        if let Some(saved) = self.workspaces.parked.get(path) {
            if saved.directory != identity
                || saved.session.is_some() && saved.session != session.map(|s| s.id)
            {
                return Err(STALE);
            }
        }
        let mut label = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        if let Some(branch) = branch {
            label.push_str(&format!(" · {}", one_line(&branch)));
        }
        let resume = session
            .map(|s| {
                let title = one_line(&s.title);
                let title = if title.is_empty() {
                    "Untitled chat"
                } else {
                    &title
                };
                format!("{} · {title}", s.mode.as_str().to_ascii_uppercase())
            })
            .unwrap_or_else(|| "New chat".to_owned());
        Ok(WorkspaceRow {
            target: WorkspaceTarget {
                path: path.to_path_buf(),
                identity,
                session: session.map(|s| s.id),
                repository,
                chat: None,
                project: None,
            },
            current: path == self.runtime.workspace_root,
            label,
            resume,
        })
    }

    async fn workspace_rows(&self, list: &WorkspaceList) -> Result<Vec<WorkspaceRow>> {
        let chats = self.recent_workspace_chats()?;
        let by_workspace: HashMap<_, _> = chats
            .iter()
            .map(|row| (Path::new(&row.workspace_path), row))
            .collect();
        let row = |path: &Path, branch, repository| {
            self.workspace_row(
                path,
                directory_id(path)?,
                by_workspace.get(path).copied(),
                branch,
                repository,
            )
        };
        match list {
            WorkspaceList::Chats { .. } => Err(STALE), // Chat menus also need the original page cursor.
            WorkspaceList::Projects => {
                let mut rows: Vec<_> = chats
                    .iter()
                    .filter_map(|s| row(Path::new(&s.workspace_path), None, None).ok())
                    .collect();
                let mut empty: Vec<_> = self
                    .workspaces
                    .parked
                    .iter()
                    .filter_map(|(path, saved)| {
                        (saved.session.is_none() && !by_workspace.contains_key(path.as_path()))
                            .then_some(path)
                    })
                    .collect();
                empty.sort();
                rows.extend(
                    empty
                        .into_iter()
                        .filter_map(|path| row(path, None, None).ok()),
                );
                Ok(rows)
            }
            WorkspaceList::Folder(input) => {
                let path = self.runtime.workspace_root.join(input);
                if !path.is_absolute() {
                    return Err(STALE);
                }
                let path = canonicalize_workspace(&path)
                    .map_err(|_| "Folder unavailable. Check the path after /open.")?;
                Ok(vec![row(&path, None, None)?])
            }
            WorkspaceList::Worktrees | WorkspaceList::Move => {
                let moving = *list == WorkspaceList::Move;
                let mut rows = Vec::new();
                let mut seen = HashSet::new();
                match self.worktree_inventory().await {
                    Ok(trees) => {
                        for tree in trees.worktrees.into_iter().filter(|tree| !tree.prunable) {
                            let mut branch = tree.branch.unwrap_or_else(|| "detached".to_owned());
                            if tree.is_main {
                                branch.push_str(" · main checkout");
                            }
                            if tree.locked {
                                branch.push_str(" · locked");
                            }
                            let path = Path::new(&tree.path);
                            if let Ok(choice) =
                                row(path, Some(branch), Some(trees.repo_root.clone()))
                            {
                                if !moving || !choice.current {
                                    seen.insert(choice.target.path.clone());
                                    rows.push(choice);
                                }
                            }
                        }
                    }
                    Err(error) if !moving => return Err(error),
                    Err(_) => {}
                }
                if moving {
                    for chat in &chats {
                        let path = Path::new(&chat.workspace_path);
                        if path != self.runtime.workspace_root && !seen.contains(path) {
                            if let Ok(choice) = row(path, None, None) {
                                rows.push(choice);
                            }
                        }
                    }
                    for choice in &mut rows {
                        choice.resume = if choice.target.repository.is_some() {
                            "Git worktree"
                        } else {
                            "Project"
                        }
                        .into();
                    }
                }
                Ok(rows)
            }
        }
    }

    async fn validate_target(&self, target: &WorkspaceTarget) -> Result<Option<SessionRecord>> {
        if let Some(project) = &target.project {
            self.validate_project_tree(project, target).await?;
        } else if let Some(repo) = &target.repository {
            let inventory = self.worktree_inventory().await?;
            if &inventory.repo_root != repo
                || !inventory
                    .worktrees
                    .iter()
                    .any(|tree| !tree.prunable && Path::new(&tree.path) == target.path)
            {
                return Err(STALE);
            }
        }
        let source = self.check_workspace_owner(self.session_id)?;
        if directory_id(&target.path)? != target.identity {
            return Err(STALE);
        }
        if let Some(saved) = self.workspaces.parked.get(&target.path) {
            if saved.directory != target.identity
                || target.chat.is_none()
                    && saved.session.is_some()
                    && saved.session != target.session
            {
                return Err(STALE);
            }
        }
        checkout::check_shells(&self.runtime.repository, &self.runtime.workspace_key)?;
        if let Some(selection) = &target.chat {
            return self.validate_chat(&source, target, selection).map(Some);
        }
        let session = self
            .recent_workspace_chats()?
            .into_iter()
            .find(|row| row.workspace_path == normalize_path(&target.path));
        if session.as_ref().map(|s| s.id) != target.session
            || target
                .project
                .as_ref()
                .is_some_and(|project| project.destination != session)
        {
            return Err(STALE);
        }
        Ok(session)
    }

    async fn replace_workspace(&mut self, target: WorkspaceTarget, reload: bool) -> Result<()> {
        self.replace_workspace_checked(target, reload, None).await
    }

    async fn replace_workspace_checked(
        &mut self,
        target: WorkspaceTarget,
        reload: bool,
        checkout: Option<&crate::worktrees::ReviewedWorktreeMove>,
    ) -> Result<()> {
        // Staging can briefly own two complete chat hosts. Keep that future
        // out of the menu dispatcher and every caller awaiting a switch.
        Box::pin(self.stage_workspace(target, reload, checkout, None)).await
    }

    async fn stage_workspace(
        &mut self,
        target: WorkspaceTarget,
        reload: bool,
        checkout: Option<&crate::worktrees::ReviewedWorktreeMove>,
        launch: Option<launch::Request>,
    ) -> Result<()> {
        let validate = || async {
            if let Some(request) = &launch {
                request.validate(self, &target)?;
                Ok(None)
            } else {
                self.validate_target(&target).await
            }
        };
        let current = || {
            target
                .project
                .as_ref()
                .is_none_or(|project| project.current())
                && checkout.is_none_or(|pin| {
                    pin.is_current() && Path::new(pin.destination()) == target.path
                })
        };
        // Hold both physical directories through configuration and replay.
        let pins = chats::pin_pair(self, &target)?;
        let chat = validate().await?;
        if !current() {
            return Err(STALE);
        }
        let same = self.runtime.workspace_root == target.path;
        let directory = self.workspaces.current.ok_or(STALE)?;
        let saved = self.workspaces.parked.get(&target.path);
        let mut agent = if reload {
            self.active_agent.clone()
        } else if let Some(id) = target.session {
            self.runtime
                .repository
                .get_session_agent(id)
                .map_err(|_| STORAGE)?
        } else {
            None
        };
        let mut options = self.options.clone();
        // Reloading the same canonical project retains the explicit launch
        // choice. A project or worktree switch never inherits that authority.
        options.auto_approve &= same;
        options.workspace_root = target.path.clone();
        options.mode = chat.as_ref().map_or(self.state.mode, |s| s.mode);
        options.paths = Some(if same {
            self.runtime.loaded.paths.clone()
        } else {
            project_paths(&self.runtime.loaded.paths, &target.path)
        });
        options.model = if reload {
            Some(self.runtime.model.id.clone())
        } else {
            saved
                .filter(|s| s.session.is_some() && target.chat.is_none())
                .map(|s| s.model.clone())
                .or_else(|| chat.as_ref().map(|s| s.model_id.clone()))
        };
        let mut build = options
            .runtime_options()
            .with_repository(self.runtime.repository.clone());
        if same {
            build = build.with_snapshot_manager(self.runtime.snapshot_manager.clone());
        }
        let fresh = chat.is_none() && !reload;
        let mut runtime = if fresh {
            // A workspace with no selected chat can have a Plan model but
            // no Build model. Choose the mode from the same snapshot used
            // to wire the provider, before starting any services.
            build.workspace_root =
                canonicalize_workspace(&build.workspace_root).map_err(|_| STALE)?;
            if !current() || build.workspace_root != target.path {
                return Err(STALE);
            }
            let paths = build.paths.take().ok_or(CONFIG)?;
            paths.validate_global_roots().map_err(|_| CONFIG)?;
            let loaded = opencode_integrations::config::ConfigLoader::new(paths)
                .load()
                .map_err(|_| CONFIG)?;
            if !options.mode.is_read_only() {
                if let Some((mode, _)) = loaded.default_primary_agent() {
                    build.mode = mode;
                    options.mode = mode;
                }
            }
            // The current chat may be configured only by an uncommitted
            // opencode.toml. Use the reviewed fallback exclusively for a
            // pinned checkout with *no* preference. An invalid destination
            // choice, changed model or different endpoint is still an error.
            if checkout.is_some()
                && !same
                && saved.is_none()
                && build.model.is_none()
                && loaded.config.model_id_for_mode(build.mode).is_none()
            {
                let id = &self.runtime.model.id;
                let source = self.runtime.loaded.resolve_model(id).map_err(|_| CONFIG)?;
                let destination = loaded.resolve_model(id).map_err(|_| CONFIG)?;
                if destination.model != &self.runtime.model
                    || source.provider != destination.provider
                    || loaded.catalog.models.iter().filter(|m| m.id == *id).count() != 1
                    || loaded
                        .catalog
                        .providers
                        .iter()
                        .filter(|p| p.id == destination.provider.id)
                        .count()
                        != 1
                {
                    return Err(CONFIG);
                }
                build.model = Some(id.clone());
                options.model = Some(id.clone());
            }
            if !current() {
                return Err(STALE);
            }
            Box::pin(Runtime::build_loaded(build, loaded)).await
        } else {
            Runtime::build(build).await
        }
        .map_err(|_| CONFIG)?;
        let mcp = runtime.mcp.clone();
        let lsp = runtime.lsp.clone();
        // Keep independent transport handles until Host::open succeeds. Every
        // early return after construction must also reap the staged servers.
        let prepare = async {
            if runtime.workspace_root != target.path || validate().await? != chat || !current() {
                return Err(STALE);
            }
            if let Some(id) = target.session {
                if self.runtime.repository.get_session_agent(id).map_err(|_| STORAGE)? != agent {
                    return Err(STALE);
                }
            }
            if fresh {
                agent = runtime.fresh_chat_profile(options.mode)?.1;
            }
            if agent.as_deref().is_some_and(|name| runtime.custom_primary_agent(name).is_none()) {
                return Err("The selected primary agent is unavailable. Check its configuration first.");
            }
            if same {
                runtime.snapshot_history = self.runtime.snapshot_history.clone();
            } else if let Some(saved) = saved {
                runtime.snapshot_history = saved.history.clone();
            }
            let mut next = Box::new(Host::open(runtime, options, chat.clone(), agent).map_err(|_| STORAGE)?);
            if !current() {
                return Err(STALE);
            }
            // Replay may read from a shared database. Verify the rendered
            // pair one last time before transferring any parked input.
            if let Some((origin, destination)) = &pins {
                if self.validate_target(&target).await? != chat
                    || next.session_id != target.session.ok_or(STALE)?
                    || self.runtime.repository.get_session_agent(next.session_id).map_err(|_| STORAGE)? != next.active_agent
                    || !origin.is_current()
                    || !destination.is_current()
                {
                    return Err(STALE);
                }
            }
            if reload && !next.reload_variant(self) {
                return Err("The selected reasoning effort is unavailable. Check the model configuration first.");
            }
            let new_chat = if let Some(request) = &launch {
                request.validate(self, &target)?;
                Some(next.check_workspace_owner(next.session_id)?)
            } else {
                None
            };
            Ok((next, new_chat))
        }.await;
        let (mut next, new_chat) = match prepare {
            Ok(next) => next,
            Err(error) => {
                mcp.shutdown().await;
                lsp.shutdown().await;
                return Err(error);
            }
        };
        next.job_seq = self.job_seq;
        next.workspaces.inherit(&mut self.workspaces);
        if reload {
            // Preserve the actual in-memory transcript, scroll position, token
            // totals and every unsent input. Only catalogs come from disk.
            std::mem::swap(&mut next.state, &mut self.state);
            next.state.reset_diagnostics();
            next.state.clear_variant_request();
            next.state.commands = std::mem::take(&mut self.state.commands);
            next.sync_prompt_catalog();
            next.state.agents = std::mem::take(&mut self.state.agents);
            next.state.catalog_models = std::mem::take(&mut self.state.catalog_models);
            // A reload may reassign the same model ID to another endpoint.
            next.state.usage.changed();
            next.state.usage.catalog(&next.runtime.loaded.catalog);
            next.state.bind_usage(&next.runner);
            next.state.model_menu = std::mem::take(&mut self.state.model_menu);
            if next.state.model_menu.load_failed {
                next.state
                    .favorites
                    .retain_catalog(&next.state.catalog_models);
            } else {
                next.state.favorites = std::mem::take(&mut self.state.favorites);
            }
            next.state.workspace_files = std::mem::take(&mut self.state.workspace_files);
            next.state.file_menu.reset();
            next.state
                .recent_models
                .retain(|id| next.state.catalog_models.iter().any(|m| m.id == *id));
            next.state.push_notice(
                NoticeKind::Success,
                "Workspace reloaded · configuration, prompts, skills and tools refreshed",
            );
        } else if let Some(row) = chat.as_ref().filter(|_| same) {
            // A different local model required a staged runtime. Keep tabs,
            // drafts, queue and snapshot history local to this project.
            self.state.leave_tab();
            let mut input = WorkspaceInput::default();
            self.state.swap_workspace_input(&mut input);
            next.state.swap_workspace_input(&mut input);
            next.state.enter_tab(row);
            next.state.view = self.state.view;
        } else {
            self.checkpoint_open_tabs();
            if let Some(mut parked) = next.workspaces.parked.remove(&target.path) {
                next.state.swap_workspace_input(&mut parked.input);
                if parked.session.is_some() && parked.session != target.session {
                    next.state.park_tab_input(parked.session, 0);
                }
                if parked.session.is_none() || parked.session != target.session {
                    if let Some(row) = new_chat.as_ref().or(chat.as_ref()) {
                        next.state.enter_tab(row);
                    } else if let Ok(Some(row)) =
                        next.runtime.repository.get_session(next.session_id)
                    {
                        next.state.enter_tab(&row);
                    }
                }
            }
            let mut input = WorkspaceInput::default();
            self.state.swap_workspace_input(&mut input);
            next.workspaces.parked.insert(
                self.runtime.workspace_root.clone(),
                Parked {
                    directory,
                    session: Some(self.session_id),
                    model: self.runtime.model.id.clone(),
                    input,
                    history: self.runtime.snapshot_history.clone(),
                },
            );
            next.state.view = self.state.view;
            next.state.push_notice(
                NoticeKind::Success,
                "Workspace opened · Ctrl+X P to return to a recent project",
            );
        }
        if next
            .runtime
            .mcp_outcomes
            .iter()
            .any(|outcome| matches!(outcome, McpServerOutcome::Failed { .. }))
        {
            next.state.push_notice(
                NoticeKind::Warning,
                "Some MCP servers could not connect. Check global MCP settings.",
            );
        }
        next.state.suppress_repeat = true;
        self.install_workspace(next).await;
        Ok(())
    }

    async fn install_workspace(&mut self, mut next: Box<Self>) {
        // Both /open and moving a chat use this boundary. Global visual
        // settings follow the terminal but opt-in belongs to one project.
        if self.runtime.workspace_root != next.runtime.workspace_root {
            next.state.view.remember_tabs = next
                .state
                .tabs
                .memory
                .as_ref()
                .is_some_and(|memory| memory.enabled());
            if next.state.tabs.memory.is_none() && next.state.tabs.open.len() == 1 {
                next.restore_open_tabs();
            }
        }
        // Keep the retired host in the staging allocation across shutdown.
        std::mem::swap(self, next.as_mut());
        let retired = next;
        // Background jobs are process-owned. Never cancel them or acknowledge
        // completion notices while tearing down a transport.
        retired.runtime.shutdown().await;
    }
}
