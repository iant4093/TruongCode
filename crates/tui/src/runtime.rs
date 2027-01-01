//! Shared runtime wiring for the `opencode-rs` CLI and TUI.
//!
//! [`Runtime`] is the single place that connects the merged Phase 1 and Phase 2
//! building blocks into one runnable stack:
//!
//! ```text
//! config (opencode-integrations)
//!   → provider (opencode-providers) + model catalog entry
//!   → built-in tools + MCP tools → PermissionEngine
//!   → FileTracker + GitSnapshotManager + SqliteRepository
//!   → AgentRunner
//! ```
//!
//! Both the headless `opencode-rs run` command (T2.E1) and the interactive
//! Ratatui UI (T2.E2) are thin layers on top of this module. The intended
//! T2.E2 flow is:
//!
//! 1. `Runtime::build(options)` with [`PermissionMode::Interactive`];
//! 2. `let mut events = runtime.events.subscribe();` **before** creating the
//!    session (the session-created event is published synchronously);
//! 3. `let session = runtime.create_session()?;` and `runtime.runner_for(&session)`;
//! 4. drive `runner.run_turn(prompt)` while rendering `AgentEvent`s from
//!    `events`, answering [`AgentEvent::PermissionRequested`] through
//!    `runtime.permission_engine.respond(id, decision)`;
//! 5. call [`Runtime::shutdown`] when leaving the UI so MCP children and LSP
//!    servers are reaped.
//!
//! # State layout and test redirection
//!
//! * configuration and auth paths come from [`opencode_integrations::config::ConfigPaths`]
//!   (`XDG_CONFIG_HOME`, `XDG_DATA_HOME` and, on Windows, `APPDATA`/`LOCALAPPDATA`);
//! * the default SQLite history and shared approvals live at `<data_dir>/opencode.db` ([`DB_FILENAME`]);
//! * spilled tool output lives at `<data_dir>/tool-outputs`;
//! * the hidden snapshot Git directory lives under
//!   `<state_root>/opencode-rs/snapshots/<workspace-hash>` where `state_root`
//!   is `XDG_STATE_HOME` (via [`GitSnapshotManager::with_default_state_dir`]);
//! * setting [`MODELS_ENV_VAR`] (`OPENCODE_RS_MODELS`) points the loader at an
//!   alternate `models.toml` (relative paths resolve against the workspace
//!   root), which lets tests direct providers at a loopback mock server.
//!
//! Tests and embedders that should not touch process environment variables can
//! pass explicit [`ConfigPaths`] and a state root through
//! [`RuntimeOptions::with_paths`] / [`RuntimeOptions::with_state_root`].
//!
//! # Exit codes
//!
//! [`exit_code_for`] is the pure mapping used by the headless CLI:
//! `0` success (`Completed` / `MaxSteps`), `1` runtime/provider/config/auth
//! errors, `2` permission denied, `130` cancelled (Ctrl+C). Cancellation takes
//! precedence over errors, errors over permission denials, and a permission
//! denial over a completed / max-steps turn. [`PermissionTracker`] records any
//! request answered with [`PermissionDecision::Deny`] (including
//! `NonInteractive` `Ask` → `Deny` and explicit `Deny` rules) so the CLI can
//! exit `2` even when the agent turn itself completed.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Waker};

use async_trait::async_trait;
use thiserror::Error;
use uuid::Uuid;

use opencode_core::agent::{
    AgentError, AgentRunner, AgentRunnerConfig, CompactionOptions, CompactionRoute,
    CustomSubagentConfig, CustomSubagentTools, MessageStore, SubagentConfig, TurnOutcome,
    WorkerSnapshots, DEFAULT_EXPLORE_SYSTEM_PROMPT, DEFAULT_GENERAL_SYSTEM_PROMPT,
};
use opencode_core::event::{AgentEvent, EventBus, TurnStopReason};
use opencode_core::file_tracker::FileTracker;
use opencode_core::lsp::LspClient;
use opencode_core::mode::AgentMode;
use opencode_core::model::{ModelSpec, ProviderKind, ProviderSpec};
use opencode_core::permission::engine::{
    AgentPermissionPolicy, AgentPermissionRequester, PermissionEngine, PermissionMode,
};
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionEffect, PermissionError, PermissionRequest,
    PermissionRequester, PermissionRule, PermissionScope,
};
use opencode_core::provider::{Provider, ReasoningEffort};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_core::tool::Tool;
use opencode_integrations::config::{
    read_websearch_provider_from_path, ConfigError, ConfigLoader, ConfigPaths, ConfigScope,
    CustomAgentDefinition, CustomAgentToolPolicy, LoadedConfig, WebsearchProviderSetting,
};
use opencode_integrations::lsp::LspManager;
use opencode_integrations::mcp::{
    McpFormHandler, McpManager, McpServerConfig, McpServerOutcome, McpToolInventory,
    OAuthTokenStore, ReadMcpResourceTool,
};
use opencode_providers::anthropic::{AnthropicConfig, AnthropicProvider};
use opencode_providers::openai_compat::{OpenAiCompatConfig, OpenAiCompatProvider};
use opencode_providers::ProviderTimeouts;
use opencode_storage::repository::{
    ApprovalRecord, NewSession, SessionRecord, SqliteRepository, StorageError,
};
use opencode_storage::snapshot_history::SnapshotHistory;
use opencode_storage::snapshots::GitSnapshotManager;
use opencode_tools::apply_patch::ApplyPatchTool;
use opencode_tools::background::{BashKillTool, BashOutputTool, BashWaitTool};
use opencode_tools::bash::BashTool;
use opencode_tools::edit::EditTool;
use opencode_tools::env_secrets::{EnvSecretProvider, RedactingTool};
use opencode_tools::file_tracker::InMemoryFileTracker;
use opencode_tools::glob::GlobTool;
use opencode_tools::grep::GrepTool;
use opencode_tools::list::ListTool;
pub mod artifacts;
pub mod aside;
pub(crate) mod cd;
pub mod goal;
pub use cd::ReviewedDirectory;
mod agent_selectors;
mod cache_workspace;
use cache_workspace::ProviderWorkspace;
mod chat_models;
use chat_models::ChatModels;
mod child_models;
mod compact_prompt;
mod decisions;
mod ephemeral;
mod history;
mod history_store;
mod mcp_guidance;
pub(crate) use artifacts::history_data;
pub(crate) use history_store::validate_history;
#[cfg(test)]
mod inspection;
pub mod interactive_terminal;
#[cfg(test)]
mod tests;
pub use interactive_terminal::TerminalAccess;
pub(crate) mod interrupt;
mod language_tools;
mod live_provider;
pub(crate) use live_provider::offline_catalog;

/// Recheck an already reviewed model and provider against the same bounded,
/// regular catalog source used by live selections, without reading a key.
pub fn catalog_route_current(
    paths: &ConfigPaths,
    reviewed: opencode_integrations::config::ResolvedModel<'_>,
) -> bool {
    catalog_route_matches(paths, reviewed, None)
}

/// Reconfirm the selected route and the reason the saved route is missing
/// together. A restored or edited entry invalidates the fallback shown.
pub fn catalog_fallback_current(
    loaded: &LoadedConfig,
    reviewed: opencode_integrations::config::ResolvedModel<'_>,
    missing: &str,
) -> bool {
    !missing.trim().is_empty()
        && catalog_route_matches(&loaded.paths, reviewed, Some((loaded, missing)))
}

fn catalog_route_matches(
    paths: &ConfigPaths,
    reviewed: opencode_integrations::config::ResolvedModel<'_>,
    fallback: Option<(&LoadedConfig, &str)>,
) -> bool {
    use opencode_integrations::config::resolve_model;
    offline_catalog(paths).is_some_and(|catalog| {
        resolve_model(&catalog, &reviewed.model.id).is_ok_and(|current| current == reviewed)
            && fallback.is_none_or(|(loaded, id)| {
                use ConfigError::{UnknownModel, UnknownProvider};
                loaded.catalog.model(id) == catalog.model(id)
                    && matches!(
                        (loaded.resolve_model(id), resolve_model(&catalog, id)),
                        (Err(UnknownModel { .. }), Err(UnknownModel { .. }))
                            | (Err(UnknownProvider { .. }), Err(UnknownProvider { .. }))
                    )
            })
    })
}

/// A saved primary can deliberately inherit the chat model. Keep a missing
/// declaration distinct from a route that cannot be identified unambiguously.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PrimaryOverride<'a> {
    Automatic,
    Unavailable(&'a str),
    Selected(
        opencode_integrations::config::ResolvedModel<'a>,
        Option<model_choice::Variant>,
    ),
}

/// Verify only the selected agent's declaration, before relying on its wiring.
/// Missing models and keys can use Automatic. A conflicting or changed route
/// must never silently inherit the chat's provider.
pub(crate) fn primary_override<'a>(
    loaded: &'a LoadedConfig,
    name: Option<&str>,
) -> Result<PrimaryOverride<'a>, &'static str> {
    let declared = name
        .and_then(|name| loaded.custom_agents.get(name))
        .filter(|agent| agent.mode.is_primary_selectable())
        .and_then(|agent| agent.model.as_deref());
    declared_override(loaded, declared, true)
}

fn declared_override<'a>(
    loaded: &'a LoadedConfig,
    id: Option<&'a str>,
    custom: bool,
) -> Result<PrimaryOverride<'a>, &'static str> {
    use ConfigError::{AmbiguousModel, AmbiguousProvider, UnknownModel, UnknownProvider};
    const CHANGED: &str = "The agent model or provider changed. Reload the project and retry.";
    const CONFLICT: &str = "Duplicate model or provider IDs. Check the agent model and reload.";
    let Some(id) = id else {
        return Ok(PrimaryOverride::Automatic);
    };
    let fresh = offline_catalog(&loaded.paths).ok_or(CHANGED)?;
    if custom {
        return agent_selectors::review(&loaded.catalog, &fresh, id);
    }
    match (
        loaded.resolve_model(id),
        opencode_integrations::config::resolve_model(&fresh, id),
    ) {
        (Ok(route), Ok(now)) if route == now => Ok(PrimaryOverride::Selected(route, None)),
        (Err(UnknownModel { .. }), Err(UnknownModel { .. })) => {
            if model_choice::conflicting_reference(&loaded.catalog, id)
                || model_choice::conflicting_reference(&fresh, id)
            {
                return Err(CONFLICT);
            }
            Ok(PrimaryOverride::Unavailable(id))
        }
        (Err(UnknownProvider { provider }), Err(UnknownProvider { provider: now }))
            if provider == now =>
        {
            Ok(PrimaryOverride::Unavailable(id))
        }
        (Err(AmbiguousModel | AmbiguousProvider), _)
        | (_, Err(AmbiguousModel | AmbiguousProvider)) => Err(CONFLICT),
        _ => Err(CHANGED),
    }
}

/// Recheck the entire custom selector, including a newly shadowing literal
/// ID, just before committing the reviewed submission.
pub(crate) fn agent_route_matches(
    original: &opencode_core::ModelCatalog,
    live: &opencode_core::ModelCatalog,
    id: &str,
) -> bool {
    agent_selectors::review(original, live, id).is_ok()
}

/// Only previously unavailable, unambiguous settings can stay on the
/// warned fallback. Both effective routes must still resolve exactly.
pub(crate) fn submission_route_matches(
    original: &opencode_core::ModelCatalog,
    live: &opencode_core::ModelCatalog,
    id: &str,
    fallback: bool,
) -> bool {
    use opencode_integrations::config::{
        resolve_model,
        ConfigError::{UnknownModel, UnknownProvider},
    };
    match (resolve_model(original, id), resolve_model(live, id)) {
        (Ok(old), Ok(now)) => old == now,
        (Err(UnknownModel { .. }), Err(UnknownModel { .. })) => {
            fallback
                && !model_choice::conflicting_reference(original, id)
                && !model_choice::conflicting_reference(live, id)
        }
        (Err(UnknownProvider { .. }), Err(UnknownProvider { .. })) => {
            fallback
                && original.models.iter().find(|model| model.id == id)
                    == live.models.iter().find(|model| model.id == id)
        }
        _ => false,
    }
}

/// Identity of an agent's declaration and its available model route. Compare
/// it with a freshly prepared runtime before acting on a reviewed choice.
/// The caller checks the owning chat model separately, including when the
/// agent inherits it. This value contains no adapter or authentication state.
#[derive(Clone, PartialEq)]
pub struct AgentModelReview {
    agent: String,
    definition: Option<Box<CustomAgentDefinition>>,
    declared: Option<String>,
    route: Option<Box<(ModelSpec, ProviderSpec)>>,
    fallback: bool,
}

impl AgentModelReview {
    /// True only for an unavailable override, never ordinary inheritance.
    pub fn uses_fallback(&self) -> bool {
        self.fallback
    }
}

pub(crate) mod model_choice;
mod model_directory;
pub use model_choice::{CommandModel, CommandModelError, NewChatModel};
pub(crate) use model_directory::{catalog_rate, provider_name};
mod outputs;
mod saved_changes;
pub mod user_shell;
mod workspace_read;
use opencode_tools::todowrite::TodoWriteTool;
use opencode_tools::webfetch::WebfetchTool;
use opencode_tools::websearch::WebsearchTool;
use opencode_tools::write::WriteTool;

// T116: re-exported for the desktop host's Settings "Test search" / key-status
// wiring, so the desktop crate does not need a direct `opencode-tools`
// dependency (it only had one in dev-dependencies).
pub use opencode_tools::websearch::{
    WebsearchPreference, WebsearchTestHit, WebsearchTestResult,
    EXA_API_KEY_ENV as WEBSEARCH_EXA_API_KEY_ENV,
    TAVILY_API_KEY_ENV as WEBSEARCH_TAVILY_API_KEY_ENV,
};

use crate::model_prompt::optimize_system_prompt;
use crate::questions::{QuestionBroker, QuestionTool, QUESTION_TOOL_NAME};
use crate::secrets::{RequestSecretTool, SecretRequestBroker, REQUEST_SECRET_TOOL_NAME};
use crate::skills::LiveSkillTool;
use opencode_tools::skill::SKILL_TOOL_NAME;

/// T107: per-workspace env-secret resolver backed by the shared
/// `opencode_integrations::env_secrets::EnvSecretStore`.
///
/// The store is re-read on every `resolve`/`redaction_values` call, so a secret
/// added or rotated in Settings → Secrets (or by the `opencode-rs secrets`
/// CLI) applies to the next shell spawn / tool call without rebuilding the
/// runtime. The store path comes from the runtime's `ConfigPaths`
/// (`<data_dir>/secrets.json`), so injected test roots and relocations work.
#[derive(Debug, Clone)]
struct StoreEnvSecretProvider {
    store: opencode_integrations::env_secrets::EnvSecretStore,
    auth: opencode_integrations::config::AuthStore,
    key_names: Vec<String>,
    workspace_root: PathBuf,
}

impl StoreEnvSecretProvider {
    fn new(paths: &ConfigPaths, workspace: &Path, providers: &[ProviderSpec]) -> Self {
        let mut key_names = Vec::new();
        for provider in providers {
            key_names.push(provider.api_key_env.clone());
            key_names.extend(
                opencode_integrations::config::provider_key_env_aliases(&provider.id)
                    .iter()
                    .copied()
                    .map(String::from),
            );
        }
        key_names.sort();
        key_names.dedup();
        Self {
            store: opencode_integrations::env_secrets::EnvSecretStore::from_paths(paths),
            auth: paths.auth_store(),
            key_names,
            workspace_root: workspace.to_path_buf(),
        }
    }

    fn append_provider_keys(&self, values: &mut Vec<String>) {
        for name in &self.key_names {
            if name.is_empty() || name.contains(['=', '\0']) {
                continue;
            }
            if let Ok(value) = std::env::var(name) {
                values.push(value.trim().to_owned());
            }
        }
    }
}

impl EnvSecretProvider for StoreEnvSecretProvider {
    fn resolve(&self) -> Result<BTreeMap<String, String>, String> {
        self.store
            .resolve(&self.workspace_root)
            .map_err(|error| error.to_string())
    }

    fn credential_redactor(
        &self,
        additional: &[String],
    ) -> Result<opencode_core::secret_redaction::Redactor, String> {
        let saved = self
            .auth
            .load()
            .map_err(|_| "Cannot safely read saved credentials.".to_owned())?;
        let mut values = additional.to_vec();
        self.append_provider_keys(&mut values);
        Ok(saved.output_redactor(&values))
    }
    fn redaction_values(&self) -> Result<Vec<String>, String> {
        self.store
            .redaction_values(&self.workspace_root)
            .map_err(|error| error.to_string())
    }
}

/// Check explicit user reference data without building an agent runtime.
/// No provider requests or project code are needed to inspect the stores.
pub(crate) fn reference_text_check(
    paths: &ConfigPaths,
) -> Option<opencode_core::agent::TaskTextCheck> {
    paths.reference_check(reference_keys(paths)?)
}

pub(crate) fn agent_labels_safe(paths: &ConfigPaths, labels: &[&str], names_only: bool) -> bool {
    reference_keys(paths).is_some_and(|keys| paths.agent_labels_safe(labels, keys, names_only))
}

fn reference_keys(paths: &ConfigPaths) -> Option<Vec<String>> {
    let catalog = opencode_integrations::config::catalog_for(paths).ok()?;
    let mut provider =
        StoreEnvSecretProvider::new(paths, &paths.workspace_root, &catalog.providers);
    // A user may have a key for a provider that is not currently installed.
    // Include it only in redaction, never in tool or model environments.
    provider
        .key_names
        .extend(std::env::vars_os().filter_map(|(key, _)| {
            key.into_string()
                .ok()
                .filter(|name| name.to_ascii_uppercase().ends_with("_API_KEY"))
        }));
    provider.key_names.sort();
    provider.key_names.dedup();
    let mut keys = Vec::new();
    provider.append_provider_keys(&mut keys);
    Some(keys)
}

fn reviewed_resource_reader(manager: McpManager, repository: SqliteRepository) -> Arc<dyn Tool> {
    Arc::new(
        ReadMcpResourceTool::new(manager).with_skill_sources(move |session| {
            repository.mcp_skill_sources(session).map_err(|_| {
                opencode_core::ToolError::Other(
                    "Could not check MCP skill origins for this chat.".into(),
                )
            })
        }),
    )
}

fn text_check(
    provider: &dyn EnvSecretProvider,
    auth: &opencode_integrations::config::AuthStore,
) -> Option<opencode_core::agent::TaskTextCheck> {
    let values = provider.redaction_values().ok()?;
    let redactor = provider.credential_redactor(&values).ok()?;
    let saved = auth.load().ok()?;
    let check: opencode_core::agent::TaskTextCheck = Box::new(move |text| {
        !saved.contains_saved_key(text)
            && values
                .iter()
                .all(|v| v.is_empty() || !text.contains(v.as_str()))
            && (!redactor.is_active() || redactor.redact(text) == text)
    });
    Some(check)
}

/// Environment variable naming an alternate model catalog TOML file.
///
/// When set (and non-empty), the path replaces the bundled `config/models.toml`
/// through [`ConfigPaths::with_model_catalog`]. A relative path is resolved
/// against the workspace root.
pub const MODELS_ENV_VAR: &str = "OPENCODE_RS_MODELS";

