//! Explicit reference discovery. No runtime, prompt, network or file scan.
use std::io::{self, Write};

use super::{display, runtime, CliError, EXIT_SUCCESS};
use opencode_integrations::config::{load_references, ConfigScope};

pub(super) fn list(json: bool) -> Result<i32, CliError> {
    let paths = runtime::config_paths(&runtime::current_workspace_root()?)?;
    let catalog = load_references(&paths).map_err(|error| CliError::Message(error.to_string()))?;
    let listing = crate::reference::reference_listing(&paths, &catalog)
        .map_err(|error| CliError::Message(error.into()))?;
    let mut out = io::stdout().lock();
    if json {
        serde_json::to_writer(&mut out, &listing)?;
        writeln!(out)?;
        return Ok(EXIT_SUCCESS);
    }
    if listing.references.is_empty() {
        writeln!(out,"No visible local references. To name a project folder, add these lines to opencode.toml.")?;
        writeln!(out, "[references]\ndocs = \"./docs\"")?;
    } else {
        for entry in &listing.references {
            let scope = match entry.scope {
                ConfigScope::Global => "global",
                ConfigScope::Project => "project",
            };
            write!(out, "{}\t{scope}", display::label(&entry.name))?;
            if let Some(description) = &entry.description {
                write!(out, "\t{}", display::label(description))?;
            }
            writeln!(out)?;
        }
        writeln!(
            out,
            "\nUse run --reference NAME for a listing, NAME/file.txt for text or NAME/file.txt#7-12 for selected lines."
        )?;
    }
    if listing.omitted > 0 {
        writeln!(
            out,
            "Omitted {} unsupported or shadowed entries.",
            listing.omitted
        )?;
    }
    Ok(EXIT_SUCCESS)
}
