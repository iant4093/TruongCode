//! Custom subagent definitions (T52): `.opencode/agents/*.md` (project),
//! `.opencode/agent/*.md` (project alias), `agents/*.md` (global) and
//! `agent/*.md` (global alias).
//!
//! Each direct `*.md` child of an agents directory is one custom agent. The
//! filename stem is the agent name (validated as
//! `[a-z0-9][a-z0-9_-]{0,31}`; `explore` and `general` are reserved for the
//! built-in subagents), optional simple frontmatter supplies `description`,
//! `mode`, `model`, `tools`, `temperature`, `steps` and OpenCode-compatible
//! fields handled as notices, and the Markdown body is the child's system
//! prompt. Project definitions override global definitions with the same name;
//! within a layer `agents/` wins over the `agent/` alias.
//!
//! Malformed frontmatter, invalid names/values, oversize files and symlinked
//! files are skipped with a human-readable notice in
//! [`LoadedCustomAgents::notices`] — one bad definition never fails the whole
//! config load. Missing directories are fine. Files are read as regular files
//! (never through symlinks) and capped at [`CUSTOM_AGENT_MAX_BYTES`].
//!
//! Supported frontmatter:
//!
//! | Key | Meaning |
//! | :--- | :--- |
//! | `description` | One-line description shown to the model and in Settings; falls back to the first body line |
//! | `mode` | `primary` (selectable as the main chat agent), `subagent` (subagent tool only), `all` (both; default `all`) |
//! | `model` | Optional catalog model id; resolved by the runtime, Automatic (chat model) when absent/unavailable. A primary has its own model override; subagent children keep their resolved model |
//! | `tools` | Either a comma/space-separated strict allowlist (`read, glob, grep`) or an indented OpenCode-style boolean map (`write: false`); default = full parent toolset minus `subagent` |
//! | `temperature` | Optional finite value `0..=2`, applied to the child's provider requests |
//! | `steps` / `maxSteps` | Optional child step budget (1–100) |
//! | `hidden` / `disable` | `true` skips the definition with a notice |
//! | `permission` | Ignored with a notice (TruongCode permissions use the global permission engine) |

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::error::ConfigError;
use super::frontmatter;
use super::instructions::ConfigScope;
use super::paths::ConfigPaths;

/// Largest custom-agent Markdown file accepted (whole file, bytes).
pub const CUSTOM_AGENT_MAX_BYTES: usize = 32 * 1024;
/// Largest number of custom agents loaded; extra definitions are skipped with a
/// notice.
pub const CUSTOM_AGENT_MAX_COUNT: usize = 64;
/// Largest agent name length (characters).
pub const CUSTOM_AGENT_NAME_MAX_CHARS: usize = 32;
/// Largest description shown to the model / Settings (characters); longer
/// descriptions are truncated.
pub const CUSTOM_AGENT_DESCRIPTION_MAX_CHARS: usize = 240;
/// Largest model id accepted from frontmatter (characters).
pub const CUSTOM_AGENT_MODEL_MAX_CHARS: usize = 128;
/// Lower bound of the accepted `temperature` range.
pub const CUSTOM_AGENT_TEMPERATURE_MIN: f32 = 0.0;
/// Upper bound of the accepted `temperature` range.
pub const CUSTOM_AGENT_TEMPERATURE_MAX: f32 = 2.0;
/// Upper bound of the accepted `steps`/`maxSteps` child step budget.
pub const CUSTOM_AGENT_MAX_STEPS: usize = 100;
/// Agent names reserved for the built-in subagents.
pub const RESERVED_AGENT_NAMES: [&str; 2] = ["explore", "general"];
/// Agent names reserved for the built-in primary chat agent (`Build`). A
/// custom agent cannot shadow the default agent id.
pub const RESERVED_PRIMARY_AGENT_NAMES: [&str; 1] = ["build"];

/// How a custom agent may be invoked (OpenCode `mode` frontmatter, T65).
///
/// * `primary` — selectable as the **main chat agent**; not offered through
///   the `subagent` tool.
/// * `subagent` — invokable only through the built-in `subagent` tool; not
///   listed in the composer agent picker.
/// * `all` (the default when `mode` is omitted) — both a main chat agent and
///   a `subagent` tool target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomAgentMode {
    /// OpenCode `mode: primary`: main chat agent only.
    Primary,
    /// OpenCode `mode: subagent`: `subagent` tool only.
    Subagent,
    /// OpenCode `mode: all` / missing `mode`: both main chat agent and `subagent`.
    All,
}

