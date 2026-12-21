//! Full-screen terminal chat actions. The model can propose an operation.
//! The displayed host resolves it twice, around an individual user decision.
//! A parked host discards these requests without performing any action.

use super::{excerpt_host, Background, Host, Runtime, SessionRecord, TuiOptions};
use opencode_core::{
    permission::PermissionAction, AgentEvent, AgentMode, Tool, ToolContext, ToolDefinition,
    ToolError, ToolOutput,
};
use opencode_integrations::config::load_config;
use opencode_storage::repository::NewSession;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

#[path = "session_control/create.rs"]
mod create;
#[path = "session_control/current_move.rs"]
mod current_move;
pub(super) use current_move::CurrentMove;
#[path = "session_control/idle.rs"]
mod idle;
#[path = "session_control/live.rs"]
mod live;
#[path = "session_control/move_chat.rs"]
mod move_chat;
#[path = "session_control/queue.rs"]
mod queue;
pub(super) use queue::Handoff;
#[path = "session_control/remove.rs"]
mod remove;
#[path = "session_control/worktrees.rs"]
mod worktrees;

const STALE: &str = "The chat, project or permission changed. No action was taken.";
const PRIVATE: &str = "The proposed chat action cannot be shown safely.";
const TITLE_LIMIT: usize = 120;

fn stale() -> ToolError {
    ToolError::InvalidInput(STALE.into())
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Move {
        session_id: Option<Uuid>,
        #[serde(default)]
        current: bool,
        name: String,
    },
    WorktreeList {},
    WorktreeRemove {
        name: String,
    },
    WorktreeCreate {
        name: String,
    },
    Create(Box<create::Input>),
    Rename {
        session_id: Option<Uuid>,
        title: String,
    },
    Prompt {
        session_id: Uuid,
        text: String,
        #[serde(default)]
        queue: bool,
    },
    Interrupt {
        session_id: Uuid,
    },
}

#[derive(PartialEq)]
enum Dispatch {
    Rename,
    Create(Box<create::Selection>),
    Live(live::Work),
    Idle(idle::Start),
}

type Reply = oneshot::Sender<Result<ToolOutput, ToolError>>;

#[derive(PartialEq)]
struct Review {
    job: u64,
    owner_created_at: i64,
    action: Action,
    target: Option<SessionRecord>,
    dispatch: Dispatch,
    resource: String,
    description: String,
}

pub(super) struct Request {
    ctx: ToolContext,
    step: Step,
}

enum Step {
    CheckDirectory(String, oneshot::Sender<Result<(), ToolError>>),
    Removal(
        Arc<remove::Preview>,
        oneshot::Sender<Result<remove::Lease, ToolError>>,
    ),
    ReviewMove(
        Box<move_chat::Target>,
        oneshot::Sender<Result<move_chat::Review, ToolError>>,
    ),
    ApplyMove(Box<move_chat::Review>, Reply),
    CheckCurrent(
        Box<CurrentMove>,
        oneshot::Sender<Result<Box<CurrentMove>, ToolError>>,
    ),
    OfferCurrent(Box<CurrentMove>, Reply),
    Worktree(
        Option<Arc<worktrees::Preview>>,
        oneshot::Sender<Result<worktrees::Scope, ToolError>>,
    ),
    Prepare(Action, oneshot::Sender<Result<queue::Proposal, ToolError>>),
    Apply(Box<Review>, Reply),
}

