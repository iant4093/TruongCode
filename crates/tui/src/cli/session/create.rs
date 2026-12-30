//! Reserve a real UUID before a script has a prompt to send. Never accept
//! a caller-supplied identity or reuse a deleted conversation's sidecars.

use super::super::{model, runtime, CliError, CliMode, FlagError, EXIT_SUCCESS};
use crate::{tui::sessions::validate_session_title, worktrees::WorkspaceDirectory};
use clap::Args;
use opencode_core::{normalize_path, AgentMode};
use opencode_integrations::config::{
    catalog_for, load_config, load_custom_agents, resolve_model, Config, ConfigPaths,
};
use opencode_storage::repository::{NewSession, SessionName, SqliteRepository, StorageError};
use serde_json::json;
use std::io::{self, Write};

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(super) struct NewArgs {
    /// One line, up to 120 characters. Defaults to "New session".
    #[arg(long, value_name = "TEXT")]
    title: Option<String>,
    /// Model ID or provider/ID. A supported #variant is saved for this chat.
    ///
    /// If the selected primary specifies a model, omit --model or choose
    /// that same model. Conflicting choices leave the chat unsaved.
    #[arg(long, short = 'm', value_name = "ID")]
    model: Option<String>,
    /// Choose build or read-only plan for this chat.
    ///
    /// With --mode alone, use the built-in primary. --agent plan conflicts
    /// with --mode build. The new chat saves the mode and agent for a later
    /// run --session or interactive launch.
    #[arg(long, value_enum)]
    mode: Option<CliMode>,
    /// Select build, read-only plan or a custom primary.
    #[arg(long, value_name = "NAME", long_help = super::super::PRIMARY_HELP)]
    agent: Option<String>,
    /// Print a JSON object containing session_id instead of the bare UUID.
    #[arg(long)]
    json: bool,
    /// Reserve a new local name such as ses_review for run -s.
    /// Fails if taken. The printed ID is always a fresh UUID.
    #[arg(long, value_name = "ses_NAME")]
    name: Option<SessionName>,
}

impl NewArgs {
    pub(super) fn requested_mode(&self) -> Result<Option<CliMode>, FlagError> {
        CliMode::requested(self.mode, self.agent.as_deref())
    }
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

struct Primary<'a> {
    mode: AgentMode,
    agent: Option<&'a str>,
    declared: Option<String>,
}

fn primary<'a>(
    paths: &ConfigPaths,
    config: &'a Config,
    mode: Option<CliMode>,
    agent: Option<&'a str>,
) -> Result<Primary<'a>, CliError> {
    let invalid =
        || error("Choose build, read-only plan or an available custom primary agent for --agent.");
    let implicit = mode.is_none() && agent.is_none();
    // Only explicit --agent plan can select a plan.md definition.
    let needs_files = match agent.map(str::trim) {
        Some(name) => name != "build",
        None => {
            implicit
                && !matches!(
                    config.default_agent.as_deref(),
                    None | Some("build" | "plan")
                )
        }
    };
    let definitions = if needs_files {
        load_custom_agents(paths).map_err(|_| invalid())?
    } else {
        Default::default()
    };
    let (mode, name) = if implicit {
        config
            .default_primary_agent(&definitions.agents)
            .unwrap_or((AgentMode::Build, "build"))
    } else {
        (
            mode.unwrap_or(CliMode::Build).as_agent_mode(),
            super::super::resolve_plan_alias(agent, definitions.plan_file_present)
                .unwrap_or("build"),
        )
    };
    if name == "build" {
        return Ok(Primary {
            mode,
            agent: None,
            declared: None,
        });
    }
    let definition = definitions
        .agents
        .get(name)
        .filter(|entry| entry.mode.is_primary_selectable())
        .ok_or_else(invalid)?;
    if implicit
        && !crate::tui::state::agent_label_check(paths)
            .is_some_and(|safe| safe(name) && definition.model.as_deref().is_none_or(safe))
    {
        return Err(error(
            "Cannot verify the default agent. Choose a primary with --agent.",
        ));
    }
    Ok(Primary {
        mode,
        agent: Some(name),
        declared: definition.model.clone(),
    })
}

pub(super) fn command(args: NewArgs) -> Result<i32, CliError> {
    let title = title(args.title.as_deref().unwrap_or("New session"))?;
    let mode = args.requested_mode()?;
    let root = runtime::current_workspace_root()?;
    let changed = || error("Cannot confirm the current workspace. Retry from its directory.");
    let workspace = WorkspaceDirectory::open(&root).map_err(|_| changed())?;
    let paths = runtime::config_paths(&root)?;
    // No provider construction, credential resolution, LSP or MCP startup.
    // Only implicit custom labels need a read-only privacy check.
    let config = load_config(&paths).map_err(|_| {
        error("Check the global and project configuration before creating a session.")
    })?;
    let catalog = catalog_for(&paths)
        .map_err(|_| error("Check the local model catalog before creating a session."))?;
    let Primary {
        mode,
        agent,
        declared,
    } = primary(&paths, &config, mode, args.agent.as_deref())?;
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
    let path = super::history_path(&paths)?;
    let repo = SqliteRepository::open_history(path).map_err(|_| super::history_unavailable())?;
    if !workspace.is_current() {
        return Err(changed());
    }
    let row = match (args.name.as_ref(), variant) {
        (Some(name), Some(model::Variant(effort))) => {
            repo.create_named_session_with_effort(&new, agent, name, effort)
        }
        (Some(name), None) => repo.create_named_session(&new, agent, name),
        (None, Some(model::Variant(effort))) => {
            repo.create_session_with_effort(&new, agent, None, &id, effort)
        }
        (None, None) => repo.create_session_with_settings(&new, agent, None),
    }
    .map_err(|err| match err {
        StorageError::SessionNameUnavailable => error(
            "That session name is unavailable. Choose a different --name or check session names.",
        ),
        _ => error("Cannot save the new chat. Check the local history and try again."),
    })?;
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