impl CustomAgentMode {
    /// Wire/config spelling (`primary`, `subagent` or `all`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Subagent => "subagent",
            Self::All => "all",
        }
    }

    /// Whether this definition is selectable as the main chat agent (the
    /// composer agent picker and `set_agent` accept `primary` and `all`).
    pub fn is_primary_selectable(self) -> bool {
        matches!(self, Self::Primary | Self::All)
    }

    /// Whether this definition is invokable through the `subagent` tool
    /// (`subagent` and `all`; `primary`-only definitions are excluded from the
    /// tool schema).
    pub fn is_subagent_selectable(self) -> bool {
        matches!(self, Self::Subagent | Self::All)
    }
}

/// How a custom agent's `tools` frontmatter restricts the child toolset.
///
/// The restriction is always applied on top of the **parent's** live toolset
/// (built-ins, skills, MCP, browser, …): it can only remove tools, never add a
/// tool the parent does not have, and the `subagent` tool is always removed so
/// custom children can never recurse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomAgentToolPolicy {
    /// No `tools` frontmatter: every parent tool except `subagent`.
    Inherit,
    /// Comma/space-separated strict allowlist: only these parent tools (minus
    /// `subagent`). Unknown names cannot enable anything and are ignored.
    Allow(Vec<String>),
    /// OpenCode-style boolean map: every parent tool except the entries set to
    /// `false` (and `subagent`). `true` entries do not restrict the rest.
    Disable(Vec<String>),
}

impl CustomAgentToolPolicy {
    /// Compact human-readable summary for Settings.
    pub fn summary(&self) -> String {
        match self {
            Self::Inherit => "Full toolset except subagent".to_owned(),
            Self::Allow(names) if names.is_empty() => "No tools".to_owned(),
            Self::Allow(names) => format!("Only: {}", names.join(", ")),
            Self::Disable(names) if names.is_empty() => "Full toolset except subagent".to_owned(),
            Self::Disable(names) => format!("All except: {}", names.join(", ")),
        }
    }
}

/// One loaded custom agent definition.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomAgentDefinition {
    /// Validated agent name (filename stem): `[a-z0-9][a-z0-9_-]{0,31}`.
    pub name: String,
    /// One-line description (frontmatter `description`, else the first body
    /// line), truncated to [`CUSTOM_AGENT_DESCRIPTION_MAX_CHARS`].
    pub description: String,
    /// Markdown body after the frontmatter: the child's system prompt.
    pub body: String,
    /// Optional catalog model id; `None` means Automatic (the chat model).
    /// Unknown/unavailable ids are resolved by the runtime with an Automatic
    /// fallback and a warning — they never fail config loading.
    pub model: Option<String>,
    /// Tool restriction policy (see [`CustomAgentToolPolicy`]).
    pub tools: CustomAgentToolPolicy,
    /// Optional sampling temperature (`0..=2`).
    pub temperature: Option<f32>,
    /// Optional child step budget (`steps` / `maxSteps`, 1–100).
    pub max_steps_per_turn: Option<usize>,
    /// Declared OpenCode mode (`primary`, `subagent` or `all`).
    pub mode: CustomAgentMode,
    /// Source Markdown file.
    pub path: PathBuf,
    /// Whether the definition came from the global or project layer.
    pub scope: ConfigScope,
}

/// Result of loading custom agent definitions: the effective map (keyed by
/// agent name, project overriding global) plus non-fatal notices for skipped
/// or partially ignored definitions.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LoadedCustomAgents {
    /// Effective custom agents in deterministic name order.
    pub agents: BTreeMap<String, CustomAgentDefinition>,
    /// Human-readable notices (skipped definitions, ignored fields). Never
    /// contains file contents or secrets.
    pub notices: Vec<String>,
}

