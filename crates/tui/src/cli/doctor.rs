//! `opencode-rs doctor` — offline environment/configuration self-check.
//!
//! Reports workspace and config paths, the configured model/provider and
//! whether its API key resolves (env or `auth.toml`), session/snapshot/custom
//! agent/command/MCP counts, and a list of checks. It is deliberately
//! **secret-free**: API keys, auth file contents, MCP `env`/`headers`, server
//! commands and URLs are never read into the report or printed.
//!
//! `doctor` is read-only and makes **no network calls**: MCP servers are
//! counted from config only (use `mcp list` for live connection status).
//! Missing optional pieces (no default model, missing provider key, invalid
//! custom agent/command files) are warnings; invalid config/catalog, an
//! unreachable database, an unknown default model or an unreadable custom
//! agents/commands directory are errors. Exit code is `0` when no error-level
//! check fails and `1` otherwise (the report is still printed first).

use std::path::Path;

use serde::Serialize;

use opencode_core::mode::AgentMode;
use opencode_core::model::ProviderKind;
use opencode_integrations::config::{
    catalog_for, load_config, load_custom_agents, load_custom_commands, ConfigPaths,
};
use opencode_storage::repository::SqliteRepository;

use super::display::label;
use crate::runtime::database_path;

/// Level of one doctor check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckLevel {
    /// Healthy.
    Ok,
    /// Non-fatal configuration gap or loader notice.
    Warning,
    /// A failing check; `doctor` exits `1` when any check has this level.
    Error,
}

impl CheckLevel {
    /// Human label used by the report.
    pub const fn label(self) -> &'static str {
        match self {
            CheckLevel::Ok => "ok",
            CheckLevel::Warning => "warning",
            CheckLevel::Error => "error",
        }
    }
}

/// One doctor check with a clean, secret-free detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorCheck {
    /// Short stable check name (`workspace`, `config`, `catalog`, `database`,
    /// `model`, `provider`, `agents`, `commands`, `mcp`).
    pub name: String,
    /// Severity.
    pub level: CheckLevel,
    /// Human-readable detail.
    pub detail: String,
}

/// Resolved paths and whether the files/directories exist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorPaths {
    /// Global config file path.
    pub global_config: String,
    /// Whether the global config file exists.
    pub global_config_exists: bool,
    /// Project config file path (`<workspace>/opencode.toml`).
    pub project_config: String,
    /// Whether the project config file exists.
    pub project_config_exists: bool,
    /// Auth file path (`auth.toml`); contents are never read.
    pub auth_file: String,
    /// Whether the auth file exists.
    pub auth_file_exists: bool,
    /// SQLite database path.
    pub database: String,
    /// Whether the database file exists.
    pub database_exists: bool,
    /// Explicit model catalog override from `OPENCODE_RS_MODELS`, when set.
    pub models_catalog: Option<String>,
    /// True when `OPENCODE_RS_MODELS` overrides the bundled + overlay catalog.
    pub models_catalog_overridden: bool,
}

/// Model/provider summary (never includes key values).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorModel {
    /// Configured default/build model id, when set.
    pub default: Option<String>,
    /// Number of models in the resolved catalog (`null` when it failed to load).
    pub catalog_models: Option<usize>,
    /// Provider id of the default model, when known.
    pub provider: Option<String>,
    /// Provider kind (`anthropic` / `openai_compat`) of the default model.
    pub provider_kind: Option<String>,
    /// API-key environment variable name for the provider.
    pub api_key_env: Option<String>,
    /// `available`, `missing` or `unknown` (no resolvable default model).
    pub api_key: String,
}

/// Counts of local state; `null` when the corresponding load failed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DoctorCounts {
    /// Persisted sessions.
    pub sessions: Option<usize>,
    /// Persisted snapshot rows across all sessions.
    pub snapshots: Option<usize>,
    /// Effective custom agent definitions.
    pub custom_agents: Option<usize>,
    /// Valid custom command files (project + global rows, shadowed included).
    pub custom_commands: Option<usize>,
    /// Configured MCP servers.
    pub mcp_servers: Option<usize>,
    /// Enabled MCP servers.
    pub mcp_enabled: Option<usize>,
}