/// SQLite database filename inside the resolved data directory.
pub const DB_FILENAME: &str = "opencode.db";

/// Subdirectory of the data directory holding spilled tool output.
pub const TOOL_OUTPUT_DIRNAME: &str = "tool-outputs";

/// Exit code for a successful turn (`Completed` / `MaxSteps`).
pub const EXIT_SUCCESS: i32 = 0;
/// Exit code for runtime, provider, configuration and auth errors.
pub const EXIT_ERROR: i32 = 1;
/// Exit code used when any permission request resolved to `Deny`.
pub const EXIT_PERMISSION_DENIED: i32 = 2;
/// Exit code for a turn cancelled by Ctrl+C (SIGINT).
pub const EXIT_CANCELLED: i32 = 130;

/// Typed errors returned by the shared runtime.
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// A private temporary runtime could not be isolated safely.
    #[error("Temporary run storage is unavailable. Use a private temporary folder outside this workspace and the app data directories.")]
    TemporaryStorage,
    /// Configuration, model catalog, instruction or auth loading failed.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// SQLite persistence failed.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// Snapshot capture or restore failed.
    #[error(transparent)]
    Snapshot(#[from] SnapshotError),
    /// Permission rule compilation or approval persistence failed.
    #[error(transparent)]
    Permission(#[from] PermissionError),
    /// The agent turn failed fatally.
    #[error(transparent)]
    Agent(#[from] AgentError),
    /// The workspace directory could not be resolved or canonicalized.
    #[error("cannot resolve the workspace directory: {0}")]
    Workspace(#[source] std::io::Error),
    /// A `--session` id does not name a persisted session.
    #[error("session `{0}` was not found")]
    SessionNotFound(Uuid),
    /// The requested session has no recorded snapshot.
    #[error("no snapshot is recorded for session `{0}`")]
    NoSnapshot(Uuid),
    /// No persisted session has a snapshot to restore.
    #[error("no snapshots are recorded yet; run a turn that mutates a file first")]
    NoSnapshots,
}

/// Options for [`Runtime::build`].
#[derive(Debug, Clone)]
pub struct RuntimeOptions {
    // Reserved for a single fresh headless run. Never inherit this from
    // project configuration, interactive hosts or shared runtime settings.
    pub(crate) ephemeral: bool,
    // Only the foreground run command streams every event to a pipe.
    pub(crate) headless_output: bool,
    /// Workspace root the runtime operates in. Canonicalized by the builder.
    pub workspace_root: PathBuf,
    /// Agent mode for new sessions (default [`AgentMode::Build`]).
    pub mode: AgentMode,
    /// Optional explicit model id override (`--model`); `None` uses the
    /// configured mode model via `LoadedConfig::resolve_mode_model`.
    pub model: Option<String>,
    /// Permission mode for the [`PermissionEngine`]: `AutoApprove` for
    /// `--yes`, `NonInteractive` for unattended headless runs, and
    /// `Interactive` for the T2.E2 UI.
    pub permission_mode: PermissionMode,
    /// Explicit config/auth paths (tests and embedders). `None` resolves them
    /// from the process environment, including [`MODELS_ENV_VAR`].
    pub paths: Option<ConfigPaths>,
    /// Explicit snapshot state root (tests and embedders). `None` uses
    /// `XDG_STATE_HOME` / `HOME` through
    /// [`GitSnapshotManager::with_default_state_dir`].
    pub state_root: Option<PathBuf>,
    /// Explicit reasoning effort override (T6.1). `None` falls back to the
    /// persisted `reasoning_effort` from config (when the selected model
    /// supports it), else `Default` (no explicit effort). TUI/CLI runs are
    /// unaffected unless configured.
    pub reasoning_effort: Option<ReasoningEffort>,
    /// T70: optional shared SQLite repository. Concurrent desktop turn
    /// runtimes share one clone (one connection behind `Arc<Mutex<_>>`) so
    /// overlapping turns in different sessions/workspaces serialize DB writes
    /// instead of racing separate connections. `None` opens the DB as before.
    pub repository: Option<SqliteRepository>,
    /// T70: optional shared per-workspace snapshot manager. Its inner git lock
    /// serializes concurrent turns' hidden-Git snapshots/`write-tree` calls in
    /// the same workspace (sharing one manager also shares that lock). `None`
    /// builds a manager for the workspace as before.
    pub snapshot_manager: Option<GitSnapshotManager>,
    /// Only desktop runtimes with an isolated renderer may offer MCP App views.
    pub desktop_app_views: bool,
    /// Describe inert UI mockups only if the host renders them in chat.
    pub desktop_mockups: bool,
}

impl RuntimeOptions {
    /// Start with `workspace_root`, [`AgentMode::Build`], no model override,
    /// [`PermissionMode::NonInteractive`] and environment-derived paths.
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            ephemeral: false,
            headless_output: false,
            workspace_root: workspace_root.into(),
            mode: AgentMode::Build,
            model: None,
            permission_mode: PermissionMode::NonInteractive,
            paths: None,
            state_root: None,
            reasoning_effort: None,
            repository: None,
            snapshot_manager: None,
            desktop_app_views: false,
            desktop_mockups: false,
        }
    }

    /// Set the agent mode for new sessions.
    pub fn with_mode(mut self, mode: AgentMode) -> Self {
        self.mode = mode;
        self
    }

    /// Override the selected model id.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// Set the permission engine mode.
    pub fn with_permission_mode(mut self, permission_mode: PermissionMode) -> Self {
        self.permission_mode = permission_mode;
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

    /// Override the reasoning effort for this runtime. `None` (the default)
    /// falls back to the persisted config value when the selected model
    /// supports it; unsupported values fall back to `Default`.
    pub fn with_reasoning_effort(mut self, reasoning_effort: Option<ReasoningEffort>) -> Self {
        self.reasoning_effort = reasoning_effort;
        self
    }

    /// T70: share an already-open repository (and its SQLite connection) with
    /// this runtime instead of opening a second connection to the same DB.
    pub fn with_repository(mut self, repository: SqliteRepository) -> Self {
        self.repository = Some(repository);
        self
    }

    /// T70: share an already-built per-workspace snapshot manager (and its git
    /// serialization lock) with this runtime.
    pub fn with_snapshot_manager(mut self, snapshot_manager: GitSnapshotManager) -> Self {
        self.snapshot_manager = Some(snapshot_manager);
        self
    }
}

/// Thread-safe record of permission denials observed during a run.
///
/// [`Runtime`] wraps the [`PermissionEngine`] in a recording
/// [`PermissionRequester`] that calls [`PermissionTracker::record_denial`]
/// whenever a request resolves to [`PermissionDecision::Deny`]. The CLI reads
/// [`PermissionTracker::is_denied`] after the turn to map a completed turn to
/// exit code `2`.
#[derive(Debug, Clone, Default)]
pub struct PermissionTracker {
    denied: Arc<AtomicBool>,
}

impl PermissionTracker {
    /// Create an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that at least one permission request resolved to `Deny`.
    pub fn record_denial(&self) {
        self.denied.store(true, Ordering::SeqCst);
    }

    /// Whether any permission request has resolved to `Deny` so far.
    pub fn is_denied(&self) -> bool {
        self.denied.load(Ordering::SeqCst)
    }
}

/// [`PermissionRequester`] wrapper that records every `Deny` decision.
struct DenialRecordingRequester {
    inner: Arc<dyn PermissionRequester>,
    tracker: PermissionTracker,
}

#[async_trait]
impl PermissionRequester for DenialRecordingRequester {
    fn is_explicitly_denied(
        &self,
        action: opencode_core::permission::PermissionAction,
        target: &str,
    ) -> bool {
        self.inner.is_explicitly_denied(action, target)
    }

    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        let decision = self.inner.request(request).await?;
        if decision == PermissionDecision::Deny {
            self.tracker.record_denial();
        }
        Ok(decision)
    }

    async fn request_for_tool(
        &self,
        request: PermissionRequest,
    ) -> Result<
        (
            PermissionDecision,
            Option<opencode_core::permission::engine::PermissionFeedback>,
        ),
        PermissionError,
    > {
        let reply = self.inner.request_for_tool(request).await?;
        if reply.0 == PermissionDecision::Deny {
            self.tracker.record_denial();
        }
        Ok(reply)
    }
}

/// One resolved custom subagent (T52): the loaded `.opencode/agents/*.md`
/// definition plus the provider/model used for its child session.
///
/// The model override (definition `model`) is resolved against the catalog at
/// runtime build; an unknown model or a provider without a key logs a warning
/// and falls back to **Automatic** (the selected chat model). Custom agents
/// never change the parent chat model, Explore, General, compaction or
/// titling.
#[derive(Clone)]
pub struct ResolvedCustomAgent {
    /// Parsed definition (name, description, prompt body, tools, temperature, …).
    pub definition: CustomAgentDefinition,
    /// Resolved provider: the child's adapter, and for a custom **primary**
    /// agent the main-chat provider when its `model` override differs from the
    /// selected chat model.
    pub provider: Arc<dyn Provider>,
    /// Resolved model catalog entry: the child's model and the effective model
    /// of a custom primary main-chat turn (override or Automatic fallback).
    pub model: ModelSpec,
}

impl ResolvedCustomAgent {
    /// Whether this definition is selectable as the main chat agent (T65):
    /// `mode: primary` or `mode: all`.
    pub fn is_primary_selectable(&self) -> bool {
        self.definition.mode.is_primary_selectable()
    }

    /// Whether this definition is advertised by / invokable through the
    /// built-in `subagent` tool: `mode: subagent` or `mode: all`.
    pub fn is_subagent_selectable(&self) -> bool {
        self.definition.mode.is_subagent_selectable()
    }
}

/// Parse inclusive UTC date filters consistently across local search views.
/// An explicit timestamp can include its own time zone offset.
pub fn session_date_range(
    since: Option<&str>,
    until: Option<&str>,
) -> Result<opencode_storage::recall::RecallRange, opencode_core::ToolError> {
    let (since, until) = history::date_bounds(since, until)?;
    Ok(opencode_storage::recall::RecallRange { since, until })
}

/// Resolved local routes, before opening new storage or starting project services.
/// Keep the catalog, credentials and providers together through activation.
pub(crate) struct PreparedRuntime {
    options: RuntimeOptions,
    loaded: LoadedConfig,
    change_root: Option<(u64, u64)>,
    models: ChatModels,
}

impl PreparedRuntime {
    pub(crate) fn new(options: RuntimeOptions, loaded: LoadedConfig) -> Result<Self, RuntimeError> {
        if options.ephemeral
            && (options.permission_mode == PermissionMode::Interactive
                || options.repository.is_some()
                || options.snapshot_manager.is_some()
                || options.desktop_app_views
                || options.desktop_mockups)
        {
            return Err(RuntimeError::TemporaryStorage);
        }
        let change_root = crate::worktrees::WorkspaceDirectory::open(&options.workspace_root)
            .ok()
            .map(|dir| dir.identity());
        let models = ChatModels::resolve(
            &loaded,
            &options.workspace_root,
            options.mode,
            options.model.as_deref(),
            options.reasoning_effort,
        )?;
        Ok(Self {
            options,
            loaded,
            change_root,
            models,
        })
    }

    pub(crate) fn primary_models(&self) -> PrimaryModels<'_> {
        PrimaryModels {
            loaded: &self.loaded,
            selected: &self.models.model,
            custom_agents: &self.models.custom_agents,
        }
    }
}

/// Share primary agent lookup, fallback and paid-route checks between local
/// request validation and the live runtime.
pub(crate) struct PrimaryModels<'a> {
    loaded: &'a LoadedConfig,
    pub(crate) selected: &'a ModelSpec,
    custom_agents: &'a [ResolvedCustomAgent],
}

impl<'a> PrimaryModels<'a> {
    fn custom_primary_agent(&self, name: &str) -> Option<&'a ResolvedCustomAgent> {
        self.custom_agents
            .iter()
            .find(|custom| custom.definition.name == name && custom.is_primary_selectable())
    }

    pub(crate) fn effective_model_for_agent(&self, agent: &str) -> &'a ModelSpec {
        self.custom_primary_agent(agent)
            .map(|custom| &custom.model)
            .unwrap_or(self.selected)
    }

    pub(crate) fn supports_fast_model(&self, model: &ModelSpec) -> bool {
        self.loaded
            .catalog
            .provider(&model.provider)
            .is_some_and(|provider| opencode_providers::supports_fast_mode(provider, &model.id))
    }

    pub(crate) fn exact_primary_model(&self, agent: &str) -> Option<&'a ModelSpec> {
        if agent == "build" {
            return Some(self.selected);
        }
        let custom = self.custom_primary_agent(agent)?;
        if let Some(declared) = &custom.definition.model {
            let (requested, _) = model_choice::select(&self.loaded.catalog, declared).ok()?;
            if requested.model.id != custom.model.id
                || requested.provider.id != custom.model.provider
            {
                return None;
            }
        }
        Some(&custom.model)
    }
}

/// Shared runtime wiring for one workspace: config, providers, tools, permissions,
/// persistence, snapshots, LSP and MCP.
///
/// Build it once with [`Runtime::build`], then subscribe to [`Runtime::events`]
/// and create runners with [`Runtime::runner_for`]. Call [`Runtime::shutdown`]
/// before the process exits so MCP and LSP children are cleaned up.
pub struct Runtime {
    temporary: Option<ephemeral::Session>,
    change_root: Option<(u64, u64)>,
    terminal_routes: Arc<interactive_terminal::Routes>,
    /// Canonical workspace root the runtime operates in.
    pub workspace_root: PathBuf,
    /// Normalized (`/`-separated) workspace root used as the approval key and
    /// as the session `workspace_path`.
    pub workspace_key: String,
    /// Everything loaded from the two config layers, instructions, commands,
    /// skills and the system prompt.
    pub loaded: LoadedConfig,
    // Keep the source separate from approved in-memory route overrides.
    pub(crate) submission_catalog: Arc<opencode_core::ModelCatalog>,
    /// Selected SQLite history path. User approvals always remain in the default database.
    /// Temporary runs reserve a private snapshot path and store chat in memory.
    pub db_path: PathBuf,
    /// Session and message repository, in memory for a temporary CLI turn.
    pub repository: SqliteRepository,
    /// Hidden-directory Git snapshot manager sharing [`Runtime::db_path`].
    pub snapshot_manager: GitSnapshotManager,
    /// T58: bounded per-session undo/redo history over the hidden-Git
    /// snapshots. In-memory and per runtime: it survives session switches and
    /// is dropped/cleared on workspace switch, shutdown or process restart.
    /// Undo itself stays durable through the persisted `snapshots` rows; redo
    /// points are ephemeral hidden-Git trees in memory.
    pub snapshot_history: SnapshotHistory,
    /// Event bus shared by the runner, tools, permission engine and UI.
    pub events: EventBus,
    /// Permission engine used by the runner and tools. The T2.E2 permission
    /// modal answers pending prompts with `respond(id, decision)`.
    pub permission_engine: Arc<PermissionEngine>,
    /// Denial tracker wired into the runner's permission requester.
    pub permission_tracker: PermissionTracker,
    /// Permission requester handed to the runner (the denial-recording wrapper
    /// around [`Runtime::permission_engine`]).
    pub permission_requester: Arc<dyn PermissionRequester>,
    /// Provider for the selected model.
    pub provider: Arc<dyn Provider>,
    /// Selected model catalog entry.
    pub model: ModelSpec,
    /// Agent mode used for new sessions.
    pub mode: AgentMode,
    /// Effective reasoning effort for main and subagent runners. `None` is the
    /// default variant (no explicit effort sent to the provider).
    pub reasoning_effort: Option<ReasoningEffort>,
    /// A launch or current interactive choice overrides even an explicit
    /// per-chat provider default for this invocation.
    pub(crate) explicit_variant: bool,
    /// Provider for the cheap explore/subagent/compaction/titling model.
    ///
    /// Comes from the merged `[agents.explore] model` (global setting
    /// `[agents.explore] model`, which a project can override) using that
    /// provider's own auth; when the key is omitted or the configured model is
    /// unavailable at startup, this is the selected chat provider.
    pub explore_provider: Arc<dyn Provider>,
    /// Cheap explore model catalog entry (T41). When no `[agents.explore]`
    /// model resolves, this is the selected chat model.
    pub explore_model: ModelSpec,
    /// Provider for the write-capable General subagent (T47).
    ///
    /// Comes from the merged `[agents.general] model` (global setting, which a
    /// project can override) using that provider's own auth; when the key is
    /// omitted or the configured model is unavailable at startup, this is the
    /// selected chat provider. Only the `subagent` tool's `agent: "general"`
    /// child uses it; the main turn, compaction, titling and Explore keep their
    /// own wiring.
    pub general_provider: Arc<dyn Provider>,
    /// General subagent model catalog entry (T47). When no `[agents.general]`
    /// model resolves, this is the selected chat model.
    pub general_model: ModelSpec,
    /// Resolved custom subagent definitions (T52) in deterministic name order.
    /// Empty when the workspace/global config has no `.opencode/agents/*.md`
    /// definitions. The subagent tool advertises these names and runs their
    /// children with the definition body as system prompt, the resolved
    /// provider/model, and the definition's tool/temperature/step policy.
    pub custom_agents: Vec<ResolvedCustomAgent>,
    /// Optional dedicated title-generation provider/model override resolved
    /// from the `title_model` config key (T19).
    ///
    /// `None` means **Automatic**: detached titling keeps using the
    /// explore/subagent wiring ([`Runtime::explore_model`]) exactly as before.
    /// When the configured title model is unknown, its provider is missing or
    /// its API key cannot be resolved, startup logs a warning and this stays
    /// `None` (Automatic fallback) instead of failing.
    pub title_generation: Option<(Arc<dyn Provider>, ModelSpec)>,
    /// Trusted summary route for the current credential and catalog snapshot.
    compaction_route: CompactionRoute,
    /// Effective system prompt for [`Runtime::model`]: the loaded prompt
    /// (bundled or overridden) optimized for the selected model id via
    /// [`optimize_system_prompt`], followed by the concise **Available skills**
    /// listing when any skills are loaded (T33), followed by the bounded MCP
    /// server instructions section when connected servers supplied `initialize`
    /// instructions (T57), followed by layered `AGENTS.md` instructions when
    /// present. Model addenda therefore always precede the skills listing, MCP
    /// instructions and project instructions, and project instructions stay
    /// last. With no skills and no MCP instructions the prompt is unchanged
    /// from pre-T33 composition.
    pub system_prompt: String,
    desktop_mockups: bool,
    /// Tool registry registered on every runner: all built-in tools (including
    /// the T81 `bash_output` / `bash_wait` / `bash_kill` background-shell tools)
    /// followed by the `skill` loader tool when skills are loaded (T33), then
    /// the connected MCP tools and — when at least one MCP server connected —
    /// the read-only `list_mcp_resources` / `read_mcp_resource` tools (T57).
    /// `AgentRunner::new` appends the built-in `subagent` tool because
    /// [`Runtime::runner_for`] wires [`SubagentConfig`].
    pub tools: Vec<Arc<dyn Tool>>,
    /// Transfer controls for shells started by this runtime's bash tool.
    pub foreground_shells: opencode_tools::handoff::ForegroundShells,
    /// In-memory file freshness tracker shared by the tools (clear it after an
    /// undo so later edits must re-read).
    pub file_tracker: Arc<InMemoryFileTracker>,
    /// Lazy LSP diagnostics manager (rooted at the workspace; nothing is
    /// spawned until a read touches a supported source file).
    pub lsp: Arc<LspManager>,
    /// MCP manager owning any connected server processes.
    pub mcp: McpManager,
    // A fresh terminal tab shares connections, never another chat's forms.
    mcp_form_handler: Option<Arc<dyn McpFormHandler>>,
    context_estimates: bool,
    /// One outcome per requested MCP server, in config order. `Failed` entries
    /// should be surfaced as warnings on stderr by the frontend.
    pub mcp_outcomes: Vec<McpServerOutcome>,
    /// T87: names of the MCP server and MCP-resource tools that were part of
    /// [`Runtime::tools`] when the runtime was built. [`Runtime::runner_for`]
    /// removes these and appends the manager's current live tools, so a server
    /// `notifications/*/list_changed` refresh takes effect on the next turn
    /// without a runtime rebuild.
    mcp_managed_tool_names: BTreeSet<String>,
    // Installed only by a full-screen Host. Never clone another tab's route.
    pub(crate) terminal_session_tool: Option<Arc<dyn Tool>>,
    tool_output_dir: PathBuf,
    /// T107: env-secret resolver bound to this runtime's workspace. Shell tools
    /// receive it at build; [`Runtime::live_tools`] wraps every tool in a
    /// [`RedactingTool`] with the same provider so tool results are scrubbed
    /// before they reach the model.
    env_secret_provider: Option<Arc<dyn EnvSecretProvider>>,
    read_pages: opencode_tools::edit::ReadPages,
}

