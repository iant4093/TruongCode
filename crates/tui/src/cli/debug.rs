//! Local diagnostics. Only the paths command prints paths. Configuration
//! output projects a fixed set of counts, booleans and closed enums. Never
//! serialize a loaded config, parser diagnostic or warning directly.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use opencode_core::agent::AutoCompaction;
use opencode_core::permission::{
    engine::validate_permission_glob, PermissionEffect, PermissionRule, PermissionScope,
};
use opencode_integrations::config::{
    load_config, load_config_documents, ConfigError, ConfigLoader, ConfigPaths, LoadedConfig,
    SystemPromptSource, APP_DIR,
};
use serde_json::{json, Value};

use super::{display, inventory, print_json_listing, print_listing, runtime, CliError};

const PATH_NAMES: [&str; 10] = [
    "home", "data", "config", "cache", "state", "tmp", "bin", "log", "repos", "db",
];

/// Public fields and row layout for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum DebugFormat {
    /// A native summary of effective settings or agent identities.
    Summary,
    /// An ordered array of redacted configuration documents or public agent details.
    #[value(name = "opencode")]
    OpenCode,
}

/// Offline diagnostics that do not start a provider, agent, or integration.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum DebugCommand {
    /// Show local storage paths. Supply a name for just that path.
    ///
    /// Set OPENCODE_RS_DB=history/work.db to keep a separate local chat
    /// history. Settings, accounts and project approvals stay shared.
    /// Use a short lowercase name. Clear the variable to return to the
    /// default history. The db path is shown even before the first chat.
    Paths {
        /// Path to print. The log is the debug log file and repos is the worktree root.
        #[arg(value_parser = PATH_NAMES)]
        name: Option<String>,
        /// Print the selected paths as a JSON object.
        #[arg(long)]
        json: bool,
    },
    /// List agent identities, scopes and how --agent plan resolves.
    /// Default output omits descriptions and model IDs. Use --format opencode
    /// to include the public descriptions, model overrides and tool summaries
    /// shown by agents list. Prompts and private settings are always omitted.
    Agents {
        /// Select the summary or an array of agent records ordered by ID.
        #[arg(long, value_enum, default_value = "summary")]
        format: DebugFormat,
        /// Print compact JSON instead of pretty-printed JSON.
        #[arg(long)]
        json: bool,
    },
    /// Summarize configuration sources, trust boundaries and effective settings.
    ///
    /// To adjust generation timeouts in global config.toml, set headers_ms,
    /// stream_idle_ms or error_body_ms in `[provider_timeouts]`. Each is a
    /// positive whole number of milliseconds. Stream activity resets the idle
    /// timer. These settings do not limit the total length of a response.
    Config {
        /// Use opencode for a redacted array of project, global and default settings.
        /// File names are relative to each scope. Only present documents are included.
        #[arg(
            long,
            value_enum,
            default_value = "summary",
            conflicts_with = "permissions"
        )]
        format: DebugFormat,
        /// Show only configured permission rules in evaluation order. Resource filters stay hidden.
        /// Excludes saved approvals and agent policies. Target-specific restrictions still apply.
        #[arg(long)]
        permissions: bool,
        /// Print compact JSON instead of pretty-printed JSON.
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn command(args: DebugCommand) -> Result<i32, CliError> {
    let root = runtime::current_workspace_root()
        .map_err(|_| CliError::Message("Could not resolve the workspace directory.".into()))?;
    let paths = runtime::config_paths(&root).map_err(|_| {
        let hint=if std::env::var_os("OPENCODE_RS_DB").is_some(){
            "Could not resolve the local configuration directories. Check OPENCODE_RS_DB (history/<name>.db) and the workspace location."
        }else{"Could not resolve the local configuration directories."};
        CliError::Message(hint.into())
    })?;
    let (report, compact) = match args {
        DebugCommand::Paths { name, json } => return show_paths(&paths, name.as_deref(), json),
        DebugCommand::Agents {
            format: DebugFormat::Summary,
            json,
        } => (agent_report(&paths)?, json),
        DebugCommand::Agents {
            format: DebugFormat::OpenCode,
            json,
        } => return agent_array(&paths, json),
        DebugCommand::Config {
            format: DebugFormat::OpenCode,
            json,
            ..
        } => (document_report(&paths)?, json),
        DebugCommand::Config {
            permissions: true,
            json,
            ..
        } => (permission_report(&paths)?, json),
        DebugCommand::Config {
            permissions: false,
            json,
            ..
        } => {
            let loaded = ConfigLoader::new(paths.clone())
                .load()
                .map_err(|err| config_error(&paths, &err))?;
            (config_report(&loaded), json)
        }
    };
    print_report(&report, compact)
}