/// Load custom agents from the global then the project layer.
///
/// Within a layer the `agent/` alias directory is read before `agents/`, so
/// `agents/` wins on a name collision; project definitions override global
/// ones. Missing directories are fine. A per-file problem (malformed
/// frontmatter, invalid name/value, oversize or symlinked file, disabled
/// agent) skips just that file and records a notice. A directory that exists
/// but cannot be listed is a typed [`ConfigError::Read`].
pub fn load_custom_agents(paths: &ConfigPaths) -> Result<LoadedCustomAgents, ConfigError> {
    let mut loaded = LoadedCustomAgents::default();
    let directories = [
        (&paths.global_agent_alias_dir, ConfigScope::Global),
        (&paths.global_agents_dir, ConfigScope::Global),
        (&paths.project_agent_alias_dir, ConfigScope::Project),
        (&paths.project_agents_dir, ConfigScope::Project),
    ];
    for (directory, scope) in directories {
        load_directory(directory, scope, &mut loaded)?;
    }
    Ok(loaded)
}

fn load_directory(
    directory: &Path,
    scope: ConfigScope,
    loaded: &mut LoadedCustomAgents,
) -> Result<(), ConfigError> {
    // Never follow a symlinked agents directory (it could point outside the
    // workspace or global config dir). Missing directories are fine.
    match fs::symlink_metadata(directory) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            loaded.notices.push(format!(
                "skipped custom agents directory `{}`: symlinks are not followed",
                directory.display()
            ));
            return Ok(());
        }
        Ok(metadata) if !metadata.is_dir() => return Ok(()),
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

    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ConfigError::Read {
            path: directory.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            loaded.notices.push(format!(
                "skipped custom agent with a non-UTF-8 filename in `{}`",
                directory.display()
            ));
            continue;
        };
        if file_name.starts_with('.') {
            continue;
        }
        if path.extension().and_then(|extension| extension.to_str()) != Some("md") {
            continue;
        }
        // Never follow symlinks for agent definitions (a symlink could point
        // outside the workspace or global config dir). Directories are ignored.
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                loaded.notices.push(format!(
                    "skipped custom agent `{}`: could not inspect it ({error})",
                    path.display()
                ));
                continue;
            }
        };
        if metadata.file_type().is_symlink() {
            loaded.notices.push(format!(
                "skipped symlinked custom agent `{}` (symlinks are not followed)",
                path.display()
            ));
            continue;
        }
        if !metadata.file_type().is_file() {
            continue;
        }
        candidates.push((file_name.to_owned(), path));
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0));

    for (file_name, path) in candidates {
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            loaded.notices.push(format!(
                "skipped custom agent `{}`: filename is not valid UTF-8",
                path.display()
            ));
            continue;
        };
        let name = stem.to_owned();
        if let Err(reason) = validate_agent_name(&name) {
            loaded.notices.push(format!(
                "skipped `{}` ({file_name}): {reason}",
                path.display()
            ));
            continue;
        }
        let replacing_existing = loaded.agents.contains_key(&name);
        if !replacing_existing && loaded.agents.len() >= CUSTOM_AGENT_MAX_COUNT {
            loaded.notices.push(format!(
                "skipped `{}` ({file_name}): custom agent limit of {CUSTOM_AGENT_MAX_COUNT} reached",
                path.display()
            ));
            continue;
        }
        match load_one(&name, &path, scope, &mut loaded.notices) {
            Ok(definition) => {
                loaded.agents.insert(name, definition);
            }
            Err(reason) => {
                loaded
                    .notices
                    .push(format!("skipped custom agent `{name}`: {reason}"));
            }
        }
    }
    Ok(())
}

fn validate_agent_name(name: &str) -> Result<(), String> {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return Err("empty agent name".to_owned());
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!(
            "invalid agent name `{name}`: expected `[a-z0-9][a-z0-9_-]{{0,31}}`"
        ));
    }
    if name.chars().count() > CUSTOM_AGENT_NAME_MAX_CHARS {
        return Err(format!(
            "invalid agent name `{name}`: at most {CUSTOM_AGENT_NAME_MAX_CHARS} characters"
        ));
    }
    if !characters.all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || character == '_'
            || character == '-'
    }) {
        return Err(format!(
            "invalid agent name `{name}`: expected `[a-z0-9][a-z0-9_-]{{0,31}}`"
        ));
    }
    if RESERVED_AGENT_NAMES.contains(&name) {
        return Err(format!(
            "the name `{name}` is reserved for the built-in subagent"
        ));
    }
    if RESERVED_PRIMARY_AGENT_NAMES.contains(&name) {
        return Err(format!(
            "the name `{name}` is reserved for the built-in Build agent"
        ));
    }
    Ok(())
}

