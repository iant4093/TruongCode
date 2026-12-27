//! Inspect versioned text files from one chat without starting an agent.

use std::io::Write;

use clap::Subcommand;
use opencode_storage::repository::SqliteRepository;
use uuid::Uuid;

use super::{display, print_json_listing, print_listing, runtime, CliError};

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ArtifactCommand {
    /// List artifacts in the given session, newest first.
    List {
        /// Session ID in the current workspace.
        #[arg(long)]
        session: Uuid,
        /// Print structured metadata.
        #[arg(long)]
        json: bool,
    },
    /// Read a file from an artifact. Defaults to the latest entry file.
    Show {
        /// ID reported by artifact list.
        id: String,
        /// Session ID in the current workspace.
        #[arg(long)]
        session: Uuid,
        /// Read a specific revision, starting at 1.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        revision: Option<u32>,
        /// Artifact-relative file name.
        #[arg(long, conflicts_with = "json")]
        file: Option<String>,
        /// Print this revision's metadata and the complete file map.
        #[arg(long)]
        json: bool,
    },
}

pub(super) fn command(command: ArtifactCommand) -> Result<i32, CliError> {
    let workspace = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace)?;
    let id = match &command {
        ArtifactCommand::List { session, .. } | ArtifactCommand::Show { session, .. } => *session,
    };
    let path = super::session::history_directory(&paths)?.join(runtime::DB_FILENAME);
    let key = opencode_core::normalize_path(&workspace);
    if std::path::Path::new(&key) != workspace {
        return Err(super::session::history_unavailable());
    }
    let owner = || {
        SqliteRepository::inspect_session(&path, id)
            .map_err(|_| super::session::history_unavailable())?
            .filter(|session| session.workspace_path == key)
            .ok_or_else(|| CliError::Message("Session not found in this workspace.".into()))
    };
    let session = owner()?;
    let verify = || {
        if owner()? != session || runtime::current_workspace_root()? != workspace {
            return Err(super::session::history_unavailable());
        }
        Ok(())
    };
    let store = runtime::artifacts::store(&paths, &workspace);
    let failure = |err: opencode_core::tool::ToolError| {
        CliError::Message(display::label(&err.to_string()).into_owned())
    };
    match command {
        ArtifactCommand::List { json, .. } => {
            let entries = store.list(session.id).map_err(failure)?;
            verify()?;
            if json {
                print_json_listing(&entries)
            } else if entries.is_empty() {
                print_listing(|out| writeln!(out, "No artifacts in this session."))
            } else {
                print_listing(|out| {
                    for entry in entries {
                        writeln!(
                            out,
                            "{}  v{}  {}  ({})",
                            display::label(&entry.id),
                            entry.version,
                            display::label(&entry.title),
                            display::label(&entry.entry)
                        )?;
                    }
                    Ok(())
                })
            }
        }
        ArtifactCommand::Show {
            id,
            revision,
            file,
            json,
            ..
        } => {
            let content = store.read(session.id, &id, revision).map_err(failure)?;
            verify()?;
            if json {
                print_json_listing(&content)
            } else {
                let file = file.as_deref().unwrap_or(&content.info.entry);
                let body = content.files.get(file).ok_or_else(|| {
                    CliError::Message("File not found in this artifact version.".into())
                })?;
                print_listing(|out| write!(out, "{}", display::prose(body)))
            }
        }
    }
}
