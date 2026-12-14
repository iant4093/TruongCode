//! `.opencode/commands/*.md` (project) and `commands/*.md` (global) loader.
//!
//! Each direct `*.md` child of a commands directory is one slash command: the
//! name is the filename stem, the optional simple frontmatter may set
//! `description` and `argument-hint` (or `argument_hint`), and the Markdown
//! body is the prompt template. Project commands override global commands with
//! the same name. Missing command directories are fine; non-`.md` files,
//! subdirectories and nested files are ignored; malformed frontmatter is a
//! typed [`ConfigError::Parse`] error carrying the file path.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::error::ConfigError;
use super::frontmatter;
use super::instructions::ConfigScope;
use super::paths::ConfigPaths;

/// One loaded slash command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandDefinition {
    /// Command name: the filename stem (`review.md` -> `review`).
    pub name: String,
    /// Optional `description` frontmatter value.
    pub description: Option<String>,
    /// Optional `argument-hint` (or `argument_hint`) frontmatter value.
    pub argument_hint: Option<String>,
    /// Markdown body after the optional frontmatter, with surrounding
    /// whitespace trimmed; used as the prompt template.
    pub body: String,
    /// Path of the source Markdown file.
    pub path: PathBuf,
    /// Whether the command came from the global or project layer.
    pub scope: ConfigScope,
}

impl CommandDefinition {
    /// The Markdown body used as the prompt template (alias for [`Self::body`]).
    pub fn template(&self) -> &str {
        &self.body
    }
}

/// Load slash commands from the global then the project commands directory.
///
/// The returned map is keyed by command name; a project command replaces a
/// global command with the same name. Ordering is deterministic (key order).
pub fn load_commands(
    paths: &ConfigPaths,
) -> Result<BTreeMap<String, CommandDefinition>, ConfigError> {
    let mut commands = BTreeMap::new();
    load_directory(
        &paths.global_commands_dir,
        ConfigScope::Global,
        &mut commands,
    )?;
    load_directory(
        &paths.project_commands_dir,
        ConfigScope::Project,
        &mut commands,
    )?;
    Ok(commands)
}

fn load_directory(
    directory: &Path,
    scope: ConfigScope,
    commands: &mut BTreeMap<String, CommandDefinition>,
) -> Result<(), ConfigError> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(ConfigError::Read {
                path: directory.to_path_buf(),
                source,
            })
        }
    };

    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ConfigError::Read {
            path: directory.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("md") {
            continue;
        }
        if !path.is_file() {
            continue;
        }
        paths.push(path);
    }
    paths.sort();

    for path in paths {
        let command = parse_command(&path, scope)?;
        commands.insert(command.name.clone(), command);
    }
    Ok(())
}

fn parse_command(path: &Path, scope: ConfigScope) -> Result<CommandDefinition, ConfigError> {
    let name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_owned)
        .ok_or_else(|| ConfigError::Invalid {
            path: path.to_path_buf(),
            message: "command filename is not valid UTF-8".to_owned(),
        })?;
    let source = fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let document = frontmatter::parse(&source).map_err(|message| ConfigError::Parse {
        path: path.to_path_buf(),
        message,
    })?;

    let description = document
        .get("description")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let argument_hint = document
        .get_any(&["argument-hint", "argument_hint"])
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    Ok(CommandDefinition {
        name,
        description,
        argument_hint,
        body: document.body,
        path: path.to_path_buf(),
        scope,
    })
}
