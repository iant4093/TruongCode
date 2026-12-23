//! A timeline rewind is independent of the single-file undo/redo shortcuts.
//! Only a painted saved prompt can propose a review. The final gesture has
//! a distinct key and must follow the last page of a fresh file review.
#[path = "rewind_host/turns.rs"]
pub(super) mod turns;
use super::{git_diff_host::Access, Background, Host, NoticeKind, SessionRecord};
use crate::tui::{
    find::timeline::{Rewind, Source},
    state::RestoredSteer,
};
use crate::tui::{fork_picker, state::TranscriptEntry};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::{agent::TurnOutcome, FileTracker, Message, MessagePart, Role, TurnStopReason};
use opencode_storage::{
    history::{RewindReview, RewindWindow},
    snapshots::RewindPreview,
};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const TOO_LARGE: &str = "This selection is too large for Undo. Choose fewer turns and try again.";
const STALE: &str = "Rewind unavailable. Check file access, reopen this chat, then use /timeline.";
const BUSY: &str =
    "Rewind needs an idle chat, empty draft and no queued prompts or running commands.";

pub(super) struct Reply {
    ticket: Uuid,
    preview: Result<Arc<RewindPreview>, &'static str>,
}

fn allowed(access: Option<Access>, review: &RewindReview) -> bool {
    review.recorded_paths().next().is_none()
        || access.is_some_and(|access| access.rewind_allowed(review))
}