/// One configured MCP server (name/transport/enabled only — no secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorMcpServer {
    /// Configured server name.
    pub name: String,
    /// `stdio` or `streamable_http`.
    pub transport: String,
    /// Whether the server is enabled.
    pub enabled: bool,
}

/// Full `doctor` report; serialized by `doctor --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorReport {
    /// True when no check has [`CheckLevel::Error`].
    pub ok: bool,
    /// `opencode-rs` version.
    pub version: String,
    /// Canonical workspace root.
    pub workspace_root: String,
    /// Normalized workspace key used by sessions/approvals.
    pub workspace_key: String,
    /// Resolved paths.
    pub paths: DoctorPaths,
    /// Model/provider summary.
    pub model: DoctorModel,
    /// Local state counts.
    pub counts: DoctorCounts,
    /// Configured MCP servers (not connected).
    pub mcp: Vec<DoctorMcpServer>,
    /// All checks, in a deterministic order.
    pub checks: Vec<DoctorCheck>,
}

impl DoctorReport {
    /// Number of checks at the given level.
    pub fn count(&self, level: CheckLevel) -> usize {
        self.checks
            .iter()
            .filter(|check| check.level == level)
            .count()
    }
}

fn check(report: &mut DoctorReport, name: &str, level: CheckLevel, detail: impl Into<String>) {
    report.checks.push(DoctorCheck {
        name: name.to_owned(),
        level,
        detail: detail.into(),
    });
}

fn exists(path: &Path) -> bool {
    path.exists()
}

fn provider_kind_label(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Anthropic => "anthropic",
        ProviderKind::OpenAiCompat => "openai_compat",
    }
}

fn transport_label(transport: opencode_integrations::mcp::McpTransport) -> &'static str {
    match transport {
        opencode_integrations::mcp::McpTransport::Stdio => "stdio",
        opencode_integrations::mcp::McpTransport::StreamableHttp => "streamable_http",
    }
}