/// One stream of decisions belongs to one interactive runner and its children.
/// Two live terminals in the same project must not resolve each other's requests.
struct RuntimeDecisions {
    events: EventBus,
    permission_engine: Arc<PermissionEngine>,
    permission_tracker: PermissionTracker,
    permission_requester: Arc<dyn PermissionRequester>,
}

impl RuntimeDecisions {
    fn new(
        workspace_key: &str,
        repository: &SqliteRepository,
        rules: Vec<PermissionRule>,
        mode: PermissionMode,
        temporary: Option<&ephemeral::Session>,
        events: EventBus,
    ) -> Result<Self, RuntimeError> {
        let permission_tracker = PermissionTracker::new();
        let engine = PermissionEngine::new(events.clone(), rules, mode)?;
        let engine = if let Some(scope) = temporary {
            engine.with_approval_check(scope.approval_check())
        } else {
            let approval_workspace = workspace_key.to_owned();
            let approval_repository = repository.clone();
            let approval_hook =
                Arc::new(move |_request: &PermissionRequest, rule: &PermissionRule| {
                    approval_repository
                        .upsert_approval(
                            &approval_workspace,
                            rule.action,
                            &rule.pattern,
                            rule.effect,
                        )
                        .map(|_record| ())
                        .map_err(|error| PermissionError::Other(error.to_string()))
                });
            let check_workspace = workspace_key.to_owned();
            let check_repository = repository.clone();
            engine
                .with_approval_hook(approval_hook)
                .with_approval_check(Arc::new(move |action, pattern| {
                    check_repository
                        .approval_effect(&check_workspace, action, pattern)
                        .map_err(|_| {
                            PermissionError::Other(
                                "Could not verify the saved project approval.".into(),
                            )
                        })
                }))
        };
        let permission_engine = Arc::new(engine);
        let engine_requester: Arc<dyn PermissionRequester> = permission_engine.clone();
        let permission_requester: Arc<dyn PermissionRequester> =
            Arc::new(DenialRecordingRequester {
                inner: engine_requester,
                tracker: permission_tracker.clone(),
            });

        Ok(Self {
            events,
            permission_engine,
            permission_tracker,
            permission_requester,
        })
    }
}

impl Runtime {
    /// Split off a chat in the same terminal without reconnecting MCP, rerunning
    /// setup or rereading a different project. LSP, the repository, snapshots
    /// and per-session file tracking keep their original lifetimes. The TUI
    /// attaches the new form brokers before constructing the first runner.
    /// Only the terminal owner shuts down these shared services.
    pub(crate) fn for_terminal_tab(&self, mode: AgentMode) -> Result<Self, RuntimeError> {
        if self.temporary.is_some() {
            return Err(RuntimeError::TemporaryStorage);
        }
        let decisions = RuntimeDecisions::new(
            &self.workspace_key,
            &self.repository,
            self.permission_engine.rules(),
            self.permission_engine.mode(),
            None,
            EventBus::default(),
        )?;
        Ok(Self {
            temporary: None,
            change_root: self.change_root,
            terminal_routes: Arc::default(),
            workspace_root: self.workspace_root.clone(),
            workspace_key: self.workspace_key.clone(),
            loaded: self.loaded.clone(),
            submission_catalog: Arc::clone(&self.submission_catalog),
            db_path: self.db_path.clone(),
            repository: self.repository.clone(),
            snapshot_manager: self.snapshot_manager.clone(),
            snapshot_history: self.snapshot_history.clone(),
            events: decisions.events,
            permission_engine: decisions.permission_engine,
            permission_tracker: decisions.permission_tracker,
            permission_requester: decisions.permission_requester,
            provider: self.provider.clone(),
            model: self.model.clone(),
            mode,
            reasoning_effort: self.reasoning_effort,
            explicit_variant: self.explicit_variant,
            explore_provider: self.explore_provider.clone(),
            explore_model: self.explore_model.clone(),
            general_provider: self.general_provider.clone(),
            general_model: self.general_model.clone(),
            custom_agents: self.custom_agents.clone(),
            title_generation: self.title_generation.clone(),
            compaction_route: self.compaction_route.clone(),
            system_prompt: self.system_prompt.clone(),
            desktop_mockups: self.desktop_mockups,
            tools: self.tools.clone(),
            foreground_shells: self.foreground_shells.clone(),
            file_tracker: self.file_tracker.clone(),
            lsp: self.lsp.clone(),
            mcp: self.mcp.clone(),
            mcp_outcomes: self.mcp_outcomes.clone(),
            mcp_managed_tool_names: self.mcp_managed_tool_names.clone(),
            mcp_form_handler: None,
            context_estimates: false,
            terminal_session_tool: None,
            tool_output_dir: self.tool_output_dir.clone(),
            env_secret_provider: self.env_secret_provider.clone(),
            read_pages: self.read_pages.clone(),
        })
    }

    /// Resolve config, providers, tools, permissions, persistence, snapshots
    /// and optional LSP/MCP for `options.workspace_root`, returning the fully
    /// wired runtime.
    ///
    /// Config is loaded through [`ConfigLoader::load`] over environment-resolved
    /// [`ConfigPaths`] (the same steps as
    /// `opencode_integrations::config::load`), with [`MODELS_ENV_VAR`] applied
    /// as the model catalog override first.
    ///
    /// # Errors
    ///
    /// * [`RuntimeError::Workspace`] — the workspace directory cannot be
    ///   canonicalized;
    /// * [`RuntimeError::Config`] — config/model catalog/auth loading fails
    ///   (including an actionable [`ConfigError::MissingApiKey`]);
    /// * [`RuntimeError::Storage`] / [`RuntimeError::Snapshot`] — the SQLite
    ///   database or hidden snapshot directory cannot be opened;
    /// * [`RuntimeError::Permission`] — a configured permission glob is invalid.
    pub async fn build(options: RuntimeOptions) -> Result<Self, RuntimeError> {
        Self::build_configured(options, false).await
    }

    /// Select the initial mode of an empty workspace before model/key
    /// resolution. Never use this to open an existing chat or execute a turn.
    pub async fn build_fresh_chat(options: RuntimeOptions) -> Result<Self, RuntimeError> {
        Self::build_configured(options, true).await
    }

    async fn build_configured(
        mut options: RuntimeOptions,
        fresh: bool,
    ) -> Result<Self, RuntimeError> {
        options.workspace_root = canonicalize_workspace(&options.workspace_root)?;
        let paths = match options.paths.take() {
            Some(paths) => paths,
            None => config_paths(&options.workspace_root)?,
        };
        paths.validate_global_roots()?;
        let loaded = ConfigLoader::new(paths).load()?;
        if fresh && !options.mode.is_read_only() {
            if let Some((mode, _)) = loaded.default_primary_agent() {
                options.mode = mode;
            }
        }
        Self::build_loaded(options, loaded).await
    }

    /// Wire a canonical workspace with the same catalog snapshot used to
    /// resolve the explicit CLI model, even if the catalog changes on disk.
    pub(crate) async fn build_loaded(
        options: RuntimeOptions,
        loaded: LoadedConfig,
    ) -> Result<Self, RuntimeError> {
        Self::build_prepared(PreparedRuntime::new(options, loaded)?).await
    }

    /// Start local services with exactly the providers and models already checked.
    pub(crate) async fn build_prepared(prepared: PreparedRuntime) -> Result<Self, RuntimeError> {
        let PreparedRuntime {
            options,
            loaded,
            change_root,
            models,
        } = prepared;
        let workspace_root = options.workspace_root;
        let workspace_key = opencode_core::normalize_path(&workspace_root);
        let ChatModels {
            provider_workspace,
            provider,
            model,
            reasoning_effort,
            explore_provider,
            explore_model,
            general_provider,
            general_model,
            custom_agents,
            title_generation,
            compaction_route,
        } = models;

        // --- persistence, snapshots, events -----------------------------------
        let (temporary, db_path, repository, snapshot_manager, stored_approvals) =
            if options.ephemeral {
                let (scope, rules) = ephemeral::Session::new(
                    &loaded.paths,
                    &workspace_root,
                    &workspace_key,
                    options.state_root.as_deref(),
                )?;
                let manager = scope.manager();
                (
                    Some(scope),
                    manager.db_path().to_owned(),
                    SqliteRepository::open_in_memory()?,
                    manager,
                    rules,
                )
            } else {
                let (db_path, repository, snapshot_manager) = history_store::open(
                    &loaded.paths,
                    &workspace_root,
                    options.state_root.as_deref(),
                    options.repository,
                    options.snapshot_manager,
                )?;
                let approvals = repository.list_approvals(&workspace_key)?;
                (None, db_path, repository, snapshot_manager, approvals)
            };
        provider_workspace.bind(&repository);
        // T90: background shells write full logs under the same explicit (or
        // environment-derived) state root as snapshots. `None` (no XDG/HOME)
        // simply disables full logs; shells still run.
        let background_log_root = if temporary.is_some() {
            None
        } else if let Some(dir) = snapshot_manager.named_state_directory() {
            Some(dir.join(opencode_core::background_shells::BACKGROUND_SHELL_LOG_DIR))
        } else {
            options
                .state_root
                .clone()
                .or_else(opencode_storage::snapshots::default_state_root)
                .map(|state_root| {
                    opencode_core::background_shells::background_log_root(&state_root)
                })
        };
        // T107: env-secret store for this workspace (global + project scope).
        // The provider re-reads the store at every spawn/call so rotations apply
        // to the next command without a runtime rebuild.
        let env_secret_provider: Arc<dyn EnvSecretProvider> = Arc::new(
            StoreEnvSecretProvider::new(&loaded.paths, &workspace_root, &loaded.catalog.providers),
        );
        let foreground_shells = opencode_tools::handoff::ForegroundShells::default();
        let bash_tool = match background_log_root {
            Some(root) => {
                BashTool::with_log_root(root).with_env_secrets(Arc::clone(&env_secret_provider))
            }
            None => BashTool::new().with_env_secrets(Arc::clone(&env_secret_provider)),
        }
        .with_handoffs(foreground_shells.clone());
        // Order matches the effective policy: config layers, then approved grants.
        let mut rules = loaded.config.permissions.clone();
        rules.extend(stored_approvals.iter().map(ApprovalRecord::to_rule));
        let RuntimeDecisions {
            events,
            permission_engine,
            permission_tracker,
            permission_requester,
        } = RuntimeDecisions::new(
            &workspace_key,
            &repository,
            rules,
            options.permission_mode,
            temporary.as_ref(),
            if options.headless_output {
                // A single step publishes all starts, then all saved receipts,
                // in call order. Leave equal headroom for adjacent events.
                EventBus::new(4 * opencode_core::agent::MAX_TOOL_CALLS_PER_STEP)
            } else {
                EventBus::default()
            },
        )?;

        // --- system prompt: model-optimized prompt + skills + background shells
        // The model addendum is selected from the effective model chosen above
        // and applied to whichever base prompt was loaded (bundled or user
        // override). The concise skill listing comes next, then the T81
        // background-shell guidance (after the model addenda, before MCP and
        // AGENTS.md). Connected MCP servers' `initialize` instructions (T57)
        // are appended after the MCP connect below, and the layered AGENTS.md
        // instructions always stay last.
        let mcp = McpManager::new()
            .with_oauth_store(OAuthTokenStore::for_paths(&loaded.paths)?)
            .with_app_views(options.desktop_app_views && loaded.config.mcp_app_views);
        let enabled_servers: Vec<McpServerConfig> =
            loaded.config.enabled_mcp_servers().cloned().collect();
        let mcp_outcomes = if enabled_servers.is_empty() {
            Vec::new()
        } else {
            mcp.connect_all(&enabled_servers).await
        };
        let skills = Arc::new(
            LiveSkillTool::new(loaded.paths.clone(), &loaded.skills).with_remote(
                &loaded,
                &mcp,
                &repository,
            ),
        );
        let section = if model.supports_tools == Some(false) {
            None
        } else {
            skills.section(permission_requester.as_ref())
        };
        let prompt_with_background = compact_prompt::primary_base(
            &loaded.system_prompt,
            &model,
            options.desktop_mockups,
            section.as_deref(),
        );

        // --- built-in tools + MCP tools ---------------------------------------
        let formatters = opencode_tools::formatter::Formatters::new(
            loaded
                .config
                .formatters
                .iter()
                .map(|f| opencode_tools::formatter::Formatter {
                    name: f.name.clone(),
                    extensions: f.extensions.clone(),
                    command: f.command.clone(),
                    environment: f.environment.clone(),
                    timeout: std::time::Duration::from_millis(f.timeout_ms),
                })
                .collect(),
        );
        let read_pages = opencode_tools::edit::ReadPages::with_transcript({
            let repo = repository.clone();
            move |workspace, owner, message, call| {
                repo.previous_read_output(workspace, owner, message, call)
                    .ok()
                    .flatten()
            }
        })
        .with_writes({
            let repo = repository.clone();
            move |workspace, owner, message, call, path| {
                repo.previous_write_input(workspace, owner, message, call, path)
                    .ok()
                    .flatten()
            }
        });
        let mut reader =
            workspace_read::WorkspaceRead::new(repository.clone(), env_secret_provider.clone())
                .with_read_pages(read_pages.clone());
        if skills.has_remote() && skills.available(permission_requester.as_ref()) {
            reader = reader.with_skills(Arc::clone(&skills));
        }
        let mut tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(reader),
            cd::tool(repository.clone()),
            Arc::new(
                WriteTool::new()
                    .with_read_pages(read_pages.clone())
                    .with_formatters(formatters.clone()),
            ),
            Arc::new(
                EditTool::new()
                    .with_read_pages(read_pages.clone())
                    .with_formatters(formatters.clone()),
            ),
            Arc::new(ApplyPatchTool::new().with_formatters(formatters)),
            Arc::new(GlobTool::for_agent()),
            Arc::new(GrepTool::new()),
            Arc::new(ListTool::for_agent()),
            Arc::new(bash_tool),
            // T81: real background shells — `bash { background: true }` returns
            // a shell id; these three manage it. All three stay mutating (not
            // read-only) so Plan/Explore never advertise them, like `bash`.
            Arc::new(BashOutputTool::new()),
            Arc::new(BashWaitTool::new()),
            Arc::new(BashKillTool::new()),
            // Retain the whole bounded page until the live tool wrapper
            // scrubs secrets and assigns its session-scoped output:// handle.
            Arc::new(WebfetchTool::for_agent()),
            // T110: `websearch` — read-only, `Webfetch` permission action with
            // target `websearch: <query>`. Resolves optional TAVILY_API_KEY /
            // EXA_API_KEY from the same T107 env-secret provider as `bash`
            // (project over global, then process env) on every call; keyless
            // search works with no keys. It registers here once, so the CLI,
            // TUI, desktop (`build_runtime` → `Runtime::build`) and subagents
            // all share the same definition and permissions; Plan/Explore keep
            // it because it is read-only.
            //
            // T116: the default provider preference (`[websearch] provider` in
            // the global config) is read live on every call through this
            // resolver, so a Settings change applies to the next search (and
            // TUI/CLI honor the same file) without rebuilding the runtime. An
            // explicit tool `provider` argument never overrides Off.
            Arc::new(
                WebsearchTool::new()
                    .with_env_secrets(Arc::clone(&env_secret_provider))
                    .with_preference_resolver(search_preference(&loaded.paths)),
            ),
            Arc::new(TodoWriteTool::new()),
        ];
        if temporary.is_none() && loaded.config.local_artifacts {
            let store = opencode_tools::artifact::ArtifactStore::new(
                history_data(&loaded.paths),
                workspace_root.clone(),
            )
            .with_env_secrets(Arc::clone(&env_secret_provider));
            tools.push(Arc::new(opencode_tools::artifact::ArtifactTool::new(store)));
        }
        // `skill` is registered only when skills exist, so a workspace with no
        // skill files advertises the same tool list as before T33. T86: the
        // tool re-reads the skill files at call time, so a long-lived TUI
        // session picks up hand-edited/added/removed skills without a restart.
        if skills.available(permission_requester.as_ref()) {
            tools.push(skills);
        }
        // Capture tool ownership and hints together. Even a catalog change
        // during startup cannot leave an untracked tool in the base list.
        let inventory = mcp.tool_inventory(None);
        let initial_mcp_tools =
            mcp_guidance::tools(&mcp, &inventory, &repository, permission_requester.as_ref());
        let mcp_managed_tool_names = initial_mcp_tools
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect();
        let mcp_section = mcp_guidance::section(
            &inventory,
            &model,
            &initial_mcp_tools,
            options.mode,
            permission_requester.as_ref(),
        );
        tools.extend(initial_mcp_tools);
        let prompt_with_mcp = match &mcp_section {
            Some(section) => compose_system_prompt(&prompt_with_background, section),
            None => prompt_with_background,
        };
        let system_prompt = compose_system_prompt(&prompt_with_mcp, &loaded.instructions.text);

        // --- lazy LSP manager rooted at the workspace --------------------------
        let lsp = Arc::new(LspManager::with_config(
            loaded.config.lsp.clone().with_root(workspace_root.clone()),
        ));

        if let Some(navigation) = language_tools::tool(&lsp) {
            tools.push(navigation);
        }

