//! Supplemental workspace skills are read-only. The native one-level
//! loader owns all direct `.opencode/skills/<id>/SKILL.md` definitions.
use super::{
    is_windows_reserved_device_name, read_definition, skill_from_source, BTreeMap, BTreeSet,
    ConfigPaths, ConfigScope, Path, PathBuf, SkillDefinition, CUSTOM_SKILL_DISPLAY_NAME_MAX_CHARS,
    RESERVED_SKILL_NAMES, SKILL_FILENAME,
};
use std::{borrow::Cow, fs, path::Component};

const LEVELS: usize = 6;
const ENTRIES_PER_ROOT: usize = 1024;
const MAX_SKILLS: usize = 64;
const MAX_FILE_BYTES: u64 = 256 * 1024;
const MAX_SCAN_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 1024;

/// Reload the trust setting at call time too. A parse error must not
/// resurrect the set that was enabled when the runtime started.
pub(super) fn enabled(paths: &ConfigPaths) -> bool {
    paths.global_config.is_file()
        && super::super::settings::load_config(paths).is_ok_and(|c| c.compatible_skills)
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

fn unsafe_char(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}')
}

/// True for IDs that can be mentioned as one unambiguous @skill token.
/// Managed skill creation intentionally uses a narrower slug format.
pub fn valid_id(id: &str) -> bool {
    id.len() <= 64
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !id.ends_with('.')
        && !is_windows_reserved_device_name(id.split('.').next().unwrap_or_default())
        && !RESERVED_SKILL_NAMES
            .iter()
            .any(|s| s.eq_ignore_ascii_case(id))
}

fn visible(name: &str) -> bool {
    !name.starts_with('.')
        && !name.ends_with(['.', ' '])
        && !name.contains(['\\', ':'])
        && !name.chars().any(unsafe_char)
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "node_modules"
                | "vendor"
                | "target"
                | "dist"
                | "build"
                | "out"
                | "coverage"
                | "__pycache__"
                | "venv"
                | "bower_components"
        )
}

/// Use a canonical workspace anchor (so OS aliases such as /tmp work).
/// Reject internal links as well as escapes. Check again after reading.
fn checked(root: &Path, relative: &Path, directory: bool) -> Option<(PathBuf, u64)> {
    if relative.to_str()?.len() > MAX_PATH_BYTES {
        return None;
    }
    let mut path = root.to_owned();
    let mut components = relative.components().peekable();
    let mut len = 0;
    while let Some(Component::Normal(name)) = components.next() {
        path.push(name);
        let meta = fs::symlink_metadata(&path).ok()?;
        let kind = if directory || components.peek().is_some() {
            meta.is_dir()
        } else {
            meta.is_file()
        };
        if linked(&meta) || !kind {
            return None;
        }
        len = meta.len();
    }
    (path == root.join(relative) && path.canonicalize().ok()? == path).then_some((path, len))
}

