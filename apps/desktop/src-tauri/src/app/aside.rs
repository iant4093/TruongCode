//! Text-only side questions, private unless explicitly saved. The frontend may request a review,
//! never supply a provider, a prompt body, or a list of context messages.
use std::sync::{atomic::Ordering, Arc, Weak};

use opencode_core::{
    agent::{AuxiliaryKind, AuxiliaryMeter},
    ModelCatalog, ModelSpec, Role,
};
use opencode_integrations::{
    config::{catalog_for, load_config, load_custom_agents, model_pricing_known, AuthRevision},
    env_secrets::EnvSecretStore,
};
use opencode_storage::repository::ChatWindowMessage;
use opencode_tui::runtime::aside::{
    explore::{collect_reviewed, Exploration, Reply},
    lookup::LookupReview,
    Guard, PrivateText, SideHistory,
};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use uuid::Uuid;

mod explore;
pub(crate) use explore::LookupReply;
use explore::{Dispatch, LookupInfo, Proposed};
mod saved;
use opencode_tui::runtime::aside::SideThreadKey;
pub(crate) use saved::{Key, Opened, Summary};

use super::{
    chat_window::external_text, session_control::Route, AgentMode, AgentRunner, AppRuntime,
    EffortTarget, Inner, PermissionRule, RunningTurn, Runtime, SessionRecord,
};
use crate::worktrees::WorkspaceDirectory;

const STALE: &str = "The chat or its settings changed. Review your question again.";
const PRIVATE: &str =
    "This text could not be shared safely. Check for protected values or control characters.";
const DENIED: &str = "Side questions are blocked by the current permissions.";
const BUSY: &str = "Finish the pending decision or side question first.";
const CANCELLED: &str = "Side question cancelled.";
type Check<T> = Result<T, &'static str>;

#[derive(Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    pub chat: EffortTarget,
    pub created_at: i64,
    pub base_model: String,
    pub provider: String,
    pub mode: AgentMode,
}

#[derive(Serialize)]
pub(crate) struct Preview {
    pub review_id: Uuid,
    pub session_id: Uuid,
    pub provider: String,
    pub model: String,
    pub body: String,
    pub excerpts: usize,
    pub exchanges: usize,
    pub output_limit: u32,
    #[serde(flatten)]
    rates: ReviewedRates,
    #[serde(skip_serializing_if = "Option::is_none")]
    lookups: Option<LookupInfo>,
}

/// Bind the displayed rates and their provenance to the one-use review.
/// A zero can mean an unpriced gateway or a plan, even for a familiar ID.
#[derive(Clone, Copy, PartialEq, Serialize)]
pub(super) struct ReviewedRates {
    input_cost_per_mtok: f64,
    output_cost_per_mtok: f64,
    pricing_unknown: bool,
}

impl ReviewedRates {
    pub(super) fn new(catalog: &ModelCatalog, model: &ModelSpec) -> Self {
        Self {
            input_cost_per_mtok: model.input_cost_per_mtok,
            output_cost_per_mtok: model.output_cost_per_mtok,
            pricing_unknown: !model_pricing_known(catalog, model),
        }
    }
}

/// A follow-up identifies a completed response. The WebView cannot add
/// earlier user messages, assistant answers, or a pre-approved body.
#[derive(Clone, Copy, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ThreadRequest {
    New {},
    Follow { request_id: Uuid, review_id: Uuid },
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    message_id: Uuid,
    role: Role,
    #[serde(deserialize_with = "selected_text")]
    text: PrivateText,
}

fn selected_text<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<PrivateText, D::Error> {
    let value = PrivateText::new(String::deserialize(deserializer)?);
    if value.trim().is_empty() || value.len() > 2048 {
        return Err(serde::de::Error::custom(
            "Select up to 2 KiB of text from one message.",
        ));
    }
    Ok(value)
}

enum RequestKind {
    Standard,
    Lookups,
    Selected(Selection),
}

#[derive(Clone)]
struct Question {
    exploration: Option<Exploration>,
    selection: Option<Selection>,
    text: PrivateText,
    include_context: bool,
    previous: Option<(Arc<Source>, Option<Uuid>)>,
    saved: Option<SideThreadKey>,
}

// Keep only explicitly continued questions and successful answers. Never
// retain an earlier request body, its main excerpts or its permission.
struct Source {
    history: SideHistory,
    revision: Uuid,
    directory: WorkspaceDirectory,
    route: Route,
    auth: Option<AuthRevision>,
    rules: Vec<PermissionRule>,
    rates: ReviewedRates,
}

