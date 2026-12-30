//! Terminal follow-ups stay in memory. A job id authorizes draining once,
//! so an unrelated turn (including a shell wakeup) cannot replay old drafts.
use opencode_storage::repository::{SessionRecord, SqliteRepository};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Weak,
};
use uuid::Uuid;

use super::{
    state::{AppState, NoticeKind, QueueOrigin, SteerDraft, Submission, TranscriptEntry},
    tabs::Tab,
    workspace::DirectoryId,
};

const PER_SESSION: usize = 5;
const TOTAL: usize = 20;
pub(super) const MAX_BYTES: usize = 16 * 1024;

/// Keep the original queue provenance privately until the ordinary prompt
/// write succeeds. Dropping this value releases capacity without a UI event.
pub(super) struct QueueClaim {
    token: Arc<()>,
    text: String,
    origin: QueueOrigin,
}

/// Acceptance can precede cancellation. Keep the paused queue authoritative
/// until the runner persists this exact message or the turn ends.
struct PendingDelivery {
    owner: SessionRecord,
    job: u64,
    row: usize,
    receipt: Uuid,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Pending,
    Missing,
    Uncertain,
}

/// Identity of an immutable pending draft. Only the reviewed prompt's
/// durable commit can retire its original (withdrawn) recovery slot.
#[derive(Clone, Default)]
pub(super) struct RestartReceipt(Arc<AtomicBool>);

impl PartialEq for RestartReceipt {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl RestartReceipt {
    pub(super) fn acknowledge(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn committed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// No Debug or serialization for a pending instruction. In particular the
/// receipt is separate from drafts eligible for automatic follow-up.
pub(super) struct Direct {
    owner: SessionRecord,
    directory: DirectoryId,
    job: u64,
    pub(super) receipt: Uuid,
    draft: SteerDraft,
    delivery: Delivery,
    restart: RestartReceipt,
    restart_job: Option<u64>,
}

impl Direct {
    pub(super) fn delivered(&self, repo: &SqliteRepository) -> Option<bool> {
        if self.restart.committed() {
            return Some(true);
        }
        repo.steer_delivered(&self.owner, self.receipt, self.draft.text.trim())
            .ok()
            .flatten()
    }

    pub(super) fn uncertain(&self) -> bool {
        self.delivery == Delivery::Uncertain
    }

    pub(super) fn owns(&self, row: &SessionRecord, directory: DirectoryId) -> bool {
        self.directory == directory
            && row.id == self.owner.id
            && row.created_at == self.owner.created_at
            && row.parent_id.is_none()
            && row.workspace_path == self.owner.workspace_path
    }
}

/// Borrow only the locally tracked drafts. A runner count or a visible
/// message from another source does not authorize an action.
pub(super) struct Pending<'a> {
    pub owner: &'a SessionRecord,
    pub directory: Option<DirectoryId>,
    pub job: u64,
    pub receipt: Uuid,
    pub queued: bool,
    pub portable: bool,
    pub text: &'a str,
}

// Keep provenance aligned by position. Identical text in another row can
// have different file selections and different merge eligibility.
#[derive(Default)]
struct Drafts {
    text: VecDeque<String>,
    origins: VecDeque<QueueOrigin>,
}

impl Drafts {
    fn insert(&mut self, index: usize, prompt: String, origin: QueueOrigin) {
        self.text.insert(index, prompt);
        self.origins.insert(index, origin);
    }

    fn push(&mut self, prompt: String, origin: QueueOrigin) {
        self.insert(self.text.len(), prompt, origin);
    }

