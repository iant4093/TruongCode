//! `.opencode/commands/*.md` (project) and `commands/*.md` (global) loader and
//! manager (T79).
//!
//! Each direct `*.md` child of a commands directory is one slash command: the
//! name is the filename stem, the optional simple frontmatter may set
//! `description`, `argument-hint` (or `argument_hint`), `agent`, `model` and
//! `subagent` (legacy `subtask`), and the Markdown body is the prompt template. Project commands
//! override global commands with the same name. Missing command directories
//! are fine; non-`.md` files, subdirectories and nested files are ignored;
//! malformed frontmatter (including an invalid `agent`, `model` or `subtask`
//! value) is a typed [`ConfigError::Parse`] error carrying the file path.
//!
//! T79 adds a safe management layer on top of the read-only loader:
//!
//! * [`load_custom_commands`] lists **both** layers (including a global command
//!   shadowed by a project command) plus non-fatal notices for malformed or
//!   symlinked files and the effective project-over-global command map.
//! * [`save_custom_command`] creates or edits one Markdown file. Names are
//!   validated (`[a-z0-9][a-z0-9_-]{0,31}`) and built-in command names are
//!   rejected. The description (≤200 characters), optional argument hint
//!   (≤120 characters) and prompt body (≤16 KiB, non-empty) are validated.
//!   T91: `agent` (optional primary/subagent name), `model` (optional catalog
//!   model id) and `subtask` (bool, default `false`) are managed and validated
//!   for format here — the desktop host additionally resolves names against
//!   the live custom agents and the model catalog. Unknown frontmatter keys
//!   are still preserved verbatim. Writes are atomic (same-directory temp
//!   file + rename), only touch the one target file, and refuse symlinked
//!   directories or targets. A malformed existing file is never overwritten.
//! * [`delete_custom_command`] removes one project/global command file and
//!   refuses symlinks and path-like names.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;

use super::error::ConfigError;
use super::frontmatter;
#[cfg(test)]
use super::fs_util::definition::replace_file;
use super::fs_util::definition::Definition;
use super::fs_util::{
    guard_discovery_parent, linked, project_path, read_definition, PROJECT_FILE_LIMIT,
};
use super::instructions::ConfigScope;
use super::paths::ConfigPaths;

/// Largest command prompt-template body accepted on save (bytes, trimmed).
pub const COMMAND_BODY_MAX_BYTES: usize = 16 * 1024;
/// Largest accepted command name length (characters).
pub const COMMAND_NAME_MAX_CHARS: usize = 32;
/// Largest accepted one-line command description (characters).
pub const COMMAND_DESCRIPTION_MAX_CHARS: usize = 200;
/// Largest accepted one-line argument hint (characters).
pub const COMMAND_ARGUMENT_HINT_MAX_CHARS: usize = 120;
/// Largest accepted `agent` frontmatter value (characters); matches the
/// custom-agent name cap (`[a-z0-9][a-z0-9_-]{0,31}` or a built-in agent).
pub const COMMAND_AGENT_MAX_CHARS: usize = 32;
/// Largest accepted `model` frontmatter value (characters); mirrors the
/// custom-agent `model` cap.
pub const COMMAND_MODEL_MAX_CHARS: usize = 128;
/// Built-in agent names a command `agent` may name. `build` and `plan` run as
/// a main turn; `explore` and `general` are subagent-only and require
/// `subtask: true`.
pub const BUILTIN_AGENT_NAMES: [&str; 4] = ["build", "plan", "explore", "general"];
/// Built-in slash-command names that a custom command may not take (T79).
///
/// Existing hand-written files with these names still load and can be
/// removed. The command manager refuses to create or overwrite them.
pub const RESERVED_COMMAND_NAMES: [&str; 24] = [
    "plan", "build", "compact", "undo", "redo", "clear", "model", "sessions", "new", "review",
    "init", "settings", "rename", "export", "import", "open", "fork", "terminal", "mcp", "reload",
    "btw", "side", "goal", "todos",
];

/// One loaded slash command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandDefinition {
    /// Command name: the filename stem (`review.md` -> `review`).
    pub name: String,
    /// Optional `description` frontmatter value.
    pub description: Option<String>,
    /// Optional `argument-hint` (or `argument_hint`) frontmatter value.
    pub argument_hint: Option<String>,
    /// T91: optional `agent` frontmatter value (custom primary/subagent name or
    /// a built-in name). `None` = the session's current/default agent.
    pub agent: Option<String>,
    /// T91: optional `model` frontmatter value (catalog model id). `None` = the
    /// session's current model (or the selected agent's own model override).
    pub model: Option<String>,
    /// T91: `subtask` frontmatter boolean (default `false`): run the expanded
    /// template as a child task instead of a main turn.
    pub subtask: bool,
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
        &paths.workspace_root,
        &paths.global_commands_dir,
        ConfigScope::Global,
        &mut commands,
    )?;
    load_directory(
        &paths.workspace_root,
        &paths.project_commands_dir,
        ConfigScope::Project,
        &mut commands,
    )?;
    Ok(commands)
}

fn is_command_file(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        if cfg!(windows) {
            ext.eq_ignore_ascii_case("md")
        } else {
            ext == "md"
        }
    })
}

fn load_directory(
    workspace: &Path,
    directory: &Path,
    scope: ConfigScope,
    commands: &mut BTreeMap<String, CommandDefinition>,
) -> Result<(), ConfigError> {
    if scope == ConfigScope::Project && project_path(workspace, directory)?.is_none() {
        return Ok(());
    }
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
        if !is_command_file(&path) {
            continue;
        }
        if scope == ConfigScope::Project {
            project_path(workspace, &path)?;
        }
        if !path.is_file() {
            continue;
        }
        paths.push(path);
    }
    paths.sort();

    for path in paths {
        let command = parse_command(workspace, &path, scope)?;
        commands.insert(command.name.clone(), command);
    }
    Ok(())
}

fn parse_command(
    workspace: &Path,
    path: &Path,
    scope: ConfigScope,
) -> Result<CommandDefinition, ConfigError> {
    let name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_owned)
        .ok_or_else(|| ConfigError::Invalid {
            path: path.to_path_buf(),
            message: "command filename is not valid UTF-8".to_owned(),
        })?;
    let source = super::fs_util::read_discovered(workspace, path, scope)?;
    command_from_source(&name, &source, path, scope)
        .map(|(definition, _extra_fields)| definition)
        .map_err(|message| ConfigError::Parse {
            path: path.to_path_buf(),
            message,
        })
}

/// Parse one command Markdown source into a definition plus the names of any
/// unknown frontmatter keys (which the manager preserves on edit).
fn command_from_source(
    name: &str,
    source: &str,
    path: &Path,
    scope: ConfigScope,
) -> Result<(CommandDefinition, Vec<String>), String> {
    let document = frontmatter::parse(source)?;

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
    let agent = parse_optional_scalar(&document, "agent")?;
    if let Some(agent) = &agent {
        validate_command_agent(agent)?;
    }
    let model = parse_optional_scalar(&document, "model")?;
    if let Some(model) = &model {
        validate_command_model(model)?;
    }
    let subtask = parse_subtask(&document)?;

    let mut extra_fields: Vec<String> = Vec::new();
    let mut record_extra = |key: &str| {
        if MANAGED_COMMAND_FRONTMATTER_KEYS.contains(&key) {
            return;
        }
        if !extra_fields.iter().any(|existing| existing == key) {
            extra_fields.push(key.to_owned());
        }
    };
    for (key, _) in &document.frontmatter {
        record_extra(key);
    }
    for (key, _) in &document.maps {
        record_extra(key);
    }

    Ok((
        CommandDefinition {
            name: name.to_owned(),
            description,
            argument_hint,
            agent,
            model,
            subtask,
            body: document.body,
            path: path.to_path_buf(),
            scope,
        },
        extra_fields,
    ))
}

/// Parse one optional scalar frontmatter key (`agent` / `model`). A map block
/// under the key is rejected; a blank or missing value means "not set".
fn parse_optional_scalar(
    document: &frontmatter::Document,
    key: &str,
) -> Result<Option<String>, String> {
    if document.get_map(key).is_some() {
        return Err(format!(
            "frontmatter `{key}`: expected a single value, not a map"
        ));
    }
    Ok(document
        .get(key)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned))
}

/// Prefer OpenCode's `subagent` over the legacy `subtask` when both are present.
/// Validate both, even a shadowed legacy value. Only the lowercase
/// literals `true` and `false` are accepted (maps and other values are parse
/// errors, so a hand-written typo can never silently run as a main turn).
fn parse_subtask(document: &frontmatter::Document) -> Result<bool, String> {
    let flag = |key: &str| {
        if document.get_map(key).is_some() {
            return Err(format!(
                "frontmatter `{key}`: expected `true` or `false`, not a map"
            ));
        }
        match document.get(key).map(str::trim) {
            None => Ok(None),
            Some("true") => Ok(Some(true)),
            Some("false") => Ok(Some(false)),
            Some("") => Err(format!(
                "frontmatter `{key}`: expected `true` or `false`, found an empty value"
            )),
            Some(other) => Err(format!(
                "frontmatter `{key}`: expected `true` or `false`, found `{other}`"
            )),
        }
    };
    Ok(flag("subagent")?.or(flag("subtask")?).unwrap_or(false))
}

/// Validate an `agent` frontmatter value (format only): blank = automatic, a
/// built-in name, or a slug-shaped custom agent name (`[a-z0-9][a-z0-9_-]`,
/// at most [`COMMAND_AGENT_MAX_CHARS`] characters). Whether the named agent is
/// loaded and allowed for this command is resolved by the desktop host against
/// the live custom agents.
pub fn validate_command_agent(agent: &str) -> Result<(), String> {
    let agent = agent.trim();
    if agent.is_empty() {
        return Ok(());
    }
    let count = agent.chars().count();
    if count > COMMAND_AGENT_MAX_CHARS {
        return Err(format!(
            "Agent names can be at most {COMMAND_AGENT_MAX_CHARS} characters."
        ));
    }
    let valid_slug = agent
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && agent.chars().all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || character == '-'
                || character == '_'
        });
    if !valid_slug {
        return Err(format!(
            "`{agent}` is not a valid agent name: use lowercase letters, numbers, `-` or `_` (max {COMMAND_AGENT_MAX_CHARS}), or a built-in name (`build`, `plan`, `explore`, `general`)."
        ));
    }
    Ok(())
}

/// Validate a `model` frontmatter value (format only): blank = automatic, or
/// a catalog-style model id of at most [`COMMAND_MODEL_MAX_CHARS`] characters
/// with no whitespace or control characters. The desktop host resolves it
/// against the live model catalog at save and at send time.
pub fn validate_command_model(model: &str) -> Result<(), String> {
    let model = model.trim();
    if model.is_empty() {
        return Ok(());
    }
    if model.chars().count() > COMMAND_MODEL_MAX_CHARS {
        return Err(format!(
            "Model ids must be {COMMAND_MODEL_MAX_CHARS} characters or fewer."
        ));
    }
    if model
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(
            "Model ids cannot contain spaces, control characters or line breaks.".to_owned(),
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// T79 — custom commands manager
// ---------------------------------------------------------------------------

/// One command file row for the Settings → Commands manager (T79).
///
/// Unlike the composer's effective map, the manager lists **every** valid
/// project and global file: a global command with the same name as a project
/// command stays visible with `shadowed = true` so it can still be edited or
/// removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandFileEntry {
    /// Parsed command definition (name, description, hint, body, path, scope).
    pub definition: CommandDefinition,
    /// True for a global file hidden by a same-named project command.
    pub shadowed: bool,
    /// True for a project file that overrides a same-named global command.
    pub overrides_global: bool,
    /// Names of unknown frontmatter keys (for example `color` or `permission`)
    /// that the manager preserves verbatim when editing. `agent`, `model` and
    /// `subtask` are managed since T91 and never appear here.
    pub extra_fields: Vec<String>,
}

/// Result of [`load_custom_commands`]: the effective command map used by the
/// composer plus every file row and non-fatal notices.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadedCustomCommands {
    /// Effective commands (project overrides global), keyed by name.
    pub commands: BTreeMap<String, CommandDefinition>,
    /// Every valid project/global file row: for each name the project entry
    /// first, then the global entry when both exist.
    pub entries: Vec<CommandFileEntry>,
    /// Non-fatal notices for skipped malformed/symlinked files or directories.
    pub notices: Vec<String>,
}

