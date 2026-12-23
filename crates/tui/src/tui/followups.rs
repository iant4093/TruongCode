//! Terminal follow-ups stay in memory. A job id authorizes draining once,
//! so an unrelated turn (including a shell wakeup) cannot replay old drafts.
use opencode_storage::repository::{SessionRecord, SqliteRepository};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use uuid::Uuid;

use super::state::{AppState, NoticeKind, TranscriptEntry};

const PER_SESSION: usize = 5;
const TOTAL: usize = 20;
const MAX_BYTES: usize = 16 * 1024;

/// Acceptance can precede cancellation. Keep the paused queue authoritative
/// until the runner persists this exact message or the turn ends.
struct PendingDelivery {
    owner: SessionRecord,
    job: u64,
    row: usize,
    receipt: Uuid,
}

#[derive(Default)]
pub(super) struct Followups {
    steerable: Option<(Uuid, u64)>,
    delivery: Option<PendingDelivery>,
    drafts: HashMap<Uuid, VecDeque<String>>,
    active: Option<(Uuid, u64)>,
    /// Invalidates position-based editor actions across mutations and turns.
    revision: Uuid,
}

impl fmt::Debug for Followups {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Followups")
            .field("sessions", &self.drafts.len())
            .finish_non_exhaustive()
    }
}

impl Followups {
    pub(super) fn begin(&mut self, session: Uuid, job: u64, from_queue: bool) {
        self.revision = Uuid::new_v4();
        self.steerable = None;
        // A normal Enter never re-arms a paused queue.
        self.active = (from_queue || !self.drafts.contains_key(&session)).then_some((session, job));
    }

    /// Called only for an eligible direct, regular-price text turn.
    pub(super) fn enable_steering(&mut self) {
        self.steerable = self.active;
    }

    pub(super) fn delivery_pending(&self, session: Uuid) -> bool {
        self.delivery
            .as_ref()
            .is_some_and(|pending| pending.owner.id == session)
    }

    pub(super) fn steer_job(&self, session: Uuid) -> Option<u64> {
        let (owner, job) = self.steerable?;
        (owner == session && !self.delivery_pending(session) && !self.running(session))
            .then_some(job)
    }

    pub(super) fn wait_for_delivery(
        &mut self,
        owner: SessionRecord,
        job: u64,
        row: usize,
        receipt: Uuid,
    ) {
        self.pause();
        self.delivery = Some(PendingDelivery {
            owner,
            job,
            row,
            receipt,
        });
    }

    pub(super) fn acknowledge_steer(&mut self, session: Uuid, receipt: Uuid, text: &str) {
        let Some(pending) = &self.delivery else {
            return;
        };
        if pending.owner.id == session
            && pending.receipt == receipt
            && self
                .list(session)
                .and_then(|queue| queue.get(pending.row))
                .is_some_and(|item| item == text)
        {
            let index = pending.row;
            self.delivery = None;
            self.remove(session, index);
        }
    }