impl Host {
    fn check_rewind_idle(&self) -> Result<(), &'static str> {
        if self.state.followups.delivery_pending(self.session_id)
            || self.state.followups.has_direct(self.session_id)
            || self.state.followups.waiting(self.session_id)
            || !self.live_tabs.is_empty()
            || !self.state.tabs.running.is_empty()
            || self.active_clipboard.is_some()
            || self.state.queued().is_some()
            || self.state.goal_run.is_some()
            || self.pending_turn.is_some()
            || self.handoff_wait.is_some()
            || self.proposed_move.is_some()
            || self.deferred_shell.is_some()
            || self.active_excerpt.is_some()
            || self.active_preview.is_some()
            || !self.workspace_shells_idle()
        {
            return Err(BUSY);
        }
        Ok(())
    }

    fn rewind_owner(&self, source: &Source) -> Result<SessionRecord, &'static str> {
        self.check_rewind_idle()?;
        if self.turn_redo.is_some() {
            return Err("Use /redo turn first or start new work before removing more history.");
        }
        if self.state.tab_has_draft(self.session_id) || self.state.composer.has_recall_draft() {
            return Err(BUSY);
        }
        if !self.timeline_authorized(source) {
            return Err(STALE);
        }
        self.git_owner().ok_or(STALE)
    }

    pub(super) async fn rewind_key(&mut self, key: KeyEvent) -> bool {
        let undo = matches!(key.code, KeyCode::Char('u' | 'U'));
        let draft = matches!(key.code, KeyCode::Char('d' | 'D'));
        if !undo && !draft && !matches!(key.code, KeyCode::Char('r' | 'R')) {
            return false;
        }
        if key.kind != KeyEventKind::Press {
            return true;
        }
        let Some(review) = self
            .state
            .visible_timeline_review()
            .filter(|r| r.visible && r.page.complete())
        else {
            return true;
        };
        let plain = key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT;
        let result = match &review.rewind {
            None if !draft && !review.paste_blocked && plain => {
                self.start_rewind_preview(review.source.clone(), undo)
            }
            Some(Rewind::Ready(_))
                if draft
                    && plain
                    && review.reuse.is_some()
                    && review.source.reusable_prompt()
                    && !review.paste_blocked =>
            {
                if let Some(review) = self
                    .state
                    .timeline_menu_mut()
                    .and_then(|menu| menu.review.as_mut())
                {
                    review.reuse = review.reuse.map(|reuse| !reuse);
                    review.reset();
                }
                Ok(())
            }
            Some(Rewind::Ready(preview))
                if !draft
                    && undo == review.reuse.is_some()
                    && (review.reuse != Some(true) || review.source.reusable_prompt())
                    && key.modifiers == KeyModifiers::CONTROL
                    && !review.paste_blocked =>
            {
                let source = review.source.clone();
                let preview = preview.clone();
                let reuse = review.reuse;
                let result = Box::pin(self.commit_rewind(source, preview, reuse)).await;
                self.state.history_barrier = true;
                result
            }
            _ => return true,
        };
        self.state.suppress_repeat = true;
        if let Err(message) = result {
            self.state.close_overlay();
            self.state.push_notice(NoticeKind::Warning, message);
        }
        true
    }

    fn start_rewind_preview(&mut self, source: Source, undo: bool) -> Result<(), &'static str> {
        let row = self.rewind_owner(&source)?;
        let id = source.message.ok_or(STALE)?;
        let permit = self
            .git_reviews
            .clone()
            .try_acquire_owned()
            .map_err(|_| BUSY)?;
        let access = self.rewind_access();
        let policy = self.directory_policy();
        let repo = self.runtime.repository.clone();
        let snapshots = self.runtime.snapshot_manager.clone();
        let sender = self.bg_tx.clone();
        let window = self.state.rewind_window.clone();
        let ticket = Uuid::new_v4();
        let token = Arc::new(ticket);
        let active = Arc::downgrade(&token);
        let review = self
            .state
            .timeline_menu_mut()
            .and_then(|menu| menu.review.as_mut())
            .ok_or(STALE)?;
        review.reuse = undo.then_some(false);
        review.rewind = Some(Rewind::Checking(token));
        review.reset();
        review.paste_blocked = false;
        tokio::spawn(async move {
            let _permit = permit;
            let read = repo.clone();
            let job = tokio::task::spawn_blocking(move || {
                let (review, _) = read
                    .review_prompt_rewind(&row, id, &source.text, &window)
                    .ok()?;
                (policy() && allowed(access, &review)).then_some(review)
            })
            .await;
            if active.upgrade().is_none() {
                return;
            }
            let preview = match job {
                Ok(Some(review)) => snapshots
                    .preview_rewind(&repo, review)
                    .await
                    .map(Arc::new)
                    .map_err(|error| {
                        if undo && opencode_storage::snapshots::turn_undo_too_large(&error) {
                            TOO_LARGE
                        } else {
                            STALE
                        }
                    }),
                _ => Err(STALE),
            };
            if active.upgrade().is_some() {
                let _ = sender.send(Background::Rewind(Reply { ticket, preview }));
            }
        });
        Ok(())
    }

    pub(super) fn finish_rewind_preview(&mut self, reply: Reply) {
        let Some(review) = self.state.visible_timeline_review() else {
            return;
        };
        if !matches!(&review.rewind,Some(Rewind::Checking(token)) if **token==reply.ticket) {
            return;
        }
        let preview = self
            .rewind_owner(&review.source)
            .map_err(|_| STALE)
            .and(reply.preview)
            .and_then(|preview| {
                allowed(self.rewind_access(), preview.review())
                    .then_some(preview)
                    .ok_or(STALE)
            });
        let preview = match preview {
            Ok(preview) => preview,
            Err(message) => {
                self.state.close_overlay();
                self.state.push_notice(NoticeKind::Warning, message);
                return;
            }
        };
        if let Some(review) = self
            .state
            .timeline_menu_mut()
            .and_then(|menu| menu.review.as_mut())
        {
            review.rewind = Some(Rewind::Ready(preview));
            review.reset();
            review.paste_blocked = false;
        }
    }

    async fn commit_rewind(
        &mut self,
        source: Source,
        preview: Arc<RewindPreview>,
        reuse: Option<bool>,
    ) -> Result<(), &'static str> {
        let row = self.rewind_owner(&source)?;
        let id = source.message.ok_or(STALE)?;
        let window = self.state.rewind_window.clone();
        let repo = self.runtime.repository.clone();
        let text = source.text.clone();
        // Never refill a Mini replay window with older, previously hidden
        // messages simply because a rewind removed the visible ones.
        let (review, replay) = tokio::task::spawn_blocking(move || {
            repo.review_prompt_rewind(&row, id, &text, &window)
        })
        .await
        .map_err(|_| STALE)?
        .map_err(|_| STALE)?;
        self.rewind_owner(&source)?;
        if &review != preview.review() || !allowed(self.rewind_access(), &review) {
            return Err(STALE);
        }
        if let Some(keep) = reuse {
            return Box::pin(self.commit_turn_undo(
                preview,
                &replay,
                keep.then_some(source.text.as_str()),
            ))
            .await;
        }
        let outcome = self
            .runtime
            .snapshot_manager
            .confirm_rewind(&self.runtime.repository, preview, self.directory_policy())
            .await;
        self.runtime.file_tracker.clear();
        let outcome=outcome.map_err(|_|"Rewind stopped. Saved chat kept. Check the workspace and any .truongcode-rewind-* recovery folder.")?;
        self.apply_rewind_replay(&outcome.session, &replay);
        self.unsent_rewind_prompt(&source.text);
        self.state.push_notice(
            NoticeKind::Success,
            "Rewound. Edit the restored prompt before sending.",
        );
        Ok(())
    }

    fn apply_rewind_replay(&mut self, session: &SessionRecord, replay: &[Message]) {
        self.runtime
            .snapshot_history
            .clear_session(&self.runtime.snapshot_manager, self.session_id);
        self.turn_children.clear();
        self.lagged_turn = None;
        self.runner = self
            .runtime
            .runner_for_agent(session, self.active_agent.as_deref());
        self.runner_mcp_generation = self.runtime.mcp.tool_generation();
        self.state.scroll_back = 0;
        self.state.begin_retained_replay(session, replay, || {
            super::excerpt_host::reference_protection(&self.runtime, &self.secret_store).ok()
        });
        self.state.set_model(&self.runtime.model.id);
        self.state.set_active_agent(self.active_agent.clone());
        self.refresh_agent_choices();
    }

    fn unsent_rewind_prompt(&mut self, text: &str) {
        self.state.composer.set_external_prompt(text);
        // Use the existing post-restore send barrier, including buffered
        // Enter, key-repeat filtering, and the minimum visible footer.
        self.state.composer.restored_steer = Some(RestoredSteer {
            rewind: true,
            uncertain: false,
            painted: false,
        });
    }
}