pub(super) struct Conversation {
    slot: Slot,
    source: Arc<Source>,
    until: tokio::time::Instant,
    saved: Option<SideThreadKey>,
    dirty: bool,
}

impl Conversation {
    pub(super) fn owns(&self, state: &Inner) -> bool {
        tokio::time::Instant::now() < self.until && self.slot.owns(state)
    }

    pub(super) fn finish(&mut self, turn: &RunningTurn) {
        self.slot.finish(turn);
    }

    fn accepts(&self, state: &Inner, owner: &Owner) -> bool {
        let Some(ThreadRequest::Follow {
            request_id,
            review_id,
        }) = owner.thread
        else {
            return false;
        };
        let parent = &self.slot.owner;
        parent.request == request_id
            && parent.nonce == review_id
            && request_id != owner.request
            && parent.window == owner.window
            && parent.target == owner.target
            && self.owns(state)
    }
}

impl Inner {
    pub(super) fn forget_aside(&mut self) {
        let Some(memory) = self.aside_history.take() else {
            return;
        };
        if self.aside.as_ref().is_some_and(|slot| {
            matches!(
                slot.owner.thread,
                Some(ThreadRequest::Follow { review_id, .. }) if review_id == memory.slot.owner.nonce
            )
        }) {
            // Closing a conversation also cancels its in-flight follow-up,
            // but never the primary chat or a newer, unrelated request.
            self.aside = None;
        }
    }
}

/// Keep credentials and native routes out of IPC. A display replacement
/// invalidates a ticket even when the same chat is reopened immediately.
#[derive(Clone)]
struct Owner {
    window: u64,
    request: Uuid,
    nonce: Uuid,
    thread: Option<ThreadRequest>,
    target: Target,
    session: Uuid,
    runtime: Weak<Runtime>,
    runner: Weak<AgentRunner>,
    turn: Option<Uuid>,
}

enum Phase {
    Preparing,
    Reviewed(Box<Review>),
    Proposed(Box<Proposed>),
    Sending(oneshot::Sender<()>),
    Answered,
}

pub(super) struct Slot {
    owner: Arc<Owner>,
    phase: Phase,
    settled: Option<Uuid>,
}

impl Slot {
    pub(super) fn owns(&self, state: &Inner) -> bool {
        let owner = &self.owner;
        let target = &owner.target;
        let Some(display) = state.runtime.as_ref() else {
            return false;
        };
        let Some(runner) = state.runner.as_ref() else {
            return false;
        };
        if state.retired
            || state.transitioning
            || state.display_switching
            || state.user_shell.is_some()
            || state.pending_new_session
            || state.pending_turns.contains(&owner.session)
            || state
                .running
                .values()
                .any(|job| job.command_parent == Some(owner.session))
            || !owner.runtime.ptr_eq(&Arc::downgrade(display))
            || !owner.runner.ptr_eq(&Arc::downgrade(runner))
            || state.mode != target.mode
            || target.chat.check(state, display).is_err()
            || !state
                .session
                .as_ref()
                .is_some_and(|row| target.matches(row))
            || !target.runner_matches(display, runner)
        {
            return false;
        }
        match state.running.get(&owner.session) {
            Some(job) => {
                Some(job.id) == owner.turn
                    && job.command_parent.is_none()
                    && self.settled.is_none()
                    && target.runner_matches(&job.runtime, &job.runner)
                    && job.runner.config().model == runner.config().model
                    && job.runtime.workspace_root == display.workspace_root
            }
            None => owner.turn.is_none() || self.settled.is_some(),
        }
    }

    fn has_dispatched(&self) -> bool {
        match &self.phase {
            Phase::Sending(_) | Phase::Proposed(_) | Phase::Answered => true,
            // A confirmed lookup always belongs to a question that has
            // already reached its provider. Keep the original excerpts
            // sealed while the user reads the result before sending again.
            Phase::Reviewed(review) => review
                .question
                .exploration
                .as_ref()
                .is_some_and(|active| !active.is_empty()),
            Phase::Preparing => false,
        }
    }

    /// An already sent request may outlast the primary turn. Seal its final
    /// revision before any new send or display transition can acquire the lock.
    pub(super) fn finish(&mut self, turn: &RunningTurn) {
        if self.owner.turn == Some(turn.id) && self.has_dispatched() && !turn.runner.is_cancelled()
        {
            let db = &turn.runtime.repository;
            self.settled = db
                .get_session(turn.session_id)
                .ok()
                .flatten()
                .filter(|row| self.owner.target.matches(row))
                .and_then(|row| db.review_prompt(&row).ok().flatten());
        }
    }
}

