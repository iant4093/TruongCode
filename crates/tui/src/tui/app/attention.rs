//! Track only the identity of a primary turn and one-use request IDs.
//! A tab carries its own deduplication state as it moves between foreground
//! and background. No terminal I/O happens on a hidden host.
use super::Host;
use std::{collections::HashMap, mem, sync::Arc};
use uuid::Uuid;

const INPUT_LIMIT: usize = 1024;

#[derive(Default)]
pub(super) struct Signals {
    turn: Option<(Uuid, u64)>,
    waiting: HashMap<Uuid, bool>,
    pub(super) finished: Option<(Uuid, u64)>,
    pub(super) hidden: Vec<Uuid>,
}

impl Signals {
    pub(super) fn end_turn(&mut self) {
        self.turn = None;
        self.waiting.clear();
        self.finished = None;
    }

    pub(super) fn resolve(&mut self, id: Uuid) {
        if let Some(armed) = self.waiting.get_mut(&id) {
            *armed = false;
        }
    }
}

impl Host {
    pub(super) fn bell_turn(&self, job: u64) -> bool {
        self.active_job == Some(job)
            && self.state.live_tab_job == Some(job)
            && self.job_seq == job
            && self.state.session_id == Some(self.session_id)
            && self.state.worker_parent.is_none()
            && self.subtask.is_none()
            && !self.state.cancelling
            && !self.quitting
            && self.turn_runner.as_ref().is_some_and(|runner| {
                !runner.is_cancelled()
                    && runner.config().session_id == self.session_id
                    && runner.config().workspace_root == self.runtime.workspace_root
                    && runner.mode() == self.state.mode
                    && runner.config().model == self.runtime.model
                    && Arc::ptr_eq(
                        &runner.config().permission_requester,
                        &self.runtime.permission_requester,
                    )
            })
    }

    pub(super) fn track_input(&mut self, session: Uuid, id: Uuid) {
        let Some(job) = self.active_job else { return };
        if self.session_id != session || !self.state.busy || !self.bell_turn(job) {
            return;
        }
        if self.bells.turn != Some((session, job)) {
            self.bells.waiting.clear();
            self.bells.turn = Some((session, job));
        }
        if self.bells.waiting.len() < INPUT_LIMIT {
            self.bells.waiting.entry(id).or_insert(true);
        }
    }

    fn fresh_input(&mut self, enabled: bool) -> bool {
        let Some(job) = self.active_job else {
            return false;
        };
        if self.bells.turn != Some((self.session_id, job)) {
            return false;
        }
        // Match the key handler's priority. A covered permission can ring
        // when it first becomes actionable. Masked secrets never ring.
        let (id, question) = if let Some(modal) = &self.state.pending_question {
            if modal.session_id != self.session_id || modal.submitting {
                return false;
            }
            (modal.question_id, true)
        } else if let Some(modal) = &self.state.pending_permission {
            if self.state.pending_secret.is_some()
                || modal.request.session_id != self.session_id
                || modal.answered.is_some()
            {
                return false;
            }
            (modal.request.id, false)
        } else {
            return false;
        };
        // Consume even when muted. Focus and preference changes alone must
        // never replay an existing request.
        self.bells.waiting.get_mut(&id).is_some_and(mem::take)
            && enabled
            && self.state.busy
            && self.bell_turn(job)
            && (!question
                || self
                    .questions
                    .pending()
                    .iter()
                    .any(|q| q.id == id && q.session_id == self.session_id))
    }

    pub(super) fn take_local_bell(&mut self, enabled: bool) -> bool {
        let finished = self.bells.finished.take() == Some((self.session_id, self.job_seq))
            && self.active_job.is_none()
            && !self.state.busy
            && !self.state.cancelling
            && !self.runner.is_cancelled()
            && self.state.pending_permission.is_none()
            && self.state.pending_question.is_none()
            && self.state.pending_secret.is_none();
        let asked = self.fresh_input(enabled);
        enabled
            && (asked || finished)
            && !self.quitting
            && self.terminal_action.is_none()
            && self
                .runtime
                .repository
                .get_session(self.session_id)
                .ok()
                .flatten()
                .is_some_and(|row| self.tab_owner_matches(&row))
    }

    /// Consume every candidate before deciding whether to ring. Multiple
    /// changes observed in one frame share a single bell.
    pub(super) fn take_bell(&mut self, enabled: bool) -> bool {
        let enabled = enabled
            && self.state.view.bell != crate::tui::display::Bell::Off
            && !self.quitting
            && !self.options.mini_scrollback
            && self.options.mini_replay.is_none()
            && self.terminal_action.is_none()
            && self.state.session_id == Some(self.session_id);
        let mut ready = mem::take(&mut self.bells.hidden);
        if self.take_local_bell(enabled) {
            ready.push(self.session_id);
        }
        for (&id, peer) in &mut self.live_tabs {
            if peer.take_local_bell(enabled) && peer.session_id == id {
                ready.push(id);
            }
        }
        if !enabled || ready.is_empty() || !self.workspace_identity_matches() {
            return false;
        }
        let Ok(archives) = self.runtime.repository.session_archives() else {
            return false;
        };
        ready.into_iter().any(|id| {
            archives.get(&id) != Some(&true)
                && self.runtime.repository.get_session(id).is_ok_and(|record| {
                    record.is_some_and(|row| {
                        row.workspace_path == self.runtime.workspace_key
                            && row.parent_id.is_none()
                            && self.state.tabs.find(id).is_some_and(|tab| tab.owns(&row))
                    })
                })
        })
    }
}
