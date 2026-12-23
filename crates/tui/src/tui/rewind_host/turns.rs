//! The temporary redo belongs to one host, not its cloneable UI state.
//! The foreground form receives only policy-checked inverse file operations.
use super::{Host, NoticeKind, RewindPreview, RewindWindow, STALE};
use crate::tui::{
    find::timeline::Redo,
    state::{stash::Stamp, Overlay, RestoredSteer},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::{FileTracker, Message, ModelSpec, Provider};
use opencode_storage::snapshots::TurnRedo;
use std::sync::Arc;
use uuid::Uuid;

const CHANGED: &str = "Turn redo is no longer available. Check this chat and its file access.";
const UNDO_STOPPED: &str = "Turn undo stopped. Saved chat kept. Check the workspace, undo limits and any .truongcode-rewind-* recovery folder.";
const REDO_STOPPED: &str = "Turn redo stopped. Check the saved chat, changed files and any .truongcode-rewind-* recovery folder.";

pub(in crate::tui::app) struct Receipt {
    id: Uuid,
    point: Arc<TurnRedo>,
    epoch: u64,
    revision: Option<Uuid>,
    agent: Option<String>,
    model: ModelSpec,
    provider: Arc<dyn Provider>,
    original: RewindWindow,
    rows: usize,
    reused: Option<Stamp>,
}

impl Receipt {
    fn current(&self, host: &Host) -> bool {
        let row = self.point.session();
        let state = &host.state;
        let config = host.runner.config();
        state.turn_redo == Some(self.id)
            && state.session_id == Some(row.id)
            && state.transcript_epoch == self.epoch
            && state.mode == row.mode
            && state.model_id == row.model_id
            && state.active_agent == self.agent
            && state.worker_parent.is_none()
            && host.session_id == row.id
            && host.active_agent == self.agent
            && config.session_id == row.id
            && config.model == self.model
            && Arc::ptr_eq(&self.provider, &config.provider)
            && host.active_job.is_none()
            && host.live_tabs.is_empty()
            && !state.busy
    }

    fn clear_draft(&self, host: &Host) -> bool {
        let state = &host.state;
        !state.has_files()
            && !state.composer.has_draft_edits()
            && !state.composer.has_recall_draft()
            && state.composer.restored_steer.is_some_and(|r| r.rewind)
            && self
                .reused
                .as_ref()
                .is_some_and(|original| original == &state.stash_stamp())
    }

    fn authorized(&self, host: &Host) -> bool {
        let row = self.point.session();
        self.current(host)
            && host.directory_owner()
            && host.primary_route_current()
            && host.directory_policy_current()
            && host.git_owner().as_ref() == Some(row)
            && self.revision.is_some_and(|revision| {
                host.runtime
                    .repository
                    .chat_window_review_matches(row.id, revision)
                    .is_ok_and(|valid| valid)
            })
            && (self.point.files().len() == 0
                || host.rewind_access().is_some_and(|access| {
                    access.rewind_paths(self.point.files().map(|(path, _)| path))
                }))
    }
}

impl Host {
    pub(in crate::tui::app) fn discard_turn_redo(&mut self) {
        self.turn_redo = None;
        self.state.turn_redo = None;
        if matches!(self.state.overlay, Overlay::TurnRedo(_)) {
            self.state.close_overlay();
        }
    }

    // Avoid metadata reads every frame. Scope changes and sends release
    // sensitive buffers immediately. Recheck disk and SQL at both gestures.
    pub(in crate::tui::app) fn expire_turn_redo(&mut self) {
        if self
            .turn_redo
            .as_ref()
            .is_some_and(|point| !point.current(self))
        {
            self.discard_turn_redo();
        }
    }

    pub(super) async fn commit_turn_undo(
        &mut self,
        preview: Arc<RewindPreview>,
        retained: &[Message],
        reuse: Option<&str>,
    ) -> Result<(), &'static str> {
        if !self.primary_route_current() || !self.directory_owner() || self.turn_redo.is_some() {
            return Err(STALE);
        }
        let original = self.state.rewind_window.clone();
        let rows = retained
            .len()
            .checked_add(preview.review().removed_messages())
            .ok_or(STALE)?;
        let result = self
            .runtime
            .snapshot_manager
            .undo_turn(&self.runtime.repository, preview, self.directory_policy())
            .await;
        self.runtime.file_tracker.clear();
        let (outcome, point) = result.map_err(|error| {
            if opencode_storage::snapshots::turn_undo_too_large(&error) {
                super::TOO_LARGE
            } else {
                UNDO_STOPPED
            }
        })?;
        self.apply_rewind_replay(&outcome.session, retained);
        if let Some(text) = reuse {
            self.unsent_rewind_prompt(text);
        }
        let revision = self
            .runtime
            .repository
            .review_chat_revision(
                outcome.session.id,
                &self.runtime.workspace_key,
                outcome.session.created_at,
            )
            .ok()
            .flatten();
        let config = self.runner.config();
        let id = Uuid::new_v4();
        self.turn_redo = Some(Receipt {
            id,
            point: Arc::new(point),
            epoch: self.state.transcript_epoch,
            revision,
            agent: self.active_agent.clone(),
            model: config.model.clone(),
            provider: config.provider.clone(),
            original,
            rows,
            reused: reuse.map(|_| self.state.stash_stamp()),
        });
        self.state.turn_redo = Some(id);
        self.state.push_notice(NoticeKind::Success,
            "Turn undone. Ctrl+P → Redo turn or /redo turn before new work, changing chats or exit.");
        Ok(())
    }

    pub(in crate::tui::app) fn review_turn_redo(&mut self, key: KeyEvent, id: Uuid) {
        if key.kind != KeyEventKind::Press
            || key.code != KeyCode::Enter
            || !key.modifiers.is_empty()
            || !self.state.overlay.is_none()
        {
            return;
        }
        if self.check_rewind_idle().is_err() {
            self.state.push_notice(
                NoticeKind::Warning,
                "Redo needs an idle chat with no queued prompts or running commands.",
            );
            return;
        }
        let Some(receipt) = self.turn_redo.as_ref().filter(|point| point.id == id) else {
            return;
        };
        if !receipt.authorized(self) {
            self.discard_turn_redo();
            self.state.push_notice(NoticeKind::Warning, CHANGED);
            return;
        }
        self.state.overlay = Overlay::TurnRedo(Box::new(Redo {
            id,
            messages: receipt.point.restored_messages(),
            files: receipt
                .point
                .files()
                .map(|(name, action)| (name.to_owned(), action))
                .collect(),
            clear: receipt.clear_draft(self),
            draft: self.state.stash_stamp(),
            page: Default::default(),
            screen: None,
            paste_blocked: false,
        }));
        self.state.suppress_repeat = true;
    }

    pub(in crate::tui::app) async fn confirm_turn_redo(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press
            || key.modifiers != KeyModifiers::CONTROL
            || !matches!(key.code, KeyCode::Char('y' | 'Y'))
        {
            return;
        }
        let Some(menu) = self
            .state
            .visible_turn_redo()
            .filter(|menu| menu.screen.is_some() && menu.page.complete() && !menu.paste_blocked)
        else {
            return;
        };
        let ready = self.check_rewind_idle().is_ok()
            && self.turn_redo.as_ref().is_some_and(|receipt| {
                receipt.id == menu.id
                    && receipt.clear_draft(self) == menu.clear
                    && self.state.stash_stamp() == menu.draft
                    && receipt.point.restored_messages() == menu.messages
                    && receipt.point.files().eq(menu
                        .files
                        .iter()
                        .map(|(name, action)| (name.as_str(), *action)))
                    && receipt.authorized(self)
            });
        let clear = menu.clear;
        self.state.close_overlay();
        self.state.suppress_repeat = true;
        let receipt = self.turn_redo.take();
        self.state.turn_redo = None;
        let Some(receipt) = receipt.filter(|_| ready) else {
            self.state.push_notice(NoticeKind::Warning, CHANGED);
            return;
        };
        let result = self
            .runtime
            .snapshot_manager
            .redo_turn(
                &self.runtime.repository,
                receipt.point,
                self.directory_policy(),
            )
            .await;
        self.runtime.file_tracker.clear();
        let Ok(session) = result else {
            self.state.push_notice(NoticeKind::Warning, REDO_STOPPED);
            return;
        };
        // Never refill Mini with messages from before its original window.
        // Validate the exact old fingerprint before any restored row is drawn.
        let repo = self.runtime.repository.clone();
        let expected = session.clone();
        let mini = self.state.mini_replay.is_some();
        let restored = tokio::task::spawn_blocking(move || {
            let mut rows = if mini {
                repo.load_replay_messages(expected.id, receipt.rows).ok()?
            } else {
                repo.load_messages(expected.id).ok()?
            };
            let start = rows.len().checked_sub(receipt.rows)?;
            rows.drain(..start);
            let mut replay = RewindWindow::default();
            replay.include(&rows);
            (replay == receipt.original
                && repo.get_session(expected.id).ok()?.as_ref() == Some(&expected))
            .then_some(rows)
        })
        .await
        .ok()
        .flatten();
        if clear && restored.is_some() {
            self.state.composer.clear();
        }
        self.apply_rewind_replay(&session, restored.as_deref().unwrap_or_default());
        if !self.state.composer.is_empty() || self.state.has_files() {
            // Redo may have kept an edited prompt or staged files. Never
            // submit it with Enter or queue shortcuts buffered in the review.
            self.state
                .composer
                .restored_steer
                .get_or_insert(RestoredSteer {
                    rewind: true,
                    uncertain: false,
                    painted: false,
                })
                .painted = false;
        }
        if restored.is_some() {
            self.state.push_notice(
                NoticeKind::Success,
                "Turn restored without rerunning tools.",
            );
        } else {
            self.state.push_notice(
                NoticeKind::Warning,
                "Turn restored. Reopen this chat to load the changed history.",
            );
        }
    }
}
