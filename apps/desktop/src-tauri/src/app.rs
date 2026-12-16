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
//! * Lifecycle commands (`new_session`, `load_session`, `set_model`,
//!   `open_workspace`) serialize on a `transitioning` flag. They cancel any
//!   active turn, wait (bounded) for it to wind down, then rebuild/adopt the
//!   runtime. When a runtime is replaced, the old bridge is stopped, the new
//!   event receiver is subscribed **before** the bridge is spawned and before
//!   any new session is created, and the old runtime is shut down so LSP/MCP
//!   children are reaped.
//! * Rebuilding for a new workspace/model cancels the old turn; events already
//!   published before cancellation are still delivered on the old bridge,
//!   then the frontend receives events from the new runtime only.
//! * `undo_snapshot` is refused while a turn is running.
//! * [`AppRuntime::shutdown`] cancels the active turn, stops the bridge and
//!   shuts down MCP/LSP children; the Tauri host calls it on `RunEvent::Exit`.
//!
//! No lock is held across a long-running `.await`: the state mutex is only
//! held for short bookkeeping sections, and the rebuild/shutdown waits happen
//! after it has been released.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use opencode_core::agent::{AgentRunner, ImageAttachment};
use opencode_core::message::{Message, MessagePart};
use opencode_core::mode::AgentMode;
use opencode_core::model::ModelSpec;
use opencode_core::permission::engine::PermissionMode;
use opencode_core::permission::{PermissionDecision, PermissionRequest};
use opencode_core::provider::ReasoningEffort;
use opencode_core::{FileTracker, SnapshotManager};
use opencode_integrations::config::{
    catalog_for, load_config, load_model_catalog, load_opencode_mcp_import, ConfigError,
    ConfigPaths, CustomAgentDefinition,
};
use opencode_integrations::mcp::{
    McpAuthState, McpAuthStatus, McpManager, McpOAuthFlow, McpPromptRole, McpServerConfig,
    McpServerOutcome, McpTransport, OAuthBrowserOpener, OAuthTokenStore,
};
use opencode_storage::history::HistoryError;
use opencode_storage::repository::{NewSession, SessionRecord};
use opencode_storage::review::{ReviewSource, SessionReview};
use opencode_tui::runtime::{
    canonicalize_workspace, config_paths, Runtime, RuntimeError, RuntimeOptions,
};
use opencode_tui::tui::completions::{collect_commands, list_workspace_files, MAX_WORKSPACE_FILES};
use opencode_tui::tui::{redo_last_snapshot, undo_last_snapshot, UndoError};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::attachments::{validate_attachments_owned, AttachmentInput};
use crate::bridge::{
    spawn_event_bridge, BridgeHandle, EventSink, PendingPermissions, PermissionCaptureSink,
};
use crate::dto::{
    project_name, reasoning_variants, ComposerCommand, ComposerMcpPrompt,
    ComposerMcpPromptArgument, ComposerMenu, ComposerSkill, CustomAgentSettingDto, HomeOverview,
    HomeSessionDto, McpAuthStatusDto, McpImportApplyResult, McpImportPreview, McpPromptMessageDto,
    McpPromptResultDto, MessageDto, ModelDto, ProjectDto, ReasoningVariantDto, SendPromptResult,
    SessionDetail, SessionDto, SessionExport, SettingsOverview, SteerPromptResult, UndoResult,
    WorkspaceSnapshot,
};
use crate::export_file::write_session_export_file;
use crate::mcp_auth::{McpAuthChangedEvent, McpAuthEventSink};
use crate::mcp_import::{
    build_mcp_import_preview, imported_server_to_input, select_import_servers,
};
use crate::questions::{
    parse_question_id, PendingQuestion, QuestionAnswerInput, QuestionBroker, QuestionError,
    QuestionResolved,
};
use crate::settings::{
    add_permission_rule, apply_general_model, apply_imported_mcp_server, apply_mcp_server,
    apply_permission, apply_subagent_model, apply_title_model, attach_custom_agents,
    build_settings_overview, canonical_action, canonical_effect, general_model_setting,
    mcp_server_settings, permission_setting, remove_mcp_server, remove_permission_rule,
    set_mcp_server_enabled, subagent_model_setting, title_model_setting, validate_general_model,
    validate_subagent_model, McpServerInput,
};
use crate::setup::{
    apply_onboarding_config, build_setup_info, persist_default_model, persist_reasoning_effort,
    prepare_custom_provider, read_global_config, restore_global_config, restore_text_file,
    serialize_global_config, validate_api_key, validate_provider_model, validate_workspace,
    write_global_config, CustomProviderInput, SetupInfo, CUSTOM_LOCAL_KEY_PLACEHOLDER,
};
use crate::updater::UpdateLockGuard;
use crate::worktrees::{WorktreeCreateResult, WorktreeList, WorktreeSettings};

/// Environment variable that overrides the workspace opened at startup.
///
/// When unset the startup workspace is the process current directory (unless
/// it is a filesystem root, in which case the user's home directory is used).
/// A workspace can always be changed later with the `open_workspace` command.
pub const WORKSPACE_ENV_VAR: &str = "TRUONGCODE_WORKSPACE";

/// Upper bound on waiting for a cancelled turn to finish during a runtime
/// rebuild or shutdown. A turn that does not wind down in time is aborted.
const TURN_JOIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum number of recent top-level sessions returned by `home_overview`.
pub const HOME_SESSION_LIMIT: usize = 200;

/// Maximum length (Unicode scalar values) accepted by `rename_session`.
pub const SESSION_TITLE_MAX_CHARS: usize = 120;

/// T65: default primary agent id — the built-in agentic **Build** agent.
pub const DEFAULT_AGENT_ID: &str = "build";
/// T65: clean refusal from `set_agent` while a turn is running (idle-only:
/// switching rebuilds the active runner and never cancels a turn).
pub const AGENT_BUSY_ERROR: &str = "Finish the running turn before switching agents.";
/// T65: refusal for selecting a custom agent in a read-only Explore session.
pub const AGENT_EXPLORE_ERROR: &str =
    "Custom agents cannot be selected in a read-only Explore session.";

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
    /// T67: destination for `mcp-auth-changed` events (the Tauri sink emits to
    /// the `main` webview; tests record in memory; `None` = no events, the
    /// overview still reflects the state).
    pub mcp_auth_sink: Option<Arc<dyn McpAuthEventSink>>,
    /// T67: browser opener used by interactive MCP sign-in. `None` = the
    /// system browser (`open` / `xdg-open` / `cmd /C start`); tests inject an
    /// opener that captures the authorization URL and drives the callback.
    pub oauth_opener: Option<OAuthBrowserOpener>,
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
}

/// Mutable state guarded by one short-lived Tokio mutex.
struct Inner {
    runtime: Option<Arc<Runtime>>,
    /// Displayed session (may differ from the running turn's session, T56).
    session: Option<SessionRecord>,
    /// Runner for the displayed session. While the displayed session is the
    /// running session this is the running runner; while another session is
    /// displayed it is a freshly built idle runner for that session.
    runner: Option<Arc<AgentRunner>>,
    /// T56: session whose turn is currently executing, `None` when idle. This
    /// is independent of `session` so the user can view another session while
    /// the turn keeps running in the background.
    running_session_id: Option<Uuid>,
    /// T56: the runner owned by the running turn. Kept even while another
    /// session is displayed so cancel/steer and turn completion always target
    /// the running turn, never the viewed session's idle runner.
    running_runner: Option<Arc<AgentRunner>>,
    /// T64: the runtime that owns the running turn. It is the displayed
    /// runtime when the displayed workspace matches, and a separate background
    /// runtime when another workspace (or another model) is being viewed.
    /// `None` while idle.
    running_runtime: Option<Arc<Runtime>>,
    /// T64: the event bridge for `running_runtime` **only while the displayed
    /// runtime is a different runtime** (cross-workspace viewing). When the
    /// displayed runtime *is* the running runtime its bridge lives in `bridge`.
    running_bridge: Option<BridgeHandle>,
    turn_task: Option<JoinHandle<()>>,
    busy: bool,
    transitioning: bool,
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
}