impl Target {
    pub(super) fn matches(&self, row: &SessionRecord) -> bool {
        self.chat.session_id == Some(row.id)
            && row.parent_id.is_none()
            && self.created_at == row.created_at
            && self.chat.workspace == row.workspace_path
            && self.mode == row.mode
            && self.base_model == row.model_id
    }

    pub(super) fn runner_matches(&self, runtime: &Runtime, runner: &AgentRunner) -> bool {
        let config = runner.config();
        self.chat.session_id == Some(config.session_id)
            && config.workspace_root == runtime.workspace_root
            && self.chat.workspace == runtime.workspace_key
            && self.chat.model == config.model.id
            && self.provider == config.model.provider
            && !runner.is_cancelled()
            && runner.mode() == self.mode
            && config.model.retired_replacement.is_none()
            && runtime.exact_primary_model(&self.chat.agent) == Some(&config.model)
    }

    fn permission(&self, runtime: &Runtime) -> Check<Vec<PermissionRule>> {
        self.permission_for(runtime, AuxiliaryKind::Aside)
    }

    pub(super) fn permission_for(
        &self,
        runtime: &Runtime,
        kind: AuxiliaryKind,
    ) -> Check<Vec<PermissionRule>> {
        let model = runtime
            .exact_primary_model(&self.chat.agent)
            .ok_or(DENIED)?;
        if model.id != self.chat.model
            || model.provider != self.provider
            || !runtime.allows_interactive_auxiliary(&self.chat.agent, model, kind)
        {
            return Err(DENIED);
        }
        Ok(runtime.permission_engine.rules())
    }
}

#[derive(PartialEq)]
struct Stamp {
    directory: WorkspaceDirectory,
    rates: ReviewedRates,
    route: Route,
    auth: Option<AuthRevision>,
    rules: Vec<PermissionRule>,
    revision: Uuid,
    horizon: Option<Uuid>,
    body: PrivateText,
    excerpts: usize,
    exchanges: usize,
    output_limit: u32,
}

struct Review {
    question: Arc<Question>,
    stamp: Stamp,
}

struct Read {
    owner: Arc<Owner>,
    runtime: Arc<Runtime>,
    runner: Arc<AgentRunner>,
    active: Option<Arc<Runtime>>,
}

// Generated placeholders and forwarded background results are never part
// of a question. Guard checks the selected lines before JSON quoting.
fn visible(message: &ChatWindowMessage) -> Option<(&'static str, &str)> {
    let text = message.text.trim();
    if message.clipped
        || !external_text(text)
        || opencode_core::agent::contains_background_result(text)
        || matches!(text, "[image]" | "[PDF]")
        || text.starts_with("[image: ")
        || text.starts_with("[PDF: ")
    {
        return None;
    }
    let role = match message.role {
        Role::User => "user",
        Role::Assistant => "assistant",
        _ => return None,
    };
    Some((role, &message.text))
}

// The same local identity and privacy checks gate paid requests and
// explicit, no-provider access to previously saved text.
struct Checked {
    guard: Guard,
    directory: WorkspaceDirectory,
    rules: Vec<PermissionRule>,
    auth: Option<AuthRevision>,
    rates: ReviewedRates,
    route: Route,
    row: SessionRecord,
    revision: Uuid,
    messages: Vec<ChatWindowMessage>,
}

impl Read {
    fn snapshot(&self, include_context: bool) -> Check<Checked> {
        self.snapshot_for(include_context, None)
    }