/// A directory containing SKILL.md is a leaf, even when the manifest
/// is malformed. Never promote documentation inside a skill to a skill.
fn scan(root: &Path, relative: PathBuf, native: bool) -> Option<Vec<(PathBuf, String)>> {
    let mut remaining = ENTRIES_PER_ROOT;
    let mut candidates = Vec::new();
    let mut stack = vec![(relative, 0)];
    while let Some((parent, depth)) = stack.pop() {
        let Some((path, _)) = checked(root, &parent, true) else {
            continue;
        };
        if depth > 0 {
            match fs::symlink_metadata(path.join(SKILL_FILENAME)) {
                Ok(meta) => {
                    if !(native && depth == 1) && meta.is_file() && !linked(&meta) {
                        if let Some(id) = parent
                            .file_name()
                            .and_then(|s| s.to_str())
                            .filter(|id| valid_id(id))
                        {
                            candidates.push((parent.join(SKILL_FILENAME), id.to_owned()));
                        }
                    }
                    continue;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => continue,
            }
        }
        let Ok(entries) = fs::read_dir(&path) else {
            continue;
        };
        for item in entries {
            // Skip an overflowing root entirely instead of returning whichever
            // slice happened to be encountered first on this filesystem.
            remaining = remaining.checked_sub(1)?;
            let Ok(item) = item else { continue };
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            if !visible(&name) {
                continue;
            }
            let Ok(kind) = item.file_type() else { continue };
            if kind.is_dir() && depth < LEVELS {
                stack.push((parent.join(name), depth + 1));
            } else if depth == 0 && kind.is_file() {
                if let Some(id) = name.strip_suffix(".md").filter(|id| valid_id(id)) {
                    candidates.push((parent.join(&name), id.to_owned()));
                }
            }
        }
    }
    candidates.sort_unstable();
    Some(candidates)
}

/// Fold block descriptions into a single display line without interpreting
/// YAML tags, evaluating templates, or rewriting any body text.
fn normalize(source: &str) -> Option<Cow<'_, str>> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut lines = source.split_inclusive('\n').peekable();
    if lines.next()?.trim_end() != "---" {
        return Some(Cow::Borrowed(source));
    }
    let mut header = String::from("---\n");
    let mut consumed = source.len() - source.split_once('\n')?.1.len();
    while let Some(line) = lines.next() {
        consumed += line.len();
        if consumed > 16 * 1024 {
            return None;
        }
        if line.trim_end() == "---" {
            header.push_str(line);
            header.push_str(&source[consumed..]);
            return Some(Cow::Owned(header));
        }
        if line
            .strip_prefix("description:")
            .is_some_and(|s| matches!(s.trim(), ">" | ">-" | ">+" | "|" | "|-" | "|+"))
        {
            let mut parts = Vec::new();
            while let Some(part) =
                lines.next_if(|p| p.trim().is_empty() || p.starts_with([' ', '\t']))
            {
                consumed += part.len();
                if consumed > 16 * 1024 {
                    return None;
                }
                if !part.trim().is_empty() {
                    parts.push(part.trim());
                }
            }
            header.push_str("description: ");
            header.push_str(&super::quote_frontmatter(&parts.join(" ")));
            header.push('\n');
        } else {
            header.push_str(line);
        }
    }
    None
}

pub(super) fn collect(
    paths: &ConfigPaths,
    skills: &mut BTreeMap<String, SkillDefinition>,
    notices: &mut Vec<String>,
) -> BTreeSet<String> {
    let mut added = BTreeSet::new();
    let Ok(root) = paths.workspace_root.canonicalize() else {
        return added;
    };
    let mut occupied: BTreeSet<_> = skills.keys().map(|s| s.to_ascii_lowercase()).collect();
    let mut bytes_left = MAX_SCAN_BYTES;
    let mut limited = false;
    let mut skipped = false;
    for base in [".opencode", ".agents", ".claude"] {
        let Some(files) = scan(&root, Path::new(base).join("skills"), base == ".opencode") else {
            limited = true;
            continue;
        };
        for (relative, id) in files {
            if occupied.contains(&id.to_ascii_lowercase()) {
                continue;
            }
            if added.len() >= MAX_SKILLS || bytes_left == 0 {
                limited = true;
                break;
            }
            let Some((path, len)) = checked(&root, &relative, false) else {
                continue;
            };
            if len > MAX_FILE_BYTES || len > bytes_left {
                limited = true;
                continue;
            }
            bytes_left -= len;
            let skill = read_definition(&path, ConfigScope::Project, len)
                .ok()
                .filter(|_| {
                    checked(&root, &relative, false).is_some_and(|(new, n)| new == path && n == len)
                })
                .and_then(|source| {
                    let normalized = normalize(&source)?;
                    skill_from_source(
                        &id,
                        &normalized,
                        &paths.workspace_root.join(&relative),
                        ConfigScope::Project,
                    )
                    .ok()
                })
                .map(|(skill, _)| skill)
                .filter(|skill| {
                    !skill.body.is_empty()
                        && !skill.name.chars().any(unsafe_char)
                        && skill.name.chars().count() <= CUSTOM_SKILL_DISPLAY_NAME_MAX_CHARS
                        && skill
                            .description
                            .as_deref()
                            .is_none_or(|s| !s.chars().any(unsafe_char))
                });
            if let Some(skill) = skill {
                occupied.insert(id.to_ascii_lowercase());
                added.insert(id.clone());
                skills.insert(id, skill);
            } else {
                skipped = true;
            }
        }
    }
    if limited {
        notices.push("Skipped compatible skills that exceeded the discovery limits.".into());
    }
    if skipped {
        notices.push("Skipped one or more unreadable or malformed compatible skills.".into());
    }
    added
}