fn print_report(report: &impl serde::Serialize, compact: bool) -> Result<i32, CliError> {
    if compact {
        print_json_listing(report)
    } else {
        let pretty = serde_json::to_string_pretty(report)?;
        print_listing(|out| writeln!(out, "{pretty}"))
    }
}

fn show_paths(paths: &ConfigPaths, name: Option<&str>, json: bool) -> Result<i32, CliError> {
    fn env_path(key: &str) -> Option<PathBuf> {
        std::env::var_os(key)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }
    let base = directories::BaseDirs::new();
    let home = env_path(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .or_else(|| base.as_ref().map(|b| b.home_dir().to_owned()));
    let cache = env_path("XDG_CACHE_HOME").map(|dir| dir.join(APP_DIR));
    // Windows uses LocalAppData for both data and cache. ConfigPaths
    // already resolves LOCALAPPDATA and the USERPROFILE fallback without
    // requiring the shell's Known Folders APIs to be available.
    #[cfg(windows)]
    let cache = Some(cache.unwrap_or_else(|| paths.data_dir.clone()));
    #[cfg(not(windows))]
    let cache = cache.or_else(|| base.as_ref().map(|b| b.cache_dir().join(APP_DIR)));
    let state = opencode_storage::snapshots::default_state_root().map(|dir| dir.join(APP_DIR));
    let bin = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned));
    let mut selected = BTreeMap::new();
    let mut lines = Vec::new();
    for key in PATH_NAMES {
        if name.is_some_and(|n| n != key) {
            continue;
        }
        let path = match key {
            "home" => home.clone(),
            "data" => Some(paths.data_dir.clone()),
            "config" => Some(paths.global_config_dir.clone()),
            "cache" => cache.clone(),
            "state" => state.clone(),
            "tmp" => Some(std::env::temp_dir()),
            "bin" => bin.clone(),
            "log" => state.as_ref().map(|dir| dir.join("debug.log")),
            "repos" => Some(paths.data_dir.join("worktrees")),
            "db" => Some(runtime::database_path(paths)),
            _ => None,
        }
        .ok_or_else(|| CliError::Message(format!("Could not locate the {key} path.")))?;
        if json {
            selected.insert(key, path);
        } else {
            let shown = path.to_string_lossy();
            lines.push(if name.is_some() {
                display::label(&shown).into_owned()
            } else {
                format!("{key:<10} {}", display::label(&shown))
            });
        }
    }
    if json {
        print_json_listing(&selected)
    } else {
        print_listing(|out| {
            for line in lines {
                writeln!(out, "{line}")?;
            }
            Ok(())
        })
    }
}

pub(super) fn config_error(paths: &ConfigPaths, error: &ConfigError) -> CliError {
    let (problem, path) = match error {
        ConfigError::Read { path, .. } => ("Could not read", path),
        ConfigError::Parse { path, .. } => ("Could not parse", path),
        ConfigError::Invalid { path, .. } => ("Invalid setting in", path),
        _ => return CliError::Message("Could not load local configuration.".into()),
    };
    let source = if path == &paths.global_config {
        "global config.toml"
    } else if path == &paths.project_config {
        "project opencode.toml"
    } else if path == &paths.user_model_catalog() || paths.model_catalog.as_ref() == Some(path) {
        "the model catalog"
    } else if path.starts_with(&paths.global_config_dir) {
        "a global configuration source"
    } else if path.starts_with(&paths.workspace_root) {
        "a workspace configuration source"
    } else {
        "a configuration source"
    };
    CliError::Message(format!(
        "{problem} {source}. Details withheld to protect sensitive values."
    ))
}

fn agent_array(paths: &ConfigPaths, compact: bool) -> Result<i32, CliError> {
    // Keep the wire order stable and limit this to fields validated by
    // agents list, even if the loader adds new private settings later.
    #[derive(serde::Serialize)]
    struct Entry<'a> {
        id: &'a str,
        name: &'a str,
        mode: &'a str,
        description: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<&'a str>,
        scope: &'a str,
        built_in: bool,
        tool_summary: &'a str,
    }
    let (mut list, _) = inventory::agent_inventory(paths, inventory::AgentProjection::Full)?;
    list.agents.sort_by(|a, b| a.name.cmp(&b.name));
    let entries: Vec<_> = list
        .agents
        .iter()
        .map(|row| Entry {
            id: &row.name,
            name: &row.name,
            mode: &row.mode,
            description: &row.description,
            model: row.model.as_deref(),
            scope: &row.scope,
            built_in: row.built_in,
            tool_summary: &row.tools,
        })
        .collect();
    print_report(&entries, compact)
}

