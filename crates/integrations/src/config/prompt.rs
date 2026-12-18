//! System prompt loading with bundled fallback.

use std::path::PathBuf;

use super::error::ConfigError;
use super::fs_util::{read_optional_text, read_project_text};
use super::paths::ConfigPaths;

/// The compiled-in bundled default system prompt (`config/system_prompt.md`).
pub const BUNDLED_SYSTEM_PROMPT: &str = include_str!("../../../../config/system_prompt.md");

/// Where the effective system prompt came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SystemPromptSource {
    /// Project override: `<workspace_root>/.opencode/system_prompt.md`.
    Project,
    /// Global override: `~/.config/opencode-rs/system_prompt.md`.
    Global,
    /// Compiled-in `config/system_prompt.md`.
    Bundled,
}

/// The effective system prompt and its origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemPrompt {
    /// Prompt text.
    pub content: String,
    /// Which source won.
    pub source: SystemPromptSource,
    /// Path of the loaded override; `None` for the bundled prompt.
    pub path: Option<PathBuf>,
}

/// The compiled-in bundled system prompt (`config/system_prompt.md`).
pub fn bundled_system_prompt() -> SystemPrompt {
    SystemPrompt {
        content: BUNDLED_SYSTEM_PROMPT.to_owned(),
        source: SystemPromptSource::Bundled,
        path: None,
    }
}

/// Load the effective system prompt.
///
/// Precedence, most specific first:
/// 1. project override `<workspace_root>/.opencode/system_prompt.md`;
/// 2. global override `~/.config/opencode-rs/system_prompt.md`;
/// 3. the bundled `config/system_prompt.md`.
///
/// Missing override files are skipped; an unreadable override returns
/// [`ConfigError::Read`] with its path.
pub fn load_system_prompt(paths: &ConfigPaths) -> Result<SystemPrompt, ConfigError> {
    if let Some(content) = read_project_text(&paths.workspace_root, &paths.project_system_prompt)? {
        return Ok(SystemPrompt {
            content,
            source: SystemPromptSource::Project,
            path: Some(paths.project_system_prompt.clone()),
        });
    }
    if let Some(content) = read_optional_text(&paths.global_system_prompt)? {
        return Ok(SystemPrompt {
            content,
            source: SystemPromptSource::Global,
            path: Some(paths.global_system_prompt.clone()),
        });
    }
    Ok(bundled_system_prompt())
}
