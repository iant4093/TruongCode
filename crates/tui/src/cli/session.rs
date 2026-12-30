//! Local session management without loading providers or modifying a checkout.

use clap::{Args, Subcommand, ValueEnum};
use opencode_core::normalize_path;
use opencode_storage::fork_origin::{
    read_named_session_lineage, read_session_lineage, ForkBoundary,
};
use opencode_storage::repository::{SessionRecord, SqliteRepository};
use serde_json::json;
use std::io::IsTerminal;
use uuid::Uuid;

use crate::worktrees::WorkspaceDirectory;

mod create;
mod names;

use super::{
    export_command, import_command, runtime, sessions_command, write_mutation_receipt, CliError,
    ExportArgs, FlagError, ImportArgs, SessionInventory, SessionsArgs, EXIT_SUCCESS,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ListFormat {
    Table,
    Json,
    /// OpenCode JSON summaries with local UUIDs. Use --project for stable local project IDs.
    #[value(name = "opencode")]
    OpenCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum ImportFormat {
    #[value(name = "opencode")]
    OpenCode,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
struct SessionImport {
    #[command(flatten)]
    options: ImportArgs,
    /// Require a current OpenCode export and import only visible, settled text.
    /// Implies --skip-existing. Print the new local UUID or a duplicate notice.
    #[arg(long, value_enum, conflicts_with_all = ["json", "from_opencode", "include_media"])]
    format: Option<ImportFormat>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
struct ListArgs {
    #[command(flatten)]
    options: SessionsArgs,
    /// Maximum rows after workspace and archive filtering. Defaults to 100 outside search.
    /// An explicit count prints the table directly. Search still uses the pager.
    #[arg(short = 'n', long, conflicts_with = "limit", value_parser = clap::value_parser!(u32).range(1..))]
    max_count: Option<u32>,
    /// Output format. Defaults to a table.
    #[arg(long, value_enum, conflicts_with_all = ["json","ids"])]
    format: Option<ListFormat>,
    /// Include projectId with --format opencode. Select current, all, or a full local project ID.
    /// IDs group stored workspace paths, even if the folder is no longer mounted.
    #[arg(long, value_name = "current|all|ID")]
    project: Option<String>,
}

/// Local session operations.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SessionArgs {
    #[command(subcommand)]
    operation: Operation,
    /// A reviewed wizard command keeps its original selection.
    #[arg(skip)]
    pub(super) wizard_reviewed: bool,
}

impl SessionArgs {
    pub(super) fn validate_review(&self) -> Result<(), FlagError> {
        if let Operation::New(args) = &self.operation {
            args.requested_mode()?;
        }
        self.validate_list()
    }

    pub(super) fn validate_list(&self) -> Result<(), FlagError> {
        let Operation::List(args) = &self.operation else {
            return Ok(());
        };
        if args.format == Some(ListFormat::OpenCode) && args.options.search.is_some() {
            return Err(FlagError::new("search", "--format opencode cannot be used with --search. Use --format json for search results."));
        }
        if let Some(value) = args.project.as_deref() {
            if args.format != Some(ListFormat::OpenCode) {
                return Err(FlagError::new(
                    "project",
                    "--project requires --format opencode.",
                ));
            }
            let id = value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit());
            if !matches!(value, "current" | "all") && !id {
                return Err(FlagError::new("project", "Choose --project current, all, or the full projectId from session list --format opencode --project all."));
            }
        }
        Ok(())
    }

    pub(super) fn explicit_log_only(&self) -> bool {
        matches!(
            self.operation,
            Operation::List(_)
                | Operation::Names(_)
                | Operation::Lineage { .. }
                | Operation::Export(_)
                | Operation::Import(_)
                | Operation::Rename { .. }
        )
    }

    pub(super) fn creates_session(&self) -> bool {
        matches!(self.operation, Operation::New(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
struct ArchiveArgs {
    /// Top-level session UUID or exact local name in the current workspace.
    #[arg(value_name = "UUID|ses_NAME")]
    id: super::LaunchSession,
    /// Emit the session ID and resulting archive status as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
enum Operation {
    /// List active top-level chats in this workspace (newest 100 by default) or search in batches.
    List(ListArgs),
    /// List local ses_NAME selectors, full UUIDs and archive state in this workspace.
    ///
    /// Includes active and archived top-level chats in name order. Does not
    /// print titles or transcript text. To resolve one name, pass it with --ids.
    Names(names::NamesArgs),
    /// Save an empty local chat and print a fresh UUID for run --session.
    ///
    /// Uses this workspace's model settings without contacting a provider
    /// or starting tools. No API key is needed until you run a turn. The
    /// new active chat is eligible for --continue.
    #[command(visible_alias = "create")]
    New(create::NewArgs),
    /// Rename an active top-level chat here without sending a prompt.
    ///
    /// Updates the chat's activity time, so it can become the next chat
    /// selected by --continue. No API key is required.
    Rename {
        /// Top-level session UUID or exact local name in this workspace.
        #[arg(value_name = "UUID|ses_NAME")]
        id: super::LaunchSession,
        /// A different one-line title, up to 120 characters.
        #[arg(long, value_name = "TEXT")]
        title: String,
        /// Print only session_id and renamed as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the direct fork source and copies in this workspace.
    ///
    /// Use the UUID or the exact local name from `session names`.
    /// Both forms are read-only and work even after a title change.
    #[command(
        after_help = "Examples\n  opencode-rs session lineage <UUID> --json\n  opencode-rs session lineage ses_review"
    )]
    Lineage {
        /// Top-level session UUID or exact local name in this workspace.
        #[arg(value_name = "UUID|ses_NAME")]
        id: super::LaunchSession,
        /// Output fork IDs, source boundaries and copied message counts as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Export a chat as JSON to stdout or a file.
    ///
    /// Without an ID, choose a chat on interactive stdin and stderr. You can
    /// redirect stdout. If stdin or stderr is redirected, the default is the
    /// latest active chat in this workspace.
    ///
    /// --json and --wizard also default to the latest active chat. Use --pick
    /// to choose interactively. Recording exports require an ID or --pick.
    Export(ExportArgs),
    /// Import a JSON export into this workspace.
    Import(SessionImport),
    /// Archive a session so --continue will skip it.
    Archive(ArchiveArgs),
    /// Return an archived session to the active list.
    Unarchive(ArchiveArgs),
    /// Permanently delete a local conversation and all of its child sessions.
    Delete {
        /// Top-level session UUID or exact local name in the current workspace.
        #[arg(value_name = "UUID|ses_NAME")]
        id: super::LaunchSession,
        /// Confirm deletion of the conversation, child sessions and snapshot records.
        #[arg(long, required = true)]
        yes: bool,
        /// Emit a JSON object including the total number of sessions deleted.
        #[arg(long)]
        json: bool,
    },
}

pub(super) fn history_unavailable() -> CliError {
    CliError::Message(
        "Cannot open local session history. Check the database and its SQLite files.".into(),
    )
}

/// Bind the file and the directory used by the export picker to the same
/// runtime path. Only the parent may expand a platform alias or short name.
pub(super) fn history_path(
    paths: &opencode_integrations::config::ConfigPaths,
) -> Result<std::path::PathBuf, CliError> {
    runtime::validate_history(paths).map_err(|_| history_unavailable())?;
    let selected = runtime::database_path(paths);
    let directory = selected.parent().ok_or_else(history_unavailable)?;
    let name = selected.file_name().ok_or_else(history_unavailable)?;
    let absolute = std::path::absolute(directory).map_err(|_| history_unavailable())?;
    let checked =
        crate::worktrees::checked_user_directory(&absolute).map_err(|_| history_unavailable())?;
    Ok(checked.join(name))
}

pub(super) fn existing_repository(
    paths: &opencode_integrations::config::ConfigPaths,
) -> Result<Option<SqliteRepository>, CliError> {
    SqliteRepository::open_existing(history_path(paths)?).map_err(|_| history_unavailable())
}

// Derive the local project ID from the same normalized path as snapshots.
// Never canonicalize a stored path or inspect another project's checkout.
pub(super) fn project_id(row: &SessionRecord) -> String {
    opencode_storage::snapshots::workspace_hash(std::path::Path::new(&row.workspace_path))
}

// An empty title is the storage sentinel for an unnamed session. Keep the
// original summary shape unless project selection was requested.
pub(super) fn opencode_summaries(
    rows: &[SessionRecord],
    projects: bool,
) -> Result<String, serde_json::Error> {
    #[derive(serde::Serialize)]
    struct Summary<'a> {
        id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<&'a str>,
        updated: i64,
        created: i64,
        #[serde(rename = "projectId", skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
        directory: &'a str,
    }

    let summaries: Vec<_> = rows
        .iter()
        .map(|row| Summary {
            id: row.id,
            title: (!row.title.is_empty()).then_some(row.title.as_str()),
            updated: row.updated_at,
            created: row.created_at,
            project_id: projects.then(|| project_id(row)),
            directory: &row.workspace_path,
        })
        .collect();
    serde_json::to_string_pretty(&summaries)
}

pub(super) async fn command(args: SessionArgs, explicit_log: bool) -> Result<i32, CliError> {
    let (selector, yes, json) = match args.operation {
        Operation::New(args) => return create::command(args),
        Operation::Names(args) => return names::command(args),
        Operation::Rename { id, title, json } => return rename_command(id, &title, json),
        Operation::List(args) => {
            let mut options = args.options;
            options.json |= args.format == Some(ListFormat::Json);
            options.limit = args
                .max_count
                .or(options.limit)
                .or_else(|| options.search.is_none().then_some(100));
            let inventory = if args.format == Some(ListFormat::OpenCode) {
                SessionInventory::OpenCode(args.project)
            } else if args.max_count.is_some() {
                SessionInventory::CountedWorkspace
            } else {
                SessionInventory::Workspace
            };
            return sessions_command(options, inventory).await;
        }
        Operation::Lineage { id, json } => return lineage_command(id, json),
        Operation::Export(mut export) => {
            let mut mode = super::export_pick::Mode::Required;
            if !args.wizard_reviewed
                && !export.json
                && !export.include_recordings
                && export.session.is_none()
                && export.session_flag.is_none()
                && super::export_pick::interactive()
            {
                if !explicit_log
                    && !export.pick
                    && !export.sanitize
                    && !export.to_opencode
                    && export.output.is_none()
                    && std::io::stdout().is_terminal()
                {
                    mode = super::export_pick::Mode::BareConsole;
                }
                export.pick = true;
            }
            return export_command(export, mode).await;
        }
        Operation::Import(args) => return import_command(args.options, args.format).await,
        Operation::Archive(args) => return archive_command(args, true),
        Operation::Unarchive(args) => return archive_command(args, false),
        Operation::Delete { id, yes, json } => (id, yes, json),
    };
    if !yes {
        return Err(CliError::Message(
            "Confirm session deletion with --yes.".into(),
        ));
    }
    let workspace = runtime::current_workspace_root()?;
    let unavailable = || {
        let target = match &selector {
            super::LaunchSession::Id(id) => format!("session {id}"),
            super::LaunchSession::Named(_) => "named session".to_owned(),
        };
        CliError::Message(format!(
            "Cannot delete {target}. Choose a top-level session whose entire conversation belongs to this workspace."
        ))
    };
    let db = existing_repository(&runtime::config_paths(&workspace)?)?.ok_or_else(unavailable)?;
    let workspace = normalize_path(&workspace);
    let (id, deleted) = match &selector {
        super::LaunchSession::Id(id) => db
            .delete_workspace_session_tree(*id, &workspace)?
            .map(|count| (*id, count)),
        super::LaunchSession::Named(name) => db
            .delete_named_session_tree(name, &workspace)
            .map_err(|_| history_unavailable())?,
    }
    .ok_or_else(unavailable)?;
    let receipt = if json {
        json!({"deleted": true, "session_id": id, "deleted_sessions": deleted}).to_string()
    } else if deleted == 1 {
        format!("Deleted local session {id}.")
    } else {
        format!("Deleted local conversation {id} ({deleted} sessions including children).")
    };
    write_mutation_receipt(
        std::io::stdout().lock(),
        receipt,
        "The conversation was deleted but printing failed. Check session list --full before retrying.",
    )
}

fn rename_unavailable() -> CliError {
    CliError::Message(
        "Cannot rename this chat. Choose an active top-level session in this workspace and check that it has not changed.".into(),
    )
}

fn rename_command(
    selector: super::LaunchSession,
    title: &str,
    json: bool,
) -> Result<i32, CliError> {
    use std::io::{self, Write};

    let title = create::title(title)?;
    let root = runtime::current_workspace_root().map_err(|_| rename_unavailable())?;
    let directory = WorkspaceDirectory::open(&root).map_err(|_| rename_unavailable())?;
    let paths = runtime::config_paths(&root).map_err(|_| rename_unavailable())?;
    let repo = existing_repository(&paths)?.ok_or_else(rename_unavailable)?;
    let workspace = normalize_path(&root);
    let row = match &selector {
        super::LaunchSession::Id(id) => review_rename(&repo, &workspace, *id)?,
        super::LaunchSession::Named(name) => {
            let named = repo
                .named_session(name, &workspace)
                .map_err(|_| rename_unavailable())?
                .ok_or_else(rename_unavailable)?;
            let reviewed = review_rename(&repo, &workspace, named.id)?;
            if reviewed.created_at != named.created_at {
                return Err(rename_unavailable());
            }
            reviewed
        }
    };
    let id = row.id;
    if row.title == title {
        return Err(CliError::Message(
            "This chat already has that title. Choose a different --title.".into(),
        ));
    }
    if !directory.is_current() {
        return Err(rename_unavailable());
    }
    if let Some(name) = selector.name() {
        repo.rename_reviewed_named_session(name, &row, &title)
            .map_err(|_| rename_unavailable())?
            .ok_or_else(rename_unavailable)?;
    } else {
        apply_rename(&repo, &row, &title)?;
    }

    // The change is already committed. Report delivery separately, and
    // never put either title or the workspace on the output streams.
    let mut out = io::stdout().lock();
    let receipt = if json {
        writeln!(out, "{}", json!({"session_id": id, "renamed": true}))
    } else {
        writeln!(out, "Renamed local session {id}.")
    };
    receipt.and_then(|()| out.flush()).map_err(|_| {
        CliError::Message(
            "The chat was renamed but printing failed. Check session list --full before retrying."
                .into(),
        )
    })?;
    Ok(EXIT_SUCCESS)
}

fn review_rename(
    repo: &SqliteRepository,
    workspace: &str,
    id: Uuid,
) -> Result<SessionRecord, CliError> {
    // Check visibility before reading a title, including for empty chats.
    let (_, _, created) = repo
        .unarchived_session_owners(&[id], false)
        .map_err(|_| rename_unavailable())?
        .pop()
        .filter(|(_, owner, _)| owner == workspace)
        .ok_or_else(rename_unavailable)?;
    repo.get_session(id)
        .map_err(|_| rename_unavailable())?
        .filter(|row| {
            row.parent_id.is_none() && row.workspace_path == workspace && row.created_at == created
        })
        .ok_or_else(rename_unavailable)
}

fn apply_rename(
    repo: &SqliteRepository,
    expected: &SessionRecord,
    title: &str,
) -> Result<(), CliError> {
    // Recheck identity, previous title and active status in the write
    // transaction. A later message alone does not invalidate the rename.
    repo.rename_reviewed_session(expected, title)
        .map_err(|_| rename_unavailable())?
        .map(|_| ())
        .ok_or_else(rename_unavailable)
}

fn archive_command(args: ArchiveArgs, archived: bool) -> Result<i32, CliError> {
    let workspace = runtime::current_workspace_root()?;
    let missing = || selector_unavailable(&args.id);
    let repo = existing_repository(&runtime::config_paths(&workspace)?)?.ok_or_else(missing)?;
    let key = normalize_path(&workspace);
    let id = match &args.id {
        super::LaunchSession::Id(id) => {
            set_archived(&repo, *id, &key, archived)?;
            *id
        }
        super::LaunchSession::Named(name) => repo
            .set_named_session_archived(name, &key, archived)
            .map_err(|_| history_unavailable())?
            .ok_or_else(missing)?,
    };
    let receipt = if args.json {
        json!({"session_id": id, "archived": archived}).to_string()
    } else {
        let action = if archived { "Archived" } else { "Unarchived" };
        format!("{action} local session {id}.")
    };
    let failed = if archived {
        "The chat was archived but printing failed. Check session list --archived --full before retrying."
    } else {
        "The chat was unarchived but printing failed. Check session list --full before retrying."
    };
    write_mutation_receipt(std::io::stdout().lock(), receipt, failed)
}

fn selector_unavailable(selector: &super::LaunchSession) -> CliError {
    match selector {
        super::LaunchSession::Id(id) => unavailable(*id),
        super::LaunchSession::Named(_) => CliError::Message(
            "Choose a named top-level session in this workspace. That name is unavailable.".into(),
        ),
    }
}

fn unavailable(id: Uuid) -> CliError {
    CliError::Message(format!(
        "Choose a top-level session in this workspace. Session {id} is unavailable."
    ))
}

pub(super) fn set_archived(
    repo: &SqliteRepository,
    id: Uuid,
    workspace: &str,
    archived: bool,
) -> Result<(), CliError> {
    if !repo.set_workspace_session_archived(id, workspace, archived)? {
        return Err(unavailable(id));
    }
    Ok(())
}

fn lineage_command(selector: super::LaunchSession, json: bool) -> Result<i32, CliError> {
    use std::io::Write;

    let workspace = runtime::current_workspace_root()?;
    let path = runtime::database_path(&runtime::config_paths(&workspace)?);
    let key = normalize_path(&workspace);
    let links = match &selector {
        super::LaunchSession::Id(id) => read_session_lineage(&path, *id, &key),
        super::LaunchSession::Named(name) => read_named_session_lineage(&path, name, &key),
    }
    .map_err(|_| history_unavailable())?
    .ok_or_else(|| selector_unavailable(&selector))?;
    let id = links.session_id;
    if json {
        return super::print_json_listing(&links);
    }
    super::print_listing(|output| {
        writeln!(output, "Session {id}")?;
        if let Some(origin) = links.origin {
            writeln!(
                output,
                "Forked from {} · {}",
                origin.session_id,
                boundary_label(origin.boundary, origin.copied_messages)
            )?;
        } else {
            writeln!(output, "No recorded fork source in this workspace.")?;
        }
        if links.forks.is_empty() {
            writeln!(output, "No direct forks in this workspace.")?;
        }
        for fork in links.forks {
            writeln!(
                output,
                "Fork {} · {}",
                fork.session_id,
                boundary_label(fork.boundary, fork.copied_messages)
            )?;
        }
        Ok(())
    })
}

fn boundary_label(boundary: ForkBoundary, count: u64) -> String {
    let location = match boundary {
        ForkBoundary::Before { message_id } => format!("before {message_id}"),
        ForkBoundary::Through { message_id } => format!("through {message_id}"),
        ForkBoundary::Empty => "empty source".to_owned(),
    };
    let noun = if count == 1 { "message" } else { "messages" };
    format!("{location} · {count} {noun} copied")
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::AgentMode;
    use opencode_storage::repository::NewSession;

    #[test]
    fn guarded_cli_history_uses_the_injected_runtime_path_without_creating_a_store() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let paths = opencode_integrations::config::ConfigPaths::from_roots(
            root.join("config"),
            root.join("separate data"),
            root.join("workspace"),
        );
        let selected = history_path(&paths).unwrap();
        let expected = crate::worktrees::checked_user_directory(
            &std::path::absolute(&paths.data_dir).unwrap(),
        )
        .unwrap()
        .join(runtime::DB_FILENAME);
        assert_eq!(selected, expected);
        assert!(existing_repository(&paths).unwrap().is_none());
        assert!(!paths.data_dir.exists());
        let repo = SqliteRepository::open_history(&selected).unwrap();
        let row = repo
            .create_session(&NewSession::new("here", "model"))
            .unwrap();
        let opened = existing_repository(&paths).unwrap().unwrap();
        assert_eq!(opened.get_session(row.id).unwrap().unwrap().id, row.id);
        assert!(!paths.workspace_root.exists());
        assert!(!paths.global_config_dir.exists());
    }

    #[test]
    fn reviewed_cli_rename_refuses_a_changed_owner_title_mode_model_or_archive_decision() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("history.db");
        let repo = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open_existing(&path).unwrap().unwrap();
        for change in ["workspace", "title", "mode", "model", "archive"] {
            let row = repo
                .create_session(&NewSession::new("here", "original").with_title("old"))
                .unwrap();
            let expected = review_rename(&repo, "here", row.id).unwrap();
            match change {
                "workspace" => {
                    other
                        .move_session_to_workspace(row.id, "elsewhere")
                        .unwrap();
                }
                "title" => {
                    other.update_session_title(row.id, "another name").unwrap();
                }
                "mode" => {
                    other.update_session_mode(row.id, AgentMode::Plan).unwrap();
                }
                "model" => {
                    other.update_session_model(row.id, "another model").unwrap();
                }
                "archive" => other.set_session_archived(row.id, true).unwrap(),
                _ => unreachable!(),
            }
            let after = other.get_session(row.id).unwrap().unwrap();
            assert!(
                apply_rename(&repo, &expected, "replacement").is_err(),
                "{change}"
            );
            assert_eq!(repo.get_session(row.id).unwrap(), Some(after));
            assert_eq!(
                repo.session_archives()
                    .unwrap()
                    .get(&row.id)
                    .copied()
                    .unwrap_or(false),
                change == "archive"
            );
        }
    }
}
