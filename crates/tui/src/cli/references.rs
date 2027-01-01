//! User-initiated local reference management. No runtime, prompt, network or file scan.
use crate::reference::{
    change::{Prepared, FOLDER, NAME},
    ReferenceDocument, ReferenceFolder,
};
use opencode_core::{
    permission::engine::{PermissionEngine, PermissionMode},
    EventBus, PermissionRequester,
};
use std::{
    io::Write,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use super::{display, print_json_listing, print_listing, runtime, CliError};
use opencode_integrations::config::{load_references, ConfigScope};

#[derive(Debug, Clone, PartialEq, Eq, clap::Subcommand)]
pub enum ReferenceCommand {
    /// Show visible local references for this workspace.
    List,
    /// Name a visible local folder for explicit use with run --reference.
    ///
    /// The folder must be local and free of links. Naming it does not
    /// grant tools access or send its contents to a provider.
    Add {
        name: String,
        folder: PathBuf,
        /// Save the name in the global configuration.
        #[arg(long, required = true)]
        global: bool,
    },
    /// Remove a visible global name. Files and folders stay in place.
    Remove {
        name: String,
        /// Change only the global configuration.
        #[arg(long, required = true)]
        global: bool,
    },
}

pub(super) fn run(command: Option<ReferenceCommand>, json: bool) -> Result<i32, CliError> {
    let (name, path) = match command {
        None | Some(ReferenceCommand::List) => return list(json),
        Some(ReferenceCommand::Add {
            name,
            folder,
            global: true,
        }) => (name, Some(folder)),
        Some(ReferenceCommand::Remove { name, global: true }) => (name, None),
        _ => return Err(error("Changing a reference requires --global.")),
    };
    let paths = runtime::config_paths(&runtime::current_workspace_root()?)?;
    let document = ReferenceDocument::load(&paths).map_err(error)?;
    let added = path.is_some();
    let folder = if let Some(path) = path {
        if !document.catalog().can_add(&name) {
            return Err(error(NAME));
        }
        let native = user_folder(&paths.workspace_root, &path).ok_or_else(|| error(FOLDER))?;
        Some(ReferenceFolder::capture(&native).map_err(|_| error(FOLDER))?)
    } else {
        None
    };
    // Keep the original deny rules active even if another process
    // changes policy while the file is being staged.
    let invalid = "Could not verify local reference permissions.";
    let config = opencode_integrations::config::load_config(&paths).map_err(|_| error(invalid))?;
    let live: Arc<dyn PermissionRequester> = Arc::new(
        PermissionEngine::new(
            EventBus::new(1),
            config.permission_rules().to_vec(),
            PermissionMode::NonInteractive,
        )
        .map_err(|_| error(invalid))?,
    );
    let change =
        Prepared::new(&paths, live.clone(), document.version(), name, folder).map_err(error)?;
    change.commit(&paths, live).map_err(error)?;
    if json {
        return print_json_listing(
            &serde_json::json!({"scope":"global","action":if added{"added"}else{"removed"}}),
        );
    }
    print_listing(|out| {
        if added {
            writeln!(
                out,
                "Saved the global reference. Use run --reference NAME or NAME/file to attach it."
            )
        } else {
            writeln!(
                out,
                "Removed the global reference. The folder is unchanged."
            )
        }
    })
}

fn error(message: &'static str) -> CliError {
    CliError::Message(message.to_owned())
}

// Resolve leading .. against the physical working directory only. Never
// simplify a user-supplied directory followed by .. since it may be a link.
fn user_folder(workspace: &Path, path: &Path) -> Option<PathBuf> {
    if path.as_os_str().is_empty() {
        return None;
    }
    if path.is_absolute() {
        return Some(path.to_owned());
    }
    let mut selected = workspace.to_owned();
    let mut descended = false;
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if !descended && selected.pop() => {}
            Component::Normal(name) => {
                selected.push(name);
                descended = true;
            }
            _ => return None,
        }
    }
    Some(selected)
}

fn list(json: bool) -> Result<i32, CliError> {
    let paths = runtime::config_paths(&runtime::current_workspace_root()?)?;
    let catalog = load_references(&paths).map_err(|error| CliError::Message(error.to_string()))?;
    let listing = crate::reference::reference_listing(&paths, &catalog)
        .map_err(|error| CliError::Message(error.into()))?;
    if json {
        return print_json_listing(&listing);
    }
    print_listing(|out| {
        if listing.references.is_empty() {
            writeln!(out,"No visible local references. To name a project folder, add these lines to opencode.toml.")?;
            writeln!(out, "[references]\ndocs = \"./docs\"")?;
            writeln!(
                out,
                "\nFor a global name, use references add docs ./docs --global."
            )?;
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
        Ok(())
    })
}
