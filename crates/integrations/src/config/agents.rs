//! Custom subagent definitions (T52): `.opencode/agents/*.md` (project),
//! `.opencode/agent/*.md` (project alias), `agents/*.md` (global) and
//! `agent/*.md` (global alias).
//!
//! Each direct `*.md` child of an agents directory is one custom agent. The
//! filename stem is the agent name (validated as
//! `[a-z0-9][a-z0-9_-]{0,31}`; `explore` and `general` are reserved for the
//! built-in subagents), optional simple frontmatter supplies `description`,
//! `mode`, `model`, `tools`, `temperature`, `steps` and OpenCode-compatible
//! fields handled as notices. A nonempty Markdown body supplies the system
//! prompt. Otherwise the same file can provide a scalar system or prompt field.
//! Project definitions override global definitions with the same name.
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
//! | `system` / `prompt` | Prompt text when the Markdown body is blank |
//! | `description` | One-line description shown to the model and in Settings; falls back to the first body line |
//! | `mode` | `primary` (selectable as the main chat agent), `subagent` (subagent tool only), `all` (both; default `all`) |
//! | `model` | Optional catalog model id; resolved by the runtime, Automatic (chat model) when absent/unavailable. A primary has its own model override; subagent children keep their resolved model |
//! | `tools` | Either a comma/space-separated strict allowlist (`read, glob, grep`) or an indented OpenCode-style boolean map (`write: false`); default = full parent toolset minus `subagent` |
//! | `temperature` | Optional finite value `0..=2`, applied to the child's provider requests |
//! | `steps` / `maxSteps` | Optional child step budget (1–100) |
//! | `disabled` / `disable` / `hidden` | Disable this agent by name, including lower-priority files. `disabled` takes precedence over `disable` |
//! | `permission` | OpenCode-style map: an action key maps to `allow`, `ask` or `deny`, or to an indented pattern→effect map. Enforced per agent (T85): global agents may allow/ask/deny; project agents can only narrow (their `allow` entries are dropped with a notice) |
//!
//! T85 turns the previously ignored `permission` frontmatter into per-agent
//! rules. Canonical actions are `read`, `edit`, `glob`, `grep`, `shell`/`bash`,
//! `webfetch`, `subagent`, `mcp` and `browser`; an action-level scalar expands
//! to the `*` pattern and pattern maps are ordered by ascending specificity so
//! the most specific match wins (last-match-wins, same globset semantics as
//! `[permissions]`; shell prefix allows still downgrade compound commands to
//! `ask`). Invalid effects, shapes, empty patterns or invalid globs reject the
//! whole definition with a notice; unknown action keys are ignored with a
//! notice and their raw lines are preserved verbatim when the editor rewrites
//! the file. Project-scoped definitions can never widen the global engine:
//! `allow` entries are dropped at parse time (and again by the core policy) so
//! a workspace agent cannot turn a global ask/deny into an allow. `bash` is
//! accepted as an alias for `shell`; the editor writes the canonical `shell`
//! key.
//!
//! T82 adds a safe management layer on top of the read-only runtime loader:
//!
//! * [`load_custom_agent_manager`] lists **every** valid project/global file
//!   (including alias-folder rows, global rows shadowed by a project
//!   definition and files disabled with `disabled: true` or a legacy flag) plus
//!   the effective runtime map and non-fatal notices. Both views use the same
//!   precedence rules and active-agent limit.
//! * [`save_custom_agent`] creates or edits one Markdown file. `Project` writes
//!   `<workspace>/.opencode/agents/<name>.md`; `Global` writes
//!   `<global config dir>/agents/<name>.md` — `agents/` is the canonical
//!   folder for writes, while pre-existing `agent/` alias files stay readable
//!   (and listed read-only). Names are validated
//!   (`[a-z0-9][a-z0-9_-]{0,31}`) and the built-in names
//!   `build`/`plan`/`explore`/`general` are rejected. Unknown frontmatter keys
//!   and ignored OpenCode fields are preserved verbatim; `description`, `mode`,
//!   `model`, `tools`, `temperature`, `steps` and `hidden` are rewritten by
//!   the editor. Writes are atomic (same-directory temp file + fsync + rename),
//!   only touch the one target file, refuse symlinked directories/targets and
//!   never overwrite a malformed existing file.
//! * [`delete_custom_agent`] removes one project/global `agents/` file and
//!   refuses symlinks, non-regular files and path-like names. The other scope
//!   is never touched.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;

use opencode_core::permission::engine::{pattern_specificity, validate_permission_glob};
use opencode_core::permission::{
    PermissionAction, PermissionEffect, PermissionRule, PermissionScope,
};

use super::error::ConfigError;
use super::frontmatter;
use super::fs_util::definition::Definition;
use super::fs_util::{guard_discovery_parent, linked, read_definition};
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
/// Built-in agent names that the T82 manager refuses to create or replace.
///
/// The runtime loader reserves `explore`/`general` (built-in subagents) and
/// `build` (default primary); the manager also refuses `plan` so a hand-written
/// file can never collide with the built-in Plan mode's id. Existing
/// hand-written files keep loading exactly as before; delete accepts these
/// names (format-only validation) so a stray file can still be removed.
pub const RESERVED_MANAGER_AGENT_NAMES: [&str; 4] = ["build", "plan", "explore", "general"];
/// Frontmatter keys owned by the T82/T85 editor. Every other key (including
/// `color`, `top_p`, …) is preserved verbatim when editing.
const MANAGED_AGENT_FRONTMATTER_KEYS: [&str; 12] = [
    "description",
    "mode",
    "model",
    "tools",
    "permission",
    "temperature",
    "steps",
    "maxSteps",
    "max_steps",
    "hidden",
    "disable",
    "disabled",
];
/// Largest number of tool names in one managed `tools` policy.
pub const CUSTOM_AGENT_TOOLS_MAX_COUNT: usize = 64;
/// Largest accepted tool name in a managed `tools` policy (characters).
pub const CUSTOM_AGENT_TOOL_NAME_MAX_CHARS: usize = 64;
/// Largest number of rules one managed `permission` map may expand to.
pub const CUSTOM_AGENT_PERMISSIONS_MAX_RULES: usize = 128;
/// Largest accepted permission pattern length (characters).
pub const CUSTOM_AGENT_PERMISSION_PATTERN_MAX_CHARS: usize = 256;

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
    /// The effective system prompt from this file's body or frontmatter.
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
    /// Effective per-agent permission rules parsed from the OpenCode-style
    /// `permission` map (T85), ordered for last-match-wins evaluation after
    /// ascending-specificity sorting. Empty when the file has no `permission`
    /// block. Project-scoped definitions never contain `allow` rules: project
    /// agents can only narrow the base permission engine.
    pub permissions: Vec<PermissionRule>,
    /// Source Markdown file.
    pub path: PathBuf,
    /// Whether the definition came from the global or project layer.
    pub scope: ConfigScope,
}

impl CustomAgentDefinition {
    /// Whether an active definition can be selected automatically for a
    /// fresh chat. Use the layered map so a project shadow takes priority.
    /// Allow and Ask can override a denial, including under auto-approval.
    pub fn can_be_default_primary(&self) -> bool {
        self.scope == ConfigScope::Global
            && !matches!(self.name.as_str(), "build" | "plan")
            && self.mode.is_primary_selectable()
            && self
                .permissions
                .iter()
                .all(|rule| rule.effect == PermissionEffect::Deny)
    }

