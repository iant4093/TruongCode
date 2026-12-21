//! Deliberate per-user consent for chat actions in the full terminal.
//! Opening the review and saving its single change are separate host actions.
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::{fmt, path::PathBuf, sync::Arc};

use super::{AgentMode, AppState, Effect, Host, NoticeKind, Overlay, SessionRecord, Uuid};
use crate::worktrees::WorkspaceDirectory;

#[path = "session_settings_store.rs"]
mod store;

const IDLE:&str="Use /handoffs in a full terminal with the built-in Build agent, without --auto. Finish work in all tabs first.";
const STALE: &str = "This review is no longer current. Reopen /handoffs.";

pub(in crate::tui) fn command(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("/handoffs"))
}

// Private configuration bytes and the session title stay out of diagnostics.
#[derive(PartialEq)]
struct Origin {
    row: SessionRecord,
    root: PathBuf,
    workspace: WorkspaceDirectory,
    settings: store::Snapshot,
}

/// Interactive terminal settings review, bound to one primary chat.
#[derive(Clone, PartialEq)]
pub struct Review {
    origin: Arc<Origin>,
    pub(in crate::tui) visible: bool,
    pub(in crate::tui) confirming: bool,
    approved: Option<Uuid>,
}

impl fmt::Debug for Review {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandoffReview")
            .field("confirming", &self.confirming)
            .finish_non_exhaustive()
    }
}

impl Review {
    pub(in crate::tui) fn enabled(&self) -> bool {
        self.origin.settings.enabled
    }
    pub(in crate::tui) fn veto(&self) -> bool {
        self.origin.settings.veto
    }
    pub(in crate::tui) fn can_change(&self) -> bool {
        self.enabled() || !self.veto()
    }

    pub(in crate::tui) fn disarm(&mut self) {
        self.visible = false;
        self.confirming = false;
        self.approved = None;
    }
}

impl AppState {
    fn allow_handoffs(&self) -> bool {
        self.tab_idle()
            && self.mode == AgentMode::Build
            && self.active_agent.is_none()
            && !self.auto_approve
            && self.worker_parent.is_none()
            && self.mini_replay.is_none()
            && self.tabs.running.is_empty()
            && self
                .session_id
                .is_some_and(|id| !self.followups.running(id))
    }

    pub(in crate::tui) fn request_handoffs(&mut self, slash: bool) -> Vec<Effect> {
        if self.overlay.is_modal() {
            return Vec::new();
        }
        self.suppress_repeat = true;
        let Some(session) = self.session_id.filter(|_| self.allow_handoffs()) else {
            self.push_notice(NoticeKind::Warning, IDLE);
            return Vec::new();
        };
        if slash {
            if !self.composer.text().eq_ignore_ascii_case("/handoffs")
                || self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || self.composer.selection().is_some()
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Use /handoffs without arguments or open it from Ctrl+P to keep this draft.",
                );
                return Vec::new();
            }
            self.composer.clear();
        }
        self.close_overlay();
        vec![Effect::OpenHandoffs(session)]
    }

    pub(in crate::tui) fn displayed_handoffs(&self) -> Option<&Review> {
        let Overlay::Handoffs(menu) = &self.overlay else {
            return None;
        };
        (self.allow_handoffs()
            && self.session_id == Some(menu.origin.row.id)
            && self.model_id == menu.origin.row.model_id
            && self.workspace_root == menu.origin.root
            && self
                .tabs
                .find(menu.origin.row.id)
                .is_some_and(|tab| tab.owns(&menu.origin.row)))
        .then_some(menu)
    }

    pub(in crate::tui) fn handoff_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        self.suppress_repeat = true;
        if key.code == KeyCode::Esc
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            self.close_overlay();
            return Vec::new();
        }
        if self.displayed_handoffs().is_none() {
            self.close_overlay();
            self.push_notice(NoticeKind::Warning, STALE);
            return Vec::new();
        }
        let Overlay::Handoffs(menu) = &mut self.overlay else {
            return Vec::new();
        };
        if !menu.visible || !menu.can_change() || menu.approved.is_some() {
            return Vec::new();
        }
        if !menu.confirming && key.code == KeyCode::Enter && key.modifiers.is_empty() {
            menu.visible = false;
            menu.confirming = true;
        } else if menu.confirming
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('y' | 'Y'))
        {
            let ticket = Uuid::new_v4();
            menu.approved = Some(ticket);
            return vec![Effect::SaveHandoffs(ticket)];
        }
        Vec::new()
    }
}

impl Host {
    fn handoff_owner(&self, session: Uuid) -> Option<SessionRecord> {
        let row = self.prompt_owner(session)?;
        (self.state.allow_handoffs()
            && !self.options.auto_approve
            && !self.options.mini_scrollback
            && self.options.mini_replay.is_none()
            && self.active_job.is_none()
            && self.turn_runner.is_none()
            && self.active_clipboard.is_none()
            && self.live_tabs.is_empty()
            && crate::runtime::canonicalize_workspace(&self.runtime.loaded.paths.workspace_root)
                .is_ok_and(|root| root == self.runtime.workspace_root)
            && self.tab_owner_matches(&row)
            && self
                .state
                .tabs
                .find(session)
                .is_some_and(|tab| tab.owns(&row)))
        .then_some(row)
    }

    pub(super) fn open_handoffs(&mut self, session: Uuid) {
        if !self.state.overlay.is_none() {
            return;
        }
        let origin: Result<_, &'static str> = (|| {
            let row = self.handoff_owner(session).ok_or(IDLE)?;
            let root = self.runtime.workspace_root.clone();
            let workspace = WorkspaceDirectory::open(&root).map_err(|_| STALE)?;
            let settings = store::Snapshot::review(&self.runtime.loaded)?;
            Ok(Origin {
                row,
                root,
                workspace,
                settings,
            })
        })();
        match origin {
            Ok(origin) => {
                self.state.overlay = Overlay::Handoffs(Box::new(Review {
                    origin: Arc::new(origin),
                    visible: false,
                    confirming: false,
                    approved: None,
                }))
            }
            Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
        }
    }

    pub(super) fn save_handoffs(&mut self, ticket: Uuid) {
        if !matches!(&self.state.overlay,Overlay::Handoffs(menu) if menu.approved==Some(ticket)) {
            return;
        }
        // Consume a matching approval even when this chat is no longer idle
        // or visible. A replay after the interruption is never a new review.
        let origin = self
            .state
            .displayed_handoffs()
            .filter(|menu| menu.visible && menu.confirming && menu.can_change())
            .map(|menu| Arc::clone(&menu.origin));
        self.state.close_overlay();
        let Some(origin) = origin else {
            self.state.push_notice(NoticeKind::Warning, STALE);
            return;
        };
        let owner = || {
            self.runtime.workspace_root == origin.root
                && origin.workspace.is_current()
                && self.handoff_owner(origin.row.id).as_ref() == Some(&origin.row)
        };
        match origin.settings.save(&self.runtime.loaded, owner) {
            Ok(()) => {
                let value = if origin.settings.enabled { "off" } else { "on" };
                self.state.push_notice(NoticeKind::Info,format!("Saved terminal handoffs as {value} for all projects. Use /reload to apply in this chat."));
            }
            Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
        }
    }
}
