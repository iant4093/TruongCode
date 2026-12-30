//! The workspace picker holds a snapshot of the user's choices. An Enter
//! press names the directory and chat that were actually on screen, so a
//! reordered session list cannot silently retarget it.
use std::borrow::Cow;
use std::cmp::Reverse;
use std::path::PathBuf;

use opencode_storage::repository::{PrimaryChatCursor, SessionRecord};
use uuid::Uuid;

use super::state::{AppState, Effect, NoticeKind, Overlay};

/// Read-only sources for the workspace picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceList {
    /// The most recently used root chat in each local project.
    Projects,
    /// Saved, non-archived primary chats across local projects.
    Chats {
        /// Highlight this exact chat if a refresh changes row order.
        focus: Option<Uuid>,
    },
    /// Existing Git checkouts of the displayed repository.
    Worktrees,
    /// Existing projects and sibling checkouts available for a reviewed move.
    Move,
    /// Preview the exact path passed to /open, relative to this workspace.
    Folder(PathBuf),
}

pub(super) const RECENT_CHAT_LIMIT: usize = opencode_storage::repository::PRIMARY_CHAT_LIMIT;

impl WorkspaceList {
    pub(super) fn is_chats(&self) -> bool {
        matches!(self, Self::Chats { .. })
    }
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
    /// Preview or create only the worktree named by this visible form.
    Checkout(Uuid),
    /// Inspect the selected project's registered checkouts on a worker.
    ProjectWorktrees(Uuid),
    /// Explicit continuation of an all-project metadata query.
    OlderChats(Uuid),
    /// Revalidate the chosen destination before staging its runtime.
    Switch(WorkspaceTarget),
    /// Review changes to the current chat without altering either workspace.
    ReviewMove(WorkspaceTarget),
    /// Commit only after explicit confirmation and a fresh ownership check.
    Move(Box<MoveReview>),
    /// Replace the runtime while keeping the current chat.
    Reload,
}

/// The selected family and open directory survive until dismissal or confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveReview {
    pub(super) visible: bool,
    pub(super) family: opencode_storage::repository::SessionMoveReview,
    /// A tool proposal also pins the reviewed Git metadata through commit.
    pub(super) proposal: Option<std::sync::Arc<crate::worktrees::ReviewedWorktreeMove>>,
    pub(super) destination: WorkspaceTarget,
    pub(super) directory: std::sync::Arc<crate::worktrees::WorkspaceDirectory>,
}

/// Identity saved with a displayed row. No shell commands or configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceTarget {
    pub(super) path: PathBuf,
    pub(super) identity: DirectoryId,
    pub(super) session: Option<Uuid>,
    pub(super) repository: Option<String>,
    pub(super) chat: Option<std::sync::Arc<ChatSelection>>,
    pub(super) project: Option<std::sync::Arc<super::app::workspace_host::ProjectSelection>>,
}

/// Bind the exact pair of records rendered in the cross-project chat picker.
/// Older chats in a project must never resolve to its most recent chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ChatSelection {
    pub(super) source: std::sync::Arc<opencode_storage::repository::SessionRecord>,
    pub(super) directory: DirectoryId,
    pub(super) destination: opencode_storage::repository::SessionRecord,
    pub(super) pin: Option<std::sync::Arc<super::state::pins::Scope>>,
    pub(super) outside_recent: bool,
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

/// A chat title is a useful way to find its project, but never a stronger
/// match than the name or path of the project itself.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum FolderMatch {
    Path(bool),
    Name(bool),
    Label,
    Directory,
    Chat,
    Fuzzy(Reverse<i64>, usize),
}

// SQLite stores slash-separated roots. On Windows the same directory
// can also appear with native separators in the query or chat title.
// Only fold for comparison. Keep the reviewed target and input verbatim.
fn folder_text(text: &str) -> Cow<'_, str> {
    if cfg!(windows) && text.contains('\\') {
        return Cow::Owned(text.replace('\\', "/"));
    }
    Cow::Borrowed(text)
}