        let tool_output_dir = temporary
            .as_ref()
            .map(ephemeral::Session::tool_outputs)
            .unwrap_or_else(|| history_data(&loaded.paths).join(TOOL_OUTPUT_DIRNAME));
        let change_root = change_root.filter(|_| temporary.is_none());
        let title_generation = title_generation.filter(|_| temporary.is_none());
        Ok(Self {
            temporary,
            change_root,
            terminal_routes: Arc::default(),
            workspace_root,
            workspace_key,
            submission_catalog: Arc::new(loaded.catalog.clone()),
            loaded,
            db_path,
            repository,
            snapshot_manager,
            snapshot_history: SnapshotHistory::new(),
            events,
            permission_engine,
            permission_tracker,
            permission_requester,
            provider,
            model,
            mode: options.mode,
            reasoning_effort,
            explicit_variant: options.reasoning_effort.is_some(),
            explore_provider,
            explore_model,
            general_provider,
            general_model,
            custom_agents,
            title_generation,
            compaction_route,
            system_prompt,
            desktop_mockups: options.desktop_mockups,
            tools,
            foreground_shells,
            file_tracker: Arc::new(InMemoryFileTracker::new()),
            lsp,
            mcp,
            mcp_outcomes,
            mcp_managed_tool_names,
            mcp_form_handler: None,
            context_estimates: false,
            terminal_session_tool: None,
            tool_output_dir,
            env_secret_provider: Some(env_secret_provider),
            read_pages,
        })
    }

    /// The current default agent's reachable server instructions.
    pub fn mcp_instructions_section(&self) -> Option<String> {
        self.mcp_instructions_for(&self.model)
    }

    fn mcp_instructions_for(&self, model: &ModelSpec) -> Option<String> {
        let inventory = self.mcp.tool_inventory(None);
        let policy = self.permission_requester.as_ref();
        let tools = mcp_guidance::tools(&self.mcp, &inventory, &self.repository, policy);
        mcp_guidance::section(&inventory, model, &tools, self.mode, policy)
    }

    /// Keep the public startup snapshot current after an explicit idle
    /// connection change. New turns use live server instructions.
    pub(crate) fn update_mcp_connection(&mut self, outcome: McpServerOutcome) {
        self.mcp_outcomes.retain(|old| old.name() != outcome.name());
        self.mcp_outcomes.push(outcome);
        self.mcp_outcomes.sort_by(|a, b| a.name().cmp(b.name()));
        self.system_prompt = self
            .main_system_prompt_for_model(self.mcp_instructions_section().as_deref(), &self.model);
    }

    /// Request live input counters for verified primary chats only. Each
    /// interactive host enables them separately, including newly opened tabs.
    pub fn enable_context_estimates(&mut self) {
        self.context_estimates = true;
    }

    /// Route MCP form requests from future live tool inventories to this
    /// interactive host only. Shared connections and existing runners retain
    /// their own routing. Headless runtimes have no form handler.
    pub fn attach_mcp_form_handler(&mut self, handler: Arc<dyn McpFormHandler>) {
        self.mcp_form_handler = Some(handler);
    }

    /// T101: attach the interactive `question` tool bound to `broker` to the
    /// runtime's main tool set (idempotent: replaces any previous question
    /// tool).
    ///
    /// Only the interactive TUI host calls this after [`Runtime::build`];
    /// headless `run`, direct `Runtime::build` tests and the desktop runtime
    /// never do. Once attached, the read-only tool is advertised in Build,
    /// Plan and Explore — including read-only Explore children — and a custom
    /// agent's `tools` allow/deny policy can still remove it for its turns.
    /// The tool is read-only with no permission action, so no permission modal
    /// is raised before the question overlay.
    pub fn attach_question_tool(&mut self, broker: Arc<QuestionBroker>) {
        self.tools.retain(|tool| tool.name() != QUESTION_TOOL_NAME);
        self.tools.push(Arc::new(QuestionTool::new(broker)));
    }

    /// T111: attach the interactive `request_secret` tool bound to `broker`
    /// and the runtime's T107 write-only secret store (idempotent: replaces any
    /// previous request_secret tool).
    ///
    /// Only the interactive TUI host calls this after [`Runtime::build`];
    /// headless `run`, direct `Runtime::build` tests and the desktop runtime
    /// never do. The read-only tool is advertised in Build, Plan and Explore
    /// (including read-only Explore children), and a custom agent's `tools`
    /// allow/deny policy can still remove it for its turns. The masked overlay
    /// itself is the user interaction (`permission_action()` is `None`).
    ///
    /// The store comes from the runtime's `ConfigPaths`; the workspace used for
    /// project secrets is captured from each tool call, so a secret requested
    /// by a subtask child is stored for the same runtime workspace.
    pub fn attach_request_secret_tool(
        &mut self,
        broker: Arc<SecretRequestBroker>,
        store: opencode_integrations::env_secrets::EnvSecretStore,
    ) {
        self.tools
            .retain(|tool| tool.name() != REQUEST_SECRET_TOOL_NAME);
        self.tools
            .push(Arc::new(RequestSecretTool::new(broker, store)));
    }

    /// T87: the current main tool set — built-ins, skills, browser/question
    /// tools plus the MCP manager's **live** tools and, while at least one
    /// server is connected, the MCP resource tools (list/read/subscribe/
    /// unsubscribe).
    ///
    /// [`Runtime::tools`] is the startup snapshot (kept for compatibility and
    /// tests). A server `notifications/*/list_changed` refresh replaces the
    /// manager's cache; the next [`Runtime::runner_for`] call reads this method
    /// so the new tool list is effective on the next turn without a rebuild.
    pub fn live_tools(&self) -> Vec<Arc<dyn Tool>> {
        let inventory = self.mcp.tool_inventory(self.mcp_form_handler.as_ref());
        self.tool_inventory(
            None,
            self.turn_skills(),
            self.permission_requester.as_ref(),
            &inventory,
        )
    }

    /// Current listed remote IDs and their host-assigned server names for
    /// completion. Recheck both this view and the originating connections at
    /// insertion. These labels have no effect on permission or loading.
    pub fn mcp_skill_mentions(&self, agent: Option<&str>) -> Vec<(String, String)> {
        let agent = agent.unwrap_or("build");
        if self
            .exact_primary_model(agent)
            .is_none_or(|model| model.supports_tools == Some(false))
            || self.mcp.skill_sources().is_empty()
        {
            return Vec::new();
        }
        let policy = if let Some(primary) = self.custom_primary_agent(agent) {
            if !primary_tool_allowed(&primary.definition.tools, SKILL_TOOL_NAME) {
                return Vec::new();
            }
            self.agent_permission_requester(&primary.definition)
        } else {
            Arc::clone(&self.permission_requester)
        };
        self.turn_skills().remote_ids(policy.as_ref())
    }

    fn turn_skills(&self) -> Arc<LiveSkillTool> {
        Arc::new(
            LiveSkillTool::refresh(&self.loaded.paths, &self.loaded.skills).with_remote(
                &self.loaded,
                &self.mcp,
                &self.repository,
            ),
        )
    }

    // Reopened workers and command subtasks cannot become fresh delegation
    // roots or gain access to paid classification and cross-chat handoffs.
    fn worker_tools(&self, inventory: &McpToolInventory) -> Vec<Arc<dyn Tool>> {
        let mut tools = self.tool_inventory(
            None,
            self.turn_skills(),
            self.permission_requester.as_ref(),
            inventory,
        );
        tools.retain(|tool| !AgentRunner::reserved_worker_tool(tool.as_ref()));
        tools
    }

    /// Create a factory which reads the trusted stores once per task batch.
    /// Recheck on every later turn, display and compaction. Value comparisons
    /// never leave Rust. Unreadable stores withhold the task text.
    pub fn task_guard(
        &self,
    ) -> impl Fn() -> Option<opencode_core::agent::TaskTextCheck> + Send + Sync + 'static {
        let secrets = self.env_secret_provider.clone();
        let auth = self.loaded.auth_store();
        move || text_check(secrets.as_deref()?, &auth)
    }

    /// Validate the exact bounded text at the point of delivery. Re-read
    /// current secrets, inactive profiles and provider key variables. Refuse
    /// changed text instead of silently rewriting a user's instruction.
    pub fn permission_feedback(
        &self,
        text: &str,
    ) -> Option<opencode_core::permission::engine::PermissionFeedback> {
        let note = opencode_core::permission::engine::PermissionFeedback::parse(text)?;
        let check = reference_text_check(&self.loaded.paths)?;
        (check(text) && self.can_forward_verbatim(note.as_str())).then_some(note)
    }

    /// Handoff previews and forwarded prompts must be safe to display and
    /// persist verbatim. Fail closed when either secret store cannot be read.
    pub fn can_forward_verbatim(&self, text: &str) -> bool {
        let Some(secrets) = &self.env_secret_provider else {
            return false;
        };
        let Ok(redactor) = secrets.output_redactor(&[]) else {
            return false;
        };
        redactor.redact(text) == text
            && self
                .loaded
                .auth_store()
                .load()
                .is_ok_and(|saved| !saved.contains_saved_key(text))
            && secrets.resolve().is_ok_and(|values| {
                values
                    .values()
                    .all(|value| value.is_empty() || !text.contains(value.as_str()))
            })
    }

    fn tool_inventory(
        &self,
        classifier: Option<Arc<opencode_tools::classify::ClassifyTool>>,
        skills: Arc<LiveSkillTool>,
        policy: &dyn PermissionRequester,
        inventory: &McpToolInventory,
    ) -> Vec<Arc<dyn Tool>> {
        let mut tools: Vec<Arc<dyn Tool>> = self
            .tools
            .iter()
            .filter(|tool| !self.mcp_managed_tool_names.contains(tool.name()))
            .cloned()
            .collect();
        // Keep the original position when possible, including after an edit.
        // The first addition and final removal also take effect on this turn.
        let previous = tools.iter().position(|tool| tool.name() == SKILL_TOOL_NAME);
        if skills.available(policy) {
            if skills.has_remote() {
                if let (Some(read), Some(secrets)) = (
                    tools.iter_mut().find(|tool| tool.name() == "read"),
                    &self.env_secret_provider,
                ) {
                    *read = Arc::new(
                        workspace_read::WorkspaceRead::new(
                            self.repository.clone(),
                            Arc::clone(secrets),
                        )
                        .with_read_pages(self.read_pages.clone())
                        .with_skills(Arc::clone(&skills)),
                    );
                }
            }
            if let Some(index) = previous {
                tools[index] = skills
            } else {
                tools.push(skills)
            }
        } else if let Some(index) = previous {
            tools.remove(index);
        }
        tools.extend(mcp_guidance::tools(
            &self.mcp,
            inventory,
            &self.repository,
            policy,
        ));
        // Classifications are optional paid requests. Resolve the actual
        // foreground model before registering a tool, never a default model
        // chosen for a title, another chat, or a worker.
        if let Some(tool) = classifier {
            tools.push(tool);
        }
        // T107: scrub configured env-secret values from **every** tool result
        // (built-ins, skill, MCP, browser, question) before it reaches the
        // model. Resolution is per call, so rotations apply immediately. The
        // wrap is transparent: names, definitions, permissions, read-only
        // flags and affected paths are delegated unchanged.
        tools
            .into_iter()
            .map(|tool| self.redacted_tool(tool))
            .collect()
    }

    fn redacted_tool(&self, tool: Arc<dyn Tool>) -> Arc<dyn Tool> {
        let Some(provider) = &self.env_secret_provider else {
            return tool;
        };
        let repo = self.repository.clone();
        Arc::new(
            RedactingTool::new(tool, Arc::clone(provider)).with_output_handler(Arc::new(
                move |ctx, output| outputs::cache(&repo, ctx, output),
            )),
        )
    }

    /// Publish the `SessionCreated` event for an already-persisted session
    /// record. [`Runtime::create_session`] calls this after inserting the row.
    pub fn announce_session(&self, session: &SessionRecord) {
        self.events.publish(AgentEvent::SessionCreated {
            session_id: session.id,
            parent_id: session.parent_id,
            title: session.title.clone(),
            workspace_path: session.workspace_path.clone(),
            mode: session.mode,
            model_id: session.model_id.clone(),
            created_at: session.created_at,
        });
    }

    /// Resolve a new interactive chat, keeping the current model and any
    /// read-only restriction. Saved or expressly selected agents use their
    /// own paths. An already open window must not silently activate a changed
    /// definition, even if a replacement has the same name.
    pub fn fresh_chat_profile(
        &self,
        inherited: AgentMode,
    ) -> Result<(AgentMode, Option<String>), &'static str> {
        const CHANGED: &str = "The default agent changed. Reload the workspace and try again.";
        let Some((preferred, name)) = self.loaded.default_primary_agent() else {
            return Ok((inherited, None));
        };
        let mode = if inherited.is_read_only() {
            inherited
        } else {
            preferred
        };
        if name == "build" {
            return Ok((mode, None));
        }
        let paths = &self.loaded.paths;
        let current = opencode_integrations::config::load_config(paths).map_err(|_| CHANGED)?;
        let visible = crate::tui::state::agent_label_check(paths).ok_or(CHANGED)?;
        let selected = self.custom_primary_agent(name).ok_or(CHANGED)?;
        if current.default_agent != self.loaded.config.default_agent
            || !opencode_integrations::config::load_custom_agents(paths).is_ok_and(|definitions| {
                definitions.agents.get(name) == self.loaded.custom_agents.get(name)
            })
            || !visible(name)
            || selected
                .definition
                .model
                .as_deref()
                .is_some_and(|model| !visible(model))
        {
            return Err(CHANGED);
        }
        self.review_agent_model(name)?;
        Ok((mode, Some(name.to_owned())))
    }

    /// Create a session for the workspace, selected model and mode through
    /// `SqliteRepository::create_session`, then publish [`AgentEvent::SessionCreated`].
    ///
    /// Subscribe to [`Runtime::events`] before calling so the event is not
    /// missed.
    pub fn create_session(&self) -> Result<SessionRecord, RuntimeError> {
        self.create_session_with_title("")
    }

    /// Persist the requested title before publishing the first session event.
    pub(crate) fn create_session_with_title(
        &self,
        title: &str,
    ) -> Result<SessionRecord, RuntimeError> {
        self.create_session_with_agent(title, None)
    }

    /// Publish a fresh session only after the primary and title are committed
    /// together. A failed sidecar write must leave no row or creation event.
    pub(crate) fn create_session_with_agent(
        &self,
        title: &str,
        agent: Option<&str>,
    ) -> Result<SessionRecord, RuntimeError> {
        self.create_launch_session(title, agent, None)
    }

    /// A launch name is claimed only when committing a fresh chat. A
    /// concurrent creator must never receive this invocation's prompt.
    pub(crate) fn create_launch_session(
        &self,
        title: &str,
        agent: Option<&str>,
        name: Option<&opencode_storage::repository::SessionName>,
    ) -> Result<SessionRecord, RuntimeError> {
        let new_session = NewSession::new(self.workspace_key.clone(), self.model.id.clone())
            .with_mode(self.mode)
            .with_title(title);
        let session = match name {
            Some(name) => self
                .repository
                .create_named_session(&new_session, agent, name)?,
            None => self
                .repository
                .create_session_with_settings(&new_session, agent, None)?,
        };
        self.announce_session(&session);
        Ok(session)
    }

    /// Build an [`AgentRunner`] bound to `session` with every runtime piece:
    /// selected provider/model, system prompt, tools (built-ins + MCP), the
    /// explore [`SubagentConfig`], workspace, max steps / compaction threshold
    /// from config, snapshots, tracker, LSP, the denial-recording permission
    /// requester and the shared [`Runtime::events`] bus.
    ///
    /// The Explore child runs on [`Runtime::explore_model`] with the core
    /// concise read-only prompt optimized for that model id (rather than the
    /// main [`Runtime::system_prompt`]), so a separate explore model gets its
    /// own model-specific addenda while non-Muse explore models keep the
    /// default prompt unchanged. The write-capable General child (`subagent`
    /// tool `agent: "general"`) likewise runs on [`Runtime::general_model`]
    /// with the concise general prompt optimized for its model id (T47).
    ///
    /// The runner's mode is `session.mode`; use [`AgentRunner::set_mode`] to
    /// switch modes live. Each runner gets its own cancellation token (use
    /// [`AgentRunner::cancel`] or [`spawn_ctrl_c_canceller`]).
    pub fn runner_for(&self, session: &SessionRecord) -> AgentRunner {
        self.runner_for_agent(session, None)
    }

    /// Use one resolution path for the chat header, approval preview and
    /// actual request. An explicit default on a chat omits effort even when
    /// another chat has since changed the global preference.
    pub fn chat_effort(
        &self,
        session: Option<&SessionRecord>,
        agent: &str,
        model: &ModelSpec,
    ) -> Option<ReasoningEffort> {
        let fallback = self
            .reasoning_effort
            .or(self.loaded.config.reasoning_effort);
        let selected = if self.explicit_variant || self.loaded.config.project_effort {
            fallback
        } else {
            session
                .filter(|session| {
                    session.parent_id.is_none() && session.workspace_path == self.workspace_key
                })
                .and_then(|session| {
                    self.repository
                        .session_effort(session, agent, &model.id)
                        .unwrap_or_else(|_| {
                            // A damaged choice must not silently pick up a
                            // potentially costlier preference from another chat.
                            tracing::warn!("Could not read this chat's reasoning effort. Using the provider default.");
                            Some(None)
                        })
                })
                // A per-chat choice wins over the agent default, which in
                // turn overrides the global preference. #default is explicit.
                .or_else(|| self.agent_variant(agent, model).map(|v| v.0))
                .unwrap_or(fallback)
        };
        selected.filter(|effort| model.reasoning_efforts().contains(effort))
    }

    /// T65: custom primary agents selectable as the main chat agent, in
    /// deterministic name order (`mode: primary` and `mode: all`; `subagent`
    /// definitions are excluded).
    pub fn primary_agents(&self) -> Vec<&ResolvedCustomAgent> {
        self.custom_agents
            .iter()
            .filter(|custom| custom.is_primary_selectable())
            .collect()
    }

    pub(crate) fn primary_models(&self) -> PrimaryModels<'_> {
        PrimaryModels {
            loaded: &self.loaded,
            selected: &self.model,
            custom_agents: &self.custom_agents,
        }
    }

    /// T65: resolve a custom **primary** agent by id. `None` for unknown names
    /// and for subagent-only definitions (`mode: subagent`).
    pub fn custom_primary_agent(&self, name: &str) -> Option<&ResolvedCustomAgent> {
        self.primary_models().custom_primary_agent(name)
    }

    /// T65: effective chat model for a selected agent id: the custom primary's
    /// resolved model override (or its Automatic fallback) when selectable,
    /// otherwise the runtime's selected chat model (Build).
    pub fn effective_model_for_agent(&self, agent: &str) -> ModelSpec {
        self.primary_models()
            .effective_model_for_agent(agent)
            .clone()
    }

    /// Consult the same endpoint and model checks used on the wire.
    pub fn supports_native_compaction(&self, model: &ModelSpec) -> bool {
        self.loaded
            .catalog
            .provider(&model.provider)
            .is_some_and(|provider| {
                opencode_providers::supports_native_compaction(provider, &model.id)
            })
    }

    /// Check the exact direct route before offering paid priority.
    pub fn supports_fast_model(&self, model: &ModelSpec) -> bool {
        self.primary_models().supports_fast_model(model)
    }

    /// Require the exact selected primary and any model declared by that
    /// primary. Ordinary turns can fall back to Build or Automatic, but
    /// those substitutions must never receive a premium request.
    pub fn exact_primary_model(&self, agent: &str) -> Option<&ModelSpec> {
        self.primary_models().exact_primary_model(agent)
    }

    /// Check the model of a resolved primary or child role without connecting
    /// to a provider. Call only when the agent owns the choice. An explicit
    /// command model has its own admission check and takes precedence.
    pub fn review_agent_model(&self, agent: &str) -> Result<AgentModelReview, &'static str> {
        const CHANGED: &str = "The selected agent changed. Reload the project and retry.";
        let (declared, wired, definition) = match agent {
            "build" => (None, &self.model, None),
            "explore" => (
                self.loaded.config.agents.explore.as_deref(),
                &self.explore_model,
                None,
            ),
            "general" => (
                self.loaded.config.agents.general.as_deref(),
                &self.general_model,
                None,
            ),
            name => {
                let custom = self
                    .custom_agents
                    .iter()
                    .find(|agent| agent.definition.name == name)
                    .ok_or(CHANGED)?;
                let definition = &custom.definition;
                if self.loaded.custom_agents.get(name) != Some(definition) {
                    return Err(CHANGED);
                }
                (definition.model.as_deref(), &custom.model, Some(definition))
            }
        };
        let (route, fallback) =
            match declared_override(&self.loaded, declared, definition.is_some())? {
                PrimaryOverride::Automatic => (None, false),
                PrimaryOverride::Unavailable(_) => (None, true),
                PrimaryOverride::Selected(route, _) => {
                    // Wired models can carry extra capabilities. Compare the
                    // route here and retain the authoritative catalog entry.
                    let fallback =
                        wired.id != route.model.id || wired.provider != route.provider.id;
                    (
                        Some(Box::new((route.model.clone(), route.provider.clone()))),
                        fallback,
                    )
                }
            };
        if (route.is_none() || fallback)
            && (wired.id != self.model.id || wired.provider != self.model.provider)
        {
            return Err(CHANGED);
        }
        Ok(AgentModelReview {
            agent: agent.to_owned(),
            definition: definition.map(|entry| Box::new(entry.clone())),
            declared: declared.map(str::to_owned),
            route,
            fallback,
        })
    }

    /// T85: build the permission requester for one custom agent definition.
    ///
    /// * No effective rules (missing/empty `permission`, or a project map whose
    ///   `allow` entries were all dropped) → the runtime's base requester,
    ///   exactly as before T85.
    /// * Otherwise → the shared [`Runtime::permission_engine`] wrapped with the
    ///   agent's [`AgentPermissionPolicy`] and the same denial tracker as the
    ///   base requester. Agent `ask` outcomes are prompted through the shared
    ///   engine (same FIFO queue, events and `AllowAlways` hook); agent
    ///   `deny`/`allow` outcomes resolve without a prompt. Project policies are
    ///   narrowing only.
    ///
    /// The requester is always built from the base engine, never from another
    /// agent-aware requester, so a custom subagent applies its own map rather
    /// than its parent primary's.
    fn agent_permission_requester(
        &self,
        definition: &CustomAgentDefinition,
    ) -> Arc<dyn PermissionRequester> {
        if definition.permissions.is_empty() {
            return Arc::clone(&self.permission_requester);
        }
        match Self::agent_policy(definition) {
            Ok(policy) => Arc::new(DenialRecordingRequester {
                inner: Arc::new(AgentPermissionRequester::new(
                    Arc::clone(&self.permission_engine),
                    policy,
                )),
                tracker: self.permission_tracker.clone(),
            }),
            Err(error) => {
                // The loader validates every pattern before a definition is
                // accepted; this is only reachable for hand-built definitions.
                // Fall back to the base engine rather than panicking.
                tracing::warn!(
                    agent = %definition.name,
                    %error,
                    "could not compile custom agent permission rules; using the base permission engine"
                );
                Arc::clone(&self.permission_requester)
            }
        }
    }

    /// T65: build the main-chat runner for `session` and an optional custom
    /// **primary** agent id (`None`, `"build"` or an unknown id = Build).
    ///
    /// A custom primary keeps the whole runtime wiring (Explore/General/custom
    /// subagents, compaction, titling, permissions, snapshots, access modes,
    /// LSP, MCP) and changes only the main turn:
    ///
    /// * **prompt** — the model-optimized base prompt (`loaded.system_prompt` +
    ///   model addenda), the skills listing, the MCP instructions section, the
    ///   custom prompt body **before** the layered `AGENTS.md` instructions
    ///   (project instructions always stay last), matching the documented
    ///   composition order;
    /// * **provider/model/temperature/steps** — the definition's resolved
    ///   model override (Automatic fallback already resolved at [`Runtime::build`])
    ///   and optional temperature / step budget;
    /// * **tools** — the definition's `tools` policy applied on top of the
    ///   runtime's live main toolset (built-ins, skills, MCP, browser,
    ///   question); it can only remove tools, never add one. `subagent` is
    ///   available unless the policy restricts it, and is auto-registered with
    ///   the same Explore/General/custom wiring as Build;
    /// * **permissions (T85)** — a custom primary's `permission` map is applied
    ///   on top of the shared engine through a per-runner requester: a global
    ///   agent map may allow/ask/deny for targets it matches, a project agent
    ///   map can only narrow (`allow` entries are dropped), and no matching
    ///   rule falls back to the base engine unchanged. Denials still reach the
    ///   shared tracker and prompts still use the shared FIFO queue/events.
    ///   Build (`None`/`"build"`/unknown) keeps the base requester.
    ///
    /// `runner_for` is the Build shortcut (`runner_for_agent(session, None)`).
    pub fn runner_for_agent(&self, session: &SessionRecord, agent: Option<&str>) -> AgentRunner {
        self.runner_for_agent_with_model(session, agent, false)
    }

    /// T91: like [`Self::runner_for_agent`], but when `force_runtime_model` is
    /// true the runtime's selected provider/model wins over a custom primary's
    /// own `model` override. Used for a custom command's per-invocation
    /// `model:` override: the desktop builds this turn's runtime on the
    /// command's catalog model and then forces that model for the agent.
    pub fn runner_for_agent_with_model(
        &self,
        session: &SessionRecord,
        agent: Option<&str>,
        force_runtime_model: bool,
    ) -> AgentRunner {
        let runtime_override =
            force_runtime_model.then(|| (Arc::clone(&self.provider), self.model.clone()));
        let runner = self.runner_for_agent_inner(session, agent, runtime_override);
        // The desktop represents the default primary as "build", while
        // persisted session selections use None. Unknown names remain invalid.
        let selected = agent.filter(|name| *name != "build");
        if !force_runtime_model
            && self.permission_engine.mode() == PermissionMode::Interactive
            && session.parent_id.is_none()
            && selected.is_none_or(|name| self.custom_primary_agent(name).is_some())
        {
            self.terminal_routes
                .register(session, selected, runner.config());
        }
        runner
    }

    /// T98: build a per-invocation main-chat runner for a typed custom command.
    ///
    /// `agent` is the resolved primary agent for this turn (`None` = Build,
    /// `Some(name)` = a loaded custom primary; callers resolve `plan` into the
    /// effective [`AgentMode::Plan`] session copy and reject subagent-only
    /// names first). `model` is the command's catalog `model:` override: when
    /// present it is resolved against the loaded catalog (unknown ids are a
    /// clean error before any turn starts) and **wins over the custom agent's
    /// own model override** and the session's runtime model, while the agent
    /// keeps its prompt, tools, temperature, step budget and T85 permission
    /// map. The session row, sidecar, runtime model and event bus are never
    /// mutated, so the override applies to this turn only.
    pub fn runner_for_command(
        &self,
        session: &SessionRecord,
        agent: Option<&str>,
        model: Option<&str>,
    ) -> Result<AgentRunner, String> {
        let Some(id) = model.map(str::trim).filter(|value| !value.is_empty()) else {
            return Ok(self.runner_for_agent_inner(session, agent, None));
        };
        let (provider, choice) = self.resolve_command_model_wiring(id)?;
        let runner =
            self.runner_for_agent_inner(session, agent, Some((provider, choice.model.clone())));
        Ok(CommandModel::apply(Some(&choice), runner))
    }

    /// T98: resolve a command `model:` override to its provider adapter and
    /// catalog entry. Reuses the runtime's main provider when the model lives
    /// on the same provider; otherwise resolves that provider's own API key and
    /// builds a dedicated adapter. Unknown model ids and providers without a
    /// key are clean errors (the command never silently runs on another model).
    fn resolve_command_model_wiring(
        &self,
        model_id: &str,
    ) -> Result<(Arc<dyn Provider>, CommandModel), String> {
        let choice = self.command_model(model_id).map_err(|error| match error {
            // An override on another provider would load a fresh credential.
            // Keep the provider reload guidance even if selector validation
            // catches the change before that second check runs.
            CommandModelError::Changed
                if model_choice::catalog_match(&self.loaded.catalog.models, model_id)
                    .is_ok_and(|(model, _)| model.provider != self.model.provider) =>
            {
                live_provider::STALE.to_owned()
            }
            CommandModelError::Catalog(ConfigError::AmbiguousModel | ConfigError::AmbiguousProvider) =>
                "Duplicate model or provider IDs. Check the command model and reload.".to_owned(),
            CommandModelError::Catalog(_) => format!(
                "Model `{model_id}` is not in the current catalog — choose a catalog model or leave the command's model empty."
            ),
            other => other.to_string(),
        })?;
        let resolved = opencode_integrations::config::ResolvedModel {
            model: &choice.model,
            provider: &choice.provider,
        };
        let provider = if resolved.provider.id == self.model.provider {
            // command_model already verified the full route against the live catalog.
            Arc::clone(&self.provider)
        } else {
            let key = live_provider::key(
                &self.loaded.paths,
                self.loaded.config.permission_rules(),
                resolved.provider,
                resolved.model,
                |_| true,
                || {
                    self.loaded
                        .resolve_api_key_for_provider(&resolved.provider.id)
                },
            )
            .map_err(|error| match error {
                live_provider::KeyError::Stale => live_provider::STALE.to_owned(),
                live_provider::KeyError::Unavailable(error) => format!(
                    "Model `{model_id}` uses provider `{}`, which is unavailable: {error}",
                    resolved.provider.id
                ),
            })?;
            build_provider(
                resolved.provider,
                &key,
                &ProviderWorkspace::active(&self.workspace_root, &self.repository),
                ProviderPreferences::from_loaded(&self.loaded),
            )
        };
        Ok((provider, choice))
    }

    fn agent_policy(
        definition: &CustomAgentDefinition,
    ) -> Result<AgentPermissionPolicy, PermissionError> {
        let scope = match definition.scope {
            ConfigScope::Global => PermissionScope::Global,
            ConfigScope::Project => PermissionScope::Project,
        };
        AgentPermissionPolicy::new(scope, definition.permissions.clone())
    }

    fn only_project_read_denial(rules: &[PermissionRule]) -> bool {
        let mut denied = rules.iter().filter(|rule| {
            rule.action == PermissionAction::Read && rule.effect == PermissionEffect::Deny
        });
        denied
            .next()
            .is_some_and(|rule| rule.scope == PermissionScope::Project && rule.pattern == "*")
            && denied.next().is_none()
    }

    fn saved_reads(repo: &SqliteRepository, key: &str) -> Option<Vec<ApprovalRecord>> {
        let mut rows = repo.list_approvals(key).ok()?;
        rows.retain(|rule| rule.action == PermissionAction::Read);
        Some(rows)
    }

    // An additional veto, never an alternative source of permission. In
    // particular, a new grant in another window cannot widen this runner.
    fn saved_instruction_policy(
        root: &Path,
        events: &EventBus,
        mode: PermissionMode,
        permissions: &[PermissionRule],
        rows: &[ApprovalRecord],
    ) -> Option<impl Fn(&Path, &Path) -> PermissionEffect> {
        use opencode_tools::path_guard::DenyFilter;
        let action = PermissionAction::Read;
        let rules = permissions
            .iter()
            .cloned()
            .chain(rows.iter().map(ApprovalRecord::to_rule));
        let saved = Arc::new(PermissionEngine::new(events.clone(), rules, mode).ok()?);
        let filter = DenyFilter::for_workspace(saved.clone(), action, root).ok()?;
        Some(move |logical: &Path, physical: &Path| {
            if filter.selection_blocked(logical, physical) {
                return PermissionEffect::Deny;
            }
            let mut result = PermissionEffect::Allow;
            for path in [logical, physical] {
                match saved.evaluate(action, &opencode_core::normalize_path(path)) {
                    PermissionEffect::Allow => {}
                    PermissionEffect::Ask => result = PermissionEffect::Ask,
                    PermissionEffect::Deny => return PermissionEffect::Deny,
                }
            }
            result
        })
    }

    // Only an explicit read grant for the actual target may supply new
    // bytes. A custom primary can narrow it but cannot grant a new read.
    fn instruction_policy(
        &self,
        primary: Option<&ResolvedCustomAgent>,
        config: &AgentRunnerConfig,
    ) -> impl Fn(&Path, &Path) -> PermissionEffect + Send + Sync + 'static {
        use opencode_tools::path_guard::DenyFilter;
        let custom = primary
            .map(|entry| Self::agent_policy(&entry.definition))
            .transpose();
        let allow_reads = config.model.supports_tools != Some(false)
            && config.tools.iter().any(|tool| tool.name() == "read");
        let engine = Arc::clone(&self.permission_engine);
        let base = Arc::clone(&self.permission_requester);
        let effective = Arc::clone(&config.permission_requester);
        let root = self.workspace_root.clone();
        // A project can disable the read tool for the whole chat. That
        // does not undo the configuration already loaded at startup.
        // Any further veto (including a specific path or live change)
        // must still exclude even the startup copy.
        let startup_only = primary.is_none()
            && Arc::ptr_eq(&base, &effective)
            && Self::only_project_read_denial(self.loaded.config.permission_rules());
        move |logical, physical| {
            let action = PermissionAction::Read;
            let Ok(policy) = &custom else {
                return PermissionEffect::Deny;
            };
            if startup_only && Self::only_project_read_denial(&engine.rules()) {
                // Ask reuses the pinned, unchanged source. It cannot
                // read new bytes, a replacement or a fallback file.
                return PermissionEffect::Ask;
            }
            for requester in [&base, &effective] {
                let Ok(filter) = DenyFilter::for_workspace(Arc::clone(requester), action, &root)
                else {
                    return PermissionEffect::Deny;
                };
                if filter.selection_blocked(logical, physical) {
                    return PermissionEffect::Deny;
                }
            }
            let mut permitted = allow_reads;
            for path in [logical, physical] {
                let target = opencode_core::normalize_path(path);
                let local = policy
                    .as_ref()
                    .and_then(|rules| rules.evaluate(action, &target));
                match (engine.evaluate(action, &target), local) {
                    (PermissionEffect::Deny, _) | (_, Some(PermissionEffect::Deny)) => {
                        return PermissionEffect::Deny
                    }
                    (PermissionEffect::Ask, _) | (_, Some(PermissionEffect::Ask)) => {
                        permitted = false
                    }
                    _ => {}
                }
            }
            if permitted {
                PermissionEffect::Allow
            } else {
                PermissionEffect::Ask
            }
        }
    }

    fn directory_source(
        &self,
        session: &SessionRecord,
        primary: Option<&ResolvedCustomAgent>,
        config: &AgentRunnerConfig,
    ) -> impl Fn(&Path) -> Option<String> + Send + Sync + 'static {
        let root = self.workspace_root.clone();
        use opencode_integrations::config::{load_config, load_custom_agents};
        let instructions = self.loaded.directory_instructions(&root);
        let policy = self.instruction_policy(primary, config);
        let paths = self.loaded.paths.clone();
        let permissions = self.loaded.config.permissions.clone();
        let agent = primary.map(|entry| entry.definition.clone());
        let mode = self.permission_engine.mode();
        let events = self.events.clone();
        let id = session.id;
        let created = session.created_at;
        let repo = self.repository.clone();
        let key = self.workspace_key.clone();
        let launch = config.working_dir.clone();
        let secrets = self.env_secret_provider.clone();
        move |folder| {
            // Directory guidance is optional. A stale owner, agent or
            // read policy means skip the file without prompting.
            let current = || {
                let rows = repo.unarchived_session_owners(&[id], false).ok()?;
                let [(owner, path, stamp)] = rows.as_slice() else {
                    return None;
                };
                if *owner != id
                    || path != &key
                    || *stamp != created
                    || cd::current(&repo, id, &root, &launch).ok()? != folder
                    || load_config(&paths).ok()?.permissions != permissions
                {
                    return None;
                }
                if let Some(expected) = &agent {
                    let custom = load_custom_agents(&paths).ok()?;
                    if custom.agents.get(&expected.name) != Some(expected) {
                        return None;
                    }
                }
                Self::saved_reads(&repo, &key)
            };
            let before = current()?;
            let saved =
                Self::saved_instruction_policy(&root, &events, mode, &permissions, &before)?;
            let text = instructions(folder, &|logical, physical| {
                if saved(logical, physical) != PermissionEffect::Allow {
                    return PermissionEffect::Deny;
                }
                policy(logical, physical)
            })?;
            let redactor = secrets.as_ref()?.output_redactor(&[]).ok()?;
            (before == current()?).then(|| redactor.redact(&text))
        }
    }

    fn instruction_source(
        &self,
        session: &SessionRecord,
        primary: Option<&ResolvedCustomAgent>,
        config: &AgentRunnerConfig,
        prefix: String,
    ) -> impl Fn() -> Option<String> + Send + Sync + 'static {
        let root = self.workspace_root.clone();
        let instructions = self.loaded.root_instructions(&root);
        let policy = self.instruction_policy(primary, config);
        let permissions = self.loaded.config.permissions.clone();
        let mode = self.permission_engine.mode();
        let events = self.events.clone();
        let repository = self.repository.clone();
        let key = self.workspace_key.clone();
        let id = session.id;
        let created = session.created_at;
        move || {
            let current = || {
                let row = repository.get_session(id).ok()??;
                if row.parent_id.is_some() || row.workspace_path != key || row.created_at != created
                {
                    return None;
                }
                Self::saved_reads(&repository, &key)
            };
            let before = current()?;
            // Existing grants are already checked live by the active engine.
            // A newly saved Ask or Deny can be absent from that engine.
            let text = if before
                .iter()
                .all(|row| row.effect == PermissionEffect::Allow)
            {
                instructions(&policy)?
            } else {
                let saved =
                    Self::saved_instruction_policy(&root, &events, mode, &permissions, &before)?;
                // Only the original blanket project denial can retain the
                // pinned startup text. A later denial always overrides it.
                let startup_only = Self::only_project_read_denial(&permissions)
                    && before
                        .iter()
                        .all(|row| row.effect != PermissionEffect::Deny);
                instructions(&|logical, physical| {
                    use PermissionEffect::{Allow, Ask, Deny};
                    let active = policy(logical, physical);
                    if startup_only && active == Ask {
                        return Ask;
                    }
                    match (active, saved(logical, physical)) {
                        (Deny, _) | (_, Deny) => Deny,
                        (Allow, Allow) => Allow,
                        _ => Ask,
                    }
                })?
            };
            (before == current()?).then(|| compose_system_prompt(&prefix, &text))
        }
    }

    /// The shared body of [`Self::runner_for_agent`],
    /// [`Self::runner_for_agent_with_model`] and [`Self::runner_for_command`].
    /// `runtime_override` forces the effective provider/model for this runner
    /// (the command's catalog model or the runtime's selected model) while
    /// keeping the selected primary agent's prompt, tools, temperature, steps
    /// and permission map.
    fn runner_for_agent_inner(
        &self,
        session: &SessionRecord,
        agent: Option<&str>,
        runtime_override: Option<(Arc<dyn Provider>, ModelSpec)>,
    ) -> AgentRunner {
        let primary = agent.and_then(|name| self.custom_primary_agent(name));
        let permission_requester = match primary {
            Some(primary) => self.agent_permission_requester(&primary.definition),
            None => Arc::clone(&self.permission_requester),
        };
        // A caller reopening a child may have omitted its parent. Recover
        // only this downgrade on an otherwise matching row. Never promote a
        // child to a primary, change its parent or adopt a new workspace.
        let stored = self
            .repository
            .get_session(session.id)
            .ok()
            .flatten()
            .filter(|row| {
                row.created_at == session.created_at
                    && session.workspace_path == self.workspace_key
                    && row.workspace_path == self.workspace_key
            });
        let session = stored
            .as_ref()
            .filter(|row| {
                session.parent_id.is_none()
                    && row.parent_id.is_some()
                    && row.model_id == session.model_id
                    && row.mode == session.mode
            })
            .unwrap_or(session);
        let store = self.change_store(session, primary, Arc::clone(&permission_requester));
        let inventory = self.mcp.tool_inventory(self.mcp_form_handler.as_ref());
        let denied_mcp = mcp_guidance::denied(&inventory, permission_requester.as_ref())
            .into_iter()
            .map(str::to_owned)
            .collect();
        let primary_chat = runtime_override.is_none().then_some(session);
        let effort_owner = if runtime_override.is_some() {
            "build"
        } else {
            agent.unwrap_or("build")
        };
        let active = runtime_override
            .as_ref()
            .map(|(_, model)| model)
            .or_else(|| primary.map(|entry| &entry.model))
            .unwrap_or(&self.model);
        // A copied or stale SessionRecord must not promote a worker. Verify
        // ownership against the local row before adding primary-only tools.
        let root_mode = stored
            .as_ref()
            .filter(|row| session.parent_id.is_none() && row.parent_id.is_none())
            .map(|row| row.mode);
        let skills = self.turn_skills();
        let classifier = root_mode
            .and_then(|_| decisions::tool(&self.loaded, active, &self.repository, session));
        let mut live_tools = self.tool_inventory(
            classifier.clone(),
            Arc::clone(&skills),
            permission_requester.as_ref(),
            &inventory,
        );
        if root_mode.is_none() {
            live_tools.retain(|tool| !AgentRunner::reserved_worker_tool(tool.as_ref()));
        }
        let skill_section = |tools: &[Arc<dyn Tool>], model: &ModelSpec| {
            if model.supports_tools == Some(false) {
                None
            } else if tools.iter().any(|t| t.name() == SKILL_TOOL_NAME) {
                skills.section(permission_requester.as_ref())
            } else if root_mode.is_some()
                && primary.is_some_and(|profile| {
                    let policy = &profile.definition.tools;
                    matches!(policy, CustomAgentToolPolicy::Allow(_))
                        && primary_allows_subagent(policy)
                })
            {
                // An allowlisted coordinator retains the project index for
                // recognizing mentions in its brief. An explicit disable or
                // a profile without delegation gets no such metadata.
                skills.mentions(permission_requester.as_ref())
            } else {
                None
            }
        };
        if self.loaded.config.terminal_session_control
            && root_mode == Some(AgentMode::Build)
            && session.mode == AgentMode::Build
            && agent.is_none()
            && runtime_override.is_none()
        {
            if let Some(tool) = &self.terminal_session_tool {
                live_tools.push(Arc::clone(tool));
            }
        }
        let section = |tools: &[Arc<dyn Tool>], model: &ModelSpec| {
            mcp_guidance::section(
                &inventory,
                model,
                tools,
                session.mode,
                permission_requester.as_ref(),
            )
        };
        let snapshots = self.runner_snapshots();
        let file_tracker: Arc<dyn FileTracker> =
            Arc::new(self.file_tracker.for_session(session.id));
        let lsp_client: Arc<dyn LspClient> = self.lsp.clone();
        // T65: resolve the main-turn overrides for a custom primary agent. Build
        // keeps the runtime's selected provider/model/prompt/tools untouched.
        let (
            provider,
            model,
            temperature,
            max_steps_per_turn,
            tools,
            subagent_tool_enabled,
            prefix,
        ) = match primary {
            Some(primary) => {
                let tools = filter_primary_tools(&live_tools, &primary.definition.tools);
                // T91/T98: a command `model:` override (or the runtime's forced
                // model) wins over the custom primary's own model, while the
                // agent keeps its prompt, tools, temperature, steps and
                // permission map. The base prompt is optimized for the
                // effective model.
                let (provider, model) = match runtime_override {
                    Some(override_wiring) => override_wiring,
                    None => (Arc::clone(&primary.provider), primary.model.clone()),
                };
                let system_prompt = self.primary_prompt_before_instructions(
                    primary,
                    section(&tools, &model).as_deref(),
                    &model,
                    skill_section(&tools, &model).as_deref(),
                );
                (
                    provider,
                    model,
                    primary.definition.temperature,
                    primary
                        .definition
                        .max_steps_per_turn
                        .unwrap_or(self.loaded.config.max_steps_per_turn),
                    tools,
                    primary_allows_subagent(&primary.definition.tools),
                    system_prompt,
                )
            }
            None => {
                let (provider, model) = match runtime_override {
                    Some(override_wiring) => override_wiring,
                    None => (Arc::clone(&self.provider), self.model.clone()),
                };
                // T98: a command `model:` override on a Build turn keeps the
                // Build prompt composition (skills, background shells, MCP and
                // AGENTS.md) but optimizes the base prompt for the effective
                // model; the session runtime model is unchanged.
                let system_prompt = self.main_prompt_before_instructions(
                    section(&live_tools, &model).as_deref(),
                    &model,
                    skill_section(&live_tools, &model).as_deref(),
                );
                (
                    provider,
                    model,
                    None,
                    self.loaded.config.max_steps_per_turn,
                    live_tools,
                    true,
                    system_prompt,
                )
            }
        };
        // A reasoning variant selected for the chat model must not leak to a
        // custom primary whose model override does not support it.
        let reasoning_effort = self
            .chat_effort(primary_chat, effort_owner, &model)
            .filter(|effort| *effort != ReasoningEffort::Persistent || session.parent_id.is_none());
        // Follow-through belongs to the user's primary session. A worker's
        // scope and budget are set by its own task.
        let child_effort = self
            .chat_effort(None, "build", &model)
            .filter(|effort| *effort != ReasoningEffort::Persistent);
        // Both the initial request and refreshed turns compose the same
        // primary prefix. Do not copy this notice into a child or the saved
        // transcript, or send the identity of the source to a provider.
        let prefix = if root_mode.is_some()
            && self
                .repository
                .has_inherited_history(session)
                .unwrap_or(false)
        {
            const FORK_CONTEXT: &str = "This chat began with a copy of another conversation. \
                Subagents, background commands and commitments from before the fork belong to the source chat. \
                Treat their copied messages as history. Do not wait for those jobs here, repeat them automatically or claim their results. \
                Files and external services may still be shared. Check their current state before continuing overlapping work. \
                Proceed normally with independent requests.";
            compose_system_prompt(&prefix, FORK_CONTEXT)
        } else {
            prefix
        };
        let system_prompt = compose_system_prompt(&prefix, &self.loaded.instructions.text);
        // Built-in workers inherit the parent's tool list. Keep separate
        // sections for read-only and full workers, including model overrides.
        let explore_mcp =
            inventory.instructions_for(&tools, AgentMode::Explore, permission_requester.as_ref());
        let general_mcp =
            inventory.instructions_for(&tools, AgentMode::Build, permission_requester.as_ref());
        let mut worker_prompts = child_models::WorkerPrompts::new(explore_mcp, general_mcp);
        let mut config = AgentRunnerConfig::new(session.id, provider, model, system_prompt, store)
            .with_tools(tools)
            .with_workspace(self.workspace_root.clone(), self.workspace_root.clone())
            .with_mode(session.mode)
            .with_temperature(temperature)
            .with_reasoning_effort(child_effort)
            .with_max_steps_per_turn(max_steps_per_turn)
            .with_events(self.events.clone())
            .with_file_tracker(file_tracker)
            .with_snapshots(snapshots)
            .with_lsp_client(Some(lsp_client))
            .with_permission_requester(permission_requester)
            .with_tool_output_dir(Some(self.tool_output_dir.clone()))
            .with_compaction_threshold(self.loaded.config.compaction_threshold)
            .with_auto_compaction(self.loaded.config.auto_compaction)
            .with_subagent(
                SubagentConfig::new(
                    Arc::clone(&self.explore_provider),
                    self.explore_model.clone(),
                )
                .with_system_prompt(child_models::worker_prompt(
                    DEFAULT_EXPLORE_SYSTEM_PROMPT,
                    &self.explore_model,
                    worker_prompts.explore.as_deref(),
                )),
            )
            // T47: the write-capable General child gets its own provider/model and
            // the concise general prompt optimized for that model id, exactly like
            // Explore above. General never affects main, compaction or titling.
            .with_general_subagent(
                SubagentConfig::new(
                    Arc::clone(&self.general_provider),
                    self.general_model.clone(),
                )
                .with_system_prompt(child_models::worker_prompt(
                    DEFAULT_GENERAL_SYSTEM_PROMPT,
                    &self.general_model,
                    worker_prompts.general.as_deref(),
                )),
            );
        // T52: custom subagents use their loaded prompt body verbatim, the
        // resolved provider/model (definition `model` override or Automatic)
        // and the definition's tool/temperature/step policy. The body is not
        // model-optimized: a custom prompt is user-authored and sent as written.
        if !self.custom_agents.is_empty() {
            let custom =
                self.custom_subagent_configs(&inventory, &config.tools, &mut worker_prompts);
            config = config.with_custom_subagents(custom);
        }
        // T65: a custom primary whose `tools` policy excludes `subagent` must
        // not get the auto-registered tool, while Explore/General/custom child
        // wiring and compaction/titling stay exactly as wired above.
        let subagent_tool_enabled = subagent_tool_enabled && root_mode.is_some();
        config = config.with_subagent_tool_enabled(subagent_tool_enabled);
        let depth = if subagent_tool_enabled
            && root_mode == Some(AgentMode::Build)
            && session.mode == AgentMode::Build
            && primary.is_none()
            && matches!(agent, None | Some("build"))
        {
            self.loaded.config.subagent_depth
        } else {
            1
        };
        // A dedicated title model overrides only the detached titler; the main
        // chat turn, compaction and Explore subagents keep their own wiring.
        if let Some((provider, model)) = &self.title_generation {
            config = config.with_title_model(Arc::clone(provider), model.clone());
        }
        let cwd_repository = self.repository.clone();
        let models = Arc::new(child_models::CatalogModels::new(
            self,
            &config,
            worker_prompts,
        ));
        // Use the same exact routes as delegation, but advertise paid
        // decisions only if this primary actually has the classify tool.
        if root_mode.is_some()
            && !config
                .tools
                .iter()
                .any(|t| t.name() == model_directory::NAME)
        {
            let classify =
                classifier.filter(|_| config.tools.iter().any(|t| t.name() == "classify"));
            let lookup = model_directory::tool(Arc::clone(&models), classify);
            if primary.is_none_or(|p| {
                !filter_primary_tools(std::slice::from_ref(&lookup), &p.definition.tools).is_empty()
            }) {
                config.tools.push(self.redacted_tool(lookup));
            }
        }
        let explicit_skills = root_mode.is_some()
            && primary_chat.is_some()
            && config
                .tools
                .iter()
                .any(|tool| tool.name() == SKILL_TOOL_NAME);
        let mention_policy = config.permission_requester.clone();
        let source = root_mode.map(|_| {
            (
                self.instruction_source(session, primary, &config, prefix),
                self.directory_source(session, primary, &config),
            )
        });
        let runner = AgentRunner::new_with_children_and_compaction(
            config,
            Arc::new(self.repository.clone()),
            models,
            || Arc::new(InMemoryFileTracker::new()),
            self.compaction_options(),
        )
        .with_skill_mentions(move |text| {
            if explicit_skills {
                skills.mentioned(text, mention_policy.as_ref())
            } else {
                Vec::new()
            }
        })
        .with_denied_mcp_names(denied_mcp)
        .with_primary_mode_hint(root_mode.is_some())
        .with_context_estimates(self.context_estimates && root_mode.is_some())
        .with_primary_effort(reasoning_effort)
        .with_background_compaction(
            self.temporary.is_none() && self.loaded.config.background_compaction,
        )
        .with_subagent_depth(depth)
        .with_reserved_final_step()
        .with_task_guard(self.task_guard())
        .with_working_directory(Arc::new(move |id, root, launch| {
            cd::current(&cwd_repository, id, root, launch)
        }));
        let runner = match source {
            Some((source, directory)) => runner
                .with_turn_system_prompt(source)
                .with_directory_guidance(directory),
            None => runner,
        };
        if self.temporary.is_some() {
            runner.with_one_shot_titles()
        } else {
            runner
        }
    }

    /// T65: compose the system prompt for a custom **primary** main-chat turn.
    ///
    /// Order (documented in the README): model-optimized base prompt + model
    /// addenda → skills listing → background-shell guidance → MCP instructions
    /// section → custom agent prompt body → layered `AGENTS.md` instructions.
    /// Project instructions always stay last and nothing from the default
    /// composition (skills, background shells, MCP, model addenda) is lost.
    fn primary_prompt_before_instructions(
        &self,
        primary: &ResolvedCustomAgent,
        mcp_section: Option<&str>,
        model: &ModelSpec,
        skills: Option<&str>,
    ) -> String {
        let with_mcp = self.main_prompt_before_instructions(mcp_section, model, skills);
        // The custom body goes after skills/background/MCP and **before** the
        // layered AGENTS.md instructions (which always stay last).
        compose_system_prompt(&with_mcp, &primary.definition.body)
    }

    /// T98: compose the main-chat system prompt for an arbitrary effective
    /// model id: model-optimized base prompt + model addenda → skills listing →
    /// background-shell guidance → MCP instructions section → layered
    /// `AGENTS.md` instructions (project instructions always last). Used for
    /// command model overrides and any runtime with MCP connection history.
    /// A lost server must leave the next prompt as well as the tool list.
    fn main_system_prompt_for_model(&self, mcp_section: Option<&str>, model: &ModelSpec) -> String {
        let section = if model.supports_tools == Some(false) {
            None
        } else {
            self.turn_skills()
                .section(self.permission_requester.as_ref())
        };
        self.turn_system_prompt(mcp_section, model, section.as_deref())
    }

    fn turn_system_prompt(
        &self,
        mcp_section: Option<&str>,
        model: &ModelSpec,
        skills: Option<&str>,
    ) -> String {
        let with_mcp = self.main_prompt_before_instructions(mcp_section, model, skills);
        compose_system_prompt(&with_mcp, &self.loaded.instructions.text)
    }

    /// T98: model-optimized base prompt → skills listing → background-shell
    /// guidance → MCP instructions section (everything before the custom agent
    /// body and the always-last `AGENTS.md` instructions).
    fn main_prompt_before_instructions(
        &self,
        mcp_section: Option<&str>,
        model: &ModelSpec,
        skills: Option<&str>,
    ) -> String {
        let with_background = compact_prompt::primary_base(
            &self.loaded.system_prompt,
            model,
            self.desktop_mockups,
            skills,
        );
        match mcp_section {
            Some(section) => compose_system_prompt(&with_background, section),
            None => with_background,
        }
    }

    /// Build the core custom-subagent wiring from the resolved definitions
    /// (T52): definition body as system prompt, resolved provider/model, tool
    /// policy mapped to [`CustomSubagentTools`], and optional temperature and
    /// step budget. `mode: primary`-only definitions are excluded (T65): they
    /// are main-chat agents, not `subagent` tool targets.
    fn custom_subagent_configs(
        &self,
        inventory: &McpToolInventory,
        parent: &[Arc<dyn Tool>],
        worker_prompts: &mut child_models::WorkerPrompts,
    ) -> Vec<CustomSubagentConfig> {
        // The same list supplies the provider's schema and the tool's dispatch
        // targets. Check all labels against one snapshot before constructing
        // either. An unsafe identifier cannot be replaced with an alias.
        let Some(allowed) = crate::tui::state::agent_label_check(&self.loaded.paths) else {
            return Vec::new();
        };
        self.custom_agents
            .iter()
            // T65: `mode: primary`-only definitions are main-chat agents and are
            // not advertised by / invokable through the `subagent` tool.
            // `subagent` and `all` remain subagent targets.
            .filter(|custom| custom.is_subagent_selectable() && allowed(&custom.definition.name))
            .map(|custom| {
                let policy = self.agent_permission_requester(&custom.definition);
                let denied = mcp_guidance::denied(inventory, policy.as_ref());
                let tools = mcp_guidance::worker_policy(&custom.definition.tools, &denied);
                let effective = filter_primary_tools(parent, &custom.definition.tools);
                let section =
                    inventory.instructions_for(&effective, AgentMode::Build, policy.as_ref());
                let system_prompt = worker_prompts.custom(
                    &custom.definition.name,
                    &custom.definition.body,
                    &custom.model,
                    section,
                );
                let mut config = CustomSubagentConfig::new(
                    custom.definition.name.clone(),
                    // The parent sees tool descriptions even for agents it
                    // never invokes. Send instructions only to the child.
                    custom
                        .definition
                        .display_description()
                        .filter(|description| allowed(description))
                        .unwrap_or("Custom agent"),
                    Arc::clone(&custom.provider),
                    custom.model.clone(),
                    system_prompt,
                )
                .with_tools(tools)
                // T85: the child applies its own `permission` map (built from
                // the base engine), not the parent/selected primary's map.
                .with_permission_requester(policy);
                if let Some(max_steps_per_turn) = custom.definition.max_steps_per_turn {
                    config = config.with_max_steps_per_turn(max_steps_per_turn);
                }
                if let Some(temperature) = custom.definition.temperature {
                    config = config.with_temperature(temperature);
                }
                config
            })
            .collect()
    }

    /// T91: build the isolated child runner for a `subtask: true` custom
    /// command.
    ///
    /// The command's expanded template runs as a fresh child session (never as
    /// a main turn). `agent` is `explore`, `general` or the name of any loaded
    /// custom agent (`primary`, `subagent` or `all`); the caller maps `build`
    /// / an omitted agent to `general`. The child gets:
    ///
    /// * **explore** — the resolved explore provider/model, optimized explore
    ///   prompt and the read-only tools (no `subagent` tool), in Explore mode;
    /// * **general** — the resolved general provider/model, optimized general
    ///   prompt and the full live toolset minus `subagent`, in Build mode;
    /// * **custom agent** — its own prompt body (plus the MCP instructions
    ///   section when its tool policy keeps an MCP tool), its resolved model,
    ///   its `tools` policy applied on the live toolset minus `subagent`, its
    ///   temperature/steps, and its T85 per-agent permission requester. A
    ///   custom agent whose resulting tools are all read-only runs in Explore
    ///   mode; otherwise Build mode.
    ///
    /// `force_runtime_model` makes this runtime's selected provider/model (the
    /// command's `model:` override, resolved by the desktop when it builds the
    /// turn runtime) win over the role's own model override. Children never
    /// receive `subagent`/general/custom-subagent wiring, so they cannot
    /// recurse.
    pub fn command_subtask_runner(
        &self,
        session: &SessionRecord,
        agent: &str,
        force_runtime_model: bool,
    ) -> Result<AgentRunner, String> {
        let runtime_override =
            force_runtime_model.then(|| (Arc::clone(&self.provider), self.model.clone()));
        self.command_subtask_runner_inner(session, agent, runtime_override)
    }

    /// T98: per-invocation subtask child runner for a typed custom command.
    ///
    /// Like [`Self::command_subtask_runner`], but the command's catalog
    /// `model:` override (`model`) wins over the role's own model (agent,
    /// explore, general or Build); unknown ids are a clean error before the
    /// child session is created. The parent session's model, mode, agent and
    /// permissions are untouched.
    pub fn command_subtask_runner_for_model(
        &self,
        session: &SessionRecord,
        agent: &str,
        model: Option<&str>,
    ) -> Result<AgentRunner, String> {
        let Some(id) = model.map(str::trim).filter(|value| !value.is_empty()) else {
            return self.command_subtask_runner_inner(session, agent, None);
        };
        let (provider, choice) = self.resolve_command_model_wiring(id)?;
        let runner = self.command_subtask_runner_inner(
            session,
            agent,
            Some((provider, choice.model.clone())),
        )?;
        Ok(CommandModel::apply(Some(&choice), runner))
    }

    /// Validate a resolved slash-command worker before either host creates
    /// a child. Check both the live mode and the persisted parent, which may
    /// have changed while the runtime was being built.
    pub fn check_command_subtask(
        &self,
        parent: Uuid,
        live_mode: AgentMode,
        target: (String, AgentMode),
    ) -> Result<(String, AgentMode), String> {
        self.command_subtask_directory(parent, live_mode, target.1)?;
        Ok(target)
    }

    fn command_subtask_directory(
        &self,
        parent: Uuid,
        live_mode: AgentMode,
        worker_mode: AgentMode,
    ) -> Result<PathBuf, String> {
        let row = self
            .repository
            .get_session(parent)
            .map_err(|error| format!("Could not load the parent session: {error}"))?
            .ok_or_else(|| "The parent session no longer exists.".to_owned())?;
        if row.workspace_path != self.workspace_key || row.parent_id.is_some() {
            return Err("Command workers need a top-level parent in this workspace.".to_owned());
        }
        if !worker_mode.is_read_only() && (live_mode.is_read_only() || row.mode.is_read_only()) {
            return Err("A read-only parent cannot launch a write-capable subtask. Use explore or switch to Build.".to_owned());
        }
        cd::current(
            &self.repository,
            parent,
            &self.workspace_root,
            &self.workspace_root,
        )
        .map_err(|error| error.to_string())
    }

    /// Shared body of the T91/T98 subtask runner builders.
    fn command_subtask_runner_inner(
        &self,
        session: &SessionRecord,
        agent: &str,
        runtime_override: Option<(Arc<dyn Provider>, ModelSpec)>,
    ) -> Result<AgentRunner, String> {
        let inventory = self.mcp.tool_inventory(self.mcp_form_handler.as_ref());
        let live_tools = self.worker_tools(&inventory);
        let section = |tools: &[Arc<dyn Tool>], model: &ModelSpec, mode| {
            mcp_guidance::section(
                &inventory,
                model,
                tools,
                mode,
                self.permission_requester.as_ref(),
            )
        };
        let store: Arc<dyn MessageStore> =
            self.repository.runner_store(session, &self.workspace_key);
        let runtime_model = || match runtime_override.clone() {
            Some(override_wiring) => override_wiring,
            None => (Arc::clone(&self.provider), self.model.clone()),
        };
        let (
            provider,
            model,
            system_prompt,
            tools,
            mode,
            max_steps_per_turn,
            temperature,
            permission_requester,
        ) = match agent {
            "explore" => {
                let (provider, model) = match runtime_override.clone() {
                    Some(override_wiring) => override_wiring,
                    None => (
                        Arc::clone(&self.explore_provider),
                        self.explore_model.clone(),
                    ),
                };
                let tools: Vec<Arc<dyn Tool>> = live_tools
                    .iter()
                    .filter(|tool| tool.is_read_only())
                    .cloned()
                    .collect();
                (
                    provider,
                    model.clone(),
                    child_models::worker_prompt(
                        DEFAULT_EXPLORE_SYSTEM_PROMPT,
                        &model,
                        section(&tools, &model, AgentMode::Explore).as_deref(),
                    ),
                    tools,
                    AgentMode::Explore,
                    self.loaded.config.max_steps_per_turn,
                    None,
                    Arc::clone(&self.permission_requester),
                )
            }
            "general" => {
                let (provider, model) = match runtime_override.clone() {
                    Some(override_wiring) => override_wiring,
                    None => (
                        Arc::clone(&self.general_provider),
                        self.general_model.clone(),
                    ),
                };
                (
                    provider,
                    model.clone(),
                    child_models::worker_prompt(
                        DEFAULT_GENERAL_SYSTEM_PROMPT,
                        &model,
                        section(&live_tools, &model, AgentMode::Build).as_deref(),
                    ),
                    live_tools,
                    AgentMode::Build,
                    self.loaded.config.max_steps_per_turn,
                    None,
                    Arc::clone(&self.permission_requester),
                )
            }
            "build" => {
                // The full main Build prompt and live toolset (minus the
                // `subagent` tool) on the runtime's selected model, or the
                // command's catalog model override (T98).
                let (provider, model) = runtime_model();
                let system_prompt = self.main_system_prompt_for_model(
                    section(&live_tools, &model, AgentMode::Build).as_deref(),
                    &model,
                );
                (
                    provider,
                    model,
                    system_prompt,
                    live_tools,
                    AgentMode::Build,
                    self.loaded.config.max_steps_per_turn,
                    None,
                    Arc::clone(&self.permission_requester),
                )
            }
            other => {
                let Some(custom) = self
                    .custom_agents
                    .iter()
                    .find(|entry| entry.definition.name == other)
                else {
                    return Err(format!(
                            "unknown agent `{other}`; expected `explore`, `general`, or a loaded custom agent"
                        ));
                };
                let (provider, model) = match runtime_override.clone() {
                    Some(override_wiring) => override_wiring,
                    None => (Arc::clone(&custom.provider), custom.model.clone()),
                };
                let policy = self.agent_permission_requester(&custom.definition);
                let denied = mcp_guidance::denied(&inventory, policy.as_ref());
                let mut tools = filter_primary_tools(&live_tools, &custom.definition.tools);
                tools.retain(|tool| !denied.contains(tool.name()));
                let read_only = tools.iter().all(|tool| tool.is_read_only());
                let section = mcp_guidance::section(
                    &inventory,
                    &model,
                    &tools,
                    AgentMode::Build,
                    policy.as_ref(),
                );
                let system_prompt = match section {
                    Some(section) => compose_system_prompt(&custom.definition.body, &section),
                    None => custom.definition.body.clone(),
                };
                (
                    provider,
                    model,
                    system_prompt,
                    tools,
                    if read_only {
                        AgentMode::Explore
                    } else {
                        AgentMode::Build
                    },
                    custom
                        .definition
                        .max_steps_per_turn
                        .unwrap_or(self.loaded.config.max_steps_per_turn),
                    custom.definition.temperature,
                    policy,
                )
            }
        };
        // A reasoning variant selected for the chat model must not leak to a
        // child whose effective model does not support it (including a command
        // `model:` override on another catalog model).
        let variant = if runtime_override.is_none() {
            self.agent_variant(agent, &model)
        } else {
            None
        };
        let reasoning_effort = agent_selectors::worker_effort(
            variant,
            self.reasoning_effort
                .or(self.loaded.config.reasoning_effort),
            &model,
        );
        // Revalidate at construction too. The child has its own directory
        // sidecar and read tracker. Its initial directory is fixed at launch.
        let parent = session.parent_id.unwrap_or(session.id);
        let launch = self.command_subtask_directory(parent, session.mode, mode)?;
        let snapshots = self.runner_snapshots();
        let snapshots: Arc<dyn SnapshotManager> = match session.parent_id {
            // Both hosts use the new child's UUID as the synthetic assistant
            // message ID when persisting the parent subtask call/result pair.
            Some(parent) => Arc::new(WorkerSnapshots::new(snapshots, parent, session.id)),
            None => snapshots,
        };
        let config = AgentRunnerConfig::new(session.id, provider, model, system_prompt, store)
            .with_tools(tools)
            .with_subagent_tool_enabled(false)
            .with_workspace(self.workspace_root.clone(), launch)
            .with_mode(mode)
            .with_temperature(temperature)
            .with_reasoning_effort(reasoning_effort)
            .with_max_steps_per_turn(max_steps_per_turn)
            .with_events(self.events.clone())
            .with_file_tracker(Arc::new(InMemoryFileTracker::new()))
            .with_snapshots(snapshots)
            .with_lsp_client(Some(self.lsp.clone()))
            .with_permission_requester(permission_requester)
            .with_tool_output_dir(Some(self.tool_output_dir.clone()))
            .with_compaction_threshold(self.loaded.config.compaction_threshold)
            .with_auto_compaction(self.loaded.config.auto_compaction);
        let repository = self.repository.clone();
        Ok(
            AgentRunner::new_with_compaction(config, self.compaction_options())
                .with_reserved_final_step()
                .with_task_guard(self.task_guard())
                .with_working_directory(Arc::new(move |id, root, launch| {
                    cd::current(&repository, id, root, launch)
                })),
        )
    }

    fn compaction_options(&self) -> CompactionOptions {
        let config = &self.loaded.config;
        CompactionOptions {
            route: self.compaction_route.clone(),
            buffer: config.compaction_buffer,
            keep_tokens: config.compaction_keep_tokens,
            native_models: config.native_compaction_models.clone(),
        }
    }

    /// False only when an explicit preference could not be resolved. Such a
    /// runner always uses its own chat route for summaries, including workers.
    pub fn compaction_model_available(&self) -> bool {
        !matches!(self.compaction_route, CompactionRoute::Session)
    }

    /// T91: effective model id and mode of a `subtask: true` command child for
    /// `agent`, resolved before the child session is created; mirrors
    /// [`Self::command_subtask_runner`]. `build` runs on the runtime model in
    /// Build mode; `explore` on the explore model in Explore mode; `general`
    /// on the general model in Build mode; a custom agent on its resolved
    /// model with Explore mode when its resulting tools are all read-only.
    pub fn command_subtask_target(
        &self,
        agent: &str,
        force_runtime_model: bool,
    ) -> Result<(String, AgentMode), String> {
        let override_model = force_runtime_model.then(|| self.model.clone());
        self.command_subtask_target_inner(agent, override_model.as_ref())
    }

    /// T98: effective model id and mode of a `subtask: true` command child when
    /// the command carries a catalog `model:` override. Identical to
    /// [`Self::command_subtask_target`] except the resolved command model wins
    /// over the role's own model; unknown ids are a clean error before the
    /// child session is created.
    pub fn command_subtask_target_for_model(
        &self,
        agent: &str,
        model: Option<&str>,
    ) -> Result<(String, AgentMode), String> {
        let override_model = match model.map(str::trim).filter(|value| !value.is_empty()) {
            Some(model_id) => Some(self.resolve_command_model_wiring(model_id)?.1.model),
            None => None,
        };
        self.command_subtask_target_inner(agent, override_model.as_ref())
    }

    /// Shared body of the T91/T98 subtask target resolvers.
    fn command_subtask_target_inner(
        &self,
        agent: &str,
        override_model: Option<&ModelSpec>,
    ) -> Result<(String, AgentMode), String> {
        match agent {
            "build" => Ok((
                override_model.unwrap_or(&self.model).id.clone(),
                AgentMode::Build,
            )),
            "explore" => {
                let model = override_model.unwrap_or(&self.explore_model);
                Ok((model.id.clone(), AgentMode::Explore))
            }
            "general" => {
                let model = override_model.unwrap_or(&self.general_model);
                Ok((model.id.clone(), AgentMode::Build))
            }
            other => {
                let Some(custom) = self
                    .custom_agents
                    .iter()
                    .find(|entry| entry.definition.name == other)
                else {
                    return Err(format!(
                        "unknown agent `{other}`; expected `build`, `explore`, `general`, or a loaded custom agent"
                    ));
                };
                let model = override_model.unwrap_or(&custom.model);
                let inventory = self.mcp.tool_inventory(self.mcp_form_handler.as_ref());
                let policy = self.agent_permission_requester(&custom.definition);
                let denied = mcp_guidance::denied(&inventory, policy.as_ref());
                let mut tools =
                    filter_primary_tools(&self.worker_tools(&inventory), &custom.definition.tools);
                tools.retain(|tool| !denied.contains(tool.name()));
                let mode = if tools.iter().all(|tool| tool.is_read_only()) {
                    AgentMode::Explore
                } else {
                    AgentMode::Build
                };
                Ok((model.id.clone(), mode))
            }
        }
    }

    /// T81: stop every background shell registered for this runtime's
    /// workspace (running shells are killed via SIGTERM → SIGKILL and their
    /// process groups reaped, bounded by
    /// [`opencode_core::background_shells::SHUTDOWN_GRACE`]), then clear the
    /// workspace's registry entries. Returns the number of shells that were
    /// running.
    ///
    /// This is deliberately **not** part of [`Runtime::shutdown`]: the desktop
    /// host builds several runtimes over one workspace (display runtime,
    /// per-turn runtimes, rebuilds) and retires them while background shells
    /// must keep running across turns. Callers that end a process/app call
    /// this explicitly — the CLI `run`, the TUI exit path and
    /// `AppRuntime::shutdown` all do; embedders using `Runtime` directly own
    /// the same cleanup.
    pub async fn shutdown_background_shells(&self) -> usize {
        let shells = opencode_core::background_shells::global()
            .shutdown_workspace(
                &self.workspace_root,
                opencode_core::background_shells::SHUTDOWN_GRACE,
            )
            .await;
        if shells > 0 {
            tracing::debug!(shells, "stopped background shells on runtime exit");
        }
        shells
    }

    /// Stop MCP connections and LSP servers. Idempotent; call before exit.
    ///
    /// Background shells are not stopped here because a retired runtime does
    /// not own them (see [`Runtime::shutdown_background_shells`]).
    pub async fn shutdown(&self) {
        self.mcp.shutdown().await;
        self.lsp.shutdown().await;
        if let Some(temporary) = &self.temporary {
            temporary.finish().await;
        }
    }
}

