//! `.opencode/skills/<name>/SKILL.md` (project) and `skills/<name>/SKILL.md`
//! (global) loader.
//!
//! A skill is a direct child directory of a skills directory that contains a
//! `SKILL.md` file. Its id is the directory name; optional simple frontmatter
//! may set the display `name` (defaults to the id) and `description`; the
//! Markdown body follows. Project skills override global skills with the same
//! id. Missing skill directories are fine; directories without a `SKILL.md`,
//! hidden directories, files and nested subdirectories are ignored; malformed
//! frontmatter is a typed [`ConfigError::Parse`] error carrying the file path.
//!
//! T86 adds a safe management layer on top of the read-only loader:
//!
//! * [`load_custom_skill_manager`] lists **both** layers (including a global
//!   skill shadowed by a project skill) plus non-fatal notices for malformed
//!   or symlinked files and folders and the effective project-over-global map.
//! * [`save_custom_skill`] creates or edits one `<id>/SKILL.md`. Ids are
//!   validated (`[a-z0-9][a-z0-9_-]{0,31}`) and reserved ids are rejected. The
//!   optional display `name` (≤120 characters), required description (≤240
//!   characters, one line) and instructions body (non-empty, ≤32 KiB) are
//!   validated. Unknown frontmatter keys such as `license`, `allowed-tools` or
//!   maps are preserved verbatim. Writes are atomic (same-directory temp file +
//!   fsync + rename), only touch the one target file inside the skill folder,
//!   and refuse symlinked directories/targets and non-regular targets. A
//!   malformed existing file is never overwritten.
//! * [`delete_custom_skill`] removes one `<id>/SKILL.md`, removes the skill
//!   folder only when it is empty, never deletes recursively and never touches
//!   other files in the folder (for example `scripts/` or `references/`).
//!   Symlinked directories/targets, non-regular targets and path-like ids are
//!   refused; a missing skill is a clean [`SkillStoreError::NotFound`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use thiserror::Error;

use super::error::ConfigError;
use super::frontmatter;

mod compatibility;
use super::fs_util::{guard_discovery_parent, project_path, read_definition, PROJECT_FILE_LIMIT};
use super::instructions::ConfigScope;
use super::paths::ConfigPaths;
pub use compatibility::valid_id as valid_skill_mention_id;

/// Filename of the skill definition inside a skill directory.
pub const SKILL_FILENAME: &str = "SKILL.md";
/// Largest accepted skill id length (characters); mirrors the slug limit.
pub const CUSTOM_SKILL_NAME_MAX_CHARS: usize = 32;
/// Largest accepted one-line skill description (characters).
pub const CUSTOM_SKILL_DESCRIPTION_MAX_CHARS: usize = 240;
/// Largest accepted optional display `name` (characters).
pub const CUSTOM_SKILL_DISPLAY_NAME_MAX_CHARS: usize = 120;
/// Largest accepted skill instructions body (bytes, trimmed).
pub const CUSTOM_SKILL_BODY_MAX_BYTES: usize = 32 * 1024;
/// Reserved skill ids: names that belong to the skill machinery itself.
///
/// `skill` is the built-in tool name and `skills` is the `@Skills` mention
/// group label; hand-written folders with these ids still load (the strict
/// loader semantics are unchanged), but the manager refuses to create or save
/// a skill under one of them.
pub const RESERVED_SKILL_NAMES: [&str; 2] = ["skill", "skills"];

/// Frontmatter keys the manager rewrites; everything else is preserved.
const MANAGED_SKILL_FRONTMATTER_KEYS: [&str; 2] = ["name", "description"];

/// One loaded skill definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDefinition {
    /// Stable skill id: the skill directory name (`.opencode/skills/<id>/SKILL.md`).
    pub id: String,
    /// Display name: frontmatter `name` when present, otherwise [`Self::id`].
    pub name: String,
    /// Optional frontmatter `description`.
    pub description: Option<String>,
    /// Advertise this skill for matching tasks. A manual skill remains
    /// available by explicit ID, subject to the same read permission.
    pub autoinvoke: bool,
    /// Markdown body after the optional frontmatter, with surrounding
    /// whitespace trimmed.
    pub body: String,
    /// Path of the source `SKILL.md` file.
    pub path: PathBuf,
    /// Whether the skill came from the global or project layer.
    pub scope: ConfigScope,
}

/// Load skills from the global then the project skills directory.
///
/// The returned map is keyed by skill id (directory name); a project skill
/// replaces a global skill with the same id. Ordering is deterministic (key
/// order).
pub fn load_skills(paths: &ConfigPaths) -> Result<BTreeMap<String, SkillDefinition>, ConfigError> {
    load_skills_with_compatibility(paths, compatibility::enabled(paths))
}

pub(super) fn load_skills_with_compatibility(
    paths: &ConfigPaths,
    enabled: bool,
) -> Result<BTreeMap<String, SkillDefinition>, ConfigError> {
    let mut skills = BTreeMap::new();
    load_directory(
        &paths.workspace_root,
        &paths.global_skills_dir,
        ConfigScope::Global,
        &mut skills,
    )?;
    load_directory(
        &paths.workspace_root,
        &paths.project_skills_dir,
        ConfigScope::Project,
        &mut skills,
    )?;
    if enabled {
        compatibility::collect(paths, &mut skills, &mut Vec::new());
    }
    Ok(skills)
}

fn load_directory(
    workspace: &Path,
    directory: &Path,
    scope: ConfigScope,
    skills: &mut BTreeMap<String, SkillDefinition>,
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

    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ConfigError::Read {
            path: directory.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let Some(id) = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
        else {
            continue;
        };
        if id.starts_with('.') {
            continue;
        }
        if scope == ConfigScope::Project {
            project_path(workspace, &path)?;
        }
        if !path.is_dir() {
            continue;
        }
        let skill_file = path.join(SKILL_FILENAME);
        if scope == ConfigScope::Project {
            project_path(workspace, &skill_file)?;
        }
        if skill_file.is_file() {
            candidates.push((id, skill_file));
        }
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0));

    for (id, skill_file) in candidates {
        let skill = parse_skill(workspace, &id, &skill_file, scope)?;
        skills.insert(id, skill);
    }
    Ok(())
}

fn parse_skill(
    workspace: &Path,
    id: &str,
    path: &Path,
    scope: ConfigScope,
) -> Result<SkillDefinition, ConfigError> {
    let source = super::fs_util::read_discovered(workspace, path, scope)?;
    let (skill, _extra_fields) =
        skill_from_source(id, &source, path, scope).map_err(|message| ConfigError::Parse {
            path: path.to_path_buf(),
            message,
        })?;
    Ok(skill)
}

/// Respect a direct OpenCode metadata setting before the interoperable
/// opt-out. Look at direct children only. A nested map in another plugin's
/// metadata cannot turn a hidden skill back on.
fn autoinvoke(document: &frontmatter::Document) -> bool {
    fn flag(value: &str) -> Option<bool> {
        match value.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Some(true),
            "false" | "no" | "off" | "0" => Some(false),
            _ => None,
        }
    }
    let explicit = document.get_block("metadata").and_then(|block| {
        let indent = block.lines.iter().map(|line| line.indent).min()?;
        block
            .lines
            .iter()
            .rev()
            .find(|line| line.indent == indent && line.key == "opencode/autoinvoke")
            .and_then(|line| flag(&line.value))
    });
    explicit
        .unwrap_or_else(|| document.get("disable-model-invocation").and_then(flag) != Some(true))
}

/// Parse one `SKILL.md` source into a definition plus the unknown frontmatter
/// key names (in declaration order) that the manager preserves on edit.
fn skill_from_source(
    id: &str,
    source: &str,
    path: &Path,
    scope: ConfigScope,
) -> Result<(SkillDefinition, Vec<String>), String> {
    let document = frontmatter::parse(source)?;

    let name = document
        .get("name")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| id.to_owned());
    let description = document
        .get("description")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    let mut extra_fields: Vec<String> = Vec::new();
    for key in document
        .frontmatter
        .iter()
        .map(|(key, _)| key)
        .chain(document.maps.iter().map(|(key, _)| key))
    {
        if !MANAGED_SKILL_FRONTMATTER_KEYS.contains(&key.as_str()) && !extra_fields.contains(key) {
            extra_fields.push(key.clone());
        }
    }

    Ok((
        SkillDefinition {
            id: id.to_owned(),
            name,
            description,
            autoinvoke: autoinvoke(&document),
            body: document.body,
            path: path.to_path_buf(),
            scope,
        },
        extra_fields,
    ))
}

