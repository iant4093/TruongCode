//! User-reviewed handoffs between independent primary chats in this desktop.
//! A permit belongs to one running source and one reviewed destination. The
//! tool never owns the host, a detached scheduler or a destination transcript.
use super::{
    AgentMode, AgentRunner, AppRuntime, BackgroundShells, Inner, NewSession, ReasoningEffort,
    Runtime, SessionRecord, DEFAULT_AGENT_ID,
};
use opencode_core::{
    background_shells::{KillReason, ShellEntry},
    AgentEvent, ModelSpec, PermissionAction, ProviderSpec, Tool, ToolContext, ToolDefinition,
    ToolError, ToolOutput,
};
use opencode_integrations::{config::CustomAgentDefinition, env_secrets::EnvSecretStore};
use opencode_tui::runtime::{aside::Guard, ReviewedDirectory};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    sync::{Arc, OnceLock, Weak},
    time::Duration,
};
use uuid::Uuid;

mod current_move;
pub(super) use current_move::CurrentMove;
mod move_chat;
mod worktrees;

pub(super) const CHANGED: &str =
    "The reviewed chat, model, permissions or running work changed. No prompt was sent.";
const UNAVAILABLE: &str = "Choose another unarchived primary chat in the same workspace.";
const FORWARD: &str =
    "Cannot safely forward this text. Remove credentials and control characters before retrying.";
const WAIT: Duration = Duration::from_secs(90);