    /// A description suitable for a read-only preview, before checking
    /// credentials. The parser also accepts a prompt line as a default
    /// description. Since its origin isn't recorded, hide identical labels.
    pub fn display_description(&self) -> Option<&str> {
        let label = self.description.trim();
        if label.is_empty()
            || first_body_line(&self.body).is_some_and(|line| {
                label == line || label == truncate_chars(&line, CUSTOM_AGENT_DESCRIPTION_MAX_CHARS)
            })
        {
            return None;
        }
        Some(label)
    }
}

/// Result of loading custom agent definitions: the effective map (keyed by
/// agent name, project overriding global) plus non-fatal notices for skipped
/// or partially ignored definitions.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LoadedCustomAgents {
    /// Effective custom agents in deterministic name order.
    pub agents: BTreeMap<String, CustomAgentDefinition>,
    /// A plan.md entry was discovered in a supported agent directory.
    /// Even a disabled, invalid or skipped file reserves the spelling so
    /// an explicit request cannot silently start a different primary.
    pub plan_file_present: bool,
    /// Human-readable notices (skipped definitions, ignored fields). Never
    /// contains file contents or secrets.
    pub notices: Vec<String>,
}

/// Load custom agents from the global then the project layer.
///
/// Within a layer the `agent/` alias directory is read before `agents/`, so
/// `agents/` wins on a name collision; project definitions override global
/// ones. Missing directories are fine. A per-file problem (malformed
/// frontmatter, invalid name/value, oversize or symlinked file) skips that
/// file and records a notice. A disable directive masks the name even if the
/// disabled file has no prompt or has invalid optional fields. A directory that exists
/// but cannot be listed is a typed [`ConfigError::Read`].
pub fn load_custom_agents(paths: &ConfigPaths) -> Result<LoadedCustomAgents, ConfigError> {
    load_agent_layers(paths, None)
}

#[derive(Default)]
struct AgentSelection {
    loaded: LoadedCustomAgents,
    disabled: BTreeSet<String>,
    // A canonical toggle can reuse a disabled alias from the same layer.
    // Never carry a trusted prompt or its permission grants into a project.
    dormant_aliases: BTreeMap<String, CustomAgentDefinition>,
}

fn load_agent_layers(
    paths: &ConfigPaths,
    mut rows: Option<&mut Vec<AgentRowCandidate>>,
) -> Result<LoadedCustomAgents, ConfigError> {
    let mut selection = AgentSelection::default();
    for (directory, scope, alias) in [
        (&paths.global_agent_alias_dir, ConfigScope::Global, true),
        (&paths.global_agents_dir, ConfigScope::Global, false),
        (&paths.project_agent_alias_dir, ConfigScope::Project, true),
        (&paths.project_agents_dir, ConfigScope::Project, false),
    ] {
        if scope == ConfigScope::Project {
            guard_discovery_parent(&paths.workspace_root, directory)?;
        }
        if alias {
            selection.dormant_aliases.clear();
        }
        collect_agent_rows(directory, scope, alias, rows.as_deref_mut(), &mut selection)?;
    }
    Ok(selection.loaded)
}

fn validate_loaded_agent_name(name: &str) -> Result<(), String> {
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

fn read_agent_document(path: &Path, scope: ConfigScope) -> Result<frontmatter::Document, String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("`{}`: could not inspect the file ({error})", path.display()))?;
    if linked(&metadata) {
        return Err(format!("`{}`: symlinks are not followed", path.display()));
    }
    if metadata.len() > CUSTOM_AGENT_MAX_BYTES as u64 {
        return Err(format!(
            "`{}`: file is {} bytes, above the {CUSTOM_AGENT_MAX_BYTES}-byte limit",
            path.display(),
            metadata.len()
        ));
    }
    let source = match read_definition(path, scope, CUSTOM_AGENT_MAX_BYTES as u64) {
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
    frontmatter::parse_agent(&source).map_err(|message| format!("`{}`: {message}", path.display()))
}

fn disabled_directive(
    document: &frontmatter::Document,
) -> Result<Option<(&'static str, bool)>, String> {
    let flag = |key: &'static str| {
        document
            .get(key)
            .map(|raw| {
                parse_bool(raw)
                    .map(|value| (key, value))
                    .map_err(|message| format!("`{key}`: {message}"))
            })
            .transpose()
    };
    // Preserve TruongCode's existing independent hidden switch. Prefer the
    // current OpenCode spelling when a legacy definition contains both.
    let hidden = flag("hidden")?;
    if matches!(hidden, Some((_, true))) {
        return Ok(hidden);
    }
    if let Some(value) = flag("disabled")? {
        return Ok(Some(value));
    }
    Ok(flag("disable")?.or(hidden))
}

// A Markdown body wins, as in OpenCode. Never fill an empty definition
// with a prompt or permissions from a less specific file. Refuse ambiguous
// inline instructions instead of guessing which ones to send to a model.
fn inline_prompt(document: &frontmatter::Document) -> Result<Option<&str>, String> {
    if !document.body.trim().is_empty() {
        return Ok(None);
    }
    let mut fields = document
        .frontmatter
        .iter()
        .filter(|(key, _)| matches!(key.as_str(), "system" | "prompt"));
    let Some((key, value)) = fields.next() else {
        return Ok(None);
    };
    if fields.next().is_some() || document.get_map(key).is_some() {
        return Err("expected a single text field for the agent prompt".to_owned());
    }
    let prompt = value.trim();
    if prompt.is_empty() {
        return Ok(None);
    }
    validate_agent_prompt(prompt)?;
    Ok(Some(key.as_str()))
}

