//! `skill` tool: load a loaded agent skill's Markdown instructions (T33).
//!
//! Skills are discovered by `opencode-integrations`
//! (`.opencode/skills/<id>/SKILL.md` project + `<global config>/skills/<id>/SKILL.md`,
//! with project overriding global) and handed to this tool as an in-memory
//! registry of [`SkillInfo`] values. The tool never touches the filesystem:
//! it looks the requested id up in that registry, so a skill id can never
//! escape the loaded set (no path traversal, no reading arbitrary files).
//!
//! Execution mirrors OpenCode's `skill` tool contract:
//!
//! * input is `{ "id": "<skill id>" }` (the directory-name id of a loaded
//!   skill, or the id explicitly referenced by the user with `@<id>`; a
//!   leading `@` is tolerated so a literal mention token also resolves);
//! * the call requests a `read` permission for the target `skill:<id>` before
//!   returning instructions (the frozen permission action set has no separate
//!   `skill` action; `read` is the closest semantic — read-only, and the
//!   onboarding default `read = "allow"` keeps first-run flows prompt-free,
//!   while `[permissions] read = { "skill:*" = "ask" | "deny" }` can gate it);
//! * the result is the skill's Markdown body (frontmatter already stripped by
//!   the loader) wrapped in an OpenCode-shaped `<skill_content>` block with
//!   its base directory so relative `scripts/` / `references/` paths resolve;
//! * bodies are bounded to [`MAX_SKILL_BODY_BYTES`] on a UTF-8 char boundary
//!   with an explicit truncation notice; the full file path is included so
//!   the model can `read` the rest;
//! * unknown ids fail with [`ToolError::NotFound`] listing the available ids.

use std::collections::BTreeMap;
use std::path::PathBuf;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use opencode_core::path_util::normalize_path;
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

/// Stable tool name used in tool-call JSON, permission targets and prompts.
pub const SKILL_TOOL_NAME: &str = "skill";

/// Maximum number of skill-body bytes included in one tool result.
///
/// Larger bodies are cut on a UTF-8 char boundary and flagged both in the
/// output text and `ToolOutput::truncated` / `metadata.truncated`. The full
/// file stays readable through the `read` tool using the path in the header.
pub const MAX_SKILL_BODY_BYTES: usize = 24 * 1024;

/// Maximum characters of one skill description shown in the system prompt
/// listing (long descriptions are collapsed and ellipsized).
pub const MAX_SKILL_DESCRIPTION_CHARS: usize = 300;

/// Which configuration layer a loaded skill came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillScope {
    /// Global user skills (`<global config dir>/skills/<id>/SKILL.md`).
    Global,
    /// Project skills (`<workspace>/.opencode/skills/<id>/SKILL.md`).
    Project,
}

impl SkillScope {
    /// Lowercase wire/label form used in prompts, metadata and the desktop DTO.
    pub const fn as_str(self) -> &'static str {
        match self {
            SkillScope::Global => "global",
            SkillScope::Project => "project",
        }
    }
}

/// One skill available to the `skill` tool.
///
/// Built once at runtime construction from the loaded
/// `opencode_integrations::config::SkillDefinition` map. The body is the
/// trimmed Markdown after the optional frontmatter; the path points at the
/// source `SKILL.md` file and is only displayed, never opened by the tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillInfo {
    /// Stable skill id: the skill directory name.
    pub id: String,
    /// Display name (frontmatter `name`, falling back to [`Self::id`]).
    pub name: String,
    /// Optional frontmatter description shown in the prompt listing.
    pub description: Option<String>,
    /// Markdown body returned when the skill is loaded.
    pub body: String,
    /// Source `SKILL.md` path (display only).
    pub path: PathBuf,
    /// Global or project layer.
    pub scope: SkillScope,
}

impl SkillInfo {
    /// The directory that contains the skill's `SKILL.md`; relative paths in
    /// the skill body resolve against it.
    fn base_directory(&self) -> String {
        let parent = self
            .path
            .parent()
            .map(normalize_path)
            .unwrap_or_else(|| normalize_path(&self.path));
        parent
    }
}

/// Arguments accepted by the `skill` tool.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillArgs {
    /// Skill id (a loaded directory name, or the id from an `@<id>` mention).
    id: String,
}

