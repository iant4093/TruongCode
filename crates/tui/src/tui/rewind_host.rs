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
use std::sync::{Arc, Mutex, Weak};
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
        self.state.saved_goal = super::goal_host::saved(&self.runtime, session);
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
    unanswered: bool,
}

// A queue drain, paid request or media turn can remain in the retained
// transcript without becoming reusable plain input. Match each actual
// payload as well as each drawn row. No bytes, filenames or text survive
// in these receipts, and no file is read again.
#[derive(PartialEq, Eq)]
struct RetainedPrompt {
    text: Option<blake3::Hash>,
    files: Vec<RetainedFile>,
}

#[derive(PartialEq, Eq)]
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
        Self::from_files(prompt, files.iter())
    }

    fn from_files<'a>(
        prompt: &str,
        files: impl ExactSizeIterator<Item = &'a UserAttachment>,
    ) -> Option<Self> {
        let text = (!prompt.is_empty()).then(|| blake3::hash(prompt.as_bytes()));
        if text.is_none() && files.len() == 0 {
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
    // None is an attachment-only send with a complete chip receipt.
    // A rendered file caption never substitutes for typed user text.
    stamp: Option<RewindWindow>,
    saved: RewindWindow,
    revision: (i64, u64),
    phase: Interruption,
    // Only our own still-current hint may change after a remap.
    notice: Option<(usize, blake3::Hash)>,
    // A durable partial is never an undo ticket. Pin the original route
    // and clean editor without retaining the private reasoning itself.
    assistant: Option<Uuid>,
    media: Option<RetainedPrompt>,
    prefix: RewindWindow,
    checkout: Weak<()>,
    editor: Weak<()>,
    queue: Uuid,
    file_batch: Uuid,
    mode: opencode_core::AgentMode,
    model: String,
    // Plain prompts may belong to a custom primary. A later agent with
    // the same model cannot claim that turn.
    agent: Option<String>,
}

#[derive(Clone, Copy)]
enum Interruption {
    Sent,
    Requested,
    Ready(Option<Uuid>),
    Reviewing { ticket: Option<Uuid>, message: Uuid },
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

impl InterruptedPrompt {
    fn fork_only(&self) -> bool {
        self.assistant.is_some() || self.media.is_some()
    }

    // This compares the exact loaded prefix, even in a bounded Mini
    // replay. Never re-read the disk file or retain a second payload.
    fn matches_window(&self, messages: &[Message], id: Uuid) -> bool {
        if !self.fork_only() {
            return messages.last().is_some_and(|row| row.id == id);
        }
        let Some(start) = messages.len().checked_sub(self.saved.message_count()) else {
            return false;
        };
        let Some((prefix, suffix)) =
            messages[start..].split_at_checked(self.prefix.message_count())
        else {
            return false;
        };
        let valid = match suffix {
            [prompt, reply] => {
                self.assistant == Some(reply.id) && reply.role == Role::Assistant && prompt.id == id
            }
            [prompt] => {
                prompt.id == id && self.media.as_ref().is_some_and(|proof| proof.saved(prompt))
            }
            _ => false,
        };
        if !valid {
            return false;
        }
        let mut retained = RewindWindow::default();
        retained.include(prefix);
        if retained != self.prefix {
            return false;
        }
        retained.include(suffix);
        retained == self.saved
    }
}

impl Host {
    pub(super) fn track_interruption(&mut self, before: Option<(i64, u64)>, files_only: bool) {
        let (Some(live), Some(revision)) = (&self.live_prompt, before) else {
            return;
        };
        let Some(TranscriptEntry::User { text }) = self.state.transcript.get(live.index) else {
            return;
        };
        if self.active_job != Some(live.job)
            || self.state.prompt_folded(live.index)
            || self.active_agent != self.state.active_agent
        {
            return;
        }
        let stamp = if files_only {
            if live.editable || !self.state.media_history.is_caption(live.index, text) {
                return;
            }
            None
        } else {
            if (!live.editable
                && (!self.state.partial_prompts.contains(&live.index)
                    || text.trim().is_empty()
                    || !fork_picker::plain_media_text(text)))
                || !reusable_prompt_text(text)
            {
                return;
            }
            Some(prompt_stamp(live.session, text, Uuid::nil(), 0))
        };
        self.interrupted_prompt = Some(Box::new(InterruptedPrompt {
            session: live.session,
            job: live.job,
            epoch: live.epoch,
            index: live.index,
            stamp,
            saved: RewindWindow::default(),
            revision,
            phase: Interruption::Sent,
            notice: None,
            assistant: None,
            media: None,
            prefix: live.prefix.clone(),
            checkout: Arc::downgrade(&self.checkout_owner),
            editor: self.state.composer.projection_revision(),
            queue: self.state.followups.revision(),
            file_batch: self.state.pending_files.batch_id(),
            mode: self.state.mode,
            model: self.state.model_id.clone(),
            agent: self.active_agent.clone(),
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

    pub(super) fn cancel_with_interruption_review(&mut self) {
        let receipt = self.interrupted_prompt.take().filter(|pending| {
            self.interruption_clear()
                && self.state.overlay.is_none()
                && self
                    .turn_runner
                    .as_ref()
                    .is_some_and(|runner| !runner.is_cancelled())
                && matches!(pending.phase, Interruption::Sent)
                && self.active_job == Some(pending.job)
                && pending.queue == self.state.followups.revision()
                && pending
                    .checkout
                    .ptr_eq(&Arc::downgrade(&self.checkout_owner))
        });
        // Cancellation itself rotates the checkout and pauses the queue.
        // Pin that exact transition in this keypress, before any new input.
        self.cancel_turn();
        if let Some(mut pending) = receipt {
            pending.phase = Interruption::Requested;
            pending.checkout = Arc::downgrade(&self.checkout_owner);
            pending.queue = self.state.followups.revision();
            self.interrupted_prompt = Some(pending);
        }
    }

    // Both recovery shortcuts enter the same review. Check the original
    // route at settlement, when opening it, and again before any commit.
    fn interrupted_route(&self, pending: &InterruptedPrompt) -> bool {
        pending.prefix == self.state.rewind_window
            && self.active_agent == pending.agent
            && (!pending.fork_only() || pending.agent.is_none())
            && pending.mode == self.state.mode
            && pending.model == self.state.model_id
            && pending.queue == self.state.followups.revision()
            && pending
                .checkout
                .ptr_eq(&Arc::downgrade(&self.checkout_owner))
            && pending
                .editor
                .ptr_eq(&self.state.composer.projection_revision())
            && self.state.composer.is_empty()
            && !self.state.has_files()
            && pending.file_batch == self.state.pending_files.batch_id()
            && crate::runtime::aside::settings_current(&self.runtime.loaded)
            && self.primary_route_with_token(matches!(pending.phase, Interruption::Requested))
            && self.directory_owner()
            && self.directory_policy_current()
            && self
                .runtime
                .snapshot_manager
                .history_matches(&self.runtime.repository)
    }

    fn interrupted_text(&self, pending: &InterruptedPrompt) -> Option<&str> {
        if self.job_seq != pending.job
            || self.session_id != pending.session
            || self.state.transcript_epoch != pending.epoch
            || !(self.state.overlay.is_none()
                || matches!(
                    (&self.state.overlay, pending.phase),
                    (Overlay::Fork(_), Interruption::Reviewing { .. })
                ))
            || !self.interruption_idle()
            || !self.interrupted_route(pending)
            || self.state.prompt_folded(pending.index)
            || self.state.partial_prompts.contains(&pending.index)
                != pending
                    .media
                    .as_ref()
                    .is_some_and(|proof| proof.text.is_some())
            || self.state.prompt_rows.contains_key(&pending.index)
        {
            return None;
        }
        let tail = self.state.transcript.get(pending.index..)?;
        let (text, rest) = match (&pending.stamp, tail) {
            (Some(stamp), [TranscriptEntry::User { text }, rest @ ..])
                if &prompt_stamp(pending.session, text, Uuid::nil(), 0) == stamp =>
            {
                (text.as_str(), rest)
            }
            (None, _)
                if pending
                    .media
                    .as_ref()
                    .is_some_and(|proof| proof.text.is_none()) =>
            {
                ("", tail)
            }
            _ => return None,
        };
        let rest = if let Some(proof) = &pending.media {
            if !proof.visible(&self.state, pending.index)
                || !fork_picker::plain_media_text(text)
                || (1..proof.count()).any(|offset| self.state.prompt_folded(pending.index + offset))
            {
                return None;
            }
            rest.get(proof.files.len()..)?
        } else {
            rest
        };
        if !rest.iter().all(|entry| {
            matches!(
                entry,
                TranscriptEntry::Notice { .. } | TranscriptEntry::TurnSummary(_)
            ) || pending.media.is_none() && matches!(entry, TranscriptEntry::Reasoning { .. })
        }) || !fork_picker::editable_text(text)
        {
            return None;
        }
        Some(text)
    }

    pub(super) fn settle_interruption(&mut self, job: u64, outcome: Option<&TurnOutcome>) {
        let Some(mut pending) = self.interrupted_prompt.take() else {
            return;
        };
        let Some(outcome) = outcome else { return };
        if !matches!(pending.phase, Interruption::Requested)
            || outcome.session_id != pending.session
            || outcome.reason != TurnStopReason::Cancelled
            || outcome
                .final_text
                .as_deref()
                .is_some_and(|text| !text.is_empty())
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
        // Only a direct regular-price submission can enter this path.
        // An interrupted media send requires its one exact durable user
        // row. Never reconstruct absent bytes or cross an assistant row.
        if !live.editable {
            let Some(proof) = saved.retained else { return };
            if proof.text.is_some() != pending.stamp.is_some()
                || proof.files.is_empty()
                || saved.first.is_none()
                || outcome.steps > 1
                || outcome.final_message_id.is_some()
                || outcome.final_text.is_some()
            {
                return;
            }
            pending.media = Some(proof);
        }
        if let Some(id) = outcome.final_message_id {
            if id.is_nil()
                || outcome.steps != 1
                || outcome.final_text.is_some()
                || saved.last != Some(id)
                || saved.steps != 1
                || !saved.unanswered
            {
                return;
            }
            pending.assistant = Some(id);
        } else if saved.last.is_some() || saved.steps != 0 {
            return;
        }
        let Some(text) = self.interrupted_text(&pending) else {
            return;
        };
        let Ok(revision) = self.runtime.repository.saved_search_revision() else {
            return;
        };
        let message = match saved.first {
            None if pending.assistant.is_none()
                && saved.window == live.prefix
                && revision == pending.revision =>
            {
                None
            }
            Some((id, time, first))
                if !id.is_nil()
                    && pending.assistant != Some(id)
                    && saved.window.message_count()
                        == live.prefix.message_count()
                            + 1
                            + usize::from(pending.assistant.is_some())
                    && (pending.media.is_some()
                        || first == prompt_stamp(pending.session, text, id, time)) =>
            {
                Some(id)
            }
            _ => return,
        };
        pending.phase = Interruption::Ready(message);
        pending.saved = saved.window;
        pending.revision = revision;
        let (text, _) = self.interruption_hint(&pending);
        pending.notice = Some((self.state.transcript.len(), blake3::hash(text.as_bytes())));
        self.interrupted_prompt = Some(pending);
        self.state.push_notice(NoticeKind::Info, text);
    }

    fn interruption_hint(&self, pending: &InterruptedPrompt) -> (String, Option<String>) {
        let saved = matches!(pending.phase, Interruption::Ready(Some(_)));
        let (leader, undo) = self
            .state
            .interruption_keys(saved && pending.agent.is_none());
        let mapped = undo.is_some();
        let keys = match (leader, undo) {
            (Some(leader), Some(key)) => format!("{leader} or {key}"),
            (Some(key), None) | (None, Some(key)) => key,
            (None, None) if saved => {
                return ("Use /fork to review the interrupted prompt.".into(), None)
            }
            (None, None) => {
                // Do not claim a saved /fork row or a configured undo key
                // for input that never reached storage.
                if let Some(key) = self.state.previous_prompt_key().filter(|_| {
                    self.state.composer.history().last().is_some_and(|text| {
                        pending.stamp.as_ref()
                            == Some(&prompt_stamp(pending.session, text, Uuid::nil(), 0))
                    })
                }) {
                    return (
                        format!("Press {key} to recall the unsent prompt from history."),
                        None,
                    );
                }
                return ("Check prompt history for the unsent prompt.".into(), None);
            }
        };
        if !saved {
            return (format!("{keys} to recover the unsent prompt."), None);
        }
        let cue = format!("{keys} to review");
        let rest = if pending.fork_only() {
            "a fork before the interrupted prompt."
        } else {
            "the interrupted prompt. Fork or move it to your draft."
        };
        (format!("{cue} {rest}"), mapped.then_some(cue))
    }

    pub(super) fn has_saved_interruption(&self) -> bool {
        self.interrupted_prompt.as_deref().is_some_and(|pending| {
            pending.session == self.session_id
                && matches!(pending.phase, Interruption::Ready(Some(_)))
        })
    }

    fn latest_interruption_notice(&self) -> Option<(&InterruptedPrompt, usize, &str)> {
        let pending = self.interrupted_prompt.as_deref()?;
        if !matches!(pending.phase, Interruption::Ready(_))
            || self.session_id != pending.session
            || self.state.session_id != Some(pending.session)
            || self.state.transcript_epoch != pending.epoch
            || self.job_seq != pending.job
            || !pending
                .checkout
                .ptr_eq(&Arc::downgrade(&self.checkout_owner))
        {
            return None;
        }
        let (index, stamp) = pending.notice?;
        // Only Mini's ephemeral counters may follow the notice.
        let [TranscriptEntry::Notice {
            kind: NoticeKind::Info,
            text,
        }, tail @ ..] = self.state.transcript.get(index..)?
        else {
            return None;
        };
        if !(tail.is_empty()
            || self.state.mini_replay.is_some()
                && matches!(tail, [TranscriptEntry::TurnSummary(_)]))
            || blake3::hash(text.as_bytes()) != stamp
        {
            return None;
        }
        Some((pending, index, text))
    }

    pub(super) fn refresh_interruption_notice(&mut self) {
        if !self.state.chat_frame_ready() || !self.state.turn_shortcut_ready() {
            return;
        }
        let Some((pending, index, prior)) = self.latest_interruption_notice() else {
            return;
        };
        let (new, _) = self.interruption_hint(pending);
        if new == prior {
            return;
        }
        if let (Some(pending), Some(TranscriptEntry::Notice { text, .. })) = (
            self.interrupted_prompt.as_deref_mut(),
            self.state.transcript.get_mut(index),
        ) {
            pending.notice = Some((index, blake3::hash(new.as_bytes())));
            *text = new;
        }
    }

    pub(super) fn interruption_cue(&self) -> Option<String> {
        let (pending, _, shown) = self.latest_interruption_notice()?;
        let (current, cue) = self.interruption_hint(pending);
        if shown == current {
            cue
        } else {
            None
        }
    }

    // The opt-in session.undo shortcut may open a review, never restore
    // an unsaved draft or dismiss a queued prompt. A stale key aimed at
    // this receipt cannot select an older turn instead.
    pub(super) fn review_interrupted_undo(&mut self, session: Uuid, painted: bool) {
        if self.session_id != session
            || !self.state.turn_shortcut_ready()
            || self.state.queued().is_some()
        {
            return;
        }
        if !self.has_saved_interruption() {
            self.state.open_navigation(true, "");
            return;
        }
        if painted && self.state.chat_frame_ready() && self.active_agent.is_none() {
            self.review_interruption(session);
        }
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
            let ticket = (!pending.fork_only() && self.turn_redo.is_none()).then(Uuid::new_v4);
            let mut pending = pending;
            pending.phase = Interruption::Reviewing { ticket, message };
            self.interrupted_prompt = Some(pending);
            menu.interruption = ticket;
        }
    }

    // Only the empty-command fork can have come from recovery. In addition
    // to the picker's atomic history check, the live turn must still match.
    pub(super) fn interruption_fork_current(
        &self,
        menu: &fork_picker::Picker,
        files: &crate::cli::attachments::PendingFiles,
    ) -> bool {
        let Some(pending) = self.interrupted_prompt.as_deref() else {
            return false;
        };
        let Interruption::Reviewing { message, .. } = pending.phase else {
            return false;
        };
        menu.session == pending.session
            && menu.rows.len() == 1
            && self.interrupted_text(pending).is_some_and(|text| {
                menu.preview.as_ref().is_some_and(|preview| {
                    preview.before == Some(message)
                        && preview.text.as_ref() == text
                        && match &pending.media {
                            None => preview.files.is_empty() && files.iter().len() == 0,
                            Some(proof) => {
                                menu.owner_current(&self.state)
                                    && menu.recovery_ready()
                                    && RetainedPrompt::from_files(text, files.iter()).as_ref()
                                        == Some(proof)
                            }
                        }
                })
            })
            && self.runtime.repository.saved_search_revision().ok() == Some(pending.revision)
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
        let Interruption::Reviewing {
            ticket: Some(ticket),
            message,
        } = pending.phase
        else {
            return Err(STALE);
        };
        if pending.fork_only()
            || menu.interruption != Some(ticket)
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
            let files = pending.media.as_ref().map_or(0, |proof| proof.files.len());
            let mut menu = self
                .checked_prompt_fork(&source, files, |messages| {
                    pending.matches_window(messages, id)
                })
                .ok()?;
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

// Only native private thinking and a single optional, final charge qualify.
// Text (even empty), provider continuations, tools and media are ineligible.
fn unanswered_parts(parts: &[MessagePart], model: &str) -> bool {
    let Some((last, rest)) = parts.split_last() else {
        return false;
    };
    let reasoning = if let MessagePart::StepMeta {
        model_id, cost_usd, ..
    } = last
    {
        if model_id != model || !cost_usd.is_finite() || *cost_usd < 0.0 {
            return false;
        }
        rest
    } else {
        parts
    };
    reasoning
        .iter()
        .all(|part| matches!(part,MessagePart::Reasoning{text,..} if !text.trim().is_empty()))
}

impl SavedRows {
    fn observe(&mut self, message: &Message, model: &str) {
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
            self.unanswered = self.steps == 1 && unanswered_parts(&message.parts, model);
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
            unanswered: false,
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
        let model = self.runner.config().model.id.clone();
        Some(move |message: &Message| {
            if let Ok(mut rows) = progress.lock() {
                rows.observe(message, &model);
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
        // A concurrent writer could already have appended another row.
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
    fn interrupted_suffix_must_be_reasoning_or_one_final_matching_charge() {
        let thought = || MessagePart::reasoning("private", Some("signature".to_owned()));
        let charged = |model: &str, cost| MessagePart::step_meta(model, 2, 1, 0, 0, cost);
        let charge = || charged("model", 0.002);
        assert!(unanswered_parts(&[thought(), thought(), charge()], "model"));
        assert!(unanswered_parts(&[charge()], "model"));
        assert!(unanswered_parts(&[thought()], "model"));
        for parts in [
            vec![],
            vec![charge(), charge()],
            vec![charge(), thought()],
            vec![charged("other", 0.0)],
            vec![charged("model", -0.01)],
            vec![charged("model", f64::NAN)],
            vec![MessagePart::reasoning("", Some("opaque".into()))],
            vec![thought(), MessagePart::text(""), charge()],
            vec![thought(), MessagePart::text("reply")],
            vec![
                thought(),
                MessagePart::tool_call("id", "read", serde_json::json!({})),
            ],
            vec![MessagePart::image("image/png", "eA==", None)],
            vec![
                MessagePart::document("application/pdf", "eA==", None),
                charge(),
            ],
        ] {
            assert!(!unanswered_parts(&parts, "model"));
        }
    }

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