    fn append(&mut self, other: &mut Self) {
        self.text.append(&mut other.text);
        self.origins.append(&mut other.origins);
    }
}

/// Single use and local to this editor. No prompt contents, credentials
/// or file payloads are retained while the key is routed to the host.
struct SteerIntent {
    ticket: Uuid,
    session: Uuid,
    epoch: u64,
    revision: Uuid,
    files: Uuid,
    draft: std::sync::Weak<()>,
    cursor: usize,
    selection: Option<std::ops::Range<usize>>,
}

#[derive(Default)]
pub(super) struct Followups {
    intent: Option<SteerIntent>,
    direct: VecDeque<Direct>,
    steerable: Option<(Uuid, u64)>,
    delivery: Option<PendingDelivery>,
    drafts: HashMap<Uuid, Drafts>,
    claimed: Option<(Uuid, Weak<()>)>,
    active: Option<(Uuid, u64)>,
    // Only a fresh append to this turn's queue can arm the optional
    // empty-composer shortcut. A pause, reorder or new job retires it.
    enter_front: Option<Uuid>,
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
    pub(super) fn claim_front(&mut self, session: Uuid, job: u64) -> Option<QueueClaim> {
        if self.active != Some((session, job)) || self.claimed_slots() != 0 {
            return None;
        }
        let rows = self.drafts.get(&session)?;
        let claim = QueueClaim {
            token: Arc::new(()),
            text: rows.text.front()?.clone(),
            origin: rows.origins.front()?.clone(),
        };
        self.claimed = Some((session, Arc::downgrade(&claim.token)));
        Some(claim)
    }

    fn claimed_slots(&self) -> usize {
        usize::from(
            self.claimed
                .as_ref()
                .is_some_and(|(_, slot)| slot.strong_count() > 0),
        )
    }

    pub(super) fn return_front(&mut self, session: Uuid, claim: QueueClaim) -> bool {
        if !self.claimed.as_ref().is_some_and(|(owner, slot)| {
            *owner == session && slot.ptr_eq(&Arc::downgrade(&claim.token))
        }) {
            return false;
        }
        self.claimed = None;
        self.pause();
        self.steerable = None;
        self.enter_front = None;
        self.drafts
            .entry(session)
            .or_default()
            .insert(0, claim.text, claim.origin);
        true
    }

    pub(super) fn begin(&mut self, session: Uuid, job: u64, from_queue: bool) {
        self.intent = None;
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
        self.reserved_row(session).is_some()
    }

    // Delivery reserves the original slot until the runner acknowledges
    // the receipt. Never count that instruction as waiting a second time.
    pub(super) fn reserved_row(&self, session: Uuid) -> Option<(usize, Uuid)> {
        self.delivery
            .as_ref()
            .filter(|pending| pending.owner.id == session)
            .map(|pending| (pending.row, pending.receipt))
    }

    pub(super) fn steer_job(&self, session: Uuid) -> Option<u64> {
        let (owner, job) = self.steerable?;
        (owner == session && !self.delivery_pending(session) && !self.running(session))
            .then_some(job)
    }

    pub(super) fn can_resume(&self, session: Uuid, job: u64) -> bool {
        self.steer_job(session) == Some(job)
            && self.waiting(session)
            && self
                .direct
                .iter()
                .filter(|item| item.owner.id == session)
                .all(|item| item.job == job && item.delivery == Delivery::Pending)
    }

    /// Restore only the normal post-success path. Never take an item,
    /// steer the provider or re-enable the empty Enter shortcut here.
    pub(super) fn resume(&mut self, session: Uuid, job: u64) -> bool {
        if !self.can_resume(session, job) {
            return false;
        }
        self.revision = Uuid::new_v4();
        self.enter_front = None;
        self.active = Some((session, job));
        true
    }

    /// The optional Enter gesture is only for an ordinary, still-running
    /// turn, with no earlier queued or unacknowledged user instructions.
    pub(super) fn active_steer_job(&self, session: Uuid) -> Option<u64> {
        let (owner, job) = self.steerable?;
        (owner == session
            && self.active == self.steerable
            && !self.waiting(session)
            && !self.delivery_pending(session)
            && !self.has_direct(session))
        .then_some(job)
    }

    // Explicitly queued input can follow accepted steers from this turn.
    // An old, missing or uncertain receipt must remain a separate review.
    fn accepts_front(&self, session: Uuid, job: u64) -> bool {
        self.steerable == Some((session, job))
            && self.active == self.steerable
            && !self.delivery_pending(session)
            && self
                .direct
                .iter()
                .filter(|item| item.owner.id == session)
                .all(|item| item.job == job && item.delivery == Delivery::Pending)
    }

