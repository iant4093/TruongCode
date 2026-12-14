//! Cross-platform path helpers shared by tools and the permission engine.

use std::path::{Component, Path, PathBuf};

/// Render a path with `/` separators on every platform. Used for permission
/// glob targets and LLM-bound tool output.
pub fn normalize_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Lexically normalize `.` and `..` without touching the filesystem.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut output = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => output.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(output.components().next_back(), Some(Component::Normal(_))) {
                    output.pop();
                } else if !output.has_root() {
                    output.push(component.as_os_str());
                }
            }
            Component::Normal(part) => output.push(part),
        }
    }
    if output.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        output
    }
}

/// Resolve `input` against `base` (unless absolute) and lexically normalize
/// the result. Symlinks are not resolved.
pub fn resolve_path(base: &Path, input: &Path) -> PathBuf {
    if input.is_absolute() {
        normalize_lexical(input)
    } else {
        normalize_lexical(&base.join(input))
    }
}
