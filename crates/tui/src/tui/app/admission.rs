//! A refresh is not a session switch. Keep the original primary pinned
//! through the runner lock, history load and atomic first prompt write.
use super::{
    AgentError, Host, NoticeKind, ReservedRedo, ReviewedPrompt, SessionRecord, Submission,
    TranscriptEntry,
};
use crate::cli::attachments::PendingFiles;
use crate::tui::followups::QueueClaim;
use crate::tui::state::{recall::Receipt, AppState, Composer};
use opencode_core::{agent::UserAttachment, AgentMode, MessagePart};
use opencode_integrations::config;
use std::ops::Range;
use std::sync::{Arc, Mutex, Weak};
use uuid::Uuid;

pub(super) const STALE: &str =
    "The chat or its settings changed. Reopen the chat or reload the project before sending.";

pub(super) struct Review {
    created_at: i64,
    commit: ReviewedPrompt,
    queued: Option<QueueClaim>,
    editor: Option<Composer>,
    start: usize,
}

// No attachment bytes, prompt text or file paths on the event channel.
// Keep one private copy only until SQLite accepts the original prompt.
struct Original {
    editor: Option<Composer>,
    queued: Option<QueueClaim>,
    files: PendingFiles,
    redo: Option<ReservedRedo>,
}

pub(super) struct Pending {
    job: u64,
    session: Uuid,
    created_at: i64,
    epoch: u64,
    shown: Range<usize>,
    blank: Weak<()>,
    original: Arc<Mutex<Option<Box<Original>>>>,
}

// No I/O until the reducer finds a visible, protected candidate. Stale
// candidates share one owner check for this key only.
pub(super) fn recall_validator<'a>(
    runtime: &'a super::Runtime,
    workspaces: &'a super::workspace_host::Workspaces,
    session: Uuid,
    agent: Option<&'a str>,
) -> impl Fn(&AppState, Receipt, &str) -> bool + 'a {
    let owner = std::cell::OnceCell::new();
    move |state, receipt, text| {
        let repo = &runtime.repository;
        let row = owner.get_or_init(|| {
            if state.session_id != Some(session)
                || state.workspace_root != runtime.workspace_root
                || state.active_agent.as_deref() != agent
                || state.model_id != runtime.model.id
                || !workspaces.is_current(&runtime.workspace_root)
                || !runtime.snapshot_manager.history_matches(repo)
            {
                return None;
            }
            let row = repo.get_session(session).ok()??;
            (row.parent_id.is_none()
                && row.workspace_path == runtime.workspace_key
                && row.mode == state.mode
                && row.model_id == state.model_menu.stored_model
                && state.tabs.find(session)?.owns(&row)
                && repo.get_session_agent(session).ok()?.as_deref() == agent)
                .then_some(row)
        });
        row.as_ref()
            .is_some_and(|row| receipt.matches(repo, row, text))
    }
}

impl Host {
    /// The stored route can differ from the effective model after an
    /// explicit fallback. Never let an unrelated replacement use that path.
    pub(super) fn active_primary(&self) -> Option<SessionRecord> {
        // A hidden host can finish with a provider error while the shared
        // tabs belong to a different foreground host. Only its own committed
        // turn may supply the missing tab's identity for that recovery.
        let completed = self.submitted.as_ref().filter(|pending| {
            pending.job == self.job_seq
                && pending.epoch == self.state.transcript_epoch
                && pending
                    .original
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .is_none()
        });
        let row =
            self.bound_primary(completed.map(|ticket| (ticket.session, ticket.created_at)))?;
        let selection = self
            .runtime
            .repository
            .review_run_selection(&row, &self.runtime.workspace_key, false)
            .ok()??;
        (selection.agent() == self.active_agent.as_deref()).then_some(row)
    }

    fn bound_primary(&self, previous: Option<(Uuid, i64)>) -> Option<SessionRecord> {
        let state = &self.state;
        let config = self.runner.config();
        let repo = &self.runtime.repository;
        let id = self.session_id;
        if state.session_id != Some(id)
            || state.worker_parent.is_some()
            || config.session_id != id
            || config.workspace_root != self.runtime.workspace_root
            || self.active_agent != state.active_agent
            || state.model_id != self.runtime.model.id
            || self.runner.mode() != state.mode
            || !self.workspace_identity_matches()
            || !self.runtime.snapshot_manager.history_matches(repo)
        {
            return None;
        }
        let row = repo.get_session(id).ok()??;
        if row.parent_id.is_some()
            || row.workspace_path != self.runtime.workspace_key
            || row.mode != state.mode
            || row.model_id != state.model_menu.stored_model
            // Only the foreground host holds the shared tab list. A hidden
            // queue must be attached to the exact parent that just committed.
            || !state.tabs.find(id).map_or(previous == Some((id, row.created_at)), |tab| tab.owns(&row))
        {
            return None;
        }
        Some(row)
    }

