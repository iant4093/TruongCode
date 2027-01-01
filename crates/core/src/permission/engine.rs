//! `PermissionEngine`: globset rule evaluation and a single FIFO `Ask` queue.
//!
//! [`PermissionEngine`] is the concrete [`PermissionRequester`] used by tools.
//! It evaluates [`PermissionRule`]s in order and resolves `Ask` outcomes
//! through one serialized prompt queue so UI modals never collide.
//!
//! # Rule evaluation semantics
//!
//! Rules are ordered, and callers/config loaders are expected to append project
//! rules after global rules. [`PermissionEngine::evaluate`] applies them as
//! follows:
//!
//! 1. **Global `Deny` is absolute.** If *any* matching rule has
//!    [`PermissionScope::Global`] and [`PermissionEffect::Deny`], the result is
//!    `Deny`, regardless of where that rule appears in the list and regardless
//!    of any project `Allow`/`Ask` rule. A project rule can never weaken an
//!    explicit global deny.
//! 2. **Otherwise the last matching rule wins.** Rules are evaluated in order
//!    and later entries override earlier ones. Because project rules are
//!    appended after global rules, project rules override global defaults
//!    (except for rule 1).
//! 3. **No matching rule means `Ask`.**
//! 4. Reading conversation history requires an exact allow for the requested
//!    virtual path. A generic file read grant still prompts for consent.
//! 5. Chat control, earlier compacted text and MCP skill reads require an
//!    interactive decision each time. Tool categories may use an exact global grant.
//!    For all [one-time consent](requires_one_time_consent) targets, any deny
//!    takes precedence. Neither project grants nor automatic modes suffice.
//! 6. Separately billed classifications require an exact grant for that
//!    provider and model. Any deny takes precedence. Interactive users can
//!    remember that grant for the project. Automatic approval cannot buy it.
//!
//! [`PermissionRule::pattern`] is compiled with `globset` (default options, so
//! `*` and `?` also match `/`; use `**` for recursive path patterns) and is
//! matched against the `\`-to-`/`-normalized target (shell command string,
//! normalized path, URL, ...). Invalid patterns are rejected when the engine is
//! constructed or a rule is added; evaluation never panics.
//!
//! **Shell allow rules are conservative for compound commands.** A glob
//! `Allow` rule for `shell` only authorizes the simple command its pattern
//! literally covers. If the target contains shell control operators (`;`,
//! `&`, `|`, backticks, `$(`, `<`, `>`, newlines) and the matching allow rule
//! is not an explicit catch-all (`*`/`**`) or an exact whole-command allow,
//! evaluation yields `Ask` instead of `Allow`. This prevents a rule such as
//! `shell = { "git *" = "allow" }` from approving `git status; cat ~/.ssh/id_rsa`
//! while keeping `shell = "allow"` (the catch-all) and explicit whole-command
//! approvals working. It is deliberately conservative: a quoted operator in a
//! simple command also yields `Ask` under a prefix glob. Specific denies are
//! checked on literal statements in a compound command as well as the full
//! request. Individual statements can never grant permission.
//!
//! # Request flow
//!
//! [`PermissionRequester::request`] evaluates the request's action and target:
//!
//! * `Allow` resolves `Ok(PermissionDecision::Allow)` immediately and publishes
//!   no events.
//! * `Deny` resolves `Ok(PermissionDecision::Deny)` immediately and publishes
//!   no events. Tools turn this into `ToolError::PermissionDenied`.
//! * `Ask` depends on the engine's [`PermissionMode`]:
//!   * [`PermissionMode::Interactive`]: the request enters the FIFO prompt
//!     queue. Only the request at the head of the queue is presented:
//!     [`AgentEvent::PermissionRequested`] is published, then the future waits
//!     for [`PermissionEngine::respond`]. Once answered, the engine publishes
//!     [`AgentEvent::PermissionResolved`] and only then promotes the next
//!     queued request. Auto-approve and non-interactive modes never publish
//!     prompt events because no prompt is shown.
//!   * [`PermissionMode::AutoApprove`] (`--yes`): resolves
//!     `Ok(PermissionDecision::Allow)` without waiting, except that
//!     one-time and separately billed classification prompts are denied.
//!   * [`PermissionMode::NonInteractive`]: resolves `Ok(PermissionDecision::Deny)`
//!     without waiting, so an unattended run never hangs.
//!
//! # Responder API
//!
//! Use [`PermissionEngine::respond`] with the `id` carried by the
//! `PermissionRequested` event. It returns `true` only when the id belongs to
//! the currently presented request and the decision was delivered; unknown,
//! not-yet-presented, already-resolved and already-claimed requests return
//! `false`.
//!
//! # Cancellation and drop safety
//!
//! Dropping a pending `request` future (for example when a tool call is
//! cancelled) removes it from the queue: a request that was never presented
//! produces no events, and a request that was already presented publishes
//! `PermissionResolved { decision: Deny }` so event consumers can close the
//! prompt before the next request is presented. An optional
//! [`CancellationToken`] supplied through
//! [`PermissionEngine::with_cancellation_token`] cancels queued or presented
//! requests, which resolves their futures with [`PermissionError::Cancelled`]
//! and follows the same cleanup path.
//!
//! # `AllowAlways`
//!
//! When a responder answers [`PermissionDecision::AllowAlways`], the engine
//! appends a project-scoped `Allow` rule whose pattern matches exactly the
//! approved target (glob metacharacters in the target are escaped). The
//! approval is applied in memory before `PermissionResolved` is published, so
//! later evaluations and requests for the same action/target resolve as `Allow`
//! (unless an absolute global `Deny` applies). An optional [`ApprovalHook`]
//! supplied through [`PermissionEngine::with_approval_hook`] is then invoked
//! best-effort to persist the approval; hook errors are ignored, the in-memory
//! rule remains effective, and the decision is still reported as `AllowAlways`.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use async_trait::async_trait;
use globset::{Candidate, Glob, GlobMatcher};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent::{ReadReview, TurnWait};
use crate::event::{AgentEvent, EventBus};
use crate::path_util::normalize_path;
use crate::permission::{
    PermissionAction, PermissionDecision, PermissionEffect, PermissionError, PermissionRequest,
    PermissionRequester, PermissionRule, PermissionScope,
};

pub mod agent;
mod feedback;
pub use feedback::PermissionFeedback;
type Reply = (PermissionDecision, Option<PermissionFeedback>);
mod shell;
pub use agent::{AgentPermissionPolicy, AgentPermissionRequester};

/// How the engine settles `Ask` outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PermissionMode {
    /// Present prompts on the engine's [`EventBus`] and wait for
    /// [`PermissionEngine::respond`].
    Interactive,
    /// Approve prompts without emitting events. Explicit denies and requests
    /// requiring one-time consent still fail closed.
    AutoApprove,
    /// Non-interactive runs: treat every `Ask` as `Deny` immediately, never
    /// hang, and never emit prompt events.
    NonInteractive,
}