/// Resolve the process current directory as a canonical workspace root.
pub fn current_workspace_root() -> Result<PathBuf, RuntimeError> {
    let current = std::env::current_dir().map_err(RuntimeError::Workspace)?;
    canonicalize_workspace(&current)
}

/// Canonicalize a workspace path and strip a Windows verbatim (`\\?\`) prefix.
///
/// Stripping the prefix keeps paths accepted by external Git and process
/// spawning APIs (see `GitSnapshotManager` and the Phase 1 headless gate).
pub fn canonicalize_workspace(path: &Path) -> Result<PathBuf, RuntimeError> {
    let canonical = path.canonicalize().map_err(RuntimeError::Workspace)?;
    Ok(strip_verbatim_prefix(canonical))
}

pub(crate) fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            // Work on OsStr components to preserve non-Unicode names. Never
            // turn a volume GUID or device namespace into a relative path.
            let mut ordinary = match prefix.kind() {
                Prefix::VerbatimDisk(letter) => PathBuf::from(format!("{}:\\", char::from(letter))),
                Prefix::VerbatimUNC(server, share) => {
                    let mut root = PathBuf::from(r"\\");
                    root.push(server);
                    root.push(share);
                    root
                }
                _ => return path,
            };
            for component in path.components() {
                if let Component::Normal(name) = component {
                    ordinary.push(name);
                }
            }
            return ordinary;
        }
    }
    path
}

