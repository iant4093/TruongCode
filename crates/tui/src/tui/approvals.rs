//! Project-local saved allows. No targets, patterns or session titles are
//! shown. A receipt for the whole review is required to forget a group.
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_storage::repository::ApprovalReview;
use std::{
    fmt,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use super::{AppState, Effect, Host, NoticeKind, Overlay, SessionRecord, Uuid};
use crate::worktrees::WorkspaceDirectory;

pub(in crate::tui) const IDLE: &str =
    "Finish work in every tab and return to an idle primary chat to review approvals.";
pub(in crate::tui) const DIRECT: &str =
    "Type /approvals without arguments or open it from Ctrl+P to keep this draft.";
const STALE: &str = "Project or approvals changed, or review expired. Reopen /approvals.";
const LIFETIME: Duration = Duration::from_secs(300);

pub(in crate::tui) fn command(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("/approvals"))
}

#[derive(PartialEq)]
pub(in crate::tui) struct Group {
    key: String,
    pub(in crate::tui) label: &'static str,
    pub(in crate::tui) count: usize,
}

impl Group {
    fn known(key: &str, count: usize) -> Option<Self> {
        // The storage API also distinguishes separately billed routes.
        // Never use an unrecognized key as display text.
        let label = match key {
            "read" => "Read files",
            "edit" => "Edit files",
            "glob" => "Find file names",
            "grep" => "Search text",
            "shell" => "Run shell commands",
            "webfetch" => "Fetch web pages",
            "subagent" => "Delegate to workers",
            "mcp" => "MCP tools",
            "browser" => "Browser actions",
            "classify:openai/gpt-6-luna" => "Paid classification · OpenAI GPT-6 Luna",
            "classify:google/gemini-decision-1" => "Paid classification · Google Gemini Decision 1",
            "classify:google/gemini-decision-2" => "Paid classification · Google Gemini Decision 2",
            _ => return None,
        };
        Some(Self {
            key: key.to_owned(),
            label,
            count,
        })
    }
}

#[derive(PartialEq)]
struct Origin {
    row: SessionRecord,
    root: PathBuf,
    workspace: WorkspaceDirectory,
    agent: Option<String>,
    epoch: u64,
    expires_at: Instant,
    wall: SystemTime,
    snapshot: ApprovalReview,
    groups: Vec<Group>,
}

impl Origin {
    fn current(&self) -> bool {
        // Instant can pause during sleep. Neither suspension nor a
        // backwards wall-clock change may extend the review.
        Instant::now() < self.expires_at && self.wall.elapsed().is_ok_and(|age| age < LIFETIME)
    }
}

#[derive(Clone, PartialEq)]
pub struct Review {
    origin: Arc<Origin>,
    selected: usize,
    confirming: bool,
    visible: bool,
    approved: Option<Uuid>,
}

impl fmt::Debug for Review {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovalReview").finish_non_exhaustive()
    }
}

impl Review {
    pub(in crate::tui) fn groups(&self) -> &[Group] {
        &self.origin.groups
    }
    pub(in crate::tui) fn selected(&self) -> usize {
        self.selected
    }
    pub(in crate::tui) fn confirming(&self) -> bool {
        self.confirming
    }

    pub(in crate::tui) fn disarm(&mut self) {
        self.visible = false;
        self.confirming = false;
        self.approved = None;
    }

    pub(in crate::tui) fn painted(&mut self, complete: bool) {
        if complete {
            self.visible = true;
        } else {
            self.disarm();
        }
    }

    #[cfg(test)]
    pub(super) fn expire_for_test(&mut self, wall: bool) {
        let origin = Arc::get_mut(&mut self.origin).unwrap();
        if wall {
            origin.wall -= LIFETIME;
        } else {
            origin.expires_at = Instant::now();
        }
    }
}

impl AppState {
    pub(super) fn awaiting_approval_frame(&self) -> bool {
        matches!(&self.overlay,Overlay::Approvals(menu) if !menu.visible)
    }

    pub(super) fn approval_deadline(&self) -> Option<Instant> {
        match &self.overlay {
            Overlay::Approvals(menu) => Some(menu.origin.expires_at),
            _ => None,
        }
    }

    pub(in crate::tui) fn allow_approvals(&self) -> bool {
        self.tab_idle()
            && self.worker_parent.is_none()
            && self.tabs.running.is_empty()
            && self
                .session_id
                .is_some_and(|id| !self.followups.running(id))
            && self.queued().is_none()
    }

    pub(in crate::tui) fn request_approvals(&mut self, slash: bool) -> Vec<Effect> {
        if self.overlay.is_modal() {
            return Vec::new();
        }
        self.suppress_repeat = true;
        let Some(session) = self.session_id.filter(|_| self.allow_approvals()) else {
            self.push_notice(NoticeKind::Warning, IDLE);
            return Vec::new();
        };
        if slash {
            if !self.composer.text().eq_ignore_ascii_case("/approvals")
                || self.direct_command_id().is_none()
                || self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || self.composer.selection().is_some()
            {
                self.push_notice(NoticeKind::Warning, DIRECT);
                return Vec::new();
            }
            self.composer.clear();
        }
        self.close_overlay();
        vec![Effect::OpenApprovals(session)]
    }