fn parse_agent_fields(
    name: &str,
    path: &Path,
    scope: ConfigScope,
    document: frontmatter::Document,
    hidden: bool,
    notices: &mut Vec<String>,
) -> Result<(CustomAgentDefinition, Vec<String>), String> {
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

    let inline =
        inline_prompt(&document).map_err(|reason| format!("`{}`: {reason}", path.display()))?;
    let body = inline
        .and_then(|key| document.get(key))
        .unwrap_or(&document.body)
        .trim()
        .to_owned();
    if body.is_empty() && !hidden {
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
        None if body.is_empty() && hidden => format!("Disabled agent {name}"),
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

    // T85: OpenCode-style per-agent permission map. Invalid shapes/effects
    // reject the definition (like an invalid `mode`/`temperature`); unknown
    // action keys are ignored with a notice; project agents may only narrow.
    let permissions = parse_permissions(&document, name, path, scope, notices)?;

    // OpenCode fields we deliberately do not implement: notice, never fail.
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
        .filter(|key| Some(*key) != inline && document.get(key).is_some())
        .collect();
    if !ignored.is_empty() {
        notices.push(format!(
            "custom agent `{name}` (`{}`): ignored unsupported field(s) {}",
            path.display(),
            ignored.join(", ")
        ));
    }

    // Unknown frontmatter keys (and maps) are preserved verbatim on edit and
    // surfaced read-only in the manager; ignored OpenCode fields (`color`, …)
    // are included because the editor does not manage them. `permission` is
    // managed since T85 (unknown actions inside it are preserved separately
    // when an existing file is rewritten).
    let mut extra_fields: Vec<String> = Vec::new();
    for (key, _) in &document.frontmatter {
        if !MANAGED_AGENT_FRONTMATTER_KEYS.contains(&key.as_str())
            && inline != Some(key.as_str())
            && !extra_fields.iter().any(|existing| existing == key)
        {
            extra_fields.push(key.clone());
        }
    }
    for (key, _) in &document.maps {
        if !MANAGED_AGENT_FRONTMATTER_KEYS.contains(&key.as_str())
            && inline != Some(key.as_str())
            && !extra_fields.iter().any(|existing| existing == key)
        {
            extra_fields.push(key.clone());
        }
    }

    let definition = CustomAgentDefinition {
        name: name.to_owned(),
        description,
        body,
        model,
        tools,
        temperature,
        max_steps_per_turn,
        mode,
        permissions,
        path: path.to_path_buf(),
        scope,
    };
    Ok((definition, extra_fields))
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

/// Parse the OpenCode-style `permission` block of one custom agent (T85).
///
/// Supported shapes:
///
/// ```yaml
/// permission:
///   edit: deny
///   bash:
///     "git *": allow
///     "*": ask
///   webfetch: deny
/// ```
///
/// A scalar action expands to the `*` pattern. A pattern map is sorted by
/// ascending specificity (stable) so the last matching rule is the most
/// specific one. `bash` is accepted as an alias for `shell`. Unknown action
/// keys are ignored with a notice; invalid effects, empty values/patterns,
/// nested pattern maps and invalid globs reject the definition. For project
/// agents every `allow` entry is dropped with a notice (narrowing only).
fn parse_permissions(
    document: &frontmatter::Document,
    name: &str,
    path: &Path,
    scope: ConfigScope,
    notices: &mut Vec<String>,
) -> Result<Vec<PermissionRule>, String> {
    let is_project = scope == ConfigScope::Project;
    if let Some(raw) = document
        .get("permission")
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Err(format!(
            "`{}`: `permission` must be a map of action keys to `allow`/`ask`/`deny` or per-action pattern maps; found scalar `{}`",
            path.display(),
            truncate_chars(raw, 40)
        ));
    }
    let Some(block) = document.get_block("permission") else {
        return Ok(Vec::new());
    };
    if block.lines.is_empty() {
        // `permission:` with no entries is an empty map: inherit everything.
        return Ok(Vec::new());
    }
    let Some(top_indent) = block.lines.iter().map(|line| line.indent).min() else {
        return Ok(Vec::new());
    };
    struct PermissionGroup<'a> {
        key: &'a str,
        value: &'a str,
        children: Vec<&'a frontmatter::MapBlockLine>,
    }
    let mut groups: Vec<PermissionGroup<'_>> = Vec::new();
    for line in &block.lines {
        if line.indent == top_indent {
            groups.push(PermissionGroup {
                key: line.key.as_str(),
                value: line.value.as_str(),
                children: Vec::new(),
            });
        } else if line.indent > top_indent {
            let Some(group) = groups.last_mut() else {
                return Err(format!(
                    "`{}`: `permission` entry `{}` is indented before any action key",
                    path.display(),
                    line.key
                ));
            };
            group.children.push(line);
        } else {
            return Err(format!(
                "`{}`: `permission` action `{}` has inconsistent indentation",
                path.display(),
                line.key
            ));
        }
    }

    let rule_scope = if is_project {
        PermissionScope::Project
    } else {
        PermissionScope::Global
    };
    let mut rules: Vec<PermissionRule> = Vec::new();
    for group in groups {
        let action_key = group.key.trim();
        if action_key.is_empty() {
            return Err(format!(
                "`{}`: `permission` contains an empty action key",
                path.display()
            ));
        }
        let Some(action) = PermissionAction::from_key(action_key) else {
            notices.push(format!(
                "custom agent `{name}` (`{}`): ignored unknown `permission` action `{action_key}` (supported: read, edit, glob, grep, shell/bash, webfetch, subagent, mcp, browser)",
                path.display()
            ));
            continue;
        };
        if group.children.is_empty() {
            let value = group.value.trim();
            if value.is_empty() {
                return Err(format!(
                    "`{}`: `permission.{action_key}` has no effect; expected `allow`, `ask`, `deny` or an indented pattern map",
                    path.display()
                ));
            }
            let effect = parse_permission_effect(value, action_key, path)?;
            if is_project && effect == PermissionEffect::Allow {
                notices.push(project_allow_notice(name, path, action_key, None));
                continue;
            }
            rules.push(PermissionRule {
                action,
                pattern: "*".to_owned(),
                effect,
                scope: rule_scope,
            });
            continue;
        }
        if !group.value.trim().is_empty() {
            return Err(format!(
                "`{}`: `permission.{action_key}` cannot combine scalar effect `{}` with pattern entries",
                path.display(),
                truncate_chars(group.value.trim(), 40)
            ));
        }
        let Some(child_indent) = group.children.iter().map(|line| line.indent).min() else {
            continue;
        };
        let mut parsed_children: Vec<(String, PermissionEffect)> = Vec::new();
        for child in &group.children {
            if child.indent != child_indent {
                return Err(format!(
                    "`{}`: `permission.{action_key}` pattern maps can only be one level deep (`{}`)",
                    path.display(),
                    child.key
                ));
            }
            let pattern = child.key.trim();
            if pattern.is_empty() {
                return Err(format!(
                    "`{}`: `permission.{action_key}` contains an empty pattern",
                    path.display()
                ));
            }
            if pattern.chars().count() > CUSTOM_AGENT_PERMISSION_PATTERN_MAX_CHARS {
                return Err(format!(
                    "`{}`: `permission.{action_key}` pattern is longer than {CUSTOM_AGENT_PERMISSION_PATTERN_MAX_CHARS} characters",
                    path.display()
                ));
            }
            let value = child.value.trim();
            if value.is_empty() {
                return Err(format!(
                    "`{}`: `permission.{action_key}` pattern `{pattern}` has no effect; expected `allow`, `ask` or `deny`",
                    path.display()
                ));
            }
            let effect = parse_permission_effect(value, action_key, path)?;
            validate_permission_glob(pattern).map_err(|error| {
                format!(
                    "`{}`: `permission.{action_key}` pattern `{pattern}`: {error}",
                    path.display()
                )
            })?;
            if is_project && effect == PermissionEffect::Allow {
                notices.push(project_allow_notice(name, path, action_key, Some(pattern)));
                continue;
            }
            parsed_children.push((pattern.to_owned(), effect));
        }
        // Stable ascending specificity: catch-alls first so a more specific
        // pattern wins under engine last-match-wins evaluation.
        parsed_children.sort_by_key(|(pattern, _)| pattern_specificity(pattern));
        for (pattern, effect) in parsed_children {
            rules.push(PermissionRule {
                action,
                pattern,
                effect,
                scope: rule_scope,
            });
        }
    }
    if rules.len() > CUSTOM_AGENT_PERMISSIONS_MAX_RULES {
        return Err(format!(
            "`{}`: `permission` expands to more than {CUSTOM_AGENT_PERMISSIONS_MAX_RULES} rules",
            path.display()
        ));
    }
    Ok(rules)
}

fn parse_permission_effect(
    raw: &str,
    action_key: &str,
    path: &Path,
) -> Result<PermissionEffect, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "allow" => Ok(PermissionEffect::Allow),
        "ask" => Ok(PermissionEffect::Ask),
        "deny" => Ok(PermissionEffect::Deny),
        other => Err(format!(
            "`{}`: invalid `permission.{action_key}` effect `{}`; expected `allow`, `ask` or `deny`",
            path.display(),
            truncate_chars(other, 40)
        )),
    }
}