impl WorkspaceRow {
    fn folder_match(&self, query: &str, folded: &str) -> Option<FolderMatch> {
        let path = &self.target.path;
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        let directory = path.to_string_lossy();
        let directory = folder_text(&directory);
        let lower_path = directory.to_lowercase();
        if lower_path == folded {
            return Some(FolderMatch::Path(directory != query));
        }
        if name.to_lowercase() == folded {
            return Some(FolderMatch::Name(name != query));
        }
        let label = folder_text(&self.label).to_lowercase();
        let words = || folded.split_whitespace();
        if words().all(|word| label.contains(word)) {
            return Some(FolderMatch::Label);
        }
        if words().all(|word| label.contains(word) || lower_path.contains(word)) {
            return Some(FolderMatch::Directory);
        }
        let resume = folder_text(&self.resume).to_lowercase();
        if words()
            .all(|word| label.contains(word) || lower_path.contains(word) || resume.contains(word))
        {
            return Some(FolderMatch::Chat);
        }

        // Abbreviations apply to one short name at a time. Do not match
        // through an ancestor path, checkout status or unrelated chat text.
        if query.contains(char::is_whitespace) || query.contains(['/', '\\', '"', '\'']) {
            return None;
        }
        let branch = self
            .label
            .strip_prefix(name.as_ref())
            .and_then(|suffix| suffix.strip_prefix(" · "))
            .and_then(|suffix| suffix.split_whitespace().next());
        std::iter::once(name.as_ref())
            .chain(branch)
            .filter(|field| field.len() <= 1024)
            .filter_map(|field| {
                let hit = super::completions::fuzzy_match(query, field)?;
                Some(FolderMatch::Fuzzy(
                    Reverse(hit.score),
                    field.chars().count(),
                ))
            })
            .min()
    }
}

/// Filter state belongs to this modal. It never edits the prompt beneath it.
#[derive(Clone, PartialEq, Eq)]
pub struct WorkspaceMenu {
    pub(super) session: Uuid,
    pub(super) list: WorkspaceList,
    pub(super) rows: Vec<WorkspaceRow>,
    pub(super) matches: Vec<usize>,
    pub(super) selected: usize,
    pub(super) query: String,
    pub(super) review: Option<Box<MoveReview>>,
    pub(super) checkout: Option<Box<super::checkout::Form>>,
    pub(super) visible_chat: Option<Uuid>,
    pub(super) lookup_ticket: Option<Uuid>,
    /// One attempt per exact edit. A hit replaces the displayed rows only
    /// until that query changes, without promoting it to a recent chat.
    pub(super) lookup_request: Option<Uuid>,
    recent_chats: Option<Vec<WorkspaceRow>>,
    pub(super) older: Option<Box<OlderChats>>,
    pub(super) scope_error: Option<&'static str>,
    // A rejected paste must not leave the previous filter actionable after
    // focus, refresh, or switching to a different scope.
    pub(super) filter_rejected: bool,
    // Captures the exact destination and its displayed session metadata.
    pub(super) visible_folder: Option<Box<WorkspaceRow>>,
    // The original picker is restored intact. No history, disk or Git
    // lookup is needed to return to the chosen project.
    pub(super) projects: Option<Box<WorkspaceMenu>>,
    pub(super) inspecting: Option<std::sync::Arc<Uuid>>,
    pub(super) requested: Option<Uuid>,
}

/// Retain the recent page, including pins, and at most one additional
/// metadata page. No extra chat rows survive a query change.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct OlderChats {
    pub(super) source: SessionRecord,
    pub(super) initial: PrimaryChatCursor,
    pub(super) next: Option<PrimaryChatCursor>,
    pub(super) base: usize,
    pub(super) searched: bool,
}

pub(super) fn matches_chat_text(
    query: &str,
    label: &str,
    title: &str,
    path: &std::path::Path,
    session: Option<Uuid>,
) -> bool {
    let mut text = format!("{label} {title} {}", path.display()).to_lowercase();
    if let Some(id) = session {
        text.push(' ');
        text.push_str(&id.to_string());
    }
    query.split_whitespace().all(|word| text.contains(word))
}