/// Best-effort persistence hook invoked for [`PermissionDecision::AllowAlways`].
///
/// The closure receives the original [`PermissionRequest`] and the project-scoped
/// [`PermissionRule`] that was appended to the engine's rules. The rule's
/// `pattern` is the normalized target with glob metacharacters escaped, so it
/// matches exactly the approved target. It is invoked after the in-memory rule
/// is installed and after `PermissionResolved` is published, but before
/// [`PermissionEngine::respond`] returns.
///
/// Hook failures are ignored (best effort): the in-memory rule remains in force
/// and the decision is still reported as `AllowAlways`. Implementations are
/// responsible for their own logging/diagnostics and should avoid blocking the
/// caller for long. The hook runs without engine locks held, so calling
/// [`PermissionEngine::evaluate`] from it is safe.
pub type ApprovalHook =
    Arc<dyn Fn(&PermissionRequest, &PermissionRule) -> Result<(), PermissionError> + Send + Sync>;

/// Verify a cached project allow against its original storage key. A
/// missing row withdraws just that allow. An unavailable store blocks use.
pub type ApprovalCheck = Arc<
    dyn Fn(PermissionAction, &str) -> Result<Option<PermissionEffect>, PermissionError>
        + Send
        + Sync,
>;

/// A [`PermissionRule`] with its compiled `globset` matcher.
#[derive(Debug, Clone)]
struct CompiledRule {
    rule: PermissionRule,
    matcher: GlobMatcher,
}

impl CompiledRule {
    fn compile(rule: PermissionRule) -> Result<Self, PermissionError> {
        let matcher = compile_pattern(&rule.pattern)?;
        Ok(Self { rule, matcher })
    }

    fn matches_target(&self, target: &str, candidate: &Candidate<'_>) -> bool {
        if self.matcher.is_match_candidate(candidate) {
            return true;
        }
        // Only an explicitly dot-prefixed file denial sees the extra
        // spelling. Offering "./file" to every pattern would make a
        // dotfile rule such as ".*" block the entire workspace.
        self.rule.effect == PermissionEffect::Deny
            && self.rule.pattern.starts_with("./")
            && matches!(
                self.rule.action,
                PermissionAction::Read
                    | PermissionAction::Edit
                    | PermissionAction::Glob
                    | PermissionAction::Grep
            )
            && !target.is_empty()
            && !target.starts_with('/')
            && !target.contains(':')
            && target != "mcp resources"
            && self.matcher.is_match(format!("./{target}"))
    }
}

/// A prompt waiting for its turn in the FIFO queue.
struct QueuedPrompt {
    // A responder can deliver a decision and release the request ID
    // before the original future polls again. Its drop guard must only
    // withdraw this specific wait, even if another caller reuses the ID.
    owner: Arc<()>,
    request: PermissionRequest,
    for_tool: bool,
    review: Option<(ReadReview, usize)>,
    turn: Option<TurnWait>,
    sender: oneshot::Sender<Reply>,
}

/// The prompt currently presented to responders.
struct ActivePrompt {
    owner: Arc<()>,
    request: PermissionRequest,
    /// `None` once a responder has claimed the prompt by taking the sender.
    sender: Option<oneshot::Sender<Reply>>,
    for_tool: bool,
    review: Option<(ReadReview, usize)>,
    turn: Option<TurnWait>,
    /// `true` while a responder owns finalization of this prompt.
    claimed: bool,
}

#[derive(Default)]
struct QueueState {
    waiting: VecDeque<QueuedPrompt>,
    active: Option<ActivePrompt>,
}

type PromptResource = dyn Fn(Uuid) -> Box<dyn Send + Sync> + Send + Sync;

/// Shared engine state that outlives borrowed `&self` in pending-request guards.
struct EngineState {
    prompt_resource: std::sync::OnceLock<Box<PromptResource>>,
    rules: RwLock<Vec<CompiledRule>>,
    queue: Mutex<QueueState>,
    events: EventBus,
}

impl EngineState {
    fn lock_queue(&self) -> MutexGuard<'_, QueueState> {
        // A panic while the queue is locked would poison the mutex. Recover the
        // inner value rather than panicking a second time in a Drop guard.
        match self.queue.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn rules_read(&self) -> RwLockReadGuard<'_, Vec<CompiledRule>> {
        match self.rules.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn rules_write(&self) -> RwLockWriteGuard<'_, Vec<CompiledRule>> {
        match self.rules.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Present the next waiting request if no prompt is active and prompts are
    /// still allowed.
    ///
    /// Must be called with the queue lock held. The active slot is populated
    /// before `PermissionRequested` is published so a subscriber that reacts
    /// immediately can already answer the prompt. When `allow_promotion` is
    /// `false` (the cancellation token has fired) waiting requests are not
    /// presented; their own futures observe the cancellation and remove
    /// themselves from the queue.
    fn promote_next_locked(&self, queue: &mut QueueState, allow_promotion: bool) {
        if queue.active.is_some() || !allow_promotion {
            return;
        }
        let Some(queued) = queue.waiting.pop_front() else {
            return;
        };
        let request_for_event = queued.request.clone();
        queue.active = Some(ActivePrompt {
            owner: queued.owner,
            request: queued.request,
            sender: Some(queued.sender),
            for_tool: queued.for_tool,
            review: queued.review,
            turn: queued.turn,
            claimed: false,
        });
        self.events.publish(AgentEvent::PermissionRequested {
            request: request_for_event,
        });
    }

    /// Clean up a request whose future was dropped or cancelled.
    ///
    /// A queued prompt that was never presented is removed silently. A presented
    /// prompt that no responder has claimed is withdrawn with a
    /// `PermissionResolved { decision: Deny }` event so prompt observers do not
    /// keep a modal open, and the next queued prompt is presented. If a
    /// responder already claimed the prompt, that responder owns finalization
    /// and this is a no-op.
    fn abandon(&self, owner: &Arc<()>, allow_promotion: bool) {
        let mut queue = self.lock_queue();
        if let Some(position) = queue
            .waiting
            .iter()
            .position(|queued| Arc::ptr_eq(&queued.owner, owner))
        {
            queue.waiting.remove(position);
            return;
        }
        let Some(active) = queue
            .active
            .as_ref()
            .filter(|active| !active.claimed && Arc::ptr_eq(&active.owner, owner))
        else {
            return;
        };
        let request_id = active.request.id;
        queue.active = None;
        self.events.publish(AgentEvent::PermissionResolved {
            request_id,
            decision: PermissionDecision::Deny,
        });
        self.promote_next_locked(&mut queue, allow_promotion);
    }
}

/// Drop guard that withdraws a pending interactive request when its future is
/// cancelled or dropped before a decision is delivered.
struct PendingGuard {
    state: Arc<EngineState>,
    owner: Arc<()>,
    cancel: Option<CancellationToken>,
    armed: bool,
}

impl PendingGuard {
    fn new(state: Arc<EngineState>, owner: Arc<()>, cancel: Option<CancellationToken>) -> Self {
        Self {
            state,
            owner,
            cancel,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if self.armed {
            let cancelled = self
                .cancel
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled);
            self.state.abandon(&self.owner, !cancelled);
        }
    }
}

