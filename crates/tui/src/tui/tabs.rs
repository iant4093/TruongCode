//! In-memory tabs are per workspace. Closing a tab changes navigation only.
//! The host reopens transcripts from SQLite. We retain just what SQLite
//! cannot reconstruct: the local editor, its input history and staged bytes.
use std::collections::{HashMap, VecDeque};
use std::fmt;

use opencode_core::AgentEvent;
use opencode_storage::repository::SessionRecord;
use uuid::Uuid;

use super::state::{AppState, Composer, Effect, NoticeKind, Overlay, TabAction, UserShell};
use crate::cli::attachments::PendingFiles;

const CLOSED_LIMIT: usize = 25;
const FILTER_CHARS: usize = 256;

#[derive(Clone)]
pub(super) struct Tab {
    pub(super) id: Uuid,
    pub(super) parent: Option<Uuid>,
    pub(super) title: String,
    pub(super) unread: bool,
    created: i64,
    updated: i64,
    seen: i64,
}

impl Tab {
    fn from_record(record: &SessionRecord) -> Self {
        Self {
            id: record.id,
            parent: record.parent_id,
            title: title_text(&record.title),
            unread: false,
            created: record.created_at,
            updated: record.updated_at,
            seen: opencode_core::now_millis(),
        }
    }

    pub(super) fn owns(&self, record: &SessionRecord) -> bool {
        self.id == record.id && self.parent == record.parent_id && self.created == record.created_at
    }
}

pub(super) fn title_text(title: &str) -> String {
    let title = super::markdown::sanitize(title)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() {
        "New chat".to_owned()
    } else {
        title
    }
}

struct TabInput {
    owner: Tab,
    composer: Composer,
    files: PendingFiles,
    scroll_back: usize,
}

#[derive(Default)]
pub(super) struct Tabs {
    pub(super) open: Vec<Tab>,
    // Most recently focused first. Never include a foreign session.
    recent: Vec<Uuid>,
    closed: VecDeque<(usize, Tab)>,
    inputs: HashMap<Uuid, TabInput>,
    // Hidden primary chats only. Never retain request details here.
    pub(super) running: HashMap<Uuid, Activity>,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub(super) struct Activity {
    pub(super) waiting: bool,
    pub(super) queued: usize,
}

impl fmt::Debug for Tabs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tabs")
            .field("open", &self.open.len())
            .field("closed", &self.closed.len())
            .finish_non_exhaustive()
    }
}

impl Tabs {
    fn enter(&mut self, row: &SessionRecord) -> Option<TabInput> {
        let tab = Tab::from_record(row);
        let restored = self
            .closed
            .iter()
            .position(|(_, t)| t.id == row.id)
            .and_then(|index| self.closed.remove(index))
            .filter(|(_, t)| t.owns(row));
        if let Some(existing) = self.open.iter_mut().find(|t| t.id == row.id) {
            *existing = tab;
        } else {
            let index = restored.map_or(self.open.len(), |(index, _)| index.min(self.open.len()));
            self.open.insert(index, tab);
        }
        self.recent.retain(|&id| id != row.id);
        self.recent.insert(0, row.id);
        self.inputs
            .remove(&row.id)
            .filter(|input| input.owner.owns(row))
    }

    pub(super) fn seed_fork(&mut self, row: &SessionRecord, history: Vec<String>) {
        let mut composer = Composer::default();
        for prompt in history {
            composer.inherit_prompt(&prompt);
        }
        self.inputs.insert(
            row.id,
            TabInput {
                owner: Tab::from_record(row),
                composer,
                files: PendingFiles::default(),
                scroll_back: 0,
            },
        );
    }

    pub(super) fn close(&mut self, id: Uuid) {
        let Some(index) = self.open.iter().position(|t| t.id == id) else {
            return;
        };
        let tab = self.open.remove(index);
        self.recent.retain(|&other| other != id);
        self.closed.retain(|(_, t)| t.id != id);
        self.closed.push_front((index, tab));
        // Bound only the shortcut stack. Older unsent drafts remain available
        // from /sessions and are never discarded just to make room.
        self.closed.truncate(CLOSED_LIMIT);
    }

    pub(super) fn forget(&mut self, id: Uuid) {
        self.open.retain(|t| t.id != id);
        self.closed.retain(|(_, t)| t.id != id);
        self.recent.retain(|&other| other != id);
        self.inputs.remove(&id);
    }

    pub(super) fn recently_closed(&self) -> Option<&Tab> {
        self.closed.front().map(|(_, t)| t)
    }

    pub(super) fn neighbor(&self, current: Uuid) -> Option<Uuid> {
        self.recent.iter().copied().find(|&id| id != current)
    }