// ---------------------------------------------------------------------------
// T86 — tolerant manager listing + safe CRUD
// ---------------------------------------------------------------------------

/// One skill file row for the Settings → Skills manager (T86).
///
/// Unlike the effective map used by the composer and the `skill` tool, the
/// manager lists **every** valid project and global `SKILL.md`: a global skill
/// with the same id as a project skill stays visible with `shadowed = true` so
/// it can still be edited or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFileEntry {
    /// Parsed skill definition (id, display name, description, body, path, scope).
    pub definition: SkillDefinition,
    /// True for a global skill hidden by a same-id project skill.
    pub shadowed: bool,
    /// True for a project skill that overrides a same-id global skill.
    pub overrides_global: bool,
    /// Names of unknown frontmatter keys (for example `license`,
    /// `allowed-tools` or `metadata`) preserved verbatim when editing.
    pub extra_fields: Vec<String>,
}

/// Result of [`load_custom_skill_manager`]: the effective skill map used by the
/// composer and the `skill` tool plus every file row and non-fatal notices.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadedCustomSkillManager {
    /// Effective skills (project overrides global), keyed by id.
    pub skills: BTreeMap<String, SkillDefinition>,
    /// Extra workspace definitions with no editable native file row.
    pub compatible_ids: BTreeSet<String>,
    /// Effective consent for this exact inventory (including a project veto).
    pub compatible_enabled: bool,
    /// Every valid project/global file row: for each id the project entry
    /// first, then the global entry when both exist.
    pub entries: Vec<SkillFileEntry>,
    /// Non-fatal notices for skipped malformed/symlinked files or folders.
    pub notices: Vec<String>,
}

/// List custom skills from both layers without failing on one bad file.
///
/// This is the manager/composer view: malformed frontmatter, symlinked skill
/// folders or `SKILL.md` files and unreadable files are skipped with a
/// human-readable notice instead of failing the whole load. Folders without a
/// `SKILL.md`, hidden folders and plain files directly under `skills/` are
/// ignored by the native loader. With global consent, additional skills
/// are read-only and appear in the effective map and compatible ID set.
/// Only a native directory that exists but
/// cannot be listed is a typed [`ConfigError::Read`].
pub fn load_custom_skill_manager(
    paths: &ConfigPaths,
) -> Result<LoadedCustomSkillManager, ConfigError> {
    let mut global: BTreeMap<String, SkillDefinition> = BTreeMap::new();
    let mut project: BTreeMap<String, SkillDefinition> = BTreeMap::new();
    let mut global_extra: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut project_extra: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut notices: Vec<String> = Vec::new();
    collect_skill_directory(
        &paths.global_skills_dir,
        ConfigScope::Global,
        &mut global,
        &mut global_extra,
        &mut notices,
    )?;
    guard_discovery_parent(&paths.workspace_root, &paths.project_skills_dir)?;
    collect_skill_directory(
        &paths.project_skills_dir,
        ConfigScope::Project,
        &mut project,
        &mut project_extra,
        &mut notices,
    )?;

    let mut skills = global.clone();
    skills.extend(project.clone());

    let all_ids: BTreeSet<String> = global.keys().chain(project.keys()).cloned().collect();
    let mut entries = Vec::new();
    for id in all_ids {
        if let Some(definition) = project.get(&id) {
            entries.push(SkillFileEntry {
                definition: definition.clone(),
                shadowed: false,
                overrides_global: global.contains_key(&id),
                extra_fields: project_extra.get(&id).cloned().unwrap_or_default(),
            });
        }
        if let Some(definition) = global.get(&id) {
            entries.push(SkillFileEntry {
                definition: definition.clone(),
                shadowed: project.contains_key(&id),
                overrides_global: false,
                extra_fields: global_extra.get(&id).cloned().unwrap_or_default(),
            });
        }
    }

    let compatible_enabled = compatibility::enabled(paths);
    let compatible_ids = if compatible_enabled {
        compatibility::collect(paths, &mut skills, &mut notices)
    } else {
        BTreeSet::new()
    };
    Ok(LoadedCustomSkillManager {
        skills,
        compatible_ids,
        compatible_enabled,
        entries,
        notices,
    })
}

fn collect_skill_directory(
    directory: &Path,
    scope: ConfigScope,
    skills: &mut BTreeMap<String, SkillDefinition>,
    extras: &mut BTreeMap<String, Vec<String>>,
    notices: &mut Vec<String>,
) -> Result<(), ConfigError> {
    match fs::symlink_metadata(directory) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            notices.push(format!(
                "skipped skills directory `{}`: symlinks are not followed",
                directory.display()
            ));
            return Ok(());
        }
        Ok(metadata) if !metadata.is_dir() => {
            notices.push(format!(
                "skipped skills path `{}`: it is not a directory",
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

    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ConfigError::Read {
            path: directory.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let Some(id) = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
        else {
            notices.push(format!(
                "skipped skill entry `{}`: its name is not valid UTF-8",
                path.display()
            ));
            continue;
        };
        if id.starts_with('.') {
            continue;
        }
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                notices.push(format!(
                    "skipped skill `{id}` at `{}`: it is a symlink (symlinks are not followed)",
                    path.display()
                ));
                continue;
            }
            Ok(metadata) if !metadata.is_dir() => continue,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => {
                notices.push(format!(
                    "skipped skill `{id}` at `{}`: {source}",
                    path.display()
                ));
                continue;
            }
        }
        candidates.push((id, path));
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0));

    for (id, folder) in candidates {
        let skill_file = folder.join(SKILL_FILENAME);
        match fs::symlink_metadata(&skill_file) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                notices.push(format!(
                    "skipped skill `{id}` at `{}`: {SKILL_FILENAME} is a symlink (symlinks are not followed)",
                    skill_file.display()
                ));
                continue;
            }
            Ok(metadata) if !metadata.file_type().is_file() => {
                notices.push(format!(
                    "skipped skill `{id}` at `{}`: {SKILL_FILENAME} is not a regular file",
                    skill_file.display()
                ));
                continue;
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => {
                notices.push(format!(
                    "skipped skill `{id}` at `{}`: {source}",
                    skill_file.display()
                ));
                continue;
            }
        }
        let source = match read_definition(&skill_file, scope, PROJECT_FILE_LIMIT) {
            Ok(source) => source,
            Err(error) => {
                notices.push(format!(
                    "skipped skill `{id}` at `{}`: {error}",
                    skill_file.display()
                ));
                continue;
            }
        };
        match skill_from_source(&id, &source, &skill_file, scope) {
            Ok((definition, extra_fields)) => {
                skills.insert(id.clone(), definition);
                extras.insert(id, extra_fields);
            }
            Err(message) => notices.push(format!(
                "skipped skill `{id}` at `{}`: {message}",
                skill_file.display()
            )),
        }
    }
    Ok(())
}

/// Input for [`save_custom_skill`]: the validated editor fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomSkillInput {
    /// Skill id: the folder name under `skills/` (`[a-z0-9][a-z0-9_-]{0,31}`).
    pub id: String,
    /// Optional display `name` frontmatter (blank/`None` = default to the id).
    pub name: Option<String>,
    /// Required one-line description (≤ [`CUSTOM_SKILL_DESCRIPTION_MAX_CHARS`]).
    pub description: String,
    /// Required instructions body (≤ [`CUSTOM_SKILL_BODY_MAX_BYTES`] bytes).
    pub body: String,
    /// Project (`.opencode/skills/<id>/SKILL.md`) or global (`skills/<id>/SKILL.md`).
    pub scope: ConfigScope,
}