fn refused(message: &str) -> ToolError {
    ToolError::InvalidInput(message.into())
}
fn changed() -> ToolError {
    refused(CHANGED)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Create {
        title: Option<String>,
        directory: Option<String>,
        agent: Option<String>,
        model: Option<String>,
        prompt: Option<String>,
    },
    WorktreeList {},
    WorktreeCreate {
        name: String,
    },
    WorktreeRemove {
        name: String,
    },
    Move {
        session_id: Option<Uuid>,
        #[serde(default)]
        current: bool,
        name: String,
    },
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

fn clean(text: &str, max: usize, multiline: bool) -> bool {
    !text.trim().is_empty() && text.chars().count() <= max
        && !text.chars().any(|c| {
            (c.is_control() && !(multiline && matches!(c,'\n'|'\t')))
                || matches!(c,'\u{061c}'|'\u{200b}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}')
        })
}

impl Action {
    fn validate(&self, runtime: &Runtime) -> Result<(), ToolError> {
        let mut fields = vec![];
        match self {
            Self::Create {
                title,
                directory,
                agent,
                model,
                prompt,
            } => {
                for (field, limit, multiline) in [
                    (title, 120, false),
                    (directory, 1024, false),
                    (agent, 64, false),
                    (model, 256, false),
                    (prompt, 4096, true),
                ] {
                    if let Some(s) = field {
                        fields.push((s, limit, multiline));
                    }
                }
            }
            Self::WorktreeList {} => {}
            Self::WorktreeCreate { name }
            | Self::WorktreeRemove { name }
            | Self::Move { name, .. } => {
                if name.trim() != name || crate::worktrees::validate_worktree_name(name).is_err() {
                    return Err(refused(
                        "Use a short, portable worktree name without path separators.",
                    ));
                }
                fields.push((name, crate::worktrees::WORKTREE_NAME_MAX_CHARS, false));
            }
            Self::Rename { title, .. } => {
                if title.trim() != title {
                    return Err(refused(FORWARD));
                }
                fields.push((title, super::SESSION_TITLE_MAX_CHARS, false));
            }
            Self::Prompt { text, .. } => fields.push((text, 4096, true)),
            Self::Interrupt { .. } => {}
        }
        if fields.into_iter().any(|(s, limit, multiline)| {
            !clean(s, limit, multiline)
                || (multiline && !super::chat_window::external_text(s))
                || !runtime.can_forward_verbatim(s)
        }) {
            return Err(refused(FORWARD));
        }
        Ok(())
    }
}

/// A weak origin prevents a cancelled or replaced turn from completing a
/// previously approved operation, even when the same chat starts again.
#[derive(Clone)]
struct Origin {
    id: Uuid,
    runner: Weak<AgentRunner>,
    call: Weak<()>,
    credentials: Arc<Guard>,
    runtime: Arc<Runtime>,
}
impl Origin {
    fn capture(state: &Inner, ctx: &ToolContext, call: &Arc<()>) -> Result<Self, ToolError> {
        let turn = state.running.get(&ctx.session_id).ok_or_else(changed)?;
        let origin = Self {
            id: ctx.session_id,
            call: Arc::downgrade(call),
            credentials: Arc::new(Self::credentials(&turn.runtime)?),
            runner: Arc::downgrade(&turn.runner),
            runtime: turn.runtime.clone(),
        };
        if turn.runtime.workspace_root != ctx.workspace_root || !origin.current(state) {
            return Err(changed());
        }
        Ok(origin)
    }

    fn live(&self, state: &Inner) -> bool {
        self.call.strong_count() != 0
            && !state.retired
            && !state.transitioning
            && !state.display_switching
            && state
                .runtime
                .as_ref()
                .is_some_and(|active| active.workspace_root == self.runtime.workspace_root)
            && state.running.get(&self.id).is_some_and(|turn| {
                turn.command_parent.is_none()
                    && self.runner.ptr_eq(&Arc::downgrade(&turn.runner))
                    && !turn.runner.is_cancelled()
                    && turn.runner.mode() == AgentMode::Build
            })
    }

    fn current(&self, state: &Inner) -> bool {
        self.live(state) && self.authorized()
    }

    fn credentials(runtime: &Runtime) -> Result<Guard, ToolError> {
        Guard::new(runtime, &EnvSecretStore::from_paths(&runtime.loaded.paths))
            .map_err(|_| changed())
    }

    fn authorized(&self) -> bool {
        self.runtime.loaded.config.session_control
            && self.runtime.handoff_settings_current()
            && Self::credentials(&self.runtime).is_ok_and(|fresh| fresh == *self.credentials)
            && primary(&self.runtime, self.id).is_ok()
    }

    async fn approve(
        &self,
        ctx: &ToolContext,
        action: &str,
        description: String,
    ) -> Result<(), ToolError> {
        let workspace = &self.runtime.workspace_key;
        if !clean(workspace, 4096, false) {
            return Err(changed());
        }
        let description = format!("Workspace {workspace}\n{description}");
        if !self.runtime.can_forward_verbatim(&description) {
            return Err(refused(FORWARD));
        }
        ctx.check_permission_with_description(
            PermissionAction::Subagent,
            format!("session://{action}"),
            Some(description),
        )
        .await?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        Ok(())
    }
}

fn primary(runtime: &Runtime, id: Uuid) -> Result<SessionRecord, ToolError> {
    let repo = &runtime.repository;
    let row = repo
        .get_session(id)
        .map_err(|_| changed())?
        .ok_or_else(|| refused(UNAVAILABLE))?;
    if row.workspace_path != runtime.workspace_key
        || row.parent_id.is_some()
        || repo.session_archives().map_err(|_| changed())?.get(&id) == Some(&true)
    {
        return Err(refused(UNAVAILABLE));
    }
    Ok(row)
}

#[derive(PartialEq)]
pub(super) struct Route {
    agent: String,
    definition: Option<CustomAgentDefinition>,
    model: ModelSpec,
    provider: ProviderSpec,
    effort: Option<ReasoningEffort>,
}

impl Route {
    fn resolve(runtime: &Runtime, agent: &str, model_id: &str) -> Result<Self, ToolError> {
        let definition = if agent == DEFAULT_AGENT_ID {
            None
        } else {
            Some(
                runtime
                    .custom_primary_agent(agent)
                    .ok_or_else(changed)?
                    .definition
                    .clone(),
            )
        };
        let declared = definition.as_ref().and_then(|d| d.model.as_deref());
        let reviewed = declared
            .map(|id| runtime.command_model(id))
            .transpose()
            .map_err(|_| changed())?;
        let effective = reviewed
            .as_ref()
            .map_or(model_id, |choice| &choice.model.id);
        let selected = runtime
            .loaded
            .resolve_model(effective)
            .map_err(|_| changed())?;
        if !clean(agent, 64, false)
            || !clean(&selected.model.id, 256, false)
            || !clean(&selected.provider.id, 80, false)
            || runtime.loaded.catalog.model(model_id).is_none()
            || selected.model.retired_replacement.is_some()
        {
            return Err(changed());
        }
        Ok(Self {
            agent: agent.to_owned(),
            definition,
            model: selected.model.clone(),
            provider: selected.provider.clone(),
            effort: runtime.chat_effort(None, agent, selected.model),
        })
    }

    pub(super) fn stored(runtime: &Runtime, row: &SessionRecord) -> Result<Self, ToolError> {
        let agent = runtime
            .repository
            .get_session_agent(row.id)
            .map_err(|_| changed())?;
        let mut route = Self::resolve(
            runtime,
            agent.as_deref().unwrap_or(DEFAULT_AGENT_ID),
            &row.model_id,
        )?;
        route.effort = runtime.chat_effort(Some(row), &route.agent, &route.model);
        Ok(route)
    }

    pub(super) fn agent(&self) -> &str {
        &self.agent
    }
    pub(super) fn model(&self) -> &str {
        &self.model.id
    }

    pub(super) fn matches_runner(
        &self,
        row: &SessionRecord,
        agent: &str,
        mode: AgentMode,
        runner: &AgentRunner,
    ) -> bool {
        agent == self.agent
            && mode == row.mode
            && runner.mode() == mode
            && runner.config().model == self.model
            && runner.config().reasoning_effort == self.effort
            && runner.config().session_id == row.id
    }

    fn preview(&self, mode: AgentMode) -> String {
        format!(
            "Agent {} · {mode:?} · {}/{} · effort {}",
            self.agent,
            self.provider.id,
            self.model.id,
            self.effort.map_or("default", ReasoningEffort::as_str)
        )
    }
}

/// Revalidated before reserving the turn and again when its actual runtime
/// and exact provider are ready. No fallback model can consume this permit.
pub(super) struct Permit {
    pub(super) source_id: Uuid,
    origin: Origin,
    destination: SessionRecord,
    route: Route,
    directory: Option<String>,
    revision: Uuid,
}

impl Permit {
    pub(super) fn agent(&self) -> String {
        self.route.agent.clone()
    }

    pub(super) fn matches(
        &self,
        state: &Inner,
        runtime: &Runtime,
        row: Option<&SessionRecord>,
        text: &str,
    ) -> bool {
        let id = self.destination.id;
        self.origin.current(state)
            && runtime.loaded.config.session_control
            && runtime.workspace_root == self.origin.runtime.workspace_root
            && row == Some(&self.destination)
            && !state.running.contains_key(&id)
            && primary(runtime, id).is_ok_and(|current| current == self.destination)
            && Route::stored(runtime, &self.destination).is_ok_and(|route| route == self.route)
            && runtime
                .repository
                .session_directory(id, &runtime.workspace_key)
                .is_ok_and(|dir| dir == self.directory)
            && runtime.can_forward_verbatim(text)
            && runtime
                .repository
                .chat_window_review_matches(id, self.revision)
                .unwrap_or(false)
    }
    pub(super) fn revision(&self) -> Option<Uuid> {
        let runner = self.origin.runner.upgrade()?;
        (self.origin.authorized()
            && self.origin.call.strong_count() != 0
            && runner.mode() == AgentMode::Build
            && !runner.is_cancelled())
        .then_some(self.revision)
    }
    pub(super) fn matches_runner(
        &self,
        agent: &str,
        mode: AgentMode,
        runner: &AgentRunner,
    ) -> bool {
        self.route
            .matches_runner(&self.destination, agent, mode, runner)
    }
    async fn deliver(self, app: Arc<AppRuntime>, prompt: String) -> Result<ToolOutput, ToolError> {
        let id = self.destination.id;
        // Keep reservation cleanup alive if the calling provider is
        // cancelled while the destination's runtime is being built.
        tokio::spawn(async move {
            app.start_guarded_turn(
                Some(id),
                Some(&prompt),
                vec![],
                None,
                None,
                Some(super::ExplicitPrompt::Handoff(Box::new(self))),
            )
            .await
        })
        .await
        .map_err(|_| changed())?
        .map_err(|_| changed())?;
        Ok(ToolOutput::text(format!("Started a turn in chat {id}.")))
    }
}

pub(super) fn announce(
    runtime: &Runtime,
    row: &SessionRecord,
    source_session_id: Uuid,
    prompt: Option<(Uuid, &str)>,
) {
    runtime.events.publish(AgentEvent::SessionHandoff {
        session_id: row.id,
        source_session_id,
        title: row.title.clone(),
        workspace_path: row.workspace_path.clone(),
        mode: row.mode,
        model_id: row.model_id.clone(),
        created_at: row.created_at,
        message_id: prompt.map(|(id, _)| id),
        prompt: prompt.map(|(_, text)| text.to_owned()),
    });
}

pub(super) struct SessionTool(Weak<AppRuntime>);
impl SessionTool {
    pub(super) fn new(app: Weak<AppRuntime>) -> Self {
        Self(app)
    }
}

#[async_trait::async_trait]
impl Tool for SessionTool {
    fn name(&self) -> &str {
        "session_control"
    }
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name(),
            "Only at the user's explicit request, manage primary chats and managed Git worktrees here. worktree_list takes no parameters and returns approved names, branch, commit and status. worktree_create takes a short name and creates a checkout from the committed HEAD, without switching chats or running startup scripts. worktree_remove takes only a managed name. It removes a clean unused checkout and keeps its branch and commits. Move takes a managed worktree name and either session_id of another idle, non-displayed primary chat here or current true without session_id to request a move review for this chat after this turn. Its child chats move too. Old undo points, directories, effort overrides, worker names and completed shell logs are cleared. No files move. For current, finish this turn and wait for the user to confirm before doing destination work. Each action needs individual approval. Rename requires a short title and an optional session_id (omit for the current chat). Only prompt or interrupt other independent chats. Use subagent for ordinary delegation. Create accepts optional title, existing directory, agent, catalog model (ID or provider/ID with optional #variant or #default) and prompt. Prompt requires session_id and text, steers a running turn unless queue is true (wait up to 90 seconds). Interrupt stops the reviewed turn and its running jobs. Never forward credentials. No response is sent back automatically.",
            json!({"type":"object","additionalProperties":false,"required":["action"],"properties":{
                "action":{"type":"string","enum":["create","rename","move","prompt","interrupt","worktree_list","worktree_create","worktree_remove"]},
                "session_id":{"type":"string","format":"uuid"},
                "current":{"type":"boolean","description":"Move only. True to request a review for this chat after the turn. Omit session_id."},
                "title":{"type":"string","maxLength":super::SESSION_TITLE_MAX_CHARS},
                "name":{"type":"string","maxLength":crate::worktrees::WORKTREE_NAME_MAX_CHARS},
                "directory":{"type":"string","maxLength":1024},
                "agent":{"type":"string","maxLength":64},
                "model":{"type":"string","maxLength":256},
                "prompt":{"type":"string","maxLength":4096},
                "text":{"type":"string","maxLength":4096},
                "queue":{"type":"boolean"}
            }}))
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Subagent)
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        ctx.ensure_writable()?;
        let action: Action = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;
        let app = self.0.upgrade().ok_or_else(changed)?;
        // If the tool is dropped during runtime startup, its cleanup task
        // can still release the reservation, but cannot admit a new turn.
        let call = Arc::new(());
        let origin = {
            let state = app.inner.lock().await;
            Origin::capture(&state, ctx, &call)?
        };
        action.validate(&origin.runtime)?;
        match action {
            Action::Create {
                title,
                directory,
                agent,
                model,
                prompt,
            } => {
                let directory = match directory {
                    Some(input) => Some(ReviewedDirectory::review(ctx, &input).await?),
                    None => None,
                };
                let current_model = origin
                    .runner
                    .upgrade()
                    .ok_or_else(changed)?
                    .config()
                    .model
                    .id
                    .clone();
                let model = model.unwrap_or(current_model);
                let (agent, mode) = match agent.as_deref().unwrap_or(DEFAULT_AGENT_ID) {
                    "plan" => (DEFAULT_AGENT_ID, AgentMode::Plan),
                    "explore" => (DEFAULT_AGENT_ID, AgentMode::Explore),
                    agent => (agent, AgentMode::Build),
                };
                let choice = origin.runtime.handoff_model(agent, &model)?;
                let mut route = Route::resolve(&origin.runtime, agent, &choice.stored)?;
                if route.model != choice.effective {
                    return Err(changed());
                }
                route.effort = choice.effort;
                let new = NewSession::new(&origin.runtime.workspace_key, choice.stored)
                    .with_title(title.unwrap_or_else(|| {
                        // Explicitly created empty chats must survive pruning.
                        if prompt.is_none() {
                            "New handoff".into()
                        } else {
                            String::new()
                        }
                    }))
                    .with_mode(mode);
                create(app, origin, ctx, new, directory, route, prompt).await
            }
            Action::WorktreeList {} => worktrees::list(&app, &origin, ctx).await,
            Action::WorktreeCreate { name } => worktrees::create(&app, origin, ctx, name).await,
            Action::WorktreeRemove { name } => worktrees::remove(&app, origin, ctx, name).await,
            Action::Move {
                session_id,
                current,
                name,
            } => match (session_id, current) {
                (None, true) => current_move::execute(&app, origin, ctx, name).await,
                (Some(id), false) => move_chat::execute(&app, origin, ctx, id, name).await,
                _ => Err(ToolError::InvalidArguments(
                    "Invalid arguments: move requires exactly one of session_id or current=true."
                        .into(),
                )),
            },
            Action::Rename { session_id, title } => {
                rename(&app, &origin, ctx, session_id.unwrap_or(origin.id), title).await
            }
            Action::Prompt {
                session_id,
                text,
                queue,
            } => send(app, origin, ctx, session_id, text, queue).await,
            Action::Interrupt { session_id } => interrupt(&app, &origin, ctx, session_id).await,
        }
    }
}