fn agent_report(paths: &ConfigPaths) -> Result<Value, CliError> {
    let (mut list, plan) =
        inventory::agent_inventory(paths, inventory::AgentProjection::DiagnosticNames)?;
    list.agents.sort_by(|a, b| a.name.cmp(&b.name));
    let agents: Vec<_> = list
        .agents
        .iter()
        .map(|agent| {
            json!({
                "name": agent.name,
                "scope": agent.scope,
                "mode": agent.mode,
                "built_in": agent.built_in,
                "model_configured": agent.model.is_some()
            })
        })
        .collect();
    Ok(json!({"agents": agents, "notice_count":list.notices.len(), "plan_selection": plan}))
}

fn checked_rules<'a>(
    entries: impl IntoIterator<Item = &'a PermissionRule>,
) -> Result<Vec<Value>, CliError> {
    let mut rules = Vec::new();
    for rule in entries {
        // The engine compiles these after loading settings, and its raw error
        // includes the pattern. Never print a partial or unusable policy.
        validate_permission_glob(&rule.pattern).map_err(|_| {
            let layer = match rule.scope {
                PermissionScope::Global => "global",
                PermissionScope::Project => "project",
            };
            CliError::Message(format!(
                "Invalid {layer} permission filter for {}.",
                rule.action
            ))
        })?;
        let resource = match rule.pattern.as_str() {
            "*" | "**" => "catch_all",
            _ => "filtered",
        };
        rules.push(json!({
            "scope": rule.scope,
            "action": rule.action,
            "effect": rule.effect,
            "resource": resource,
        }));
    }
    Ok(rules)
}

fn document_report(paths: &ConfigPaths) -> Result<Value, CliError> {
    // Inspect only known scalar fields. Even server names, header keys and
    // resource filters may contain private data, as can the parent paths.
    let (config, documents) =
        load_config_documents(paths).map_err(|err| config_error(paths, &err))?;
    let mut rows = Vec::with_capacity(documents.len() + 1);
    for doc in documents {
        let path = match doc.scope {
            PermissionScope::Project => "opencode.toml",
            PermissionScope::Global => "config.toml",
        };
        let rules = checked_rules(
            config
                .permission_rules()
                .iter()
                .filter(|rule| rule.scope == doc.scope),
        )?;
        let mut info = serde_json::Map::new();
        if !rules.is_empty() {
            info.insert("permissions".into(), Value::Array(rules));
        }
        for (name, value) in [
            ("max_steps_per_turn", json!(doc.max_steps_per_turn)),
            ("auto_compaction", json!(doc.auto_compaction)),
            ("background_compaction", json!(doc.background_compaction)),
            ("compaction_threshold", json!(doc.compaction_threshold)),
        ] {
            if !value.is_null() {
                info.insert(name.into(), value);
            }
        }
        if doc.mcp_server_count > 0 {
            info.insert("mcp_server_count".into(), json!(doc.mcp_server_count));
        }
        let limits = doc.provider_timeouts;
        let mut timeout = serde_json::Map::new();
        for (name, value) in [
            ("headers_ms", limits.headers_ms),
            ("stream_idle_ms", limits.stream_idle_ms),
            ("error_body_ms", limits.error_body_ms),
        ] {
            if let Some(value) = value {
                timeout.insert(name.into(), json!(value));
            }
        }
        if !timeout.is_empty() {
            info.insert("provider_timeouts".into(), Value::Object(timeout));
        }
        rows.push(
            json!({"type":"document","scope":doc.scope,"path":path,"redacted":true,"info":info}),
        );
    }
    rows.push(json!({"type":"default","info":{}}));
    Ok(Value::Array(rows))
}

fn permission_report(paths: &ConfigPaths) -> Result<Value, CliError> {
    // Use the same resolved layers as the runtime. Their order already accounts
    // for specificity, equal-priority declarations and discarded project grants.
    let config = load_config(paths).map_err(|err| config_error(paths, &err))?;
    let rules = checked_rules(config.permission_rules())?;
    Ok(json!({
        "redacted": true,
        "scope": "configuration_only",
        "precedence": {
            "order": "global_then_project",
            "ordinary_rules": "last_match_wins",
            "matching_global_deny": "always_wins",
            "no_match": PermissionEffect::Ask,
            "project_allow": "ignored",
            "target_specific_restrictions": "still_apply",
        },
        "rules": rules,
    }))
}