/// Loads a loaded skill's full instructions into the current conversation.
///
/// The registry is immutable after construction (the runtime rebuilds the
/// runtime, and therefore the tool, when config is reloaded — same as every
/// other built-in tool). Later [`SkillInfo`] entries with the same id replace
/// earlier ones, mirroring project-over-global layering.
#[derive(Debug, Clone, Default)]
pub struct SkillTool {
    skills: BTreeMap<String, SkillInfo>,
}

impl SkillTool {
    /// Create the `skill` tool over the given loaded skills.
    pub fn new(skills: impl IntoIterator<Item = SkillInfo>) -> Self {
        let mut map = BTreeMap::new();
        for skill in skills {
            map.insert(skill.id.clone(), skill);
        }
        Self { skills: map }
    }

    /// The loaded skills this tool can resolve, keyed by id (deterministic
    /// sorted order).
    pub fn skills(&self) -> &BTreeMap<String, SkillInfo> {
        &self.skills
    }

    /// Resolve one argument id to a loaded skill.
    ///
    /// The lookup is exact first (so a skill whose directory name literally
    /// starts with `@` stays reachable); when that misses, one leading `@`
    /// and/or `skill:` prefix is stripped so a model that echoes the user's
    /// `@<id>` mention token still resolves the intended skill. No path is
    /// ever interpreted: only registry keys can match.
    fn resolve(&self, raw: &str) -> Option<&SkillInfo> {
        let trimmed = raw.trim();
        if let Some(skill) = self.skills.get(trimmed) {
            return Some(skill);
        }
        let without_at = trimmed.strip_prefix('@').unwrap_or(trimmed);
        if let Some(skill) = self.skills.get(without_at) {
            return Some(skill);
        }
        let without_prefix = without_at.strip_prefix("skill:").unwrap_or(without_at);
        self.skills.get(without_prefix)
    }

    fn unknown_skill_message(&self, requested: &str) -> String {
        if self.skills.is_empty() {
            return format!("unknown skill `{requested}`; no skills are available");
        }
        let available: Vec<&str> = self.skills.keys().map(String::as_str).collect();
        format!(
            "unknown skill `{requested}`; available skills: {}",
            available.join(", ")
        )
    }
}

#[async_trait]
impl Tool for SkillTool {
    fn name(&self) -> &str {
        SKILL_TOOL_NAME
    }