    fn registered_route(&self) -> bool {
        let config = self.runner.config();
        let route = match self.active_agent.as_deref() {
            Some(name) => self
                .runtime
                .custom_primary_agent(name)
                .is_some_and(|agent| {
                    config.model == agent.model && Arc::ptr_eq(&config.provider, &agent.provider)
                }),
            None => {
                config.model == self.runtime.model
                    && Arc::ptr_eq(&config.provider, &self.runtime.provider)
                    && Arc::ptr_eq(
                        &config.permission_requester,
                        &self.runtime.permission_requester,
                    )
            }
        };
        route && config.model.id == self.state.displayed_model()
    }

    // Also used when a reopened chat has lost its named agent. Such a
    // destination isn't active yet, so compare its original row and old
    // sidecar under the same writer that clears the missing choice.
    pub(super) fn persist_selection(
        &self,
        row: &SessionRecord,
        old_agent: Option<&str>,
        mode: AgentMode,
        agent: Option<&str>,
    ) -> Option<SessionRecord> {
        let root = self.pin_workspace_directory()?;
        let repo = &self.runtime.repository;
        let review = repo
            .review_run_selection(row, &self.runtime.workspace_key, false)
            .ok()??;
        if review.agent() != old_agent
            || !root.is_current()
            || !self.runtime.snapshot_manager.history_matches(repo)
        {
            return None;
        }
        // An unavailable saved model can have a warned local fallback.
        // A mode or agent choice must never persist the fallback model.
        repo.apply_run_selection(&review, mode, &row.model_id, agent)
            .ok()?
    }

    pub(super) fn save_active_selection(
        &self,
        mode: AgentMode,
        agent: Option<&str>,
    ) -> Option<SessionRecord> {
        if self.quitting || self.terminal_action.is_some() || !self.registered_route() {
            return None;
        }
        let row = self.bound_primary(None)?;
        let repo = &self.runtime.repository;
        let root = self.pin_workspace_directory()?;
        let review = repo
            .review_active_selection(
                &row,
                &self.runtime.workspace_key,
                self.active_agent.as_deref(),
            )
            .ok()??;
        let _settings = self.submission_settings(&row, agent)?;
        if !root.is_current() || !self.runtime.snapshot_manager.history_matches(repo) {
            return None;
        }
        repo.apply_run_selection(&review, mode, &row.model_id, agent)
            .ok()?
    }

