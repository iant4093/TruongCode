//! An explicit new chat can return to the project in which the terminal
//! started. Never reopen a recent session as a substitute for that project.
use super::*;
use crate::worktrees::WorkspaceDirectory;

const CHANGED: &str =
    "The launch project or a chat changed. Check /projects or select Current in /settings.";
const RUNNING: &str = "Finish running chats before returning to the launch project for a new chat.";

pub(super) struct Request {
    origin: WorkspaceDirectory,
    source: SessionRecord,
    previous: Option<SessionRecord>,
}

impl Host {
    /// Returning false delegates to the ordinary local new-tab path, which
    /// also knows how to keep a foreground turn running within the project.
    pub(in crate::tui::app) async fn new_chat_at_launch(&mut self) -> bool {
        match self.try_launch_chat().await {
            Ok(consumed) => consumed,
            Err(error) => {
                self.state.push_notice(NoticeKind::Warning, error);
                true
            }
        }
    }

    async fn try_launch_chat(&mut self) -> Result<bool> {
        let (path, pin) = self.workspaces.launch.as_ref().ok_or(CHANGED)?;
        if !pin.is_current() || !self.workspace_identity_matches() {
            return Err(CHANGED);
        }
        if path == &self.runtime.workspace_root {
            return Ok(false);
        }
        self.check_tab_origin(self.session_id)?;
        let source = self.check_workspace_owner(self.session_id)?;
        if !self.live_tabs.is_empty() || !self.state.tabs.running.is_empty() {
            return Err(RUNNING);
        }
        let parked = self.workspaces.parked.get(path).ok_or(CHANGED)?;
        let previous = parked
            .session
            .map(|id| {
                self.runtime
                    .repository
                    .get_session(id)
                    .map_err(|_| STORAGE)?
                    .ok_or(CHANGED)
            })
            .transpose()?;
        let request = Request {
            origin: WorkspaceDirectory::open(&self.runtime.workspace_root).map_err(|_| CHANGED)?,
            source,
            previous,
        };
        let target = WorkspaceTarget {
            path: path.clone(),
            identity: parked.directory,
            session: None,
            repository: None,
            chat: None,
            project: None,
        };
        Box::pin(self.stage_workspace(target, false, None, Some(request))).await?;
        Ok(true)
    }
}

impl Request {
    /// Bind both sets of unsent input to the original primary chat records
    /// across runtime preparation. No prompt or history is read here.
    pub(super) fn validate(&self, host: &Host, target: &WorkspaceTarget) -> Result<()> {
        let (path, pin) = host.workspaces.launch.as_ref().ok_or(CHANGED)?;
        let parked = host.workspaces.parked.get(path).ok_or(CHANGED)?;
        let id = self.source.id;
        let repo = &host.runtime.repository;
        if path != &target.path
            || target.session.is_some()
            || parked.directory != target.identity
            || !pin.is_current()
            || !self.origin.is_current()
            || host.check_workspace_owner(id)? != self.source
            || !host.live_owner_matches(&self.source)
            || !host
                .state
                .tabs
                .find(id)
                .is_some_and(|tab| tab.owns(&self.source))
            || parked.session != self.previous.as_ref().map(|row| row.id)
            || !parked.input.tabs().running.is_empty()
        {
            return Err(CHANGED);
        }
        let workspace = normalize_path(path);
        if let Some(row) = &self.previous {
            let tabs = parked.input.tabs();
            if row.workspace_path != workspace
                || row.model_id != parked.model
                || !tabs.find(row.id).is_some_and(|tab| tab.owns(row))
                || !tabs.accepts_chat(row)
                || repo.get_session(row.id).map_err(|_| STORAGE)?.as_ref() != Some(row)
            {
                return Err(CHANGED);
            }
        }
        let owners = std::iter::once(&self.source).chain(self.previous.as_ref());
        let ids: Vec<_> = owners.clone().map(|row| row.id).collect();
        if !repo
            .unarchived_session_owners(&ids, false)
            .map_err(|_| STORAGE)?
            .iter()
            .map(|(id, root, created)| (*id, root, *created))
            .eq(owners.map(|row| (row.id, &row.workspace_path, row.created_at)))
        {
            return Err(CHANGED);
        }
        checkout::check_shells(repo, &host.runtime.workspace_key)?;
        checkout::check_shells(repo, &workspace)
    }
}
