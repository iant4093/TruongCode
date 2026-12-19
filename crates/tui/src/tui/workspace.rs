//! The workspace picker holds a snapshot of the user's choices. An Enter
//! press names the directory and chat that were actually on screen, so a
//! reordered session list cannot silently retarget it.
use std::path::PathBuf;

use uuid::Uuid;

use super::state::{AppState, Effect, NoticeKind, Overlay, UserShell};

/// Read-only sources for the workspace picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceList {
    /// The most recently used root chat in each local project.
    Projects,
    /// Existing Git checkouts of the displayed repository.
    Worktrees,
    /// Preview the exact path passed to /open, relative to this workspace.
    Folder(PathBuf),
}

/// A host action is scoped to the session in which it was requested.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceAction {
    /// Load a list without building a runtime or changing the current chat.
    Browse {
        list: WorkspaceList,
        query: String,
        selected: Option<PathBuf>,
    },
    /// Revalidate the chosen destination before staging its runtime.
    Switch(WorkspaceTarget),
    /// Replace the runtime while keeping the current chat.
    Reload,
}

/// Identity saved with a displayed row. No shell commands or configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceTarget {
    pub(super) path: PathBuf,
    pub(super) identity: DirectoryId,
    pub(super) session: Option<Uuid>,
    pub(super) repository: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DirectoryId {
    pub(super) device: u64,
    pub(super) file: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WorkspaceRow {
    pub(super) target: WorkspaceTarget,
    pub(super) label: String,
    pub(super) current: bool,
    pub(super) resume: String,
}

/// Filter state belongs to this modal. It never edits the prompt beneath it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceMenu {
    pub(super) session: Uuid,
    pub(super) list: WorkspaceList,
    pub(super) rows: Vec<WorkspaceRow>,
    pub(super) matches: Vec<usize>,
    pub(super) selected: usize,
    pub(super) query: String,
}

impl WorkspaceMenu {
    pub(super) fn new(
        session: Uuid,
        list: WorkspaceList,
        rows: Vec<WorkspaceRow>,
        query: &str,
        selected: Option<PathBuf>,
    ) -> Self {
        let mut menu = Self {
            session,
            list,
            rows,
            matches: Vec::new(),
            selected: 0,
            query: String::new(),
        };
        menu.edit(Some(query));
        if let Some(path) = selected {
            menu.selected = menu
                .matches
                .iter()
                .position(|&i| menu.rows[i].target.path == path)
                .unwrap_or_default();
        }
        menu
    }

    pub(super) fn title(&self) -> &'static str {
        match self.list {
            WorkspaceList::Projects => "Recent projects",
            WorkspaceList::Worktrees => "Git worktrees",
            WorkspaceList::Folder(_) => "Open folder",
        }
    }

    pub(super) fn selection(&self) -> Option<&WorkspaceRow> {
        self.matches
            .get(self.selected)
            .and_then(|&index| self.rows.get(index))
    }

    pub(super) fn edit(&mut self, text: Option<&str>) {
        if let Some(text) = text {
            let room = 256usize.saturating_sub(self.query.chars().count());
            self.query
                .extend(text.chars().filter(|c| !c.is_control()).take(room));
        } else {
            self.query.pop();
        }
        let query = self.query.to_lowercase();
        self.selected = 0;
        self.matches = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let text = format!("{} {} {}", row.label, row.resume, row.target.path.display())
                    .to_lowercase();
                query
                    .split_whitespace()
                    .all(|word| text.contains(word))
                    .then_some(i)
            })
            .collect();
    }
}

impl AppState {
    pub(super) fn workspace_idle(&self, session: Uuid) -> bool {
        self.session_id == Some(session)
            && self.worker_parent.is_none()
            && self.user_shell == UserShell::Off
            && !self.busy
            && !self.cancelling
            && self.pending_permission.is_none()
            && self.permission_backlog.is_empty()
            && self.pending_question.is_none()
            && self.question_backlog.is_empty()
            && self.pending_secret.is_none()
            && self.secret_backlog.is_empty()
            && !self.overlay.is_modal()
    }

    pub(super) fn workspace_command(
        &mut self,
        list: Option<WorkspaceList>,
        query: String,
        slash: bool,
    ) -> Vec<Effect> {
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        self.suppress_repeat = true;
        if !self.workspace_idle(session) {
            self.push_notice(
                NoticeKind::Warning,
                "Use workspace commands from an idle primary chat.",
            );
            return Vec::new();
        }
        if slash {
            self.composer.clear();
        }
        self.overlay = Overlay::None;
        let action = match list {
            None => WorkspaceAction::Reload,
            Some(list) => WorkspaceAction::Browse {
                list,
                query,
                selected: None,
            },
        };
        vec![Effect::Workspace { session, action }]
    }

    pub(super) fn refresh_workspaces(&mut self, toggle: bool) -> Vec<Effect> {
        let Overlay::Workspaces(menu) = &self.overlay else {
            return Vec::new();
        };
        let list = match (&menu.list, toggle) {
            (WorkspaceList::Worktrees, true) => WorkspaceList::Projects,
            (_, true) => WorkspaceList::Worktrees,
            (current, false) => current.clone(),
        };
        let selected = menu.selection().map(|row| row.target.path.clone());
        let query = if toggle {
            String::new()
        } else {
            menu.query.clone()
        };
        let session = menu.session;
        self.overlay = Overlay::None;
        self.suppress_repeat = true;
        vec![Effect::Workspace {
            session,
            action: WorkspaceAction::Browse {
                list,
                query,
                selected,
            },
        }]
    }
}
