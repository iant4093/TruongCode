//! Reserve a real UUID before a script has a prompt to send. Never accept
//! a caller-supplied identity or reuse a deleted conversation's sidecars.

use super::super::{model, runtime, CliError, CliMode, EXIT_SUCCESS};
use crate::{tui::sessions::validate_session_title, worktrees::WorkspaceDirectory};
use clap::Args;
use opencode_core::normalize_path;
use opencode_integrations::config::{
    catalog_for, load_config, load_custom_agents, resolve_model, ConfigPaths,
};
use opencode_storage::repository::{NewSession, SqliteRepository};
use serde_json::json;
use std::io::{self, Write};

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(super) struct NewArgs {
    /// One line, up to 120 characters. Defaults to "New session".
    #[arg(long, value_name = "TEXT")]
    title: Option<String>,
    /// Model ID or provider/ID. A supported #variant is saved for this chat.
    #[arg(long, short = 'm', value_name = "ID")]
    model: Option<String>,
    /// Use Build (default) or read-only Plan.
    #[arg(long, value_enum)]
    mode: Option<CliMode>,
    /// Select build, read-only plan (including a custom plan.md) or a custom primary.
    /// A custom primary's fixed model takes priority.
    #[arg(long, value_name = "NAME")]
    agent: Option<String>,
    /// Print a JSON object containing session_id instead of the bare UUID.
    #[arg(long)]
    json: bool,
}

fn error(message: &str) -> CliError {
    CliError::Message(message.to_owned())
}

pub(super) fn title(raw: &str) -> Result<String, CliError> {
    if raw
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(error(
            "--title must be one line without control characters.",
        ));
    }
    // Match the desktop's surrounding-whitespace handling for pasted text.
    let raw = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let title =
        validate_session_title(raw).map_err(|_| error("--title requires 1 to 120 characters."))?;
    // Desktop startup can prune an empty chat with either default title.
    if title.eq_ignore_ascii_case("untitled") {
        return Err(error(
            "Choose a different --title. Empty chats named Untitled can be removed during cleanup.",
        ));
    }
    Ok(title)
}

fn primary<'a>(
    paths: &ConfigPaths,
    agent: Option<&'a str>,
) -> Result<(Option<&'a str>, Option<String>), CliError> {
    if agent.is_none_or(|name| name.trim() == "build") {
        return Ok((None, None));
    }
    let invalid =
        || error("Choose build, read-only plan or an available custom primary agent for --agent.");
    let definitions = load_custom_agents(paths).map_err(|_| invalid())?;
    let Some(name) = super::super::resolve_plan_alias(agent, definitions.plan_file_present)
        .filter(|name| *name != "build")
    else {
        return Ok((None, None));
    };
    let definition = definitions
        .agents
        .get(name)
        .filter(|entry| entry.mode.is_primary_selectable())
        .ok_or_else(invalid)?;
    Ok((Some(name), definition.model.clone()))
}

pub(super) fn command(args: NewArgs) -> Result<i32, CliError> {
    let title = title(args.title.as_deref().unwrap_or("New session"))?;
    let mode = CliMode::requested(args.mode, args.agent.as_deref())?
        .unwrap_or(CliMode::Build)
        .as_agent_mode();
    let root = runtime::current_workspace_root()?;
    let changed = || error("Cannot confirm the current workspace. Retry from its directory.");
    let workspace = WorkspaceDirectory::open(&root).map_err(|_| changed())?;
    let paths = runtime::config_paths(&root)?;
    // No provider construction, auth lookup, LSP or MCP startup. Avoid
    // including private paths, model identifiers or agent bodies in errors.
    let config = load_config(&paths).map_err(|_| {
        error("Check the global and project configuration before creating a session.")
    })?;
    let catalog = catalog_for(&paths)
        .map_err(|_| error("Check the local model catalog before creating a session."))?;
    let (agent, declared) = primary(&paths, args.agent.as_deref())?;
    let requested = args
        .model
        .as_deref()
        .or(declared.as_deref())
        .or_else(|| config.model_id_for_mode(mode))
        .ok_or_else(|| {
            error("No model is configured. Pass --model with an ID from opencode-rs models --ids.")
        })?;
    let invalid =
        || error("Choose a unique, available model ID and a supported reasoning variant.");
    let (id, variant) = model::resolve(&catalog, requested).map_err(|_| invalid())?;
    // Settings and agent definitions hold literal IDs, while an explicit
    // --model may also include a provider qualifier and reasoning suffix.
    if args.model.is_none() && (id != requested || variant.is_some()) {
        return Err(invalid());
    }
    if declared.as_ref().is_some_and(|model| model != &id) {
        return Err(error(
            "The selected agent specifies its own model. Omit --model or choose the same model.",
        ));
    }
    let selected = resolve_model(&catalog, &id).map_err(|_| invalid())?;
    let project = config
        .reasoning_effort
        .filter(|e| selected.model.reasoning_efforts().contains(e));
    if config.project_effort && variant.as_ref().is_some_and(|v| v.0 != project) {
        return Err(error("This project's reasoning preference would override the requested variant. Choose a matching variant or omit the suffix."));
    }

    let new = NewSession::new(normalize_path(&root), &id)
        .with_title(title)
        .with_mode(mode);
    if !workspace.is_current() {
        return Err(changed());
    }
    let path = super::history_directory(&paths)?.join(runtime::DB_FILENAME);
    let repo = SqliteRepository::open_history(path).map_err(|_| super::history_unavailable())?;
    if !workspace.is_current() {
        return Err(changed());
    }
    let row = match variant {
        Some(model::Variant(effort)) => {
            repo.create_session_with_effort(&new, agent, None, &id, effort)?
        }
        None => repo.create_session_with_settings(&new, agent, None)?,
    };
    // The row is already committed. A failed receipt must not delete a
    // conversation another client could now be using.
    let mut stdout = io::stdout().lock();
    let written = if args.json {
        writeln!(stdout, "{}", json!({"session_id": row.id}))
    } else {
        writeln!(stdout, "{}", row.id)
    };
    written.and_then(|()| stdout.flush()).map_err(|_| error("The chat was saved but its ID could not be printed. Check session list --full before retrying."))?;
    Ok(EXIT_SUCCESS)
}