/// Typed errors from the custom-skill manager (clean user-facing messages).
#[derive(Debug, Error)]
pub enum SkillStoreError {
    /// Validation or path-safety refusal; the message is ready to show.
    #[error("{0}")]
    Invalid(String),
    /// The skill file does not exist in the requested scope.
    #[error("skill `{name}` was not found in the {scope} scope")]
    NotFound {
        /// Skill id that was requested.
        name: String,
        /// `project` or `global`.
        scope: &'static str,
    },
    /// Reading, writing or deleting the skill file failed.
    #[error("could not {action} skill `{name}`: {source}")]
    Io {
        /// `read`, `write`, `delete` or `inspect`.
        action: &'static str,
        /// Skill id involved.
        name: String,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },
    /// Reading/inspecting a skill directory or path failed.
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

fn skills_directory(paths: &ConfigPaths, scope: ConfigScope) -> &Path {
    match scope {
        ConfigScope::Global => &paths.global_skills_dir,
        ConfigScope::Project => &paths.project_skills_dir,
    }
}

/// Validate the skill id format only (`[a-z0-9][a-z0-9_-]{0,31}`, no Windows
/// device names). Used by Delete, which may remove a pre-existing hand-written
/// folder whose id is reserved or otherwise outside the editor rules as long
/// as it is a safe single path component.
pub fn validate_skill_id_format(id: &str) -> Result<(), String> {
    let Some(first) = id.chars().next() else {
        return Err("Enter a skill id.".to_owned());
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!(
            "`{id}` is not a valid skill id: use lowercase letters, numbers, `-` or `_`, starting with a letter or number."
        ));
    }
    if !id.chars().all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || character == '-'
            || character == '_'
    }) {
        return Err(format!(
            "`{id}` is not a valid skill id: use lowercase letters, numbers, `-` or `_`, starting with a letter or number."
        ));
    }
    if id.chars().count() > CUSTOM_SKILL_NAME_MAX_CHARS {
        return Err(format!(
            "Skill ids can be at most {CUSTOM_SKILL_NAME_MAX_CHARS} characters."
        ));
    }
    if is_windows_reserved_device_name(id) {
        return Err(format!(
            "`{id}` is a reserved filename on Windows; choose another id."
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

/// Validate a skill id for saving: format plus the reserved id list.
pub fn validate_skill_id(id: &str) -> Result<(), String> {
    validate_skill_id_format(id)?;
    if RESERVED_SKILL_NAMES.contains(&id) {
        return Err(format!(
            "`{id}` is a reserved skill id (used by the skill tool and @Skills list). Choose another id."
        ));
    }
    Ok(())
}

fn validate_skill_delete_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("Enter a skill id.".to_owned());
    }
    if id == "." || id == ".." || id.starts_with('.') {
        return Err(format!(
            "`{id}` is not a skill folder that can be deleted here."
        ));
    }
    if id.contains('/') || id.contains('\\') || id.chars().any(|character| character.is_control()) {
        return Err(format!(
            "`{id}` is not a valid skill id: path separators and control characters are not allowed."
        ));
    }
    // A drive-relative prefix can replace the scope directory during join.
    // Reject stream names, device aliases and trailing characters that Win32
    // would silently trim before opening a different directory.
    if cfg!(windows)
        && (id.contains(':')
            || id.ends_with(['.', ' '])
            || is_windows_reserved_device_name(id.split('.').next().unwrap_or(id).trim_end()))
    {
        return Err(format!(
            "This skill id is not a safe Windows folder name: {id}"
        ));
    }
    Ok(())
}

/// Validate the optional display name (one line, ≤120 characters).
pub fn validate_skill_display_name(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(());
    }
    let count = name.chars().count();
    if count > CUSTOM_SKILL_DISPLAY_NAME_MAX_CHARS {
        return Err(format!(
            "Keep the display name to {CUSTOM_SKILL_DISPLAY_NAME_MAX_CHARS} characters or fewer (currently {count})."
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(
            "The display name must be a single line without control characters.".to_owned(),
        );
    }
    Ok(())
}

/// Validate the description (required, one line, ≤240 characters).
pub fn validate_skill_description(description: &str) -> Result<(), String> {
    let description = description.trim();
    if description.is_empty() {
        return Err("Enter a short description for the skill.".to_owned());
    }
    let count = description.chars().count();
    if count > CUSTOM_SKILL_DESCRIPTION_MAX_CHARS {
        return Err(format!(
            "Keep the description to {CUSTOM_SKILL_DESCRIPTION_MAX_CHARS} characters or fewer (currently {count})."
        ));
    }
    if description.chars().any(char::is_control) {
        return Err("The description must be a single line without control characters.".to_owned());
    }
    Ok(())
}

/// Validate the instructions body (required, non-empty, ≤32 KiB).
pub fn validate_skill_body(body: &str) -> Result<(), String> {
    let body = body.trim();
    if body.is_empty() {
        return Err("Enter the instructions for the skill.".to_owned());
    }
    if body.len() > CUSTOM_SKILL_BODY_MAX_BYTES {
        return Err(format!(
            "The instructions are {} bytes; the maximum is 32 KiB ({CUSTOM_SKILL_BODY_MAX_BYTES} bytes).",
            body.len()
        ));
    }
    if body.contains('\0') {
        return Err("The instructions cannot contain NUL bytes.".to_owned());
    }
    Ok(())
}

struct NormalizedSkill {
    id: String,
    /// `None` when blank or equal to the id (so the loader's default applies
    /// and no redundant `name` key is written).
    display_name: Option<String>,
    description: String,
    body: String,
}

fn normalize_skill_input(input: &CustomSkillInput) -> Result<NormalizedSkill, SkillStoreError> {
    let id = input.id.trim().to_owned();
    validate_skill_id(&id).map_err(SkillStoreError::Invalid)?;

    let display_name = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if let Some(name) = &display_name {
        validate_skill_display_name(name).map_err(SkillStoreError::Invalid)?;
    }
    let display_name = display_name.filter(|name| name != &id);

    let description = input.description.trim().to_owned();
    validate_skill_description(&description).map_err(SkillStoreError::Invalid)?;

    let body = input.body.trim().to_owned();
    validate_skill_body(&body).map_err(SkillStoreError::Invalid)?;

    Ok(NormalizedSkill {
        id,
        display_name,
        description,
        body,
    })
}

/// Refuse a symlinked (or non-directory) project `.opencode`/skills or global
/// skills directory so a write can never escape the intended layer.
fn validate_scope_directory(
    paths: &ConfigPaths,
    scope: ConfigScope,
) -> Result<(), SkillStoreError> {
    if matches!(scope, ConfigScope::Project) {
        check_real_directory(&paths.project_opencode_dir, "project", ".opencode")?;
    }
    check_real_directory(skills_directory(paths, scope), scope_label(scope), "skills")?;
    Ok(())
}

fn check_real_directory(
    path: &Path,
    scope: &'static str,
    what: &str,
) -> Result<(), SkillStoreError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(SkillStoreError::Invalid(format!(
            "Refusing to use the {scope} {what} directory `{}`: it is a symlink. Skill files must stay inside the {scope} directory.",
            path.display()
        ))),
        Ok(metadata) if !metadata.is_dir() => Err(SkillStoreError::Invalid(format!(
            "Cannot use the {scope} {what} path `{}`: it exists but is not a directory.",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(SkillStoreError::Path {
            action: "inspect",
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Create or edit one custom skill `SKILL.md` (T86).
///
/// * `Project` writes `<workspace>/.opencode/skills/<id>/SKILL.md`; `Global`
///   writes `<global config dir>/skills/<id>/SKILL.md`.
/// * Saving an id that already exists in the same scope **edits** that file;
///   the same id may exist in both scopes independently (project overrides
///   global at runtime, and both remain visible in Settings).
/// * Unknown frontmatter keys (and comments/indented maps) in an existing file
///   are preserved verbatim; `name` and `description` are rewritten, and the
///   Markdown body is replaced. A display name equal to the id is written as
///   the loader default (no `name` key).
/// * The file is written atomically through a same-directory temp file, fsync
///   and rename; no other file (including extra files in the skill folder) is
///   touched.
/// * Refuses reserved/invalid ids, symlinked directories or targets,
///   non-regular targets and malformed existing files.
pub fn save_custom_skill(
    paths: &ConfigPaths,
    input: &CustomSkillInput,
) -> Result<(), SkillStoreError> {
    let skill = normalize_skill_input(input)?;
    validate_scope_directory(paths, input.scope)?;

    let skills_dir = skills_directory(paths, input.scope).to_path_buf();
    let folder = skills_dir.join(&skill.id);
    let folder_exists = match fs::symlink_metadata(&folder) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(SkillStoreError::Invalid(format!(
                "Refusing to save skill `{}` in `{}`: the skill folder is a symlink. Remove the symlink or choose another id.",
                skill.id,
                folder.display()
            )));
        }
        Ok(metadata) if !metadata.is_dir() => {
            return Err(SkillStoreError::Invalid(format!(
                "Cannot save skill `{}`: `{}` exists but is not a directory.",
                skill.id,
                folder.display()
            )));
        }
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(source) => {
            return Err(SkillStoreError::Io {
                action: "inspect",
                name: skill.id,
                source,
            });
        }
    };

    let target = folder.join(SKILL_FILENAME);
    let existing = if folder_exists {
        match fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(SkillStoreError::Invalid(format!(
                    "Refusing to overwrite `{}`: it is a symlink. Remove the symlink or choose another id.",
                    target.display()
                )));
            }
            Ok(metadata) if !metadata.file_type().is_file() => {
                return Err(SkillStoreError::Invalid(format!(
                    "Refusing to overwrite `{}`: it is not a regular file.",
                    target.display()
                )));
            }
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(source) => {
                return Err(SkillStoreError::Io {
                    action: "inspect",
                    name: skill.id,
                    source,
                });
            }
        }
    } else {
        false
    };

    let rendered = if existing {
        let source = fs::read_to_string(&target).map_err(|source| SkillStoreError::Io {
            action: "read",
            name: skill.id.clone(),
            source,
        })?;
        render_existing_skill(&source, &target, &skill).map_err(SkillStoreError::Invalid)?
    } else {
        render_new_skill(&skill)
    };

    if !folder_exists {
        fs::create_dir_all(&skills_dir).map_err(|source| SkillStoreError::Path {
            action: "create the skills directory",
            path: skills_dir.clone(),
            source,
        })?;
        if let Err(source) = fs::create_dir(&folder) {
            if source.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(SkillStoreError::Path {
                    action: "create the skill folder",
                    path: folder.clone(),
                    source,
                });
            }
            // A concurrent create raced us; still require a real directory.
            match fs::symlink_metadata(&folder) {
                Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
                _ => {
                    return Err(SkillStoreError::Invalid(format!(
                        "Cannot save skill `{}`: `{}` is not a usable directory.",
                        skill.id,
                        folder.display()
                    )));
                }
            }
        }
    }

    let write_result = write_atomic_skill(&folder, &target, &rendered, &skill.id);
    if write_result.is_err() && !folder_exists {
        // Best effort: leave no empty skill folder (or skills directory) behind.
        let _ = fs::remove_dir(&folder);
        let _ = fs::remove_dir(&skills_dir);
    }
    write_result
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

fn render_managed_skill_fields(skill: &NormalizedSkill) -> String {
    let mut output = String::new();
    if let Some(name) = &skill.display_name {
        output.push_str(&format!("name: {}\n", quote_frontmatter(name)));
    }
    output.push_str(&format!(
        "description: {}\n",
        quote_frontmatter(&skill.description)
    ));
    output
}

fn render_new_skill(skill: &NormalizedSkill) -> String {
    let mut output = String::from("---\n");
    output.push_str(&render_managed_skill_fields(skill));
    output.push_str("---\n\n");
    output.push_str(&skill.body);
    output.push('\n');
    output
}

/// Rewrite an existing skill file: `name` and `description` are replaced, the
/// body is replaced, and every other frontmatter line (unknown keys, comments,
/// maps, ordering) is kept verbatim. Returns a validation error when the
/// existing frontmatter is malformed so the manager never clobbers a file it
/// cannot parse.
fn render_existing_skill(
    source: &str,
    target: &Path,
    skill: &NormalizedSkill,
) -> Result<String, String> {
    frontmatter::parse(source).map_err(|message| {
        format!(
            "`{}` already exists but its frontmatter is malformed ({message}). Fix or remove that file before saving skill `{}`.",
            target.display(),
            skill.id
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
            if MANAGED_SKILL_FRONTMATTER_KEYS.contains(&key) {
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
    output.push_str(&render_managed_skill_fields(skill));
    output.push_str("---\n\n");
    output.push_str(&skill.body);
    output.push('\n');
    Ok(output)
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn write_atomic_skill(
    directory: &Path,
    target: &Path,
    content: &str,
    id: &str,
) -> Result<(), SkillStoreError> {
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = directory.join(format!(
        ".{SKILL_FILENAME}.tmp-{}-{nonce}",
        std::process::id()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        replace_file(&temp, target)
    })();
    if let Err(source) = result {
        let _ = fs::remove_file(&temp);
        return Err(SkillStoreError::Io {
            action: "write",
            name: id.to_owned(),
            source,
        });
    }
    Ok(())
}

// Rust's rename replaces an existing file on Windows as well. A sharing
// violation or other failure must leave the last saved version intact.
fn replace_file(temp: &Path, target: &Path) -> std::io::Result<()> {
    fs::rename(temp, target)
}

/// Delete one project or global custom skill's `SKILL.md` (T86).
///
/// The id must be a safe single path component (format validation only, so a
/// pre-existing hand-written folder with a reserved or non-slug id can still be
/// removed); path separators, `.`/`..`, hidden names and control characters are
/// refused. A missing skill is a clean [`SkillStoreError::NotFound`]. Symlinked
/// directories/targets and non-regular targets are refused. Only `SKILL.md` is
/// removed; the skill folder is removed only when that leaves it empty, so
/// extra files (for example `scripts/` or `references/`) stay untouched and
/// nothing is ever deleted recursively. The other scope is never touched.
pub fn delete_custom_skill(
    paths: &ConfigPaths,
    id: &str,
    scope: ConfigScope,
) -> Result<(), SkillStoreError> {
    validate_skill_delete_id(id).map_err(SkillStoreError::Invalid)?;
    validate_scope_directory(paths, scope)?;

    let directory = skills_directory(paths, scope).join(id);
    let metadata = match fs::symlink_metadata(&directory) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(SkillStoreError::NotFound {
                name: id.to_owned(),
                scope: scope_label(scope),
            });
        }
        Err(source) => {
            return Err(SkillStoreError::Io {
                action: "inspect",
                name: id.to_owned(),
                source,
            });
        }
    };
    if metadata.file_type().is_symlink() {
        return Err(SkillStoreError::Invalid(format!(
            "Refusing to delete `{}`: it is a symlink. Remove the symlink itself outside TruongCode.",
            directory.display()
        )));
    }
    if !metadata.is_dir() {
        return Err(SkillStoreError::NotFound {
            name: id.to_owned(),
            scope: scope_label(scope),
        });
    }

    let target = directory.join(SKILL_FILENAME);
    match fs::symlink_metadata(&target) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(SkillStoreError::Invalid(format!(
            "Refusing to delete `{}`: it is a symlink. Remove the symlink itself outside TruongCode.",
            target.display()
        ))),
        Ok(metadata) if !metadata.file_type().is_file() => Err(SkillStoreError::Invalid(format!(
            "Refusing to delete `{}`: it is not a regular file.",
            target.display()
        ))),
        Ok(_) => {
            fs::remove_file(&target).map_err(|source| SkillStoreError::Io {
                action: "delete",
                name: id.to_owned(),
                source,
            })?;
            match fs::remove_dir(&directory) {
                Ok(()) => {
                    // No stray empty `skills/` directory either: best effort,
                    // only when it is empty (never recursive).
                    let _ = fs::remove_dir(skills_directory(paths, scope));
                }
                // Extra files in the skill folder (scripts, references, …) are
                // kept untouched; nothing is deleted recursively.
                Err(error) if error.kind() == std::io::ErrorKind::DirectoryNotEmpty => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(source) => {
                    return Err(SkillStoreError::Io {
                        action: "remove the empty skill folder",
                        name: id.to_owned(),
                        source,
                    });
                }
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(SkillStoreError::NotFound {
                name: id.to_owned(),
                scope: scope_label(scope),
            })
        }
        Err(source) => Err(SkillStoreError::Io {
            action: "inspect",
            name: id.to_owned(),
            source,
        }),
    }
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
        _dir: TempDir,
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
            Self { _dir: dir, paths }
        }

        fn project_dir(&self, id: &str) -> PathBuf {
            self.paths.project_skills_dir.join(id)
        }

        fn global_dir(&self, id: &str) -> PathBuf {
            self.paths.global_skills_dir.join(id)
        }

        fn project_file(&self, id: &str) -> PathBuf {
            self.project_dir(id).join(SKILL_FILENAME)
        }

        fn global_file(&self, id: &str) -> PathBuf {
            self.global_dir(id).join(SKILL_FILENAME)
        }
    }

    fn input(id: &str, scope: ConfigScope) -> CustomSkillInput {
        CustomSkillInput {
            id: id.to_owned(),
            name: Some("Release Notes".to_owned()),
            description: "Write user-facing release notes from the pending diff.".to_owned(),
            body: "# Release notes workflow\n\n1. Group changes by user impact.\n2. Keep it short."
                .to_owned(),
            scope,
        }
    }

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(path, content).expect("write file");
    }

    fn invalid_message(error: SkillStoreError) -> String {
        match error {
            SkillStoreError::Invalid(message) => message,
            other => panic!("expected SkillStoreError::Invalid, got: {other}"),
        }
    }

    fn row_ids(manager: &LoadedCustomSkillManager) -> Vec<(String, ConfigScope, bool, bool)> {
        manager
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.definition.id.clone(),
                    entry.definition.scope,
                    entry.shadowed,
                    entry.overrides_global,
                )
            })
            .collect()
    }

    #[test]
    fn save_creates_project_and_global_skills_and_loader_sees_them() {
        let fixture = Fixture::new();
        assert!(!fixture.paths.project_skills_dir.exists());
        assert!(!fixture.paths.global_skills_dir.exists());

        save_custom_skill(
            &fixture.paths,
            &input("release-notes", ConfigScope::Project),
        )
        .expect("save project skill");
        let path = fixture.project_file("release-notes");
        let text = fs::read_to_string(&path).expect("read saved skill");
        assert_eq!(
            text,
            "---\nname: \"Release Notes\"\ndescription: \"Write user-facing release notes from the pending diff.\"\n---\n\n# Release notes workflow\n\n1. Group changes by user impact.\n2. Keep it short.\n"
        );
        // The folder contains exactly SKILL.md (no temp leftovers, no extra files).
        let names: Vec<String> = fs::read_dir(fixture.project_dir("release-notes"))
            .expect("read skill folder")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, [SKILL_FILENAME.to_owned()]);
        assert!(!fixture.paths.project_config.exists());
        assert!(!fixture.paths.global_skills_dir.exists());

        // Global scope is independent and uses `<global config>/skills/<id>/SKILL.md`.
        let mut global = input("release-notes", ConfigScope::Global);
        global.name = None;
        global.description = "Global variant.".to_owned();
        global.body = "GLOBAL_BODY".to_owned();
        save_custom_skill(&fixture.paths, &global).expect("save global skill");
        let global_text =
            fs::read_to_string(fixture.global_file("release-notes")).expect("read global skill");
        assert_eq!(
            global_text,
            "---\ndescription: \"Global variant.\"\n---\n\nGLOBAL_BODY\n"
        );

        // The strict loader used by the runtime sees both layers; project wins.
        let loaded = load_skills(&fixture.paths).expect("load skills");
        let effective = loaded.get("release-notes").expect("release-notes loaded");
        assert_eq!(effective.name, "Release Notes");
        assert_eq!(
            effective.description.as_deref(),
            Some("Write user-facing release notes from the pending diff.")
        );
        assert_eq!(effective.scope, ConfigScope::Project);
        assert!(effective.path.ends_with("release-notes/SKILL.md"));

        // The tolerant manager lists both rows, project first.
        let manager = load_custom_skill_manager(&fixture.paths).expect("manager listing");
        assert!(manager.notices.is_empty(), "{:?}", manager.notices);
        assert_eq!(
            row_ids(&manager),
            [
                (
                    "release-notes".to_owned(),
                    ConfigScope::Project,
                    false,
                    true
                ),
                ("release-notes".to_owned(), ConfigScope::Global, true, false),
            ]
        );
        assert_eq!(manager.skills.len(), 1);
        assert_eq!(manager.entries[0].extra_fields, Vec::<String>::new());
        assert_eq!(
            manager.entries[0].definition.body,
            "# Release notes workflow\n\n1. Group changes by user impact.\n2. Keep it short."
        );
        assert_eq!(manager.entries[1].definition.body, "GLOBAL_BODY");
    }

    #[test]
    fn shadow_edit_and_delete_unshadow_without_touching_the_other_scope() {
        let fixture = Fixture::new();
        save_custom_skill(&fixture.paths, &input("shared", ConfigScope::Global))
            .expect("save global");
        save_custom_skill(&fixture.paths, &input("shared", ConfigScope::Project))
            .expect("save project");
        let manager = load_custom_skill_manager(&fixture.paths).expect("manager");
        assert_eq!(
            row_ids(&manager),
            [
                ("shared".to_owned(), ConfigScope::Project, false, true),
                ("shared".to_owned(), ConfigScope::Global, true, false),
            ]
        );
        assert_eq!(
            manager.skills["shared"].scope,
            ConfigScope::Project,
            "project overrides global"
        );

        // Editing the project row changes only that file; the global row stays shadowed.
        let mut edit = input("shared", ConfigScope::Project);
        edit.name = None;
        edit.description = "Project edit.".to_owned();
        edit.body = "PROJECT Edited".to_owned();
        save_custom_skill(&fixture.paths, &edit).expect("edit project");
        let project_text =
            fs::read_to_string(fixture.project_file("shared")).expect("read project");
        assert!(project_text.contains("description: \"Project edit.\""));
        assert!(project_text.ends_with("PROJECT Edited\n"));
        let global_text = fs::read_to_string(fixture.global_file("shared")).expect("read global");
        assert!(global_text.contains("Write user-facing release notes from the pending diff."));
        assert!(global_text.ends_with("Keep it short.\n"));

        // Editing the shadowed global row edits the global file only.
        let mut global_edit = input("shared", ConfigScope::Global);
        global_edit.description = "Global edit.".to_owned();
        global_edit.body = "GLOBAL Edited".to_owned();
        save_custom_skill(&fixture.paths, &global_edit).expect("edit global");
        assert!(load_skills(&fixture.paths).expect("load")["shared"]
            .body
            .contains("PROJECT Edited"));
        assert_eq!(
            load_custom_skill_manager(&fixture.paths)
                .expect("manager")
                .entries[1]
                .definition
                .body,
            "GLOBAL Edited"
        );

        // Deleting the project row un-shadows the global row: it is effective again.
        delete_custom_skill(&fixture.paths, "shared", ConfigScope::Project)
            .expect("delete project row");
        assert!(
            !fixture.project_dir("shared").exists(),
            "empty folder removed"
        );
        let manager = load_custom_skill_manager(&fixture.paths).expect("manager after delete");
        assert_eq!(
            row_ids(&manager),
            [("shared".to_owned(), ConfigScope::Global, false, false)]
        );
        let loaded = load_skills(&fixture.paths).expect("load after delete");
        assert_eq!(loaded["shared"].scope, ConfigScope::Global);
        assert_eq!(loaded["shared"].body, "GLOBAL Edited");

        // Deleting the global row is scope-isolated and clean on a second attempt.
        delete_custom_skill(&fixture.paths, "shared", ConfigScope::Global).expect("delete global");
        let error = delete_custom_skill(&fixture.paths, "shared", ConfigScope::Global)
            .expect_err("second global delete");
        assert_eq!(
            error.to_string(),
            "skill `shared` was not found in the global scope"
        );
        assert!(!fixture.paths.global_skills_dir.exists());
    }

    #[test]
    fn edit_preserves_unknown_frontmatter_comments_maps_and_extra_files() {
        let fixture = Fixture::new();
        let original = "---\n# Keep this comment\nname: Old Name\ndescription: Old description\nlicense: MIT\nallowed-tools: read, glob\nmetadata:\n  owner: docs-team\n  version: \"2\"\n# trailing note\n---\n\nOLD_BODY\n";
        write_file(&fixture.project_file("handy"), original);
        write_file(
            &fixture.project_dir("handy").join("scripts/run.sh"),
            "#!/bin/sh\necho hi\n",
        );
        write_file(
            &fixture.project_dir("handy").join("references/notes.md"),
            "REFERENCE_NOTES\n",
        );

        let manager = load_custom_skill_manager(&fixture.paths).expect("manager");
        assert_eq!(
            manager.entries[0].extra_fields,
            ["license", "allowed-tools", "metadata"]
        );

        let mut edit = input("handy", ConfigScope::Project);
        edit.name = Some("New Name".to_owned());
        edit.description = "New description".to_owned();
        edit.body = "NEW_BODY\nwith $ARGUMENTS kept literally".to_owned();
        save_custom_skill(&fixture.paths, &edit).expect("edit skill");

        let text = fs::read_to_string(fixture.project_file("handy")).expect("read edited");
        assert!(text.starts_with("---\n"), "{text}");
        assert!(text.contains("# Keep this comment\n"), "{text}");
        assert!(text.contains("license: MIT\n"), "{text}");
        assert!(text.contains("allowed-tools: read, glob\n"), "{text}");
        assert!(
            text.contains("metadata:\n  owner: docs-team\n  version: \"2\"\n"),
            "{text}"
        );
        assert!(text.contains("# trailing note\n"), "{text}");
        assert!(text.contains("name: \"New Name\"\n"), "{text}");
        assert!(
            text.contains("description: \"New description\"\n"),
            "{text}"
        );
        assert!(!text.contains("Old Name"), "{text}");
        assert!(!text.contains("Old description"), "{text}");
        assert!(!text.contains("OLD_BODY"), "{text}");
        assert!(
            text.ends_with("NEW_BODY\nwith $ARGUMENTS kept literally\n"),
            "{text}"
        );

        // Extra files in the skill folder are untouched and no temp file remains.
        assert_eq!(
            fs::read_to_string(fixture.project_dir("handy").join("scripts/run.sh"))
                .expect("script"),
            "#!/bin/sh\necho hi\n"
        );
        assert_eq!(
            fs::read_to_string(fixture.project_dir("handy").join("references/notes.md"))
                .expect("reference"),
            "REFERENCE_NOTES\n"
        );
        let names: Vec<String> = fs::read_dir(fixture.project_dir("handy"))
            .expect("skill folder")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(names.contains(&SKILL_FILENAME.to_owned()));
        assert!(
            !names.iter().any(|name| name.contains(".tmp-")),
            "{names:?}"
        );

        // The strict loader sees the updated description/body and ignores unknown keys.
        let loaded = load_skills(&fixture.paths).expect("load skills");
        let skill = &loaded["handy"];
        assert_eq!(skill.name, "New Name");
        assert_eq!(skill.description.as_deref(), Some("New description"));
        assert_eq!(skill.body, "NEW_BODY\nwith $ARGUMENTS kept literally");
        let manager = load_custom_skill_manager(&fixture.paths).expect("manager after edit");
        assert_eq!(
            manager.entries[0].extra_fields,
            ["license", "allowed-tools", "metadata"]
        );
    }

    #[test]
    fn editing_a_plain_skill_without_frontmatter_or_name_adds_managed_keys() {
        let fixture = Fixture::new();
        write_file(
            &fixture.project_file("plain"),
            "Just a body, no frontmatter.\n",
        );
        let mut edit = input("plain", ConfigScope::Project);
        edit.name = Some("plain".to_owned());
        edit.description = "Now with frontmatter.".to_owned();
        edit.body = "PLAIN_BODY".to_owned();
        save_custom_skill(&fixture.paths, &edit).expect("edit plain skill");
        let text = fs::read_to_string(fixture.project_file("plain")).expect("read");
        assert_eq!(
            text,
            "---\ndescription: \"Now with frontmatter.\"\n---\n\nPLAIN_BODY\n"
        );
        let loaded = load_skills(&fixture.paths).expect("load");
        assert_eq!(loaded["plain"].name, "plain");
        assert_eq!(loaded["plain"].body, "PLAIN_BODY");
    }

    #[test]
    fn malformed_existing_skill_is_never_overwritten_and_is_surfaced_as_a_notice() {
        let fixture = Fixture::new();
        let malformed = "---\ndescription: \"unterminated\n---\nBroken body\n";
        write_file(&fixture.project_file("broken"), malformed);
        // A folder without SKILL.md, a hidden folder and a plain file are ignored quietly.
        fs::create_dir_all(fixture.project_dir("empty-folder")).expect("empty folder");
        write_file(
            &fixture.paths.project_skills_dir.join(".hidden/SKILL.md"),
            "HIDDEN",
        );
        write_file(
            &fixture.paths.project_skills_dir.join("README.md"),
            "not a skill",
        );

        let manager = load_custom_skill_manager(&fixture.paths).expect("manager");
        assert!(manager.skills.is_empty());
        assert!(manager.entries.is_empty());
        assert_eq!(manager.notices.len(), 1, "{:?}", manager.notices);
        assert!(
            manager.notices[0].contains("broken"),
            "{:?}",
            manager.notices
        );
        assert!(
            manager.notices[0].contains("unterminated double-quoted value"),
            "{:?}",
            manager.notices
        );
        // The strict loader still reports a typed parse error for the same file.
        let error = load_skills(&fixture.paths).expect_err("strict loader rejects malformed");
        assert!(matches!(error, ConfigError::Parse { .. }), "{error:?}");

        let error = save_custom_skill(&fixture.paths, &input("broken", ConfigScope::Project))
            .expect_err("must not overwrite malformed skill");
        let message = invalid_message(error);
        assert!(message.contains("malformed"), "{message}");
        assert!(message.contains("Fix or remove that file"), "{message}");
        assert_eq!(
            fs::read_to_string(fixture.project_file("broken")).expect("unchanged"),
            malformed
        );
    }

    #[test]
    fn invalid_reserved_traversal_and_windows_ids_are_rejected() {
        let fixture = Fixture::new();
        let too_long = "a".repeat(CUSTOM_SKILL_NAME_MAX_CHARS + 1);
        let mut invalid_ids: Vec<String> = vec![
            String::new(),
            "   ".to_owned(),
            "Bad".to_owned(),
            "has space".to_owned(),
            "dot.name".to_owned(),
            "a/b".to_owned(),
            "../escape".to_owned(),
            "..".to_owned(),
            ".".to_owned(),
            ".hidden".to_owned(),
            "a\\b".to_owned(),
            "skill".to_owned(),
            "skills".to_owned(),
            "con".to_owned(),
            "NUL".to_owned(),
            "com1".to_owned(),
            "lpt9".to_owned(),
            too_long.clone(),
        ];
        invalid_ids.push("-leading".to_owned());
        for id in &invalid_ids {
            let mut bad = input(id, ConfigScope::Project);
            bad.name = None;
            let error = save_custom_skill(&fixture.paths, &bad)
                .expect_err(&format!("id `{id}` must be rejected"));
            assert!(
                matches!(error, SkillStoreError::Invalid(_)),
                "id `{id}`: {error:?}"
            );
            let error = save_custom_skill(&fixture.paths, &bad.with_scope(ConfigScope::Global))
                .expect_err(&format!("id `{id}` must be rejected globally"));
            assert!(matches!(error, SkillStoreError::Invalid(_)), "{error:?}");
        }
        assert!(!fixture.paths.project_skills_dir.exists());
        assert!(!fixture.paths.global_skills_dir.exists());

        // The reserved list is rejected for saving but pre-existing folders can be deleted.
        let reserved = fixture.project_dir("skill");
        write_file(
            &reserved.join(SKILL_FILENAME),
            "---\ndescription: Legacy\n---\nBody\n",
        );
        assert_eq!(
            load_custom_skill_manager(&fixture.paths)
                .expect("manager")
                .entries
                .len(),
            1,
            "hand-written reserved-id skill is still listed"
        );
        let error = save_custom_skill(&fixture.paths, &input("skill", ConfigScope::Project))
            .expect_err("reserved id save");
        assert!(invalid_message(error).contains("reserved skill id"));
        delete_custom_skill(&fixture.paths, "skill", ConfigScope::Project)
            .expect("reserved-id pre-existing folder can be deleted");

        // Exact 32-character boundary is valid.
        let boundary = "a".repeat(CUSTOM_SKILL_NAME_MAX_CHARS);
        save_custom_skill(&fixture.paths, &input(&boundary, ConfigScope::Project))
            .expect("32-character id is valid");
        assert!(fixture.project_file(&boundary).is_file());
    }

    #[test]
    fn description_display_name_and_body_limits_are_exact_and_byte_based() {
        let fixture = Fixture::new();
        let mut bad = input("limits", ConfigScope::Project);
        bad.description = "   ".to_owned();
        assert!(
            invalid_message(save_custom_skill(&fixture.paths, &bad).expect_err("empty desc"))
                .contains("Enter a short description")
        );
        bad.description = "two\nlines".to_owned();
        assert!(invalid_message(
            save_custom_skill(&fixture.paths, &bad).expect_err("newline desc")
        )
        .contains("single line"));
        bad.description = "x".repeat(CUSTOM_SKILL_DESCRIPTION_MAX_CHARS + 1);
        assert!(
            invalid_message(save_custom_skill(&fixture.paths, &bad).expect_err("long desc"))
                .contains("240 characters or fewer")
        );
        bad.description = "d".repeat(CUSTOM_SKILL_DESCRIPTION_MAX_CHARS);
        save_custom_skill(&fixture.paths, &bad).expect("240-character description is accepted");

        let mut bad = input("limits", ConfigScope::Project);
        bad.name = Some("n".repeat(CUSTOM_SKILL_DISPLAY_NAME_MAX_CHARS + 1));
        assert!(
            invalid_message(save_custom_skill(&fixture.paths, &bad).expect_err("long name"))
                .contains("120 characters or fewer")
        );
        bad.name = Some("two\nlines".to_owned());
        assert!(invalid_message(
            save_custom_skill(&fixture.paths, &bad).expect_err("newline name")
        )
        .contains("single line"));
        bad.name = Some("n".repeat(CUSTOM_SKILL_DISPLAY_NAME_MAX_CHARS));
        save_custom_skill(&fixture.paths, &bad).expect("120-character display name is accepted");

        // Body: empty / NUL / exact 32 KiB / 1 byte over / UTF-8 bytes.
        let mut bad = input("body", ConfigScope::Project);
        bad.body = " \n\t ".to_owned();
        assert!(
            invalid_message(save_custom_skill(&fixture.paths, &bad).expect_err("empty body"))
                .contains("Enter the instructions")
        );
        bad.body = "ok\0bad".to_owned();
        assert!(
            invalid_message(save_custom_skill(&fixture.paths, &bad).expect_err("NUL body"))
                .contains("NUL bytes")
        );
        bad.body = "x".repeat(CUSTOM_SKILL_BODY_MAX_BYTES + 1);
        assert!(
            invalid_message(save_custom_skill(&fixture.paths, &bad).expect_err("over body"))
                .contains("32 KiB")
        );
        assert!(
            !fixture.project_dir("body").exists(),
            "no folder left on failed save"
        );
        // Exact 32 KiB ASCII body (with whitespace around it that is trimmed) is accepted.
        bad.body = format!("  {}  ", "x".repeat(CUSTOM_SKILL_BODY_MAX_BYTES));
        save_custom_skill(&fixture.paths, &bad).expect("exact 32 KiB body is accepted");
        assert_eq!(
            load_skills(&fixture.paths).expect("load")["body"]
                .body
                .len(),
            CUSTOM_SKILL_BODY_MAX_BYTES
        );
        // UTF-8 bytes, not characters: 16,384 × 'é' (2 bytes each) = 32 KiB is
        // accepted, one more 'é' (32,770 bytes) is rejected.
        let mut utf8 = input("utf8", ConfigScope::Project);
        utf8.body = "é".repeat(CUSTOM_SKILL_BODY_MAX_BYTES / 2);
        assert_eq!(utf8.body.len(), CUSTOM_SKILL_BODY_MAX_BYTES);
        save_custom_skill(&fixture.paths, &utf8).expect("exact UTF-8 byte cap is accepted");
        utf8.body.push('é');
        let error = save_custom_skill(&fixture.paths, &utf8).expect_err("UTF-8 over cap");
        assert!(
            invalid_message(error).contains("32 KiB"),
            "byte-based limit"
        );
    }

    #[test]
    fn save_refuses_invalid_scope_directories_and_non_directory_targets() {
        let fixture = Fixture::new();
        // A plain file where `.opencode` or the skills directory is expected.
        write_file(&fixture.paths.project_opencode_dir, "not a directory");
        let error = save_custom_skill(&fixture.paths, &input("oops", ConfigScope::Project))
            .expect_err(".opencode file");
        assert!(invalid_message(error).contains("not a directory"));
        fs::remove_file(&fixture.paths.project_opencode_dir).expect("remove file");
        write_file(&fixture.paths.project_skills_dir, "not a directory");
        let error = save_custom_skill(&fixture.paths, &input("oops", ConfigScope::Project))
            .expect_err("skills path file");
        assert!(invalid_message(error).contains("not a directory"));
        fs::remove_file(&fixture.paths.project_skills_dir).expect("remove file");
        write_file(&fixture.paths.global_skills_dir, "not a directory");
        let error = save_custom_skill(&fixture.paths, &input("oops", ConfigScope::Global))
            .expect_err("global skills path file");
        assert!(invalid_message(error).contains("not a directory"));
        fs::remove_file(&fixture.paths.global_skills_dir).expect("remove file");

        // A plain file at the skill-folder path is not a usable folder.
        write_file(&fixture.project_dir("taken"), "plain file");
        let error = save_custom_skill(&fixture.paths, &input("taken", ConfigScope::Project))
            .expect_err("folder path is a file");
        assert!(invalid_message(error).contains("not a directory"));
        assert_eq!(
            fs::read_to_string(fixture.project_dir("taken")).expect("unchanged"),
            "plain file"
        );

        // `SKILL.md` as a directory (non-regular target) is refused, never replaced.
        fs::create_dir_all(fixture.project_file("weird")).expect("create SKILL.md dir");
        let error = save_custom_skill(&fixture.paths, &input("weird", ConfigScope::Project))
            .expect_err("non-regular target");
        assert!(invalid_message(error).contains("not a regular file"));
        assert!(fixture.project_file("weird").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directories_folders_and_targets_are_refused() {
        use std::os::unix::fs::symlink;

        let fixture = Fixture::new();
        let outside = fixture._dir.path().join("outside");
        fs::create_dir_all(&outside).expect("outside dir");
        let outside_skill = outside.join("SKILL.md");
        fs::write(
            &outside_skill,
            "---\ndescription: Outside\n---\nOUTSIDE_BODY\n",
        )
        .expect("outside skill");

        // 1. Symlinked `.opencode` directory.
        let real_opencode = fixture._dir.path().join("real-opencode");
        fs::create_dir_all(&real_opencode).expect("real .opencode");
        symlink(&real_opencode, &fixture.paths.project_opencode_dir).expect("symlink .opencode");
        let error = save_custom_skill(&fixture.paths, &input("a", ConfigScope::Project))
            .expect_err("symlinked .opencode save");
        assert!(invalid_message(error).contains("symlink"));
        assert!(!real_opencode.join("skills").exists());
        fs::remove_file(&fixture.paths.project_opencode_dir).expect("remove symlink");

        // 2. Symlinked project skills directory.
        let real_skills = fixture._dir.path().join("real-skills");
        fs::create_dir_all(&real_skills).expect("real skills dir");
        fs::create_dir_all(&fixture.paths.project_opencode_dir).expect(".opencode dir");
        symlink(&real_skills, &fixture.paths.project_skills_dir).expect("symlink skills dir");
        let error = save_custom_skill(&fixture.paths, &input("a", ConfigScope::Project))
            .expect_err("symlinked skills dir save");
        assert!(invalid_message(error).contains("symlink"));
        assert!(fs::read_dir(&real_skills)
            .expect("real skills")
            .next()
            .is_none());
        fs::remove_file(&fixture.paths.project_skills_dir).expect("remove skills symlink");

        // 3. Symlinked skill folder pointing at the outside skill.
        let real_folder = fixture._dir.path().join("real-folder");
        fs::create_dir_all(&real_folder).expect("real folder");
        fs::write(
            real_folder.join("SKILL.md"),
            fs::read(&outside_skill).expect("read"),
        )
        .expect("real skill");
        fs::create_dir_all(&fixture.paths.project_skills_dir).expect("project skills dir");
        symlink(&real_folder, fixture.project_dir("linked")).expect("symlink skill folder");
        let manager = load_custom_skill_manager(&fixture.paths).expect("manager");
        assert!(manager.skills.is_empty());
        assert_eq!(manager.notices.len(), 1, "{:?}", manager.notices);
        assert!(
            manager.notices[0].contains("symlink"),
            "{:?}",
            manager.notices
        );
        let error = save_custom_skill(&fixture.paths, &input("linked", ConfigScope::Project))
            .expect_err("symlinked skill folder save");
        assert!(invalid_message(error).contains("symlink"));
        assert_eq!(
            fs::read_to_string(real_folder.join("SKILL.md")).expect("unchanged"),
            "---\ndescription: Outside\n---\nOUTSIDE_BODY\n"
        );
        let error = delete_custom_skill(&fixture.paths, "linked", ConfigScope::Project)
            .expect_err("symlinked skill folder delete");
        assert!(invalid_message(error).contains("symlink"));
        assert!(real_folder.join("SKILL.md").is_file());
        fs::remove_file(fixture.project_dir("linked")).expect("remove folder symlink");

        // 4. Real folder with symlinked `SKILL.md`.
        fs::create_dir_all(fixture.project_dir("filelink")).expect("filelink folder");
        symlink(&outside_skill, fixture.project_file("filelink")).expect("symlink SKILL.md");
        let manager = load_custom_skill_manager(&fixture.paths).expect("manager 2");
        assert!(manager.skills.is_empty());
        assert!(
            manager
                .notices
                .iter()
                .any(|notice| notice.contains("SKILL.md is a symlink")),
            "{:?}",
            manager.notices
        );
        let error = save_custom_skill(&fixture.paths, &input("filelink", ConfigScope::Project))
            .expect_err("symlinked SKILL.md save");
        assert!(invalid_message(error).contains("symlink"));
        let error = delete_custom_skill(&fixture.paths, "filelink", ConfigScope::Project)
            .expect_err("symlinked SKILL.md delete");
        assert!(invalid_message(error).contains("symlink"));
        assert_eq!(
            fs::read_to_string(&outside_skill).expect("outside unchanged"),
            "---\ndescription: Outside\n---\nOUTSIDE_BODY\n"
        );
        assert!(fs::symlink_metadata(fixture.project_file("filelink"))
            .expect("symlink still present")
            .file_type()
            .is_symlink());

        // 5. Symlinked global skills directory.
        let real_global = fixture._dir.path().join("real-global");
        fs::create_dir_all(&real_global).expect("real global");
        fs::create_dir_all(&fixture.paths.global_config_dir).expect("global config dir");
        symlink(&real_global, &fixture.paths.global_skills_dir).expect("symlink global skills");
        let error = save_custom_skill(&fixture.paths, &input("g", ConfigScope::Global))
            .expect_err("symlinked global skills save");
        assert!(invalid_message(error).contains("symlink"));
        let error = delete_custom_skill(&fixture.paths, "g", ConfigScope::Global)
            .expect_err("symlinked global skills delete");
        assert!(invalid_message(error).contains("symlink"));
        assert!(fs::read_dir(&real_global)
            .expect("real global")
            .next()
            .is_none());
    }

    #[test]
    fn delete_removes_only_skill_md_and_an_empty_folder_but_keeps_extra_files() {
        let fixture = Fixture::new();
        save_custom_skill(&fixture.paths, &input("solo", ConfigScope::Project)).expect("save solo");
        save_custom_skill(&fixture.paths, &input("solo", ConfigScope::Global))
            .expect("save global solo");
        save_custom_skill(&fixture.paths, &input("assets", ConfigScope::Project))
            .expect("save assets");
        write_file(
            &fixture.project_dir("assets").join("scripts/helper.sh"),
            "HELPER\n",
        );
        write_file(
            &fixture.project_dir("assets").join("references/guide.md"),
            "GUIDE\n",
        );

        // Empty folder: SKILL.md and the folder are gone; the global scope is untouched.
        delete_custom_skill(&fixture.paths, "solo", ConfigScope::Project).expect("delete solo");
        assert!(!fixture.project_dir("solo").exists());
        assert!(
            fixture.global_file("solo").is_file(),
            "other scope untouched"
        );
        assert!(!fixture.paths.project_skills_dir.join("solo").exists());

        // Extra files: only SKILL.md is removed; folder and files stay untouched.
        delete_custom_skill(&fixture.paths, "assets", ConfigScope::Project).expect("delete assets");
        assert!(!fixture.project_file("assets").exists());
        assert!(fixture.project_dir("assets").is_dir());
        assert_eq!(
            fs::read_to_string(fixture.project_dir("assets").join("scripts/helper.sh"))
                .expect("helper"),
            "HELPER\n"
        );
        assert_eq!(
            fs::read_to_string(fixture.project_dir("assets").join("references/guide.md"))
                .expect("guide"),
            "GUIDE\n"
        );
        let manager = load_custom_skill_manager(&fixture.paths).expect("manager");
        assert!(manager.skills.keys().all(|id| id != "assets"));
        assert_eq!(
            manager.notices.len(),
            0,
            "folder without SKILL.md is ignored quietly: {:?}",
            manager.notices
        );

        // Clean not-found for a missing id and for a folder without SKILL.md.
        for id in ["solo", "assets", "missing"] {
            let error = delete_custom_skill(&fixture.paths, id, ConfigScope::Project)
                .expect_err("missing skill delete");
            assert_eq!(
                error.to_string(),
                format!("skill `{id}` was not found in the project scope")
            );
        }
    }

    #[test]
    #[cfg(windows)]
    fn skill_delete_refuses_windows_drive_stream_and_device_aliases() {
        for id in ["D:other", "name:stream", "name.", "name ", "NUL.md", "LPT1"] {
            assert!(validate_skill_delete_id(id).is_err(), "{id}");
        }
        assert!(validate_skill_delete_id("Legacy Skill").is_ok());
    }

    #[test]
    fn delete_allows_safe_legacy_ids_but_refuses_path_like_ids_and_hidden_names() {
        let fixture = Fixture::new();
        // Pre-existing hand-written folder with a non-slug id (still loaded by the strict loader).
        write_file(
            &fixture.project_file("Legacy Skill"),
            "---\ndescription: Legacy\n---\nLEGACY_BODY\n",
        );
        assert!(load_custom_skill_manager(&fixture.paths)
            .expect("manager")
            .entries
            .iter()
            .any(|entry| entry.definition.id == "Legacy Skill"));
        let error = save_custom_skill(&fixture.paths, &input("Legacy Skill", ConfigScope::Project))
            .expect_err("invalid id save");
        assert!(invalid_message(error).contains("not a valid skill id"));
        delete_custom_skill(&fixture.paths, "Legacy Skill", ConfigScope::Project)
            .expect("legacy id can be deleted safely");
        assert!(!fixture.project_dir("Legacy Skill").exists());

        let escape_target = fixture.paths.project_opencode_dir.join("escape.md");
        write_file(&escape_target, "KEEP\n");
        for id in [
            "../escape",
            "..",
            ".",
            ".hidden",
            "a/b",
            "a\\b",
            "",
            "bad\nid",
        ] {
            let error = delete_custom_skill(&fixture.paths, id, ConfigScope::Project)
                .expect_err(&format!("delete `{id}` must be refused"));
            assert!(
                matches!(error, SkillStoreError::Invalid(_)),
                "id `{id}`: {error:?}"
            );
        }
        assert_eq!(
            fs::read_to_string(&escape_target).expect("escape target untouched"),
            "KEEP\n"
        );
    }

    #[test]
    fn manager_lists_invalid_id_skills_mixed_with_valid_ones_in_deterministic_order() {
        let fixture = Fixture::new();
        save_custom_skill(&fixture.paths, &input("zeta", ConfigScope::Project)).expect("zeta");
        save_custom_skill(&fixture.paths, &input("alpha", ConfigScope::Project)).expect("alpha");
        write_file(
            &fixture.project_file("Legacy Skill"),
            "---\ndescription: Legacy\n---\nLEGACY\n",
        );
        write_file(
            &fixture.project_file("Broken"),
            "---\ndescription: \"Unterminated\n---\nBROKEN\n",
        );
        let manager = load_custom_skill_manager(&fixture.paths).expect("manager");
        let ids: Vec<&str> = manager
            .entries
            .iter()
            .map(|entry| entry.definition.id.as_str())
            .collect();
        assert_eq!(ids, ["Legacy Skill", "alpha", "zeta"]);
        assert_eq!(manager.notices.len(), 1);
        assert!(manager.notices[0].contains("Broken"));
        assert_eq!(
            manager.skills.len(),
            3,
            "invalid id still loads for the strict loader"
        );
        // `Broken` is not loaded: its frontmatter is malformed.
        assert!(!manager.skills.contains_key("Broken"));
    }

    impl CustomSkillInput {
        fn with_scope(&self, scope: ConfigScope) -> Self {
            Self {
                scope,
                ..self.clone()
            }
        }
    }
}