/// Globset-backed permission engine with a single FIFO `Ask` prompt queue.
///
/// See the [module documentation](self) for evaluation precedence, request flow,
/// responder usage, cancellation semantics and `AllowAlways` handling.
pub struct PermissionEngine {
    mode: PermissionMode,
    cancel: Option<CancellationToken>,
    approval_hook: Option<ApprovalHook>,
    approval_check: Option<ApprovalCheck>,
    state: Arc<EngineState>,
}

impl fmt::Debug for PermissionEngine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PermissionEngine")
            .field("mode", &self.mode)
            .field("rules", &self.rules())
            .field("cancellable", &self.cancel.is_some())
            .field("has_approval_hook", &self.approval_hook.is_some())
            .finish_non_exhaustive()
    }
}

impl PermissionEngine {
    /// Build an engine from ordered rules and a prompt mode.
    ///
    /// Rules are evaluated in the order given; append project rules after
    /// global rules. Patterns are compiled eagerly, so an invalid glob returns
    /// [`PermissionError::Other`] instead of panicking later.
    pub fn new(
        events: EventBus,
        rules: impl IntoIterator<Item = PermissionRule>,
        mode: PermissionMode,
    ) -> Result<Self, PermissionError> {
        let mut compiled = Vec::new();
        for rule in rules {
            compiled.push(CompiledRule::compile(rule)?);
        }
        Ok(Self {
            mode,
            cancel: None,
            approval_hook: None,
            approval_check: None,
            state: Arc::new(EngineState {
                prompt_resource: std::sync::OnceLock::new(),
                rules: RwLock::new(compiled),
                queue: Mutex::new(QueueState::default()),
                events,
            }),
        })
    }

    /// Install a best-effort persistence hook for `AllowAlways` decisions.
    pub fn with_approval_hook(mut self, hook: ApprovalHook) -> Self {
        self.approval_hook = Some(hook);
        self
    }

    /// Require a live grant before a saved project allow can authorize an
    /// action. Applies to existing runners and newly remembered grants. The
    /// check runs without engine locks and may narrow, never add, access.
    /// With a check installed, a failed save cannot grant future requests.
    pub fn with_approval_check(mut self, check: ApprovalCheck) -> Self {
        self.approval_check = Some(check);
        self
    }

    /// Cancel queued and presented interactive requests when `token` fires.
    ///
    /// Cancelled requests resolve with [`PermissionError::Cancelled`] and are
    /// removed from the FIFO queue like any other dropped future.
    pub fn with_cancellation_token(mut self, token: CancellationToken) -> Self {
        self.cancel = Some(token);
        self
    }

    /// The mode this engine was constructed with.
    pub fn mode(&self) -> PermissionMode {
        self.mode
    }

    /// Evaluate `action` against `target` using the engine's current rules.
    ///
    /// The target is normalized to `/` separators before matching. The
    /// returned effect is the one the engine would use to resolve a request:
    /// any matching global `Deny` wins, otherwise the last matching rule wins,
    /// otherwise [`PermissionEffect::Ask`]. See the [module documentation](self)
    /// for the full precedence contract.
    pub fn evaluate(&self, action: PermissionAction, target: &str) -> PermissionEffect {
        let normalized = normalize_target(target);
        self.with_current_rules(action, &normalized, PermissionEffect::Deny, |rules| {
            if action == PermissionAction::Shell
                && shell::component_denied(rules, shell::Policy::Engine, target)
            {
                return PermissionEffect::Deny;
            }
            evaluate_rules(rules, action, &normalized)
        })
    }

    /// Never consult persistence while holding an engine lock. Ordinary
    /// rules and unrelated targets use the original allocation-free path.
    fn with_current_rules<T>(
        &self,
        action: PermissionAction,
        normalized: &str,
        blocked: T,
        run: impl FnOnce(&[CompiledRule]) -> T,
    ) -> T {
        let rules = self.state.rules_read();
        let Some(check) = &self.approval_check else {
            return run(&rules);
        };
        // A literal saved shell exception could mask a more specific deny
        // on one statement of a compound command, even if the whole line
        // doesn't match the exception.
        let components = action == PermissionAction::Shell
            && rules.iter().any(|r| {
                r.rule.action == action
                    && r.rule.effect == PermissionEffect::Deny
                    && !matches!(r.rule.pattern.as_str(), "*" | "**")
            });
        let candidate = std::cell::LazyCell::new(|| Candidate::new(normalized));
        let relevant = |r: &CompiledRule| {
            r.rule.action == action && (components || r.matches_target(normalized, &candidate))
        };
        let saved = |r: &CompiledRule| {
            r.rule.scope == PermissionScope::Project && r.rule.effect == PermissionEffect::Allow
        };
        if !rules.iter().any(|r| saved(r) && relevant(r)) {
            return run(&rules);
        }
        let mut live: Vec<_> = rules.iter().filter(|r| relevant(r)).cloned().collect();
        drop(rules);
        let mut failed = false;
        live.retain_mut(|entry| {
            if !saved(entry) {
                return true;
            }
            match check(action, &entry.rule.pattern) {
                Ok(Some(effect)) => {
                    entry.rule.effect = effect;
                    true
                }
                Ok(None) => false,
                Err(_) => {
                    failed = true;
                    false
                }
            }
        });
        if failed {
            blocked
        } else {
            run(&live)
        }
    }

    /// Snapshot of the engine's current rules in evaluation order, including
    /// project `Allow` rules appended by `AllowAlways` decisions.
    pub fn rules(&self) -> Vec<PermissionRule> {
        self.state
            .rules_read()
            .iter()
            .map(|compiled| compiled.rule.clone())
            .collect()
    }

    /// Append a rule at the end of the evaluation order.
    ///
    /// Rules added later override earlier rules, except that a matching global
    /// `Deny` always wins. Returns [`PermissionError::Other`] when the pattern
    /// is not a valid glob.
    pub fn add_rule(&self, rule: PermissionRule) -> Result<(), PermissionError> {
        let compiled = CompiledRule::compile(rule)?;
        self.state.rules_write().push(compiled);
        Ok(())
    }

    /// Resolve a request that has already been classified as
    /// [`PermissionEffect::Ask`], using the engine's prompt mode and FIFO
    /// queue.
    ///
    /// This is the prompt half of [`PermissionRequester::request`] without the
    /// rule evaluation. It lets an agent-aware requester (T85) force a user
    /// prompt when an agent's `permission` map says `ask` even though the base
    /// rules would allow the call. `AutoApprove` and `NonInteractive` behave
    /// exactly as for a base-rules `Ask` (allow without prompting / deny
    /// without prompting), and `AllowAlways` installs its project allow rule
    /// and calls the approval hook as usual. Requests requiring one-time
    /// consent cannot be answered automatically or saved as a project rule.
    /// Paid classifications can be saved but never answered automatically.
    pub async fn prompt(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        self.prompt_reply(request, false).await.map(|reply| reply.0)
    }