    pub(super) fn cycle(&self, current: Uuid, reverse: bool, unread: bool) -> Option<Uuid> {
        let start = self.open.iter().position(|t| t.id == current)?;
        let len = self.open.len();
        (1..len)
            .map(|step| {
                let delta = if reverse { len - step } else { step };
                &self.open[(start + delta) % len]
            })
            .find(|t| !unread || t.unread)
            .map(|t| t.id)
    }

    pub(super) fn refresh(&mut self, rows: &[SessionRecord], active: Uuid) {
        let index: HashMap<_, _> = rows.iter().map(|row| (row.id, row)).collect();
        let update = |tab: &mut Tab| {
            let Some(row) = index.get(&tab.id).filter(|row| tab.owns(row)) else {
                return false;
            };
            // A global auto_resume = false suppresses wake-ups. The user can
            // still find finished jobs without claiming their output.
            tab.unread = tab.id != active
                && (tab.unread
                    || tab.updated < row.updated_at
                    || opencode_core::background_shells::BackgroundShells::global()
                        .list(tab.id)
                        .iter()
                        .any(|job| {
                            opencode_core::normalize_path(job.workspace_root())
                                == row.workspace_path
                                && !job.notice_claimed()
                                && job
                                    .completion()
                                    .is_some_and(|done| done.completed_at > tab.seen)
                        }));
            tab.title = title_text(&row.title);
            tab.updated = row.updated_at;
            true
        };
        self.open.retain_mut(update);
        self.closed.retain_mut(|(_, tab)| update(tab));
        self.recent
            .retain(|id| self.open.iter().any(|tab| tab.id == *id));
    }

    pub(super) fn rename(&mut self, row: &SessionRecord) {
        if let Some(tab) = self.open.iter_mut().find(|tab| tab.owns(row)) {
            tab.title = title_text(&row.title);
            tab.updated = row.updated_at;
        }
    }

    pub(super) fn mark_unread(&mut self, id: Uuid) {
        if let Some(tab) = self.open.iter_mut().find(|tab| tab.id == id) {
            tab.unread = true;
        }
    }

    pub(super) fn observe(&mut self, event: &AgentEvent, current: Uuid, id: Uuid) {
        let Some(tab) = self.open.iter_mut().find(|t| t.id == id) else {
            return;
        };
        if let AgentEvent::SessionUpdated {
            title, updated_at, ..
        } = event
        {
            if *updated_at >= tab.updated {
                if let Some(title) = title.as_deref().filter(|title| !title.trim().is_empty()) {
                    tab.title = title_text(title);
                }
                tab.updated = *updated_at;
            }
        }
        if id != current
            && matches!(
                event,
                AgentEvent::TextDelta { .. }
                    | AgentEvent::ToolCallCompleted { .. }
                    | AgentEvent::TurnFinished { .. }
                    | AgentEvent::Error { .. }
            )
        {
            tab.unread = true;
        }
    }

    /// An old tab or draft can outlive a deletion followed by an import
    /// under the same UUID. Never restore or discard it on the new record.
    pub(super) fn accepts_chat(&self, row: &SessionRecord) -> bool {
        self.find(row.id).is_none_or(|tab| tab.owns(row))
            && self
                .closed
                .iter()
                .all(|(_, tab)| tab.id != row.id || tab.owns(row))
            && self
                .inputs
                .get(&row.id)
                .is_none_or(|input| input.owner.owns(row))
    }

    pub(super) fn find(&self, id: Uuid) -> Option<&Tab> {
        self.open.iter().find(|tab| tab.id == id)
    }

    fn filter(&self, query: &str) -> Vec<Uuid> {
        let query = query.to_lowercase();
        self.open
            .iter()
            .filter(|tab| {
                let text = format!("{} {}", tab.title, tab.id).to_lowercase();
                query.split_whitespace().all(|token| text.contains(token))
            })
            .map(|tab| tab.id)
            .collect()
    }
}

impl AppState {
    pub(super) fn leave_tab(&mut self) {
        self.park_tab_input(self.session_id, self.scroll_back);
    }

    /// Stash the previously active destination tab before a moved chat takes focus.
    pub(super) fn park_tab_input(&mut self, session: Option<Uuid>, scroll_back: usize) {
        let mut composer = std::mem::take(&mut self.composer);
        let files = std::mem::take(&mut self.pending_files);
        if self.user_shell != UserShell::Off {
            // Shell editing, including secrets, never becomes chat input.
            composer.clear();
        }
        if composer.is_empty()
            && !composer.has_draft_edits()
            && composer.history().is_empty()
            && files.iter().len() == 0
            && scroll_back == 0
        {
            return;
        }
        let Some(owner) = session.and_then(|id| self.tabs.find(id)).cloned() else {
            return;
        };
        self.tabs.inputs.insert(
            owner.id,
            TabInput {
                owner,
                composer,
                files,
                scroll_back,
            },
        );
    }