    pub(super) fn enter_front(&self, session: Uuid) -> Option<(u64, &str)> {
        let (_, job) = self.steerable?;
        if !self.accepts_front(session, job)
            || self.enter_front != Some(self.revision)
            || !self.mergeable(session, 0)
        {
            return None;
        }
        Some((job, self.list(session)?.front()?.as_str()))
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

    pub(super) fn direct_count(&self) -> usize {
        self.direct.len()
    }

    /// Bound raw bytes too, since the runner trims before counting characters.
    pub(super) fn can_track_direct(&self, session: Uuid, hidden: usize, text: &str) -> bool {
        self.direct.len().saturating_add(hidden) < TOTAL
            && text.len() <= 4 * opencode_core::agent::MAX_STEER_PROMPT_LENGTH
            && self
                .direct
                .iter()
                .filter(|item| item.owner.id == session)
                .count()
                < PER_SESSION
    }

    pub(super) fn track_direct(
        &mut self,
        owner: SessionRecord,
        directory: DirectoryId,
        job: u64,
        receipt: Uuid,
        draft: SteerDraft,
    ) {
        self.direct.push_back(Direct {
            owner,
            directory,
            job,
            receipt,
            draft,
            delivery: Delivery::Pending,
            restart: RestartReceipt::default(),
            restart_job: None,
        });
    }

    pub(super) fn has_direct(&self, session: Uuid) -> bool {
        self.direct.iter().any(|item| item.owner.id == session)
    }

    pub(super) fn restart_candidate(
        &self,
        session: Uuid,
        job: u64,
        settled: bool,
    ) -> Option<(Uuid, RestartReceipt, &str)> {
        let mut direct = self.direct.iter().filter(|item| item.owner.id == session);
        let item = direct.next()?;
        let required = if settled {
            Delivery::Missing
        } else {
            Delivery::Pending
        };
        // The runner's steerable token is retired at settlement. The
        // withdrawn draft and its exact original job remain until commit.
        (item.job == job
            && (settled || self.steerable == Some((session, job)))
            && item.delivery == required
            && !item.restart.committed()
            && item.draft.portable()
            && direct.next().is_none()
            && !self.delivery_pending(session))
        .then(|| (item.receipt, item.restart.clone(), item.draft.text.as_str()))
    }

    pub(super) fn await_restart(&mut self, draft: &RestartReceipt, job: u64) {
        if let Some(item) = self.direct.iter_mut().find(|item| &item.restart == draft) {
            item.restart_job = Some(job);
        }
    }

    pub(super) fn pending(&self, session: Uuid) -> impl Iterator<Item = Pending<'_>> {
        let direct = self
            .direct
            .iter()
            .filter(move |item| item.owner.id == session && item.delivery == Delivery::Pending)
            .map(|item| Pending {
                owner: &item.owner,
                directory: Some(item.directory),
                job: item.job,
                receipt: item.receipt,
                queued: false,
                portable: item.draft.portable(),
                text: &item.draft.text,
            });
        let queued = self
            .delivery
            .as_ref()
            .filter(|item| item.owner.id == session)
            .and_then(|item| {
                Some(Pending {
                    owner: &item.owner,
                    directory: None,
                    job: item.job,
                    receipt: item.receipt,
                    queued: true,
                    portable: false,
                    text: self.list(session)?.get(item.row)?,
                })
            });
        direct.chain(queued)
    }

    /// A queued steer stays in its original slot. Only a direct steer has
    /// a separate draft to transfer. Authorization and withdrawal are
    /// synchronous under the host's exclusive access to this list.
    pub(super) fn take_withdrawn(&mut self, session: Uuid, receipt: Uuid) -> Option<SteerDraft> {
        if self
            .delivery
            .as_ref()
            .is_some_and(|item| item.owner.id == session && item.receipt == receipt)
        {
            self.delivery = None;
            self.pause();
            return None;
        }
        let i = self.direct.iter().position(|item| {
            item.owner.id == session
                && item.receipt == receipt
                && item.delivery == Delivery::Pending
        })?;
        self.direct.remove(i).map(|item| item.draft)
    }