    async fn prompt_reply(
        &self,
        request: PermissionRequest,
        for_tool: bool,
    ) -> Result<Reply, PermissionError> {
        let consent = one_time_consent_description(request.action, &request.target);
        let classifier = paid_classification(request.action, &request.target);
        match self.mode {
            PermissionMode::Interactive => {
                // Match the forwarded request before adding an engine-owned
                // one-time consent or paid classification description.
                let turn = TurnWait::capture(&request);
                let mut request = request;
                if let Some(description) = consent {
                    // The host constructs a complete session preview. Without
                    // one, a generic fallback would obscure the actual action.
                    if request.action == PermissionAction::Subagent {
                        if request
                            .description
                            .as_deref()
                            .is_none_or(|value| value.trim().is_empty())
                        {
                            return Ok((PermissionDecision::Deny, None));
                        }
                    } else {
                        request.description = Some(description.into());
                    }
                }
                if let Some(model) = classifier {
                    request.description = Some(format!(
                        "Send text or JSON to {model} for a separately billed classification. Always allow covers this model in this project."
                    ));
                }
                self.enqueue_with_turn(request, for_tool, None, turn).await
            }
            PermissionMode::AutoApprove if consent.is_some() || classifier.is_some() => {
                Ok((PermissionDecision::Deny, None))
            }
            PermissionMode::AutoApprove => Ok((PermissionDecision::Allow, None)),
            PermissionMode::NonInteractive => Ok((PermissionDecision::Deny, None)),
        }
    }

    /// Whether this exact prompt is still presented and can accept a reply.
    /// Queued prompts and a response already claimed by another caller do
    /// not count. This is a snapshot, never authorization to answer later.
    pub fn is_prompt_pending(&self, id: Uuid) -> bool {
        self.state
            .lock_queue()
            .active
            .as_ref()
            .is_some_and(|active| {
                active.request.id == id
                    && !active.claimed
                    && active
                        .sender
                        .as_ref()
                        .is_some_and(|sender| !sender.is_closed())
            })
    }

    /// Answer the currently presented prompt.
    ///
    /// Returns `true` when `request_id` names the presented request and
    /// `decision` was delivered to the waiting [`PermissionRequester::request`]
    /// future. Returns `false` for unknown ids, requests that are still queued
    /// behind another prompt, requests that were already resolved or abandoned,
    /// and duplicate answers to the same prompt. An unsupported persistent
    /// approval returns false and leaves a one-time prompt pending.
    ///
    /// On success, an [`PermissionDecision::AllowAlways`] decision first
    /// installs the in-memory project `Allow` rule; the engine then publishes
    /// [`AgentEvent::PermissionResolved`] and promotes the next queued prompt,
    /// and finally invokes the optional persistence hook best-effort before
    /// returning. `AllowAlways` rules are therefore in force before
    /// `PermissionResolved` is published.
    pub async fn respond(&self, request_id: Uuid, decision: PermissionDecision) -> bool {
        self.respond_checked(request_id, decision, false).await
    }

    /// Inspect a project pattern for the exact tool prompt that the caller
    /// already displays. This never takes a reply or installs a rule.
    pub fn preview_project_pattern(
        &self,
        request_id: Uuid,
        session_id: Uuid,
        action: PermissionAction,
        target: &str,
    ) -> Option<String> {
        if self.is_cancelled()
            || !matches!(
                action,
                PermissionAction::Read
                    | PermissionAction::Glob
                    | PermissionAction::Grep
                    | PermissionAction::Edit
                    | PermissionAction::Shell
                    | PermissionAction::Webfetch
            )
            || requires_one_time_consent(action, target)
            || is_paid_classification(action, target)
        {
            return None;
        }
        let queue = self.state.lock_queue();
        let active = queue.active.as_ref()?;
        (active.for_tool
            && !active.claimed
            && active.request.id == request_id
            && active.request.session_id == session_id
            && active.request.action == action
            && active.request.target == target
            && active
                .sender
                .as_ref()
                .is_some_and(|sender| !sender.is_closed()))
        .then(|| allow_always_pattern(target))
    }

    /// Whether this presented tool query supports a reviewed batch denial.
    /// This does not inspect the waiting queue or imply any siblings exist.
    pub fn can_decline_reviewed(&self, request_id: Uuid, session_id: Uuid) -> bool {
        let queue = self.state.lock_queue();
        queue.active.as_ref().is_some_and(|active| {
            active.for_tool
                && !active.claimed
                && active.request.id == request_id
                && active.request.session_id == session_id
                && active
                    .sender
                    .as_ref()
                    .is_some_and(|sender| !sender.is_closed())
                && active
                    .review
                    .as_ref()
                    .is_some_and(|(owner, version)| self.same_rules(*version) && owner.is_live())
        })
    }

    /// Decline a deliberately reviewed prompt. Also decline identical
    /// unpresented read checks waiting from the very same tool batch.
    /// Automatic refusals, cleanup and notes must use their own reply paths.
    pub fn decline_reviewed(&self, request_id: Uuid, session_id: Uuid) -> bool {
        self.decline_reads(request_id, session_id, None)
    }

    /// Explicitly deny this read and waiting read, glob and grep calls in
    /// the same assistant message. No rule is saved. Checks that arrive
    /// after the claim, including those in the next step, still ask.
    pub fn decline_step_reads(&self, request_id: Uuid, session_id: Uuid) -> bool {
        let (slot, review) = {
            let queue = self.state.lock_queue();
            let Some(active) = queue.active.as_ref().filter(|p| {
                !p.claimed && p.request.id == request_id && p.request.session_id == session_id
            }) else {
                return false;
            };
            let Some((review, _)) = &active.review else {
                return false;
            };
            (Arc::clone(&active.owner), review.clone())
        };
        // An external rewind can revoke this turn without closing the UI.
        // Do not hold the queue across a potential database read.
        review.current_turn() && self.decline_reads(request_id, session_id, Some(&slot))
    }

