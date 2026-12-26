//! Keep the process cwd and explicit attachment paths at the invoking location.
//! Only the new session and the tools it owns run inside the new checkout.

use super::{display, runtime, CliError, CliMode, RunArgs};
use crate::worktrees;
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub(super) async fn resolve(source: PathBuf, args: &RunArgs) -> Result<PathBuf, CliError> {
    let Some(requested) = &args.worktree else {
        return Ok(source);
    };
    if args.mode == Some(CliMode::Plan)
        || args.session.is_some()
        || args.continue_session
        || args.fork
    {
        return Err(CliError::Message(
            "--worktree requires a new Build session.".into(),
        ));
    }
    let name = if requested.is_empty() {
        format!("run-{}", Uuid::new_v4().simple())
    } else {
        requested.clone()
    };
    let error =
        |e: worktrees::WorktreeError| CliError::Message(format!("Cannot create worktree: {e}"));
    worktrees::validate_worktree_name(&name).map_err(error)?;
    let data_dir = runtime::config_paths(&source)?.data_dir;
    let checkout =
        tokio::task::spawn_blocking(move || worktrees::create_for_run(&source, &data_dir, &name))
            .await
            .map_err(|_| CliError::Message("The worktree task stopped unexpectedly.".into()))?
            .map_err(error)?;
    eprintln!("Created worktree {}", display::label(&checkout.path));
    Ok(runtime::canonicalize_workspace(Path::new(&checkout.path))?)
}

/// Offline Git worktree inspection.
#[derive(Debug, Clone, PartialEq, Eq, clap::Subcommand)]
pub enum WorktreeCommand {
    /// List this repository's main checkout and linked worktrees.
    List {
        /// Emit the same worktree inventory as the desktop app.
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn command(
    WorktreeCommand::List { json }: WorktreeCommand,
) -> Result<i32, CliError> {
    let source = runtime::current_workspace_root()?;
    let data_dir = runtime::config_paths(&source)?.data_dir;
    let result = tokio::task::spawn_blocking(move || worktrees::list_worktrees(&source, &data_dir))
        .await
        .map_err(|_| CliError::Message("The worktree task stopped unexpectedly.".into()))?
        .map_err(|e| CliError::Message(e.to_string()))?;
    if json {
        super::print_json_listing(&result)
    } else {
        let rows: Vec<_> = result
            .worktrees
            .iter()
            .map(|row| {
                let labels = [
                    (row.is_current, "current"),
                    (row.is_main, "main"),
                    (row.locked, "locked"),
                    (row.prunable, "prunable"),
                ]
                .into_iter()
                .filter_map(|(on, label)| on.then_some(label))
                .collect::<Vec<_>>();
                vec![
                    labels.join(", "),
                    row.branch.clone().unwrap_or_else(|| "(detached)".into()),
                    row.path.clone(),
                ]
            })
            .collect();
        super::print_listing(|out| {
            write!(
                out,
                "{}",
                super::render_table(&["STATE", "BRANCH", "DIRECTORY"], &rows)
            )
        })
    }
}