fn project_allow_notice(
    name: &str,
    path: &Path,
    action_key: &str,
    pattern: Option<&str>,
) -> String {
    match pattern {
        Some(pattern) => format!(
            "custom agent `{name}` (`{}`): ignored project `permission.{action_key}` allow rule for `{pattern}` (project agents can only narrow; allow is available in global agents)",
            path.display()
        ),
        None => format!(
            "custom agent `{name}` (`{}`): ignored project `permission.{action_key}: allow` (project agents can only narrow; allow is available in global agents)",
            path.display()
        ),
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

// ---------------------------------------------------------------------------
// T82 — custom agents manager: tolerant listing, safe save and delete
// ---------------------------------------------------------------------------

/// One agent file row for the Settings → Agents manager (T82).
///
/// Unlike the effective runtime map, the manager lists **every** valid
/// project/global file: alias-folder rows, global rows shadowed by a same-named
/// project definition, and disabled (`disabled: true` or a legacy flag) files
/// stay visible so they can still be edited or removed.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomAgentFileEntry {
    /// Parsed definition (name, description, prompt body, mode, model, tools,
    /// temperature, steps, path, scope).
    pub definition: CustomAgentDefinition,
    /// True when another row wins the effective definition for this name
    /// (a project row over a global row, `agents/` over `agent/`, or a row
    /// beyond the loader's 64-agent cap). Always false for disabled rows.
    pub shadowed: bool,
    /// True for the effective project row that overrides a same-named global
    /// definition.
    pub overrides_global: bool,
    /// True for a row loaded from the legacy `agent/` alias folder. Writes
    /// always target the canonical `agents/` folder, so alias rows are
    /// read-only in the manager.
    pub alias: bool,
    /// True when the file is disabled directly or inherits a disable directive.
    pub hidden: bool,
    /// Other frontmatter keys (for example `color`, `top_p`) preserved
    /// verbatim when the file is edited. `permission` is managed since T85.
    pub extra_fields: Vec<String>,
}

/// Result of [`load_custom_agent_manager`]: the effective runtime map, every
/// file row (project first, then a same-named global row) and non-fatal
/// notices.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LoadedCustomAgentManager {
    /// Effective runtime agents (project overrides global; `agents/` wins over
    /// `agent/` within a layer), keyed by name.
    pub agents: BTreeMap<String, CustomAgentDefinition>,
    /// Every valid project/global file row. For each name the project rows come
    /// first (canonical `agents/`, then the `agent/` alias), then the global
    /// rows.
    pub entries: Vec<CustomAgentFileEntry>,
    /// Non-fatal notices (skipped malformed/symlinked/reserved/invalid files,
    /// disabled rows and the 64-agent cap); secret-free.
    pub notices: Vec<String>,
}

struct AgentRowCandidate {
    definition: CustomAgentDefinition,
    alias: bool,
    hidden: bool,
    extra_fields: Vec<String>,
}

/// List custom agents for the Settings → Agents manager without failing on one
/// bad file.
///
/// This is the manager view: malformed frontmatter, symlinked files or
/// directories, invalid names/values and reserved built-in names are skipped
/// with a human-readable notice (the runtime loader's notices are preserved),
/// while `disabled`/`disable`/`hidden` files are listed as disabled rows. Only a
/// directory that exists but cannot be listed is a typed [`ConfigError::Read`].
/// The effective map matches [`load_custom_agents`] (same precedence, same
/// 64-agent cap).
pub fn load_custom_agent_manager(
    paths: &ConfigPaths,
) -> Result<LoadedCustomAgentManager, ConfigError> {
    let mut candidates: Vec<AgentRowCandidate> = Vec::new();
    let LoadedCustomAgents {
        agents, notices, ..
    } = load_agent_layers(paths, Some(&mut candidates))?;

    let global_present: BTreeSet<String> = candidates
        .iter()
        .filter(|candidate| candidate.definition.scope == ConfigScope::Global && !candidate.hidden)
        .map(|candidate| candidate.definition.name.clone())
        .collect();

    let mut grouped: BTreeMap<String, Vec<&AgentRowCandidate>> = BTreeMap::new();
    for candidate in &candidates {
        grouped
            .entry(candidate.definition.name.clone())
            .or_default()
            .push(candidate);
    }
    let mut entries = Vec::new();
    for (name, mut rows) in grouped {
        // Project rows first, canonical `agents/` before the `agent/` alias,
        // then global rows (same order as the commands manager).
        rows.sort_by_key(|candidate| {
            let scope_rank = usize::from(candidate.definition.scope == ConfigScope::Global);
            let dir_rank = usize::from(candidate.alias);
            (scope_rank, dir_rank)
        });
        let effective_path = agents.get(&name).map(|definition| definition.path.clone());
        for candidate in rows {
            let is_effective =
                effective_path.as_deref() == Some(candidate.definition.path.as_path());
            let shadowed = !candidate.hidden && !is_effective;
            let overrides_global = candidate.definition.scope == ConfigScope::Project
                && is_effective
                && global_present.contains(&name);
            entries.push(CustomAgentFileEntry {
                definition: candidate.definition.clone(),
                shadowed,
                overrides_global,
                alias: candidate.alias,
                hidden: candidate.hidden,
                extra_fields: candidate.extra_fields.clone(),
            });
        }
    }

    Ok(LoadedCustomAgentManager {
        agents,
        entries,
        notices,
    })
}

