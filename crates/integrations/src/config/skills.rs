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

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::error::ConfigError;
use super::frontmatter;
use super::instructions::ConfigScope;
use super::paths::ConfigPaths;

/// Filename of the skill definition inside a skill directory.
pub const SKILL_FILENAME: &str = "SKILL.md";

/// One loaded skill definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDefinition {
    /// Stable skill id: the skill directory name (`.opencode/skills/<id>/SKILL.md`).
    pub id: String,
    /// Display name: frontmatter `name` when present, otherwise [`Self::id`].
    pub name: String,
    /// Optional frontmatter `description`.
    pub description: Option<String>,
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
    let mut skills = BTreeMap::new();
    load_directory(&paths.global_skills_dir, ConfigScope::Global, &mut skills)?;
    load_directory(&paths.project_skills_dir, ConfigScope::Project, &mut skills)?;
    Ok(skills)
}

fn load_directory(
    directory: &Path,
    scope: ConfigScope,
    skills: &mut BTreeMap<String, SkillDefinition>,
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
        if id.starts_with('.') || !path.is_dir() {
            continue;
        }
        let skill_file = path.join(SKILL_FILENAME);
        if skill_file.is_file() {
            candidates.push((id, skill_file));
        }
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0));

    for (id, skill_file) in candidates {
        let skill = parse_skill(&id, &skill_file, scope)?;
        skills.insert(id, skill);
    }
    Ok(())
}

fn parse_skill(id: &str, path: &Path, scope: ConfigScope) -> Result<SkillDefinition, ConfigError> {
    let source = fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let document = frontmatter::parse(&source).map_err(|message| ConfigError::Parse {
        path: path.to_path_buf(),
        message,
    })?;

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

    Ok(SkillDefinition {
        id: id.to_owned(),
        name,
        description,
        body: document.body,
        path: path.to_path_buf(),
        scope,
    })
}