/// Resolve [`ConfigPaths`] for `workspace_root` from the process environment,
/// applying the [`MODELS_ENV_VAR`] model catalog override when it is set.
pub fn config_paths(workspace_root: &Path) -> Result<ConfigPaths, ConfigError> {
    let paths = ConfigPaths::from_env(workspace_root)?;
    validate_history(&paths)?;
    let paths = match std::env::var_os(MODELS_ENV_VAR) {
        Some(value) if !value.is_empty() => {
            let candidate = PathBuf::from(value);
            let catalog = if candidate.is_absolute() {
                candidate
            } else {
                workspace_root.join(candidate)
            };
            paths.with_model_catalog(catalog)
        }
        _ => paths,
    };
    Ok(paths)
}

/// The probe and the actual tool always consult the same trusted path,
/// including after a long-running permission request and before fallback.
fn search_preference(paths: &ConfigPaths) -> Arc<dyn Fn() -> WebsearchPreference + Send + Sync> {
    let path = paths.global_config.clone();
    Arc::new(move || match read_websearch_provider_from_path(&path) {
        WebsearchProviderSetting::Auto => WebsearchPreference::Auto,
        WebsearchProviderSetting::Tavily => WebsearchPreference::Tavily,
        WebsearchProviderSetting::Exa => WebsearchPreference::Exa,
        WebsearchProviderSetting::Off => WebsearchPreference::Off,
    })
}

