//! Native, single-use reviews for explicitly requested foreground goals.
//! Only a running turn in this process can carry an active marker. SQLite
//! stores progress, never consent to run another turn.
mod first;

use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc, Weak,
};

use opencode_core::agent::{AgentError, AuxiliaryKind, GoalProgress, TurnGoal};
use opencode_integrations::{config::AuthRevision, env_secrets::EnvSecretStore};
use opencode_tui::runtime::goal::{ApprovedGoal, GoalReview, GoalStatus};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::{
    announce_external_prompt,
    aside::{ReviewedRates, Target},
    chat_window::external_text,
    session_control::Route,
    AgentRunner, AppRuntime, DisplayedPrompt, Inner, PairedAction, PermissionRule, Runtime,
    SessionRecord,
};
use crate::worktrees::WorkspaceDirectory;

pub(super) const STALE: &str = "The chat or its settings changed. Review the goal again.";
pub(super) const BUSY: &str = "Finish the current job or decision before changing this goal.";
const BLOCKED: &str = "Goals require Ask access, standard speed and a text-only prompt.";
const DENIED: &str = "This session does not allow interactive goal checks.";
const PRIVATE: &str = "The goal contains protected values or unsafe characters.";
type Check<T> = Result<T, &'static str>;

#[derive(Serialize)]
pub(crate) struct Progress {
    revision: Uuid,
    objective: String,
    rounds: u32,
    stalls: u32,
    complete: bool,
    reason: String,
}