    fn definition(&self) -> ToolDefinition {
        let description = [
            "Load a specialized skill's full Markdown instructions into the current conversation \
             when the task at hand matches its description, or when the user references the skill \
             with `@<id>`.",
            "",
            "The skill id must match an available skill or a skill explicitly referenced by the \
             user. Call this before following a skill's workflow; do not guess a skill's content. \
             The result is a <skill_content> block with the skill body and its base directory.",
        ]
        .join("\n");
        ToolDefinition::new(
            self.name(),
            description,
            json!({
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "The id of an available skill (for example `release-notes`), or the skill id the user referenced with @<id>."
                    }
                },
                "required": ["id"],
                "additionalProperties": false
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        // The frozen canonical action set has no `skill` action; a skill load is
        // a read of locally loaded instructions and is authorized as
        // `read` on the `skill:<id>` target (never a silent bypass).
        Some(PermissionAction::Read)
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        // Serde would happily read a struct positionally from a JSON array
        // (`["id"]`); tool arguments are always an object, so reject any other
        // top-level shape as InvalidArguments up front.
        if !args.is_object() {
            return Err(ToolError::InvalidArguments(format!(
                "invalid type: {}, expected a map with an `id` field",
                json_type_name(&args)
            )));
        }
        let args: SkillArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
        let requested = args.id.trim();
        if requested.is_empty() {
            return Err(ToolError::InvalidInput(
                "skill id must not be empty".to_owned(),
            ));
        }

        // Validate against the in-memory registry before asking for permission:
        // an unknown id is not a promptable action, and no path is ever touched.
        let Some(skill) = self.resolve(requested) else {
            return Err(ToolError::NotFound(self.unknown_skill_message(requested)));
        };

        ctx.check_permission(PermissionAction::Read, format!("skill:{}", skill.id))
            .await?;

        let (body, body_truncated) = truncate_body(&skill.body, MAX_SKILL_BODY_BYTES);
        let path = normalize_path(&skill.path);
        let directory = skill.base_directory();
        let name_attribute = escape_attribute(&skill.name);
        let name_text = escape_text(&skill.name);

        let mut content = format!(
            "<skill_content name=\"{name_attribute}\">\n# Skill: {name_text}\n\n{body}\n\nBase directory for this skill: {directory}\nSkill source: {path} ({scope} skills)\nRelative paths in this skill (e.g. scripts/, references/) are relative to this base directory.\n</skill_content>",
            scope = skill.scope.as_str(),
        );
        if body_truncated {
            content.push_str(&format!(
                "\n\n[skill truncated: showing {shown} of {total} bytes; read {path} for the full instructions]",
                shown = body.len(),
                total = skill.body.len(),
            ));
        }

        Ok(ToolOutput {
            content,
            diff: None,
            metadata: json!({
                "skill": skill.id,
                "name": skill.name,
                "scope": skill.scope.as_str(),
                "path": path,
                "truncated": body_truncated,
                "bytes": skill.body.len(),
            }),
            truncated: body_truncated,
            images: Vec::new(),
        })
    }
}

/// Cut `body` to at most `max_bytes` bytes on a UTF-8 char boundary.
///
/// Returns the kept prefix and whether anything was dropped.
fn truncate_body(body: &str, max_bytes: usize) -> (&str, bool) {
    if body.len() <= max_bytes {
        return (body, false);
    }
    let mut cut = max_bytes;
    while cut > 0 && !body.is_char_boundary(cut) {
        cut -= 1;
    }
    (&body[..cut], true)
}

/// Escape text placed inside XML-ish prompt tags (`&`, `<`, `>`).
fn escape_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Escape text placed inside a double-quoted attribute value.
fn escape_attribute(value: &str) -> String {
    escape_text(value)
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Human-readable JSON type name used in argument-shape errors.
fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "sequence",
        Value::Object(_) => "map",
    }
}

/// Collapse runs of whitespace (including newlines) into single spaces and cut
/// to at most `max_chars` scalar values, appending `…` when cut.
fn collapse_description(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut shortened: String = collapsed
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect();
    shortened.push('…');
    shortened
}

/// Render the concise **Available skills** system-prompt section for `skills`.
///
/// Only ids, names and (bounded) descriptions are listed — a skill's body is
/// never dumped into the prompt; the model must call the `skill` tool (or the
/// user must reference `@<id>`) to load it. Returns `None` when no skills are
/// loaded so callers can leave the base prompt byte-for-byte unchanged.
///
/// The section is model-agnostic: it is appended after model-specific prompt
/// optimization and before `AGENTS.md` instructions, which always stay last.
pub fn render_available_skills(skills: &[SkillInfo]) -> Option<String> {
    if skills.is_empty() {
        return None;
    }
    let mut sorted: Vec<&SkillInfo> = skills.iter().collect();
    sorted.sort_by(|left, right| left.id.cmp(&right.id));
    let mut entries = String::new();
    for skill in sorted {
        let description = skill
            .description
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| collapse_description(value, MAX_SKILL_DESCRIPTION_CHARS))
            .unwrap_or_else(|| "No description provided.".to_owned());
        entries.push_str("  <skill>\n");
        entries.push_str(&format!("    <id>{}</id>\n", escape_text(&skill.id)));
        entries.push_str(&format!("    <name>{}</name>\n", escape_text(&skill.name)));
        entries.push_str(&format!(
            "    <description>{}</description>\n",
            escape_text(&description)
        ));
        entries.push_str("  </skill>\n");
    }
    Some(format!(
        "## Available skills\n\n\
         Skills provide specialized instructions and workflows for specific tasks. Use the `skill` \
         tool to load a skill's instructions when a task matches its description, or when the user \
         references a skill with `@<skill-id>` in their message. Always call the `skill` tool \
         with the skill id before following a skill's instructions; do not guess a skill's \
         content.\n\n\
         <available_skills>\n{entries}</available_skills>"
    ))
}