/// Build a `doctor` report for an already-canonicalized workspace and its
/// resolved config paths. Reads local files/SQLite only; no network access.
pub fn build_report(workspace_root: &Path, paths: &ConfigPaths) -> DoctorReport {
    let workspace_key = opencode_core::normalize_path(workspace_root);
    let db_path = database_path(paths);
    let mut report = DoctorReport {
        ok: true,
        version: super::CLI_VERSION.to_owned(),
        workspace_root: workspace_key.clone(),
        workspace_key,
        paths: DoctorPaths {
            global_config: paths.global_config.display().to_string(),
            global_config_exists: exists(&paths.global_config),
            project_config: paths.project_config.display().to_string(),
            project_config_exists: exists(&paths.project_config),
            auth_file: paths.auth_file.display().to_string(),
            auth_file_exists: exists(&paths.auth_file),
            database: db_path.display().to_string(),
            database_exists: exists(&db_path),
            models_catalog: paths
                .model_catalog
                .as_ref()
                .map(|path| path.display().to_string()),
            models_catalog_overridden: paths.model_catalog.is_some(),
        },
        model: DoctorModel {
            default: None,
            catalog_models: None,
            provider: None,
            provider_kind: None,
            api_key_env: None,
            api_key: "unknown".to_owned(),
        },
        counts: DoctorCounts::default(),
        mcp: Vec::new(),
        checks: Vec::new(),
    };

    // --- workspace ---------------------------------------------------------
    if workspace_root.is_dir() {
        check(
            &mut report,
            "workspace",
            CheckLevel::Ok,
            format!("{} (canonical directory)", workspace_root.display()),
        );
    } else {
        check(
            &mut report,
            "workspace",
            CheckLevel::Error,
            format!("{} is not a directory", workspace_root.display()),
        );
    }

    // --- config + catalog ---------------------------------------------------
    let config = match load_config(paths) {
        Ok(config) => {
            let project_exists = report.paths.project_config_exists;
            check(
                &mut report,
                "config",
                CheckLevel::Ok,
                format!(
                    "loaded global{} config",
                    if project_exists { " + project" } else { "" }
                ),
            );
            Some(config)
        }
        Err(error) => {
            check(&mut report, "config", CheckLevel::Error, error.to_string());
            None
        }
    };
    let catalog = match catalog_for(paths) {
        Ok(catalog) => {
            report.model.catalog_models = Some(catalog.models.len());
            if catalog.models.is_empty() {
                check(
                    &mut report,
                    "catalog",
                    CheckLevel::Error,
                    "the model catalog has no models",
                );
            } else {
                let source = if report.paths.models_catalog_overridden {
                    "OPENCODE_RS_MODELS override"
                } else {
                    "bundled catalog + user overlay"
                };
                check(
                    &mut report,
                    "catalog",
                    CheckLevel::Ok,
                    format!("{} models ({source})", catalog.models.len()),
                );
            }
            Some(catalog)
        }
        Err(error) => {
            check(&mut report, "catalog", CheckLevel::Error, error.to_string());
            None
        }
    };

    // --- MCP from config only (never connected here) -----------------------
    if let Some(config) = &config {
        report.mcp = config
            .mcp_servers
            .values()
            .map(|server| DoctorMcpServer {
                name: server.name.clone(),
                transport: transport_label(server.transport).to_owned(),
                enabled: server.enabled,
            })
            .collect();
        let enabled = report.mcp.iter().filter(|server| server.enabled).count();
        let mcp_total = report.mcp.len();
        report.counts.mcp_servers = Some(mcp_total);
        report.counts.mcp_enabled = Some(enabled);
        check(
            &mut report,
            "mcp",
            CheckLevel::Ok,
            format!(
                "{mcp_total} configured, {enabled} enabled (not connected; use `mcp list` for live status)"
            ),
        );
    }

    // --- database / sessions / snapshots ------------------------------------
    match SqliteRepository::open(&db_path) {
        Ok(repository) => {
            let session_count = repository.list_sessions().map(|sessions| sessions.len());
            match &session_count {
                Ok(count) => {
                    report.counts.sessions = Some(*count);
                }
                Err(error) => {
                    check(
                        &mut report,
                        "database",
                        CheckLevel::Error,
                        format!("could not list sessions: {error}"),
                    );
                }
            }
            if let Ok(sessions) = repository.list_sessions() {
                let mut snapshot_total = 0usize;
                let mut snapshots_ok = true;
                for session in &sessions {
                    match repository.list_snapshots(session.id) {
                        Ok(snapshots) => {
                            snapshot_total = snapshot_total.saturating_add(snapshots.len())
                        }
                        Err(error) => {
                            snapshots_ok = false;
                            check(
                                &mut report,
                                "snapshots",
                                CheckLevel::Error,
                                format!(
                                    "could not read snapshots for session `{}`: {error}",
                                    session.id
                                ),
                            );
                            break;
                        }
                    }
                }
                if snapshots_ok {
                    report.counts.snapshots = Some(snapshot_total);
                    check(
                        &mut report,
                        "database",
                        CheckLevel::Ok,
                        format!(
                            "{} session{}, {} snapshot row{}",
                            sessions.len(),
                            if sessions.len() == 1 { "" } else { "s" },
                            snapshot_total,
                            if snapshot_total == 1 { "" } else { "s" }
                        ),
                    );
                }
            }
        }
        Err(error) => {
            check(
                &mut report,
                "database",
                CheckLevel::Error,
                format!("could not open {}: {error}", db_path.display()),
            );
        }
    }

    // --- model / provider ---------------------------------------------------
    let default_model = config
        .as_ref()
        .and_then(|config| config.model_id_for_mode(AgentMode::Build))
        .map(str::to_owned);
    report.model.default = default_model.clone();
    match (&default_model, &catalog, &config) {
        (Some(model_id), Some(catalog), Some(_config)) => match catalog.model(model_id) {
            Some(spec) => {
                let kind = catalog
                    .provider(&spec.provider)
                    .map(|provider| provider_kind_label(provider.kind));
                report.model.provider = Some(spec.provider.clone());
                report.model.provider_kind = kind.map(str::to_owned);
                report.model.api_key_env = catalog
                    .provider(&spec.provider)
                    .map(|provider| provider.api_key_env.clone());
                let has_key = paths
                    .auth_store()
                    .resolve_provider_key(catalog, &spec.provider)
                    .is_ok();
                report.model.api_key = if has_key {
                    "available".to_owned()
                } else {
                    "missing".to_owned()
                };
                let provider_description =
                    match (&report.model.provider_kind, &report.model.api_key_env) {
                        (Some(kind), Some(env)) => {
                            format!("provider `{}` ({kind}, key env {env})", spec.provider)
                        }
                        _ => format!("provider `{}`", spec.provider),
                    };
                if has_key {
                    check(
                        &mut report,
                        "model",
                        CheckLevel::Ok,
                        format!(
                            "default `{model_id}` · {provider_description} · API key available"
                        ),
                    );
                } else {
                    let env = report
                        .model
                        .api_key_env
                        .clone()
                        .unwrap_or_else(|| "<provider env>".to_owned());
                    check(
                        &mut report,
                        "model",
                        CheckLevel::Warning,
                        format!(
                            "default `{model_id}` · {provider_description} · API key missing; export {env} or run `opencode-rs auth set {}`",
                            spec.provider
                        ),
                    );
                }
            }
            None => {
                check(
                    &mut report,
                    "model",
                    CheckLevel::Error,
                    format!(
                        "default model `{model_id}` is not in the model catalog; choose a catalog model or fix `default_model`"
                    ),
                );
            }
        },
        (Some(model_id), Some(_catalog), None) => {
            check(
                &mut report,
                "model",
                CheckLevel::Error,
                format!("cannot resolve default model `{model_id}` while the config is invalid"),
            );
        }
        (Some(_), None, _) => {
            check(
                &mut report,
                "model",
                CheckLevel::Error,
                "cannot resolve the default model while the model catalog failed to load",
            );
        }
        (None, Some(catalog), Some(_)) => {
            if !catalog.models.is_empty() {
                check(
                    &mut report,
                    "model",
                    CheckLevel::Warning,
                    format!(
                        "no default model configured; set `default_model` in opencode.toml, pass `run --model <id>`, or pick one of {} catalog models",
                        catalog.models.len()
                    ),
                );
            }
        }
        (None, _, _) => {
            if catalog.is_some() {
                check(
                    &mut report,
                    "model",
                    CheckLevel::Warning,
                    "no default model configured",
                );
            }
        }
    }

    // --- custom agents / commands -------------------------------------------
    match load_custom_agents(paths) {
        Ok(loaded) => {
            report.counts.custom_agents = Some(loaded.agents.len());
            if loaded.notices.is_empty() {
                check(
                    &mut report,
                    "agents",
                    CheckLevel::Ok,
                    format!(
                        "{} custom agent definition{}",
                        loaded.agents.len(),
                        if loaded.agents.len() == 1 { "" } else { "s" }
                    ),
                );
            } else {
                check(
                    &mut report,
                    "agents",
                    CheckLevel::Warning,
                    format!(
                        "{} custom agent definition{}; {} loader notice{}",
                        loaded.agents.len(),
                        if loaded.agents.len() == 1 { "" } else { "s" },
                        loaded.notices.len(),
                        if loaded.notices.len() == 1 { "" } else { "s" }
                    ),
                );
                for notice in &loaded.notices {
                    check(&mut report, "agents", CheckLevel::Warning, notice.clone());
                }
            }
        }
        Err(error) => {
            check(&mut report, "agents", CheckLevel::Error, error.to_string());
        }
    }
    match load_custom_commands(paths) {
        Ok(loaded) => {
            report.counts.custom_commands = Some(loaded.entries.len());
            if loaded.notices.is_empty() {
                check(
                    &mut report,
                    "commands",
                    CheckLevel::Ok,
                    format!(
                        "{} custom command file{}",
                        loaded.entries.len(),
                        if loaded.entries.len() == 1 { "" } else { "s" }
                    ),
                );
            } else {
                check(
                    &mut report,
                    "commands",
                    CheckLevel::Warning,
                    format!(
                        "{} custom command file{}; {} loader notice{}",
                        loaded.entries.len(),
                        if loaded.entries.len() == 1 { "" } else { "s" },
                        loaded.notices.len(),
                        if loaded.notices.len() == 1 { "" } else { "s" }
                    ),
                );
                for notice in &loaded.notices {
                    check(&mut report, "commands", CheckLevel::Warning, notice.clone());
                }
            }
        }
        Err(error) => {
            check(
                &mut report,
                "commands",
                CheckLevel::Error,
                error.to_string(),
            );
        }
    }

    report.ok = report.count(CheckLevel::Error) == 0;
    report
}