async fn rename(
    app: &AppRuntime,
    origin: &Origin,
    ctx: &ToolContext,
    id: Uuid,
    title: String,
) -> Result<ToolOutput, ToolError> {
    let row = primary(&origin.runtime, id)?;
    let current = if row.title.is_empty() {
        Value::Null
    } else {
        if !clean(&row.title, super::SESSION_TITLE_MAX_CHARS, false)
            || row.title.trim() != row.title
            || !origin.runtime.can_forward_verbatim(&row.title)
        {
            return Err(refused(FORWARD));
        }
        json!(row.title)
    };
    if row.title == title {
        return Err(refused("The chat already has that title."));
    }
    // Quote both titles so punctuation and backslashes cannot change
    // the preview or masquerade as a separate line of instructions.
    let details = format!(
        "Rename chat {id}\nCurrent title: {current}\nNew title: {}",
        json!(title)
    );
    origin
        .approve(ctx, &format!("rename/{id}"), details.clone())
        .await?;
    let mut state = app.inner.lock().await;
    let stale = || refused("The reviewed chat changed. No title was updated.");
    if !origin.current(&state)
        || ctx.cancel.is_cancelled()
        || !origin.runtime.can_forward_verbatim(&details)
        || !origin.runtime.can_forward_verbatim(&title)
        || (!row.title.is_empty() && !origin.runtime.can_forward_verbatim(&row.title))
    {
        return Err(stale());
    }
    let updated = origin
        .runtime
        .repository
        .rename_reviewed_session(&row, &title)
        .map_err(|_| stale())?
        .ok_or_else(stale)?;
    let updated_at = updated.updated_at;
    if state
        .session
        .as_ref()
        .is_some_and(|displayed| displayed.id == id)
    {
        state.session = Some(updated);
    }
    origin.runtime.events.publish(AgentEvent::SessionUpdated {
        session_id: id,
        title: Some(title),
        updated_at,
    });
    Ok(ToolOutput::text(format!("Renamed chat {id}.")))
}