fn config_report(loaded: &LoadedConfig) -> Value {
    let config = &loaded.config;
    let timeouts = crate::runtime::provider_timeouts(config);
    let reserve = config.compaction_buffer.map(|buffer| {
        use opencode_core::agent::CompactionBuffer;
        match buffer {
            CompactionBuffer::Tokens(tokens) => json!(tokens),
            CompactionBuffer::Percent(share) => json!(format!("{share}%")),
        }
    });
    let compaction_policy = match config.auto_compaction {
        AutoCompaction::Metered => "metered",
        AutoCompaction::FullContext => "full_context",
        AutoCompaction::Manual => "manual",
    };
    let paths = &loaded.paths;
    let prompt = match loaded.system_prompt.source {
        SystemPromptSource::Global => "global",
        SystemPromptSource::Project => "project",
        SystemPromptSource::Bundled => "bundled",
    };
    let catalog = if paths.model_catalog.is_some() {
        "external"
    } else if paths.user_model_catalog().is_file() {
        "bundled_with_overlay"
    } else {
        "bundled"
    };
    let layers: Vec<_> = loaded
        .instructions
        .files
        .iter()
        .map(|file| file.scope)
        .collect();
    let permissions = |scope: PermissionScope| {
        let count = |effect| {
            config
                .permissions
                .iter()
                .filter(|rule| rule.scope == scope && rule.effect == effect)
                .count()
        };
        json!({"allow":count(PermissionEffect::Allow), "ask":count(PermissionEffect::Ask), "deny":count(PermissionEffect::Deny)})
    };
    json!({
        "redacted": true,
        "sources": {
            "global_config": paths.global_config.is_file(),
            "project_config": paths.project_config.is_file(),
            "model_catalog": catalog,
            "system_prompt": prompt,
            "instructions": layers,
        },
        "trust": {
            "mcp_servers": "global_only",
            "formatter_commands": "global_only",
            "language_server_commands": "global_only",
            "openai_decisions": "global_opt_in_project_veto",
            "google_decisions": "global_opt_in_project_veto",
            "compatible_skills": "global_opt_in_project_veto",
            "subagent_depth": "global_opt_in_project_veto",
            "background_compaction": "global_opt_in_project_veto",
            "compaction_model": "global_only",
            "native_compaction_models": "global_only",
            "session_control": "global_opt_in_project_veto",
            "provider_timeouts":"global_only",
            "websearch_provider": "global_only",
            "project_permissions": "narrowing_only",
            "worktree_startup": "project_only",
        },
        "effective": {
            "default_model_configured": config.default_model.is_some(),
            "title_model_configured": config.title_model.is_some(),
            "agent_model_overrides": {
                "build": config.agents.build.is_some(),
                "plan": config.agents.plan.is_some(),
                "explore": config.agents.explore.is_some(),
                "general": config.agents.general.is_some(),
            },
            "provider_timeouts":{
                "headers_ms":timeouts.headers.as_millis(),
                "stream_idle_ms":timeouts.stream_idle.as_millis(),
                "error_body_ms":timeouts.error_body.as_millis(),
            },
            "max_steps_per_turn": config.max_steps_per_turn,
            "compaction_threshold": config.compaction_threshold,
            "compaction_buffer": reserve,
            "compaction_keep_tokens": config.compaction_keep_tokens,
            "compaction_model_configured": config.compaction_model.is_some(),
            "native_compaction_models": config.native_compaction_models.len(),
            "auto_compaction": config.auto_compaction != AutoCompaction::Manual,
            "compaction_policy": compaction_policy,
            "background_compaction": config.background_compaction,
            "reasoning_effort": config.reasoning_effort,
            "websearch_provider": config.websearch_provider.id(),
            "worktree_startup_configured": config.worktree.startup.is_some(),
            "permissions": {
                "global": permissions(PermissionScope::Global),
                "project": permissions(PermissionScope::Project),
            },
            "formatters": config.formatters.len(),
            "language_servers": config.lsp.servers.len(),
            "lsp_tool": config.lsp.navigation_enabled,
            "openai_decisions": config.openai_decisions,
            "google_decisions": config.google_decisions,
            "compatible_skills": config.compatible_skills,
            "subagent_depth": config.subagent_depth,
            "session_control": config.session_control,
            "mcp_servers": config.mcp_servers.len(),
            "enabled_mcp_servers": config.mcp_servers.values().filter(|s| s.enabled).count(),
            "providers": loaded.catalog.providers.len(),
            "models": loaded.catalog.models.len(),
            "custom_agents": loaded.custom_agents.len(),
            "agent_notices": loaded.custom_agent_notices.len(),
            "commands": loaded.commands.len(),
            "skills": loaded.skills.len(),
        },
    })
}