/// T116: run the Settings **Test search** probe.
///
/// Builds the production [`WebsearchTool`] with the same T107 env-secret
/// precedence (project over global, then process env), the same fixed
/// Tavily/Exa endpoints (or documented QA endpoint overrides), timeout and
/// output bounds as the runtime tool, then runs [`WebsearchTool::test_search`]
/// with `preference`. No agent permission is checked and no session, message,
/// snapshot, event or config side effect happens. Used by the desktop
/// `test_websearch` command; tests can call it directly against loopback
/// endpoint overrides.
pub async fn test_websearch(
    paths: &ConfigPaths,
    workspace_root: &Path,
    query: &str,
    preference: WebsearchPreference,
) -> Result<WebsearchTestResult, String> {
    let provider: Arc<dyn EnvSecretProvider> =
        Arc::new(StoreEnvSecretProvider::new(paths, workspace_root, &[]));
    WebsearchTool::new()
        .with_env_secrets(provider)
        .with_preference_resolver(search_preference(paths))
        .test_search(query, preference)
        .await
}

/// Load the complete configuration bundle for `workspace_root` from the
/// environment-derived paths (honouring [`MODELS_ENV_VAR`]).
pub fn load_workspace_config(workspace_root: &Path) -> Result<LoadedConfig, RuntimeError> {
    let paths = config_paths(workspace_root)?;
    Ok(ConfigLoader::new(paths).load()?)
}