    // Check the active routes against their original catalog entries.
    // A different provider changing does not invalidate this prompt, and
    // credentials continue to follow the explicit reload lifecycle.
    fn submission_settings(
        &self,
        row: &SessionRecord,
        agent: Option<&str>,
    ) -> Option<impl Fn() -> bool + Send + Sync + 'static> {
        let snapshots = self.runtime.snapshot_manager.clone();
        let repo = self.runtime.repository.clone();
        let root = self.pin_workspace_directory()?;
        let loaded = &self.runtime.loaded;
        let paths = loaded.paths.clone();
        if crate::runtime::strip_verbatim_prefix(crate::runtime::database_path(&paths))
            != snapshots.db_path()
        {
            return None;
        }
        let rules = loaded.config.permission_rules().to_vec();
        let definition = match agent {
            Some(name) => Some(loaded.custom_agents.get(name)?.clone()),
            None => None,
        };
        let catalog = Arc::clone(&self.runtime.submission_catalog);
        let effective = [
            self.runner.config().model.id.clone(),
            self.runtime.model.id.clone(),
        ];
        let stored = row.model_id.clone();
        let current = move || {
            let Some(live) = crate::runtime::offline_catalog(&paths) else {
                return false;
            };
            let matches = |id: &str, fallback: bool| {
                crate::runtime::submission_route_matches(&catalog, &live, id, fallback)
            };
            effective.iter().all(|id| matches(id, false))
                && matches(&stored, true)
                && definition.as_ref().is_none_or(|agent| {
                    agent
                        .model
                        .as_ref()
                        .is_none_or(|id| crate::runtime::agent_route_matches(&catalog, &live, id))
                        && config::load_custom_agents(&paths)
                            .is_ok_and(|live| live.agents.get(&agent.name) == Some(agent))
                })
                && config::load_config(&paths).is_ok_and(|live| live.permission_rules() == rules)
                && root.is_current()
                && snapshots.history_matches(&repo)
        };
        current().then_some(current)
    }

    pub(super) fn review_submission(&mut self) -> Option<Box<Review>> {
        self.review_continuation(None, None)
    }

    pub(super) fn review_followup(
        &mut self,
        job: u64,
        previous: Option<(Uuid, i64)>,
    ) -> Option<Box<Review>> {
        let mut review = self.review_continuation(previous, None)?;
        review.queued = Some(self.state.followups.claim_front(self.session_id, job)?);
        Some(review)
    }

    fn review_continuation(
        &mut self,
        previous: Option<(Uuid, i64)>,
        interactive: Option<String>,
    ) -> Option<Box<Review>> {
        if self.quitting
            || self.terminal_action.is_some()
            || self.active_job.is_some()
            || self.turn_runner.is_some()
            || self.subtask.is_some()
            || !self.state.prompt_available()
        {
            return None;
        }
        let row = self.bound_primary(previous)?;
        let repo = self.runtime.repository.clone();
        // The revision includes changes to hidden transcript rows, primary
        // agent, role, effort and archive state made by other connections.
        let stamp = repo
            .review_submission(&row, self.active_agent.as_deref())
            .ok()??;
        let current = self.submission_settings(&row, self.active_agent.as_deref())?;
        if !repo.chat_window_review_matches(row.id, stamp).ok()? {
            return None;
        }
        if self.runner.is_cancelled() || self.mcp_runner_stale() {
            self.refresh_reviewed_runner(&row);
        }
        if !self.registered_route() || self.runner.is_cancelled() || self.mcp_runner_stale() {
            return None;
        }
        let mcp = self.runtime.mcp.clone();
        let generation = self.runner_mcp_generation;
        let snapshots = self.runtime.snapshot_manager.clone();
        let history = self.runtime.snapshot_history.clone();
        Some(Box::new(Review {
            created_at: row.created_at,
            commit: Box::new(move |message| {
                if !current() || mcp.tool_generation() != generation {
                    return Err(AgentError::Storage(STALE.into()));
                }
                let written = match (interactive.as_ref(), message.parts.as_slice()) {
                    (Some(entered), [MessagePart::Text { text }]) if text == entered => {
                        repo.append_reviewed_interactive_prompt(&row, stamp, message)
                    }
                    _ => repo.append_reviewed_submission(&row, stamp, message),
                };
                if !written.unwrap_or(false) {
                    return Err(AgentError::Storage(STALE.into()));
                }
                history.invalidate_redo(&snapshots, row.id);
                Ok(())
            }),
            queued: None,
            editor: None,
            start: self.state.transcript.len(),
        }))
    }

    pub(super) fn refuse_submission(&mut self) {
        self.state.push_notice(NoticeKind::Warning, STALE);
    }

    pub(super) fn take_reviewed_prompt(&mut self) -> Option<(Submission, Box<Review>)> {
        self.take_editor_prompt(false)
    }

    pub(super) fn take_editor_prompt(
        &mut self,
        direct_enter: bool,
    ) -> Option<(Submission, Box<Review>)> {
        let interactive = if direct_enter {
            self.state.interactive_text(|| {
                super::excerpt_host::reference_protection(&self.runtime, &self.secret_store).ok()
            })
        } else {
            None
        };
        let Some(mut review) = self.review_continuation(None, interactive) else {
            self.refuse_submission();
            return None;
        };
        review.editor = Some(self.state.composer.clone());
        let prompt = self.state.take_direct_prompt()?;
        Some((prompt, review))
    }

    fn remove_unsent(&mut self, shown: Range<usize>) {
        let state = &mut self.state;
        if shown.is_empty()
            || !state.transcript.get(shown.clone()).is_some_and(|entries| {
                entries
                    .iter()
                    .all(|e| matches!(e, TranscriptEntry::User { .. }))
            })
            || !state.transcript[shown.end..]
                .iter()
                .all(|e| matches!(e, TranscriptEntry::Notice { .. }))
        {
            return;
        }
        state.partial_prompts.remove(&shown.start);
        state.media_history.forget_unsent(shown.clone());
        state.transcript.drain(shown);
    }

    // Programmatic submissions may have recorded their optimistic rows
    // before the host was called. They do not own a live keyboard review.
    pub(super) fn reject_unstarted(&mut self, prompt: &str) {
        if self.active_job.is_none() && self.turn_runner.is_none() && self.state.busy {
            self.state.busy = false;
            let end = self.state.transcript.len();
            let count = self.state.pending_files.iter().len() + usize::from(!prompt.is_empty());
            if let Some(start) = end.checked_sub(count) {
                if prompt.is_empty()
                    || matches!(self.state.transcript.get(start), Some(TranscriptEntry::User { text }) if text == prompt)
                {
                    self.remove_unsent(start..end);
                }
            }
        }
        self.refuse_submission();
    }

    pub(super) fn bind_submission(
        &mut self,
        job: u64,
        review: Review,
        send_files: bool,
    ) -> (Vec<UserAttachment>, ReviewedPrompt) {
        let files = if send_files {
            std::mem::take(&mut self.state.pending_files)
        } else {
            PendingFiles::default()
        };
        let outgoing = files.iter().cloned().collect();
        let original = Arc::new(Mutex::new(Some(Box::new(Original {
            editor: review.editor,
            queued: review.queued,
            files,
            redo: self.reserve_turn_redo(),
        }))));
        self.submitted = Some(Pending {
            job,
            session: self.session_id,
            created_at: review.created_at,
            epoch: self.state.transcript_epoch,
            shown: review.start..self.state.transcript.len(),
            blank: self.state.composer.projection_revision(),
            original: Arc::clone(&original),
        });
        let commit = review.commit;
        (
            outgoing,
            Box::new(move |message| {
                commit(message)?;
                original.lock().unwrap_or_else(|p| p.into_inner()).take();
                Ok(())
            }),
        )
    }

    pub(super) fn finish_submission(&mut self, job: u64) -> Option<(Uuid, i64)> {
        let pending = self.submitted.take()?;
        if pending.job != job
            || self.session_id != pending.session
            || self.state.session_id != Some(pending.session)
            || self.state.transcript_epoch != pending.epoch
        {
            return None;
        }
        let Some(mut original) = pending
            .original
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        else {
            return Some((pending.session, pending.created_at));
        };
        if self.interrupted_prompt.is_some() {
            // A deliberate interrupt already owns a reviewed recovery action.
            return None;
        }
        self.remove_unsent(pending.shown);
        if let Some(redo) = original.redo.take() {
            self.restore_turn_redo(redo);
        }
        if let Some(claim) = original.queued.take() {
            // A hidden host can transfer its paused queue back to the
            // foreground after this event. Never transfer an old prompt
            // to a different project or a new occupant of the same ID.
            let repo = &self.runtime.repository;
            if self.workspace_identity_matches()
                && self.runtime.snapshot_manager.history_matches(repo)
                && repo
                    .get_session(pending.session)
                    .ok()
                    .flatten()
                    .is_some_and(|row| {
                        row.created_at == pending.created_at
                            && row.workspace_path == self.runtime.workspace_key
                            && row.parent_id.is_none()
                    })
                && self.state.followups.return_front(pending.session, claim)
            {
                self.state.push_notice(
                    NoticeKind::Warning,
                    "Nothing was sent. The follow-up is paused in /queue.",
                );
            }
            return None;
        }
        let mut editor = original.editor.take()?;
        if self.state.composer.is_empty()
            && !self.state.has_files()
            && pending
                .blank
                .ptr_eq(&self.state.composer.projection_revision())
        {
            self.state.composer = editor;
            self.state.pending_files = original.files;
            self.state.push_notice(
                NoticeKind::Warning,
                "Nothing was sent. Your draft was restored.",
            );
        } else if self.state.stash_available() && self.state.overlay.is_none() {
            // A newer edit owns the composer. Never overwrite it or run a
            // second turn automatically. Keep the refused input in memory.
            std::mem::swap(&mut self.state.composer, &mut editor);
            std::mem::swap(&mut self.state.pending_files, &mut original.files);
            let before = self.state.stash_len();
            if self.state.stash_size().is_ok() {
                self.state.stash_draft();
            }
            std::mem::swap(&mut self.state.composer, &mut editor);
            std::mem::swap(&mut self.state.pending_files, &mut original.files);
            if self.state.stash_len() > before {
                self.state.push_notice(
                    NoticeKind::Warning,
                    "Nothing was sent. The earlier draft is in /stash.",
                );
            }
        }
        None
    }
}