    fn decline_reads(&self, request_id: Uuid, session_id: Uuid, step: Option<&Arc<()>>) -> bool {
        let (sender, candidates) = {
            let mut queue = self.state.lock_queue();
            let QueueState { active, waiting } = &mut *queue;
            let Some(active) = active.as_mut().filter(|p| {
                !p.claimed && p.request.id == request_id && p.request.session_id == session_id
            }) else {
                return false;
            };
            if let Some(slot) = step {
                if !Arc::ptr_eq(&active.owner, slot)
                    || !active.for_tool
                    || !active.review.as_ref().is_some_and(|(review, version)| {
                        self.same_rules(*version) && review.is_live()
                    })
                {
                    return false;
                }
            }
            let Some(sender) = active.sender.take() else {
                return false;
            };
            active.claimed = true;
            let mut candidates = HashMap::new();
            if let Some((owner, version)) = &active.review {
                if self.same_rules(*version) {
                    for queued in waiting {
                        let Some((other, rev)) = &queued.review else {
                            continue;
                        };
                        if version == rev
                            && queued.request.session_id == session_id
                            && (step.is_some()
                                || (queued.request.action == active.request.action
                                    && queued.request.target == active.request.target
                                    && queued.request.description == active.request.description))
                            && !queued.sender.is_closed()
                            && owner.sibling(other)
                        {
                            candidates.insert(
                                queued.request.id,
                                (Arc::clone(&queued.owner), other.clone()),
                            );
                        }
                    }
                }
            }
            (sender, candidates)
        };
        // Never wake another task under the queue lock. The claimed active
        // slot prevents promotion until its visible resolution is published.
        let delivered = sender.send((PermissionDecision::Deny, None)).is_ok();
        if delivered && !candidates.is_empty() {
            let mut denied = Vec::new();
            {
                let mut queue = self.state.lock_queue();
                for _ in 0..queue.waiting.len() {
                    let Some(queued) = queue.waiting.pop_front() else {
                        break;
                    };
                    let selected = candidates
                        .get(&queued.request.id)
                        .zip(queued.review.as_ref())
                        .is_some_and(|((slot, prior), (owner, version))| {
                            Arc::ptr_eq(slot, &queued.owner)
                                && owner.current(prior)
                                && self.same_rules(*version)
                        });
                    if selected && !queued.sender.is_closed() {
                        denied.push(queued.sender);
                    } else {
                        queue.waiting.push_back(queued);
                    }
                }
            }
            for sender in denied {
                let _ = sender.send((PermissionDecision::Deny, None));
            }
        }
        self.finalize_claimed(request_id, PermissionDecision::Deny);
        delivered
    }

    // Rules on a live engine are append-only. A concurrent write or a
    // poisoned lock leaves the original individual prompts intact.
    fn same_rules(&self, count: usize) -> bool {
        !self.is_cancelled()
            && !self.state.queue.is_poisoned()
            && self
                .state
                .rules
                .try_read()
                .is_ok_and(|rules| rules.len() == count)
    }

    /// As for `respond`, but validate a client's automatic reply against
    /// the original request under the same lock that claims the prompt.
    /// Automatic replies may grant a single ordinary action only.
    pub async fn respond_checked(
        &self,
        request_id: Uuid,
        decision: PermissionDecision,
        automatic: bool,
    ) -> bool {
        self.resolve(request_id, decision, automatic, None)
    }

    fn resolve(
        &self,
        request_id: Uuid,
        decision: PermissionDecision,
        automatic: bool,
        note: Option<(Uuid, PermissionFeedback)>,
    ) -> bool {
        let claimed = {
            let mut queue = self.state.lock_queue();
            match queue.active.as_mut() {
                Some(active) if active.request.id == request_id && !active.claimed => {
                    let request = &active.request;
                    // A feature probe is advisory. Check the exact active
                    // recipient again when claiming the one-use sender.
                    if let Some((owner, _)) = &note {
                        if automatic
                            || decision != PermissionDecision::Deny
                            || !active.for_tool
                            || owner != &request.session_id
                            || self.is_cancelled()
                        {
                            return false;
                        }
                    }
                    if automatic
                        && (decision != PermissionDecision::Allow
                            || paid_classification(request.action, &request.target).is_some())
                    {
                        return false;
                    }
                    if (automatic || decision == PermissionDecision::AllowAlways)
                        && requires_one_time_consent(request.action, &request.target)
                    {
                        return false;
                    }
                    let Some(sender) = active.sender.take() else {
                        return false;
                    };
                    active.claimed = true;
                    Some((sender, active.request.clone(), active.turn.take()))
                }
                _ => None,
            }
        };
        let Some((sender, request, turn)) = claimed else {
            return false;
        };

        // Claim this exact wait first. Checking a live turn may read the
        // history database, so release the queue before doing so. Retire a
        // withdrawn request once, without delivering or remembering consent.
        if decision != PermissionDecision::Deny
            && turn.is_some_and(|wait| {
                sender.is_closed() || self.is_cancelled() || !wait.current() || self.is_cancelled()
            })
        {
            drop(sender);
            self.finalize_claimed(request_id, PermissionDecision::Deny);
            return false;
        }

        if sender.send((decision, note.map(|(_, n)| n))).is_err() {
            // The waiting future (and its receiver) is gone. Finalize as a
            // withdrawn prompt so the queue can move on, and report that the
            // decision was not delivered.
            self.finalize_claimed(request_id, PermissionDecision::Deny);
            return false;
        }

        let mut approval: Option<PermissionRule> = None;
        if decision == PermissionDecision::AllowAlways {
            approval = self.install_allow_always_rule(&request);
        }

        self.finalize_claimed(request_id, decision);

        if let (Some(rule), Some(hook)) = (approval, &self.approval_hook) {
            // Best-effort persistence: a failing hook must not undo the
            // in-memory approval or the delivered decision.
            let _ = hook(&request, &rule);
        }
        true
    }

    /// Clear the active prompt, publish `PermissionResolved` and promote the
    /// next queued prompt. Only the responder that claimed `request_id` calls
    /// this.
    fn finalize_claimed(&self, request_id: Uuid, decision: PermissionDecision) {
        let mut queue = self.state.lock_queue();
        let is_ours = queue
            .active
            .as_ref()
            .is_some_and(|active| active.request.id == request_id && active.claimed);
        if !is_ours {
            return;
        }
        queue.active = None;
        self.state.events.publish(AgentEvent::PermissionResolved {
            request_id,
            decision,
        });
        self.state
            .promote_next_locked(&mut queue, !self.is_cancelled());
    }