/// Resolved conversation history, independent of the shared approval store.
pub fn database_path(paths: &ConfigPaths) -> PathBuf {
    paths.history_database_path()
}

/// Keep storage errors typed for callers and machine output. Filesystem
/// and SQLite messages can contain paths and data from unrelated stores.
pub(crate) fn history_open_error(error: StorageError) -> StorageError {
    match error {
        StorageError::UnsupportedSchema { .. } => error,
        _ => StorageError::Io(std::io::Error::other(
            "The local session database is unavailable or incomplete.",
        )),
    }
}

/// Compose the effective system prompt from an (optionally model-optimized)
/// prompt and layered `AGENTS.md` instruction text.
///
/// [`Runtime::build`] calls this with the output of
/// [`optimize_system_prompt`] so
/// model addenda precede project instructions.
///
/// Returns the prompt unchanged when there are no instructions, the instruction
/// text alone when the prompt is empty, and `"<prompt>\n\n<instructions>"` when
/// both are non-empty.
pub fn compose_system_prompt(system_prompt: &str, instructions: &str) -> String {
    if instructions.trim().is_empty() {
        system_prompt.to_owned()
    } else if system_prompt.trim().is_empty() {
        instructions.to_owned()
    } else {
        format!(
            "{}\n\n{}",
            system_prompt.trim_end(),
            instructions.trim_start()
        )
    }
}

/// Map a finished turn (plus whether any permission request was denied) to the
/// CLI exit code.
///
/// * `Cancelled` → [`EXIT_CANCELLED`] (`130`), regardless of denials;
/// * `Error` → [`EXIT_ERROR`] (`1`), regardless of denials;
/// * `Completed` / `MaxSteps` with a recorded denial → [`EXIT_PERMISSION_DENIED`]
///   (`2`);
/// * otherwise → [`EXIT_SUCCESS`] (`0`).
pub fn exit_code_for(outcome: &TurnOutcome, denied: bool) -> i32 {
    match outcome.reason {
        TurnStopReason::Cancelled => EXIT_CANCELLED,
        TurnStopReason::Error => EXIT_ERROR,
        TurnStopReason::Completed | TurnStopReason::MaxSteps => {
            if denied {
                EXIT_PERMISSION_DENIED
            } else {
                EXIT_SUCCESS
            }
        }
    }
}

/// Cancel the current turn on Ctrl+C, or Ctrl+Break in a Windows console.
///
/// The interrupt future is polled once before spawning the
/// handler task, which registers the signal listener synchronously. A SIGINT
/// that arrives right after this function returns therefore cancels the runner
/// (turning into [`TurnStopReason::Cancelled`] → exit code `130`) instead of
/// killing the process with the default signal disposition.
///
/// Callers should abort the returned task once the turn has finished.
pub fn spawn_ctrl_c_canceller(runner: &AgentRunner) -> tokio::task::JoinHandle<()> {
    let mut signal = Box::pin(interrupt::wait());
    let mut context = Context::from_waker(Waker::noop());
    // If registration failed immediately, never poll a completed future twice.
    let registered = signal.as_mut().poll(&mut context);
    let runner = runner.clone();
    tokio::spawn(async move {
        let result = match registered {
            std::task::Poll::Pending => signal.await,
            std::task::Poll::Ready(result) => result,
        };
        match result {
            Ok(()) => runner.cancel(),
            Err(error) => {
                tracing::warn!(%error, "failed to listen for Ctrl+C; cancellation is unavailable");
            }
        }
    })
}

/// Report returned by [`undo`] after restoring a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoReport {
    /// Session whose snapshot was restored.
    pub session_id: Uuid,
    /// Snapshot row that was restored.
    pub snapshot: SnapshotRecord,
    /// Workspace-relative files recorded in the snapshot (printed by `undo`).
    pub restored_files: Vec<String>,
}

/// Restore a workspace snapshot through the hidden-directory snapshot manager.
///
/// With `session_id = Some(id)`, the latest snapshot of that session is
/// restored. With `None`, the most recently updated session that has a
/// snapshot in the current canonical workspace is chosen.
///
/// This is the pre-T58 direct restore retained as a public helper. The CLI
/// `undo`/`redo` commands use the durable T58-style history in
/// [`crate::cli::history`] instead (which also captures redo points and walks
/// back through multiple snapshots across processes); the TUI/desktop use
/// `SnapshotHistory` in memory.
///
/// The workspace's own `.git` is never touched: the snapshot manager uses its
/// hidden bare directory under the XDG state root.
pub async fn undo(
    workspace_root: &Path,
    session_id: Option<Uuid>,
) -> Result<UndoReport, RuntimeError> {
    let snapshot = crate::cli::history::restore_latest(workspace_root, session_id).await?;
    let restored_files = snapshot.files.clone();
    let session_id = snapshot.session_id;
    Ok(UndoReport {
        session_id,
        snapshot,
        restored_files,
    })
}

/// Resolved subagent-role model wiring (T41/T47): the catalog provider spec,
/// the provider adapter (an existing adapter reused when the provider id
/// matches, or a dedicated adapter with that provider's own auth) and the model
/// entry.
struct ExploreModelWiring {
    provider_spec: ProviderSpec,
    provider: Arc<dyn Provider>,
    model: ModelSpec,
}

/// Shared resolver for a subagent-role model override (`[agents.explore]` or
/// `[agents.general]`): resolve the id against the catalog, reuse the main or
/// Explore provider when the provider id matches, otherwise resolve that
/// provider's own API key and build a dedicated adapter. Any failure (unknown
/// model, unknown provider, missing key) is a clean error so the caller can log
/// a warning and fall back to the selected chat model instead of failing
/// startup.
fn resolve_agent_model_wiring(
    loaded: &LoadedConfig,
    workspace: &ProviderWorkspace,
    model_id: &str,
    main_provider_spec: &ProviderSpec,
    main_provider: &Arc<dyn Provider>,
    explore_provider_spec: &ProviderSpec,
    explore_provider: &Arc<dyn Provider>,
) -> Result<ExploreModelWiring, String> {
    let resolved = loaded
        .resolve_model(model_id)
        .map_err(|error| error.to_string())?;
    let provider = if resolved.provider.id == main_provider_spec.id {
        Arc::clone(main_provider)
    } else if resolved.provider.id == explore_provider_spec.id {
        Arc::clone(explore_provider)
    } else {
        let key = loaded
            .resolve_api_key_for_provider(&resolved.provider.id)
            .map_err(|error| error.to_string())?;
        build_provider(
            resolved.provider,
            &key,
            workspace,
            ProviderPreferences::from_loaded(loaded),
        )
    };
    Ok(ExploreModelWiring {
        provider_spec: resolved.provider.clone(),
        provider,
        model: resolved.model.clone(),
    })
}

/// Resolve the optional `[agents.explore] model` override (T41).
///
/// `Ok(None)` means **Automatic** (no explore override is configured, so the
/// selected chat model is used for Explore subagents, compaction and Automatic
/// titling). When the override is set it must resolve in the catalog; the
/// provider is reused when it is the main provider, otherwise that provider's
/// own API key is resolved and a dedicated adapter is built. Any failure
/// (unknown model, unknown provider, missing key) is a clean error so the caller
/// can log a warning and fall back to the selected chat model instead of
/// failing startup.
fn resolve_explore_model(
    loaded: &LoadedConfig,
    workspace: &ProviderWorkspace,
    main_provider_spec: &ProviderSpec,
    main_provider: &Arc<dyn Provider>,
) -> Result<Option<ExploreModelWiring>, String> {
    let Some(model_id) = loaded.config.agents.explore.as_deref() else {
        return Ok(None);
    };
    resolve_agent_model_wiring(
        loaded,
        workspace,
        model_id,
        main_provider_spec,
        main_provider,
        main_provider_spec,
        main_provider,
    )
    .map(Some)
}

/// Resolve the optional `[agents.general] model` override (T47) for the
/// write-capable General subagent only.
///
/// `Ok(None)` means **Automatic** (the selected chat model). When set, the
/// model resolves in the catalog; the provider is reused when it is the main
/// or Explore provider, otherwise that provider's own API key is resolved and
/// a dedicated adapter is built. Any failure is a clean error so the caller can
/// log a warning and fall back to the selected chat model instead of failing
/// startup. `[agents.general]` never affects the main turn, compaction,
/// titling or Explore.
fn resolve_general_model(
    loaded: &LoadedConfig,
    workspace: &ProviderWorkspace,
    main_provider_spec: &ProviderSpec,
    main_provider: &Arc<dyn Provider>,
    explore_provider_spec: &ProviderSpec,
    explore_provider: &Arc<dyn Provider>,
) -> Result<Option<ExploreModelWiring>, String> {
    let Some(model_id) = loaded.config.agents.general.as_deref() else {
        return Ok(None);
    };
    resolve_agent_model_wiring(
        loaded,
        workspace,
        model_id,
        main_provider_spec,
        main_provider,
        explore_provider_spec,
        explore_provider,
    )
    .map(Some)
}

/// Resolve a trusted summary or title model to its provider and catalog entry.
///
/// The provider is reused when the model lives on the main or explore
/// provider; a model on another provider resolves that provider's API key and
/// builds a dedicated instance. Any failure (unknown model, unknown provider,
/// missing key) is a clean error so the caller can apply its own fallback.
fn resolve_auxiliary_model(
    loaded: &LoadedConfig,
    workspace: &ProviderWorkspace,
    model_id: &str,
    main_provider_spec: &ProviderSpec,
    main_provider: &Arc<dyn Provider>,
    explore_provider_spec: &ProviderSpec,
    explore_provider: &Arc<dyn Provider>,
) -> Result<(Arc<dyn Provider>, ModelSpec), String> {
    let resolved = loaded
        .resolve_model(model_id)
        .map_err(|error| error.to_string())?;
    let provider = if resolved.provider.id == main_provider_spec.id {
        Arc::clone(main_provider)
    } else if resolved.provider.id == explore_provider_spec.id {
        Arc::clone(explore_provider)
    } else {
        let key = loaded
            .resolve_api_key_for_provider(&resolved.provider.id)
            .map_err(|error| error.to_string())?;
        build_provider(
            resolved.provider,
            &key,
            workspace,
            ProviderPreferences::from_loaded(loaded),
        )
    };
    Ok((provider, resolved.model.clone()))
}

/// T65: apply a custom primary agent's `tools` policy on top of the runtime's
/// live main toolset. The policy can only remove tools; the `subagent` tool is
/// handled separately because [`AgentRunner::new`] auto-registers it.
fn filter_primary_tools(
    tools: &[Arc<dyn Tool>],
    policy: &CustomAgentToolPolicy,
) -> Vec<Arc<dyn Tool>> {
    tools
        .iter()
        .filter(|tool| primary_tool_allowed(policy, tool.name()))
        .cloned()
        .collect()
}

/// Check a newly discovered tool with the same policy as the next runner,
/// even when it was absent from the current runner's initial inventory.
pub(crate) fn primary_tool_allowed(policy: &CustomAgentToolPolicy, tool: &str) -> bool {
    let matches = |name: &String| opencode_core::background_shells::policy_name_matches(name, tool);
    match policy {
        CustomAgentToolPolicy::Inherit => true,
        CustomAgentToolPolicy::Allow(names) => names.iter().any(matches),
        CustomAgentToolPolicy::Disable(names) => !names.iter().any(matches),
    }
}

/// T65: whether a custom primary agent's tool policy leaves the built-in
/// `subagent` tool available. The default (`Inherit` / missing `tools`) keeps
/// it; an allowlist must name `subagent`; a deny map must not disable it.
fn primary_allows_subagent(policy: &CustomAgentToolPolicy) -> bool {
    match policy {
        CustomAgentToolPolicy::Inherit => true,
        CustomAgentToolPolicy::Allow(names) => names.iter().any(|name| name == "subagent"),
        CustomAgentToolPolicy::Disable(names) => !names.iter().any(|name| name == "subagent"),
    }
}

/// The same resolved choices apply to the chat model and any adapters
/// constructed later for a different model, agent or child task.
#[derive(Clone, Copy)]
struct ProviderPreferences {
    timeouts: ProviderTimeouts,
    anthropic_thinking_titles: bool,
    anthropic_thinking_updates: bool,
    openai_responses_websocket: bool,
    openai_concise_responses: bool,
}

/// Apply only explicitly configured stages, preserving adapter defaults.
pub(crate) fn provider_timeouts(
    config: &opencode_integrations::config::Config,
) -> ProviderTimeouts {
    let settings = config.provider_timeouts;
    let mut limits = ProviderTimeouts::default();
    for (value, limit) in [
        (settings.headers_ms, &mut limits.headers),
        (settings.stream_idle_ms, &mut limits.stream_idle),
        (settings.error_body_ms, &mut limits.error_body),
    ] {
        if let Some(ms) = value {
            *limit = std::time::Duration::from_millis(ms.get().into());
        }
    }
    limits
}

impl ProviderPreferences {
    fn from_loaded(loaded: &LoadedConfig) -> Self {
        Self {
            timeouts: provider_timeouts(&loaded.config),
            anthropic_thinking_titles: loaded.config.anthropic_thinking_titles,
            anthropic_thinking_updates: loaded.config.anthropic_thinking_updates,
            openai_responses_websocket: loaded.config.openai_responses_websocket,
            openai_concise_responses: loaded.config.openai_concise_responses,
        }
    }
}

/// Build the provider adapter selected by `provider.kind`.
fn build_provider(
    provider: &ProviderSpec,
    api_key: &str,
    workspace: &ProviderWorkspace,
    preferences: ProviderPreferences,
) -> Arc<dyn Provider> {
    let workspace_root = workspace.root();
    let roots = opencode_integrations::config::provider_roots::for_provider(
        &provider.base_url,
        Some(workspace_root),
    );
    match provider.kind {
        ProviderKind::Anthropic => Arc::new(
            AnthropicProvider::with_tls_roots(
                AnthropicConfig::new(provider.base_url.clone(), api_key),
                roots,
            )
            .with_timeouts(preferences.timeouts)
            .with_provider_id(&provider.id)
            .with_api_override(provider.api.as_ref())
            .with_pdf_preflight()
            .with_thinking_titles(preferences.anthropic_thinking_titles)
            .with_thinking_updates(preferences.anthropic_thinking_updates),
        ),
        ProviderKind::OpenAiCompat => Arc::new(
            OpenAiCompatProvider::with_responses_transport(
                OpenAiCompatConfig {
                    base_url: provider.base_url.clone(),
                    api_key: api_key.to_owned(),
                },
                roots,
                preferences.openai_responses_websocket,
            )
            .with_timeouts(preferences.timeouts)
            .with_provider_id(&provider.id)
            .with_api_override(provider.api.as_ref())
            .with_pdf_preflight()
            .with_concise_responses(preferences.openai_concise_responses)
            .with_model_aliases(&provider.model_aliases)
            .with_cache_workspace(workspace_root)
            .with_cache_group(workspace.lookup()),
        ),
    }
}

#[cfg(test)]
#[test]
fn catalog_route_current_requires_one_unchanged_route_from_a_regular_source() {
    use opencode_integrations::config::{catalog_for, resolve_model, BUNDLED_MODELS_TOML};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let paths =
        ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
    let catalog = catalog_for(&paths).unwrap();
    let selected = resolve_model(&catalog, "gpt-4.1").unwrap();
    assert!(catalog_route_current(&paths, selected));
    assert!(!paths.user_model_catalog().exists());
    let optional = paths.user_model_catalog();
    std::fs::create_dir_all(optional.parent().unwrap()).unwrap();
    std::fs::write(&optional, "").unwrap();
    assert!(catalog_route_current(&paths, selected));
    std::fs::write(&optional, "invalid [").unwrap();
    assert!(!catalog_route_current(&paths, selected));

    let file = root.join("explicit.toml");
    let explicit = paths.with_model_catalog(&file);
    assert!(!catalog_route_current(&explicit, selected));
    std::fs::write(&file, BUNDLED_MODELS_TOML).unwrap();
    let own = catalog_for(&explicit).unwrap();
    let choice = resolve_model(&own, "gpt-4.1").unwrap();
    assert!(catalog_route_current(&explicit, choice));
    let changed = format!("{BUNDLED_MODELS_TOML}\n[[models]]\nid='gpt-4.1'\nprovider='openai'\ncontext_window=4096\nmax_output=256\n");
    std::fs::write(&file, changed).unwrap();
    assert!(!catalog_route_current(&explicit, choice));
    std::fs::write(&file, BUNDLED_MODELS_TOML).unwrap();
    let other = root.join("another.toml");
    std::fs::hard_link(&file, &other).unwrap();
    assert!(!catalog_route_current(&explicit, choice));
    #[cfg(unix)]
    {
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&other, &file).unwrap();
        assert!(!catalog_route_current(&explicit, choice));
    }
}

#[cfg(all(test, windows))]
#[path = "../tests/support/windows_shell.rs"]
pub(crate) mod windows_shell;

#[cfg(all(test, windows))]
#[test]
fn windows_canonical_paths_keep_drive_unc_and_volume_roots() {
    for (input, expected) in [
        (r"\\?\C:\folder name\work", r"C:\folder name\work"),
        (r"\\?\C:\", r"C:\"),
        (r"\\?\UNC\server\share\work", r"\\server\share\work"),
        (r"\\?\Volume{01234567}\work", r"\\?\Volume{01234567}\work"),
    ] {
        let path = strip_verbatim_prefix(PathBuf::from(input));
        assert!(path.is_absolute(), "{}", path.display());
        assert_eq!(path, Path::new(expected));
    }
}

// Keep the renderer hint outside model-specific overrides, custom agent
// instructions and the CLI. It advertises no tools or extra permissions.
pub(crate) const MOCKUP_HINT:&str="The user is in TruongCode desktop. For requested UI mockups, you can show a static illustration in a ui fence. Use plain text, two spaces per level, at most 120 parts, four nested frames and 32 words per line. Group parts with row, col, box, screen or phone. Other parts include title, text, item {done}, kv Label: value, button {primary}, field, chips, rule and arrow. Controls never perform actions.\n~~~ui\nscreen Settings\n  toggle {off} Alerts\n  button {primary} Save\n~~~";

fn main_chat_base(prompt: &str, model_id: &str, mockups: bool) -> String {
    let optimized = optimize_system_prompt(prompt, model_id);
    if mockups {
        compose_system_prompt(&optimized, MOCKUP_HINT)
    } else {
        optimized
    }
}
