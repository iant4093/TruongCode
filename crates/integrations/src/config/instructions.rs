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
use std::time::SystemTime;

use opencode_core::PermissionEffect;
use serde::{Deserialize, Serialize};

use super::error::ConfigError;
use super::fs_util::definition::{instruction_identity, FileId};
use super::fs_util::{read_optional_text, read_project_text, DirectoryPin, PROJECT_FILE_LIMIT};
use super::paths::ConfigPaths;

pub(super) type DirectoryPolicy<'a> = dyn Fn(&Path, &Path) -> PermissionEffect + 'a;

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

#[derive(Clone, Debug, PartialEq, Eq)]
struct Candidate {
    name: &'static str,
    physical: PathBuf,
    id: FileId,
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
}

impl Candidate {
    // Only a missing AGENTS.md permits a CLAUDE.md fallback. Never read
    // either file while identifying the current source.
    fn inspect(root: &Path) -> Result<Option<Self>, ()> {
        for name in [AGENTS_FILENAME, "CLAUDE.md"] {
            let path = root.join(name);
            let (meta, id) = match instruction_identity(&path) {
                Ok(value) => value,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return Err(()),
            };
            if !meta.is_file() || meta.len() > PROJECT_FILE_LIMIT {
                return Err(());
            }
            // Case-insensitive filesystems can accept AGENTS.md for an
            // on-disk agents.md. Check both spellings against the policy
            // and notice a rename even if the file ID stayed the same.
            let physical = path.canonicalize().map_err(|_| ())?;
            if physical.parent() != Some(root)
                || !physical
                    .file_name()
                    .and_then(|f| f.to_str())
                    .is_some_and(|f| f.eq_ignore_ascii_case(name))
            {
                return Err(());
            }
            #[cfg(unix)]
            use std::os::unix::fs::MetadataExt;
            return Ok(Some(Self {
                name,
                physical,
                id,
                size: meta.len(),
                modified: meta.modified().map_err(|_| ())?,
                #[cfg(unix)]
                changed: (meta.ctime(), meta.ctime_nsec()),
            }));
        }
        Ok(None)
    }
}

/// Retain identities only. No open handles or new source paths survive a turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RootInstructions {
    logical: PathBuf,
    canonical: PathBuf,
    id: FileId,
    startup: Option<Candidate>,
}

impl RootInstructions {
    pub(super) fn capture(root: &Path) -> Option<Self> {
        let logical = normalize_lexical(&absolutize(root));
        #[cfg(windows)]
        if !super::fs_util::local_disk(&logical) {
            return None;
        }
        let canonical = logical.canonicalize().ok()?;
        #[cfg(windows)]
        if !super::fs_util::local_disk(&canonical) {
            return None;
        }
        let pin = DirectoryPin::instruction_root(&canonical).ok()?;
        let id = pin.id().ok()?;
        let startup = Candidate::inspect(&canonical).ok().flatten();
        let root = Self {
            logical,
            canonical,
            id,
            startup,
        };
        root.current(&root.logical, &pin).then_some(root)
    }

    fn current(&self, workspace: &Path, pin: &DirectoryPin) -> bool {
        self.logical.canonicalize().ok().as_ref() == Some(&self.canonical)
            && workspace.canonicalize().ok().as_ref() == Some(&self.canonical)
            && pin.id().ok() == Some(self.id)
            && DirectoryPin::instruction_root(&self.canonical)
                .and_then(|current| current.id())
                .is_ok_and(|id| id == self.id)
    }