impl std::fmt::Debug for WorkspaceMenu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceMenu")
            .field("scope", &self.title())
            .field("matches", &self.matches.len())
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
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
            review: None,
            checkout: None,
            visible_chat: None,
            lookup_ticket: None,
            lookup_request: None,
            recent_chats: None,
            older: None,
            scope_error: None,
            filter_rejected: false,
            visible_folder: None,
            projects: None,
            inspecting: None,
            requested: None,
        };
        menu.edit(Some(query));
        if let Some(path) = selected {
            menu.selected = menu
                .matches
                .iter()
                .position(|&i| {
                    let target = &menu.rows[i].target;
                    target.path == path
                        && match menu.list {
                            WorkspaceList::Chats { focus } => target.session == focus,
                            _ => true,
                        }
                })
                .unwrap_or_default();
        }
        menu
    }

    pub(super) fn title(&self) -> &'static str {
        match self.list {
            WorkspaceList::Projects => "Recent projects",
            WorkspaceList::Chats { .. } => "Chats across projects",
            WorkspaceList::Move => "Move chat to",
            WorkspaceList::Worktrees if self.projects.is_some() => "Project worktrees",
            WorkspaceList::Worktrees => "Git worktrees",
            WorkspaceList::Folder(_) => "Open folder",
        }
    }

    pub(super) fn selection(&self) -> Option<&WorkspaceRow> {
        self.matches
            .get(self.selected)
            .and_then(|&index| self.rows.get(index))
    }

    pub(super) fn current_worktrees(&self) -> bool {
        self.list == WorkspaceList::Worktrees && self.projects.is_none() && self.can_page()
    }

    pub(super) fn can_page(&self) -> bool {
        self.review.is_none()
            && self.checkout.is_none()
            && !matches!(self.list, WorkspaceList::Folder(_))
    }

    fn exact_id(filter: &super::sessions::ChatFilter<'_>) -> Option<Uuid> {
        filter
            .literal()
            .or_else(|| super::sessions::bare_id(&filter.text))
    }

    pub(super) fn older_available(&self) -> bool {
        self.list.is_chats()
            && !self.filter_rejected
            && self.review.is_none()
            && self.checkout.is_none()
            && self.recent_chats.is_none()
            && self.older.as_ref().is_some_and(|page| page.next.is_some())
            && !self.query.trim().is_empty()
            && super::sessions::ChatFilter::parse(&self.query).is_some_and(|filter| {
                Self::exact_id(&filter).is_none()
                    && !filter.text.split_whitespace().any(|word| {
                        word.to_ascii_lowercase().starts_with("@session:")
                            || Uuid::parse_str(word).is_ok()
                    })
            })
    }

    pub(super) fn older_selection(&self) -> Option<&OlderChats> {
        let index = *self.matches.get(self.selected)?;
        self.older
            .as_deref()
            .filter(|page| page.searched && index >= page.base)
    }

    pub(super) fn show_older(&mut self, rows: Vec<WorkspaceRow>, next: Option<PrimaryChatCursor>) {
        self.invalidate();
        let Some(page) = &mut self.older else { return };
        self.rows.truncate(page.base);
        self.matches.retain(|&index| index < page.base);
        self.selected = if rows.is_empty() {
            0
        } else {
            self.matches.len()
        };
        self.rows.extend(rows);
        self.matches.extend(page.base..self.rows.len());
        page.searched = true;
        page.next = next;
    }

    // An invalidated scan can no longer vouch for a previous older page.
    // Drop those titles and the cursor. F5 obtains a new recent snapshot.
    pub(super) fn reject_older(&mut self, reason: &'static str) {
        self.invalidate();
        if let Some(page) = self.older.take() {
            self.rows.truncate(page.base);
            self.matches.retain(|&index| index < page.base);
            self.selected = 0;
        }
        self.scope_error = Some(reason);
    }

    /// Bare UUIDs outside the recent snapshot need the same single-use
    /// review as explicit mentions. Ordinary recent rows keep their routing.
    pub(super) fn reviewed_id(&self) -> Option<Uuid> {
        if self.older_selection().is_some() {
            return self.selection()?.target.session;
        }
        let filter = super::sessions::ChatFilter::parse(&self.query)?;
        if self.recent_chats.is_some()
            || self
                .selection()
                .and_then(|row| row.target.chat.as_ref())
                .is_some_and(|chat| chat.outside_recent)
        {
            Self::exact_id(&filter)
        } else {
            filter.literal()
        }
    }

    pub(super) fn accepts_lookup(&self, row: &opencode_storage::repository::SessionRecord) -> bool {
        self.list.is_chats()
            && self.recent_chats.is_none()
            && self.matches.is_empty()
            && self.scope_error.is_none()
            && super::sessions::ChatFilter::parse(&self.query).is_some_and(|filter| {
                Self::exact_id(&filter) == Some(row.id) && filter.matches_project(row)
            })
    }

    pub(super) fn show_lookup(&mut self, row: WorkspaceRow) {
        self.invalidate_layout();
        self.recent_chats = Some(std::mem::replace(&mut self.rows, vec![row]));
        self.matches = vec![0];
        self.selected = 0;
    }

    pub(super) fn lookup_target(&self, ticket: Uuid, id: Uuid) -> Option<WorkspaceTarget> {
        if !self.list.is_chats()
            || self.loading()
            || self.lookup_ticket != Some(ticket)
            || self.visible_chat != Some(id)
            || self.reviewed_id() != Some(id)
        {
            return None;
        }
        self.selection()
            .filter(|row| row.target.session == Some(id) && row.target.chat.is_some())
            .map(|row| row.target.clone())
    }

    pub(super) fn invalidate(&mut self) {
        if !self.filter_rejected {
            self.scope_error = None;
        }
        self.invalidate_layout();
    }

    // Resizing invalidates every reviewed target. A refusal still describes
    // the same query and must remain visible until that selection changes.
    pub(super) fn invalidate_layout(&mut self) {
        self.visible_chat = None;
        self.lookup_ticket = None;
        self.visible_folder = None;
        self.inspecting = None;
        self.requested = None;
        if let Some(review) = self.review.as_mut() {
            review.visible = false;
        }
        if let Some(checkout) = self.checkout.as_mut() {
            checkout.disarm();
        }
    }

    pub(super) fn loading(&self) -> bool {
        self.inspecting.is_some() || self.requested.is_some()
    }

    pub(super) fn project(&self) -> Option<&WorkspaceRow> {
        if self.filter_rejected {
            return None;
        }
        let menu = self.projects.as_deref().unwrap_or(self);
        let row = menu.selection()?;
        (menu.list == WorkspaceList::Projects
            && menu.session == self.session
            && row.target.session.is_some()
            && row.target.project.is_none()
            && (self.projects.is_some() || self.visible_folder.as_deref() == Some(row)))
        .then_some(row)
    }

    pub(super) fn can_clear_filter(&self) -> bool {
        self.review.is_none()
            && self.checkout.is_none()
            && (self.filter_rejected || !self.query.is_empty())
    }

    pub(super) fn clear_filter(&mut self) {
        if self.can_clear_filter() {
            self.query.clear();
            self.edit(None);
        }
    }

    pub(super) fn edit(&mut self, text: Option<&str>) {
        if self.review.is_some()
            || self.checkout.is_some()
            || (self.filter_rejected && text == Some(""))
        {
            return;
        }
        self.filter_rejected = false;
        self.invalidate();
        self.lookup_request = None;
        if let Some(recent) = self.recent_chats.take() {
            self.rows = recent;
        }
        if let Some(page) = &mut self.older {
            self.rows.truncate(page.base);
            page.searched = false;
            page.next = Some(page.initial.clone());
        }
        if let Some(text) = text {
            let room = 256usize.saturating_sub(self.query.chars().count());
            if !super::sessions::plain_filter(text, room) {
                self.selected = 0;
                self.matches.clear();
                self.filter_rejected = true;
                self.scope_error = Some("Use one plain line of up to 256 characters.");
                return;
            }
            self.query.push_str(text);
        } else {
            self.query.pop();
        }
        self.selected = 0;
        if matches!(
            self.list,
            WorkspaceList::Projects | WorkspaceList::Worktrees
        ) {
            let query = self.query.trim();
            if query.is_empty() {
                self.matches = (0..self.rows.len()).collect();
                return;
            }
            let query = folder_text(query);
            let folded = query.to_lowercase();
            let mut ranked: Vec<_> = self
                .rows
                .iter()
                .enumerate()
                .filter_map(|(i, row)| Some((row.folder_match(&query, &folded)?, i)))
                .collect();
            // Keep the host's original order on ties, including refreshes of
            // an older, explicitly selected checkout.
            ranked.sort_unstable();
            self.matches = ranked.into_iter().map(|(_, i)| i).collect();
            return;
        }
        let filter = if self.list.is_chats() {
            let Some(filter) = super::sessions::ChatFilter::parse(&self.query) else {
                self.matches.clear();
                return;
            };
            Some(filter)
        } else {
            None
        };
        let query = filter
            .as_ref()
            .map_or(self.query.as_str(), |f| f.text.as_ref())
            .to_lowercase();
        // The local picker treats a full UUID as an identity. Keep that
        // invariant when crossing scopes, even if a title imitates it.
        let exact = filter.as_ref().and_then(Self::exact_id);
        self.matches = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                if let Some(filter) = &filter {
                    let chat = row.target.chat.as_ref()?;
                    if !filter.matches_project(&chat.destination) {
                        return None;
                    }
                    if let Some(id) = exact {
                        return (row.target.session == Some(id)).then_some(i);
                    }
                }
                matches_chat_text(
                    &query,
                    &row.label,
                    &row.resume,
                    &row.target.path,
                    row.target.chat.as_ref().map(|chat| chat.destination.id),
                )
                .then_some(i)
            })
            .collect();
        self.lookup_request = exact.filter(|&id| {
            !id.is_nil()
                && self.matches.is_empty()
                && !self.rows.iter().any(|row| row.target.session == Some(id))
        });
    }
}