    fn snapshot_for(&self, include_context: bool, selection: Option<&Selection>) -> Check<Checked> {
        let owner = &self.owner;
        let target = &owner.target;
        let runtime = &self.runtime;
        let db = &runtime.repository;
        let loaded = &runtime.loaded;
        let paths = &loaded.paths;
        if load_config(paths).map_err(|_| STALE)? != loaded.config
            || catalog_for(paths).map_err(|_| STALE)? != loaded.catalog
            || load_custom_agents(paths).map_err(|_| STALE)?.agents != loaded.custom_agents
        {
            return Err(STALE);
        }
        let directory = WorkspaceDirectory::open(&runtime.workspace_root).map_err(|_| STALE)?;
        let rules = target.permission(runtime)?;
        if let Some(active) = &self.active {
            if active.loaded.config != loaded.config
                || active.loaded.catalog != loaded.catalog
                || active.loaded.custom_agents != loaded.custom_agents
            {
                return Err(STALE);
            }
            target.permission(active)?;
        }
        let auth = loaded
            .auth_store()
            .load()
            .map_err(|_| PRIVATE)?
            .providers
            .get(&target.provider)
            .map(|entry| entry.revision());
        let guard = Guard::new(runtime, &EnvSecretStore::from_paths(paths))?;
        let address = format!("aside:{}/{}", target.provider, target.chat.model);
        if !guard.safe(&address) || address.len() > 256 || address.chars().any(char::is_control) {
            return Err(PRIVATE);
        }

        let (row, revision, messages) = if include_context || selection.is_some() {
            let history = match selection {
                Some(selected) => db.review_side_selection(
                    owner.session,
                    &target.chat.workspace,
                    target.created_at,
                    selected.message_id,
                    owner.turn.is_some(),
                ),
                None => db.review_side_question(
                    owner.session,
                    &target.chat.workspace,
                    target.created_at,
                ),
            }
            .map_err(|_| STALE)?
            .ok_or(STALE)?;
            (
                history.session,
                history.revision.ok_or(STALE)?,
                history.messages,
            )
        } else {
            let row = db
                .get_session(owner.session)
                .map_err(|_| STALE)?
                .ok_or(STALE)?;
            let revision = db.review_prompt(&row).map_err(|_| STALE)?.ok_or(STALE)?;
            (row, revision, Vec::new())
        };
        let route = Route::stored(runtime, &row).map_err(|_| STALE)?;
        if !target.matches(&row)
            || !route.matches_runner(&row, &target.chat.agent, target.mode, &self.runner)
        {
            return Err(STALE);
        }
        let rates = ReviewedRates::new(&loaded.catalog, &self.runner.config().model);
        Ok(Checked {
            guard,
            directory,
            rules,
            auth,
            rates,
            route,
            row,
            revision,
            messages,
        })
    }

    fn capture(&self, question: &Question, prior: Option<Option<Uuid>>) -> Check<(Stamp, Guard)> {
        if !external_text(&question.text) {
            return Err(PRIVATE);
        }
        let owner = &self.owner;
        let runtime = &self.runtime;
        let db = &runtime.repository;
        let Checked {
            guard,
            directory,
            rules,
            auth,
            rates,
            route,
            row,
            revision,
            messages,
        } = self.snapshot_for(question.include_context, question.selection.as_ref())?;
        if let Some(key) = question.saved {
            // No stale follow-up after another client removed or saved
            // over the restored version, even between review and approval.
            guard.load_thread(db, &row, key)?;
        }
        // An active assistant message can still be changing. Freeze the
        // prompt and earlier saved replies, never live deltas or future text.
        let end = match prior {
            Some(horizon) => match horizon {
                Some(id) => messages.iter().position(|m| m.id == id).ok_or(STALE)? + 1,
                None => 0,
            },
            // Selection projection already applied the running-turn
            // boundary to the whole history, including offscreen rows.
            None if question.selection.is_some() => messages.len(),
            None if owner.turn.is_some() => messages
                .iter()
                .rposition(|m| m.role == Role::User)
                .map_or(0, |i| i + 1),
            None => messages.len(),
        };
        let horizon = messages[..end].last().map(|m| m.id);
        let empty = SideHistory::default();
        let history = if let Some((source, expected)) = &question.previous {
            if source.directory != directory
                || !source.directory.is_current()
                || source.route != route
                || source.auth != auth
                || source.rules != rules
                || source.rates != rates
                || expected.is_some_and(|id| id != revision)
            {
                return Err(STALE);
            }
            &source.history
        } else {
            &empty
        };
        let reviewed = if let Some(selected) = &question.selection {
            const MISSING: &str =
                "Select text from a single saved message after the last compaction.";
            let [message] = &messages[..end] else {
                return Err(MISSING);
            };
            if message.id != selected.message_id
                || message.role != selected.role
                || question.previous.is_some()
                || question.exploration.is_some()
                || question.include_context
            {
                return Err(STALE);
            }
            let (role, source) = visible(message).ok_or(MISSING)?;
            guard.review_selection(
                &self.runner.config().model,
                &question.text,
                role,
                source,
                &selected.text,
            )?
        } else {
            guard.review_with_lookups(
                &self.runner,
                &question.text,
                history,
                messages[..end].iter().rev().take(128).filter_map(visible),
                question.exploration.as_ref(),
            )?
        };
        if !runtime.can_forward_verbatim(&reviewed.body)
            || !db
                .chat_window_review_matches(owner.session, revision)
                .unwrap_or(false)
        {
            return Err(STALE);
        }
        Ok((
            Stamp {
                directory,
                rates,
                route,
                auth,
                rules,
                revision,
                horizon,
                body: reviewed.body,
                excerpts: reviewed.excerpts,
                exchanges: reviewed.exchanges,
                output_limit: reviewed.output_limit,
            },
            guard,
        ))
    }
}