/// List custom commands from both layers without failing on one bad file.
///
/// This is the manager/composer view: malformed frontmatter, symlinked files
/// or directories and unreadable files are skipped with a human-readable
/// notice instead of failing the whole load. Only a directory that exists but
/// cannot be listed is a typed [`ConfigError::Read`].
pub fn load_custom_commands(paths: &ConfigPaths) -> Result<LoadedCustomCommands, ConfigError> {
    let mut global: BTreeMap<String, CommandDefinition> = BTreeMap::new();
    let mut project: BTreeMap<String, CommandDefinition> = BTreeMap::new();
    let mut global_extra: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut project_extra: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut notices: Vec<String> = Vec::new();
    collect_directory(
        &paths.global_commands_dir,
        ConfigScope::Global,
        &mut global,
        &mut global_extra,
        &mut notices,
    )?;
    guard_discovery_parent(&paths.workspace_root, &paths.project_commands_dir)?;
    collect_directory(
        &paths.project_commands_dir,
        ConfigScope::Project,
        &mut project,
        &mut project_extra,
        &mut notices,
    )?;

    let mut commands = global.clone();
    commands.extend(project.clone());

    let all_names: BTreeSet<String> = global.keys().chain(project.keys()).cloned().collect();
    let mut entries = Vec::new();
    for name in all_names {
        if let Some(definition) = project.get(&name) {
            entries.push(CommandFileEntry {
                definition: definition.clone(),
                shadowed: false,
                overrides_global: global.contains_key(&name),
                extra_fields: project_extra.get(&name).cloned().unwrap_or_default(),
            });
        }
        if let Some(definition) = global.get(&name) {
            entries.push(CommandFileEntry {
                definition: definition.clone(),
                shadowed: project.contains_key(&name),
                overrides_global: false,
                extra_fields: global_extra.get(&name).cloned().unwrap_or_default(),
            });
        }
    }

    Ok(LoadedCustomCommands {
        commands,
        entries,
        notices,
    })
}

fn collect_directory(
    directory: &Path,
    scope: ConfigScope,
    commands: &mut BTreeMap<String, CommandDefinition>,
    extras: &mut BTreeMap<String, Vec<String>>,
    notices: &mut Vec<String>,
) -> Result<(), ConfigError> {
    match fs::symlink_metadata(directory) {
        Ok(metadata) if linked(&metadata) => {
            notices.push(format!(
                "skipped commands directory `{}`: symlinks are not followed",
                directory.display()
            ));
            return Ok(());
        }
        Ok(metadata) if !metadata.is_dir() => {
            notices.push(format!(
                "skipped commands path `{}`: it is not a directory",
                directory.display()
            ));
            return Ok(());
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(ConfigError::Read {
                path: directory.to_path_buf(),
                source,
            })
        }
    }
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
        if !is_command_file(&path) {
            continue;
        }
        match fs::symlink_metadata(&path) {
            Ok(metadata) if linked(&metadata) => {
                notices.push(format!(
                    "skipped symlinked command `{}` (symlinks are not followed)",
                    path.display()
                ));
                continue;
            }
            Ok(metadata) if !metadata.file_type().is_file() => continue,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => {
                notices.push(format!("skipped command `{}`: {source}", path.display()));
                continue;
            }
        }
        paths.push(path);
    }
    paths.sort();

    for path in paths {
        let Some(name) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_owned)
        else {
            notices.push(format!(
                "skipped command `{}`: filename is not valid UTF-8",
                path.display()
            ));
            continue;
        };
        let source = match read_definition(&path, scope, PROJECT_FILE_LIMIT) {
            Ok(source) => source,
            Err(error) => {
                notices.push(format!(
                    "skipped command `/{name}` at `{}`: {error}",
                    path.display()
                ));
                continue;
            }
        };
        match command_from_source(&name, &source, &path, scope) {
            Ok((definition, extra_fields)) => {
                commands.insert(name.clone(), definition);
                extras.insert(name, extra_fields);
            }
            Err(message) => notices.push(format!(
                "skipped command `/{name}` at `{}`: {message}",
                path.display()
            )),
        }
    }
    Ok(())
}

/// Input for [`save_custom_command`]: the validated editor fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomCommandInput {
    /// Command name without the leading slash (`review2`). Locked on edit.
    pub name: String,
    /// Required one-line description (≤ [`COMMAND_DESCRIPTION_MAX_CHARS`]).
    pub description: String,
    /// Optional one-line `argument-hint` (≤ [`COMMAND_ARGUMENT_HINT_MAX_CHARS`]).
    pub argument_hint: Option<String>,
    /// T91: optional `agent` (custom primary/subagent name or built-in name);
    /// blank/`None` = the session's current agent.
    pub agent: Option<String>,
    /// T91: optional `model` (catalog model id); blank/`None` = the session's
    /// current model (or the agent's own model override).
    pub model: Option<String>,
    /// T91: run the expanded template as a child task (`subtask: true`).
    pub subtask: bool,
    /// Required prompt template body (≤ [`COMMAND_BODY_MAX_BYTES`] bytes).
    pub body: String,
    /// Project (`.opencode/commands`) or global (`commands/`) layer.
    pub scope: ConfigScope,
}

/// Typed errors from the custom-command manager (clean user-facing messages).
#[derive(Debug, Error)]
pub enum CommandStoreError {
    /// Validation or path-safety refusal; the message is ready to show.
    #[error("{0}")]
    Invalid(String),
    /// The command file does not exist in the requested scope.
    #[error("command `/{name}` was not found in the {scope} scope")]
    NotFound {
        /// Command name that was requested.
        name: String,
        /// `project` or `global`.
        scope: &'static str,
    },
    /// Reading, writing or deleting the command file failed.
    #[error("could not {action} command `/{name}`: {source}")]
    Io {
        /// `read`, `write`, `delete` or `inspect`.
        action: &'static str,
        /// Command name involved.
        name: String,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },
    /// Reading/inspecting a command directory or path failed.
    #[error("could not {action} `{path}`: {source}")]
    Path {
        /// `inspect` or `create`.
        action: &'static str,
        /// Directory or file path involved.
        path: PathBuf,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },
}

fn scope_label(scope: ConfigScope) -> &'static str {
    match scope {
        ConfigScope::Global => "global",
        ConfigScope::Project => "project",
    }
}

fn commands_directory(paths: &ConfigPaths, scope: ConfigScope) -> &Path {
    match scope {
        ConfigScope::Global => &paths.global_commands_dir,
        ConfigScope::Project => &paths.project_commands_dir,
    }
}

/// Validate the command name format only (`[a-z0-9][a-z0-9_-]{0,31}`).
///
/// Used by delete, which may remove a pre-existing hand-written file whose
/// name is reserved or otherwise outside the editor rules, as long as the name
/// is a safe single path component.
pub fn validate_command_name_format(name: &str) -> Result<(), String> {
    let Some(first) = name.chars().next() else {
        return Err("Enter a command name.".to_owned());
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!(
            "`/{name}` is not a valid command name: use lowercase letters, numbers, `-` or `_`, starting with a letter or number."
        ));
    }
    if !name.chars().all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || character == '-'
            || character == '_'
    }) {
        return Err(format!(
            "`/{name}` is not a valid command name: use lowercase letters, numbers, `-` or `_`, starting with a letter or number."
        ));
    }
    if name.chars().count() > COMMAND_NAME_MAX_CHARS {
        return Err(format!(
            "Command names can be at most {COMMAND_NAME_MAX_CHARS} characters."
        ));
    }
    if is_windows_reserved_device_name(name) {
        return Err(format!(
            "`/{name}` is a reserved filename on Windows; choose another name."
        ));
    }
    Ok(())
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(lower.as_str(), "con" | "prn" | "aux" | "nul") {
        return true;
    }
    let Some(rest) = lower
        .strip_prefix("com")
        .or_else(|| lower.strip_prefix("lpt"))
    else {
        return false;
    };
    rest.len() == 1
        && rest
            .chars()
            .all(|character| ('1'..='9').contains(&character))
}

/// Validate a command name for saving: format plus the reserved built-in list.
pub fn validate_command_name(name: &str) -> Result<(), String> {
    validate_command_name_format(name)?;
    if RESERVED_COMMAND_NAMES.contains(&name) {
        return Err(format!(
            "`/{name}` is a built-in command and cannot be replaced. Choose another name."
        ));
    }
    Ok(())
}

/// Validate the argument hint (optional, one line, ≤120 characters).
pub fn validate_argument_hint(hint: &str) -> Result<(), String> {
    let hint = hint.trim();
    if hint.chars().count() > COMMAND_ARGUMENT_HINT_MAX_CHARS {
        return Err(format!(
            "Keep the argument hint to {COMMAND_ARGUMENT_HINT_MAX_CHARS} characters or fewer."
        ));
    }
    if hint.chars().any(|character| character.is_control()) {
        return Err(
            "The argument hint must be a single line without control characters.".to_owned(),
        );
    }
    Ok(())
}

/// Validate the description (required, one line, ≤200 characters).
pub fn validate_description(description: &str) -> Result<(), String> {
    let description = description.trim();
    if description.is_empty() {
        return Err("Enter a short description for the command.".to_owned());
    }
    let count = description.chars().count();
    if count > COMMAND_DESCRIPTION_MAX_CHARS {
        return Err(format!(
            "Keep the description to {COMMAND_DESCRIPTION_MAX_CHARS} characters or fewer (currently {count})."
        ));
    }
    if description.chars().any(|character| character.is_control()) {
        return Err("The description must be a single line without control characters.".to_owned());
    }
    Ok(())
}

/// Validate the prompt template body (required, non-empty, ≤16 KiB).
pub fn validate_command_body(body: &str) -> Result<(), String> {
    let body = body.trim();
    if body.is_empty() {
        return Err("Enter the prompt template for the command.".to_owned());
    }
    if body.len() > COMMAND_BODY_MAX_BYTES {
        return Err(format!(
            "The template is {} bytes; the maximum is 16 KiB ({COMMAND_BODY_MAX_BYTES} bytes).",
            body.len()
        ));
    }
    if body.contains('\0') {
        return Err("The template cannot contain NUL bytes.".to_owned());
    }
    Ok(())
}

struct NormalizedCommand {
    name: String,
    description: String,
    argument_hint: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    subtask: bool,
    body: String,
}

fn normalize_input(input: &CustomCommandInput) -> Result<NormalizedCommand, CommandStoreError> {
    let name = input.name.trim().to_owned();
    validate_command_name(&name).map_err(CommandStoreError::Invalid)?;

    let description = input.description.trim().to_owned();
    validate_description(&description).map_err(CommandStoreError::Invalid)?;

    let hint = input
        .argument_hint
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if let Some(hint) = &hint {
        validate_argument_hint(hint).map_err(CommandStoreError::Invalid)?;
    }

    let agent = input
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if let Some(agent) = &agent {
        validate_command_agent(agent).map_err(CommandStoreError::Invalid)?;
    }
    let model = input
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if let Some(model) = &model {
        validate_command_model(model).map_err(CommandStoreError::Invalid)?;
    }

    let body = input.body.trim().to_owned();
    validate_command_body(&body).map_err(CommandStoreError::Invalid)?;

    Ok(NormalizedCommand {
        name,
        description,
        argument_hint: hint,
        agent,
        model,
        subtask: input.subtask,
        body,
    })
}

/// Refuse a symlinked (or non-directory) project `.opencode`/commands or
/// global commands directory so a write can never escape the intended layer.
fn validate_scope_directory(
    paths: &ConfigPaths,
    scope: ConfigScope,
) -> Result<(), CommandStoreError> {
    if matches!(scope, ConfigScope::Project) {
        check_real_directory(&paths.project_opencode_dir, "project", ".opencode")?;
    }
    check_real_directory(
        commands_directory(paths, scope),
        scope_label(scope),
        "commands",
    )?;
    Ok(())
}