fn collect_agent_rows(
    directory: &Path,
    scope: ConfigScope,
    alias: bool,
    mut candidates: Option<&mut Vec<AgentRowCandidate>>,
    selection: &mut AgentSelection,
) -> Result<(), ConfigError> {
    let notices = &mut selection.loaded.notices;
    match fs::symlink_metadata(directory) {
        Ok(metadata) if linked(&metadata) => {
            notices.push(format!(
                "skipped custom agents directory `{}`: symlinks are not followed",
                directory.display()
            ));
            return Ok(());
        }
        Ok(metadata) if !metadata.is_dir() => {
            notices.push(format!(
                "skipped custom agents path `{}`: it is not a directory",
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

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ConfigError::Read {
            path: directory.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            notices.push(format!(
                "skipped custom agent with a non-UTF-8 filename in `{}`",
                directory.display()
            ));
            continue;
        };
        if file_name == "plan.md" {
            selection.loaded.plan_file_present = true;
        }
        if file_name.starts_with('.') {
            continue;
        }
        if path.extension().and_then(|extension| extension.to_str()) != Some("md") {
            continue;
        }
        match fs::symlink_metadata(&path) {
            Ok(metadata) if linked(&metadata) => {
                notices.push(format!(
                    "skipped symlinked custom agent `{}` (symlinks are not followed)",
                    path.display()
                ));
                continue;
            }
            Ok(metadata) if !metadata.file_type().is_file() => continue,
            Ok(_) => {}
            Err(error) => {
                notices.push(format!(
                    "skipped custom agent `{}`: could not inspect it ({error})",
                    path.display()
                ));
                continue;
            }
        }
        files.push((file_name.to_owned(), path));
    }
    files.sort_by(|left, right| left.0.cmp(&right.0));

    for (file_name, path) in files {
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            selection.loaded.notices.push(format!(
                "skipped custom agent `{}`: filename is not valid UTF-8",
                path.display()
            ));
            continue;
        };
        let name = stem.to_owned();
        if let Err(reason) = validate_loaded_agent_name(&name) {
            selection.loaded.notices.push(format!(
                "skipped `{}` ({file_name}): {reason}",
                path.display()
            ));
            continue;
        }
        let at_limit = !selection.loaded.agents.contains_key(&name)
            && selection.loaded.agents.len() >= CUSTOM_AGENT_MAX_COUNT;
        if at_limit {
            selection.loaded.notices.push(format!(
                "skipped `{}` ({file_name}): custom agent limit of {CUSTOM_AGENT_MAX_COUNT} reached",
                path.display()
            ));
            if candidates.is_none() {
                continue;
            }
        }
        match selection.resolve_file(&name, &path, scope, alias, at_limit) {
            Ok(row) => {
                if let Some(rows) = candidates.as_deref_mut() {
                    rows.push(row);
                }
            }
            Err(reason) => selection
                .loaded
                .notices
                .push(format!("skipped custom agent `{name}`: {reason}")),
        }
    }
    Ok(())
}

impl AgentSelection {
    fn resolve_file(
        &mut self,
        name: &str,
        path: &Path,
        scope: ConfigScope,
        alias: bool,
        at_limit: bool,
    ) -> Result<AgentRowCandidate, String> {
        let document = read_agent_document(path, scope)?;
        let directive = disabled_directive(&document)?;
        let hidden = directive.map_or_else(|| self.disabled.contains(name), |(_, value)| value);
        if hidden {
            // Apply a deliberate disable before parsing optional fields. A
            // bad mode or tool list must not revive a lower-priority agent.
            if !at_limit {
                self.disabled.insert(name.to_owned());
                self.loaded.agents.remove(name);
            }
            let reason = match directive {
                Some((key, _)) => format!("`{key}: true` disables this definition"),
                None => "this name is disabled in an earlier file".to_owned(),
            };
            self.loaded.notices.push(format!(
                "skipped custom agent `{name}`: `{}`: {reason}",
                path.display()
            ));
        }

        // A toggle-only canonical file can re-enable an alias without losing
        // its model, tools or permission restrictions. Do not silently drop
        // additional fields, or revive a trusted agent through a project file.
        let toggle_only = !hidden
            && !alias
            && directive.is_some()
            && document.body.trim().is_empty()
            && document
                .frontmatter
                .iter()
                .all(|(key, _)| matches!(key.as_str(), "disabled" | "disable" | "hidden"));
        let (definition, extra_fields) = if toggle_only {
            let mut definition = self
                .dormant_aliases
                .remove(name)
                .filter(|agent| agent.scope == scope)
                .ok_or_else(|| {
                    format!(
                        "`{}`: missing prompt body or disabled alias in the same scope",
                        path.display()
                    )
                })?;
            definition.path = path.to_owned();
            (definition, Vec::new())
        } else {
            parse_agent_fields(
                name,
                path,
                scope,
                document,
                hidden,
                &mut self.loaded.notices,
            )?
        };

        if !at_limit {
            if !hidden {
                self.disabled.remove(name);
                self.loaded
                    .agents
                    .insert(name.to_owned(), definition.clone());
            } else if alias
                && !definition.body.is_empty()
                && self.dormant_aliases.len() < CUSTOM_AGENT_MAX_COUNT
            {
                self.dormant_aliases
                    .insert(name.to_owned(), definition.clone());
            }
        }
        Ok(AgentRowCandidate {
            definition,
            alias,
            hidden,
            extra_fields,
        })
    }
}

/// Input for [`save_custom_agent`] (T82): validated editor fields.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomAgentInput {
    /// Agent name (filename stem, `[a-z0-9][a-z0-9_-]{0,31}`). Locked on edit.
    pub name: String,
    /// Required one-line description (≤ [`CUSTOM_AGENT_DESCRIPTION_MAX_CHARS`]).
    pub description: String,
    /// `primary`, `subagent` or `all`.
    pub mode: CustomAgentMode,
    /// Optional catalog model id (`None`/blank = Automatic).
    pub model: Option<String>,
    /// Tool policy: inherit, allowlist, or exclude list (boolean map).
    pub tools: CustomAgentToolPolicy,
    /// Optional sampling temperature (`0..=2`).
    pub temperature: Option<f32>,
    /// Optional step budget (`1..=100`).
    pub steps: Option<usize>,
    /// Per-agent permission rules from the editor (T85). Rule scopes are
    /// overwritten with `scope` on save; project-scoped `allow` entries are
    /// dropped by the host (project agents can only narrow). Duplicate
    /// action+pattern entries keep the last effect.
    pub permissions: Vec<PermissionRule>,
    /// Required system prompt body (Markdown, ≤ 32 KiB including frontmatter).
    pub prompt: String,
    /// True writes `disabled: true` and the legacy `hidden: true` flag.
    pub hidden: bool,
    /// Project (`.opencode/agents`) or global (`agents/`) layer.
    pub scope: ConfigScope,
}

/// Typed errors from the custom-agent manager (clean user-facing messages).
#[derive(Debug, Error)]
pub enum AgentStoreError {
    /// Validation or path-safety refusal; the message is ready to show.
    #[error("{0}")]
    Invalid(String),
    /// The agent file does not exist in the requested scope.
    #[error("agent `{name}` was not found in the {scope} scope")]
    NotFound {
        /// Agent name that was requested.
        name: String,
        /// `project` or `global`.
        scope: &'static str,
    },
    /// Reading, writing or deleting the agent file failed.
    #[error("could not {action} agent `{name}`: {source}")]
    Io {
        /// `read`, `write`, `delete` or `inspect`.
        action: &'static str,
        /// Agent name involved.
        name: String,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },
    /// Reading/inspecting an agent directory or path failed.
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

fn agent_scope_label(scope: ConfigScope) -> &'static str {
    match scope {
        ConfigScope::Global => "global",
        ConfigScope::Project => "project",
    }
}

fn agents_directory(paths: &ConfigPaths, scope: ConfigScope) -> &Path {
    match scope {
        ConfigScope::Global => &paths.global_agents_dir,
        ConfigScope::Project => &paths.project_agents_dir,
    }
}

fn agent_alias_directory(paths: &ConfigPaths, scope: ConfigScope) -> &Path {
    match scope {
        ConfigScope::Global => &paths.global_agent_alias_dir,
        ConfigScope::Project => &paths.project_agent_alias_dir,
    }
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

/// Validate the agent name format only (`[a-z0-9][a-z0-9_-]{0,31}`, no
/// Windows device names).
///
/// Used by delete, which may remove a pre-existing hand-written file whose
/// name is reserved or otherwise outside the editor rules, as long as the name
/// is a safe single path component.
pub fn validate_agent_name_format(name: &str) -> Result<(), String> {
    let Some(first) = name.chars().next() else {
        return Err("Enter an agent name.".to_owned());
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!(
            "`{name}` is not a valid agent name: use lowercase letters, numbers, `-` or `_`, starting with a letter or number."
        ));
    }
    if !name.chars().all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || character == '-'
            || character == '_'
    }) {
        return Err(format!(
            "`{name}` is not a valid agent name: use lowercase letters, numbers, `-` or `_`, starting with a letter or number."
        ));
    }
    if name.chars().count() > CUSTOM_AGENT_NAME_MAX_CHARS {
        return Err(format!(
            "Agent names can be at most {CUSTOM_AGENT_NAME_MAX_CHARS} characters."
        ));
    }
    if is_windows_reserved_device_name(name) {
        return Err(format!(
            "`{name}` is a reserved filename on Windows; choose another name."
        ));
    }
    Ok(())
}