fn message(source: Uuid, text: &str) -> String {
    format!("[Forwarded from chat {source}. Respond here. Do not send a reply back unless asked.]\n\n{text}")
}

// Put the user-controlled payload last, below the action, model and destination.
fn preview(
    action: &str,
    source: Uuid,
    title: &str,
    route: &Route,
    mode: AgentMode,
    directory: &str,
    prompt: Option<&str>,
) -> String {
    let title = if clean(title, 120, false) {
        title
    } else {
        "Untitled"
    };
    let mut body = format!(
        "{action}\nFrom {source}\nChat “{title}”\n{}\nDirectory {directory}",
        route.preview(mode)
    );
    if let Some(text) = prompt {
        body.push_str("\nThis can incur model charges. Forward this message once?\n\n");
        body.push_str(text);
    }
    body
}

async fn create(
    app: Arc<AppRuntime>,
    origin: Origin,
    ctx: &ToolContext,
    new: NewSession,
    directory: Option<ReviewedDirectory>,
    route: Route,
    prompt: Option<String>,
) -> Result<ToolOutput, ToolError> {
    let relative = directory.as_ref().map(|d| d.relative().to_owned());
    let prompt = prompt.map(|p| message(origin.id, &p));
    let details = preview(
        "Create an independent chat in this workspace",
        origin.id,
        &new.title,
        &route,
        new.mode,
        relative.as_deref().unwrap_or("."),
        prompt.as_deref(),
    );
    origin.approve(ctx, "create", details.clone()).await?;
    let (row, initial) = {
        let state = app.inner.lock().await;
        if !origin.current(&state)
            || !origin.runtime.can_forward_verbatim(&details)
            || ctx.cancel.is_cancelled()
        {
            return Err(changed());
        }
        if let Some(d) = &directory {
            d.recheck(ctx)?;
        }
        let repo = &origin.runtime.repository;
        let agent = (route.agent != DEFAULT_AGENT_ID).then_some(route.agent.as_str());
        let row = if origin.runtime.loaded.config.project_effort {
            repo.create_session_with_settings(&new, agent, relative.as_deref())
        } else {
            repo.create_session_with_effort(
                &new,
                agent,
                relative.as_deref(),
                &route.model.id,
                route.effort,
            )
        }
        .map_err(|_| refused("Could not create the new chat."))?;
        let initial = if let Some(text) = prompt {
            // Check emptiness before announcing a newly created, named target.
            // A raced insert may be invisible in a text-only transcript.
            let revision = repo.review_empty_prompt(&row).ok().flatten().ok_or_else(|| {
                refused(&format!("Created chat {}, but could not confirm it was empty. Check the chat before retrying.", row.id))
            })?;
            Some((text, revision))
        } else {
            announce(&origin.runtime, &row, origin.id, None);
            None
        };
        (row, initial)
    };
    let id = row.id;
    if let Some((prompt, revision)) = initial {
        let permit = Permit {
            source_id: origin.id,
            origin,
            destination: row,
            route,
            directory: relative,
            revision,
        };
        return match permit.deliver(app, prompt).await {
            Ok(_)=>Ok(ToolOutput::text(format!("Created chat {id} and started its initial turn."))),
            Err(_)=>Err(refused(&format!("Created chat {id}, but could not start its initial turn. Check the chat before retrying."))),
        };
    }
    Ok(ToolOutput::text(format!("Created chat {id}.")))
}