fn check_real_directory(
    path: &Path,
    scope: &'static str,
    what: &str,
) -> Result<(), CommandStoreError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if linked(&metadata) => Err(CommandStoreError::Invalid(format!(
            "Refusing to use the {scope} {what} directory `{}`: it is a symlink. Command files must stay inside the {scope} directory.",
            path.display()
        ))),
        Ok(metadata) if !metadata.is_dir() => Err(CommandStoreError::Invalid(format!(
            "Cannot use the {scope} {what} path `{}`: it exists but is not a directory.",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(CommandStoreError::Path {
            action: "inspect",
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Create or edit one custom command Markdown file (T79).
///
/// * `Project` writes `<workspace>/.opencode/commands/<name>.md`; `Global`
///   writes `<global config dir>/commands/<name>.md`.
/// * Saving a name that already exists in the same scope **edits** that file;
///   the same name may exist in both scopes independently (project overrides
///   global in the composer, and both remain visible in Settings).
/// * Unknown frontmatter keys in an existing file are preserved verbatim;
///   `description` and `argument-hint` are rewritten, and a legacy
///   `argument_hint` key is folded into `argument-hint`.
/// * The file is written atomically through a same-directory temp file and a
///   rename; other command files are never touched.
/// * Refuses built-in/reserved or invalid names, symlinked directories or
///   targets, non-regular targets and malformed existing files.
pub fn save_custom_command(
    paths: &ConfigPaths,
    input: &CustomCommandInput,
) -> Result<(), CommandStoreError> {
    let command = normalize_input(input)?;
    validate_scope_directory(paths, input.scope)?;

    let directory = commands_directory(paths, input.scope).to_path_buf();
    let target = directory.join(format!("{}.md", command.name));

    let existing = match fs::symlink_metadata(&target) {
        Ok(metadata) if linked(&metadata) => {
            return Err(CommandStoreError::Invalid(format!(
                "Refusing to overwrite `{}`: it is a symlink. Remove the symlink or choose another name.",
                target.display()
            )));
        }
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(CommandStoreError::Invalid(format!(
                "Refusing to overwrite `{}`: it is not a regular file.",
                target.display()
            )));
        }
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(source) => {
            return Err(CommandStoreError::Io {
                action: "inspect",
                name: command.name,
                source,
            });
        }
    };

    let definition = Definition::new(paths, input.scope, &target, PROJECT_FILE_LIMIT);
    let original = existing
        .then(|| definition.read())
        .transpose()
        .map_err(|source| CommandStoreError::Io {
            action: "read",
            name: command.name.clone(),
            source,
        })?;
    let rendered = if let Some(source) = original.as_deref() {
        render_existing_command(source, &target, &command).map_err(CommandStoreError::Invalid)?
    } else {
        render_new_command(&command)
    };

    definition
        .write(original.as_deref(), &rendered)
        .map_err(|source| CommandStoreError::Io {
            action: "write",
            name: command.name,
            source,
        })
}

fn quote_frontmatter(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 2);
    output.push('"');
    for character in value.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '"' => output.push_str("\\\""),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            other => output.push(other),
        }
    }
    output.push('"');
    output
}

/// Frontmatter keys the T79/T91 manager owns and rewrites on save. Every other
/// key (comments, maps and unknown scalar keys) is preserved verbatim.
const MANAGED_COMMAND_FRONTMATTER_KEYS: [&str; 7] = [
    "description",
    "argument-hint",
    "argument_hint",
    "agent",
    "model",
    "subtask",
    "subagent",
];

fn render_new_command(command: &NormalizedCommand) -> String {
    let mut output = String::from("---\n");
    output.push_str(&format!(
        "description: {}\n",
        quote_frontmatter(&command.description)
    ));
    if let Some(hint) = &command.argument_hint {
        output.push_str(&format!("argument-hint: {}\n", quote_frontmatter(hint)));
    }
    append_optional_frontmatter(&mut output, command, false);
    output.push_str("---\n\n");
    output.push_str(&command.body);
    output.push('\n');
    output
}

/// Retain the source dialect. An explicit `subagent: false` matters in v2
/// when the agent itself can operate as a child.
fn append_optional_frontmatter(
    output: &mut String,
    command: &NormalizedCommand,
    use_subagent: bool,
) {
    if let Some(agent) = &command.agent {
        output.push_str(&format!("agent: {}\n", quote_frontmatter(agent)));
    }
    if let Some(model) = &command.model {
        output.push_str(&format!("model: {}\n", quote_frontmatter(model)));
    }
    if use_subagent {
        output.push_str(&format!("subagent: {}\n", command.subtask));
    } else if command.subtask {
        output.push_str("subtask: true\n");
    }
}

/// Rewrite an existing command file: `description`, `argument-hint` (legacy
/// `argument_hint` is dropped) and the T91 `agent` / `model` / `subtask` keys
/// are replaced or removed, the body is replaced, and every other frontmatter
/// line (unknown keys, comments, maps, ordering) is kept verbatim. Returns a
/// validation error when the existing frontmatter is malformed so the manager
/// never clobbers a file it cannot parse.
fn render_existing_command(
    source: &str,
    target: &Path,
    command: &NormalizedCommand,
) -> Result<String, String> {
    let original = frontmatter::parse(source).map_err(|message| {
        format!(
            "`{}` already exists but its frontmatter is malformed ({message}). Fix or remove that file before saving `/{name}`.",
            target.display(),
            name = command.name
        )
    })?;

    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut kept: Vec<String> = Vec::new();
    let mut lines = source.split_inclusive('\n');
    let first_line = lines.next();
    let starts_with_frontmatter = first_line
        .map(|line| line.trim_end_matches(['\r', '\n']).trim_end() == "---")
        .unwrap_or(false);

    if starts_with_frontmatter {
        let mut skipping_managed = false;
        for raw in lines {
            let line = raw.trim_end_matches(['\r', '\n']);
            if line.trim_end() == "---" {
                break;
            }
            let trimmed = line.trim();
            let indented = line.len() != line.trim_start().len();
            if indented {
                if !skipping_managed {
                    kept.push(raw.to_owned());
                }
                continue;
            }
            if trimmed.is_empty() || trimmed.starts_with('#') {
                kept.push(raw.to_owned());
                continue;
            }
            skipping_managed = false;
            let key = trimmed
                .split_once(':')
                .map(|(key, _)| key.trim())
                .unwrap_or_default();
            if MANAGED_COMMAND_FRONTMATTER_KEYS.contains(&key) {
                skipping_managed = true;
                continue;
            }
            kept.push(raw.to_owned());
        }
    }

    let mut output = String::from("---\n");
    for raw in &kept {
        output.push_str(raw);
        if !raw.ends_with('\n') {
            output.push('\n');
        }
    }
    output.push_str(&format!(
        "description: {}\n",
        quote_frontmatter(&command.description)
    ));
    if let Some(hint) = &command.argument_hint {
        output.push_str(&format!("argument-hint: {}\n", quote_frontmatter(hint)));
    }
    append_optional_frontmatter(&mut output, command, original.get("subagent").is_some());
    output.push_str("---\n\n");
    output.push_str(&command.body);
    output.push('\n');
    Ok(output)
}

/// Delete one project or global custom command file (T79).
///
/// The name must be a safe single path component (format validation only, so
/// a pre-existing hand-written file with a reserved name can still be removed).
/// A missing file is a clean [`CommandStoreError::NotFound`]; symlinked
/// directories/targets and non-regular files are refused; no other file is
/// touched. Deleting never touches the other scope.
pub fn delete_custom_command(
    paths: &ConfigPaths,
    name: &str,
    scope: ConfigScope,
) -> Result<(), CommandStoreError> {
    validate_command_name_format(name).map_err(CommandStoreError::Invalid)?;
    validate_scope_directory(paths, scope)?;

    let directory = commands_directory(paths, scope);
    let target = directory.join(format!("{name}.md"));
    match fs::symlink_metadata(&target) {
        Ok(metadata) if linked(&metadata) => Err(CommandStoreError::Invalid(
            format!(
                "Refusing to delete `{}`: it is a symlink. Remove the symlink itself outside TruongCode.",
                target.display()
            ),
        )),
        Ok(metadata) if !metadata.file_type().is_file() => Err(CommandStoreError::Invalid(
            format!(
                "Refusing to delete `{}`: it is not a regular file.",
                target.display()
            ),
        )),
        Ok(_) => Definition::new(paths, scope, &target, PROJECT_FILE_LIMIT).delete().map_err(|source| CommandStoreError::Io {
            action: "delete",
            name: name.to_owned(),
            source,
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(CommandStoreError::NotFound {
            name: name.to_owned(),
            scope: scope_label(scope),
        }),
        Err(source) => Err(CommandStoreError::Io {
            action: "inspect",
            name: name.to_owned(),
            source,
        }),
    }
}

// ---------------------------------------------------------------------------
// T98: typed custom-command draft parsing + template expansion
// ---------------------------------------------------------------------------
//
// Pure, frontend-agnostic ports of the desktop helpers in
// `apps/desktop/src/lib/commands.ts` (`matchCustomCommandDraft`,
// `parseMcpPromptArguments`, `expandCustomCommandTemplate`). The TUI expands
// typed `/name args` drafts before sending; keeping the rules here (with the
// same tests as the desktop suite) avoids drifting expansion semantics between
// the two frontends.

/// One typed custom-command draft split into its command name and raw argument
/// text (T98). Mirrors the desktop `CUSTOM_COMMAND_DRAFT` shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandDraft<'a> {
    /// Command name without the leading slash.
    pub name: &'a str,
    /// Whitespace-trimmed text typed after the command name (may be empty).
    pub args_text: &'a str,
}

/// Split a typed `/name args…` draft into the command name and argument text.
///
/// Mirrors the desktop rule `^\/([a-z0-9][a-z0-9_-]{0,31})(?:\s+([\s\S]*))?$`:
/// exactly one leading `/`, a lowercase slug-shaped name of at most
/// [`COMMAND_NAME_MAX_CHARS`] characters, then end-of-input or whitespace.
/// Anything else — ordinary prose, leading whitespace, uppercase names, a `/`
/// inside the name, MCP `server:prompt` names, empty input — returns `None` so
/// the caller leaves its existing send path untouched.
pub fn parse_command_draft(draft: &str) -> Option<CommandDraft<'_>> {
    let rest = draft.strip_prefix('/')?;
    let bytes = rest.as_bytes();
    let first = *bytes.first()?;
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return None;
    }
    let mut name_len = 0usize;
    while name_len < bytes.len() && name_len < COMMAND_NAME_MAX_CHARS {
        let byte = bytes[name_len];
        if byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_' {
            name_len += 1;
        } else {
            break;
        }
    }
    let name = &rest[..name_len];
    let after = &rest[name_len..];
    if after.is_empty() {
        return Some(CommandDraft {
            name,
            args_text: "",
        });
    }
    let next = after.chars().next()?;
    if !command_whitespace(next) {
        return None;
    }
    Some(CommandDraft {
        name,
        args_text: after.trim_matches(command_whitespace),
    })
}

/// Match ECMAScript whitespace in the desktop and OpenCode parsers. A
/// pasted BOM separates arguments, while the Unicode NEXT LINE does not.
fn command_whitespace(ch: char) -> bool {
    ch == '\u{feff}' || (ch != '\u{85}' && ch.is_whitespace())
}

/// Length in chars of a leading `[Image <digits>]` attachment marker, if any.
///
/// Mirrors the desktop `\[Image\s+\d+\]` alternative: case-insensitive
/// `Image`, at least one whitespace character, at least one ASCII digit, then
/// `]`. The marker is only recognised at the start of a token (the parser
/// checks it before ordinary whitespace splitting).
fn image_marker_len(chars: &[char]) -> Option<usize> {
    if chars.first() != Some(&'[') || chars.len() < 9 {
        return None;
    }
    const WORD: [char; 5] = ['i', 'm', 'a', 'g', 'e'];
    for (offset, expected) in WORD.iter().enumerate() {
        if chars.get(1 + offset)?.to_ascii_lowercase() != *expected {
            return None;
        }
    }
    let mut index = 6;
    let whitespace_start = index;
    while index < chars.len() && command_whitespace(chars[index]) {
        index += 1;
    }
    if index == whitespace_start {
        return None;
    }
    let digits_start = index;
    while index < chars.len() && chars[index].is_ascii_digit() {
        index += 1;
    }
    if index == digits_start || chars.get(index) != Some(&']') {
        return None;
    }
    Some(index + 1)
}

