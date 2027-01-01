//! In-process desktop application runtime.
//!
//! [`AppRuntime`] owns one shared [`opencode_tui::runtime::Runtime`] for the
//! active workspace and wraps it in a small state machine that is safe to
//! drive from Tauri commands:
//!
//! * the active [`SessionRecord`], its `Arc<AgentRunner>` and the `busy` flag;
//! * the background `AgentEvent` bridge task;
//! * the effective [`AgentMode`] and the currently selected model;
//! * a clean startup error when config or auth is missing (the window still
//!   opens and `bootstrap` reports the actionable error instead of panicking).
//!
//! All provider, tool, permission, session, snapshot and accounting logic stays
//! in Rust: the frontend only calls the thin commands in [`crate::commands`].
//!
//! # Concurrency
//!
//! * One turn at a time per workspace: `send_prompt` refuses a second prompt
//!   while `busy` is set.
//! * `send_prompt` spawns the turn on the Tauri/Tokio runtime and returns
//!   immediately; completion clears `busy`. A cancelled runner has a spent
//!   cancellation token, so the next `send_prompt` rebuilds it from the same
//!   session and live mode.
//! * Lifecycle commands serialize transitions and display switches. Local
//!   project navigation requires an idle display. The workspace dialog can
//!   explicitly confirm cancellation of one particular displayed turn, after
//!   its destination runtime builds. Other sessions keep their own bridges.
//!   When a runtime is replaced, its bridge is stopped, the new receiver is
//!   subscribed before the new bridge is spawned, and the old runtime shuts
//!   down to reap its LSP/MCP children.
//! * `undo_snapshot` is refused while a turn is running.
//! * [`AppRuntime::shutdown`] cancels the active turn, stops the bridge and
//!   shuts down MCP/LSP children; the Tauri host calls it on `RunEvent::Exit`.
//!
//! No lock is held across a long-running `.await`: the state mutex is only
//! held for short bookkeeping sections, and the rebuild/shutdown waits happen
//! after it has been released.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use opencode_core::agent::{validate_model_attachments, AgentRunner};
use opencode_core::background_shells::{
    BackgroundCompletionEvent, BackgroundShells, BACKGROUND_RESUME_DEBOUNCE,
};
use opencode_core::event::TurnStopReason;
use opencode_core::message::{Message, MessagePart, Role};
use opencode_core::mode::AgentMode;
use opencode_core::model::ModelSpec;
use opencode_core::normalize_path;
use opencode_core::permission::engine::PermissionMode;
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionEffect, PermissionRequest, PermissionRule,
    PermissionScope,
};
use opencode_core::provider::ReasoningEffort;
use opencode_integrations::config::{
    apply_websearch_provider, catalog_for, delete_custom_agent as delete_custom_agent_file,
    delete_custom_skill as delete_custom_skill_file, load_config, load_custom_agent_manager,
    load_custom_agents, load_custom_commands, load_custom_skill_manager, load_model_catalog,
    read_websearch_provider, save_custom_agent as save_custom_agent_file,
    save_custom_command as save_custom_command_file, save_custom_skill as save_custom_skill_file,
    validate_command_agent, validate_command_model, ConfigError, ConfigPaths, ConfigScope,
    CustomAgentDefinition, CustomAgentInput, CustomAgentToolPolicy, CustomCommandInput,
    CustomSkillInput, ResolvedModel, WebsearchProviderSetting,
};
use opencode_integrations::env_secrets::{
    EnvSecretScope, EnvSecretStore, MAX_ENV_SECRETS_PER_SCOPE,
};
use opencode_integrations::mcp::{
    revoke_stored_tokens, McpAuthState, McpAuthStatus, McpCatalogChangeKind, McpManager,
    McpOAuthFlow, McpPromptInfo, McpPromptRole, McpServerConfig, McpServerOutcome, McpTransport,
    OAuthBrowserOpener, OAuthTokenStore, StoredServerAuth, REVOCATION_TIMEOUT,
};
use opencode_storage::history::HistoryError;
use opencode_storage::repository::{NewSession, SessionRecord, SqliteRepository};
use opencode_storage::review::SessionReview;
use opencode_storage::snapshots::GitSnapshotManager;
use opencode_tui::runtime::{
    canonicalize_workspace, catalog_route_current, config_paths,
    test_websearch as run_websearch_test, CommandModel, CommandModelError, Runtime, RuntimeError,
    RuntimeOptions, WebsearchPreference, WEBSEARCH_EXA_API_KEY_ENV, WEBSEARCH_TAVILY_API_KEY_ENV,
};
use opencode_tui::tui::completions::{collect_commands, list_workspace_files, MAX_WORKSPACE_FILES};
use opencode_tui::tui::{redo_last_snapshot, undo_last_snapshot, UndoError};
use tokio::sync::Mutex;

pub(crate) mod account_settings;
mod agent_labels;
mod agent_model;
#[cfg(test)]
mod approval_tests;
pub(crate) mod aside;
mod chat_image;
pub(crate) mod chat_recording;
pub(crate) mod chat_window;
mod compaction;
pub(crate) mod default_agent;
mod draft_picks;
mod file_copy;
pub(crate) mod file_outline;
mod file_reference;
mod file_search;
pub(crate) mod fork;
pub(crate) mod goal;
pub(crate) mod jobs;
mod language_servers;
pub(crate) mod markdown_export;
pub(crate) mod opencode_export;
pub(crate) mod opencode_settings;
mod paired_question;
mod permission_feedback;
mod picker_owner;
pub use picker_owner::PickerTarget;
mod submission;
pub(crate) use permission_feedback::ReviewedDecline;
pub(crate) mod permission_settings;
pub(crate) mod project_approvals;
pub(crate) mod queued_files;
pub(crate) mod recording_export;
mod reload;
pub(crate) mod steering;
pub use draft_picks::DraftSelection;
pub(crate) mod local_context;
pub(crate) mod mcp_apps;
pub(crate) mod mcp_auth_review;
pub(crate) mod mcp_import;
pub(crate) mod mcp_mentions;
pub(crate) mod mcp_skills;
pub(crate) mod mention_context;
pub(crate) mod model_setup;
mod move_review;
pub(crate) mod provider_models;
pub(crate) mod provider_profiles;
pub(crate) mod request_draft;
pub(crate) mod review_export;
pub(crate) mod rewind;
mod session_control;
mod session_delete;
pub(crate) mod session_imports;
pub(crate) mod session_load;
pub(crate) use session_delete::SessionDeleteRequest;
pub(crate) mod stats;
mod task_replay;
mod terminal_launch;
pub(crate) use terminal_launch::terminal_stamp;
pub(crate) mod workers;
mod worktree_create;
pub(crate) mod worktree_open;
pub use worktree_open::Listing as ReviewedWorktrees;
mod worktree_removal;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::attachments::{context::validate_prompt, AttachmentInput};
use crate::bridge::{
    spawn_event_bridge, BridgeHandle, EventSink, PendingPermissions, PermissionCaptureSink,
};
use crate::dto::{
    project_name, reasoning_variants, CommandOverridesDto, ComposerCommand, ComposerMcpPrompt,
    ComposerMcpPromptArgument, ComposerMenu, ComposerSkill, ContextPolicyDto, CustomAgentInputDto,
    CustomAgentSettingDto, CustomCommandInputDto, CustomSkillInputDto, EnvSecretDto,
    EnvSecretInputDto, EnvSecretsOverview, HomeOverview, HomePage, HomePageAnchor, HomeSessionDto,
    McpAuthStatusDto, McpPromptMessageDto, McpPromptResultDto, MessageDto, ModelDto,
    MoveTargetGroup, MoveTargetKind, MoveTargetLocation, MoveTargets, ProjectDto,
    ReasoningVariantDto, SendPromptResult, SessionDetail, SessionDto, SessionExport,
    SettingsOverview, SteerPromptResult, UndoResult, WebsearchTestHitDto, WebsearchTestResultDto,
    WorkspaceSnapshot,
};
use crate::export_file::write_session_export_file;
use crate::mcp_auth::{McpAuthChangedEvent, McpAuthEventSink};
use crate::mcp_auth::{McpCatalogChangedEvent, McpCatalogEventKind};
use crate::questions::{
    parse_question_id, PendingQuestion, QuestionAnswerInput, QuestionBroker, QuestionError,
    QuestionResolved,
};
use crate::secret_requests::{
    parse_secret_request_id, parse_secret_scope, PendingSecretRequest, SecretRequestBroker,
    SecretRequestResolved,
};
use crate::settings::{
    apply_auto_resume, apply_general_model, apply_mcp_server, apply_subagent_model,
    apply_title_model, attach_custom_agents, auto_resume_setting, build_settings_overview,
    custom_agent_rows, custom_command_settings, custom_skill_rows, general_model_setting,
    remove_mcp_server, set_mcp_server_enabled, subagent_model_setting, title_model_setting,
    validate_general_model, validate_subagent_model, LocalFeature, McpServerInput,
};
use crate::setup::{
    apply_onboarding_config, build_setup_info, persist_default_model,
    prepare_custom_provider_from_source, read_custom_catalog, read_global_config,
    read_global_config_with_source, serialize_global_config, validate_api_key,
    validate_provider_model, validate_workspace, verify_setup_route, CustomProviderInput,
    ModelConfigEdit, SetupFailure, SetupInfo, CUSTOM_LOCAL_KEY_PLACEHOLDER, SETUP_ROUTE_CHANGED,
};
use crate::updater::UpdateLockGuard;
use crate::workspace_watch::{
    WorkspaceFilesEventSink, WorkspaceWatchStatus, WorkspaceWatcher, IGNORED_DIR_NAMES,
    MAX_CHANGED_PATHS, WATCH_DEBOUNCE_MS, WATCH_MAX_BATCH_MS,
};
use crate::worktrees::{WorktreeList, WorktreeSettings};
use opencode_tui::tui::commit_preference_change;

/// The chat or unsent draft that owned the model, agent or effort picker.
/// The effective model includes any primary agent override.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffortTarget {
    pub session_id: Option<Uuid>,
    pub workspace: String,
    pub agent: String,
    pub model: String,
}

/// Explicitly adopt the displayed fallback for this chat only. An older
/// picker sending the same model without this receipt remains a no-op.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelFallback {
    pub created_at: i64,
    pub saved_model: String,
    pub provider: String,
}

/// A manual summary may send the entire transcript to a provider. Match
/// both the underlying session and any effective primary agent override.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactTarget {
    pub chat: EffortTarget,
    pub created_at: i64,
    pub session_model: String,
    pub mode: AgentMode,
}

impl CompactTarget {
    fn matches(&self, state: &Inner, runtime: &Runtime, session: &SessionRecord) -> bool {
        self.created_at == session.created_at
            && self.session_model == session.model_id
            && self.mode == state.mode
            && self.chat.ensure_idle(state).is_ok()
            && self.chat.check(state, runtime).is_ok()
            && state.reviewed_primary(runtime).is_some()
    }
}

/// Expected destination of a direct send or queued follow-up. The destination
/// comes from the composer, never from whichever chat now has this id.
/// It can only narrow an existing send route, never select a new one.
#[derive(serde::Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum QueueTarget {
    Draft {
        workspace: String,
    },
    Chat {
        session_id: Uuid,
        workspace: String,
        created_at: i64,
    },
}

impl QueueTarget {
    fn matches(&self, runtime: &Runtime, existing: Option<&SessionRecord>) -> bool {
        match (self, existing) {
            (Self::Draft { workspace }, None) => {
                !workspace.is_empty() && workspace == &runtime.workspace_key
            }
            (
                Self::Chat {
                    session_id,
                    workspace,
                    created_at,
                },
                Some(row),
            ) => {
                !workspace.is_empty()
                    && row.id == *session_id
                    && row.parent_id.is_none()
                    && row.workspace_path == *workspace
                    && row.created_at == *created_at
            }
            _ => false,
        }
    }
}

const QUEUE_CHANGED: &str =
    "The queued message belongs to a different chat or project. Review it before sending.";
const PROMPT_DESTINATION_CHANGED: &str =
    "The displayed chat or project changed. Check the destination before sending again.";

/// Admission constraints on a send. A queued follow-up may also name
/// the expected owner of an explicit hidden destination.
enum DisplayedPrompt {
    Queue(QueueTarget),
    QueuedFiles(Box<queued_files::Permit>),
    Direct(QueueTarget, Option<crate::dto::FastTarget>),
    Goal(Box<goal::Permit>),
    Fast(crate::dto::FastTarget),
    Paired(EffortTarget, AgentMode),
    AppMessage(Box<mcp_apps::review::Permit>),
}

/// Non-displayed turns for which the submitter saw one exact destination.
/// A chat window never carries an agent's cross-session permission.
enum ExplicitPrompt {
    Handoff(Box<session_control::Permit>),
    Window(Box<chat_window::WindowPermit>),
}

impl ExplicitPrompt {
    fn agent(&self) -> String {
        match self {
            Self::Handoff(p) => p.agent(),
            Self::Window(p) => p.agent(),
        }
    }
    fn matches(
        &self,
        state: &Inner,
        runtime: &Runtime,
        row: Option<&SessionRecord>,
        text: &str,
    ) -> bool {
        match self {
            Self::Handoff(p) => p.matches(state, runtime, row, text),
            Self::Window(p) => p.matches(state, runtime, row, text),
        }
    }
    fn matches_runner(&self, agent: &str, mode: AgentMode, runner: &AgentRunner) -> bool {
        match self {
            Self::Handoff(p) => p.matches_runner(agent, mode, runner),
            Self::Window(p) => p.matches_runner(agent, mode, runner),
        }
    }

    // This callback runs after replay has loaded. Check the submitter again,
    // then compare and append under one write transaction. Only a durable
    // prompt can produce a receipt, even on a late SQLite failure.
    fn commit(
        &self,
        runtime: &Runtime,
        row: &SessionRecord,
        message: &opencode_core::Message,
        text: &str,
        runner: &AgentRunner,
    ) -> Result<(), opencode_core::agent::AgentError> {
        let revision = match self {
            Self::Handoff(p) => p.revision(),
            Self::Window(p) => p.revision(),
        };
        if runner.is_cancelled()
            || !revision.is_some_and(|stamp| {
                matches!(
                    runtime
                        .repository
                        .append_reviewed_prompt(row, stamp, message),
                    Ok(true)
                )
            })
        {
            return Err(opencode_core::agent::AgentError::Storage(
                session_control::CHANGED.into(),
            ));
        }
        match self {
            Self::Handoff(p) => {
                session_control::announce(runtime, row, p.source_id, Some((message.id, text)))
            }
            Self::Window(_) => announce_external_prompt(runtime, row, message.id, text),
        }
        Ok(())
    }
}

fn announce_external_prompt(runtime: &Runtime, row: &SessionRecord, message_id: Uuid, text: &str) {
    runtime
        .events
        .publish(opencode_core::event::AgentEvent::ExternalPrompt {
            session_id: row.id,
            message_id,
            workspace_path: row.workspace_path.clone(),
            text: text.to_owned(),
        });
}

pub(crate) const PAIRED_PROMPT_CHANGED: &str =
    "The active chat changed. Check the project, chat, agent, model and mode before sending again.";

pub(crate) const PAIRED_ACTION_CHANGED: &str =
    "The active chat changed or the turn ended. Check the desktop before trying again.";

/// The chat and exact active turn a paired page displayed. A second turn
/// in the same session must never inherit a delayed Stop or mode change.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairedAction {
    pub chat: EffortTarget,
    pub mode: AgentMode,
    pub turn: Option<Uuid>,
}

impl PairedAction {
    fn matches(&self, state: &Inner, runtime: &Runtime) -> bool {
        !state.display_switching
            && !state.transitioning
            // Pending turns have no token yet and cannot be controlled.
            && state.busy == self.turn.is_some()
            && state.displayed_turn_id() == self.turn
            && !self.chat.session_id.is_some_and(|id| {
                // A separate command under this chat is not the visible turn.
                state.running.values().any(|turn| turn.command_parent == Some(id))
            })
            && self.chat.owns_paired_prompt(self.mode, state, runtime)
    }
}

const EFFORT_CHANGED: &str = "The chat changed. Choose the reasoning effort again.";
const EFFORT_BUSY: &str = "Finish the running turn before changing reasoning effort.";

impl EffortTarget {
    fn current(state: &Inner, runtime: &Runtime, model: String) -> Self {
        Self {
            session_id: state.session.as_ref().map(|row| row.id),
            workspace: runtime.workspace_key.clone(),
            agent: state.agent.clone(),
            model,
        }
    }

    fn check(&self, state: &Inner, runtime: &Runtime) -> Result<(), String> {
        let model = runtime.effective_model_for_agent(&state.agent);
        if Self::current(state, runtime, model.id) != *self {
            return Err("The chat changed. Choose the model or agent again.".to_owned());
        }
        Ok(())
    }

    /// A second window can change the stored mode, model or primary while
    /// this window still displays the old selector. Drafts have no stored row.
    fn check_picker(&self, state: &Inner, runtime: &Runtime) -> Result<(), String> {
        self.check(state, runtime)?;
        if self.session_id.is_some() && state.reviewed_primary(runtime).is_none() {
            return Err(DISPLAY_CHANGED.to_owned());
        }
        Ok(())
    }

    fn owns_paired_prompt(&self, mode: AgentMode, state: &Inner, runtime: &Runtime) -> bool {
        state.mode == mode
            && self.check(state, runtime).is_ok()
            && state.session.as_ref().is_none_or(|session| {
                session.parent_id.is_none()
                    && session.workspace_path == self.workspace
                    && session.mode == mode
                    && runtime.repository.get_session(session.id).is_ok_and(|row| {
                        row.is_some_and(|row| {
                            row.parent_id.is_none()
                                && row.workspace_path == self.workspace
                                && row.mode == mode
                                && row.model_id == session.model_id
                        })
                    })
                    && runtime
                        .repository
                        .get_session_agent(session.id)
                        .is_ok_and(|id| id.as_deref().unwrap_or(DEFAULT_AGENT_ID) == self.agent)
            })
    }

    fn ensure_idle(&self, state: &Inner) -> Result<(), String> {
        if state.pending_new_session
            || self.session_id.is_some_and(|id| {
                state.session_turn_busy(id)
                    || state
                        .running
                        .values()
                        .any(|turn| turn.command_parent == Some(id))
            })
        {
            return Err(EFFORT_BUSY.to_owned());
        }
        Ok(())
    }
}

/// A saved picker slot. Bind to the chat or draft that issued the request so
/// a late shortcut cannot update a different workspace, model or provider.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelPresetInput {
    pub workspace: String,
    pub session_id: Option<Uuid>,
    pub provider: String,
    pub effort: String,
}

impl ModelPresetInput {
    fn validate(
        &self,
        runtime: &Runtime,
        model_id: &str,
    ) -> Result<Option<ReasoningEffort>, String> {
        let model = runtime
            .loaded
            .catalog
            .model(model_id)
            .filter(|model| model.provider == self.provider)
            .ok_or_else(|| "This model preset is no longer in the catalog.".to_owned())?;
        let effort = parse_reasoning_effort_arg(Some(&self.effort))?;
        if self.effort != effort.map_or("default", ReasoningEffort::as_str)
            || effort.is_some_and(|value| !model.reasoning_efforts().contains(&value))
        {
            return Err("This reasoning effort is unavailable. Save the preset again.".to_owned());
        }
        Ok(effort)
    }
}

/// Environment variable that overrides the workspace opened at startup.
///
/// When unset the startup workspace is the process current directory (unless
/// it is a filesystem root or a Windows shortcut's system or installation
/// directory, in which case the user's home directory is used).
/// A workspace can always be changed later with the `open_workspace` command.
pub const WORKSPACE_ENV_VAR: &str = "TRUONGCODE_WORKSPACE";

/// Upper bound on waiting for a cancelled turn to finish during a runtime
/// rebuild or shutdown. A turn that does not wind down in time is aborted.
const TURN_JOIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum number of recent top-level sessions returned by `home_overview`.
pub const HOME_SESSION_LIMIT: usize = 200;

/// Maximum length (Unicode scalar values) accepted by `rename_session`.
pub const SESSION_TITLE_MAX_CHARS: usize = 120;

/// The exact chat and original title shown when reviewing a rename or requesting a suggestion.
#[derive(PartialEq, Eq, serde::Deserialize)]
pub struct TitleTarget {
    pub session_id: Uuid,
    /// Supplied by current desktop builds. Earlier clients reviewed just the ID, workspace and title.
    #[serde(default)]
    pub created_at: Option<i64>,
    pub workspace: String,
    pub title: String,
}

impl TitleTarget {
    // Match the complete saved request, including its original part order.
    // A user-channel report, mixed checkpoint or hidden tool response is
    // never a title prompt, even when followed by a real question.
    fn permits_source(&self, runtime: &Runtime, owner: &SessionRecord, source: &Message) -> bool {
        if source.session_id != self.session_id || source.role != Role::User {
            return false;
        }
        let safe = source.parts.iter().all(|part| match part {
            MessagePart::Text { text } => {
                !opencode_core::agent::starts_with_background_result(text)
                    && runtime.can_forward_verbatim(text)
            }
            MessagePart::Image { name, .. }
            | MessagePart::Document { name, .. }
            | MessagePart::Recording { name, .. } => name
                .as_deref()
                .is_none_or(|name| runtime.can_forward_verbatim(name)),
            _ => false,
        });
        safe && runtime
            .repository
            .read_user_request(
                &self.workspace,
                owner.id,
                owner.created_at,
                source.id,
                source.created_at,
            )
            .is_ok_and(|request| request.is_some_and(|row| row.message() == source))
    }

    fn check(&self, state: &Inner) -> Result<SessionRecord, String> {
        let changed = || "The chat changed. Request a new title suggestion.".to_owned();
        let runtime = state.runtime.as_ref().ok_or_else(changed)?;
        require_primary(state.session.as_ref())?;
        if state.retired
            || state.transitioning
            || state.display_switching
            || state.session.as_ref().map(|s| s.id) != Some(self.session_id)
            || runtime.workspace_key != self.workspace
        {
            return Err(changed());
        }
        if state.pending_new_session
            || state.session_turn_busy(self.session_id)
            || state
                .running
                .values()
                .any(|t| t.command_parent == Some(self.session_id))
        {
            return Err("Finish the running turn before generating a title.".to_owned());
        }
        state
            .reviewed_primary(runtime)
            .filter(|row| {
                row.title == self.title
                    && self
                        .created_at
                        .is_none_or(|created| row.created_at == created)
            })
            .ok_or_else(changed)
    }
}

/// T65: default primary agent id — the built-in agentic **Build** agent.
pub const DEFAULT_AGENT_ID: &str = "build";
/// T65: clean refusal from `set_agent` while a turn is running (idle-only:
/// switching rebuilds the active runner and never cancels a turn).
pub const AGENT_BUSY_ERROR: &str = "Finish the running turn before switching agents.";
/// T65: refusal for selecting a custom agent in a read-only Explore session.
pub const AGENT_EXPLORE_ERROR: &str =
    "Custom agents cannot be selected in a read-only Explore session.";

/// T89: clean refusal when the session being moved (or a descendant that would
/// cascade with it) has a running/starting turn. Unrelated turns keep running.
pub const MOVE_SESSION_BUSY_ERROR: &str = "Turn is running. Stop it first, then move the session.";
/// T89: clean refusal when the chosen target is the session's current workspace.
pub const MOVE_SESSION_SAME_WORKSPACE_ERROR: &str = "Session is already in this workspace.";
/// T89: clean refusal when no target was supplied at all.
pub const MOVE_SESSION_EMPTY_TARGET_ERROR: &str =
    "Choose a workspace or worktree to move the session to.";

/// Options used to build (and rebuild) the in-process runtime.
///
/// Production uses [`DesktopOptions::default`]: environment-derived config
/// paths, the default snapshot state root, and the startup workspace from
/// [`WORKSPACE_ENV_VAR`] / the current directory. Tests inject explicit config
/// paths, a workspace and a state root so they never touch the real home
/// directory.
#[derive(Clone, Default)]
pub struct DesktopOptions {
    /// Explicit workspace root; `None` resolves [`WORKSPACE_ENV_VAR`] or the
    /// current directory.
    pub workspace_root: Option<PathBuf>,
    /// Optional model id override (`--model` equivalent); `None` uses the
    /// configured model for the active mode.
    pub model: Option<String>,
    /// Initial agent mode for new sessions (default [`AgentMode::Build`]).
    pub mode: AgentMode,
    /// Explicit config/auth paths for tests and embedders.
    pub paths: Option<ConfigPaths>,
    /// Explicit snapshot state root for tests and embedders.
    pub state_root: Option<PathBuf>,
    /// T38: the in-app browser manager, attached so `build_runtime` can
    /// register the browser agent tools against it. `None` in tests and
    /// embedders without a desktop window (the tools are simply absent).
    pub browser: Option<Arc<crate::browser::BrowserManager>>,
    /// T43: the pending-question broker, attached so `build_runtime` can
    /// register the desktop-only `question` tool against it. `AppRuntime::start`
    /// always installs one (the caller may pass a broker with a Tauri/recording
    /// event sink); `None` in a raw `build_runtime` call means no question tool.
    pub questions: Option<Arc<QuestionBroker>>,
    /// T111: the pending-secret-request broker, attached so `build_runtime` can
    /// register the desktop-only `request_secret` tool against it. `AppRuntime::start`
    /// always installs one (the caller may pass a broker with a Tauri/recording
    /// event sink); `None` in a raw `build_runtime` call means no request_secret tool.
    pub secrets: Option<Arc<SecretRequestBroker>>,
    /// T67: destination for `mcp-auth-changed` events (the Tauri sink emits to
    /// the `main` webview; tests record in memory; `None` = no events, the
    /// overview still reflects the state).
    pub mcp_auth_sink: Option<Arc<dyn McpAuthEventSink>>,
    /// T67: browser opener used by interactive MCP sign-in. `None` = the
    /// system browser (`open` / `xdg-open` / `cmd /C start`); tests inject an
    /// opener that captures the authorization URL and drives the callback.
    pub oauth_opener: Option<OAuthBrowserOpener>,
    /// T105: destination for `workspace-files-changed` events. Production
    /// passes the Tauri main-webview sink; tests record in memory. `None`
    /// means no watcher is started (the T83 stat poll and manual refresh keep
    /// working), so embedders/tests opt in explicitly.
    pub workspace_watch_sink: Option<Arc<dyn WorkspaceFilesEventSink>>,
}

impl DesktopOptions {
    /// Options for an explicit workspace root and environment-derived paths.
    pub fn for_workspace(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: Some(workspace_root.into()),
            ..Self::default()
        }
    }

    /// Override the initial model id.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// Set the initial agent mode.
    pub fn with_mode(mut self, mode: AgentMode) -> Self {
        self.mode = mode;
        self
    }

    /// Use explicit config/auth paths instead of environment-derived ones.
    pub fn with_paths(mut self, paths: ConfigPaths) -> Self {
        self.paths = Some(paths);
        self
    }

    /// Use an explicit snapshot state root instead of `XDG_STATE_HOME`.
    pub fn with_state_root(mut self, state_root: impl Into<PathBuf>) -> Self {
        self.state_root = Some(state_root.into());
        self
    }

    /// T38: attach the in-app browser manager so the runtime advertises the
    /// browser agent tools (they operate on the live child webview).
    pub fn with_browser(mut self, browser: Arc<crate::browser::BrowserManager>) -> Self {
        self.browser = Some(browser);
        self
    }

    /// T43: attach the pending-question broker so the runtime advertises the
    /// desktop-only `question` tool and the host can answer pending questions.
    pub fn with_questions(mut self, questions: Arc<QuestionBroker>) -> Self {
        self.questions = Some(questions);
        self
    }

    /// T111: attach the pending-secret-request broker so the runtime advertises
    /// the desktop-only `request_secret` tool and the host can answer it.
    pub fn with_secret_requests(mut self, secrets: Arc<SecretRequestBroker>) -> Self {
        self.secrets = Some(secrets);
        self
    }

    /// T67: attach the `mcp-auth-changed` event sink (production: the Tauri
    /// main-webview sink; tests: a recording sink).
    pub fn with_mcp_auth_sink(mut self, sink: Arc<dyn McpAuthEventSink>) -> Self {
        self.mcp_auth_sink = Some(sink);
        self
    }

    /// T67: override the browser opener used by MCP OAuth sign-in (tests only;
    /// production leaves it `None` so the system browser opens).
    pub fn with_oauth_opener(mut self, opener: OAuthBrowserOpener) -> Self {
        self.oauth_opener = Some(opener);
        self
    }

    /// T105: attach the `workspace-files-changed` event sink and enable the
    /// active-workspace filesystem watcher (production: the Tauri main-webview
    /// sink; tests: a recording sink).
    pub fn with_workspace_watch_sink(mut self, sink: Arc<dyn WorkspaceFilesEventSink>) -> Self {
        self.workspace_watch_sink = Some(sink);
        self
    }
}

/// A Files-to-Review request references one entry from the active status
/// listing. The use of a separate optional argument keeps standalone Review
/// and its existing cross-workspace use unchanged.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilesReviewTarget {
    expected_workspace: String,
    status_ticket: Uuid,
    path: String,
}

struct FilesScope {
    status_request: Uuid,
    changes: Option<Arc<HashMap<String, String>>>,
    listing: Arc<crate::workspace_files::TreeOwner>,
    inventory: Option<Arc<crate::workspace_files::Inventory>>,
    session: Option<Uuid>,
    agent: String,
}

impl FilesScope {
    fn owns(&self, state: &Inner) -> bool {
        self.session == state.session.as_ref().map(|s| s.id) && self.agent == state.agent
    }
}

struct FilesReviewGuard {
    runtime: Arc<Runtime>,
    runner: Option<Arc<AgentRunner>>,
    session: Option<(Uuid, i64)>,
    listing: Arc<crate::workspace_files::TreeOwner>,
    inventory: Option<Arc<crate::workspace_files::Inventory>>,
    changes: Arc<HashMap<String, String>>,
}

impl FilesReviewGuard {
    fn capture(state: &Inner, target: &FilesReviewTarget, session: Option<Uuid>) -> Option<Self> {
        let display = state.runtime.as_ref()?;
        let scope = state.tree_owner.as_ref()?;
        if display.workspace_key != target.expected_workspace
            || state.session.as_ref().map(|s| s.id) != session
            || !state.tree_is_current(display, state.runner.as_ref(), target.status_ticket)
        {
            return None;
        }
        let changes = scope.changes.as_ref()?;
        if !changes.contains_key(&target.path) {
            return None;
        }
        Some(Self {
            runtime: display.clone(),
            runner: state.runner.clone(),
            session: state.session.as_ref().map(|s| (s.id, s.created_at)),
            listing: scope.listing.clone(),
            inventory: scope.inventory.clone(),
            changes: changes.clone(),
        })
    }

    fn owns(&self, state: &Inner) -> bool {
        state.tree_is_current(&self.runtime, self.runner.as_ref(), self.listing.ticket)
            && state.session.as_ref().map(|s| (s.id, s.created_at)) == self.session
            && state
                .tree_owner
                .as_ref()
                .and_then(|s| s.changes.as_ref())
                .is_some_and(|latest| Arc::ptr_eq(latest, &self.changes))
    }

    // The CLI can move a session without touching the active desktop runtime.
    fn session_is_current(&self) -> bool {
        self.session.is_none_or(|(id, created)| {
            self.runtime
                .repository
                .get_session(id)
                .ok()
                .flatten()
                .is_some_and(|s| {
                    s.workspace_path == self.runtime.workspace_key && s.created_at == created
                })
        })
    }
}

/// Mutable state guarded by one short-lived Tokio mutex.
struct Inner {
    #[cfg(test)]
    review_read_hook: Option<Box<dyn FnOnce() + Send + Sync>>,
    #[cfg(test)]
    after_turn_build: Option<Box<dyn FnOnce() + Send + Sync>>,
    #[cfg(test)]
    before_prompt_write: Option<Box<dyn FnOnce() + Send + Sync>>,
    #[cfg(test)]
    after_import_commit: Option<Box<dyn FnOnce(Uuid) + Send + Sync>>,
    review_export: review_export::Slot,
    tree_owner: Option<FilesScope>,
    outlines: file_outline::Tickets,
    copies: file_copy::Tickets,
    image_copy: std::sync::Weak<file_outline::Owner>,
    rewind: Option<rewind::Slot>,
    fork_review: Option<fork::Slot>,
    turn_redo: Option<rewind::TurnSlot>,
    tree_inventory: Option<Arc<crate::workspace_files::Inventory>>,
    tree_inventory_request: Uuid,
    context_picker: std::sync::Weak<local_context::Owner>,
    mention_context: Option<mention_context::Review>,
    reference_management: Option<local_context::Management>,
    request_draft: std::sync::Weak<request_draft::Owner>,
    mcp_preview: Option<mcp_apps::Lease>,
    settings_import: opencode_settings::Slot,
    mcp_import_review: Option<mcp_import::Review>,
    mcp_auth_reviews: BTreeMap<String, mcp_auth_review::Review>,
    mcp_auth_document: u64,
    mcp_skill_reviews: BTreeMap<String, mcp_skills::Review>,
    mcp_mention_review: Option<mcp_mentions::Review>,
    permission_review: Option<permission_settings::Review>,
    primary_review: Option<default_agent::Review>,
    profile_review: Option<account_settings::Review>,
    project_approvals: project_approvals::Slot,
    pending_import: Option<session_imports::Review>,
    aside: Option<aside::Slot>,
    aside_history: Option<aside::Conversation>,
    model_setup: model_setup::Slot,
    goal_review: Option<goal::Ticket>,
    queued_files: Option<queued_files::Slot>,
    stats: Option<Box<stats::View>>,
    worker_review: Option<workers::Review>,
    move_slot: move_review::MoveSlot,
    delete_reviews: session_delete::DeleteReviews,
    proposed_move: Option<session_control::CurrentMove>,
    draft_effort: Option<draft_picks::DraftEffort>,
    open_in_root: Option<String>,
    // Kept through same-project chat/model changes, retired on navigation.
    terminal_visit: Arc<()>,
    runtime: Option<Arc<Runtime>>,
    /// Displayed session (may differ from the running turn's session, T56).
    session: Option<SessionRecord>,
    /// Runner for the displayed session. While the displayed session is the
    /// running session this is the running runner; while another session is
    /// displayed it is a freshly built idle runner for that session.
    runner: Option<Arc<AgentRunner>>,
    /// T70: per-session running turns. Every turn owns its runner, a
    /// dedicated runtime + event bridge, and its agent/model/mode context, so
    /// sessions can run concurrently across models and workspaces. `busy` and
    /// `running_session_id` below are derived summaries (see
    /// `sync_running_summary`); the registry is the source of truth.
    running: BTreeMap<Uuid, RunningTurn>,
    // Per-host clock for Working. A later turn in the same session goes
    // to the end, even across system clock changes and simultaneous sends.
    last_start_order: u64,
    issued_steers: steering::Issued,
    /// T70: join handles for running turn tasks. A task removes its own entry
    /// when it settles; transitions/shutdown take handles they join.
    turn_tasks: BTreeMap<Uuid, JoinHandle<()>>,
    /// T70: detached grace tasks that retire finished turns' runtimes/bridges
    /// after a short title window (runtime title streaming is detached from
    /// `run_turn`). Shutdown joins them so their runtimes are reaped.
    retiring_tasks: Vec<JoinHandle<()>>,
    /// T70: sessions whose send is currently building its turn runtime (the
    /// per-session busy check and the cap count these reservations).
    pending_turns: BTreeSet<Uuid>,
    /// Weak lifetimes include cross-chat sends reviewing or waiting on a
    /// prior turn. They cannot keep a cancelled tool or its runner alive.
    pending_handoffs: Vec<(Uuid, std::sync::Weak<()>)>,
    /// T70: an on-demand new-session send (no session id yet) is building.
    pending_new_session: bool,
    /// A first goal may have a runner before its first prompt commits.
    pending_new_goal: Option<Uuid>,
    /// T70: legacy single-session running id. When the displayed session is
    /// busy this is the displayed session id; otherwise it is the first
    /// running/pending session (stable order), else `None`. New callers use
    /// `running_session_ids`.
    running_session_id: Option<Uuid>,
    /// T70: `true` when the **displayed** session has a running (or starting)
    /// turn. Sessions running in the background do not set this.
    busy: bool,
    transitioning: bool,
    /// Owned by the worker running Git. IPC cancellation cannot release
    /// the reservation before that worker finishes.
    removing_worktree: std::sync::Weak<()>,
    /// Only rows returned by the desktop Worktrees commands.
    displayed_worktrees: HashMap<String, crate::worktrees::WorktreeInfo>,
    worktree_review: Option<worktree_open::Review>,
    worktree_creation: Option<worktree_create::Review>,
    /// An explicit user command has its own runner, never the chat runner.
    user_shell: Option<(LocalShell, AgentRunner)>,
    /// T64: a display-runtime build/install for view-while-running is in
    /// progress (serializes display switches without cancelling the turn).
    display_switching: bool,
    mode: AgentMode,
    /// T65: selected primary agent for the active session (or the pending
    /// selection for the next session created on send): `"build"` or a loaded
    /// custom primary agent's name. Mirrors the persisted `session_agents` row.
    agent: String,
    bridge: Option<BridgeHandle>,
    startup_error: Option<String>,
    retired: bool,
    /// T67: desktop-only auth overrides (`pending`, `error` from a sign-in
    /// attempt, or `authorized` between token save and runtime reconnect).
    /// The live `needs_auth`/`authorized`/`none` state comes from the MCP
    /// manager; these override it in the settings overview when present.
    mcp_auth_overrides: BTreeMap<String, McpAuthStatus>,
    /// T67: per-server sign-in generation. `start_mcp_oauth` increments it; a
    /// flow task only writes tokens when the generation still matches, so
    /// `sign_out_mcp` (which increments it) always wins a race with a pending
    /// browser sign-in.
    mcp_auth_generations: BTreeMap<String, u64>,
    /// T90: background-shell auto-resume toggle, mirrored from the global
    /// config key `auto_resume` (default `true`) and updated immediately by
    /// [`AppRuntime::set_auto_resume`] without rebuilding the runtime.
    auto_resume: bool,
    /// T90: sessions with a debounce task scheduled (or an auto-resume start
    /// being built). At most one scheduled attempt per session; cleared when
    /// the attempt commits, fails or is superseded.
    auto_scheduled: BTreeSet<Uuid>,
    /// T90: sessions whose currently running turn was started automatically to
    /// deliver background-shell completion notices. Cleared when the turn
    /// settles; used by diagnostics/tests and to keep `finish_running_turn`
    /// state consistent.
    auto_resumed: BTreeSet<Uuid>,
}

impl Inner {
    // Match the same engines as manual replies, by request ID. A nested
    // agent may prompt under its own session ID on its parent's engine.
    fn prompt_pending(&self, id: Uuid) -> bool {
        !self.retired
            && self
                .runtime
                .iter()
                .chain(self.running.values().map(|turn| &turn.runtime))
                .any(|runtime| runtime.permission_engine.is_prompt_pending(id))
    }

    /// Remember the physical directory at installation, before the first
    /// menu opens. Replacing a directory need not change its path.
    fn replace_runtime(&mut self, runtime: Arc<Runtime>) -> Option<Arc<Runtime>> {
        self.model_setup = model_setup::Slot::default();
        self.worktree_review = None;
        self.worktree_creation = None;
        self.primary_review = None;
        self.profile_review = None;
        self.mcp_auth_reviews.clear();
        self.mcp_auth_overrides.clear();
        self.mcp_skill_reviews.clear();
        self.mcp_mention_review = None;
        let root = crate::file_identity::stamp(&runtime.workspace_root, true, true);
        if self.open_in_root != root
            || self
                .runtime
                .as_ref()
                .is_none_or(|old| old.workspace_root != runtime.workspace_root)
        {
            self.terminal_visit = Arc::new(());
        }
        self.open_in_root = root;
        self.runtime.replace(runtime)
    }

    fn open_in_runtime(&self, expected: &str) -> Option<&Arc<Runtime>> {
        self.runtime.as_ref().filter(|runtime| {
            !self.retired
                && !self.transitioning
                && !self.display_switching
                && !expected.is_empty()
                && runtime.workspace_key == expected
        })
    }

    fn new(mode: AgentMode) -> Self {
        Self {
            #[cfg(test)]
            review_read_hook: None,
            #[cfg(test)]
            after_turn_build: None,
            #[cfg(test)]
            before_prompt_write: None,
            #[cfg(test)]
            after_import_commit: None,
            review_export: Default::default(),
            tree_owner: None,
            outlines: Default::default(),
            copies: Default::default(),
            image_copy: std::sync::Weak::new(),
            rewind: None,
            fork_review: None,
            turn_redo: None,
            tree_inventory: None,
            tree_inventory_request: Uuid::nil(),
            context_picker: std::sync::Weak::new(),
            mention_context: None,
            reference_management: None,
            request_draft: std::sync::Weak::new(),
            mcp_preview: None,
            settings_import: Default::default(),
            mcp_import_review: None,
            mcp_auth_reviews: BTreeMap::new(),
            mcp_auth_document: 0,
            mcp_skill_reviews: BTreeMap::new(),
            mcp_mention_review: None,
            permission_review: None,
            primary_review: None,
            profile_review: None,
            project_approvals: Default::default(),
            pending_import: None,
            aside: None,
            aside_history: None,
            model_setup: model_setup::Slot::default(),
            goal_review: None,
            queued_files: None,
            stats: None,
            worker_review: None,
            move_slot: move_review::MoveSlot::default(),
            delete_reviews: session_delete::DeleteReviews::default(),
            proposed_move: None,
            draft_effort: None,
            open_in_root: None,
            terminal_visit: Arc::new(()),
            runtime: None,
            session: None,
            runner: None,
            running: BTreeMap::new(),
            last_start_order: 0,
            issued_steers: steering::Issued::default(),
            turn_tasks: BTreeMap::new(),
            retiring_tasks: Vec::new(),
            pending_turns: BTreeSet::new(),
            pending_handoffs: Vec::new(),
            pending_new_session: false,
            pending_new_goal: None,
            running_session_id: None,
            busy: false,
            transitioning: false,
            removing_worktree: std::sync::Weak::new(),
            displayed_worktrees: HashMap::new(),
            worktree_review: None,
            worktree_creation: None,
            user_shell: None,
            display_switching: false,
            mode,
            agent: DEFAULT_AGENT_ID.to_owned(),
            bridge: None,
            startup_error: None,
            retired: false,
            mcp_auth_overrides: BTreeMap::new(),
            mcp_auth_generations: BTreeMap::new(),
            auto_resume: true,
            auto_scheduled: BTreeSet::new(),
            auto_resumed: BTreeSet::new(),
        }
    }

    fn tree_is_current(
        &self,
        display: &Arc<Runtime>,
        runner: Option<&Arc<AgentRunner>>,
        ticket: Uuid,
    ) -> bool {
        !self.retired
            && !self.transitioning
            && !self.display_switching
            && self
                .runtime
                .as_ref()
                .is_some_and(|r| Arc::ptr_eq(r, display))
            && self.tree_owner.as_ref().is_some_and(|scope| {
                scope.listing.ticket == ticket
                    && scope.owns(self)
                    && scope
                        .inventory
                        .as_ref()
                        .is_none_or(|i| i.matches(self.tree_inventory.as_deref(), display))
            })
            && self
                .session
                .as_ref()
                .is_none_or(|s| s.workspace_path == display.workspace_key)
            && match (runner, self.runner.as_ref()) {
                (Some(a), Some(b)) => {
                    Arc::ptr_eq(a, b) && a.config().workspace_root == display.workspace_root
                }
                (None, None) => true,
                _ => false,
            }
    }

    /// T70: recompute the derived `busy` / `running_session_id` summary from
    /// the per-session registry and the displayed session. Call after any
    /// change to `running`, `pending_turns`, `pending_new_session` or `session`.
    fn sync_running_summary(&mut self) {
        self.revoke_stale_turn_redo();
        if self
            .queued_files
            .as_ref()
            .is_some_and(|slot| !slot.current(self))
        {
            self.queued_files = None;
        }
        if self
            .worktree_review
            .as_ref()
            .is_some_and(|review| !review.current(self))
        {
            self.worktree_review = None;
        }
        if self
            .worktree_creation
            .as_ref()
            .is_some_and(|review| !review.current(self))
        {
            self.worktree_creation = None;
        }
        if self
            .mcp_import_review
            .as_ref()
            .is_some_and(|review| !review.current(self))
        {
            self.mcp_import_review = None;
        }
        if self
            .fork_review
            .as_ref()
            .is_some_and(|slot| !slot.current(self))
        {
            self.fork_review = None;
        }
        if self.rewind.as_ref().is_some_and(|slot| !slot.current(self)) {
            self.rewind = None;
        }
        if self
            .image_copy
            .upgrade()
            .is_some_and(|copy| !copy.matches(self))
        {
            self.image_copy = std::sync::Weak::new();
        }
        if !self.copies.current(self) {
            self.copies = Default::default();
        }
        if !self.outlines.current(self) {
            self.outlines = Default::default();
        }
        if self
            .tree_owner
            .as_ref()
            .is_some_and(|scope| !scope.owns(self))
        {
            self.tree_owner = None;
        }
        if self
            .request_draft
            .upgrade()
            .is_some_and(|read| !read.owns(self))
        {
            self.request_draft = std::sync::Weak::new();
        }
        if self
            .pending_import
            .as_ref()
            .is_some_and(|review| !review.current(self))
        {
            self.pending_import = None;
        }
        if self
            .mention_context
            .as_ref()
            .is_some_and(|review| !review.current(self))
        {
            self.mention_context = None;
        }
        if let Some(owner) = self.context_picker.upgrade() {
            if !owner.owns(self) {
                owner.invalidate();
            }
        }
        if self
            .reference_management
            .as_ref()
            .is_some_and(|review| !review.owns(self))
        {
            self.reference_management = None;
        }
        if self
            .mcp_preview
            .as_ref()
            .is_some_and(|lease| !lease.owns(self))
        {
            self.mcp_preview = None;
        }
        if self
            .goal_review
            .as_ref()
            .is_some_and(|ticket| !ticket.current(self))
        {
            self.goal_review = None;
        }
        if self
            .proposed_move
            .as_ref()
            .is_some_and(|proposal| !proposal.owns(self))
        {
            self.proposed_move = None;
        }
        if self
            .aside_history
            .as_ref()
            .is_some_and(|history| !history.owns(self))
        {
            self.forget_aside();
        }
        if self.aside.as_ref().is_some_and(|slot| !slot.owns(self)) {
            self.aside = None;
        }
        if self.stats.as_ref().is_some_and(|view| !view.owns(self)) {
            self.stats = None;
        }
        // A different display or finished turn revokes every worker ticket.
        if self
            .worker_review
            .as_ref()
            .is_some_and(|review| !review.owns(self))
        {
            self.worker_review = None;
        }
        let displayed = self.session.as_ref().map(|session| session.id);
        let displayed_pending = displayed.is_some_and(|id| self.pending_turns.contains(&id));
        let displayed_running = displayed.is_some_and(|id| self.running.contains_key(&id));
        self.busy = if displayed.is_some() {
            displayed_running || displayed_pending
        } else {
            self.pending_new_session
        };
        self.running_session_id = if self.busy {
            displayed.or_else(|| self.running.keys().next().copied())
        } else {
            self.pending_turns
                .iter()
                .next()
                .copied()
                .or_else(|| self.running.keys().next().copied())
        };
    }

    fn check_project_switch(&self, confirmed: Option<Uuid>) -> Result<(), String> {
        if self.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        if self.pending_new_session {
            return Err("Wait for the pending message before opening a project.".into());
        }
        if let Some(expected) = confirmed {
            let turn = self
                .steerable_turn()
                .filter(|turn| turn.id == expected)
                .ok_or_else(|| {
                    "The active turn changed. Review the project switch again.".to_owned()
                })?;
            self.check_display_owner(&turn.runtime)?;
        } else if self
            .session
            .as_ref()
            .is_some_and(|session| self.session_turn_busy(session.id))
        {
            return Err("Finish or stop the active turn before opening a project.".into());
        }
        Ok(())
    }

    fn take_displayed_turn(&mut self) -> Option<TransitionTurn> {
        let id = self.session.as_ref()?.id;
        let turn = self.running.remove(&id)?;
        turn.runner.cancel();
        let subtree = subtree_session_ids(self, &turn);
        let task = self.turn_tasks.remove(&id);
        self.auto_resumed.remove(&id);
        Some(TransitionTurn {
            turn,
            task,
            subtree,
        })
    }

    fn displayed_turn_id(&self) -> Option<Uuid> {
        let session = self.session.as_ref()?;
        let turn = self.running.get(&session.id)?;
        (session.parent_id.is_none() && turn.command_parent.is_none()).then_some(turn.id)
    }

    fn next_start_order(&mut self) -> u64 {
        self.last_start_order = self.last_start_order.saturating_add(1);
        self.last_start_order
    }

    /// Every active turn in start order, followed by reservations in stable
    /// ID order. A reservation may overlap the turn as it takes ownership.
    fn running_session_ids(&self) -> Vec<String> {
        let mut active: Vec<_> = self
            .running
            .iter()
            .map(|(id, turn)| (turn.start_order, id))
            .collect();
        active.sort_unstable();
        active
            .into_iter()
            .map(|(_, id)| id)
            .chain(
                self.pending_turns
                    .iter()
                    .filter(|id| !self.running.contains_key(*id)),
            )
            .map(ToString::to_string)
            .collect()
    }

    fn goal_reservation(&self) -> Option<Uuid> {
        self.pending_new_goal
            .or_else(|| self.goal_review.as_ref().and_then(goal::Ticket::reserved))
    }

    // A detached or background chat can have work even when the selected
    // one is idle. Keep run identities private to the native quit review.
    fn quit_work(&self) -> crate::quit::Work {
        use crate::quit::Task;
        let mut work = crate::quit::Work::new();
        work.extend(self.running.values().map(|turn| Task::Turn(turn.id)));
        work.extend(self.pending_turns.iter().copied().map(Task::Starting));
        work.extend(self.auto_scheduled.iter().copied().map(Task::Scheduled));
        work.extend(self.goal_reservation().map(Task::Goal));
        for (session, owner) in &self.pending_handoffs {
            if owner.strong_count() > 0 {
                work.insert(Task::Handoff(*session));
            }
        }
        if self.pending_new_session {
            work.insert(Task::NewSession);
        }
        if self.removing_worktree.strong_count() > 0 {
            work.insert(Task::Worktree);
        }
        if let Some((LocalShell::Command { request_id, .. }, _)) = &self.user_shell {
            work.insert(Task::Command(*request_id));
        }
        work
    }

    /// Maintenance requires an idle host. The displayed busy flag alone
    /// misses background and starting turns, including a reserved first send.
    fn idle_for_maintenance(&self) -> bool {
        self.goal_reservation().is_none()
            && !self.retired
            && !self.transitioning
            && !self.display_switching
            && !self.busy
            && self.running.is_empty()
            && self.pending_turns.is_empty()
            && self.auto_scheduled.is_empty()
            && !self.pending_new_session
            && self.user_shell.is_none()
            && self.removing_worktree.strong_count() == 0
            && !self
                .pending_handoffs
                .iter()
                .any(|(_, owner)| owner.strong_count() > 0)
    }

    /// T78: whether `id` has a running or starting turn in this registry.
    fn session_turn_busy(&self, id: Uuid) -> bool {
        self.goal_reservation() == Some(id)
            || self.running.contains_key(&id)
            || self.pending_turns.contains(&id)
    }

    fn check_fork_target(&self, id: Uuid) -> Result<(), String> {
        if self.session_turn_busy(id) {
            return Err("Turn is running in this session. Stop it first, then fork.".into());
        }
        // A turn still building its runtime cannot commit during a transition.
        // Let the pending send finish claiming its session first.
        if self.pending_new_session || !self.pending_turns.is_empty() {
            return Err("Wait for the pending message before forking.".into());
        }
        Ok(())
    }

    /// T78: whether any running/starting turn (or a fresh-draft send being
    /// prepared) can touch the workspace rooted at `workspace_key`.
    ///
    /// Turns own independent runtimes; a turn's `workspace_key` is the
    /// canonical workspace it edits. `pending_turns` only carries session ids
    /// (the runtime is still being built), so their sessions are looked up in
    /// the shared repository. A lookup failure is treated as busy: workspace
    /// files must never be restored under a turn we could not attribute.
    fn workspace_turn_busy(&self, runtime: &Runtime, workspace_key: &str) -> bool {
        if self
            .running
            .values()
            .any(|turn| turn.runtime.workspace_key == workspace_key)
        {
            return true;
        }
        if self.pending_new_session && runtime.workspace_key == workspace_key {
            return true;
        }
        self.pending_turns
            .iter()
            .any(|id| match runtime.repository.get_session(*id) {
                Ok(Some(session)) => session.workspace_path == workspace_key,
                Ok(None) => false,
                Err(_) => true,
            })
    }

    /// The stored startup/unavailable error for a missing runtime.
    fn unavailable_error(&self) -> String {
        if self.retired {
            return "the TruongCode runtime has been shut down".to_owned();
        }
        self.startup_error.clone().unwrap_or_else(|| {
            "the TruongCode runtime is not available; call `bootstrap` to retry".to_owned()
        })
    }
}

/// T70: maximum simultaneous running turns across all sessions/workspaces.
/// The 5th concurrent send is refused with a clean cap error; finish or stop a
/// turn first.
const MAX_CONCURRENT_TURNS: usize = 4;

/// T70: how long a finished turn's runtime/bridge stays alive so the detached
/// title-generation task can still deliver its `SessionUpdated` event. After
/// this the bridge is flushed/stopped and the runtime shut down.
const TURN_RETIRE_GRACE: std::time::Duration = std::time::Duration::from_millis(750);

/// T70: one running turn, owned by a session. Every turn gets its own runtime
/// and event bridge so multiple turns can stream concurrently across models
/// and workspaces without sharing one display runtime's bridge. The display
/// runtime (`Inner::runtime`/`bridge`) is separate; the frontend folds events
/// by session id.
struct RunningTurn {
    start_order: u64,
    owner: SessionOwner,
    document: u64,
    // Only an explicitly reviewed goal gets a marker, set after the prompt
    // and its progress record are committed together.
    goal: Option<Arc<goal::Marker>>,
    // In-memory identity for this run only, never a session or message ID.
    id: Uuid,
    // Only queued handoffs hold this token. Stamp the final history of
    // this exact job before another turn can claim the same chat.
    queued_review: std::sync::Weak<std::sync::OnceLock<Uuid>>,
    steered: AtomicBool,
    // Acquired before reserving the pending turn, including draft sends.
    _directory: Arc<PathBuf>,
    session_id: Uuid,
    command_parent: Option<Uuid>,
    runner: Arc<AgentRunner>,
    runtime: Arc<Runtime>,
    bridge: Option<BridgeHandle>,
}

/// Resources detached atomically when a lifecycle operation cancels a turn.
struct TransitionTurn {
    turn: RunningTurn,
    task: Option<JoinHandle<()>>,
    subtree: Vec<Uuid>,
}

impl RunningTurn {
    /// The runtime that owns the turn may differ from the displayed one.
    /// Only the explicit user steer commands can release blocking shells.
    fn steer_user(&self, prompt: &str) -> Result<SteerPromptResult, String> {
        if chat_window::setup_command(prompt) {
            return Err("Open provider or secret settings in the workbench.".into());
        }
        if chat_window::goal_command(prompt) {
            return Err("Review goals separately in the workbench.".into());
        }
        if chat_window::side_question(prompt) {
            return Err("Review side questions separately in the workbench.".into());
        }
        if self.command_parent.is_some() {
            return Err(WORKER_TRANSCRIPT.to_owned());
        }
        if self.session_id != self.runner.config().session_id
            || self.runtime.workspace_root != self.runner.config().workspace_root
        {
            return Err("No turn is running in this session.".to_owned());
        }
        self.owner.read(&self.runtime)?;
        let receipt = self
            .runtime
            .foreground_shells
            .steer_parent(&self.runner, prompt)
            .map_err(|error| error.to_string())?;
        self.steered.store(true, Ordering::Release);
        Ok(SteerPromptResult {
            session_id: receipt.session_id,
            message_id: receipt.message_id,
        })
    }
}

/// T70: whether `runtime` can host `session` with the selected primary agent
/// without rebuilding (same workspace, and the requested model is either the
/// runtime's model, unknown in the catalog, or supplied by the custom primary
/// agent's own model override).
fn runtime_fits_session(runtime: &Runtime, session: &SessionRecord, agent: &str) -> bool {
    if runtime.workspace_key != session.workspace_path {
        return false;
    }
    if agent != DEFAULT_AGENT_ID && runtime.custom_primary_agent(agent).is_some() {
        return true;
    }
    session.model_id == runtime.model.id
        || runtime.loaded.catalog.model(&session.model_id).is_none()
}

const MISSING_PROVIDER: &str =
    "The saved model's provider is missing. Choose a model in this chat before sending.";

/// Broken routes can be inspected and repaired from the transcript. Do not
/// treat viewing the chat as permission to send it to another provider.
fn check_saved_provider(runtime: &Runtime, session: &SessionRecord) -> Result<(), String> {
    if session.workspace_path == runtime.workspace_key
        && matches!(
            runtime.loaded.resolve_model(&session.model_id),
            Err(ConfigError::UnknownProvider { .. })
        )
    {
        return Err(MISSING_PROVIDER.to_owned());
    }
    Ok(())
}

const DISPLAY_CHANGED: &str = "The chat changed. Open it again.";

#[derive(Clone)]
enum LocalShell {
    Command {
        request_id: Uuid,
        access: Arc<opencode_tui::runtime::user_shell::ShellAccess>,
    },
    Directory(Arc<opencode_tui::runtime::user_shell::DirectoryAccess>),
}

impl LocalShell {
    fn current(&self) -> bool {
        match self {
            Self::Command { access, .. } => access.current(),
            Self::Directory(access) => access.current(),
        }
    }
}

/// An id alone survives a workspace move. Keep just the immutable fields
/// that identify the selected chat, allowing normal appends and renames.
#[derive(Clone)]
struct SessionOwner {
    id: Uuid,
    parent: Option<Uuid>,
    workspace: String,
    created_at: i64,
}

impl SessionOwner {
    fn capture(row: &SessionRecord) -> Self {
        Self {
            id: row.id,
            parent: row.parent_id,
            workspace: row.workspace_path.clone(),
            created_at: row.created_at,
        }
    }

    fn matches(&self, row: &SessionRecord) -> bool {
        row.id == self.id
            && row.created_at == self.created_at
            && row.parent_id == self.parent
            && row.workspace_path == self.workspace
    }

    fn read(&self, runtime: &Runtime) -> Result<SessionRecord, String> {
        if runtime.workspace_key != self.workspace {
            return Err(DISPLAY_CHANGED.into());
        }
        runtime
            .repository
            .get_session(self.id)
            .ok()
            .flatten()
            .filter(|row| self.matches(row))
            .ok_or_else(|| DISPLAY_CHANGED.to_owned())
    }
}

impl Inner {
    /// Bind a local command to the checkout originally installed on the
    /// display, including the interval before its own handles are opened.
    fn check_local_root(&self, runtime: &Runtime) -> Result<(), String> {
        let Some(expected) = self.open_in_root.as_deref() else {
            return Err(DISPLAY_CHANGED.to_owned());
        };
        if crate::file_identity::stamp(&runtime.workspace_root, true, true).as_deref()
            != Some(expected)
        {
            return Err(DISPLAY_CHANGED.to_owned());
        }
        Ok(())
    }

    fn selected_target(&self, runtime: &Runtime, id: Uuid) -> Result<SessionRecord, String> {
        let row = runtime
            .repository
            .get_session(id)
            .map_err(|error| format!("failed to load session `{id}`: {error}"))?
            .ok_or_else(|| format!("session `{id}` was not found"))?;
        if let Some(displayed) = self.session.as_ref().filter(|s| s.id == id) {
            if displayed.workspace_path != row.workspace_path {
                return Err(format!("session `{id}` belongs to a different workspace"));
            }
            if !SessionOwner::capture(displayed).matches(&row) {
                return Err(DISPLAY_CHANGED.into());
            }
        }
        Ok(row)
    }

    fn local_owner(&self, runtime: &Runtime, id: Uuid) -> Result<SessionOwner, String> {
        let row = self.selected_target(runtime, id)?;
        if row.workspace_path != runtime.workspace_key {
            return Err(format!("session `{id}` belongs to a different workspace"));
        }
        Ok(SessionOwner::capture(&row))
    }

    /// A title preview and a summary both route existing conversation
    /// content to a provider. The displayed row may be older than storage,
    /// even if the chat id and visible title are still identical.
    fn reviewed_primary(&self, runtime: &Runtime) -> Option<SessionRecord> {
        let displayed = self.session.as_ref()?;
        let row = SessionOwner::capture(displayed).read(runtime).ok()?;
        if row.parent_id.is_some()
            || row.model_id != displayed.model_id
            || row.mode != displayed.mode
            || row.mode != self.mode
        {
            return None;
        }
        let agent = runtime.repository.get_session_agent(row.id).ok()?;
        if agent.as_deref().unwrap_or(DEFAULT_AGENT_ID) != self.agent {
            return None;
        }
        let owners = runtime
            .repository
            .unarchived_session_owners(&[row.id], false)
            .ok()?;
        matches!(owners.as_slice(), [(id, workspace, created)] if
            *id == row.id && workspace == &row.workspace_path && *created == row.created_at)
        .then_some(row)
    }

    fn check_display_owner(&self, runtime: &Runtime) -> Result<(), String> {
        if let Some(row) = &self.session {
            SessionOwner::capture(row).read(runtime)?;
        }
        Ok(())
    }
}

/// Read and verify the target before changing the active chat, dropping a
/// draft or replacing a display runtime. A concurrent rename or append is
/// harmless. A different model or mode needs a fresh routing decision.
struct PreparedDisplay {
    session: SessionRecord,
    messages: Vec<MessageDto>,
}

fn prepare_display(runtime: &Runtime, expected: &SessionRecord) -> Result<PreparedDisplay, String> {
    let prepared =
        task_replay::visible(runtime, expected)?.ok_or_else(|| DISPLAY_CHANGED.to_owned())?;
    if prepared.session.model_id != expected.model_id || prepared.session.mode != expected.mode {
        return Err("The chat changed while opening it. Refresh and try again.".into());
    }
    Ok(prepared)
}

/// Install a display target without disturbing running turns. Used directly
/// for a committed move, where the next snapshot reads the new location.
fn install_display(
    state: &mut Inner,
    runtime: &Arc<Runtime>,
    session: &SessionRecord,
    agent: &str,
) {
    state.review_export = Default::default();
    state.runner = session
        .parent_id
        .is_none()
        .then(|| Arc::new(build_runner(runtime, session, agent, session.mode)));
    state.draft_effort = None;
    state.session = Some(session.clone());
    state.mode = session.mode;
    state.agent = agent.to_owned();
    state.sync_running_summary();
}

/// Only expose launch identities for the displayed parent. Commands,
/// environment and output stay in the tool transcript.
fn displayed_foreground_shells(state: &Inner) -> Vec<(Uuid, String)> {
    let Some(session) = state.session.as_ref().filter(|s| s.parent_id.is_none()) else {
        return Vec::new();
    };
    let Some(turn) = state.running.get(&session.id).filter(|turn| {
        turn.command_parent.is_none()
            && !turn.runner.is_cancelled()
            && turn.runtime.workspace_key == session.workspace_path
    }) else {
        return Vec::new();
    };
    turn.runtime.foreground_shells.running(session.id)
}

fn context_policy(state: &Inner) -> Option<ContextPolicyDto> {
    let session = state.session.as_ref()?;
    let runner = state.runner.as_ref()?;
    let config = runner.config();
    if config.session_id != session.id || session.parent_id.is_some() {
        return None;
    }
    let budget = runner.compaction_budget();
    Some(ContextPolicyDto {
        model_id: config.model.id.clone(),
        working_window: budget.map(|value| value.window),
        trigger_tokens: budget.map(|value| value.trigger_tokens),
    })
}

/// The only fallible history work happened before the switch.
fn apply_display(
    state: &mut Inner,
    runtime: &Arc<Runtime>,
    prepared: PreparedDisplay,
    agent: &str,
) -> SessionDetail {
    let PreparedDisplay { session, messages } = prepared;
    install_display(state, runtime, &session, agent);
    let (model, effort, variants) = effective_model_view(runtime, agent, Some(&session));
    SessionDetail {
        picker: picker_owner::capture(runtime, Some(&session), session.mode, agent, &model, effort),
        context_policy: context_policy(state),
        session: local_session_row(runtime, &session),
        messages,
        model_id: model.id,
        mode: session.mode,
        agent: agent.to_owned(),
        reasoning_effort: effort,
        reasoning_variants: variants,
        busy: state.busy,
        steer_turn_id: state.steerable_turn().map(|turn| turn.id),
        running_session_id: state.running_session_id,
        running_session_ids: state.running_session_ids(),
        foreground_shells: displayed_foreground_shells(state),
    }
}

// A dropped IPC future must not strand the display behind a busy flag.
// While this guard owns the transition, only shutdown can supersede it.
struct CompactTransition<'a> {
    inner: &'a Arc<Mutex<Inner>>,
    active: bool,
}

impl CompactTransition<'_> {
    async fn finish(mut self) {
        let mut state = self.inner.lock().await;
        state.transitioning = state.retired;
        self.active = false;
    }
}

impl Drop for CompactTransition<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if let Ok(mut state) = self.inner.try_lock() {
            state.transitioning = state.retired;
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let inner = Arc::clone(self.inner);
            handle.spawn(async move {
                let mut state = inner.lock().await;
                state.transitioning = state.retired;
            });
        }
    }
}

/// In-process desktop runtime managed as `Arc<AppRuntime>` in Tauri state.
pub struct AppRuntime {
    // Bound once before creating the first window. Reopening Settings or a
    // detached chat can never select a different profile during a rebuild.
    pub(crate) history_namespace: Result<Option<String>, &'static str>,
    activity: crate::activity::Activity,
    review_window: std::sync::atomic::AtomicU64,
    copy_dialog: Arc<tokio::sync::Semaphore>,
    rewind_previews: tokio::sync::Semaphore,
    session_save: Mutex<()>,
    pub(crate) searches: crate::session_search::SearchGate,
    pub(crate) file_searches: crate::session_search::SearchGate,
    pub(crate) outline_requests: crate::session_search::SearchGate,
    file_search_epoch: tokio::sync::watch::Sender<()>,
    handle: std::sync::Weak<Self>,
    options: DesktopOptions,
    sink: Arc<dyn EventSink>,
    inner: Arc<Mutex<Inner>>,
    /// Permission prompts currently awaiting an answer (captured from the live
    /// event stream for the opt-in remote control API, T14). The desktop queue
    /// remains owned by the frontend; this host-side mirror is read-only except
    /// for the capture sink and is cleared by `PermissionResolved`.
    pending_permissions: PendingPermissions,
    /// T43: pending-question broker shared with every runtime build (the
    /// desktop `question` tool asks through it; commands answer/skip here).
    questions: Arc<QuestionBroker>,
    /// T111: pending-secret-request broker shared with every runtime build (the
    /// desktop `request_secret` tool asks through it; commands save/skip here).
    secrets: Arc<SecretRequestBroker>,
    /// T67: `mcp-auth-changed` event destination (None = no events).
    mcp_auth_sink: Option<Arc<dyn McpAuthEventSink>>,
    /// T67: browser opener for interactive MCP sign-in (None = system browser).
    oauth_opener: Option<OAuthBrowserOpener>,
    /// One-at-a-time guard for [`AppRuntime::try_lock_update`]. A separate
    /// atomic so install coordination never takes the state mutex.
    update_in_progress: Arc<AtomicBool>,
    /// T82: set when a custom-agent save/delete could not refresh the displayed
    /// runtime immediately (a displayed turn was running, or the rebuild
    /// failed). The next idle [`AppRuntime::snapshot`] retries the rebuild so
    /// the composer picker and `subagent` tool schema catch up; every new turn
    /// already builds a fresh runtime from the saved files.
    agents_dirty: AtomicBool,
    /// Serialize display rebuilds with snapshot admission. A reader arriving
    /// during a rebuild must see its result, including restored dirty flags.
    display_refresh: Arc<Mutex<()>>,
    /// T86: set when a custom-skill save/delete could not refresh the displayed
    /// runtime immediately (a displayed turn was running, or the rebuild
    /// failed). The next idle [`AppRuntime::snapshot`] retries the rebuild so
    /// the `skill` tool registry (and the runtime's loaded skills) catch up;
    /// every new turn already builds a fresh runtime from the saved files.
    skills_dirty: AtomicBool,
    /// T70: one SQLite repository (one connection) shared by the display
    /// runtime and every concurrent turn runtime. Cloning the repository is
    /// cheap and serializes all DB writes inside the process.
    shared_repository: std::sync::Mutex<Option<SqliteRepository>>,
    /// T70: one snapshot manager per workspace (keyed by canonical workspace
    /// root), shared by the display runtime and turn runtimes so concurrent
    /// turns' hidden-Git snapshot operations serialize on its git lock.
    shared_snapshots: std::sync::Mutex<HashMap<PathBuf, GitSnapshotManager>>,
    /// T90: task listening for process-global background-shell completion
    /// events. Holds only a `Weak<AppRuntime>`, so it never keeps the runtime
    /// alive; aborted by [`AppRuntime::shutdown`].
    background_listener: std::sync::Mutex<Option<JoinHandle<()>>>,
    /// T105: `workspace-files-changed` destination. `None` = no watcher
    /// (embedders/tests that did not ask for one).
    workspace_watch_sink: Option<Arc<dyn WorkspaceFilesEventSink>>,
    /// T105: the active-workspace watcher + last non-fatal start error.
    workspace_watcher: std::sync::Mutex<WorkspaceWatchSlot>,
    /// T105: set by [`AppRuntime::shutdown`] before the watcher slot is taken,
    /// so a display-runtime adoption racing shutdown can never start a new
    /// watcher after cleanup.
    watch_shutdown: AtomicBool,
}

/// T105: active workspace watcher bookkeeping.
#[derive(Default)]
struct WorkspaceWatchSlot {
    watcher: Option<WorkspaceWatcher>,
    error: Option<String>,
}

/// Build a settings overview from the global config table and attach the live
/// custom-agent rows/notices (T82; the old read-only `custom_agents` list stays
/// the effective loaded set), the live custom-command rows/notices (T79) and
/// MCP capability counts (T57).
fn overview_with_custom_agents(runtime: &Runtime, raw: &toml::Table) -> SettingsOverview {
    let mut overview = build_settings_overview(&runtime.loaded.paths.global_config, raw);
    attach_custom_agents_live(runtime, &mut overview);
    if !overview.custom_agents.is_empty() || !overview.custom_agent_notices.is_empty() {
        let labels = agent_labels::Labels::read(runtime);
        labels.filter(&mut overview.custom_agents);
        for message in &mut overview.custom_agent_notices {
            if !labels.allows(message) {
                *message = "A custom agent notice contains private details.".to_owned();
            }
        }
    }
    attach_custom_commands(runtime, &mut overview);
    attach_custom_skills(runtime, &mut overview);
    attach_mcp_capabilities(&runtime.mcp, &mut overview);
    attach_websearch_key_status(runtime, &mut overview);
    overview.formatter_count = runtime.loaded.config.formatters.len();
    overview.compaction = crate::settings::compaction::overview(runtime, raw);
    // Future turns load policy afresh. Resolve both project vetoes from the
    // same guarded read, including any edits since the display was loaded.
    overview.openai_decisions_workspace = Some(runtime.workspace_key.clone());
    overview.google_decisions_workspace = Some(runtime.workspace_key.clone());
    let policy = opencode_integrations::config::load_config_documents(&runtime.loaded.paths)
        .ok()
        .map(|(policy, documents)| {
            // Check declarations, not whether the resolved values differ.
            // Saving an equal global preference cannot displace a project choice.
            let project = documents
                .iter()
                .find(|d| d.scope == PermissionScope::Project);
            overview.project_model_overrides = Some(crate::dto::ProjectModelOverrides {
                workspace: runtime.workspace_key.clone(),
                title: project.is_some_and(|d| d.defines_title_model),
                explore: project.is_some_and(|d| d.defines_explore_model),
                general: project.is_some_and(|d| d.defines_general_model),
            });
            policy
        });
    if policy
        .as_ref()
        .is_some_and(|p| p.lsp == runtime.loaded.config.lsp)
    {
        crate::settings::language_servers::attach(runtime, raw, &mut overview);
    }
    if overview.openai_decisions || overview.google_decisions {
        overview.decisions_blocked =
            overview.openai_decisions && !policy.as_ref().is_some_and(|c| c.openai_decisions);
        overview.google_decisions_blocked =
            overview.google_decisions && !policy.as_ref().is_some_and(|c| c.google_decisions);
    }
    overview.thinking_titles_blocked =
        overview.anthropic_thinking_titles && !runtime.loaded.config.anthropic_thinking_titles;
    overview.thinking_updates_blocked =
        overview.anthropic_thinking_updates && !runtime.loaded.config.anthropic_thinking_updates;
    overview.openai_responses_websocket_blocked =
        overview.openai_responses_websocket && !runtime.loaded.config.openai_responses_websocket;
    overview.openai_concise_responses_blocked =
        overview.openai_concise_responses && !runtime.loaded.config.openai_concise_responses;
    overview.mcp_app_views_blocked = overview.mcp_app_views && !runtime.loaded.config.mcp_app_views;
    overview.session_control_blocked =
        overview.session_control && !runtime.loaded.config.session_control;
    overview
}

/// T116: presence-only key status for the two optional websearch keys.
///
/// Mirrors the tool's key precedence: a T107 env-secret store value for the
/// active workspace (project overrides global) wins; when the store has no
/// entry for the name, the process environment fills in. Blank values are
/// treated as absent (keyless), exactly as the tool does. Only booleans cross
/// IPC — values, lengths and sources are never exposed.
fn websearch_key_presence(name: &str, store_values: &BTreeMap<String, String>) -> bool {
    match store_values.get(name) {
        Some(value) => !value.trim().is_empty(),
        None => std::env::var(name)
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false),
    }
}

/// T116: attach `tavily_key_set` / `exa_key_set` (presence only) to the
/// Settings overview. Store and process env are read fresh so a key saved in
/// Settings → Secrets or the CLI is reflected on the next overview refresh.
fn attach_websearch_key_status(runtime: &Runtime, overview: &mut SettingsOverview) {
    let store = EnvSecretStore::from_paths(&runtime.loaded.paths);
    let store_values = store.resolve(&runtime.workspace_root).unwrap_or_default();
    overview.tavily_key_set = websearch_key_presence(WEBSEARCH_TAVILY_API_KEY_ENV, &store_values);
    overview.exa_key_set = websearch_key_presence(WEBSEARCH_EXA_API_KEY_ENV, &store_values);
}

/// T82: attach the live custom-agent rows (project + global, read from disk so
/// a save/delete is visible immediately without a runtime rebuild) and the
/// non-fatal notices. The effective `custom_agents` list is recomputed from the
/// same tolerant loader. A listing failure never fails the whole overview: the
/// runtime's last-loaded definitions stay listed with a readable notice.
fn attach_custom_agents_live(runtime: &Runtime, overview: &mut SettingsOverview) {
    match load_custom_agent_manager(&runtime.loaded.paths) {
        Ok(loaded) => {
            overview.custom_agents = crate::settings::custom_agent_settings(&loaded.agents);
            overview.custom_agent_rows = custom_agent_rows(&loaded.entries);
            overview.custom_agent_notices = loaded.notices;
        }
        Err(error) => {
            let overview_with_runtime = attach_custom_agents(
                overview.clone(),
                &runtime.loaded.custom_agents,
                &runtime.loaded.custom_agent_notices,
            );
            *overview = overview_with_runtime;
            overview.custom_agent_rows = Vec::new();
            overview
                .custom_agent_notices
                .push(format!("could not list custom agents: {error}"));
        }
    }
}

/// T82: map the wire scope string (`project` / `global`) to a config scope.
fn agent_scope(scope: &str) -> Result<ConfigScope, String> {
    match scope {
        "project" => Ok(ConfigScope::Project),
        "global" => Ok(ConfigScope::Global),
        other => Err(format!(
            "unknown agent scope `{other}`; expected `project` or `global`"
        )),
    }
}

/// T107: map the wire env-secret scope string (`project` / `global`).
fn env_secret_scope(scope: &str) -> Result<EnvSecretScope, String> {
    let normalized = scope.trim().to_ascii_lowercase();
    EnvSecretScope::parse(&normalized).ok_or_else(|| {
        format!("unknown env secret scope `{scope}`; expected `project` or `global`")
    })
}

/// T107: resolve which workspace an env-secret edit targets.
///
/// The host is authoritative: the target is always the **active** runtime's
/// workspace. When the UI sends `workspace_path` it is only a guard — it must
/// canonicalize to the same directory, otherwise the edit is refused (a
/// project secret can never be written for an arbitrary path supplied over
/// IPC). Global secrets use the same guard when a path is supplied.
fn env_secret_active_workspace(
    runtime: &Runtime,
    requested: Option<&str>,
) -> Result<PathBuf, String> {
    let active = runtime.workspace_root.clone();
    let Some(requested) = requested else {
        return Ok(active);
    };
    let requested = requested.trim();
    if requested.is_empty() {
        return Err("workspace path cannot be empty".to_owned());
    }
    let requested_canonical = std::fs::canonicalize(requested)
        .map_err(|error| format!("cannot resolve workspace `{requested}`: {error}"))?;
    let active_canonical = std::fs::canonicalize(&active).unwrap_or_else(|_| active.clone());
    if requested_canonical != active_canonical {
        return Err(format!(
            "env secrets can only be edited for the active workspace (`{}`); switch to `{requested}` first",
            normalize_path(&active_canonical)
        ));
    }
    Ok(active)
}

/// T107: metadata-only Settings → Secrets overview for `workspace`.
fn env_secrets_overview(
    store: &EnvSecretStore,
    workspace: &Path,
) -> Result<EnvSecretsOverview, String> {
    let rows = store.list(workspace).map_err(|error| error.to_string())?;
    let mut global = Vec::new();
    let mut project = Vec::new();
    for row in rows {
        let dto = EnvSecretDto {
            name: row.name,
            scope: row.scope.as_str().to_owned(),
            updated_at: row.updated_at,
        };
        match row.scope {
            EnvSecretScope::Global => global.push(dto),
            EnvSecretScope::Project => project.push(dto),
        }
    }
    let workspace_path = normalize_path(workspace);
    let workspace_name = workspace
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| workspace_path.clone());
    Ok(EnvSecretsOverview {
        workspace_path,
        workspace_name,
        global,
        project,
        max_per_scope: MAX_ENV_SECRETS_PER_SCOPE,
    })
}

/// T82: map the wire mode string (`primary` / `subagent` / `all`).
fn agent_mode(mode: &str) -> Result<opencode_integrations::config::CustomAgentMode, String> {
    match mode.trim() {
        "primary" => Ok(opencode_integrations::config::CustomAgentMode::Primary),
        "subagent" => Ok(opencode_integrations::config::CustomAgentMode::Subagent),
        "all" => Ok(opencode_integrations::config::CustomAgentMode::All),
        other => Err(format!(
            "unknown agent mode `{other}`; expected `primary`, `subagent` or `all`"
        )),
    }
}

/// T82: map the wire tools policy (`inherit` / `allow` / `except` + names).
fn agent_tools(tools_mode: &str, tools: Vec<String>) -> Result<CustomAgentToolPolicy, String> {
    match tools_mode.trim() {
        "inherit" => Ok(CustomAgentToolPolicy::Inherit),
        "allow" => Ok(CustomAgentToolPolicy::Allow(tools)),
        "except" => Ok(CustomAgentToolPolicy::Disable(tools)),
        other => Err(format!(
            "unknown agent tools mode `{other}`; expected `inherit`, `allow` or `except`"
        )),
    }
}

/// T85: map the wire per-agent permission rules onto core rules for one agent
/// scope. The host is authoritative for project narrowing: an `allow` entry in
/// a project agent is dropped here as well as in the integrations save path
/// and by the core policy. Pattern globs, lengths, effects and the rule cap
/// are validated by `save_custom_agent`; action/effect strings are validated
/// here first for clean IPC errors.
fn agent_permissions(
    rules: Vec<crate::dto::AgentPermissionRuleDto>,
    scope: ConfigScope,
) -> Result<Vec<PermissionRule>, String> {
    let rule_scope = match scope {
        ConfigScope::Project => PermissionScope::Project,
        ConfigScope::Global => PermissionScope::Global,
    };
    let mut permissions = Vec::with_capacity(rules.len());
    for rule in rules {
        let action = PermissionAction::from_key(rule.action.trim()).ok_or_else(|| {
            format!(
                "unknown permission action `{}`: expected `read`, `edit`, `glob`, `grep`, `shell`/`bash`, `webfetch`, `subagent`, `mcp` or `browser`",
                rule.action.trim()
            )
        })?;
        let effect = match rule.effect.trim().to_ascii_lowercase().as_str() {
            "allow" => PermissionEffect::Allow,
            "ask" => PermissionEffect::Ask,
            "deny" => PermissionEffect::Deny,
            other => {
                return Err(format!(
                    "invalid permission effect `{other}` for `{action}`: expected `allow`, `ask` or `deny`"
                ))
            }
        };
        if scope == ConfigScope::Project && effect == PermissionEffect::Allow {
            continue;
        }
        let pattern = rule.pattern.trim().to_owned();
        if pattern.is_empty() {
            return Err(format!("permission pattern for `{action}` cannot be empty"));
        }
        permissions.push(PermissionRule {
            action,
            pattern,
            effect,
            scope: rule_scope,
        });
    }
    Ok(permissions)
}

/// T79: attach the live custom-command rows (project + global, read from disk
/// so a save/delete is visible immediately without a runtime rebuild) and the
/// non-fatal loader notices to a Settings overview. A listing failure never
/// fails the whole overview: the list stays empty with a readable notice.
fn attach_custom_commands(runtime: &Runtime, overview: &mut SettingsOverview) {
    match load_custom_commands(&runtime.loaded.paths) {
        Ok(loaded) => {
            overview.custom_commands = custom_command_settings(&loaded.entries);
            overview.custom_command_notices = loaded.notices;
        }
        Err(error) => {
            overview.custom_commands = Vec::new();
            overview.custom_command_notices =
                vec![format!("could not list custom commands: {error}")];
        }
    }
}

/// T86: attach the live custom-skill rows (project + global, read from disk so
/// a save/delete is visible immediately without waiting for a runtime rebuild)
/// and the non-fatal loader notices to a Settings overview. A listing failure
/// never fails the whole overview: the list stays empty with a readable notice.
fn attach_custom_skills(runtime: &Runtime, overview: &mut SettingsOverview) {
    overview.compatible_skills_workspace = Some(runtime.workspace_key.clone());
    match load_custom_skill_manager(&runtime.loaded.paths) {
        Ok(loaded) => {
            overview.compatible_skills_blocked =
                overview.compatible_skills && !loaded.compatible_enabled;
            if overview.compatible_skills && loaded.compatible_enabled {
                overview.compatible_skill_rows = loaded
                    .compatible_ids
                    .iter()
                    .filter_map(|id| {
                        let skill = loaded.skills.get(id)?;
                        let relative = skill
                            .path
                            .strip_prefix(&runtime.loaded.paths.workspace_root)
                            .ok()?;
                        Some(crate::dto::CompatibleSkillRowDto {
                            id: id.clone(),
                            name: skill.name.clone(),
                            path: opencode_core::normalize_path(relative),
                            autoinvoke: skill.autoinvoke,
                        })
                    })
                    .collect();
            }
            overview.custom_skill_rows = custom_skill_rows(&loaded.entries);
            overview.custom_skill_notices = loaded.notices;
        }
        Err(error) => {
            overview.compatible_skills_blocked =
                overview.compatible_skills && !runtime.loaded.config.compatible_skills;
            overview.custom_skill_rows = Vec::new();
            overview.custom_skill_notices = vec![format!("could not list custom skills: {error}")];
        }
    }
}

/// T86: map the wire scope string (`project` / `global`) to a config scope.
fn skill_scope(scope: &str) -> Result<ConfigScope, String> {
    match scope {
        "project" => Ok(ConfigScope::Project),
        "global" => Ok(ConfigScope::Global),
        other => Err(format!(
            "unknown skill scope `{other}`; expected `project` or `global`"
        )),
    }
}

/// T79: map the wire scope string (`project` / `global`) to a config scope.
fn command_scope(scope: &str) -> Result<ConfigScope, String> {
    match scope {
        "project" => Ok(ConfigScope::Project),
        "global" => Ok(ConfigScope::Global),
        other => Err(format!(
            "unknown command scope `{other}`; expected `project` or `global`"
        )),
    }
}

const ROUTE_CHANGED: &str =
    "The selected model or its provider changed. Reload the workspace and choose the model again.";

/// A choice belongs to the displayed catalog. Match the entire route against
/// the current file before consulting a key or changing persistent state.
fn checked_model_route<'a>(
    runtime: &'a Runtime,
    id: &str,
    unavailable: impl FnOnce(ConfigError) -> String,
) -> Result<ResolvedModel<'a>, String> {
    let route = runtime
        .loaded
        .resolve_model(id)
        .map_err(|error| match error {
            ConfigError::AmbiguousModel | ConfigError::AmbiguousProvider => error.to_string(),
            ConfigError::UnknownProvider { .. } => {
                "The selected model has no provider in the model catalog.".to_owned()
            }
            _ => unavailable(error),
        })?;
    if !catalog_route_current(&runtime.loaded.paths, route) {
        return Err(ROUTE_CHANGED.to_owned());
    }
    Ok(route)
}

fn switch_route<'a>(runtime: &'a Runtime, id: &str) -> Result<ResolvedModel<'a>, String> {
    checked_model_route(runtime, id, |error| {
        format!("failed to switch to model `{id}`: {error}")
    })
}

// Validate the same selector at save and launch. Keep the original spelling
// in the command to recheck against a rebuilt runtime before starting a turn.
fn checked_command_model(runtime: &Runtime, model: &str) -> Result<CommandModel, String> {
    runtime.command_model(model).map_err(|error| match error {
        CommandModelError::Catalog(
            error @ (ConfigError::AmbiguousModel | ConfigError::AmbiguousProvider),
        ) => error.to_string(),
        CommandModelError::Catalog(ConfigError::UnknownProvider { .. }) => {
            "The selected model has no provider in the model catalog.".to_owned()
        }
        CommandModelError::Catalog(_) => format!(
            "Model `{model}` is not in the model catalog. Choose a catalog model or Session model."
        ),
        CommandModelError::Changed => ROUTE_CHANGED.to_owned(),
        CommandModelError::Invalid(reason) => reason,
    })
}

/// T91: resolve a custom command's `agent` / `model` against the live
/// workspace configuration at save time. Format/caps are enforced by the
/// integrations manager; this adds the catalog and loaded-custom-agent checks
/// with user-facing messages. A subagent-only agent (`explore`, `general`, or
/// a `mode: subagent` custom definition) is valid only with `subtask: true`;
/// `plan` is a main-turn-only read-only mode.
fn validate_command_references(
    runtime: &Runtime,
    agent: Option<&str>,
    model: Option<&str>,
    subtask: bool,
) -> Result<(), String> {
    if let Some(model) = model {
        checked_command_model(runtime, model)?;
    }
    let Some(agent) = agent else {
        return Ok(());
    };
    match agent {
        "build" => Ok(()),
        "plan" => {
            if subtask {
                return Err(
                    "Agent `plan` cannot run as a subtask. Use `explore` for a read-only child or a custom agent, or turn off Run as subtask."
                        .to_owned(),
                );
            }
            Ok(())
        }
        "explore" | "general" => {
            if !subtask {
                return Err(format!(
                    "Agent `{agent}` is a subagent-only agent and can only run with Run as subtask turned on. Choose `build`, `plan`, or a custom primary agent."
                ));
            }
            Ok(())
        }
        name => {
            // Read the custom agents live so an agent saved in Settings →
            // Agents a moment ago is recognized even before a runtime rebuild.
            let loaded = load_custom_agents(&runtime.loaded.paths)
                .map_err(|error| format!("Agent `{name}` could not be verified: {error}"))?;
            let Some(definition) = loaded.agents.get(name) else {
                return Err(format!(
                    "Agent `{name}` is not loaded. Choose `build`, `plan`, a loaded custom agent, or `explore`/`general` with Run as subtask."
                ));
            };
            if !subtask && !definition.mode.is_primary_selectable() {
                return Err(format!(
                    "Agent `{name}` is a subagent-only agent and can only run with Run as subtask turned on. Choose `build`, `plan`, or a custom primary agent."
                ));
            }
            Ok(())
        }
    }
}

/// T65: the custom **primary** agents offered by the composer picker / `@`
/// menu / Settings, sorted by name. Build is implicit and never listed; an
/// empty list means the picker and `⌘.` cycle are hidden/no-ops.
fn primary_agent_options(
    runtime: &Runtime,
    labels: &agent_labels::Labels,
) -> Vec<CustomAgentSettingDto> {
    let mut rows = runtime
        .primary_agents()
        .into_iter()
        .map(|custom| crate::settings::custom_agent_summary(&custom.definition))
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    labels.filter(&mut rows);
    rows
}

/// An implicit choice must be just as visible and selectable as an
/// explicit one. Never pass a hidden model or private alias to the WebView.
fn new_chat_profile(
    runtime: &Runtime,
    inherited: AgentMode,
) -> Result<(AgentMode, String), String> {
    let (mode, agent) = runtime.fresh_chat_profile(inherited)?;
    let Some(agent) = agent else {
        return Ok((mode, DEFAULT_AGENT_ID.to_owned()));
    };
    let labels = agent_labels::Labels::read(runtime);
    if !primary_agent_options(runtime, &labels)
        .iter()
        .any(|row| row.name == agent)
    {
        return Err(
            "The default agent is unavailable. Choose a visible primary in Settings.".into(),
        );
    }
    agent_model::select(runtime, &agent)?;
    Ok((mode, agent))
}

// Initial setup and deletion cannot depend on a custom primary remaining
// visible. Fall back to the built-in primary without relaxing read-only mode.
fn initial_chat_profile(runtime: &Runtime, inherited: AgentMode) -> (AgentMode, String) {
    new_chat_profile(runtime, inherited)
        .unwrap_or_else(|_| (inherited, DEFAULT_AGENT_ID.to_owned()))
}

/// T65: normalize a requested/stored agent id: Build or a loaded custom
/// primary. Unknown ids and subagent-only definitions fall back to Build.
fn normalize_agent(runtime: &Runtime, agent: &str) -> String {
    if agent == DEFAULT_AGENT_ID || runtime.custom_primary_agent(agent).is_some() {
        agent.to_owned()
    } else {
        DEFAULT_AGENT_ID.to_owned()
    }
}

pub(crate) const WORKER_TRANSCRIPT: &str =
    "This worker transcript is view-only. Continue in the parent chat or start a new chat.";

fn require_primary(session: Option<&SessionRecord>) -> Result<(), String> {
    if session.is_some_and(|row| row.parent_id.is_some()) {
        Err(WORKER_TRANSCRIPT.to_owned())
    } else {
        Ok(())
    }
}

/// A primary chat may explicitly undo an edit made by its own worker. A
/// worker transcript itself is always view-only. Validate every parent in
/// storage so missing, cross-project and circular links cannot grant access.
fn verify_worker_history(
    runtime: &Runtime,
    displayed: Option<Uuid>,
    session: &SessionRecord,
) -> Result<(), String> {
    let Some(mut parent) = session.parent_id else {
        return Ok(());
    };
    let mut seen = BTreeSet::from([session.id]);
    while seen.insert(parent) {
        let row = runtime
            .repository
            .get_session(parent)
            .map_err(|_| WORKER_TRANSCRIPT)?
            .filter(|row| row.workspace_path == runtime.workspace_key)
            .ok_or(WORKER_TRANSCRIPT)?;
        if let Some(next) = row.parent_id {
            parent = next;
        } else if Some(row.id) == displayed {
            return Ok(());
        } else {
            break;
        }
    }
    Err(WORKER_TRANSCRIPT.to_owned())
}

/// T65: load the persisted primary agent for `session` and fall back to Build
/// when the definition was removed (clearing the stale row with a warning).
fn persisted_agent(runtime: &Runtime, session: &SessionRecord) -> String {
    match runtime.repository.get_session_agent(session.id) {
        Ok(Some(agent_id)) if runtime.custom_primary_agent(&agent_id).is_some() => agent_id,
        // Inspecting a worker must not normalize or erase its agent sidecar.
        Ok(Some(_)) if session.parent_id.is_some() => DEFAULT_AGENT_ID.to_owned(),
        Ok(Some(stale)) => {
            tracing::warn!(
                session = %session.id,
                agent = %stale,
                "persisted custom agent is no longer loaded; falling back to Build"
            );
            if let Err(error) = runtime.repository.set_session_agent(session.id, None) {
                tracing::warn!(%error, "failed to clear the stale session agent");
            }
            DEFAULT_AGENT_ID.to_owned()
        }
        Ok(None) => DEFAULT_AGENT_ID.to_owned(),
        Err(error) => {
            tracing::warn!(
                %error,
                session = %session.id,
                "failed to read the session agent; falling back to Build"
            );
            DEFAULT_AGENT_ID.to_owned()
        }
    }
}

/// T91: normalized per-invocation overrides expanded from a typed custom
/// command's frontmatter. They apply to one turn / child task only; the
/// session's saved agent, model and mode are never mutated.
#[derive(Debug, Clone, Default)]
struct CommandOverrides {
    /// Explicit `agent` (`build`, `plan`, `explore`, `general` or a custom name).
    agent: Option<String>,
    /// Explicit catalog `model` id.
    model: Option<String>,
    /// Run the expanded template as a child task rather than a main turn.
    subtask: bool,
    /// Optional child-session title (the command description).
    title: Option<String>,
}

/// T91: trim and format-validate the wire overrides. Catalog and agent-name
/// resolution happens against the fresh turn runtime (so a just-saved custom
/// agent is recognized). Blank values mean "not set".
fn normalize_command_overrides(
    overrides: Option<CommandOverridesDto>,
) -> Result<CommandOverrides, String> {
    let Some(raw) = overrides else {
        return Ok(CommandOverrides::default());
    };
    let clean = |value: Option<String>| -> Option<String> {
        value
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    let agent = clean(raw.agent);
    if let Some(agent) = &agent {
        validate_command_agent(agent).map_err(|error| format!("Invalid command agent: {error}"))?;
    }
    let model = clean(raw.model);
    if let Some(model) = &model {
        validate_command_model(model).map_err(|error| format!("Invalid command model: {error}"))?;
    }
    let title = clean(raw.title)
        .map(|title| {
            let mut trimmed: String = title.chars().take(120).collect();
            while trimmed.ends_with(char::is_whitespace) {
                trimmed.pop();
            }
            trimmed
        })
        .filter(|title| !title.is_empty());
    Ok(CommandOverrides {
        agent,
        model,
        subtask: raw.subtask,
        title,
    })
}

/// T91: validate/resolve a command `agent` against the fresh turn runtime's
/// loaded custom agents. Returns the runner agent id and an optional read-only
/// Plan mode override.
///
/// * `None` — no override: the session's current primary agent.
/// * `build` — the built-in Build agent for this invocation.
/// * `plan` — read-only Plan mode with the built-in Build agent for this
///   invocation (main turn only; the session's mode is untouched).
/// * `explore` / `general` — subagent-only: valid only with `subtask: true`.
/// * a custom agent — must be loaded (and primary-selectable unless
///   `subtask: true`; subagent-only definitions are refused for main turns).
fn resolve_command_agent(
    runtime: &Runtime,
    overrides: &CommandOverrides,
) -> Result<(Option<String>, Option<AgentMode>), String> {
    let Some(agent) = overrides.agent.as_deref() else {
        return Ok((None, None));
    };
    match agent {
        "build" => Ok((Some(DEFAULT_AGENT_ID.to_owned()), None)),
        "plan" => {
            if overrides.subtask {
                return Err(
                    "Agent `plan` cannot run as a subtask. Use `explore` for a read-only child or a custom agent, or turn off Run as subtask."
                        .to_owned(),
                );
            }
            Ok((Some(DEFAULT_AGENT_ID.to_owned()), Some(AgentMode::Plan)))
        }
        "explore" | "general" => {
            if !overrides.subtask {
                return Err(format!(
                    "Agent `{agent}` is a subagent-only agent and can't run the main turn. Turn on “Run as subtask” in the command settings, or choose `build`, `plan` or a custom primary agent."
                ));
            }
            Ok((Some(agent.to_owned()), None))
        }
        name => {
            let Some(custom) = runtime
                .custom_agents
                .iter()
                .find(|custom| custom.definition.name == name)
            else {
                return Err(format!(
                    "Agent `{name}` is not loaded. Choose `build`, `plan`, a loaded custom agent, or `explore`/`general` with Run as subtask."
                ));
            };
            if !overrides.subtask && !custom.is_primary_selectable() {
                return Err(format!(
                    "Agent `{name}` is a subagent-only agent and can't run the main turn. Turn on “Run as subtask” in the command settings, or choose `build`, `plan` or a custom primary agent."
                ));
            }
            Ok((Some(name.to_owned()), None))
        }
    }
}

/// T91: a compact single-line child-session title from the expanded prompt
/// when a subtask command has no description/title.
fn command_child_title(prompt: &str) -> String {
    let collapsed = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "Subtask command".to_owned();
    }
    let mut title: String = collapsed.chars().take(60).collect();
    if collapsed.chars().count() > 60 {
        title.push('…');
    }
    title
}

/// T91: cap the subtask result persisted into the parent transcript as a tool
/// result (characters), so a runaway child answer cannot bloat a message.
const SUBTASK_RESULT_MAX_CHARS: usize = 100_000;

fn truncate_subtask_result(output: String) -> (String, bool) {
    if output.chars().count() <= SUBTASK_RESULT_MAX_CHARS {
        return (output, false);
    }
    let truncated: String = output.chars().take(SUBTASK_RESULT_MAX_CHARS).collect();
    (format!("{truncated}\n… [truncated]"), true)
}

/// T91: one finished subtask outcome to append to the parent transcript.
struct SubtaskResultRecord<'a> {
    parent_id: Uuid,
    call_id: &'a str,
    child_id: Uuid,
    agent: &'a str,
    model_id: &'a str,
    prompt: &'a str,
    output: String,
    is_error: bool,
    cancelled: bool,
}

/// T91: append the subtask outcome to the parent transcript as a synthetic
/// `subtask` tool call + tool result pair (never a main assistant model turn).
/// The next main turn sees the result as an ordinary tool result in context.
fn persist_subtask_result(repository: &SqliteRepository, record: SubtaskResultRecord<'_>) {
    let SubtaskResultRecord {
        parent_id,
        call_id,
        child_id,
        agent,
        model_id,
        prompt,
        output,
        is_error,
        cancelled,
    } = record;
    let (output, truncated) = truncate_subtask_result(output);
    let now = opencode_core::now_millis();
    let arguments = serde_json::json!({
        "agent": agent,
        "model": model_id,
        "session_id": child_id.to_string(),
        "prompt": prompt,
    });
    let mut call = Message::new(
        parent_id,
        Role::Assistant,
        vec![MessagePart::tool_call(call_id, "subtask", arguments)],
        now,
    );
    // Match the parent delegation ID used by WorkerSnapshots.
    call.id = child_id;
    let result = Message::new(
        parent_id,
        Role::Tool,
        vec![if cancelled {
            MessagePart::cancelled_tool_result(call_id, "subtask", output)
        } else {
            MessagePart::tool_result(call_id, "subtask", output, is_error, truncated)
        }],
        now.saturating_add(1),
    );
    if let Err(error) = repository.append_subtask_exchange(&call, &result) {
        tracing::warn!(%error, "failed to append subtask exchange to the parent transcript");
    }
}

/// T65: effective model/effort/variants of the selected agent. A custom
/// primary's `model` override (or Automatic fallback resolved at runtime
/// build) wins; Build uses the runtime's selected chat model. The reasoning
/// effort is the persisted selection filtered to the effective model.
fn effective_model_view(
    runtime: &Runtime,
    agent: &str,
    session: Option<&SessionRecord>,
) -> (ModelSpec, Option<ReasoningEffort>, Vec<ReasoningVariantDto>) {
    let model = runtime.effective_model_for_agent(agent);
    let effort = runtime.chat_effort(session, agent, &model);
    let variants = reasoning_variants(&model);
    (model, effort, variants)
}

/// Record the effective preference when a new chat takes ownership of a
/// draft. Project settings stay with the project. Never pin a temporary
/// command override or an unavailable fallback as the chat's own model.
fn create_primary_chat(
    runtime: &Runtime,
    new: &NewSession,
    agent: &str,
    draft_effort: Option<&draft_picks::DraftEffort>,
    temporary_model: bool,
) -> Result<SessionRecord, String> {
    let saved_agent = (agent != DEFAULT_AGENT_ID).then_some(agent);
    if runtime.loaded.config.project_effort {
        runtime
            .repository
            .create_session_with_settings(new, saved_agent, None)
    } else if let Some(draft) = draft_effort {
        // The temporary model is for this invocation only. Save the reviewed
        // primary's own selection on its chat, never on the command model.
        let (model, effort) = draft.for_turn(runtime, agent, temporary_model)?;
        runtime
            .repository
            .create_session_with_effort(new, saved_agent, None, &model, effort)
    } else if temporary_model || runtime.model.id != new.model_id {
        runtime
            .repository
            .create_session_with_settings(new, saved_agent, None)
    } else {
        let (model, effort, _) = effective_model_view(runtime, agent, None);
        runtime
            .repository
            .create_session_with_effort(new, saved_agent, None, &model.id, effort)
    }
    .map_err(|error| format!("Could not create a chat: {error}"))
}

/// T65: build an idle runner for `session` using the selected primary agent
/// and the active mode. Unknown agent ids fall back to Build inside
/// [`Runtime::runner_for_agent`].
fn build_runner(
    runtime: &Runtime,
    session: &SessionRecord,
    agent: &str,
    mode: AgentMode,
) -> AgentRunner {
    let runner = runtime.runner_for_agent(session, Some(agent));
    if runner.mode() != mode {
        runner.set_mode(mode);
    }
    runner
}

/// T91: build the runner for one command-overridden main turn.
///
/// `mode` is the per-turn mode (`agent: plan` → read-only Plan mode; otherwise
/// the session mode), and `force_runtime_model` makes this turn runtime's
/// selected model (the command's `model:` override) win over a custom primary
/// agent's own model override while keeping that agent's prompt, tools,
/// temperature, steps and permission map.
fn build_turn_runner(
    runtime: &Runtime,
    session: &SessionRecord,
    agent: &str,
    mode: AgentMode,
    force_runtime_model: bool,
) -> AgentRunner {
    // A command can temporarily narrow the active mode. Initializing the
    // runner in that mode avoids persisting a per-invocation override.
    let mut effective = session.clone();
    effective.mode = mode;
    runtime.runner_for_agent_with_model(&effective, Some(agent), force_runtime_model)
}

/// T65: user-facing warnings for custom agent `model` overrides that could not
/// be resolved and fell back to Automatic (the chat model) at runtime build.
fn custom_agent_model_warnings(runtime: &Runtime, labels: &agent_labels::Labels) -> Vec<String> {
    runtime
        .custom_agents
        .iter()
        .filter_map(|custom| {
            let requested = custom.definition.model.as_deref()?;
            if runtime.agent_model_matches(requested, &custom.model) {
                return None;
            }
            if !labels.public_choice(&custom.definition.name, Some(requested))
                || !labels.allows(&custom.model.id)
            {
                return Some(
                    "A custom agent model is unavailable. Its details are hidden.".to_owned(),
                );
            }
            if runtime.invalid_agent_model(requested) {
                return Some(format!(
                    "Custom agent {} has an invalid or ambiguous model or reasoning effort. Check its settings before use.",
                    custom.definition.name
                ));
            }
            Some(format!(
                "Custom agent `{}` model `{requested}` is unavailable; using Automatic (`{}`).",
                custom.definition.name, custom.model.id
            ))
        })
        .collect()
}

/// Attach the live MCP connection/capability summary (T57) to the configured
/// server rows. Only counts and booleans are exposed; server instructions and
/// secrets stay host-side. Disconnected/disabled/failed rows keep zero counts.
fn attach_mcp_capabilities(mcp: &McpManager, overview: &mut SettingsOverview) {
    let connected = mcp.servers();
    for server in &mut overview.mcp_servers {
        if let Some(info) = connected.iter().find(|info| info.name == server.name) {
            server.connected = true;
            server.tool_count = info.tool_count;
            server.prompt_count = info.prompt_count;
            server.resource_count = info.resource_count;
            server.resource_template_count = info.resource_template_count;
            server.has_instructions = info.has_instructions;
        }
        // T67: live OAuth state from the MCP manager (connect outcome, silent
        // refresh, mid-session 401 failure). Pending/error desktop overrides
        // are applied on top by `AppRuntime::apply_live_settings`.
        let status = mcp.auth_status(&server.name);
        server.auth = status.state;
        server.auth_message = status.message;
    }
}

/// Map an integrations auth status onto the desktop DTO (`auth` +
/// `auth_message`; never a token).
fn auth_status_dto(status: McpAuthStatus) -> McpAuthStatusDto {
    McpAuthStatusDto {
        auth: status.state,
        auth_message: status.message,
    }
}

impl AppRuntime {
    /// Start the runtime for the resolved workspace.
    ///
    /// Never panics on missing config, missing API key or an invalid default
    /// workspace: the failure is stored and returned by [`AppRuntime::bootstrap`]
    /// (and retried by it) so the application window can still open and show
    /// the actionable error.
    ///
    /// T90: returns an `Arc<Self>` so the background-shell completion listener
    /// can hold a `Weak` handle to the runtime and auto-resume idle sessions
    /// through the normal turn machinery.
    pub async fn start(options: DesktopOptions, sink: Arc<dyn EventSink>) -> Arc<Self> {
        Self::start_with_activity(options, sink, crate::activity::Activity::default()).await
    }

    pub(crate) async fn start_with_activity(
        mut options: DesktopOptions,
        sink: Arc<dyn EventSink>,
        activity: crate::activity::Activity,
    ) -> Arc<Self> {
        // T43: every desktop runtime gets a question broker + `question` tool.
        // Production passes a broker wired to the Tauri `main` webview; tests
        // and embedders that do not pass one still get the tool, with a
        // debug-only sink, and answer through `AppRuntime::answer_question`.
        let questions = match options.questions.clone() {
            Some(broker) => broker,
            None => Arc::new(QuestionBroker::new(Arc::new(
                crate::questions::NullQuestionSink,
            ))),
        };
        options.questions = Some(Arc::clone(&questions));
        // T111: every desktop runtime gets a secret-request broker +
        // `request_secret` tool. Production passes a broker wired to the Tauri
        // `main` webview; tests/embedders without one still get the tool, with
        // a debug-only sink, and answer through AppRuntime::answer_secret_request.
        let secrets = match options.secrets.clone() {
            Some(broker) => broker,
            None => Arc::new(SecretRequestBroker::new(Arc::new(
                crate::secret_requests::NullSecretRequestSink,
            ))),
        };
        options.secrets = Some(Arc::clone(&secrets));
        let workspace = startup_workspace(&options);
        let mode = options.mode;
        let mut inner = Inner::new(mode);
        // Capture pending permission prompts host-side for the remote API while
        // still forwarding every event to the real sink (desktop webview).
        let pending_permissions: PendingPermissions = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink: Arc<dyn EventSink> = Arc::new(PermissionCaptureSink::new(
            sink,
            Arc::clone(&pending_permissions),
        ));
        match build_runtime(
            &options,
            &workspace,
            options.model.clone(),
            ChatStart::Fresh(mode),
            None,
            None,
        )
        .await
        {
            Ok(runtime) => {
                // Subscribe before spawning the bridge so the first event
                // (for example the first `SessionCreated`) cannot be missed.
                let receiver = runtime.events.subscribe();
                let bridge = spawn_event_bridge(receiver, Arc::clone(&sink));
                (inner.mode, inner.agent) = initial_chat_profile(&runtime, runtime.mode);
                inner.replace_runtime(Arc::new(runtime));
                inner.bridge = Some(bridge);
            }
            Err(error) => {
                inner.startup_error = Some(startup_error_message(&workspace, &error));
            }
        }
        // T90: global `auto_resume` (default ON). Missing/unreadable config
        // keeps the OpenCode-parity default; `set_auto_resume` updates both the
        // file and the live flag immediately.
        inner.auto_resume = inner.runtime.as_ref().is_none_or(|runtime| {
            read_global_config(&runtime.loaded.paths.global_config)
                .map(|raw| auto_resume_setting(&raw))
                .unwrap_or(true)
        });
        let mcp_auth_sink = options.mcp_auth_sink.clone();
        let oauth_opener = options.oauth_opener.clone();
        let history_namespace = crate::history_namespace::startup(
            inner.runtime.as_ref().map(|runtime| &runtime.loaded.paths),
            &options,
            &workspace,
        );
        let initial_repository = inner
            .runtime
            .as_ref()
            .map(|runtime| runtime.repository.clone());
        // T70: the startup runtime's snapshot manager is also the shared
        // per-workspace manager, so the very first turn runtime shares its git
        // lock instead of building a second manager for the same workspace.
        let initial_snapshots: HashMap<PathBuf, GitSnapshotManager> = inner
            .runtime
            .as_ref()
            .map(|runtime| {
                let key = std::fs::canonicalize(&runtime.workspace_root)
                    .unwrap_or_else(|_| runtime.workspace_root.clone());
                (key, runtime.snapshot_manager.clone())
            })
            .into_iter()
            .collect();
        let workspace_watch_sink = options.workspace_watch_sink.clone();
        let app = Arc::new_cyclic(|handle| Self {
            history_namespace,
            activity,
            review_window: std::sync::atomic::AtomicU64::new(0),
            copy_dialog: Arc::new(tokio::sync::Semaphore::new(1)),
            rewind_previews: tokio::sync::Semaphore::new(2),
            session_save: Mutex::new(()),
            searches: crate::session_search::SearchGate::default(),
            file_searches: crate::session_search::SearchGate::default(),
            outline_requests: crate::session_search::SearchGate::default(),
            file_search_epoch: tokio::sync::watch::channel(()).0,
            handle: handle.clone(),
            options,
            sink,
            inner: Arc::new(Mutex::new(inner)),
            pending_permissions,
            questions,
            secrets,
            mcp_auth_sink,
            oauth_opener,
            update_in_progress: Arc::new(AtomicBool::new(false)),
            agents_dirty: AtomicBool::new(false),
            display_refresh: Arc::new(Mutex::new(())),
            skills_dirty: AtomicBool::new(false),
            shared_repository: std::sync::Mutex::new(initial_repository),
            shared_snapshots: std::sync::Mutex::new(initial_snapshots),
            background_listener: std::sync::Mutex::new(None),
            workspace_watch_sink,
            workspace_watcher: std::sync::Mutex::new(WorkspaceWatchSlot::default()),
            watch_shutdown: AtomicBool::new(false),
        });
        // T90: subscribe before returning so a background shell finishing right
        // after startup is still observed.
        app.spawn_background_resume_listener();
        // T87: the startup runtime is the first displayed runtime; watch its MCP manager for
        // live catalog changes too (later display runtimes go through adopt_display_runtime).
        let startup_runtime = app.inner.lock().await.runtime.clone();
        if let Some(runtime) = startup_runtime {
            app.watch_mcp_catalog(&runtime);
            // T105: start the workspace filesystem watcher for the displayed
            // workspace (non-fatal on failure; T83 poll/manual refresh remain).
            app.sync_workspace_watch(&runtime.workspace_root);
        }
        app
    }

    /// T70: clone the process-wide shared SQLite repository for a new runtime
    /// build. `None` before the first runtime exists (startup failure/retry);
    /// the first successfully built runtime's repository is remembered.
    fn shared_repository(&self) -> Option<SqliteRepository> {
        match self.shared_repository.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// T70: remember the first runtime's repository so every later display or
    /// turn runtime shares its connection.
    fn remember_repository(&self, repository: &SqliteRepository) {
        match self.shared_repository.lock() {
            Ok(mut guard) => {
                if guard.is_none() {
                    *guard = Some(repository.clone());
                }
            }
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                if guard.is_none() {
                    *guard = Some(repository.clone());
                }
            }
        }
    }

    /// T70: the shared snapshot manager for a workspace, when one has already
    /// been created (keyed by canonical workspace root).
    fn shared_snapshot_for(&self, workspace_root: &Path) -> Option<GitSnapshotManager> {
        let key = std::fs::canonicalize(workspace_root).ok()?;
        match self.shared_snapshots.lock() {
            Ok(guard) => guard.get(&key).cloned(),
            Err(poisoned) => poisoned.into_inner().get(&key).cloned(),
        }
    }

    /// T70: remember the first snapshot manager built for a workspace.
    fn remember_snapshot(&self, runtime: &Runtime) {
        let key = std::fs::canonicalize(&runtime.workspace_root)
            .unwrap_or_else(|_| runtime.workspace_root.clone());
        let manager = runtime.snapshot_manager.clone();
        match self.shared_snapshots.lock() {
            Ok(mut guard) => {
                guard.entry(key).or_insert(manager);
            }
            Err(poisoned) => {
                poisoned.into_inner().entry(key).or_insert(manager);
            }
        }
    }

    /// Permission prompts currently awaiting an answer (host-side mirror used
    /// by the remote control API). Ordered by arrival; empty on a fresh host.
    pub async fn pending_permissions(&self) -> Vec<PermissionRequest> {
        let mut visible = match self.pending_permissions.lock() {
            Ok(pending) => pending.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        // The requester can resume before its resolution crosses the
        // asynchronous bridge. Keep the arrival order but report only
        // answerable requests. Never hold the registry across a wait.
        if !visible.is_empty() {
            let state = self.inner.lock().await;
            visible.retain(|request| state.prompt_pending(request.id));
        }
        visible
    }

    /// Check just a request already displayed by the main webview. The
    /// capture sink registers the id before forwarding its request and only
    /// removes it on resolution. A retired or poisoned registry cannot
    /// establish absence. Never copy a target or preview into this response.
    pub async fn check_permission_pending(&self, request_id: &str) -> Result<bool, String> {
        let id =
            Uuid::parse_str(request_id).map_err(|_| "Invalid permission request id.".to_owned())?;
        let state = self.inner.lock().await;
        if state.retired {
            return Err("The runtime has been shut down.".to_owned());
        }
        let captured = self
            .pending_permissions
            .lock()
            .map_err(|_| "Could not verify the permission request.".to_owned())?
            .iter()
            .any(|request| request.id == id);
        Ok(captured && state.prompt_pending(id))
    }

    /// T43: questions currently awaiting a user answer, oldest first. This is
    /// the source of truth for a frontend reload (events may have been
    /// missed); empty on a fresh host or after every answer/skip/cancel.
    pub fn pending_questions(&self) -> Vec<PendingQuestion> {
        self.questions.pending()
    }

    /// T43: the shared pending-question broker (host-side mirror for tests and
    /// embedders). Commands go through [`AppRuntime::answer_question`] and
    /// [`AppRuntime::skip_question`] so the retired/validation checks apply.
    pub fn question_broker(&self) -> Arc<QuestionBroker> {
        Arc::clone(&self.questions)
    }

    /// T43: answer one pending question. `question_id` is the UUID string from
    /// `pending_questions` / the `question-asked` event; `answers` must contain
    /// exactly one entry per question (0-based option indices + optional custom
    /// text) and is validated against the pending question. Invalid answers
    /// leave the question pending (clean error); unknown/stale ids are a clean
    /// "no longer pending" error. Returns the resolved event payload.
    pub async fn answer_question(
        &self,
        question_id: &str,
        answers: &[QuestionAnswerInput],
    ) -> Result<QuestionResolved, String> {
        let id = self.question_id(question_id).await?;
        self.questions
            .answer(id, answers)
            .map_err(question_error_message)
    }

    /// T43: skip one pending question. The waiting tool receives a normal
    /// "user declined" result and the turn continues (it is not an error).
    pub async fn skip_question(&self, question_id: &str) -> Result<QuestionResolved, String> {
        let id = self.question_id(question_id).await?;
        self.questions.skip(id).map_err(question_error_message)
    }

    /// Parse a question id after checking the runtime is still live.
    async fn question_id(&self, question_id: &str) -> Result<Uuid, String> {
        let state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        drop(state);
        parse_question_id(question_id).map_err(question_error_message)
    }

    /// T111: secret requests currently awaiting a user-entered value, oldest
    /// first. Source of truth for a frontend reload (`events may have been
    /// missed`); empty on a fresh host or after every save/skip/cancel.
    pub fn pending_secret_requests(&self) -> Vec<PendingSecretRequest> {
        self.secrets.pending()
    }

    /// T111: the shared pending-secret-request broker (host-side mirror for
    /// tests and embedders). Commands go through
    /// [`Self::answer_secret_request`] / [`Self::skip_secret_request`] so the
    /// store-write and stale-id checks apply.
    pub fn secret_request_broker(&self) -> Arc<SecretRequestBroker> {
        Arc::clone(&self.secrets)
    }

    /// T111: save the value the user typed into the masked modal.
    ///
    /// * `secret_request_id` is the UUID from `pending_secret_requests` / the
    ///   `secret-requested` event; unknown/stale ids are a clean error.
    /// * `value` is **write-only**: it is validated and written straight into
    ///   T107's `0600` store for the workspace captured by the requesting tool
    ///   (never for an arbitrary IPC-supplied path), then dropped. It is never
    ///   returned, logged or included in an error; invalid values leave the
    ///   request pending so the modal can show the message inline and retry.
    /// * `scope` is the user's choice in the modal (`project` / `global`);
    ///   omitted/`None` keeps the scope the model requested.
    /// * On success the waiting tool receives only `{status:"set", name, scope}`.
    pub async fn answer_secret_request(
        &self,
        secret_request_id: &str,
        value: &str,
        scope: Option<&str>,
    ) -> Result<SecretRequestResolved, String> {
        let id = self.secret_request_id(secret_request_id).await?;
        let target = self.secrets.target(id).map_err(|error| error.to_string())?;
        let chosen = match scope {
            Some(raw) => parse_secret_scope(raw).map_err(|error| error.to_string())?,
            None => target.pending.scope,
        };
        let runtime = self.require_runtime().await?;
        let store = EnvSecretStore::from_paths(&runtime.loaded.paths);
        let name = target.pending.name;
        let workspace = target.workspace_root;
        let value = value.to_owned();
        tokio::task::spawn_blocking(move || store.set(&workspace, &name, &value, chosen))
            .await
            .map_err(|error| format!("could not save the env secret: {error}"))?
            .map_err(|error| error.to_string())?;
        self.secrets
            .complete_set(id, chosen)
            .map_err(|error| error.to_string())
    }

    /// T111: skip one pending secret request (Esc / Skip). The waiting tool
    /// receives the normal "User declined to provide the secret." result and
    /// the turn continues (it is not an error).
    pub async fn skip_secret_request(
        &self,
        secret_request_id: &str,
    ) -> Result<SecretRequestResolved, String> {
        let id = self.secret_request_id(secret_request_id).await?;
        self.secrets.skip(id).map_err(|error| error.to_string())
    }

    /// Parse a secret-request id after checking the runtime is still live.
    async fn secret_request_id(&self, secret_request_id: &str) -> Result<Uuid, String> {
        let state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        drop(state);
        parse_secret_request_id(secret_request_id).map_err(|error| error.to_string())
    }

    /// Current workspace snapshot, or the stored clean startup error.
    ///
    /// When the initial startup failed (for example the API key was missing),
    /// this retries building the runtime so fixing the config/auth and calling
    /// `bootstrap` again recovers without restarting the app.
    pub async fn bootstrap(&self) -> Result<WorkspaceSnapshot, String> {
        let needs_retry = {
            let state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            state.runtime.is_none()
        };
        if needs_retry {
            self.retry_startup().await?;
        }
        self.snapshot().await
    }

    /// Start a turn for `prompt`, creating the active session on demand.
    ///
    /// The turn runs on a spawned task and streams through the event bridge;
    /// this returns as soon as the prompt is accepted. A second prompt while
    /// `busy` is refused with a clear error.
    pub async fn send_prompt(&self, prompt: &str) -> Result<SendPromptResult, String> {
        self.send_prompt_with_attachments(prompt, Vec::new()).await
    }

    /// One direct, explicitly confirmed premium turn. The target is checked
    /// both before reserving the session and after rebuilding its runtime.
    pub async fn send_fast_prompt(
        &self,
        prompt: &str,
        attachments: Vec<AttachmentInput>,
        fast: crate::dto::FastTarget,
    ) -> Result<SendPromptResult, String> {
        self.start_turn(None, Some(prompt), attachments, None, Some(fast))
            .await
    }

    /// T91: start a turn for the displayed session (or the on-demand new one)
    /// with optional per-invocation custom-command overrides. The overrides
    /// apply to this invocation only; the session's saved agent/model/mode are
    /// left untouched. `subtask: true` runs the expanded prompt as a real child
    /// task and returns the parent session id.
    pub async fn send_prompt_command(
        &self,
        prompt: &str,
        attachments: Vec<AttachmentInput>,
        overrides: Option<CommandOverridesDto>,
    ) -> Result<SendPromptResult, String> {
        self.start_turn(None, Some(prompt), attachments, overrides, None)
            .await
    }

    /// T70: start a turn for `prompt` in a specific existing session without
    /// changing what is displayed. Used by the frontend's per-session queue
    /// auto-drain so a hidden session's queued follow-up can start while the
    /// user is looking at (or running) another session. The target may be the
    /// displayed session or any idle background session; it is refused at the
    /// concurrency cap or when that session already has a running/starting
    /// turn. Text only (queued follow-ups never carry attachments).
    pub async fn send_prompt_to_session(
        &self,
        session_id: &str,
        prompt: &str,
    ) -> Result<SendPromptResult, String> {
        let id = parse_session_id(session_id)?;
        self.start_turn(Some(id), Some(prompt), Vec::new(), None, None)
            .await
    }

    /// T91: explicit-session send with custom-command overrides (hidden
    /// per-session queue auto-drain). Same semantics as
    /// [`Self::send_prompt_command`], without switching the displayed session.
    pub async fn send_prompt_to_session_command(
        &self,
        session_id: &str,
        prompt: &str,
        overrides: Option<CommandOverridesDto>,
    ) -> Result<SendPromptResult, String> {
        let id = parse_session_id(session_id)?;
        self.start_turn(Some(id), Some(prompt), Vec::new(), overrides, None)
            .await
    }

    /// Text-only queue route. A displayed send follows the current selection
    /// and a hidden send names its destination explicitly. Both require the
    /// owner the user saw, under the same lock as turn reservation.
    pub(crate) async fn send_queued_prompt(
        &self,
        session_id: Option<&str>,
        prompt: &str,
        overrides: Option<CommandOverridesDto>,
        target: QueueTarget,
    ) -> Result<SendPromptResult, String> {
        self.start_guarded_turn(
            session_id.map(parse_session_id).transpose()?,
            Some(prompt),
            Vec::new(),
            overrides,
            Some(DisplayedPrompt::Queue(target)),
            None,
        )
        .await
    }

    /// Bind a direct send to the chat (or blank workspace) that owned the draft.
    /// A separate display check followed by an unguarded call would still let a
    /// concurrent switch take the prompt between that check and reservation.
    pub(crate) async fn send_displayed_prompt(
        &self,
        prompt: &str,
        attachments: Vec<AttachmentInput>,
        overrides: Option<CommandOverridesDto>,
        fast: Option<crate::dto::FastTarget>,
        owner: QueueTarget,
    ) -> Result<SendPromptResult, String> {
        self.start_guarded_turn(
            None,
            Some(prompt),
            attachments,
            overrides,
            Some(DisplayedPrompt::Direct(owner, fast)),
            None,
        )
        .await
    }

    /// Start a turn for `prompt` with optional media and local text attachments.
    ///
    /// `attachments` are re-validated here (never trusting the WebView):
    /// allowed MIME types, strict base64, per-image and total size caps,
    /// signature/MIME agreement and the display-name sanitizer all live in
    /// [`crate::attachments`]. An empty prompt is accepted only when at least
    /// one valid attachment is present; a text-only call with an empty prompt keeps
    /// the existing `prompt cannot be empty` error.
    ///
    /// T63: takes the parsed `Vec<AttachmentInput>` by value and validates it
    /// with the combined prompt validator, so the base64
    /// payloads are moved (not cloned) into the runner's attachment parts.
    /// T115: the same list may mix images and PDF documents; order is preserved
    /// in the persisted user message and on the provider wire.
    ///
    /// T70: starts a turn for the **displayed** session regardless of turns
    /// running in other sessions. The turn gets its own runtime + bridge (built
    /// outside the state lock) so it can overlap other turns across sessions,
    /// models and workspaces. Up to `MAX_CONCURRENT_TURNS` (4) turns run at once;
    /// a send in a session that is already running is refused (the UI steers
    /// or queues instead).
    pub async fn send_prompt_with_attachments(
        &self,
        prompt: &str,
        attachments: Vec<AttachmentInput>,
    ) -> Result<SendPromptResult, String> {
        self.start_turn(None, Some(prompt), attachments, None, None)
            .await
    }

    /// T70: shared implementation for displayed-session sends (`target = None`),
    /// on-demand new-session sends, explicit-session sends (queue drain) and
    /// T90 automatic background-resume turns (`prompt = None`, `target = Some`).
    async fn start_turn(
        &self,
        target: Option<Uuid>,
        prompt: Option<&str>,
        attachments: Vec<AttachmentInput>,
        overrides: Option<CommandOverridesDto>,
        fast: Option<crate::dto::FastTarget>,
    ) -> Result<SendPromptResult, String> {
        self.start_guarded_turn(
            target,
            prompt,
            attachments,
            overrides,
            fast.map(DisplayedPrompt::Fast),
            None,
        )
        .await
    }

    pub(crate) async fn send_paired_prompt(
        &self,
        prompt: String,
        target: EffortTarget,
        mode: AgentMode,
    ) -> Result<SendPromptResult, String> {
        // A disconnected HTTP client must not strand a pending reservation.
        let app = self.handle.upgrade().ok_or(PAIRED_PROMPT_CHANGED)?;
        tokio::spawn(async move {
            app.start_guarded_turn(
                None,
                Some(&prompt),
                vec![],
                None,
                Some(DisplayedPrompt::Paired(target, mode)),
                None,
            )
            .await
        })
        .await
        .map_err(|_| "The paired prompt could not be started.".to_owned())?
    }

    // Keep the runtime builder and reservation state out of every caller's
    // future. Repeated sends in one task exhausted the Windows thread stack.
    // Pinning at this shared boundary keeps cancellation and borrows local.
    fn start_guarded_turn<'a>(
        &'a self,
        target: Option<Uuid>,
        prompt: Option<&'a str>,
        attachments: Vec<AttachmentInput>,
        overrides: Option<CommandOverridesDto>,
        displayed: Option<DisplayedPrompt>,
        explicit: Option<ExplicitPrompt>,
    ) -> impl std::future::Future<Output = Result<SendPromptResult, String>> + Send + 'a {
        Box::pin(self.run_guarded_turn(target, prompt, attachments, overrides, displayed, explicit))
    }

    async fn run_guarded_turn(
        &self,
        target: Option<Uuid>,
        prompt: Option<&str>,
        attachments: Vec<AttachmentInput>,
        overrides: Option<CommandOverridesDto>,
        displayed: Option<DisplayedPrompt>,
        explicit: Option<ExplicitPrompt>,
    ) -> Result<SendPromptResult, String> {
        if prompt.is_some_and(chat_window::setup_command) {
            return Err("Open provider or secret settings in the workbench.".into());
        }
        if prompt.is_some_and(chat_window::goal_command) {
            return Err("Review goals separately in the workbench.".into());
        }
        if prompt.is_some_and(chat_window::side_question) {
            return Err("Review side questions separately in the workbench.".into());
        }
        let document = self.review_window.load(Ordering::Acquire);
        let file_parent = target.is_none()
            && explicit.is_none()
            && overrides.is_none()
            && prompt.is_some_and(queued_files::plain)
            && matches!(
                &displayed,
                None | Some(
                    DisplayedPrompt::Direct(_, None)
                        | DisplayedPrompt::Queue(_)
                        | DisplayedPrompt::QueuedFiles(_)
                )
            );
        let mut files = None;
        let mut proposal = None;
        let (fast, paired, goal, destination) = match displayed {
            Some(DisplayedPrompt::AppMessage(permit)) => {
                let route = permit.route();
                proposal = Some(permit);
                (None, Some(route), None, None)
            }
            Some(DisplayedPrompt::QueuedFiles(permit)) => {
                files = Some(permit);
                (None, None, None, None)
            }
            Some(DisplayedPrompt::Fast(choice)) => (Some(choice), None, None, None),
            Some(DisplayedPrompt::Paired(owner, mode)) => (None, Some((owner, mode)), None, None),
            Some(DisplayedPrompt::Goal(permit)) => (None, None, Some(permit), None),
            Some(DisplayedPrompt::Queue(expected)) => {
                (None, None, None, Some((expected, QUEUE_CHANGED)))
            }
            Some(DisplayedPrompt::Direct(expected, fast)) => (
                fast,
                None,
                None,
                Some((expected, PROMPT_DESTINATION_CHANGED)),
            ),
            None => (None, None, None, None),
        };
        if goal.is_some()
            && (target.is_some()
                || prompt.is_none()
                || !attachments.is_empty()
                || overrides.is_some()
                || explicit.is_some())
        {
            return Err(goal::STALE.into());
        }
        if (matches!(explicit, Some(ExplicitPrompt::Window(_))) || paired.is_some())
            && prompt.is_none_or(|text| {
                !(chat_window::external_text(text)
                    || (proposal.is_some() && text.is_empty() && !attachments.is_empty()))
            })
        {
            return Err(
                "Enter a text prompt. Open provider or secret settings in the workbench.".into(),
            );
        }
        if fast.is_some() && (target.is_some() || prompt.is_none() || overrides.is_some()) {
            return Err("Fast mode requires a direct prompt in the displayed chat.".into());
        }
        let (expanded, attachments) = validate_prompt(prompt, attachments)?;
        let prompt = expanded.as_deref().or(prompt);
        // T90: `prompt = None` is an automatic background-resume turn: no user
        // prompt is persisted; it only delivers pending shell completion
        // notices. Public send paths always pass `Some`.
        let resume = prompt.is_none();
        let ordinary = !resume && explicit.is_none() && goal.is_none();
        if let Some(prompt) = prompt {
            if prompt.trim().is_empty() && attachments.is_empty() {
                return Err("prompt cannot be empty".to_owned());
            }
        }
        // T91: custom-command overrides (format only); resolved against the
        // fresh turn runtime below so freshly saved custom agents are seen.
        let command = normalize_command_overrides(overrides)?;
        // T90: resume turns never carry user text. T91 command fields only
        // arrive with a prompt, so they are rejected on an automatic resume.
        if resume
            && (command.agent.is_some()
                || command.model.is_some()
                || command.subtask
                || command.title.is_some())
        {
            return Err("background auto-resume does not accept command overrides".to_owned());
        }
        // T91's subtask/child-title path uses the expanded command text; a
        // resume turn never reaches it (subtask is rejected above).
        let prompt_text = prompt.unwrap_or("");

        // Protected submissions have their own static stale-review errors.
        // They must not expose agent or catalog diagnostics to another caller.
        let agent_error = |error: String| {
            if paired.is_some() {
                PAIRED_PROMPT_CHANGED.into()
            } else if explicit.is_some() {
                session_control::CHANGED.into()
            } else if goal.is_some() {
                goal::STALE.into()
            } else {
                error
            }
        };

        struct TurnPlan {
            draft_effort: Option<draft_picks::DraftEffort>,
            existing: Option<SessionRecord>,
            workspace_key: String,
            /// Model the turn runtime is built on (a command `model:` override).
            model_id: String,
            /// Model persisted on a newly created session (never a command override).
            session_model_id: String,
            /// Mode persisted on a new session / used for mode model resolution.
            mode: AgentMode,
            requested_agent: Option<String>,
            command: CommandOverrides,
        }

        // Phase 1: validate, check the per-session busy state + cap, reserve.
        let (plan, directory, command_route, agent_review) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.transitioning || state.display_switching {
                return Err("the workspace is being updated; try again in a moment".to_owned());
            }
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            if files
                .as_ref()
                .is_some_and(|permit| !permit.matches(self, &state))
            {
                return Err(queued_files::STALE.into());
            }
            // T91: validate an explicit command model against the catalog before
            // anything is reserved; `build_preferred` would otherwise silently fall
            // back to another model.
            let command_route = if let Some(model) = &command.model {
                let route = checked_command_model(&runtime, model)?;
                if runtime
                    .loaded
                    .resolve_api_key_for_provider(&route.provider.id)
                    .is_err()
                {
                    return Err(format!(
                        "Model `{model}` is unavailable: no API key is configured for provider `{}`.",
                        route.provider.id
                    ));
                }
                Some(route)
            } else {
                None
            };
            let existing = match target {
                Some(id) => Some(state.selected_target(&runtime, id)?),
                None => {
                    state.check_display_owner(&runtime)?;
                    state.session.clone()
                }
            };
            if let Some((expected, changed)) = &destination {
                if !expected.matches(&runtime, existing.as_ref()) {
                    return Err((*changed).into());
                }
            }
            if let Some((owner, mode)) = &paired {
                if !owner.owns_paired_prompt(*mode, &state, &runtime)
                    || !runtime.can_forward_verbatim(prompt_text)
                {
                    return Err(PAIRED_PROMPT_CHANGED.into());
                }
            }
            // Covers displayed sends, explicit session queue drains, custom
            // commands, attachment-only prompts and shell auto-resume.
            let existing = if let Some(permit) = &goal {
                if !permit.matches(self, &state, prompt_text) {
                    return Err(goal::STALE.into());
                }
                Some(permit.row.clone())
            } else {
                existing
            };
            if goal.is_none()
                && existing
                    .as_ref()
                    .is_some_and(|row| state.goal_reservation() == Some(row.id))
            {
                return Err(goal::STALE.into());
            }
            require_primary(existing.as_ref())?;
            if let Some(row) = existing.as_ref().filter(|_| command_route.is_none()) {
                check_saved_provider(&runtime, row)?;
            }
            // A target id can refer to the visible chat. In that case
            // selected_target has already read a newer row than the user saw.
            if ordinary
                && existing.as_ref().is_some_and(|row| {
                    state.session.as_ref().is_some_and(|displayed| {
                        displayed.id == row.id
                            && (state.mode != row.mode || !submission::same_route(displayed, row))
                    })
                })
            {
                return Err(agent_error(DISPLAY_CHANGED.into()));
            }
            if let Some(permit) = &explicit {
                if !permit.matches(&state, &runtime, existing.as_ref(), prompt_text) {
                    return Err(session_control::CHANGED.into());
                }
            }
            if let Some(choice) = &fast {
                if !choice.matches_display(&state, &runtime) {
                    return Err("Fast mode is unavailable or the selected chat or model changed. Confirm the current model before sending.".into());
                }
            }
            if let Some(session) = &existing {
                if state.running.contains_key(&session.id)
                    || state.pending_turns.contains(&session.id)
                {
                    return Err(
                        "a turn is already running in this session; steer it or wait for it to finish"
                            .to_owned(),
                    );
                }
            }
            if resume {
                let session = existing.as_ref().ok_or_else(|| {
                    "background auto-resume requires an existing session".to_owned()
                })?;
                // T90: auto-resume only targets the active workspace. A
                // workspace switch stops the old workspace's shells, and an
                // auto turn must never resurrect another project's session
                // while the user is looking elsewhere.
                if session.workspace_path != runtime.workspace_key {
                    return Err(
                        "background auto-resume only applies to the active workspace".to_owned(),
                    );
                }
                if !state.auto_resume {
                    return Err("background auto-resume is disabled".to_owned());
                }
                if BackgroundShells::global().pending_notice_count(session.id) == 0 {
                    return Err("no pending background-shell completion notice".to_owned());
                }
            }
            let in_flight = state.running.len()
                + state.pending_turns.len()
                + usize::from(state.pending_new_session);
            if in_flight >= MAX_CONCURRENT_TURNS {
                return Err(format!(
                    "Too many turns are running (max {MAX_CONCURRENT_TURNS}). Finish or stop one first."
                ));
            }
            let displayed = existing.as_ref().is_none_or(|row| {
                state
                    .session
                    .as_ref()
                    .is_some_and(|active| active.id == row.id)
            });
            let agent_review = agent_model::Review::capture(
                &runtime,
                existing.as_ref(),
                displayed.then_some(state.agent.as_str()),
                &command,
            )
            .map_err(agent_error)?;
            let directory = BackgroundShells::global()
                .claim_workdir(Path::new(
                    existing
                        .as_ref()
                        .map_or(&runtime.workspace_key, |session| &session.workspace_path),
                ))
                .ok_or("This chat's worktree is being removed.")?;
            let plan = match existing {
                Some(session) => {
                    // T91: override only this turn's runtime model; the session's
                    // saved model stays the default for future turns.
                    let plan = TurnPlan {
                        draft_effort: None,
                        workspace_key: session.workspace_path.clone(),
                        model_id: command_route
                            .as_ref()
                            .map(|route| route.model.id.clone())
                            .unwrap_or_else(|| session.model_id.clone()),
                        session_model_id: session.model_id.clone(),
                        mode: session.mode,
                        requested_agent: None,
                        existing: Some(session.clone()),
                        command: command.clone(),
                    };
                    // Consume a reviewed app message at the same boundary as
                    // the reservation. Retiring this lease earlier would
                    // invalidate the caller's own authorization.
                    if let Some(permit) = &proposal {
                        permit.commit(self, &state, session.id)?;
                    }
                    state.pending_turns.insert(session.id);
                    plan
                }
                None => {
                    if state.pending_new_session {
                        return Err(
                            "a turn is already starting in this session; try again in a moment"
                                .to_owned(),
                        );
                    }
                    state.pending_new_session = true;
                    TurnPlan {
                        draft_effort: state.draft_effort(&runtime).cloned(),
                        workspace_key: runtime.workspace_key.clone(),
                        model_id: command_route
                            .as_ref()
                            .map(|route| route.model.id.clone())
                            .unwrap_or_else(|| runtime.model.id.clone()),
                        session_model_id: runtime.model.id.clone(),
                        mode: state.mode,
                        requested_agent: Some(state.agent.clone()),
                        existing: None,
                        command: command.clone(),
                    }
                }
            };
            if files.is_none() {
                state.queued_files = None;
            }
            state.sync_running_summary();
            (plan, directory, command_route, agent_review)
        };

        // Cleanup helper for early exits: release the reservation and sync.
        async fn release_reservation(
            inner: &Arc<Mutex<Inner>>,
            reserved_id: Option<Uuid>,
            pending_new: bool,
        ) {
            let mut state = inner.lock().await;
            if let Some(id) = reserved_id {
                state.pending_turns.remove(&id);
            }
            if pending_new {
                state.pending_new_session = false;
            }
            state.sync_running_summary();
        }
        let reserved_id = plan.existing.as_ref().map(|session| session.id);
        let pending_new = plan.existing.is_none();

        // Phase 2: build a dedicated turn runtime + bridge outside the lock.
        // It starts on the session's recorded model — or the command's `model:`
        // override (T91) — and a custom primary agent's model override applies
        // in `build_runner` unless the command overrode the model.
        let mut workspace = PathBuf::from(&plan.workspace_key);
        if let Some(permit) = &goal {
            // ConfigPaths can be injected by a host using a symlink spelling
            // (e.g. macOS /tmp). Preserve its reviewed spelling, but only for
            // the original checkout and its pinned directory identity.
            if self.options.paths.is_some() {
                let Some(original) = permit.workspace(&plan.workspace_key) else {
                    release_reservation(&self.inner, reserved_id, pending_new).await;
                    return Err(goal::STALE.into());
                };
                workspace = original;
            }
        }
        let built = match self
            .build_preferred(
                &workspace,
                Some(plan.model_id.clone()),
                ChatStart::Turn(plan.mode),
            )
            .await
        {
            Ok(runtime) => runtime,
            Err(error) => {
                release_reservation(&self.inner, reserved_id, pending_new).await;
                return Err(format!("failed to prepare a turn runtime: {error}"));
            }
        };
        let mut built = built;
        if !resume
            && !plan.command.subtask
            && plan.mode == AgentMode::Build
            && built.loaded.config.session_control
        {
            built.tools.push(Arc::new(session_control::SessionTool::new(
                self.handle.clone(),
            )));
        }
        let runtime = self.adopt_runtime(built);
        let (turn_runtime, turn_bridge) = runtime;

        #[cfg(test)]
        {
            let hook = self.inner.lock().await.after_turn_build.take();
            if let Some(run) = hook {
                run();
            }
        }
        // Existing chats are re-read below using their exact captured owner.
        // A draft has no row yet, so check its resolved project before creation.
        if let Some((expected, changed)) = &destination {
            if plan.existing.is_none() && !expected.matches(&turn_runtime, None) {
                release_reservation(&self.inner, reserved_id, pending_new).await;
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err((*changed).into());
            }
        }
        if let Some(existing) = &plan.existing {
            if let Err(error) = SessionOwner::capture(existing)
                .read(&turn_runtime)
                .and_then(|current| {
                    if ordinary && !submission::same_route(existing, &current) {
                        return Err(agent_error(DISPLAY_CHANGED.into()));
                    }
                    Ok(())
                })
            {
                release_reservation(&self.inner, reserved_id, pending_new).await;
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err(error);
            }
        }

        // T91: `build_preferred` falls back to the workspace model when the
        // preferred id is unknown; a command `model:` override must never
        // silently run on another model.
        if let Some(model) = &plan.command.model {
            if turn_runtime.model.id != plan.model_id {
                release_reservation(&self.inner, reserved_id, pending_new).await;
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err(format!(
                    "Model `{model}` is unavailable in this workspace; the command was not run."
                ));
            }
            // An ID can survive a provider change while the turn runtime
            // is being built. Require the reviewed pair before any send.
            let matches = command_route.as_ref().is_some_and(|reviewed| {
                turn_runtime.model == reviewed.model
                    && turn_runtime
                        .command_model(model)
                        .is_ok_and(|now| &now == reviewed)
            });
            if !matches {
                release_reservation(&self.inner, reserved_id, pending_new).await;
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err(ROUTE_CHANGED.into());
            }
        }
        // The displayed command was already validated. A missing or
        // incompatible agent at this point is a changed registration.
        let (agent_override, mode_override) =
            match resolve_command_agent(&turn_runtime, &plan.command) {
                Ok(resolved) => resolved,
                Err(_) => {
                    release_reservation(&self.inner, reserved_id, pending_new).await;
                    retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                    return Err(agent_error(agent_model::CHANGED.into()));
                }
            };
        let force_runtime_model = plan.command.model.is_some();
        let selected_agent = match agent_review.confirm(
            &turn_runtime,
            plan.existing.as_ref(),
            plan.requested_agent.as_deref(),
            agent_override.as_deref(),
            force_runtime_model,
        ) {
            Ok(selected) => selected,
            Err(error) => {
                release_reservation(&self.inner, reserved_id, pending_new).await;
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err(agent_error(error));
            }
        };

        let (session, session_agent, agent, created_new) = match plan.existing.clone() {
            Some(session) => {
                // Use the exact reviewed selection. The load-time helper
                // would re-read and potentially clear a replaced sidecar.
                let session_agent = explicit
                    .as_ref()
                    .map(ExplicitPrompt::agent)
                    .or_else(|| goal.as_ref().map(|permit| permit.agent()))
                    .or_else(|| paired.as_ref().map(|(owner, _)| owner.agent.clone()))
                    .unwrap_or(selected_agent);
                let agent = agent_override
                    .clone()
                    .unwrap_or_else(|| session_agent.clone());
                (session, session_agent, agent, false)
            }
            None => {
                // T65: on-demand session creation for a fresh draft; a pending
                // primary-agent selection is normalized + persisted here. T91:
                // a command `agent:` override applies to this turn only and is
                // never persisted as the session's agent.
                let session_agent = selected_agent;
                let agent = agent_override
                    .clone()
                    .unwrap_or_else(|| session_agent.clone());
                let new_session = NewSession::new(
                    turn_runtime.workspace_key.clone(),
                    plan.session_model_id.clone(),
                )
                .with_mode(plan.mode);
                let session = match create_primary_chat(
                    &turn_runtime,
                    &new_session,
                    &session_agent,
                    plan.draft_effort.as_ref(),
                    force_runtime_model,
                ) {
                    Ok(session) => session,
                    Err(error) => {
                        release_reservation(&self.inner, reserved_id, pending_new).await;
                        retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                        return Err(error);
                    }
                };
                (session, session_agent, agent, true)
            }
        };

        let owner = SessionOwner::capture(&session);
        // T91: `subtask: true` runs the expanded template as a real child task
        // instead of a main turn. The parent transcript gets a `subtask` tool
        // call/result pair when the child finishes; the parent's saved agent,
        // model and mode are never changed and no main assistant turn runs.
        if plan.command.subtask {
            let saved_parent =
                (session_agent != DEFAULT_AGENT_ID).then_some(session_agent.as_str());
            let Some(parent_stamp) = turn_runtime
                .repository
                .review_submission(&session, saved_parent)
                .ok()
                .flatten()
            else {
                release_reservation(&self.inner, reserved_id, pending_new).await;
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err(DISPLAY_CHANGED.into());
            };
            let child_role = agent.clone();
            let (child_model_id, child_mode) = match turn_runtime
                .command_subtask_target(&child_role, force_runtime_model)
                .and_then(|target| {
                    turn_runtime.check_command_subtask(session.id, plan.mode, target)
                }) {
                Ok(target) => target,
                Err(error) => {
                    if created_new {
                        let _ = turn_runtime
                            .repository
                            .discard_empty_goal_review(&session, parent_stamp);
                    }
                    release_reservation(&self.inner, reserved_id, pending_new).await;
                    retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                    return Err(error);
                }
            };
            let title = plan
                .command
                .title
                .clone()
                .unwrap_or_else(|| command_child_title(prompt_text));
            let child_new =
                NewSession::new(turn_runtime.workspace_key.clone(), child_model_id.clone())
                    .with_parent_id(session.id)
                    .with_mode(child_mode)
                    .with_title(title);
            let saved_worker = turn_runtime
                .custom_primary_agent(&child_role)
                .map(|_| child_role.as_str());
            let launch = match submission::Child::prepare(
                &turn_runtime,
                &session,
                parent_stamp,
                created_new,
                &child_new,
                saved_worker,
            ) {
                Ok(launch) => launch,
                Err(error) => {
                    release_reservation(&self.inner, reserved_id, pending_new).await;
                    retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                    return Err(error);
                }
            };
            let child_session = &launch.worker;
            let child_runner = match turn_runtime
                .command_subtask_runner(child_session, &child_role, force_runtime_model)
                .and_then(|runner| {
                    validate_model_attachments(&runner.config().model, &attachments)
                        .map_err(|error| error.to_string())?;
                    Ok(CommandModel::apply(command_route.as_ref(), runner))
                }) {
                Ok(runner) => Arc::new(runner),
                Err(error) => {
                    launch.discard(&turn_runtime);
                    release_reservation(&self.inner, reserved_id, pending_new).await;
                    retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                    return Err(error);
                }
            };

            // Phase 3 (subtask): commit the child turn and spawn its task. The
            // parent session is adopted/displayed as usual but is NOT running.
            let mut state = self.inner.lock().await;
            state.pending_turns.remove(&session.id);
            if pending_new {
                state.pending_new_session = false;
            }
            let child_owner = SessionOwner::capture(child_session);
            if owner.read(&turn_runtime).is_err() || child_owner.read(&turn_runtime).is_err() {
                state.sync_running_summary();
                drop(state);
                launch.discard(&turn_runtime);
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err(DISPLAY_CHANGED.into());
            }
            // A mode switch can race runtime construction. Never override
            // the new selection or start a worker under stale permissions.
            let parent_visible = state.session.as_ref().map(|row| row.id) == Some(session.id)
                || (created_new && state.session.is_none());
            let mode_changed = parent_visible && state.mode != plan.mode;
            if state.retired || state.transitioning || state.display_switching || mode_changed {
                state.sync_running_summary();
                drop(state);
                launch.discard(&turn_runtime);
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                if mode_changed {
                    return Err(
                        "The session mode changed. Retry the subtask in the current mode."
                            .to_owned(),
                    );
                }
                return Err("the workspace is being updated; try again in a moment".to_owned());
            }
            let display_runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => {
                    state.sync_running_summary();
                    drop(state);
                    launch.discard(&turn_runtime);
                    retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                    return Err(
                        "the TruongCode runtime is not available; call `bootstrap` to retry"
                            .to_owned(),
                    );
                }
            };
            let displayed_target =
                state.session.as_ref().map(|displayed| displayed.id) == Some(session.id);
            if created_new {
                if state.session.is_none() {
                    // Fresh-draft subtask: adopt the created parent session as
                    // displayed (the child runs in the background).
                    state.draft_effort = None;
                    state.session = Some(session.clone());
                    state.runner = Some(Arc::new(build_runner(
                        &display_runtime,
                        &session,
                        &session_agent,
                        plan.mode,
                    )));
                    state.mode = plan.mode;
                    state.agent = session_agent.clone();
                }
            } else if displayed_target {
                state.agent = session_agent.clone();
                state.mode = plan.mode;
                if state.runner.is_none() {
                    state.runner = Some(Arc::new(build_runner(
                        &display_runtime,
                        &session,
                        &session_agent,
                        plan.mode,
                    )));
                }
            }
            let finish = turn_bridge.defer_finish(child_session.id);
            let start_order = state.next_start_order();
            state.running.insert(
                child_session.id,
                RunningTurn {
                    start_order,
                    owner: child_owner.clone(),
                    document: self.review_window.load(Ordering::Acquire),
                    goal: None,
                    id: Uuid::new_v4(),
                    queued_review: Default::default(),
                    steered: AtomicBool::new(false),
                    _directory: directory,
                    session_id: child_session.id,
                    command_parent: Some(session.id),
                    runner: Arc::clone(&child_runner),
                    runtime: Arc::clone(&turn_runtime),
                    bridge: Some(turn_bridge),
                },
            );
            state.sync_running_summary();
            let inner = Arc::clone(&self.inner);
            let task_runner = Arc::clone(&child_runner);
            let repository = turn_runtime.repository.clone();
            let parent_id = session.id;
            let child_id = child_session.id;
            let record_prompt = prompt_text.to_owned();
            let record_agent = child_role.clone();
            let record_model = child_model_id.clone();
            let activity = self.activity.clone();
            let (written, acknowledgement) = tokio::sync::oneshot::channel();
            let draft_effort = plan.draft_effort;
            #[cfg(test)]
            let before_prompt_write = state.before_prompt_write.take();
            let handle = tokio::spawn(async move {
                let receipt = std::sync::Mutex::new(Some(written));
                let outcome = {
                    let _work = activity.turn(&task_runner, &turn_runtime.permission_engine);
                    #[cfg(test)]
                    if let Some(hook) = before_prompt_write {
                        hook();
                    }
                    task_runner
                        .as_ref()
                        .clone()
                        .run_reviewed_submission(
                            &record_prompt,
                            attachments,
                            false,
                            |_| {},
                            &|message| {
                                launch.commit(
                                    &turn_runtime,
                                    &display_runtime,
                                    &task_runner,
                                    message,
                                )?;
                                if let Some(sender) =
                                    receipt.lock().ok().and_then(|mut tx| tx.take())
                                {
                                    let _ = sender.send(());
                                }
                                Ok(())
                            },
                        )
                        .await
                };
                if let Some(unwritten) = receipt
                    .into_inner()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                {
                    // A launch refusal has no parent tool exchange. Keep the
                    // sender alive until the slot and empty draft are restored.
                    {
                        let mut state = inner.lock().await;
                        if launch.discard(&turn_runtime)
                            && state.session.as_ref() == Some(&launch.parent)
                            && state
                                .runtime
                                .as_ref()
                                .is_some_and(|active| Arc::ptr_eq(active, &display_runtime))
                        {
                            state.session = None;
                            state.runner = None;
                            state.draft_effort = draft_effort;
                        }
                    }
                    finish_running_turn(&inner, child_id, &task_runner, false).await;
                    drop(finish);
                    drop(unwritten);
                    return;
                }
                let cancelled = outcome
                    .as_ref()
                    .is_ok_and(|turn| turn.reason == TurnStopReason::Cancelled);
                let (output, is_error) = match outcome {
                    Ok(outcome) => match outcome.reason {
                        TurnStopReason::Completed => match outcome.final_text {
                            Some(text) if !text.trim().is_empty() => (text, false),
                            _ => (
                                "The subtask finished without a final answer.".to_owned(),
                                true,
                            ),
                        },
                        TurnStopReason::Cancelled => {
                            ("The subtask was cancelled.".to_owned(), true)
                        }
                        TurnStopReason::MaxSteps => (
                            "The subtask did not finish within its step budget.".to_owned(),
                            true,
                        ),
                        TurnStopReason::Error => {
                            ("The subtask ended with an error.".to_owned(), true)
                        }
                    },
                    Err(error) => (format!("The subtask failed: {error}"), true),
                };
                BackgroundShells::global()
                    .shutdown_session(child_id, Duration::from_secs(2))
                    .await;
                let call_id = format!("subtask-{child_id}");
                if owner.read(&turn_runtime).is_ok() && child_owner.read(&turn_runtime).is_ok() {
                    persist_subtask_result(
                        &repository,
                        SubtaskResultRecord {
                            parent_id,
                            call_id: &call_id,
                            child_id,
                            agent: &record_agent,
                            model_id: &record_model,
                            prompt: &record_prompt,
                            output,
                            is_error,
                            cancelled,
                        },
                    );
                }
                finish_running_turn(&inner, child_id, &task_runner, false).await;
                drop(finish);
            });
            state.turn_tasks.insert(child_id, handle);
            drop(state);
            acknowledgement
                .await
                .map_err(|_| DISPLAY_CHANGED.to_owned())?;
            return Ok(SendPromptResult {
                turn_id: None,
                session_id: session.id,
                created_workspace: created_new.then_some(session.workspace_path),
                created_session_at: created_new.then_some(session.created_at),
            });
        }

        let turn_mode = mode_override.unwrap_or(plan.mode);
        let runner = build_turn_runner(
            &turn_runtime,
            &session,
            &agent,
            turn_mode,
            force_runtime_model,
        );
        let runner = Arc::new(CommandModel::apply(command_route.as_ref(), runner));

        // The live runner may use an explicit command override or a fixed
        // agent model. Return to the caller before adopting any new session
        // so a stale WebView can keep the complete draft for another model.
        if let Err(error) = validate_model_attachments(&runner.config().model, &attachments) {
            if created_new {
                let _ = turn_runtime.repository.delete_session(session.id);
            }
            release_reservation(&self.inner, reserved_id, pending_new).await;
            retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
            return Err(error.to_string());
        }

        // Phase 3: commit the turn atomically and spawn its task.
        let goal = if let Some(permit) = goal {
            match permit
                .approve(
                    Arc::clone(&turn_runtime),
                    Arc::clone(&runner),
                    agent.clone(),
                )
                .await
            {
                Ok(approved) => Some(approved),
                Err(reason) => {
                    release_reservation(&self.inner, reserved_id, pending_new).await;
                    retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                    return Err(reason.into());
                }
            }
        } else {
            None
        };
        let mut state = self.inner.lock().await;
        state.pending_turns.remove(&session.id);
        if pending_new {
            state.pending_new_session = false;
        }
        let local = match owner.read(&turn_runtime).and_then(|current| {
            if ordinary {
                submission::Permit::capture(&turn_runtime, &session, current, &session_agent)
                    .map(Some)
                    .ok_or_else(|| {
                        if paired.is_some() {
                            PAIRED_PROMPT_CHANGED.to_owned()
                        } else {
                            DISPLAY_CHANGED.to_owned()
                        }
                    })
            } else {
                Ok(None)
            }
        }) {
            Ok(review) => review,
            Err(error) => {
                state.sync_running_summary();
                drop(state);
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err(error);
            }
        };
        if state.retired || state.transitioning || state.display_switching {
            state.sync_running_summary();
            drop(state);
            // A transition/retirement raced the build: do not start the turn.
            if created_new {
                let _ = turn_runtime.repository.delete_session(session.id);
            }
            retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
            return Err("the workspace is being updated; try again in a moment".to_owned());
        }
        let display_runtime = match &state.runtime {
            Some(runtime) => Arc::clone(runtime),
            None => {
                state.sync_running_summary();
                drop(state);
                if created_new {
                    let _ = turn_runtime.repository.delete_session(session.id);
                }
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err(
                    "the TruongCode runtime is not available; call `bootstrap` to retry".to_owned(),
                );
            }
        };
        if let Some(permit) = &files {
            if !queued_files::same_route(&state, &turn_runtime, &runner)
                || !turn_runtime.handoff_settings_current()
                || !permit.matches(self, &state)
            {
                state.sync_running_summary();
                drop(state);
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err(queued_files::STALE.into());
            }
        }
        if let Some(permit) = &explicit {
            if !permit.matches(&state, &turn_runtime, Some(&session), prompt_text)
                || !permit.matches_runner(&agent, turn_mode, &runner)
            {
                state.sync_running_summary();
                drop(state);
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err(session_control::CHANGED.into());
            }
        }
        if let Some((owner, mode)) = &paired {
            if !owner.owns_paired_prompt(*mode, &state, &display_runtime)
                || !turn_runtime.can_forward_verbatim(prompt_text)
                || owner.session_id != (!created_new).then_some(session.id)
                || session.parent_id.is_some()
                || owner.workspace != turn_runtime.workspace_key
                || owner.workspace != session.workspace_path
                || owner.agent != agent
                || *mode != turn_mode
                || turn_runtime.exact_primary_model(&agent).is_none()
                || owner.model != runner.config().model.id
            {
                state.sync_running_summary();
                drop(state);
                if created_new {
                    let _ = turn_runtime.repository.delete_session(session.id);
                }
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err(PAIRED_PROMPT_CHANGED.into());
            }
        }
        if let Some(choice) = &fast {
            if !choice.matches_display(&state, &display_runtime)
                || choice.agent != agent
                || turn_runtime.exact_primary_model(&agent).is_none()
                || choice.mode != turn_mode
                || choice.workspace != turn_runtime.workspace_key
                || choice.model_id != runner.config().model.id
                || choice.provider != runner.config().model.provider
                || !runner.supports_fast_mode()
            {
                state.sync_running_summary();
                drop(state);
                if created_new {
                    let _ = turn_runtime.repository.delete_session(session.id);
                }
                retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                return Err(
                    "The Fast mode target changed. Confirm the current model before sending."
                        .into(),
                );
            }
        }
        // A prompt invalidates redo only when its append succeeds. Goals
        // already have a separate commit receipt. Background resumes have
        // no initial message, so they still invalidate on admission.
        let goal = if let Some(launch) = goal {
            match launch.arm(self, &state, Arc::clone(&turn_runtime), session.clone()) {
                Ok(armed) => {
                    state.goal_review = None;
                    Some(armed)
                }
                Err(reason) => {
                    state.sync_running_summary();
                    drop(state);
                    retire_runtime(Some(turn_bridge), Some(turn_runtime)).await;
                    return Err(reason.into());
                }
            }
        } else {
            if resume {
                display_runtime
                    .snapshot_history
                    .invalidate_redo(&display_runtime.snapshot_manager, session.id);
            }
            None
        };
        let displayed_target =
            state.session.as_ref().map(|displayed| displayed.id) == Some(session.id);
        if created_new {
            if state.session.is_none() {
                // Fresh-draft send: adopt the created session as displayed. Its
                // saved agent/mode are the chat defaults, never a per-command
                // override.
                let display_runner = Arc::new(build_runner(
                    &display_runtime,
                    &session,
                    &session_agent,
                    plan.mode,
                ));
                state.draft_effort = None;
                state.session = Some(session.clone());
                state.runner = Some(display_runner);
                state.mode = plan.mode;
                state.agent = session_agent.clone();
            }
            turn_runtime.announce_session(&session);
        } else if displayed_target {
            state.agent = session_agent.clone();
            state.mode = plan.mode;
            // The displayed session now runs on its turn runtime; the display
            // runtime keeps an idle runner for modes/steer metadata only.
            if state.runner.is_none() {
                state.runner = Some(Arc::new(build_runner(
                    &display_runtime,
                    &session,
                    &session_agent,
                    plan.mode,
                )));
            }
        }
        let finish = turn_bridge.defer_finish(session.id);
        let turn_id = Uuid::new_v4();
        let start_order = state.next_start_order();
        state.running.insert(
            session.id,
            RunningTurn {
                start_order,
                owner,
                document: self.review_window.load(Ordering::Acquire),
                goal: goal.as_ref().map(|turn| Arc::clone(&turn.marker)),
                id: turn_id,
                queued_review: Default::default(),
                steered: AtomicBool::new(false),
                _directory: directory,
                session_id: session.id,
                command_parent: None,
                runner: Arc::clone(&runner),
                runtime: Arc::clone(&turn_runtime),
                bridge: Some(turn_bridge),
            },
        );
        if file_parent && document == self.review_window.load(Ordering::Acquire) {
            state.queued_files = queued_files::Slot::start(&state, session.id, turn_id, document);
        }
        if resume {
            state.auto_resumed.insert(session.id);
        }
        state.sync_running_summary();
        self.sink.refresh_session(session.id);
        // Return a receipt for the durable prompt, never a reservation.
        // Keep a failed compare-and-append visible to the composer.
        let permit = explicit.map(submission::Permit::Explicit).or(local);
        let (reviewed, acknowledgement) = if let Some(permit) = permit {
            let (tx, rx) = tokio::sync::oneshot::channel();
            (Some((permit, std::sync::Mutex::new(Some(tx)))), Some(rx))
        } else {
            (None, None)
        };
        let (approved_goal, acknowledgement, first_goal) = match goal {
            Some(armed) => (
                Some(armed.approved),
                Some(armed.acknowledgement),
                armed.first,
            ),
            None => (None, acknowledgement, None),
        };
        if first_goal.is_some() {
            // Block a competing first send until the receipt settles. Only
            // the successful append can turn a reservation into this chat.
            state.pending_new_session = true;
            state.pending_new_goal = Some(session.id);
            state.sync_running_summary();
        }
        let paired = paired.is_some();
        let created_root = created_new || first_goal.is_some();
        let result = SendPromptResult {
            turn_id: Some(turn_id),
            session_id: session.id,
            created_workspace: created_root.then(|| session.workspace_path.clone()),
            created_session_at: created_root.then_some(session.created_at),
        };
        let inner = Arc::clone(&self.inner);
        let turn_runner = Arc::clone(&runner);
        let turn_session_id = session.id;
        let turn_prompt = prompt.map(str::to_owned);
        #[cfg(test)]
        let before_prompt_write = state.before_prompt_write.take();
        let activity = self.activity.clone();
        let handle = tokio::spawn(async move {
            let work = activity.turn(&turn_runner, &turn_runtime.permission_engine);
            // The runner emits `Error`/`TurnFinished` itself on every path.
            #[cfg(test)]
            if let Some(hook) = before_prompt_write {
                hook();
            }
            let result = if let Some(approved) = &approved_goal {
                turn_runner.run_goal_turn(approved.as_ref()).await
            } else {
                match (turn_prompt, reviewed) {
                    (Some(prompt), Some((permit, recorded))) => {
                        turn_runner
                            .as_ref()
                            .clone()
                            .run_reviewed_submission(
                                &prompt,
                                attachments,
                                fast.is_some(),
                                |_| {},
                                &|message| {
                                    permit.commit(
                                        &turn_runtime,
                                        &session,
                                        message,
                                        &prompt,
                                        &turn_runner,
                                    )?;
                                    display_runtime.snapshot_history.invalidate_redo(
                                        &display_runtime.snapshot_manager,
                                        session.id,
                                    );
                                    if paired {
                                        announce_external_prompt(
                                            &turn_runtime,
                                            &session,
                                            message.id,
                                            &prompt,
                                        );
                                    }
                                    if let Some(sender) =
                                        recorded.lock().ok().and_then(|mut slot| slot.take())
                                    {
                                        let _ = sender.send(());
                                    }
                                    Ok(())
                                },
                            )
                            .await
                    }
                    (None, None) => turn_runner.run_background_resume_turn().await,
                    _ => Err(opencode_core::agent::AgentError::Storage(
                        DISPLAY_CHANGED.into(),
                    )),
                }
            };
            let completed = result.as_ref().is_ok_and(|outcome| {
                outcome.reason == TurnStopReason::Completed && outcome.session_id == turn_session_id
            });
            if let Err(error) = result {
                if approved_goal.is_some() {
                    tracing::warn!("desktop goal turn did not complete");
                } else {
                    tracing::warn!(%error, "desktop agent turn failed");
                }
            }
            drop(work);
            finish_running_turn(&inner, turn_session_id, &turn_runner, completed).await;
            drop(finish);
        });
        state.turn_tasks.insert(turn_session_id, handle);
        drop(state);
        if let Some(rx) = acknowledgement {
            let committed = rx.await;
            if let Some(first) = first_goal {
                let mut state = self.inner.lock().await;
                state.pending_new_session = false;
                state.pending_new_goal = None;
                if committed.is_ok() {
                    first.commit(self, &mut state);
                }
                state.sync_running_summary();
            }
            committed.map_err(|_| match (ordinary, paired) {
                (true, true) => PAIRED_PROMPT_CHANGED.to_owned(),
                (true, false) => DISPLAY_CHANGED.to_owned(),
                _ => session_control::CHANGED.to_owned(),
            })?;
        }
        Ok(result)
    }

    /// T55/T70: steer the running turn of the **displayed** session.
    ///
    /// The prompt is injected at the next step boundary and persisted as a
    /// normal user message. Only the displayed session's own running turn is
    /// steerable: with another session displayed (even while several turns are
    /// running) this is refused cleanly with
    /// `No turn is running in this session.` so an optimistic Steered card can
    /// never land in the wrong thread. When no turn is running anywhere the
    /// historical `No turn is running.` message is kept for callers/tests that
    /// distinguish the idle runtime.
    pub async fn steer_prompt(&self, prompt: &str) -> Result<SteerPromptResult, String> {
        let state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        if state.transitioning {
            return Err("the workspace is being updated; try again in a moment".to_owned());
        }
        require_primary(state.session.as_ref())?;
        let displayed = state.session.as_ref().map(|session| session.id);
        let turn = displayed.and_then(|id| state.running.get(&id));
        let Some(turn) = turn else {
            return Err(
                if state.running.is_empty() && state.pending_turns.is_empty() {
                    "No turn is running.".to_owned()
                } else {
                    "No turn is running in this session.".to_owned()
                },
            );
        };
        turn.steer_user(prompt)
    }

    /// Request cancellation of the **displayed** session's running turn.
    ///
    /// Returns `true` when that session's turn was signalled, `false` when the
    /// displayed session is idle (idempotent) — even if other sessions have
    /// turns running, which are left untouched. Stop clears only this turn's
    /// pending steers and pending questions (including its subagent children);
    /// other sessions' prompts/questions stay pending.
    ///
    /// T78: [`Self::cancel_session_turn`] is the explicit-session variant used
    /// by background Stop controls; this displayed-session command is unchanged
    /// for the composer Stop button, Esc and Ctrl+G.
    pub async fn cancel_turn(&self) -> Result<bool, String> {
        self.cancel_displayed_turn(None).await
    }

    pub(crate) async fn cancel_displayed_turn(
        &self,
        expected: Option<&PairedAction>,
    ) -> Result<bool, String> {
        let state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        if let Some(expected) = expected {
            if expected.turn.is_none()
                || !state
                    .runtime
                    .as_ref()
                    .is_some_and(|runtime| expected.matches(&state, runtime))
            {
                return Err(PAIRED_ACTION_CHANGED.into());
            }
        }
        if state.transitioning {
            return Ok(false);
        }
        let displayed = state.session.as_ref().map(|session| session.id);
        let Some(turn) = displayed.and_then(|id| state.running.get(&id)) else {
            return Ok(false);
        };
        turn.runner.cancel();
        let subtree = subtree_session_ids(&state, turn);
        // Keep paired cleanup bound to this turn until its questions and
        // secret requests are gone. Preserve native Stop's lock lifetime.
        if expected.is_none() {
            drop(state);
        }
        self.questions.cancel_for_sessions(&subtree);
        self.secrets.cancel_for_sessions(&subtree);
        Ok(true)
    }

    /// T78: request cancellation of the running turn owned by `session_id`.
    ///
    /// Targets the turn registry directly, so a background turn (hidden,
    /// displayed on another session, or running in another workspace/model)
    /// can be stopped without switching the display. Other sessions' turns,
    /// steers and questions are never touched. Idle and unknown sessions are
    /// the clean `No turn is running in this session.` error (a Stop racing a
    /// finish); the malformed id error is the shared `invalid session id …`.
    /// This is safe while a display transition is in progress: it only touches
    /// the target turn's own runner/bridge/runtime.
    pub async fn cancel_session_turn(&self, session_id: &str) -> Result<bool, String> {
        self.cancel_registered_turn(session_id, None).await
    }

    /// A Stop made before the send receipt arrived may outlive its run, or
    /// even the project that was displayed. Match and signal under one lock.
    pub(crate) async fn cancel_registered_turn(
        &self,
        session_id: &str,
        expected_turn: Option<Uuid>,
    ) -> Result<bool, String> {
        let id = parse_session_id(session_id)?;
        let state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        let Some(turn) = state.running.get(&id) else {
            return if expected_turn.is_some() {
                Ok(false)
            } else {
                Err("No turn is running in this session.".to_owned())
            };
        };
        if expected_turn.is_some_and(|expected| turn.id != expected) {
            return Ok(false);
        }
        turn.runner.cancel();
        let subtree = subtree_session_ids(&state, turn);
        // A later run cannot reserve this session during receipt-bound cleanup.
        if expected_turn.is_none() {
            drop(state);
        }
        // T43/T70/T78: clear only the target turn's waiting questions (its
        // subagent subtree); pending questions of other concurrent turns stay.
        self.questions.cancel_for_sessions(&subtree);
        // T111: same for a waiting `request_secret` prompt of THIS turn.
        self.secrets.cancel_for_sessions(&subtree);
        Ok(true)
    }

    /// Transfer an existing shell from the displayed parent turn to its
    /// workspace registry. A stale request can never start a new process.
    pub async fn background_session_shells(
        &self,
        session_id: &str,
        workspace: &str,
        message_id: Uuid,
        call_ids: &[String],
    ) -> Result<usize, String> {
        let id = parse_session_id(session_id)?;
        if call_ids.is_empty()
            || call_ids.len() > 256
            || call_ids
                .iter()
                .any(|call| call.is_empty() || call.len() > 1024)
        {
            return Err("Choose a running shell first.".to_owned());
        }
        let foreground = {
            let state = self.inner.lock().await;
            if state.retired || state.transitioning || state.display_switching {
                return Err("The workspace is unavailable.".to_owned());
            }
            require_primary(state.session.as_ref())?;
            if !state
                .session
                .as_ref()
                .is_some_and(|session| session.id == id && session.workspace_path == workspace)
            {
                return Err("The active chat changed. Try again.".to_owned());
            }
            // Each running session has a dedicated runtime, which can outlive
            // the display runtime while the user switches projects or chats.
            let Some(turn) = state.running.get(&id) else {
                return Ok(0);
            };
            if turn.command_parent.is_some()
                || turn.session_id != id
                || turn.runner.config().session_id != id
                || turn.runtime.workspace_key != workspace
                || turn.runner.is_cancelled()
            {
                return Ok(0);
            }
            turn.runtime.foreground_shells.clone()
        };
        Ok(foreground.handoff(id, message_id, call_ids).await)
    }

    /// T78: steer the running turn owned by `session_id` (background or
    /// displayed) without changing the displayed session.
    ///
    /// Reuses the T55 runner queue: the same text validation, 50k-char cap,
    /// 5-pending cap, step-budget refusal and next-step-boundary injection.
    /// The prompt is persisted into the target session's transcript as a
    /// normal user message and announced with `SteerInjected`. Idle/unknown
    /// sessions are the clean `No turn is running in this session.` refusal;
    /// malformed ids and shutdown/transition errors are shared with the
    /// displayed-session command. UI only uses the API (no background Steer
    /// control).
    pub async fn steer_session_prompt(
        &self,
        session_id: &str,
        prompt: &str,
    ) -> Result<SteerPromptResult, String> {
        let id = parse_session_id(session_id)?;
        let state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        if state.transitioning {
            return Err("the workspace is being updated; try again in a moment".to_owned());
        }
        let Some(turn) = state.running.get(&id) else {
            return Err("No turn is running in this session.".to_owned());
        };
        turn.steer_user(prompt)
    }

    /// Try to acquire the one-at-a-time update installation lock.
    ///
    /// Returns `None` while another install (check, download, verify, bundle
    /// swap, relaunch) holds the lock. The guard releases it on drop, so error
    /// returns never leave a stuck lock behind.
    pub fn try_lock_update(&self) -> Option<UpdateLockGuard> {
        UpdateLockGuard::try_acquire(&self.update_in_progress)
    }

    pub(crate) async fn quit_work(&self) -> crate::quit::Work {
        let mut work = self.inner.lock().await.quit_work();
        if self.update_in_progress.load(Ordering::Acquire) {
            work.insert(crate::quit::Task::Update);
        }
        work
    }

    /// Answer a pending permission prompt.
    ///
    /// `decision` uses the frozen `snake_case` values `allow`, `allow_always`
    /// and `deny`. Returns whether the decision was delivered to the waiting
    /// request (`false` for unknown, already resolved or queued requests).
    pub async fn reply_permission(
        &self,
        request_id: &str,
        decision: PermissionDecision,
    ) -> Result<bool, String> {
        self.reply_checked_permission(request_id, decision, false)
            .await
    }

    /// Quiet UI replies skip goal engines, even while the webview is
    /// reloading, a goal is hidden or an ordinary turn runs alongside it.
    /// A false delivery leaves the request pending for manual review.
    pub(crate) async fn reply_checked_permission(
        &self,
        request_id: &str,
        decision: PermissionDecision,
        automatic: bool,
    ) -> Result<bool, String> {
        if automatic && decision != PermissionDecision::Allow {
            return Ok(false);
        }
        let id = Uuid::parse_str(request_id.trim())
            .map_err(|error| format!("invalid permission request id `{request_id}`: {error}"))?;
        // T70: every running turn has its own runtime/permission engine, so a
        // prompt may come from any concurrent session (displayed or hidden,
        // any workspace/model). Try every running turn's engine first, then the
        // displayed runtime (idle prompts / remote callers).
        let (running, displayed, unavailable, local_shell, local_owner) = {
            let state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            (
                state
                    .running
                    .values()
                    .filter(|turn| !automatic || turn.goal.is_none())
                    .map(|turn| (Arc::clone(&turn.runtime), turn.owner.clone()))
                    .collect::<Vec<_>>(),
                state.runtime.clone(),
                state.unavailable_error(),
                state.user_shell.as_ref().map(|(shell, _)| shell.clone()),
                state
                    .session
                    .as_ref()
                    .filter(|_| state.transitioning)
                    .map(SessionOwner::capture),
            )
        };
        for (runtime, owner) in running {
            // Do not release a stale running tool, even as a side effect of
            // answering an unrelated turn. Stop remains separately available.
            if decision != PermissionDecision::Deny && owner.read(&runtime).is_err() {
                continue;
            }
            if runtime
                .permission_engine
                .respond_checked(id, decision, automatic)
                .await
            {
                return Ok(true);
            }
        }
        let runtime = match displayed {
            Some(runtime) => runtime,
            None => return Err(unavailable),
        };
        // Local commands never create a durable permission containing the
        // command text. Concurrent model turns above use their own engines.
        let command = matches!(local_shell, Some(LocalShell::Command { .. }));
        if command && automatic {
            return Ok(false);
        }
        if command && decision == PermissionDecision::AllowAlways {
            return Err("Local shell commands require a one-time decision.".to_owned());
        }
        if decision != PermissionDecision::Deny
            && (local_owner.is_some_and(|owner| owner.read(&runtime).is_err())
                || local_shell.is_some_and(|access| {
                    self.agents_dirty.load(Ordering::Acquire) || !access.current()
                }))
        {
            if runtime
                .permission_engine
                .respond(id, PermissionDecision::Deny)
                .await
            {
                return Err(DISPLAY_CHANGED.into());
            }
            return Ok(false);
        }
        Ok(runtime
            .permission_engine
            .respond_checked(id, decision, automatic)
            .await)
    }

    /// Switch the live agent mode (UI exposes `build` and `plan`).
    ///
    /// With an active runner this calls [`AgentRunner::set_mode`], which
    /// persists the mode through the SQLite message store and applies to the
    /// next step. Without a runner/session the effective mode is stored and
    /// used by the next created session.
    pub async fn switch_mode(&self, mode: AgentMode) -> Result<AgentMode, String> {
        self.switch_mode_for_session(mode, None, None).await
    }

    /// The desktop Enable editing action is bound to the chat shown when it was clicked.
    /// Validate it under the same lock as the switch, including pending turns.
    pub(crate) async fn switch_mode_for_session(
        &self,
        mode: AgentMode,
        expected_session_id: Option<Uuid>,
        expected_draft_workspace: Option<&str>,
    ) -> Result<AgentMode, String> {
        self.switch_guarded_mode(mode, expected_session_id, expected_draft_workspace, None)
            .await
    }

    pub(crate) async fn switch_paired_mode(
        &self,
        mode: AgentMode,
        action: &PairedAction,
    ) -> Result<AgentMode, String> {
        self.switch_guarded_mode(mode, None, None, Some(action))
            .await
    }

    async fn switch_guarded_mode(
        &self,
        mode: AgentMode,
        expected_session_id: Option<Uuid>,
        expected_draft_workspace: Option<&str>,
        paired: Option<&PairedAction>,
    ) -> Result<AgentMode, String> {
        let mut state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        if state.transitioning {
            return Err("the workspace is being updated; try again in a moment".to_owned());
        }
        if state.display_switching {
            return Err("the workspace is being updated; try again in a moment".to_owned());
        }
        let runtime = match &state.runtime {
            Some(runtime) => Arc::clone(runtime),
            None => return Err(state.unavailable_error()),
        };
        if let Some(action) = paired {
            if !action.matches(&state, &runtime) {
                return Err(PAIRED_ACTION_CHANGED.into());
            }
            // A downgrade can reach only the reviewed running primary.
            // Never enable editing during a turn or stop a hidden command.
            if mode == AgentMode::Build && state.busy {
                return Err("Finish the running turn before enabling editing.".into());
            }
        }
        require_primary(state.session.as_ref())?;
        state.check_display_owner(&runtime)?;
        if let Some(workspace) = expected_draft_workspace {
            if mode != AgentMode::Build
                || !state.mode.is_read_only()
                || state.session.is_some()
                || expected_session_id.is_some()
                || runtime.workspace_key != workspace
                || state.pending_new_session
            {
                return Err("Return to the idle draft before enabling editing.".to_owned());
            }
        }
        if let Some(id) = expected_session_id {
            if mode != AgentMode::Build
                || state.mode != AgentMode::Plan
                || !state
                    .session
                    .as_ref()
                    .is_some_and(|s| s.id == id && s.mode == AgentMode::Plan)
            {
                return Err("Reopen the Plan session before enabling editing.".to_owned());
            }
            if state.session_turn_busy(id)
                || state
                    .running
                    .values()
                    .any(|turn| turn.command_parent == Some(id))
            {
                return Err("Finish the running turn before enabling editing.".to_owned());
            }
        }
        if mode != state.mode {
            state.queued_files = None;
            state.goal_review = None;
            state.fork_review = None;
        }
        state.mode = mode;
        if let Some(session) = state.session.as_mut() {
            session.mode = mode;
        }
        if mode.is_read_only() {
            if let Some(parent) = state.session.as_ref() {
                for turn in state.running.values() {
                    if turn.command_parent == Some(parent.id) && !turn.runner.mode().is_read_only()
                    {
                        turn.runner.cancel();
                    }
                }
            }
        }
        // T70: when the displayed session owns a concurrent turn, the mode
        // change must reach that turn's runner too (its own runtime has its
        // own runner). Other sessions' runners are untouched.
        if let Some(turn) = state
            .session
            .as_ref()
            .and_then(|session| state.running.get(&session.id))
        {
            turn.runner.set_mode(mode);
        }
        match state.runner.clone() {
            Some(runner) if !runner.is_cancelled() => runner.set_mode(mode),
            _ => {
                if let Some(session) = state.session.clone() {
                    let fresh = runtime.runner_for_agent(&session, Some(&state.agent));
                    fresh.set_mode(mode);
                    state.runner = Some(Arc::new(fresh));
                }
            }
        }
        Ok(mode)
    }

    /// Sessions belonging to the active workspace, newest first.
    pub async fn list_sessions(&self) -> Result<Vec<SessionDto>, String> {
        let runtime = self.require_runtime().await?;
        let state = self.inner.lock().await;
        workspace_sessions(&runtime, state.goal_reservation())
    }

    /// Explicit archive choices shared with other local clients. Home and
    /// Search span workspaces, so this returns overrides for all parent chats.
    pub async fn get_session_archives(&self) -> Result<BTreeMap<Uuid, bool>, String> {
        self.require_runtime()
            .await?
            .repository
            .session_archives()
            .map_err(|error| format!("failed to read session archive choices: {error}"))
    }

    /// Persist a decision without switching projects or interrupting a turn.
    pub async fn set_session_archived(
        &self,
        session_id: &str,
        archived: bool,
    ) -> Result<(), String> {
        let id = parse_session_id(session_id)?;
        {
            let state = self.inner.lock().await;
            let runtime = state
                .runtime
                .as_deref()
                .filter(|_| !state.retired)
                .ok_or_else(|| state.unavailable_error())?;
            let target = state.selected_target(runtime, id)?;
            if !runtime
                .repository
                .set_workspace_session_archived(id, &target.workspace_path, archived)
                .map_err(|error| format!("failed to save session archive choice: {error}"))?
            {
                return Err(DISPLAY_CHANGED.into());
            }
        }
        self.sink.refresh_session(id);
        Ok(())
    }

    /// Replay a single Home or Search archive batch without adopting a
    /// different project. The window must still own the initiating workspace.
    pub async fn replay_session_archives(
        &self,
        expected_workspace: &str,
        owners: &[(Uuid, String, i64)],
        archived: bool,
        legacy: bool,
    ) -> Result<bool, String> {
        {
            let state = self.inner.lock().await;
            let Some(runtime) = state.runtime.as_ref().filter(|runtime| {
                !state.retired
                    && !state.transitioning
                    && !state.display_switching
                    && !expected_workspace.is_empty()
                    && runtime.workspace_key == expected_workspace
            }) else {
                return Ok(false);
            };
            let saved = if legacy {
                let [(id, workspace, created_at)] = owners else {
                    return Ok(false);
                };
                if archived {
                    return Ok(false);
                }
                runtime
                    .repository
                    .restore_legacy_archive(*id, workspace, *created_at)
            } else {
                runtime.repository.replay_session_archives(owners, archived)
            };
            if !saved.map_err(|_| "Cannot save archive changes.")? {
                return Ok(false);
            }
        }
        for (id, _, _) in owners {
            self.sink.refresh_session(*id);
        }
        Ok(true)
    }

    /// Recent projects for the project switcher.
    ///
    /// Derived from every session in the database grouped by `workspace_path`:
    /// * `session_count` counts top-level sessions (subagent children excluded);
    /// * `updated_at` is the newest session update in the workspace;
    /// * non-current workspaces whose directory no longer exists are omitted;
    /// * the active workspace is always included (even with zero sessions and
    ///   even if its directory has since disappeared) and pinned first; the
    ///   remaining projects sort by `updated_at` descending, then path.
    pub async fn list_projects(&self) -> Result<Vec<ProjectDto>, String> {
        let runtime = self.require_runtime().await?;
        let sessions = self.history_rows(&runtime).await?;
        Ok(projects_from_sessions(&sessions, &runtime.workspace_key))
    }

    /// Home overview: the used-project list plus recent top-level sessions
    /// across every listed project, newest first (capped at
    /// [`HOME_SESSION_LIMIT`]).
    ///
    /// `projects` reuses the exact `list_projects` grouping/order (current
    /// pinned first, stale directories excluded, top-level session counts).
    /// `sessions` only includes sessions that belong to a listed project, so
    /// every row can actually be opened from Home / Search.
    pub async fn home_overview(&self) -> Result<HomeOverview, String> {
        self.home_overview_scoped(None).await
    }

    /// The optional project is a history filter, never a display change.
    /// Preserve the active workspace identity even for a foreign project.
    pub(crate) async fn home_overview_scoped(
        &self,
        workspace: Option<&str>,
    ) -> Result<HomeOverview, String> {
        self.home_overview_page(workspace, None).await
    }

    pub(crate) async fn home_overview_page(
        &self,
        workspace: Option<&str>,
        anchor: Option<&HomePageAnchor>,
    ) -> Result<HomeOverview, String> {
        if anchor
            .is_some_and(|a| !a.offset.is_multiple_of(HOME_SESSION_LIMIT) || a.stamp.len() != 16)
        {
            return Err(HOME_PAGE_CHANGED.into());
        }
        let runtime = self.require_runtime().await?;
        let rows = self.history_rows(&runtime).await?;
        let mut overview = home_overview_for(&runtime, workspace, rows, anchor)?;
        let state = self.inner.lock().await;
        if anchor.is_some()
            && (state.retired
                || state.transitioning
                || state.display_switching
                || state
                    .runtime
                    .as_ref()
                    .is_none_or(|owner| !Arc::ptr_eq(owner, &runtime)))
        {
            return Err(HOME_PAGE_CHANGED.into());
        }
        overview.running_session_ids = state.running_session_ids();
        drop(state);
        if (workspace.is_some() || anchor.is_some()) && !overview.running_session_ids.is_empty() {
            let listed: BTreeSet<String> = overview
                .sessions
                .iter()
                .map(|row| row.id.to_string())
                .collect();
            overview
                .running_session_ids
                .retain(|id| listed.contains(id));
        }
        Ok(overview)
    }

    /// Only callers restoring saved tabs need to look beyond Home. Bound
    /// reads to specific IDs and apply Home's existing-project policy.
    pub(crate) async fn closed_chat_owners(
        &self,
        session_ids: Vec<String>,
    ) -> Result<Vec<crate::dto::ClosedChatOwner>, String> {
        const INVALID: &str = "Invalid closed tab list.";
        if !(1..=10).contains(&session_ids.len()) {
            return Err(INVALID.to_owned());
        }
        let mut ids = Vec::with_capacity(session_ids.len());
        for raw in session_ids {
            let id = Uuid::parse_str(&raw).map_err(|_| INVALID.to_owned())?;
            if id.is_nil() || id.to_string() != raw || ids.contains(&id) {
                return Err(INVALID.to_owned());
            }
            ids.push(id);
        }
        let runtime = self.require_runtime().await?;
        let state = self.inner.lock().await;
        if let Some(reserved) = state.goal_reservation() {
            ids.retain(|id| *id != reserved);
            if ids.is_empty() {
                return Ok(Vec::new());
            }
        }
        let records = runtime
            .repository
            .unarchived_session_owners(&ids, true)
            .map_err(|_| "Cannot verify closed chats.".to_owned())?;
        drop(state);
        Ok(records
            .into_iter()
            .filter(|(_, path, _)| {
                path == &runtime.workspace_key
                    || (Path::new(path).is_absolute() && Path::new(path).is_dir())
            })
            .map(
                |(id, workspace_path, created_at)| crate::dto::ClosedChatOwner {
                    id,
                    workspace_path,
                    created_at,
                },
            )
            .collect())
    }

    /// T24: full-text search across top-level session titles and stored
    /// transcripts in every visible project.
    ///
    /// Candidates use the same project set as `home_overview` (active
    /// workspace plus existing workspace directories from session history), so
    /// every row returned can be opened with `open_session_anywhere`. Subagent
    /// child sessions are excluded. The frontend filters archive overrides
    /// from these results. Ranking, matching, snippets and the scan
    /// budgets live in [`crate::session_search`]. Queries shorter than two
    /// characters return no hits; `limit` defaults to 50 and clamps to 100.
    pub async fn search_sessions(
        &self,
        query: &str,
        limit: Option<u32>,
    ) -> Result<Vec<crate::session_search::SessionSearchHit>, String> {
        self.search_sessions_scoped(query, limit, None).await
    }

    /// Project filters are exact registered keys. Apply the filter before
    /// transcript scans, ranking and limits. Only stored paths ever reach
    /// Home's visibility check, never the caller's path as a file argument.
    pub(crate) async fn search_sessions_scoped(
        &self,
        query: &str,
        limit: Option<u32>,
        workspace: Option<&str>,
    ) -> Result<Vec<crate::session_search::SessionSearchHit>, String> {
        self.search_sessions_for(query, limit, workspace, None)
            .await
    }

    pub(crate) async fn search_sessions_for(
        &self,
        query: &str,
        limit: Option<u32>,
        workspace: Option<&str>,
        request: Option<(&str, crate::session_search::SearchRequest)>,
    ) -> Result<Vec<crate::session_search::SessionSearchHit>, String> {
        match self
            .search_sessions_reply(query, limit, workspace, request, None)
            .await?
        {
            crate::session_search::SearchReply::Legacy(hits) => Ok(hits),
            _ => Err("Unexpected search result.".into()),
        }
    }

    pub(crate) async fn search_sessions_reply(
        &self,
        query: &str,
        limit: Option<u32>,
        workspace: Option<&str>,
        request: Option<(&str, crate::session_search::SearchRequest)>,
        visibility: Option<crate::session_search::SearchVisibility>,
    ) -> Result<crate::session_search::SearchReply, String> {
        const CHANGED: &str = "The project changed. Search again.";
        let task = self.searches.start(request)?;
        let (runtime, reserved) = {
            let state = self.inner.lock().await;
            if state.transitioning || state.display_switching {
                return Err(CHANGED.into());
            }
            match &state.runtime {
                Some(runtime) if !state.retired => (Arc::clone(runtime), state.goal_reservation()),
                _ => return Err(state.unavailable_error()),
            }
        };
        let scan = crate::session_search::SearchScan {
            visibility,
            query: crate::session_search::normalize_query(query),
            workspace: workspace.map(str::to_owned),
            limit,
            reserved,
            #[cfg(test)]
            before_delivery: self
                .searches
                .before_delivery
                .lock()
                .map_err(|_| CHANGED)?
                .take(),
        };
        let owner = Arc::clone(&runtime);
        let result = task.run(move |cancelled| scan.run(&owner, cancelled)).await;
        let state = self.inner.lock().await;
        task.check()?;
        if state.retired
            || state.transitioning
            || state.display_switching
            || state.goal_reservation() != reserved
            || !state
                .runtime
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &runtime))
        {
            return Err(CHANGED.into());
        }
        result
    }

    /// Open a session from any workspace and make it active (T70).
    ///
    /// Never cancels a running turn — displayed or background: switching the
    /// display is a pure display-runtime operation. Cross-workspace and
    /// cross-model targets always work; a target with a running turn reports
    /// `busy: true` for the displayed session and the full `running_session_ids`
    /// list. If the target needs another runtime model/workspace, a display
    /// runtime is built (outside the state lock) while every turn keeps running
    /// on its own runtime.
    pub async fn open_session_anywhere(
        &self,
        session_id: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        let id = parse_session_id(session_id)?;
        self.switch_display(id, DisplayTarget::Any).await?;
        self.snapshot().await
    }

    /// Select only the reviewed archive. Restoring remains a separate
    /// conditional write after the client has accepted the new display.
    pub(crate) async fn open_archived_session(
        &self,
        session_id: &str,
        workspace: &str,
        created_at: i64,
        legacy: bool,
    ) -> Result<WorkspaceSnapshot, String> {
        let id = parse_session_id(session_id)?;
        self.switch_display(
            id,
            DisplayTarget::Archived {
                workspace,
                created_at,
                legacy,
            },
        )
        .await?;
        self.snapshot().await
    }

    /// A persisted closed tab can only reopen the exact primary session it
    /// recorded. Check before building a runtime for a different workspace.
    pub(crate) async fn reopen_closed_session(
        &self,
        session_id: &str,
        workspace: &str,
        created_at: i64,
    ) -> Result<WorkspaceSnapshot, String> {
        let id = parse_session_id(session_id)?;
        self.switch_display(
            id,
            DisplayTarget::Closed {
                workspace,
                created_at,
            },
        )
        .await?;
        self.snapshot().await
    }

    /// Models in the loaded catalog.
    pub async fn list_models(&self) -> Result<Vec<ModelDto>, String> {
        let runtime = self.require_runtime().await?;
        Ok(models(&runtime))
    }

    /// T70: create and display a new empty session in the displayed workspace,
    /// without cancelling any running turn (including a turn running in the
    /// previously displayed session). New chats default to the Build agent.
    pub async fn new_session(&self) -> Result<SessionDetail, String> {
        self.new_session_checked(None).await
    }

    pub(crate) async fn new_session_checked(
        &self,
        expected: Option<&PairedAction>,
    ) -> Result<SessionDetail, String> {
        let mut state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        if state.transitioning || state.display_switching {
            return Err(
                "another workspace operation is in progress; try again in a moment".to_owned(),
            );
        }
        let runtime = match &state.runtime {
            Some(runtime) => Arc::clone(runtime),
            None => return Err(state.unavailable_error()),
        };
        // An explicit paired New may leave the displayed turn running,
        // but it cannot apply to another project, worker, or replacement turn.
        if expected.is_some_and(|owner| !owner.matches(&state, &runtime)) {
            return Err(PAIRED_ACTION_CHANGED.into());
        }
        let (mode, agent) = new_chat_profile(&runtime, state.mode)?;
        let new_session = NewSession::new(runtime.workspace_key.clone(), runtime.model.id.clone())
            .with_mode(mode);
        let session = create_primary_chat(&runtime, &new_session, &agent, None, false)?;
        let prepared = prepare_display(&runtime, &session)?;
        let detail = apply_display(&mut state, &runtime, prepared, &agent);
        runtime.announce_session(&session);
        Ok(detail)
    }

    /// T71: enter the ephemeral new-thread state **without** creating a
    /// session row.
    ///
    /// The UI's lazy New session no longer calls `new_session` (which remains
    /// for API/test compatibility and the T64 concurrent path). Instead it
    /// clears the displayed session here: `state.session` becomes `None`, the
    /// idle runner is dropped and the pending agent returns to the trusted
    /// new-chat default. The next `send_prompt` then creates the session on
    /// demand exactly like the existing T65/T23/T60 first-send path (pending
    /// agent is persisted, access mode/draft/queue migrate in the WebView).
    ///
    /// A running turn is deliberately left untouched (T64): the displayed
    /// session is cleared while `running_session_id`, the running runner/task
    /// and their runtime keep going in the background; the returned snapshot
    /// reports `session: null`, `busy: true` and `running_session_id`. The
    /// browser's "Go to running session" opens it as usual, and once the turn
    /// finishes the ephemeral thread is ready to send (creating its session on
    /// demand).
    ///
    /// Idle-only in the sense that it never cancels or joins a turn; concurrent
    /// lifecycle/display transitions are refused with the same clean message
    /// as every other lifecycle command.
    pub async fn begin_new_thread(&self) -> Result<WorkspaceSnapshot, String> {
        {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
            let runtime = state
                .runtime
                .as_ref()
                .ok_or_else(|| state.unavailable_error())?;
            if state.pending_new_goal.is_some() {
                return Err(goal::BUSY.into());
            }
            let (mode, agent) = new_chat_profile(runtime, state.mode)?;
            // A new empty thread has a different owner even when all of its
            // settings match. Drop any outstanding picker and goal review.
            state.worktree_review = None;
            state.worktree_creation = None;
            state.tree_inventory_request = Uuid::nil();
            if let Some(owner) = state.context_picker.upgrade() {
                owner.invalidate();
            }
            state.mention_context = None;
            state.reference_management = None;
            state.pending_import = None;
            state.goal_review = None;
            state.review_export = Default::default();
            // Keep the base model and the running chat's original identity.
            state.draft_effort = None;
            state.session = None;
            // An empty draft has no session row. Revoke this preview now,
            // without losing the running summary of the previous chat.
            state.mcp_preview = None;
            state.runner = None;
            state.agent = agent;
            state.mode = mode;
        }
        self.snapshot().await
    }

    /// T71: ids of abandoned empty sessions that are safe to hide/prune.
    ///
    /// Candidates are unarchived top-level sessions with no children, a default
    /// title (empty host title or the literal `Untitled`) and **zero persisted
    /// messages**. Anything with content, a rename, a child, or a non-default
    /// title is never reported. The WebView additionally exempts the active,
    /// running, pinned, drafted and overlay-held sessions when hiding/pruning.
    pub async fn list_empty_sessions(&self) -> Result<Vec<String>, String> {
        let runtime = self.require_runtime().await?;
        let state = self.inner.lock().await;
        let reservation = state.goal_reservation();
        Ok(empty_session_candidates(&runtime)?
            .into_iter()
            .filter(|(id, _)| Some(*id) != reservation)
            .map(|(id, _)| id.to_string())
            .collect())
    }

    /// Delete abandoned chats only in the idle displayed project. The
    /// webview supplies its held IDs, including open tabs, drafts and queues.
    /// Native ownership and SQLite eligibility are both rechecked per row.
    pub async fn prune_empty_sessions(&self, keep_ids: &[String]) -> Result<Vec<String>, String> {
        self.prune_empty_sessions_checked(keep_ids, None).await
    }

    /// An IPC request can land after a project switch. Match its origin
    /// under the same guard used to capture the runtime for the whole pass.
    pub(crate) async fn prune_empty_sessions_checked(
        &self,
        keep_ids: &[String],
        expected_workspace: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let protected: BTreeSet<_> = keep_ids
            .iter()
            .filter_map(|raw| Uuid::parse_str(raw.trim()).ok())
            .collect();
        let (runtime, active) = {
            let state = self.inner.lock().await;
            if !state.idle_for_maintenance() {
                return Ok(Vec::new());
            }
            let Some(runtime) = state.runtime.clone() else {
                return Ok(Vec::new());
            };
            if expected_workspace.is_some_and(|key| key != runtime.workspace_key) {
                return Ok(Vec::new());
            }
            (runtime, state.session.as_ref().map(|s| s.id))
        };
        // Keep the scan and all refresh callbacks outside the state lock.
        let candidates = runtime
            .repository
            .workspace_empty_session_candidates(&runtime.workspace_key)
            .map_err(|error| format!("failed to identify empty sessions: {error}"))?;
        let mut removed = Vec::new();
        for (id, title) in candidates {
            if Some(id) == active || protected.contains(&id) {
                continue;
            }
            let deleted = {
                // Hold the guard across just one conditional write so a
                // switch or send cannot adopt its target between checks.
                let state = self.inner.lock().await;
                if !state.idle_for_maintenance()
                    || state.session.as_ref().map(|s| s.id) != active
                    || !state
                        .runtime
                        .as_ref()
                        .is_some_and(|r| Arc::ptr_eq(r, &runtime))
                {
                    break;
                }
                runtime
                    .repository
                    .prune_workspace_empty_session(&runtime.workspace_key, id, &title)
                    .map_err(|error| format!("failed to prune an empty session: {error}"))?
            };
            if deleted {
                self.sink.refresh_session(id);
                removed.push(id.to_string());
            }
        }
        Ok(removed)
    }

    /// Make an existing session active and return its transcript (T70).
    ///
    /// Switching the displayed session never cancels or joins any turn: other
    /// sessions (including the previously displayed one) keep running in the
    /// per-session registry. A target whose recorded model/workspace needs
    /// another runtime builds a fresh **display** runtime outside the state
    /// lock; turns always run on their own runtimes. Cross-workspace and
    /// cross-model targets work whether or not anything is running.
    pub async fn load_session(&self, session_id: &str) -> Result<SessionDetail, String> {
        let id = parse_session_id(session_id)?;
        self.switch_display(id, DisplayTarget::Any).await
    }

    /// Navigate only along a still-local, direct fork relationship.
    pub async fn load_fork_relative(
        &self,
        session_id: &str,
        from_session_id: &str,
        workspace: &str,
    ) -> Result<SessionDetail, String> {
        let link = ForkLink {
            from: parse_session_id(from_session_id)?,
            workspace,
        };
        self.switch_display(parse_session_id(session_id)?, DisplayTarget::Fork(link))
            .await
    }

    /// T70: display `id` on a fitting display runtime, building one if needed.
    /// Never touches `state.running` (concurrent turns are independent).
    async fn switch_display(
        &self,
        id: Uuid,
        target: DisplayTarget<'_>,
    ) -> Result<SessionDetail, String> {
        let missing = || {
            if matches!(target, DisplayTarget::Fork(_)) {
                FORK_UNAVAILABLE.to_owned()
            } else {
                format!("session `{id}` was not found")
            }
        };
        // Phase 1: if the current display runtime already fits, apply at once;
        // otherwise reserve `display_switching` and build a display runtime
        // outside the lock.
        let build = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.goal_reservation() == Some(id) {
                return Err(missing());
            }
            state.check_worktree_removal()?;
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
            let display = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            let session = display
                .repository
                .get_session(id)
                .map_err(|error| format!("failed to load session `{id}`: {error}"))?
                .ok_or_else(missing)?;
            target.check(&state, &display, &session)?;
            let agent = persisted_agent(&display, &session);
            if runtime_fits_session(&display, &session, &agent) {
                let prepared = target.prepare(&state, &display, &session)?;
                return Ok(apply_display(&mut state, &display, prepared, &agent));
            }
            if !PathBuf::from(&session.workspace_path).is_dir() {
                return Err(format!(
                    "cannot open workspace `{}`: the directory no longer exists",
                    session.workspace_path
                ));
            }
            state.queued_files = None;
            state.display_switching = true;
            self.file_search_epoch.send_replace(());
            session
        };

        // Phase 2: build the display runtime (all running turns keep streaming
        // on their own runtimes).
        let built = match self
            .build_preferred(
                Path::new(&build.workspace_path),
                Some(build.model_id.clone()),
                build.mode,
            )
            .await
        {
            Ok(runtime) => runtime,
            Err(error) => {
                self.inner.lock().await.display_switching = false;
                return Err(error);
            }
        };
        let (new_runtime, new_bridge) = self.adopt_display_runtime(built);

        // Phase 3: re-check, swap the display runtime/bridge, apply the target.
        let mut state = self.inner.lock().await;
        state.display_switching = false;
        if state.retired {
            drop(state);
            retire_runtime(Some(new_bridge), Some(new_runtime)).await;
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        if state.transitioning {
            drop(state);
            retire_runtime(Some(new_bridge), Some(new_runtime)).await;
            return Err(
                "another workspace operation is in progress; try again in a moment".to_owned(),
            );
        }
        let session = match new_runtime.repository.get_session(id) {
            Ok(Some(session)) => session,
            Ok(None) => {
                drop(state);
                retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                return Err(missing());
            }
            Err(error) => {
                drop(state);
                retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                return Err(format!("failed to load session `{id}`: {error}"));
            }
        };
        if let Err(error) = target.check(&state, &new_runtime, &session) {
            drop(state);
            retire_runtime(Some(new_bridge), Some(new_runtime)).await;
            return Err(error);
        }
        if session.workspace_path != new_runtime.workspace_key
            || !SessionOwner::capture(&build).matches(&session)
            || session.updated_at < build.updated_at
            || session.model_id != build.model_id
            || session.mode != build.mode
        {
            drop(state);
            retire_runtime(Some(new_bridge), Some(new_runtime)).await;
            return Err(if matches!(target, DisplayTarget::Fork(_)) {
                FORK_UNAVAILABLE.to_owned()
            } else {
                "The chat changed while opening it. Refresh and try again.".to_owned()
            });
        }
        let prepared = match target.prepare(&state, &new_runtime, &session) {
            Ok(prepared) => prepared,
            Err(error) => {
                drop(state);
                retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                return Err(error);
            }
        };
        let agent = persisted_agent(&new_runtime, &prepared.session);
        let old_runtime = state.replace_runtime(Arc::clone(&new_runtime));
        let old_bridge = state.bridge.replace(new_bridge);
        let detail = apply_display(&mut state, &new_runtime, prepared, &agent);
        drop(state);
        retire_runtime(old_bridge, old_runtime).await;
        Ok(detail)
    }

    /// Import-path activation: used only from `import_session_json` under its
    /// scoped transition (the displayed session is idle; turns in other
    /// sessions may keep running). Rebuilds only the display runtime for the
    /// imported session's model when needed, then displays it. Running turns
    /// own their runtimes and are never touched.
    async fn activate_session(
        &self,
        expected: &SessionRecord,
        reviewed: &Arc<Runtime>,
    ) -> Result<SessionDetail, String> {
        const CHANGED: &str =
            "The imported chat or its model changed. Reload the workspace and retry.";
        let mut state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        let display = match &state.runtime {
            Some(runtime) => Arc::clone(runtime),
            None => return Err(state.unavailable_error()),
        };
        if !Arc::ptr_eq(&display, reviewed) {
            return Err(CHANGED.to_owned());
        }
        let session = display
            .repository
            .get_session(expected.id)
            .map_err(|_| CHANGED.to_owned())?
            .filter(|row| row == expected)
            .ok_or_else(|| CHANGED.to_owned())?;
        let agent = persisted_agent(&display, &session);
        if runtime_fits_session(&display, &session, &agent) {
            let prepared = prepare_display(&display, &session)?;
            return Ok(apply_display(&mut state, &display, prepared, &agent));
        }
        drop(state);
        let workspace = PathBuf::from(&session.workspace_path);
        let runtime = build_runtime(
            &self.options,
            &workspace,
            Some(session.model_id.clone()),
            session.mode,
            self.shared_repository(),
            self.shared_snapshot_for(&workspace),
        )
        .await
        .map_err(|error| match error {
            RuntimeError::Config(_) => CHANGED.to_owned(),
            error => format!(
                "failed to switch to the session model `{}`: {error}",
                session.model_id
            ),
        })?;
        // Opening a different model rebuilds from disk. An ID can still
        // resolve successfully after its endpoint or provider has changed.
        if !reviewed
            .loaded
            .resolve_model(&session.model_id)
            .is_ok_and(|original| {
                original.model == &runtime.model
                    && runtime
                        .loaded
                        .resolve_model(&session.model_id)
                        .is_ok_and(|now| now == original)
            })
        {
            runtime.shutdown().await;
            return Err(CHANGED.to_owned());
        }
        let (new_runtime, new_bridge) = self.adopt_display_runtime(runtime);
        let mut state = self.inner.lock().await;
        if state.retired {
            drop(state);
            retire_runtime(Some(new_bridge), Some(new_runtime)).await;
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        if state
            .runtime
            .as_ref()
            .is_none_or(|active| !Arc::ptr_eq(active, reviewed))
        {
            drop(state);
            retire_runtime(Some(new_bridge), Some(new_runtime)).await;
            return Err(CHANGED.to_owned());
        }
        let prepared = match prepare_display(&new_runtime, &session) {
            Ok(prepared) => prepared,
            Err(error) => {
                drop(state);
                retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                return Err(error);
            }
        };
        let agent = persisted_agent(&new_runtime, &prepared.session);
        let old_runtime = state.replace_runtime(Arc::clone(&new_runtime));
        let old_bridge = state.bridge.replace(new_bridge);
        let detail = apply_display(&mut state, &new_runtime, prepared, &agent);
        drop(state);
        retire_runtime(old_bridge, old_runtime).await;
        Ok(detail)
    }

    /// Reserve the workspace through approval and execution. A local command
    /// may edit files, so it cannot race another turn or a snapshot restore.
    pub async fn run_session_shell(
        &self,
        session_id: &str,
        workspace: &str,
        command: String,
        request_id: Uuid,
    ) -> Result<opencode_tui::runtime::user_shell::ShellResult, String> {
        let id = parse_session_id(session_id)?;
        self.begin_workspace_idle_transition("Finish workspace turns before running a command.")
            .await?;
        let result = async {
            let execute = {
                let mut state = self.inner.lock().await;
                let runtime = state
                    .runtime
                    .as_ref()
                    .ok_or_else(|| state.unavailable_error())?;
                let session = state.session.as_ref().ok_or("Open a chat first.")?;
                if session.id != id
                    || session.workspace_path != workspace
                    || runtime.workspace_key != workspace
                {
                    return Err("The active chat changed. Try again.".to_owned());
                }
                require_primary(Some(session))?;
                SessionOwner::capture(session).read(runtime)?;
                if state.mode != AgentMode::Build || session.mode != AgentMode::Build {
                    return Err("Shell commands require Build mode.".to_owned());
                }
                if self.agents_dirty.load(Ordering::Acquire)
                    || (state.agent != DEFAULT_AGENT_ID
                        && runtime.custom_primary_agent(&state.agent).is_none())
                {
                    return Err("Reload the active agent before running a command.".to_owned());
                }
                let runner = runtime.runner_for_agent(session, Some(&state.agent));
                let agent = (state.agent != DEFAULT_AGENT_ID).then_some(state.agent.as_str());
                state.check_local_root(runtime)?;
                let prepared = runtime.prepare_user_shell(&runner, session, agent, command)?;
                state.check_local_root(runtime)?;
                state.user_shell = Some((
                    LocalShell::Command {
                        request_id,
                        access: prepared.access,
                    },
                    runner,
                ));
                prepared.execute
            };
            tokio::time::timeout(Duration::from_secs(240), execute)
                .await
                .map_err(|_| "Shell request timed out.")?
                .map_err(str::to_owned)
        }
        .await;
        let mut state = self.inner.lock().await;
        state.user_shell = None;
        state.transitioning = state.retired;
        result
    }

    /// A late Stop must never interrupt the next turn or a different command.
    pub async fn cancel_session_shell(&self, request_id: Uuid) -> bool {
        let state = self.inner.lock().await;
        if let Some((
            LocalShell::Command {
                request_id: active, ..
            },
            runner,
        )) = &state.user_shell
        {
            if *active == request_id {
                runner.cancel();
                return true;
            }
        }
        false
    }

    /// Navigate inside an existing chat. Reserve the displayed session while
    /// approvals are pending, but never hold the state lock over a prompt.
    pub async fn change_session_directory(
        &self,
        session_id: &str,
        workspace: &str,
        path: Option<String>,
    ) -> Result<String, String> {
        let id = parse_session_id(session_id)?;
        self.begin_scoped_idle_transition(&[id], "Finish the turn before changing directory.")
            .await?;
        let result = async {
            let change = {
                let mut state = self.inner.lock().await;
                let runtime = state
                    .runtime
                    .as_ref()
                    .ok_or_else(|| state.unavailable_error())?;
                let session = state.session.as_ref().ok_or("Open a chat first.")?;
                if session.id != id
                    || session.workspace_path != workspace
                    || runtime.workspace_key != workspace
                {
                    return Err("The active chat changed. Try again.".to_owned());
                }
                require_primary(Some(session))?;
                SessionOwner::capture(session).read(runtime)?;
                if state.mode != session.mode || self.agents_dirty.load(Ordering::Acquire) {
                    return Err("Reload the chat before changing directory.".to_owned());
                }
                let runner = runtime.runner_for_agent(session, Some(&state.agent));
                let agent = (state.agent != DEFAULT_AGENT_ID).then_some(state.agent.as_str());
                state.check_local_root(runtime)?;
                let pending = runtime.prepare_directory_change(&runner, session, agent, path)?;
                state.check_local_root(runtime)?;
                if let Some(access) = pending.access {
                    state.user_shell = Some((LocalShell::Directory(access), runner));
                }
                pending.execute
            };
            match tokio::time::timeout(Duration::from_secs(120), change).await {
                Ok(Ok(directory)) => Ok(directory),
                Ok(Err(opencode_core::tool::ToolError::PermissionDenied { .. })) => {
                    Err("Directory access denied.".to_owned())
                }
                Ok(Err(_)) => Err("Choose an existing directory inside this workspace.".to_owned()),
                Err(_) => Err("Directory change timed out.".to_owned()),
            }
        }
        .await;
        let mut state = self.inner.lock().await;
        state.user_shell = None;
        state.transitioning = state.retired;
        state.revoke_stale_turn_redo();
        result
    }

    /// Ask the existing title model for an editable suggestion, never a write.
    pub async fn generate_title(&self, target: TitleTarget) -> Result<String, String> {
        let changed = || "The chat changed. Request a new title suggestion.".to_owned();
        let window = self.review_window.load(Ordering::Acquire);
        let (runner, runtime, before, revision) = {
            let state = self.inner.lock().await;
            let runtime = state.runtime.clone().ok_or_else(changed)?;
            let session = state.session.as_ref().ok_or_else(changed)?;
            let revision = runtime
                .repository
                .review_chat_revision(session.id, &runtime.workspace_key, session.created_at)
                .map_err(|_| changed())?
                .ok_or_else(changed)?;
            let before = target.check(&state)?;
            check_saved_provider(&runtime, &before)?;
            let runner = state.runner.clone().ok_or("No active chat.")?;
            (runner, runtime, before, revision)
        };
        let current = || {
            self.review_window.load(Ordering::Acquire) == window
                && runtime
                    .repository
                    .chat_window_review_matches(before.id, revision)
                    .unwrap_or(false)
        };
        let suggestion = runner
            .suggest_title_if_current(|source| {
                current() && target.permits_source(&runtime, &before, source) && current()
            })
            .await
            .map_err(|_| "Could not load the conversation.")?;
        let state = self.inner.lock().await;
        if target.check(&state)? != before
            || !state
                .runner
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &runner))
            || !current()
        {
            return Err(changed());
        }
        suggestion.ok_or_else(|| {
            "Could not generate a title. Try again or enter a title manually.".to_owned()
        })
    }

    /// Rename the active session.
    ///
    /// The title is trimmed; it must be non-empty and at most
    /// [`SESSION_TITLE_MAX_CHARS`] characters. The update goes through the same
    /// repository title machinery the UI already uses (bumping `updated_at`),
    /// then returns a refreshed [`WorkspaceSnapshot`] so the sidebar, top-bar
    /// breadcrumb and Home overview can all update from one payload. Model,
    /// mode, messages and the running turn are untouched.
    pub async fn rename_session(&self, title: &str) -> Result<WorkspaceSnapshot, String> {
        self.rename_checked(title, None).await
    }

    pub(crate) async fn rename_checked(
        &self,
        title: &str,
        expected: Option<TitleTarget>,
    ) -> Result<WorkspaceSnapshot, String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("Session title cannot be empty.".to_owned());
        }
        if title.chars().count() > SESSION_TITLE_MAX_CHARS {
            return Err(format!(
                "Session title must be {SESSION_TITLE_MAX_CHARS} characters or fewer."
            ));
        }
        {
            let mut state = self.inner.lock().await;
            let reviewed = expected.map(|target| target.check(&state)).transpose()?;
            let session = state
                .session
                .as_ref()
                .ok_or("Start a conversation before renaming.")?;
            require_primary(Some(session))?;
            let runtime = state
                .runtime
                .as_ref()
                .ok_or_else(|| state.unavailable_error())?;
            state.check_display_owner(runtime)?;
            let updated = if let Some(reviewed) = reviewed {
                if reviewed.title == title {
                    reviewed
                } else {
                    runtime
                        .repository
                        .rename_reviewed_session(&reviewed, title)
                        .map_err(|error| format!("Could not rename the chat: {error}"))?
                        .ok_or("The chat changed. Request a new title suggestion.")?
                }
            } else {
                runtime
                    .repository
                    .update_session_title(session.id, title)
                    .map_err(|error| format!("failed to rename session {}: {error}", session.id))?
            };
            self.sink.refresh_session(updated.id);
            state.session = Some(updated);
        }
        self.snapshot().await
    }

    /// T89: valid move targets for `session_id` — every known project root and
    /// Git worktree, grouped by project.
    ///
    /// Known projects use the exact `list_projects` grouping (existing
    /// workspace directories from session history plus the active workspace);
    /// the active workspace is always represented while its directory exists.
    /// For Git projects the repository's primary checkout and every linked
    /// worktree are listed under the repository group; a linked worktree that
    /// is itself a known project is not duplicated into a second group. A
    /// project's own root is always listed (even when it is not the primary
    /// checkout or the repository is not Git). Worktrees whose directory has
    /// been removed/pruned are omitted. The moved session's current workspace
    /// is included with `is_current: true` (the UI disables it); the app's
    /// open workspace carries `is_active: true`.
    ///
    /// Worktree discovery runs Git on a blocking worker. A non-Git project is
    /// a normal root-only group; any other worktree-listing failure keeps the
    /// project root targetable and reports a non-fatal warning so the dialog
    /// can offer Retry. Unknown/malformed ids and a shut-down runtime are
    /// clean errors.
    pub async fn move_session_targets(&self, session_id: &str) -> Result<MoveTargets, String> {
        let id = parse_session_id(session_id)?;
        let runtime = self.require_runtime().await?;
        let session = runtime
            .repository
            .get_session(id)
            .map_err(|error| format!("failed to load session `{id}`: {error}"))?
            .ok_or_else(|| format!("session `{id}` was not found"))?;
        let sessions = runtime
            .repository
            .list_sessions()
            .map_err(|error| format!("failed to list sessions: {error}"))?;
        let data_dir = self.paths_for(&runtime.workspace_root)?.data_dir;
        let active_key = runtime.workspace_key.clone();
        let workspace_path = session.workspace_path.clone();
        let catalog = tokio::task::spawn_blocking(move || {
            build_move_target_catalog(&sessions, &active_key, &workspace_path, &data_dir)
        })
        .await
        .map_err(|error| format!("Move target listing failed: {error}"))?;
        Ok(MoveTargets {
            session_id: id,
            workspace_path: session.workspace_path,
            groups: catalog.groups,
            warnings: catalog.warnings,
        })
    }

    /// T89: move an existing session (and its subagent descendants) to another
    /// known project workspace or Git worktree.
    ///
    /// **Target validation.** `workspace_path` must canonicalize to an existing
    /// directory that is listed by [`Self::move_session_targets`] — a known
    /// project root, a worktree of any known project, or the active workspace.
    /// Arbitrary directories, files, missing/pruned paths and symlink escapes
    /// are clean errors; paths are compared after canonicalization, so symlinked
    /// forms of a known location resolve to it. Moving to the session's current
    /// workspace is the clean `Session is already in this workspace.` error.
    ///
    /// **Busy policy.** Only the moved session and the descendants that cascade
    /// with it must be idle: a running/starting turn in that subtree refuses
    /// with `Turn is running. Stop it first, then move the session.` and is
    /// never cancelled. Turns in unrelated sessions (the displayed session,
    /// another workspace, another model) keep running untouched — moving an
    /// idle session never cancels or joins any turn. If the moved subtree
    /// contains the displayed session (always true when the active session is
    /// moved), the display runtime is rebuilt for the target workspace *before*
    /// the database move is committed, so a build failure leaves everything
    /// unchanged; a non-displayed idle session moves with DB-only work and the
    /// displayed runtime is not touched (even while its own turn is running).
    ///
    /// **History/snapshots.** Messages, title, mode, model, selected primary
    /// agent, access mode and drafts stay attached to the session id (tabs keep
    /// pointing at it). Old-workspace snapshots are detached atomically with
    /// the move (rows deleted; old hidden Git history left untouched under the
    /// old workspace hash), and in-memory undo/redo branches are cleared.
    /// Rewind/undo/redo never restore old-workspace trees into the target;
    /// new edits in the target create fresh snapshots that undo/redo/rewind
    /// work against as usual. Rewinding a pre-move message only truncates the
    /// transcript and leaves both workspaces' files untouched. Background shells
    /// owned by the moved subtree are stopped (they belong to the old workspace).
    ///
    /// Works for a session in any project (not only the displayed workspace),
    /// making it usable from the All-projects sidebar / Home / Search rows. The
    /// returned [`WorkspaceSnapshot`] reflects the new display state: for a
    /// displayed move `workspace_path`/`sessions` are the target workspace's and
    /// the active session keeps its id and transcript; for a background move the
    /// display is unchanged and the session leaves the active workspace's list.
    pub async fn move_session(
        &self,
        session_id: &str,
        workspace_path: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        self.move_checked(session_id, workspace_path, None).await
    }

    /// Desktop IPC always requires the single-use review selected by the dialog.
    pub(crate) async fn move_checked(
        &self,
        session_id: &str,
        workspace_path: &str,
        review_id: Option<Uuid>,
    ) -> Result<WorkspaceSnapshot, String> {
        let target_id = parse_session_id(session_id)?;
        let raw_target = workspace_path.trim();
        if raw_target.is_empty() {
            return Err(MOVE_SESSION_EMPTY_TARGET_ERROR.to_owned());
        }
        // Phase 1: validate the moved subtree is idle and claim the lifecycle
        // lock WITHOUT cancelling any turn (unrelated turns keep running).
        let (runtime, review, prepared, proposal) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            state.check_worktree_removal()?;
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            let review = runtime
                .repository
                .review_session_move(target_id)
                .map_err(|error| match error {
                    opencode_storage::repository::StorageError::SessionNotFound(_) => {
                        format!("session `{target_id}` was not found")
                    }
                    _ => {
                        "Could not review all affected chats. The session has not moved.".to_owned()
                    }
                })?;
            require_primary(Some(review.root()))?;
            if review.sessions().any(|row| {
                state.session_turn_busy(row.id)
                    || state
                        .user_shell
                        .as_ref()
                        .is_some_and(|(_, runner)| runner.config().session_id == row.id)
            }) {
                return Err(MOVE_SESSION_BUSY_ERROR.to_owned());
            }
            let prepared = review_id
                .map(|token| state.move_slot.take(token))
                .transpose()?;
            if let Some(guard) = &prepared {
                guard.check(&runtime, state.session.as_ref(), &review)?;
            }
            let proposal = if let Some(ticket) = prepared.as_ref().and_then(|p| p.request) {
                if !state.proposed_move.as_ref().is_some_and(|p| {
                    p.id == ticket && p.ready_for(&state, target_id, workspace_path)
                }) {
                    return Err(move_review::CHANGED.to_owned());
                }
                state.proposed_move.take()
            } else {
                None
            };
            state.transitioning = true;
            self.file_search_epoch.send_replace(());
            (runtime, review, prepared, proposal)
        };
        let session = review.root();
        let result: Result<(), String> = async {
            // Phase 2: resolve + validate the target against the known safe
            // catalog (projects + their worktrees) on a blocking worker.
            let data_dir = self.paths_for(&runtime.workspace_root)?.data_dir;
            let sessions = runtime
                .repository
                .list_sessions()
                .map_err(|error| format!("failed to list sessions: {error}"))?;
            let active_key = runtime.workspace_key.clone();
            let session_workspace = session.workspace_path.clone();
            let requested = workspace_path.to_owned();
            let pinned=proposal.as_ref().map(|p|Arc::clone(&p.target));
            let validated = tokio::task::spawn_blocking(move || {
                if pinned.is_some_and(|p|p.recheck().is_err()) {
                    return Err(move_review::CHANGED.to_owned());
                }
                let catalog = build_move_target_catalog(
                    &sessions,
                    &active_key,
                    &session_workspace,
                    &data_dir,
                );
                let target = validate_move_target(&requested, &catalog.allowed)?;
                if target.key == session_workspace {
                    return Err(MOVE_SESSION_SAME_WORKSPACE_ERROR.to_owned());
                }
                if let Some(guard) = prepared {
                    guard.check_target(&catalog, &target, &requested)?;
                }
                Ok::<_, String>(target)
            })
            .await
            .map_err(|error| format!("Move target check failed: {error}"))??;
            let target_key = validated.key.clone();

            // Phase 3: if the displayed session moves with this subtree, build
            // the target display runtime BEFORE committing the DB move.
            let displayed = self.inner.lock().await.session.clone();
            let displayed_affected = displayed
                .as_ref()
                .is_some_and(|current| review.sessions().any(|row| row.id == current.id));
            let built_runtime = if displayed_affected {
                let display_session = displayed
                    .as_ref()
                    .ok_or_else(|| "There is no active session to move.".to_owned())?;
                Some(
                    self.build_preferred(
                        &validated.path,
                        Some(display_session.model_id.clone()),
                        display_session.mode,
                    )
                    .await
                    .map_err(|error| {
                        format!("Cannot move the session to `{target_key}`: {error}")
                    })?,
                )
            } else {
                None
            };

            // Phase 4: commit the move atomically (rows + descendants + detach
            // old-workspace snapshot rows).
            let commit = {
                let state = self.inner.lock().await;
                if state.retired
                    || state.runtime.as_ref().is_none_or(|old| !Arc::ptr_eq(old, &runtime))
                    || !validated.directory.is_current()
                    || proposal.as_ref().is_some_and(|p| !p.authorized(&runtime))
                    || built_runtime.as_ref().is_some_and(|built| built.workspace_key != target_key)
                {
                    Err("The destination or workspace changed. Review the move again.".to_owned())
                } else {
                    runtime.repository.move_session_if_current_and(&review, &target_key, || {
                        validated.directory.is_current() && proposal.as_ref().is_none_or(|p|p.target.is_current())
                    }).map_err(|error| {
                        match error {
                            opencode_storage::repository::StorageError::SessionMoveChanged(_) =>
                                "The chat, its workers or its undo history changed. Review the move again.".to_owned(),
                            _ => format!("Could not move session `{target_id}`. The original chat is unchanged."),
                        }
                    })
                }
            };
            let moved = match commit {
                Ok(outcome) if outcome.changed => outcome,
                result => {
                    if let Some(built) = built_runtime {
                        built.shutdown().await;
                    }
                    return Err(result.err().unwrap_or_else(|| MOVE_SESSION_SAME_WORKSPACE_ERROR.to_owned()));
                }
            };
            self.sink.refresh_session(target_id);
            // T81: background shells of the moved subtree belong to the old
            // workspace; stop them so the new workspace starts clean. Other
            // sessions' shells are untouched.
            let _ = opencode_core::background_shells::global()
                .shutdown_sessions(
                    &moved.moved_session_ids,
                    opencode_core::background_shells::SHUTDOWN_GRACE,
                )
                .await;
            // T58/T89: drop in-memory undo/redo branches for the moved sessions
            // (their persisted snapshot rows were detached in the transaction).
            for id in &moved.moved_session_ids {
                runtime
                    .snapshot_history
                    .clear_session(&runtime.snapshot_manager, *id);
            }

            // Phase 5: swap the display runtime when the displayed session
            // moved; unaffected turns keep their own runtimes.
            if let Some(built) = built_runtime {
                let (new_runtime, new_bridge) = self.adopt_display_runtime(built);
                let display_id = displayed
                    .as_ref()
                    .map(|current| current.id)
                    .unwrap_or(target_id);
                let updated = new_runtime
                    .repository
                    .get_session(display_id)
                    .map_err(|error| format!("failed to load session `{display_id}`: {error}"))?
                    .ok_or_else(|| format!("session `{display_id}` was not found"))?;
                let agent = persisted_agent(&new_runtime, &updated);
                let (old_runtime, old_bridge) = {
                    let mut state = self.inner.lock().await;
                    if state.retired {
                        drop(state);
                        retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                        return Err("the TruongCode runtime has been shut down".to_owned());
                    }
                    let old_runtime = state.replace_runtime(Arc::clone(&new_runtime));
                    let old_bridge = state.bridge.replace(new_bridge);
                    install_display(&mut state,&new_runtime,&updated,&agent);
                    (old_runtime, old_bridge)
                };
                retire_runtime(old_bridge, old_runtime).await;
            }
            Ok(())
        }
        .await;
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// Export a session as pretty-printed, deterministic JSON: session
    /// metadata, normalized workspace path and every stored message with its
    /// parts (reusing the transcript DTOs). `session_id` selects any session in
    /// the current workspace (T20: the row menu can export a non-active
    /// thread); `None` exports the active session. No wall-clock `exported_at`
    /// is added, so exporting an unchanged session twice yields byte-identical
    /// JSON.
    pub async fn export_session_json(&self, session_id: Option<&str>) -> Result<String, String> {
        let explicit = match session_id {
            Some(raw) => Some(parse_session_id(raw)?),
            None => None,
        };
        let (runtime, id, created_at) = {
            let state = self.inner.lock().await;
            let (id, created_at) = match explicit {
                Some(id) => (id, None),
                None => {
                    let active = state
                        .session
                        .as_ref()
                        .ok_or("Start a conversation before exporting.")?;
                    (active.id, Some(active.created_at))
                }
            };
            let runtime = state
                .runtime
                .as_ref()
                .filter(|_| !state.retired)
                .ok_or_else(|| state.unavailable_error())?;
            (Arc::clone(runtime), id, created_at)
        };
        let session = runtime
            .repository
            .get_session(id)
            .map_err(|_| recording_export::FAILED)?
            .ok_or_else(|| format!("session {id} was not found"))?;
        if session.workspace_path != runtime.workspace_key {
            return Err("The session belongs to a different workspace.".into());
        }
        if created_at.is_some_and(|created| created != session.created_at) {
            return Err(recording_export::STALE.into());
        }
        // Disclosure and content are checked in one snapshot. A concurrent
        // append cannot turn a clipboard copy into a recording export.
        use opencode_storage::repository::SessionExportHistory;
        let messages = match runtime
            .repository
            .session_export_history(&session, None)
            .map_err(|_| recording_export::FAILED)?
        {
            Some(SessionExportHistory::Messages(messages)) => messages,
            Some(SessionExportHistory::NeedsRecordingSave) => {
                return Err(recording_export::SAVE_REQUIRED.into())
            }
            _ => return Err(recording_export::STALE.into()),
        };
        let export = SessionExport {
            session: SessionDto::from(&session),
            workspace_path: runtime.workspace_key.clone(),
            messages: messages.iter().map(MessageDto::from).collect(),
        };
        serde_json::to_string_pretty(&export)
            .map_err(|error| format!("failed to serialize session export: {error}"))
    }

    /// Structural diagnostics only. Bind the request to a specific menu row
    /// and workspace so a change of active thread cannot redirect the copy.
    pub async fn export_sanitized_session_json(&self, session_id: &str) -> Result<String, String> {
        const UNAVAILABLE: &str = "Choose a session in the current workspace.";
        const FAILED: &str = "Could not create a sanitized session summary.";
        let id = Uuid::parse_str(session_id).map_err(|_| UNAVAILABLE.to_owned())?;
        let runtime = self
            .require_runtime()
            .await
            .map_err(|_| UNAVAILABLE.to_owned())?;
        tokio::task::spawn_blocking(move || {
            let session = runtime
                .repository
                .get_session(id)
                .map_err(|_| FAILED.to_owned())?
                .filter(|session| session.workspace_path == runtime.workspace_key)
                .ok_or_else(|| UNAVAILABLE.to_owned())?;
            opencode_tui::cli::transfer::export_sanitized_session_json(
                &runtime.repository,
                &session,
            )
            .map(|(summary, _)| summary)
            .map_err(|_| FAILED.to_owned())
        })
        .await
        .map_err(|_| FAILED.to_owned())?
    }

    /// Write a session export payload to a user-selected file path (T20).
    ///
    /// The frontend passes the JSON string returned by
    /// [`Self::export_session_json`]; [`crate::export_file`] validates the
    /// absolute `.json` destination and payload, then atomically replaces the
    /// file. Resolves with the final path (with `.json` appended when the
    /// save picker omitted the extension).
    pub async fn write_session_export(&self, path: &str, json: &str) -> Result<String, String> {
        let saved = write_session_export_file(path, json)?;
        Ok(saved.to_string_lossy().into_owned())
    }

    /// T58: import an exported session JSON payload as a brand-new session in
    /// the current workspace and open it.
    ///
    /// The payload is validated completely before any row is written (see
    /// [`crate::session_import::parse_session_import`]); the new session gets a
    /// fresh UUID, every message a fresh UUID, and the source `session.id` /
    /// `parent_id` / `workspace_path` are ignored (import always targets the
    /// current workspace and a top-level session — an export from another
    /// project imports here, never overwriting an existing thread). The
    /// exported title is sanitized/bounded; a valid exported mode and a
    /// catalog-resolvable model with a usable provider key are used, otherwise
    /// the current mode/model is kept (the returned [`WorkspaceSnapshot`]
    /// reports the effective ones). Message timestamps are preserved; the new
    /// session row uses `now`.
    ///
    /// T78 policy: importing is **displayed-session idle** — the displayed
    /// session (and a fresh-draft send being prepared) must be idle, with
    /// `Turn is running. Stop it first, then import.` otherwise; the displayed
    /// turn is never cancelled. Turns running in **other** sessions (same
    /// workspace, another workspace or another model) keep running untouched:
    /// import only appends a new session row/messages (and may rebuild the
    /// display runtime for the imported model), never workspace files or the
    /// running turns' runtimes. A concurrent lifecycle transition is refused
    /// as usual. History and the session are committed together. If opening
    /// fails, the imported session can be removed only while another client
    /// has left that exact history untouched. The source file (for
    /// [`Self::import_session_file`]) is only read, never written.
    pub async fn import_session_json(&self, json: &str) -> Result<WorkspaceSnapshot, String> {
        let parsed = crate::session_import::parse_session_import(json)?;
        self.import_parsed_session(parsed, None).await
    }

    async fn import_parsed_session(
        &self,
        parsed: crate::session_import::ParsedSessionImport,
        owner: Option<&session_imports::Binding>,
    ) -> Result<WorkspaceSnapshot, String> {
        {
            let mut state = self.inner.lock().await;
            if let Some(binding) = owner {
                binding.check(self, &state)?;
            }
            Self::claim_idle_transition(&mut state, &[], session_imports::BUSY)?;
            state.pending_import = None;
        }
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let current_mode = self.inner.lock().await.mode;
            let mode = parsed.mode.unwrap_or(current_mode);
            let model_id = opencode_tui::cli::transfer::live_import_model(
                &runtime.loaded,
                &parsed.model_id,
                &runtime.model.id,
            )
            .map_err(|error| error.to_string())?;
            let new_session = NewSession::new(runtime.workspace_key.clone(), model_id)
                .with_mode(mode)
                .with_title(parsed.title.clone());
            let repository=runtime.repository.clone();
            let receipt=tokio::task::spawn_blocking(move || parsed.persist(&repository,&new_session))
                .await.map_err(|_|"Could not finish the session import.")?
                .map_err(|error|format!("failed to import the session history: {error}"))?;
            let session=receipt.root();
            #[cfg(test)]
            {
                let hook = self.inner.lock().await.after_import_commit.take();
                if let Some(run) = hook {
                    run(session.id);
                }
            }
            if let Err(error) = self.activate_session(session, &runtime).await {
                if runtime.repository.delete_session_if_current(&receipt,None).is_err() {
                    return Err("Could not open the imported session. Refresh the session list before trying again.".to_owned());
                }
                return Err(error);
            }
            // Announce on the effective runtime (activate_session may have
            // rebuilt it for the imported model).
            let active = self.require_runtime().await?;
            active.announce_session(session);
            Ok(())
        }
        .await;
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// T58: read a user-selected session export file (absolute, existing
    /// regular `.json`, at most [`crate::session_import::MAX_SESSION_IMPORT_BYTES`])
    /// and import it into the current workspace. Read-only: the selected file
    /// is never modified and no generic filesystem plugin is involved.
    pub async fn import_session_file(&self, path: &str) -> Result<WorkspaceSnapshot, String> {
        let json = crate::session_import::read_session_import_file(path)?;
        self.import_session_json(&json).await
    }

    /// Fork a session (T6.2): create a new top-level session in the same
    /// workspace with copied history.
    ///
    /// `session_id` selects any session in the current workspace; `None` forks
    /// the active session. Messages are copied in order with fresh message
    /// UUIDs and all parts preserved verbatim (text, tool calls/results, step
    /// metadata, compaction summaries); tool-call ids stay the same inside the
    /// new session and compaction pointers are remapped to the copied message
    /// ids. The fork inherits the source's mode, model and workspace, gets a
    /// fresh title (`"{title} (fork)"`, truncated to 120 characters; untitled
    /// sources become `"Untitled session (fork)"`), becomes the active session
    /// and returns a ready snapshot. The source is untouched. Snapshots and
    /// permission approvals are workspace/session-scoped and are **not**
    /// copied (the fork starts without undo history; approvals are per
    /// workspace and still apply). The source must belong to the current
    /// workspace; unknown/malformed ids are clean errors. Only an idle
    /// source can be copied. Other chats keep running when the fork opens.
    pub async fn fork_session(
        &self,
        session_id: Option<&str>,
    ) -> Result<WorkspaceSnapshot, String> {
        let explicit = match session_id {
            Some(raw) => Some(parse_session_id(raw)?),
            None => None,
        };
        let (owner, live_mode) = self
            .begin_checked_transition(|state| {
                let runtime = state
                    .runtime
                    .as_deref()
                    .ok_or_else(|| state.unavailable_error())?;
                let id = explicit
                    .or_else(|| state.session.as_ref().map(|row| row.id))
                    .ok_or("There is no active session to fork.")?;
                let owner = state.local_owner(runtime, id)?;
                state.check_fork_target(id)?;
                let live = state
                    .session
                    .as_ref()
                    .filter(|s| s.id == id)
                    .map(|_| state.mode);
                // This copy changes the display only. Each running turn
                // owns its own runtime and any outstanding questions.
                Ok(((owner, live), false))
            })
            .await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let source = owner.read(&runtime)?;
            self.inner.lock().await.check_fork_target(source.id)?;
            // Read the raw sidecar without clearing a stale selection on the
            // source. Only a currently available primary agent is inherited.
            let stored = runtime
                .repository
                .get_session_agent(source.id)
                .map_err(|error| format!("failed to load the session agent: {error}"))?;
            let selected = stored
                .as_deref()
                .filter(|name| runtime.custom_primary_agent(name).is_some());
            let fork = runtime
                .repository
                .fork_session_copy_in_mode(
                    &source,
                    None,
                    fork_title(&source.title),
                    stored.as_deref(),
                    selected.is_some(),
                    live_mode.unwrap_or(source.mode),
                )
                .map_err(|error| format!("failed to fork the session: {error}"))?
                .session;
            let agent = selected.unwrap_or(DEFAULT_AGENT_ID).to_owned();
            runtime.announce_session(&fork);
            let runner = build_runner(&runtime, &fork, &agent, fork.mode);
            {
                let mut state = self.inner.lock().await;
                if state.retired {
                    let _ = runtime.repository.delete_session(fork.id);
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                state.session = Some(fork.clone());
                state.runner = Some(Arc::new(runner));
                state.mode = fork.mode;
                state.agent = agent;
                // T78: other sessions' turns keep running; recompute the T70
                // busy/running summary for the newly displayed fork.
                state.sync_running_summary();
            }
            Ok(())
        }
        .await;
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// T36: fork the transcript through the end of the turn that contains
    /// `message_id` into a new top-level session and open it.
    ///
    /// `session_id` selects any session of the current workspace (unknown,
    /// malformed and cross-workspace ids are clean errors); `message_id` must
    /// belong to that session's transcript or the call fails cleanly without
    /// creating anything. The selected message is resolved to its turn (a user
    /// request with text or attachments starts a turn; everything up to the next request
    /// belongs to it), and the copy includes the whole turn, so picking the
    /// user bubble or the assistant reply of the same turn yields the same
    /// prefix. Messages get fresh UUIDs; parts, tool call/result pairs, stop
    /// metadata, original timestamps and compaction pointers (remapped to the
    /// copied ids) are preserved. The fork inherits the source's workspace,
    /// model and mode, uses the existing `"{title} (fork)"` naming, starts
    /// without snapshot/undo history or subagent children, and makes no
    /// provider call. The source session is never modified.
    ///
    /// T78 policy: this is a DB-only copy, so it is **displayed/target
    /// session idle**: the displayed session and the source session must both
    /// be idle (`Turn is running. Stop it first, then fork.` otherwise, never
    /// cancelling them). Turns running in other sessions — same workspace,
    /// another workspace or another model — keep running untouched; the fork
    /// becomes displayed and the snapshot continues to report those running
    /// ids. A concurrent lifecycle transition is refused like every other
    /// command. The new fork becomes the active session and the returned
    /// snapshot is ready for the transcript, tabs, sidebar and Review refresh.
    pub async fn fork_session_from_message(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        let source_id = parse_session_id(session_id)?;
        let target_message_id = parse_message_id(message_id)?;
        let (owner, live_mode) = {
            let mut state = self.inner.lock().await;
            let runtime = state
                .runtime
                .as_deref()
                .ok_or_else(|| state.unavailable_error())?;
            let owner = state.local_owner(runtime, source_id)?;
            Self::claim_idle_transition(
                &mut state,
                &[source_id],
                "Turn is running. Stop it first, then fork.",
            )?;
            let live = state
                .session
                .as_ref()
                .filter(|s| s.id == source_id)
                .map(|_| state.mode);
            (owner, live)
        };
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let source = owner.read(&runtime)?;
            let stored = runtime
                .repository
                .get_session_agent(source.id)
                .map_err(|error| format!("failed to load the session agent: {error}"))?;
            let selected = stored
                .as_deref()
                .filter(|name| runtime.custom_primary_agent(name).is_some());
            let fork = runtime
                .repository
                .fork_session_copy_in_mode(
                    &source,
                    Some(target_message_id),
                    fork_title(&source.title),
                    stored.as_deref(),
                    selected.is_some(),
                    live_mode.unwrap_or(source.mode),
                )
                .map_err(|error| match error {
                    HistoryError::MessageNotInSession { .. } => format!(
                        "message `{target_message_id}` was not found in session `{}`",
                        source.id
                    ),
                    other => format!("failed to fork the session: {other}"),
                })?;
            let agent = selected.unwrap_or(DEFAULT_AGENT_ID).to_owned();
            runtime.announce_session(&fork.session);
            let runner = build_runner(&runtime, &fork.session, &agent, fork.session.mode);
            {
                let mut state = self.inner.lock().await;
                if state.retired {
                    let _ = runtime.repository.delete_session(fork.session.id);
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                state.session = Some(fork.session.clone());
                state.runner = Some(Arc::new(runner));
                state.mode = fork.session.mode;
                state.agent = agent;
                // T78: keep the T70 running summary accurate — turns in other
                // sessions keep running while the fork becomes the display.
                state.sync_running_summary();
            }
            Ok(())
        }
        .await;
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// Resolve an absolute (or workspace-relative) file path chosen by the
    /// native picker into a `/`-separated path relative to the active
    /// workspace (T6.2 composer "Attach file…"). The target is canonicalized
    /// first so symlinks escaping the workspace are rejected; files outside the
    /// workspace, missing paths, the workspace folder itself and empty input
    /// are clean errors. Read-only: no filesystem writes and no session state
    /// changes.
    pub async fn workspace_relative_path(&self, path: &str) -> Result<String, String> {
        let raw = path.trim();
        if raw.is_empty() {
            return Err("Choose a file to attach first.".to_owned());
        }
        let runtime = self.require_runtime().await?;
        let root = runtime.workspace_root.clone();
        let candidate = PathBuf::from(raw);
        let candidate = if candidate.is_absolute() {
            candidate
        } else {
            root.join(candidate)
        };
        let canonical = canonicalize_workspace(&candidate)
            .map_err(|_| format!("file `{raw}` was not found or cannot be opened"))?;
        if !canonical.starts_with(&root) {
            return Err(format!(
                "`{raw}` is outside the workspace `{}`; only workspace files can be attached",
                runtime.workspace_key
            ));
        }
        let relative = canonical
            .strip_prefix(&root)
            .map_err(|_| format!("`{raw}` is outside the workspace"))?;
        if relative.as_os_str().is_empty() {
            return Err(
                "Choose a file inside the workspace, not the workspace folder itself.".to_owned(),
            );
        }
        Ok(opencode_core::normalize_path(relative))
    }

    /// Apply the same workspace exclusion during onboarding as after
    /// setup. Discovery never takes a project path from the WebView.
    pub(crate) async fn model_discovery_workspace(&self) -> Result<PathBuf, String> {
        let state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        Ok(state
            .runtime
            .as_ref()
            .map(|runtime| runtime.workspace_root.clone())
            .unwrap_or_else(|| startup_workspace(&self.options)))
    }

    /// Canonical root of the active workspace (T28 terminal working directory).
    ///
    /// Fails cleanly when the runtime is not available or has been shut down,
    /// so `terminal_open` never starts a shell in a stale/unknown directory.
    pub async fn workspace_root(&self) -> Result<PathBuf, String> {
        Ok(self.require_runtime().await?.workspace_root.clone())
    }

    /// T17 Quick Open: search workspace files (bounded, `.gitignore`-aware)
    /// and return `{path, name, dir}` rows. `query` empty → the bounded
    /// workspace index; `limit` clamped to 1..=50 (default 50).
    pub async fn search_workspace_files(
        &self,
        query: &str,
        limit: Option<usize>,
    ) -> Result<Vec<crate::workspace_files::WorkspaceFileMatch>, String> {
        self.search_files_scoped(query, limit, None, None).await
    }

    // Keep decoding and archive parsing off the runtime executor. A dropped
    // request cannot release a slot until its blocking work really ends.
    async fn read_preview<T: Send + 'static>(
        &self,
        path: &str,
        expected_workspace: Option<&str>,
        read: impl FnOnce(&std::path::Path, &str) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        const CHANGED: &str = "The workspace changed while opening the preview.";
        let runtime = self.require_runtime().await?;
        // Bind the displayed project before waiting for a worker. Comparing
        // only the relative name or an identical-looking path after a switch
        // would let a delayed viewer, watcher, or retry read another project.
        if expected_workspace.is_some_and(|key| key.is_empty() || key != runtime.workspace_key) {
            return Err(CHANGED.to_owned());
        }
        let check = |state: &Inner, owner: &Arc<Runtime>| {
            if state.retired
                || state.transitioning
                || state.display_switching
                || !state
                    .runtime
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, owner))
            {
                return Err(CHANGED.to_owned());
            }
            Ok(())
        };
        check(&*self.inner.lock().await, &runtime)?;
        let directory = crate::workspace_files::TreeOwner::capture(&runtime).ok_or(CHANGED)?;
        let permit = SLOTS
            .acquire()
            .await
            .map_err(|_| "File previews are unavailable.".to_owned())?;
        check(&*self.inner.lock().await, &runtime)?;
        let path = path.to_owned();
        let inner = Arc::clone(&self.inner);
        let owner = Arc::clone(&runtime);
        let result = tokio::task::spawn_blocking(move || {
            let _slot = permit;
            check(&inner.blocking_lock(), &owner)?;
            if !directory.current(&owner) {
                return Err(CHANGED.to_owned());
            }
            let result = read(&owner.workspace_root, &path);
            if !directory.current(&owner) {
                return Err(CHANGED.to_owned());
            }
            result
        })
        .await
        .map_err(|_| "The file preview could not be prepared.".to_owned())?;
        check(&*self.inner.lock().await, &runtime)?;
        result
    }

    /// Regular viewer snapshots can be binary or Office documents. The
    /// separately scoped diagnostic route below always requires source text.
    pub(crate) async fn read_viewer_file(
        &self,
        path: &str,
        workspace: &str,
        main_window: bool,
    ) -> Result<crate::workspace_files::WorkspaceFileContent, String> {
        if main_window {
            return self.preview_with_outline(path, workspace).await;
        }
        self.read_preview(path, Some(workspace), crate::workspace_files::read_file)
            .await
    }

    /// T17 read-only file viewer with a 512 KiB text cap, binary detection
    /// and a separately bounded, local-only Office preview.
    pub async fn read_workspace_file(
        &self,
        path: &str,
        expected_workspace: Option<&str>,
    ) -> Result<crate::workspace_files::WorkspaceFileContent, String> {
        let file = self
            .read_preview(path, expected_workspace, crate::workspace_files::read_file)
            .await?;
        if expected_workspace.is_some()
            && (file.path != path || file.binary || file.office.is_some())
        {
            return Err("The reported source file is unavailable.".to_owned());
        }
        Ok(file)
    }

    /// T59/T83 FileViewer media preview: read an allowlisted workspace-relative
    /// image, audio, video or PDF file as base64 with the same strict
    /// containment as `read_workspace_file` and per-category caps. Over-cap
    /// files are rejected cleanly, never truncated.
    pub async fn read_workspace_media(
        &self,
        path: &str,
    ) -> Result<crate::workspace_files::WorkspaceMedia, String> {
        self.read_media_scoped(path, None).await
    }

    pub(crate) async fn read_media_scoped(
        &self,
        path: &str,
        workspace: Option<&str>,
    ) -> Result<crate::workspace_files::WorkspaceMedia, String> {
        self.read_preview(path, workspace, crate::workspace_files::read_media)
            .await
    }

    /// T83 FileViewer live refresh: lightweight path-guarded stat probe
    /// (`{path, exists, size, mtime_ms}`). Never reads file bytes; missing and
    /// non-regular paths inside the workspace are `exists: false`; outside,
    /// traversal and symlink-escape paths are clean errors.
    pub async fn stat_workspace_file(
        &self,
        path: &str,
    ) -> Result<crate::workspace_files::WorkspaceFileStat, String> {
        self.stat_file_scoped(path, None).await
    }

    pub(crate) async fn stat_file_scoped(
        &self,
        path: &str,
        workspace: Option<&str>,
    ) -> Result<crate::workspace_files::WorkspaceFileStat, String> {
        self.read_preview(path, workspace, crate::workspace_files::stat_file)
            .await
    }

    /// The opt-in status request must identify the exact listing owner.
    /// A plain listing mints a fresh ticket without starting Git.
    pub async fn list_workspace_tree(
        &self,
        limit: Option<usize>,
        expected_workspace: Option<&str>,
        status_ticket: Option<&str>,
    ) -> Result<crate::workspace_files::WorkspaceTreeListing, String> {
        const STALE: &str = "The active project changed. Refresh Files and try again.";
        let runtime = self.require_runtime().await?;
        if expected_workspace.is_some_and(|key| key.is_empty() || key != runtime.workspace_key)
            || (status_ticket.is_some() && expected_workspace.is_none())
        {
            return Err(STALE.into());
        }
        let requested = status_ticket
            .map(Uuid::parse_str)
            .transpose()
            .map_err(|_| STALE)?;
        let fresh = if expected_workspace.is_some() && requested.is_none() {
            crate::workspace_files::TreeOwner::capture(&runtime)
        } else {
            None
        };
        let request = Uuid::new_v4();
        let (owner, runner) = {
            let mut state = self.inner.lock().await;
            if state.retired
                || !state
                    .runtime
                    .as_ref()
                    .is_some_and(|r| Arc::ptr_eq(r, &runtime))
            {
                return Err(STALE.into());
            }
            if expected_workspace.is_some() && requested.is_none() {
                state.tree_owner = fresh.map(|listing| FilesScope {
                    status_request: request,
                    changes: None,
                    listing,
                    inventory: state.tree_inventory.clone().filter(|i| i.fresh(&runtime)),
                    session: state.session.as_ref().map(|s| s.id),
                    agent: state.agent.clone(),
                });
            }
            if let Some(scope) = state
                .tree_owner
                .as_mut()
                .filter(|scope| requested == Some(scope.listing.ticket))
            {
                scope.status_request = request;
                scope.changes = None;
            }
            let owner = state
                .tree_owner
                .as_ref()
                .filter(|scope| {
                    expected_workspace.is_some()
                        && requested.is_none_or(|ticket| scope.listing.ticket == ticket)
                        && scope.owns(&state)
                })
                .map(|scope| (scope.listing.clone(), scope.inventory.clone()));
            (owner, state.runner.clone())
        };
        let display = runtime.clone();
        let inner = self.inner.clone();
        let expected_runner = runner.clone();
        let mut result = tokio::task::spawn_blocking(move || {
            let mut listing =
                crate::workspace_files::list_tree_files(&display.workspace_root, limit);
            let Some((owner, inventory)) = owner.filter(|(o, _)| o.current(&display)) else {
                return listing;
            };
            listing.git_ticket = Some(owner.ticket);
            if inventory.is_some() {
                // Disclose the additional scope on the ordinary listing, before
                // the user can enable it. A ticket never expands its scope.
                listing.git_scope = Some(crate::workspace_files::TreeGitScope::Managed);
            } else if requested.is_some() && crate::workspace_files::managed_location(&display) {
                listing.git_scope = Some(crate::workspace_files::TreeGitScope::Refresh);
                return listing;
            }
            if requested.is_some() {
                let active = || {
                    inner.try_lock().is_ok_and(|state| {
                        state.tree_is_current(&display, runner.as_ref(), owner.ticket)
                            && state
                                .tree_owner
                                .as_ref()
                                .is_some_and(|s| s.status_request == request)
                    })
                };
                listing.git_status = owner.status(
                    &display,
                    runner
                        .as_ref()
                        .map(|r| r.config().permission_requester.clone()),
                    &listing.files,
                    inventory.as_deref(),
                    active,
                );
            }
            listing
        })
        .await
        .map_err(|_| "Files are unavailable. Try refreshing the list.")?;
        let changed = result.git_status.as_ref().map(|status| {
            Arc::new(
                status
                    .changes
                    .iter()
                    .filter_map(|(index, code)| {
                        result
                            .files
                            .get(*index)
                            .map(|file| (file.path.clone(), code.clone()))
                    })
                    .collect::<HashMap<_, _>>(),
            )
        });
        let mut state = self.inner.lock().await;
        if state.retired
            || !state
                .runtime
                .as_ref()
                .is_some_and(|r| Arc::ptr_eq(r, &runtime))
        {
            return Err(STALE.into());
        }
        if result.git_ticket.is_some_and(|ticket| {
            !state.tree_is_current(&runtime, expected_runner.as_ref(), ticket)
                || state
                    .tree_owner
                    .as_ref()
                    .is_none_or(|s| s.status_request != request)
        }) {
            result.git_ticket = None;
            result.git_status = None;
            result.git_scope = result
                .git_scope
                .map(|_| crate::workspace_files::TreeGitScope::Refresh);
        } else if let Some(scope) = state
            .tree_owner
            .as_mut()
            .filter(|s| result.git_ticket == Some(s.listing.ticket))
        {
            scope.changes = changed;
        }
        Ok(result)
    }

    pub async fn review_listed_change(
        &self,
        target: FilesReviewTarget,
        session_id: Option<&str>,
    ) -> Result<SessionReview, String> {
        const STALE: &str = "This change is unavailable. Refresh Files and try again.";
        let session = session_id
            .map(Uuid::parse_str)
            .transpose()
            .map_err(|_| STALE)?;
        let guard = {
            let mut state = self.inner.lock().await;
            let guard = FilesReviewGuard::capture(&state, &target, session).ok_or(STALE)?;
            state.review_export = Default::default();
            Arc::new(guard)
        };
        let inner = self.inner.clone();
        let inspected = guard.clone();
        let review = tokio::task::spawn_blocking(move || {
            let current = || inner.try_lock().is_ok_and(|state| inspected.owns(&state));
            if !current() || !inspected.session_is_current() {
                return None;
            }
            let change = crate::workspace_files::ListedChange {
                path: &target.path,
                code: inspected.changes.get(&target.path)?,
                session_id: session.unwrap_or_else(Uuid::nil),
            };
            let review = inspected.listing.review(
                &inspected.runtime,
                inspected
                    .runner
                    .as_ref()
                    .map(|r| r.config().permission_requester.clone()),
                change,
                inspected.inventory.as_deref(),
                current,
            )?;
            inspected.session_is_current().then_some(review)
        })
        .await
        .map_err(|_| STALE)?
        .ok_or(STALE)?;
        let state = self.inner.lock().await;
        guard
            .owns(&state)
            .then_some(review)
            .ok_or_else(|| STALE.into())
    }

    /// Detect only editors usable from the displayed workspace.
    pub async fn open_in_editors(&self) -> Result<Vec<crate::open_in::OpenInEditor>, String> {
        self.open_in_targets(false).await
    }

    pub(crate) async fn open_in_targets(
        &self,
        include_terminals: bool,
    ) -> Result<Vec<crate::open_in::OpenInEditor>, String> {
        let root = self.require_runtime().await?.workspace_root.clone();
        tokio::task::spawn_blocking(move || {
            let mut targets = crate::open_in::list_open_in_editors(&root);
            if include_terminals {
                targets.extend(crate::open_in::terminal::list(&root));
            }
            targets
        })
        .await
        .map_err(|error| format!("Could not list editors: {error}"))
    }

    /// Resolve paths and discover applications off the async executor. Keep
    /// the active display pinned through the final, synchronous dispatch.
    pub(crate) async fn dispatch_open_in<P: Send + 'static, T: Send + 'static>(
        &self,
        workspace: String,
        prepare: impl FnOnce(&Path) -> Result<P, String> + Send + 'static,
        launch: impl FnOnce(P) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        self.dispatch_bound_open_in(workspace, prepare, move |plan, _| launch(plan))
            .await
    }

    async fn dispatch_bound_open_in<P: Send + 'static, T: Send + 'static>(
        &self,
        workspace: String,
        prepare: impl FnOnce(&Path) -> Result<P, String> + Send + 'static,
        launch: impl FnOnce(P, &Inner) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        const CHANGED: &str = "The project changed. Open the menu again.";
        let (display, root) = {
            let state = self.inner.lock().await;
            let display = state.open_in_runtime(&workspace).ok_or(CHANGED)?;
            let root = state.open_in_root.clone().ok_or(CHANGED)?;
            (Arc::clone(display), root)
        };
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let same_root = || {
                crate::file_identity::stamp(&display.workspace_root, true, true)
                    .is_some_and(|id| id == root)
            };
            if !same_root() {
                return Err(CHANGED.to_owned());
            }
            let plan = prepare(&display.workspace_root)?;
            let state = inner.blocking_lock();
            if !state
                .open_in_runtime(&workspace)
                .is_some_and(|current| Arc::ptr_eq(current, &display) && same_root())
            {
                return Err(CHANGED.to_owned());
            }
            launch(plan, &state)
        })
        .await
        .map_err(|_| "Could not open the selected item.".to_owned())?
    }

    /// File + project is a distinct gesture. Check the displayed file and
    /// project separately. A file path or a ticket for a sibling is insufficient.
    pub(crate) async fn open_file_in_project<P: Send + 'static>(
        self: &Arc<Self>,
        request: crate::open_in::ProjectEditor,
        visible: impl Fn() -> bool + Send + 'static,
        prepare: impl FnOnce(&Path, &str, &str) -> Result<P, String> + Send + 'static,
        launch: impl FnOnce(P) -> Result<(), String> + Send + 'static,
    ) -> Result<(), String> {
        use crate::open_in::{project_editor, PROJECT_UNAVAILABLE};
        let unavailable = |_| PROJECT_UNAVAILABLE.to_owned();
        if !visible() || !project_editor(&request.editor) {
            return Err(PROJECT_UNAVAILABLE.into());
        }
        let ticket = request.ticket;
        let source = self
            .copy_source(&*self.inner.lock().await, ticket)
            .map_err(unavailable)?;
        if !source.editor_file(&request.path) {
            return Err(PROJECT_UNAVAILABLE.into());
        }
        let app = Arc::clone(self);
        self.dispatch_bound_open_in(
            request.expected_workspace,
            move |root| {
                let plan = prepare(root, &request.path, &request.editor)?;
                if !source.verify_editor_file(&request.path) || !visible() {
                    return Err(PROJECT_UNAVAILABLE.into());
                }
                Ok((source, plan))
            },
            move |(source, plan), state| {
                let current = app.copy_source(state, ticket)?;
                if !Arc::ptr_eq(&current, &source) {
                    return Err(PROJECT_UNAVAILABLE.into());
                }
                launch(plan)
            },
        )
        .await
        .map_err(unavailable)
    }

    pub(crate) async fn open_in_terminal(
        &self,
        path: Option<String>,
        terminal: String,
        expected_workspace: String,
    ) -> Result<(), String> {
        self.dispatch_open_in(
            expected_workspace,
            move |root| crate::open_in::terminal::prepare(root, path.as_deref(), &terminal),
            crate::open_in::terminal::Launch::spawn,
        )
        .await
    }

    /// Reveal the selected workspace-relative item, or the project root.
    pub async fn reveal_in_file_manager(
        &self,
        path: Option<String>,
        expected_workspace: String,
    ) -> Result<Option<crate::open_in::LaunchNotice>, String> {
        self.dispatch_open_in(
            expected_workspace,
            move |root| crate::open_in::prepare_reveal(root, path.as_deref()),
            crate::open_in::Prepared::launch,
        )
        .await
    }

    /// Open the selected workspace item with an installed, allowlisted editor.
    pub async fn open_in_editor(
        &self,
        path: Option<String>,
        editor: Option<String>,
        expected_workspace: String,
    ) -> Result<Option<crate::open_in::LaunchNotice>, String> {
        self.dispatch_open_in(
            expected_workspace,
            move |root| crate::open_in::prepare_editor(root, path.as_deref(), editor.as_deref()),
            crate::open_in::Prepared::launch,
        )
        .await
    }

    /// T67: overlay desktop-only auth states (`pending` while a browser
    /// sign-in runs, `error` from a failed flow, `authorized` between token
    /// save and reconnect) onto a settings overview. Live `needs_auth` /
    /// `authorized` / `none` states come from the MCP manager.
    /// Prefer the active agent's working window over the workspace default.
    async fn apply_live_settings(
        &self,
        runtime: &Arc<Runtime>,
        raw: &toml::Table,
        overview: &mut SettingsOverview,
    ) {
        // Read local labels before taking the display lock. A navigation
        // in the meantime invalidates this result, including a reload in place.
        let document = self.review_window.load(Ordering::Acquire);
        let profiles = provider_profiles::read(runtime);
        let mut state = self.inner.lock().await;
        if state.retired || document != self.review_window.load(Ordering::Acquire) {
            overview.project_model_overrides = None;
        }
        if !state
            .runtime
            .as_deref()
            .is_some_and(|active| std::ptr::eq(active, runtime.as_ref()))
        {
            overview.compaction = None;
            overview.project_model_overrides = None;
            overview.lsp_navigation = None;
            overview.lsp_navigation_workspace = None;
            overview.lsp_navigation_blocked = None;
            overview.lsp_navigation_locked = None;
            overview.language_servers = None;
            overview.openai_decisions_workspace = None;
            overview.google_decisions_workspace = None;
            return;
        }
        mcp_auth_review::issue(
            &mut state,
            runtime,
            self.review_window.load(Ordering::Acquire),
            raw,
            &mut overview.mcp_servers,
        );
        mcp_skills::issue(
            &mut state.mcp_skill_reviews,
            runtime,
            self.review_window.load(Ordering::Acquire),
            raw,
            &mut overview.mcp_servers,
        );
        if !state.retired && document == self.review_window.load(Ordering::Acquire) {
            overview.provider_profiles =
                account_settings::issue(&mut state.profile_review, runtime, document, profiles);
        }
        overview.new_chat_agent = default_agent::issue(
            &mut state.primary_review,
            runtime,
            self.review_window.load(Ordering::Acquire),
            raw,
        );
        overview.permission_revision = permission_settings::issue(
            &mut state.permission_review,
            runtime,
            self.review_window.load(Ordering::Acquire),
            raw,
        );
        if let (Some(summary), Some(policy)) = (&mut overview.compaction, context_policy(&state)) {
            summary.window = policy.working_window.or_else(|| {
                state
                    .runner
                    .as_ref()
                    .map(|runner| runner.config().model.input_window())
                    .filter(|n| *n != 0)
            });
            summary.trigger_tokens = policy.trigger_tokens;
        }
        for server in &mut overview.mcp_servers {
            if let Some(status) = state.mcp_auth_overrides.get(&server.name) {
                server.auth = status.state;
                server.auth_message = status.message.clone();
            }
        }
    }

    /// Settings overview (T6.3): the global config path, the eight permission
    /// actions' effective **global** settings and the read-only global MCP
    /// server list. Project `opencode.toml` MCP entries are never read here and
    /// MCP env/header secrets are never included.
    pub async fn settings_overview(&self) -> Result<SettingsOverview, String> {
        let runtime = self.require_runtime().await?;
        self.settings_for_runtime(&runtime).await
    }

    async fn settings_for_runtime(
        &self,
        runtime: &Arc<Runtime>,
    ) -> Result<SettingsOverview, String> {
        let raw = read_global_config(&runtime.loaded.paths.global_config)?;
        let mut overview = overview_with_custom_agents(runtime, &raw);
        self.apply_live_settings(runtime, &raw, &mut overview).await;
        Ok(overview)
    }

    /// T107: Settings → Secrets overview for the **active** workspace:
    /// global and project metadata only (name, scope, `updated_at`). No value,
    /// length or hash ever crosses IPC; the store is read fresh from disk so a
    /// rotation made elsewhere (for example by the CLI) is reflected.
    pub async fn list_env_secrets(&self) -> Result<EnvSecretsOverview, String> {
        let runtime = self.require_runtime().await?;
        let store = EnvSecretStore::from_paths(&runtime.loaded.paths);
        env_secrets_overview(&store, &runtime.workspace_root)
    }

    /// T107: create or rotate one env secret for the active workspace.
    ///
    /// * `scope` is `project` (default in the UI; keyed by the canonical
    ///   active workspace) or `global` (shared by every workspace).
    /// * `workspace_path`, when provided, is only an active-workspace guard:
    ///   it must canonicalize to the workspace the host is currently
    ///   displaying, so the UI can never write project secrets for an
    ///   arbitrary path. Omit/`null` uses the active workspace.
    /// * The value is write-only: validated (`[A-Z][A-Z0-9_]{0,63}` name,
    ///   reserved names refused, non-empty ≤16 KiB, no NUL) and written
    ///   atomically to the `0600` store; it is never logged, returned or
    ///   included in an error. Resolves with refreshed metadata.
    /// * Allowed while turns run; the next shell spawn / tool call resolves
    ///   the store fresh, so no runtime rebuild is needed. Refused only while
    ///   a workspace transition is in flight.
    pub async fn set_env_secret(
        &self,
        input: EnvSecretInputDto,
    ) -> Result<EnvSecretsOverview, String> {
        let runtime = self.require_runtime().await?;
        self.ensure_env_secret_editable().await?;
        let scope = env_secret_scope(&input.scope)?;
        let workspace = env_secret_active_workspace(&runtime, input.workspace_path.as_deref())?;
        let store = EnvSecretStore::from_paths(&runtime.loaded.paths);
        let name = input.name;
        let value = input.value;
        let save_store = store.clone();
        let save_workspace = workspace.clone();
        tokio::task::spawn_blocking(move || save_store.set(&save_workspace, &name, &value, scope))
            .await
            .map_err(|error| format!("could not save the env secret: {error}"))?
            .map_err(|error| error.to_string())?;
        env_secrets_overview(&store, &runtime.workspace_root)
    }

    /// T107: remove one env secret from the active workspace's project scope
    /// or from the global scope, resolving with refreshed metadata. `scope`
    /// is `project` or `global`; `workspace_path` is the same optional
    /// active-workspace guard as [`Self::set_env_secret`]. Removing a missing
    /// name is an idempotent success (the refreshed list is the truth).
    /// Allowed while turns run; refused only during a workspace transition.
    pub async fn remove_env_secret(
        &self,
        name: &str,
        scope: &str,
        workspace_path: Option<&str>,
    ) -> Result<EnvSecretsOverview, String> {
        let runtime = self.require_runtime().await?;
        self.ensure_env_secret_editable().await?;
        let scope = env_secret_scope(scope)?;
        let workspace = env_secret_active_workspace(&runtime, workspace_path)?;
        let store = EnvSecretStore::from_paths(&runtime.loaded.paths);
        let name = name.to_owned();
        let remove_store = store.clone();
        let remove_workspace = workspace.clone();
        tokio::task::spawn_blocking(move || remove_store.remove(&remove_workspace, &name, scope))
            .await
            .map_err(|error| format!("could not remove the env secret: {error}"))?
            .map_err(|error| error.to_string())?;
        env_secrets_overview(&store, &runtime.workspace_root)
    }

    /// T107: env-secret edits are allowed while turns run, but not while a
    /// workspace switch/display transition is in flight (mirrors the custom
    /// skill/agent manager guard).
    async fn ensure_env_secret_editable(&self) -> Result<(), String> {
        let state = self.inner.lock().await;
        if state.retired {
            return Err(state.unavailable_error());
        }
        if state.transitioning || state.display_switching {
            return Err(
                "another workspace operation is in progress; try again in a moment".to_owned(),
            );
        }
        Ok(())
    }

    /// Set the dedicated title-generation model (T19).
    ///
    /// `model` is a catalog model id, or `None` (also blank) for **Automatic**
    /// (the explore/subagent model, else the chat model). The id must resolve
    /// against the live catalog (model and provider); unknown ids are clean
    /// errors and nothing changes. A model whose provider has no key yet is
    /// still persisted — the runtime then falls back to Automatic titling until
    /// the provider is connected.
    ///
    /// The choice is written to the global config (`title_model`) before the
    /// runtime is rebuilt for the same workspace/model/mode, so the active
    /// session's runner picks it up immediately and the next launch uses it.
    /// The active session, transcript, main chat model/mode and every other
    /// config key are preserved; a running turn is refused cleanly; a failed
    /// rebuild restores the previous config text and keeps the old runtime.
    pub async fn set_title_model(&self, model: Option<&str>) -> Result<SettingsOverview, String> {
        let requested = match model.map(str::trim) {
            Some(value) if !value.is_empty() => Some(value.to_owned()),
            _ => None,
        };
        {
            let state = self.inner.lock().await;
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            if state.busy {
                return Err(
                    "Cannot change the title-generation model while a turn is running; wait for it to finish or stop it first."
                        .to_owned(),
                );
            }
            let raw = read_global_config(&runtime.loaded.paths.global_config)?;
            if title_model_setting(&raw) == requested {
                drop(state);
                let mut overview = overview_with_custom_agents(&runtime, &raw);
                self.apply_live_settings(&runtime, &raw, &mut overview)
                    .await;
                return Ok(overview);
            }
        }
        self.begin_transition().await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            // Validate against the live catalog before writing anything.
            if let Some(model_id) = requested.as_deref() {
                runtime.loaded.resolve_model(model_id).map_err(|error| {
                    format!(
                        "unknown title-generation model `{model_id}`: {error}. Choose a model from the catalog or Automatic."
                    )
                })?;
            }
            let paths = runtime.loaded.paths.clone();
            let (previous_text,mut raw)=read_global_config_with_source(&paths.global_config)?;
            apply_title_model(&mut raw, requested.as_deref())?;
            let serialized = serialize_global_config(&raw)?;
            commit_preference_change(&paths.global_config,previous_text.as_deref(),Some(&serialized))?;
            let mode = self.inner.lock().await.mode;
            let model_id = runtime.model.id.clone();
            let new_runtime =
                match build_runtime(
                    &self.options,
                    &runtime.workspace_root,
                    Some(model_id),
                    mode,
                    self.shared_repository(),
                    self.shared_snapshot_for(&runtime.workspace_root),
                )
                    .await
                {
                    Ok(new_runtime) => new_runtime,
                    Err(error) => {
                        let _ =
                            commit_preference_change(&paths.global_config,Some(&serialized),previous_text.as_deref());
                        return Err(format!(
                            "failed to apply the title-generation model: {error}"
                        ));
                    }
                };
            let (new_runtime, new_bridge) = self.adopt_display_runtime(new_runtime);
            let (old_runtime, old_bridge) = {
                let mut state = self.inner.lock().await;
                if state.retired {
                    drop(state);
                    retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                    let _ = commit_preference_change(&paths.global_config,Some(&serialized),previous_text.as_deref());
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                let old_runtime = state.replace_runtime(Arc::clone(&new_runtime));
                let old_bridge = state.bridge.replace(new_bridge);
                if let Some(session) = state.session.clone() {
                    // T65: preserve the selected primary agent across every
                    // runtime rebuild (settings, permissions, MCP, reasoning…).
                    let runner = build_runner(&new_runtime, &session, &state.agent, state.mode);
                    state.runner = Some(Arc::new(runner));
                } else {
                    state.runner = None;
                }
                state.busy = false;
                (old_runtime, old_bridge)
            };
            retire_runtime(old_bridge, old_runtime).await;
            Ok(())
        }
        .await;
        self.end_transition().await;
        result?;
        self.settings_overview().await
    }

    /// Set the model used by Explore subagents (T41).
    ///
    /// `model` is a catalog model id, or `None` (also blank) for **Automatic**
    /// (follow the selected chat model). The id must resolve against the live
    /// catalog (model and provider); unknown ids are clean errors and nothing
    /// changes. A model whose provider has no key yet is still persisted — the
    /// runtime then logs a warning and falls back to Automatic (the chat model)
    /// until the provider is connected, exactly like `title_model`.
    ///
    /// The choice is written to the global config as `[agents.explore] model`
    /// (preserving every other `[agents.*]` key, other `[agents.explore]` keys
    /// and all unrelated config) before the runtime is rebuilt for the same
    /// workspace/model/mode, so the active session's runner picks it up
    /// immediately and the next launch uses it. A project `opencode.toml`
    /// `[agents.explore] model` still overrides the global value at runtime,
    /// while the overview reports the global preference. The active session,
    /// transcript, main chat model/mode and reasoning variant are preserved; a
    /// running turn is refused cleanly; a failed rebuild restores the previous
    /// config text and keeps the old runtime.
    pub async fn set_subagent_model(
        &self,
        model: Option<&str>,
    ) -> Result<SettingsOverview, String> {
        let requested = match model.map(str::trim) {
            Some(value) if !value.is_empty() => Some(validate_subagent_model(value)?),
            _ => None,
        };
        self.mutate_live_config(
            "Cannot change the subagent model while a turn is running; wait for it to finish or stop it first.",
            "subagent model",
            move |runtime, table| {
                if subagent_model_setting(table) == requested {
                    return Ok(false);
                }
                if let Some(model_id) = requested.as_deref() {
                    runtime.loaded.resolve_model(model_id).map_err(|error| {
                        format!(
                            "unknown subagent model `{model_id}`: {error}. Choose a model from the catalog or Automatic."
                        )
                    })?;
                }
                apply_subagent_model(table, requested.as_deref())?;
                Ok(true)
            },
        )
        .await
    }

    /// Set the model used by the write-capable General subagent (T47).
    ///
    /// `model` is a catalog model id, or `None` (also blank) for **Automatic**
    /// (follow the selected chat model). The id must resolve against the live
    /// catalog (model and provider); unknown ids are clean errors and nothing
    /// changes. A model whose provider has no key yet is still persisted — the
    /// runtime then logs a warning and falls back to the chat model until the
    /// provider is connected, exactly like `[agents.explore]`/`title_model`.
    ///
    /// The choice is written to the global config as `[agents.general] model`
    /// (preserving every other `[agents.*]` key, other `[agents.general]` keys
    /// and all unrelated config) before the runtime is rebuilt for the same
    /// workspace/model/mode, so the active session's runner picks it up
    /// immediately and the next launch uses it. A project `opencode.toml`
    /// `[agents.general] model` still overrides the global value at runtime,
    /// while the overview reports the global preference. The active session,
    /// transcript, main chat model/mode and reasoning variant are preserved; a
    /// running turn is refused cleanly; a failed rebuild restores the previous
    /// config text and keeps the old runtime. Explore, title generation,
    /// compaction and the main turn are unaffected.
    pub async fn set_general_model(&self, model: Option<&str>) -> Result<SettingsOverview, String> {
        let requested = match model.map(str::trim) {
            Some(value) if !value.is_empty() => Some(validate_general_model(value)?),
            _ => None,
        };
        self.mutate_live_config(
            "Cannot change the general subagent model while a turn is running; wait for it to finish or stop it first.",
            "general subagent model",
            move |runtime, table| {
                if general_model_setting(table) == requested {
                    return Ok(false);
                }
                if let Some(model_id) = requested.as_deref() {
                    runtime.loaded.resolve_model(model_id).map_err(|error| {
                        format!(
                            "unknown general subagent model `{model_id}`: {error}. Choose a model from the catalog or Automatic."
                        )
                    })?;
                }
                apply_general_model(table, requested.as_deref())?;
                Ok(true)
            },
        )
        .await
    }

    /// Apply one MCP server config edit to the global config and the live runtime.
    ///
    /// `mutate` validates and edits the parsed global config table, returning
    /// `true` when it changed (or `false` for a no-op). The same guards as
    /// [`AppRuntime::set_permission`] apply: a running turn is refused cleanly,
    /// only the global config file is touched, the runtime is rebuilt/adopted
    /// for the same workspace/model/mode with the active session, transcript,
    /// model and reasoning variant preserved, and a failed rebuild restores the
    /// previous config text and keeps the old runtime.
    ///
    /// Returns the refreshed [`SettingsOverview`].
    async fn mutate_mcp_config<F>(&self, mutate: F) -> Result<SettingsOverview, String>
    where
        F: Fn(&mut toml::Table) -> Result<bool, String>,
    {
        self.mutate_live_config(
            "Cannot change MCP servers while a turn is running; wait for it to finish or stop it first.",
            "MCP server change",
            |_, table| mutate(table),
        )
        .await
    }

    /// Access is tied to the displayed workspace and root conversation, even
    /// when a different session owns an in-flight turn.
    pub(crate) async fn displayed_artifacts(
        &self,
        id: Uuid,
        workspace: &str,
    ) -> Result<opencode_tools::artifact::ArtifactStore, String> {
        let state = self.inner.lock().await;
        if state.retired
            || state.transitioning
            || state.display_switching
            || state.pending_new_session
        {
            return Err("Select an existing chat first.".into());
        }
        let runtime = state
            .runtime
            .as_ref()
            .ok_or_else(|| state.unavailable_error())?;
        let session = state.session.as_ref().ok_or("Select a chat first.")?;
        if session.id != id
            || session.workspace_path != workspace
            || runtime.workspace_key != workspace
        {
            return Err("The active chat changed. Try again.".into());
        }
        require_primary(Some(session))?;
        Ok(runtime.artifact_store())
    }

    /// Only the user's global preference can enable model artifact creation.
    pub async fn set_local_artifacts(&self, enabled: bool) -> Result<SettingsOverview, String> {
        self.mutate_live_config(
            "Finish the current turn before changing chat artifacts.",
            "chat artifact preference",
            |_, table| {
                if table
                    .get("local_artifacts")
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(false)
                    == enabled
                {
                    return Ok(false);
                }
                table.insert("local_artifacts".to_owned(), toml::Value::Boolean(enabled));
                Ok(true)
            },
        )
        .await
    }

    /// Legacy clients have no workspace argument. Capture the current project
    /// before entering the same scoped edit used by the workbench.
    pub async fn set_openai_decisions(&self, enabled: bool) -> Result<SettingsOverview, String> {
        let runtime = self
            .require_runtime()
            .await
            .map_err(|_| "The project changed. Reopen Settings and try again.".to_owned())?;
        self.set_local_feature(
            &runtime.workspace_key,
            LocalFeature::OpenAiDecisions,
            enabled,
        )
        .await
    }

    /// An explicit global choice in the main workbench. A project may
    /// narrow it on reload. Never restart a provider during another turn.
    pub(crate) async fn set_local_feature(
        &self,
        workspace_path: &str,
        feature: LocalFeature,
        enabled: bool,
    ) -> Result<SettingsOverview, String> {
        const BUSY: &str = "Finish running chats before changing this setting.";
        const FAILED: &str = "Could not apply this setting. Check the global config and try again.";
        let runtime = {
            let mut state = self.inner.lock().await;
            if !state.idle_for_maintenance() || state.aside.is_some() {
                return Err(BUSY.to_owned());
            }
            let runtime = state.runtime.clone().ok_or_else(|| FAILED.to_owned())?;
            if workspace_path != runtime.workspace_key {
                return Err("The project changed. Reopen Settings and try again.".to_owned());
            }
            Self::claim_idle_transition(&mut state, &[], BUSY)?;
            runtime
        };
        let result: Result<(), String> = async {
            let path = &runtime.loaded.paths.global_config;
            let previous = match std::fs::read_to_string(path) {
                Ok(text) => Some(text),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => return Err(FAILED.to_owned()),
            };
            let next = feature.edit(previous.as_deref().unwrap_or_default(), enabled)?;
            if next.is_none() {
                let loaded = &runtime.loaded.config;
                let current = if feature.is_classification() {
                    // Both choices came from one policy snapshot. An unchanged
                    // switch must still retire a stale consent or project veto.
                    let fresh =
                        load_config(&runtime.loaded.paths).map_err(|_| FAILED.to_owned())?;
                    fresh.openai_decisions == loaded.openai_decisions
                        && fresh.google_decisions == loaded.google_decisions
                } else if matches!(feature, LocalFeature::AnthropicThinkingUpdates) {
                    // A repeated save can observe a new project veto or an
                    // edited title fallback even when the global value matches.
                    let fresh =
                        load_config(&runtime.loaded.paths).map_err(|_| FAILED.to_owned())?;
                    fresh.anthropic_thinking_updates == loaded.anthropic_thinking_updates
                        && fresh.anthropic_thinking_titles == loaded.anthropic_thinking_titles
                } else {
                    feature.effective(loaded) == enabled
                };
                if current {
                    return Ok(());
                }
            }
            // Reload a stale runtime even if an external edit already saved
            // the requested value. Do not surface config text in IPC errors.
            Box::pin(self.rebuild_with_config(
                &runtime,
                previous.as_deref(),
                next.as_deref(),
                "local preference",
            ))
            .await
            .map_err(|_| FAILED.to_owned())
        }
        .await;
        self.end_transition().await;
        result?;
        let active = self
            .require_runtime()
            .await
            .map_err(|_| FAILED.to_owned())?;
        let overview = self
            .settings_for_runtime(&active)
            .await
            .map_err(|_| FAILED.to_owned())?;
        if matches!(feature, LocalFeature::AnthropicThinkingUpdates) {
            let live = self
                .require_runtime()
                .await
                .map_err(|_| FAILED.to_owned())?;
            if active.workspace_key != workspace_path
                || overview.anthropic_thinking_updates != enabled
                || !Arc::ptr_eq(&active, &live)
            {
                return Err(
                    "The project or setting changed. Reopen Settings and try again.".to_owned(),
                );
            }
        }
        if feature.is_classification() {
            if overview.openai_decisions_workspace.as_deref() != Some(workspace_path)
                || overview.google_decisions_workspace.as_deref() != Some(workspace_path)
            {
                return Err("The project changed. Reopen Settings and try again.".to_owned());
            }
            let saved = match feature {
                LocalFeature::OpenAiDecisions => overview.openai_decisions,
                _ => overview.google_decisions,
            };
            if saved != enabled {
                return Err(
                    "The classification setting changed. Reopen Settings and try again.".to_owned(),
                );
            }
        }
        Ok(overview)
    }

    /// A global opt-in only enables requests. Each action still needs consent.
    pub async fn set_session_control(&self, enabled: bool) -> Result<SettingsOverview, String> {
        self.mutate_live_config(
            "Finish running turns before changing chat handoffs.",
            "chat handoff preference",
            |runtime, table| {
                let saved =
                    table.get("session_control").and_then(toml::Value::as_bool) == Some(true);
                // If the file changed externally, disabling must still retire
                // an enabled runtime even when the saved opt-in is already off.
                if saved == enabled && (enabled || !runtime.loaded.config.session_control) {
                    return Ok(false);
                }
                table.insert("session_control".to_owned(), toml::Value::Boolean(enabled));
                Ok(true)
            },
        )
        .await
    }

    /// One user-requested executable lookup. Never run a formatter as a
    /// probe or hold the state lock across filesystem operations.
    pub async fn formatter_status(
        &self,
        workspace_path: &str,
    ) -> Result<crate::dto::FormatterStatus, String> {
        use crate::dto::{FormatterPresence, FormatterStatus};
        const STALE: &str = "The workspace or its settings changed. Check again.";
        const UNAVAILABLE: &str = "Could not check formatters. Try again.";
        let runtime = self.require_runtime().await?;
        if runtime.workspace_key != workspace_path {
            return Err(STALE.to_owned());
        }
        let root = runtime.workspace_root.clone();
        let settings = &runtime.loaded.config.formatters;
        let total = settings.len();
        let rules = settings
            .iter()
            .take(128)
            .map(|rule| {
                (
                    rule.command.first().cloned(),
                    FormatterPresence {
                        name: rule.name.clone(),
                        extensions: rule.extensions.iter().take(48).cloned().collect(),
                        extension_count: rule.extensions.len(),
                        found: false,
                    },
                )
            })
            .collect::<Vec<_>>();
        let probe = tokio::task::spawn_blocking(move || {
            let search = opencode_tools::formatter::FormatterSearch::new(&root)?;
            let entries = rules
                .into_iter()
                .map(|(command, mut entry)| {
                    entry.found = command.is_some_and(|name| search.available(&name));
                    entry
                })
                .collect();
            Some(FormatterStatus { total, entries })
        });
        let result = tokio::time::timeout(std::time::Duration::from_secs(8), probe)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .ok_or_else(|| UNAVAILABLE.to_owned())?;
        if !Arc::ptr_eq(&runtime, &self.require_runtime().await?) {
            return Err(STALE.to_owned());
        }
        Ok(result)
    }

    /// Toggle the global post-edit formatter selection without discarding
    /// custom entries. A project may opt out but cannot enable a program.
    pub async fn set_format_on_edit(&self, enabled: bool) -> Result<SettingsOverview, String> {
        self.mutate_live_config(
            "Finish the current turn before changing formatting.",
            "formatting preference",
            |_, table| {
                if opencode_integrations::config::format_on_edit_setting(table) == enabled {
                    return Ok(false);
                }
                opencode_integrations::config::apply_format_on_edit(table, enabled);
                Ok(true)
            },
        )
        .await
    }

    /// Shared guarded global-config write + live runtime rebuild used by
    /// permission pattern-rule edits, MCP server mutations, the title model,
    /// the Explore subagent model and the General subagent model (T47).
    ///
    /// `busy_message` is the clean refusal while a turn is running;
    /// `change_label` names the change in rebuild-failure messages
    /// (`failed to apply the {change_label}: …`). `mutate` receives the live
    /// runtime (so it can validate against the loaded catalog) and the parsed
    /// global table; it returns `false` for a no-op (no write, no rebuild).
    /// Every other config key, the active session/transcript/model/mode and
    /// project config are preserved; a failed rebuild restores the previous
    /// config text and keeps the old runtime.
    async fn mutate_live_config<F>(
        &self,
        busy_message: &str,
        change_label: &str,
        mutate: F,
    ) -> Result<SettingsOverview, String>
    where
        F: Fn(&Runtime, &mut toml::Table) -> Result<bool, String>,
    {
        {
            let state = self.inner.lock().await;
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            if state.busy {
                return Err(busy_message.to_owned());
            }
            let mut raw = read_global_config(&runtime.loaded.paths.global_config)?;
            if !mutate(&runtime, &mut raw)? {
                drop(state);
                let mut overview = overview_with_custom_agents(&runtime, &raw);
                self.apply_live_settings(&runtime, &raw, &mut overview)
                    .await;
                return Ok(overview);
            }
        }
        // A turn may have started after validation. Recheck idle status under
        // the transition lock so a settings save never cancels that new turn.
        self.begin_scoped_idle_transition(&[], busy_message).await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let paths = runtime.loaded.paths.clone();
            let (previous_text, mut raw) = read_global_config_with_source(&paths.global_config)?;
            if !mutate(&runtime, &mut raw)? {
                return Ok(());
            }
            let serialized = serialize_global_config(&raw)?;
            Box::pin(self.rebuild_with_config(
                &runtime,
                previous_text.as_deref(),
                Some(&serialized),
                change_label,
            ))
            .await
        }
        .await;
        self.end_transition().await;
        result?;
        self.settings_overview().await
    }

    /// Keep this future boxed at the two commit sites. Runtime startup
    /// holds the provider and tools across awaits. Inlining that state in
    /// every settings command exhausted the Windows stack during repeated
    /// live changes. No-op and refused changes should not allocate it.
    ///
    /// Called with the idle transition held. Preserve the selected chat,
    /// model and agent, and restore the previous config if startup fails.
    async fn rebuild_with_config(
        &self,
        runtime: &Runtime,
        previous_text: Option<&str>,
        serialized: Option<&str>,
        change_label: &str,
    ) -> Result<(), String> {
        let path = &runtime.loaded.paths.global_config;
        if let Some(text) = serialized {
            commit_preference_change(path, previous_text, Some(text))?;
        }
        let rollback = || {
            // Recheck the written bytes while holding the same lock used by terminal saves.
            if let Some(saved) = serialized {
                let _ = commit_preference_change(path, Some(saved), previous_text);
            }
        };
        let mode = self.inner.lock().await.mode;
        let model_id = runtime.model.id.clone();
        let new_runtime = match build_runtime(
            &self.options,
            &runtime.workspace_root,
            Some(model_id),
            mode,
            self.shared_repository(),
            self.shared_snapshot_for(&runtime.workspace_root),
        )
        .await
        {
            Ok(new_runtime) => new_runtime,
            Err(error) => {
                rollback();
                return Err(format!("failed to apply the {change_label}: {error}"));
            }
        };
        let result = self
            .install_settings_runtime(runtime, new_runtime, None)
            .await;
        if result.is_err() {
            rollback();
        }
        result
    }

    /// A settings change can rebuild the live provider without owning any
    /// of the current chat's state. Check ownership again after startup.
    async fn install_settings_runtime(
        &self,
        prior: &Runtime,
        new_runtime: Runtime,
        document: Option<u64>,
    ) -> Result<(), String> {
        let (new_runtime, new_bridge) = self.adopt_display_runtime(new_runtime);
        let (old_runtime, old_bridge) = {
            let mut state = self.inner.lock().await;
            if state.retired
                || !state
                    .runtime
                    .as_deref()
                    .is_some_and(|current| std::ptr::eq(current, prior))
                || document
                    .is_some_and(|expected| self.review_window.load(Ordering::Acquire) != expected)
            {
                drop(state);
                retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                return Err("The current workspace changed during the settings update.".to_owned());
            }
            let old_runtime = state.replace_runtime(Arc::clone(&new_runtime));
            let old_bridge = state.bridge.replace(new_bridge);
            if let Some(session) = state.session.clone() {
                // T65: preserve the selected primary agent across every
                // runtime rebuild (settings, permissions, MCP, reasoning…).
                let runner = build_runner(&new_runtime, &session, &state.agent, state.mode);
                state.runner = Some(Arc::new(runner));
            } else {
                state.runner = None;
            }
            // Release reviews and view leases belonging to the retired display runtime.
            state.sync_running_summary();
            (old_runtime, old_bridge)
        };
        retire_runtime(old_bridge, old_runtime).await;
        Ok(())
    }

    /// Add or edit one global MCP server (T13).
    ///
    /// Validates the form input, writes only `[mcp.servers.<name>]` in the
    /// global config (every other key preserved), rebuilds/adopts the runtime
    /// so the new or changed server's tools are live immediately, and returns
    /// the refreshed overview. Blank env/header values keep stored secrets;
    /// `remove_env_keys` / `remove_header_keys` drop entries explicitly. A
    /// running turn is refused cleanly; a failed rebuild restores the previous
    /// config and keeps the old runtime. Project config is never touched.
    pub async fn upsert_mcp_server(
        &self,
        input: McpServerInput,
    ) -> Result<SettingsOverview, String> {
        let name = input.name.trim().to_owned();
        // T67: switching to stdio or explicitly setting `oauth = false` drops
        // the stored credentials (they can never be used again); disabling a
        // server keeps them, and an ordinary edit preserves them.
        let forget_tokens = input.oauth.as_ref().is_some_and(|oauth| oauth.disabled)
            || input.transport.trim().eq_ignore_ascii_case("stdio");
        let cleanup = if forget_tokens {
            let state = self.inner.lock().await;
            Some(McpSignOut::capture(&state, &name)?)
        } else {
            None
        };
        let overview = self
            .mutate_mcp_config(|table| {
                apply_mcp_server(table, &input)?;
                Ok(true)
            })
            .await?;
        if let Some(review) = cleanup {
            self.forget_mcp_auth(review).await;
            return self.settings_overview().await;
        }
        Ok(overview)
    }

    /// Remove only `[mcp.servers.<name>]` from the global config and rebuild the
    /// runtime so the server's tools disappear without restarting the app.
    ///
    /// T67 cleanup: deleting a server also deletes its stored OAuth tokens and
    /// client registration from the `0600` token file (a future server with the
    /// same name starts clean). Disabling a server keeps the tokens so
    /// re-enabling it reconnects without another sign-in.
    pub async fn delete_mcp_server(&self, name: &str) -> Result<SettingsOverview, String> {
        let name = name.trim().to_owned();
        let cleanup = {
            let state = self.inner.lock().await;
            McpSignOut::capture(&state, &name)?
        };
        let overview = self
            .mutate_mcp_config(|table| {
                remove_mcp_server(table, &name)?;
                Ok(true)
            })
            .await?;
        self.forget_mcp_auth(cleanup).await;
        Ok(overview)
    }

    // -----------------------------------------------------------------------
    // MCP OAuth sign-in / sign-out / status (T67)
    // -----------------------------------------------------------------------

    /// The server change already committed. Never undo it or clear a newer
    /// sign-in if the subsequent best-effort credential cleanup fails.
    async fn forget_mcp_auth(&self, review: McpSignOut) {
        {
            let mut state = self.inner.lock().await;
            if !review.invalidate(&mut state) {
                return;
            }
        }
        if let Err(error) = review.revoke(None).await {
            tracing::warn!(
                target: "truongcode::mcp_auth",
                error = %error,
                "could not remove stored OAuth tokens after updating MCP servers"
            );
        }
    }

    /// T67: the configured MCP server, or a clean "not found" error.
    async fn mcp_server_config(&self, name: &str) -> Result<McpServerConfig, String> {
        let runtime = self.require_runtime().await?;
        runtime
            .loaded
            .config
            .mcp_servers
            .get(name)
            .cloned()
            .ok_or_else(|| {
                format!(
                    "MCP server `{name}` was not found in the global config; refresh the list and try again."
                )
            })
    }

    /// T67: validate that a server can use interactive OAuth sign-in.
    fn validate_oauth_server(name: &str, config: &McpServerConfig) -> Result<(), String> {
        if config.transport != McpTransport::StreamableHttp {
            return Err(format!(
                "MCP server `{name}` is a stdio server; OAuth sign-in only applies to HTTP servers."
            ));
        }
        if !config.oauth_enabled() {
            return Err(format!(
                "OAuth is disabled for MCP server `{name}` (`oauth = false` in the global config). Remove that setting or set `oauth = true` to sign in."
            ));
        }
        if !config.enabled {
            return Err(format!("Enable MCP server `{name}` before signing in."));
        }
        if config
            .url
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
        {
            return Err(format!("MCP server `{name}` has no URL configured."));
        }
        Ok(())
    }

    /// T67: current OAuth auth state for one configured MCP server. Never
    /// returns tokens or client secrets — only `{auth, auth_message}`.
    pub async fn mcp_auth_status(&self, server: &str) -> Result<McpAuthStatusDto, String> {
        let name = server.trim();
        if name.is_empty() {
            return Err("Choose an MCP server.".to_owned());
        }
        let runtime = self.require_runtime().await?;
        if !runtime.loaded.config.mcp_servers.contains_key(name) {
            return Err(format!(
                "MCP server `{name}` was not found in the global config; refresh the list and try again."
            ));
        }
        let status = {
            let state = self.inner.lock().await;
            state
                .mcp_auth_overrides
                .get(name)
                .cloned()
                .unwrap_or_else(|| runtime.mcp.auth_status(name))
        };
        Ok(auth_status_dto(status))
    }

    /// T67: start the interactive OAuth sign-in for one remote MCP server.
    ///
    /// Validates the server (HTTP, OAuth not disabled, enabled), records
    /// `pending`, spawns the authorization-code + PKCE + loopback flow (which
    /// opens the system browser) and returns immediately with `{auth:
    /// "pending"}`. The flow task runs discovery / dynamic client registration
    /// / code exchange in the background; when it finishes it persists the
    /// `0600` tokens, reconnects the runtime so tools appear, and emits
    /// `mcp-auth-changed` (`authorized` or `error`). A second call while a flow
    /// is pending returns the pending status without starting another flow.
    /// Busy turns are refused cleanly (the sign-in would rebuild the runtime).
    pub async fn reviewed_mcp_oauth(
        self: &Arc<Self>,
        server: &str,
        revision: Option<&str>,
        retry: bool,
    ) -> Result<McpAuthStatusDto, String> {
        let name = server.trim().to_owned();
        if name.is_empty() {
            return Err("Choose an MCP server to sign in to.".to_owned());
        }
        let config = self.mcp_server_config(&name).await?;
        Self::validate_oauth_server(&name, &config)?;
        let pending = McpAuthStatus::pending(format!(
            "Waiting for browser sign-in for MCP server `{name}`…"
        ));
        let (mut review, store, previous) = {
            let mut state = self.inner.lock().await;
            if state.busy {
                return Err("Cannot sign in to MCP servers while a turn is running.".into());
            }
            let (mut review, store, previous) =
                mcp_auth_review::Review::take(self, &mut state, &name, revision)?;
            if state
                .runtime
                .as_ref()
                .and_then(|runtime| runtime.loaded.config.mcp_servers.get(&name))
                != Some(&config)
            {
                return Err(mcp_auth_review::CHANGED.into());
            }
            if let Some(existing) = state.mcp_auth_overrides.get(&name) {
                if existing.state == McpAuthState::Pending {
                    return Ok(auth_status_dto(existing.clone()));
                }
            }
            review.advance(&mut state);
            if !retry || previous.is_none() {
                state
                    .mcp_auth_overrides
                    .insert(name.clone(), pending.clone());
            }
            (review, store, previous)
        };
        if retry && previous.is_some() {
            // If reconnect discovers an expired account, review the new row
            // before starting a browser flow for that replacement runtime.
            self.reconnect_mcp_runtime(&mut review).await?;
            let status = {
                let state = self.inner.lock().await;
                review.check_account(self, &state)?;
                state
                    .runtime
                    .as_ref()
                    .ok_or(mcp_auth_review::CHANGED)?
                    .mcp
                    .auth_status(&name)
            };
            self.emit_mcp_auth(&name, &status);
            return Ok(auth_status_dto(status));
        }
        self.emit_mcp_auth(&name, &pending);
        let flow = McpOAuthFlow::new(
            name,
            config.url.clone().unwrap_or_default(),
            config.oauth_config().cloned(),
            store.clone(),
        )
        .with_protocol(config.protocol)
        .with_opener(review.opener(self));
        let runtime = Arc::clone(self);
        tokio::spawn(async move {
            runtime
                .complete_mcp_oauth(review, flow, store, previous)
                .await;
        });
        Ok(auth_status_dto(pending))
    }

    /// Recheck the reviewed registration under the owner lock before saving.
    /// The separate store comparison catches another writer across processes.
    async fn complete_mcp_oauth(
        self: Arc<Self>,
        mut review: mcp_auth_review::Review,
        flow: McpOAuthFlow,
        store: OAuthTokenStore,
        previous: Option<StoredServerAuth>,
    ) {
        let name = review.name.clone();
        let outcome = flow.run().await;
        let status = {
            let mut state = self.inner.lock().await;
            if !review.current(&self, &state) {
                return;
            }
            let result = if !mcp_auth_review::idle(&state) || review.check(&self, &state).is_err() {
                Err(mcp_auth_review::CHANGED.to_owned())
            } else {
                outcome
                    .map_err(|error| error.message().to_owned())
                    .and_then(|auth| {
                        review.after_write(Some(&auth))?;
                        store
                            .write_server_if_current(&name, previous.as_ref(), &auth)
                            .map_err(|error| error.message().to_owned())
                    })
            };
            let status = match result {
                Ok(()) => McpAuthStatus::authorized(),
                Err(error) => McpAuthStatus::error(error),
            };
            state
                .mcp_auth_overrides
                .insert(name.clone(), status.clone());
            status
        };
        let terminal = if status.state == McpAuthState::Authorized {
            let reconnected = self.reconnect_mcp_runtime(&mut review).await.is_ok();
            let mut state = self.inner.lock().await;
            if !review.current(&self, &state) {
                return;
            }
            // A different client can rotate this account after the save,
            // while the new connection is still being established. Never
            // report the fallback success for a different registration.
            if review.check_account(&self, &state).is_err() {
                state.mcp_auth_reviews.remove(&name);
                let changed = McpAuthStatus::error(mcp_auth_review::CHANGED.to_owned());
                state
                    .mcp_auth_overrides
                    .insert(name.clone(), changed.clone());
                changed
            } else if reconnected {
                let Some(runtime) = state.runtime.as_ref() else {
                    return;
                };
                runtime.mcp.auth_status(&name)
            } else {
                // The account was saved. Let the user retry connection later.
                status
            }
        } else {
            status
        };
        self.emit_mcp_auth(&name, &terminal);
    }

    /// T67: sign out of one remote MCP server.
    ///
    /// Increments the sign-in generation (a pending browser flow can no longer
    /// write tokens), deletes the server's entry from the `0600` token file
    /// (access token, refresh token, DCR client registration and discovery),
    /// first attempting a best-effort RFC 7009 revocation at the stored
    /// revocation endpoint (T87; the same entry is removed even when
    /// revocation is unavailable or fails),
    /// clears pending/error overrides, rebuilds the runtime so its tools
    /// disappear and the row flips to `needs_auth` (or `none` when the server
    /// does not require auth), and returns the refreshed overview. Busy turns
    /// are refused cleanly.
    pub async fn sign_out_mcp(
        &self,
        server: &str,
        revision: Option<&str>,
    ) -> Result<SettingsOverview, String> {
        let name = server.trim().to_owned();
        if name.is_empty() {
            return Err("Choose an MCP server to sign out of.".to_owned());
        }
        let config = self.mcp_server_config(&name).await?;
        if config.transport != McpTransport::StreamableHttp {
            return Err(format!(
                "MCP server `{name}` is a stdio server and has no OAuth sign-in."
            ));
        }
        let (review, mut owner) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.busy {
                return Err(
                    "Cannot sign out of MCP servers while a turn is running; wait for it to finish or stop it first."
                        .to_owned(),
                );
            }
            let (mut owner, store, previous) =
                mcp_auth_review::Review::take(self, &mut state, &name, revision)?;
            let review = McpSignOut::new(&state, &name, store, previous);
            owner.advance(&mut state);
            (review, owner)
        };
        review.revoke(Some((self, &owner))).await?;
        owner.after_write(None)?;
        self.reconnect_mcp_runtime(&mut owner).await?;
        self.settings_overview().await
    }

    /// T67: rebuild/adopt the live runtime without changing the config, so MCP
    /// servers reconnect with the current OAuth token store. Refuses while a
    /// turn is running before touching any state; preserves the active session,
    /// transcript, model, mode and reasoning effort; a failed build keeps the
    /// old runtime. Used after sign-in and sign-out.
    async fn reconnect_mcp_runtime(
        &self,
        review: &mut mcp_auth_review::Review,
    ) -> Result<(), String> {
        self.begin_checked_transition(|state| {
            if state.busy || state.pending_new_session || !state.pending_turns.is_empty() {
                return Err("Wait for active turns before reconnecting MCP servers.".into());
            }
            review.check_account(self, state)?;
            Ok(((), false))
        })
        .await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let mode = self.inner.lock().await.mode;
            let model_id = runtime.model.id.clone();
            let new_runtime = match build_runtime(
                &self.options,
                &runtime.workspace_root,
                Some(model_id),
                mode,
                self.shared_repository(),
                self.shared_snapshot_for(&runtime.workspace_root),
            )
            .await
            {
                Ok(new_runtime) => new_runtime,
                Err(_) => return Err("Could not reconnect MCP servers.".into()),
            };
            let (new_runtime, new_bridge) = self.adopt_display_runtime(new_runtime);
            let (old_runtime, old_bridge) = {
                let mut state = self.inner.lock().await;
                if review.check_account(self, &state).is_err()
                    || runtime.loaded.config.mcp_servers.get(&review.name)
                        != new_runtime.loaded.config.mcp_servers.get(&review.name)
                {
                    drop(state);
                    retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                    return Err(mcp_auth_review::CHANGED.into());
                }
                let old_runtime = state.replace_runtime(Arc::clone(&new_runtime));
                review.adopted(&new_runtime);
                let old_bridge = state.bridge.replace(new_bridge);
                if let Some(session) = state.session.clone() {
                    // T85: keep the selected primary agent (and its permission
                    // map) when the runtime is rebuilt for MCP reconnection.
                    let runner = build_runner(&new_runtime, &session, &state.agent, state.mode);
                    state.runner = Some(Arc::new(runner));
                } else {
                    state.runner = None;
                }
                state.busy = false;
                (old_runtime, old_bridge)
            };
            retire_runtime(old_bridge, old_runtime).await;
            Ok(())
        }
        .await;
        self.end_transition().await;
        result
    }

    /// T67: emit one `mcp-auth-changed` event (no-op without a sink).
    fn emit_mcp_auth(&self, server: &str, status: &McpAuthStatus) {
        let Some(sink) = &self.mcp_auth_sink else {
            return;
        };
        sink.changed(&McpAuthChangedEvent {
            server: server.to_owned(),
            auth: status.state,
            auth_message: status.message.clone(),
        });
    }

    /// Enable or disable one global MCP server (persisting `enabled` and leaving
    /// its connection config intact), then rebuild the runtime so its tools are
    /// added/removed live. Selecting the already-persisted state is a no-op
    /// overview with no rebuild. A running turn is refused cleanly.
    pub async fn set_mcp_server_enabled(
        &self,
        name: &str,
        enabled: bool,
    ) -> Result<SettingsOverview, String> {
        let name = name.trim().to_owned();
        self.mutate_mcp_config(|table| set_mcp_server_enabled(table, &name, enabled))
            .await
    }

    /// Change the reasoning-effort variant for the active model (T6.1).
    ///
    /// `effort` accepts the variant ids (`"default"`, `"minimal"`, `"low"`, `"medium"`,
    /// `"high"`, `"xhigh"`, `"max"`, `"persistent"`); `None` and `"default"` both mean the
    /// `Default` variant (no explicit effort sent to providers). The variant
    /// must be supported by the active model, otherwise a clean error is
    /// returned and nothing changes.
    ///
    /// Remember this chat's choice for its current primary agent and model.
    /// New chats use the last changed global preference. Explicit project
    /// settings take precedence and are never copied into a chat. Re-selecting
    /// an inherited variant pins it locally without rewriting global settings.
    /// A failed rebuild restores the previous preference and active runtime.
    pub async fn set_reasoning_effort(
        &self,
        effort: Option<&str>,
    ) -> Result<WorkspaceSnapshot, String> {
        self.set_reasoning_effort_for(effort, None).await
    }

    pub(crate) async fn set_reasoning_effort_for(
        &self,
        effort: Option<&str>,
        target: Option<EffortTarget>,
    ) -> Result<WorkspaceSnapshot, String> {
        self.select_effort(effort, target.map(Into::into)).await
    }

    pub(crate) async fn select_effort(
        &self,
        effort: Option<&str>,
        target: Option<PickerTarget>,
    ) -> Result<WorkspaceSnapshot, String> {
        let requested = parse_reasoning_effort_arg(effort)?;
        let (expected, review) = {
            let state = self.inner.lock().await;
            require_primary(state.session.as_ref())?;
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            // T65: validate against the effective model of the selected agent
            // (a custom primary's model override, else the chat model).
            let (effective_model, active_effort, _) =
                effective_model_view(&runtime, &state.agent, state.session.as_ref());
            let active_effort = state
                .draft_effort(&runtime)
                .map_or(active_effort, |draft| draft.effort);
            let current = EffortTarget::current(&state, &runtime, effective_model.id.clone());
            if state.retired
                || state.transitioning
                || state.display_switching
                || target
                    .as_ref()
                    .is_some_and(|owner| owner.check(&state, &runtime).is_err())
            {
                return Err(EFFORT_CHANGED.to_owned());
            }
            current.ensure_idle(&state)?;
            let review = target
                .as_ref()
                .map(|_| {
                    agent_model::Review::capture(
                        &runtime,
                        state.session.as_ref(),
                        Some(&state.agent),
                        &CommandOverrides::default(),
                    )
                })
                .transpose()?;
            if let Some(value) = requested {
                if !effective_model.reasoning_efforts().contains(&value) {
                    return Err(format!(
                        "reasoning effort `{}` is not supported by model `{}`",
                        value.as_str(),
                        effective_model.id
                    ));
                }
            }
            if active_effort == requested {
                // Older chats may still inherit the global default. A
                // deliberate selection pins it without rewriting the file.
                if let Some(session) = state
                    .session
                    .as_ref()
                    .filter(|_| !runtime.loaded.config.project_effort)
                {
                    runtime
                        .repository
                        .set_session_effort(session, &state.agent, &effective_model.id, requested)
                        .map_err(|error| {
                            format!("Could not save the chat's reasoning effort: {error}")
                        })?;
                }
                drop(state);
                return self.snapshot().await;
            }
            (current, review)
        };
        self.begin_scoped_idle_transition(&[], EFFORT_BUSY).await?;
        let mut rollback = None;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;

            let (mode, agent) = {
                let state = self.inner.lock().await;
                let model = runtime.effective_model_for_agent(&state.agent);
                if EffortTarget::current(&state, &runtime, model.id) != expected
                    || target.as_ref().is_some_and(|owner| owner.check(&state, &runtime).is_err())
                {
                    return Err(EFFORT_CHANGED.to_owned());
                }
                expected.ensure_idle(&state)?;
                (state.mode, state.agent.clone())
            };
            let model_id = runtime.model.id.clone();
            rollback = Some(
                ModelConfigEdit::save(&runtime.loaded.paths, None, requested)
                    .map_err(|error| format!("Could not save the reasoning variant: {error}"))?,
            );
            let new_runtime = build_runtime(
                &self.options,
                &runtime.workspace_root,
                Some(model_id),
                mode,
                self.shared_repository(),
                self.shared_snapshot_for(&runtime.workspace_root),
            )
            .await
            .map_err(|error| format!("failed to apply the reasoning variant: {error}"))?;
            let (model, applied, _) = effective_model_view(&new_runtime, &agent, None);
            if model.id != expected.model
                || applied != requested
                || new_runtime.loaded.config.reasoning_effort != requested
            {
                new_runtime.shutdown().await;
                return Err(format!(
                    "Reasoning effort `{}` could not be applied to model `{}`. Check the project settings in opencode.toml.",
                    requested.map_or("default", ReasoningEffort::as_str), model.id
                ));
            }
            let (new_runtime, new_bridge) = self.adopt_display_runtime(new_runtime);
            let (old_runtime, old_bridge) = {
                let mut state = self.inner.lock().await;
                if state.retired {
                    drop(state);
                    retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                if let Some(review) = &review {
                    // The rebuild rereads both the catalog and agent definitions.
                    // A matching model ID alone does not identify the same route.
                    if target.as_ref().is_none_or(|owner| owner.check_rebuild(&state, &runtime, &new_runtime).is_err())
                        || !review.confirm(
                            &new_runtime, state.session.as_ref(), Some(&agent), None, false,
                        ).is_ok_and(|selected| selected == agent)
                    {
                        drop(state);
                        retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                        return Err(EFFORT_CHANGED.to_owned());
                    }
                }
                if let Some(session) = state.session.as_ref()
                    .filter(|_| !new_runtime.loaded.config.project_effort)
                {
                    if let Err(error) = new_runtime.repository.set_session_effort(
                        session, &agent, &model.id, requested,
                    ) {
                        drop(state);
                        retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                        return Err(format!("Could not save the chat's reasoning effort: {error}"));
                    }
                }
                state.draft_effort = None;
                let old_runtime = state.replace_runtime(Arc::clone(&new_runtime));
                let old_bridge = state.bridge.replace(new_bridge);
                if let Some(session) = state.session.clone() {
                    // T65: preserve the selected primary agent across every
                    // runtime rebuild (settings, permissions, MCP, reasoning…).
                    let runner = build_runner(&new_runtime, &session, &state.agent, state.mode);
                    state.runner = Some(Arc::new(runner));
                } else {
                    state.runner = None;
                }
                state.busy = false;
                (old_runtime, old_bridge)
            };
            retire_runtime(old_bridge, old_runtime).await;
            Ok(())
        }
        .await;
        if result.is_err() {
            if let Some(edit) = rollback {
                edit.rollback();
            }
        }
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// T65: select the primary agent for the active chat (or keep a pending
    /// selection for the next chat created on send when no session exists yet).
    ///
    /// * `"build"` selects the default agentic Build agent and clears the
    ///   persisted selection; any custom primary agent name (`mode: primary` or
    ///   `mode: all`) selects that agent.
    /// * The selection is persisted per session in the `session_agents` sidecar
    ///   table and survives app restarts/session switches. It never modifies
    ///   `sessions.model_id`: a custom agent's `model` override is effective at
    ///   runtime only, and switching back to Build restores the session's own
    ///   chat model (reported as `model_id` in the returned snapshot).
    /// * Idle-only: while a turn runs the command refuses cleanly with
    ///   [`AGENT_BUSY_ERROR`] without cancelling, switching or changing
    ///   anything. Read-only Explore sessions refuse with
    ///   [`AGENT_EXPLORE_ERROR`].
    /// * Unknown ids, subagent-only definitions and empty ids are clean errors;
    ///   nothing is written on failure. A selected custom primary whose model
    ///   override is unavailable already fell back to Automatic at runtime
    ///   build (with a warning in `warnings`), so switching never blocks.
    pub async fn set_agent(&self, agent_id: &str) -> Result<WorkspaceSnapshot, String> {
        self.set_agent_for(agent_id, None).await
    }

    pub(crate) async fn set_agent_for(
        &self,
        agent_id: &str,
        target: Option<EffortTarget>,
    ) -> Result<WorkspaceSnapshot, String> {
        self.select_agent(agent_id, target.map(Into::into)).await
    }

    pub(crate) async fn select_agent(
        &self,
        agent_id: &str,
        target: Option<PickerTarget>,
    ) -> Result<WorkspaceSnapshot, String> {
        let agent_id = agent_id.trim();
        if agent_id.is_empty() {
            return Err("agent id cannot be empty".to_owned());
        }
        {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
            require_primary(state.session.as_ref())?;
            if state.busy && (target.is_none() || state.session.is_some()) {
                return Err(AGENT_BUSY_ERROR.to_owned());
            }
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            if let Some(expected) = &target {
                expected.check(&state, &runtime)?;
                expected
                    .owner
                    .ensure_idle(&state)
                    .map_err(|_| AGENT_BUSY_ERROR.to_owned())?;
            }
            state.check_display_owner(&runtime)?;
            // Validate before writing anything. Recheck even a known row:
            // credentials can change while the picker is open.
            let labels =
                (agent_id != DEFAULT_AGENT_ID).then(|| agent_labels::Labels::read(&runtime));
            if let Some(labels) = &labels {
                if !labels.public_choice(
                    agent_id,
                    runtime
                        .custom_primary_agent(agent_id)
                        .and_then(|row| row.definition.model.as_deref()),
                ) {
                    return Err("That agent is unavailable. Check your agent settings.".to_owned());
                }
            }
            if agent_id != DEFAULT_AGENT_ID && runtime.custom_primary_agent(agent_id).is_none() {
                if runtime
                    .custom_agents
                    .iter()
                    .any(|custom| custom.definition.name == agent_id)
                {
                    return Err(format!(
                        "Agent `{agent_id}` is a subagent and cannot be selected as the main chat agent."
                    ));
                }
                let mut available = vec![DEFAULT_AGENT_ID.to_owned()];
                if let Some(labels) = &labels {
                    available.extend(
                        primary_agent_options(&runtime, labels)
                            .into_iter()
                            .map(|row| row.name),
                    );
                }
                return Err(format!(
                    "Unknown agent `{agent_id}`. Available agents: {}.",
                    available.join(", ")
                ));
            }
            if state.mode == AgentMode::Explore
                || state
                    .session
                    .as_ref()
                    .is_some_and(|session| session.mode == AgentMode::Explore)
            {
                return Err(AGENT_EXPLORE_ERROR.to_owned());
            }
            agent_model::select(&runtime, agent_id)?;
            if state.agent == agent_id {
                drop(state);
                return self.snapshot().await;
            }
            state.goal_review = None;
            state.tree_owner = None;
            // No active session yet: keep the selection pending; `send_prompt`
            // persists it when it creates the session on demand.
            let Some(session) = state.session.clone() else {
                state.draft_effort = None;
                state.agent = agent_id.to_owned();
                drop(state);
                return self.snapshot().await;
            };
            let stored = if agent_id == DEFAULT_AGENT_ID {
                None
            } else {
                Some(agent_id)
            };
            // Persist first: a database failure leaves the current selection
            // and runner untouched.
            runtime
                .repository
                .select_session_agent(&session, &state.agent, stored)
                .map_err(|error| format!("failed to save the session agent: {error}"))?;
            let runner = build_runner(&runtime, &session, agent_id, state.mode);
            state.runner = Some(Arc::new(runner));
            state.agent = agent_id.to_owned();
            drop(state);
        }
        self.snapshot().await
    }

    /// Rebuild the runtime for another catalog model, keeping the workspace,
    /// SQLite DB, state root and active session.
    ///
    /// Cancels and waits for any active turn first. An unknown model or a
    /// failed rebuild leaves the previous runtime and session intact and
    /// returns the actionable error. On success the active session's
    /// `model_id` is updated and its runner is rebuilt for the new model.
    pub async fn set_model(&self, model_id: &str) -> Result<WorkspaceSnapshot, String> {
        self.set_model_with_preset(model_id, None).await
    }

    pub(crate) async fn set_model_with_preset(
        &self,
        model_id: &str,
        preset: Option<ModelPresetInput>,
    ) -> Result<WorkspaceSnapshot, String> {
        self.set_model_for(model_id, preset, None).await
    }

    /// Targeted selections never cancel a running turn or move to another
    /// primary. Validate both before a same-model return and after reserving
    /// the transition, before updating a preference on disk.
    pub(crate) async fn set_model_for(
        &self,
        model_id: &str,
        preset: Option<ModelPresetInput>,
        target: Option<EffortTarget>,
    ) -> Result<WorkspaceSnapshot, String> {
        self.select_model(model_id, preset, target.map(Into::into))
            .await
    }

    pub(crate) async fn select_model(
        &self,
        model_id: &str,
        preset: Option<ModelPresetInput>,
        target: Option<PickerTarget>,
    ) -> Result<WorkspaceSnapshot, String> {
        self.switch_model(model_id, preset, target, None).await
    }

    /// Pin the already active route only for the reviewed chat. Keep the
    /// working runtime, global defaults and visible reasoning choice.
    pub(crate) async fn confirm_model_fallback(
        &self,
        model_id: &str,
        target: &PickerTarget,
        fallback: &ModelFallback,
    ) -> Result<WorkspaceSnapshot, String> {
        const STALE: &str = "The chat or model changed. Reopen Models and choose again.";
        {
            let mut state = self.inner.lock().await;
            if state.retired
                || state.transitioning
                || state.display_switching
                || state.agent != DEFAULT_AGENT_ID
                || state.mode == AgentMode::Explore
            {
                return Err(STALE.to_owned());
            }
            state.check_worktree_removal()?;
            let runtime = state
                .runtime
                .as_ref()
                .cloned()
                .ok_or_else(|| state.unavailable_error())?;
            target.check(&state, &runtime)?;
            target
                .owner
                .ensure_idle(&state)
                .map_err(|_| "Finish the running turn before switching models.".to_owned())?;
            let session = state
                .reviewed_primary(&runtime)
                .ok_or_else(|| STALE.to_owned())?;
            if fallback.created_at <= 0
                || session.created_at != fallback.created_at
                || session.model_id != fallback.saved_model
                || session.model_id == model_id
                || runtime.model.id != model_id
                || runtime.model.provider != fallback.provider
            {
                return Err(STALE.to_owned());
            }
            let chosen = runtime
                .loaded
                .resolve_model(model_id)
                .map_err(|_| STALE.to_owned())?;
            if chosen.model != &runtime.model
                || !opencode_tui::runtime::catalog_fallback_current(
                    &runtime.loaded,
                    chosen,
                    &session.model_id,
                )
            {
                return Err(ROUTE_CHANGED.to_owned());
            }
            if let Some(message) = chosen.model.retirement_notice() {
                return Err(message);
            }

            // No await between ownership validation and installation. The
            // repository rechecks the saved model, owner and primary agent
            // in the same transaction as the change.
            let effort = runtime.chat_effort(Some(&session), &state.agent, &runtime.model);
            let updated = runtime
                .repository
                .select_session_model_for(&session, model_id, effort, Some(&state.agent))
                .map_err(|_| STALE.to_owned())?;
            state.runner = Some(Arc::new(build_runner(
                &runtime,
                &updated,
                &state.agent,
                state.mode,
            )));
            state.session = Some(updated);
        }
        self.snapshot().await
    }

    async fn switch_model(
        &self,
        model_id: &str,
        preset: Option<ModelPresetInput>,
        target: Option<PickerTarget>,
        approval: Option<&model_setup::Approval<'_>>,
    ) -> Result<WorkspaceSnapshot, String> {
        let model_id = model_id.trim();
        if model_id.is_empty() {
            return Err("model id cannot be empty".to_owned());
        }
        {
            let state = self.inner.lock().await;
            require_primary(state.session.as_ref())?;
            if let Some(expected) = &target {
                if state.retired || state.transitioning || state.display_switching {
                    return Err("The active chat changed. Choose the model again.".to_owned());
                }
                let runtime = state
                    .runtime
                    .as_ref()
                    .ok_or_else(|| state.unavailable_error())?;
                expected.check(&state, runtime)?;
                expected
                    .owner
                    .ensure_idle(&state)
                    .map_err(|_| "Finish the running turn before switching models.".to_owned())?;
            }
            if let Some(runtime) = &state.runtime {
                state.check_display_owner(runtime)?;
                // T65: picking the model that is already shown is a no-op only
                // for Build; with a custom agent active a model pick resets to
                // Build so the chosen chat model really takes effect.
                if preset.is_none()
                    && approval.is_none()
                    && runtime.model.id == model_id
                    && state.agent == DEFAULT_AGENT_ID
                {
                    switch_route(runtime, model_id)?;
                    drop(state);
                    return self.snapshot().await;
                }
            }
        }
        if preset.is_some() || target.is_some() {
            let busy = if preset.is_some() {
                "Finish the running turn before applying a model preset."
            } else {
                "Finish the running turn before switching models."
            };
            self.begin_scoped_idle_transition(&[], busy).await?;
        } else {
            self.begin_checked_transition(|state| {
                let runtime = state
                    .runtime
                    .as_deref()
                    .ok_or_else(|| state.unavailable_error())?;
                state.check_display_owner(runtime)?;
                // A refused selection must leave an active turn running.
                if let Some(message) = switch_route(runtime, model_id)?.model.retirement_notice() {
                    return Err(message);
                }
                Ok(((), true))
            })
            .await?;
        }
        let mut rollback = None;
        let mut key_receipt = None;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let (mode, reviewed) = {
                let state = self.inner.lock().await;
                require_primary(state.session.as_ref())?;
                state.check_display_owner(&runtime)?;
                if let Some(expected) = &target {
                    expected.check(&state, &runtime)?;
                    expected.owner.ensure_idle(&state)
                        .map_err(|_| "Finish the running turn before switching models.".to_owned())?;
                }
                let reviewed = switch_route(&runtime, model_id)?;
                if let Some(message) = reviewed.model.retirement_notice() {
                    return Err(message);
                }
                if let Some(input) = &preset {
                    if state.session.as_ref().map(|s| s.id) != input.session_id
                        || runtime.workspace_key != input.workspace
                    {
                        return Err("The active chat changed. Choose the preset again.".to_owned());
                    }
                    if input.session_id.is_some_and(|id| state.running.values().any(|turn| turn.command_parent == Some(id))) {
                        return Err("Finish the running turn before applying a model preset.".to_owned());
                    }
                }
                (state.mode, reviewed)
            };
            if let Some(setup) = approval {
                {
                    let state = self.inner.lock().await;
                    setup.check(self, &state)?;
                }
                key_receipt = setup.save_key(&runtime)?;
                rollback = Some(setup.save_preferences(&runtime.loaded.paths)?);
            } else if let Some(input) = &preset {
                let effort = input.validate(&runtime, model_id)?;
                rollback = Some(ModelConfigEdit::save(&runtime.loaded.paths, Some(model_id), effort)?);
            } else {
                match ModelConfigEdit::save(&runtime.loaded.paths, None, None) {
                    Ok(edit) => rollback = Some(edit),
                    Err(error) => tracing::warn!(%error, "failed to reset the reasoning variant for the model switch"),
                }
            }
            let new_runtime = build_runtime(
                &self.options,
                &runtime.workspace_root,
                Some(model_id.to_owned()),
                mode,
                self.shared_repository(),
                self.shared_snapshot_for(&runtime.workspace_root),
            )
            .await
            .map_err(|error| {
                if matches!(&error, RuntimeError::Config(
                    ConfigError::AmbiguousModel | ConfigError::AmbiguousProvider
                )) || !catalog_route_current(&runtime.loaded.paths, reviewed) {
                    ROUTE_CHANGED.to_owned()
                } else {
                    format!("failed to switch to model `{model_id}`: {error}")
                }
            })?;
            // A model ID alone is insufficient. A custom endpoint or key
            // source can change while the display runtime is being built.
            if &new_runtime.model != reviewed.model
                || !new_runtime.loaded.resolve_model(model_id).is_ok_and(|current| current == reviewed)
                || !catalog_route_current(&new_runtime.loaded.paths, reviewed) {
                new_runtime.shutdown().await;
                return Err(ROUTE_CHANGED.to_owned());
            }
            if let Some(message) = new_runtime.model.retirement_notice() {
                new_runtime.shutdown().await;
                return Err(message);
            }
            if let Some(input) = &preset {
                if new_runtime.model.id != model_id
                    || input.validate(&new_runtime, model_id) != Ok(new_runtime.reasoning_effort)
                    || new_runtime.loaded.config.reasoning_effort != new_runtime.reasoning_effort
                {
                    new_runtime.shutdown().await;
                    return Err("The current configuration cannot apply this model preset.".to_owned());
                }
            }
            if let Some(setup) = approval {
                if !setup.verify(&new_runtime, rollback.as_ref(), key_receipt.as_ref()) {
                    new_runtime.shutdown().await;
                    return Err(ROUTE_CHANGED.to_owned());
                }
            }
            let active_session = {
                let state = self.inner.lock().await;
                if target.as_ref().is_some_and(|owner| owner.check_rebuild(&state, &runtime, &new_runtime).is_err()) {
                    drop(state);
                    new_runtime.shutdown().await;
                    return Err(DISPLAY_CHANGED.to_owned());
                }
                if approval.is_some_and(|setup| setup.check(self, &state).is_err()) {
                    drop(state);
                    new_runtime.shutdown().await;
                    return Err(ROUTE_CHANGED.to_owned());
                }
                state.session.clone()
            };
            // Reset the custom agent and old reasoning choices in the same
            // transaction as the model switch. No partial pick on failure.
            let updated_session = if let Some(session) = &active_session {
                match new_runtime.repository.select_session_model_for(
                    session, model_id, new_runtime.reasoning_effort,
                    target.as_ref().map(|target| target.owner.agent.as_str()),
                ) {
                    Ok(updated) => Some(updated),
                    Err(error) => {
                        new_runtime.shutdown().await;
                        return Err(format!("failed to update the session model: {error}"));
                    }
                }
            } else {
                None
            };
            // Remember the pick as the global default so new sessions and the
            // next launch start on the same model (opencode's last-used-model
            // behavior). A config write problem must not undo an otherwise
            // successful in-memory switch; surface it in the debug log only.
            if preset.is_none() && approval.is_none() {
                match self.paths_for(&new_runtime.workspace_root) {
                    Ok(paths) => {
                        if let Err(error) = persist_default_model(&paths, model_id) {
                            tracing::warn!(%error, %model_id, "failed to remember the selected model");
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, %model_id, "failed to resolve config paths for the selected model");
                    }
                }
            }
            let (new_runtime, new_bridge) = self.adopt_display_runtime(new_runtime);
            let (old_runtime, old_bridge) = {
                let mut state = self.inner.lock().await;
                if state.retired {
                    drop(state);
                    retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                let old_runtime = state.replace_runtime(Arc::clone(&new_runtime));
                let old_bridge = state.bridge.replace(new_bridge);
                state.draft_effort = None;
                state.session = updated_session;
                // T65: a model pick always returns the chat to the default Build
                // agent; a pending draft agent selection is cleared as well.
                state.agent = DEFAULT_AGENT_ID.to_owned();
                if let Some(session) = state.session.clone() {
                    let runner = build_runner(&new_runtime, &session, &state.agent, state.mode);
                    state.runner = Some(Arc::new(runner));
                } else {
                    state.runner = None;
                }
                state.busy = false;
                (old_runtime, old_bridge)
            };
            retire_runtime(old_bridge, old_runtime).await;
            Ok(())
        }
        .await;
        if result.is_err() {
            if let Some(edit) = rollback {
                edit.rollback();
            }
            if let Some(receipt) = key_receipt {
                if !receipt.rollback().is_ok_and(|restored| restored) {
                    tracing::warn!("Model setup could not restore the previous credential store");
                }
            }
        }
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// Ordinary folder navigation is idle-only. Hidden chats keep running.
    pub async fn open_workspace(&self, path: &str) -> Result<WorkspaceSnapshot, String> {
        self.open_workspace_reviewed(path, None).await
    }

    /// Only the workspace dialog can supply the run it offered to cancel.
    /// Claim the display before building the destination, but leave that run
    /// and its questions intact if validation or startup fails.
    pub(crate) async fn open_workspace_reviewed(
        &self,
        path: &str,
        confirmed_turn: Option<Uuid>,
    ) -> Result<WorkspaceSnapshot, String> {
        let path = path.trim();
        if path.is_empty() {
            return Err("workspace path cannot be empty".to_owned());
        }
        self.begin_checked_transition(|state| {
            state.check_project_switch(confirmed_turn)?;
            Ok(((), false))
        })
        .await?;
        let result: Result<(), String> = async {
            let workspace = canonicalize_workspace(Path::new(path))
                .map_err(|error| format!("cannot open workspace `{path}`: {error}"))?;
            if !workspace.is_dir() {
                return Err("cannot open workspace: choose a folder".to_owned());
            }
            let (mode, preferred) = {
                let state = self.inner.lock().await;
                (
                    state.mode,
                    state
                        .runtime
                        .as_ref()
                        .map(|runtime| runtime.model.id.clone())
                        .or_else(|| self.options.model.clone()),
                )
            };
            let runtime = self
                .build_preferred(&workspace, preferred, ChatStart::Fresh(mode))
                .await?;
            if confirmed_turn.is_some() {
                let retiring = {
                    let mut state = self.inner.lock().await;
                    state.check_project_switch(confirmed_turn).map(|()| {
                        let retiring = state.take_displayed_turn();
                        state.sync_running_summary();
                        retiring
                    })
                };
                match retiring {
                    Ok(turn) => self.retire_transition_turn(turn).await,
                    Err(error) => {
                        runtime.shutdown().await;
                        return Err(error);
                    }
                }
            }
            self.install_runtime(runtime).await
        }
        .await;
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// Identify the active checkout without extending a subfolder's scope.
    pub async fn draft_checkout(
        &self,
        expected_workspace: &str,
    ) -> Result<crate::worktrees::DraftCheckout, String> {
        let display = self.require_runtime().await?;
        if display.workspace_key != expected_workspace {
            return Err("The workspace changed.".into());
        }
        let root = display.workspace_root.clone();
        let key = display.workspace_key.clone();
        let data_dir = self.paths_for(&root)?.data_dir;
        let checkout = run_worktree_task(move || {
            crate::worktrees::current_draft_checkout(&root, &key, &data_dir)
        })
        .await?;
        if !Arc::ptr_eq(&display, &self.require_runtime().await?) {
            return Err("The workspace changed.".into());
        }
        Ok(checkout)
    }

    /// Restore only an idle, unsent draft. Unlike an explicit Open Folder,
    /// this must never stop a turn, a terminal or a background shell.
    pub async fn restore_draft_checkout(
        &self,
        source: crate::worktrees::DraftCheckout,
        target: crate::worktrees::DraftCheckout,
    ) -> Result<WorkspaceSnapshot, String> {
        const CHANGED: &str = "The draft or its checkout changed.";
        let (display, mode) = {
            let mut state = self.inner.lock().await;
            let display = state.runtime.as_ref().cloned().ok_or(CHANGED)?;
            if display.workspace_key != source.path
                || state.session.is_some()
                || !state.running.is_empty()
                || !state.pending_turns.is_empty()
                || state
                    .pending_handoffs
                    .iter()
                    .any(|(_, owner)| owner.strong_count() > 0)
                || state.user_shell.is_some()
                || state.draft_effort.is_some()
                || state.agent != DEFAULT_AGENT_ID
            {
                return Err(CHANGED.into());
            }
            Self::claim_idle_transition(&mut state, &[], CHANGED)?;
            (display, state.mode)
        };
        let result: Result<WorkspaceSnapshot, String> = async {
            let root = &display.workspace_root;
            // Exclusive workdir reservation refuses existing jobs (including
            // PTY starts) and prevents new ones until the display swap ends.
            let _guard = BackgroundShells::global()
                .reserve_worktree_removal(root)
                .ok_or(CHANGED)?;
            let data_dir = self.paths_for(root)?.data_dir;
            let verify = || {
                let root = root.clone();
                let data_dir = data_dir.clone();
                let (source, target) = (source.clone(), target.clone());
                run_worktree_task(move || {
                    crate::worktrees::check_draft_checkout(&root, &data_dir, &source, &target)
                })
            };
            verify().await?;
            let path = canonicalize_workspace(Path::new(&target.path)).map_err(|_| CHANGED)?;
            let built = self
                .build_preferred(&path, Some(display.model.id.clone()), mode)
                .await?;
            if let Err(error) = verify().await {
                built.shutdown().await;
                return Err(error);
            }
            if built.workspace_key != target.path {
                built.shutdown().await;
                return Err(CHANGED.into());
            }
            self.replace_display_runtime(built, false, (mode, DEFAULT_AGENT_ID.to_owned()))
                .await?;
            self.snapshot().await
        }
        .await;
        self.end_transition().await;
        result
    }

    /// T37: worktrees of the Git repository that contains the active workspace.
    ///
    /// The repository is discovered from the live runtime workspace (never from
    /// a frontend path); a plain folder resolves to a clean
    /// `Not a git repository.` error. Git runs on a blocking worker so the
    /// runtime mutex is never held across a subprocess.
    pub async fn list_worktrees(&self) -> Result<WorktreeList, String> {
        Ok(self.reviewed_worktrees().await?.list)
    }

    pub(crate) async fn reviewed_worktrees(&self) -> Result<worktree_open::Listing, String> {
        let runtime = self.require_runtime().await?;
        let workspace = runtime.workspace_root.clone();
        let data_dir = self.paths_for(&workspace)?.data_dir;
        let request = Uuid::new_v4();
        let (owner, previous, prior_create) = {
            let mut state = self.inner.lock().await;
            if !state
                .runtime
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &runtime))
            {
                return Err("The active project changed. Refresh Worktrees.".into());
            }
            state.tree_inventory_request = request;
            state.tree_inventory = None;
            (
                worktree_open::Owner::capture(&state),
                state.worktree_review.take(),
                state.worktree_creation.take(),
            )
        };
        let display = runtime.clone();
        let (list, inventory, rows, choices) = run_worktree_task(move || {
            let list = crate::worktrees::list_worktrees(&workspace, &data_dir)?;
            let inventory = crate::workspace_files::Inventory::capture(&display, &list);
            let rows = worktree_open::Rows::capture(&list);
            // Creation is optional. An unavailable or unreviewable base
            // cannot prevent listing or opening existing worktrees.
            let choices =
                crate::worktrees::review_checkout_choices(&workspace, &data_dir, &list).ok();
            Ok((list, inventory, rows, choices))
        })
        .await?;
        self.remember_worktrees(&runtime, &list.worktrees, true)
            .await;
        let mut state = self.inner.lock().await;
        let mut review_id = None;
        let mut creation = None;
        if !state.retired
            && request == state.tree_inventory_request
            && state
                .runtime
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &runtime))
        {
            state.tree_inventory = inventory;
            if let (Some(owner), Some(choices)) = (owner.clone(), choices) {
                creation = worktree_create::register(&mut state, prior_create, owner, choices);
            }
            if let (Some(owner), Some(rows)) = (owner, rows) {
                review_id = worktree_open::register(&mut state, previous, owner, rows);
            }
        }
        Ok(worktree_open::Listing {
            list,
            review_id,
            creation,
        })
    }

    /// T37: remove one worktree currently listed for the active repository.
    /// Refuses the main checkout, the active worktree, locked and dirty
    /// worktrees; never forces and keeps the branch. Resolves with the
    /// refreshed inventory.
    pub async fn remove_worktree(&self, path: &str) -> Result<WorktreeList, String> {
        let runtime = self.require_runtime().await?;
        let data_dir = self.paths_for(&runtime.workspace_root)?.data_dir;
        let inner = Arc::clone(&self.inner);
        let path = path.to_owned();
        let reviewed = inner.lock().await.displayed_worktrees.get(&path).cloned();
        let display = Arc::clone(&runtime);
        let list = run_worktree_task(move || {
            crate::worktrees::remove_worktree_guarded(
                &runtime.workspace_root,
                &data_dir,
                &path,
                |entry| {
                    worktree_removal::verify_row(reviewed.as_ref(), entry)?;
                    inner.blocking_lock().reserve_worktree_removal(&runtime)
                },
            )
        })
        .await?;
        self.remember_worktrees(&display, &list.worktrees, true)
            .await;
        Ok(list)
    }

    /// T48: project-level worktree settings (the startup script) for the active
    /// repository. Reads the **primary checkout's** `opencode.toml`
    /// (`[worktree] startup`), even when the active workspace is a linked
    /// worktree. A non-git workspace is the clean `Not a git repository.` error.
    pub async fn get_worktree_settings(&self) -> Result<WorktreeSettings, String> {
        let (workspace, _data_dir) = self.worktree_context().await?;
        run_worktree_task(move || crate::worktrees::get_worktree_settings(&workspace)).await
    }

    /// T48: save (or clear with a blank script) the project-level worktree
    /// startup script in the base repository's `opencode.toml`. Validation and
    /// atomic write happen in [`crate::worktrees::set_worktree_startup`]; every
    /// other project config key is preserved and a malformed file is never
    /// overwritten. The runtime does not need a rebuild — creation reads the
    /// script fresh from the file on every create.
    pub async fn set_worktree_startup(&self, script: &str) -> Result<WorktreeSettings, String> {
        let (workspace, _data_dir) = self.worktree_context().await?;
        let script = script.to_owned();
        run_worktree_task(move || crate::worktrees::set_worktree_startup(&workspace, &script)).await
    }

    /// Active workspace root + resolved app data directory for worktree storage.
    async fn worktree_context(&self) -> Result<(PathBuf, PathBuf), String> {
        let runtime = self.require_runtime().await?;
        let workspace = runtime.workspace_root.clone();
        let data_dir = self.paths_for(&workspace)?.data_dir;
        Ok((workspace, data_dir))
    }

    /// Describe the guided first-run setup: providers/models from the loaded
    /// catalog, the workspace to prefill, the configured build model and where
    /// each provider's API key currently comes from.
    ///
    /// Works before the runtime starts (after a startup failure) and while it
    /// is running, so a future "change setup" entry point can reuse it. When a
    /// runtime is live its workspace and config paths are used; otherwise the
    /// injected [`DesktopOptions::paths`] (relocated for the startup workspace)
    /// or the environment-derived paths are resolved the same way the runtime
    /// builder resolves them.
    pub async fn setup_info(&self) -> Result<SetupInfo, String> {
        let active = {
            let state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            state
                .runtime
                .as_ref()
                .map(|runtime| (runtime.workspace_root.clone(), runtime.loaded.paths.clone()))
        };
        let (workspace, paths) = match active {
            Some((workspace, paths)) => (workspace, paths),
            None => {
                let startup = startup_workspace(&self.options);
                // Canonicalize an existing startup workspace so the prefilled
                // path matches the canonical path `complete_setup` reports;
                // fall back to the raw path when it does not resolve yet.
                let workspace = canonicalize_workspace(&startup).unwrap_or(startup);
                let paths = self.paths_for(&workspace)?;
                (workspace, paths)
            }
        };
        build_setup_info(&paths, &workspace, |name| std::env::var(name).ok())
            .map(SetupInfo::selectable)
    }

    /// Complete guided onboarding in one step: validate everything, save the
    /// pasted key when given, update the global config, then open the chosen
    /// workspace with the chosen model — all without restarting the app.
    ///
    /// Validation is read-only and runs before any transition or write: an
    /// invalid workspace, unknown provider/model, malformed config/auth file or
    /// missing key leaves both `auth.toml` and `config.toml` untouched. The
    /// key is only saved when `api_key` is non-empty after trimming; otherwise
    /// an environment or already stored key must exist. The global config
    /// keeps every existing key and permission rule: `default_model` is set to
    /// the chosen model and, only when no `[permissions]` table exists, the
    /// safe read-only onboarding defaults are added.
    ///
    /// The workspace transition cancels and waits for any active turn exactly
    /// like [`AppRuntime::open_workspace`], then builds a fresh runtime with
    /// the explicit chosen model, replaces the bridge, clears the startup error
    /// and retires the old runtime. On success the same [`WorkspaceSnapshot`]
    /// as `open_workspace`/`bootstrap` is returned. If the build fails after
    /// the files were written, the clean error is returned and the previous
    /// runtime/startup error are left in place; retrying is safe.
    pub async fn complete_setup(
        &self,
        provider: &str,
        model: &str,
        api_key: Option<&str>,
        workspace: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        self.complete_setup_with_custom(provider, model, api_key, workspace, None)
            .await
    }

    /// Extended `complete_setup` (T7) that can also save a **custom
    /// OpenAI-compatible provider** into the user catalog before opening the
    /// workspace.
    ///
    /// `custom_provider` carries `{ id, baseUrl, api?, apiKey?, modelIds,
    /// contextWindow?, modelSettings? }` (camelCase over IPC). Validation runs before any
    /// write: workspace, custom provider fields (slug id, http/https base URL,
    /// non-empty unique model ids, context window), provider/model membership
    /// and the API key (required for bundled hosted providers, optional for
    /// custom providers — a local placeholder key is stored when blank so
    /// keyless local servers work). The prepared user `models.toml` preserves
    /// every existing custom provider/model and replaces only this custom
    /// provider id; bundled providers cannot be shadowed. Writes are
    /// best-effort rolled back if the runtime build fails, and the previous
    /// runtime/startup error stay in place. Returns the ready snapshot.
    pub async fn complete_setup_with_custom(
        &self,
        provider: &str,
        model: &str,
        api_key: Option<&str>,
        workspace: &str,
        custom_provider: Option<CustomProviderInput>,
    ) -> Result<WorkspaceSnapshot, String> {
        self.complete_setup_reviewed(provider, model, api_key, workspace, custom_provider, None)
            .await
            .map_err(SetupFailure::into_message)
    }

    /// Native callers choose the current catalog directly. The webview must
    /// echo the destination it reviewed before it can submit a key.
    pub(crate) async fn complete_setup_reviewed(
        &self,
        provider: &str,
        model: &str,
        api_key: Option<&str>,
        workspace: &str,
        custom_provider: Option<CustomProviderInput>,
        route_revision: Option<&str>,
    ) -> Result<WorkspaceSnapshot, SetupFailure> {
        // --- read-only validation: nothing is written on any error here -----
        let workspace_path = validate_workspace(workspace)?;
        let paths = self.paths_for(&workspace_path)?;
        let bundled = load_model_catalog(None)
            .map_err(|error| format!("Could not load the bundled model catalog: {error}"))?;
        // Capture the catalog before parsing it, so any overlapping save
        // makes the eventual comparison fail instead of replacing new models.
        let user_catalog_path = paths.user_model_catalog();
        let previous_user_catalog = if custom_provider.is_some() {
            read_custom_catalog(&paths)?
        } else {
            None
        };
        let prepared_custom = match &custom_provider {
            Some(input) => Some(prepare_custom_provider_from_source(
                &paths,
                &bundled,
                input,
                previous_user_catalog.as_deref(),
            )?),
            None => None,
        };
        let catalog = match &prepared_custom {
            Some(prepared) => prepared.catalog.clone(),
            None => catalog_for(&paths)
                .map_err(|error| format!("Could not load the model catalog: {error}"))?,
        };
        let prior_route = match (route_revision, &custom_provider) {
            (Some(revision), Some(input)) => {
                let prior = opencode_integrations::config::catalog_from_source(
                    &paths,
                    previous_user_catalog.as_deref(),
                )
                .map_err(|_| SETUP_ROUTE_CHANGED)?;
                verify_setup_route(&prior, provider, true, revision)?;
                Some((prior, revision, input.confirm_replace.as_deref()))
            }
            (Some(revision), None) => {
                verify_setup_route(&catalog, provider, false, revision)?;
                None
            }
            (None, _) => None,
        };
        // Setup receives the remote name the user entered or selected.
        // Resolve it in the reviewed provider before validating or saving.
        let model = prepared_custom
            .as_ref()
            .filter(|prepared| prepared.id == provider.trim())
            .map_or(model, |prepared| prepared.selected_model(model));
        let (provider_spec, model_spec) = validate_provider_model(&catalog, provider, model)?;
        if let Some(prepared) = &prepared_custom {
            if provider_spec.id != prepared.id {
                return Err(format!(
                    "The custom provider must be used with its own ID `{}`.",
                    prepared.id
                )
                .into());
            }
        }
        let provider_id = provider_spec.id.clone();
        let model_id = model_spec.id.clone();
        let custom_active = prepared_custom
            .as_ref()
            .is_some_and(|prepared| prepared.id == provider_id);
        let pasted_key = api_key
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                custom_provider
                    .as_ref()
                    .and_then(|input| input.api_key.as_deref())
                    .map(str::trim)
                    .filter(|key| !key.is_empty())
                    .map(str::to_owned)
            });
        // Every bundled hosted provider (including OpenCode) requires a real
        // key; only custom OpenAI-compatible endpoints may be key-optional.
        let key_required = !custom_active;
        let pasted_key = validate_api_key(
            &paths.auth_store(),
            provider_spec,
            pasted_key.as_deref(),
            key_required,
        )?;
        // The non-custom path keeps its existing semantic validation before
        // writing. The custom path validates the raw config TOML and lets the
        // runtime build validate config semantics after the user catalog is
        // written (rolled back on failure), so replacing an existing custom
        // provider whose models were the old default_model still works.
        if custom_provider.is_none() {
            load_config(&paths).map_err(crate::setup::setup_config_error)?;
        }
        let (previous_global, mut global_config) =
            read_global_config_with_source(&paths.global_config)?;
        apply_onboarding_config(&mut global_config, &model_id);
        let serialized = serialize_global_config(&global_config)?;
        let reviewed_profile = if pasted_key.is_some() || custom_active {
            let auth = paths.auth_store();
            let accounts = auth
                .load()
                .map_err(|_| "Cannot review the saved provider profile.")?;
            let saved = accounts.providers.get(&provider_id);
            if let Some(custom) = &prepared_custom {
                custom.check_key_binding(&auth, provider_spec, saved, |name| {
                    std::env::var(name).ok()
                })?;
            }
            saved.map(|profile| profile.revision())
        } else {
            None
        };

        let review_replacement = || -> Result<(), SetupFailure> {
            if let (Some((prior, revision, approval)), Some(prepared)) =
                (&prior_route, &prepared_custom)
            {
                prepared.review_replacement(prior, revision, &model_id, *approval)?;
            }
            Ok(())
        };
        review_replacement()?;
        self.begin_transition().await?;
        let result: Result<(), String> = async {
            if self.inner.lock().await.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            let mut key_receipt = None;
            let mut catalog_written = false;
            let mut global_written = false;
            let write_result: Result<(), String> = async {
                // Recheck the provider after acquiring the transition. An
                // edit while waiting may have changed this route's key policy.
                let changed = SETUP_ROUTE_CHANGED;
                if prepared_custom.is_some() {
                    // Reject stale edits before touching credentials. The
                    // catalog write also compares these bytes atomically.
                    if read_custom_catalog(&paths)? != previous_user_catalog {
                        return Err(changed.to_owned());
                    }
                    review_replacement().map_err(|_| changed)?;
                } else {
                    let current = catalog_for(&paths).map_err(|_| changed)?;
                    if let Some(revision) = route_revision {
                        verify_setup_route(&current, &provider_id, false, revision)?;
                    }
                    let (provider, model) =
                        validate_provider_model(&current, &provider_id, &model_id)
                            .map_err(|_| changed)?;
                    if provider != provider_spec || model != model_spec {
                        return Err(changed.to_owned());
                    }
                }
                let auth = paths.auth_store();
                let key = if let Some(value) = pasted_key.as_deref() {
                    Some(value)
                } else if custom_active
                    && (prepared_custom.as_ref().is_some_and(|p| p.new_endpoint)
                        || !auth
                            .has_api_key(provider_spec)
                            .map_err(|_| "Could not read your saved API key.")?)
                {
                    // Always perform the revision-checked write for a new
                    // binding, even if a previous local server used no key.
                    Some(CUSTOM_LOCAL_KEY_PLACEHOLDER)
                } else {
                    None
                };
                if let Some(key) = key {
                    if provider_spec.env_only {
                        return Err(changed.to_owned());
                    }
                    key_receipt = Some(
                        auth.save_setup_key(&provider_id, key, reviewed_profile.as_ref())
                            .map_err(|_| {
                                "Could not save your API key. Check your profile and try again."
                            })?,
                    );
                }
                if let Some(prepared) = &prepared_custom {
                    commit_preference_change(
                        &user_catalog_path,
                        previous_user_catalog.as_deref(),
                        Some(&prepared.serialized),
                    )?;
                    catalog_written = true;
                }
                commit_preference_change(
                    &paths.global_config,
                    previous_global.as_deref(),
                    Some(&serialized),
                )?;
                global_written = true;
                let mode = self.inner.lock().await.mode;
                let runtime = build_runtime(
                    &self.options,
                    &workspace_path,
                    Some(model_id.clone()),
                    ChatStart::Fresh(mode),
                    self.shared_repository(),
                    self.shared_snapshot_for(&workspace_path),
                )
                .await
                .map_err(|error| startup_error_message(&workspace_path, &error))?;
                let (provider, model) =
                    validate_provider_model(&runtime.loaded.catalog, &provider_id, &model_id)
                        .map_err(|_| changed)?;
                if provider != provider_spec || model != model_spec {
                    return Err(changed.to_owned());
                }
                self.install_runtime(runtime).await
            }
            .await;
            if write_result.is_err() {
                // Roll back only writes this setup completed. Another
                // instance may have saved new settings while startup ran.
                if global_written {
                    let _ = commit_preference_change(
                        &paths.global_config,
                        Some(&serialized),
                        previous_global.as_deref(),
                    );
                }
                if let Some(prepared) = prepared_custom.as_ref().filter(|_| catalog_written) {
                    let _ = commit_preference_change(
                        &user_catalog_path,
                        Some(&prepared.serialized),
                        previous_user_catalog.as_deref(),
                    );
                }
                if let Some(receipt) = key_receipt {
                    let _ = receipt.rollback();
                }
            }
            write_result
        }
        .await;
        self.end_transition().await;
        result?;
        self.snapshot().await.map_err(SetupFailure::from)
    }

    /// Slash commands and `@` workspace files for the desktop composer menu.
    ///
    /// Reuses the terminal UI's command registry: the eight built-ins (in
    /// palette order), then custom `.opencode/commands/*.md` templates read
    /// live from disk (T79: so a command saved in Settings → Commands appears
    /// immediately without a runtime rebuild), then up to [`MAX_WORKSPACE_FILES`]
    /// normalized workspace-relative paths (`.gitignore`-aware), plus the
    /// loaded global + project agent skills (T33; project overrides a same-id
    /// global skill, sorted by id). The frontend merges these with its
    /// desktop-only commands and renders the grouped `/` and `@` popups.
    /// Returns the stored clean error when no runtime is available (for example
    /// during setup, where the composer is not shown).
    pub async fn composer_menu(&self) -> Result<ComposerMenu, String> {
        let runtime = self.require_runtime().await?;
        // T79: reload the command files for the menu so saves/deletes are
        // visible at once. The tolerant loader skips malformed files with
        // notices. If discovery itself fails, neither an empty menu nor the
        // startup templates are safe to use for routing a submitted command.
        let live_commands = load_custom_commands(&runtime.loaded.paths)
            .map_err(|_| "Could not list workspace commands. Try again.".to_owned())?
            .commands;
        let commands = collect_commands(&live_commands)
            .into_iter()
            .map(|command| ComposerCommand {
                builtin: command.is_builtin(),
                name: command.name,
                description: command.description,
                hint: command.hint,
                template: command.template,
                agent: command.agent,
                model: command.model,
                subtask: command.subtask,
            })
            .collect();
        let files = list_workspace_files(&runtime.workspace_root, MAX_WORKSPACE_FILES);
        // T86: reload the skill files for the menu so saves/deletes are visible
        // at once (even while a displayed turn is running). The tolerant
        // manager skips malformed/symlinked files with notices instead of
        // failing the menu. Never revive a deleted or disabled skill from
        // startup if its directory becomes unreadable.
        let live_skills = load_custom_skill_manager(&runtime.loaded.paths)
            .map(|loaded| loaded.skills)
            .unwrap_or_default();
        let skills = live_skills
            .values()
            .filter(|skill| {
                !opencode_tools::skill::skill_denied(
                    runtime.permission_requester.as_ref(),
                    &skill.id,
                    &skill.path,
                )
            })
            .map(|skill| ComposerSkill {
                id: skill.id.clone(),
                name: skill.name.clone(),
                description: skill.description.clone(),
                scope: match skill.scope {
                    opencode_integrations::config::ConfigScope::Global => "global",
                    opencode_integrations::config::ConfigScope::Project => "project",
                }
                .to_owned(),
                path: opencode_core::normalize_path(&skill.path),
            })
            .collect();
        let mcp_prompts = Self::prompt_catalog(&runtime);
        Ok(ComposerMenu {
            commands,
            files,
            skills,
            mcp_prompts,
        })
    }

    // Live MCP updates are independent of the workspace file tree and the
    // command and skill directories. Read just the manager's current cache.
    pub(crate) async fn list_mcp_prompts(
        &self,
        expected_workspace: &str,
    ) -> Result<Vec<ComposerMcpPrompt>, String> {
        let runtime = self.require_runtime().await?;
        if runtime.workspace_key != expected_workspace {
            return Err("The project changed. Reopen the prompt menu.".to_owned());
        }
        Ok(Self::prompt_catalog(&runtime))
    }

    fn prompt_catalog(runtime: &Runtime) -> Vec<ComposerMcpPrompt> {
        runtime
            .mcp
            .bound_prompts()
            .into_iter()
            .map(|(connection, prompt)| Self::prompt_row(connection, prompt))
            .collect()
    }

    fn prompt_row(connection: Uuid, prompt: McpPromptInfo) -> ComposerMcpPrompt {
        let hint = prompt.argument_hint();
        let description = prompt.display_description();
        ComposerMcpPrompt {
            connection,
            command: prompt.command,
            server: prompt.server,
            name: prompt.name,
            title: prompt.title,
            description,
            arguments: prompt
                .arguments
                .into_iter()
                .map(|argument| ComposerMcpPromptArgument {
                    name: argument.name,
                    description: argument.description,
                    required: argument.required,
                })
                .collect(),
            hint: if hint.is_empty() { None } else { Some(hint) },
        }
    }

    /// T79: create or edit one custom slash-command Markdown file.
    ///
    /// `scope` is `project` (the active workspace's `.opencode/commands`) or
    /// `global` (`<global config dir>/commands`). Saving a name that already
    /// exists in the same scope edits that file (unknown frontmatter keys such
    /// as `agent`, `model` or `subtask` are preserved; the write is atomic);
    /// the same name may exist in both scopes, where the project command
    /// overrides the global one in the composed slash menu. Names are limited
    /// to `[a-z0-9][a-z0-9_-]{0,31}` and may not shadow a built-in command.
    ///
    /// The command is usable from the composer slash menu immediately: both
    /// the Settings overview and `get_composer_menu` read the command
    /// directories live, so no runtime rebuild or turn cancellation happens.
    /// Saving is allowed while a turn runs (it affects future prompts only)
    /// and refused while a workspace transition is in progress. Returns the
    /// refreshed [`SettingsOverview`].
    pub async fn save_custom_command(
        &self,
        input: CustomCommandInputDto,
    ) -> Result<SettingsOverview, String> {
        let runtime = self.require_runtime().await?;
        {
            let state = self.inner.lock().await;
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
        }
        let scope = command_scope(&input.scope)?;
        let agent = input
            .agent
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let model = input
            .model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        validate_command_references(&runtime, agent, model, input.subtask)?;
        let command = CustomCommandInput {
            name: input.name,
            description: input.description,
            argument_hint: input.argument_hint,
            agent: agent.map(str::to_owned),
            model: model.map(str::to_owned),
            subtask: input.subtask,
            body: input.body,
            scope,
        };
        let paths = runtime.loaded.paths.clone();
        let saved_name = command.name.clone();
        tokio::task::spawn_blocking(move || save_custom_command_file(&paths, &command))
            .await
            .map_err(|error| format!("could not save command `/{saved_name}`: {error}"))?
            .map_err(|error| error.to_string())?;
        self.settings_overview().await
    }

    /// T79: delete one project or global custom command file.
    ///
    /// `scope` is `project` or `global`; the other scope and every other
    /// command file are untouched. A missing command is a clean
    /// `command `/name` was not found in the <scope> scope` error. Symlinked
    /// directories/targets and path-like names are refused. Allowed while a
    /// turn runs (future prompts only) and refused during workspace
    /// transitions. Returns the refreshed [`SettingsOverview`].
    pub async fn delete_custom_command(
        &self,
        name: &str,
        scope: &str,
    ) -> Result<SettingsOverview, String> {
        let runtime = self.require_runtime().await?;
        {
            let state = self.inner.lock().await;
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
        }
        let scope = command_scope(scope)?;
        let paths = runtime.loaded.paths.clone();
        let command_name = name.to_owned();
        tokio::task::spawn_blocking(move || {
            opencode_integrations::config::delete_custom_command(&paths, &command_name, scope)
        })
        .await
        .map_err(|error| format!("could not delete command `/{name}`: {error}"))?
        .map_err(|error| error.to_string())?;
        self.settings_overview().await
    }

    /// T82: create or edit one custom agent Markdown file.
    ///
    /// `scope` is `project` (the active workspace's `.opencode/agents`) or
    /// `global` (`<global config dir>/agents`); `agents/` is canonical for
    /// writes. Saving a name that already exists in the same scope edits that
    /// file (unknown frontmatter keys such as `permission` or `color` are
    /// preserved; the write is atomic); the same name may exist in both scopes,
    /// where the project definition overrides the global one. Names are
    /// limited to `[a-z0-9][a-z0-9_-]{0,31}` and may not replace the built-in
    /// `build`/`plan`/`explore`/`general` agents.
    ///
    /// Saving is allowed while a turn runs (it affects future prompts only):
    /// the next turn builds a fresh runtime from disk. When the displayed
    /// session is idle the displayed runtime is rebuilt immediately so the
    /// composer agent picker and `subagent` tool schema update; while a
    /// displayed turn runs, that refresh is deferred to the next idle snapshot.
    /// Returns the refreshed [`SettingsOverview`].
    pub async fn save_custom_agent(
        &self,
        input: CustomAgentInputDto,
    ) -> Result<SettingsOverview, String> {
        let runtime = self.require_runtime().await?;
        {
            let state = self.inner.lock().await;
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
        }
        let scope = agent_scope(&input.scope)?;
        let mode = agent_mode(&input.mode)?;
        let tools = agent_tools(&input.tools_mode, input.tools)?;
        let permissions = agent_permissions(input.permissions, scope)?;
        let agent = CustomAgentInput {
            name: input.name,
            description: input.description,
            mode,
            model: input.model,
            tools,
            permissions,
            temperature: input.temperature,
            steps: input.steps,
            prompt: input.prompt,
            hidden: input.hidden,
            scope,
        };
        let paths = runtime.loaded.paths.clone();
        let saved_name = agent.name.clone();
        tokio::task::spawn_blocking(move || save_custom_agent_file(&paths, &agent))
            .await
            .map_err(|error| format!("could not save agent `{saved_name}`: {error}"))?
            .map_err(|error| error.to_string())?;
        // The file is saved: request a display-runtime refresh (immediate when
        // idle, deferred to the next idle snapshot while a displayed turn runs).
        self.agents_dirty.store(true, Ordering::Release);
        if let Err(error) = self.try_refresh_manager_runtime().await {
            tracing::warn!(%error, "could not refresh the runtime after saving a custom agent");
        }
        self.settings_overview().await
    }

    /// T82: delete one project or global custom agent file.
    ///
    /// `scope` is `project` or `global`; the other scope, the `agent/` alias
    /// folder and every other agent file are untouched. If the agent is missing,
    /// the error names the agent and its scope.
    /// Symlinked directories/targets, non-regular files and path-like names are
    /// refused. Allowed while a turn runs with the same refresh policy as
    /// [`Self::save_custom_agent`]; deleting the selected primary falls back to
    /// Build on the refreshed runtime. Returns the refreshed
    /// [`SettingsOverview`].
    pub async fn delete_custom_agent(
        &self,
        name: &str,
        scope: &str,
    ) -> Result<SettingsOverview, String> {
        let runtime = self.require_runtime().await?;
        {
            let state = self.inner.lock().await;
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
        }
        let scope = agent_scope(scope)?;
        let paths = runtime.loaded.paths.clone();
        let agent_name = name.to_owned();
        tokio::task::spawn_blocking(move || delete_custom_agent_file(&paths, &agent_name, scope))
            .await
            .map_err(|error| format!("could not delete agent `{name}`: {error}"))?
            .map_err(|error| error.to_string())?;
        self.agents_dirty.store(true, Ordering::Release);
        if let Err(error) = self.try_refresh_manager_runtime().await {
            tracing::warn!(%error, "could not refresh the runtime after deleting a custom agent");
        }
        self.settings_overview().await
    }

    /// T86: create or edit one custom skill `SKILL.md`.
    ///
    /// `scope` is `project` (the active workspace's
    /// `.opencode/skills/<id>/SKILL.md`) or `global`
    /// (`<global config dir>/skills/<id>/SKILL.md`). Saving an id that already
    /// exists in the same scope edits that file (unknown frontmatter keys and
    /// comments are preserved; the write is atomic); the same id may exist in
    /// both scopes, where the project skill overrides the global one. Ids are
    /// limited to `[a-z0-9][a-z0-9_-]{0,31}` and may not be reserved ids.
    ///
    /// The Settings overview and `get_composer_menu` read the skill files live,
    /// so the `@Skills` popup reflects the change immediately without a restart.
    /// Saving is allowed while a turn runs (it affects future turns only): the
    /// next turn builds a fresh runtime from disk with the new `skill` tool
    /// registry. When the displayed session is idle the displayed runtime is
    /// rebuilt immediately so the `skill` tool and system-prompt listing update;
    /// while a displayed turn runs that refresh is deferred to the next idle
    /// snapshot. Returns the refreshed [`SettingsOverview`].
    pub async fn save_custom_skill(
        &self,
        input: CustomSkillInputDto,
    ) -> Result<SettingsOverview, String> {
        let runtime = self.require_runtime().await?;
        {
            let state = self.inner.lock().await;
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
        }
        let scope = skill_scope(&input.scope)?;
        let skill = CustomSkillInput {
            id: input.id,
            name: input.name,
            description: input.description,
            body: input.body,
            scope,
        };
        let paths = runtime.loaded.paths.clone();
        let saved_id = skill.id.clone();
        tokio::task::spawn_blocking(move || save_custom_skill_file(&paths, &skill))
            .await
            .map_err(|error| format!("could not save skill `{saved_id}`: {error}"))?
            .map_err(|error| error.to_string())?;
        // The file is saved: request a display-runtime refresh (immediate when
        // idle, deferred to the next idle snapshot while a displayed turn runs).
        self.skills_dirty.store(true, Ordering::Release);
        if let Err(error) = self.try_refresh_manager_runtime().await {
            tracing::warn!(%error, "could not refresh the runtime after saving a custom skill");
        }
        self.settings_overview().await
    }

    /// T86: delete one project or global custom skill `SKILL.md`.
    ///
    /// `scope` is `project` or `global`; the other scope and every extra file
    /// in the skill folder (for example `scripts/` or `references/`) are
    /// untouched. Only `SKILL.md` is removed; the skill folder (and an empty
    /// `skills/` directory) is removed only when empty, never recursively. A
    /// missing skill produces an error naming the skill and its scope.
    /// Symlinked directories/folders/targets, non-regular
    /// targets and path-like ids are refused. Allowed while a turn runs with the
    /// same refresh policy as [`Self::save_custom_skill`]. Returns the refreshed
    /// [`SettingsOverview`].
    pub async fn delete_custom_skill(
        &self,
        id: &str,
        scope: &str,
    ) -> Result<SettingsOverview, String> {
        let runtime = self.require_runtime().await?;
        {
            let state = self.inner.lock().await;
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
        }
        let scope = skill_scope(scope)?;
        let paths = runtime.loaded.paths.clone();
        let skill_id = id.to_owned();
        tokio::task::spawn_blocking(move || delete_custom_skill_file(&paths, &skill_id, scope))
            .await
            .map_err(|error| format!("could not delete skill `{id}`: {error}"))?
            .map_err(|error| error.to_string())?;
        self.skills_dirty.store(true, Ordering::Release);
        if let Err(error) = self.try_refresh_manager_runtime().await {
            tracing::warn!(%error, "could not refresh the runtime after deleting a custom skill");
        }
        self.settings_overview().await
    }

    /// Invoke one connected MCP prompt (`prompts/get`) and return the rendered prompt text
    /// ready to send as the next user prompt (T57).
    ///
    /// The composer parses OpenCode-style positional arguments, validates required arguments
    /// and calls this on submit. Missing/unknown arguments, unknown prompts or servers and
    /// transport failures come back as clean error strings (never a panic). The call is
    /// read-only and allowed while a turn is running so prompt output can still be steered or
    /// queued. Prompt results are untrusted server data: they are not persisted or logged by
    /// this method, and the returned text carries a `MCP prompt · server/prompt` marker.
    pub async fn invoke_mcp_prompt(
        &self,
        expected_workspace: &str,
        expected: &ComposerMcpPrompt,
        arguments: BTreeMap<String, String>,
    ) -> Result<McpPromptResultDto, String> {
        let runtime = self.require_runtime().await?;
        if runtime.workspace_key != expected_workspace {
            return Err("The project changed. Reopen the prompt menu.".to_owned());
        }
        let (connection, definition) = runtime
            .mcp
            .bound_prompts()
            .into_iter()
            .find(|(connection, definition)| {
                *connection == expected.connection
                    && definition.server == expected.server
                    && definition.name == expected.name
            })
            .ok_or_else(|| {
                if runtime.mcp.connected_servers().contains(&expected.server) {
                    "This prompt is not offered by this server.".to_owned()
                } else {
                    "The MCP server is not connected.".to_owned()
                }
            })?;
        // Aliases can be reassigned when a server drops or reconnects. The
        // UI must have selected the same row, including its argument order.
        if Self::prompt_row(connection, definition.clone()) != *expected {
            return Err("The MCP prompt changed. Choose the command again.".to_owned());
        }
        let result = runtime
            .mcp
            .get_prompt_if_current(&definition, connection, &arguments)
            .await
            .map_err(|error| error.to_string())?;
        Ok(McpPromptResultDto {
            server: result.server.clone(),
            name: result.name.clone(),
            title: definition.title,
            text: result.submission_text(),
            messages: result
                .messages
                .iter()
                .map(|message| McpPromptMessageDto {
                    role: match message.role {
                        McpPromptRole::User => "user",
                        McpPromptRole::Assistant => "assistant",
                    }
                    .to_owned(),
                    content: message.content.clone(),
                })
                .collect(),
            truncated: result.truncated,
        })
    }

    /// Compact the active session's conversation history now (`/compact`).
    ///
    /// Refused while a turn is running (`"Cannot compact while a turn is
    /// running; wait for it to finish or cancel it."`) and before any session
    /// exists (`"Start a conversation before compacting."`). Reuses the active
    /// runner, or builds a fresh one from the session when the previous runner
    /// was cancelled, then calls [`AgentRunner::compact_now`] and returns
    /// whether a new summary was written (`false` when there was nothing left
    /// to compact). The runtime emits `ContextCompacted`, so the frontend
    /// resyncs with `bootstrap` to show the compaction notice.
    ///
    /// The transition flag is held while the summarizer call runs so a
    /// concurrent `send_prompt`/lifecycle command cannot interleave with it.
    pub async fn compact_now(&self) -> Result<bool, String> {
        let target = {
            let state = self.inner.lock().await;
            state
                .runtime
                .as_ref()
                .zip(state.session.as_ref())
                .map(|(runtime, session)| {
                    let model = runtime.effective_model_for_agent(&state.agent);
                    CompactTarget {
                        chat: EffortTarget::current(&state, runtime, model.id),
                        created_at: session.created_at,
                        session_model: session.model_id.clone(),
                        mode: state.mode,
                    }
                })
        };
        self.compact_reviewed(target).await
    }

    /// An absent WebView target never authorizes a request. Check under the
    /// transition lock, before refreshing a runner or reading the transcript.
    pub(crate) async fn compact_reviewed(
        &self,
        target: Option<CompactTarget>,
    ) -> Result<bool, String> {
        let (runner, runtime, id, revision) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.transitioning {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
            require_primary(state.session.as_ref())?;
            if state.busy {
                return Err(
                    "Cannot compact while a turn is running; wait for it to finish or cancel it."
                        .to_owned(),
                );
            }
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            let session = match state.session.clone() {
                Some(session) => session,
                None => return Err("Start a conversation before compacting.".to_owned()),
            };
            let changed = || {
                "The chat changed. Check the active chat and model before compacting.".to_owned()
            };
            let target = target
                .filter(|_| !state.display_switching)
                .ok_or_else(changed)?;
            // Start the review before checking the saved route. A model
            // change and restoration during a wait must still cancel it.
            let revision = runtime
                .repository
                .review_chat_revision(session.id, &runtime.workspace_key, session.created_at)
                .map_err(|_| changed())?
                .ok_or_else(changed)?;
            if !target.matches(&state, &runtime, &session) {
                return Err(changed());
            }
            check_saved_provider(&runtime, &session)?;
            let runner = match state.runner.clone().filter(|runner| !runner.is_cancelled()) {
                Some(runner) => runner,
                None => {
                    let fresh = build_runner(&runtime, &session, &state.agent, state.mode);
                    let fresh = Arc::new(fresh);
                    state.runner = Some(Arc::clone(&fresh));
                    fresh
                }
            };
            state.transitioning = true;
            (runner, runtime, session.id, revision)
        };
        let transition = CompactTransition {
            inner: &self.inner,
            active: true,
        };
        let result = runner
            .compact_now_if_current(|| {
                runtime
                    .repository
                    .chat_window_review_matches(id, revision)
                    .unwrap_or(false)
            })
            .await;
        transition.finish().await;
        match result {
            Ok(outcome) => Ok(outcome.is_some()),
            Err(error) => Err(format!("Could not compact the context: {error}")),
        }
    }

    /// Restore the latest still-undoable hidden-directory snapshot of the
    /// active session (or of `session_id` when given) and clear the shared
    /// file-freshness tracker.
    ///
    /// T58: undo walks a bounded per-session history. The pre-undo workspace
    /// state is captured first as an in-memory redo point (a real hidden-Git
    /// tree, never a `snapshots` row); repeating undo at the oldest snapshot
    /// re-restores it idempotently, preserving the pre-T58 behavior. The
    /// workspace's own `.git` is never touched (the snapshot manager uses its
    /// hidden bare directory under the state root). Refused while a turn is
    /// running or a transition is active. Returns the restored snapshot id,
    /// workspace-relative files and the remaining stack depths, or a clean
    /// error when the session has no snapshot yet.
    pub async fn undo_snapshot(&self, session_id: Option<&str>) -> Result<UndoResult, String> {
        self.snapshot_history_step(session_id, SnapshotDirection::Undo)
            .await
    }

    /// Redo the most recently undone snapshot of the active (or given) session
    /// (T58) and clear the shared file-freshness tracker.
    ///
    /// Pops the newest in-memory redo point, restores it and pushes the paired
    /// persisted snapshot back onto the undo stack, so undo → redo → undo
    /// cycles keep working across multiple snapshots. Busy/cancelling,
    /// transitioning and shut-down rules mirror [`Self::undo_snapshot`]. An
    /// empty or invalidated redo stack is the clean `Nothing to redo.` error.
    pub async fn redo_snapshot(&self, session_id: Option<&str>) -> Result<UndoResult, String> {
        self.snapshot_history_step(session_id, SnapshotDirection::Redo)
            .await
    }

    /// Shared lifecycle/validation wrapper for undo and redo.
    async fn snapshot_history_step(
        &self,
        session_id: Option<&str>,
        direction: SnapshotDirection,
    ) -> Result<UndoResult, String> {
        let requested = match session_id {
            Some(raw) => Some(
                Uuid::parse_str(raw.trim())
                    .map_err(|error| format!("invalid session id `{raw}`: {error}"))?,
            ),
            None => None,
        };
        let (runtime, owner, displayed) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            state.check_worktree_removal()?;
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            // T78: undo/redo restore files in the displayed workspace. Refuse
            // while any running/starting turn shares that workspace — the
            // displayed turn or a background session in the same workspace —
            // while turns in other workspaces keep running (they own separate
            // snapshot managers and never share these files).
            if state.workspace_turn_busy(&runtime, &runtime.workspace_key) {
                return Err(match direction {
                    SnapshotDirection::Undo => {
                        "cannot undo while a turn is running; cancel the turn first"
                    }
                    SnapshotDirection::Redo => {
                        "cannot redo while a turn is running; cancel the turn first"
                    }
                }
                .to_owned());
            }
            let target = requested
                .or_else(|| state.session.as_ref().map(|session| session.id))
                .ok_or_else(|| match direction {
                    SnapshotDirection::Undo => "no active session to undo".to_owned(),
                    SnapshotDirection::Redo => "no active session to redo".to_owned(),
                })?;
            require_primary(state.session.as_ref())?;
            let owner = state.local_owner(&runtime, target)?;
            state.transitioning = true;
            (runtime, owner, state.session.as_ref().map(|row| row.id))
        };
        let result =
            async {
                let session = owner.read(&runtime)?;
                let target = session.id;
                verify_worker_history(&runtime, displayed, &session)?;
                let outcome =
                    match direction {
                        SnapshotDirection::Undo => undo_last_snapshot(&runtime, target)
                            .await
                            .map_err(|error| match error {
                                UndoError::NoSnapshot => {
                                    format!("failed to undo the latest snapshot: {error}")
                                }
                                other => format!("failed to undo the latest snapshot: {other}"),
                            })?,
                        SnapshotDirection::Redo => redo_last_snapshot(&runtime, target)
                            .await
                            .map_err(|error| match error {
                                UndoError::NoRedo => "Nothing to redo.".to_owned(),
                                other => format!("failed to redo the latest snapshot: {other}"),
                            })?,
                    };
                Ok(UndoResult {
                    session_id: target,
                    snapshot_id: outcome.snapshot_id,
                    restored_files: outcome.files,
                    undo_available: outcome.undo_available,
                    redo_available: outcome.redo_available,
                })
            }
            .await;
        self.inner.lock().await.transitioning = false;
        result
    }

    /// T30: bounded, read-only session review.
    ///
    /// Compares the earliest snapshot tree of the active (or given) session —
    /// its pre-first-edit baseline — with the current workspace, scoped to the
    /// union of paths that session's snapshots recorded. Never writes the
    /// workspace, the hidden index or the user's `.git`; never accepts
    /// arbitrary paths from the caller. Malformed, unknown and cross-workspace
    /// ids are clean errors; a valid session without snapshots resolves to an
    /// empty review (`files: []`). An owner change invalidates the read.
    pub async fn review_session(&self, session_id: Option<&str>) -> Result<SessionReview, String> {
        self.review_changes("session", None, session_id, false)
            .await
    }

    /// T68: source-aware review — session snapshots (default), the Git working
    /// tree ("uncommitted"), the working tree since a base ref ("branch"),
    /// or the commits from a branch merge base to HEAD ("committed").
    /// Branch and Committed stay on the active project, check both sides
    /// of renames and pin the checkout and compared commits for export.
    ///
    /// * Session compares the same snapshot baseline as review_session.
    /// * `uncommitted` / `branch` run read-only Git commands against the
    ///   reviewed session's workspace (or the active runtime's workspace when
    ///   no session is active). Only Branch and Committed accept an exact
    ///   base branch or select the detected default. An invalid
    ///   source, malformed/unknown session id, missing Git or non-repository
    ///   workspace are clean `String` errors. No command mutates the checkout
    ///   or index (see `opencode_storage::git_review`).
    ///
    /// T102: `ignore_whitespace` applies `git diff --ignore-all-space` to the
    /// Git-backed sources (Uncommitted / Branch / Committed): whitespace-only tracked
    /// files disappear, mixed files keep only real changes with new-file line
    /// numbers, and counts/status reflect the filtered view. The Session
    /// snapshot source has no whitespace filter, so asking for it there is a
    /// clean error rather than a silent no-op; the UI disables the toggle for
    /// Session. The response carries the applied flag in
    /// [`SessionReview::ignore_whitespace`].
    pub async fn review_changes(
        &self,
        source: &str,
        base: Option<&str>,
        session_id: Option<&str>,
        ignore_whitespace: bool,
    ) -> Result<SessionReview, String> {
        self.read_review(source, base, session_id, ignore_whitespace, None)
            .await
            .map(|reply| reply.review)
    }

    /// Best-effort cancellation and cleanup for app shutdown.
    ///
    /// T70: cancels every concurrent turn's runner, stops the display bridge
    /// and each turn's own bridge, joins all turn tasks (bounded), then shuts
    /// down the display runtime and every turn runtime so MCP/LSP children are
    /// reaped. Idempotent; after shutdown every command returns a clean
    /// "shut down" error.
    pub async fn shutdown(&self) {
        self.activity.close();
        // T105: stop the workspace filesystem watcher first. The flag is set
        // before the slot is taken, so any display adoption racing shutdown
        // sees it under the same lock and never restarts a watcher. Dropping
        // the handle stops the notify backend and joins its worker thread.
        self.stop_workspace_watch();
        // T90: stop watching background-shell completions before anything is
        // killed; debounce tasks that already woke re-check `retired` under the
        // state lock and refuse to start. The listener holds only a weak handle,
        // so aborting it lets the runtime be dropped.
        if let Some(handle) = self
            .background_listener
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        {
            handle.abort();
        }
        let (tasks, display_bridge, display_runtime, mut turns) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return;
            }
            state.retired = true;
            self.file_search_epoch.send_replace(());
            state.review_export = Default::default();
            state.mcp_preview = None;
            state.transitioning = true;
            if let Some((_, runner)) = state.user_shell.take() {
                runner.cancel();
            }
            let turns: Vec<RunningTurn> =
                std::mem::take(&mut state.running).into_values().collect();
            for turn in &turns {
                turn.runner.cancel();
            }
            let tasks: Vec<JoinHandle<()>> = std::mem::take(&mut state.turn_tasks)
                .into_values()
                .collect();
            state.pending_turns.clear();
            state.pending_handoffs.clear();
            state.pending_new_session = false;
            state.auto_scheduled.clear();
            state.auto_resumed.clear();
            state.running_session_id = None;
            state.aside = None;
            state.forget_aside();
            state.goal_review = None;
            state.pending_import = None;
            // A manual summary uses the displayed runner without entering
            // the normal running-turn map. Cancel that request as well.
            if let Some(runner) = state.runner.take() {
                runner.cancel();
            }
            state.busy = false;
            state.draft_effort = None;
            state.session = None;
            (tasks, state.bridge.take(), state.runtime.take(), turns)
        };
        // T43/T70: resolve/drop every pending question so no turn task or UI
        // dock can stay blocked on shutdown.
        self.questions.cancel_all();
        // T111: same for any pending secret request; no turn task or modal may
        // stay blocked on shutdown.
        self.secrets.cancel_all();
        // Stop the bridges before joining so cancellation events do not try to
        // reach a webview that is already tearing down.
        if let Some(bridge) = display_bridge {
            bridge.stop().await;
        }
        for turn in &mut turns {
            if let Some(bridge) = turn.bridge.take() {
                bridge.stop().await;
            }
        }
        for task in tasks {
            join_turn_task(task).await;
        }
        let retiring: Vec<JoinHandle<()>> = {
            let mut state = self.inner.lock().await;
            std::mem::take(&mut state.retiring_tasks)
        };
        for task in retiring {
            join_turn_task(task).await;
        }
        // T81: app exit is the ownership boundary for background shells. Kill
        // and reap every background process group started in any workspace this
        // app used (the displayed workspace, per-turn runtimes and workspaces
        // recorded by sessions whose runtime was retired earlier), then clear
        // their registry entries. Runtime instances shared a workspace, so
        // each individual `runtime.shutdown()` intentionally does not do this.
        let mut shell_workspaces: Vec<PathBuf> = Vec::new();
        if let Some(runtime) = &display_runtime {
            shell_workspaces.push(runtime.workspace_root.clone());
            if let Ok(sessions) = runtime.repository.list_sessions() {
                for session in sessions {
                    shell_workspaces.push(PathBuf::from(&session.workspace_path));
                }
            }
        }
        for turn in &turns {
            shell_workspaces.push(turn.runtime.workspace_root.clone());
        }
        shell_workspaces.sort();
        shell_workspaces.dedup();
        for workspace in &shell_workspaces {
            let _ = opencode_core::background_shells::global()
                .shutdown_workspace(workspace, opencode_core::background_shells::SHUTDOWN_GRACE)
                .await;
        }
        if let Some(runtime) = display_runtime {
            runtime.shutdown().await;
        }
        for turn in turns {
            turn.runtime.shutdown().await;
        }
        // A cancelled prompt can publish its resolution after its bridge
        // stopped. No runtime can own a prompt once shutdown has completed.
        self.pending_permissions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    /// Build the JSON snapshot of the current state (runtime must exist).
    pub(crate) async fn snapshot(&self) -> Result<WorkspaceSnapshot, String> {
        self.snapshot_with_turn().await.map(|(view, _)| view)
    }

    /// Capture paired control and local steering under the display lock.
    /// Only the paired control endpoint exposes the active_turn_id field.
    pub(crate) async fn snapshot_with_turn(
        &self,
    ) -> Result<(WorkspaceSnapshot, Option<Uuid>), String> {
        self.project_snapshot(task_replay::Audience::Desktop).await
    }

    pub(crate) async fn paired_snapshot_with_turn(
        &self,
    ) -> Result<(WorkspaceSnapshot, Option<Uuid>), String> {
        self.project_snapshot(task_replay::Audience::Paired).await
    }

    async fn project_snapshot(
        &self,
        audience: task_replay::Audience,
    ) -> Result<(WorkspaceSnapshot, Option<Uuid>), String> {
        let (
            runtime,
            session,
            mode,
            busy,
            running_session_id,
            running_session_ids,
            turn_id,
            steer_turn_id,
            agent,
            foreground_shells,
            policy,
            draft_effort,
            sessions,
        ) = {
            let state = self.snapshot_state().await;
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            let draft_effort = state.draft_effort(&runtime).map(|draft| draft.effort);
            let sessions = workspace_sessions(&runtime, state.goal_reservation())?;
            (
                runtime,
                state.session.clone(),
                state.mode,
                state.busy,
                state.running_session_id,
                state.running_session_ids(),
                state.displayed_turn_id(),
                state.steerable_turn().map(|turn| turn.id),
                state.agent.clone(),
                displayed_foreground_shells(&state),
                context_policy(&state),
                draft_effort,
                sessions,
            )
        };
        let (session, messages, stale) = match session {
            Some(expected) => match task_replay::project(&runtime, &expected, audience)? {
                Some(mut prepared) => {
                    // Keep this runner's mode on refresh even if another
                    // client has changed the saved mode in the meantime.
                    prepared.session.mode = expected.mode;
                    (Some(prepared.session), prepared.messages, false)
                }
                // Keep the current local selection and preferences available
                // for recovery, without exposing any replacement transcript.
                None => (Some(expected), Vec::new(), true),
            },
            None => (None, Vec::new(), false),
        };
        // T65: report the effective model/effort/variants of the selected agent
        // (custom primary override, else the chat model) plus the selectable
        // custom primary agents and the current agent id.
        let agent = normalize_agent(&runtime, &agent);
        let (model, reasoning_effort, variants) =
            effective_model_view(&runtime, &agent, session.as_ref());
        let reasoning_effort = draft_effort.unwrap_or(reasoning_effort);
        let mut warnings = mcp_warnings(&runtime);
        if stale {
            warnings.push(DISPLAY_CHANGED.to_owned());
        }
        let agents = if runtime.custom_agents.is_empty() {
            Vec::new()
        } else {
            let labels = agent_labels::Labels::read(&runtime);
            warnings.extend(custom_agent_model_warnings(&runtime, &labels));
            primary_agent_options(&runtime, &labels)
        };
        if let Some(notice) = model.retirement_notice() {
            warnings.push(notice);
        } else if let Some(effort) = runtime
            .loaded
            .config
            .reasoning_effort
            // A global preference is dormant on plain chat models. Warn
            // only when the model has controls but lacks this saved level.
            .filter(|effort| {
                model.supports_reasoning_effort()
                    && !model.reasoning_efforts().contains(effort)
                    && draft_effort.is_none()
                    && reasoning_effort.is_none()
            })
        {
            warnings.push(format!(
                "Model `{}` does not support the saved `{}` effort. Using the provider default.",
                model.id,
                effort.as_str()
            ));
        }
        let default_agent = runtime
            .loaded
            .default_primary_agent()
            .and_then(|(_, name)| {
                agents
                    .iter()
                    .find(|row| row.name == name)
                    .map(|row| row.name.clone())
            });
        let snapshot = WorkspaceSnapshot {
            picker: if stale {
                None
            } else {
                picker_owner::capture(
                    &runtime,
                    session.as_ref(),
                    mode,
                    &agent,
                    &model,
                    reasoning_effort,
                )
            },
            default_agent,
            proposed_move: None,
            context_policy: policy,
            workspace_path: runtime.workspace_key.clone(),
            base_model_id: runtime.model.id.clone(),
            model_id: model.id.clone(),
            mode,
            agent,
            agents,
            reasoning_effort,
            reasoning_variants: variants,
            busy,
            steer_turn_id: if stale { None } else { steer_turn_id },
            running_session_id,
            running_session_ids,
            foreground_shells,
            session: session.as_ref().map(|row| {
                let mut dto = SessionDto::from(row);
                dto.fork_origin = sessions
                    .iter()
                    .find(|entry| entry.id == row.id)
                    .and_then(|entry| entry.fork_origin);
                dto
            }),
            sessions,
            messages,
            models: models(&runtime),
            warnings,
        };
        Ok((snapshot, turn_id))
    }

    /// Retry the initial startup after a stored error (for example once the
    /// user set the API key). Leaves `startup_error` set on failure.
    async fn retry_startup(&self) -> Result<(), String> {
        self.begin_transition().await?;
        let result: Result<(), String> = async {
            let workspace = startup_workspace(&self.options);
            let (mode, preferred) = {
                let state = self.inner.lock().await;
                (
                    state.mode,
                    state
                        .runtime
                        .as_ref()
                        .map(|runtime| runtime.model.id.clone())
                        .or_else(|| self.options.model.clone()),
                )
            };
            let runtime = self
                .build_preferred(&workspace, preferred, ChatStart::Fresh(mode))
                .await?;
            self.install_runtime(runtime).await
        }
        .await;
        {
            let mut state = self.inner.lock().await;
            match &result {
                Ok(()) => state.startup_error = None,
                Err(message) => state.startup_error = Some(message.clone()),
            }
            state.transitioning = false;
        }
        result
    }

    /// Install a freshly built runtime as the displayed workspace runtime: adopt
    /// its event bridge, swap it in, clear the displayed session/runner and the
    /// stored startup error, then retire the old display runtime so its bridge
    /// and MCP/LSP children stop.
    ///
    /// T70: running turns have their own runtimes and are NOT touched here. The
    /// caller must hold the transition flag (`begin_transition`) so display
    /// lifecycle commands cannot race the swap; background turns keep running.
    async fn install_runtime(&self, runtime: Runtime) -> Result<(), String> {
        let profile = initial_chat_profile(&runtime, runtime.mode);
        self.replace_display_runtime(runtime, true, profile).await
    }

    async fn replace_display_runtime(
        &self,
        runtime: Runtime,
        stop_old_shells: bool,
        profile: (AgentMode, String),
    ) -> Result<(), String> {
        let (new_runtime, new_bridge) = self.adopt_display_runtime(runtime);
        // T90: keep the live auto-resume flag in sync with the (possibly
        // retried/reloaded) global config; `set_auto_resume` already updated
        // both the file and the flag, so this is a no-op for normal rebuilds.
        let auto_resume = read_global_config(&new_runtime.loaded.paths.global_config)
            .map(|raw| auto_resume_setting(&raw))
            .unwrap_or(true);
        let (old_runtime, old_bridge) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                drop(state);
                retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            let old_runtime = state.replace_runtime(Arc::clone(&new_runtime));
            let old_bridge = state.bridge.replace(new_bridge);
            state.review_export = Default::default();
            state.draft_effort = None;
            state.session = None;
            state.runner = None;
            (state.mode, state.agent) = profile;
            state.startup_error = None;
            state.auto_resume = auto_resume;
            state.sync_running_summary();
            (old_runtime, old_bridge)
        };
        // T81: leaving a workspace stops the background shells started in the
        // old workspace, while same-workspace runtime rebuilds (model/config
        // changes) keep them alive. `AppRuntime::shutdown` covers app exit.
        if let Some(old) = &old_runtime {
            if stop_old_shells && old.workspace_root != new_runtime.workspace_root {
                let _ = opencode_core::background_shells::global()
                    .shutdown_workspace(
                        &old.workspace_root,
                        opencode_core::background_shells::SHUTDOWN_GRACE,
                    )
                    .await;
            }
        }
        retire_runtime(old_bridge, old_runtime).await;
        Ok(())
    }

    /// Resolve config/auth/catalog paths for `workspace_root`: the injected
    /// [`DesktopOptions::paths`] relocated to the workspace (tests and
    /// embedders), or the environment-derived paths with the catalog override,
    /// matching [`build_runtime`].
    fn paths_for(&self, workspace_root: &Path) -> Result<ConfigPaths, String> {
        match &self.options.paths {
            Some(paths) => Ok(relocated_paths(paths, workspace_root)),
            None => config_paths(workspace_root)
                .map_err(|error| format!("Could not resolve the config paths: {error}")),
        }
    }

    /// Build a runtime for `workspace_root`, keeping the preferred model when
    /// it still resolves in the catalog and falling back to the workspace's
    /// configured model otherwise.
    async fn build_preferred(
        &self,
        workspace_root: &Path,
        preferred_model: Option<String>,
        mode: impl Into<ChatStart>,
    ) -> Result<Runtime, String> {
        let mode = mode.into();
        let Some(model_id) = preferred_model else {
            return build_runtime(
                &self.options,
                workspace_root,
                None,
                mode,
                self.shared_repository(),
                self.shared_snapshot_for(workspace_root),
            )
            .await
            .map_err(|error| startup_error_message(workspace_root, &error));
        };
        match build_runtime(
            &self.options,
            workspace_root,
            Some(model_id),
            mode,
            self.shared_repository(),
            self.shared_snapshot_for(workspace_root),
        )
        .await
        {
            Ok(runtime) => Ok(runtime),
            // A hidden chat may be in another workspace. Its own loaded
            // catalog is authoritative even if the display looks current.
            Err(RuntimeError::Config(ConfigError::UnknownProvider { .. }))
                if matches!(mode, ChatStart::Turn(_)) =>
            {
                Err(MISSING_PROVIDER.to_owned())
            }
            Err(RuntimeError::Config(
                ConfigError::UnknownModel { .. } | ConfigError::UnknownProvider { .. },
            )) => build_runtime(
                &self.options,
                workspace_root,
                None,
                mode,
                self.shared_repository(),
                self.shared_snapshot_for(workspace_root),
            )
            .await
            .map_err(|error| startup_error_message(workspace_root, &error)),
            Err(error) => Err(startup_error_message(workspace_root, &error)),
        }
    }

    /// T78: enter a lifecycle transition that only needs the displayed session
    /// (and `target_ids`, when given) to be idle.
    ///
    /// Used by DB-only lifecycle actions that never rewrite workspace files
    /// and never touch running turns' runtimes — currently fork-from-message
    /// and session import. Unlike [`Self::begin_transition`] it never cancels a
    /// turn; unlike the old global idle guard it lets turns in other sessions
    /// or other workspaces keep running. Refused with `busy_error` while the
    /// displayed session or any target session has a running/starting turn,
    /// while a fresh-draft send is being prepared (it adopts the displayed
    /// slot when it commits), or while another lifecycle/display switch is
    /// active.
    async fn begin_scoped_idle_transition(
        &self,
        target_ids: &[Uuid],
        busy_error: &str,
    ) -> Result<(), String> {
        let mut state = self.inner.lock().await;
        Self::claim_idle_transition(&mut state, target_ids, busy_error)
    }

    fn claim_idle_transition(
        state: &mut Inner,
        target_ids: &[Uuid],
        busy_error: &str,
    ) -> Result<(), String> {
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        state.check_worktree_removal()?;
        if state.transitioning || state.display_switching {
            return Err(
                "another workspace operation is in progress; try again in a moment".to_owned(),
            );
        }
        let displayed_busy = match state.session.as_ref().map(|session| session.id) {
            Some(id) => state.session_turn_busy(id),
            None => state.pending_new_session,
        };
        if displayed_busy
            || state.pending_new_session
            || target_ids.iter().any(|id| state.session_turn_busy(*id))
        {
            return Err(busy_error.to_owned());
        }
        if let Some(row) = state
            .session
            .as_ref()
            .filter(|row| target_ids.contains(&row.id))
        {
            let runtime = state
                .runtime
                .as_deref()
                .ok_or_else(|| state.unavailable_error())?;
            SessionOwner::capture(row).read(runtime)?;
        }
        state.transitioning = true;
        Ok(())
    }

    /// T78: enter a transition that restores workspace files/snapshots
    /// (rewind, undo/redo). Refused with `busy_error` while any running or
    /// starting turn shares the displayed workspace (including the displayed
    /// session itself); turns in other workspaces own separate snapshot
    /// managers and files and keep running untouched.
    async fn begin_workspace_idle_transition(&self, busy_error: &str) -> Result<(), String> {
        let mut state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        state.check_worktree_removal()?;
        if state.transitioning || state.display_switching {
            return Err(
                "another workspace operation is in progress; try again in a moment".to_owned(),
            );
        }
        let runtime = match &state.runtime {
            Some(runtime) => Arc::clone(runtime),
            None => return Err(state.unavailable_error()),
        };
        if state.workspace_turn_busy(&runtime, &runtime.workspace_key) {
            return Err(busy_error.to_owned());
        }
        state.check_display_owner(&runtime)?;
        state.transitioning = true;
        Ok(())
    }

    /// Enter a lifecycle transition that rebuilds/replaces the **display**
    /// runtime or creates/forked/deletes sessions via the display path.
    ///
    /// T70: cancels and joins only the **displayed** session's running turn
    /// (the historical active-turn semantics for model/workspace/agent/settings
    /// rebuilds, fork, delete-active, import and similar). Turns running in
    /// other sessions keep running on their own runtimes and are untouched; the
    /// displayed session's pending questions are cancelled with it. Refuses
    /// concurrent lifecycle/display switches.
    async fn begin_transition(&self) -> Result<(), String> {
        self.begin_checked_transition(|_| Ok(((), true))).await
    }

    // Claim the transition and decide whether it cancels the displayed turn
    // under the same lock as the workspace and running-session checks.
    async fn begin_checked_transition<T>(
        &self,
        check: impl FnOnce(&Inner) -> Result<(T, bool), String>,
    ) -> Result<T, String> {
        let (claim, retiring) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            state.check_worktree_removal()?;
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
            let (claim, cancel_displayed) = check(&state)?;
            state.transitioning = true;
            self.file_search_epoch.send_replace(());
            let retiring = if cancel_displayed {
                state.take_displayed_turn()
            } else {
                None
            };
            state.sync_running_summary();
            (claim, retiring)
        };
        self.retire_transition_turn(retiring).await;
        Ok(claim)
    }

    async fn retire_transition_turn(&self, retiring: Option<TransitionTurn>) {
        let Some(TransitionTurn {
            turn,
            task,
            subtree,
        }) = retiring
        else {
            return;
        };
        // T43/T70: only the cancelled displayed turn's pending questions clear;
        // other concurrent sessions' questions stay pending.
        if !subtree.is_empty() {
            self.questions.cancel_for_sessions(&subtree);
            // T111: same for a waiting `request_secret` prompt of THIS turn.
            self.secrets.cancel_for_sessions(&subtree);
        }
        if let Some(task) = task {
            join_turn_task(task).await;
        }
        // Flush the cancelled turn's final events before retiring its runtime.
        retire_runtime(turn.bridge, Some(turn.runtime)).await;
    }

    /// Leave a lifecycle transition started by [`AppRuntime::begin_transition`].
    async fn end_transition(&self) {
        let mut state = self.inner.lock().await;
        state.transitioning = false;
        state.revoke_stale_turn_redo();
    }

    /// Subscribe to a freshly built runtime's bus and spawn its bridge.
    ///
    /// The subscription happens synchronously before the bridge task is
    /// spawned and before the runtime is installed as active, so no event
    /// published by a subsequent session/turn can be missed.
    fn adopt_runtime(&self, runtime: Runtime) -> (Arc<Runtime>, BridgeHandle) {
        self.remember_repository(&runtime.repository);
        self.remember_snapshot(&runtime);
        let receiver = runtime.events.subscribe();
        let bridge = spawn_event_bridge(receiver, Arc::clone(&self.sink));
        (Arc::new(runtime), bridge)
    }

    /// T87: adopt a runtime that becomes the **displayed** runtime and start
    /// forwarding its live MCP catalog changes (`mcp-catalog-changed`) to the
    /// main webview. Only the displayed runtime is watched: per-turn runtimes
    /// have their own MCP connections, and the composer menu + Settings
    /// overview read the displayed runtime's manager.
    fn adopt_display_runtime(&self, runtime: Runtime) -> (Arc<Runtime>, BridgeHandle) {
        let (runtime, bridge) = self.adopt_runtime(runtime);
        self.watch_mcp_catalog(&runtime);
        // T105: every runtime that becomes the displayed one re-points the
        // workspace watcher (a no-op for same-workspace rebuilds; stop + start
        // when the displayed workspace changed via `open_workspace`/
        // `open_session_anywhere`/session activation). `watch_shutdown` makes a
        // racing shutdown safe.
        self.sync_workspace_watch(&runtime.workspace_root);
        (runtime, bridge)
    }

    /// T105: point the filesystem watcher at the displayed workspace.
    ///
    /// Called for the startup runtime, every adopted display runtime and the
    /// cross-workspace session move. Same workspace → no-op; another workspace
    /// → stop the old watcher (backend + worker joined) and start a new one for
    /// the canonical root. A start failure is recorded and logged, never
    /// returned: the runtime stays usable and the T83 stat poll/manual refresh
    /// keep working.
    ///
    /// The watcher slot lock is held across the stop/start, and `shutdown`
    /// sets `watch_shutdown` before taking the slot, so a shutdown racing a
    /// display adoption can never leave a freshly started watcher behind.
    pub(crate) fn sync_workspace_watch(&self, workspace_root: &Path) {
        if self.workspace_watch_sink.is_none() {
            return;
        }
        let mut slot = match self.workspace_watcher.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if self.watch_shutdown.load(Ordering::Acquire) {
            slot.watcher.take();
            slot.error = None;
            return;
        }
        let target_key = match crate::workspace_watch::workspace_watch_key(workspace_root) {
            Some(key) => key,
            None => {
                slot.watcher.take();
                let error = format!(
                    "cannot watch workspace `{}`: the directory is unavailable",
                    workspace_root.display()
                );
                tracing::warn!(%error, "workspace watcher not started; the file stat poll remains active");
                slot.error = Some(error);
                return;
            }
        };
        if slot
            .watcher
            .as_ref()
            .is_some_and(|watcher| watcher.workspace_key() == target_key)
        {
            slot.error = None;
            return;
        }
        // Stop the old watcher first: dropping it stops the backend and joins
        // its worker, so old-workspace events cannot leak into the new one.
        slot.watcher.take();
        let Some(sink) = self.workspace_watch_sink.clone() else {
            return;
        };
        match WorkspaceWatcher::start(workspace_root, sink) {
            Ok(watcher) => {
                tracing::info!(workspace = %watcher.workspace_key(), "workspace watcher started");
                slot.watcher = Some(watcher);
                slot.error = None;
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    workspace = %workspace_root.display(),
                    "workspace watcher could not start; the FileViewer stat poll and manual refresh remain active"
                );
                slot.watcher = None;
                slot.error = Some(error);
            }
        }
    }

    /// T105: stop the workspace watcher (`shutdown`). Sets the shutdown flag
    /// before taking the slot so a racing display-runtime adoption cannot
    /// restart it; dropping the handle joins the backend and worker threads.
    fn stop_workspace_watch(&self) {
        self.watch_shutdown.store(true, Ordering::Release);
        let old = match self.workspace_watcher.lock() {
            Ok(mut slot) => slot.watcher.take(),
            Err(poisoned) => poisoned.into_inner().watcher.take(),
        };
        drop(old);
    }

    /// T105: active watcher state for the `workspace_watch_status` command
    /// (QA/debug; no secrets, only the watched workspace root + limits).
    pub fn workspace_watch_status(&self) -> WorkspaceWatchStatus {
        let slot = match self.workspace_watcher.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        WorkspaceWatchStatus {
            active: slot.watcher.is_some(),
            workspace: slot
                .watcher
                .as_ref()
                .map(|watcher| watcher.workspace_key().to_owned()),
            error: slot.error.clone(),
            ignored_dirs: IGNORED_DIR_NAMES
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            debounce_ms: WATCH_DEBOUNCE_MS,
            max_batch_ms: WATCH_MAX_BATCH_MS,
            max_paths: MAX_CHANGED_PATHS,
        }
    }

    /// T87: forward the displayed runtime's applied catalog changes (tool /
    /// prompt / resource cache refreshes, `resources/updated`, subscription
    /// changes) as `mcp-catalog-changed` events. The frontend refreshes the
    /// composer menu and (when Settings is open) the MCP overview; no toast is
    /// shown. The task ends when the runtime's manager is dropped or shutdown.
    fn watch_mcp_catalog(&self, runtime: &Arc<Runtime>) {
        let Some(sink) = self.mcp_auth_sink.clone() else {
            return;
        };
        let mut changes = runtime.mcp.subscribe_changes();
        let owner = Arc::downgrade(runtime);
        let host = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(change) => {
                        // A turn or a delayed response may still own the old
                        // runtime after its workspace has left the display.
                        let Some(host) = host.upgrade() else {
                            break;
                        };
                        {
                            let state = host.lock().await;
                            if state.retired
                                || !state.runtime.as_ref().is_some_and(|runtime| {
                                    std::ptr::eq(Arc::as_ptr(runtime), owner.as_ptr())
                                })
                            {
                                break;
                            }
                        }
                        let event = McpCatalogChangedEvent {
                            server: change.server,
                            change: catalog_event_kind(change.kind),
                            generation: change.generation,
                            uri: change.uri,
                        };
                        sink.catalog_changed(&event);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    // -----------------------------------------------------------------------
    // T90: background-shell completion auto-resume
    // -----------------------------------------------------------------------

    /// T90: subscribe to the process-global [`BackgroundShells`] completion
    /// broadcast and schedule auto-resume turns for idle sessions in the active
    /// workspace.
    ///
    /// The listener holds only a `Weak<AppRuntime>` so it can never keep the
    /// runtime alive after `shutdown`/drop; `shutdown` also aborts it.
    fn spawn_background_resume_listener(self: &Arc<Self>) {
        let mut completions = BackgroundShells::global().subscribe_completions();
        let weak = Arc::downgrade(self);
        let handle = tokio::spawn(async move {
            loop {
                match completions.recv().await {
                    Ok(event) => {
                        let Some(app) = weak.upgrade() else {
                            break;
                        };
                        app.note_background_completion(event).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        // Notices stay pending in the registry; the next user
                        // turn (or the next completion event) delivers them.
                        tracing::warn!(
                            skipped,
                            "background shell completion events lagged; a pending notice remains available for the next turn"
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        match self.background_listener.lock() {
            Ok(mut slot) => *slot = Some(handle),
            Err(poisoned) => *poisoned.into_inner() = Some(handle),
        }
    }

    /// T90: decide whether a shell completion should schedule an auto-resume
    /// turn for its session. Never blocks a user turn and never claims the
    /// completion notice; it only starts a per-session debounce timer.
    ///
    /// Guards (all under one short state lock):
    /// * auto-resume disabled, runtime retired, or a lifecycle transition
    ///   (workspace switch / delete-active / update / settings rebuild) active;
    /// * completion workspace differs from the active workspace;
    /// * the session already has a running/starting turn (its runner claims
    ///   pending notices at step boundaries — no second turn is started; a
    ///   notice the running turn does not claim stays pending);
    /// * a debounce attempt is already scheduled for this session (batching).
    async fn note_background_completion(self: &Arc<Self>, event: BackgroundCompletionEvent) {
        let session_id = event.session_id;
        {
            let mut state = self.inner.lock().await;
            if state.retired || state.transitioning || state.display_switching {
                return;
            }
            if !state.auto_resume {
                return;
            }
            let Some(runtime) = state.runtime.as_ref() else {
                return;
            };
            if runtime.workspace_root != event.workspace_root {
                return;
            }
            if state.running.contains_key(&session_id) || state.pending_turns.contains(&session_id)
            {
                return;
            }
            if !state.auto_scheduled.insert(session_id) {
                // A debounce timer is already pending: this completion joins
                // the same batch (oldest-first at claim time).
                return;
            }
        }
        let app = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(BACKGROUND_RESUME_DEBOUNCE).await;
            app.run_scheduled_auto_resume(session_id).await;
        });
    }

    /// T90: after the debounce window, try to start the single batched resume
    /// turn for `session_id`. Re-validates everything inside `start_turn`
    /// (auto_resume flag, idleness, active workspace, cap, pending notices);
    /// any refusal (cap full, user turn won the race, deleted session,
    /// shutdown, disabled toggle) leaves pending notices untouched for the
    /// next user turn or a later completion — it never retries in a loop.
    async fn run_scheduled_auto_resume(self: &Arc<Self>, session_id: Uuid) {
        if let Err(reason) = self
            .start_turn(Some(session_id), None, Vec::new(), None, None)
            .await
        {
            tracing::debug!(
                %session_id,
                %reason,
                "background shell completion did not start an auto-resume turn"
            );
        }
        let mut state = self.inner.lock().await;
        state.auto_scheduled.remove(&session_id);
    }

    /// T90: enable/disable automatic background-shell resume immediately.
    ///
    /// Persists the top-level global config key `auto_resume` (every other key
    /// is preserved) and updates the live flag without rebuilding the runtime:
    /// a disabled flag prevents any new auto turn (pending debounce timers
    /// re-check it when they fire), and an in-flight auto turn is a normal turn
    /// that is not cancelled. A notice that stays pending can still be
    /// delivered by the next user turn. Does not disturb running turns.
    pub async fn set_auto_resume(&self, enabled: bool) -> Result<SettingsOverview, String> {
        let runtime = self.require_runtime().await?;
        {
            let state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
        }
        let paths = runtime.loaded.paths.clone();
        let (previous_text, mut raw) = read_global_config_with_source(&paths.global_config)?;
        apply_auto_resume(&mut raw, enabled);
        let serialized = serialize_global_config(&raw)?;
        commit_preference_change(
            &paths.global_config,
            previous_text.as_deref(),
            Some(&serialized),
        )?;
        {
            let mut state = self.inner.lock().await;
            state.auto_resume = enabled;
            if !enabled {
                // Scheduled timers still fire and see the disabled flag; drop
                // their batch markers so re-enabling starts from a clean slate.
                state.auto_scheduled.clear();
            }
        }
        self.settings_overview().await
    }

    /// T116: persist the default web-search provider preference and return
    /// the refreshed settings overview.
    ///
    /// `provider` must be `auto` (Tavily first, then Exa fallback; the
    /// default), `tavily`, `exa` or `off` (disable all built-in searches). Only the global
    /// `[websearch] provider` key is written; every other config key (and
    /// other `[websearch]` keys) is preserved and project `opencode.toml` is
    /// never touched. The runtime `websearch` tool reads the global config
    /// live on every call and `test_websearch` resolves it per call, so no
    /// runtime rebuild, restart, or busy-turn refusal is needed; running
    /// turns are undisturbed. Refused only after shutdown. Unknown values are
    /// rejected before anything is written.
    pub async fn set_websearch_provider(&self, provider: &str) -> Result<SettingsOverview, String> {
        let runtime = self.require_runtime().await?;
        let Some(parsed) = WebsearchProviderSetting::parse(provider) else {
            return Err(format!(
                "unknown web search provider `{}`; expected `auto`, `tavily`, `exa` or `off`",
                provider.trim()
            ));
        };
        {
            let state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
        }
        let paths = runtime.loaded.paths.clone();
        let (previous_text, mut raw) = read_global_config_with_source(&paths.global_config)?;
        apply_websearch_provider(&mut raw, parsed);
        let serialized = serialize_global_config(&raw)?;
        commit_preference_change(
            &paths.global_config,
            previous_text.as_deref(),
            Some(&serialized),
        )?;
        self.settings_overview().await
    }

    /// T116: run an explicit user-triggered Settings **Test search**.
    ///
    /// `query` is trimmed and validated (1–200 characters, no control
    /// characters); `provider` optionally forces `auto`, `tavily` or `exa`
    /// (the UI passes the currently selected value); `None`/blank uses the
    /// saved `[websearch] provider` preference read fresh from the global
    /// config. The probe uses the production fixed Tavily/Exa endpoints (or
    /// the documented QA endpoint overrides), the T107 env-secret store then
    /// process env for optional keys, the same 15 s timeout / no-redirect /
    /// 2 MiB body bounds as the tool, and the shared sanitizer. It is a
    /// Settings check, **not** an agent tool: no agent permission is checked,
    /// no session/message/snapshot/config side effect happens, and no key,
    /// secret, snippet, raw body or request URL is returned. Failures are
    /// clean body-free messages (`Web search rate limited (HTTP 429). Try
    /// again shortly.`, timeouts, etc.). The result carries the provider that
    /// answered, fallback flag/note, result count, top 3 title/URL pairs and
    /// the measured latency in ms.
    pub async fn test_websearch(
        &self,
        query: &str,
        provider: Option<&str>,
    ) -> Result<WebsearchTestResultDto, String> {
        let runtime = self.require_runtime().await?;
        let requested = match provider.map(str::trim).filter(|value| !value.is_empty()) {
            Some(raw) => WebsearchPreference::parse(raw).ok_or_else(|| {
                format!("unknown web search provider `{raw}`; expected `auto`, `tavily`, `exa` or `off`")
            })?,
            None => match read_websearch_provider(&runtime.loaded.paths) {
                WebsearchProviderSetting::Auto => WebsearchPreference::Auto,
                WebsearchProviderSetting::Tavily => WebsearchPreference::Tavily,
                WebsearchProviderSetting::Exa => WebsearchPreference::Exa,
                WebsearchProviderSetting::Off => WebsearchPreference::Off,
            },
        };
        let result = run_websearch_test(
            &runtime.loaded.paths,
            &runtime.workspace_root,
            query,
            requested,
        )
        .await?;
        Ok(WebsearchTestResultDto {
            provider: result.provider,
            fallback: result.fallback,
            fallback_note: result.fallback_note,
            results_count: result.results_count,
            top: result
                .top
                .into_iter()
                .map(|hit| WebsearchTestHitDto {
                    title: hit.title,
                    url: hit.url,
                })
                .collect(),
            latency_ms: result.latency_ms,
        })
    }

    #[cfg(test)]
    pub(crate) async fn after_next_import_commit(
        &self,
        hook: impl FnOnce(Uuid) + Send + Sync + 'static,
    ) {
        self.inner.lock().await.after_import_commit = Some(Box::new(hook));
    }

    #[cfg(test)]
    pub(crate) async fn after_next_turn_build(&self, hook: impl FnOnce() + Send + Sync + 'static) {
        self.inner.lock().await.after_turn_build = Some(Box::new(hook));
    }

    #[cfg(test)]
    pub(crate) async fn before_next_prompt_write(
        &self,
        hook: impl FnOnce() + Send + Sync + 'static,
    ) {
        self.inner.lock().await.before_prompt_write = Some(Box::new(hook));
    }

    /// Simulate remembering a prior incarnation of the same UUID and path.
    #[cfg(test)]
    pub(crate) async fn remember_previous_creation(&self) {
        let mut state = self.inner.lock().await;
        let displayed = state.session.as_mut().expect("displayed chat");
        displayed.created_at = displayed.created_at.saturating_sub(1);
        let owner = SessionOwner::capture(displayed);
        if let Some(active) = state.running.get_mut(&owner.id) {
            active.owner = owner;
        }
    }

    /// Hold completion handling while a test queues a batch of real shell
    /// exits. The shell supervisors publish their notices independently.
    #[cfg(test)]
    pub(crate) async fn hold_completion_dispatch(&self) -> impl Drop + '_ {
        self.inner.lock().await
    }

    /// Test-only: `(running auto-resumed session ids, scheduled session ids)`.
    #[cfg(test)]
    pub(crate) async fn auto_resume_debug(&self) -> (Vec<Uuid>, Vec<Uuid>) {
        let state = self.inner.lock().await;
        (
            state.auto_resumed.iter().copied().collect(),
            state.auto_scheduled.iter().copied().collect(),
        )
    }

    /// Identify this exact runtime and displayed chat without extending the
    /// lifetime of a project switched away from during voice input.
    pub(crate) async fn dictation_target(
        &self,
        workspace: &str,
    ) -> Option<crate::dictation::Target> {
        let state = self.inner.lock().await;
        let runtime = state.runtime.as_ref()?;
        if state.retired || runtime.workspace_key != workspace {
            return None;
        }
        let session = state.session.as_ref();
        if session.is_some_and(|row| row.parent_id.is_some()) {
            return None;
        }
        Some(crate::dictation::Target {
            runtime: Arc::downgrade(runtime),
            chat: session.map(|row| (row.id, row.created_at)),
        })
    }

    /// Keep an uncommitted first review out of project counts, Home and
    /// search. Capture the reservation and rows together, then release the
    /// display lock before checking project directories or reading messages.
    async fn history_rows(&self, runtime: &Runtime) -> Result<Vec<SessionRecord>, String> {
        let state = self.inner.lock().await;
        let mut rows = runtime
            .repository
            .list_sessions()
            .map_err(|error| format!("failed to list sessions: {error}"))?;
        if let Some(reserved) = state.goal_reservation() {
            rows.retain(|row| row.id != reserved);
        }
        Ok(rows)
    }

    /// Clone the active runtime or return the stored clean error.
    async fn require_runtime(&self) -> Result<Arc<Runtime>, String> {
        let state = self.inner.lock().await;
        match &state.runtime {
            Some(runtime) if !state.retired => Ok(Arc::clone(runtime)),
            _ => Err(state.unavailable_error()),
        }
    }

    /// Test-only: the names of every tool registered on the active runtime
    /// (built-ins followed by the connected MCP tools). Used by T13 tests to
    /// prove a saved/disabled/removed MCP server's tools appear and disappear
    /// live without restarting the app.
    #[cfg(test)]
    pub(crate) async fn active_tool_names(&self) -> Vec<String> {
        let state = self.inner.lock().await;
        state
            .runtime
            .as_ref()
            .map(|runtime| {
                runtime
                    .tools
                    .iter()
                    .map(|tool| tool.name().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Test-only (T107): the live tool set of the displayed runtime (the same
    /// `live_tools()` list runners receive: redaction-wrapped built-ins, MCP,
    /// browser and question tools), for env-secret injection/redaction tests
    /// against the real runtime wiring without a provider turn.
    #[cfg(test)]
    pub(crate) async fn active_tool(
        &self,
        name: &str,
    ) -> Option<Arc<dyn opencode_core::tool::Tool>> {
        let state = self.inner.lock().await;
        let runtime = state.runtime.as_ref()?;
        runtime
            .live_tools()
            .into_iter()
            .find(|tool| tool.name() == name)
    }

    /// The runtime's effective paid classifications, independent of the
    /// persisted preferences and the current project's freshly read policy.
    #[cfg(test)]
    pub(crate) async fn classification_consent(&self) -> Option<(bool, bool)> {
        let state = self.inner.lock().await;
        let config = &state.runtime.as_ref()?.loaded.config;
        Some((config.openai_decisions, config.google_decisions))
    }

    /// Test-only (T107): the displayed runtime's canonical workspace root.
    #[cfg(test)]
    pub(crate) async fn active_workspace_root(&self) -> Option<PathBuf> {
        let state = self.inner.lock().await;
        state
            .runtime
            .as_ref()
            .map(|runtime| runtime.workspace_root.clone())
    }

    /// Test-only T70: the displayed runtime's workspace/model plus the first
    /// running turn's workspace/model and whether any turn is running. Kept
    /// shape-compatible with T64's `runtime_slots_debug` so view-while-running
    /// tests can assert the display runtime is independent from running turns.
    #[cfg(test)]
    pub(crate) async fn runtime_slots_debug(
        &self,
    ) -> (
        Option<String>,
        Option<String>,
        bool,
        Option<String>,
        Option<String>,
    ) {
        let state = self.inner.lock().await;
        let first = state.running.values().next();
        let first_model = first.map(|turn| {
            let agent = turn
                .runtime
                .repository
                .get_session(turn.session_id)
                .ok()
                .flatten()
                .map(|session| persisted_agent(&turn.runtime, &session))
                .unwrap_or_else(|| DEFAULT_AGENT_ID.to_owned());
            turn.runtime.effective_model_for_agent(&agent).id
        });
        (
            state
                .runtime
                .as_ref()
                .map(|runtime| runtime.workspace_key.clone()),
            first.map(|turn| turn.runtime.workspace_key.clone()),
            !state.running.is_empty(),
            state
                .runtime
                .as_ref()
                .map(|runtime| runtime.model.id.clone()),
            first_model,
        )
    }

    /// Test-only T70: every running turn as
    /// `(session_id, workspace_key, effective_model, agent)` in stable order.
    #[cfg(test)]
    pub(crate) async fn running_turns_debug(&self) -> Vec<(Uuid, String, String, String)> {
        let state = self.inner.lock().await;
        state
            .running
            .values()
            .map(|turn| {
                let session = turn
                    .runtime
                    .repository
                    .get_session(turn.session_id)
                    .ok()
                    .flatten();
                let agent = session
                    .as_ref()
                    .map(|session| persisted_agent(&turn.runtime, session))
                    .unwrap_or_else(|| DEFAULT_AGENT_ID.to_owned());
                let model = turn.runtime.effective_model_for_agent(&agent).id;
                (
                    turn.session_id,
                    turn.runtime.workspace_key.clone(),
                    model,
                    agent,
                )
            })
            .collect()
    }
}

/// Run a blocking Git worktree operation on a worker thread and flatten its
/// typed error to the clean IPC string.
async fn run_worktree_task<T, F>(task: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, crate::worktrees::WorktreeError> + Send + 'static,
{
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|error| format!("Worktree task failed: {error}"))?
        .map_err(|error| error.to_string())
}

/// Resolve the workspace opened by [`AppRuntime::start`].
pub(crate) fn startup_workspace(options: &DesktopOptions) -> PathBuf {
    if let Some(workspace) = &options.workspace_root {
        return workspace.clone();
    }
    if let Some(value) = std::env::var_os(WORKSPACE_ENV_VAR) {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    if let Ok(current) = std::env::current_dir() {
        #[cfg(windows)]
        let launcher_dir = windows_launcher_directory(
            &current,
            std::env::current_exe().ok().as_deref(),
            std::env::var_os("SystemRoot").map(PathBuf::from).as_deref(),
        );
        #[cfg(not(windows))]
        let launcher_dir = false;
        if current.parent().is_some() && !launcher_dir {
            return current;
        }
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        if !home.is_empty() {
            return PathBuf::from(home);
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Explorer shortcuts and updater restarts can inherit the installation
/// folder or System32. Neither should become the agent's implicit project.
#[cfg(any(windows, test))]
fn windows_launcher_directory(current: &Path, exe: Option<&Path>, system: Option<&Path>) -> bool {
    let matches = |path: &Path| current.as_os_str().eq_ignore_ascii_case(path.as_os_str());
    exe.and_then(Path::parent).is_some_and(matches)
        || system.is_some_and(|root| matches(root) || matches(&root.join("System32")))
}

/// Build the shared runtime for one workspace with the interactive permission
/// engine (so permission prompts reach the UI), mirroring the CLI/TUI wiring.
#[derive(Clone, Copy)]
enum ChatStart {
    Selected(AgentMode),
    Turn(AgentMode),
    Fresh(AgentMode),
}

impl From<AgentMode> for ChatStart {
    fn from(mode: AgentMode) -> Self {
        Self::Selected(mode)
    }
}

async fn build_runtime(
    options: &DesktopOptions,
    workspace_root: &Path,
    model: Option<String>,
    start: impl Into<ChatStart>,
    repository: Option<SqliteRepository>,
    snapshot_manager: Option<GitSnapshotManager>,
) -> Result<Runtime, RuntimeError> {
    let start = start.into();
    let mode = match start {
        ChatStart::Selected(mode) | ChatStart::Fresh(mode) | ChatStart::Turn(mode) => mode,
    };
    let mut runtime_options = RuntimeOptions::new(workspace_root)
        .with_mode(mode)
        .with_permission_mode(PermissionMode::Interactive);
    runtime_options.desktop_app_views = true;
    runtime_options.desktop_mockups = true;
    if let Some(repository) = repository {
        runtime_options = runtime_options.with_repository(repository);
    }
    if let Some(snapshot_manager) = snapshot_manager {
        runtime_options = runtime_options.with_snapshot_manager(snapshot_manager);
    }
    if let Some(model) = model {
        runtime_options = runtime_options.with_model(model);
    }
    if let Some(paths) = &options.paths {
        // Bind injected configuration to the same workspace identity on
        // first load and after edits. Otherwise a root alias (/var on macOS)
        // can change the path used for a skill's read rules after a toggle.
        runtime_options.workspace_root = canonicalize_workspace(workspace_root)?;
        let anchored = relocated_paths(paths, &runtime_options.workspace_root);
        runtime_options = runtime_options.with_paths(anchored);
    }
    if let Some(state_root) = &options.state_root {
        runtime_options = runtime_options.with_state_root(state_root.clone());
    }
    let mut runtime = match start {
        ChatStart::Selected(_) | ChatStart::Turn(_) => Runtime::build(runtime_options).await?,
        ChatStart::Fresh(_) => Runtime::build_fresh_chat(runtime_options).await?,
    };
    runtime.enable_context_estimates();
    // T38: the browser tools talk to the desktop BrowserManager through a
    // direct in-process bridge; they are registered on every runtime build so
    // model switches, workspace switches and config reloads keep them live.
    if let Some(browser) = &options.browser {
        runtime
            .tools
            .extend(crate::browser_tools::browser_tools(Arc::clone(browser)));
    }
    // T43: the desktop-only `question` tool asks through the shared broker.
    // Present on every AppRuntime build (including tests); never added by the
    // CLI/TUI `Runtime::build`, which has no UI to answer it.
    if let Some(questions) = &options.questions {
        runtime.attach_mcp_form_handler(Arc::new(crate::questions::DesktopMcpForms(Arc::clone(
            questions,
        ))));
        runtime
            .tools
            .push(Arc::new(crate::question_tools::QuestionTool::new(
                Arc::clone(questions),
            )));
    }
    // T111: the desktop-only `request_secret` tool asks through the shared
    // broker and checks/writes T107's store (project secrets target the
    // workspace captured from the tool call). Never added by the CLI/TUI
    // `Runtime::build`, which has no UI to answer a masked prompt.
    if let Some(secrets) = &options.secrets {
        let store = EnvSecretStore::from_paths(&runtime.loaded.paths);
        runtime
            .tools
            .push(Arc::new(crate::secret_tools::RequestSecretTool::new(
                Arc::clone(secrets),
                store,
            )));
    }
    Ok(runtime)
}

/// Point the project-scoped paths of an injected [`ConfigPaths`] at
/// `workspace_root`, keeping global config, auth and model catalog locations.
pub(crate) fn relocated_paths(base: &ConfigPaths, workspace_root: &Path) -> ConfigPaths {
    let mut paths = base.clone();
    let project_dir = workspace_root.join(".opencode");
    paths.workspace_root = workspace_root.to_path_buf();
    paths.project_config = workspace_root.join("opencode.toml");
    paths.project_opencode_dir = project_dir.clone();
    paths.project_commands_dir = project_dir.join("commands");
    paths.project_skills_dir = project_dir.join("skills");
    paths.project_agents_dir = project_dir.join("agents");
    paths.project_agent_alias_dir = project_dir.join("agent");
    paths.project_system_prompt = project_dir.join("system_prompt.md");
    paths
}

/// Actionable startup/rebuild error message including the workspace path and
/// the underlying `ConfigError`/`StorageError`/... text.
fn startup_error_message(workspace: &Path, error: &RuntimeError) -> String {
    format!(
        "TruongCode could not start its local runtime for `{}`: {error}",
        workspace.display()
    )
}

fn local_session_row(runtime: &Runtime, session: &SessionRecord) -> SessionDto {
    let mut dto = SessionDto::from(session);
    if session.parent_id.is_none() && session.workspace_path == runtime.workspace_key {
        dto.fork_origin = runtime
            .repository
            .session_fork_origin(session.id, &runtime.workspace_key)
            .ok()
            .flatten();
    }
    dto
}

const FORK_UNAVAILABLE: &str = "These chats are no longer linked in this workspace.";

/// Keep history and lineage constraints mutually exclusive. Both must be
/// checked again after a runtime build that released the state lock.
enum DisplayTarget<'a> {
    Any,
    Local(&'a session_load::Selection),
    Fork(ForkLink<'a>),
    Closed {
        workspace: &'a str,
        created_at: i64,
    },
    Archived {
        workspace: &'a str,
        created_at: i64,
        legacy: bool,
    },
}

impl DisplayTarget<'_> {
    fn prepare(
        &self,
        state: &Inner,
        runtime: &Runtime,
        session: &SessionRecord,
    ) -> Result<PreparedDisplay, String> {
        let prepared = prepare_display(runtime, session)?;
        // Replay may load a long history. Check the links again just before
        // installing it: a different window can move an ancestor meanwhile.
        if let Self::Local(selection) = self {
            selection.check(state, runtime, &prepared.session)?;
        }
        Ok(prepared)
    }

    fn check(
        &self,
        state: &Inner,
        runtime: &Runtime,
        session: &SessionRecord,
    ) -> Result<(), String> {
        match self {
            Self::Local(selection) => selection.check(state, runtime, session),
            Self::Fork(edge) if !edge.current(state, runtime, session) => {
                Err(FORK_UNAVAILABLE.to_owned())
            }
            Self::Archived {
                workspace,
                created_at,
                legacy,
            } => {
                if session.parent_id.is_some()
                    || session.workspace_path != *workspace
                    || session.created_at != *created_at
                    || !runtime
                        .repository
                        .matches_archived_owner(session.id, workspace, *created_at, *legacy)
                        .map_err(|_| "Cannot verify archived chats.".to_owned())?
                {
                    return Err("The archived chat has moved or changed.".to_owned());
                }
                Ok(())
            }
            Self::Closed {
                workspace,
                created_at,
            } => {
                let owners = runtime
                    .repository
                    .unarchived_session_owners(&[session.id], false)
                    .map_err(|_| "Cannot verify closed chats.".to_owned())?;
                if session.parent_id.is_some()
                    || workspace.trim().is_empty()
                    || session.workspace_path != *workspace
                    || session.created_at != *created_at
                    || !matches!(owners.as_slice(), [(_, path, at)] if path == workspace && at == created_at)
                {
                    return Err("The closed chat has moved or changed.".to_owned());
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

/// An origin link grants no cross-workspace jump. Verify from the live
/// displayed chat and current database each time, including after a rebuild.
struct ForkLink<'a> {
    from: Uuid,
    workspace: &'a str,
}

impl ForkLink<'_> {
    fn current(&self, state: &Inner, runtime: &Runtime, target: &SessionRecord) -> bool {
        if target.parent_id.is_some()
            || target.id == self.from
            || target.workspace_path != self.workspace
            || runtime.workspace_key != self.workspace
            || state.session.as_ref().is_none_or(|s| {
                s.id != self.from || s.workspace_path != self.workspace || s.parent_id.is_some()
            })
            || state
                .runtime
                .as_ref()
                .is_none_or(|rt| rt.workspace_key != self.workspace)
        {
            return false;
        }
        runtime
            .repository
            .session_lineage(self.from, self.workspace)
            .is_ok_and(|links| {
                links.is_some_and(|l| {
                    l.origin
                        .is_some_and(|origin| origin.session_id == target.id)
                        || l.forks.iter().any(|copy| copy.session_id == target.id)
                })
            })
    }
}

/// Sessions recorded for the runtime's workspace, newest first.
fn workspace_sessions(
    runtime: &Runtime,
    reserved: Option<Uuid>,
) -> Result<Vec<SessionDto>, String> {
    let sessions = runtime
        .repository
        .list_sessions_for_workspace(&runtime.workspace_key, None)
        .map_err(|error| format!("failed to list sessions: {error}"))?;
    // Resolve once per list. A corrupt or unavailable side table should
    // never prevent the user from opening a saved conversation.
    let origins = runtime
        .repository
        .workspace_fork_origins(&runtime.workspace_key)
        .unwrap_or_default();
    Ok(sessions
        .iter()
        .filter(|session| Some(session.id) != reserved)
        .map(|session| {
            let mut dto = SessionDto::from(session);
            dto.fork_origin = origins.get(&session.id).copied();
            dto
        })
        .collect())
}

/// Native archive protection also applies before the webview has loaded
/// preferences. The storage write rechecks eligibility before deleting.
fn empty_session_candidates(runtime: &Runtime) -> Result<Vec<(Uuid, String)>, String> {
    runtime
        .repository
        .empty_session_candidates()
        .map_err(|error| format!("failed to identify empty sessions: {error}"))
}

/// Match the viewer and composer Unicode formatting checks, including
/// line/paragraph separators and the reserved slot among bidi isolates.
fn format_control(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}'
        | '\u{890}'..='\u{891}' | '\u{8e2}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
        | '\u{fff9}'..='\u{fffb}' | '\u{110bd}' | '\u{110cd}' | '\u{13430}'..='\u{1343f}'
        | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0001}'
        | '\u{e0020}'..='\u{e007f}'
    )
}

/// Parse a session id argument or return the clean, user-facing error.
fn parse_session_id(session_id: &str) -> Result<Uuid, String> {
    Uuid::parse_str(session_id.trim())
        .map_err(|error| format!("invalid session id `{session_id}`: {error}"))
}

/// Map a [`QuestionError`] to the clean string a Tauri command returns.
fn question_error_message(error: QuestionError) -> String {
    error.to_string()
}

/// Parse a message id argument or return the clean, user-facing error.
fn parse_message_id(message_id: &str) -> Result<Uuid, String> {
    Uuid::parse_str(message_id.trim())
        .map_err(|error| format!("invalid message id `{message_id}`: {error}"))
}

/// Direction of one snapshot-history command (T58).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapshotDirection {
    /// Restore the newest still-undoable persisted snapshot.
    Undo,
    /// Restore the newest in-memory redo point.
    Redo,
}

/// Fork title: `"{source} (fork)"`, truncating the source part so the whole
/// title stays within [`SESSION_TITLE_MAX_CHARS`]. Untitled sources become
/// `"Untitled session (fork)"`.
fn fork_title(source_title: &str) -> String {
    const SUFFIX: &str = " (fork)";
    let trimmed = source_title.trim();
    let base = if trimmed.is_empty() {
        "Untitled session"
    } else {
        trimmed
    };
    let max_base = SESSION_TITLE_MAX_CHARS.saturating_sub(SUFFIX.chars().count());
    let mut truncated: String = base.chars().take(max_base).collect();
    while truncated.chars().last().is_some_and(char::is_whitespace) {
        truncated.pop();
    }
    format!("{truncated}{SUFFIX}")
}

/// Parse a `set_reasoning_effort` argument: `None`, blank or `"default"` map
/// to `Default` (no explicit effort); known effort names parse; unknown values
/// are a clean error naming the accepted variants.
fn parse_reasoning_effort_arg(raw: Option<&str>) -> Result<Option<ReasoningEffort>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
        return Ok(None);
    }
    ReasoningEffort::parse(trimmed).map(Some).ok_or_else(|| {
        format!(
            "unknown reasoning effort `{trimmed}`; expected one of default, minimal, low, medium, high, xhigh, max, persistent"
        )
    })
}

/// Shared project visibility for Home, scoped recents and full-text
/// search. Compare exact stored keys before any path check or result cap.
fn visible_history(
    runtime: &Runtime,
    workspace: Option<&str>,
    mut sessions: Vec<SessionRecord>,
) -> Result<(Vec<ProjectDto>, Vec<SessionRecord>), String> {
    if let Some(path) = workspace {
        sessions.retain(|session| session.workspace_path == path);
    }
    let mut projects = projects_from_sessions(&sessions, &runtime.workspace_key);
    if let Some(path) = workspace {
        projects.retain(|project| project.path == path);
        if projects.is_empty() {
            return Err("This project is no longer available.".to_owned());
        }
    }
    let visible: BTreeSet<&str> = projects
        .iter()
        .map(|project| project.path.as_str())
        .collect();
    sessions.retain(|session| {
        session.parent_id.is_none() && visible.contains(session.workspace_path.as_str())
    });
    Ok((projects, sessions))
}

const HOME_PAGE_CHANGED: &str = "Recent sessions changed. Refresh the list and try again.";

/// A page can be revisited only while the visible, ordered metadata is
/// unchanged. This uses the same process-local strategy as session search,
/// without retaining any rows or returning profile paths to the webview.
pub(crate) fn order_home_sessions(
    owner: &str,
    database: &Path,
    workspace: Option<&str>,
    sessions: &mut [SessionRecord],
    anchor: Option<&HomePageAnchor>,
) -> Result<Option<HomePage>, String> {
    use std::hash::{BuildHasher, Hash, Hasher, RandomState};
    use std::sync::LazyLock;
    static STATE: LazyLock<RandomState> = LazyLock::new(RandomState::new);

    sessions.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| right.created_at.cmp(&left.created_at))
            .then_with(|| left.id.cmp(&right.id))
    });
    if sessions.len() <= HOME_SESSION_LIMIT {
        return if anchor.is_none() {
            Ok(None)
        } else {
            Err(HOME_PAGE_CHANGED.into())
        };
    }
    let offset = anchor.map_or(0, |a| a.offset);
    let project = sessions[0].workspace_path.as_str();
    // A single project can fill the global page. Give that exact project
    // its own continuation without making the client fetch page one twice.
    let uniform = workspace.is_none()
        && offset == 0
        && sessions[..HOME_SESSION_LIMIT]
            .iter()
            .all(|row| row.workspace_path == project);
    let mut unique = std::collections::HashSet::with_capacity(sessions.len());
    let mut state = STATE.build_hasher();
    let mut project_state = STATE.build_hasher();
    let mut project_count = 0;
    for row in sessions.iter() {
        if row.id.is_nil() || !unique.insert(row.id) {
            return Err(HOME_PAGE_CHANGED.into());
        }
        let metadata = (
            row.id,
            &row.workspace_path,
            row.created_at,
            row.updated_at,
            &row.title,
            row.mode,
            &row.model_id,
        );
        metadata.hash(&mut state);
        if uniform && row.workspace_path == project {
            metadata.hash(&mut project_state);
            project_count += 1;
        }
    }
    let destination_for = |workspace: Option<&str>, fingerprint, offset| HomePageAnchor {
        offset,
        stamp: format!(
            "{:016x}",
            STATE.hash_one((owner, database, workspace, fingerprint, offset))
        ),
    };
    let destination = |offset| destination_for(workspace, state.finish(), offset);
    let current = destination(offset);
    if offset >= sessions.len() || anchor.is_some_and(|a| *a != current) {
        return Err(HOME_PAGE_CHANGED.into());
    }
    Ok(Some(HomePage {
        offset,
        stamp: current.stamp,
        project_older: (project_count > HOME_SESSION_LIMIT)
            .then(|| destination_for(Some(project), project_state.finish(), HOME_SESSION_LIMIT)),
        newer: offset.checked_sub(HOME_SESSION_LIMIT).map(destination),
        older: offset
            .checked_add(HOME_SESSION_LIMIT)
            .filter(|next| *next < sessions.len())
            .map(destination),
    }))
}

/// Newest top-level sessions across the visible projects, capped after
/// applying the optional project filter. Never load messages for this view.
fn home_overview_for(
    runtime: &Runtime,
    workspace: Option<&str>,
    rows: Vec<SessionRecord>,
    anchor: Option<&HomePageAnchor>,
) -> Result<HomeOverview, String> {
    let (projects, mut sessions) = visible_history(runtime, workspace, rows)?;
    let page = order_home_sessions(
        &runtime.workspace_key,
        &runtime.db_path,
        workspace,
        &mut sessions,
        anchor,
    )?;
    let recent = sessions
        .iter()
        .skip(page.as_ref().map_or(0, |p| p.offset))
        .take(HOME_SESSION_LIMIT)
        .map(HomeSessionDto::from)
        .collect();
    Ok(HomeOverview {
        workspace_path: runtime.workspace_key.clone(),
        page,
        projects,
        sessions: recent,
        running_session_ids: Vec::new(),
    })
}

/// Pure grouping/sort step behind [`AppRuntime::list_projects`].
///
/// Every persisted session contributes to its workspace group: top-level
/// sessions increment `session_count` and any session can bump `updated_at`.
/// The active workspace is always present; every other group survives only
/// while its directory still exists on disk.
fn projects_from_sessions(sessions: &[SessionRecord], current: &str) -> Vec<ProjectDto> {
    #[derive(Clone, Copy, Default)]
    struct ProjectAccumulator {
        session_count: u32,
        updated_at: i64,
    }

    let mut grouped: BTreeMap<String, ProjectAccumulator> = BTreeMap::new();
    for session in sessions {
        let entry = grouped.entry(session.workspace_path.clone()).or_default();
        if session.parent_id.is_none() {
            entry.session_count = entry.session_count.saturating_add(1);
        }
        entry.updated_at = entry.updated_at.max(session.updated_at);
    }
    grouped.entry(current.to_owned()).or_default();

    let mut projects: Vec<ProjectDto> = grouped
        .into_iter()
        .filter(|(path, _)| path == current || Path::new(path).is_dir())
        .map(|(path, entry)| ProjectDto {
            name: project_name(&path),
            path,
            session_count: entry.session_count,
            updated_at: entry.updated_at,
        })
        .collect();
    projects.sort_by(|left, right| {
        let left_current = left.path == current;
        let right_current = right.path == current;
        right_current
            .cmp(&left_current)
            .then_with(|| right.updated_at.cmp(&left.updated_at))
            .then_with(|| left.path.cmp(&right.path))
    });
    projects
}

// ---------------------------------------------------------------------------
// T89: move a session to another known workspace / worktree
// ---------------------------------------------------------------------------

/// One location collected while building the T89 move-target catalog.
#[derive(Debug, Clone)]
struct CollectedMoveLocation {
    path: String,
    name: String,
    kind: MoveTargetKind,
    branch: Option<String>,
}

/// T89: a project group under construction. For a Git repository the group is
/// keyed by the primary checkout (`repo_root`) and holds every known project
/// root of that repository plus its worktrees; non-Git projects are standalone
/// groups keyed by their own root.
#[derive(Debug, Clone)]
struct MoveGroupBuilder {
    updated_at: i64,
    roots: Vec<String>,
    worktrees: Vec<CollectedMoveLocation>,
}

/// T89: validated target catalog for one session. `allowed` is the exact set
/// of canonical workspace keys a move may target (every listed location).
#[derive(Debug, Clone)]
struct MoveTargetCatalog {
    groups: Vec<MoveTargetGroup>,
    allowed: BTreeSet<String>,
    warnings: Vec<String>,
}

/// T89: a canonicalized, allowed target returned from [`validate_move_target`].
#[derive(Debug)]
struct ValidatedMoveTarget {
    directory: crate::worktrees::WorkspaceDirectory,
    /// Normalized (`/`) canonical workspace key stored on the session row.
    key: String,
    /// Canonical directory path used to build the target display runtime.
    path: PathBuf,
}

/// Fetch-or-create one move-target group builder, keeping the newest
/// `updated_at` seen for any project in that group.
fn move_group_entry<'a>(
    builders: &'a mut BTreeMap<String, MoveGroupBuilder>,
    key: &str,
    updated_at: i64,
) -> &'a mut MoveGroupBuilder {
    let entry = builders
        .entry(key.to_owned())
        .or_insert_with(|| MoveGroupBuilder {
            updated_at,
            roots: Vec::new(),
            worktrees: Vec::new(),
        });
    entry.updated_at = entry.updated_at.max(updated_at);
    entry
}

/// T89: build the complete set of safe move targets for `session_workspace`.
///
/// Known projects are the same groups `list_projects` returns for the current
/// session history (existing workspace directories plus the active workspace).
/// For every known project the project root is always a target; Git projects
/// additionally list every worktree of their repository (the primary checkout
/// included, worktrees of *any* known project). A linked worktree that is
/// itself a known project does not create a duplicate group: it is listed
/// under its repository's group. Missing/pruned worktrees are skipped (their
/// canonical directory does not exist) so they can never be targeted.
///
/// Worktree enumeration runs Git, so callers invoke this on a blocking worker
/// (never with the runtime mutex held). Failures other than "not a Git
/// repository" keep the project root targetable and produce a non-fatal
/// warning for the dialog's Retry affordance.
fn build_move_target_catalog(
    sessions: &[SessionRecord],
    active_key: &str,
    session_workspace: &str,
    data_dir: &Path,
) -> MoveTargetCatalog {
    // Use the same physical path spelling as Runtime and validate_move_target.
    // Raw Windows canonical paths have a verbatim prefix absent from SQLite.
    let current_key = canonicalize_workspace(Path::new(session_workspace))
        .map(|path| normalize_path(&path))
        .unwrap_or_else(|_| session_workspace.to_owned());
    let projects = projects_from_sessions(sessions, active_key);
    let mut warnings: Vec<String> = Vec::new();
    let mut builders: BTreeMap<String, MoveGroupBuilder> = BTreeMap::new();

    for project in &projects {
        let project_key = match canonicalize_workspace(Path::new(&project.path)) {
            Ok(canonical) if canonical.is_dir() => normalize_path(&canonical),
            // Stale/missing directory: unusable as a target (the active
            // workspace is still reported by `list_projects` when missing).
            _ => continue,
        };
        match crate::worktrees::list_worktrees(Path::new(&project.path), data_dir) {
            Ok(list) => {
                let group_key = canonicalize_workspace(Path::new(&list.repo_root))
                    .map(|path| normalize_path(&path))
                    .unwrap_or_else(|_| project_key.clone());
                let collected: Vec<CollectedMoveLocation> = list
                    .worktrees
                    .iter()
                    .filter_map(|worktree| {
                        let canonical = canonicalize_workspace(Path::new(&worktree.path)).ok()?;
                        if !canonical.is_dir() {
                            return None;
                        }
                        let path = normalize_path(&canonical);
                        Some(CollectedMoveLocation {
                            name: project_name(&path),
                            path,
                            kind: if worktree.is_main {
                                MoveTargetKind::Root
                            } else {
                                MoveTargetKind::Worktree
                            },
                            branch: worktree.branch.clone(),
                        })
                    })
                    .collect();
                // The known project itself is always a root target of its
                // repository group, even when it is not the primary checkout
                // (a linked worktree project or a workspace in a subdirectory).
                let entry = move_group_entry(&mut builders, &group_key, project.updated_at);
                if !entry.roots.iter().any(|root| root == &project_key) {
                    entry.roots.push(project_key.clone());
                }
                for location in collected {
                    if !entry
                        .worktrees
                        .iter()
                        .any(|known| known.path == location.path)
                    {
                        entry.worktrees.push(location);
                    }
                }
            }
            Err(crate::worktrees::WorktreeError::NotGitRepository) => {
                let entry = move_group_entry(&mut builders, &project_key, project.updated_at);
                if !entry.roots.iter().any(|root| root == &project_key) {
                    entry.roots.push(project_key.clone());
                }
            }
            Err(error) => {
                let entry = move_group_entry(&mut builders, &project_key, project.updated_at);
                if !entry.roots.iter().any(|root| root == &project_key) {
                    entry.roots.push(project_key.clone());
                }
                let warning = format!("Could not list worktrees for `{}`: {error}", project.path);
                if !warnings.contains(&warning) {
                    warnings.push(warning);
                }
            }
        }
    }

    let mut built: Vec<(i64, MoveTargetGroup)> = Vec::new();
    let mut allowed: BTreeSet<String> = BTreeSet::new();
    for (group_key, builder) in builders {
        let mut locations: Vec<MoveTargetLocation> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        // Worktree rows in Git order first (the primary checkout is `Root`).
        for worktree in &builder.worktrees {
            if !seen.insert(worktree.path.clone()) {
                continue;
            }
            locations.push(MoveTargetLocation {
                path: worktree.path.clone(),
                name: worktree.name.clone(),
                kind: worktree.kind,
                branch: worktree.branch.clone(),
                is_current: worktree.path == current_key,
                is_active: worktree.path == active_key,
            });
        }
        // Known project roots not covered by the worktree list (subdirectory
        // workspaces, non-Git projects).
        for root in &builder.roots {
            if !seen.insert(root.clone()) {
                continue;
            }
            locations.push(MoveTargetLocation {
                path: root.clone(),
                name: project_name(root),
                kind: MoveTargetKind::Root,
                branch: None,
                is_current: *root == current_key,
                is_active: *root == active_key,
            });
        }
        if locations.is_empty() {
            continue;
        }
        // A project group lists its primary root first, then worktrees.
        if let Some(index) = locations
            .iter()
            .position(|location| location.kind == MoveTargetKind::Root)
        {
            if index > 0 {
                let root = locations.remove(index);
                locations.insert(0, root);
            }
        }
        for location in &locations {
            allowed.insert(location.path.clone());
        }
        let is_current = locations.iter().any(|location| location.is_current);
        let is_active = locations.iter().any(|location| location.is_active);
        let group_name = project_name(&group_key);
        built.push((
            builder.updated_at,
            MoveTargetGroup {
                project_path: group_key,
                project_name: group_name,
                is_current,
                is_active,
                locations,
            },
        ));
    }
    built.sort_by(|(left_updated, left), (right_updated, right)| {
        right
            .is_current
            .cmp(&left.is_current)
            .then_with(|| right.is_active.cmp(&left.is_active))
            .then_with(|| right_updated.cmp(left_updated))
            .then_with(|| left.project_path.cmp(&right.project_path))
    });
    MoveTargetCatalog {
        groups: built.into_iter().map(|(_, group)| group).collect(),
        allowed,
        warnings,
    }
}

/// T89: canonicalize a requested move target and require it to be one of the
/// catalog's known safe locations. The canonical path comparison rejects
/// arbitrary directories, missing paths, regular files and symlink escapes
/// (a symlink resolving outside the known set canonicalizes to that location).
fn validate_move_target(
    raw: &str,
    allowed: &BTreeSet<String>,
) -> Result<ValidatedMoveTarget, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(MOVE_SESSION_EMPTY_TARGET_ERROR.to_owned());
    }
    let canonical = canonicalize_workspace(Path::new(raw)).map_err(|_| {
        format!(
            "Cannot move the session to `{raw}`: the folder does not exist or cannot be opened."
        )
    })?;
    if !canonical.is_dir() {
        return Err(format!(
            "Cannot move the session to `{raw}`: the target is not a folder."
        ));
    }
    let key = normalize_path(&canonical);
    if !allowed.contains(&key) {
        return Err(format!(
            "Cannot move the session to `{raw}`: it is not a known project workspace or worktree."
        ));
    }
    let directory = crate::worktrees::WorkspaceDirectory::open(&canonical).map_err(|_| {
        "Could not verify the destination directory. Refresh the list and try again.".to_owned()
    })?;
    Ok(ValidatedMoveTarget {
        directory,
        key,
        path: canonical,
    })
}

impl crate::dto::FastTarget {
    fn matches_display(&self, state: &Inner, runtime: &Runtime) -> bool {
        let Some(model) = runtime.exact_primary_model(&state.agent) else {
            return false;
        };
        self.session_id == state.session.as_ref().map(|s| s.id)
            && self.workspace == runtime.workspace_key
            && self.agent == state.agent
            && self.mode == state.mode
            && self.provider == model.provider
            && self.model_id == model.id
            && runtime.supports_fast_model(model)
    }
}

/// Models available for new selections in declaration order.
fn models(runtime: &Runtime) -> Vec<ModelDto> {
    opencode_integrations::config::selectable_model_routes(&runtime.loaded.catalog)
        .map(|route| ModelDto {
            pricing_unknown: !opencode_integrations::config::model_pricing_known(
                &runtime.loaded.catalog,
                route.model,
            ),
            supports_fast: runtime.supports_fast_model(route.model),
            cache_in_input: Some(route.provider.kind == opencode_core::ProviderKind::OpenAiCompat),
            ..ModelDto::from(route.model)
        })
        .collect()
}

/// T87: map the manager's live catalog change kind onto the wire event enum.
fn catalog_event_kind(kind: McpCatalogChangeKind) -> McpCatalogEventKind {
    match kind {
        McpCatalogChangeKind::Tools => McpCatalogEventKind::Tools,
        McpCatalogChangeKind::Prompts => McpCatalogEventKind::Prompts,
        McpCatalogChangeKind::Resources => McpCatalogEventKind::Resources,
        McpCatalogChangeKind::ResourceUpdated => McpCatalogEventKind::ResourceUpdated,
        McpCatalogChangeKind::Subscriptions => McpCatalogEventKind::Subscriptions,
    }
}

/// A server edit may rebuild the runtime before it can safely drop an old
/// account. Keep the identity observed before committing that edit, including
/// absence, independent of any newer browser flow or external writer.
struct McpSignOut {
    server: String,
    generation: u64,
    store: OAuthTokenStore,
    reviewed: Option<StoredServerAuth>,
}

impl McpSignOut {
    fn store() -> Result<OAuthTokenStore, String> {
        OAuthTokenStore::default_store().ok_or_else(|| {
            "Could not locate the TruongCode data directory for the OAuth token store.".to_owned()
        })
    }

    fn capture(state: &Inner, server: &str) -> Result<Self, String> {
        let store = Self::store()?;
        let reviewed = store
            .read_server(server)
            .map_err(|error| error.message().to_owned())?;
        Ok(Self::new(state, server, store, reviewed))
    }

    fn capture_many(state: &Inner, servers: &[String]) -> Result<Vec<Self>, String> {
        if servers.is_empty() {
            return Ok(Vec::new());
        }
        let store = Self::store()?;
        let mut reviewed = store
            .read_servers(servers.iter().map(String::as_str))
            .map_err(|error| error.message().to_owned())?;
        Ok(servers
            .iter()
            .map(|server| Self::new(state, server, store.clone(), reviewed.remove(server)))
            .collect())
    }

    fn new(
        state: &Inner,
        server: &str,
        store: OAuthTokenStore,
        reviewed: Option<StoredServerAuth>,
    ) -> Self {
        Self {
            server: server.to_owned(),
            generation: state.mcp_auth_generations.get(server).copied().unwrap_or(0),
            store,
            reviewed,
        }
    }

    fn invalidate(&self, state: &mut Inner) -> bool {
        let current = state
            .mcp_auth_generations
            .entry(self.server.clone())
            .or_default();
        if *current != self.generation {
            return false;
        }
        *current = current.saturating_add(1);
        state.mcp_auth_overrides.remove(&self.server);
        true
    }

    async fn revoke(
        self,
        action: Option<(&AppRuntime, &mcp_auth_review::Review)>,
    ) -> Result<(), String> {
        let Some(reviewed) = self.reviewed else {
            return Ok(());
        };
        // A rebuild may have taken some time. Avoid even contacting the
        // endpoint when another client has already replaced this account.
        let current = self
            .store
            .read_server(&self.server)
            .map_err(|error| error.message().to_owned())?;
        if current.as_ref() != Some(&reviewed) {
            return Err(
                "The MCP sign-in changed. Review the current account before signing out."
                    .to_owned(),
            );
        }
        if let Some((app, owner)) = action {
            let state = app.inner.lock().await;
            if !mcp_auth_review::idle(&state) {
                return Err(mcp_auth_review::CHANGED.into());
            }
            owner.check_account(app, &state)?;
        }
        let outcome = revoke_stored_tokens(&self.server, &reviewed, REVOCATION_TIMEOUT).await;
        if outcome.attempted && !outcome.revoked {
            tracing::debug!(target: "truongcode::mcp_auth", "MCP token revocation failed, attempting local sign-out");
        }
        let _guard = if let Some((app, owner)) = action {
            let state = app.inner.lock().await;
            if !mcp_auth_review::idle(&state) {
                return Err(mcp_auth_review::CHANGED.into());
            }
            owner.check(app, &state)?;
            Some(state)
        } else {
            None
        };
        // Compare once more under the writer lease, acquired after transport.
        self.store
            .remove_server_if_current(&self.server, &reviewed)
            .map_err(|error| error.message().to_owned())
    }
}

/// Non-fatal MCP startup outcomes surfaced to the UI as warnings.
fn mcp_warnings(runtime: &Runtime) -> Vec<String> {
    runtime
        .mcp_outcomes
        .iter()
        .filter_map(|outcome| match outcome {
            McpServerOutcome::Failed { name, error } => {
                Some(format!("MCP server `{name}` was skipped: {error}"))
            }
            McpServerOutcome::Disabled { name } => Some(format!("MCP server `{name}` is disabled")),
            McpServerOutcome::Connected(_) => None,
        })
        .collect()
}

/// Stop owns the parent even when its storage row is no longer readable.
/// Separately admitted turns and foreign workspaces own their own prompts.
fn subtree_session_ids(state: &Inner, turn: &RunningTurn) -> Vec<Uuid> {
    let independent = state
        .running
        .keys()
        .chain(&state.pending_turns)
        .copied()
        .collect();
    let mut ids = vec![turn.session_id];
    if let Ok(workers) = turn.runtime.repository.owned_worker_ids(
        turn.session_id,
        &turn.runtime.workspace_key,
        &independent,
    ) {
        ids.extend(workers);
    }
    ids
}

/// T70: settle a finished turn in the registry. Removes only that session's
/// entry (other concurrent turns keep running), repairs the displayed idle
/// runner when needed, and flushes + retires the turn's own bridge/runtime so
/// final events (`TurnFinished`, last deltas, title updates) still arrive. A
/// transition/shutdown that already removed the entry owns its cleanup; in
/// that case this is a no-op.
async fn finish_running_turn(
    inner: &Arc<Mutex<Inner>>,
    session_id: Uuid,
    turn_runner: &Arc<AgentRunner>,
    completed: bool,
) {
    let mut state = inner.lock().await;
    let is_current = state
        .running
        .get(&session_id)
        .is_some_and(|turn| Arc::ptr_eq(&turn.runner, turn_runner));
    if !is_current {
        return;
    }
    let turn = state.running.remove(&session_id);
    if let Some(turn) = turn.as_ref() {
        if let Some(slot) = state.aside.as_mut() {
            slot.finish(turn);
        }
        if let Some(conversation) = state.aside_history.as_mut() {
            conversation.finish(turn);
        }
        if let Some(proposal) = state.proposed_move.as_mut() {
            proposal.finish(turn, completed);
        }
        session_control::finish_queued_review(turn);
        queued_files::finish(&mut state, turn, completed);
    }
    state.turn_tasks.remove(&session_id);
    state.auto_resumed.remove(&session_id);
    // Make sure the displayed session has a usable idle runner for its next
    // send. The displayed runtime never runs turns itself (each turn has its
    // own runtime), so in the common case its idle runner is still valid; it
    // is rebuilt when missing, cancelled, or bound to another session.
    if let (Some(display_runtime), Some(displayed)) = (state.runtime.clone(), state.session.clone())
    {
        let displayed_running = state.running.contains_key(&displayed.id);
        if !displayed_running {
            let needs_fresh = state
                .runner
                .as_ref()
                .is_none_or(|runner| runner.session_id() != displayed.id || runner.is_cancelled());
            if needs_fresh {
                let agent = persisted_agent(&display_runtime, &displayed);
                if state.agent != agent && displayed.id == session_id {
                    state.agent = agent.clone();
                }
                let fresh = build_runner(&display_runtime, &displayed, &agent, displayed.mode);
                state.runner = Some(Arc::new(fresh));
            }
        }
    }
    state.sync_running_summary();
    state.retiring_tasks.retain(|task| !task.is_finished());
    if let Some(turn) = turn {
        // T70: `run_turn` returns before its detached title task finishes, so
        // keep the turn's bridge/runtime alive for a short grace window to
        // forward the late `SessionUpdated` title event. The bridge stop then
        // flushes final events (TurnFinished was already published) before the
        // runtime shuts down. Shutdown joins these tasks too.
        // The receipt and resources belong to this exact turn connection,
        // never the idle display runtime or a replacement MCP session.
        let lease = mcp_apps::retain(&mut state, &turn, completed);
        // Only the title bridge and preview connection outlive a turn.
        // Release its worktree reservation, runner and goal guards here
        // so an idle checkout can be switched or removed immediately.
        let RunningTurn {
            id,
            bridge,
            runtime,
            ..
        } = turn;
        let owner = Arc::downgrade(inner);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(TURN_RETIRE_GRACE).await;
            if let Some(release) = lease {
                mcp_apps::retire(owner, id, bridge, runtime, release).await;
            } else {
                retire_runtime(bridge, Some(runtime)).await;
            }
        });
        state.retiring_tasks.push(handle);
    }
    drop(state);
}

/// Stop an old bridge and shut down its runtime so MCP/LSP children are reaped.
async fn retire_runtime(old_bridge: Option<BridgeHandle>, old_runtime: Option<Arc<Runtime>>) {
    if let Some(bridge) = old_bridge {
        bridge.stop().await;
    }
    if let Some(runtime) = old_runtime {
        runtime.shutdown().await;
    }
}

/// Wait (bounded) for a turn task to finish after cancellation, aborting it if
/// it does not wind down in time.
async fn join_turn_task(task: JoinHandle<()>) {
    let mut task = task;
    if tokio::time::timeout(TURN_JOIN_TIMEOUT, &mut task)
        .await
        .is_err()
    {
        task.abort();
        let _ = task.await;
    }
}

#[cfg(test)]
#[test]
fn classic_fork_waits_for_reserved_sends_before_claiming_a_transition() {
    let mut state = Inner::new(AgentMode::Build);
    let target = Uuid::new_v4();
    let other = Uuid::new_v4();
    assert!(state.check_fork_target(target).is_ok());
    state.pending_turns.insert(target);
    assert!(state.check_fork_target(target).is_err());
    state.pending_turns.remove(&target);
    state.pending_turns.insert(other);
    assert!(state.check_fork_target(target).is_err());
    assert!(state.pending_turns.contains(&other));
    state.pending_turns.clear();
    state.pending_new_session = true;
    assert!(state.check_fork_target(target).is_err());
    state.pending_new_session = false;
    assert!(state.check_fork_target(target).is_ok());
}

#[cfg(test)]
#[test]
fn project_open_refuses_display_reservations_without_blocking_hidden_chats() {
    let mut state = Inner::new(AgentMode::Build);
    let visible = Uuid::new_v4();
    state.pending_turns.insert(Uuid::new_v4());
    assert!(state.check_project_switch(None).is_ok());
    state.pending_new_session = true;
    assert!(state.check_project_switch(None).is_err());
    state.session = Some(SessionRecord {
        id: visible,
        parent_id: None,
        title: "Visible".into(),
        workspace_path: "workspace".into(),
        mode: AgentMode::Build,
        model_id: "fixture".into(),
        created_at: 1,
        updated_at: 1,
    });
    assert!(state.check_project_switch(None).is_err());
    state.pending_new_session = false;
    assert!(state.check_project_switch(None).is_ok());
    state.pending_turns.insert(visible);
    assert!(state.check_project_switch(None).is_err());
    assert!(state.check_project_switch(Some(visible)).is_err());
}

#[cfg(test)]
#[test]
fn quit_checks_hidden_turns_and_live_reservations_even_with_an_idle_display() {
    use crate::quit::{Task, Work};
    let mut state = Inner::new(AgentMode::Build);
    let hidden = Uuid::new_v4();
    let goal = Uuid::new_v4();
    let scheduled = Uuid::new_v4();
    let handoff = Arc::new(());
    let removal = Arc::new(());
    assert!(state.quit_work().is_empty());
    state.pending_turns.insert(hidden);
    state.pending_new_session = true;
    state.sync_running_summary();
    assert!(state.busy);
    assert!(state.quit_work().contains(&Task::NewSession));
    state.session = Some(SessionRecord {
        id: Uuid::new_v4(),
        parent_id: None,
        title: "Visible".into(),
        workspace_path: "workspace".into(),
        mode: AgentMode::Build,
        model_id: "fixture".into(),
        created_at: 1,
        updated_at: 1,
    });
    state.pending_new_goal = Some(goal);
    state
        .pending_handoffs
        .push((hidden, Arc::downgrade(&handoff)));
    state.removing_worktree = Arc::downgrade(&removal);
    state.auto_scheduled.insert(scheduled);
    state.sync_running_summary();
    assert!(!state.busy);
    assert_eq!(
        state.quit_work(),
        Work::from([
            Task::Starting(hidden),
            Task::NewSession,
            Task::Goal(goal),
            Task::Handoff(hidden),
            Task::Worktree,
            Task::Scheduled(scheduled)
        ])
    );
    drop((handoff, removal));
    state.pending_new_goal = None;
    state.pending_new_session = false;
    state.pending_turns.clear();
    state.auto_scheduled.clear();
    assert!(state.quit_work().is_empty());
}

#[cfg(test)]
#[test]
fn empty_session_cleanup_blocks_reservations_even_when_display_is_idle() {
    let mut state = Inner::new(AgentMode::Build);
    let hidden = Uuid::new_v4();
    assert!(state.idle_for_maintenance());
    state.pending_turns.insert(hidden);
    state.sync_running_summary();
    assert!(!state.busy);
    assert!(!state.idle_for_maintenance());
    state.pending_turns.clear();
    state.pending_new_session = true;
    assert!(!state.idle_for_maintenance());
    state.pending_new_session = false;
    state.sync_running_summary();
    let handoff = Arc::new(());
    state
        .pending_handoffs
        .push((hidden, Arc::downgrade(&handoff)));
    assert!(!state.idle_for_maintenance());
    drop(handoff);
    assert!(state.idle_for_maintenance());
    state.auto_scheduled.insert(hidden);
    assert!(!state.idle_for_maintenance());
    state.auto_scheduled.clear();
    state.display_switching = true;
    assert!(!state.idle_for_maintenance());
    state.display_switching = false;
    assert!(state.idle_for_maintenance());
}

#[cfg(all(test, unix))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn file_viewer_drops_a_preview_if_the_workspace_directory_was_replaced() {
    use crate::{
        bridge::test_support::RecordingSink,
        tests::{MockProvider, WorkspaceFixture},
    };
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::write(fixture.workspace_root().join("example.txt"), "first").expect("sample");
    let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
    let key = host.bootstrap().await.expect("boot").workspace_path;
    let result = host
        .read_preview("example.txt", Some(&key), |root, path| {
            let file = crate::workspace_files::read_file(root, path)?;
            assert_eq!(file.content, "first");
            std::fs::rename(root, root.with_file_name("old-viewer")).expect("move workspace");
            std::fs::create_dir(root).expect("replacement directory");
            std::fs::write(root.join(path), "second").expect("same name");
            Ok(file)
        })
        .await;
    assert!(result
        .expect_err("directory changed")
        .contains("workspace changed"));
    host.shutdown().await;
    provider.shutdown().await;
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_files_in_flight_preview_cannot_follow_a_workspace_switch() {
    use crate::{
        bridge::test_support::RecordingSink,
        tests::{MockProvider, WorkspaceFixture},
    };
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let second = fixture.add_workspace("second-preview");
    std::fs::write(fixture.workspace_root().join("example.txt"), "previous").expect("first");
    std::fs::write(second.join("example.txt"), "current").expect("second");
    let app = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
    let (started, ready) = tokio::sync::oneshot::channel();
    let (resume, pause) = std::sync::mpsc::channel();
    let task = tokio::spawn({
        let app = Arc::clone(&app);
        async move {
            let key = app.bootstrap().await.expect("bootstrap").workspace_path;
            app.read_preview("example.txt", Some(&key), move |root, path| {
                let file = crate::workspace_files::read_file(root, path)?;
                assert_eq!(file.content, "previous");
                started.send(()).expect("notify");
                pause
                    .recv_timeout(std::time::Duration::from_secs(20))
                    .expect("resume");
                Ok(file)
            })
            .await
        }
    });
    ready.await.expect("first read");
    app.open_workspace(&second.to_string_lossy())
        .await
        .expect("switch");
    resume.send(()).expect("finish old read");
    let error = task.await.expect("task").expect_err("wrong owner");
    assert!(error.contains("workspace changed"));
    assert_eq!(
        app.read_workspace_file("example.txt", None)
            .await
            .expect("current")
            .content,
        "current"
    );
    app.shutdown().await;
}

#[cfg(test)]
mod relocation_tests {
    use super::{relocated_paths, windows_launcher_directory, ConfigPaths, Path};

    #[test]
    fn windows_shortcut_directories_are_not_implicit_workspaces() {
        let install = Path::new("C:/Apps/TruongCode");
        let exe = install.join("TruongCode.exe");
        let windows = Path::new("C:/Windows");
        let is_launcher = |path: &Path| windows_launcher_directory(path, Some(&exe), Some(windows));
        assert!(is_launcher(install));
        assert!(is_launcher(windows));
        assert!(is_launcher(&windows.join("system32")));
        assert!(!is_launcher(Path::new("C:/Projects/TruongCode")));
        assert!(!is_launcher(Path::new("C:/Projects/System32")));
    }

    #[test]
    fn switching_workspace_relocates_both_agent_roots_and_keeps_injected_globals() {
        let mut original = ConfigPaths::from_roots("cfg", "state", "workspace-a");
        original.model_catalog = Some("custom-models.toml".into());
        let mut expected = ConfigPaths::from_roots("cfg", "state", "workspace-b");
        expected.model_catalog = original.model_catalog.clone();
        assert_eq!(
            relocated_paths(&original, Path::new("workspace-b")),
            expected
        );
    }
}