struct Target {
    row: SessionRecord,
    route: Route,
    directory: Option<String>,
    active: Option<Arc<AgentRunner>>,
}

impl Target {
    fn capture(state: &Inner, origin: &Origin, id: Uuid) -> Result<Self, ToolError> {
        if id == origin.id
            || state.pending_turns.contains(&id)
            || state
                .running
                .values()
                .any(|turn| turn.command_parent == Some(id))
        {
            return Err(refused(UNAVAILABLE));
        }
        let runtime = &origin.runtime;
        let row = primary(runtime, id)?;
        let route = Route::stored(runtime, &row)?;
        let directory = runtime
            .repository
            .session_directory(id, &row.workspace_path)
            .map_err(|_| changed())?;
        if directory.as_ref().is_some_and(|d| !clean(d, 1024, false)) {
            return Err(changed());
        }
        let active = state.running.get(&id).map(|t| t.runner.clone());
        if active.as_ref().is_some_and(|runner| {
            runner.is_cancelled()
                || runner.mode() != row.mode
                || runner.config().model != route.model
                || runner.config().workspace_root != runtime.workspace_root
        }) {
            return Err(changed());
        }
        Ok(Self {
            row,
            route,
            directory,
            active,
        })
    }

    fn matches(&self, other: &Self) -> bool {
        let mut before = self.row.clone();
        // An active model may append text while its owner considers a request.
        // Never let those writes mask a rename, move, mode or route change.
        if self.active.is_some() {
            before.updated_at = other.row.updated_at;
        }
        before == other.row && self.route == other.route && self.directory == other.directory
    }