    /// A selected folder adds one local source. The root and global
    /// layers already have their own turn snapshot. Do not walk unrelated
    /// ancestors, ask for new access or reuse a cached project file here.
    pub(super) fn directory(
        &self,
        workspace: &Path,
        folder: &Path,
        policy: &DirectoryPolicy<'_>,
    ) -> Option<String> {
        let relative = folder.strip_prefix(workspace).ok()?;
        if relative.as_os_str().is_empty()
            || relative.components().count() > 32
            || relative.to_str()?.contains(char::is_control)
            || relative
                .components()
                .any(|p| !matches!(p, std::path::Component::Normal(_)))
        {
            return None;
        }
        let physical = self.canonical.join(relative);
        let allowed =
            |logical: &Path, real: &Path| policy(logical, real) == PermissionEffect::Allow;
        let pin = || {
            if !allowed(folder, &physical) {
                return None;
            }
            let root = DirectoryPin::instruction_root(&self.canonical).ok()?;
            if !self.current(workspace, &root) {
                return None;
            }
            let child = root.instruction_child(relative).ok()?;
            (folder.canonicalize().ok()? == physical).then_some(child)
        };
        let child = pin()?;
        let id = child.id().ok()?;
        let source = Candidate::inspect(&physical).ok()??;
        let logical = folder.join(source.name);
        // Match the nearby-instruction budget of the read and cd tools.
        if source.size > 12 * 1024 || !allowed(&logical, &source.physical) {
            return None;
        }
        let unchanged = || {
            let current = pin()?;
            if current.id().ok()? != id
                || Candidate::inspect(&physical).ok()?? != source
                || !allowed(&logical, &source.physical)
            {
                return None;
            }
            Some(())
        };
        unchanged()?;
        let text = child
            .read_instruction(source.name.as_ref(), source.id)
            .ok()?;
        unchanged()?;
        if text.contains('\0') || text.trim().is_empty() {
            return None;
        }
        let label = opencode_core::normalize_path(&relative.join(source.name));
        let guidance = format!("Instructions from: {label}\n{}", text.trim());
        (guidance.len() <= 12 * 1024 && guidance.lines().count() <= 80).then_some(guidance)
    }

    pub(super) fn refresh(
        &self,
        workspace: &Path,
        files: &[InstructionFile],
        policy: &impl Fn(&Path, &Path) -> PermissionEffect,
    ) -> Option<String> {
        let pin = DirectoryPin::instruction_root(&self.canonical).ok()?;
        if !self.current(workspace, &pin) {
            return None;
        }
        let mut layers: Vec<_> = files
            .iter()
            .filter(|file| file.scope == ConfigScope::Global)
            .cloned()
            .collect();
        let at_root = |file: &InstructionFile| {
            file.scope == ConfigScope::Project && file.path.parent() == Some(&self.logical)
        };
        let candidate = Candidate::inspect(&self.canonical).ok()?;
        if let Some(source) = &candidate {
            let path = self.logical.join(source.name);
            let effect = policy(&path, &source.physical);
            let global = layers.iter().any(|file| {
                let global = normalize_lexical(&absolutize(&file.path));
                global == path || global == source.physical
            });
            if !global {
                match effect {
                    PermissionEffect::Deny => {}
                    // Ask is never an automatic read grant. Only keep the
                    // already loaded text of an unchanged startup source.
                    PermissionEffect::Ask => {
                        if candidate == self.startup {
                            layers.extend(
                                files
                                    .iter()
                                    .filter(|f| at_root(f) && f.path == path)
                                    .cloned(),
                            );
                        }
                    }
                    PermissionEffect::Allow => {
                        if !self.current(workspace, &pin) {
                            return None;
                        }
                        let content = pin.read_instruction(source.name.as_ref(), source.id).ok()?;
                        layers.push(InstructionFile {
                            path: path.clone(),
                            scope: ConfigScope::Project,
                            content,
                        });
                    }
                }
            }
            if effect != policy(&path, &source.physical) {
                return None;
            }
        }
        if !self.current(workspace, &pin) || Candidate::inspect(&self.canonical).ok()? != candidate
        {
            return None;
        }
        layers.extend(
            files
                .iter()
                .filter(|file| file.scope == ConfigScope::Project && !at_root(file))
                .cloned(),
        );
        Some(combine(layers).text)
    }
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