impl From<GoalStatus> for Progress {
    fn from(status: GoalStatus) -> Self {
        Self {
            revision: status.revision,
            objective: status.objective,
            rounds: status.rounds,
            stalls: status.stalls,
            complete: status.complete,
            reason: status.reason,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct View {
    session_id: Uuid,
    created_at: i64,
    workspace: String,
    active_turn: Option<Uuid>,
    goal: Option<Progress>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Context {
    access: String,
    fast: bool,
    attachment_count: u32,
}

impl Context {
    fn check(&self) -> Check<()> {
        if self.access != "ask" || self.fast || self.attachment_count != 0 {
            return Err(BLOCKED);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Set { objective: String },
    Resume {},
    Clear {},
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Destination {
    Chat(Target),
    Draft(first::DraftTarget),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    request_id: Uuid,
    target: Destination,
    expected_revision: Option<Uuid>,
    context: Context,
    action: Action,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Approval {
    request_id: Uuid,
    review_id: Uuid,
    target: Target,
    context: Context,
}

#[derive(Serialize)]
pub(crate) struct Preview {
    session_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_at: Option<i64>,
    review_id: Uuid,
    action: &'static str,
    model: String,
    provider: String,
    objective: String,
    max_checks: u32,
    #[serde(flatten)]
    rates: ReviewedRates,
}

#[derive(Serialize)]
pub(crate) struct Receipt {
    session_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_workspace: Option<String>,
    cleared: bool,
}

struct Owner {
    first: Option<first::Reservation>,
    request: Uuid,
    nonce: Uuid,
    session: Uuid,
    target: Target,
    window: u64,
    runtime: Weak<Runtime>,
    runner: Weak<AgentRunner>,
}

impl Owner {
    fn capture(app: &AppRuntime, state: &Inner, target: Target, request: Uuid) -> Check<Self> {
        let owner = Self {
            first: None,
            request,
            nonce: Uuid::new_v4(),
            session: target.chat.session_id.ok_or(STALE)?,
            target,
            window: app.review_window.load(Ordering::Acquire),
            runtime: Arc::downgrade(state.runtime.as_ref().ok_or(STALE)?),
            runner: Arc::downgrade(state.runner.as_ref().ok_or(STALE)?),
        };
        if !owner.owns(state) {
            return Err(STALE);
        }
        Ok(owner)
    }

    fn owns(&self, state: &Inner) -> bool {
        if let Some(first) = &self.first {
            return first.current(self, state);
        }
        let (Some(runtime), Some(runner), Some(row)) =
            (&state.runtime, &state.runner, &state.session)
        else {
            return false;
        };
        !state.retired
            && !state.transitioning
            && !state.display_switching
            && self.runtime.ptr_eq(&Arc::downgrade(runtime))
            && self.runner.ptr_eq(&Arc::downgrade(runner))
            && self.target.mode == state.mode
            && self.target.matches(row)
            && self.target.chat.check(state, runtime).is_ok()
            && self.target.runner_matches(runtime, runner)
    }

    fn row(&self, runtime: &Runtime) -> Check<SessionRecord> {
        runtime
            .repository
            .get_session(self.session)
            .map_err(|_| STALE)?
            .filter(|row| self.target.matches(row))
            .ok_or(STALE)
    }

    fn idle(&self, state: &Inner, launching: bool) -> bool {
        !state.running.contains_key(&self.session)
            && !state
                .running
                .values()
                .any(|turn| turn.command_parent == Some(self.session))
            && (launching || !state.pending_turns.contains(&self.session))
            && !state
                .pending_handoffs
                .iter()
                .any(|(id, slot)| *id == self.session && slot.strong_count() > 0)
            && !state.auto_scheduled.contains(&self.session)
            && !state.pending_new_session
            && state.user_shell.is_none()
            && state.aside.is_none()
            && state.check_worktree_removal().is_ok()
    }

    fn active(&self, state: &Inner) -> Option<Uuid> {
        let job = state.running.get(&self.session)?;
        (job.goal.as_ref()?.phase.load(Ordering::Acquire) == RUNNING && !job.runner.is_cancelled())
            .then_some(job.id)
    }
}

enum Phase {
    Preparing,
    Reviewed(Box<Decision>),
    Launching,
}

pub(super) struct Ticket {
    owner: Arc<Owner>,
    phase: Phase,
}

impl Ticket {
    pub(super) fn reserved(&self) -> Option<Uuid> {
        self.owner.first.as_ref().map(|_| self.owner.session)
    }

    pub(super) fn document(&self) -> u64 {
        self.owner.window
    }

    pub(super) fn current(&self, state: &Inner) -> bool {
        self.owner.owns(state)
            && self
                .owner
                .idle(state, matches!(self.phase, Phase::Launching))
    }
}

enum Decision {
    Run(Box<Permit>),
    Clear(GoalStatus),
}

pub(super) struct Permit {
    owner: Arc<Owner>,
    pub(super) row: SessionRecord,
    review: GoalReview,
    rates: ReviewedRates,
    directory: WorkspaceDirectory,
    route: Route,
    rules: Vec<PermissionRule>,
    auth: Option<AuthRevision>,
}

fn store(runtime: &Runtime) -> EnvSecretStore {
    EnvSecretStore::from_paths(&runtime.loaded.paths)
}

fn auth(runtime: &Runtime, target: &Target) -> Check<Option<AuthRevision>> {
    Ok(runtime
        .loaded
        .auth_store()
        .load()
        .map_err(|_| PRIVATE)?
        .providers
        .get(&target.provider)
        .map(|entry| entry.revision()))
}

fn prepare(
    runtime: &Runtime,
    runner: &AgentRunner,
    owner: Arc<Owner>,
    action: Action,
    expected: Option<Uuid>,
) -> Check<(Preview, Decision)> {
    let row = owner.row(runtime)?;
    let store = store(runtime);
    let prior = GoalStatus::read(runtime, &store, &row)?;
    if prior.as_ref().map(|p| p.revision) != expected {
        return Err(STALE);
    }
    let model = &runner.config().model;
    let rates = ReviewedRates::new(&runtime.loaded.catalog, model);
    let preview = |action, objective: &str, max_checks| Preview {
        session_id: row.id,
        created_at: owner.first.as_ref().map(|_| row.created_at),
        review_id: owner.nonce,
        action,
        model: model.id.clone(),
        provider: model.provider.clone(),
        objective: objective.to_owned(),
        max_checks,
        rates,
    };
    let objective = match &action {
        Action::Set { objective } => Some(objective.as_str()),
        Action::Resume {} => None,
        Action::Clear {} => {
            let old = prior.ok_or(STALE)?;
            return Ok((preview("clear", &old.objective, 0), Decision::Clear(old)));
        }
    };
    let rules = owner
        .target
        .permission_for(runtime, AuxiliaryKind::Goal)
        .map_err(|_| DENIED)?;
    let auth = auth(runtime, &owner.target)?;
    let directory = WorkspaceDirectory::open(&runtime.workspace_root).map_err(|_| STALE)?;
    let route = Route::stored(runtime, &row).map_err(|_| STALE)?;
    if !route.matches_runner(&row, &owner.target.chat.agent, row.mode, runner) {
        return Err(STALE);
    }
    let review = GoalReview::prepare(runtime, &store, &row, runner, objective)?;
    if !external_text(review.objective()) || !runtime.can_forward_verbatim(review.objective()) {
        return Err(PRIVATE);
    }
    if review.model_id() != model.id || GoalStatus::read(runtime, &store, &row)? != prior {
        return Err(STALE);
    }
    let intent = if objective.is_none() {
        "resume"
    } else if review.replaces() {
        "replace"
    } else {
        "start"
    };
    let preview = preview(intent, review.objective(), review.max_checks());
    Ok((
        preview,
        Decision::Run(Box::new(Permit {
            owner,
            row,
            review,
            rates,
            directory,
            route,
            rules,
            auth,
        })),
    ))
}

pub(super) struct Launch {
    owner: Arc<Owner>,
    approved: Box<ApprovedGoal>,
    rules: Vec<PermissionRule>,
    directory: WorkspaceDirectory,
}

/// A cancel, reload or close can revoke a claim until the atomic append
/// starts. A page reload after that boundary preserves the accepted turn.
const WAITING: u8 = 0;
const COMMITTING: u8 = 1;
const RUNNING: u8 = 2;
const CANCELLED: u8 = 3;

pub(super) struct Marker {
    request: Uuid,
    window: u64,
    phase: AtomicU8,
}

impl Marker {
    pub(super) fn disconnect(&self, previous: u64, closing: bool) -> bool {
        (closing && self.window <= previous) || (self.window == previous && self.revoke())
    }

    fn revoke(&self) -> bool {
        self.phase
            .compare_exchange(WAITING, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

/// Preserve the native review and add just the owning document's lifetime
/// at the point where the runner requests persistence.
pub(super) struct Reviewed {
    marker: Arc<Marker>,
    app: Weak<AppRuntime>,
    turn: ApprovedGoal,
}

impl Reviewed {
    fn current_window(&self) -> bool {
        self.app
            .upgrade()
            .is_some_and(|app| app.review_window.load(Ordering::Acquire) == self.marker.window)
    }
}

impl TurnGoal for Reviewed {
    fn session_id(&self) -> Uuid {
        self.turn.session_id()
    }
    fn objective(&self) -> &str {
        self.turn.objective()
    }
    fn current(&self, runner: &AgentRunner) -> bool {
        let live = match self.marker.phase.load(Ordering::Acquire) {
            WAITING => self.current_window(),
            RUNNING => true,
            _ => false,
        };
        live && self.turn.current(runner)
    }
    fn append_prompt(&self, message: &opencode_core::Message) -> Result<(), AgentError> {
        if self
            .marker
            .phase
            .compare_exchange(WAITING, COMMITTING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
            || !self.current_window()
        {
            return Err(AgentError::Unsupported(STALE.to_owned()));
        }
        self.turn.append_prompt(message)
    }
    fn shareable(&self, text: &str) -> bool {
        self.turn.shareable(text)
    }
    fn save(&self, progress: GoalProgress) -> bool {
        self.turn.save(progress)
    }
}

pub(super) struct Armed {
    pub(super) first: Option<first::Adoption>,
    pub(super) approved: Box<Reviewed>,
    pub(super) marker: Arc<Marker>,
    pub(super) acknowledgement: oneshot::Receiver<()>,
}

impl Permit {
    pub(super) fn workspace(&self, key: &str) -> Option<std::path::PathBuf> {
        let display = self.owner.runtime.upgrade()?;
        let original = &display.loaded.paths.workspace_root;
        let physical = opencode_tui::runtime::canonicalize_workspace(original).ok()?;
        (self.directory.is_current()
            && display.workspace_root == physical
            && display.workspace_key == key)
            .then(|| original.clone())
    }

    pub(super) fn agent(&self) -> String {
        self.route.agent().to_owned()
    }

    fn objective(&self) -> &str {
        self.review.objective()
    }

    pub(super) fn matches(&self, app: &AppRuntime, state: &Inner, text: &str) -> bool {
        self.objective() == text && app.goal_ready(state, &self.owner).is_ok()
    }

    pub(super) async fn approve(
        self: Box<Self>,
        runtime: Arc<Runtime>,
        runner: Arc<AgentRunner>,
        agent: String,
    ) -> Check<Launch> {
        tokio::task::spawn_blocking(move || {
            let Self {
                owner,
                row,
                review,
                rates,
                directory,
                route,
                rules,
                auth: expected,
            } = *self;
            let target = &owner.target;
            if !directory.is_current()
                || !target.runner_matches(&runtime, &runner)
                || ReviewedRates::new(&runtime.loaded.catalog, &runner.config().model) != rates
                || target.chat.agent != agent
                || target
                    .permission_for(&runtime, AuxiliaryKind::Goal)
                    .map_err(|_| DENIED)?
                    != rules
                || Route::stored(&runtime, &row).map_err(|_| STALE)? != route
                || !route.matches_runner(&row, &agent, row.mode, &runner)
                || auth(&runtime, target)? != expected
                || !runtime.can_forward_verbatim(review.objective())
            {
                return Err(STALE);
            }
            let approved = Box::new(review.approve(&runtime, &store(&runtime), &row, &runner)?);
            Ok(Launch {
                owner,
                approved,
                rules,
                directory,
            })
        })
        .await
        .map_err(|_| STALE)?
    }
}

impl Launch {
    /// Recheck local ownership after building the actual turn runtime. The
    /// runner will still verify policy, prompt history and goal revision
    /// atomically before persistence. No UI receipt before that commit.
    pub(super) fn arm(
        self,
        app: &AppRuntime,
        state: &Inner,
        runtime: Arc<Runtime>,
        row: SessionRecord,
    ) -> Check<Armed> {
        app.goal_ready(state, &self.owner)?;
        let display = state.runtime.clone().ok_or(STALE)?;
        if !self.directory.is_current()
            || self
                .owner
                .target
                .permission_for(&display, AuxiliaryKind::Goal)
                .map_err(|_| DENIED)?
                != self.rules
        {
            return Err(STALE);
        }
        let marker = Arc::new(Marker {
            request: self.owner.request,
            window: self.owner.window,
            phase: AtomicU8::new(WAITING),
        });
        let committed = marker.clone();
        let (recorded, acknowledgement) = oneshot::channel();
        let first = self.owner.first.is_some();
        let text = self.approved.objective().to_owned();
        let approved = self.approved.on_commit(move |message| {
            committed.phase.store(RUNNING, Ordering::Release);
            display
                .snapshot_history
                .invalidate_redo(&display.snapshot_manager, row.id);
            if !first {
                announce_external_prompt(&runtime, &row, message.id, &text);
            }
            let _ = recorded.send(());
        });
        let reviewed = Reviewed {
            marker: marker.clone(),
            app: app.handle.clone(),
            turn: approved,
        };
        Ok(Armed {
            first: first.then_some(first::Adoption(self.owner)),
            approved: Box::new(reviewed),
            marker,
            acknowledgement,
        })
    }
}

impl AppRuntime {
    fn goal_ready(&self, state: &Inner, owner: &Arc<Owner>) -> Check<()> {
        if owner.first.as_ref().is_some_and(|first| !first.pristine())
            || self.review_window.load(Ordering::Acquire) != owner.window
            || !state
                .goal_review
                .as_ref()
                .is_some_and(|ticket| Arc::ptr_eq(&ticket.owner, owner) && ticket.current(state))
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
        Ok(())
    }

    pub(crate) async fn read_goal(&self, target: Target) -> Result<View, String> {
        let (owner, active, row) = {
            let state = self.inner.lock().await;
            let owner = Owner::capture(self, &state, target, Uuid::nil())?;
            let active = owner.active(&state);
            (owner, active, state.session.clone().ok_or(STALE)?)
        };
        let (owner, status) = tokio::task::spawn_blocking(move || {
            let runtime = owner.runtime.upgrade().ok_or(STALE)?;
            let status = GoalStatus::for_display(&runtime, &store(&runtime), &row)?;
            Ok::<_, &'static str>((owner, status))
        })
        .await
        .map_err(|_| STALE)??;
        let state = self.inner.lock().await;
        if self.review_window.load(Ordering::Acquire) != owner.window
            || !owner.owns(&state)
            || owner.active(&state) != active
        {
            return Err(STALE.into());
        }
        Ok(View {
            session_id: owner.session,
            created_at: owner.target.created_at,
            workspace: owner.target.chat.workspace,
            active_turn: active.filter(|_| status.as_ref().is_some_and(|goal| !goal.complete)),
            goal: status.map(Progress::from),
        })
    }

    pub(crate) async fn prepare_goal(&self, request: Request) -> Result<Preview, String> {
        let Request {
            request_id,
            target,
            expected_revision,
            action,
            context,
        } = request;
        context.check()?;
        if request_id.is_nil() {
            return Err(STALE.into());
        }
        let owner = {
            let mut state = self.inner.lock().await;
            let owner = Arc::new(match target {
                Destination::Chat(target) => Owner::capture(self, &state, target, request_id)?,
                Destination::Draft(draft) => {
                    if expected_revision.is_some() || !matches!(action, Action::Set { .. }) {
                        return Err(STALE.into());
                    }
                    Owner::reserve(self, &state, draft, request_id)?
                }
            });
            if !owner.idle(&state, false)
                || state
                    .goal_review
                    .as_ref()
                    .is_some_and(|ticket| matches!(ticket.phase, Phase::Launching))
            {
                return Err(BUSY.into());
            }
            state.goal_review = Some(Ticket {
                owner: owner.clone(),
                phase: Phase::Preparing,
            });
            if let Err(reason) = self.goal_ready(&state, &owner) {
                state.goal_review = None;
                return Err(reason.into());
            }
            owner
        };
        let ticket = owner.clone();
        let result = tokio::task::spawn_blocking(move || {
            let runtime = ticket.runtime.upgrade().ok_or(STALE)?;
            let runner = ticket.runner.upgrade().ok_or(STALE)?;
            prepare(&runtime, &runner, ticket, action, expected_revision)
        })
        .await
        .unwrap_or(Err(STALE));
        let mut state = self.inner.lock().await;
        let verified = self.goal_ready(&state, &owner).and(result);
        if !state
            .goal_review
            .as_ref()
            .is_some_and(|ticket| Arc::ptr_eq(&ticket.owner, &owner))
        {
            return Err(STALE.into());
        }
        match verified {
            Ok((preview, decision)) => {
                state.goal_review.as_mut().ok_or(STALE)?.phase =
                    Phase::Reviewed(Box::new(decision));
                Ok(preview)
            }
            Err(reason) => {
                state.goal_review = None;
                Err(reason.into())
            }
        }
    }

    pub(crate) async fn approve_goal(&self, approval: Approval) -> Result<Receipt, String> {
        let (permit, session_id) = {
            let mut state = self.inner.lock().await;
            let ticket = state
                .goal_review
                .as_ref()
                .filter(|ticket| {
                    ticket.owner.request == approval.request_id
                        && ticket.owner.nonce == approval.review_id
                        && matches!(ticket.phase, Phase::Reviewed(_))
                })
                .ok_or(STALE)?;
            let owner = ticket.owner.clone();
            let valid = self.goal_ready(&state, &owner);
            let Phase::Reviewed(decision) = state.goal_review.take().ok_or(STALE)?.phase else {
                return Err(STALE.into());
            };
            valid?;
            approval.context.check()?;
            if approval.target != owner.target {
                return Err(STALE.into());
            }
            let session_id = owner.session;
            match *decision {
                Decision::Clear(status) => {
                    let runtime = state.runtime.as_ref().ok_or(STALE)?;
                    let row = owner.row(runtime)?;
                    status.clear(runtime, &store(runtime), &row)?;
                    return Ok(Receipt {
                        session_id,
                        cleared: true,
                        created_workspace: None,
                    });
                }
                Decision::Run(permit) => {
                    state.goal_review = Some(Ticket {
                        owner,
                        phase: Phase::Launching,
                    });
                    (permit, session_id)
                }
            }
        };
        // Keep reservation cleanup independent of the webview's IPC future.
        let app = self.handle.upgrade().ok_or(STALE)?;
        tokio::spawn(async move {
            let prompt = permit.objective().to_owned();
            let owner = permit.owner.clone();
            let result = app
                .start_guarded_turn(
                    None,
                    Some(&prompt),
                    vec![],
                    None,
                    Some(DisplayedPrompt::Goal(permit)),
                    None,
                )
                .await;
            let mut state = app.inner.lock().await;
            if state
                .goal_review
                .as_ref()
                .is_some_and(|ticket| Arc::ptr_eq(&owner, &ticket.owner))
            {
                state.goal_review = None;
            }
            let launch = result.map_err(|_| STALE.to_owned())?;
            Ok(Receipt {
                session_id,
                created_workspace: launch.created_workspace,
                cleared: false,
            })
        })
        .await
        .map_err(|_| STALE.to_owned())?
    }

    pub(crate) async fn cancel_goal_review(&self, request_id: Uuid) -> bool {
        let mut state = self.inner.lock().await;
        if state
            .goal_review
            .as_ref()
            .is_some_and(|ticket| ticket.owner.request == request_id)
        {
            state.goal_review = None;
            return true;
        }
        state.running.values().any(|turn| {
            turn.goal
                .as_ref()
                .is_some_and(|marker| marker.request == request_id && marker.revoke())
        })
    }

    pub(crate) async fn pause_goal(&self, target: Target, turn: Uuid) -> Result<bool, String> {
        let action = {
            let state = self.inner.lock().await;
            let owner = Owner::capture(self, &state, target, Uuid::nil())?;
            if owner.active(&state) != Some(turn) {
                return Err(STALE.into());
            }
            PairedAction {
                chat: owner.target.chat,
                mode: owner.target.mode,
                turn: Some(turn),
            }
        };
        self.cancel_displayed_turn(Some(&action))
            .await
            .map_err(|_| STALE.to_owned())
    }
}