    fn describe(&self, origin: &Origin, action: &str, prompt: Option<&str>) -> String {
        preview(
            &format!("{action} {}", self.row.id),
            origin.id,
            &self.row.title,
            &self.route,
            self.row.mode,
            self.directory.as_deref().unwrap_or("."),
            prompt,
        )
    }
}

// Queued requests may observe genuine progress while their approved job
// runs. Seal its final revision on completion, before the host's state lock
// is released. Even a second turn that starts and finishes between two polls
// must invalidate the queued prompt.
pub(super) fn finish_queued_review(turn: &super::RunningTurn) {
    let Some(review) = turn.queued_review.upgrade() else {
        return;
    };
    if turn.runner.is_cancelled() {
        return;
    }
    let runtime = &turn.runtime;
    let Ok(row) = primary(runtime, turn.session_id) else {
        return;
    };
    if let Ok(Some(revision)) = runtime.repository.review_prompt(&row) {
        let _ = review.set(revision);
    }
}

async fn send(
    app: Arc<AppRuntime>,
    origin: Origin,
    ctx: &ToolContext,
    id: Uuid,
    text: String,
    queue: bool,
) -> Result<ToolOutput, ToolError> {
    let (target, review) = {
        let mut state = app.inner.lock().await;
        let target = Target::capture(&state, &origin, id)?;
        let review = match state.running.get_mut(&id) {
            Some(turn) if queue => {
                let wait = turn.queued_review.upgrade().unwrap_or_default();
                turn.queued_review = Arc::downgrade(&wait);
                Some(wait)
            }
            Some(_) => None, // live steering does not start another turn
            None => {
                let stamp = origin
                    .runtime
                    .repository
                    .review_prompt(&target.row)
                    .map_err(|_| changed())?
                    .ok_or_else(changed)?;
                Some(Arc::new(OnceLock::from(stamp)))
            }
        };
        state
            .pending_handoffs
            .retain(|(_, call)| call.strong_count() != 0);
        state.pending_handoffs.push((id, origin.call.clone()));
        (target, review)
    };
    let event = match (&target.active, queue) {
        (None, _) => "Start a new turn in chat",
        (Some(_), false) => "Steer the current turn in chat",
        (Some(_), true) => "Wait up to 90 seconds, then start a new turn in chat",
    };
    let prompt = message(origin.id, &text);
    let details = target.describe(&origin, event, Some(&prompt));
    origin
        .approve(ctx, &format!("prompt/{id}"), details.clone())
        .await?;

    let until = tokio::time::Instant::now() + WAIT;
    let reviewed = loop {
        let state = app.inner.lock().await;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let active = state.running.get(&id);
        if let Some(running) = active {
            if target
                .active
                .as_ref()
                .is_none_or(|original| !Arc::ptr_eq(&running.runner, original))
                || running.runner.is_cancelled()
            {
                return Err(changed());
            }
            if queue {
                drop(state);
                if tokio::time::Instant::now() >= until {
                    return Err(ToolError::Timeout(
                        "The other chat is still busy. No message was sent.".into(),
                    ));
                }
                tokio::select! {
                    _=ctx.cancel.cancelled()=>return Err(ToolError::Cancelled),
                    _=tokio::time::sleep(Duration::from_millis(150))=>continue,
                }
            }
        } else if target
            .active
            .as_ref()
            .is_some_and(|previous| !queue || previous.is_cancelled())
        {
            return Err(changed());
        }
        if !origin.current(&state) || !origin.runtime.can_forward_verbatim(&details) {
            return Err(changed());
        }
        let current = Target::capture(&state, &origin, id)?;
        if !target.matches(&current) {
            return Err(changed());
        }
        if let Some(running) = active {
            running
                .runner
                .steer(&prompt)
                .map_err(|_| refused("The running chat could not accept this steering message."))?;
            running
                .steered
                .store(true, std::sync::atomic::Ordering::Release);
            return Ok(ToolOutput::text(format!(
                "Queued steering for the current turn in chat {id}."
            )));
        }
        break current;
    };
    Permit {
        source_id: origin.id,
        origin,
        destination: reviewed.row,
        route: reviewed.route,
        directory: reviewed.directory,
        revision: review
            .and_then(|value| value.get().copied())
            .ok_or_else(changed)?,
    }
    .deliver(app, prompt)
    .await
}

