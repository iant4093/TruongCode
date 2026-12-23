//! A timeline rewind is independent of the single-file undo/redo shortcuts.
//! Only a painted saved prompt can propose a review. The final gesture has
//! a distinct key and must follow the last page of a fresh file review.
use super::{git_diff_host::Access, Background, Host, NoticeKind, SessionRecord};
use crate::tui::{
    find::timeline::{Rewind, Source},
    state::RestoredSteer,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::FileTracker;
use opencode_storage::{history::RewindReview, snapshots::RewindPreview};
use std::sync::Arc;
use uuid::Uuid;

const STALE: &str =
    "Rewind unavailable. Check the saved chat, file access and workspace, then reopen /timeline.";
const BUSY: &str =
    "Rewind needs an idle chat, empty draft and no queued prompts or running commands.";

pub(super) struct Reply {
    ticket: Uuid,
    preview: Option<Arc<RewindPreview>>,
}

fn allowed(access: Option<Access>, review: &RewindReview) -> bool {
    review.recorded_paths().next().is_none()
        || access.is_some_and(|access| access.rewind_allowed(review))
}

impl Host {
    fn rewind_owner(&self, source: &Source) -> Result<SessionRecord, &'static str> {
        if self.state.tab_has_draft(self.session_id)
            || self.state.composer.has_recall_draft()
            || self.state.followups.delivery_pending(self.session_id)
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
        if !self.timeline_authorized(source) {
            return Err(STALE);
        }
        self.git_owner().ok_or(STALE)
    }

    pub(super) async fn rewind_key(&mut self, key: KeyEvent) -> bool {
        if !matches!(key.code, KeyCode::Char('r' | 'R')) {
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
        let result = match &review.rewind {
            None if !review.paste_blocked
                && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT) =>
            {
                self.start_rewind_preview(review.source.clone())
            }
            Some(Rewind::Ready(preview))
                if key.modifiers == KeyModifiers::CONTROL && !review.paste_blocked =>
            {
                let source = review.source.clone();
                let preview = preview.clone();
                Box::pin(self.commit_rewind(source, preview)).await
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

    fn start_rewind_preview(&mut self, source: Source) -> Result<(), &'static str> {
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
                    .ok()
                    .map(Arc::new),
                _ => None,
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
        let Some(preview) = reply.preview.filter(|preview| {
            self.rewind_owner(&review.source).is_ok()
                && allowed(self.rewind_access(), preview.review())
        }) else {
            self.state.close_overlay();
            self.state.push_notice(NoticeKind::Warning, STALE);
            return;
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
        let outcome = self
            .runtime
            .snapshot_manager
            .confirm_rewind(&self.runtime.repository, preview, self.directory_policy())
            .await;
        self.runtime.file_tracker.clear();
        let outcome=outcome.map_err(|_|"Rewind stopped. Saved chat kept. Check the workspace and any .truongcode-rewind-* recovery folder.")?;
        self.runtime
            .snapshot_history
            .clear_session(&self.runtime.snapshot_manager, self.session_id);
        self.turn_children.clear();
        self.lagged_turn = None;
        self.runner = self
            .runtime
            .runner_for_agent(&outcome.session, self.active_agent.as_deref());
        self.runner_mcp_generation = self.runtime.mcp.tool_generation();
        self.state.scroll_back = 0;
        self.state
            .begin_session_with(&outcome.session, &replay, || {
                super::excerpt_host::reference_protection(&self.runtime, &self.secret_store).ok()
            });
        self.state.set_model(&self.runtime.model.id);
        self.state.set_active_agent(self.active_agent.clone());
        self.refresh_agent_choices();
        self.state.composer.set_external_prompt(&source.text);
        // Use the existing post-restore send barrier, including buffered
        // Enter, key-repeat filtering, and the minimum visible footer.
        self.state.composer.restored_steer = Some(RestoredSteer {
            rewind: true,
            uncertain: false,
            painted: false,
        });
        self.state.push_notice(
            NoticeKind::Success,
            "Rewound. Edit the restored prompt before sending.",
        );
        Ok(())
    }
}