impl Inner {
    fn new(mode: AgentMode) -> Self {
        Self {
            runtime: None,
            session: None,
            runner: None,
            running_session_id: None,
            running_runner: None,
            running_runtime: None,
            running_bridge: None,
            turn_task: None,
            busy: false,
            transitioning: false,
            display_switching: false,
            mode,
            agent: DEFAULT_AGENT_ID.to_owned(),
            bridge: None,
            startup_error: None,
            retired: false,
            mcp_auth_overrides: BTreeMap::new(),
            mcp_auth_generations: BTreeMap::new(),
        }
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

/// Bridge/runtime pair retired after a display/lifecycle swap (T64).
type RetiredRuntime = (Option<BridgeHandle>, Option<Arc<Runtime>>);

/// T64: swap a freshly built display runtime into `state` while preserving the
/// background running runtime (and its bridge) when the old displayed runtime
/// was the running runtime. Returns the old displayed runtime/bridge pair the
/// caller must retire after releasing the state lock (or `(None, None)` when
/// the old displayed runtime became the background running runtime).
fn adopt_display_runtime(
    state: &mut Inner,
    runtime: Arc<Runtime>,
    bridge: BridgeHandle,
    session: &SessionRecord,
    mode: AgentMode,
    agent: &str,
) -> RetiredRuntime {
    let old_runtime = state.runtime.take();
    let old_bridge = state.bridge.take();
    let old_is_running = state.busy
        && matches!(
            (&old_runtime, &state.running_runtime),
            (Some(old), Some(running)) if Arc::ptr_eq(old, running)
        );
    let retire = if old_is_running {
        // Keep the running (previously displayed) runtime alive in the
        // background together with its event bridge.
        if let Some(bridge) = old_bridge {
            state.running_bridge = Some(bridge);
        }
        (None, None)
    } else {
        (old_bridge, old_runtime)
    };
    let runner = build_runner(&runtime, session, agent, mode);
    state.runtime = Some(runtime);
    state.bridge = Some(bridge);
    state.session = Some(session.clone());
    state.runner = Some(Arc::new(runner));
    state.mode = mode;
    state.agent = agent.to_owned();
    retire
}

/// T64: make the running runtime the displayed runtime again ("Go to running"
/// while another workspace/model runtime is displayed). Returns the previous
/// displayed runtime/bridge pair to retire after releasing the state lock.
fn switch_display_to_running(
    state: &mut Inner,
    running: Arc<Runtime>,
) -> Result<Option<RetiredRuntime>, String> {
    if state
        .runtime
        .as_ref()
        .is_some_and(|displayed| Arc::ptr_eq(displayed, &running))
    {
        return Ok(None);
    }
    let Some(running_bridge) = state.running_bridge.take() else {
        return Err("the running turn's runtime is unavailable; try again in a moment.".to_owned());
    };
    let old_runtime = state.runtime.replace(Arc::clone(&running));
    let old_bridge = state.bridge.replace(running_bridge);
    Ok(Some((old_bridge, old_runtime)))
}

/// In-process desktop runtime managed as `Arc<AppRuntime>` in Tauri state.
pub struct AppRuntime {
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
    /// T67: `mcp-auth-changed` event destination (None = no events).
    mcp_auth_sink: Option<Arc<dyn McpAuthEventSink>>,
    /// T67: browser opener for interactive MCP sign-in (None = system browser).
    oauth_opener: Option<OAuthBrowserOpener>,
    /// One-at-a-time guard for [`AppRuntime::try_lock_update`]. A separate
    /// atomic so install coordination never takes the state mutex.
    update_in_progress: Arc<AtomicBool>,
}

/// Build a settings overview from the global config table and attach the
/// runtime's loaded custom subagent definitions + loader notices (T52).
fn overview_with_custom_agents(runtime: &Runtime, raw: &toml::Table) -> SettingsOverview {
    let mut overview = attach_custom_agents(
        build_settings_overview(&runtime.loaded.paths.global_config, raw),
        &runtime.loaded.custom_agents,
        &runtime.loaded.custom_agent_notices,
    );
    attach_mcp_capabilities(&runtime.mcp, &mut overview);
    overview
}

/// T65: the custom **primary** agents offered by the composer picker / `@`
/// menu / Settings, sorted by name. Build is implicit and never listed; an
/// empty list means the picker and `⌘.` cycle are hidden/no-ops.
fn primary_agent_options(runtime: &Runtime) -> Vec<CustomAgentSettingDto> {
    let definitions: BTreeMap<String, CustomAgentDefinition> = runtime
        .primary_agents()
        .into_iter()
        .map(|custom| (custom.definition.name.clone(), custom.definition.clone()))
        .collect();
    crate::settings::custom_agent_settings(&definitions)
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

/// T65: load the persisted primary agent for `session` and fall back to Build
/// when the definition was removed (clearing the stale row with a warning).
fn persisted_agent(runtime: &Runtime, session: &SessionRecord) -> String {
    match runtime.repository.get_session_agent(session.id) {
        Ok(Some(agent_id)) if runtime.custom_primary_agent(&agent_id).is_some() => agent_id,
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

/// T65: effective model/effort/variants of the selected agent. A custom
/// primary's `model` override (or Automatic fallback resolved at runtime
/// build) wins; Build uses the runtime's selected chat model. The reasoning
/// effort is the persisted selection filtered to the effective model.
fn effective_model_view(
    runtime: &Runtime,
    agent: &str,
) -> (ModelSpec, Option<ReasoningEffort>, Vec<ReasoningVariantDto>) {
    let model = runtime.effective_model_for_agent(agent);
    let effort = runtime
        .reasoning_effort
        .or(runtime.loaded.config.reasoning_effort)
        .filter(|effort| model.reasoning_efforts().contains(effort));
    let variants = reasoning_variants(&model);
    (model, effort, variants)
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

/// T65: user-facing warnings for custom agent `model` overrides that could not
/// be resolved and fell back to Automatic (the chat model) at runtime build.
fn custom_agent_model_warnings(runtime: &Runtime) -> Vec<String> {
    runtime
        .custom_agents
        .iter()
        .filter_map(|custom| {
            let requested = custom.definition.model.as_deref()?;
            if custom.model.id == requested {
                return None;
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
        // are applied on top by `AppRuntime::apply_mcp_auth_overrides`.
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
    pub async fn start(mut options: DesktopOptions, sink: Arc<dyn EventSink>) -> Self {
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
        match build_runtime(&options, &workspace, options.model.clone(), mode).await {
            Ok(runtime) => {
                // Subscribe before spawning the bridge so the first event
                // (for example the first `SessionCreated`) cannot be missed.
                let receiver = runtime.events.subscribe();
                let bridge = spawn_event_bridge(receiver, Arc::clone(&sink));
                inner.runtime = Some(Arc::new(runtime));
                inner.bridge = Some(bridge);
            }
            Err(error) => {
                inner.startup_error = Some(startup_error_message(&workspace, &error));
            }
        }
        let mcp_auth_sink = options.mcp_auth_sink.clone();
        let oauth_opener = options.oauth_opener.clone();
        Self {
            options,
            sink,
            inner: Arc::new(Mutex::new(inner)),
            pending_permissions,
            questions,
            mcp_auth_sink,
            oauth_opener,
            update_in_progress: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Permission prompts currently awaiting an answer (host-side mirror used
    /// by the remote control API). Ordered by arrival; empty on a fresh host.
    pub async fn pending_permissions(&self) -> Vec<PermissionRequest> {
        match self.pending_permissions.lock() {
            Ok(pending) => pending.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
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

    /// Start a turn for `prompt` with optional image attachments.
    ///
    /// `attachments` are re-validated here (never trusting the WebView):
    /// allowed MIME types, strict base64, per-image and total size caps,
    /// signature/MIME agreement and the display-name sanitizer all live in
    /// [`crate::attachments`]. An empty prompt is accepted only when at least
    /// one valid image is present; a text-only call with an empty prompt keeps
    /// the existing `prompt cannot be empty` error.
    ///
    /// T63: takes the parsed `Vec<AttachmentInput>` by value and validates it
    /// with [`crate::attachments::validate_attachments_owned`], so the base64
    /// payloads are moved (not cloned) into the runner's `ImageAttachment`s.
    pub async fn send_prompt_with_attachments(
        &self,
        prompt: &str,
        attachments: Vec<AttachmentInput>,
    ) -> Result<SendPromptResult, String> {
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
        if state.busy {
            // T56: one turn at a time per workspace. When the running turn
            // belongs to another session than the one on screen, say so
            // explicitly (no concurrent sends, no queueing into the viewed
            // thread).
            let elsewhere = state.running_session_id.is_some()
                && state.running_session_id != state.session.as_ref().map(|session| session.id);
            return Err(if elsewhere {
                "A turn is running in another session. Open it to see or stop it.".to_owned()
            } else {
                "a turn is already running for this workspace; wait for it to finish or cancel it first"
                    .to_owned()
            });
        }
        let runtime = match &state.runtime {
            Some(runtime) => Arc::clone(runtime),
            None => return Err(state.unavailable_error()),
        };
        let images: Vec<ImageAttachment> = validate_attachments_owned(attachments)?;
        if prompt.trim().is_empty() && images.is_empty() {
            return Err("prompt cannot be empty".to_owned());
        }

        // T65: the selected primary agent for this turn. A pending selection
        // made on a fresh draft is persisted when the session is created on
        // demand; existing sessions already carry their `session_agents` row.
        let agent = normalize_agent(&runtime, &state.agent);
        // Create the active session on demand (honouring the effective mode).
        let session = match state.session.clone() {
            Some(session) => session,
            None => {
                let new_session =
                    NewSession::new(runtime.workspace_key.clone(), runtime.model.id.clone())
                        .with_mode(state.mode);
                let session = runtime
                    .repository
                    .create_session(&new_session)
                    .map_err(|error| format!("failed to create a session: {error}"))?;
                if agent != DEFAULT_AGENT_ID {
                    runtime
                        .repository
                        .set_session_agent(session.id, Some(&agent))
                        .map_err(|error| format!("failed to save the session agent: {error}"))?;
                }
                state.session = Some(session.clone());
                state.agent = agent.clone();
                state.runner = None;
                runtime.announce_session(&session);
                session
            }
        };

        // T58: accepting a new turn invalidates any pending redo for that
        // session (OpenCode semantics: new work commits the undone state while
        // undo history stays available). Agent edits also clear redo when their
        // new snapshot rows are observed by the history coordinator.
        runtime
            .snapshot_history
            .invalidate_redo(&runtime.snapshot_manager, session.id);

        // Reuse the runner unless its cancellation token is spent (for example
        // after `cancel_turn`); a fresh runner starts in the live mode with the
        // selected primary agent (Build or a custom primary).
        let runner = match state.runner.clone().filter(|runner| !runner.is_cancelled()) {
            Some(runner) => runner,
            None => {
                let fresh = build_runner(&runtime, &session, &agent, state.mode);
                let fresh = Arc::new(fresh);
                state.runner = Some(Arc::clone(&fresh));
                fresh
            }
        };
        state.agent = agent;

        state.busy = true;
        // T56: remember which session owns the running turn. The displayed
        // session can change while the turn keeps running; these two fields
        // (plus `running_runner`) are the authoritative running-turn identity.
        state.running_session_id = Some(session.id);
        state.running_runner = Some(Arc::clone(&runner));
        // T64: the displayed runtime owns this turn when it starts. A later
        // view-while-running switch to another workspace moves its bridge to
        // `running_bridge` and keeps this runtime alive in the background.
        state.running_runtime = Some(Arc::clone(&runtime));
        let inner = Arc::clone(&self.inner);
        let turn_runner = Arc::clone(&runner);
        let turn_session_id = session.id;
        let turn_prompt = prompt.to_owned();
        let handle = tokio::spawn(async move {
            // The runner emits `Error`/`TurnFinished` itself on every path.
            if let Err(error) = turn_runner.run_turn_with_images(&turn_prompt, images).await {
                tracing::warn!(%error, "desktop agent turn failed");
            }
            let mut state = inner.lock().await;
            // Only the task that owns the current running turn may settle it;
            // a lifecycle transition (`begin_transition`) already cleared the
            // running identity before joining this task.
            let is_current = state.running_session_id == Some(turn_session_id)
                && state
                    .running_runner
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &turn_runner));
            if !is_current {
                return;
            }
            let running_runtime = state.running_runtime.take();
            // T64: when the displayed runtime is the running runtime (same
            // workspace/model or same workspace after a view-switch back) its
            // bridge lives in `bridge`; otherwise the running runtime is a
            // separate background runtime whose bridge lives in
            // `running_bridge` and must be flushed + retired after this turn.
            let same_runtime = running_runtime.as_ref().is_none_or(|running| {
                state
                    .runtime
                    .as_ref()
                    .is_some_and(|displayed| Arc::ptr_eq(displayed, running))
            });
            let viewing_running = same_runtime
                && state.session.as_ref().map(|session| session.id) == Some(turn_session_id);
            state.busy = false;
            state.running_session_id = None;
            state.running_runner = None;
            state.turn_task = None;
            let mut retire: Option<RetiredRuntime> = None;
            if same_runtime {
                // Keep the displayed runtime + display bridge; a stray
                // background bridge handle (invariant: none) is flushed/stopped
                // without touching the runtime.
                let stray = state.running_bridge.take();
                if stray.is_some() {
                    retire = Some((stray, None));
                }
            } else {
                retire = Some((state.running_bridge.take(), running_runtime));
            }
            if !viewing_running {
                // T56/T64: the turn finished while another session was
                // displayed (another session in the same runtime, another
                // model, or another workspace). Leave the viewed
                // transcript/session/selection untouched and make sure that
                // session has a usable idle runner for its next send.
                if let (Some(runtime), Some(displayed)) =
                    (state.runtime.clone(), state.session.clone())
                {
                    let needs_fresh = state.runner.as_ref().is_none_or(|runner| {
                        runner.session_id() != displayed.id || runner.is_cancelled()
                    });
                    if needs_fresh {
                        let fresh = build_runner(&runtime, &displayed, &state.agent, state.mode);
                        state.runner = Some(Arc::new(fresh));
                    }
                }
            }
            drop(state);
            // T64: retire a separate background runtime only after flushing its
            // bridge, so the TurnFinished / final events published just before
            // the task exited still reach the frontend.
            if let Some((bridge, runtime)) = retire {
                retire_runtime(bridge, runtime).await;
            }
        });
        state.turn_task = Some(handle);
        Ok(SendPromptResult {
            session_id: session.id,
        })
    }

    /// T55: steer the running turn with a follow-up prompt injected at the
    /// next step boundary.
    ///
    /// The prompt is accepted immediately (before the current step's tool
    /// results are followed by the next provider call) and the returned
    /// `message_id` is the id the persisted `Role::User` message will carry.
    /// The runner emits `steer_injected` when it actually saves that message,
    /// so the UI can place the optimistic bubble immediately, keep it in the
    /// right transcript position, and de-duplicate by id after resync/reload.
    ///
    /// Only the active session's running turn is steerable; text-only in v1
    /// (the desktop composer blocks staged images before calling this). The
    /// error strings are the clean messages from
    /// [`opencode_core::agent::SteerError`]: `No turn is running.` when idle or
    /// when the turn just ended (the frontend then falls back to its follow-up
    /// queue without losing text), `The turn is already stopping.` during Stop,
    /// `No steps remain in this turn; queue this prompt as a follow-up instead.`
    /// at the step budget, plus `Prompt cannot be empty.`,
    /// `Prompt is too long to steer.` and
    /// `Too many steers are already waiting for the next step (max 5).`.
    pub async fn steer_prompt(&self, prompt: &str) -> Result<SteerPromptResult, String> {
        let state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        if state.transitioning {
            return Err("the workspace is being updated; try again in a moment".to_owned());
        }
        if !state.busy {
            return Err("No turn is running.".to_owned());
        }
        // T56: a steer lands in the running turn's transcript. The composer
        // only offers Steer while the running session is displayed; from
        // another displayed session refuse cleanly so an optimistic Steered
        // card can never be written into the wrong thread.
        let viewing_running = state.running_session_id.is_some()
            && state.session.as_ref().map(|session| session.id) == state.running_session_id;
        if !viewing_running {
            return Err("A turn is running in another session. Open it to steer.".to_owned());
        }
        let runner = match state.running_runner.as_ref().or(state.runner.as_ref()) {
            Some(runner) => runner,
            None => return Err("No turn is running.".to_owned()),
        };
        let receipt = runner.steer(prompt).map_err(|error| error.to_string())?;
        Ok(SteerPromptResult {
            session_id: receipt.session_id,
            message_id: receipt.message_id,
        })
    }

    /// Request cancellation of the active turn.
    ///
    /// Returns `true` when a running turn was signalled, `false` when no turn
    /// was running (idempotent). The runner's cancellation token is spent
    /// afterwards; the next `send_prompt` rebuilds the runner.
    pub async fn cancel_turn(&self) -> Result<bool, String> {
        let state = self.inner.lock().await;
        if state.retired {
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        if state.transitioning || !state.busy {
            return Ok(false);
        }
        // T56: always target the running turn's runner (not the viewed
        // session's idle runner). Cancelling while another session is
        // displayed is safe: the turn winds down in the background and the
        // viewed transcript is left alone; the composer only offers Stop on
        // the running session itself.
        match state.running_runner.as_ref().or(state.runner.as_ref()) {
            Some(runner) => {
                runner.cancel();
                // T43: a waiting `question` tool must clear its pending entry
                // and the UI dock immediately (the runner's drop guard would
                // also do it, this makes Stop deterministic).
                self.questions.cancel_all();
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Try to acquire the one-at-a-time update installation lock.
    ///
    /// Returns `None` while another install (check, download, verify, bundle
    /// swap, relaunch) holds the lock. The guard releases it on drop, so error
    /// returns never leave a stuck lock behind.
    pub fn try_lock_update(&self) -> Option<UpdateLockGuard> {
        UpdateLockGuard::try_acquire(&self.update_in_progress)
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
        let id = Uuid::parse_str(request_id.trim())
            .map_err(|error| format!("invalid permission request id `{request_id}`: {error}"))?;
        // T64: while another workspace/model is displayed, a permission prompt
        // from the background running turn belongs to the **running runtime's**
        // permission engine, not the displayed one. Try the running runtime
        // first, then the displayed runtime (idle prompts / remote callers).
        let (running, displayed, unavailable) = {
            let state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            (
                state.running_runtime.clone(),
                state.runtime.clone(),
                state.unavailable_error(),
            )
        };
        if let Some(running) = running {
            if running.permission_engine.respond(id, decision).await {
                return Ok(true);
            }
        }
        let runtime = match displayed {
            Some(runtime) => runtime,
            None => return Err(unavailable),
        };
        Ok(runtime.permission_engine.respond(id, decision).await)
    }

    /// Switch the live agent mode (UI exposes `build` and `plan`).
    ///
    /// With an active runner this calls [`AgentRunner::set_mode`], which
    /// persists the mode through the SQLite message store and applies to the
    /// next step. Without a runner/session the effective mode is stored and
    /// used by the next created session.
    pub async fn switch_mode(&self, mode: AgentMode) -> Result<AgentMode, String> {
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
        state.mode = mode;
        if let Some(session) = state.session.as_mut() {
            session.mode = mode;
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
        workspace_sessions(&runtime)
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
        workspace_projects(&runtime)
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
        let runtime = self.require_runtime().await?;
        home_overview_for(&runtime)
    }

    /// T24: full-text search across top-level session titles and stored
    /// transcripts in every visible project.
    ///
    /// Candidates use the same project set as `home_overview` (active
    /// workspace plus existing workspace directories from session history), so
    /// every row returned can be opened with `open_session_anywhere`. Subagent
    /// child sessions are excluded; archived sessions are included (archive
    /// state is a frontend overlay). Ranking, matching, snippets and the scan
    /// budgets live in [`crate::session_search`]. Queries shorter than two
    /// characters return no hits; `limit` defaults to 50 and clamps to 100.
    pub async fn search_sessions(
        &self,
        query: &str,
        limit: Option<u32>,
    ) -> Result<Vec<crate::session_search::SessionSearchHit>, String> {
        let runtime = self.require_runtime().await?;
        let sessions = runtime
            .repository
            .list_sessions()
            .map_err(|error| format!("failed to list sessions: {error}"))?;
        let projects = projects_from_sessions(&sessions, &runtime.workspace_key);
        let visible: BTreeSet<String> = projects.into_iter().map(|project| project.path).collect();
        let candidates: Vec<SessionRecord> = sessions
            .into_iter()
            .filter(|session| visible.contains(&session.workspace_path))
            .collect();
        crate::session_search::search_sessions(&runtime.repository, &candidates, query, limit)
    }

    /// Open a session from any workspace and make it active.
    ///
    /// The frontend uses this from Home / global Search: when the session
    /// belongs to another project the runtime is rebuilt for that project
    /// (keeping the current model when the catalog resolves it, otherwise the
    /// project's configured default), then the session is loaded exactly like
    /// `load_session`. Returns the ready [`WorkspaceSnapshot`] so the caller can
    /// replace workspace, sessions, models and transcript in one step.
    ///
    /// T56/T64: while a turn is running, **any** session is opened without
    /// cancelling or joining the turn (the snapshot keeps `busy: true` and
    /// names the running session in `running_session_id`): a same-workspace
    /// same-model target reuses the current runtime; another model or another
    /// workspace gets a separate display runtime (`view_while_running`); the
    /// running runtime/bridge/turn stay alive in the background. Once idle the
    /// normal workspace-switch path applies.
    pub async fn open_session_anywhere(
        &self,
        session_id: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        let id = parse_session_id(session_id)?;
        // T56: never cancel a running turn just to look at another session.
        // `view_while_running` acquires the state lock once, so a turn that
        // finishes concurrently is either fully running (viewed in place) or
        // already settled (normal transition below).
        if self.view_while_running(id).await?.is_some() {
            return self.snapshot().await;
        }
        self.begin_transition().await?;
        let result: Result<(), String> = async {
            let workspace_key = {
                let runtime = self.require_runtime().await?;
                let session = runtime
                    .repository
                    .get_session(id)
                    .map_err(|error| format!("failed to load session `{id}`: {error}"))?
                    .ok_or_else(|| format!("session `{id}` was not found"))?;
                session.workspace_path
            };
            let current_key = self.require_runtime().await?.workspace_key.clone();
            if workspace_key != current_key {
                let workspace = PathBuf::from(&workspace_key);
                if !workspace.is_dir() {
                    return Err(format!(
                        "cannot open workspace `{workspace_key}`: the directory no longer exists"
                    ));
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
                let runtime = self.build_preferred(&workspace, preferred, mode).await?;
                self.install_runtime(runtime).await?;
            }
            self.activate_session(id).await?;
            Ok(())
        }
        .await;
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// Models in the loaded catalog.
    pub async fn list_models(&self) -> Result<Vec<ModelDto>, String> {
        let runtime = self.require_runtime().await?;
        Ok(models(&runtime))
    }

    /// Create a new empty session and make it active.
    ///
    /// T64: while a turn runs, the new session is created in the **displayed
    /// workspace** on the displayed runtime (its effective model + mode) and
    /// displayed immediately — the running turn, runner, task and (cross-
    /// workspace) background runtime keep running, and the returned
    /// `SessionDetail` reports `busy: true` plus `running_session_id`. After
    /// the hidden turn finishes the new session is already usable for send.
    ///
    /// When idle this keeps the original cancel-and-wait transition: wait for
    /// any finished turn task, then publish `SessionCreated` and install the
    /// new session with a fresh runner.
    pub async fn new_session(&self) -> Result<SessionDetail, String> {
        // T64: the busy path is synchronous under the state lock (create +
        // display + runner install), mirroring `view_while_running`; a turn
        // that finishes concurrently is observed consistently.
        let created_while_busy: Option<SessionDetail> = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
            if state.busy {
                let runtime = match &state.runtime {
                    Some(runtime) => Arc::clone(runtime),
                    None => return Err(state.unavailable_error()),
                };
                let mode = state.mode;
                let new_session =
                    NewSession::new(runtime.workspace_key.clone(), runtime.model.id.clone())
                        .with_mode(mode);
                let session = runtime
                    .repository
                    .create_session(&new_session)
                    .map_err(|error| format!("failed to create a new session: {error}"))?;
                let runner = runtime.runner_for(&session);
                state.session = Some(session.clone());
                state.runner = Some(Arc::new(runner));
                state.mode = mode;
                // T65: every new chat starts on the default Build agent; the
                // running turn keeps its own runner and selected agent.
                state.agent = DEFAULT_AGENT_ID.to_owned();
                runtime.announce_session(&session);
                Some(SessionDetail {
                    session: SessionDto::from(&session),
                    messages: Vec::new(),
                    model_id: runtime.model.id.clone(),
                    mode,
                    agent: DEFAULT_AGENT_ID.to_owned(),
                    reasoning_effort: runtime.reasoning_effort,
                    reasoning_variants: reasoning_variants(&runtime.model),
                    busy: true,
                    running_session_id: state.running_session_id,
                })
            } else {
                None
            }
        };
        if let Some(detail) = created_while_busy {
            return Ok(detail);
        }

        self.begin_transition().await?;
        let result = async {
            let runtime = self.require_runtime().await?;
            let mode = self.inner.lock().await.mode;
            let new_session =
                NewSession::new(runtime.workspace_key.clone(), runtime.model.id.clone())
                    .with_mode(mode);
            let session = runtime
                .repository
                .create_session(&new_session)
                .map_err(|error| format!("failed to create a new session: {error}"))?;
            let runner = runtime.runner_for(&session);
            {
                let mut state = self.inner.lock().await;
                state.session = Some(session.clone());
                state.runner = Some(Arc::new(runner));
                state.mode = mode;
                // T65: a new chat defaults to Build; a pending draft selection
                // is not carried across an explicit New session.
                state.agent = DEFAULT_AGENT_ID.to_owned();
                state.busy = false;
                state.running_session_id = None;
                state.running_runner = None;
                state.running_runtime = None;
                state.running_bridge = None;
            }
            runtime.announce_session(&session);
            Ok(SessionDetail {
                session: SessionDto::from(&session),
                messages: Vec::new(),
                model_id: runtime.model.id.clone(),
                mode,
                agent: DEFAULT_AGENT_ID.to_owned(),
                reasoning_effort: runtime.reasoning_effort,
                reasoning_variants: reasoning_variants(&runtime.model),
                busy: false,
                running_session_id: None,
            })
        }
        .await;
        self.end_transition().await;
        result
    }

    /// T71: enter the ephemeral new-thread state **without** creating a
    /// session row.
    ///
    /// The UI's lazy New session no longer calls `new_session` (which remains
    /// for API/test compatibility and the T64 concurrent path). Instead it
    /// clears the displayed session here: `state.session` becomes `None`, the
    /// idle runner is dropped and the pending agent returns to the default
    /// **Build** agent. The next `send_prompt` then creates the session on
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
            if state.runtime.is_none() {
                return Err(state.unavailable_error());
            }
            // No session row is created or deleted here: only the displayed
            // identity is cleared. `state.mode` (Build on desktop) and the
            // runtime model are kept so the composer shows the same model.
            state.session = None;
            state.runner = None;
            state.agent = DEFAULT_AGENT_ID.to_owned();
        }
        self.snapshot().await
    }

    /// T71: ids of abandoned empty sessions that are safe to hide/prune.
    ///
    /// Candidates are top-level sessions with no child sessions, a default
    /// title (empty host title or the literal `Untitled`) and **zero persisted
    /// messages**. Anything with content, a rename, a child, or a non-default
    /// title is never reported. The WebView additionally exempts the active,
    /// running, pinned, drafted and overlay-held sessions when hiding/pruning.
    pub async fn list_empty_sessions(&self) -> Result<Vec<String>, String> {
        let runtime = self.require_runtime().await?;
        Ok(empty_session_candidates(&runtime)?
            .into_iter()
            .map(|id| id.to_string())
            .collect())
    }

    /// T71: delete abandoned empty sessions that are not in `keep_ids`.
    ///
    /// Reuses [`empty_session_candidates`] (top-level, childless, default
    /// title, zero messages) and protects every id the WebView holds (pinned,
    /// archived, hidden, unread, muted, saved drafts) plus the active/running
    /// session. Refuses (returns an empty list) during a lifecycle transition
    /// or while a turn is running so pruning never races a send that is about
    /// to create/adopt a session. Returns the ids actually removed; a database
    /// error is surfaced instead of being swallowed.
    pub async fn prune_empty_sessions(&self, keep_ids: &[String]) -> Result<Vec<String>, String> {
        let mut protected: BTreeSet<Uuid> = BTreeSet::new();
        for raw in keep_ids {
            if let Ok(id) = Uuid::parse_str(raw.trim()) {
                protected.insert(id);
            }
        }
        let runtime = {
            let state = self.inner.lock().await;
            if state.retired || state.transitioning || state.display_switching || state.busy {
                return Ok(Vec::new());
            }
            let Some(runtime) = state.runtime.clone() else {
                return Ok(Vec::new());
            };
            if let Some(session) = &state.session {
                protected.insert(session.id);
            }
            if let Some(id) = state.running_session_id {
                protected.insert(id);
            }
            runtime
        };
        let candidates = empty_session_candidates(&runtime)?;
        let mut removed = Vec::new();
        for id in candidates {
            if protected.contains(&id) {
                continue;
            }
            match runtime.repository.delete_session(id) {
                Ok(true) => removed.push(id.to_string()),
                Ok(false) => {}
                Err(error) => {
                    return Err(format!("failed to prune an empty session: {error}"));
                }
            }
        }
        Ok(removed)
    }

    /// Make an existing workspace session active and return its transcript.
    ///
    /// Cancels and waits for any active turn first. When the session was
    /// recorded with another catalog model, the runtime is rebuilt for that
    /// model (keeping the workspace, DB and state root); when the recorded
    /// model is no longer in the catalog the current model is kept and the
    /// returned `model_id` reports the effective one.
    ///
    /// T56/T64: while a turn runs, the target is displayed via
    /// `view_while_running` without cancelling/joining/replacing the running
    /// turn: same-runtime targets are displayed in place, the running runtime
    /// is reused for targets that fit it, and another catalog model or another
    /// workspace gets a separate display runtime (the running runtime, bridge
    /// and task stay alive in the background). The returned `SessionDetail`
    /// reports the target's effective model, `busy: true` and
    /// `running_session_id`. Idle cross-workspace targets keep their original
    /// “belongs to a different workspace” error (the UI uses
    /// `open_session_anywhere` for those).
    pub async fn load_session(&self, session_id: &str) -> Result<SessionDetail, String> {
        let id = parse_session_id(session_id)?;
        if let Some(detail) = self.view_while_running(id).await? {
            return Ok(detail);
        }
        self.begin_transition().await?;
        let result = self.activate_session(id).await;
        self.end_transition().await;
        result
    }

    /// T56/T64: display `id` while a turn is running **without** cancelling,
    /// joining or replacing the running turn/task/runner.
    ///
    /// T64 removes the T56 "same workspace + same model only" restriction:
    /// * a target that fits the currently displayed runtime (same workspace and
    ///   recorded model, or an unknown/retired recorded model) is displayed in
    ///   place with a fresh idle runner;
    /// * the running runtime is reused when the target belongs to its workspace
    ///   and effective model — switching the display (and its bridge) back to
    ///   the running runtime when another runtime was displayed;
    /// * otherwise a **display runtime** is built for the target workspace /
    ///   recorded model while the running runtime, its bridge, the running
    ///   runner and the turn task stay alive in the background. Events from
    ///   both bridges keep flowing to the frontend (`running_session_id` names
    ///   the background turn).
    ///
    /// Returns `Ok(None)` when no turn is running (the caller takes the normal
    /// idle transition path). Nothing is cancelled or rebuilt on the running
    /// turn in any path; errors leave the displayed session unchanged.
    async fn view_while_running(&self, id: Uuid) -> Result<Option<SessionDetail>, String> {
        // Phase 1: reuse the displayed or running runtime when it already fits
        // the target session (no async work needed).
        let build_plan: Option<(PathBuf, String, AgentMode, Uuid)> = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
            if !state.busy {
                return Ok(None);
            }
            let display = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            let session = display
                .repository
                .get_session(id)
                .map_err(|error| format!("failed to load session `{id}`: {error}"))?
                .ok_or_else(|| format!("session `{id}` was not found"))?;
            let messages = display
                .repository
                .load_messages(id)
                .map_err(|error| format!("failed to load messages for session `{id}`: {error}"))?;
            let display_fits = session.workspace_path == display.workspace_key
                && (session.model_id == display.model.id
                    || display.loaded.catalog.model(&session.model_id).is_none());
            if display_fits {
                let is_running = state.running_session_id == Some(id);
                // T65: consult the target session's persisted primary agent for
                // its idle runner (a running target keeps its running runner).
                let agent = persisted_agent(&display, &session);
                let runner = if is_running {
                    state
                        .running_runner
                        .clone()
                        .or_else(|| state.runner.clone())
                } else {
                    Some(Arc::new(display.runner_for_agent(&session, Some(&agent))))
                };
                let mode = session.mode;
                state.session = Some(session.clone());
                state.runner = runner;
                state.mode = mode;
                state.agent = agent.clone();
                let (model, effort, variants) = effective_model_view(&display, &agent);
                return Ok(Some(SessionDetail {
                    session: SessionDto::from(&session),
                    messages: messages.iter().map(MessageDto::from).collect(),
                    model_id: model.id.clone(),
                    mode,
                    agent,
                    reasoning_effort: effort,
                    reasoning_variants: variants,
                    busy: true,
                    running_session_id: state.running_session_id,
                }));
            }
            // Does the running runtime fit the target (same workspace; its
            // recorded model equals the running model or is retired/unknown)?
            let running = state
                .running_runtime
                .clone()
                .or_else(|| Some(Arc::clone(&display)));
            if let Some(running) = running {
                let running_fits = session.workspace_path == running.workspace_key
                    && (session.model_id == running.model.id
                        || running.loaded.catalog.model(&session.model_id).is_none());
                if running_fits {
                    let retire = switch_display_to_running(&mut state, Arc::clone(&running))?;
                    let is_running = state.running_session_id == Some(id);
                    // T65: the target's persisted primary agent drives its idle
                    // runner and effective model.
                    let agent = persisted_agent(&running, &session);
                    let runner = if is_running {
                        state
                            .running_runner
                            .clone()
                            .or_else(|| state.runner.clone())
                    } else {
                        Some(Arc::new(running.runner_for_agent(&session, Some(&agent))))
                    };
                    let mode = session.mode;
                    state.session = Some(session.clone());
                    state.runner = runner;
                    state.mode = mode;
                    state.agent = agent.clone();
                    let (model, effort, variants) = effective_model_view(&running, &agent);
                    let detail = SessionDetail {
                        session: SessionDto::from(&session),
                        messages: messages.iter().map(MessageDto::from).collect(),
                        model_id: model.id.clone(),
                        mode,
                        agent,
                        reasoning_effort: effort,
                        reasoning_variants: variants,
                        busy: true,
                        running_session_id: state.running_session_id,
                    };
                    // The previous displayed runtime is retired only after the
                    // state lock is released.
                    drop(state);
                    if let Some((bridge, runtime)) = retire {
                        retire_runtime(bridge, runtime).await;
                    }
                    return Ok(Some(detail));
                }
            }
            // Another model or another workspace: build a display runtime for
            // the target while the running runtime keeps the turn alive.
            if !Path::new(&session.workspace_path).is_dir() {
                return Err(format!(
                    "cannot open workspace `{}`: the directory no longer exists",
                    session.workspace_path
                ));
            }
            state.display_switching = true;
            Some((
                PathBuf::from(&session.workspace_path),
                session.model_id.clone(),
                session.mode,
                id,
            ))
        };
        let Some((workspace, preferred_model, mode, target_id)) = build_plan else {
            return Ok(None);
        };
        // Phase 2: build the display runtime outside the state lock; the
        // running turn keeps streaming on its own runtime meanwhile.
        let built = self
            .build_preferred(&workspace, Some(preferred_model), mode)
            .await;
        let built = match built {
            Ok(runtime) => runtime,
            Err(error) => {
                self.inner.lock().await.display_switching = false;
                return Err(error);
            }
        };
        let (new_runtime, new_bridge) = self.adopt_runtime(built);
        // Phase 3: install the display runtime unless shutdown raced the build.
        let mut state = self.inner.lock().await;
        state.display_switching = false;
        if state.retired {
            drop(state);
            retire_runtime(Some(new_bridge), Some(new_runtime)).await;
            return Err("the TruongCode runtime has been shut down".to_owned());
        }
        let session = match new_runtime.repository.get_session(target_id) {
            Ok(Some(session)) => session,
            Ok(None) => {
                drop(state);
                retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                return Err(format!("session `{target_id}` was not found"));
            }
            Err(error) => {
                drop(state);
                retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                return Err(format!("failed to load session `{target_id}`: {error}"));
            }
        };
        let messages = match new_runtime.repository.load_messages(target_id) {
            Ok(messages) => messages,
            Err(error) => {
                drop(state);
                retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                return Err(format!(
                    "failed to load messages for session `{target_id}`: {error}"
                ));
            }
        };
        // The turn may have finished while the display runtime was building:
        // completion already cleared the running identity (and retired any
        // background runtime), so the new display runtime simply becomes the
        // displayed runtime and the session is idle.
        let busy = state.busy;
        let running_session_id = state.running_session_id;
        // T65: the target's persisted primary agent drives its runner and the
        // effective model reported to the composer.
        let agent = persisted_agent(&new_runtime, &session);
        let retire = adopt_display_runtime(
            &mut state,
            Arc::clone(&new_runtime),
            new_bridge,
            &session,
            session.mode,
            &agent,
        );
        let (model, effort, variants) = effective_model_view(&new_runtime, &agent);
        let detail = SessionDetail {
            session: SessionDto::from(&session),
            messages: messages.iter().map(MessageDto::from).collect(),
            model_id: model.id.clone(),
            mode: session.mode,
            agent,
            reasoning_effort: effort,
            reasoning_variants: variants,
            busy,
            running_session_id,
        };
        drop(state);
        retire_runtime(retire.0, retire.1).await;
        Ok(Some(detail))
    }

    /// Shared body of `load_session` / `open_session_anywhere`: activate one
    /// session in the *current* runtime. The caller must hold the transition
    /// flag. Rebuilds the runtime for the session's recorded model when the
    /// catalog still resolves it, then installs its runner and transcript.
    async fn activate_session(&self, id: Uuid) -> Result<SessionDetail, String> {
        let mut runtime = self.require_runtime().await?;
        let session = runtime
            .repository
            .get_session(id)
            .map_err(|error| format!("failed to load session `{id}`: {error}"))?
            .ok_or_else(|| format!("session `{id}` was not found"))?;
        if session.workspace_path != runtime.workspace_key {
            return Err(format!(
                "session `{id}` belongs to a different workspace (`{}`)",
                session.workspace_path
            ));
        }
        let messages = runtime
            .repository
            .load_messages(id)
            .map_err(|error| format!("failed to load messages for session `{id}`: {error}"))?;

        if session.model_id != runtime.model.id
            && runtime.loaded.catalog.model(&session.model_id).is_some()
        {
            let new_runtime = build_runtime(
                &self.options,
                &runtime.workspace_root,
                Some(session.model_id.clone()),
                session.mode,
            )
            .await
            .map_err(|error| {
                format!(
                    "failed to switch to the session model `{}`: {error}",
                    session.model_id
                )
            })?;
            let (new_runtime, new_bridge) = self.adopt_runtime(new_runtime);
            let (old_runtime, old_bridge) = {
                let mut state = self.inner.lock().await;
                // Shutdown may have raced with the rebuild: never install
                // a runtime after `shutdown` already took ownership.
                if state.retired {
                    drop(state);
                    retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                (
                    state.runtime.replace(Arc::clone(&new_runtime)),
                    state.bridge.replace(new_bridge),
                )
            };
            retire_runtime(old_bridge, old_runtime).await;
            runtime = new_runtime;
        }

        // T65: load the persisted per-chat primary agent (Build when unset or
        // when the definition was removed) and build the runner for it.
        let agent = persisted_agent(&runtime, &session);
        let runner = build_runner(&runtime, &session, &agent, session.mode);
        let (model, effort, variants) = effective_model_view(&runtime, &agent);
        {
            let mut state = self.inner.lock().await;
            state.session = Some(session.clone());
            state.runner = Some(Arc::new(runner));
            state.mode = session.mode;
            state.agent = agent.clone();
            state.busy = false;
            state.running_session_id = None;
            state.running_runner = None;
            state.running_runtime = None;
            state.running_bridge = None;
        }
        Ok(SessionDetail {
            session: SessionDto::from(&session),
            messages: messages.iter().map(MessageDto::from).collect(),
            model_id: model.id.clone(),
            mode: session.mode,
            agent,
            reasoning_effort: effort,
            reasoning_variants: variants,
            busy: false,
            running_session_id: None,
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
        let title = title.trim();
        if title.is_empty() {
            return Err("Session title cannot be empty.".to_owned());
        }
        if title.chars().count() > SESSION_TITLE_MAX_CHARS {
            return Err(format!(
                "Session title must be {SESSION_TITLE_MAX_CHARS} characters or fewer."
            ));
        }
        let session = {
            let state = self.inner.lock().await;
            state.session.clone()
        }
        .ok_or_else(|| "Start a conversation before renaming.".to_owned())?;
        let runtime = self.require_runtime().await?;
        runtime
            .repository
            .update_session_title(session.id, title)
            .map_err(|error| format!("failed to rename session `{}`: {error}", session.id))?;
        let updated = runtime
            .repository
            .get_session(session.id)
            .map_err(|error| format!("failed to load session `{}`: {error}", session.id))?
            .ok_or_else(|| format!("session `{}` was not found", session.id))?;
        {
            let mut state = self.inner.lock().await;
            state.session = Some(updated);
        }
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
        let session = match explicit {
            Some(id) => {
                let runtime = self.require_runtime().await?;
                let session = runtime
                    .repository
                    .get_session(id)
                    .map_err(|error| format!("failed to load session `{id}`: {error}"))?
                    .ok_or_else(|| format!("session `{id}` was not found"))?;
                if session.workspace_path != runtime.workspace_key {
                    return Err(format!(
                        "session `{}` belongs to a different workspace (`{}`)",
                        session.id, session.workspace_path
                    ));
                }
                session
            }
            None => {
                let state = self.inner.lock().await;
                state
                    .session
                    .clone()
                    .ok_or_else(|| "Start a conversation before exporting.".to_owned())?
            }
        };
        let runtime = self.require_runtime().await?;
        let messages = runtime
            .repository
            .load_messages(session.id)
            .map_err(|error| {
                format!(
                    "failed to load messages for session `{}`: {error}",
                    session.id
                )
            })?;
        let export = SessionExport {
            session: SessionDto::from(&session),
            workspace_path: runtime.workspace_key.clone(),
            messages: messages.iter().map(MessageDto::from).collect(),
        };
        serde_json::to_string_pretty(&export)
            .map_err(|error| format!("failed to serialize session export: {error}"))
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
    /// Refused while a turn is running or cancelling with `Turn is running.
    /// Stop it first, then import.` (the running turn is never cancelled
    /// silently), and while another lifecycle transition is active. Invalid
    /// payloads are clean errors; a failure while appending history or
    /// activating the session deletes the partial session so no half-imported
    /// thread is left behind. The source file (for
    /// [`Self::import_session_file`]) is only read, never written.
    pub async fn import_session_json(&self, json: &str) -> Result<WorkspaceSnapshot, String> {
        let parsed = crate::session_import::parse_session_import(json)?;
        self.begin_idle_transition("Turn is running. Stop it first, then import.")
            .await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let current_mode = self.inner.lock().await.mode;
            let mode = parsed.mode.unwrap_or(current_mode);
            let model_id = import_effective_model(&runtime, &parsed.model_id);
            let new_session = NewSession::new(runtime.workspace_key.clone(), model_id)
                .with_mode(mode)
                .with_title(parsed.title.clone());
            let session = runtime
                .repository
                .create_session(&new_session)
                .map_err(|error| format!("failed to create the imported session: {error}"))?;
            for imported in &parsed.messages {
                let message = Message {
                    id: imported.id,
                    session_id: session.id,
                    role: imported.role,
                    parts: imported.parts.clone(),
                    created_at: imported.created_at,
                };
                if let Err(error) = runtime.repository.append_message(&message) {
                    let _ = runtime.repository.delete_session(session.id);
                    return Err(format!("failed to import the session history: {error}"));
                }
            }
            if let Err(error) = self.activate_session(session.id).await {
                let _ = runtime.repository.delete_session(session.id);
                return Err(error);
            }
            // Announce on the effective runtime (activate_session may have
            // rebuilt it for the imported model).
            let active = self.require_runtime().await?;
            active.announce_session(&session);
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
    /// workspace; unknown/malformed ids are clean errors.
    pub async fn fork_session(
        &self,
        session_id: Option<&str>,
    ) -> Result<WorkspaceSnapshot, String> {
        let explicit = match session_id {
            Some(raw) => Some(parse_session_id(raw)?),
            None => None,
        };
        self.begin_transition().await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let source = match explicit {
                Some(id) => runtime
                    .repository
                    .get_session(id)
                    .map_err(|error| format!("failed to load session `{id}`: {error}"))?
                    .ok_or_else(|| format!("session `{id}` was not found"))?,
                None => {
                    let state = self.inner.lock().await;
                    state
                        .session
                        .clone()
                        .ok_or_else(|| "There is no active session to fork.".to_owned())?
                }
            };
            if source.workspace_path != runtime.workspace_key {
                return Err(format!(
                    "session `{}` belongs to a different workspace (`{}`)",
                    source.id, source.workspace_path
                ));
            }
            let messages = runtime
                .repository
                .load_messages(source.id)
                .map_err(|error| {
                    format!(
                        "failed to load messages for session `{}`: {error}",
                        source.id
                    )
                })?;
            let new_session =
                NewSession::new(runtime.workspace_key.clone(), source.model_id.clone())
                    .with_mode(source.mode)
                    .with_title(fork_title(&source.title));
            let fork = runtime
                .repository
                .create_session(&new_session)
                .map_err(|error| format!("failed to create the forked session: {error}"))?;
            let id_map: HashMap<Uuid, Uuid> = messages
                .iter()
                .map(|message| (message.id, Uuid::new_v4()))
                .collect();
            for message in &messages {
                let Some(new_id) = id_map.get(&message.id).copied() else {
                    continue;
                };
                let mut parts = message.parts.clone();
                for part in &mut parts {
                    if let MessagePart::Compaction {
                        compacted_up_to_message_id,
                        ..
                    } = part
                    {
                        if let Some(mapped) = id_map.get(compacted_up_to_message_id) {
                            *compacted_up_to_message_id = *mapped;
                        }
                    }
                }
                if let Err(error) = runtime.repository.append_message(&Message {
                    id: new_id,
                    session_id: fork.id,
                    role: message.role,
                    parts,
                    created_at: message.created_at,
                }) {
                    let _ = runtime.repository.delete_session(fork.id);
                    return Err(format!("failed to copy the session history: {error}"));
                }
            }
            // T65: a fork inherits the source chat's selected primary agent.
            let agent = persisted_agent(&runtime, &source);
            if agent != DEFAULT_AGENT_ID {
                if let Err(error) = runtime.repository.set_session_agent(fork.id, Some(&agent)) {
                    let _ = runtime.repository.delete_session(fork.id);
                    return Err(format!("failed to copy the session agent: {error}"));
                }
            }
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
                state.busy = false;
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
    /// text message starts a turn; everything up to the next user text message
    /// belongs to it), and the copy includes the whole turn, so picking the
    /// user bubble or the assistant reply of the same turn yields the same
    /// prefix. Messages get fresh UUIDs; parts, tool call/result pairs, stop
    /// metadata, original timestamps and compaction pointers (remapped to the
    /// copied ids) are preserved. The fork inherits the source's workspace,
    /// model and mode, uses the existing `"{title} (fork)"` naming, starts
    /// without snapshot/undo history or subagent children, and makes no
    /// provider call. The source session is never modified.
    ///
    /// Refused while a turn is running (`Turn is running. Stop it first, then
    /// fork.`) instead of cancelling it; a concurrent lifecycle transition is
    /// refused like every other command. The new fork becomes the active
    /// session and the returned snapshot is ready for the transcript, tabs,
    /// sidebar and Review refresh.
    pub async fn fork_session_from_message(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        let source_id = parse_session_id(session_id)?;
        let target_message_id = parse_message_id(message_id)?;
        self.begin_idle_transition("Turn is running. Stop it first, then fork.")
            .await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let source = runtime
                .repository
                .get_session(source_id)
                .map_err(|error| format!("failed to load session `{source_id}`: {error}"))?
                .ok_or_else(|| format!("session `{source_id}` was not found"))?;
            if source.workspace_path != runtime.workspace_key {
                return Err(format!(
                    "session `{}` belongs to a different workspace (`{}`)",
                    source.id, source.workspace_path
                ));
            }
            let fork = runtime
                .repository
                .fork_session_from_message(source.id, target_message_id, fork_title(&source.title))
                .map_err(|error| match error {
                    HistoryError::MessageNotInSession { .. } => format!(
                        "message `{target_message_id}` was not found in session `{}`",
                        source.id
                    ),
                    other => format!("failed to fork the session: {other}"),
                })?;
            // T65: a fork inherits the source chat's selected primary agent.
            let agent = persisted_agent(&runtime, &source);
            if agent != DEFAULT_AGENT_ID {
                if let Err(error) = runtime
                    .repository
                    .set_session_agent(fork.session.id, Some(&agent))
                {
                    let _ = runtime.repository.delete_session(fork.session.id);
                    return Err(format!("failed to copy the session agent: {error}"));
                }
            }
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
                state.busy = false;
            }
            Ok(())
        }
        .await;
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// T36: rewind the active session to the start of the turn that contains
    /// `message_id`.
    ///
    /// Removes the selected message's turn and every later message, and
    /// restores the workspace to the state at the start of that turn — the
    /// earliest snapshot (in transcript order of its `message_id`) owned by a
    /// removed message. Snapshot rows of the removed span are deleted so
    /// Review and `/undo` only cover what remains; when the removed span has
    /// no snapshot the workspace is left untouched. The file tracker is cleared
    /// and the transcript rows are removed in one transaction *after* a
    /// successful workspace restore, so a restore failure leaves the session
    /// unchanged.
    ///
    /// The target must be the active session (otherwise the shared workspace
    /// could be restored underneath a different thread). Refused while a turn
    /// is running or cancelling with `Turn is running. Stop it first, then
    /// rewind.` — the turn is never cancelled silently. Unknown, foreign and
    /// malformed ids are clean errors. The title, mode, model and workspace are
    /// kept; `updated_at` is bumped. Returns the ready snapshot with the
    /// truncated transcript so the caller can refresh the board, tabs and
    /// Review.
    pub async fn rewind_session_to_message(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        let target_id = parse_session_id(session_id)?;
        let target_message_id = parse_message_id(message_id)?;
        self.begin_idle_transition("Turn is running. Stop it first, then rewind.")
            .await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let active = {
                let state = self.inner.lock().await;
                state
                    .session
                    .clone()
                    .ok_or_else(|| "There is no active session to rewind.".to_owned())?
            };
            if active.id != target_id {
                return Err(format!(
                    "session `{target_id}` is not the active session; open it before rewinding"
                ));
            }
            if active.workspace_path != runtime.workspace_key {
                return Err(format!(
                    "session `{}` belongs to a different workspace (`{}`)",
                    active.id, active.workspace_path
                ));
            }
            let plan = runtime
                .repository
                .plan_rewind_to_message(target_id, target_message_id)
                .map_err(|error| match error {
                    HistoryError::MessageNotInSession { .. } => format!(
                        "message `{target_message_id}` was not found in the active session"
                    ),
                    other => format!("failed to prepare the rewind: {other}"),
                })?;
            if let Some(snapshot) = &plan.restore_snapshot {
                runtime
                    .snapshot_manager
                    .restore(snapshot.id)
                    .await
                    .map_err(|error| {
                        format!(
                            "Could not restore the workspace snapshot; the transcript was not changed: {error}"
                        )
                    })?;
            }
            // The workspace may now match an older tree: drop file-freshness
            // records and any live diagnostics derived from the newer files.
            runtime.file_tracker.clear();
            let outcome = runtime.repository.apply_rewind(&plan).map_err(|error| {
                format!("the workspace was restored, but the transcript could not be rewound: {error}")
            })?;
            // T58: snapshot rows of the removed span are gone and the workspace
            // was restored outside the undo/redo flow — start a fresh branch.
            runtime
                .snapshot_history
                .clear_session(&runtime.snapshot_manager, target_id);
            {
                let mut state = self.inner.lock().await;
                if state.retired {
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                if state
                    .session
                    .as_ref()
                    .is_some_and(|session| session.id == outcome.session.id)
                {
                    state.session = Some(outcome.session.clone());
                }
            }
            Ok(())
        }
        .await;
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// Delete a session in the current workspace (T6.2).
    ///
    /// Only sessions belonging to the active workspace can be deleted; a
    /// session from another workspace, an unknown id or a malformed id is a
    /// clean error. The repository removes the row and (via `ON DELETE
    /// CASCADE`) its messages, parts, snapshots and subagent children.
    ///
    /// * **Active session:** a busy turn is cancelled and awaited first; then
    ///   the newest remaining top-level session in the workspace is activated.
    ///   If none remains, the runtime returns to the clean new-thread state
    ///   (`session: None`, empty sessions/messages) keeping the current mode
    ///   for the next session.
    /// * **Non-active session:** the active session, its runner and transcript
    ///   are kept intact; deleting another session while a turn is running is
    ///   refused with a clean error (no surprise cancellation). Deleting a
    ///   parent of the active child removes the child too, so the same
    ///   replacement logic runs when the active session disappears.
    pub async fn delete_session(&self, session_id: &str) -> Result<WorkspaceSnapshot, String> {
        let id = parse_session_id(session_id)?;
        {
            let state = self.inner.lock().await;
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            let target = runtime
                .repository
                .get_session(id)
                .map_err(|error| format!("failed to load session `{id}`: {error}"))?
                .ok_or_else(|| format!("session `{id}` was not found"))?;
            if target.workspace_path != runtime.workspace_key {
                return Err(format!(
                    "session `{id}` belongs to a different workspace (`{}`)",
                    target.workspace_path
                ));
            }
            let is_active = state
                .session
                .as_ref()
                .is_some_and(|session| session.id == id);
            if state.busy && !is_active {
                return Err(
                    "cannot delete another session while a turn is running; wait for it to finish or stop it first"
                        .to_owned(),
                );
            }
        }
        self.begin_transition().await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let active_before = self.inner.lock().await.session.clone();
            let deleted = runtime
                .repository
                .delete_session(id)
                .map_err(|error| format!("failed to delete session `{id}`: {error}"))?;
            if !deleted {
                return Err(format!("session `{id}` was not found"));
            }
            // T58: drop any in-memory undo/redo branch for the deleted session
            // (a cascade may also remove child sessions; their entries rebuild
            // or clear lazily from the database on the next step).
            runtime
                .snapshot_history
                .clear_session(&runtime.snapshot_manager, id);
            // The active session is gone when it was the target itself, or when
            // deleting a parent cascaded to the active subagent child.
            let active_survived = match &active_before {
                Some(active) => runtime
                    .repository
                    .get_session(active.id)
                    .map_err(|error| format!("failed to load session `{}`: {error}", active.id))?
                    .is_some(),
                None => true,
            };
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if !active_survived {
                let mut remaining: Vec<SessionRecord> = runtime
                    .repository
                    .list_sessions_for_workspace(&runtime.workspace_key, None)
                    .map_err(|error| format!("failed to list sessions: {error}"))?
                    .into_iter()
                    .filter(|session| session.parent_id.is_none())
                    .collect();
                remaining.sort_by(|left, right| {
                    right
                        .updated_at
                        .cmp(&left.updated_at)
                        .then_with(|| right.created_at.cmp(&left.created_at))
                        .then_with(|| left.id.cmp(&right.id))
                });
                match remaining.into_iter().next() {
                    Some(next) => {
                        // T65: fall back to the next session's persisted agent.
                        let agent = persisted_agent(&runtime, &next);
                        let runner = build_runner(&runtime, &next, &agent, next.mode);
                        state.mode = next.mode;
                        state.session = Some(next);
                        state.runner = Some(Arc::new(runner));
                        state.agent = agent;
                    }
                    None => {
                        // Clean new-thread state; the next prompt creates a
                        // fresh session with the current mode/model.
                        state.session = None;
                        state.runner = None;
                        state.agent = DEFAULT_AGENT_ID.to_owned();
                    }
                }
            }
            state.busy = false;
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
        let runtime = self.require_runtime().await?;
        Ok(crate::workspace_files::search_files(
            &runtime.workspace_root,
            query,
            limit,
        ))
    }

    /// T17 read-only file viewer: read a workspace-relative file with strict
    /// containment, a 512 KiB cap and binary detection. Never exposes paths
    /// outside the active workspace and never writes.
    pub async fn read_workspace_file(
        &self,
        path: &str,
    ) -> Result<crate::workspace_files::WorkspaceFileContent, String> {
        let runtime = self.require_runtime().await?;
        crate::workspace_files::read_file(&runtime.workspace_root, path)
    }

    /// T59 FileViewer image preview: read an allowlisted workspace-relative
    /// image as base64 with the same strict containment as `read_workspace_file`
    /// and an 8 MiB cap. Over-cap files are rejected cleanly, never truncated.
    pub async fn read_workspace_media(
        &self,
        path: &str,
    ) -> Result<crate::workspace_files::WorkspaceMedia, String> {
        let runtime = self.require_runtime().await?;
        crate::workspace_files::read_media(&runtime.workspace_root, path)
    }

    /// T32 workspace Files tree: bounded (≤2000), sorted, `.gitignore`-aware
    /// workspace file list; directories are derived from the paths in the UI.
    pub async fn list_workspace_tree(
        &self,
        limit: Option<usize>,
    ) -> Result<crate::workspace_files::WorkspaceTreeListing, String> {
        let runtime = self.require_runtime().await?;
        Ok(crate::workspace_files::list_tree_files(
            &runtime.workspace_root,
            limit,
        ))
    }

    /// T32 open-in: reveal a workspace-relative file/folder (or the workspace
    /// root when `path` is omitted) in the system file manager. Path-guarded,
    /// argv-only and spawned on a blocking worker.
    pub async fn reveal_in_file_manager(&self, path: Option<&str>) -> Result<(), String> {
        let runtime = self.require_runtime().await?;
        let root = runtime.workspace_root.clone();
        let path = path.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            crate::open_in::reveal_in_file_manager(&root, path.as_deref())
        })
        .await
        .map_err(|error| format!("Could not reveal the file: {error}"))?
    }

    /// T32 open-in: open a workspace-relative file/folder (or the workspace
    /// root) in an allowlisted installed editor, or in the system default
    /// handler when `editor` is omitted/blank. Path-guarded, argv-only and
    /// spawned on a blocking worker.
    pub async fn open_in_editor(
        &self,
        path: Option<&str>,
        editor: Option<&str>,
    ) -> Result<(), String> {
        let runtime = self.require_runtime().await?;
        let root = runtime.workspace_root.clone();
        let path = path.map(str::to_owned);
        let editor = editor.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            crate::open_in::open_in_editor(&root, path.as_deref(), editor.as_deref())
        })
        .await
        .map_err(|error| format!("Could not open the editor: {error}"))?
    }

    /// T67: overlay desktop-only auth states (`pending` while a browser
    /// sign-in runs, `error` from a failed flow, `authorized` between token
    /// save and reconnect) onto a settings overview. Live `needs_auth` /
    /// `authorized` / `none` states come from the MCP manager.
    async fn apply_mcp_auth_overrides(&self, overview: &mut SettingsOverview) {
        let state = self.inner.lock().await;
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
        let raw = read_global_config(&runtime.loaded.paths.global_config)?;
        let mut overview = overview_with_custom_agents(&runtime, &raw);
        self.apply_mcp_auth_overrides(&mut overview).await;
        Ok(overview)
    }

    /// Change one global permission action to `allow`, `ask` or `deny` (T6.3).
    ///
    /// Semantics and guards:
    /// * validates the action (the 7 canonical actions) and effect;
    /// * refuses cleanly while a turn is running (no surprise cancellation);
    /// * writes only the global config: that action's existing rules (including
    ///   the `bash` alias for `shell` and any `[permissions.<action>]` pattern
    ///   table) are replaced with a single `action = "<effect>"` entry; every
    ///   other key — other actions, pattern tables, `default_model`,
    ///   `reasoning_effort`, MCP servers, unknown keys — is preserved. Project
    ///   config is never touched (it can still only narrow these rules);
    /// * rebuilds and adopts the runtime for the same workspace/model/mode so
    ///   the new permission engine is live immediately; the active session,
    ///   transcript, mode, model and reasoning effort are preserved and the
    ///   runner is rebuilt with the new engine. If the rebuild fails the
    ///   previous global config text is restored and the old runtime stays;
    /// * choosing the already-effective simple string is a no-op.
    ///
    /// Returns the refreshed [`SettingsOverview`] from the live runtime.
    pub async fn set_permission(
        &self,
        action: &str,
        effect: &str,
    ) -> Result<SettingsOverview, String> {
        let action = canonical_action(action)?;
        let effect = canonical_effect(effect)?;
        {
            let state = self.inner.lock().await;
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            if state.busy {
                return Err(
                    "Cannot change permissions while a turn is running; wait for it to finish or stop it first."
                        .to_owned(),
                );
            }
            let raw = read_global_config(&runtime.loaded.paths.global_config)?;
            let current = permission_setting(&raw, action);
            if current.effect == effect && !current.has_pattern_rules {
                drop(state);
                let mut overview = overview_with_custom_agents(&runtime, &raw);
                self.apply_mcp_auth_overrides(&mut overview).await;
                return Ok(overview);
            }
        }
        self.begin_transition().await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let paths = runtime.loaded.paths.clone();
            let previous_text = std::fs::read_to_string(&paths.global_config).ok();
            let mut raw = read_global_config(&paths.global_config)?;
            apply_permission(&mut raw, action, effect)?;
            let serialized = serialize_global_config(&raw)?;
            write_global_config(&paths.global_config, &serialized)?;
            let mode = self.inner.lock().await.mode;
            let model_id = runtime.model.id.clone();
            let new_runtime =
                match build_runtime(&self.options, &runtime.workspace_root, Some(model_id), mode)
                    .await
                {
                    Ok(new_runtime) => new_runtime,
                    Err(error) => {
                        let _ =
                            restore_global_config(&paths.global_config, previous_text.as_deref());
                        return Err(format!("failed to apply the permission change: {error}"));
                    }
                };
            let (new_runtime, new_bridge) = self.adopt_runtime(new_runtime);
            let (old_runtime, old_bridge) = {
                let mut state = self.inner.lock().await;
                if state.retired {
                    drop(state);
                    retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                    let _ = restore_global_config(&paths.global_config, previous_text.as_deref());
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                let old_runtime = state.runtime.replace(Arc::clone(&new_runtime));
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
        let runtime = self.require_runtime().await?;
        let raw = read_global_config(&runtime.loaded.paths.global_config)?;
        let mut overview = overview_with_custom_agents(&runtime, &raw);
        self.apply_mcp_auth_overrides(&mut overview).await;
        Ok(overview)
    }

    /// Add one global permission pattern rule (T19) and apply it live.
    ///
    /// `pattern` is validated as a `globset` glob (same compiler as the
    /// permission engine), trimmed and bounded; `effect` is `allow`/`ask`/
    /// `deny`; `action` is one of the nine canonical actions. Adding a rule to
    /// an action that currently uses a single string shorthand converts the
    /// action to a pattern table and keeps the shorthand effect as the
    /// catch-all `"*"` rule, so `shell = "ask"` + `git *` allow allows `git …`
    /// while everything else keeps asking. Only the global `[permissions]`
    /// table is touched (other actions, unrelated keys and project config are
    /// untouched) and the runtime is rebuilt/adopted like [`Self::set_permission`]
    /// (busy turns are refused; session/transcript/model/mode are preserved; a
    /// failed rebuild restores the previous config text). Adding an existing
    /// pattern with the same effect is a no-op overview.
    pub async fn add_permission_rule(
        &self,
        action: &str,
        pattern: &str,
        effect: &str,
    ) -> Result<SettingsOverview, String> {
        self.mutate_permission_rule(|table| add_permission_rule(table, action, pattern, effect))
            .await
    }

    /// Remove one global permission pattern rule (T19) and apply it live.
    ///
    /// The rule must exist for `action` with the given `pattern` and `effect`
    /// (a stale UI gets a clean error instead of removing something else).
    /// Removing the last pattern removes the action's table key entirely so the
    /// action falls back to the engine's `ask` default. Only the global
    /// `[permissions]` table is touched and the runtime is rebuilt/adopted like
    /// [`Self::set_permission`]; a running turn is refused cleanly.
    pub async fn remove_permission_rule(
        &self,
        action: &str,
        pattern: &str,
        effect: &str,
    ) -> Result<SettingsOverview, String> {
        self.mutate_permission_rule(|table| {
            remove_permission_rule(table, action, pattern, effect).map(|()| true)
        })
        .await
    }

    /// Shared guarded write + live runtime rebuild for permission pattern-rule
    /// edits. `mutate` returns `false` for a no-op (no write, no rebuild).
    async fn mutate_permission_rule<F>(&self, mutate: F) -> Result<SettingsOverview, String>
    where
        F: Fn(&mut toml::Table) -> Result<bool, String>,
    {
        self.mutate_live_config(
            "Cannot change permissions while a turn is running; wait for it to finish or stop it first.",
            "permission change",
            |_, table| mutate(table),
        )
        .await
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
                self.apply_mcp_auth_overrides(&mut overview).await;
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
            let previous_text = std::fs::read_to_string(&paths.global_config).ok();
            let mut raw = read_global_config(&paths.global_config)?;
            apply_title_model(&mut raw, requested.as_deref())?;
            let serialized = serialize_global_config(&raw)?;
            write_global_config(&paths.global_config, &serialized)?;
            let mode = self.inner.lock().await.mode;
            let model_id = runtime.model.id.clone();
            let new_runtime =
                match build_runtime(&self.options, &runtime.workspace_root, Some(model_id), mode)
                    .await
                {
                    Ok(new_runtime) => new_runtime,
                    Err(error) => {
                        let _ =
                            restore_global_config(&paths.global_config, previous_text.as_deref());
                        return Err(format!(
                            "failed to apply the title-generation model: {error}"
                        ));
                    }
                };
            let (new_runtime, new_bridge) = self.adopt_runtime(new_runtime);
            let (old_runtime, old_bridge) = {
                let mut state = self.inner.lock().await;
                if state.retired {
                    drop(state);
                    retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                    let _ = restore_global_config(&paths.global_config, previous_text.as_deref());
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                let old_runtime = state.runtime.replace(Arc::clone(&new_runtime));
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
                self.apply_mcp_auth_overrides(&mut overview).await;
                return Ok(overview);
            }
        }
        self.begin_transition().await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let paths = runtime.loaded.paths.clone();
            let previous_text = std::fs::read_to_string(&paths.global_config).ok();
            let mut raw = read_global_config(&paths.global_config)?;
            if !mutate(&runtime, &mut raw)? {
                return Ok(());
            }
            let serialized = serialize_global_config(&raw)?;
            write_global_config(&paths.global_config, &serialized)?;
            let mode = self.inner.lock().await.mode;
            let model_id = runtime.model.id.clone();
            let new_runtime =
                match build_runtime(&self.options, &runtime.workspace_root, Some(model_id), mode)
                    .await
                {
                    Ok(new_runtime) => new_runtime,
                    Err(error) => {
                        let _ =
                            restore_global_config(&paths.global_config, previous_text.as_deref());
                        return Err(format!("failed to apply the {change_label}: {error}"));
                    }
                };
            let (new_runtime, new_bridge) = self.adopt_runtime(new_runtime);
            let (old_runtime, old_bridge) = {
                let mut state = self.inner.lock().await;
                if state.retired {
                    drop(state);
                    retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                    let _ = restore_global_config(&paths.global_config, previous_text.as_deref());
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                let old_runtime = state.runtime.replace(Arc::clone(&new_runtime));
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
        let overview = self
            .mutate_mcp_config(|table| {
                apply_mcp_server(table, &input)?;
                Ok(true)
            })
            .await?;
        if forget_tokens {
            self.forget_mcp_auth(&name).await;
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
        let overview = self
            .mutate_mcp_config(|table| {
                remove_mcp_server(table, &name)?;
                Ok(true)
            })
            .await?;
        self.forget_mcp_auth(&name).await;
        Ok(overview)
    }

    // -----------------------------------------------------------------------
    // MCP OAuth sign-in / sign-out / status (T67)
    // -----------------------------------------------------------------------

    /// T67: clear every desktop-side sign-in artifact for `server`: bump the
    /// generation (so an in-flight browser flow cannot write tokens afterwards),
    /// drop pending/error/authorized overrides and delete the stored tokens.
    async fn forget_mcp_auth(&self, server: &str) {
        {
            let mut state = self.inner.lock().await;
            let next = state
                .mcp_auth_generations
                .get(server)
                .copied()
                .unwrap_or(0)
                .saturating_add(1);
            state.mcp_auth_generations.insert(server.to_owned(), next);
            state.mcp_auth_overrides.remove(server);
        }
        if let Some(store) = OAuthTokenStore::default_store() {
            if let Err(error) = store.remove_server(server) {
                tracing::warn!(
                    target: "truongcode::mcp_auth",
                    server = %server,
                    error = %error.message(),
                    "could not remove stored OAuth tokens"
                );
            }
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
    pub async fn start_mcp_oauth(
        self: &Arc<Self>,
        server: &str,
    ) -> Result<McpAuthStatusDto, String> {
        let name = server.trim().to_owned();
        if name.is_empty() {
            return Err("Choose an MCP server to sign in to.".to_owned());
        }
        let config = self.mcp_server_config(&name).await?;
        Self::validate_oauth_server(&name, &config)?;
        let store = OAuthTokenStore::default_store().ok_or_else(|| {
            "Could not locate the TruongCode data directory for the OAuth token store.".to_owned()
        })?;
        let pending = McpAuthStatus::pending(format!(
            "Waiting for browser sign-in for MCP server `{name}`…"
        ));
        let generation = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.busy {
                return Err(
                    "Cannot sign in to MCP servers while a turn is running; wait for it to finish or stop it first."
                        .to_owned(),
                );
            }
            if let Some(existing) = state.mcp_auth_overrides.get(&name) {
                if existing.state == McpAuthState::Pending {
                    return Ok(auth_status_dto(existing.clone()));
                }
            }
            let next = state
                .mcp_auth_generations
                .get(&name)
                .copied()
                .unwrap_or(0)
                .saturating_add(1);
            state.mcp_auth_generations.insert(name.clone(), next);
            state
                .mcp_auth_overrides
                .insert(name.clone(), pending.clone());
            next
        };
        self.emit_mcp_auth(&name, &pending);
        let server_url = config.url.clone().unwrap_or_default();
        let mut flow = McpOAuthFlow::new(
            name.clone(),
            server_url,
            config.oauth_config().cloned(),
            store.clone(),
        );
        if let Some(opener) = self.oauth_opener.clone() {
            flow = flow.with_opener(opener);
        }
        let runtime = Arc::clone(self);
        tokio::spawn(async move {
            runtime
                .complete_mcp_oauth(name, generation, flow, store)
                .await;
        });
        Ok(auth_status_dto(pending))
    }

    /// T67: finish one background sign-in. Only the flow matching the latest
    /// generation may persist tokens (a sign-out or newer sign-in wins);
    /// errors become an `error` override + event and never touch existing
    /// tokens.
    async fn complete_mcp_oauth(
        self: Arc<Self>,
        name: String,
        generation: u64,
        flow: McpOAuthFlow,
        store: OAuthTokenStore,
    ) {
        let outcome = flow.run().await;
        let terminal = match outcome {
            Ok(auth) => {
                let applied = {
                    let mut state = self.inner.lock().await;
                    let current = state.mcp_auth_generations.get(&name).copied().unwrap_or(0);
                    if current != generation || state.retired {
                        None
                    } else {
                        match store.write_server(&name, &auth) {
                            Ok(()) => {
                                state
                                    .mcp_auth_overrides
                                    .insert(name.clone(), McpAuthStatus::authorized());
                                Some(true)
                            }
                            Err(error) => {
                                let status = McpAuthStatus::error(format!(
                                    "Could not save the OAuth tokens for MCP server `{name}`: {}",
                                    error.message()
                                ));
                                state
                                    .mcp_auth_overrides
                                    .insert(name.clone(), status.clone());
                                Some(false)
                            }
                        }
                    }
                };
                match applied {
                    None => return, // superseded by a sign-out / newer flow
                    Some(false) => {
                        let state = self.inner.lock().await;
                        state
                            .mcp_auth_overrides
                            .get(&name)
                            .cloned()
                            .unwrap_or_else(|| McpAuthStatus::error("Could not save OAuth tokens."))
                    }
                    Some(true) => {
                        match self
                            .reconnect_mcp_runtime(&format!("signing in to `{name}`"))
                            .await
                        {
                            Ok(()) => {
                                let status = self
                                    .require_runtime()
                                    .await
                                    .map(|runtime| runtime.mcp.auth_status(&name))
                                    .unwrap_or_else(|_| McpAuthStatus::authorized());
                                let mut state = self.inner.lock().await;
                                state.mcp_auth_overrides.remove(&name);
                                status
                            }
                            Err(error) => {
                                // Tokens are saved; the reconnect may be refused while a
                                // turn runs. Keep `authorized` so the UI offers Reconnect
                                // (retry_mcp_auth) instead of signing in again.
                                tracing::warn!(
                                    target: "truongcode::mcp_auth",
                                    server = %name,
                                    error = %error,
                                    "signed in, but could not reconnect MCP servers yet"
                                );
                                let mut state = self.inner.lock().await;
                                state
                                    .mcp_auth_overrides
                                    .entry(name.clone())
                                    .or_insert_with(McpAuthStatus::authorized)
                                    .clone()
                            }
                        }
                    }
                }
            }
            Err(error) => {
                let status = McpAuthStatus::error(error.message().to_owned());
                let mut state = self.inner.lock().await;
                let current = state.mcp_auth_generations.get(&name).copied().unwrap_or(0);
                if current != generation || state.retired {
                    return;
                }
                state
                    .mcp_auth_overrides
                    .insert(name.clone(), status.clone());
                status
            }
        };
        self.emit_mcp_auth(&name, &terminal);
    }

    /// T67: retry a failed sign-in, or reconnect an already-authorized server.
    ///
    /// * pending flow → returns `pending` (does not start a second flow);
    /// * tokens stored for the server → clears `error` and rebuilds the
    ///   runtime so the server reconnects (`needs_auth` after that starts a
    ///   fresh sign-in instead);
    /// * no tokens → starts a fresh interactive sign-in (same as
    ///   [`AppRuntime::start_mcp_oauth`]).
    pub async fn retry_mcp_auth(
        self: &Arc<Self>,
        server: &str,
    ) -> Result<McpAuthStatusDto, String> {
        let name = server.trim().to_owned();
        if name.is_empty() {
            return Err("Choose an MCP server to retry.".to_owned());
        }
        let config = self.mcp_server_config(&name).await?;
        Self::validate_oauth_server(&name, &config)?;
        {
            let state = self.inner.lock().await;
            if let Some(existing) = state.mcp_auth_overrides.get(&name) {
                if existing.state == McpAuthState::Pending {
                    return Ok(auth_status_dto(existing.clone()));
                }
            }
        }
        let store = OAuthTokenStore::default_store().ok_or_else(|| {
            "Could not locate the TruongCode data directory for the OAuth token store.".to_owned()
        })?;
        let has_tokens = store
            .read_server(&name)
            .map_err(|error| {
                format!(
                    "Could not read the OAuth token store for MCP server `{name}`: {}",
                    error.message()
                )
            })?
            .is_some();
        if !has_tokens {
            return self.start_mcp_oauth(&name).await;
        }
        {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.busy {
                return Err(
                    "Cannot reconnect MCP servers while a turn is running; wait for it to finish or stop it first."
                        .to_owned(),
                );
            }
            state.mcp_auth_overrides.remove(&name);
        }
        self.reconnect_mcp_runtime(&format!("reconnecting `{name}`"))
            .await?;
        let status = {
            let runtime = self.require_runtime().await?;
            runtime.mcp.auth_status(&name)
        };
        if matches!(status.state, McpAuthState::NeedsAuth | McpAuthState::Error) {
            // The stored credential no longer works: start a fresh sign-in.
            return self.start_mcp_oauth(&name).await;
        }
        self.emit_mcp_auth(&name, &status);
        Ok(auth_status_dto(status))
    }

    /// T67: sign out of one remote MCP server.
    ///
    /// Increments the sign-in generation (a pending browser flow can no longer
    /// write tokens), deletes the server's entry from the `0600` token file
    /// (access token, refresh token, DCR client registration and discovery),
    /// clears pending/error overrides, rebuilds the runtime so its tools
    /// disappear and the row flips to `needs_auth` (or `none` when the server
    /// does not require auth), and returns the refreshed overview. Busy turns
    /// are refused cleanly.
    pub async fn sign_out_mcp(&self, server: &str) -> Result<SettingsOverview, String> {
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
        {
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
            let next = state
                .mcp_auth_generations
                .get(&name)
                .copied()
                .unwrap_or(0)
                .saturating_add(1);
            state.mcp_auth_generations.insert(name.clone(), next);
            state.mcp_auth_overrides.remove(&name);
        }
        let store = OAuthTokenStore::default_store().ok_or_else(|| {
            "Could not locate the TruongCode data directory for the OAuth token store.".to_owned()
        })?;
        store.remove_server(&name).map_err(|error| {
            format!(
                "Could not remove the OAuth tokens for MCP server `{name}`: {}",
                error.message()
            )
        })?;
        self.reconnect_mcp_runtime(&format!("signing out of `{name}`"))
            .await?;
        self.settings_overview().await
    }

    /// T67: rebuild/adopt the live runtime without changing the config, so MCP
    /// servers reconnect with the current OAuth token store. Refuses while a
    /// turn is running before touching any state; preserves the active session,
    /// transcript, model, mode and reasoning effort; a failed build keeps the
    /// old runtime. Used after sign-in and sign-out.
    async fn reconnect_mcp_runtime(&self, change_label: &str) -> Result<(), String> {
        {
            let state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.busy {
                return Err(format!(
                    "Cannot reconnect MCP servers after {change_label} while a turn is running; wait for it to finish or stop it first."
                ));
            }
        }
        self.begin_transition().await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let mode = self.inner.lock().await.mode;
            let model_id = runtime.model.id.clone();
            let new_runtime =
                match build_runtime(&self.options, &runtime.workspace_root, Some(model_id), mode)
                    .await
                {
                    Ok(new_runtime) => new_runtime,
                    Err(error) => {
                        return Err(format!(
                            "failed to reconnect MCP servers after {change_label}: {error}"
                        ));
                    }
                };
            let (new_runtime, new_bridge) = self.adopt_runtime(new_runtime);
            let (old_runtime, old_bridge) = {
                let mut state = self.inner.lock().await;
                if state.retired {
                    drop(state);
                    retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                let old_runtime = state.runtime.replace(Arc::clone(&new_runtime));
                let old_bridge = state.bridge.replace(new_bridge);
                if let Some(session) = state.session.clone() {
                    let runner = new_runtime.runner_for(&session);
                    if runner.mode() != state.mode {
                        runner.set_mode(state.mode);
                    }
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

    /// Preview an explicitly chosen OpenCode `opencode.json` / `.jsonc` MCP
    /// import (T29) without writing anything.
    ///
    /// Read-only and secret-free: the file at `path` (absolute, regular file,
    /// ≤2 MiB, JSON or JSONC) is read once, current `mcp.servers` and legacy V1
    /// entries are mapped to TruongCode MCP configs, and the returned
    /// [`McpImportPreview`] carries only env/header **key names**, non-secret
    /// command/args or a display-sanitized URL, enabled/importable flags,
    /// per-server notices and a `replaces_existing` hint. Env/header values are
    /// never copied into the DTO. No file is auto-discovered: only this
    /// explicit path is read, so a project-local `opencode.json` is never
    /// touched unless the user picks it.
    ///
    /// Preview is allowed while a turn is running (it changes nothing); a
    /// runtime that is not ready reports the usual unavailable error.
    pub async fn preview_opencode_mcp_import(
        &self,
        path: &str,
    ) -> Result<McpImportPreview, String> {
        let runtime = {
            let state = self.inner.lock().await;
            match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            }
        };
        let loaded = load_opencode_mcp_import(path).map_err(|error| error.to_string())?;
        let raw = read_global_config(&runtime.loaded.paths.global_config)?;
        let existing: BTreeSet<String> = mcp_server_settings(&raw)
            .into_iter()
            .map(|server| server.name)
            .collect();
        Ok(build_mcp_import_preview(&loaded, &existing))
    }

    /// Apply a reviewed OpenCode MCP import (T29) to the **global** config.
    ///
    /// The file at `path` is read and parsed again (never trusting a stale
    /// preview), and every selected name must exist in that file and be
    /// importable; otherwise the whole call rejects and nothing is written.
    /// Selected servers are validated with the same rules as the add/edit form
    /// and written via [`apply_imported_mcp_server`] — an existing server with
    /// the same name is replaced wholesale (its stale env/header keys are not
    /// kept), every other server and every unrelated global-config key are
    /// preserved, and project `opencode.toml` is never touched. The change goes
    /// through the shared guarded live-config path: a running turn is refused
    /// cleanly, MCP servers are rebuilt/reconnected for the same
    /// workspace/model/mode/session, and a failed rebuild restores the previous
    /// config text and keeps the old runtime. Returns the imported/replaced
    /// names; the frontend refreshes the overview with `get_settings_overview`.
    pub async fn apply_opencode_mcp_import(
        &self,
        path: &str,
        names: &[String],
    ) -> Result<McpImportApplyResult, String> {
        let loaded = load_opencode_mcp_import(path).map_err(|error| error.to_string())?;
        let selected = select_import_servers(&loaded.outcome, names)?;
        let inputs: Vec<McpServerInput> = selected
            .iter()
            .map(|server| imported_server_to_input(server))
            .collect();
        let imported: Vec<String> = inputs.iter().map(|input| input.name.clone()).collect();
        let replaced: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        self.mutate_mcp_config(|table| {
            let mut replaced_names: Vec<String> = Vec::new();
            for input in &inputs {
                if apply_imported_mcp_server(table, input)? {
                    replaced_names.push(input.name.clone());
                }
            }
            match replaced.lock() {
                Ok(mut guard) => *guard = replaced_names,
                Err(poisoned) => *poisoned.into_inner() = replaced_names,
            }
            Ok(true)
        })
        .await?;
        let replaced = match replaced.into_inner() {
            Ok(names) => names,
            Err(poisoned) => poisoned.into_inner(),
        };
        // T67: an import that replaces a server with a stdio entry or an
        // explicit `oauth = false` makes stored OAuth credentials unusable —
        // delete them like the add/edit form does.
        for input in &inputs {
            let forget_tokens = input.oauth.as_ref().is_some_and(|oauth| oauth.disabled)
                || input.transport.trim().eq_ignore_ascii_case("stdio");
            if forget_tokens {
                self.forget_mcp_auth(input.name.trim()).await;
            }
        }
        Ok(McpImportApplyResult { imported, replaced })
    }

    /// Change the reasoning-effort variant for the active model (T6.1).
    ///
    /// `effort` accepts the variant ids (`"default"`, `"low"`, `"medium"`,
    /// `"high"`, `"xhigh"`, `"max"`); `None` and `"default"` both mean the
    /// `Default` variant (no explicit effort sent to providers). The variant
    /// must be supported by the active model, otherwise a clean error is
    /// returned and nothing changes.
    ///
    /// The choice is persisted to the global config (`reasoning_effort`) before
    /// the runtime is rebuilt for the same workspace/model/mode, so the next
    /// launch and new sessions use it. The active session, its messages and
    /// mode are kept; its runner is recreated with the new effort. If the
    /// rebuild fails the previous persisted value is restored and the old
    /// runtime stays active. Selecting the already-active variant (including
    /// Default on a Default runtime) is a no-op snapshot.
    pub async fn set_reasoning_effort(
        &self,
        effort: Option<&str>,
    ) -> Result<WorkspaceSnapshot, String> {
        let requested = parse_reasoning_effort_arg(effort)?;
        {
            let state = self.inner.lock().await;
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            // T65: validate against the effective model of the selected agent
            // (a custom primary's model override, else the chat model).
            let effective_model = runtime.effective_model_for_agent(&state.agent);
            if let Some(value) = requested {
                if !effective_model.reasoning_efforts().contains(&value) {
                    return Err(format!(
                        "reasoning effort `{}` is not supported by model `{}`",
                        value.as_str(),
                        effective_model.id
                    ));
                }
            }
            if runtime.reasoning_effort == requested {
                drop(state);
                return self.snapshot().await;
            }
        }
        self.begin_transition().await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let old_effort = runtime.reasoning_effort;
            let paths = runtime.loaded.paths.clone();
            let mode = self.inner.lock().await.mode;
            let model_id = runtime.model.id.clone();
            persist_reasoning_effort(&paths, requested)
                .map_err(|error| format!("Could not save the reasoning variant: {error}"))?;
            let new_runtime =
                match build_runtime(&self.options, &runtime.workspace_root, Some(model_id), mode)
                    .await
                {
                    Ok(new_runtime) => new_runtime,
                    Err(error) => {
                        let _ = persist_reasoning_effort(&paths, old_effort);
                        return Err(format!("failed to apply the reasoning variant: {error}"));
                    }
                };
            // The persisted choice is applied when the effective model of the
            // selected agent (Build chat model or custom primary override)
            // supports it; the chat model may legitimately differ.
            let applied_agent = self.inner.lock().await.agent.clone();
            let applied_model = new_runtime.effective_model_for_agent(&applied_agent);
            let applied = match requested {
                None => true,
                Some(value) => applied_model.reasoning_efforts().contains(&value),
            };
            if !applied {
                let applied_model_id = applied_model.id.clone();
                new_runtime.shutdown().await;
                let _ = persist_reasoning_effort(&paths, old_effort);
                return Err(format!(
                    "reasoning effort `{}` could not be applied to model `{applied_model_id}`",
                    requested.map_or("default", ReasoningEffort::as_str)
                ));
            }
            let (new_runtime, new_bridge) = self.adopt_runtime(new_runtime);
            let (old_runtime, old_bridge) = {
                let mut state = self.inner.lock().await;
                if state.retired {
                    drop(state);
                    retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                let old_runtime = state.runtime.replace(Arc::clone(&new_runtime));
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
            if state.busy {
                return Err(AGENT_BUSY_ERROR.to_owned());
            }
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            // Validate before writing anything.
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
                available.extend(
                    runtime
                        .primary_agents()
                        .iter()
                        .map(|custom| custom.definition.name.clone()),
                );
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
            if state.agent == agent_id {
                drop(state);
                return self.snapshot().await;
            }
            // No active session yet: keep the selection pending; `send_prompt`
            // persists it when it creates the session on demand.
            let Some(session) = state.session.clone() else {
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
                .set_session_agent(session.id, stored)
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
        let model_id = model_id.trim();
        if model_id.is_empty() {
            return Err("model id cannot be empty".to_owned());
        }
        {
            let state = self.inner.lock().await;
            if let Some(runtime) = &state.runtime {
                // T65: picking the model that is already shown is a no-op only
                // for Build; with a custom agent active a model pick resets to
                // Build so the chosen chat model really takes effect.
                if runtime.model.id == model_id && state.agent == DEFAULT_AGENT_ID {
                    drop(state);
                    return self.snapshot().await;
                }
            }
        }
        self.begin_transition().await?;
        let result: Result<(), String> = async {
            let runtime = self.require_runtime().await?;
            let mode = self.inner.lock().await.mode;
            // Picking another model resets the reasoning variant to that model's
            // default (Default/None): a variant selected for the previous model
            // must never carry across a model switch. Persisting "default" also
            // keeps the next launch/new session on the reset value.
            if let Err(error) = persist_reasoning_effort(&runtime.loaded.paths, None) {
                tracing::warn!(%error, "failed to reset the reasoning variant for the model switch");
            }
            let new_runtime = build_runtime(
                &self.options,
                &runtime.workspace_root,
                Some(model_id.to_owned()),
                mode,
            )
            .await
            .map_err(|error| format!("failed to switch to model `{model_id}`: {error}"))?;
            let active_session = self.inner.lock().await.session.clone();
            if let Some(session) = &active_session {
                if let Err(error) = new_runtime
                    .repository
                    .update_session_model(session.id, model_id.to_owned())
                {
                    new_runtime.shutdown().await;
                    return Err(format!("failed to update the session model: {error}"));
                }
                // T65: choosing a chat model returns the session to Build; the
                // custom agent's override is never written to `sessions.model_id`.
                if let Err(error) = new_runtime.repository.set_session_agent(session.id, None) {
                    new_runtime.shutdown().await;
                    return Err(format!("failed to reset the session agent: {error}"));
                }
            }
            // Remember the pick as the global default so new sessions and the
            // next launch start on the same model (opencode's last-used-model
            // behavior). A config write problem must not undo an otherwise
            // successful in-memory switch; surface it in the debug log only.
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
            let (new_runtime, new_bridge) = self.adopt_runtime(new_runtime);
            let (old_runtime, old_bridge) = {
                let mut state = self.inner.lock().await;
                if state.retired {
                    drop(state);
                    retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                    return Err("the TruongCode runtime has been shut down".to_owned());
                }
                let old_runtime = state.runtime.replace(Arc::clone(&new_runtime));
                let old_bridge = state.bridge.replace(new_bridge);
                if let Some(session) = state.session.as_mut() {
                    session.model_id = model_id.to_owned();
                }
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
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// Rebuild the runtime for another project directory.
    ///
    /// Cancels and waits for any active turn first, canonicalizes `path`,
    /// builds a fresh runtime with the same config/auth/state roots and the
    /// current mode, and adopts its event bridge. The previously selected
    /// model is kept when it still resolves in the new workspace's catalog;
    /// otherwise the workspace's configured model for the active mode is used.
    /// A failure leaves the previous runtime, session and workspace intact and
    /// returns the actionable error.
    pub async fn open_workspace(&self, path: &str) -> Result<WorkspaceSnapshot, String> {
        let path = path.trim();
        if path.is_empty() {
            return Err("workspace path cannot be empty".to_owned());
        }
        self.begin_transition().await?;
        let result: Result<(), String> = async {
            let workspace = canonicalize_workspace(Path::new(path))
                .map_err(|error| format!("cannot open workspace `{path}`: {error}"))?;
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
            let runtime = self.build_preferred(&workspace, preferred, mode).await?;
            self.install_runtime(runtime).await
        }
        .await;
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// T37: worktrees of the Git repository that contains the active workspace.
    ///
    /// The repository is discovered from the live runtime workspace (never from
    /// a frontend path); a plain folder resolves to a clean
    /// `Not a git repository.` error. Git runs on a blocking worker so the
    /// runtime mutex is never held across a subprocess.
    pub async fn list_worktrees(&self) -> Result<WorktreeList, String> {
        let (workspace, data_dir) = self.worktree_context().await?;
        run_worktree_task(move || crate::worktrees::list_worktrees(&workspace, &data_dir)).await
    }

    /// T37/T48: create worktree `truongcode/<name>` at the app-managed worktrees
    /// folder, based on `HEAD` (default) or an existing local branch, then run
    /// the base repository's project-level startup script once inside it. The
    /// runtime keeps serving the current workspace; callers switch with
    /// [`AppRuntime::open_workspace`] when they want to open the new worktree.
    ///
    /// Resolves with the new worktree row **and** the startup result; a script
    /// failure or timeout never removes the worktree and never errors here.
    pub async fn create_worktree(
        &self,
        name: &str,
        base: Option<&str>,
    ) -> Result<WorktreeCreateResult, String> {
        crate::worktrees::validate_worktree_name(name).map_err(|error| error.to_string())?;
        let (workspace, data_dir) = self.worktree_context().await?;
        let name = name.trim().to_owned();
        let base = base.map(ToOwned::to_owned);
        run_worktree_task(move || {
            crate::worktrees::create_worktree(&workspace, &data_dir, &name, base.as_deref())
        })
        .await
    }

    /// T37: remove one worktree currently listed for the active repository.
    /// Refuses the main checkout, the active worktree, locked and dirty
    /// worktrees; never forces and keeps the branch. Resolves with the
    /// refreshed inventory.
    pub async fn remove_worktree(&self, path: &str) -> Result<WorktreeList, String> {
        let (workspace, data_dir) = self.worktree_context().await?;
        let path = path.to_owned();
        run_worktree_task(move || crate::worktrees::remove_worktree(&workspace, &data_dir, &path))
            .await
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
    /// `custom_provider` carries `{ id, baseUrl, apiKey?, modelIds,
    /// contextWindow? }` (camelCase over IPC). Validation runs before any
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
        // --- read-only validation: nothing is written on any error here -----
        let workspace_path = validate_workspace(workspace)?;
        let paths = self.paths_for(&workspace_path)?;
        let bundled = load_model_catalog(None)
            .map_err(|error| format!("Could not load the bundled model catalog: {error}"))?;
        let prepared_custom = match &custom_provider {
            Some(input) => Some(prepare_custom_provider(&paths, &bundled, input)?),
            None => None,
        };
        let catalog = match &prepared_custom {
            Some(prepared) => prepared.catalog.clone(),
            None => catalog_for(&paths)
                .map_err(|error| format!("Could not load the model catalog: {error}"))?,
        };
        let (provider_spec, model_spec) = validate_provider_model(&catalog, provider, model)?;
        if let Some(prepared) = &prepared_custom {
            if provider_spec.id != prepared.id {
                return Err(format!(
                    "The custom provider must be used with its own ID `{}`.",
                    prepared.id
                ));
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
            load_config(&paths).map_err(|error| {
                format!(
                    "Could not read your current configuration: {error}. Fix or remove the file, then retry."
                )
            })?;
        }
        let mut global_config = read_global_config(&paths.global_config)?;
        apply_onboarding_config(&mut global_config, &model_id);
        let serialized = serialize_global_config(&global_config)?;
        let previous_global = std::fs::read_to_string(&paths.global_config).ok();
        let previous_auth = std::fs::read_to_string(&paths.auth_file).ok();
        let user_catalog_path = paths.user_model_catalog();
        let previous_user_catalog = std::fs::read_to_string(&user_catalog_path).ok();

        self.begin_transition().await?;
        let result: Result<(), String> = async {
            if self.inner.lock().await.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            let write_result: Result<(), String> = async {
                let auth = paths.auth_store();
                if let Some(key) = &pasted_key {
                    auth.save_api_key(&provider_id, key)
                        .map_err(|error| format!("Could not save your API key: {error}"))?;
                } else if custom_active {
                    let has_key = auth
                        .has_api_key_with_env(provider_spec, |name| std::env::var(name).ok())
                        .map_err(|error| format!("Could not read your saved API key: {error}"))?;
                    if !has_key {
                        auth.save_api_key(&provider_id, CUSTOM_LOCAL_KEY_PLACEHOLDER)
                            .map_err(|error| {
                                format!("Could not save the local key placeholder: {error}")
                            })?;
                    }
                }
                if let Some(prepared) = &prepared_custom {
                    write_global_config(&user_catalog_path, &prepared.serialized)?;
                }
                write_global_config(&paths.global_config, &serialized)?;
                let mode = self.inner.lock().await.mode;
                let runtime =
                    build_runtime(&self.options, &workspace_path, Some(model_id.clone()), mode)
                        .await
                        .map_err(|error| startup_error_message(&workspace_path, &error))?;
                self.install_runtime(runtime).await
            }
            .await;
            if write_result.is_err() {
                // Best-effort rollback of every file touched above so a failed
                // runtime build never leaves a half-applied custom provider.
                let _ = restore_text_file(&user_catalog_path, previous_user_catalog.as_deref());
                let _ = restore_global_config(&paths.global_config, previous_global.as_deref());
                let _ = restore_text_file(&paths.auth_file, previous_auth.as_deref());
            }
            write_result
        }
        .await;
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    /// Slash commands and `@` workspace files for the desktop composer menu.
    ///
    /// Reuses the terminal UI's command registry: the eight built-ins (in
    /// palette order), then custom `.opencode/commands/*.md` templates from the
    /// live runtime's loaded config, then up to [`MAX_WORKSPACE_FILES`]
    /// normalized workspace-relative paths (`.gitignore`-aware), plus the
    /// loaded global + project agent skills (T33; project overrides a same-id
    /// global skill, sorted by id). The frontend merges these with its
    /// desktop-only commands and renders the grouped `/` and `@` popups.
    /// Returns the stored clean error when no runtime is available (for example
    /// during setup, where the composer is not shown).
    pub async fn composer_menu(&self) -> Result<ComposerMenu, String> {
        let runtime = self.require_runtime().await?;
        let commands = collect_commands(&runtime.loaded.commands)
            .into_iter()
            .map(|command| ComposerCommand {
                builtin: command.is_builtin(),
                name: command.name,
                description: command.description,
                hint: command.hint,
                template: command.template,
            })
            .collect();
        let files = list_workspace_files(&runtime.workspace_root, MAX_WORKSPACE_FILES);
        let skills = runtime
            .loaded
            .skills
            .values()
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
        let mcp_prompts = runtime
            .mcp
            .prompts()
            .into_iter()
            .map(|prompt| {
                let hint = prompt.argument_hint();
                let description = prompt.display_description();
                ComposerMcpPrompt {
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
            })
            .collect();
        Ok(ComposerMenu {
            commands,
            files,
            skills,
            mcp_prompts,
        })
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
        server: &str,
        prompt: &str,
        arguments: BTreeMap<String, String>,
    ) -> Result<McpPromptResultDto, String> {
        let runtime = self.require_runtime().await?;
        let server = server.trim();
        let prompt = prompt.trim();
        let title = runtime
            .mcp
            .prompts()
            .into_iter()
            .find(|definition| definition.server == server && definition.name == prompt)
            .and_then(|definition| definition.title);
        let result = runtime
            .mcp
            .get_prompt(server, prompt, &arguments)
            .await
            .map_err(|error| error.to_string())?;
        Ok(McpPromptResultDto {
            server: result.server.clone(),
            name: result.name.clone(),
            title,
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
        let runner = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.transitioning {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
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
            runner
        };
        let result = runner.compact_now().await;
        self.inner.lock().await.transitioning = false;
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
        let (runtime, target) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.transitioning {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
            if state.busy {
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
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            let target = requested
                .or_else(|| state.session.as_ref().map(|session| session.id))
                .ok_or_else(|| match direction {
                    SnapshotDirection::Undo => "no active session to undo".to_owned(),
                    SnapshotDirection::Redo => "no active session to redo".to_owned(),
                })?;
            state.transitioning = true;
            (runtime, target)
        };
        let result =
            async {
                let session = runtime
                    .repository
                    .get_session(target)
                    .map_err(|error| format!("failed to load session `{target}`: {error}"))?
                    .ok_or_else(|| format!("session `{target}` was not found"))?;
                if session.workspace_path != runtime.workspace_key {
                    return Err(format!(
                        "session `{target}` belongs to a different workspace (`{}`)",
                        session.workspace_path
                    ));
                }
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
    /// empty review (`files: []`). Refused only when the runtime is gone.
    pub async fn review_session(&self, session_id: Option<&str>) -> Result<SessionReview, String> {
        let requested = match session_id {
            Some(raw) => Some(
                Uuid::parse_str(raw.trim())
                    .map_err(|error| format!("invalid session id `{raw}`: {error}"))?,
            ),
            None => None,
        };
        let (runtime, target) = {
            let state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            let target = requested
                .or_else(|| state.session.as_ref().map(|session| session.id))
                .ok_or_else(|| "no active session to review".to_owned())?;
            (runtime, target)
        };
        let session = runtime
            .repository
            .get_session(target)
            .map_err(|error| format!("failed to load session `{target}`: {error}"))?
            .ok_or_else(|| format!("session `{target}` was not found"))?;
        if session.workspace_path != runtime.workspace_key {
            return Err(format!(
                "session `{target}` belongs to a different workspace (`{}`)",
                session.workspace_path
            ));
        }
        runtime
            .snapshot_manager
            .review_session(target)
            .await
            .map_err(|error| format!("failed to review session changes: {error}"))
    }

    /// T68: source-aware review — session snapshots (default), the Git working
    /// tree ("uncommitted"), or the current branch since a base ref ("branch").
    ///
    /// * `session` delegates to [`Self::review_session`] unchanged (same
    ///   guards, same snapshot baseline semantics).
    /// * `uncommitted` / `branch` run read-only Git commands against the
    ///   reviewed session's workspace (or the active runtime's workspace when
    ///   no session is active). `base` is only used by `branch`; an invalid
    ///   source, malformed/unknown session id, missing Git or non-repository
    ///   workspace are clean `String` errors. No command mutates the checkout
    ///   or index (see `opencode_storage::git_review`).
    pub async fn review_changes(
        &self,
        source: &str,
        base: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<SessionReview, String> {
        let parsed_source = match source.trim() {
            "session" => ReviewSource::Session,
            "uncommitted" => ReviewSource::Uncommitted,
            "branch" => ReviewSource::Branch,
            other => {
                return Err(format!(
                    "invalid review source `{other}` (expected session, uncommitted or branch)"
                ))
            }
        };
        if parsed_source == ReviewSource::Session {
            return self.review_session(session_id).await;
        }
        let requested = match session_id {
            Some(raw) => Some(
                Uuid::parse_str(raw.trim())
                    .map_err(|error| format!("invalid session id `{raw}`: {error}"))?,
            ),
            None => None,
        };
        let (runtime, target) = {
            let state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            let target = requested.or_else(|| state.session.as_ref().map(|session| session.id));
            (runtime, target)
        };
        // Git sources may review a session viewed from another workspace; the
        // read-only Git commands run against that session's own workspace.
        let workspace_root = match target {
            Some(target) => {
                let session = runtime
                    .repository
                    .get_session(target)
                    .map_err(|error| format!("failed to load session `{target}`: {error}"))?
                    .ok_or_else(|| format!("session `{target}` was not found"))?;
                PathBuf::from(&session.workspace_path)
            }
            None => runtime.workspace_root.clone(),
        };
        let review_session_id = target.unwrap_or_else(Uuid::nil);
        let base = base.map(str::to_owned);
        let joined = tokio::task::spawn_blocking(move || {
            opencode_storage::git_review::review_git_changes(
                &workspace_root,
                review_session_id,
                parsed_source,
                base.as_deref(),
            )
        })
        .await
        .map_err(|error| format!("failed to review changes: {error}"))?;
        joined.map_err(|error| match error {
            opencode_core::snapshot::SnapshotError::Other(message) => message,
            other => format!("failed to review changes: {other}"),
        })
    }

    /// Best-effort cancellation and cleanup for app shutdown.
    ///
    /// Cancels the active turn, stops the event bridge, waits (bounded) for the
    /// turn task, then calls [`Runtime::shutdown`] so MCP/LSP child processes
    /// are reaped. Idempotent; after shutdown every command returns a clean
    /// "shut down" error.
    pub async fn shutdown(&self) {
        let (task, display_bridge, running_bridge, display_runtime, running_runtime) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return;
            }
            state.retired = true;
            state.transitioning = true;
            let task = state.turn_task.take();
            // T56/T64: cancel the running turn's runner even when another
            // session/workspace is currently displayed (the viewed idle runner
            // is simply dropped).
            if state.busy {
                if let Some(runner) = state.running_runner.take().or_else(|| state.runner.clone()) {
                    runner.cancel();
                }
            }
            state.running_runner = None;
            state.running_session_id = None;
            state.runner = None;
            state.busy = false;
            state.session = None;
            (
                task,
                state.bridge.take(),
                state.running_bridge.take(),
                state.runtime.take(),
                state.running_runtime.take(),
            )
        };
        // `running_bridge` is None whenever the running runtime is the
        // displayed runtime, so the two slots never stop the same bridge twice.
        let same_runtime = running_runtime.as_ref().is_some_and(|running| {
            display_runtime
                .as_ref()
                .is_some_and(|displayed| Arc::ptr_eq(displayed, running))
        });
        // T43: resolve/drop every pending question so no turn task or UI dock
        // can stay blocked on shutdown.
        self.questions.cancel_all();
        // Stop the bridge before joining the turn so cancellation events do not
        // try to reach a webview that is already tearing down.
        if let Some(bridge) = display_bridge {
            bridge.stop().await;
        }
        if let Some(bridge) = running_bridge {
            bridge.stop().await;
        }
        if let Some(task) = task {
            join_turn_task(task).await;
        }
        if let Some(runtime) = display_runtime {
            runtime.shutdown().await;
        }
        if let Some(runtime) = running_runtime {
            if !same_runtime {
                runtime.shutdown().await;
            }
        }
    }

    /// Build the JSON snapshot of the current state (runtime must exist).
    pub(crate) async fn snapshot(&self) -> Result<WorkspaceSnapshot, String> {
        let (runtime, session, mode, busy, running_session_id, agent) = {
            let state = self.inner.lock().await;
            let runtime = match &state.runtime {
                Some(runtime) => Arc::clone(runtime),
                None => return Err(state.unavailable_error()),
            };
            (
                runtime,
                state.session.clone(),
                state.mode,
                state.busy,
                state.running_session_id,
                state.agent.clone(),
            )
        };
        // T65: report the effective model/effort/variants of the selected agent
        // (custom primary override, else the chat model) plus the selectable
        // custom primary agents and the current agent id.
        let agent = normalize_agent(&runtime, &agent);
        let (model, reasoning_effort, variants) = effective_model_view(&runtime, &agent);
        let mut warnings = mcp_warnings(&runtime);
        warnings.extend(custom_agent_model_warnings(&runtime));
        let sessions = workspace_sessions(&runtime)?;
        let messages = match &session {
            Some(session) => runtime
                .repository
                .load_messages(session.id)
                .map_err(|error| {
                    format!(
                        "failed to load messages for session `{}`: {error}",
                        session.id
                    )
                })?,
            None => Vec::new(),
        };
        Ok(WorkspaceSnapshot {
            workspace_path: runtime.workspace_key.clone(),
            model_id: model.id.clone(),
            mode,
            agent,
            agents: primary_agent_options(&runtime),
            reasoning_effort,
            reasoning_variants: variants,
            busy,
            running_session_id,
            session: session.as_ref().map(SessionDto::from),
            sessions,
            messages: messages.iter().map(MessageDto::from).collect(),
            models: models(&runtime),
            warnings,
        })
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
            let runtime = self.build_preferred(&workspace, preferred, mode).await?;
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

    /// Install a freshly built runtime as the active workspace runtime: adopt
    /// its event bridge, swap it in, clear the previous session/runner/turn and
    /// the stored startup error, then retire the old runtime so its bridge and
    /// MCP/LSP children stop.
    ///
    /// The caller must hold the transition flag (see
    /// [`AppRuntime::begin_transition`]) so no turn or concurrent lifecycle
    /// command can race the swap. A runtime that was already retired while the
    /// rebuild ran is shut down instead of being installed.
    async fn install_runtime(&self, runtime: Runtime) -> Result<(), String> {
        let (new_runtime, new_bridge) = self.adopt_runtime(runtime);
        let (old_runtime, old_bridge, stray_running_bridge, stray_running_runtime) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                drop(state);
                retire_runtime(Some(new_bridge), Some(new_runtime)).await;
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            // T64: a transition/caller must have cleared the background running
            // slot already; take any stray slot defensively so nothing leaks.
            let stray_running_bridge = state.running_bridge.take();
            let stray_running_runtime = state.running_runtime.take();
            let old_runtime = state.runtime.replace(Arc::clone(&new_runtime));
            let old_bridge = state.bridge.replace(new_bridge);
            state.session = None;
            state.runner = None;
            state.agent = DEFAULT_AGENT_ID.to_owned();
            state.running_session_id = None;
            state.running_runner = None;
            state.turn_task = None;
            state.busy = false;
            state.startup_error = None;
            (
                old_runtime,
                old_bridge,
                stray_running_bridge,
                stray_running_runtime,
            )
        };
        let stray_is_old = stray_running_runtime.as_ref().is_some_and(|stray| {
            old_runtime
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, stray))
        });
        retire_runtime(old_bridge, old_runtime).await;
        if stray_running_bridge.is_some() || (stray_running_runtime.is_some() && !stray_is_old) {
            retire_runtime(
                stray_running_bridge,
                if stray_is_old {
                    None
                } else {
                    stray_running_runtime
                },
            )
            .await;
        }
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
        mode: AgentMode,
    ) -> Result<Runtime, String> {
        let Some(model_id) = preferred_model else {
            return build_runtime(&self.options, workspace_root, None, mode)
                .await
                .map_err(|error| startup_error_message(workspace_root, &error));
        };
        match build_runtime(&self.options, workspace_root, Some(model_id), mode).await {
            Ok(runtime) => Ok(runtime),
            Err(RuntimeError::Config(
                ConfigError::UnknownModel { .. } | ConfigError::UnknownProvider { .. },
            )) => build_runtime(&self.options, workspace_root, None, mode)
                .await
                .map_err(|error| startup_error_message(workspace_root, &error)),
            Err(error) => Err(startup_error_message(workspace_root, &error)),
        }
    }

    /// Enter a lifecycle transition without cancelling a running turn.
    ///
    /// T36 fork/rewind must never surprise-cancel the turn the user is
    /// watching. Refuses with `busy_error` while a turn is running (or
    /// cancelling, which keeps `busy` set until the turn task exits) and
    /// refuses concurrent lifecycle transitions; otherwise marks the transition
    /// and joins the already-finished turn task, mirroring
    /// [`AppRuntime::begin_transition`].
    async fn begin_idle_transition(&self, busy_error: &str) -> Result<(), String> {
        let (task, stray_running_bridge, stray_running_runtime) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
            if state.busy {
                return Err(busy_error.to_owned());
            }
            state.transitioning = true;
            (
                state.turn_task.take(),
                state.running_bridge.take(),
                state.running_runtime.take(),
            )
        };
        if let Some(task) = task {
            join_turn_task(task).await;
        }
        let mut state = self.inner.lock().await;
        state.busy = false;
        state.running_session_id = None;
        state.running_runner = None;
        state.running_runtime = None;
        state.running_bridge = None;
        drop(state);
        // T64: an idle transition should never own a background runtime, but
        // defensively retire any stray slot after the join.
        if stray_running_bridge.is_some() || stray_running_runtime.is_some() {
            retire_runtime(stray_running_bridge, stray_running_runtime).await;
        }
        Ok(())
    }

    /// Enter a lifecycle transition: cancel and join the active turn, and
    /// refuse concurrent lifecycle commands until [`AppRuntime::end_transition`].
    ///
    /// T64: when a separate display runtime is showing another workspace/model,
    /// the background running runtime (and its bridge) is cancelled, joined and
    /// retired here; the displayed runtime is left for the caller to rebuild or
    /// replace as before. The running identity is cleared before the join so
    /// the turn task's completion handler cannot touch the transition state.
    async fn begin_transition(&self) -> Result<(), String> {
        let (runner, task, background) = {
            let mut state = self.inner.lock().await;
            if state.retired {
                return Err("the TruongCode runtime has been shut down".to_owned());
            }
            if state.transitioning || state.display_switching {
                return Err(
                    "another workspace operation is in progress; try again in a moment".to_owned(),
                );
            }
            state.transitioning = true;
            let task = state.turn_task.take();
            // T56/T64: cancel whichever runner owns the running turn (the
            // displayed session may be an idle runner, or a runner on another
            // runtime). Clear the running identity before joining so the turn
            // task's completion handler does not repair the displayed runner
            // while a transition owns the state.
            let runner = state
                .running_runner
                .clone()
                .or_else(|| state.runner.clone());
            if state.busy {
                if let Some(runner) = runner.as_ref() {
                    runner.cancel();
                }
            }
            let running_runtime = state.running_runtime.take();
            let running_bridge = state.running_bridge.take();
            let display_runtime = state.runtime.clone();
            state.running_session_id = None;
            state.running_runner = None;
            // A background running runtime (different from the displayed
            // runtime) is retired after the turn task has been joined. A bridge
            // paired with the displayed runtime stays in `state.bridge`.
            let background = match running_runtime {
                Some(running) => {
                    let same_as_display = display_runtime
                        .as_ref()
                        .is_some_and(|displayed| Arc::ptr_eq(displayed, &running));
                    if same_as_display {
                        running_bridge.map(|bridge| (Some(bridge), None))
                    } else {
                        Some((running_bridge, Some(running)))
                    }
                }
                None => running_bridge.map(|bridge| (Some(bridge), None)),
            };
            (runner, task, background)
        };
        // T43: lifecycle transitions cancel the active turn, so any pending
        // question must be resolved (cancelled) before the runtime is rebuilt.
        self.questions.cancel_all();
        drop(runner);
        if let Some(task) = task {
            join_turn_task(task).await;
        }
        let mut state = self.inner.lock().await;
        state.busy = false;
        state.running_session_id = None;
        state.running_runner = None;
        state.running_runtime = None;
        state.running_bridge = None;
        state.turn_task = None;
        drop(state);
        if let Some((bridge, runtime)) = background {
            retire_runtime(bridge, runtime).await;
        }
        Ok(())
    }

    /// Leave a lifecycle transition started by [`AppRuntime::begin_transition`].
    async fn end_transition(&self) {
        self.inner.lock().await.transitioning = false;
    }

    /// Subscribe to a freshly built runtime's bus and spawn its bridge.
    ///
    /// The subscription happens synchronously before the bridge task is
    /// spawned and before the runtime is installed as active, so no event
    /// published by a subsequent session/turn can be missed.
    fn adopt_runtime(&self, runtime: Runtime) -> (Arc<Runtime>, BridgeHandle) {
        let receiver = runtime.events.subscribe();
        let bridge = spawn_event_bridge(receiver, Arc::clone(&self.sink));
        (Arc::new(runtime), bridge)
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

    /// Test-only T64: the displayed/running runtime slots, their models and
    /// whether a separate background bridge is alive. Used by the
    /// cross-workspace / another-model view tests to prove the background
    /// runtime is kept while hidden and retired after the turn finishes.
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
        (
            state
                .runtime
                .as_ref()
                .map(|runtime| runtime.workspace_key.clone()),
            state
                .running_runtime
                .as_ref()
                .map(|runtime| runtime.workspace_key.clone()),
            state.running_bridge.is_some(),
            state
                .runtime
                .as_ref()
                .map(|runtime| runtime.model.id.clone()),
            state
                .running_runtime
                .as_ref()
                .map(|runtime| runtime.model.id.clone()),
        )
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
fn startup_workspace(options: &DesktopOptions) -> PathBuf {
    if let Some(workspace) = &options.workspace_root {
        return workspace.clone();
    }
    if let Some(value) = std::env::var_os(WORKSPACE_ENV_VAR) {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    if let Ok(current) = std::env::current_dir() {
        if current.parent().is_some() {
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

/// Build the shared runtime for one workspace with the interactive permission
/// engine (so permission prompts reach the UI), mirroring the CLI/TUI wiring.
async fn build_runtime(
    options: &DesktopOptions,
    workspace_root: &Path,
    model: Option<String>,
    mode: AgentMode,
) -> Result<Runtime, RuntimeError> {
    let mut runtime_options = RuntimeOptions::new(workspace_root)
        .with_mode(mode)
        .with_permission_mode(PermissionMode::Interactive);
    if let Some(model) = model {
        runtime_options = runtime_options.with_model(model);
    }
    if let Some(paths) = &options.paths {
        runtime_options = runtime_options.with_paths(relocated_paths(paths, workspace_root));
    }
    if let Some(state_root) = &options.state_root {
        runtime_options = runtime_options.with_state_root(state_root.clone());
    }
    let mut runtime = Runtime::build(runtime_options).await?;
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
        runtime
            .tools
            .push(Arc::new(crate::question_tools::QuestionTool::new(
                Arc::clone(questions),
            )));
    }
    Ok(runtime)
}

/// Point the project-scoped paths of an injected [`ConfigPaths`] at
/// `workspace_root`, keeping global config, auth and model catalog locations.
fn relocated_paths(base: &ConfigPaths, workspace_root: &Path) -> ConfigPaths {
    let mut paths = base.clone();
    let project_dir = workspace_root.join(".opencode");
    paths.workspace_root = workspace_root.to_path_buf();
    paths.project_config = workspace_root.join("opencode.toml");
    paths.project_opencode_dir = project_dir.clone();
    paths.project_commands_dir = project_dir.join("commands");
    paths.project_skills_dir = project_dir.join("skills");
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

/// Sessions recorded for the runtime's workspace, newest first.
fn workspace_sessions(runtime: &Runtime) -> Result<Vec<SessionDto>, String> {
    let sessions = runtime
        .repository
        .list_sessions_for_workspace(&runtime.workspace_key, None)
        .map_err(|error| format!("failed to list sessions: {error}"))?;
    Ok(sessions.iter().map(SessionDto::from).collect())
}

/// T71: the default/untitled title an abandoned empty session carries.
///
/// The host leaves `title` empty until the titler lands; the UI shows
/// `Untitled`. Both spellings (and surrounding whitespace/case) count as the
/// default title. Any real rename is user intent and is never treated as
/// empty, even when the session has no messages.
fn is_default_session_title(title: &str) -> bool {
    let trimmed = title.trim();
    trimmed.is_empty() || trimmed.eq_ignore_ascii_case("untitled")
}

/// T71: ids of abandoned empty sessions that are safe to hide/prune.
///
/// A candidate is a top-level session with no children, a default title and
/// **zero persisted messages**. Message counts are only loaded for the
/// candidate rows (default title + top-level + childless), so a database full
/// of titled threads never loads their transcripts here.
fn empty_session_candidates(runtime: &Runtime) -> Result<Vec<Uuid>, String> {
    let sessions = runtime
        .repository
        .list_sessions()
        .map_err(|error| format!("failed to list sessions: {error}"))?;
    let parents: BTreeSet<Uuid> = sessions
        .iter()
        .filter_map(|session| session.parent_id)
        .collect();
    let mut ids = Vec::new();
    for session in &sessions {
        if session.parent_id.is_some() || parents.contains(&session.id) {
            continue;
        }
        if !is_default_session_title(&session.title) {
            continue;
        }
        let messages = runtime
            .repository
            .load_messages(session.id)
            .map_err(|error| format!("failed to inspect session `{}`: {error}", session.id))?;
        if messages.is_empty() {
            ids.push(session.id);
        }
    }
    Ok(ids)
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

/// T58: choose the imported session's effective model.
///
/// The exported model id is used only when it resolves in the current catalog
/// **and** its provider has a usable API key; otherwise (empty, unknown,
/// control characters, over-long id, or an unconfigured provider) the current
/// runtime model is kept. `activate_session` reports the effective model in
/// the returned snapshot.
fn import_effective_model(runtime: &Runtime, requested: &str) -> String {
    let requested = requested.trim();
    if requested.is_empty() || requested == runtime.model.id {
        return runtime.model.id.clone();
    }
    match runtime.loaded.catalog.model(requested) {
        Some(spec)
            if runtime
                .loaded
                .resolve_api_key_for_provider(&spec.provider)
                .is_ok() =>
        {
            requested.to_owned()
        }
        _ => runtime.model.id.clone(),
    }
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
            "unknown reasoning effort `{trimmed}`; expected one of default, low, medium, high, xhigh, max"
        )
    })
}

/// Build the Home overview for `runtime`: projects from the same grouping as
/// `list_projects`, plus the newest top-level sessions across every listed
/// project (stale workspaces excluded, current included, capped at
/// [`HOME_SESSION_LIMIT`]).
fn home_overview_for(runtime: &Runtime) -> Result<HomeOverview, String> {
    let sessions = runtime
        .repository
        .list_sessions()
        .map_err(|error| format!("failed to list sessions: {error}"))?;
    let current = runtime.workspace_key.as_str();
    let projects = projects_from_sessions(&sessions, current);
    let visible: BTreeSet<&str> = projects
        .iter()
        .map(|project| project.path.as_str())
        .collect();
    let mut recent: Vec<HomeSessionDto> = sessions
        .iter()
        .filter(|session| {
            session.parent_id.is_none() && visible.contains(session.workspace_path.as_str())
        })
        .map(HomeSessionDto::from)
        .collect();
    recent.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| right.created_at.cmp(&left.created_at))
            .then_with(|| left.id.cmp(&right.id))
    });
    recent.truncate(HOME_SESSION_LIMIT);
    Ok(HomeOverview {
        workspace_path: runtime.workspace_key.clone(),
        projects,
        sessions: recent,
    })
}

/// Group persisted sessions into recent-project entries for the active
/// workspace (`runtime.workspace_key`), ordered deterministically.
fn workspace_projects(runtime: &Runtime) -> Result<Vec<ProjectDto>, String> {
    let sessions = runtime
        .repository
        .list_sessions()
        .map_err(|error| format!("failed to list projects: {error}"))?;
    Ok(projects_from_sessions(&sessions, &runtime.workspace_key))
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

/// Every catalog model in declaration order.
fn models(runtime: &Runtime) -> Vec<ModelDto> {
    runtime
        .loaded
        .catalog
        .models
        .iter()
        .map(ModelDto::from)
        .collect()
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