fn load_one(
    name: &str,
    path: &Path,
    scope: ConfigScope,
    notices: &mut Vec<String>,
) -> Result<CustomAgentDefinition, String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("`{}`: could not inspect the file ({error})", path.display()))?;
    if metadata.file_type().is_symlink() {
        return Err(format!("`{}`: symlinks are not followed", path.display()));
    }
    if metadata.len() > CUSTOM_AGENT_MAX_BYTES as u64 {
        return Err(format!(
            "`{}`: file is {} bytes, above the {CUSTOM_AGENT_MAX_BYTES}-byte limit",
            path.display(),
            metadata.len()
        ));
    }
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            return Err(format!("`{}`: file is not valid UTF-8", path.display()))
        }
        Err(error) => {
            return Err(format!(
                "`{}`: could not read the file ({error})",
                path.display()
            ))
        }
    };
    let document = frontmatter::parse(&source)
        .map_err(|message| format!("`{}`: {message}", path.display()))?;

    // `hidden` / `disable`: skip the definition entirely.
    for key in ["hidden", "disable"] {
        if let Some(raw) = document.get(key) {
            let value = parse_bool(raw).map_err(|message| format!("`{key}`: {message}"))?;
            if value {
                return Err(format!(
                    "`{}`: `{key}: true` disables this definition",
                    path.display()
                ));
            }
        }
    }

    // `mode`: `primary` is selectable as the main chat agent, `subagent` is
    // tool-only and `all` (the default) is both (T65).
    let mode = match document
        .get("mode")
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        None | Some("all") => CustomAgentMode::All,
        Some("subagent") => CustomAgentMode::Subagent,
        Some("primary") => CustomAgentMode::Primary,
        Some(other) => {
            return Err(format!(
                "`{}`: invalid mode `{other}`; expected `primary`, `subagent` or `all`",
                path.display()
            ))
        }
    };

    let body = document.body.trim().to_owned();
    if body.is_empty() {
        return Err(format!("`{}`: missing prompt body", path.display()));
    }
    if body.len() > CUSTOM_AGENT_MAX_BYTES {
        return Err(format!(
            "`{}`: prompt body exceeds the {CUSTOM_AGENT_MAX_BYTES}-byte limit",
            path.display()
        ));
    }

    // Description: required by OpenCode docs for discoverability, but tolerate
    // its absence by falling back to the first body line (like a title).
    let description = match document
        .get("description")
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => value.to_owned(),
        None => first_body_line(&body).unwrap_or_default(),
    };
    if description.is_empty() {
        return Err(format!(
            "`{}`: missing `description` and the prompt body has no first line to fall back to",
            path.display()
        ));
    }
    let description = truncate_chars(&description, CUSTOM_AGENT_DESCRIPTION_MAX_CHARS);

    let model = match document
        .get("model")
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value)
            if value.chars().count() <= CUSTOM_AGENT_MODEL_MAX_CHARS
                && !value
                    .chars()
                    .any(|character| character.is_whitespace() || character.is_control()) =>
        {
            Some(value.to_owned())
        }
        Some(value) => {
            notices.push(format!(
                "custom agent `{name}` (`{}`): ignored invalid `model` `{}`; using Automatic",
                path.display(),
                truncate_chars(value, 60)
            ));
            None
        }
        None => None,
    };

    let tools = parse_tools(&document, name, path, notices)?;

    let temperature = match document
        .get("temperature")
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(raw) => match raw.parse::<f32>() {
            Ok(value)
                if value.is_finite()
                    && (CUSTOM_AGENT_TEMPERATURE_MIN..=CUSTOM_AGENT_TEMPERATURE_MAX)
                        .contains(&value) =>
            {
                Some(value)
            }
            _ => {
                return Err(format!(
                    "`{}`: `temperature` must be a number between {CUSTOM_AGENT_TEMPERATURE_MIN} and {CUSTOM_AGENT_TEMPERATURE_MAX}",
                    path.display()
                ))
            }
        },
        None => None,
    };

    let max_steps_per_turn = match document
        .get_any(&["steps", "maxSteps", "max_steps"])
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(raw) => match raw.parse::<usize>() {
            Ok(value) if (1..=CUSTOM_AGENT_MAX_STEPS).contains(&value) => Some(value),
            _ => {
                return Err(format!(
                "`{}`: `steps` must be a positive integer between 1 and {CUSTOM_AGENT_MAX_STEPS}",
                path.display()
            ))
            }
        },
        None => None,
    };

    // OpenCode fields we deliberately do not implement: notice, never fail.
    if document.get("permission").is_some() || document.get_map("permission").is_some() {
        notices.push(format!(
            "custom agent `{name}` (`{}`): `permission` frontmatter is ignored; TruongCode permissions come from the global permission engine",
            path.display()
        ));
    }
    if let Some(declared) = document
        .get("name")
        .map(str::trim)
        .filter(|value| !value.is_empty() && *value != name)
    {
        notices.push(format!(
            "custom agent `{name}` (`{}`): frontmatter `name: {declared}` is ignored; the filename stem is the agent name",
            path.display()
        ));
    }
    let ignored: Vec<&str> = ["prompt", "system", "top_p", "color", "options", "variant"]
        .into_iter()
        .filter(|key| document.get(key).is_some())
        .collect();
    if !ignored.is_empty() {
        notices.push(format!(
            "custom agent `{name}` (`{}`): ignored unsupported field(s) {}",
            path.display(),
            ignored.join(", ")
        ));
    }

    Ok(CustomAgentDefinition {
        name: name.to_owned(),
        description,
        body,
        model,
        tools,
        temperature,
        max_steps_per_turn,
        mode,
        path: path.to_path_buf(),
        scope,
    })
}