impl AppRuntime {
    /// A reload or destroyed webview can skip React's cleanup entirely.
    /// Invalidate reviews synchronously. Delayed cleanup cannot revoke a
    /// fresh review that belongs to the next document.
    pub(crate) fn disconnect_aside(&self) {
        self.disconnect_reviews(false);
    }

    pub(crate) fn disconnect_reviews(&self, closing: bool) {
        let previous = self.review_window.fetch_add(1, Ordering::AcqRel);
        let clear = move |state: &mut Inner| {
            state.outlines.disconnect(previous);
            state.copies.disconnect(previous);
            if state
                .queued_files
                .as_ref()
                .is_some_and(|slot| slot.document() == previous)
            {
                state.queued_files = None;
            }
            if state
                .fork_review
                .as_ref()
                .is_some_and(|slot| slot.document() == previous)
            {
                state.fork_review = None;
            }
            if state
                .rewind
                .as_ref()
                .is_some_and(|slot| slot.document() == previous)
            {
                state.rewind = None;
            }
            if state
                .turn_redo
                .as_ref()
                .is_some_and(|slot| slot.document() == previous)
            {
                state.turn_redo = None;
            }
            if state
                .pending_import
                .as_ref()
                .is_some_and(|review| review.document() == previous)
            {
                state.pending_import = None;
            }
            if state
                .mcp_preview
                .as_ref()
                .is_some_and(|lease| lease.document() == previous)
            {
                state.mcp_preview = None;
            }
            for turn in state.running.values() {
                if turn
                    .goal
                    .as_ref()
                    .is_some_and(|marker| marker.disconnect(previous, closing))
                {
                    turn.runner.cancel();
                }
            }
            if state
                .goal_review
                .as_ref()
                .is_some_and(|ticket| ticket.document() == previous)
            {
                state.goal_review = None;
            }
            if state
                .aside_history
                .as_ref()
                .is_some_and(|memory| memory.slot.owner.window == previous)
            {
                state.forget_aside();
            }
            if state
                .aside
                .as_ref()
                .is_some_and(|slot| slot.owner.window == previous)
            {
                state.aside = None;
            }
        };
        if let Ok(mut state) = self.inner.try_lock() {
            clear(&mut state);
        } else {
            let inner = self.inner.clone();
            tauri::async_runtime::spawn(async move {
                let mut state = inner.lock().await;
                clear(&mut state);
            });
        }
    }