struct Work {
    runners: Vec<Arc<AgentRunner>>,
    jobs: Vec<Arc<ShellEntry>>,
    ids: Vec<Uuid>,
}
impl Work {
    fn capture(state: &Inner, origin: &Origin, id: Uuid) -> Result<Self, ToolError> {
        if origin.id == id {
            return Err(refused(UNAVAILABLE));
        }
        // This is the explicitly reviewed whole-chat interrupt. Include
        // running commands, but never traverse a link into another project.
        let mut ids = vec![id];
        ids.extend(
            origin
                .runtime
                .repository
                .owned_worker_ids(id, &origin.runtime.workspace_key, &Default::default())
                .map_err(|_| changed())?,
        );
        if ids.contains(&origin.id) || ids.iter().any(|id| state.pending_turns.contains(id)) {
            return Err(changed());
        }
        let mut runners = vec![];
        let mut jobs = vec![];
        for id in &ids {
            if let Some(turn) = state.running.get(id) {
                if turn.runtime.workspace_root != origin.runtime.workspace_root
                    || turn.runner.is_cancelled()
                {
                    return Err(changed());
                }
                runners.push(turn.runner.clone());
            }
            jobs.extend(
                BackgroundShells::global()
                    .list(*id)
                    .into_iter()
                    .filter(|job| {
                        job.workspace_root() == origin.runtime.workspace_root
                            && job.status().is_running()
                            && job.kill_reason().is_none()
                    }),
            );
        }
        Ok(Self { runners, jobs, ids })
    }