    pub(super) fn park_withdrawn(&mut self, session: Uuid, mut draft: SteerDraft) {
        self.pause();
        let origin = draft.queue_origin();
        self.drafts
            .entry(session)
            .or_default()
            .push(std::mem::take(&mut *draft.text), origin);
    }

    fn recovery(&self, tab: &Tab) -> Option<&Direct> {
        self.direct.iter().find(|item| {
            tab.owns(&item.owner) && item.delivery != Delivery::Pending && !item.restart.committed()
        })
    }

    pub(super) fn take_recovery(
        &mut self,
        owner: &Tab,
        receipt: Uuid,
        confirmed: Option<bool>,
    ) -> Option<(SteerDraft, bool)> {
        let index = self.direct.iter().position(|item| {
            owner.owns(&item.owner) && item.receipt == receipt && item.delivery != Delivery::Pending
        })?;
        let item = self.direct.remove(index)?;
        if item.restart.committed() {
            return None;
        }
        match confirmed {
            Some(true) => None,
            Some(false) => Some((item.draft, item.delivery == Delivery::Uncertain)),
            None => Some((item.draft, true)),
        }
    }

    pub(super) fn settle_direct(
        &mut self,
        repo: &SqliteRepository,
        session: Uuid,
        job: u64,
    ) -> Option<&'static str> {
        let mut missing = false;
        let mut uncertain = false;
        self.direct.retain_mut(|item| {
            if item.restart.committed() {
                return false;
            }
            if item.owner.id == session && item.restart_job == Some(job) {
                // The replacement was cancelled or rejected before durable
                // append. Check the original receipt before offering recovery.
                item.restart_job = None;
                missing = true;
                return true;
            }
            if item.owner.id != session || item.job != job || item.delivery != Delivery::Pending {
                return true;
            }
            match item.delivered(repo) {
                Some(true) => return false,
                Some(false) => {
                    item.delivery = Delivery::Missing;
                    missing = true;
                }
                None => {
                    item.delivery = Delivery::Uncertain;
                    uncertain = true;
                }
            }
            true
        });
        if (missing || uncertain) && self.active == Some((session, job)) {
            self.pause();
        }
        if uncertain {
            Some("Steer delivery unknown. Check this chat before restoring with Ctrl+S in an empty prompt.")
        } else if missing {
            Some("Steer not delivered. Ctrl+S in this chat's empty prompt restores it for editing.")
        } else {
            None
        }
    }

    pub(super) fn acknowledge_steer(&mut self, session: Uuid, receipt: Uuid, text: &str) {
        self.direct.retain(|item| {
            !(item.owner.id == session && item.receipt == receipt && item.draft.text.trim() == text)
        });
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
        if self
            .claimed
            .as_ref()
            .is_some_and(|(owner, _)| *owner == session)
        {
            self.claimed = None;
        }
        self.direct.retain(|item| item.owner.id != session);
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
    pub(super) fn transfer_direct(&mut self, keep: Option<Uuid>, to: &mut Self) {
        for mut item in std::mem::take(&mut self.direct) {
            if Some(item.owner.id) == keep {
                self.direct.push_back(item);
            } else {
                // An abandoned hidden job may not have returned its result.
                if item.delivery == Delivery::Pending {
                    item.delivery = Delivery::Uncertain;
                }
                to.direct.push_back(item);
            }
        }
    }

    pub(super) fn transfer_paused(&mut self, keep: Option<Uuid>, to: &mut Self) {
        self.transfer_direct(keep, to);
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
        self.drafts.get(&session).map(|rows| &rows.text)
    }

    pub(super) fn summary(
        &self,
        session: Uuid,
        index: usize,
        fold: bool,
    ) -> Option<std::borrow::Cow<'_, str>> {
        let rows = self.drafts.get(&session)?;
        rows.origins
            .get(index)?
            .summary(rows.text.get(index)?, fold)
    }