    fn check_aside<'a>(&self, state: &'a Inner, owner: &Arc<Owner>) -> Check<&'a Slot> {
        let slot = state
            .aside
            .as_ref()
            .filter(|slot| Arc::ptr_eq(&slot.owner, owner))
            .ok_or(STALE)?;
        if owner.window != self.review_window.load(Ordering::Acquire)
            || !slot.owns(state)
            || matches!(owner.thread, Some(ThreadRequest::Follow { .. }))
                && !state
                    .aside_history
                    .as_ref()
                    .is_some_and(|memory| memory.accepts(state, owner))
            || state.check_worktree_removal().is_err()
        {
            return Err(STALE);
        }
        if !self
            .pending_permissions
            .lock()
            .is_ok_and(|pending| pending.is_empty())
            || !self.questions.pending().is_empty()
            || !self.secrets.pending().is_empty()
        {
            return Err(BUSY);
        }
        Ok(slot)
    }

    async fn inspect_aside(
        &self,
        owner: &Arc<Owner>,
        question: &Arc<Question>,
        prior: Option<&Stamp>,
    ) -> Check<(Stamp, Guard, Arc<AgentRunner>)> {
        let read = {
            let state = self.inner.lock().await;
            self.check_aside(&state, owner)?;
            Read {
                owner: owner.clone(),
                runtime: state.runtime.clone().ok_or(STALE)?,
                runner: state.runner.clone().ok_or(STALE)?,
                active: state
                    .running
                    .get(&owner.session)
                    .map(|job| job.runtime.clone()),
            }
        };
        let question = question.clone();
        let horizon = prior.map(|stamp| stamp.horizon);
        let (mut stamp, guard, runner) = tokio::task::spawn_blocking(move || {
            let (stamp, guard) = read.capture(&question, horizon)?;
            Ok::<_, &'static str>((stamp, guard, read.runner))
        })
        .await
        .map_err(|_| STALE)??;
        let state = self.inner.lock().await;
        let slot = self.check_aside(&state, owner)?;
        let runtime = state.runtime.as_ref().ok_or(STALE)?;
        if !stamp.directory.is_current()
            || !runtime
                .repository
                .chat_window_review_matches(owner.session, stamp.revision)
                .unwrap_or(false)
            || owner.target.permission(runtime)? != stamp.rules
        {
            return Err(STALE);
        }
        if let Some(turn) = state.running.get(&owner.session) {
            owner.target.permission(&turn.runtime)?;
        }
        // Only after dispatch may this same primary turn append messages.
        // Recheck the original excerpts, owner, policy and sealed revision.
        if let Some(sent) = prior {
            if owner.turn.is_some() {
                if slot
                    .settled
                    .is_some_and(|revision| revision != stamp.revision)
                {
                    return Err(STALE);
                }
                stamp.revision = sent.revision;
            }
        }
        Ok((stamp, guard, runner))
    }

    pub(crate) async fn prepare_aside(
        &self,
        request_id: Uuid,
        target: Target,
        question: String,
        include_context: bool,
    ) -> Result<Preview, String> {
        self.prepare_thread_question(request_id, target, question, include_context, None)
            .await
    }

    pub(crate) async fn prepare_thread_question(
        &self,
        request_id: Uuid,
        target: Target,
        question: String,
        include_context: bool,
        thread: Option<ThreadRequest>,
    ) -> Result<Preview, String> {
        self.prepare_side_request(
            request_id,
            target,
            question,
            include_context,
            thread,
            RequestKind::Standard,
        )
        .await
    }

    pub(crate) async fn prepare_aside_lookup(
        &self,
        request_id: Uuid,
        target: Target,
        question: String,
        include_context: bool,
        thread: ThreadRequest,
    ) -> Result<Preview, String> {
        self.prepare_side_request(
            request_id,
            target,
            question,
            include_context,
            Some(thread),
            RequestKind::Lookups,
        )
        .await
    }

    pub(crate) async fn prepare_aside_selection(
        &self,
        request_id: Uuid,
        target: Target,
        question: String,
        selection: Selection,
    ) -> Result<Preview, String> {
        self.prepare_side_request(
            request_id,
            target,
            question,
            false,
            Some(ThreadRequest::New {}),
            RequestKind::Selected(selection),
        )
        .await
    }

    async fn prepare_side_request(
        &self,
        request_id: Uuid,
        target: Target,
        question: String,
        include_context: bool,
        thread: Option<ThreadRequest>,
        kind: RequestKind,
    ) -> Result<Preview, String> {
        let text = PrivateText::new(question);
        if text.len() > 2048 || text.trim().is_empty() {
            return Err("Enter a side question up to 2 KiB.".to_owned());
        }
        let window = self.review_window.load(Ordering::Acquire);
        let (owner, question) = {
            let mut state = self.inner.lock().await;
            if state.goal_review.is_some() {
                return Err(BUSY.into());
            }
            if self.review_window.load(Ordering::Acquire) != window {
                return Err(STALE.into());
            }
            if state.aside.as_ref().is_some_and(|slot| {
                slot.owner.window == window
                    && slot.owns(&state)
                    && matches!(&slot.phase,Phase::Sending(cancel) if !cancel.is_closed())
            }) {
                return Err(BUSY.into());
            }
            let owner = Arc::new(Owner {
                window,
                request: request_id,
                nonce: Uuid::new_v4(),
                thread,
                session: target.chat.session_id.ok_or(STALE)?,
                target,
                runtime: Arc::downgrade(state.runtime.as_ref().ok_or(STALE)?),
                runner: Arc::downgrade(state.runner.as_ref().ok_or(STALE)?),
                turn: state.displayed_turn_id(),
            });
            let slot = Slot {
                owner: owner.clone(),
                phase: Phase::Preparing,
                settled: None,
            };
            if !slot.owns(&state) {
                return Err(STALE.into());
            }
            let (exploration, selection) = match kind {
                RequestKind::Standard => (None, None),
                RequestKind::Lookups => (
                    Some(Exploration::new(state.runner.as_deref().ok_or(STALE)?)?),
                    None,
                ),
                RequestKind::Selected(value) => (None, Some(value)),
            };
            let (previous, saved) = if matches!(thread, Some(ThreadRequest::Follow { .. })) {
                let memory = state
                    .aside_history
                    .as_ref()
                    .filter(|memory| memory.accepts(&state, &owner))
                    .ok_or(STALE)?;
                // A still-running parent may advance. Once settled, only
                // the exact final revision can authorize a fresh review.
                let expected = owner
                    .turn
                    .is_none()
                    .then(|| memory.slot.settled.unwrap_or(memory.source.revision));
                (Some((memory.source.clone(), expected)), memory.saved)
            } else {
                state.forget_aside();
                (None, None)
            };
            state.aside = Some(slot);
            (
                owner,
                Arc::new(Question {
                    exploration,
                    selection,
                    text,
                    include_context,
                    previous,
                    saved,
                }),
            )
        };
        let result = self.inspect_aside(&owner, &question, None).await;
        let mut state = self.inner.lock().await;
        self.check_aside(&state, &owner)?;
        let (stamp, _, runner) = match result {
            Ok(value) => value,
            Err(reason) => {
                state.aside = None;
                return Err(reason.into());
            }
        };
        let preview = Self::preview(&owner, &runner, &stamp, &question);
        state.aside.as_mut().ok_or(STALE)?.phase =
            Phase::Reviewed(Box::new(Review { question, stamp }));
        Ok(preview)
    }

    fn preview(owner: &Owner, runner: &AgentRunner, stamp: &Stamp, question: &Question) -> Preview {
        let model = &runner.config().model;
        Preview {
            lookups: question.exploration.as_ref().map(LookupInfo::from),
            review_id: owner.nonce,
            session_id: owner.session,
            provider: model.provider.clone(),
            model: model.id.clone(),
            body: stamp.body.to_string(),
            excerpts: stamp.excerpts,
            exchanges: stamp.exchanges,
            output_limit: stamp.output_limit,
            rates: stamp.rates,
        }
    }

    async fn dispatch_aside(&self, owner: &Arc<Owner>, approved: &Review) -> Check<Dispatch> {
        let exploration = approved.question.exploration.as_ref();
        // After a read the user approved the original main excerpts plus
        // one quote, not any additional messages from an ongoing turn.
        let prior = exploration
            .is_some_and(|e| !e.is_empty())
            .then_some(&approved.stamp);
        let (fresh, guard, runner) = self.inspect_aside(owner, &approved.question, prior).await?;
        if approved.stamp != fresh || !approved.stamp.directory.is_current() {
            return Err(STALE);
        }
        let config = runner.config();
        let provider = config.provider.as_ref();
        let model = &config.model;
        let answer = {
            let _work = self.activity.independent();
            let mut meter = AuxiliaryMeter::new(
                owner.session,
                AuxiliaryKind::Aside,
                model,
                provider,
                config.store.as_ref(),
                &config.events,
            );
            collect_reviewed(
                provider,
                owner.session,
                model,
                &fresh.body,
                &mut meter,
                exploration,
            )
            .await?
        };
        let (after, current, _) = self
            .inspect_aside(owner, &approved.question, Some(&fresh))
            .await?;
        if after != fresh {
            return Err(STALE);
        }
        match answer {
            Reply::Answer(answer) => {
                if !guard.safe(&answer) || !current.safe(&answer) {
                    return Err(PRIVATE);
                }
                Ok(Dispatch::Answer(answer))
            }
            Reply::Lookup(proposal) => {
                let plan = explore::prepare_plan(owner.clone(), runner, proposal).await?;
                if !guard.safe(plan.description())
                    || !current.safe(plan.description())
                    || plan.description().len() > 16384
                {
                    return Err(PRIVATE);
                }
                Ok(Dispatch::Lookup(plan))
            }
        }
    }

    pub(crate) async fn ask_aside(
        &self,
        request_id: Uuid,
        review_id: Uuid,
    ) -> Result<String, String> {
        match self.ask_side_step(request_id, review_id, false).await? {
            LookupReply::Answer { answer } => Ok(answer),
            LookupReply::Lookup { .. } => Err(STALE.into()),
        }
    }

    pub(crate) async fn ask_aside_lookup(
        &self,
        request_id: Uuid,
        review_id: Uuid,
    ) -> Result<LookupReply, String> {
        self.ask_side_step(request_id, review_id, true).await
    }

    async fn ask_side_step(
        &self,
        request_id: Uuid,
        review_id: Uuid,
        lookups: bool,
    ) -> Result<LookupReply, String> {
        let (cancel, stopped) = oneshot::channel();
        let (owner, review) = {
            let mut state = self.inner.lock().await;
            let slot = state
                .aside
                .as_mut()
                .filter(|slot| {
                    slot.owner.request == request_id
                        && slot.owner.nonce == review_id
                        && matches!(&slot.phase, Phase::Reviewed(review) if review.question.exploration.is_some()==lookups)
                })
                .ok_or(STALE)?;
            // Consume before any await, including validation failures. Retries
            // must see and approve a new body and cost review.
            let Phase::Reviewed(review) =
                std::mem::replace(&mut slot.phase, Phase::Sending(cancel))
            else {
                return Err(STALE.into());
            };
            (slot.owner.clone(), review)
        };
        let result = tokio::select! {
            biased;
            _ = stopped => Err(CANCELLED),
            value = Box::pin(self.dispatch_aside(&owner,&review)) => value,
        };
        let mut state = self.inner.lock().await;
        if !state
            .aside
            .as_ref()
            .is_some_and(|slot| Arc::ptr_eq(&slot.owner, &owner))
        {
            return Err(CANCELLED.into());
        }
        let checked = self.check_aside(&state, &owner).map(|_| ());
        let mut slot = state.aside.take().ok_or(CANCELLED)?;
        checked?;
        let answer = match result.map_err(str::to_owned)? {
            Dispatch::Answer(answer) => answer,
            Dispatch::Lookup(plan) => {
                let approval_id = Uuid::new_v4();
                let description = plan.description().to_owned();
                slot.phase = Phase::Proposed(Box::new(Proposed {
                    review,
                    plan,
                    approval_id,
                }));
                state.aside = Some(slot);
                return Ok(LookupReply::Lookup {
                    approval_id,
                    description,
                });
            }
        };
        if owner.thread.is_some() {
            let mut history = review
                .question
                .previous
                .as_ref()
                .map(|(source, _)| source.history.clone())
                .unwrap_or_default();
            history.remember(&review.question.text, &answer)?;
            let Stamp {
                directory,
                route,
                auth,
                rules,
                rates,
                revision,
                ..
            } = review.stamp;
            let source = Arc::new(Source {
                history,
                directory,
                route,
                auth,
                rules,
                rates,
                revision,
            });
            self.remember_aside(&mut state, slot, source, review.question.saved, true);
        }
        Ok(LookupReply::Answer {
            answer: answer.to_string(),
        })
    }

    fn remember_aside(
        &self,
        state: &mut Inner,
        mut slot: Slot,
        source: Arc<Source>,
        saved: Option<SideThreadKey>,
        dirty: bool,
    ) {
        slot.phase = Phase::Answered;
        let nonce = slot.owner.nonce;
        let until = tokio::time::Instant::now() + std::time::Duration::from_secs(15 * 60);
        state.aside_history = Some(Conversation {
            slot,
            source,
            until,
            saved,
            dirty,
        });
        // An idle or lost frontend must not retain private answers
        // indefinitely. Do not keep the application or chat alive.
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            tokio::time::sleep_until(until).await;
            if let Some(inner) = weak.upgrade() {
                let mut state = inner.lock().await;
                if state
                    .aside_history
                    .as_ref()
                    .is_some_and(|memory| memory.slot.owner.nonce == nonce)
                {
                    state.forget_aside();
                }
            }
        });
    }

    pub(crate) async fn cancel_aside(&self, request_id: Uuid) -> bool {
        let mut state = self.inner.lock().await;
        if state
            .aside_history
            .as_ref()
            .is_some_and(|memory| memory.slot.owner.request == request_id)
        {
            state.forget_aside();
            return true;
        }
        if state
            .aside
            .as_ref()
            .is_some_and(|slot| slot.owner.request == request_id)
        {
            // Dropping the sender interrupts only this transport. The main
            // runner and its permissions remain independent.
            state.aside = None;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod pricing_tests {
    use super::*;
    use opencode_integrations::config::load_model_catalog;
    use serde_json::json;

    #[test]
    fn reviewed_zero_prices_bind_the_exact_route_without_exposing_its_endpoint() {
        let mut catalog = load_model_catalog(None).unwrap();
        let model = catalog.model("openrouter/free").unwrap().clone();
        let verified = ReviewedRates::new(&catalog, &model);
        let wire =
            json!({"input_cost_per_mtok":0.0, "output_cost_per_mtok":0.0, "pricing_unknown":false});
        assert_eq!(json!(verified), wire);
        let provider = catalog
            .providers
            .iter_mut()
            .find(|p| p.id == "openrouter")
            .unwrap();
        provider.base_url = "https://private.test/v1".into();
        let unverified = ReviewedRates::new(&catalog, &model);
        assert!(unverified != verified);
        assert_eq!(
            json!(unverified),
            json!({
                "input_cost_per_mtok":0.0, "output_cost_per_mtok":0.0, "pricing_unknown":true,
            })
        );
    }
}