impl Request {
    pub(super) fn handle(self, host: &mut Host) {
        match self.step {
            Step::CheckDirectory(value, tx) => {
                if !tx.is_closed() {
                    let _ = tx.send(create::check_directory(host, &self.ctx, &value));
                }
            }
            Step::Removal(preview, tx) => {
                if !tx.is_closed() {
                    let _ = tx.send(preview.verify(host, &self.ctx));
                }
            }
            Step::ReviewMove(target, tx) => {
                if !tx.is_closed() {
                    let _ = tx.send(target.preview(host, &self.ctx));
                }
            }
            Step::ApplyMove(review, tx) => {
                if !tx.is_closed() {
                    let _ = tx.send(review.apply(host, &self.ctx));
                }
            }
            Step::CheckCurrent(mut proposal, tx) => {
                if !tx.is_closed() {
                    let _ = tx.send(proposal.check(host, &self.ctx).map(|()| proposal));
                }
            }
            Step::OfferCurrent(mut proposal, tx) => {
                if !tx.is_closed() {
                    let result = proposal.check(host, &self.ctx).map(|()| {
                        ToolOutput::text("Requested a move review after this turn. The workspace is unchanged. Finish this turn and wait for the user to confirm before doing any work in the destination.")
                    });
                    let accepted = result.is_ok();
                    if tx.send(result).is_ok() && accepted {
                        host.proposed_move = Some(proposal);
                    }
                }
            }
            Step::Worktree(preview, tx) => {
                if !tx.is_closed() {
                    let _ = tx.send(worktrees::scope(host, &self.ctx, preview.as_deref()));
                }
            }
            Step::Prepare(action, tx) => {
                if !tx.is_closed() {
                    let _ = tx.send(queue::prepare(host, &self.ctx, action));
                }
            }
            Step::Apply(review, tx) => {
                if !tx.is_closed() {
                    apply(host, &self.ctx, *review, tx);
                }
            }
        }
    }
}

#[derive(Clone)]
struct SessionTool(mpsc::UnboundedSender<Background>);

pub(super) fn attach(
    runtime: &mut Runtime,
    options: &TuiOptions,
    tx: &mpsc::UnboundedSender<Background>,
) {
    runtime.terminal_session_tool = None;
    if options.mini_replay.is_none()
        && !options.mini_scrollback
        && runtime.loaded.config.terminal_session_control
    {
        runtime.terminal_session_tool = Some(Arc::new(SessionTool(tx.clone())));
    }
}

impl SessionTool {
    async fn exchange<T>(
        &self,
        ctx: &ToolContext,
        step: impl FnOnce(oneshot::Sender<Result<T, ToolError>>) -> Step,
    ) -> Result<T, ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let (tx, rx) = oneshot::channel();
        self.0
            .send(Background::SessionControl(Box::new(Request {
                ctx: ctx.clone(),
                step: step(tx),
            })))
            .map_err(|_| stale())?;
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
            result = rx => result.map_err(|_|stale())?,
        }
    }
}