/// Split a positional prompt into arguments, including standalone quoted
/// phrases and image markers. MCP historically skips a dangling opener.
/// Custom templates retain it as literal text, like OpenCode.
pub fn parse_command_arguments(input: &str) -> Vec<String> {
    parse_arguments(input, ArgumentUse::Prompt).values
}

/// Parse positional values for a reviewed MCP request. Return None if a
/// leading quote does not form one whole argument. Interior apostrophes
/// in ordinary words and paths are literal, just as in the draft parser.
pub fn parse_reviewed_prompt_arguments(input: &str) -> Option<Vec<String>> {
    let parsed = parse_arguments(input, ArgumentUse::Prompt);
    (!parsed.malformed_quote).then_some(parsed.values)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArgumentUse {
    Prompt,
    Template,
}

struct ParsedArguments {
    values: Vec<String>,
    malformed_quote: bool,
}

fn parse_arguments(input: &str, usage: ArgumentUse) -> ParsedArguments {
    let chars: Vec<_> = input.chars().collect();
    let mut tokens = Vec::new();
    let mut malformed_quote = false;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if command_whitespace(ch) {
            index += 1;
            continue;
        }
        if ch == '[' {
            if let Some(length) = image_marker_len(&chars[index..]) {
                tokens.push(chars[index..index + length].iter().collect());
                index += length;
                continue;
            }
        }
        // Only a quote at a word boundary may start a group. An apostrophe
        // inside a filename or a contraction never opens or closes one.
        let quote = ch == '"' || ch == '\'';
        if quote && (index == 0 || command_whitespace(chars[index - 1])) {
            if let Some(offset) = chars[index + 1..].iter().position(|&c| c == ch) {
                let end = index + 1 + offset;
                if chars.get(end + 1).is_none_or(|&c| command_whitespace(c)) {
                    tokens.push(chars[index + 1..end].iter().collect());
                    index = end + 1;
                    continue;
                }
            }
        }
        // A complete quoted argument already advanced past this point.
        // Preserve the legacy fallback for drafts and custom templates,
        // but let a reviewed request reject the entire ambiguous input.
        malformed_quote |= quote;
        let start = index;
        while index < chars.len() && !command_whitespace(chars[index]) {
            index += 1;
        }
        let raw = &chars[start..index];
        let split = if quote && raw.len() >= 2 && raw.last() == Some(&ch) {
            &raw[1..raw.len() - 1]
        } else if quote && usage == ArgumentUse::Prompt && !raw[1..].contains(&ch) {
            if raw.len() == 1 {
                continue;
            }
            &raw[1..]
        } else {
            raw
        };
        tokens.push(split.iter().collect());
    }
    ParsedArguments {
        values: tokens,
        malformed_quote,
    }
}

/// Read a positive, one-based position immediately following a dollar sign.
/// An oversized position still counts as the highest placeholder, but is
/// beyond every possible argument list.
fn positional_placeholder(suffix: &str) -> Option<(usize, &str)> {
    if !matches!(suffix.as_bytes().first(), Some(b'1'..=b'9')) {
        return None;
    }
    let count = suffix.bytes().take_while(u8::is_ascii_digit).count();
    let (digits, rest) = suffix.split_at(count);
    Some((digits.parse().unwrap_or(usize::MAX), rest))
}