    fn matches(&self, current: &Self) -> bool {
        self.ids == current.ids
            && self.runners.len() == current.runners.len()
            && self.jobs.len() == current.jobs.len()
            && current
                .runners
                .iter()
                .all(|r| self.runners.iter().any(|approved| Arc::ptr_eq(approved, r)))
            && current
                .jobs
                .iter()
                .all(|j| self.jobs.iter().any(|approved| Arc::ptr_eq(approved, j)))
    }
}

async fn interrupt(
    app: &AppRuntime,
    origin: &Origin,
    ctx: &ToolContext,
    id: Uuid,
) -> Result<ToolOutput, ToolError> {
    let (row, work) = {
        let state = app.inner.lock().await;
        let row = primary(&origin.runtime, id)?;
        let work = Work::capture(&state, origin, id)?;
        (row, work)
    };
    if work.runners.is_empty() && work.jobs.is_empty() {
        return Err(refused("There is no active work to interrupt."));
    }
    let title = if clean(&row.title, 120, false) {
        &row.title
    } else {
        "Untitled"
    };
    let details=format!("Interrupt chat “{title}” ({id}) and its workers?\nFrom {}\nStop {} active turn(s) and {} running background command(s). Changes already made will remain.",origin.id,work.runners.len(),work.jobs.len());
    origin
        .approve(ctx, &format!("interrupt/{id}"), details.clone())
        .await?;
    let state = app.inner.lock().await;
    let current = Work::capture(&state, origin, id)?;
    let current_row = primary(&origin.runtime, id)?;
    if !origin.current(&state)
        || !origin.runtime.can_forward_verbatim(&details)
        || row.title != current_row.title
        || row.created_at != current_row.created_at
        || !work.matches(&current)
        || ctx.cancel.is_cancelled()
    {
        return Err(changed());
    }
    for runner in &current.runners {
        runner.cancel();
    }
    let mut stopped = 0usize;
    for job in &current.jobs {
        if job.request_kill(KillReason::Killed) {
            // A killed shell must not auto-resume the chat we just stopped.
            job.claim_notice();
            stopped += 1;
        }
    }
    app.questions.cancel_for_sessions(&current.ids);
    app.secrets.cancel_for_sessions(&current.ids);
    Ok(ToolOutput::text(format!(
        "Requested cancellation in chat {id} for {} turn(s) and {stopped} background command(s).",
        current.runners.len()
    )))
}
