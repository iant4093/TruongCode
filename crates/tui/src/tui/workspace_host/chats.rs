//! Direct chat selection never falls back to a project's latest chat.
//! Listing uses repository metadata and verifies only known local roots.
use super::*;
use crate::{
    tui::{
        palette::unsafe_character,
        state::pins::Scope,
        workspace::{ChatSelection, OlderChats, RECENT_CHAT_LIMIT},
    },
    worktrees::WorkspaceDirectory,
};
use std::sync::Arc;

pub(super) fn pin_pair(
    host: &Host,
    target: &WorkspaceTarget,
) -> Result<Option<(WorkspaceDirectory, WorkspaceDirectory)>> {
    if target.chat.is_none() {
        return Ok(None);
    }
    let pin = |path| WorkspaceDirectory::open(path).map_err(|_| STALE);
    Ok(Some((
        pin(&host.runtime.workspace_root)?,
        pin(&target.path)?,
    )))
}

pub(super) fn directory(text: &str) -> Option<DirectoryId> {
    // Do not interpret a saved UNC path or device name as a local project.
    let path = Path::new(text);
    if text.len() > 4096
        || !path.is_absolute()
        || text.starts_with("//")
        || text.contains('\\')
        || text.chars().any(unsafe_character)
    {
        return None;
    }
    let canonical = canonicalize_workspace(path).ok()?;
    if normalize_path(&canonical) != text {
        return None;
    }
    directory_id(path).ok()
}

pub(super) fn labels(row: &SessionRecord) -> (String, String) {
    // Match only the one-line projection that is eligible for display.
    let title: String = row
        .title
        .chars()
        .take(1024)
        .filter(|&c| !unsafe_character(c))
        .collect();
    let title = one_line(&title);
    let path = Path::new(&row.workspace_path);
    let label = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned();
    (
        label,
        if title.is_empty() {
            "Untitled chat".to_owned()
        } else {
            title
        },
    )
}

impl Host {
    pub(super) fn chat_menu(
        &self,
        list: WorkspaceList,
        query: &str,
        selected: Option<PathBuf>,
    ) -> Result<WorkspaceMenu> {
        let source = self.check_workspace_owner(self.session_id)?;
        let pins = self.chat_pins();
        let page = self
            .runtime
            .repository
            .primary_chat_window(
                RECENT_CHAT_LIMIT,
                &self.runtime.workspace_key,
                pins.as_ref().map_or(&[], |p| p.keys.as_slice()),
            )
            .map_err(|_| STORAGE)?;
        if !page.pinned.is_empty() && self.chat_pins() != pins {
            return Err(STALE);
        }
        let rows = self.chat_choices(
            source.clone(),
            page.recent,
            pins.map(|p| (p.scope, page.pinned)),
        )?;
        if rows.is_empty() && page.after.is_none() {
            return Err("No saved primary chats are available in local projects.");
        }
        let mut menu = WorkspaceMenu::new(self.session_id, list, rows, query, selected);
        menu.older = page.after.map(|initial| {
            Box::new(OlderChats {
                source,
                initial: initial.clone(),
                next: Some(initial),
                base: menu.rows.len(),
                searched: false,
            })
        });
        Ok(menu)
    }

    pub(super) fn chat_choices(
        &self,
        source: SessionRecord,
        recent: Vec<SessionRecord>,
        pins: Option<(Scope, Vec<SessionRecord>)>,
    ) -> Result<Vec<WorkspaceRow>> {
        let source = Arc::new(source);
        if !self
            .state
            .tabs
            .find(source.id)
            .is_some_and(|tab| tab.owns(&source))
        {
            return Err(STALE);
        }
        let source_dir = self.workspaces.current.ok_or(STALE)?;
        let mut directories = HashMap::new();
        let mut rows = Vec::new();
        // Keep every ordinary recent chat, but show a pinned one only at
        // its pin position. Older pins still require full ID lookup review.
        let recent_ids: HashSet<_> = recent.iter().map(|row| row.id).collect();
        let mut shown = HashSet::new();
        let pinned = pins.into_iter().flat_map(|(scope, rows)| {
            let scope = Arc::new(scope);
            rows.into_iter().map(move |row| (row, Some(scope.clone())))
        });
        for (destination, pin) in pinned.chain(recent.into_iter().map(|row| (row, None))) {
            if !shown.insert(destination.id) {
                continue;
            }
            let (label, resume) = labels(&destination);
            let Some(identity) = *directories
                .entry(destination.workspace_path.clone())
                .or_insert_with(|| directory(&destination.workspace_path))
            else {
                continue;
            };
            let path = PathBuf::from(&destination.workspace_path);
            if self
                .workspaces
                .parked
                .get(&path)
                .is_some_and(|saved| saved.directory != identity)
            {
                continue;
            }
            rows.push(WorkspaceRow {
                label,
                resume,
                current: destination.id == source.id,
                target: WorkspaceTarget {
                    path,
                    identity,
                    session: Some(destination.id),
                    repository: None,
                    project: None,
                    chat: Some(Arc::new(ChatSelection {
                        source: source.clone(),
                        directory: source_dir,
                        outside_recent: !recent_ids.contains(&destination.id),
                        pin,
                        destination,
                    })),
                },
            });
        }
        Ok(rows)
    }

