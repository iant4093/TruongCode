//! Pending instructions belong to one foreground turn. The runner owns
//! admission. Keep its receipt identities, private authorization and
//! review positions local. Never include the prompts in effects or diagnostics.
use super::{
    AppState, Effect, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, NoticeKind, Overlay, Page,
    Target,
};
use crate::{runtime::aside::Guard, tui::workspace::DirectoryId};
use ratatui::layout::Size;
use std::{fmt, sync::Arc};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::tui) enum Action {
    Restart,
    Restore,
    Park,
    Discard,
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::tui) struct Row {
    pub receipt: Uuid,
    pub queued: bool,
    pub park: bool,
}

#[derive(Clone, PartialEq)]
pub struct Menu {
    target: Arc<Target>,
    directory: DirectoryId,
    job: u64,
    revision: Uuid,
    epoch: u64,
    rows: Vec<Row>,
    selected: usize,
    pub(in crate::tui) page: Page,
    pub(in crate::tui) screen: Option<Size>,
    pub(in crate::tui) deleting: bool,
    pub(in crate::tui) restart: Option<Arc<crate::tui::app::steer_restart::Offer>>,
    ticket: Option<(Uuid, KeyEvent, Action)>,
}

impl fmt::Debug for Menu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingSteers").finish_non_exhaustive()
    }
}

impl super::super::followups::Pending<'_> {
    /// Shared admission check for the pending review and a later queued steer.
    pub(in crate::tui) fn belongs_to(
        &self,
        target: &Target,
        directory: DirectoryId,
        job: u64,
        guard: &Guard,
    ) -> bool {
        let owner = &target.owner;
        self.job == job
            && self.owner.id == owner.id
            && self.owner.created_at == owner.created_at
            && self.owner.workspace_path == owner.workspace_path
            && self.owner.parent_id.is_none()
            && self.directory.is_none_or(|at| at == directory)
            && guard.safe(self.text)
    }
}

impl Menu {
    pub(in crate::tui) fn new(
        state: &AppState,
        target: Target,
        directory: DirectoryId,
        job: u64,
        guard: &Guard,
    ) -> Option<Self> {
        let owner = &target.owner;
        let mut rows = Vec::new();
        for item in state.followups.pending(owner.id) {
            if !item.belongs_to(&target, directory, job, guard) {
                return None;
            }
            let park = item.queued
                || (item.portable
                    && !state.followups.delivery_pending(owner.id)
                    && state.queue_limit(item.text).is_none()
                    && super::plain_steer(item.text, guard));
            rows.push(Row {
                receipt: item.receipt,
                queued: item.queued,
                park,
            });
        }
        if rows.is_empty() {
            return None;
        }
        Some(Self {
            target: Arc::new(target),
            directory,
            job,
            revision: state.followups.revision(),
            epoch: state.transcript_epoch,
            rows,
            selected: 0,
            page: Page::default(),
            screen: None,
            deleting: false,
            restart: None,
            ticket: None,
        })
    }

    pub(in crate::tui) fn at_receipt(mut self, receipt: Uuid) -> Option<Self> {
        self.selected = self.rows.iter().position(|row| row.receipt == receipt)?;
        Some(self)
    }

    pub(in crate::tui) fn position(&self) -> (usize, usize) {
        (self.selected + 1, self.rows.len())
    }

    fn current(&self, state: &AppState) -> bool {
        let owner = &self.target.owner;
        state.pending_steer_ready()
            && state.session_id == Some(owner.id)
            && opencode_core::normalize_path(&state.workspace_root) == owner.workspace_path
            && state.tabs.find(owner.id).is_some_and(|tab| tab.owns(owner))
            && state.active_agent == self.target.agent
            && state.mode == owner.mode
            && state.model_id == owner.model_id
            && state.displayed_model() == self.target.model.id
            && self.revision == state.followups.revision()
            && self.epoch == state.transcript_epoch
            && self.rows.iter().map(|r| (r.receipt, r.queued)).eq(state
                .followups
                .pending(owner.id)
                .filter(|item| item.job == self.job)
                .map(|item| (item.receipt, item.queued)))
    }

    pub(in crate::tui) fn invalidate(&mut self) {
        self.ticket = None;
        self.screen = None;
        self.page = Page::default();
        self.deleting = false;
    }

    pub(in crate::tui) fn can_restart(&self, page: &Page, screen: Size) -> bool {
        self.restart.is_some()
            && !self.deleting
            && screen.height >= 12
            && screen.width >= 44
            && page.complete()
            && page.top == 0
            && page.total <= page.size
    }

    pub(in crate::tui) fn navigate(&mut self, delta: isize) {
        self.invalidate();
        self.selected =
            (self.selected as isize + delta.signum()).rem_euclid(self.rows.len() as isize) as usize;
    }