/// Validate an agent name for saving: format plus the reserved built-in names
/// (`build`, `plan`, `explore`, `general`).
pub fn validate_agent_name(name: &str) -> Result<(), String> {
    validate_agent_name_format(name)?;
    if RESERVED_MANAGER_AGENT_NAMES.contains(&name) {
        return Err(format!(
            "`{name}` is a built-in agent name and cannot be replaced. Choose another name."
        ));
    }
    Ok(())
}

/// Validate the description (required, one line, ≤240 characters).
pub fn validate_agent_description(description: &str) -> Result<(), String> {
    let description = description.trim();
    if description.is_empty() {
        return Err("Enter a short description for the agent.".to_owned());
    }
    let count = description.chars().count();
    if count > CUSTOM_AGENT_DESCRIPTION_MAX_CHARS {
        return Err(format!(
            "Keep the description to {CUSTOM_AGENT_DESCRIPTION_MAX_CHARS} characters or fewer (currently {count})."
        ));
    }
    if description.chars().any(|character| character.is_control()) {
        return Err("The description must be a single line without control characters.".to_owned());
    }
    Ok(())
}

/// UTF-8 byte length of an agent prompt body (mirrors the host's 32 KiB cap).
pub fn agent_prompt_byte_len(prompt: &str) -> usize {
    prompt.trim().len()
}

/// Validate the system prompt body (required, non-empty, ≤32 KiB, no NUL or
/// stray control characters).
pub fn validate_agent_prompt(prompt: &str) -> Result<(), String> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err("Enter the system prompt for the agent.".to_owned());
    }
    if prompt.contains('\0') {
        return Err("The prompt cannot contain NUL bytes.".to_owned());
    }
    if prompt
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err(
            "The prompt cannot contain control characters (except line breaks and tabs)."
                .to_owned(),
        );
    }
    if prompt.len() > CUSTOM_AGENT_MAX_BYTES {
        return Err(format!(
            "The prompt is {} bytes; the maximum is 32 KiB ({CUSTOM_AGENT_MAX_BYTES} bytes).",
            prompt.len()
        ));
    }
    Ok(())
}

fn validate_tool_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Tool names cannot be empty.".to_owned());
    }
    if name.chars().count() > CUSTOM_AGENT_TOOL_NAME_MAX_CHARS {
        return Err(format!(
            "Tool names can be at most {CUSTOM_AGENT_TOOL_NAME_MAX_CHARS} characters."
        ));
    }
    if !name.chars().all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.' | '*')
    }) {
        return Err(format!(
            "`{name}` is not a valid tool name: use letters, numbers, `_`, `-`, `.` or `*`."
        ));
    }
    Ok(name.to_owned())
}

fn normalize_tools(tools: &CustomAgentToolPolicy) -> Result<CustomAgentToolPolicy, String> {
    let (names, allow) = match tools {
        CustomAgentToolPolicy::Inherit => return Ok(CustomAgentToolPolicy::Inherit),
        CustomAgentToolPolicy::Allow(names) => (names, true),
        CustomAgentToolPolicy::Disable(names) => (names, false),
    };
    let mut normalized: Vec<String> = Vec::new();
    for raw in names {
        let name = validate_tool_name(raw)?;
        if !normalized.iter().any(|existing| existing == &name) {
            normalized.push(name);
        }
    }
    if normalized.len() > CUSTOM_AGENT_TOOLS_MAX_COUNT {
        return Err(format!(
            "List at most {CUSTOM_AGENT_TOOLS_MAX_COUNT} tool names."
        ));
    }
    if allow {
        if normalized.is_empty() {
            return Err(
                "List at least one tool name for an allowlist, or use Inherit for the full toolset."
                    .to_owned(),
            );
        }
        Ok(CustomAgentToolPolicy::Allow(normalized))
    } else if normalized.is_empty() {
        Ok(CustomAgentToolPolicy::Inherit)
    } else {
        Ok(CustomAgentToolPolicy::Disable(normalized))
    }
}

struct NormalizedAgent {
    name: String,
    description: String,
    mode: CustomAgentMode,
    model: Option<String>,
    tools: CustomAgentToolPolicy,
    permissions: Vec<PermissionRule>,
    temperature: Option<f32>,
    steps: Option<usize>,
    prompt: String,
    hidden: bool,
}

fn normalize_agent_input(input: &CustomAgentInput) -> Result<NormalizedAgent, AgentStoreError> {
    let name = input.name.trim().to_owned();
    validate_agent_name(&name).map_err(AgentStoreError::Invalid)?;

    let description = input.description.trim().to_owned();
    validate_agent_description(&description).map_err(AgentStoreError::Invalid)?;

    let model = input
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if let Some(model) = &model {
        if model.chars().count() > CUSTOM_AGENT_MODEL_MAX_CHARS
            || model
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(AgentStoreError::Invalid(format!(
                "Model ids must be {CUSTOM_AGENT_MODEL_MAX_CHARS} characters or fewer and cannot contain spaces or control characters."
            )));
        }
    }

    let tools = normalize_tools(&input.tools).map_err(AgentStoreError::Invalid)?;
    let permissions =
        normalize_permissions(&input.permissions, input.scope).map_err(AgentStoreError::Invalid)?;

    let temperature = match input.temperature {
        Some(value)
            if value.is_finite()
                && (CUSTOM_AGENT_TEMPERATURE_MIN..=CUSTOM_AGENT_TEMPERATURE_MAX).contains(&value) =>
        {
            Some(value)
        }
        Some(_) => {
            return Err(AgentStoreError::Invalid(format!(
                "Temperature must be a number between {CUSTOM_AGENT_TEMPERATURE_MIN} and {CUSTOM_AGENT_TEMPERATURE_MAX}."
            )))
        }
        None => None,
    };

    let steps = match input.steps {
        Some(value) if (1..=CUSTOM_AGENT_MAX_STEPS).contains(&value) => Some(value),
        Some(_) => {
            return Err(AgentStoreError::Invalid(format!(
                "Steps must be a positive integer between 1 and {CUSTOM_AGENT_MAX_STEPS}."
            )))
        }
        None => None,
    };

    let prompt = input.prompt.trim().to_owned();
    validate_agent_prompt(&prompt).map_err(AgentStoreError::Invalid)?;

    Ok(NormalizedAgent {
        name,
        description,
        mode: input.mode,
        model,
        tools,
        permissions,
        temperature,
        steps,
        prompt,
        hidden: input.hidden,
    })
}