    /// Whether the optional cancellation token has fired.
    fn is_cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
    }

    /// Append a project `Allow` rule that matches exactly the normalized target.
    fn install_allow_always_rule(&self, request: &PermissionRequest) -> Option<PermissionRule> {
        let rule = PermissionRule {
            action: request.action,
            pattern: allow_always_pattern(&request.target),
            effect: PermissionEffect::Allow,
            scope: PermissionScope::Project,
        };
        let compiled = match CompiledRule::compile(rule.clone()) {
            Ok(compiled) => compiled,
            // Escaping produces a valid glob for every input; if globset ever
            // rejects it, leave the rules untouched instead of panicking.
            Err(_) => return None,
        };
        self.state.rules_write().push(compiled);
        Some(rule)
    }

    /// Install one host resource factory for interactive waits. A resource is
    /// held by the actual wait future and released on reply, cancellation or
    /// dropped future. The host receives only the asking session ID.
    pub fn install_prompt_resource<T: Send + Sync + 'static>(
        &self,
        acquire: impl Fn(Uuid) -> T + Send + Sync + 'static,
    ) -> bool {
        self.state
            .prompt_resource
            .set(Box::new(move |id| Box::new(acquire(id))))
            .is_ok()
    }

    async fn enqueue_and_wait(
        &self,
        request: PermissionRequest,
        for_tool: bool,
        review: Option<(ReadReview, usize)>,
    ) -> Result<Reply, PermissionError> {
        let turn = TurnWait::capture(&request);
        self.enqueue_with_turn(request, for_tool, review, turn)
            .await
    }

    async fn enqueue_with_turn(
        &self,
        request: PermissionRequest,
        for_tool: bool,
        review: Option<(ReadReview, usize)>,
        turn: Option<TurnWait>,
    ) -> Result<Reply, PermissionError> {
        if self.is_cancelled() {
            return Err(PermissionError::Cancelled);
        }
        let _resource = self
            .state
            .prompt_resource
            .get()
            .map(|acquire| acquire(request.session_id));
        let request_id = request.id;
        let owner = Arc::new(());
        let (sender, mut receiver) = oneshot::channel::<Reply>();
        {
            let mut queue = self.state.lock_queue();
            let duplicate = queue
                .active
                .as_ref()
                .is_some_and(|active| active.request.id == request_id)
                || queue
                    .waiting
                    .iter()
                    .any(|queued| queued.request.id == request_id);
            if duplicate {
                return Err(PermissionError::Other(format!(
                    "duplicate permission request id {request_id}"
                )));
            }
            queue.waiting.push_back(QueuedPrompt {
                owner: Arc::clone(&owner),
                request,
                sender,
                for_tool,
                review,
                turn,
            });
            self.state.promote_next_locked(&mut queue, true);
        }

        // From here on the guard removes this request from the queue if the
        // future is dropped before a decision is delivered.
        let mut guard = PendingGuard::new(Arc::clone(&self.state), owner, self.cancel.clone());
        let outcome = match &self.cancel {
            Some(token) => {
                tokio::select! {
                    biased;
                    () = token.cancelled() => Err(PermissionError::Cancelled),
                    received = &mut receiver => received.map_err(|_| PermissionError::Cancelled),
                }
            }
            None => receiver.await.map_err(|_| PermissionError::Cancelled),
        };
        if outcome.is_ok() {
            guard.disarm();
        }
        outcome
    }
}

#[async_trait]
impl PermissionRequester for PermissionEngine {
    fn is_explicitly_denied(&self, action: PermissionAction, target: &str) -> bool {
        if matches!(
            action,
            PermissionAction::Read
                | PermissionAction::Edit
                | PermissionAction::Glob
                | PermissionAction::Grep
        ) {
            // Walkers consult this for every entry and spelling. Saved
            // approvals can change into denials, so check those first.
            let normalized = normalize_target(target);
            return self.with_current_rules(action, &normalized, true, |rules| {
                rules
                    .iter()
                    .any(|r| r.rule.action == action && r.rule.effect == PermissionEffect::Deny)
                    && evaluate_rules(rules, action, &normalized) == PermissionEffect::Deny
            });
        }
        self.evaluate(action, target) == PermissionEffect::Deny
    }

    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        self.request_reply(request, false)
            .await
            .map(|reply| reply.0)
    }

    async fn request_for_tool(&self, request: PermissionRequest) -> Result<Reply, PermissionError> {
        self.request_reply(request, true).await
    }
}

impl PermissionEngine {
    async fn request_reply(
        &self,
        request: PermissionRequest,
        for_tool: bool,
    ) -> Result<Reply, PermissionError> {
        let review = if for_tool && self.mode == PermissionMode::Interactive {
            ReadReview::capture(&request).and_then(|owner| {
                self.state
                    .rules
                    .try_read()
                    .ok()
                    .map(|rules| (owner, rules.len()))
            })
        } else {
            None
        };
        match self.evaluate(request.action, &request.target) {
            PermissionEffect::Allow => Ok((PermissionDecision::Allow, None)),
            PermissionEffect::Deny => Ok((PermissionDecision::Deny, None)),
            PermissionEffect::Ask
                if review.is_some()
                    && !requires_one_time_consent(request.action, &request.target)
                    && paid_classification(request.action, &request.target).is_none() =>
            {
                self.enqueue_and_wait(request, true, review).await
            }
            PermissionEffect::Ask => self.prompt_reply(request, for_tool).await,
        }
    }
}

fn compile_pattern(pattern: &str) -> Result<GlobMatcher, PermissionError> {
    Glob::new(pattern)
        .map(|glob| glob.compile_matcher())
        .map_err(|error| {
            PermissionError::Other(format!("invalid permission pattern `{pattern}`: {error}"))
        })
}

/// Validate one permission glob pattern (`[permissions]` config or a custom
/// agent `permission` pattern map), returning the same readable
/// [`PermissionError::Other`] the engine would produce when constructing rules.
pub fn validate_permission_glob(pattern: &str) -> Result<(), PermissionError> {
    compile_pattern(pattern).map(|_| ())
}

/// Literal (non-wildcard, non-separator) character count of a permission glob.
///
/// Pattern maps for one action are ordered by ascending specificity so a
/// catch-all (`*`, `**`) never shadows a more specific glob under the
/// last-match-wins evaluation used by both `[permissions]` and custom-agent
/// `permission` maps.
pub fn pattern_specificity(pattern: &str) -> usize {
    pattern
        .chars()
        .filter(|character| !matches!(character, '*' | '?' | '[' | ']' | '{' | '}' | '/'))
        .count()
}

/// Normalize a permission target for matching: `\` becomes `/` on every OS.
fn normalize_target(target: &str) -> std::borrow::Cow<'_, str> {
    if target.contains('\\') {
        std::borrow::Cow::Owned(normalize_path(Path::new(target)))
    } else {
        std::borrow::Cow::Borrowed(target)
    }
}

/// Literal project pattern constructed for an eligible "allow always"
/// answer. This is presentation data, not a check of consent or eligibility.
pub fn allow_always_pattern(target: &str) -> String {
    escape_glob_literal(&normalize_target(target))
}

/// Whether a prompt must be answered explicitly for this operation alone.
/// UI clients must also exclude these requests from bulk auto-approval.
pub fn requires_one_time_consent(action: PermissionAction, target: &str) -> bool {
    one_time_consent_description(action, target).is_some()
}

fn one_time_consent_description(action: PermissionAction, target: &str) -> Option<&'static str> {
    let normalized;
    let target = if target.contains('\\') {
        normalized = normalize_target(target);
        &normalized
    } else {
        target
    };
    match action {
        PermissionAction::Subagent if target.starts_with("session://rename/") => {
            Some("Review the current and proposed chat titles before renaming this chat once.")
        }
        PermissionAction::Subagent if target.starts_with("session://") => Some(
            "Control a different chat once. This can start a billed turn or stop running work.",
        ),
        PermissionAction::Read if target.starts_with("mcp-skill://") => {
            Some(if target.starts_with("mcp-skill://resolve/") {
                "Send this skill URI to the MCP server once to look up its file list and version."
            } else if target.starts_with("mcp-skill://resource/") {
                "Read an MCP resource once while this chat contains remote instructions. Check the skill sources and the destination server before sharing the URI."
            } else if target.starts_with("mcp-skill://file/") {
                "Read this MCP skill file once and let it guide this chat, including local commands under your existing permissions."
            } else {
                "Load this MCP skill once and let its instructions guide this chat, including local commands under your existing permissions."
            })
        }
        PermissionAction::Read if target == "history://search/deep" => Some(
            "Search older messages in other chats from this workspace once. Matching excerpts go to the model. Tool calls and results stay private.",
        ),
        PermissionAction::Read if target == "history://earlier" => Some(
            "Share earlier messages from this chat with the model once. Only text covered by the saved compaction is eligible. Tool calls and results stay private.",
        ),
        PermissionAction::Read if target.starts_with("history://calls/") => {
            Some("Show tool categories from this session once. Arguments and results stay private.")
        }
        _ => None,
    }
}

