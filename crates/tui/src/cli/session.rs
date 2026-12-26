//! Local session management without loading providers or modifying a checkout.

use clap::{Args, Subcommand, ValueEnum};
use opencode_core::normalize_path;
use opencode_storage::fork_origin::{read_session_lineage, ForkBoundary};
use opencode_storage::repository::SqliteRepository;
use serde_json::json;
use uuid::Uuid;

mod create;

use super::{
    export_command, import_command, runtime, sessions_command, CliError, ExportArgs, ImportArgs,
    SessionsArgs, EXIT_SUCCESS,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ListFormat {
    Table,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
struct ListArgs {
    #[command(flatten)]
    options: SessionsArgs,
    /// Maximum rows after workspace and archive filtering. Defaults to 100 outside search.
    #[arg(short = 'n', long, conflicts_with = "limit", value_parser = clap::value_parser!(u32).range(1..))]
    max_count: Option<u32>,
    /// Output format. Defaults to a table.
    #[arg(long, value_enum, conflicts_with = "json")]
    format: Option<ListFormat>,
}

/// Local session operations.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SessionArgs {
    #[command(subcommand)]
    operation: Operation,
}

impl SessionArgs {
    pub(super) fn creates_session(&self) -> bool {
        matches!(self.operation, Operation::New(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
struct ArchiveArgs {
    /// Top-level session in the current workspace.
    #[arg(value_name = "UUID")]
    id: Uuid,
    /// Emit the session ID and resulting archive status as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
enum Operation {
    /// List active top-level chats in this workspace (newest 100 by default) or search in batches.
    List(ListArgs),
    /// Save an empty local chat and print a fresh UUID for run --session.
    ///
    /// Uses this workspace's model settings without contacting a provider
    /// or starting tools. No API key is needed until you run a turn. The
    /// new active chat is eligible for --continue.
    #[command(visible_alias = "create")]
    New(create::NewArgs),
    /// Show the direct fork source and copies in this workspace.
    Lineage {
        /// UUID of a top-level conversation.
        #[arg(value_name = "UUID")]
        id: Uuid,
        /// Output fork IDs, source boundaries and copied message counts as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Export a session as JSON to stdout or a file (same as `export`).
    Export(ExportArgs),
    /// Import a JSON export as a new local session (same as `import`).
    Import(ImportArgs),
    /// Archive a session so --continue will skip it.
    Archive(ArchiveArgs),
    /// Return an archived session to the active list.
    Unarchive(ArchiveArgs),
    /// Permanently delete a local conversation and all of its child sessions.
    Delete {
        /// Top-level session in the current workspace.
        #[arg(value_name = "UUID")]
        id: Uuid,
        /// Confirm deletion of the conversation, child sessions and snapshot records.
        #[arg(long, required = true)]
        yes: bool,
        /// Emit a JSON object including the total number of sessions deleted.
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn command(args: SessionArgs) -> Result<i32, CliError> {
    let (id, yes, json) = match args.operation {
        Operation::New(args) => return create::command(args),
        Operation::List(args) => {
            let mut options = args.options;
            options.json |= args.format == Some(ListFormat::Json);
            options.limit = args
                .max_count
                .or(options.limit)
                .or_else(|| options.search.is_none().then_some(100));
            return sessions_command(options, true).await;
        }
        Operation::Lineage { id, json } => return lineage_command(id, json),
        Operation::Export(args) => return export_command(args).await,
        Operation::Import(args) => return import_command(args).await,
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
    let path = runtime::database_path(&runtime::config_paths(&workspace)?);
    let unavailable = || {
        CliError::Message(format!(
            "Cannot delete session {id}. Choose a top-level session whose entire conversation belongs to this workspace."
        ))
    };
    if !path.is_file() {
        return Err(unavailable());
    }
    let deleted = SqliteRepository::open(path)?
        .delete_workspace_session_tree(id, &normalize_path(&workspace))?
        .ok_or_else(unavailable)?;
    if json {
        println!(
            "{}",
            json!({"deleted": true, "session_id": id, "deleted_sessions": deleted})
        );
    } else if deleted == 1 {
        println!("Deleted local session {id}.");
    } else {
        println!("Deleted local conversation {id} ({deleted} sessions including children).");
    }
    Ok(EXIT_SUCCESS)
}

fn archive_command(args: ArchiveArgs, archived: bool) -> Result<i32, CliError> {
    let workspace = runtime::current_workspace_root()?;
    let path = runtime::database_path(&runtime::config_paths(&workspace)?);
    if !path.is_file() {
        return Err(unavailable(args.id));
    }
    let repo = SqliteRepository::open(path)?;
    set_archived(&repo, args.id, &normalize_path(&workspace), archived)?;
    if args.json {
        println!("{}", json!({"session_id": args.id, "archived": archived}));
    } else {
        let action = if archived { "Archived" } else { "Unarchived" };
        println!("{action} local session {}.", args.id);
    }
    Ok(EXIT_SUCCESS)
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

fn lineage_command(id: Uuid, json: bool) -> Result<i32, CliError> {
    use std::io::Write;

    let workspace = runtime::current_workspace_root()?;
    let path = runtime::database_path(&runtime::config_paths(&workspace)?);
    let links = read_session_lineage(&path, id, &normalize_path(&workspace))?
        .ok_or_else(|| unavailable(id))?;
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