// A direct text prompt is visible before the provider runs. Keep only
// fingerprints while waiting for the matching stream and task to settle.
pub(super) struct LivePrompt {
    job: u64,
    epoch: u64,
    session: Uuid,
    index: usize,
    prefix: RewindWindow,
    progress: Arc<Mutex<SavedRows>>,
}

struct SavedRows {
    window: RewindWindow,
    first: Option<(Uuid, i64, RewindWindow)>,
    steps: u32,
    last: Option<Uuid>,
}

impl SavedRows {
    fn observe(&mut self, message: &Message) {
        if self.first.is_none() {
            let mut row = RewindWindow::default();
            row.include(std::slice::from_ref(message));
            self.first = Some((message.id, message.created_at, row));
        }
        if message.role == Role::Assistant {
            self.steps = self.steps.saturating_add(1);
            self.last = Some(message.id);
        }
        self.window.include(std::slice::from_ref(message));
    }
}

impl Host {
    pub(super) fn record_live_prompt(
        &mut self,
        job: u64,
        prompt: &str,
    ) -> Option<impl Fn(&Message) + Send + Sync + 'static> {
        let index = self.state.transcript.len().checked_sub(1)?;
        if self.state.session_id != Some(self.session_id)
            || self.state.worker_parent.is_some()
            || self.state.partial_prompts.contains(&index)
            || self.state.prompt_rows.contains_key(&index)
            || !matches!(self.state.transcript.get(index),Some(TranscriptEntry::User{text}) if text==prompt)
            || !fork_picker::editable_text(prompt)
            || prompt.trim().is_empty()
        {
            return None;
        }
        let prefix = self.state.rewind_window.clone();
        let progress = Arc::new(Mutex::new(SavedRows {
            window: prefix.clone(),
            first: None,
            steps: 0,
            last: None,
        }));
        self.live_prompt = Some(LivePrompt {
            job,
            epoch: self.state.transcript_epoch,
            session: self.session_id,
            index,
            prefix,
            progress: progress.clone(),
        });
        Some(move |message: &Message| {
            if let Ok(mut rows) = progress.lock() {
                rows.observe(message);
            }
        })
    }

    pub(super) fn settle_live_prompt(&mut self, job: u64, outcome: Option<&TurnOutcome>) {
        let Some(receipt) = self.live_prompt.take() else {
            return;
        };
        let Some(outcome) = outcome else { return };
        let Some(last) = outcome.final_message_id else {
            return;
        };
        if receipt.job != job
            || receipt.epoch != self.state.transcript_epoch
            || receipt.session != self.session_id
            || outcome.session_id != receipt.session
            || self.lagged_turn == Some((receipt.session, job, receipt.epoch))
            || outcome.reason != TurnStopReason::Completed
            || !self.state.turn_finished_seen
            || self.state.last_stop != Some(TurnStopReason::Completed)
            || !self.state.usage.has_report(last)
            || self.state.rewind_window != receipt.prefix
            || !self.can_repair_replay()
        {
            return;
        }
        // A receipt is consumable only once the observed runner has dropped
        // the callback. Late writes must never mutate a settled fingerprint.
        let Some(saved) = Arc::try_unwrap(receipt.progress)
            .ok()
            .and_then(|progress| progress.into_inner().ok())
        else {
            return;
        };
        let Some((id, time, first)) = saved.first else {
            return;
        };
        let Some(TranscriptEntry::User { text }) = self.state.transcript.get(receipt.index) else {
            return;
        };
        if id.is_nil()
            || saved.last != Some(last)
            || saved.steps != outcome.steps
            || self.state.partial_prompts.contains(&receipt.index)
            || self.state.prompt_rows.contains_key(&receipt.index)
        {
            return;
        }
        let mut shown = RewindWindow::default();
        shown.include(&[Message {
            id,
            session_id: receipt.session,
            role: Role::User,
            parts: vec![MessagePart::text(text)],
            created_at: time,
        }]);
        if first != shown {
            return;
        }
        self.state
            .bind_live_prompt(receipt.index, id, time, saved.window);
    }
}
