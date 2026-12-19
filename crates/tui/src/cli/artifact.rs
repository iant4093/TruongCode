//! Inspect versioned text files from one chat without starting an agent.

use std::io::{self, Write};

use clap::Subcommand;
use opencode_storage::repository::SqliteRepository;
use uuid::Uuid;

use super::{runtime, CliError, EXIT_SUCCESS};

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

fn safe_text(text: &str) -> String {
    text.chars()
        .filter(|c| {
            (!c.is_control() || matches!(c, '\n' | '\t'))
                && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}

pub(super) fn command(command: ArtifactCommand) -> Result<i32, CliError> {
    let workspace = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace)?;
    let id = match &command {
        ArtifactCommand::List { session, .. } | ArtifactCommand::Show { session, .. } => *session,
    };
    let repo = SqliteRepository::open(runtime::database_path(&paths))?;
    let session = repo
        .get_session(id)?
        .filter(|session| session.workspace_path == opencode_core::normalize_path(&workspace))
        .ok_or_else(|| CliError::Message("Session not found in this workspace.".into()))?;
    let store = runtime::artifacts::store(&paths, &workspace);
    let mut stdout = io::stdout().lock();
    let failure =
        |err: opencode_core::tool::ToolError| CliError::Message(safe_text(&err.to_string()));
    match command {
        ArtifactCommand::List { json, .. } => {
            let entries = store.list(session.id).map_err(failure)?;
            if json {
                writeln!(stdout, "{}", serde_json::to_string(&entries)?)?;
            } else if entries.is_empty() {
                writeln!(stdout, "No artifacts in this session.")?;
            } else {
                for entry in entries {
                    writeln!(
                        stdout,
                        "{}  v{}  {}  ({})",
                        entry.id,
                        entry.version,
                        safe_text(&entry.title),
                        safe_text(&entry.entry)
                    )?;
                }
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
            if json {
                writeln!(stdout, "{}", serde_json::to_string(&content)?)?;
            } else {
                let file = file.as_deref().unwrap_or(&content.info.entry);
                let body = content.files.get(file).ok_or_else(|| {
                    CliError::Message("File not found in this artifact version.".into())
                })?;
                write!(stdout, "{}", safe_text(body))?;
            }
        }
    }
    Ok(EXIT_SUCCESS)
}