/// True only for supported, separately billed classification routes.
pub fn is_paid_classification(action: PermissionAction, target: &str) -> bool {
    paid_classification(action, target).is_some()
}

// A local worker and a separate, paid request are different grants even
// though both use the delegation permission channel.
fn paid_classification(action: PermissionAction, target: &str) -> Option<&'static str> {
    if action != PermissionAction::Subagent {
        return None;
    }
    let normalized;
    let target = if target.contains('\\') {
        normalized = normalize_target(target);
        &normalized
    } else {
        target
    };
    match target {
        "classify:openai/gpt-6-luna" => Some("OpenAI GPT-6 Luna"),
        "classify:google/gemini-decision-1" => Some("Google Gemini Decision 1"),
        "classify:google/gemini-decision-2" => Some("Google Gemini Decision 2"),
        _ => None,
    }
}

/// Evaluate already-compiled rules against a normalized target.
fn evaluate_rules(
    rules: &[CompiledRule],
    action: PermissionAction,
    normalized_target: &str,
) -> PermissionEffect {
    let once_only = requires_one_time_consent(action, normalized_target);
    let paid = paid_classification(action, normalized_target).is_some();
    // A recursive walk may compare thousands of file names against the
    // entire policy. Split a target into glob components once per scan.
    let candidate = std::cell::LazyCell::new(|| Candidate::new(normalized_target));
    let mut last_match: Option<PermissionEffect> = None;
    let mut last_allow_pattern: Option<&str> = None;
    for compiled in rules {
        if compiled.rule.action != action || !compiled.matches_target(normalized_target, &candidate)
        {
            continue;
        }
        if (once_only || paid || compiled.rule.scope == PermissionScope::Global)
            && compiled.rule.effect == PermissionEffect::Deny
        {
            return PermissionEffect::Deny;
        }
        if once_only
            && compiled.rule.scope == PermissionScope::Project
            && compiled.rule.effect == PermissionEffect::Allow
        {
            continue;
        }
        last_match = Some(compiled.rule.effect);
        if compiled.rule.effect == PermissionEffect::Allow {
            last_allow_pattern = Some(&compiled.rule.pattern);
        }
    }
    // A saved target does not identify the active turn or connection.
    // It cannot authorize chat control, earlier messages or remote instructions in a new context.
    if once_only
        && (action == PermissionAction::Subagent
            || normalized_target.starts_with("mcp-skill://")
            || matches!(
                normalized_target,
                "history://earlier" | "history://search/deep"
            ))
    {
        return PermissionEffect::Ask;
    }
    let requires_exact_allow = once_only
        || (action == PermissionAction::Read && normalized_target.starts_with("history://"))
        || paid;
    if requires_exact_allow
        && last_match == Some(PermissionEffect::Allow)
        && last_allow_pattern != Some(normalized_target)
    {
        return PermissionEffect::Ask;
    }
    if action == PermissionAction::Shell && last_match == Some(PermissionEffect::Allow) {
        if let Some(pattern) = last_allow_pattern {
            if shell_allow_needs_confirmation(pattern, normalized_target) {
                return PermissionEffect::Ask;
            }
        }
    }
    last_match.unwrap_or(PermissionEffect::Ask)
}

/// Whether a matching shell `Allow` pattern should be downgraded to `Ask`
/// because the command contains shell control operators the pattern was not
/// written for.
///
/// Explicit catch-alls (`*`, `**`) and exact whole-command allows (including
/// the escaped literal installed by `AllowAlways`) keep authorizing compound
/// commands. Every other allow pattern (for example `git *`) only covers a
/// simple command: control operators could chain an unapproved command.
fn shell_allow_needs_confirmation(pattern: &str, target: &str) -> bool {
    if matches!(pattern, "*" | "**") || pattern == target || escape_glob_literal(target) == pattern
    {
        return false;
    }
    target
        .chars()
        .any(|character| matches!(character, ';' | '&' | '|' | '`' | '<' | '>' | '\n' | '\r'))
        || target.contains("$(")
}