    /// Only an explicit complete ID missing from the page can request this
    /// lookup. It cannot survive an edit or issue a second read on repaint.
    pub(in crate::tui::app) fn resolve_chat_lookup(&mut self) {
        let Overlay::Workspaces(menu) = &mut self.state.overlay else {
            return;
        };
        let Some(id) = menu.lookup_request.take() else {
            return;
        };
        if !self.state.can_change_session_scope()
            || self.subtask.is_some()
            || self.runner.config().session_id != self.session_id
            || self.runner.config().workspace_root != self.runtime.workspace_root
            || self.runner.mode() != self.state.mode
            || !self.history_input_ready()
            || !self.permits_mention_target(id)
        {
            return;
        }
        // Check the current primary owner in the same nonblocking snapshot
        // as the requested ID. The ordinary Enter guard runs independently
        // after the complete folder and ID have been painted.
        let result = self.runtime.repository.try_primary_chat_pair(
            self.session_id,
            self.active_agent.as_deref(),
            id,
        );
        let Overlay::Workspaces(menu) = &mut self.state.overlay else {
            return;
        };
        let (source, destination) = match result {
            Ok(Some(pair)) => pair,
            Ok(None) => return,
            Err(_) => {
                menu.scope_error = Some("Saved chats unavailable. Press F5 to retry.");
                return;
            }
        };
        if source.workspace_path != self.runtime.workspace_key
            || source.mode != self.state.mode
            || source.model_id != self.state.model_id
            || !menu.accepts_lookup(&destination)
            || menu.rows.first().is_some_and(|row| {
                row.target.chat.as_ref().is_none_or(|chat| {
                    *chat.source != source || Some(chat.directory) != self.workspaces.current
                })
            })
        {
            return;
        }
        if let Ok(mut rows) = self.chat_choices(source, vec![destination], None) {
            if let (Some(row), Overlay::Workspaces(menu)) = (rows.pop(), &mut self.state.overlay) {
                menu.show_lookup(row);
            }
        }
    }

    pub(super) fn validate_chat(
        &self,
        source: &SessionRecord,
        target: &WorkspaceTarget,
        selection: &ChatSelection,
    ) -> Result<SessionRecord> {
        let row = &selection.destination;
        let repo = &self.runtime.repository;
        if let Some(scope) = &selection.pin {
            if row.workspace_path != self.runtime.workspace_key
                || target.identity != scope.project
                || !self.chat_pins().is_some_and(|pins| {
                    pins.scope == **scope && pins.keys.contains(&(row.id, row.created_at))
                })
            {
                return Err(STALE);
            }
        }
        if !self.directory_policy_current()
            || source != selection.source.as_ref()
            // The primary agent is stored separately from the session row.
            // Another client can change it without touching either timestamp.
            || self.state.active_agent != self.active_agent
            || repo.get_session_agent(source.id).map_err(|_| STORAGE)? != self.active_agent
            || Some(selection.directory) != self.workspaces.current
            || !self
                .state
                .tabs
                .find(source.id)
                .is_some_and(|tab| tab.owns(source))
            || target.repository.is_some()
            || target.session != Some(row.id)
            || row.parent_id.is_some()
            || row.workspace_path != normalize_path(&target.path)
            || repo.get_session(row.id).map_err(|_| STORAGE)?.as_ref() != Some(row)
            || repo
                .unarchived_session_owners(&[row.id], false)
                .map_err(|_| STORAGE)?
                != [(row.id, row.workspace_path.clone(), row.created_at)]
        {
            return Err(STALE);
        }

        if target.path == self.runtime.workspace_root {
            if !self.state.tabs.accepts_chat(row) {
                return Err(STALE);
            }
        } else {
            let project = repo
                .list_sessions_for_workspace(&row.workspace_path, None)
                .map_err(|_| STORAGE)?;
            if project.iter().any(|r| {
                BackgroundShells::global().list(r.id).iter().any(|entry| {
                    entry.workspace_root() == target.path && entry.status().is_running()
                })
            }) {
                return Err("A background shell is still running in the selected project.");
            }
            if let Some(saved) = self.workspaces.parked.get(&target.path) {
                let tabs = saved.input.tabs();
                if !tabs.accepts_chat(row) {
                    return Err(STALE);
                }
                if let Some(active) = saved.session {
                    let owner = project.iter().find(|item| item.id == active).ok_or(STALE)?;
                    if owner.parent_id.is_some()
                        || !tabs.find(active).is_some_and(|tab| tab.owns(owner))
                    {
                        return Err(STALE);
                    }
                }
            }
        }
        Ok(row.clone())
    }

    pub(super) async fn open_local_chat(&mut self, target: WorkspaceTarget) -> Result<()> {
        let row = self.validate_target(&target).await?.ok_or(STALE)?;
        if row.id == self.session_id {
            self.state
                .push_notice(NoticeKind::Info, "This chat is already open.");
            return Ok(());
        }
        // A model change requires an asynchronous rebuild. Keep the old
        // runtime active until the same final checks as a project switch.
        if row.model_id != self.runtime.model.id {
            return self.replace_workspace(target, false).await;
        }
        let repo = &self.runtime.repository;
        let messages =
            super::super::load_replay(repo, &row, self.options.mini_replay).map_err(|_| STORAGE)?;
        if repo
            .get_session_agent(row.id)
            .map_err(|_| STORAGE)?
            .is_some_and(|name| self.runtime.custom_primary_agent(&name).is_none())
        {
            return Err(
                "The selected primary agent is unavailable. Check its configuration first.",
            );
        }
        if self.validate_target(&target).await?.as_ref() != Some(&row) {
            return Err(STALE);
        }
        // Already on the requested model, so normal tab activation does
        // not perform an asynchronous model switch.
        self.activate_session(row, &messages).await;
        self.state.suppress_repeat = true;
        Ok(())
    }
}
