//! Terminal follow-ups stay in memory. A job id authorizes draining once,
//! so an unrelated turn (including a shell wakeup) cannot replay old drafts.
use std::collections::{HashMap, VecDeque};
use std::fmt;
use uuid::Uuid;

use super::state::{AppState, NoticeKind, TranscriptEntry};

const PER_SESSION: usize = 5;
const TOTAL: usize = 20;
const MAX_BYTES: usize = 16 * 1024;

#[derive(Default)]
pub(super) struct Followups {
    drafts: HashMap<Uuid, VecDeque<String>>,
    active: Option<(Uuid, u64)>,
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
        // A normal Enter never re-arms a paused queue.
        self.active = (from_queue || !self.drafts.contains_key(&session)).then_some((session, job));
    }

    pub(super) fn pause(&mut self) {
        self.active = None;
    }

    pub(super) fn forget(&mut self, session: Uuid) {
        self.drafts.remove(&session);
        if self.running(session) {
            self.pause();
        }
    }

    pub(super) fn running(&self, session: Uuid) -> bool {
        self.active.is_some_and(|(id, _)| id == session)
    }

    fn pop(&mut self, session: Uuid) -> Option<String> {
        let list = self.drafts.get_mut(&session)?;
        let prompt = list.pop_front();
        if list.is_empty() {
            self.drafts.remove(&session);
        }
        prompt
    }
}

impl AppState {
    pub(super) fn queued(&self) -> Option<&VecDeque<String>> {
        self.followups.drafts.get(&self.session_id?)
    }

    pub(super) fn queue_draft(&mut self, session: Uuid, job: u64) {
        let draft = self.composer.text();
        let warning = if self.followups.active != Some((session, job)) {
            if self.queued().is_some() {
                "Queue paused. Restore with Ctrl+K in an empty prompt."
            } else {
                "Only a running chat can accept follow-ups. Your draft was kept."
            }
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
            >= TOTAL
        {
            "Queue full. Restore pending prompts in other sessions first."
        } else {
            self.followups
                .drafts
                .entry(session)
                .or_default()
                .push_back(draft);
            self.composer.clear();
            return;
        };
        self.push_notice(NoticeKind::Warning, warning);
    }

    pub(super) fn restore_followup(&mut self) {
        let Some(session) = self.session_id else {
            return;
        };
        if self.queued().is_none() {
            return;
        }
        if !self.composer.is_empty() || self.has_files() {
            self.push_notice(
                NoticeKind::Warning,
                "Empty the draft and remove staged files before restoring a follow-up.",
            );
            return;
        }
        if let Some(draft) = self.followups.pop(session) {
            // Pause the remaining items so editing #1 never sends #2 first.
            if self.queued().is_some() {
                self.followups.pause();
            }
            self.composer.set_text(&draft);
        }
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
            || self.busy
            || self.cancelling
            || self.pending_permission.is_some()
            || self.pending_question.is_some()
            || self.pending_secret.is_some()
            || self.overlay.is_modal()
            || self.has_files()
        {
            return None;
        }
        let prompt = self.followups.pop(session)?.trim().to_owned();
        self.composer.record_prompt(&prompt);
        self.transcript.push(TranscriptEntry::User {
            text: prompt.clone(),
        });
        self.selected_tool = None;
        self.follow_latest = true;
        self.scroll_back = 0;
        Some(prompt)
    }
}