/// Expand a custom command template with the text typed after `/name`.
///
/// The highest numbered placeholder gets its argument and all following
/// arguments joined by spaces, even if repeated or out of order. Lower
/// positions get one argument. Missing arguments expand to empty text.
/// `$ARGUMENTS` keeps the original trimmed input, including its quotes.
///
/// Substitution never re-expands inserted text or evaluates shell commands.
/// `$0` and positions with leading zeros are literal. When no placeholders
/// occur, nonempty input is appended after a blank line.
pub fn expand_command_template(template: &str, args_text: &str) -> String {
    let args = args_text.trim_matches(command_whitespace);
    let mut parts = template.split('$');
    let prefix = parts.next().unwrap_or_default();
    let highest = parts
        .clone()
        .filter_map(|part| positional_placeholder(part).map(|(number, _)| number))
        .max();
    let positional = if highest.is_some() {
        parse_arguments(args, ArgumentUse::Template).values
    } else {
        Vec::new()
    };
    let tail = highest
        .and_then(|number| positional.get(number - 1..))
        .map(|values| values.join(" "))
        .unwrap_or_default();

    let mut output = String::with_capacity(template.len() + args.len());
    output.push_str(prefix);
    let mut used = highest.is_some();
    for part in parts {
        if let Some(rest) = part.strip_prefix("ARGUMENTS") {
            used = true;
            output.push_str(args);
            output.push_str(rest);
        } else if let Some((number, rest)) = positional_placeholder(part) {
            if Some(number) == highest {
                output.push_str(&tail);
            } else if let Some(value) = positional.get(number - 1) {
                output.push_str(value);
            }
            output.push_str(rest);
        } else {
            output.push('$');
            output.push_str(part);
        }
    }
    if !used && !args.is_empty() {
        output.push_str("\n\n");
        output.push_str(args);
    }
    output.trim_matches(command_whitespace).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    use std::fs;
    use std::path::Path;

    #[test]
    fn failed_replacement_preserves_the_previous_version() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("existing.md");
        fs::write(&target, "original").unwrap();
        assert!(replace_file(&dir.path().join("missing.tmp"), &target).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
    }

    struct Fixture {
        dir: TempDir,
        paths: ConfigPaths,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("create temp dir");
            let workspace = dir.path().join("workspace");
            fs::create_dir_all(&workspace).expect("create workspace");
            let paths = ConfigPaths::from_roots(
                dir.path().join("config"),
                dir.path().join("data"),
                &workspace,
            );
            Self { dir, paths }
        }

        fn project_dir(&self) -> &Path {
            &self.paths.project_commands_dir
        }

        fn global_dir(&self) -> &Path {
            &self.paths.global_commands_dir
        }

        fn project_path(&self, name: &str) -> std::path::PathBuf {
            self.project_dir().join(format!("{name}.md"))
        }

        fn global_path(&self, name: &str) -> std::path::PathBuf {
            self.global_dir().join(format!("{name}.md"))
        }
    }

    fn input(name: &str, scope: ConfigScope) -> CustomCommandInput {
        CustomCommandInput {
            name: name.to_owned(),
            description: "Review a change with the team checklist".to_owned(),
            argument_hint: Some("<path>".to_owned()),
            agent: None,
            model: None,
            subtask: false,
            body: "Review the following carefully: $ARGUMENTS".to_owned(),
            scope,
        }
    }

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(path, content).expect("write file");
    }

    fn invalid_message(error: CommandStoreError) -> String {
        match error {
            CommandStoreError::Invalid(message) => message,
            other => panic!("expected CommandStoreError::Invalid, got: {other}"),
        }
    }

    #[test]
    fn save_creates_project_command_with_frontmatter_and_loader_sees_it() {
        let fixture = Fixture::new();
        assert!(!fixture.project_dir().exists());

        save_custom_command(&fixture.paths, &input("review2", ConfigScope::Project))
            .expect("save project command");

        let path = fixture.project_path("review2");
        let text = fs::read_to_string(&path).expect("read saved command");
        assert_eq!(
            text,
            "---\ndescription: \"Review a change with the team checklist\"\nargument-hint: \"<path>\"\n---\n\nReview the following carefully: $ARGUMENTS\n"
        );
        assert!(!fixture.paths.project_config.exists());
        assert!(!fixture.paths.global_commands_dir.exists());

        // The strict loader used by the runtime sees the saved command.
        let loaded = load_commands(&fixture.paths).expect("load commands");
        let command = loaded.get("review2").expect("review2 loaded");
        assert_eq!(command.name, "review2");
        assert_eq!(
            command.description.as_deref(),
            Some("Review a change with the team checklist")
        );
        assert_eq!(command.argument_hint.as_deref(), Some("<path>"));
        assert_eq!(command.body, "Review the following carefully: $ARGUMENTS");
        assert_eq!(command.scope, ConfigScope::Project);
        assert_eq!(command.path, path);

        // Manager listing: one project row, effective, no notices, no temp files.
        let listed = load_custom_commands(&fixture.paths).expect("list commands");
        assert!(listed.notices.is_empty(), "notices: {:?}", listed.notices);
        assert_eq!(listed.entries.len(), 1);
        let entry = &listed.entries[0];
        assert_eq!(entry.definition.name, "review2");
        assert_eq!(entry.definition.scope, ConfigScope::Project);
        assert!(!entry.shadowed);
        assert!(!entry.overrides_global);
        assert!(entry.extra_fields.is_empty());
        assert_eq!(listed.commands.len(), 1);
        let names: Vec<String> = fs::read_dir(fixture.project_dir())
            .expect("read commands dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["review2.md".to_owned()]);
    }

    #[test]
    fn save_global_command_creates_global_dir_and_loads_without_a_description_hint() {
        let fixture = Fixture::new();
        let mut command = input("standup", ConfigScope::Global);
        command.description = "  Daily standup summary  ".to_owned();
        command.argument_hint = Some("   ".to_owned());
        command.body = "\nSummarize today's progress.\n".to_owned();
        save_custom_command(&fixture.paths, &command).expect("save global command");

        let path = fixture.global_path("standup");
        let text = fs::read_to_string(&path).expect("read global command");
        assert_eq!(
            text,
            "---\ndescription: \"Daily standup summary\"\n---\n\nSummarize today's progress.\n"
        );
        assert!(!fixture.project_dir().exists());

        let listed = load_custom_commands(&fixture.paths).expect("list commands");
        assert_eq!(listed.entries.len(), 1);
        let definition = &listed.entries[0].definition;
        assert_eq!(
            definition.description.as_deref(),
            Some("Daily standup summary")
        );
        assert_eq!(definition.argument_hint, None);
        assert_eq!(definition.body, "Summarize today's progress.");
        assert_eq!(definition.scope, ConfigScope::Global);
    }

    #[test]
    fn project_and_global_can_share_a_name_and_both_stay_listed_with_shadowing() {
        let fixture = Fixture::new();
        let mut global = input("explain", ConfigScope::Global);
        global.description = "Global explanation".to_owned();
        global.body = "Global body: $ARGUMENTS".to_owned();
        save_custom_command(&fixture.paths, &global).expect("save global");
        let mut project = input("explain", ConfigScope::Project);
        project.description = "Project explanation".to_owned();
        project.body = "Project body: $ARGUMENTS".to_owned();
        save_custom_command(&fixture.paths, &project).expect("save project");

        // Both files exist independently; project wins in the effective loader.
        assert!(fixture.global_path("explain").is_file());
        assert!(fixture.project_path("explain").is_file());
        let effective = load_commands(&fixture.paths).expect("load commands");
        assert_eq!(effective.len(), 1);
        assert_eq!(effective["explain"].body, "Project body: $ARGUMENTS");
        assert_eq!(effective["explain"].scope, ConfigScope::Project);

        let listed = load_custom_commands(&fixture.paths).expect("list commands");
        assert!(listed.notices.is_empty());
        assert_eq!(listed.entries.len(), 2);
        let project_entry = &listed.entries[0];
        assert_eq!(project_entry.definition.scope, ConfigScope::Project);
        assert!(project_entry.overrides_global);
        assert!(!project_entry.shadowed);
        let global_entry = &listed.entries[1];
        assert_eq!(global_entry.definition.scope, ConfigScope::Global);
        assert!(global_entry.shadowed);
        assert!(!global_entry.overrides_global);
        assert_eq!(global_entry.definition.body, "Global body: $ARGUMENTS");
        assert_eq!(listed.commands.len(), 1);
        assert_eq!(listed.commands["explain"].body, "Project body: $ARGUMENTS");

        // Editing the shadowed global file still edits only the global layer.
        let mut global_edit = global.clone();
        global_edit.body = "Global body v2: $ARGUMENTS".to_owned();
        save_custom_command(&fixture.paths, &global_edit).expect("edit global");
        assert_eq!(
            load_commands(&fixture.paths)
                .expect("load")
                .get("explain")
                .map(|c| c.body.as_str()),
            Some("Project body: $ARGUMENTS")
        );

        // Deleting the project file un-shadows the global one.
        delete_custom_command(&fixture.paths, "explain", ConfigScope::Project)
            .expect("delete project");
        let after = load_custom_commands(&fixture.paths).expect("list after delete");
        assert_eq!(after.entries.len(), 1);
        assert_eq!(after.entries[0].definition.scope, ConfigScope::Global);
        assert!(!after.entries[0].shadowed);
        assert_eq!(after.commands["explain"].body, "Global body v2: $ARGUMENTS");
    }

    #[test]
    fn save_same_name_in_same_scope_edits_and_preserves_unknown_frontmatter_and_other_files() {
        let fixture = Fixture::new();
        let path = fixture.project_path("review2");
        write_file(
            &path,
            "---\ndescription: Old description\nargument_hint: <old>\nagent: plan\nmodel: muse-ember-1.1\nsubtask: true\n# keep this comment\npermission:\n  edit: deny\n---\n\nOld body\n",
        );
        let untouched = fixture.project_path("other");
        write_file(&untouched, "---\ndescription: Other\n---\nOther body\n");
        let other_global = fixture.global_path("globalkeep");
        write_file(&other_global, "Global other body\n");

        let mut edit = input("review2", ConfigScope::Project);
        edit.description = "New description: \"quoted\"".to_owned();
        edit.argument_hint = Some("<file> [focus]".to_owned());
        // T91: agent/model/subtask are managed now; the editor sends the
        // values it wants to keep.
        edit.agent = Some("plan".to_owned());
        edit.model = Some("muse-ember-1.1".to_owned());
        edit.subtask = true;
        edit.body = "New body line 1\n\nNew body line 2: $ARGUMENTS".to_owned();
        save_custom_command(&fixture.paths, &edit).expect("edit existing command");

        let text = fs::read_to_string(&path).expect("read edited command");
        // T91-managed keys are rewritten at the end; the comment, the unknown
        // map and every other unknown key are preserved verbatim.
        assert!(text.contains("agent: \"plan\"\n"), "text: {text}");
        assert!(text.contains("model: \"muse-ember-1.1\"\n"), "text: {text}");
        assert!(text.contains("subtask: true\n"), "text: {text}");
        assert!(text.contains("# keep this comment\n"), "text: {text}");
        assert!(text.contains("permission:\n  edit: deny\n"), "text: {text}");
        // Old managed keys are gone; the legacy snake-case hint is folded.
        assert!(!text.contains("argument_hint"), "text: {text}");
        assert!(!text.contains("Old description"), "text: {text}");
        assert!(!text.contains("Old body"), "text: {text}");
        assert!(
            text.contains("description: \"New description: \\\"quoted\\\"\"\n"),
            "text: {text}"
        );
        assert!(
            text.contains("argument-hint: \"<file> [focus]\"\n"),
            "text: {text}"
        );
        assert!(
            text.ends_with("New body line 1\n\nNew body line 2: $ARGUMENTS\n"),
            "text: {text}"
        );

        // The edited file round-trips through the strict loader with the unknown map
        // still parseable and the new fields applied.
        let loaded = load_commands(&fixture.paths).expect("load edited");
        let command = &loaded["review2"];
        assert_eq!(
            command.description.as_deref(),
            Some("New description: \"quoted\"")
        );
        assert_eq!(command.argument_hint.as_deref(), Some("<file> [focus]"));
        assert_eq!(
            command.body,
            "New body line 1\n\nNew body line 2: $ARGUMENTS"
        );
        assert_eq!(command.agent.as_deref(), Some("plan"));
        assert_eq!(command.model.as_deref(), Some("muse-ember-1.1"));
        assert!(command.subtask);
        let listed = load_custom_commands(&fixture.paths).expect("list");
        let entry = listed
            .entries
            .iter()
            .find(|entry| entry.definition.name == "review2")
            .expect("review2 row");
        assert_eq!(entry.extra_fields, vec!["permission".to_owned()]);

        // Other files in both layers are byte-for-byte untouched.
        assert_eq!(
            fs::read_to_string(&untouched).expect("read other"),
            "---\ndescription: Other\n---\nOther body\n"
        );
        assert_eq!(
            fs::read_to_string(&other_global).expect("read other global"),
            "Global other body\n"
        );
        assert_eq!(
            fs::read_dir(fixture.project_dir())
                .expect("read dir")
                .count(),
            2
        );
    }

    #[test]
    fn save_existing_file_without_frontmatter_adds_frontmatter_and_keeps_unknown_lines() {
        let fixture = Fixture::new();
        let path = fixture.project_path("plain");
        write_file(&path, "Just a plain body\nwith two lines\n");
        let mut edit = input("plain", ConfigScope::Project);
        edit.argument_hint = None;
        edit.body = "Rewritten plain body".to_owned();
        save_custom_command(&fixture.paths, &edit).expect("rewrite plain command");
        let text = fs::read_to_string(&path).expect("read rewritten");
        assert_eq!(
            text,
            "---\ndescription: \"Review a change with the team checklist\"\n---\n\nRewritten plain body\n"
        );
        let loaded = load_commands(&fixture.paths).expect("load");
        assert_eq!(
            loaded["plain"].description.as_deref(),
            Some("Review a change with the team checklist")
        );
        assert_eq!(loaded["plain"].body, "Rewritten plain body");
    }

    #[test]
    fn save_refuses_to_overwrite_a_malformed_existing_file() {
        let fixture = Fixture::new();
        let path = fixture.project_path("broken");
        let malformed = "---\ndescription: \"unterminated\n---\nOriginal body\n";
        write_file(&path, malformed);
        let error = save_custom_command(&fixture.paths, &input("broken", ConfigScope::Project))
            .expect_err("malformed existing file must not be overwritten");
        let message = invalid_message(error);
        assert!(message.contains("malformed"), "message: {message}");
        assert!(message.contains("broken.md"), "message: {message}");
        assert_eq!(fs::read_to_string(&path).expect("read broken"), malformed);
        // The tolerant listing reports it and still skips it for the menu.
        let listed = load_custom_commands(&fixture.paths).expect("list tolerant");
        assert!(listed.entries.is_empty());
        assert_eq!(listed.notices.len(), 1);
        assert!(
            listed.notices[0].contains("/broken"),
            "notice: {}",
            listed.notices[0]
        );
        assert!(
            listed.notices[0].contains("unterminated"),
            "notice: {}",
            listed.notices[0]
        );
    }

    #[test]
    fn malformed_and_symlinked_files_are_skipped_with_notices_while_valid_commands_load() {
        let fixture = Fixture::new();
        write_file(
            &fixture.project_path("good"),
            "---\ndescription: Good\n---\nGood body\n",
        );
        write_file(
            &fixture.project_path("bad"),
            "---\nnot a key value line\n---\nBad body\n",
        );
        write_file(&fixture.global_path("globalgood"), "Global body\n");
        write_file(
            &fixture.project_path("notes").with_extension("txt"),
            "ignored\n",
        );
        write_file(
            &fixture.project_dir().join("nested").join("deep.md"),
            "ignored\n",
        );
        fs::create_dir_all(fixture.project_dir().join("folder.md"))
            .expect("create directory named md");

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = fixture.dir.path().join("outside-secret.md");
            write_file(&outside, "---\ndescription: Outside\n---\nOutside body\n");
            symlink(&outside, fixture.project_path("linked")).expect("symlink command file");
        }

        let listed = load_custom_commands(&fixture.paths).expect("list tolerant");
        let names: Vec<&str> = listed
            .entries
            .iter()
            .map(|entry| entry.definition.name.as_str())
            .collect();
        assert_eq!(names, ["globalgood", "good"]);
        assert_eq!(listed.commands.len(), 2);
        assert_eq!(listed.commands["good"].body, "Good body");
        assert_eq!(listed.commands["globalgood"].body, "Global body");
        assert!(
            listed.notices.iter().any(|notice| notice.contains("/bad")),
            "notices: {:?}",
            listed.notices
        );
        assert!(
            listed
                .notices
                .iter()
                .any(|notice| notice.contains("not a key value")),
            "notices: {:?}",
            listed.notices
        );
        #[cfg(unix)]
        {
            assert!(
                listed
                    .notices
                    .iter()
                    .any(|notice| notice.contains("linked") && notice.contains("symlink")),
                "notices: {:?}",
                listed.notices
            );
            assert!(!listed.commands.contains_key("linked"));
        }
        // The strict loader still fails on the malformed file (existing semantics).
        assert!(load_commands(&fixture.paths).is_err());
    }

    #[test]
    fn command_name_validation_enforces_slug_reserved_and_traversal_rules() {
        for valid in ["a", "review2", "code-review", "test_1", "a1-b2_c3"] {
            assert!(
                validate_command_name(valid).is_ok(),
                "{valid} should be valid"
            );
            assert!(validate_command_name_format(valid).is_ok());
        }
        for invalid in [
            "",
            "Review",
            "a b",
            "../escape",
            "a/b",
            "a\\b",
            "a.b",
            "-leading",
            "_leading",
            "with space",
            "émoji",
            "..",
            ".",
        ] {
            let error = validate_command_name(invalid).expect_err("must reject");
            assert!(
                error.contains("valid command name") || error.contains("Enter a command name"),
                "{invalid}: {error}"
            );
            assert!(validate_command_name_format(invalid).is_err());
        }
        let too_long = "a".repeat(COMMAND_NAME_MAX_CHARS + 1);
        let error = validate_command_name(&too_long).expect_err("too long");
        assert!(error.contains("at most 32"), "error: {error}");
        assert!(validate_command_name(&"a".repeat(COMMAND_NAME_MAX_CHARS)).is_ok());
        for reserved in RESERVED_COMMAND_NAMES {
            let error =
                validate_command_name(reserved).expect_err("reserved built-in must be rejected");
            assert!(error.contains("built-in"), "{reserved}: {error}");
            assert!(
                error.contains(&format!("/{reserved}")),
                "{reserved}: {error}"
            );
            // Deleting a pre-existing hand-written file with a reserved name is
            // still allowed by the format-only check.
            assert!(validate_command_name_format(reserved).is_ok());
        }
        // Windows reserved device filenames are refused even though `.md` is added.
        for device in ["con", "prn", "aux", "nul", "com1", "lpt9"] {
            let error = validate_command_name(device).expect_err("device name");
            assert!(error.contains("Windows"), "{device}: {error}");
        }
        assert!(validate_command_name("console").is_ok());

        // No file is created for an invalid name (traversal can never touch disk).
        let fixture = Fixture::new();
        let error = save_custom_command(&fixture.paths, &input("../escape", ConfigScope::Project))
            .expect_err("traversal name must be rejected");
        assert!(invalid_message(error).contains("not a valid command name"));
        assert!(!fixture.dir.path().join("escape.md").exists());
        assert!(!fixture.project_dir().exists());
        let error = save_custom_command(&fixture.paths, &input("review", ConfigScope::Project))
            .expect_err("reserved name must be rejected");
        assert!(invalid_message(error).contains("built-in"));
        assert!(!fixture.project_path("review").exists());
    }

    #[test]
    fn side_questions_goals_and_todos_keep_legacy_templates_readable_but_block_saves() {
        let fixture = Fixture::new();
        for (name, scope, path) in [
            ("btw", ConfigScope::Project, fixture.project_path("btw")),
            ("side", ConfigScope::Project, fixture.project_path("side")),
            ("goal", ConfigScope::Global, fixture.global_path("goal")),
            ("todos", ConfigScope::Project, fixture.project_path("todos")),
        ] {
            let draft = input(name, scope);
            let blocked = || {
                let error = save_custom_command(&fixture.paths, &draft).unwrap_err();
                assert!(invalid_message(error).contains(&format!("/{name}")));
            };
            blocked();
            assert!(!path.exists());
            write_file(&path, "Legacy prompt\n");
            let commands = load_commands(&fixture.paths).unwrap();
            assert_eq!(commands[name].body, "Legacy prompt");
            let listed = load_custom_commands(&fixture.paths).unwrap();
            assert_eq!(listed.commands[name].body, "Legacy prompt");
            blocked();
            assert_eq!(fs::read_to_string(&path).unwrap(), "Legacy prompt\n");
            delete_custom_command(&fixture.paths, name, scope).unwrap();
            assert!(!path.exists());
            assert!(validate_command_name(&format!("{name}-helper")).is_ok());
        }
    }

    #[test]
    fn description_hint_and_body_validation_limits_are_enforced_without_writing() {
        let fixture = Fixture::new();

        assert!(validate_description("ok").is_ok());
        assert!(validate_description("")
            .expect_err("empty")
            .contains("Enter a short description"));
        assert!(validate_description("   ")
            .expect_err("blank")
            .contains("Enter a short description"));
        let too_long = "x".repeat(COMMAND_DESCRIPTION_MAX_CHARS + 1);
        assert!(validate_description(&too_long)
            .expect_err("too long")
            .contains("200"));
        assert!(validate_description(&"x".repeat(COMMAND_DESCRIPTION_MAX_CHARS)).is_ok());
        assert!(validate_description("line one\nline two")
            .expect_err("newline")
            .contains("single line"));
        assert!(validate_description("tab\there")
            .expect_err("control")
            .contains("single line"));

        assert!(validate_argument_hint("<path> [focus]").is_ok());
        assert!(validate_argument_hint("").is_ok());
        assert!(validate_argument_hint(&"h".repeat(121))
            .expect_err("too long")
            .contains("120"));
        assert!(validate_argument_hint("a\nb")
            .expect_err("newline")
            .contains("single line"));

        assert!(validate_command_body("do the thing").is_ok());
        assert!(validate_command_body("")
            .expect_err("empty")
            .contains("Enter the prompt template"));
        assert!(validate_command_body("  \n ")
            .expect_err("blank")
            .contains("Enter the prompt template"));
        let oversized = "b".repeat(COMMAND_BODY_MAX_BYTES + 1);
        let error = validate_command_body(&oversized).expect_err("oversize");
        assert!(error.contains("16 KiB"), "error: {error}");
        assert!(validate_command_body(&"b".repeat(COMMAND_BODY_MAX_BYTES)).is_ok());
        assert!(validate_command_body("a\0b")
            .expect_err("nul")
            .contains("NUL"));

        let mut bad = input("explain2", ConfigScope::Project);
        bad.description = "  ".to_owned();
        let error = save_custom_command(&fixture.paths, &bad).expect_err("empty description");
        assert!(invalid_message(error).contains("description"));
        assert!(!fixture.project_dir().exists());

        let mut bad = input("explain2", ConfigScope::Project);
        bad.body = "x".repeat(COMMAND_BODY_MAX_BYTES + 1);
        let error = save_custom_command(&fixture.paths, &bad).expect_err("oversized body");
        assert!(invalid_message(error).contains("16 KiB"));
        assert!(!fixture.project_path("explain2").exists());

        let mut bad = input("explain2", ConfigScope::Project);
        bad.argument_hint = Some("a\nb".to_owned());
        let error = save_custom_command(&fixture.paths, &bad).expect_err("multi-line hint");
        assert!(invalid_message(error).contains("single line"));
        assert!(!fixture.project_dir().exists());

        // Exactly the maximum body size is accepted.
        let mut ok = input("explain2", ConfigScope::Project);
        ok.body = "y".repeat(COMMAND_BODY_MAX_BYTES);
        save_custom_command(&fixture.paths, &ok).expect("max body accepted");
        assert!(fixture.project_path("explain2").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directories_and_targets_are_refused_for_save_and_delete() {
        use std::os::unix::fs::symlink;

        // 1. Symlinked project `.opencode` directory: nothing may be written outside.
        let fixture = Fixture::new();
        let outside = fixture.dir.path().join("outside");
        fs::create_dir_all(&outside).expect("create outside dir");
        symlink(&outside, fixture.paths.project_opencode_dir.clone()).expect("symlink .opencode");
        let error = save_custom_command(&fixture.paths, &input("review2", ConfigScope::Project))
            .expect_err("symlinked .opencode must be refused");
        assert!(invalid_message(error).contains("symlink"));
        assert!(!outside.join("commands").exists());

        // 2. Symlinked commands directory.
        let fixture = Fixture::new();
        let outside = fixture.dir.path().join("outside-commands");
        fs::create_dir_all(&outside).expect("create outside commands");
        fs::create_dir_all(fixture.project_dir().parent().expect("opencode parent"))
            .expect("create .opencode");
        symlink(&outside, fixture.project_dir()).expect("symlink commands dir");
        let error = save_custom_command(&fixture.paths, &input("review2", ConfigScope::Project))
            .expect_err("symlinked commands dir must be refused");
        assert!(invalid_message(error).contains("symlink"));
        assert!(!outside.join("review2.md").exists());
        let error = delete_custom_command(&fixture.paths, "review2", ConfigScope::Project)
            .expect_err("delete through symlinked dir must be refused");
        assert!(invalid_message(error).contains("symlink"));

        // 3. Symlinked target file: overwriting must refuse and leave the outside
        //    file byte-for-byte unchanged.
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.project_dir()).expect("create commands dir");
        let outside_file = fixture.dir.path().join("outside.md");
        write_file(
            &outside_file,
            "---\ndescription: Outside\n---\nOutside body\n",
        );
        symlink(&outside_file, fixture.project_path("linked")).expect("symlink target");
        let error = save_custom_command(&fixture.paths, &input("linked", ConfigScope::Project))
            .expect_err("symlinked target must be refused");
        assert!(invalid_message(error).contains("symlink"));
        assert_eq!(
            fs::read_to_string(&outside_file).expect("read outside"),
            "---\ndescription: Outside\n---\nOutside body\n"
        );
        let error = delete_custom_command(&fixture.paths, "linked", ConfigScope::Project)
            .expect_err("symlinked target must not be deleted");
        assert!(invalid_message(error).contains("symlink"));
        assert!(
            outside_file.is_file(),
            "the outside file must stay untouched"
        );

        // 4. A global commands dir symlink is refused too.
        let fixture = Fixture::new();
        let outside_global = fixture.dir.path().join("outside-global");
        fs::create_dir_all(&outside_global).expect("create outside global");
        fs::create_dir_all(fixture.paths.global_config_dir.clone()).expect("create config dir");
        symlink(&outside_global, fixture.global_dir()).expect("symlink global commands dir");
        let error = save_custom_command(&fixture.paths, &input("standup", ConfigScope::Global))
            .expect_err("symlinked global commands dir must be refused");
        assert!(invalid_message(error).contains("symlink"));
        assert!(!outside_global.join("standup.md").exists());
    }

    #[test]
    fn a_directory_at_the_target_path_is_refused() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.project_path("folder")).expect("create dir named folder.md");
        let error = save_custom_command(&fixture.paths, &input("folder", ConfigScope::Project))
            .expect_err("directory target must be refused");
        assert!(invalid_message(error).contains("not a regular file"));
        assert!(!fixture.project_path("folder").is_file());
    }

    #[test]
    fn delete_removes_only_the_target_scope_and_reports_not_found_cleanly() {
        let fixture = Fixture::new();
        save_custom_command(&fixture.paths, &input("review2", ConfigScope::Project))
            .expect("save p");
        save_custom_command(&fixture.paths, &input("review2", ConfigScope::Global))
            .expect("save g");
        let other = fixture.project_path("keep");
        write_file(&other, "Keep me\n");

        delete_custom_command(&fixture.paths, "review2", ConfigScope::Project)
            .expect("delete project");
        assert!(!fixture.project_path("review2").exists());
        assert!(
            fixture.global_path("review2").is_file(),
            "global scope stays"
        );
        assert!(other.is_file(), "other command stays");

        // Deleting again is a clean not-found error naming the scope.
        let error = delete_custom_command(&fixture.paths, "review2", ConfigScope::Project)
            .expect_err("second delete not found");
        match &error {
            CommandStoreError::NotFound { name, scope } => {
                assert_eq!(name, "review2");
                assert_eq!(*scope, "project");
            }
            other => panic!("expected NotFound, got {other}"),
        }
        assert_eq!(
            error.to_string(),
            "command `/review2` was not found in the project scope"
        );
        let error = delete_custom_command(&fixture.paths, "never", ConfigScope::Global)
            .expect_err("missing global");
        assert!(matches!(
            error,
            CommandStoreError::NotFound {
                scope: "global",
                ..
            }
        ));

        // Missing directories are a clean not-found for delete (never created).
        let empty = Fixture::new();
        let error = delete_custom_command(&empty.paths, "nothing", ConfigScope::Global)
            .expect_err("missing dir not found");
        assert!(matches!(error, CommandStoreError::NotFound { .. }));
        assert!(!empty.global_dir().exists());

        // Path-like names are rejected before touching disk.
        let error = delete_custom_command(&fixture.paths, "../keep", ConfigScope::Project)
            .expect_err("traversal delete");
        assert!(invalid_message(error).contains("not a valid command name"));
        assert!(other.is_file());

        // A pre-existing hand-written file with a reserved built-in name can be
        // removed (format-only validation) without being saveable.
        write_file(
            &fixture.project_path("review"),
            "---\ndescription: legacy\n---\nlegacy body\n",
        );
        assert!(
            save_custom_command(&fixture.paths, &input("review", ConfigScope::Project)).is_err()
        );
        delete_custom_command(&fixture.paths, "review", ConfigScope::Project)
            .expect("delete legacy");
        assert!(!fixture.project_path("review").exists());
    }

    #[test]
    fn save_is_atomic_leaves_no_temp_files_and_replaces_existing_content() {
        let fixture = Fixture::new();
        save_custom_command(&fixture.paths, &input("review2", ConfigScope::Project))
            .expect("first save");
        let first = fs::read_to_string(fixture.project_path("review2")).expect("read first");
        let mut second = input("review2", ConfigScope::Project);
        second.description = "Second description".to_owned();
        second.body = "Second body".to_owned();
        save_custom_command(&fixture.paths, &second).expect("second save");
        let after = fs::read_to_string(fixture.project_path("review2")).expect("read second");
        assert_ne!(first, after);
        assert!(after.contains("Second description"));
        assert!(after.contains("Second body"));
        assert!(!after.contains("Review a change"));

        // Exactly one regular file remains: no temp leftovers and no hidden files.
        let names: Vec<String> = fs::read_dir(fixture.project_dir())
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["review2.md".to_owned()]);

        // Updating the global layer after the project dir already exists leaves the
        // project file untouched.
        let project_before =
            fs::read_to_string(fixture.project_path("review2")).expect("read project");
        save_custom_command(&fixture.paths, &input("review2", ConfigScope::Global))
            .expect("global save");
        assert_eq!(
            fs::read_to_string(fixture.project_path("review2")).expect("read project after"),
            project_before
        );
        assert!(fixture.global_path("review2").is_file());
    }

    #[test]
    fn editing_preserves_quoted_unknown_frontmatter_and_reparse_round_trips() {
        let fixture = Fixture::new();
        let path = fixture.project_path("quoted");
        write_file(
            &path,
            "---\ndescription: \"Old\"\nname: \"quoted: value # not a comment\"\ncolor: 'single''quote'\n---\nOld body\n",
        );
        let mut edit = input("quoted", ConfigScope::Project);
        edit.description = "New".to_owned();
        edit.argument_hint = Some("hint".to_owned());
        edit.body = "New body".to_owned();
        save_custom_command(&fixture.paths, &edit).expect("edit quoted");
        let text = fs::read_to_string(&path).expect("read quoted");
        assert!(
            text.contains("name: \"quoted: value # not a comment\"\n"),
            "text: {text}"
        );
        assert!(text.contains("color: 'single''quote'\n"), "text: {text}");
        let reloaded = load_commands(&fixture.paths).expect("reload after edit");
        let command = &reloaded["quoted"];
        assert_eq!(command.description.as_deref(), Some("New"));
        assert_eq!(command.argument_hint.as_deref(), Some("hint"));
        assert_eq!(command.body, "New body");
        // Saving a second time (now with generated quoted managed values) stays stable.
        save_custom_command(&fixture.paths, &edit).expect("second edit");
        assert_eq!(fs::read_to_string(&path).expect("read second"), text);
    }

    // -----------------------------------------------------------------------
    // T91 — `agent`, `model` and `subtask` execution frontmatter
    // -----------------------------------------------------------------------

    #[test]
    fn opencode_subagent_controls_child_routing_and_remains_explicit_after_edits() {
        let fixture = Fixture::new();
        for (name, scope, path) in [
            (
                "local-worker",
                ConfigScope::Project,
                fixture.project_path("local-worker"),
            ),
            (
                "global-worker",
                ConfigScope::Global,
                fixture.global_path("global-worker"),
            ),
        ] {
            write_file(&path,"---\ndescription: Worker\nsubtask: false\nsubagent: true\ncolor: orange\n# shared\n---\nRead notes\n");
            assert!(load_commands(&fixture.paths).unwrap()[name].subtask);
            for value in [false, true] {
                let mut edit = input(name, scope);
                edit.subtask = value;
                save_custom_command(&fixture.paths, &edit).unwrap();
                let text = fs::read_to_string(&path).unwrap();
                assert_eq!(text.matches("subagent:").count(), 1);
                assert!(text.contains(&format!("subagent: {value}\n")));
                assert!(!text.contains("subtask:"));
                assert!(text.contains("color: orange\n# shared\n"));
                let listing = load_custom_commands(&fixture.paths).unwrap();
                let row = listing
                    .entries
                    .iter()
                    .find(|row| row.definition.name == name)
                    .unwrap();
                assert_eq!(row.extra_fields, ["color"]);
                assert_eq!(row.definition.subtask, value);
                assert_eq!(load_commands(&fixture.paths).unwrap()[name].subtask, value);
            }
        }
    }

    #[test]
    fn subagent_false_takes_precedence_and_invalid_command_flags_never_run() {
        let fixture = Fixture::new();
        let path = fixture.project_path("local-worker");
        write_file(
            &path,
            "---\ndescription: Worker\nsubagent: false\nsubtask: true\n---\nRead notes\n",
        );
        assert!(!load_commands(&fixture.paths).unwrap()["local-worker"].subtask);
        for bad in [
            "subagent: yes",
            "subagent:",
            "subagent:\n  nested: true",
            "subagent: true\nsubtask: always",
            "subtask: true\nsubagent: FALSE",
        ] {
            write_file(
                &path,
                &format!("---\ndescription: Worker\n{bad}\n---\nRead notes\n"),
            );
            assert!(load_commands(&fixture.paths).is_err(), "{bad}");
            let listing = load_custom_commands(&fixture.paths).unwrap();
            assert!(listing.entries.is_empty(), "{bad}");
            assert!(!listing.notices.is_empty(), "{bad}");
        }
    }

    #[test]
    fn t91_parse_reads_agent_model_subtask_and_keeps_other_keys_as_extra() {
        let fixture = Fixture::new();
        let path = fixture.project_path("review2");
        write_file(
            &path,
            "---\ndescription: Review\nargument-hint: <x>\nagent: reviewer2\nmodel: muse-ember-1.1\nsubtask: true\ncolor: blue\n---\nBody $ARGUMENTS\n",
        );
        let loaded = load_commands(&fixture.paths).expect("strict load");
        let command = &loaded["review2"];
        assert_eq!(command.agent.as_deref(), Some("reviewer2"));
        assert_eq!(command.model.as_deref(), Some("muse-ember-1.1"));
        assert!(command.subtask);
        assert_eq!(command.body, "Body $ARGUMENTS");

        let manager = load_custom_commands(&fixture.paths).expect("manager load");
        assert!(manager.notices.is_empty(), "notices: {:?}", manager.notices);
        assert_eq!(manager.entries.len(), 1);
        let entry = &manager.entries[0];
        // T91 keys are surfaced on the definition and removed from extras.
        assert_eq!(entry.extra_fields, vec!["color".to_owned()]);
        assert_eq!(entry.definition.agent.as_deref(), Some("reviewer2"));
        assert_eq!(entry.definition.model.as_deref(), Some("muse-ember-1.1"));
        assert!(entry.definition.subtask);
    }

    #[test]
    fn t91_absent_fields_default_to_none_and_false_and_write_no_keys() {
        let fixture = Fixture::new();
        save_custom_command(&fixture.paths, &input("plain", ConfigScope::Project))
            .expect("save plain");
        let text = fs::read_to_string(fixture.project_path("plain")).expect("read");
        assert!(!text.contains("agent:"), "text: {text}");
        assert!(!text.contains("model:"), "text: {text}");
        assert!(!text.contains("subtask:"), "text: {text}");
        let loaded = load_commands(&fixture.paths).expect("load");
        let command = &loaded["plain"];
        assert_eq!(command.agent, None);
        assert_eq!(command.model, None);
        assert!(!command.subtask);
    }

    #[test]
    fn t91_save_round_trips_agent_model_subtask_and_empty_means_automatic() {
        let fixture = Fixture::new();
        let mut command = input("review2", ConfigScope::Project);
        command.agent = Some("  reviewer2  ".to_owned());
        command.model = Some(" muse-ember-1.1 ".to_owned());
        command.subtask = true;
        save_custom_command(&fixture.paths, &command).expect("save");
        let text = fs::read_to_string(fixture.project_path("review2")).expect("read");
        assert!(
            text.contains("description: \"Review a change with the team checklist\"\n"),
            "text: {text}"
        );
        assert!(text.contains("agent: \"reviewer2\"\n"), "text: {text}");
        assert!(text.contains("model: \"muse-ember-1.1\"\n"), "text: {text}");
        assert!(text.contains("subtask: true\n"), "text: {text}");
        let loaded = load_commands(&fixture.paths).expect("load");
        let parsed = &loaded["review2"];
        assert_eq!(parsed.agent.as_deref(), Some("reviewer2"));
        assert_eq!(parsed.model.as_deref(), Some("muse-ember-1.1"));
        assert!(parsed.subtask);

        // Clearing a managed field removes the key; a legacy hand-written
        // `argument_hint` is still folded into `argument-hint`.
        let mut cleared = input("review2", ConfigScope::Project);
        cleared.agent = Some("  ".to_owned());
        cleared.model = None;
        cleared.subtask = false;
        save_custom_command(&fixture.paths, &cleared).expect("clear");
        let after = fs::read_to_string(fixture.project_path("review2")).expect("read after");
        assert!(!after.contains("agent:"), "after: {after}");
        assert!(!after.contains("model:"), "after: {after}");
        assert!(!after.contains("subtask:"), "after: {after}");
        let loaded = load_commands(&fixture.paths).expect("load after");
        assert_eq!(loaded["review2"].agent, None);
        assert_eq!(loaded["review2"].model, None);
        assert!(!loaded["review2"].subtask);
    }

    #[test]
    fn t91_edit_rewrites_managed_fields_and_preserves_unknown_keys_in_place() {
        let fixture = Fixture::new();
        let path = fixture.project_path("review2");
        write_file(
            &path,
            "---\ndescription: Old\nagent: oldagent\nmodel: old-model\nsubtask: true\ncolor: blue\n# a comment\n---\nOld body\n",
        );
        let mut edit = input("review2", ConfigScope::Project);
        edit.agent = Some("build".to_owned());
        edit.model = Some("muse-ember-1.1".to_owned());
        edit.subtask = false;
        save_custom_command(&fixture.paths, &edit).expect("edit");
        let text = fs::read_to_string(&path).expect("read");
        assert!(!text.contains("oldagent"), "text: {text}");
        assert!(!text.contains("old-model"), "text: {text}");
        assert!(!text.contains("subtask:"), "text: {text}");
        assert!(text.contains("color: blue\n"), "text: {text}");
        assert!(text.contains("# a comment\n"), "text: {text}");
        assert!(text.contains("agent: \"build\"\n"), "text: {text}");
        assert!(text.contains("model: \"muse-ember-1.1\"\n"), "text: {text}");
        let loaded = load_commands(&fixture.paths).expect("load");
        assert_eq!(loaded["review2"].agent.as_deref(), Some("build"));
        assert_eq!(loaded["review2"].model.as_deref(), Some("muse-ember-1.1"));
        assert!(!loaded["review2"].subtask);
        let listed = load_custom_commands(&fixture.paths).expect("list");
        assert_eq!(listed.entries[0].extra_fields, vec!["color".to_owned()]);

        // The same edit through the tolerant manager preserves the aliases:
        // `subtask: false` round-trips as absent, `agent`/`model` stay quoted.
        let mut again = edit.clone();
        again.agent = None;
        again.model = None;
        save_custom_command(&fixture.paths, &again).expect("edit again");
        let text = fs::read_to_string(&path).expect("read again");
        assert!(!text.contains("agent:"), "text: {text}");
        assert!(!text.contains("model:"), "text: {text}");
        assert!(text.contains("color: blue\n"), "text: {text}");
    }

    #[test]
    fn t91_invalid_agent_model_and_subtask_are_parse_errors_in_strict_loader() {
        let fixture = Fixture::new();
        let cases = [
            ("bad-agent", "---\ndescription: Bad\nagent: Not A Slug\n---\nbody\n"),
            (
                "long-agent",
                "---\ndescription: Bad\nagent: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n---\nbody\n",
            ),
            (
                "bad-model-space",
                "---\ndescription: Bad\nmodel: muse ember\n---\nbody\n",
            ),
            (
                "long-model",
                "---\ndescription: Bad\nmodel: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n---\nbody\n",
            ),
            (
                "bad-subtask",
                "---\ndescription: Bad\nsubtask: yes\n---\nbody\n",
            ),
            (
                "subtask-map",
                "---\ndescription: Bad\nsubtask:\n  nested: true\n---\nbody\n",
            ),
            (
                "agent-map",
                "---\ndescription: Bad\nagent:\n  name: reviewer\n---\nbody\n",
            ),
        ];
        for (name, source) in cases {
            write_file(&fixture.project_path(name), source);
            let loaded = load_commands(&fixture.paths);
            assert!(
                loaded.is_err(),
                "`{name}` must be rejected by the strict loader, got {loaded:?}"
            );
        }
        // The tolerant manager skips each bad file with a notice and keeps
        // listing nothing for them (never silently loads a typo).
        let manager = load_custom_commands(&fixture.paths).expect("tolerant load");
        assert!(manager.commands.is_empty());
        assert!(manager.entries.is_empty());
        assert_eq!(manager.notices.len(), cases.len());
        assert!(manager
            .notices
            .iter()
            .any(|notice| notice.contains("expected `true` or `false`")));
    }

    #[test]
    fn t91_save_validates_agent_and_model_format_and_caps() {
        let fixture = Fixture::new();
        let mut bad = input("review2", ConfigScope::Project);
        bad.agent = Some("Not A Slug".to_owned());
        let message =
            invalid_message(save_custom_command(&fixture.paths, &bad).expect_err("bad agent"));
        assert!(
            message.contains("not a valid agent name"),
            "message: {message}"
        );
        assert!(!fixture.project_path("review2").exists());

        let mut bad = input("review2", ConfigScope::Project);
        bad.agent = Some("a".repeat(COMMAND_AGENT_MAX_CHARS + 1));
        let message =
            invalid_message(save_custom_command(&fixture.paths, &bad).expect_err("long agent"));
        assert!(
            message.contains("at most 32 characters"),
            "message: {message}"
        );

        let mut bad = input("review2", ConfigScope::Project);
        bad.model = Some("two words".to_owned());
        let message =
            invalid_message(save_custom_command(&fixture.paths, &bad).expect_err("bad model"));
        assert!(
            message.contains("cannot contain spaces"),
            "message: {message}"
        );

        let mut bad = input("review2", ConfigScope::Project);
        bad.model = Some("m".repeat(COMMAND_MODEL_MAX_CHARS + 1));
        let message =
            invalid_message(save_custom_command(&fixture.paths, &bad).expect_err("long model"));
        assert!(
            message.contains("128 characters or fewer"),
            "message: {message}"
        );

        // Boundary values are accepted: 32-char agent, 128-char model and the
        // real catalog shapes (`provider/model:free`, `~alias`).
        let mut good = input("review2", ConfigScope::Project);
        good.agent = Some("a".repeat(COMMAND_AGENT_MAX_CHARS));
        good.model = Some(format!("{}:free", "m".repeat(COMMAND_MODEL_MAX_CHARS - 5)));
        save_custom_command(&fixture.paths, &good).expect("boundary save");
        let loaded = load_commands(&fixture.paths).expect("load");
        assert_eq!(
            loaded["review2"].agent.as_deref().map(str::len),
            Some(COMMAND_AGENT_MAX_CHARS)
        );
        assert_eq!(
            loaded["review2"].model.as_deref().map(str::len),
            Some(COMMAND_MODEL_MAX_CHARS)
        );
    }

    #[test]
    fn t91_parse_accepts_builtin_names_and_all_catalog_id_shapes() {
        for agent in BUILTIN_AGENT_NAMES {
            assert!(validate_command_agent(agent).is_ok(), "agent {agent}");
        }
        for model in [
            "muse-ember-1.1",
            "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free",
            "~z-ai/glm-latest:free",
            "claude-sonnet-4-5",
        ] {
            assert!(validate_command_model(model).is_ok(), "model {model}");
        }
        assert!(validate_command_agent("").is_ok());
        assert!(validate_command_model("   ").is_ok());
        assert!(validate_command_agent("reviewer2").is_ok());
        assert!(validate_command_model("muse:ember@v1").is_ok());
        assert!(validate_command_model("muse\tember").is_err());
        assert!(validate_command_agent("Upper").is_err());
        assert!(validate_command_agent("a b").is_err());
    }

    // -----------------------------------------------------------------------
    // T98: typed custom-command draft parsing + expansion (desktop parity)
    // -----------------------------------------------------------------------

    #[test]
    fn t98_expand_template_substitutes_arguments_and_positionals() {
        assert_eq!(
            expand_command_template("Review: $ARGUMENTS", "the diff"),
            "Review: the diff"
        );
        assert_eq!(
            expand_command_template("$ARGUMENTS then $ARGUMENTS", "x"),
            "x then x"
        );
        assert_eq!(
            expand_command_template("Review: $ARGUMENTS", "  hello world  "),
            "Review: hello world"
        );
        // No args: the placeholder disappears literally (OpenCode rule).
        assert_eq!(expand_command_template("Review: $ARGUMENTS", ""), "Review:");
        assert_eq!(expand_command_template("  Trim me  ", ""), "Trim me");

        // Positional args, quoted strings kept whole, missing ones empty.
        assert_eq!(
            expand_command_template("Compare $1 with $2", "alpha \"two words\""),
            "Compare alpha with two words"
        );
        assert_eq!(
            expand_command_template("Compare $1 with $2", "alpha \"two words\" extra"),
            "Compare alpha with two words extra"
        );
        assert_eq!(
            expand_command_template("First: $1 / missing: $2 / again: $1", "only"),
            "First: only / missing:  / again: only"
        );
        assert_eq!(expand_command_template("$10 of $1", "a b c"), "of a");
        assert_eq!(
            expand_command_template("Quotes: $1 | $2", "'single quoted' \"double quoted\""),
            "Quotes: single quoted | double quoted"
        );
        assert_eq!(
            expand_command_template("Zero: $0 / huge: $99999999999999999999999", "a"),
            "Zero: $0 / huge:"
        );
    }

    #[test]
    fn highest_command_position_collects_the_tail_wherever_it_occurs() {
        assert_eq!(
            expand_command_template("$1 | $2", "\u{feff}one\u{feff}two\u{85}three\u{a0}four"),
            "one | two\u{85}three four"
        );
        assert_eq!(
            expand_command_template(
                "$3 | $1 | $3",
                "one two \"three  words\"\n\t'four five' six"
            ),
            "three  words four five six | one | three  words four five six"
        );
        assert_eq!(
            expand_command_template("$10 / $2", "1 2 3 4 5 6 7 8 9 10 11"),
            "10 11 / 2"
        );
        assert_eq!(
            expand_command_template("$1 / $ARGUMENTS", "  'one two'  [Image 1]  $2  "),
            "one two [Image 1] $2 / 'one two'  [Image 1]  $2"
        );
        assert_eq!(
            expand_command_template("$1", "literal !`echo hi` $ARGUMENTS"),
            "literal !`echo hi` $ARGUMENTS"
        );
    }

    #[test]
    fn zero_positions_stay_literal_and_oversized_positions_expand_to_empty() {
        assert_eq!(
            expand_command_template("$0 / $01", "one two"),
            "$0 / $01\n\none two"
        );
        assert_eq!(
            expand_command_template("$0 / $01 / $1", "one two"),
            "$0 / $01 / one two"
        );
        assert_eq!(
            expand_command_template("$1[$999999999999999999999999]", "one two"),
            "one[]"
        );
    }

    #[test]
    fn t98_expand_template_appends_arguments_without_a_placeholder() {
        assert_eq!(
            expand_command_template("Summarize the standup.", "extra notes"),
            "Summarize the standup.\n\nextra notes"
        );
        assert_eq!(
            expand_command_template("Summarize the standup.", ""),
            "Summarize the standup."
        );
        assert_eq!(
            expand_command_template("Plain body", "  one  "),
            "Plain body\n\none"
        );
    }

    #[test]
    fn t98_expand_template_is_single_pass_and_never_interpolates_shell_text() {
        assert_eq!(
            expand_command_template("Args: $ARGUMENTS", "literal $1 and $ARGUMENTS"),
            "Args: literal $1 and $ARGUMENTS"
        );
        assert_eq!(expand_command_template("$1 / $2", "$2 $1"), "$2 / $1");
        assert_eq!(
            expand_command_template("Run !`rm -rf /` for $ARGUMENTS", "me"),
            "Run !`rm -rf /` for me"
        );
        // A `$` that is neither `$ARGUMENTS` nor digits stays literal.
        assert_eq!(
            expand_command_template("Cost $ or $ARGUMENTSx", "ok"),
            "Cost $ or okx"
        );
    }

    #[test]
    fn windows_paths_in_command_arguments_are_literal_and_not_reexpanded() {
        let paths = r#""C:\source files\O'Brien\$2\" '\\host\shared dir\%USERPROFILE%' D:\a.rs"#;
        assert_eq!(
            expand_command_template("$1 | $2 | $3", paths),
            r"C:\source files\O'Brien\$2\ | \\host\shared dir\%USERPROFILE% | D:\a.rs"
        );
        assert_eq!(expand_command_template("$ARGUMENTS", paths), paths);
    }

    #[cfg(windows)]
    #[test]
    fn command_loaders_both_recognize_uppercase_markdown_with_crlf() {
        let fixture = Fixture::new();
        let dir = &fixture.paths.project_commands_dir;
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("demo.MD"),
            "---\r\ndescription: Demo\r\n---\r\nReview $1\r\n",
        )
        .unwrap();
        let strict = load_commands(&fixture.paths).unwrap();
        let manager = load_custom_commands(&fixture.paths).unwrap();
        assert_eq!(strict["demo"].body, "Review $1");
        assert_eq!(manager.commands["demo"].body, "Review $1");
    }

    #[test]
    fn positional_templates_keep_literal_punctuation_and_only_group_whole_arguments() {
        for (raw, expected) in [
            (
                "don't change the user's report",
                "don't|change the user's report",
            ),
            ("O'Brien src/app.ts", "O'Brien|src/app.ts"),
            (
                "'two words' \"three more\" [Image 12]",
                "two words|three more [Image 12]",
            ),
            ("\"Ada's file\" [Image 1]", "Ada's file|[Image 1]"),
            ("x'y'z a\"b c\"d", "x'y'z|a\"b c\"d"),
            ("'x'y z", "'x'y|z"),
            ("\"unfinished phrase", "\"unfinished|phrase"),
            ("'alpha\nbeta' gamma", "alpha\nbeta|gamma"),
            ("\"\" end", "|end"),
            ("🐈.rs\u{feff}it’s", "🐈.rs|it’s"),
        ] {
            assert_eq!(expand_command_template("$1|$2", raw), expected, "{raw}");
        }
        assert_eq!(
            expand_command_template("$1|$2|$ARGUMENTS", "don't '$2 literal'"),
            "don't|$2 literal|don't '$2 literal'"
        );
        assert_eq!(
            parse_command_arguments("don't \"Ada's book\" user's"),
            ["don't", "Ada's book", "user's"]
        );
    }

    #[test]
    fn mcp_reviewed_words_use_the_same_token_boundaries_as_draft_values() {
        for (raw, expected) in [
            ("", vec![]),
            (
                "don't user's src/O'Neill.rs",
                vec!["don't", "user's", "src/O'Neill.rs"],
            ),
            (r#"C:\Ada's\a.rs"#, vec![r#"C:\Ada's\a.rs"#]),
            (
                r#""Ada's report.md" 'say "hello"' [Image 1]"#,
                vec!["Ada's report.md", r#"say "hello""#, "[Image 1]"],
            ),
            (r#"'' "" [image  21]"#, vec!["", "", "[image  21]"]),
            ("文\u{a0}'東京 駅'\u{feff}\"\"", vec!["文", "東京 駅", ""]),
            (r#"x'y'z a"b c"d"#, vec!["x'y'z", "a\"b", "c\"d"]),
        ] {
            let reviewed = parse_reviewed_prompt_arguments(raw).unwrap();
            assert_eq!(reviewed, expected, "{raw}");
            assert_eq!(reviewed, parse_command_arguments(raw), "{raw}");
        }
        for malformed in [
            "'",
            "don't 'unfinished",
            "src/O'Neill.rs '",
            "don't 'incomplete value",
            r#"odd"word "unfinished"#,
            r#""incomplete"tail"#,
            "'x'y",
            "'one''two'",
            "[Image 1]'oops",
            "start\u{feff}'",
            r#""closed" '' "forgotten"#,
        ] {
            assert_eq!(
                parse_reviewed_prompt_arguments(malformed),
                None,
                "{malformed}"
            );
        }
        // Requests require review. The same unfinished text remains
        // editable in drafts and literal in custom command expansion.
        assert_eq!(
            parse_command_arguments("don't 'unfinished"),
            ["don't", "unfinished"]
        );
        assert_eq!(
            expand_command_template("$1|$2", "don't 'unfinished"),
            "don't|'unfinished"
        );
    }

    #[test]
    fn t98_parse_arguments_keeps_quotes_and_image_markers_whole() {
        assert_eq!(
            parse_command_arguments("alpha \"two words\" 'single quoted' extra"),
            vec!["alpha", "two words", "single quoted", "extra"]
        );
        assert_eq!(parse_command_arguments("  "), Vec::<String>::new());
        assert_eq!(
            parse_command_arguments("[Image 1] describe [Image 12] this"),
            vec!["[Image 1]", "describe", "[Image 12]", "this"]
        );
        assert_eq!(
            parse_command_arguments("[image 3] and [Image 4]"),
            vec!["[image 3]", "and", "[Image 4]"]
        );
        // A marker-looking value that does not match the full shape splits on
        // whitespace like ordinary text.
        assert_eq!(
            parse_command_arguments("[Image nope] tail"),
            vec!["[Image", "nope]", "tail"]
        );
        // Unmatched quotes are skipped; the following run becomes a token.
        assert_eq!(
            parse_command_arguments("\"unterminated word"),
            vec!["unterminated", "word"]
        );
        assert_eq!(parse_command_arguments("\"\""), vec![""]);
    }

    #[test]
    fn t98_parse_draft_matches_only_leading_custom_slash_commands() {
        assert_eq!(
            parse_command_draft("/review2"),
            Some(CommandDraft {
                name: "review2",
                args_text: ""
            })
        );
        assert_eq!(
            parse_command_draft("/review2   hello world  "),
            Some(CommandDraft {
                name: "review2",
                args_text: "hello world"
            })
        );
        assert_eq!(
            parse_command_draft("/review2 line one\nline two").map(|draft| draft.args_text),
            Some("line one\nline two")
        );
        assert_eq!(
            parse_command_draft("/standup").map(|draft| draft.name),
            Some("standup")
        );
        // Shape-valid names: whether they are custom commands is the caller's
        // lookup decision (built-ins / MCP prompts stay untouched).
        for shape_valid in ["/review", "/mcp", "/review2x hello", "/unknown hello"] {
            assert!(parse_command_draft(shape_valid).is_some(), "{shape_valid}");
        }
        for rejected in [
            "/demo:review topic",
            " /review2 hello",
            "please /review2 hello",
            "/Review2 hello",
            "/review2/hello",
            "",
            "/",
        ] {
            assert!(
                parse_command_draft(rejected).is_none(),
                "{rejected:?} must not match a custom command draft"
            );
        }
        let too_long = format!("/{}", "a".repeat(COMMAND_NAME_MAX_CHARS + 1));
        assert!(
            parse_command_draft(&too_long).is_none(),
            "33-char command names are not valid drafts"
        );
        // A 32-char name is the inclusive maximum.
        let longest = format!("/{}", "a".repeat(COMMAND_NAME_MAX_CHARS));
        assert_eq!(
            parse_command_draft(&longest).map(|draft| draft.name.len()),
            Some(COMMAND_NAME_MAX_CHARS)
        );
    }
}