    /// A lagged broadcast cannot justify silently deleting a prompt or
    /// resending it. Check only its own receipt at the final turn boundary.
    pub(super) fn settle_steer(
        &mut self,
        repo: &SqliteRepository,
        session: Uuid,
        job: u64,
    ) -> Option<&'static str> {
        if self.steerable == Some((session, job)) {
            self.steerable = None;
        }
        let pending = self.delivery.as_ref()?;
        if pending.owner.id != session || pending.job != job {
            return None;
        }
        let pending = self.delivery.take()?;
        let delivered = self
            .list(session)
            .and_then(|queue| queue.get(pending.row))
            .and_then(|text| {
                repo.steer_delivered(&pending.owner, pending.receipt, text)
                    .ok()
                    .flatten()
            });
        match delivered {
            Some(true)=>{ self.remove(session,pending.row);None },
            Some(false)=>Some("The turn stopped before delivery. Your prompt is still paused in /queue."),
            None=>Some("Could not verify delivery. Check the chat before restoring the paused prompt from /queue."),
        }
    }

    pub(super) fn pause(&mut self) {
        self.revision = Uuid::new_v4();
        self.active = None;
    }

    pub(super) fn revision(&self) -> Uuid {
        self.revision
    }

    /// Invalidate a pending add even for an empty queue. The user can still
    /// stage the first draft after answering the request.
    pub(super) fn interrupt(&mut self, session: Uuid) {
        self.revision = Uuid::new_v4();
        if self.waiting(session) {
            self.active = None;
        }
    }

    pub(super) fn forget(&mut self, session: Uuid) {
        self.drafts.remove(&session);
        if self.delivery_pending(session) {
            self.delivery = None;
        }
        if self.running(session) {
            self.pause();
        }
    }

    pub(super) fn running(&self, session: Uuid) -> bool {
        self.active.is_some_and(|(id, _)| id == session)
    }

    /// The active job token must stay on its runner. Move only drafts for
    /// the other (paused) chats when changing which host is on screen.
    pub(super) fn transfer_paused(&mut self, keep: Option<Uuid>, to: &mut Self) {
        let mut paused = std::mem::take(&mut self.drafts);
        if let Some(id) = keep {
            if let Some(drafts) = paused.remove(&id) {
                self.drafts.insert(id, drafts);
            }
        }
        for (id, mut drafts) in paused {
            to.drafts.entry(id).or_default().append(&mut drafts);
        }
        self.revision = Uuid::new_v4();
        to.revision = Uuid::new_v4();
    }

    pub(super) fn waiting(&self, session: Uuid) -> bool {
        self.drafts.contains_key(&session)
    }

    pub(super) fn list(&self, session: Uuid) -> Option<&VecDeque<String>> {
        self.drafts.get(&session)
    }

    pub(super) fn move_prompt(
        &mut self,
        session: Uuid,
        index: usize,
        earlier: bool,
    ) -> Option<usize> {
        let list = self.drafts.get_mut(&session)?;
        let next = index.checked_add_signed(if earlier { -1 } else { 1 })?;
        if index >= list.len() || next >= list.len() {
            return None;
        }
        list.swap(index, next);
        self.revision = Uuid::new_v4();
        Some(next)
    }

    pub(super) fn remove(&mut self, session: Uuid, index: usize) -> Option<String> {
        let list = self.drafts.get_mut(&session)?;
        let prompt = list.remove(index)?;
        self.revision = Uuid::new_v4();
        if list.is_empty() {
            self.drafts.remove(&session);
        }
        Some(prompt)
    }
}

fn plain_prompt(draft: &str) -> bool {
    let text = draft.trim_start();
    !text.is_empty() && !text.starts_with(['/', '!'])
}

impl AppState {
    pub(super) fn queued(&self) -> Option<&VecDeque<String>> {
        self.followups.list(self.session_id?)
    }

    pub(super) fn queue_draft(&mut self, session: Uuid, job: u64) {
        let draft = self.composer.text();
        let warning =
            if self.session_id != Some(session) || self.followups.active != Some((session, job)) {
                if self.queued().is_some() {
                    "Queue paused. Review with Ctrl+X Q or restore with Ctrl+K."
                } else {
                    "Only a running chat can accept follow-ups. Your draft was kept."
                }
            } else if !plain_prompt(&draft) || self.has_files() || !self.overlay.is_none() {
                "Only plain text can be queued. Your draft was kept."
            } else if draft.len() > MAX_BYTES {
                "A follow-up can contain up to 16 KiB. Your draft was kept."
            } else if self.queued().is_some_and(|list| list.len() >= PER_SESSION) {
                "Five follow-ups are already queued. Your draft was kept."
            } else if self
                .followups
                .drafts
                .values()
                .map(VecDeque::len)
                .sum::<usize>()
                + self
                    .tabs
                    .running
                    .values()
                    .map(|activity| activity.queued)
                    .sum::<usize>()
                >= TOTAL
            {
                "Queue full. Restore pending prompts in other sessions first."
            } else {
                self.followups
                    .drafts
                    .entry(session)
                    .or_default()
                    .push_back(draft);
                self.followups.revision = Uuid::new_v4();
                self.composer.clear();
                return;
            };
        self.push_notice(NoticeKind::Warning, warning);
    }

    pub(super) fn finish_followups(
        &mut self,
        session: Uuid,
        job: u64,
        completed: bool,
    ) -> Option<String> {
        if self.followups.active != Some((session, job)) {
            return None;
        }
        self.followups.pause();
        if !completed
            || self.session_id != Some(session)
            || self.worker_parent.is_some()
            || !self.tab_idle()
            || self.overlay.is_modal()
            || self.has_files()
            || !plain_prompt(self.queued()?.front()?)
        {
            return None;
        }
        // Keep indentation and final newlines from a queued paste. The
        // plain-prompt check above already rejects blank or command input.
        let prompt = self.followups.remove(session, 0)?;
        self.composer.record_prompt(&prompt);
        self.transcript.push(TranscriptEntry::User {
            text: prompt.clone(),
        });
        self.on_submission();
        Some(prompt)
    }
}