/// Normalize/validate the editor's permission rules (T85).
///
/// Rule scopes are overwritten with the saved definition's scope. Project
/// agents can only narrow: any `allow` entry is dropped by the host (the UI
/// disables Allow for project rows too). Duplicate action+pattern entries keep
/// the last effect; the result is ordered by canonical action order and
/// ascending pattern specificity so rendering is deterministic and the last
/// matching rule is the most specific one.
fn normalize_permissions(
    rules: &[PermissionRule],
    scope: ConfigScope,
) -> Result<Vec<PermissionRule>, String> {
    let is_project = scope == ConfigScope::Project;
    let rule_scope = if is_project {
        PermissionScope::Project
    } else {
        PermissionScope::Global
    };
    let mut normalized: Vec<PermissionRule> = Vec::new();
    for raw in rules {
        let pattern = raw.pattern.trim().to_owned();
        if pattern.is_empty() {
            return Err("Permission patterns cannot be empty.".to_owned());
        }
        if pattern.chars().count() > CUSTOM_AGENT_PERMISSION_PATTERN_MAX_CHARS {
            return Err(format!(
                "Permission patterns can be at most {CUSTOM_AGENT_PERMISSION_PATTERN_MAX_CHARS} characters."
            ));
        }
        validate_permission_glob(&pattern)
            .map_err(|error| format!("`{pattern}` is not a valid permission pattern: {error}"))?;
        if is_project && raw.effect == PermissionEffect::Allow {
            continue;
        }
        if let Some(existing) = normalized
            .iter_mut()
            .find(|candidate| candidate.action == raw.action && candidate.pattern == pattern)
        {
            existing.effect = raw.effect;
        } else {
            normalized.push(PermissionRule {
                action: raw.action,
                pattern,
                effect: raw.effect,
                scope: rule_scope,
            });
        }
    }
    if normalized.len() > CUSTOM_AGENT_PERMISSIONS_MAX_RULES {
        return Err(format!(
            "A permission map can contain at most {CUSTOM_AGENT_PERMISSIONS_MAX_RULES} rules."
        ));
    }
    normalized.sort_by_key(|rule| {
        (
            PermissionAction::ALL
                .iter()
                .position(|candidate| *candidate == rule.action)
                .unwrap_or(PermissionAction::ALL.len()),
            pattern_specificity(&rule.pattern),
        )
    });
    Ok(normalized)
}

/// Refuse a symlinked (or non-directory) project `.opencode`/agents or global
/// agents directory so a write can never escape the intended layer.
fn validate_scope_directory(
    paths: &ConfigPaths,
    scope: ConfigScope,
) -> Result<(), AgentStoreError> {
    if matches!(scope, ConfigScope::Project) {
        check_real_directory(&paths.project_opencode_dir, "project", ".opencode")?;
    }
    check_real_directory(
        agents_directory(paths, scope),
        agent_scope_label(scope),
        "agents",
    )?;
    Ok(())
}