impl AppState {
    pub(super) fn workspace_idle(&self, session: Uuid) -> bool {
        self.session_id == Some(session)
            && self.worker_parent.is_none()
            && self.tab_idle()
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
            if list == Some(WorkspaceList::Worktrees)
                && (self.composer.has_recall_draft()
                    || self.composer.cursor() != self.composer.chars().len()
                    || self.composer.chars().iter().any(|ch| ch.is_control()))
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Use Ctrl+X W to browse worktrees without changing your draft.",
                );
                self.refresh_completion_overlay();
                return Vec::new();
            }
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

    pub(super) fn choose_workspace(&mut self, move_requested: bool) -> Vec<Effect> {
        let Overlay::Workspaces(menu) = &self.overlay else {
            return Vec::new();
        };
        let Some(row) = menu.selection() else {
            return Vec::new();
        };
        if self.paging_chats
            || menu.review.is_some()
            || menu.checkout.is_some()
            || menu.loading()
            || (menu.projects.is_some() && (move_requested || row.target.project.is_none()))
            || !self.tab_idle()
            || self.worker_parent.is_some()
            || self.session_id != Some(menu.session)
        {
            return Vec::new();
        }
        if menu.list.is_chats() {
            if move_requested
                || menu.visible_chat.is_none()
                || menu.visible_chat != row.target.session
                || menu
                    .reviewed_id()
                    .is_some_and(|id| Some(id) != row.target.session)
                || row.target.chat.is_none()
            {
                return Vec::new();
            }
            if let Some(id) = menu.reviewed_id() {
                let Some(ticket) = menu.lookup_ticket else {
                    return Vec::new();
                };
                self.suppress_repeat = true;
                return vec![Effect::OpenScopedSession { ticket, id }];
            }
            if menu.recent_chats.is_some() {
                return Vec::new();
            }
        } else if menu.visible_folder.as_deref() != Some(row) {
            return Vec::new();
        }
        let action = if move_requested || menu.list == WorkspaceList::Move {
            if row.current || matches!(menu.list, WorkspaceList::Folder(_)) {
                self.push_notice(
                    NoticeKind::Warning,
                    "Choose a different project or a listed Git worktree.",
                );
                return Vec::new();
            }
            WorkspaceAction::ReviewMove(row.target.clone())
        } else {
            WorkspaceAction::Switch(row.target.clone())
        };
        let session = menu.session;
        self.overlay = Overlay::None;
        self.suppress_repeat = true;
        vec![Effect::Workspace { session, action }]
    }

    pub(super) fn confirm_workspace_move(&mut self) -> Vec<Effect> {
        if !self.tab_idle() || self.worker_parent.is_some() {
            return Vec::new();
        }
        let Overlay::Workspaces(menu) = &mut self.overlay else {
            return Vec::new();
        };
        if self.session_id != Some(menu.session)
            || !menu.review.as_ref().is_some_and(|review| review.visible)
        {
            return vec![];
        }
        let Some(review) = menu.review.take() else {
            return Vec::new();
        };
        let session = menu.session;
        self.overlay = Overlay::None;
        self.suppress_repeat = true;
        vec![Effect::Workspace {
            session,
            action: WorkspaceAction::Move(review),
        }]
    }

    pub(super) fn can_change_session_scope(&self) -> bool {
        let Some(session) = self.session_id else {
            return false;
        };
        self.worker_parent.is_none()
            && self.tab_idle()
            && match &self.overlay {
                Overlay::Sessions {
                    action,
                    filter_rejected: false,
                    ..
                } => {
                    action.is_browse()
                        && self
                            .local_scope
                            .as_ref()
                            .is_none_or(|view| view.session == session)
                }
                Overlay::Workspaces(menu) => {
                    menu.session == session
                        && menu.list.is_chats()
                        && !menu.filter_rejected
                        && menu.checkout.is_none()
                        && menu.review.is_none()
                }
                _ => false,
            }
    }

    pub(super) fn search_older_chats(&mut self) -> Vec<Effect> {
        if !self.can_change_session_scope() || self.paging_chats {
            return Vec::new();
        }
        let Overlay::Workspaces(menu) = &mut self.overlay else {
            return Vec::new();
        };
        if menu.loading() || !menu.older_available() {
            return Vec::new();
        }
        self.tabs.picker = None;
        menu.invalidate();
        let ticket = Uuid::new_v4();
        menu.requested = Some(ticket);
        vec![Effect::Workspace {
            session: menu.session,
            action: WorkspaceAction::OlderChats(ticket),
        }]
    }

    pub(super) fn switch_session_scope(&mut self) -> Vec<Effect> {
        let Some(session) = self.session_id.filter(|_| self.can_change_session_scope()) else {
            return vec![];
        };
        self.suppress_repeat = true;
        let all = matches!(self.overlay, Overlay::Sessions { .. });
        if let Overlay::Workspaces(menu) = &mut self.overlay {
            menu.invalidate();
        }
        self.invalidate_local_scope();
        vec![Effect::SessionScope { session, all }]
    }

    pub(super) fn toggle_workspace_chats(&mut self) -> Vec<Effect> {
        let Overlay::Workspaces(menu) = &self.overlay else {
            return Vec::new();
        };
        let list = match menu.list {
            WorkspaceList::Projects => WorkspaceList::Chats { focus: None },
            WorkspaceList::Chats { .. } => WorkspaceList::Projects,
            _ => return Vec::new(),
        };
        self.browse_workspace_list(list, false)
    }

    pub(super) fn inspect_project(&mut self) -> Vec<Effect> {
        if !self.tab_idle() || self.worker_parent.is_some() || self.paging_chats {
            return vec![];
        }
        let Overlay::Workspaces(menu) = &mut self.overlay else {
            return vec![];
        };
        if menu.checkout.is_some()
            || menu.review.is_some()
            || self.session_id != Some(menu.session)
            || menu.loading()
            || menu.project().is_none()
        {
            return vec![];
        }
        let ticket = Uuid::new_v4();
        menu.requested = Some(ticket);
        menu.scope_error = None;
        self.suppress_repeat = true;
        vec![Effect::Workspace {
            session: menu.session,
            action: WorkspaceAction::ProjectWorktrees(ticket),
        }]
    }

    pub(super) fn leave_project(&mut self) -> bool {
        let Overlay::Workspaces(menu) = &mut self.overlay else {
            return false;
        };
        if let Some(previous) = menu.projects.take() {
            *menu = *previous;
        } else if !menu.loading() {
            return false;
        }
        menu.invalidate();
        self.suppress_repeat = true;
        true
    }

    pub(super) fn refresh_workspaces(&mut self, toggle: bool) -> Vec<Effect> {
        let Overlay::Workspaces(menu) = &self.overlay else {
            return Vec::new();
        };
        if menu.projects.is_some() {
            return if toggle {
                self.browse_workspace_list(WorkspaceList::Worktrees, true)
            } else {
                self.inspect_project()
            };
        }
        let list = match (&menu.list, toggle) {
            (WorkspaceList::Move, _) => WorkspaceList::Move,
            (WorkspaceList::Worktrees | WorkspaceList::Chats { .. }, true) => {
                WorkspaceList::Projects
            }
            (_, true) => WorkspaceList::Worktrees,
            (current, false) => current.clone(),
        };
        self.browse_workspace_list(list, toggle)
    }

    fn browse_workspace_list(&mut self, list: WorkspaceList, clear: bool) -> Vec<Effect> {
        let Overlay::Workspaces(menu) = &self.overlay else {
            return Vec::new();
        };
        if menu.filter_rejected
            || menu.review.is_some()
            || menu.checkout.is_some()
            || self.session_id != Some(menu.session)
        {
            return vec![];
        }
        let selected = menu.selection().map(|row| row.target.path.clone());
        let list = if list.is_chats() {
            WorkspaceList::Chats {
                focus: menu.selection().and_then(|row| row.target.session),
            }
        } else {
            list
        };
        let query = if clear && menu.list != WorkspaceList::Move {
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
