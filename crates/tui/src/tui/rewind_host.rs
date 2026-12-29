//! A timeline rewind is independent of the single-file undo/redo shortcuts.
//! Only a painted saved prompt can propose a review. The final gesture has
//! a distinct key and must follow the last page of a fresh scope review.
#[path = "rewind_host/turns.rs"]
pub(super) mod turns;
use super::{git_diff_host::Access, Background, Host, NoticeKind, SessionRecord};
use crate::tui::{
    find::timeline::{actions::Action, reusable_prompt_text, Rewind, Source},
    state::{Overlay, RestoredSteer},
};
use crate::tui::{fork_picker, state::TranscriptEntry};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::{
    agent::{TurnOutcome, UserAttachment},
    FileTracker, Message, MessagePart, Role, TurnStopReason,
};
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
    pub(super) fn check_rewind_idle(&self) -> Result<(), &'static str> {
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
        let choice = match key.code {
            KeyCode::Char('u' | 'U') => Some(Action::Undo),
            KeyCode::Char('k' | 'K') => Some(Action::KeepFiles),
            KeyCode::Char('r' | 'R') => Some(Action::Rewind),
            KeyCode::Char('d' | 'D') => None,
            _ => return false,
        };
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
            None if !review.paste_blocked && plain => {
                let Some(action) = choice else { return true };
                self.start_rewind_preview(review.source.clone(), action)
            }
            Some(Rewind::Ready(_))
                if choice.is_none()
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
                if choice
                    == Some(if preview.keeps_files() {
                        Action::KeepFiles
                    } else if review.reuse.is_some() {
                        Action::Undo
                    } else {
                        Action::Rewind
                    })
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

    pub(super) fn start_rewind_preview(
        &mut self,
        source: Source,
        action: Action,
    ) -> Result<(), &'static str> {
        let keep_files = action == Action::KeepFiles;
        let undo = match action {
            Action::KeepFiles | Action::Undo => true,
            Action::Rewind => false,
            _ => return Err(STALE),
        };
        let row = self.rewind_owner(&source)?;
        let id = source.message.ok_or(STALE)?;
        let permit = self
            .git_reviews
            .clone()
            .try_acquire_owned()
            .map_err(|_| BUSY)?;
        let access = if keep_files {
            None
        } else {
            self.rewind_access()
        };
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
        review.reuse = undo.then_some(keep_files && source.reusable_prompt());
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
                (policy() && (keep_files || allowed(access, &review))).then_some(review)
            })
            .await;
            if active.upgrade().is_none() {
                return;
            }
            let preview = match job {
                Ok(Some(review)) if keep_files => {
                    Ok(Arc::new(RewindPreview::messages_only(review)))
                }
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
                (preview.keeps_files() || allowed(self.rewind_access(), preview.review()))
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
        if &review != preview.review()
            || (preview.keeps_files() && reuse.is_none())
            || (!preview.keeps_files() && !allowed(self.rewind_access(), &review))
        {
            return Err(STALE);
        }
        if let Some(keep) = reuse {
            return Box::pin(self.commit_turn_undo(
                preview,
                &replay,
                keep.then_some(source.text.as_str()),
                self.state.rewind_window.clone(),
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
        // Capture the generation before constructing the runner. A catalog
        // change while we build must invalidate the restored turn's tools.
        let generation = self.runtime.mcp.tool_generation();
        self.runner = self
            .runtime
            .runner_for_agent(session, self.active_agent.as_deref());
        self.runner_mcp_generation = generation;
        self.state.scroll_back = 0;
        self.state
            .begin_retained_replay(session, replay, &self.runtime.repository, || {
                super::excerpt_host::reference_protection(&self.runtime, &self.secret_store).ok()
            });
        self.state.set_model(&self.runtime.model.id);
        self.state.set_active_agent(self.active_agent.clone());
        self.refresh_agent_choices();
    }

    pub(super) fn unsent_rewind_prompt(&mut self, text: &str) {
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

// A submitted prompt is visible before the provider runs. Keep only
// fingerprints while waiting for the matching stream and task to settle.
pub(super) struct LivePrompt {
    job: u64,
    epoch: u64,
    session: Uuid,
    index: usize,
    prefix: RewindWindow,
    editable: bool,
    progress: Arc<Mutex<SavedRows>>,
}

struct SavedRows {
    retained: Option<RetainedPrompt>,
    window: RewindWindow,
    first: Option<(Uuid, i64, RewindWindow)>,
    steps: u32,
    last: Option<Uuid>,
    reply_time: Option<i64>,
}

// A queue drain, paid request or media turn can remain in the retained
// transcript without becoming reusable plain input. Match each actual
// payload as well as each drawn row. No bytes, filenames or text survive
// in these receipts, and no file is read again.
struct RetainedPrompt {
    text: Option<blake3::Hash>,
    files: Vec<RetainedFile>,
}

struct RetainedFile {
    caption: blake3::Hash,
    payload: blake3::Hash,
}

fn payload(kind: &str, mime: &str, name: Option<&str>, data: &str) -> Option<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    serde_json::to_writer(&mut hash, &(kind, mime, name)).ok()?;
    hash.update(data.as_bytes());
    Some(hash.finalize())
}

impl RetainedPrompt {
    fn submitted(prompt: &str, files: &[UserAttachment]) -> Option<Self> {
        let text = (!prompt.is_empty()).then(|| blake3::hash(prompt.as_bytes()));
        if text.is_none() && files.is_empty() {
            return None;
        }
        let mut markers = Vec::with_capacity(files.len());
        for file in files {
            let (kind, name) = crate::tui::attachments::file_label(file);
            let caption = blake3::hash(format!("[{kind}: {name}]").as_bytes());
            let payload = match file {
                UserAttachment::Image(f) => {
                    payload("image", &f.media_type, f.name.as_deref(), &f.data)
                }
                UserAttachment::Document(f) => {
                    payload("document", &f.media_type, f.name.as_deref(), &f.data)
                }
                UserAttachment::Recording(f) => {
                    let name = opencode_core::recording::sanitize_recording_name(
                        &f.media_type,
                        f.name.as_deref(),
                    );
                    payload("recording", &f.media_type, Some(&name), &f.data)
                }
            }?;
            markers.push(RetainedFile { caption, payload });
        }
        Some(Self {
            text,
            files: markers,
        })
    }

    fn count(&self) -> usize {
        usize::from(self.text.is_some()) + self.files.len()
    }

    fn saved(&self, message: &Message) -> bool {
        if message.role != Role::User || message.parts.len() != self.count() {
            return false;
        }
        let mut parts = message.parts.iter();
        if let Some(expected) = self.text {
            if !matches!(parts.next(), Some(MessagePart::Text{text}) if blake3::hash(text.as_bytes())==expected)
            {
                return false;
            }
        }
        parts.zip(&self.files).all(|(part, file)| {
            let actual = match part {
                MessagePart::Image {
                    media_type,
                    data,
                    name,
                } => payload("image", media_type, name.as_deref(), data),
                MessagePart::Document {
                    media_type,
                    data,
                    name,
                } => payload("document", media_type, name.as_deref(), data),
                MessagePart::Recording {
                    media_type,
                    data,
                    name,
                } => payload("recording", media_type, name.as_deref(), data),
                _ => None,
            };
            actual == Some(file.payload)
        })
    }

    fn visible(&self, state: &crate::tui::state::AppState, start: usize) -> bool {
        (0..self.count()).all(|offset| {
            let index = start + offset;
            let Some(TranscriptEntry::User { text }) = state.transcript.get(index) else {
                return false;
            };
            if state.prompt_rows.contains_key(&index) {
                return false;
            }
            let stamp = blake3::hash(text.as_bytes());
            if let Some(prompt) = self.text.filter(|_| offset == 0) {
                let partial = !self.files.is_empty();
                return stamp == prompt
                    && !state.media_history.contains(index)
                    && state.partial_prompts.contains(&index) == partial;
            }
            let file = &self.files[offset - usize::from(self.text.is_some())];
            stamp == file.caption
                && !state.partial_prompts.contains(&index)
                && state.media_history.is_caption(index, text)
        })
    }
}

// A cancellation never grants a timeline or deletion boundary. Keep just
// the original position and fingerprint until the user requests a review.
pub(super) struct InterruptedPrompt {
    session: Uuid,
    job: u64,
    epoch: u64,
    index: usize,
    stamp: RewindWindow,
    saved: RewindWindow,
    revision: (i64, u64),
    phase: Interruption,
}

#[derive(Clone, Copy)]
enum Interruption {
    Sent,
    Requested,
    Ready(Option<Uuid>),
    Reviewing { ticket: Uuid, message: Uuid },
}

fn prompt_stamp(session: Uuid, text: &str, id: Uuid, created_at: i64) -> RewindWindow {
    let mut stamp = RewindWindow::default();
    stamp.include(&[Message {
        id,
        session_id: session,
        role: Role::User,
        parts: vec![MessagePart::text(text)],
        created_at,
    }]);
    stamp
}

impl Host {
    pub(super) fn track_interruption(&mut self, before: Option<(i64, u64)>) {
        let (Some(live), Some(revision)) = (&self.live_prompt, before) else {
            return;
        };
        let Some(TranscriptEntry::User { text }) = self.state.transcript.get(live.index) else {
            return;
        };
        if !live.editable
            || self.active_job != Some(live.job)
            || self.state.prompt_folded(live.index)
            || !reusable_prompt_text(text)
        {
            return;
        }
        self.interrupted_prompt = Some(Box::new(InterruptedPrompt {
            session: live.session,
            job: live.job,
            epoch: live.epoch,
            index: live.index,
            stamp: prompt_stamp(live.session, text, Uuid::nil(), 0),
            saved: RewindWindow::default(),
            revision,
            phase: Interruption::Sent,
        }));
    }

    pub(super) fn interruption_idle(&self) -> bool {
        self.state.last_stop == Some(TurnStopReason::Cancelled)
            && self.state.turn_finished_seen
            && self.can_repair_replay()
            && self.check_rewind_idle().is_ok()
            && self.interruption_clear()
    }

    fn interruption_clear(&self) -> bool {
        !self.state.tab_has_draft(self.session_id)
            && !self.state.composer.has_draft_edits()
            && !self.state.composer.has_recall_draft()
            && self.state.composer.plain_queue_input()
            && self.active_clipboard.is_none()
            && !self.quitting
    }

    pub(super) fn request_interruption(&mut self) {
        if !self.interruption_clear()
            || !self.state.overlay.is_none()
            || self
                .turn_runner
                .as_ref()
                .is_none_or(|runner| runner.is_cancelled())
        {
            self.interrupted_prompt = None;
            return;
        }
        if let Some(pending) = &mut self.interrupted_prompt {
            if matches!(pending.phase, Interruption::Sent) && self.active_job == Some(pending.job) {
                pending.phase = Interruption::Requested;
            }
        }
    }

    fn interrupted_text(&self, pending: &InterruptedPrompt) -> Option<&str> {
        if self.job_seq != pending.job
            || self.session_id != pending.session
            || self.state.transcript_epoch != pending.epoch
            || !self.state.overlay.is_none()
            || !self.interruption_idle()
            || self.state.prompt_folded(pending.index)
            || self.state.partial_prompts.contains(&pending.index)
            || self.state.prompt_rows.contains_key(&pending.index)
        {
            return None;
        }
        let (TranscriptEntry::User { text }, rest) =
            self.state.transcript.get(pending.index..)?.split_first()?
        else {
            return None;
        };
        if !rest.iter().all(|entry| {
            matches!(
                entry,
                TranscriptEntry::Reasoning { .. }
                    | TranscriptEntry::Notice { .. }
                    | TranscriptEntry::TurnSummary(_)
            )
        }) || !fork_picker::editable_text(text)
            || prompt_stamp(pending.session, text, Uuid::nil(), 0) != pending.stamp
        {
            return None;
        }
        Some(text)
    }

    pub(super) fn settle_interruption(&mut self, job: u64, outcome: Option<&TurnOutcome>) {
        let Some(mut pending) = self.interrupted_prompt.take() else {
            return;
        };
        if !matches!(pending.phase, Interruption::Requested)
            || !outcome.is_some_and(|result| {
                result.session_id == pending.session
                    && result.reason == TurnStopReason::Cancelled
                    && result.final_message_id.is_none()
                    && result.final_text.as_deref().is_none_or(str::is_empty)
            })
            || self.lagged_turn == Some((pending.session, job, pending.epoch))
        {
            return;
        }
        let Some(live) = self.live_prompt.take() else {
            return;
        };
        if job != pending.job
            || live.job != job
            || live.session != pending.session
            || live.epoch != pending.epoch
            || live.index != pending.index
            || live.prefix != self.state.rewind_window
        {
            return;
        }
        let Some(saved) = Arc::try_unwrap(live.progress)
            .ok()
            .and_then(|rows| rows.into_inner().ok())
        else {
            return;
        };
        let Some(text) = self.interrupted_text(&pending) else {
            return;
        };
        let Ok(revision) = self.runtime.repository.saved_search_revision() else {
            return;
        };
        let message = match saved.first {
            None if saved.window == live.prefix && revision == pending.revision => None,
            Some((id, time, first))
                if !id.is_nil()
                    && saved.window.message_count() == live.prefix.message_count() + 1
                    && first == prompt_stamp(pending.session, text, id, time) =>
            {
                Some(id)
            }
            _ => return,
        };
        pending.phase = Interruption::Ready(message);
        pending.saved = saved.window;
        pending.revision = revision;
        self.interrupted_prompt = Some(pending);
        self.state.push_notice(
            NoticeKind::Info,
            if message.is_some() {
                "Ctrl+X S to review the interrupted prompt. Fork or move it to your draft."
            } else {
                "Ctrl+X S to recover the unsent prompt."
            },
        );
    }

    pub(super) fn review_interruption(&mut self, session: Uuid) {
        if session != self.session_id || self.active_job.is_some() {
            return;
        }
        let Some(pending) = self.interrupted_prompt.take() else {
            return;
        };
        let Interruption::Ready(message) = pending.phase else {
            return;
        };
        if self.restore_interruption(&pending, message).is_none() {
            self.state.push_notice(
                NoticeKind::Warning,
                "The interrupted prompt is no longer available. Nothing changed.",
            );
        } else if let (Some(message), Overlay::Fork(menu)) = (message, &mut self.state.overlay) {
            if self.turn_redo.is_none() {
                let ticket = Uuid::new_v4();
                let mut pending = pending;
                pending.phase = Interruption::Reviewing { ticket, message };
                self.interrupted_prompt = Some(pending);
                menu.interruption = Some(ticket);
            }
        }
    }

    // This is intentionally a physical key path, never an Effect. A fork
    // ticket, a clicked row or a queued action cannot request deletion.
    pub(super) async fn confirm_interruption_undo(&mut self) {
        let Overlay::Fork(menu) = &self.state.overlay else {
            return;
        };
        let Some(page) = menu.undo.as_ref() else {
            return;
        };
        if !menu.visible
            || !page.complete()
            || page.top != menu.offset
            || menu.armed.is_some()
            || menu.interruption.is_none()
        {
            return;
        }
        let menu = menu.clone();
        self.state.close_overlay();
        self.state.suppress_repeat = true;
        self.state.history_barrier = true;
        let pending = self.interrupted_prompt.take();
        let result = match pending {
            Some(pending) => self.undo_interruption(&menu, &pending).await,
            None => Err(STALE),
        };
        if let Err(warning) = result {
            self.state.push_notice(NoticeKind::Warning, warning);
        }
    }

    fn interruption_owner(
        &self,
        menu: &fork_picker::Picker,
        pending: &InterruptedPrompt,
        message: Uuid,
    ) -> Result<SessionRecord, &'static str> {
        let text = self.interrupted_text(pending).ok_or(STALE)?;
        if self.turn_redo.is_some()
            || self.state.has_files()
            || !self.state.composer.is_empty()
            || !self.primary_route_current()
            || !self.directory_owner()
            || !self.directory_policy_current()
            || self.runtime.repository.saved_search_revision().ok() != Some(pending.revision)
        {
            return Err(STALE);
        }
        let source = self.fork_source(menu.session)?;
        if self.git_owner().as_ref() != Some(&source) {
            return Err(STALE);
        }
        let (preview, _) = self.stage_fork(menu, &source)?;
        if preview.before != Some(message)
            || !preview.files.is_empty()
            || preview.text.as_ref() != text
            || menu.preview.as_ref() != Some(&preview)
        {
            return Err(STALE);
        }
        Ok(source)
    }

    async fn undo_interruption(
        &mut self,
        menu: &fork_picker::Picker,
        pending: &InterruptedPrompt,
    ) -> Result<(), &'static str> {
        let Interruption::Reviewing { ticket, message } = pending.phase else {
            return Err(STALE);
        };
        if menu.interruption != Some(ticket)
            || menu.session != pending.session
            || menu.command.as_deref() != Some("")
            || menu.rows.len() != 1
        {
            return Err(STALE);
        }
        let source = self.interruption_owner(menu, pending, message)?;
        let text = &menu.preview.as_ref().ok_or(STALE)?.text;
        let repo = self.runtime.repository.clone();
        let owner = source.clone();
        let window = pending.saved.clone();
        let prompt = text.clone();
        let (review, replay) = tokio::task::spawn_blocking(move || {
            repo.review_prompt_rewind(&owner, message, &prompt, &window)
        })
        .await
        .map_err(|_| STALE)?
        .map_err(|_| STALE)?;
        let mut prefix = RewindWindow::default();
        prefix.include(&replay);
        // Do not even resolve a path for this operation. The review must
        // also exclude snapshots with no visible paths and orphan records.
        if prefix != self.state.rewind_window || !review.removes_only_message(message) {
            return Err(STALE);
        }
        let preview = self
            .runtime
            .snapshot_manager
            .preview_rewind(&self.runtime.repository, review)
            .await
            .map_err(|_| STALE)?;
        if preview.files().len() != 0 || self.interruption_owner(menu, pending, message)? != source
        {
            return Err(STALE);
        }
        Box::pin(self.commit_turn_undo(
            Arc::new(preview),
            &replay,
            Some(text),
            pending.saved.clone(),
        ))
        .await
    }

    fn restore_interruption(
        &mut self,
        pending: &InterruptedPrompt,
        message: Option<Uuid>,
    ) -> Option<()> {
        let text = self.interrupted_text(pending)?;
        let source = Source {
            index: pending.index,
            message,
            text: zeroize::Zeroizing::new(text.to_owned()),
        };
        let current =
            || self.runtime.repository.saved_search_revision().ok() == Some(pending.revision);
        if !current() || !source.reusable_prompt() {
            return None;
        }
        if let Some(id) = message {
            let latest = self
                .runtime
                .repository
                .load_replay_messages(pending.session, 1)
                .ok()?;
            if latest.last()?.id != id {
                return None;
            }
            let mut menu = self.timeline_fork_picker(&source).ok()?;
            if !current() {
                return None;
            }
            // Require the same empty editor again on Ctrl+Y. The picker
            // reviews exactly one original ID and atomically rechecks it.
            menu.command = Some(String::new());
            self.state.overlay = Overlay::Fork(menu);
        } else {
            self.fork_source(pending.session).ok()?;
            let protected = self.fork_protected().ok()?;
            if protected.contains_diff_value(text)
                || protected.output_redactor().redact(text) != text
                || !current()
            {
                return None;
            }
            // Only this never-saved optimistic row can move back into
            // the draft. Keep every other transcript index stable.
            *self.state.transcript.get_mut(pending.index)? = TranscriptEntry::Notice {
                kind: NoticeKind::Info,
                text: "Unsent prompt returned to the draft.".into(),
            };
            self.state.selection.clear();
            self.state.follow_latest();
            self.unsent_rewind_prompt(&source.text);
        }
        Some(())
    }
}

impl SavedRows {
    fn observe(&mut self, message: &Message) {
        if self.first.is_none() {
            let mut row = RewindWindow::default();
            if let Some(proof) = &self.retained {
                if !proof.saved(message) {
                    self.retained = None;
                }
            } else {
                // Only editable direct prompts need a separate single-row
                // fingerprint for interruption or failure recovery.
                row.include(std::slice::from_ref(message));
            }
            self.first = Some((message.id, message.created_at, row));
        }
        if message.role == Role::Assistant {
            self.steps = self.steps.saturating_add(1);
            self.last = Some(message.id);
            self.reply_time = matches!(message.parts.as_slice(), [
                MessagePart::Text{text}, MessagePart::StepMeta{..}
            ] if crate::tui::tabs::reply_targets(text, false).is_some())
            .then_some(message.created_at);
        }
        self.window.include(std::slice::from_ref(message));
    }
}

impl Host {
    pub(super) fn record_live_prompt(
        &mut self,
        job: u64,
        prompt: &str,
        files: &[UserAttachment],
        editable: bool,
    ) -> Option<impl Fn(&Message) + Send + Sync + 'static> {
        if self.state.session_id != Some(self.session_id) || self.state.worker_parent.is_some() {
            return None;
        }
        let (index, retained) = if editable {
            let index = self.state.transcript.len().checked_sub(1)?;
            if !files.is_empty()
                || self.state.partial_prompts.contains(&index)
                || self.state.prompt_rows.contains_key(&index)
                || !matches!(self.state.transcript.get(index),Some(TranscriptEntry::User{text}) if text==prompt)
                || !fork_picker::editable_text(prompt)
                || prompt.trim().is_empty()
            {
                return None;
            }
            (index, None)
        } else {
            let retained = RetainedPrompt::submitted(prompt, files)?;
            let index = self.state.transcript.len().checked_sub(retained.count())?;
            if !retained.visible(&self.state, index) {
                return None;
            }
            (index, Some(retained))
        };
        let prefix = self.state.rewind_window.clone();
        let progress = Arc::new(Mutex::new(SavedRows {
            retained,
            window: prefix.clone(),
            first: None,
            steps: 0,
            last: None,
            reply_time: None,
        }));
        self.live_prompt = Some(LivePrompt {
            editable,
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

    /// A provider can reject a request after saving its prompt, before
    /// producing any assistant row. Keep that exact prompt in the retained
    /// prefix only. It must never become a live undo or fork target.
    pub(super) fn retain_failed_prompt(&mut self, job: u64) {
        let Some(receipt) = self.live_prompt.take() else {
            return;
        };
        if !receipt.editable
            || receipt.job != job
            || receipt.epoch != self.state.transcript_epoch
            || receipt.session != self.session_id
            || self.lagged_turn == Some((receipt.session, job, receipt.epoch))
            || self.runner.is_cancelled()
            || !self.state.turn_finished_seen
            || self.state.last_stop != Some(TurnStopReason::Error)
            || self.state.rewind_window != receipt.prefix
            || self.state.partial_prompts.contains(&receipt.index)
            || self.state.prompt_rows.contains_key(&receipt.index)
            || !self.can_repair_replay()
        {
            return;
        }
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
        if saved.steps != 0
            || saved.window.message_count() != receipt.prefix.message_count().saturating_add(1)
            || first != prompt_stamp(receipt.session, text, id, time)
        {
            return;
        }
        // Interrupted output, even a billing-only assistant row, may have
        // been persisted separately from the observation above.
        let Ok(rows) = self
            .runtime
            .repository
            .load_replay_messages(receipt.session, 1)
        else {
            return;
        };
        let [row] = rows.as_slice() else { return };
        if row.id == id && row.created_at == time {
            self.state.retain_rewind_row(row, Some(receipt.index));
        }
    }

    pub(super) fn settle_live_prompt(&mut self, job: u64, outcome: Option<&TurnOutcome>) {
        self.state.completed_reply = None;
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
        if id.is_nil() || saved.last != Some(last) || saved.steps != outcome.steps {
            return;
        }
        if !receipt.editable {
            if saved
                .retained
                .is_some_and(|proof| proof.visible(&self.state, receipt.index))
            {
                self.state
                    .retain_live_turn(receipt.index, id, None, saved.window);
            }
            return;
        }
        let Some(TranscriptEntry::User { text }) = self.state.transcript.get(receipt.index) else {
            return;
        };
        if self.state.partial_prompts.contains(&receipt.index)
            || self.state.prompt_rows.contains_key(&receipt.index)
        {
            return;
        }
        let shown = prompt_stamp(receipt.session, text, id, time);
        if first != shown {
            return;
        }
        self.state
            .retain_live_turn(receipt.index, id, Some(time), saved.window);
        if self.state.prompt_rows.get(&receipt.index) == Some(&id) {
            if let (Some(created), Some(answer)) = (saved.reply_time, outcome.final_text.as_deref())
            {
                let mut replies = self.state.transcript[receipt.index + 1..]
                    .iter()
                    .filter_map(|entry| match entry {
                        TranscriptEntry::Assistant { message_id, text } if *message_id == last => {
                            Some(text.as_str())
                        }
                        _ => None,
                    });
                if replies.next() == Some(answer) && replies.next().is_none() {
                    self.state.completed_reply = Some((last, created));
                }
            }
        }
    }
}

#[cfg(test)]
mod retained_tests {
    use super::*;
    use opencode_core::agent::DocumentAttachment;

    #[test]
    fn identical_attachment_labels_do_not_substitute_for_saved_bytes_or_part_order() {
        let file = |bytes: &str| {
            UserAttachment::Document(DocumentAttachment {
                media_type: "application/pdf".to_owned(),
                data: bytes.to_owned(),
                name: Some("brief.pdf".to_owned()),
            })
        };
        let expected = RetainedPrompt::submitted("request", &[file("YXh4"), file("Ynl5")]).unwrap();
        let part = |bytes: &str| MessagePart::Document {
            media_type: "application/pdf".to_owned(),
            data: bytes.to_owned(),
            name: Some("brief.pdf".to_owned()),
        };
        let original = Message::new(
            Uuid::new_v4(),
            Role::User,
            vec![MessagePart::text("request"), part("YXh4"), part("Ynl5")],
            1,
        );
        assert!(expected.saved(&original));
        for change in [
            "body", "mime", "name", "order", "role", "text", "extra", "missing",
        ] {
            let mut row = original.clone();
            let MessagePart::Document {
                data,
                media_type,
                name,
            } = &mut row.parts[1]
            else {
                unreachable!()
            };
            match change {
                "body" => *data = "Ynl5".to_owned(),
                "mime" => *media_type = "different".to_owned(),
                "name" => *name = None,
                "order" => row.parts.swap(1, 2),
                "role" => row.role = Role::Assistant,
                "text" => row.parts[0] = MessagePart::text("new request"),
                "extra" => row.parts.push(part("YXh4")),
                "missing" => {
                    row.parts.pop();
                }
                _ => unreachable!(),
            }
            assert!(!expected.saved(&row), "{change}");
        }
    }
}