    fn issue(&mut self, key: KeyEvent) -> Option<Uuid> {
        if self.ticket.is_some() || self.screen.is_none() {
            return None;
        }
        let row = *self.rows.get(self.selected)?;
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        let delete = plain && key.code == KeyCode::Delete;
        if self.deleting && !delete {
            self.deleting = false;
            self.screen = None;
            return None;
        }
        if plain {
            match key.code {
                KeyCode::Up | KeyCode::Down => {
                    self.navigate(if key.code == KeyCode::Up { -1 } else { 1 });
                    return None;
                }
                KeyCode::PageUp | KeyCode::PageDown => {
                    let page = &mut self.page;
                    page.top = if key.code == KeyCode::PageUp {
                        page.top.saturating_sub(page.size)
                    } else {
                        (page.top + page.size).min(page.total.saturating_sub(page.size))
                    };
                    self.screen = None;
                    return None;
                }
                _ => {}
            }
        }
        if !self.page.complete() {
            return None;
        }
        let action = if delete && !row.queued {
            if !self.deleting {
                self.deleting = true;
                self.screen = None;
                return None;
            }
            Action::Discard
        } else if row.park
            && ((ctrl && matches!(key.code, KeyCode::Char('q' | 'Q')))
                || (plain && key.code == KeyCode::F(8)))
        {
            Action::Park
        } else if ctrl && !row.queued && matches!(key.code, KeyCode::Char('u' | 'U')) {
            Action::Restore
        } else if ctrl
            && !row.queued
            && matches!(key.code, KeyCode::Char('y' | 'Y'))
            && self.can_restart(&self.page, self.screen?)
        {
            Action::Restart
        } else {
            return None;
        };
        let ticket = Uuid::new_v4();
        self.ticket = Some((ticket, key, action));
        Some(ticket)
    }

    pub(in crate::tui) fn redeem(
        &mut self,
        ticket: Uuid,
        key: KeyEvent,
        fresh: &Self,
    ) -> Option<(Uuid, Action)> {
        let (expected, pressed, action) = self.ticket.take()?;
        if ticket != expected
            || key != pressed
            || !self.target.same(&fresh.target)
            || self.directory != fresh.directory
            || self.job != fresh.job
            || self.epoch != fresh.epoch
            || self.revision != fresh.revision
            || self.rows != fresh.rows
            || (action == Action::Restart
                && (self.restart != fresh.restart || !self.can_restart(&self.page, self.screen?)))
            || self.screen.is_none()
            || !self.page.complete()
            || self.deleting != (action == Action::Discard)
        {
            return None;
        }
        let row = self.rows.get(self.selected)?;
        Some((row.receipt, action))
    }
}

impl AppState {
    fn pending_steer_ready(&self) -> bool {
        self.busy
            && !self.turn_finished_seen
            && self.prompt_available()
            && self.worker_parent.is_none()
            && !self.composer.rejected_setup
            && self.restore_blocked().is_none()
            && !self.quit_armed
            && !self.leader_pending()
    }

    pub(in crate::tui) fn pending_steer_id(&self) -> Option<Uuid> {
        if !self.overlay.is_none() || !self.pending_steer_ready() {
            return None;
        }
        Some(self.followups.pending(self.session_id?).next()?.receipt)
    }

    pub(in crate::tui) fn pending_steer_view(&self) -> Option<(&Menu, Row, &str)> {
        let Overlay::PendingSteers(menu) = &self.overlay else {
            return None;
        };
        if !menu.current(self) {
            return None;
        }
        let row = *menu.rows.get(menu.selected)?;
        let item = self
            .followups
            .pending(menu.target.owner.id)
            .find(|item| item.receipt == row.receipt)?;
        Some((menu, row, item.text))
    }

    pub(in crate::tui) fn pending_steer_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        self.suppress_repeat = true;
        if key.modifiers.is_empty() && key.code == KeyCode::Esc
            || key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            self.close_overlay();
        } else if self.pending_steer_view().is_some() {
            if let Overlay::PendingSteers(menu) = &mut self.overlay {
                if let Some(id) = menu.issue(key) {
                    return vec![Effect::PendingSteer(id)];
                }
            }
        }
        Vec::new()
    }

    pub(in crate::tui) fn pending_withdrawn(
        &mut self,
        session: Uuid,
        receipt: Uuid,
        action: Action,
    ) {
        self.close_overlay();
        self.suppress_repeat = true;
        let direct = self.followups.take_withdrawn(session, receipt);
        let message = match (action, direct) {
            (Action::Park, None) => "Steer withdrawn. The original queue row stays paused.",
            (Action::Park, Some(draft)) => {
                self.followups.park_withdrawn(session, draft);
                if let Some(key) = self.queue_review_hint(session) {
                    self.push_notice(
                        NoticeKind::Info,
                        format!("Steer withdrawn. Review the paused prompt with {key}."),
                    );
                    return;
                }
                "Steer withdrawn. The prompt is paused."
            }
            (Action::Restore, Some(draft)) => {
                self.composer.restore_steer(draft, false);
                "Steer withdrawn. Review the draft before sending."
            }
            (Action::Discard, Some(_)) => "Pending steer discarded.",
            _ => return,
        };
        self.push_notice(NoticeKind::Info, message);
    }
}