#[async_trait::async_trait]
impl Tool for SessionTool {
    fn name(&self) -> &str {
        "session_control"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name(),
            "Only when the user asks, propose an action on a primary chat in this project. Create starts an empty chat unless prompt is supplied for a new paid turn in a separate tab. Optional fields are title, initial prompt, existing directory in this project, primary agent and model (catalog ID or provider/ID, optionally #variant or #default). Rename requires a title. Omit session_id for this chat, new chats and worktree actions. Prompt forwards text to another open tab without collecting its reply. It starts a new billed turn in an idle tab. In a running tab it steers immediately unless queue is true. Queue waits up to 90 seconds for that turn to finish successfully, then starts one new billed turn. Interrupt stops the reviewed tab's current turn, workers and active background commands. Both require its exact session_id. Use worktree_list for managed checkouts and worktree_create with a short name to create one at the current commit without startup scripts or switching chats. Use worktree_remove only on explicit request to remove a clean, unused checkout by name. Its branch and commits are kept. Move takes a managed worktree name. Specify another idle, unopened primary session_id, or set current true without session_id to propose moving this chat. For current, finish the turn and wait for the user to confirm before destination work. The chat and its children move together, leaving files in place and clearing local history and saved goals. Each action requires individual approval. Never include credentials.",
            json!({"type":"object","additionalProperties":false,"required":["action"],"properties":{
                "action":{"type":"string","enum":["create","rename","prompt","interrupt","worktree_list","worktree_create","worktree_remove","move"]},
                "session_id":{"type":"string","format":"uuid"},
                "current":{"type":"boolean","description":"Move only. True to request a review for this chat after the turn. Omit session_id."},
                "title":{"type":"string","minLength":1,"maxLength":TITLE_LIMIT},
                "prompt":{"type":"string","minLength":1,"maxLength":live::MAX_TEXT,"description":"Create only. Initial message for a new Build, Plan or custom primary tab with an available model."},
                "agent":{"type":"string","minLength":1,"maxLength":64,"description":"Create only. build, plan, explore or a configured primary agent."},
                "directory":{"type":"string","minLength":1,"maxLength":1024,"description":"Create only. Existing workspace folder, defaults to the current folder."},
                "model":{"type":"string","minLength":1,"maxLength":256},
                "name":{"type":"string","minLength":1,"description":"Managed checkout name, never a path. For worktree_create, worktree_remove and move."},
                "text":{"type":"string","minLength":1,"maxLength":live::MAX_TEXT},
                "queue":{"type":"boolean","description":"Prompt only. Wait for a running turn, then start a new one instead of steering."}
            }}))
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Subagent)
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        ctx.ensure_writable()?;
        // Never echo free-form input (including an invalid session ID) into the transcript.
        let mut action: Action = serde_json::from_value(args).map_err(|_| ToolError::InvalidArguments(
            "Invalid arguments: use an optional title, model, agent, directory and prompt for create, a short title for rename, session_id and text for prompt, session_id for interrupt, no arguments for worktree_list, a name for worktree_create or worktree_remove, or name and either session_id or current=true for move.".into()))?;
        match action {
            Action::Create(ref mut input) => input.resolve(self, ctx).await?,
            Action::Move {
                session_id,
                current,
                name,
            } => return match (session_id, current) {
                (None, true) => current_move::execute(self, ctx, name).await,
                (Some(id), false) => move_chat::execute(self, ctx, id, name).await,
                _ => Err(ToolError::InvalidArguments(
                    "Invalid arguments: move requires exactly one of session_id or current=true."
                        .into(),
                )),
            },
            Action::WorktreeList {} => return worktrees::execute(self, ctx, None).await,
            Action::WorktreeRemove { name } => return remove::execute(self, ctx, name).await,
            Action::WorktreeCreate { name } => {
                return worktrees::execute(self, ctx, Some(name)).await
            }
            _ => {}
        }
        let proposal = self
            .exchange(ctx, |reply| Step::Prepare(action, reply))
            .await?;
        let review = proposal.approve(ctx).await?;
        self.exchange(ctx, |reply| Step::Apply(Box::new(review), reply))
            .await
    }
}

