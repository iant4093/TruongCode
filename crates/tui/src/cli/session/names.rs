//! Explicit local launch-name inventory, independent of the provider catalog.
use std::io::Write;

use clap::Args;
use opencode_core::normalize_path;
use opencode_storage::repository::{NamedSession, SessionName};
use serde_json::json;

use crate::cli::{print_json_listing, print_listing, print_session_ids, runtime, CliError};

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(super) struct NamesArgs {
    /// Match only this exact, case-sensitive local name.
    #[arg(value_name = "ses_NAME")]
    name: Option<SessionName>,
    /// Print only the matching UUIDs, one per line.
    #[arg(long, conflicts_with = "json")]
    ids: bool,
    /// Print matching entries as an array of name, session_id and archived.
    #[arg(long)]
    json: bool,
    /// Skip this many names before listing a page.
    #[arg(long, default_value_t = 0, conflicts_with = "name")]
    skip: u32,
    /// Show up to this many names (1 to 1000).
    #[arg(short = 'n', long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..=1000))]
    limit: u32,
}

pub(super) fn command(args: NamesArgs) -> Result<i32, CliError> {
    let root = runtime::current_workspace_root()?;
    let path = super::history_path(&runtime::config_paths(&root)?)?;
    let rows = NamedSession::list(
        &path,
        &normalize_path(&root),
        args.name.as_ref(),
        args.skip,
        args.limit,
    )
    .map_err(|_| super::history_unavailable())?;
    if args.ids {
        return print_session_ids(rows.iter().map(|row| row.session_id));
    }
    if args.json {
        return print_json_listing(&rows.iter().map(|row|
            json!({"name":row.name.as_str(),"session_id":row.session_id,"archived":row.archived})
        ).collect::<Vec<_>>());
    }
    print_listing(|out| {
        for row in rows {
            let state = if row.archived { "archived" } else { "active" };
            writeln!(out, "{}\t{}\t{state}", row.name.as_str(), row.session_id)?;
        }
        Ok(())
    })
}