fn check_real_directory(
    path: &Path,
    scope: &'static str,
    what: &str,
) -> Result<(), AgentStoreError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if linked(&metadata) => Err(AgentStoreError::Invalid(
            format!(
                "Refusing to use the {scope} {what} directory `{}`: it is a symlink. Agent files must stay inside the {scope} directory.",
                path.display()
            ),
        )),
        Ok(metadata) if !metadata.is_dir() => Err(AgentStoreError::Invalid(format!(
            "Cannot use the {scope} {what} path `{}`: it exists but is not a directory.",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(AgentStoreError::Path {
            action: "inspect",
            path: path.to_path_buf(),
            source,
        }),
    }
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

fn permission_effect_key(effect: PermissionEffect) -> &'static str {
    match effect {
        PermissionEffect::Allow => "allow",
        PermissionEffect::Ask => "ask",
        PermissionEffect::Deny => "deny",
    }
}

/// Render the managed `permission:` block from the normalized rules plus any
/// preserved raw lines of unknown actions from the existing file.
fn render_permission_block(permissions: &[PermissionRule], preserved: &[String]) -> String {
    let mut output = String::new();
    let mut opened = false;
    for action in PermissionAction::ALL {
        let mut rules: Vec<&PermissionRule> = permissions
            .iter()
            .filter(|rule| rule.action == action)
            .collect();
        if rules.is_empty() {
            continue;
        }
        rules.sort_by_key(|rule| pattern_specificity(&rule.pattern));
        if !opened {
            output.push_str("permission:\n");
            opened = true;
        }
        // An action-level scalar is written as the compact `action: effect`
        // form; anything with extra patterns becomes an indented pattern map
        // (including `"*": effect` as the catch-all when the policy is set).
        if rules.len() == 1 && rules[0].pattern == "*" {
            output.push_str(&format!(
                "  {}: {}\n",
                action.as_str(),
                permission_effect_key(rules[0].effect)
            ));
            continue;
        }
        output.push_str(&format!("  {}:\n", action.as_str()));
        for rule in rules {
            output.push_str(&format!(
                "    {}: {}\n",
                quote_frontmatter(&rule.pattern),
                permission_effect_key(rule.effect)
            ));
        }
    }
    if !preserved.is_empty() {
        if !opened {
            output.push_str("permission:\n");
        }
        for line in preserved {
            output.push_str(line.trim_end_matches(['\r', '\n']));
            output.push('\n');
        }
    }
    output
}

/// Raw lines of unknown `permission` action groups (for example OpenCode's
/// `task` or `todowrite`) from an existing file, so rewriting the managed
/// block never silently drops them. Known actions are rewritten from the
/// editor; unknown groups keep their original lines and indentation.
fn preserved_unknown_permission_lines(document: &frontmatter::Document) -> Vec<String> {
    let Some(block) = document.get_block("permission") else {
        return Vec::new();
    };
    let Some(top_indent) = block.lines.iter().map(|line| line.indent).min() else {
        return Vec::new();
    };
    let mut kept: Vec<String> = Vec::new();
    let mut keep_current = false;
    for line in &block.lines {
        if line.indent == top_indent {
            keep_current = PermissionAction::from_key(&line.key).is_none();
        }
        if keep_current {
            kept.push(line.raw.clone());
        }
    }
    kept
}

fn render_managed_agent_fields(
    agent: &NormalizedAgent,
    preserved_permissions: &[String],
    explicit_enable: bool,
) -> String {
    let mut output = String::new();
    output.push_str(&format!(
        "description: {}\n",
        quote_frontmatter(&agent.description)
    ));
    output.push_str(&format!("mode: {}\n", agent.mode.as_str()));
    if let Some(model) = &agent.model {
        output.push_str(&format!("model: {}\n", quote_frontmatter(model)));
    }
    match &agent.tools {
        CustomAgentToolPolicy::Inherit => {}
        CustomAgentToolPolicy::Allow(names) => {
            output.push_str(&format!("tools: {}\n", names.join(", ")));
        }
        CustomAgentToolPolicy::Disable(names) => {
            if !names.is_empty() {
                output.push_str("tools:\n");
                for name in names {
                    output.push_str(&format!("  {name}: false\n"));
                }
            }
        }
    }
    output.push_str(&render_permission_block(
        &agent.permissions,
        preserved_permissions,
    ));
    if let Some(temperature) = agent.temperature {
        output.push_str(&format!("temperature: {temperature}\n"));
    }
    if let Some(steps) = agent.steps {
        output.push_str(&format!("steps: {steps}\n"));
    }
    // Make a deliberate enable survive a lower-priority disable directive.
    if agent.hidden {
        output.push_str("disabled: true\nhidden: true\n");
    } else if explicit_enable {
        output.push_str("disabled: false\n");
    }
    output
}

fn render_new_agent(agent: &NormalizedAgent, overrides_global: bool) -> String {
    let mut output = String::from("---\n");
    output.push_str(&render_managed_agent_fields(agent, &[], overrides_global));
    output.push_str("---\n\n");
    output.push_str(&agent.prompt);
    output.push('\n');
    output
}

/// Rewrite an existing agent file: the managed keys (`description`, `mode`,
/// `model`, `tools`, `permission`, `temperature`, `steps`, `hidden`, `disabled`, `disable`)
/// are replaced, the body is replaced, and every other frontmatter line
/// (unknown keys, ignored OpenCode fields, comments, maps, ordering) is kept
/// verbatim. Unknown `permission` action groups inside the managed block are
/// preserved as raw lines. Returns a validation error when the existing
/// frontmatter is malformed so the manager never clobbers a file it cannot
/// parse.
fn render_existing_agent(
    source: &str,
    target: &Path,
    agent: &NormalizedAgent,
) -> Result<String, String> {
    let existing_document = frontmatter::parse_agent(source).map_err(|message| {
        format!(
            "`{}` already exists but its frontmatter is malformed ({message}). Fix or remove that file before saving `{name}`.",
            target.display(),
            name = agent.name
        )
    })?;
    // Saving moves the edited prompt into the Markdown body. Remove only
    // the consumed prompt field so stale instructions cannot reappear when
    // the body is later emptied. Keep unrelated legacy fields verbatim.
    let inline = inline_prompt(&existing_document)?;
    let preserved_permissions = preserved_unknown_permission_lines(&existing_document);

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
            if MANAGED_AGENT_FRONTMATTER_KEYS.contains(&key) || inline == Some(key) {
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
    output.push_str(&render_managed_agent_fields(
        agent,
        &preserved_permissions,
        true,
    ));
    output.push_str("---\n\n");
    output.push_str(&agent.prompt);
    output.push('\n');
    Ok(output)
}

/// Create or edit one custom agent Markdown file (T82).
///
/// * `Project` writes `<workspace>/.opencode/agents/<name>.md`; `Global`
///   writes `<global config dir>/agents/<name>.md` (`agents/` is canonical for
///   writes; legacy `agent/` alias files are never written).
/// * Saving a name that already exists in the same scope **edits** that file;
///   the same name may exist in both scopes independently (project overrides
///   global in the runtime, and both remain visible in Settings).
/// * Unknown frontmatter keys (for example `permission`, `color`, `top_p`) are
///   preserved verbatim; managed keys are rewritten and the body is replaced.
/// * The file is written atomically through a same-directory temp file,
///   `fsync` and a rename; other agent files are never touched.
/// * Refuses built-in/reserved or invalid names, symlinked directories or
///   targets, non-regular targets, an existing same-named alias-folder file
///   (move it to `agents/` first) and malformed existing files.
pub fn save_custom_agent(
    paths: &ConfigPaths,
    input: &CustomAgentInput,
) -> Result<(), AgentStoreError> {
    let agent = normalize_agent_input(input)?;
    validate_scope_directory(paths, input.scope)?;

    let directory = agents_directory(paths, input.scope).to_path_buf();
    let target = directory.join(format!("{}.md", agent.name));

    let existing = match fs::symlink_metadata(&target) {
        Ok(metadata) if linked(&metadata) => {
            return Err(AgentStoreError::Invalid(format!(
                "Refusing to overwrite `{}`: it is a symlink. Remove the symlink or choose another name.",
                target.display()
            )));
        }
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(AgentStoreError::Invalid(format!(
                "Refusing to overwrite `{}`: it is not a regular file.",
                target.display()
            )));
        }
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(source) => {
            return Err(AgentStoreError::Io {
                action: "inspect",
                name: agent.name,
                source,
            });
        }
    };

    if !existing {
        // Writes target the canonical `agents/` folder only. Never silently
        // shadow a hand-written alias-folder definition with a new file.
        let alias_target =
            agent_alias_directory(paths, input.scope).join(format!("{}.md", agent.name));
        if let Ok(metadata) = fs::symlink_metadata(&alias_target) {
            if metadata.file_type().is_file() {
                return Err(AgentStoreError::Invalid(format!(
                    "Refusing to create `{}`: an alias-folder definition already exists at `{}`. Move that file into `agents/` to edit it here, or choose another name.",
                    target.display(),
                    alias_target.display()
                )));
            }
        }
    }

    let definition = Definition::new(paths, input.scope, &target, CUSTOM_AGENT_MAX_BYTES as u64);
    let original = existing
        .then(|| definition.read())
        .transpose()
        .map_err(|source| AgentStoreError::Io {
            action: "read",
            name: agent.name.clone(),
            source,
        })?;
    let rendered = if let Some(source) = original.as_deref() {
        render_existing_agent(source, &target, &agent).map_err(AgentStoreError::Invalid)?
    } else {
        // Standalone definitions keep their compact serialization.
        let overrides_global = input.scope == ConfigScope::Project
            && [&paths.global_agent_alias_dir, &paths.global_agents_dir]
                .iter()
                .any(|folder| {
                    fs::symlink_metadata(folder.join(format!("{}.md", agent.name))).is_ok()
                });
        render_new_agent(&agent, overrides_global)
    };

    if rendered.len() > CUSTOM_AGENT_MAX_BYTES {
        return Err(AgentStoreError::Invalid(format!(
            "The agent file would be {} bytes; the maximum is 32 KiB ({CUSTOM_AGENT_MAX_BYTES} bytes), including frontmatter. Shorten the prompt or fields.",
            rendered.len()
        )));
    }

    definition
        .write(original.as_deref(), &rendered)
        .map_err(|source| AgentStoreError::Io {
            action: "write",
            name: agent.name,
            source,
        })
}

/// Delete one project or global custom agent file (T82).
///
/// The name must be a safe single path component (format validation only, so a
/// pre-existing hand-written file with a reserved name can still be removed).
/// A missing file is a clean [`AgentStoreError::NotFound`]; symlinked
/// directories/targets and non-regular files are refused; no other file is
/// touched. Deleting never touches the other scope or the `agent/` alias
/// folder.
pub fn delete_custom_agent(
    paths: &ConfigPaths,
    name: &str,
    scope: ConfigScope,
) -> Result<(), AgentStoreError> {
    validate_agent_name_format(name).map_err(AgentStoreError::Invalid)?;
    validate_scope_directory(paths, scope)?;

    let directory = agents_directory(paths, scope);
    let target = directory.join(format!("{name}.md"));
    match fs::symlink_metadata(&target) {
        Ok(metadata) if linked(&metadata) => Err(AgentStoreError::Invalid(
            format!(
                "Refusing to delete `{}`: it is a symlink. Remove the symlink itself outside TruongCode.",
                target.display()
            ),
        )),
        Ok(metadata) if !metadata.file_type().is_file() => Err(AgentStoreError::Invalid(
            format!(
                "Refusing to delete `{}`: it is not a regular file.",
                target.display()
            ),
        )),
        Ok(_) => Definition::new(paths, scope, &target, CUSTOM_AGENT_MAX_BYTES as u64).delete().map_err(|source| AgentStoreError::Io {
            action: "delete",
            name: name.to_owned(),
            source,
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(AgentStoreError::NotFound {
                name: name.to_owned(),
                scope: agent_scope_label(scope),
            })
        }
        Err(source) => Err(AgentStoreError::Io {
            action: "inspect",
            name: name.to_owned(),
            source,
        }),
    }
}