fn safe_text(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.trim() == s
        && s.chars().count() <= max
        && !s.chars().any(|c| {
            c.is_control()
                || matches!(c,
            '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' |
            '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
}

fn primary(runtime: &Runtime, id: Uuid) -> Result<SessionRecord, ToolError> {
    let repo = &runtime.repository;
    let row = repo
        .get_session(id)
        .map_err(|_| stale())?
        .ok_or_else(stale)?;
    if row.parent_id.is_some()
        || row.workspace_path != runtime.workspace_key
        || repo
            .unarchived_session_owners(&[id], false)
            .map_err(|_| stale())?
            .is_empty()
    {
        return Err(stale());
    }
    Ok(row)
}

fn origin(host: &Host, ctx: &ToolContext) -> Result<(u64, SessionRecord), ToolError> {
    let runtime = &host.runtime;
    let job = host.active_job.ok_or_else(stale)?;
    let runner = host.active_parent(ctx.session_id).ok_or_else(stale)?;
    if host.state.live_tab_job != Some(job)
        || host.options.mini_replay.is_some()
        || host.options.mini_scrollback
        || host.quitting
        || runner.is_cancelled()
        || ctx.cancel.is_cancelled()
        || ctx.agent_mode != AgentMode::Build
        || runner.mode() != AgentMode::Build
        || !Arc::ptr_eq(
            &ctx.permission_requester,
            &runner.config().permission_requester,
        )
        || ctx.workspace_root != runtime.workspace_root
        || !runtime.loaded.config.terminal_session_control
        || !load_config(&runtime.loaded.paths).is_ok_and(|cfg| {
            cfg.terminal_session_control && cfg.permissions == runtime.loaded.config.permissions
        })
    {
        return Err(stale());
    }
    let owner = primary(runtime, ctx.session_id)?;
    if !host.tab_owner_matches(&owner)
        || !host
            .state
            .tabs
            .find(owner.id)
            .is_some_and(|tab| tab.owns(&owner))
    {
        return Err(stale());
    }
    Ok((job, owner))
}

fn prepare(host: &Host, ctx: &ToolContext, action: Action) -> Result<Review, ToolError> {
    let (job, owner) = origin(host, ctx)?;
    let runtime = &host.runtime;
    let protected =
        excerpt_host::reference_protection(runtime, &host.secret_store).map_err(|_| stale())?;
    let safe = |s: &str, limit| safe_text(s, limit) && !protected.contains(s);
    let workspace = &runtime.workspace_key;
    if !safe(workspace, 4096) {
        return Err(ToolError::InvalidInput(PRIVATE.into()));
    }
    let title = match &action {
        Action::WorktreeList {}
        | Action::WorktreeCreate { .. }
        | Action::WorktreeRemove { .. }
        | Action::Move { .. } => return Err(stale()),
        Action::Create(input) => return input.review(host, ctx, &owner, job, &protected),
        Action::Rename { title, .. } if safe(title, TITLE_LIMIT) => title,
        Action::Rename { .. } => return Err(ToolError::InvalidInput(PRIVATE.into())),
        Action::Prompt {
            session_id,
            text,
            queue: true,
        } => return idle::review(host, &owner, job, *session_id, text, &protected, true),
        Action::Prompt {
            session_id,
            text,
            queue: false,
        } => return live::review(host, &owner, job, *session_id, Some(text), &protected),
        Action::Interrupt { session_id } => {
            return live::review(host, &owner, job, *session_id, None, &protected)
        }
    };
    let Action::Rename { session_id, .. } = &action else {
        return Err(stale());
    };
    let id = session_id.unwrap_or(owner.id);
    let row = primary(runtime, id)?;
    if !row.title.is_empty() && !safe(&row.title, TITLE_LIMIT) {
        return Err(ToolError::InvalidInput(PRIVATE.into()));
    }
    if row.title == *title {
        return Err(ToolError::InvalidInput(
            "This chat already has that title.".into(),
        ));
    }
    let details = format!(
        "Rename chat {id}\nCurrent title: {}\nNew title: {}",
        json!(row.title),
        json!(title)
    );
    let description = format!("Workspace: {}\n{details}", json!(workspace));
    if protected.contains(&description) || !runtime.can_forward_verbatim(&description) {
        return Err(ToolError::InvalidInput(PRIVATE.into()));
    }
    Ok(Review {
        job,
        owner_created_at: owner.created_at,
        action,
        target: Some(row),
        dispatch: Dispatch::Rename,
        resource: format!("session://rename/{id}"),
        description,
    })
}

fn apply(host: &mut Host, ctx: &ToolContext, review: Review, reply: Reply) {
    if ctx.cancel.is_cancelled()
        || matches!(&review.action, Action::Prompt { session_id, queue: true, .. } if host.live_tabs.contains_key(session_id))
        || !prepare(host, ctx, review.action.clone()).is_ok_and(|current| current == review)
    {
        let _ = reply.send(Err(stale()));
        return;
    }
    let result = match review.dispatch {
        Dispatch::Live(work) => work.apply(host, &review.action, ctx),
        Dispatch::Idle(start) => {
            return start.launch(host, ctx, review.action, review.target, reply)
        }
        Dispatch::Rename => rename(host, review.action, review.target),
        Dispatch::Create(selection) => return selection.apply(host, ctx, reply),
    };
    let _ = reply.send(result);
}

fn rename(
    host: &Host,
    action: Action,
    target: Option<SessionRecord>,
) -> Result<ToolOutput, ToolError> {
    let (Action::Rename { title, .. }, Some(previous)) = (action, target) else {
        return Err(stale());
    };
    let runtime = &host.runtime;
    let row = runtime
        .repository
        .rename_reviewed_session(&previous, &title)
        .map_err(|_| stale())?
        .ok_or_else(stale)?;
    Ok(announce(runtime, &row, "Renamed"))
}

fn announce(runtime: &Runtime, row: &SessionRecord, verb: &str) -> ToolOutput {
    runtime.events.publish(AgentEvent::SessionUpdated {
        session_id: row.id,
        title: Some(row.title.clone()),
        updated_at: row.updated_at,
    });
    let mut output = ToolOutput::text(format!("{verb} chat {}.", row.id));
    output.metadata = json!({"session_id":row.id});
    output
}
