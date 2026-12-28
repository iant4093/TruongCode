//! Stop and retry is a separate grant for one new, regular-price turn.
//! Never derive it from a cancellation, a queue entry, or matching text.
use super::{
    workspace_host::directory_id, AgentError, AgentEvent, Guard, Host, MessagePart, NoticeKind,
    ReviewDraft, SessionRecord, TurnSource, TurnStopReason,
};
use crate::runtime::{aside::settings_current, cd};
use crate::tui::{
    aside::Route, followups::RestartReceipt, queue::plain_steer, workspace::DirectoryId,
};
use opencode_core::{
    agent::SteerReceipt, permission::engine::PermissionMode, ModelSpec, PermissionRule,
    ReasoningEffort,
};
use opencode_storage::repository::ApprovalReview;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use uuid::Uuid;
use zeroize::Zeroizing;

const KEPT: &str =
    "Steer kept. Check this chat, then use Ctrl+S in an empty prompt to review before sending.";

/// No Debug, prompt copy or serializable authorization in the painted menu.
/// The cheap connection revision covers edits before the confirming key.
/// After that key we pin just this conversation through the durable append.
#[derive(PartialEq)]
pub(in crate::tui) struct Offer {
    revision: (i64, u64),
    binding: Binding,
}

#[derive(PartialEq)]
struct Binding {
    job: u64,
    epoch: u64,
    owner: SessionRecord,
    receipt: Uuid,
    draft: RestartReceipt,
    editor: ReviewDraft,
    route: Route,
    requester: Requester,
    model: ModelSpec,
    effort: Option<ReasoningEffort>,
    selection: Option<Option<ReasoningEffort>>,
    credentials: Guard,
    rules: Vec<PermissionRule>,
    approvals: ApprovalReview,
    generation: u64,
    root: DirectoryId,
    directory: PathBuf,
    cwd: DirectoryId,
}

// An equivalent new policy can belong to a different host or tab.
struct Requester(Arc<dyn opencode_core::PermissionRequester>);

impl PartialEq for Requester {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

pub(super) struct Intent {
    offer: Arc<Offer>,
    stamp: Uuid,
    queue: Uuid,
    foreground: Weak<()>,
}

impl Host {
    pub(super) fn restart_offer(&self, job: u64, guard: Guard, settled: bool) -> Option<Offer> {
        let id = self.session_id;
        let state = &self.state;
        let runtime = &self.runtime;
        let repo = &runtime.repository;
        let (receipt, draft, text) = state.followups.restart_candidate(id, job, settled)?;
        if self.quitting
            || self.job_seq != job
            || self.active_agent.is_some()
            || self.options.auto_approve
            || state.auto_approve
            || !state.prompt_available()
            || state.restore_blocked().is_some()
            || state.direct_prompt_warning(text).is_some()
            || !plain_steer(text, &guard)
            || text.contains(['@', '$', '\t'])
            || !self.live_tabs.is_empty()
            || !state.tabs.running.is_empty()
            || !self.turn_children.is_empty()
            || !self.questions.pending().is_empty()
            || !self.secrets.pending().is_empty()
            || self.lagged_turn == Some((id, job, state.transcript_epoch))
            || runtime.permission_tracker.is_denied()
            || runtime.permission_engine.mode() != PermissionMode::Interactive
        {
            return None;
        }
        if !settled && self.active_parent(id)?.pending_steers() != 1 {
            return None;
        }
        let revision = repo.saved_search_revision().ok()?;
        let owner = self.prompt_owner(id)?;
        let config = self.runner.config();
        if !self.tab_owner_matches(&owner)
            || config.reasoning_effort != runtime.chat_effort(Some(&owner), "build", &config.model)
            || repo.steer_delivered(&owner, receipt, text).ok()? != Some(false)
        {
            return None;
        }
        let root = &runtime.workspace_root;
        let cwd = cd::current(repo, id, root, &config.working_dir).ok()?;
        let binding = Binding {
            job,
            epoch: state.transcript_epoch,
            receipt,
            draft,
            editor: ReviewDraft(state.composer.projection_revision()),
            route: Route(config.provider.clone()),
            requester: Requester(config.permission_requester.clone()),
            model: config.model.clone(),
            effort: config.reasoning_effort,
            selection: repo
                .session_effort(&owner, "build", &config.model.id)
                .ok()?,
            credentials: guard,
            rules: runtime.permission_engine.rules(),
            approvals: repo.review_approvals(&owner.workspace_path).ok()?,
            generation: runtime.mcp.tool_generation(),
            root: directory_id(root).ok()?,
            cwd: directory_id(&cwd).ok()?,
            directory: cwd,
            owner,
        };
        (revision == repo.saved_search_revision().ok()?).then_some(Offer { revision, binding })
    }

