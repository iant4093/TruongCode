//! Explicit local preference migration. Preview is read-only. A save names
//! both the field and its reviewed value, so editing the source between CLI
//! invocations can never silently substitute another setting.
use super::{runtime, CliError, EXIT_SUCCESS};
use crate::tui::global_settings::{GlobalFile, WriteError};
use clap::Subcommand;
use opencode_integrations::config::{
    catalog_for, load_config,
    opencode_settings::{read_source, Review},
    ConfigPaths,
};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

const UNAVAILABLE:&str="Could not review these global preferences. Check access to your user configuration and run from a project outside the configuration directory.";
const CHANGED: &str = "The source file, credentials or settings changed. Review them again.";
const CHOOSE: &str =
    "Choose an available KEY=VALUE pair exactly as shown in the preview, once per setting.";
const REPLACE: &str =
    "A selected preference already has a saved value. Review it before using --replace.";

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ConfigCommand {
    /// Preview global agent, model and compaction preferences from OpenCode JSON or JSONC.
    ///
    /// The built-in default applies to new chats without an explicit choice.
    /// Build can edit and Plan is read-only. Importing a default requires both
    /// modes to use the same model. This never imports custom agents,
    /// credentials, integrations, commands, plugins or permissions.
    /// Project overrides remain in effect.
    Import {
        /// Explicit path to the local OpenCode configuration.
        file: PathBuf,
        /// Save this exact reviewed pair. Repeat for additional changes.
        #[arg(long, value_name = "KEY=VALUE")]
        apply: Vec<String>,
        /// Permit replacing an existing global preference.
        #[arg(long, requires = "apply")]
        replace: bool,
        /// Emit reviewed choices, counts and applied keys as JSON.
        #[arg(long)]
        json: bool,
    },
}

fn message(reason: impl ToString) -> CliError {
    CliError::Message(reason.to_string())
}

fn review(paths: &ConfigPaths, file: &Path, previous: &str) -> Result<Review, CliError> {
    let text = read_source(file).map_err(message)?;
    let catalog = catalog_for(paths).map_err(|_| message(UNAVAILABLE))?;
    let safe = runtime::reference_text_check(paths);
    let auth = paths.auth_store();
    Review::parse_for_workspace(paths, &text, previous, &catalog, |provider, model| {
        let check = safe.as_ref()?;
        if !check(provider) || !check(model) || !check(&format!("{provider}/{model}")) {
            return None;
        }
        let entry = catalog.provider(provider)?;
        Some(auth.has_api_key(entry).unwrap_or(false))
    })
    .map_err(message)
}

fn selected(review: &Review, apply: &[String], replace: bool) -> Result<Vec<String>, CliError> {
    if apply.len() > review.choices().len() {
        return Err(message(CHOOSE));
    }
    let mut keys = Vec::new();
    for pair in apply {
        let (key, value) = pair.split_once('=').ok_or_else(|| message(CHOOSE))?;
        let row = review
            .choices()
            .iter()
            .find(|row| row.ready && row.key == key && row.value == value)
            .ok_or_else(|| message(CHOOSE))?;
        if !replace && row.current.is_some() {
            return Err(message(REPLACE));
        }
        if keys.iter().any(|k| k == key) {
            return Err(message(CHOOSE));
        }
        keys.push(row.key.to_owned());
    }
    Ok(keys)
}

pub(super) fn command(args: ConfigCommand) -> Result<i32, CliError> {
    let ConfigCommand::Import {
        file,
        apply,
        replace,
        json,
    } = args;
    let root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&root).map_err(|_| message(UNAVAILABLE))?;
    let path = root.join(file);
    if !path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("json") || s.eq_ignore_ascii_case("jsonc"))
    {
        return Err(message("Choose an OpenCode .json or .jsonc file."));
    }
    let target = GlobalFile::open(&paths).map_err(|_| message(UNAVAILABLE))?;
    let previous = target.text().map_err(|_| message(UNAVAILABLE))?;
    let view = review(&paths, &path, previous)?;
    let applied = selected(&view, &apply, replace)?;
    if !applied.is_empty() {
        let before = load_config(&paths).map_err(|_| message(UNAVAILABLE))?;
        let (next, expected) = view.proposal(&paths, previous, &applied).map_err(message)?;
        target
            .save(&paths, &next, &expected, || {
                review(&paths, &path, previous).is_ok_and(|fresh| fresh == view)
                    && load_config(&paths).is_ok_and(|config| config == before)
            })
            .map_err(|e| {
                message(match e {
                    WriteError::Changed => CHANGED,
                    WriteError::Save => {
                        "Could not save global preferences. Check permissions and try again."
                    }
                })
            })?;
    }
    let mut out = io::stdout().lock();
    if json {
        #[derive(serde::Serialize)]
        struct Report<'a> {
            #[serde(flatten)]
            view: &'a Review,
            applied: &'a [String],
        }
        serde_json::to_writer(
            &mut out,
            &Report {
                view: &view,
                applied: &applied,
            },
        )?;
        writeln!(out)?;
    } else if applied.is_empty() {
        writeln!(
            out,
            "Global preferences preview. Project overrides still apply."
        )?;
        for row in view.choices() {
            write!(out, "  {}={}", row.key, row.value)?;
            if row.key == "default_agent" {
                let role = if row.value == "plan" {
                    "Plan is read-only"
                } else {
                    "Build can edit"
                };
                write!(out, "   (built-in for new chats, {role})")?;
            }
            if let Some(current) = &row.current {
                write!(out, "   (current {current}, requires --replace)")?;
            }
            if !row.ready {
                write!(out, "   (provider unavailable)")?;
            }
            writeln!(out)?;
        }
        if let Some(reason) = view.default_agent_notice() {
            writeln!(out, "{reason}")?;
        }
        writeln!(
            out,
            "{} unchanged, {} skipped. Nothing saved.",
            view.unchanged, view.skipped
        )?;
        if view.choices().iter().any(|row| row.ready) {
            writeln!(
                out,
                "Repeat with --apply KEY=VALUE for each preference to save."
            )?;
        }
    } else {
        writeln!(
            out,
            "Saved {} in global preferences. Project overrides still apply.",
            applied.join(", ")
        )?;
    }
    Ok(EXIT_SUCCESS)
}