/// Escape glob metacharacters so `target` is matched literally.
///
/// Metacharacters are wrapped in single-character classes (`*` becomes `[*]`),
/// which works with `globset` default options on every platform. Targets are
/// normalized before escaping, so `\` never appears in the result.
fn escape_glob_literal(target: &str) -> String {
    let mut escaped = String::with_capacity(target.len() + 8);
    for character in target.chars() {
        match character {
            '*' | '?' | '[' | ']' | '{' | '}' => {
                escaped.push('[');
                escaped.push(character);
                escaped.push(']');
            }
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
impl PermissionEngine {
    pub(crate) fn assert_turn_check_unlocked(&self) {
        assert!(self.state.queue.try_lock().is_ok());
        assert!(self.state.rules.try_write().is_ok());
    }
}

#[cfg(test)]
mod pending_tests {
    use super::*;

    fn review(id: Uuid) -> PermissionRequest {
        PermissionRequest {
            id,
            session_id: Uuid::new_v4(),
            action: PermissionAction::Edit,
            target: "src/example.rs".into(),
            description: None,
        }
    }

    #[tokio::test]
    async fn project_pattern_preview_excludes_queued_standalone_and_one_time_requests() {
        let engine =
            PermissionEngine::new(EventBus::new(16), [], PermissionMode::Interactive).unwrap();
        let preview = |r: &PermissionRequest| {
            engine.preview_project_pattern(r.id, r.session_id, r.action, &r.target)
        };
        let mut first = review(Uuid::new_v4());
        first.target = r"src\a  b*[x]?.md".into();
        let next = review(Uuid::new_v4());
        let mut active = Box::pin(engine.enqueue_and_wait(first.clone(), true, None));
        let mut queued = Box::pin(engine.enqueue_and_wait(next.clone(), true, None));
        assert!(futures::poll!(&mut active).is_pending());
        assert!(futures::poll!(&mut queued).is_pending());
        assert_eq!(preview(&first).as_deref(), Some("src/a  b[*][[]x[]][?].md"));
        assert_eq!(preview(&next), None);
        assert!(engine.rules().is_empty());
        assert!(
            engine
                .respond(first.id, PermissionDecision::AllowAlways)
                .await
        );
        assert_eq!(active.await.unwrap().0, PermissionDecision::AllowAlways);
        assert_eq!(engine.rules()[0].pattern, "src/a  b[*][[]x[]][?].md");
        assert_eq!(preview(&first), None);
        assert_eq!(preview(&next).as_deref(), Some("src/example.rs"));
        drop(queued);
        assert_eq!(preview(&next), None);
        for (tool, action, target) in [
            (false, PermissionAction::Edit, "draft.txt"),
            (true, PermissionAction::Read, "history://earlier"),
            (true, PermissionAction::Read, "mcp-skill://resolve/one"),
            (true, PermissionAction::Mcp, "example_tool"),
            (true, PermissionAction::Subagent, "private"),
        ] {
            let req = PermissionRequest {
                action,
                target: target.into(),
                ..review(Uuid::new_v4())
            };
            let mut wait = Box::pin(engine.enqueue_and_wait(req.clone(), tool, None));
            assert!(futures::poll!(&mut wait).is_pending());
            assert!(engine.is_prompt_pending(req.id));
            assert_eq!(preview(&req), None);
        }
    }

    #[tokio::test]
    async fn dropping_a_delivered_waiter_cannot_dismiss_a_reused_id_active_or_queued() {
        for behind_another in [false, true] {
            let bus = EventBus::new(16);
            let mut events = bus.subscribe();
            let engine = PermissionEngine::new(bus, [], PermissionMode::Interactive).unwrap();
            let id = Uuid::new_v4();
            let mut first = Box::pin(engine.prompt(review(id)));
            assert!(futures::poll!(&mut first).is_pending());
            assert!(engine.respond(id, PermissionDecision::Deny).await);

            // Deliberately leave the delivered reply unread while the
            // next caller uses the same id in a different session.
            let other = Uuid::new_v4();
            let mut intervening = Box::pin(engine.prompt(review(other)));
            if behind_another {
                assert!(futures::poll!(&mut intervening).is_pending());
            }
            let mut next = Box::pin(engine.prompt(review(id)));
            assert!(futures::poll!(&mut next).is_pending());
            drop(first);
            if behind_another {
                assert!(engine.is_prompt_pending(other));
                assert!(engine.respond(other, PermissionDecision::Deny).await);
                assert_eq!(intervening.await.unwrap(), PermissionDecision::Deny);
            }
            assert!(
                engine.is_prompt_pending(id),
                "second prompt lost, queued={behind_another}"
            );
            assert!(engine.respond(id, PermissionDecision::Allow).await);
            assert_eq!(next.await.unwrap(), PermissionDecision::Allow);
            let mut resolutions = Vec::new();
            while let Ok(event) = events.try_recv() {
                if let AgentEvent::PermissionResolved {
                    request_id,
                    decision,
                } = event
                {
                    if request_id == id {
                        resolutions.push(decision);
                    }
                }
            }
            assert_eq!(
                resolutions,
                [PermissionDecision::Deny, PermissionDecision::Allow]
            );
        }
    }

    #[tokio::test]
    async fn reentrant_delivery_reserves_the_id_and_resolves_each_prompt_once() {
        use futures::FutureExt;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::task::{Context, Wake, Waker};

        // A oneshot can wake its receiver synchronously before the
        // responder publishes the resolution and promotes the next ask.
        struct ReplyAgain {
            engine: Arc<PermissionEngine>,
            id: Uuid,
            next: Uuid,
            checked: AtomicBool,
        }
        impl Wake for ReplyAgain {
            fn wake(self: Arc<Self>) {
                assert!(!self.engine.is_prompt_pending(self.id));
                assert!(!self.engine.is_prompt_pending(self.next));
                assert!(!self.engine.resolve(
                    self.id,
                    PermissionDecision::AllowAlways,
                    false,
                    None
                ));
                let duplicate = self.engine.prompt(review(self.id)).now_or_never();
                assert!(matches!(duplicate, Some(Err(PermissionError::Other(_)))));
                assert!(!self.checked.swap(true, Ordering::SeqCst));
            }
        }
        let bus = EventBus::new(16);
        let mut events = bus.subscribe();
        let engine = Arc::new(PermissionEngine::new(bus, [], PermissionMode::Interactive).unwrap());
        let id = Uuid::new_v4();
        let next = Uuid::new_v4();
        let callback = Arc::new(ReplyAgain {
            engine: Arc::clone(&engine),
            id,
            next,
            checked: AtomicBool::new(false),
        });
        let waker = Waker::from(Arc::clone(&callback));
        let mut first = Box::pin(engine.prompt(review(id)));
        assert!(
            std::future::Future::poll(first.as_mut(), &mut Context::from_waker(&waker))
                .is_pending()
        );
        let mut second = Box::pin(engine.prompt(review(next)));
        assert!(futures::poll!(&mut second).is_pending());
        assert!(engine.respond(id, PermissionDecision::Deny).await);
        assert!(callback.checked.load(Ordering::SeqCst));
        assert!(engine.rules().is_empty());
        assert_eq!(first.await.unwrap(), PermissionDecision::Deny);
        assert!(engine.is_prompt_pending(next));
        drop(second);
        assert!(!engine.is_prompt_pending(next));
        assert!(!engine.respond(next, PermissionDecision::AllowAlways).await);
        assert!(engine.rules().is_empty());
        let mut observed = vec![];
        while let Ok(event) = events.try_recv() {
            match event {
                AgentEvent::PermissionRequested { request } => observed.push((request.id, false)),
                AgentEvent::PermissionResolved {
                    request_id,
                    decision: PermissionDecision::Deny,
                } => observed.push((request_id, true)),
                _ => panic!("unexpected permission event"),
            }
        }
        assert_eq!(
            observed,
            [(id, false), (id, true), (next, false), (next, true)]
        );
    }

    #[tokio::test]
    async fn only_the_presented_unclaimed_prompt_is_pending() {
        let engine =
            PermissionEngine::new(EventBus::new(8), [], PermissionMode::Interactive).unwrap();
        let request = |id| PermissionRequest {
            id,
            session_id: Uuid::new_v4(),
            action: PermissionAction::Read,
            target: "src/main.rs".to_owned(),
            description: None,
        };
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let mut waiting = Box::pin(engine.prompt(request(first)));
        let mut queued = Box::pin(engine.prompt(request(second)));
        assert!(!engine.is_prompt_pending(first));
        // Poll each future once, in order, and hold both pending.
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("unanswered first prompt"),
            _ = &mut queued => panic!("unanswered second prompt"),
            _ = std::future::ready(()) => {}
        }
        assert!(engine.is_prompt_pending(first));
        assert!(!engine.is_prompt_pending(second));
        assert!(!engine.respond(second, PermissionDecision::Allow).await);
        assert!(engine.is_prompt_pending(first));
        assert!(engine.respond(first, PermissionDecision::Deny).await);
        assert!(!engine.is_prompt_pending(first));
        assert!(engine.is_prompt_pending(second));
        assert_eq!(waiting.await.unwrap(), PermissionDecision::Deny);
        drop(queued);
        assert!(!engine.is_prompt_pending(second));
    }
}