    pub(super) fn mergeable(&self, session: Uuid, index: usize) -> bool {
        self.drafts
            .get(&session)
            .and_then(|rows| rows.origins.get(index))
            .is_some_and(|origin| origin.mergeable)
    }

    pub(super) fn move_prompt(
        &mut self,
        session: Uuid,
        index: usize,
        earlier: bool,
    ) -> Option<usize> {
        let list = self.drafts.get_mut(&session)?;
        let next = index.checked_add_signed(if earlier { -1 } else { 1 })?;
        if index >= list.text.len() || next >= list.text.len() {
            return None;
        }
        list.text.swap(index, next);
        list.origins.swap(index, next);
        self.revision = Uuid::new_v4();
        Some(next)
    }

    pub(super) fn remove(&mut self, session: Uuid, index: usize) -> Option<String> {
        self.take_draft(session, index).map(|(prompt, _)| prompt)
    }

    pub(super) fn take_draft(
        &mut self,
        session: Uuid,
        index: usize,
    ) -> Option<(String, QueueOrigin)> {
        let list = self.drafts.get_mut(&session)?;
        let prompt = list.text.remove(index)?;
        let origin = list.origins.remove(index)?;
        self.revision = Uuid::new_v4();
        if list.text.is_empty() {
            self.drafts.remove(&session);
        }
        Some((prompt, origin))
    }
}

pub(super) fn exit_word(text: &str) -> bool {
    matches!(text.trim(), "exit" | "quit" | ":q")
}

pub(super) fn plain_prompt(draft: &str) -> bool {
    let text = draft.trim_start();
    !text.is_empty() && !text.starts_with(['/', '!']) && !exit_word(text)
}

impl AppState {
    pub(super) fn issue_steer(&mut self, session: Uuid) -> Uuid {
        let ticket = Uuid::new_v4();
        self.followups.intent = Some(SteerIntent {
            ticket,
            session,
            epoch: self.transcript_epoch,
            revision: self.followups.revision(),
            files: self.pending_files.batch_id(),
            draft: self.composer.projection_revision(),
            cursor: self.composer.cursor(),
            selection: self.composer.selection(),
        });
        ticket
    }

    pub(super) fn consume_steer(&mut self, session: Uuid, ticket: Uuid) -> bool {
        // A stale effect must neither spend nor discard a newer request.
        let Some(intent) = self.followups.intent.take_if(|i| i.ticket == ticket) else {
            return false;
        };
        self.session_id == Some(session)
            && intent.session == session
            && intent.epoch == self.transcript_epoch
            && intent.revision == self.followups.revision()
            && intent.files == self.pending_files.batch_id()
            && intent.draft.ptr_eq(&self.composer.projection_revision())
            && intent.cursor == self.composer.cursor()
            && intent.selection == self.composer.selection()
            && self.busy
            && self.worker_parent.is_none()
            && self.prompt_available()
            && self.overlay.is_none()
            && !self.has_files()
            && !self.directory_blurred
            && !self.picker_barrier
            && !self.clipboard_barrier
            && !self.context_paint_pending()
            && !(self.history_barrier && self.find_focus.is_some())
            && self
                .composer
                .restored_steer
                .is_none_or(|review| review.painted)
            && plain_prompt(&self.composer.text())
    }

    pub(super) fn recoverable_steer(&self) -> Option<&Direct> {
        if !self.tab_idle()
            || !self.overlay.is_none()
            || self.worker_parent.is_some()
            || self.restore_blocked().is_some()
            || self.composer.rejected_setup
            || self.leader_pending()
            || self.quit_armed
            || self.goal_active()
        {
            return None;
        }
        self.followups.recovery(self.tabs.find(self.session_id?)?)
    }

    pub(super) fn steer_hint(&self) -> Option<&'static str> {
        let item = self.recoverable_steer()?;
        Some(if item.uncertain() {
            "Ctrl+S Restore · delivery unknown"
        } else {
            "Ctrl+S Restore undelivered steer"
        })
    }