    pub(super) fn enter_tab(&mut self, record: &SessionRecord) {
        if let Some(saved) = self.tabs.enter(record) {
            self.composer = saved.composer;
            self.pending_files = saved.files;
            self.scroll_back = saved.scroll_back;
            self.follow_latest = self.scroll_back == 0;
        }
    }

    pub(super) fn tab_has_draft(&self, id: Uuid) -> bool {
        self.followups.waiting(id)
            || self
                .tabs
                .running
                .get(&id)
                .is_some_and(|activity| activity.queued > 0)
            || if self.session_id == Some(id) {
                self.user_shell == UserShell::Off && (!self.composer.is_empty() || self.has_files())
            } else {
                self.tabs
                    .inputs
                    .get(&id)
                    .is_some_and(|input| !input.composer.is_empty() || input.files.iter().len() > 0)
            }
    }

    pub(super) fn tab_idle(&self) -> bool {
        !self.busy && self.prompt_available()
    }

    pub(super) fn prompt_available(&self) -> bool {
        !self.cancelling
            && self.user_shell == UserShell::Off
            && self.pending_question.is_none()
            && self.question_backlog.is_empty()
            && self.pending_secret.is_none()
            && self.secret_backlog.is_empty()
            && self.pending_permission.is_none()
            && self.permission_backlog.is_empty()
    }

    pub(super) fn tab_switch_ready(&self) -> bool {
        self.tab_idle()
            || (self.busy
                && self.live_tab_job.is_some()
                && self.mini_replay.is_none()
                && self.worker_parent.is_none()
                && self.active_agent.is_none()
                && self.prompt_available())
    }

    pub(super) fn tab_request(&mut self, action: TabAction, slash: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if !self.tab_switch_ready()
            || (self.busy && matches!(action, TabAction::Close(_)))
            || (self.overlay.is_modal() && !matches!(self.overlay, Overlay::Tabs { .. }))
        {
            self.push_notice(
                NoticeKind::Warning,
                "Wait for this turn to finish or cancel it before changing tabs.",
            );
            return Vec::new();
        }
        if slash {
            self.composer.clear();
        }
        self.overlay = Overlay::None;
        vec![Effect::Tab { session, action }]
    }

    pub(super) fn tab_command(&mut self, args: &str) -> Vec<Effect> {
        let args = args.trim();
        let action = match args.to_ascii_lowercase().as_str() {
            "close" => {
                let Some(id) = self.session_id else {
                    return Vec::new();
                };
                TabAction::Close(id)
            }
            "reopen" | "restore" => TabAction::Reopen,
            "next" => TabAction::Cycle {
                reverse: false,
                unread: false,
            },
            "prev" | "previous" => TabAction::Cycle {
                reverse: true,
                unread: false,
            },
            "unread" | "next-unread" => TabAction::Cycle {
                reverse: false,
                unread: true,
            },
            "prev-unread" => TabAction::Cycle {
                reverse: true,
                unread: true,
            },
            number if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) => {
                let Some(index) = number.parse::<usize>().ok().and_then(|x| x.checked_sub(1))
                else {
                    self.push_notice(NoticeKind::Warning, "Use /tabs 1 for the first tab.");
                    return Vec::new();
                };
                TabAction::Slot(index)
            }
            _ => TabAction::Browse {
                query: args.to_owned(),
                focus: self.session_id,
            },
        };
        self.tab_request(action, true)
    }

    pub(super) fn browse_tabs(&mut self, mut query: String, focus: Option<Uuid>) {
        query = query
            .chars()
            .filter(|ch| !ch.is_control())
            .take(FILTER_CHARS)
            .collect();
        let matches = self.tabs.filter(&query);
        let selected = focus
            .and_then(|id| matches.iter().position(|&target| target == id))
            .unwrap_or_default();
        self.overlay = Overlay::Tabs {
            query,
            matches,
            selected,
        };
    }

    pub(super) fn edit_tab_query(&mut self, text: Option<&str>) {
        let Overlay::Tabs {
            query,
            matches,
            selected,
        } = &mut self.overlay
        else {
            return;
        };
        match text {
            None => {
                query.pop();
            }
            Some(text) => {
                let room = FILTER_CHARS.saturating_sub(query.chars().count());
                query.extend(text.chars().filter(|c| !c.is_control()).take(room));
            }
        }
        *matches = self.tabs.filter(query);
        *selected = 0;
    }
}