fn parse_tools(
    document: &frontmatter::Document,
    name: &str,
    path: &Path,
    notices: &mut Vec<String>,
) -> Result<CustomAgentToolPolicy, String> {
    let flat = document
        .any_inline_value("tools")
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let map = document.get_map("tools");
    if flat.is_some() && map.is_some() {
        return Err(format!(
            "`{}`: `tools` must be either a comma-separated allowlist or an indented boolean map, not both",
            path.display()
        ));
    }
    if let Some(flat) = flat {
        let mut allowlist: Vec<String> = Vec::new();
        for token in flat.split(|character: char| character == ',' || character.is_whitespace()) {
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            if !token.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.' | '*')
            }) {
                return Err(format!(
                    "`{}`: invalid tool name `{token}` in `tools` allowlist",
                    path.display()
                ));
            }
            if !allowlist.iter().any(|existing| existing == token) {
                allowlist.push(token.to_owned());
            }
        }
        if allowlist.is_empty() {
            return Err(format!(
                "`{}`: `tools` allowlist is empty; list tool names or remove the field",
                path.display()
            ));
        }
        return Ok(CustomAgentToolPolicy::Allow(allowlist));
    }
    if let Some(entries) = map {
        if entries.is_empty() {
            notices.push(format!(
                "custom agent `{name}` (`{}`): empty `tools:` map; using the full toolset",
                path.display()
            ));
            return Ok(CustomAgentToolPolicy::Inherit);
        }
        let mut disabled: Vec<String> = Vec::new();
        for (raw_key, raw_value) in entries {
            let key = raw_key.trim().trim_matches('"').trim_matches('\'');
            if key.is_empty() {
                return Err(format!(
                    "`{}`: `tools` map contains an empty tool name",
                    path.display()
                ));
            }
            let allowed = parse_bool(raw_value)
                .map_err(|message| format!("`{}`: `tools.{key}`: {message}", path.display()))?;
            if !allowed && !disabled.iter().any(|existing| existing == key) {
                disabled.push(key.to_owned());
            }
        }
        return Ok(CustomAgentToolPolicy::Disable(disabled));
    }
    Ok(CustomAgentToolPolicy::Inherit)
}

fn parse_bool(raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!(
            "expected `true` or `false`, found `{}`",
            truncate_chars(other, 40)
        )),
    }
}

fn first_body_line(body: &str) -> Option<String> {
    body.lines()
        .map(|line| line.trim().trim_start_matches('#').trim())
        .find(|line| !line.is_empty())
        .map(|line| line.to_owned())
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_owned();
    }
    let mut truncated: String = value.chars().take(max_chars.saturating_sub(1)).collect();
    truncated.push('…');
    truncated
}