    pub(super) fn restored_review(&self) -> Option<super::state::RestoredSteer> {
        if !self.prompt_available()
            || !self.overlay.is_none()
            || self.worker_parent.is_some()
            || self.leader_pending()
            || self.quit_armed
            || self.composer.is_empty()
        {
            return None;
        }
        self.composer.restored_steer
    }

    pub(super) fn queued(&self) -> Option<&VecDeque<String>> {
        self.followups.list(self.session_id?)
    }

    pub(super) fn queue_occupancy(&self) -> usize {
        self.queued().map_or(0, VecDeque::len) + self.followups.claimed_slots()
    }

    pub(super) fn queue_limit(&self, draft: &str) -> Option<&'static str> {
        if draft.len() > MAX_BYTES {
            Some("A follow-up can contain up to 16 KiB. Your draft was kept.")
        } else if self.queue_occupancy() >= PER_SESSION {
            Some("Five follow-ups are already queued. Your draft was kept.")
        } else if self
            .followups
            .drafts
            .values()
            .map(|rows| rows.text.len())
            .sum::<usize>()
            + self.followups.claimed_slots()
            + self
                .tabs
                .running
                .values()
                .map(|activity| activity.queued)
                .sum::<usize>()
            >= TOTAL
        {
            Some("Queue full. Restore pending prompts in other sessions first.")
        } else {
            None
        }
    }

    // Undo of a merge must never start a follow-up or discard a newer
    // row. Refuse before changing either the journal or a full queue.
    pub(super) fn return_merged_prompt(
        &mut self,
        tab: super::tabs::Identity,
        index: usize,
        prompt: String,
    ) -> bool {
        if self.session_id != Some(tab.id)
            || !self
                .tabs
                .find(tab.id)
                .is_some_and(|current| current.identity() == tab)
            || self.worker_parent.is_some()
            || !self.prompt_available()
            || self.overlay.is_modal()
            || self.followups.active.is_some()
            || self.followups.delivery_pending(tab.id)
            || self.queue_limit(&prompt).is_some()
        {
            return false;
        }
        self.followups.pause();
        let list = self.followups.drafts.entry(tab.id).or_default();
        list.insert(index.min(list.text.len()), prompt, QueueOrigin::plain());
        true
    }

    pub(super) fn queue_draft(&mut self, session: Uuid, job: u64) {
        let draft = self.composer.text();
        let warning =
            if self.session_id != Some(session) || self.followups.active != Some((session, job)) {
                if self.queued().is_some() {
                    // Queueing requires a nonempty draft, so Ctrl+K cannot
                    // restore an item here without first clearing the draft.
                    if let Some(key) = self.queue_review_hint(session) {
                        self.push_notice(
                            NoticeKind::Warning,
                            format!("Queue paused. Review with {key}."),
                        );
                        return;
                    }
                    "Queue paused. Your draft was kept."
                } else {
                    "Only a running chat can accept follow-ups. Your draft was kept."
                }
            } else if !plain_prompt(&draft) || self.has_files() || !self.overlay.is_none() {
                "Only plain text can be queued. Your draft was kept."
            } else if let Some(warning) = self.queue_limit(&draft) {
                warning
            } else {
                let origin = self.composer.queue_origin(&draft);
                let eligible = if self.followups.waiting(session) {
                    self.followups.enter_front(session).is_some()
                } else {
                    self.followups.accepts_front(session, job) && origin.mergeable
                };
                self.followups
                    .drafts
                    .entry(session)
                    .or_default()
                    .push(draft, origin);
                self.followups.revision = Uuid::new_v4();
                self.followups.enter_front = eligible.then_some(self.followups.revision);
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
    ) -> Option<Submission> {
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
        let (text, origin) = self.followups.take_draft(session, 0)?;
        let prompt = self.composer.record_queued(text, origin);
        self.transcript.push(TranscriptEntry::User {
            text: prompt.text.clone(),
        });
        self.on_submission();
        Some(prompt)
    }
}
