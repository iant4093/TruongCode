//! `AGENTS.md` instruction layering.
//!
//! Instructions are additive: the global `~/.config/opencode-rs/AGENTS.md` is
//! loaded first, then the workspace root `AGENTS.md`, then any nested
//! `AGENTS.md` files along the ancestor chain from the workspace root down to
//! the working directory (outermost first). Every loaded file keeps its source
//! path and scope. In project directories only, CLAUDE.md stands in for
//! a missing AGENTS.md, matching read and cd. [`Instructions::text`] renders the combined prompt text
//! with an `Instructions from: <path>` header per file.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::error::ConfigError;
use super::fs_util::{read_optional_text, read_project_text};
use super::paths::ConfigPaths;

/// Instruction filename looked up in the global config directory and in the
/// workspace root / working-directory ancestors.
pub const AGENTS_FILENAME: &str = "AGENTS.md";

/// Which configuration layer a loaded item came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigScope {
    /// Global user configuration (`~/.config/opencode-rs` on Unix).
    Global,
    /// Workspace/project configuration (`./opencode.toml`, `./.opencode/`).
    Project,
}

/// One loaded instruction file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionFile {
    /// Path of the instruction file.
    pub path: PathBuf,
    /// Whether the file came from the global or the project layer.
    pub scope: ConfigScope,
    /// Raw Markdown content of the file.
    pub content: String,
}

/// Ordered instruction files plus their combined prompt text.
///
/// `files` is in application order: global first, then project files from the
/// workspace root down to the working directory. `text` renders each file as
/// `Instructions from: <path>` followed by the trimmed content, with a blank
/// line between files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Instructions {
    /// Loaded files in application order.
    pub files: Vec<InstructionFile>,
    /// Combined prompt text including per-file source paths.
    pub text: String,
}

impl Instructions {
    /// Whether no instruction files were found.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// Load instructions using the workspace root as the working directory.
///
/// Equivalent to [`load_instructions_for`] with `paths.workspace_root`.
pub fn load_instructions(paths: &ConfigPaths) -> Result<Instructions, ConfigError> {
    load_instructions_for(paths, &paths.workspace_root)
}

/// Load instructions for `working_dir`.
///
/// Order:
/// 1. the global `<config_dir>/AGENTS.md` (if it exists), scope
///    [`ConfigScope::Global`];
/// 2. the workspace root `AGENTS.md`, then each `AGENTS.md` found on the
///    ancestor chain from the workspace root down to `working_dir` (inclusive),
///    scope [`ConfigScope::Project`].
///
/// A relative `working_dir` is resolved against the workspace root. When
/// `working_dir` is outside the workspace root only the workspace root
/// `AGENTS.md` is considered. Missing files are skipped silently; unreadable
/// files (including a directory named `AGENTS.md`) return
/// [`ConfigError::Read`]. The same file is never loaded twice.
pub fn load_instructions_for(
    paths: &ConfigPaths,
    working_dir: &Path,
) -> Result<Instructions, ConfigError> {
    let mut files: Vec<InstructionFile> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    let global_path = normalize_lexical(&absolutize(&paths.global_instructions));
    if let Some(content) = read_optional_text(&paths.global_instructions)? {
        seen.insert(global_path);
        files.push(InstructionFile {
            path: paths.global_instructions.clone(),
            scope: ConfigScope::Global,
            content,
        });
    }

    let root = normalize_lexical(&absolutize(&paths.workspace_root));
    let working = if working_dir.is_absolute() {
        normalize_lexical(working_dir)
    } else {
        opencode_core::resolve_path(&root, working_dir)
    };

    let mut candidates = vec![root.clone()];
    if let Ok(relative) = working.strip_prefix(&root) {
        let mut current = root.clone();
        for component in relative.components() {
            current.push(component.as_os_str());
            candidates.push(current.clone());
        }
    }

    for directory in candidates {
        for name in [AGENTS_FILENAME, "CLAUDE.md"] {
            let path = directory.join(name);
            if seen.contains(&path) {
                break;
            }
            // An empty, unreadable or disallowed AGENTS.md still takes
            // precedence. Only a genuinely missing file enables fallback.
            if let Some(content) = read_project_text(&root, &path)? {
                seen.insert(path.clone());
                files.push(InstructionFile {
                    path,
                    scope: ConfigScope::Project,
                    content,
                });
                break;
            }
        }
    }

    Ok(combine(files))
}

/// Combine instruction files into the ordered [`Instructions`] value.
fn combine(files: Vec<InstructionFile>) -> Instructions {
    let mut text = String::new();
    for (index, file) in files.iter().enumerate() {
        if index > 0 {
            text.push_str("\n\n");
        }
        text.push_str("Instructions from: ");
        text.push_str(&file.path.display().to_string());
        text.push('\n');
        text.push_str(file.content.trim());
    }
    Instructions { files, text }
}

fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    opencode_core::path_util::normalize_lexical(path)
}