    pub(super) fn stop_for_steer(&mut self, receipt: Uuid, offer: Arc<Offer>) {
        self.state.close_overlay();
        self.state.suppress_repeat = true;
        let owner = &offer.binding.owner;
        let stamp = (receipt == offer.binding.receipt)
            .then(|| self.runtime.repository.review_prompt(owner).ok().flatten())
            .flatten();
        let Some(stamp) = stamp.filter(|_| {
            self.active_parent(owner.id).is_some_and(|runner| {
                !runner.is_cancelled()
                    && runner.withdraw_pending_steer(SteerReceipt {
                        session_id: owner.id,
                        message_id: receipt,
                    })
            })
        }) else {
            self.state.push_notice(
                NoticeKind::Warning,
                "Could not withdraw. Check delivery before sending again.",
            );
            return;
        };
        // The runner can no longer consume this receipt. Keep the draft
        // tracked so ordinary cancellation settlement can prove it missing.
        self.state.cancelling = true;
        self.cancel_turn();
        self.steer_restart = Some(Intent {
            offer,
            stamp,
            queue: self.state.followups.revision(),
            foreground: Arc::downgrade(&self.checkout_owner),
        });
    }

    pub(super) fn finish_steer_restart(&mut self, job: u64, cancelled: bool) {
        let Some(intent) = self.steer_restart.take() else {
            return;
        };
        if !cancelled || !self.restart_current(job, &intent) {
            let status = if self.state.followups.has_direct(self.session_id) {
                KEPT
            } else {
                "No new turn. Check delivery before sending again."
            };
            self.state.push_notice(NoticeKind::Warning, status);
            return;
        }
        let Some((_, _, text)) = self
            .state
            .followups
            .restart_candidate(self.session_id, job, true)
        else {
            return;
        };
        self.send_withdrawn(intent, text.to_owned());
    }

    fn restart_current(&self, job: u64, intent: &Intent) -> bool {
        let state = &self.state;
        self.active_job.is_none()
            && state.tab_idle()
            && !state.quit_armed
            && state.overlay.is_none()
            && state.last_stop == Some(TurnStopReason::Cancelled)
            && state.followups.revision() == intent.queue
            && intent.foreground.strong_count() != 0
            && self.primary_route_current()
            && self.runtime.handoff_settings_current()
            && self
                .runtime
                .repository
                .chat_window_review_matches(self.session_id, intent.stamp)
                .unwrap_or(false)
            && Guard::new(&self.runtime, &self.secret_store)
                .ok()
                .and_then(|guard| self.restart_offer(job, guard, true))
                .is_some_and(|fresh| fresh.binding == intent.offer.binding)
    }

    fn send_withdrawn(&mut self, intent: Intent, text: String) {
        let runtime = &self.runtime;
        let repo = runtime.repository.clone();
        let root = runtime.workspace_root.clone();
        let working_dir = self.runner.config().working_dir.clone();
        let loaded = runtime.loaded.clone();
        let store = self.secret_store.clone();
        let engine = runtime.permission_engine.clone();
        let tracker = runtime.permission_tracker.clone();
        let mcp = runtime.mcp.clone();
        let events = runtime.events.clone();
        let history = runtime.snapshot_history.clone();
        let manager = runtime.snapshot_manager.clone();
        let cancel = self.runner.config().cancel.clone();
        let expected = Zeroizing::new(text.clone());
        let draft = intent.offer.binding.draft.clone();
        let source = TurnSource::Reviewed(Box::new(move |prompt| {
            let failed = || AgentError::Storage(KEPT.into());
            let binding = &intent.offer.binding;
            let owner = &binding.owner;
            let id = owner.id;
            let [MessagePart::Text { text }] = prompt.parts.as_slice() else {
                return Err(failed());
            };
            // The history loader may have yielded. Do not extend a grant
            // to a different policy, account, cwd, tool set or saved chat.
            let cwd = cd::current(&repo, id, &root, &working_dir).map_err(|_| failed())?;
            if text != expected.as_str()
                || !settings_current(&loaded)
                || Guard::snapshot(&loaded, &root, &store).map_err(|_| failed())?
                    != binding.credentials
                || engine.mode() != PermissionMode::Interactive
                || tracker.is_denied()
                || engine.rules() != binding.rules
                || repo
                    .review_approvals(&owner.workspace_path)
                    .map_err(|_| failed())?
                    != binding.approvals
                || repo
                    .session_effort(owner, "build", &binding.model.id)
                    .map_err(|_| failed())?
                    != binding.selection
                || repo
                    .steer_delivered(owner, binding.receipt, text)
                    .map_err(|_| failed())?
                    != Some(false)
                || directory_id(&root).ok() != Some(binding.root)
                || cwd != binding.directory
                || directory_id(&cwd).ok() != Some(binding.cwd)
                || mcp.tool_generation() != binding.generation
                || intent.foreground.strong_count() == 0
                || cancel.is_cancelled()
                || !repo
                    .append_reviewed_prompt(owner, intent.stamp, prompt)
                    .map_err(|_| failed())?
            {
                return Err(failed());
            }
            binding.draft.acknowledge();
            history.invalidate_redo(&manager, id);
            events.publish(AgentEvent::ExternalPrompt {
                session_id: id,
                message_id: prompt.id,
                workspace_path: owner.workspace_path.clone(),
                text: text.clone(),
            });
            Ok(())
        }));
        self.start_turn(text, source);
        if let Some(job) = self.active_job {
            self.state.followups.await_restart(&draft, job);
        }
        // This one-shot request cannot migrate to a hidden live tab.
        self.state.live_tab_job = None;
    }
}