    pub(in crate::tui) fn displayed_approvals(&self) -> Option<&Review> {
        let Overlay::Approvals(menu) = &self.overlay else {
            return None;
        };
        let origin = &menu.origin;
        (origin.current()
            && self.allow_approvals()
            && self.session_id == Some(origin.row.id)
            && self.mode == origin.row.mode
            && self.active_agent == origin.agent
            && self.model_id == origin.row.model_id
            && self.workspace_root == origin.root
            && self.transcript_epoch == origin.epoch
            && self
                .tabs
                .find(origin.row.id)
                .is_some_and(|tab| tab.owns(&origin.row)))
        .then_some(menu)
    }

    pub(in crate::tui) fn approval_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        self.suppress_repeat = true;
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        if ctrl && matches!(key.code, KeyCode::Char('c' | 'C')) {
            self.close_overlay();
            return Vec::new();
        }
        if self.displayed_approvals().is_none() {
            self.close_overlay();
            self.push_notice(NoticeKind::Warning, STALE);
            return Vec::new();
        }
        let Overlay::Approvals(menu) = &mut self.overlay else {
            return Vec::new();
        };
        if plain && key.code == KeyCode::Esc {
            if menu.confirming {
                menu.disarm();
            } else {
                self.close_overlay();
            }
            return Vec::new();
        }
        let count = menu.groups().len();
        if !menu.visible || count == 0 || menu.approved.is_some() {
            return Vec::new();
        }
        if menu.confirming {
            if ctrl && matches!(key.code, KeyCode::Char('y' | 'Y')) {
                let ticket = Uuid::new_v4();
                menu.approved = Some(ticket);
                return vec![Effect::ForgetApprovals(ticket)];
            }
        } else if plain {
            match key.code {
                KeyCode::Down | KeyCode::Tab => menu.selected = (menu.selected + 1) % count,
                KeyCode::Up => menu.selected = (menu.selected + count - 1) % count,
                KeyCode::Home => menu.selected = 0,
                KeyCode::End => menu.selected = count - 1,
                KeyCode::Enter => menu.confirming = true,
                _ => return Vec::new(),
            }
            // A move or a transition to the confirmation page requires a
            // fresh complete frame before Enter or Ctrl+Y can continue.
            menu.visible = false;
        }
        Vec::new()
    }
}

impl Host {
    fn approval_owner(&self, session: Uuid) -> Option<SessionRecord> {
        if !self.state.allow_approvals()
            || !self.live_tabs.is_empty()
            || self.deferred_shell.is_some()
        {
            return None;
        }
        self.check_tab_origin(session).ok()?;
        let row = self.prompt_owner(session)?;
        let owners = self
            .runtime
            .repository
            .unarchived_session_owners(&[session], false)
            .ok()?;
        (owners == [(session, row.workspace_path.clone(), row.created_at)]
            && self.live_owner_matches(&row)
            && self
                .state
                .tabs
                .find(session)
                .is_some_and(|tab| tab.owns(&row))
            && self.workspace_shells_idle())
        .then_some(row)
    }

    pub(super) fn open_approvals(&mut self, session: Uuid) {
        if !self.state.overlay.is_none() {
            return;
        }
        let origin: Result<_, &'static str> = (|| {
            let row = self.approval_owner(session).ok_or(IDLE)?;
            let root = self.runtime.workspace_root.clone();
            let workspace = WorkspaceDirectory::open(&root).map_err(|_| STALE)?;
            let snapshot = self
                .runtime
                .repository
                .review_approvals(&self.runtime.workspace_key)
                .map_err(|_| "Could not review saved approvals.")?;
            let groups = snapshot
                .counts()
                .iter()
                .map(|(key, count)| Group::known(key, *count))
                .collect::<Option<Vec<_>>>()
                .ok_or("Unknown approval type. Update TruongCode to review.")?;
            Ok(Origin {
                row,
                root,
                workspace,
                snapshot,
                groups,
                agent: self.active_agent.clone(),
                epoch: self.state.transcript_epoch,
                expires_at: Instant::now() + LIFETIME,
                wall: SystemTime::now(),
            })
        })();
        match origin {
            Ok(origin) => {
                self.state.overlay = Overlay::Approvals(Box::new(Review {
                    origin: Arc::new(origin),
                    selected: 0,
                    confirming: false,
                    visible: false,
                    approved: None,
                }))
            }
            Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
        }
    }

    pub(super) fn forget_approvals(&mut self, ticket: Uuid) {
        if !matches!(&self.state.overlay,Overlay::Approvals(menu) if menu.approved==Some(ticket)) {
            return;
        }
        let selection = self
            .state
            .displayed_approvals()
            .filter(|menu| menu.visible && menu.confirming)
            .map(|menu| (Arc::clone(&menu.origin), menu.selected));
        self.state.close_overlay();
        let removed = selection.and_then(|(origin, selected)| {
            let group = origin.groups.get(selected)?;
            if self.runtime.workspace_root != origin.root
                || !origin.workspace.is_current()
                || self.approval_owner(origin.row.id).as_ref() != Some(&origin.row)
            {
                return None;
            }
            // The terminal has a single synchronous host. Storage rechecks
            // the snapshot and the expiry under its own writer reservation.
            self.runtime
                .repository
                .forget_approvals_if(
                    &self.runtime.workspace_key,
                    &origin.snapshot,
                    &group.key,
                    || origin.current().then_some(()),
                )
                .ok()
                .flatten()
                .map(|count| (group.label, count))
        });
        match removed {
            Some((label, count)) => self.state.push_notice(
                NoticeKind::Info,
                format!(
                    "Forgot {count} saved {} for {label} in this project.",
                    if count == 1 { "approval" } else { "approvals" }
                ),
            ),
            None => self.state.push_notice(NoticeKind::Warning, STALE),
        }
    }
}