/// Render the human-readable doctor report (no secrets).
pub fn format_report(report: &DoctorReport) -> String {
    let mut output = String::new();
    output.push_str(&format!(
        "TruongCode doctor (opencode-rs {})\n",
        report.version
    ));
    output.push_str(&format!("Workspace: {}\n", label(&report.workspace_root)));
    output.push_str(&format!(
        "Global config: {} ({})\n",
        label(&report.paths.global_config),
        if report.paths.global_config_exists {
            "present"
        } else {
            "absent"
        }
    ));
    output.push_str(&format!(
        "Project config: {} ({})\n",
        label(&report.paths.project_config),
        if report.paths.project_config_exists {
            "present"
        } else {
            "absent"
        }
    ));
    output.push_str(&format!(
        "Auth file: {} ({})\n",
        label(&report.paths.auth_file),
        if report.paths.auth_file_exists {
            "present"
        } else {
            "absent"
        }
    ));
    output.push_str(&format!(
        "Database: {} ({})\n",
        label(&report.paths.database),
        if report.paths.database_exists {
            "present"
        } else {
            "absent"
        }
    ));
    if let Some(catalog) = &report.paths.models_catalog {
        output.push_str(&format!("Model catalog override: {}\n", label(catalog)));
    }
    let model = &report.model;
    let default = label(model.default.as_deref().unwrap_or("(none)"));
    let provider = match (&model.provider, &model.provider_kind, &model.api_key_env) {
        (Some(provider), Some(kind), Some(env)) => {
            format!("{provider} ({kind}, key env {env})")
        }
        (Some(provider), _, _) => provider.clone(),
        _ => "(none)".to_owned(),
    };
    let catalog_models = model
        .catalog_models
        .map(|count| count.to_string())
        .unwrap_or_else(|| "unavailable".to_owned());
    output.push_str(&format!(
        "Model: {default} · provider {} · API key: {} · catalog: {catalog_models} models\n",
        label(&provider),
        label(&model.api_key)
    ));
    let counts = &report.counts;
    let count = |value: Option<usize>| {
        value
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_owned())
    };
    output.push_str(&format!(
        "Counts: {} session{} · {} snapshot row{} · {} custom agent{} · {} custom command file{} · {} MCP server{} ({} enabled)\n",
        count(counts.sessions),
        if counts.sessions == Some(1) { "" } else { "s" },
        count(counts.snapshots),
        if counts.snapshots == Some(1) { "" } else { "s" },
        count(counts.custom_agents),
        if counts.custom_agents == Some(1) { "" } else { "s" },
        count(counts.custom_commands),
        if counts.custom_commands == Some(1) { "" } else { "s" },
        count(counts.mcp_servers),
        if counts.mcp_servers == Some(1) { "" } else { "s" },
        count(counts.mcp_enabled),
    ));
    if !report.mcp.is_empty() {
        let servers: Vec<String> = report
            .mcp
            .iter()
            .map(|server| {
                format!(
                    "{} ({}, {})",
                    label(&server.name),
                    label(&server.transport),
                    if server.enabled {
                        "enabled"
                    } else {
                        "disabled"
                    }
                )
            })
            .collect();
        output.push_str(&format!("MCP: {}\n", servers.join(", ")));
    }
    output.push_str("\nChecks:\n");
    for check in &report.checks {
        output.push_str(&format!(
            "  [{}] {}: {}\n",
            check.level.label(),
            label(&check.name),
            label(&check.detail)
        ));
    }
    let errors = report.count(CheckLevel::Error);
    let warnings = report.count(CheckLevel::Warning);
    output.push_str(&format!(
        "\nResult: {} ({} error{}, {} warning{})\n",
        if report.ok { "ok" } else { "failed" },
        errors,
        if errors == 1 { "" } else { "s" },
        warnings,
        if warnings == 1 { "" } else { "s" },
    ));
    output
}
