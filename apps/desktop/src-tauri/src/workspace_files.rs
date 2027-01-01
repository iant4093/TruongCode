//! T17 workspace files for Quick Open (⌘P) and the read-only file viewer.
//!
//! * [`search_files`] reuses the TUI's bounded, `.gitignore`-aware workspace
//!   index (`list_workspace_files` / `search_workspace_files` — hidden files and
//!   `.gitignore` rules honoured, walk bounded by candidates/time, symlinks not
//!   followed) and returns friendly `{path, name, dir}` rows.
//! * [`read_file`] is strictly workspace-contained: only workspace-relative
//!   paths are accepted, `..`/absolute paths are rejected up front, the target
//!   is canonicalized and must stay under the canonical workspace root (so a
//!   symlink pointing outside is rejected too), directories/missing paths are
//!   clean errors, and content is capped at 512 KiB with a `truncated` flag.
//!   NUL bytes or invalid UTF-8 (non-truncated data) are reported as
//!   `binary: true` with no content instead of raw bytes.
//! * [`read_media`] (T59) serves allowlisted images to the viewer's Preview
//!   mode through a separate, strictly 8 MiB-capped command. It reuses the
//!   exact same workspace containment, validates the extension allowlist and
//!   sniffs the magic bytes (PNG/JPEG/GIF/WebP/BMP/SVG) before returning
//!   standard padded base64. Over-cap files are rejected, never truncated.
//! * T83 extends the same command to audio (MP3/WAV/M4A/OGG/FLAC, 24 MiB cap),
//!   video (MP4/WebM/MOV, 32 MiB cap) and PDF (32 MiB cap). Extension and
//!   sniffed magic must still agree (an HTML page named `.mp3` is rejected),
//!   and every category keeps its own clean over-cap error.
//! * [`stat_file`] (T83) is a tiny, path-guarded `{path, exists, size,
//!   mtime_ms}` probe the FileViewer polls for live refresh; it never returns
//!   file bytes and rejects the same outside/traversal/symlink-escape paths.
//!   [`read_file`] and [`read_media`] also report `mtime_ms` so the viewer can
//!   detect changes without re-reading content.
//!
//! No writes, no shell, no arbitrary absolute paths, no network.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use opencode_core::{PermissionAction, PermissionRequester};
use opencode_storage::git_review::ListedGitStatus;
use opencode_tui::runtime::Runtime;

use serde::{Deserialize, Serialize};

use opencode_tui::tui::completions::{workspace_file_paths, workspace_tree_paths};

use crate::attachments::encode_base64;

mod managed;
pub(crate) use managed::Inventory;

pub(crate) fn managed_location(runtime: &Runtime) -> bool {
    managed::active_base(runtime).is_some()
}

mod office;
pub(crate) mod review_image;
pub use office::{OfficeBlock, OfficeKind, OfficePreview, OfficeSection};

/// Maximum rows returned by a Quick Open query (backend clamp).
pub const MAX_QUICK_OPEN_RESULTS: usize = 50;
/// Maximum bytes returned by the read-only viewer; files are truncated beyond this.
pub const MAX_READ_BYTES: usize = 512 * 1024;
/// Maximum bytes returned by the media preview read: 8 MiB (rejected above it).
pub const MAX_MEDIA_BYTES: usize = 8 * 1024 * 1024;
/// Maximum bytes returned by the audio preview read: 24 MiB (rejected above it).
pub const MAX_AUDIO_BYTES: usize = 24 * 1024 * 1024;
/// Maximum bytes returned by the video preview read: 32 MiB (rejected above it).
pub const MAX_VIDEO_BYTES: usize = 32 * 1024 * 1024;
/// Maximum bytes returned by the PDF preview read: 32 MiB (rejected above it).
pub const MAX_PDF_BYTES: usize = 32 * 1024 * 1024;
/// Clean error for an image over the media preview cap.
pub const ERR_MEDIA_TOO_LARGE: &str = "File is too large to preview (max 8 MiB).";
/// Clean error for audio over the preview cap.
pub const ERR_AUDIO_TOO_LARGE: &str = "File is too large to preview (max 24 MiB).";
/// Clean error for video over the preview cap.
pub const ERR_VIDEO_TOO_LARGE: &str = "File is too large to preview (max 32 MiB).";
/// Clean error for a PDF over the preview cap.
pub const ERR_PDF_TOO_LARGE: &str = "File is too large to preview (max 32 MiB).";
/// Maximum files returned by the T32 workspace Files tree listing.
pub const MAX_TREE_FILES: usize = 2000;

const DIRECTORY_PAGE_SIZE: usize = 200;
const DIRECTORY_NAME_BYTES: usize = 128 * 1024;
const DIRECTORY_CHANGED: &str =
    "This folder changed or is unavailable. Refresh Files and try again.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectoryQuery {
    pub(crate) folder: String,
    pub(crate) after: Option<String>,
    /// A direct file name, verified independently of the returned page.
    pub(crate) focus: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct DirectoryPage {
    pub(crate) folder: String,
    pub(crate) entries: Vec<opencode_tui::tui::completions::WorkspaceChild>,
    pub(crate) next: Option<String>,
    pub(crate) selected: Option<String>,
}

fn slice_directory(
    query: DirectoryQuery,
    status_request: uuid::Uuid,
    inventory: opencode_tui::tui::completions::DirectoryInventory,
) -> Result<DirectoryPage, String> {
    let entries = inventory.entries;
    let cursor = |offset: usize| {
        let mut token = blake3::Hasher::new();
        token.update(status_request.as_bytes());
        token.update(inventory.revision.as_bytes());
        token.update(&offset.to_le_bytes());
        format!("{offset}-{}", token.finalize().to_hex())
    };
    let start = if let Some(after) = query.after {
        let offset = after
            .split_once('-')
            .and_then(|(at, _)| at.parse::<usize>().ok())
            .ok_or(DIRECTORY_CHANGED)?;
        if query.focus.is_some()
            || offset == 0
            || offset >= entries.len()
            || cursor(offset) != after
        {
            return Err(DIRECTORY_CHANGED.into());
        }
        offset
    } else {
        0
    };
    if query.focus.as_ref().is_some_and(|name| {
        !entries
            .iter()
            .any(|child| !child.directory && child.name == *name)
    }) {
        return Err(DIRECTORY_CHANGED.into());
    }
    let mut remaining = DIRECTORY_NAME_BYTES;
    let mut end = start;
    for child in entries.iter().skip(start).take(DIRECTORY_PAGE_SIZE) {
        let Some(left) = remaining.checked_sub(child.name.len()) else {
            break;
        };
        remaining = left;
        end += 1;
    }
    if end == start && start < entries.len() {
        return Err(DIRECTORY_CHANGED.into());
    }
    Ok(DirectoryPage {
        folder: query.folder,
        next: (end < entries.len()).then(|| cursor(end)),
        entries: entries[start..end].to_vec(),
        selected: query.focus,
    })
}

/// Metadata only. Honor the running requester, agent overrides and fresh
/// restrictions. This never asks for access, creates a Git ticket, runs a
/// process, or expands the set of files eligible for a Git review.
pub(crate) fn directory_page(
    runtime: &Runtime,
    agent: Option<Arc<dyn PermissionRequester>>,
    status_request: uuid::Uuid,
    query: DirectoryQuery,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Result<DirectoryPage, String> {
    use opencode_core::permission::engine::{PermissionEngine, PermissionMode};
    use opencode_integrations::config::{load_config, load_custom_agents};
    use opencode_tools::path_guard::DenyFilter;
    use std::sync::atomic::Ordering;

    let root = &runtime.workspace_root;
    let physical = root.canonicalize().map_err(|_| DIRECTORY_CHANGED)?;
    let paths = &runtime.loaded.paths;
    let restrictions = || {
        if cancelled.load(Ordering::Acquire)
            || paths
                .project_config
                .symlink_metadata()
                .is_ok_and(|m| !m.is_file())
            || !load_custom_agents(paths)
                .is_ok_and(|live| live.agents == runtime.loaded.custom_agents)
        {
            return None;
        }
        Some(load_config(paths).ok()?.permission_rules().to_vec())
    };
    let rules = restrictions().ok_or(DIRECTORY_CHANGED)?;
    let configured = PermissionEngine::new(
        runtime.events.clone(),
        rules.clone(),
        PermissionMode::NonInteractive,
    )
    .map_err(|_| DIRECTORY_CHANGED)?;
    let mut policies: Vec<Arc<dyn PermissionRequester>> =
        vec![runtime.permission_requester.clone(), Arc::new(configured)];
    policies.extend(agent);
    let mut filters = Vec::new();
    for policy in policies {
        if policy.is_explicitly_denied(PermissionAction::Read, ".")
            || policy.is_explicitly_denied(PermissionAction::Glob, ".")
        {
            return Err(DIRECTORY_CHANGED.into());
        }
        filters.push(
            DenyFilter::for_workspace(policy, PermissionAction::Glob, root)
                .map_err(|_| DIRECTORY_CHANGED)?,
        );
    }
    let allowed = |path: &Path| {
        let logical = root.join(path);
        let canonical = physical.join(path);
        filters
            .iter()
            .all(|filter| !filter.selection_blocked(&logical, &canonical))
    };
    let inventory = opencode_tui::tui::completions::workspace_directory_entries(
        root,
        &query.folder,
        cancelled,
        allowed,
    )
    .ok_or(DIRECTORY_CHANGED)?;
    let page = slice_directory(query, status_request, inventory)?;
    let folder: PathBuf = page.folder.split('/').collect();
    if restrictions().as_ref() != Some(&rules)
        || !allowed(&folder)
        || page
            .entries
            .iter()
            .any(|entry| !allowed(&folder.join(&entry.name)))
        || page
            .selected
            .as_ref()
            .is_some_and(|name| !allowed(&folder.join(name)))
        || cancelled.load(Ordering::Acquire)
    {
        return Err(DIRECTORY_CHANGED.into());
    }
    Ok(page)
}

/// One Quick Open result row. `path` is workspace-relative with `/` separators.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileMatch {
    pub path: String,
    pub name: String,
    pub dir: String,
}

/// Worktrees share Git metadata with a separately identified project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TreeGitScope {
    Managed,
    Refresh,
}

/// T32 workspace Files tree payload: a bounded, sorted, `.gitignore`-aware file
/// list (directories are derived from the paths on the frontend).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceTreeListing {
    /// Sorted workspace-relative files (`/` separators), each with `{path, name, dir}`.
    pub files: Vec<WorkspaceFileMatch>,
    /// The effective cap that was applied (1..=2000).
    pub limit: usize,
    /// True when the walk/limit was hit, so the tree may omit some files.
    pub truncated: bool,
    /// Opaque capability for an explicit status request on this listing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ticket: Option<uuid::Uuid>,
    /// Missing on plain listings and when the active checkout cannot be verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_status: Option<ListedGitStatus>,
    /// Only a disclosure or a refresh instruction, never the shared paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_scope: Option<TreeGitScope>,
}

/// Read-only file viewer payload. `content` is empty when `binary` is true.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileContent {
    /// Issued only to the main viewer for an eligible source revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline_ticket: Option<uuid::Uuid>,
    /// Only a main-window preview can request a byte-preserving local copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_ticket: Option<uuid::Uuid>,
    pub path: String,
    pub name: String,
    pub dir: String,
    pub extension: Option<String>,
    pub language: Option<String>,
    pub size: u64,
    /// File modification time in Unix epoch milliseconds (0 when unavailable).
    pub mtime_ms: u64,
    pub truncated: bool,
    pub binary: bool,
    pub content: String,
    /// Local plain-text view of selected Office package parts. Binary file
    /// bytes and markup are never sent to the renderer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub office: Option<OfficePreview>,
}

/// T59 image preview payload returned by `read_workspace_media`.
///
/// `base64` is standard padded base64 of the whole file (no `data:` prefix);
/// `bytes` is the decoded byte count and `mtime_ms` the file modification time
/// in Unix epoch milliseconds. `mime` is always one of the allowlisted preview
/// types (images, audio, video, PDF) and matches both the extension and the
/// sniffed magic bytes. Over-cap files are rejected, so there is no truncated
/// media state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMedia {
    pub path: String,
    pub name: String,
    pub mime: String,
    pub bytes: u64,
    /// File modification time in Unix epoch milliseconds (0 when unavailable).
    pub mtime_ms: u64,
    pub base64: String,
}

/// T83 lightweight stat payload for the FileViewer live-refresh poll.
///
/// A missing or non-regular path inside the workspace is reported as
/// `exists: false` with zero size/mtime. Paths outside the workspace,
/// traversal attempts and symlinks escaping the workspace are rejected with the
/// same clean containment errors as [`read_file`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileStat {
    pub path: String,
    pub exists: bool,
    pub size: u64,
    pub mtime_ms: u64,
}

fn split_path(path: &str) -> (String, String) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (dir.to_owned(), name.to_owned()),
        None => (String::new(), path.to_owned()),
    }
}

/// Search the workspace for Quick Open (`limit` clamped to 1..=50, default 50).
///
/// An empty/blank query returns the bounded workspace index (sorted, directory
/// diverse). A non-empty query uses the same fuzzy path search as `@file`
/// completion, so typing `App`, `app.tsx` or `src/ma` finds the expected file.
/// Ignored/hidden files never appear; a missing workspace simply returns none.
pub fn search_files(root: &Path, query: &str, limit: Option<usize>) -> Vec<WorkspaceFileMatch> {
    search_interruptible(
        root,
        query,
        limit,
        &std::sync::atomic::AtomicBool::new(false),
    )
}

pub(crate) fn search_interruptible(
    root: &Path,
    query: &str,
    limit: Option<usize>,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Vec<WorkspaceFileMatch> {
    let limit = limit
        .unwrap_or(MAX_QUICK_OPEN_RESULTS)
        .clamp(1, MAX_QUICK_OPEN_RESULTS);
    workspace_file_paths(root, query.trim(), limit, cancelled)
        .into_iter()
        .take(limit)
        .map(|path| {
            let (dir, name) = split_path(&path);
            WorkspaceFileMatch { path, name, dir }
        })
        .collect()
}

/// Bounded workspace file listing for the T32 Files tree.
///
/// Reuses the same `.gitignore`/hidden-aware workspace walk as Quick Open but
/// asks for the flat search index (which has no directory bucket quota) so a
/// large folder is not truncated to a handful of entries. `limit` defaults to
/// [`MAX_TREE_FILES`] and is clamped to `1..=MAX_TREE_FILES`; the result is
/// sorted by path and reports `truncated` when the cap was reached.
pub fn list_tree_files(root: &Path, limit: Option<usize>) -> WorkspaceTreeListing {
    let limit = limit.unwrap_or(MAX_TREE_FILES).clamp(1, MAX_TREE_FILES);
    let (mut paths, truncated) = workspace_tree_paths(root, limit);
    paths.sort();
    paths.dedup();
    let files = paths
        .into_iter()
        .map(|path| {
            let (dir, name) = split_path(&path);
            WorkspaceFileMatch { path, name, dir }
        })
        .collect();
    WorkspaceTreeListing {
        files,
        limit,
        truncated,
        git_ticket: None,
        git_status: None,
        git_scope: None,
    }
}

/// The WebView sees only the random ticket, never a directory identity.
/// A new ordinary listing supersedes any older opt-in or in-flight scan.
pub(crate) struct TreeOwner {
    pub(crate) ticket: uuid::Uuid,
    display: std::sync::Weak<Runtime>,
    root: String,
    checkout: std::sync::OnceLock<String>,
}

pub(crate) struct ListedChange<'a> {
    pub(crate) session_id: uuid::Uuid,
    pub(crate) path: &'a str,
    pub(crate) code: &'a str,
}

fn review_commands_allowed(path: &str, shell: &dyn Fn(&str) -> bool) -> bool {
    let diff = "git diff --no-color --no-ext-diff --no-textconv --ignore-submodules=all -M -C --find-copies-harder --relative";
    ["git rev-parse", "git rev-parse --show-toplevel",
        "git rev-parse --verify --quiet --end-of-options HEAD^{commit}",
        "git status --porcelain=v1 --ignore-submodules=all -z --untracked-files=all --no-renames -- .",
        "git diff", "git diff --name-status", "git diff --numstat", diff,
        &format!("git diff -- {path}"),
        &format!("{diff} --name-status -z HEAD -- ."),
        &format!("{diff} --numstat -z HEAD -- {path}"),
        &format!("{diff} --unified=3 --src-prefix=a/ --dst-prefix=b/ HEAD -- {path}"),
    ].into_iter().all(shell)
}

// A replaced file can still have the exact same porcelain status. Verify
// its physical identity and a no-follow, single-link regular file open too.
fn change_stamp(root: &Path, name: &str) -> Option<(String, std::time::SystemTime, u64)> {
    let path = root.join(name);
    opencode_storage::guarded_file::read_regular_prefix(
        &root.canonicalize().ok()?,
        Path::new(name),
        0,
    )?;
    let metadata = path.symlink_metadata().ok()?;
    Some((
        crate::file_identity::stamp(&path, false, true)?,
        metadata.modified().ok()?,
        metadata.len(),
    ))
}

fn status_for(
    root: &Path,
    inventory: Option<&Inventory>,
    paths: &[&str],
    allowed: &dyn Fn(&str) -> bool,
    shell: &dyn Fn(&str) -> bool,
) -> Option<ListedGitStatus> {
    match inventory {
        Some(i) => opencode_storage::git_review::listed_worktree_status(
            root,
            i.primary(),
            paths,
            allowed,
            shell,
        ),
        None => opencode_storage::git_review::listed_git_status(root, paths, allowed, shell),
    }
    .ok()
}

impl TreeOwner {
    pub(crate) fn capture(runtime: &Arc<Runtime>) -> Option<Arc<Self>> {
        Some(Arc::new(Self {
            ticket: uuid::Uuid::new_v4(),
            display: Arc::downgrade(runtime),
            root: crate::file_identity::stamp(&runtime.workspace_root, true, true)?,
            checkout: std::sync::OnceLock::new(),
        }))
    }

    pub(crate) fn current(&self, runtime: &Arc<Runtime>) -> bool {
        self.display
            .upgrade()
            .is_some_and(|display| Arc::ptr_eq(&display, runtime))
            && crate::file_identity::stamp(&runtime.workspace_root, true, true)
                .is_some_and(|id| id == self.root)
    }

    /// Called only for an explicit request carrying a previously issued ticket.
    pub(crate) fn status(
        &self,
        runtime: &Arc<Runtime>,
        agent: Option<Arc<dyn PermissionRequester>>,
        files: &[WorkspaceFileMatch],
        inventory: Option<&Inventory>,
        active: impl Fn() -> bool,
    ) -> Option<ListedGitStatus> {
        self.with_access(runtime, agent, inventory, active, |allowed, shell| {
            let paths: Vec<_> = files.iter().map(|file| file.path.as_str()).collect();
            status_for(&runtime.workspace_root, inventory, &paths, allowed, shell)
        })
    }

    /// Reuse the existing bounded uncommitted review, granting only the
    /// listed path. A missing side or a rename must not select its neighbor.
    pub(crate) fn review(
        &self,
        runtime: &Arc<Runtime>,
        agent: Option<Arc<dyn PermissionRequester>>,
        change: ListedChange<'_>,
        inventory: Option<&Inventory>,
        active: impl Fn() -> bool,
    ) -> Option<opencode_storage::review::SessionReview> {
        use opencode_storage::review::{ReviewFileStatus, ReviewSource};

        self.with_access(runtime, agent, inventory, active, |allowed, shell| {
            let root = &runtime.workspace_root;
            let path = change.path;
            if !allowed(path) || !review_commands_allowed(path, shell) {
                return None;
            }
            let stamp = change_stamp(root, path)?;
            let current = || {
                change_stamp(root, path).as_ref() == Some(&stamp)
                    && status_for(root, inventory, &[path], allowed, shell).is_some_and(|status| {
                        !status.partial && matches!(status.changes.as_slice(), [(0, code)] if code == change.code)
                    })
            };
            if !current() {
                return None;
            }
            let review = opencode_storage::git_review::review_git_changes_guarded(
                root, change.session_id, ReviewSource::Uncommitted, None,
                |name| (name == "." || name == path) && allowed(name),
            ).ok()?;
            let [file] = review.files.as_slice() else { return None };
            if review.totals.truncated || file.path != path || file.binary || file.truncated
                || file.diff.is_empty() || file.old_path.is_some()
                || !matches!(file.status, ReviewFileStatus::Modified | ReviewFileStatus::Added)
                || !current() {
                return None;
            }
            Some(review)
        })
    }

    /// Share the same checkout pins, policy refresh and per-file denials
    /// with Review's explicit untracked-folder reader.
    pub(crate) fn with_access<T>(
        &self,
        runtime: &Arc<Runtime>,
        agent: Option<Arc<dyn PermissionRequester>>,
        inventory: Option<&Inventory>,
        active: impl Fn() -> bool,
        read: impl FnOnce(&dyn Fn(&str) -> bool, &dyn Fn(&str) -> bool) -> Option<T>,
    ) -> Option<T> {
        use crate::worktrees::WorkspaceDirectory;
        use opencode_core::permission::engine::{PermissionEngine, PermissionMode};
        use opencode_integrations::config::load_config;
        use opencode_tools::path_guard::{protected_component, DenyFilter};

        static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        let _permit = SLOT.try_acquire().ok()?;
        let root = &runtime.workspace_root;
        if !active() || !self.current(runtime) {
            return None;
        }
        let pins = if let Some(inventory) = inventory {
            inventory.pin(runtime)?
        } else {
            let marker = root.join(".git");
            let stamp = crate::file_identity::stamp(&marker, true, true)?;
            if *self.checkout.get_or_init(|| stamp.clone()) != stamp {
                return None;
            }
            vec![
                WorkspaceDirectory::open(root).ok()?,
                WorkspaceDirectory::open(&marker).ok()?,
            ]
        };
        let current = || {
            active()
                && pins.iter().all(WorkspaceDirectory::is_current)
                && self.current(runtime)
                && inventory.is_none_or(|i| i.marker_matches(runtime))
        };
        // Apply live denials and fresh policy from both checkouts. Never
        // import another project's grant or relax a running agent's rules.
        let mut settings = vec![runtime.loaded.paths.clone()];
        if let Some(inventory) = inventory {
            settings.push(crate::app::relocated_paths(
                &runtime.loaded.paths,
                inventory.primary(),
            ));
        }
        let mut policies: Vec<Arc<dyn PermissionRequester>> =
            vec![runtime.permission_engine.clone()];
        policies.extend(agent);
        let mut roots = Vec::new();
        let mut rules = Vec::new();
        for paths in &settings {
            let physical = paths.workspace_root.canonicalize().ok()?;
            if inventory.is_some() {
                if paths
                    .project_config
                    .symlink_metadata()
                    .is_ok_and(|meta| !meta.is_file())
                {
                    return None;
                }
                for policy in &policies {
                    if policy.is_explicitly_denied(PermissionAction::Read, "opencode.toml")
                        || DenyFilter::for_workspace(policy.clone(), PermissionAction::Glob, root)
                            .ok()?
                            .selection_blocked(
                                &paths.project_config,
                                &physical.join("opencode.toml"),
                            )
                    {
                        return None;
                    }
                }
            }
            let loaded = load_config(paths).ok()?;
            let fresh = loaded.permission_rules();
            let configured = PermissionEngine::new(
                runtime.events.clone(),
                fresh.to_vec(),
                PermissionMode::NonInteractive,
            )
            .ok()?;
            rules.push(fresh.to_vec());
            policies.push(Arc::new(configured));
            roots.push((&paths.workspace_root, physical));
        }
        let filters: Vec<_> = policies
            .iter()
            .map(|p| DenyFilter::for_workspace(p.clone(), PermissionAction::Glob, root))
            .collect::<Result<_, _>>()
            .ok()?;
        let permitted = |action, target: &str| {
            policies
                .iter()
                .all(|p| !p.is_explicitly_denied(action, target))
        };
        let path_allowed = |name: &str| {
            if !name.starts_with(".git") && name.split('/').any(protected_component) {
                return false;
            }
            Path::new(name).ancestors().all(|part| {
                part.to_str().is_some_and(|s| {
                    s.is_empty()
                        || (permitted(PermissionAction::Read, s)
                            && permitted(PermissionAction::Glob, s))
                })
            }) && roots.iter().all(|(logical, physical)| {
                let logical = logical.join(name);
                let physical = physical.join(name);
                filters
                    .iter()
                    .all(|filter| !filter.selection_blocked(&logical, &physical))
            })
        };
        if !path_allowed(".") || !path_allowed(".git") {
            return None;
        }
        let allowed = |path: &str| (path != "." || current()) && path_allowed(path);
        let shell = |cmd: &str| permitted(PermissionAction::Shell, cmd);
        let status = read(&allowed, &shell)?;
        if !current() {
            return None;
        }
        for (config, earlier) in settings.iter().zip(rules) {
            if load_config(config).ok()?.permission_rules() != earlier {
                return None;
            }
        }
        if !current() {
            return None;
        }
        Some(status)
    }
}

fn language_for_extension(extension: &str) -> Option<&'static str> {
    match extension.to_ascii_lowercase().as_str() {
        "rs" => Some("Rust"),
        "ts" | "tsx" => Some("TypeScript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("JavaScript"),
        "json" => Some("JSON"),
        "md" | "mdx" => Some("Markdown"),
        "toml" => Some("TOML"),
        "css" => Some("CSS"),
        "html" | "htm" => Some("HTML"),
        "py" => Some("Python"),
        "sh" | "bash" | "zsh" => Some("Shell"),
        "yml" | "yaml" => Some("YAML"),
        "sql" => Some("SQL"),
        "go" => Some("Go"),
        "c" | "h" => Some("C"),
        "cpp" | "cc" | "cxx" | "hpp" => Some("C++"),
        "xml" => Some("XML"),
        "txt" => Some("Text"),
        _ => None,
    }
}

/// Decode bytes as UTF-8 text. Returns `None` for binary data: NUL bytes are
/// treated as binary outright; invalid UTF-8 is binary unless the buffer was
/// truncated at the size cap, where up to three trailing bytes may be trimmed
/// so a multi-byte character cut at the boundary does not look binary.
fn decode_text(mut bytes: Vec<u8>, truncated: bool) -> Option<String> {
    if bytes.iter().take(8192).any(|byte| *byte == 0) {
        return None;
    }
    let mut attempts = 0;
    loop {
        match String::from_utf8(bytes) {
            Ok(text) => return Some(text),
            Err(error) => {
                attempts += 1;
                if !truncated || attempts > 3 {
                    return None;
                }
                bytes = error.into_bytes();
                let next_len = bytes.len().saturating_sub(1);
                if next_len == bytes.len() {
                    return None;
                }
                bytes.truncate(next_len);
            }
        }
    }
}

fn outside_error(raw: &str) -> String {
    format!("`{raw}` is outside the workspace; only workspace-relative files can be opened.")
}

/// File modification time in Unix epoch milliseconds (0 when unavailable).
fn modified_ms(metadata: &fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Lexical half of the workspace containment guard: non-empty, relative only,
/// no `..`/root/prefix components. Existence and symlink containment are
/// checked after canonicalization by the callers.
fn validate_relative_input(raw: &str) -> Result<(), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Choose a file to open.".to_owned());
    }
    let input = Path::new(raw);
    #[cfg(windows)]
    opencode_tools::path_guard::validate_windows_input(input, Path::new("."))
        .map_err(|_| outside_error(raw))?;
    if input.is_absolute()
        || raw.starts_with('/')
        || raw.starts_with('\\')
        || input.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(outside_error(raw));
    }
    Ok(())
}

/// Keep the canonical root and native relative path intact up to the guarded
/// open. The normalized display string is never used to open a file.
struct WorkspaceTarget {
    root: PathBuf,
    relative: PathBuf,
    metadata: fs::Metadata,
}

impl WorkspaceTarget {
    fn read_prefix(&self, limit: usize, raw: &str) -> Result<Vec<u8>, String> {
        opencode_storage::guarded_file::read_regular_prefix(&self.root, &self.relative, limit)
            .filter(|bytes| bytes.len() as u64 == self.metadata.len().min(limit as u64))
            .ok_or_else(|| format!("`{raw}` changed or could not be read safely."))
    }
}

/// Reject lexical traversal and escaping aliases. Internal aliases resolve
/// once, before the no-follow open of the resulting regular file.
fn resolve_workspace_file(root: &Path, raw: &str) -> Result<WorkspaceTarget, String> {
    let raw = raw.trim();
    validate_relative_input(raw)?;
    let root = fs::canonicalize(root).map_err(|_| {
        "The workspace folder is not available, so files cannot be opened.".to_owned()
    })?;
    let input = Path::new(raw);
    let candidate = root.join(input);
    let canonical = fs::canonicalize(&candidate)
        .map_err(|_| format!("`{raw}` was not found in the workspace."))?;
    if !canonical.starts_with(&root) {
        return Err(outside_error(raw));
    }
    let relative = canonical
        .strip_prefix(&root)
        .map_err(|_| outside_error(raw))?;
    if relative.as_os_str().is_empty() {
        return Err(
            "Choose a file inside the workspace, not the workspace folder itself.".to_owned(),
        );
    }
    let relative = relative.to_path_buf();
    let metadata = fs::symlink_metadata(&canonical)
        .map_err(|error| format!("Could not read `{raw}`: {error}"))?;
    if metadata.is_dir() {
        return Err(format!("`{raw}` is a folder, not a file."));
    }
    if !metadata.is_file() {
        return Err(format!("`{raw}` is not a regular file."));
    }
    Ok(WorkspaceTarget {
        root,
        relative,
        metadata,
    })
}

/// Read a workspace file for the read-only viewer.
///
/// Strict containment: relative paths only, no `..`/root/prefix components;
/// canonicalization must stay under the canonical workspace root (symlink
/// escape rejected); missing paths and directories are clean errors; content is
/// capped at [`MAX_READ_BYTES`] with `truncated: true`; binary data returns
/// `binary: true` with empty content.
pub fn read_file(root: &Path, raw: &str) -> Result<WorkspaceFileContent, String> {
    read_preview(root, raw, |_| ()).map(|(file, ())| file)
}

/// Fingerprint raw bytes before decoding or truncating. Never enlarge a
/// preview read for an action that might not be used.
pub(super) fn read_preview<T>(
    root: &Path,
    raw: &str,
    fingerprint: impl FnOnce(&[u8]) -> T,
) -> Result<(WorkspaceFileContent, T), String> {
    let raw = raw.trim();
    let target = resolve_workspace_file(root, raw)?;
    let path = opencode_core::normalize_path(&target.relative);
    let metadata = &target.metadata;
    let size = metadata.len();
    let (dir, name) = split_path(&path);
    let extension = Path::new(&name)
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_owned);
    let candidate = extension
        .as_deref()
        .and_then(OfficeKind::from_extension)
        .filter(|_| size <= office::MAX_PACKAGE as u64);
    let cap = if candidate.is_some() {
        office::MAX_PACKAGE
    } else {
        MAX_READ_BYTES
    };
    let mut bytes = target.read_prefix(cap + 1, raw)?;
    let fingerprint = fingerprint(&bytes);
    let office = candidate.and_then(|kind| office::preview(kind, &bytes));
    let truncated = bytes.len() > MAX_READ_BYTES;
    bytes.truncate(MAX_READ_BYTES);
    let decoded = decode_text(bytes, truncated);
    let binary = decoded.is_none();
    let language = extension
        .as_deref()
        .and_then(language_for_extension)
        .map(str::to_owned);
    Ok((
        WorkspaceFileContent {
            outline_ticket: None,
            copy_ticket: None,
            path,
            name,
            dir,
            extension,
            language,
            size,
            mtime_ms: modified_ms(metadata),
            truncated: truncated && !binary,
            binary,
            content: decoded.unwrap_or_default(),
            office,
        },
        fingerprint,
    ))
}

/// Preview media category; each category has its own byte cap and error copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MediaCategory {
    Image,
    Audio,
    Video,
    Pdf,
}

impl MediaCategory {
    /// Hard cap for one preview read (never truncated; over-cap is rejected).
    fn max_bytes(self) -> usize {
        match self {
            MediaCategory::Image => MAX_MEDIA_BYTES,
            MediaCategory::Audio => MAX_AUDIO_BYTES,
            MediaCategory::Video => MAX_VIDEO_BYTES,
            MediaCategory::Pdf => MAX_PDF_BYTES,
        }
    }

    /// Human label used in the extension/magic mismatch error.
    fn label(self) -> &'static str {
        match self {
            MediaCategory::Image => "image",
            MediaCategory::Audio => "audio",
            MediaCategory::Video => "video",
            MediaCategory::Pdf => "PDF",
        }
    }
}

/// Map an allowlisted preview extension to its MIME type and category.
fn media_type_for_extension(extension: &str) -> Option<(&'static str, MediaCategory)> {
    match extension {
        "png" => Some(("image/png", MediaCategory::Image)),
        "jpg" | "jpeg" => Some(("image/jpeg", MediaCategory::Image)),
        "gif" => Some(("image/gif", MediaCategory::Image)),
        "webp" => Some(("image/webp", MediaCategory::Image)),
        "bmp" => Some(("image/bmp", MediaCategory::Image)),
        "svg" => Some(("image/svg+xml", MediaCategory::Image)),
        "mp3" => Some(("audio/mpeg", MediaCategory::Audio)),
        "wav" => Some(("audio/wav", MediaCategory::Audio)),
        "m4a" => Some(("audio/mp4", MediaCategory::Audio)),
        "ogg" => Some(("audio/ogg", MediaCategory::Audio)),
        "flac" => Some(("audio/flac", MediaCategory::Audio)),
        "mp4" | "m4v" => Some(("video/mp4", MediaCategory::Video)),
        "webm" => Some(("video/webm", MediaCategory::Video)),
        "mov" => Some(("video/quicktime", MediaCategory::Video)),
        "pdf" => Some(("application/pdf", MediaCategory::Pdf)),
        _ => None,
    }
}

/// Clean over-cap error for one media category.
fn too_large_error(category: MediaCategory) -> String {
    match category {
        MediaCategory::Image => ERR_MEDIA_TOO_LARGE.to_owned(),
        MediaCategory::Audio => ERR_AUDIO_TOO_LARGE.to_owned(),
        MediaCategory::Video => ERR_VIDEO_TOO_LARGE.to_owned(),
        MediaCategory::Pdf => ERR_PDF_TOO_LARGE.to_owned(),
    }
}

/// True when the bytes look like an SVG document after optional BOM,
/// whitespace, XML declaration, comments and a doctype. The root element must
/// be `<svg>` — an HTML page that merely embeds an `<svg>` tag does not match.
fn looks_like_svg(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let prefix = &bytes[..bytes.len().min(4096)];
    let text = String::from_utf8_lossy(prefix);
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("<?xml") {
            let Some(end) = after.find("?>") else {
                return false;
            };
            rest = after[end + 2..].trim_start();
        } else if let Some(after) = rest.strip_prefix("<!--") {
            let Some(end) = after.find("-->") else {
                return false;
            };
            rest = after[end + 3..].trim_start();
        } else if rest
            .get(..9)
            .is_some_and(|head| head.eq_ignore_ascii_case("<!DOCTYPE"))
        {
            let Some(end) = rest.find('>') else {
                return false;
            };
            rest = rest[end + 1..].trim_start();
        } else {
            break;
        }
    }
    let lower = rest.to_ascii_lowercase();
    let Some(after_tag) = lower.strip_prefix("<svg") else {
        return false;
    };
    match after_tag.chars().next() {
        None => true,
        Some('>') | Some('/') => true,
        Some(character) => character.is_whitespace(),
    }
}

/// MPEG audio frame sync: 11 set bits, a valid MPEG version/layer, a real
/// bitrate index and a non-reserved sample-rate index. ID3v2-tagged files are
/// accepted by their `ID3` header instead (a frame sync follows the tag).
fn looks_like_mp3(bytes: &[u8]) -> bool {
    if bytes.starts_with(b"ID3") {
        return true;
    }
    if bytes.len() < 4 {
        return false;
    }
    let first = bytes[0];
    let second = bytes[1];
    if first != 0xFF || (second & 0xE0) != 0xE0 {
        return false;
    }
    let version = (second >> 3) & 0x03;
    let layer = (second >> 1) & 0x03;
    let bitrate_index = (bytes[2] >> 4) & 0x0F;
    let sample_rate_index = (bytes[2] >> 2) & 0x03;
    version != 0x01 && layer != 0x00 && bitrate_index != 0x0F && sample_rate_index != 0x03
}

/// RIFF/WAVE container (distinct from the RIFF/WEBP image).
fn looks_like_wav(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE"
}

/// Ogg container (`OggS` capture pattern).
fn looks_like_ogg(bytes: &[u8]) -> bool {
    bytes.starts_with(b"OggS")
}

/// Native FLAC stream marker.
fn looks_like_flac(bytes: &[u8]) -> bool {
    bytes.starts_with(b"fLaC")
}

/// Audio-only ISO-BMFF major/compatible brands accepted for `.m4a`.
const M4A_BRANDS: [&[u8; 4]; 5] = [b"M4A ", b"M4B ", b"M4P ", b"F4A ", b"F4B "];
/// Video/generic ISO-BMFF major/compatible brands accepted for `.mp4`.
const MP4_BRANDS: [&[u8; 4]; 18] = [
    b"isom", b"iso2", b"iso3", b"iso4", b"iso5", b"iso6", b"mp41", b"mp42", b"avc1", b"M4V ",
    b"M4VH", b"M4VP", b"dash", b"msnv", b"MSNV", b"F4V ", b"3gp4", b"3gp5",
];

/// ISO base media file format brands from an `ftyp` box at the start of the
/// file: the major brand followed by any compatible brands (box-bounded).
fn iso_ftyp_brands(bytes: &[u8]) -> Option<Vec<[u8; 4]>> {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return None;
    }
    let box_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if box_size < 12 || box_size > bytes.len() {
        return None;
    }
    let mut major = [0u8; 4];
    major.copy_from_slice(&bytes[8..12]);
    let mut brands = vec![major];
    let mut offset = 16;
    let end = box_size.min(256);
    while offset + 4 <= end {
        let mut compatible = [0u8; 4];
        compatible.copy_from_slice(&bytes[offset..offset + 4]);
        brands.push(compatible);
        offset += 4;
    }
    Some(brands)
}

/// True when an `ftyp` box lists at least one of `allowed` as major or
/// compatible brand.
fn iso_brand_listed(bytes: &[u8], allowed: &[&[u8; 4]]) -> bool {
    iso_ftyp_brands(bytes).is_some_and(|brands| brands.iter().any(|brand| allowed.contains(&brand)))
}

/// `.m4a`: an MP4 container with an audio-only brand (`M4A `, `M4B `, …).
fn looks_like_m4a(bytes: &[u8]) -> bool {
    iso_brand_listed(bytes, &M4A_BRANDS)
}

/// `.mp4`: an ISO-BMFF `ftyp` box with a video/generic brand.
fn looks_like_mp4(bytes: &[u8]) -> bool {
    iso_brand_listed(bytes, &MP4_BRANDS)
}

/// `.mov`: an `ftyp` box with the QuickTime brand, or a classic QuickTime
/// top-level atom (`moov`/`mdat`/`wide`/`free`/`skip`) when there is no `ftyp`.
fn looks_like_mov(bytes: &[u8]) -> bool {
    if iso_brand_listed(bytes, &[b"qt  "]) {
        return true;
    }
    bytes.len() >= 8
        && matches!(
            &bytes[4..8],
            b"moov" | b"mdat" | b"wide" | b"free" | b"skip"
        )
}

/// WebM/Matroska EBML header magic (`1A 45 DF A3`).
fn looks_like_webm(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
}

/// PDF header magic (`%PDF-`).
fn looks_like_pdf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"%PDF-")
}

/// MIME type implied by the first bytes of an allowlisted preview media file.
///
/// Every allowlisted MIME has a distinct signature here. The ISO-BMFF (`ftyp`)
/// brands distinguish `.m4a` (audio brands) from `.mp4` (video/generic brands)
/// and `.mov` (`qt  `), so renaming an MP4 to `.m4a` (or a generic `isom` M4A
/// to `.mp4`) is a clean mismatch. WebM sniffing is the shared EBML header
/// (Matroska-family files share it); the WebView still decides codec support.
fn sniff_media_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 14 && bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    if looks_like_mp3(bytes) {
        return Some("audio/mpeg");
    }
    if looks_like_wav(bytes) {
        return Some("audio/wav");
    }
    if looks_like_m4a(bytes) {
        return Some("audio/mp4");
    }
    if looks_like_ogg(bytes) {
        return Some("audio/ogg");
    }
    if looks_like_flac(bytes) {
        return Some("audio/flac");
    }
    if looks_like_mp4(bytes) {
        return Some("video/mp4");
    }
    if looks_like_mov(bytes) {
        return Some("video/quicktime");
    }
    if looks_like_webm(bytes) {
        return Some("video/webm");
    }
    if looks_like_pdf(bytes) {
        return Some("application/pdf");
    }
    if looks_like_svg(bytes) {
        return Some("image/svg+xml");
    }
    None
}

/// Read an allowlisted image/audio/video/PDF file for the FileViewer Preview
/// mode (T59 images + T83 audio/video/PDF).
///
/// Same strict workspace containment as [`read_file`] (symlink escapes,
/// absolute/`..` paths, missing files and directories are rejected). The
/// extension allowlist maps to a MIME type and category-specific byte cap:
/// images (PNG/JPEG/GIF/WebP/BMP/SVG) 8 MiB, audio (MP3/WAV/M4A/OGG/FLAC)
/// 24 MiB, video (MP4/M4V/WebM/MOV) 32 MiB, PDF 32 MiB. Over-cap files are
/// rejected with the category's clean error, never truncated, and the read
/// itself is bounded at cap + 1 bytes. The bytes must sniff to the extension's
/// MIME type. Returns standard padded base64; nothing is logged.
pub fn read_media(root: &Path, raw: &str) -> Result<WorkspaceMedia, String> {
    let raw = raw.trim();
    let target = resolve_workspace_file(root, raw)?;
    let path = opencode_core::normalize_path(&target.relative);
    let metadata = &target.metadata;
    let (_, name) = split_path(&path);
    let extension = Path::new(&name)
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let Some((mime, category)) = media_type_for_extension(&extension) else {
        return Err(format!(
            "`{raw}` isn't a supported preview type. Only images (PNG, JPEG, GIF, WebP, BMP, SVG), audio (MP3, WAV, M4A, OGG, FLAC), video (MP4, WebM, MOV) and PDF files can be previewed. M4V files must contain MP4 video."
        ));
    };
    let max_bytes = category.max_bytes();
    if metadata.len() > max_bytes as u64 {
        return Err(too_large_error(category));
    }
    let bytes = target.read_prefix(max_bytes + 1, raw)?;
    if bytes.len() > max_bytes {
        return Err(too_large_error(category));
    }
    if bytes.is_empty() {
        return Err(format!("`{raw}` is empty."));
    }
    // M4V may also be an elementary stream. Require an MPEG-4 container
    // with a video track before returning it as video/mp4.
    let matches = if extension == "m4v" {
        opencode_core::recording::is_mp4_video(&bytes)
    } else {
        sniff_media_mime(&bytes) == Some(mime)
    };
    if !matches {
        return Err(format!(
            "`{raw}` does not match its {} file type.",
            category.label()
        ));
    }
    Ok(WorkspaceMedia {
        path,
        name,
        mime: mime.to_owned(),
        bytes: bytes.len() as u64,
        mtime_ms: modified_ms(metadata),
        base64: encode_base64(&bytes),
    })
}

/// T83 lightweight stat probe for the FileViewer live-refresh poll.
///
/// Same lexical + canonical workspace containment as [`read_file`] (absolute
/// and `..` paths rejected up front; symlink escapes rejected after
/// canonicalization). A missing or non-regular path inside the workspace
/// returns `exists: false` with zero `size`/`mtime_ms`, so a poll can notice a
/// deletion without treating it as an error. Never reads file bytes and never
/// returns anything outside the workspace.
pub fn stat_file(root: &Path, raw: &str) -> Result<WorkspaceFileStat, String> {
    let raw = raw.trim();
    validate_relative_input(raw)?;
    let root = fs::canonicalize(root).map_err(|_| {
        "The workspace folder is not available, so files cannot be opened.".to_owned()
    })?;
    let normalized =
        opencode_core::normalize_path(&opencode_core::path_util::normalize_lexical(Path::new(raw)));
    let missing = |path: String| WorkspaceFileStat {
        path,
        exists: false,
        size: 0,
        mtime_ms: 0,
    };
    let candidate = root.join(Path::new(raw));
    let canonical = match fs::canonicalize(&candidate) {
        Ok(path) => path,
        // Missing inside the workspace (or a broken symlink): a clean
        // `exists: false` rather than an error. Non-NotFound failures (e.g.
        // permissions) are reported the same way so polling stays quiet.
        Err(_) => return Ok(missing(normalized)),
    };
    if !canonical.starts_with(&root) {
        return Err(outside_error(raw));
    }
    let relative = canonical
        .strip_prefix(&root)
        .map_err(|_| outside_error(raw))?;
    if relative.as_os_str().is_empty() {
        return Err(
            "Choose a file inside the workspace, not the workspace folder itself.".to_owned(),
        );
    }
    let path = opencode_core::normalize_path(relative);
    let metadata = match fs::metadata(&canonical) {
        Ok(metadata) => metadata,
        Err(_) => return Ok(missing(path)),
    };
    if !metadata.is_file() {
        return Ok(missing(path));
    }
    Ok(WorkspaceFileStat {
        path,
        exists: true,
        size: metadata.len(),
        mtime_ms: modified_ms(&metadata),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("temp root");
        let root_path = root.path();
        fs::create_dir_all(root_path.join("src")).expect("src");
        fs::create_dir_all(root_path.join("docs")).expect("docs");
        fs::create_dir_all(root_path.join("ignored-dir")).expect("ignored dir");
        fs::write(root_path.join("README.md"), "# Demo\n\nHello T17.\n").expect("readme");
        fs::write(
            root_path.join("src/App.tsx"),
            "export function App() {\n  return <div>Hello</div>;\n}\n",
        )
        .expect("app");
        fs::write(
            root_path.join("src/main.tsx"),
            "import { App } from './App';\n",
        )
        .expect("main");
        fs::write(root_path.join("docs/notes.md"), "notes\n").expect("notes");
        fs::write(root_path.join("ignored.txt"), "secret ignored\n").expect("ignored");
        fs::write(root_path.join(".env"), "TOKEN=hidden\n").expect("hidden");
        fs::write(root_path.join("ignored-dir/skip.rs"), "fn skip() {}\n").expect("skip");
        fs::write(root_path.join(".gitignore"), "ignored.txt\nignored-dir/\n").expect("gitignore");
        root
    }

    #[test]
    fn search_returns_friendly_rows_filters_ignored_and_honours_limit() {
        let root = fixture();
        let hits = search_files(root.path(), "App", Some(10));
        assert_eq!(hits.len(), 1, "hits: {hits:?}");
        assert_eq!(hits[0].path, "src/App.tsx");
        assert_eq!(hits[0].name, "App.tsx");
        assert_eq!(hits[0].dir, "src");

        let notes = search_files(root.path(), "notes", None);
        assert_eq!(notes[0].path, "docs/notes.md");
        assert_eq!(notes[0].dir, "docs");

        // Empty query → bounded index (no hidden/.gitignored files), sorted.
        let all = search_files(root.path(), "  ", None);
        let paths: Vec<&str> = all.iter().map(|hit| hit.path.as_str()).collect();
        assert!(paths.contains(&"src/App.tsx"));
        assert!(paths.contains(&"README.md"));
        assert!(
            !paths.iter().any(|path| path.contains("ignored")),
            "ignored/hidden leaked: {paths:?}"
        );
        assert!(!paths.contains(&".env"));
        assert!(
            paths.windows(2).all(|pair| pair[0] <= pair[1]),
            "sorted: {paths:?}"
        );

        // Limit is clamped (0 → at least 1 row; huge → max 50) and honoured.
        let limited = search_files(root.path(), "", Some(2));
        assert_eq!(limited.len(), 2);
        assert_eq!(search_files(root.path(), "", Some(0)).len(), 1);
        assert!(search_files(root.path(), "", Some(9999)).len() <= MAX_QUICK_OPEN_RESULTS);

        // Ignored files never surface through a search either.
        assert!(search_files(root.path(), "ignored", None).is_empty());
    }

    #[test]
    fn read_returns_content_size_language_and_relative_path() {
        let root = fixture();
        let file = read_file(root.path(), "src/App.tsx").expect("read app");
        assert_eq!(file.path, "src/App.tsx");
        assert_eq!(file.name, "App.tsx");
        assert_eq!(file.dir, "src");
        assert_eq!(file.extension.as_deref(), Some("tsx"));
        assert_eq!(file.language.as_deref(), Some("TypeScript"));
        assert_eq!(
            file.content,
            "export function App() {\n  return <div>Hello</div>;\n}\n"
        );
        assert_eq!(file.size, file.content.len() as u64);
        assert!(file.mtime_ms > 0, "read_file reports the file mtime");
        assert!(!file.truncated && !file.binary);

        let readme = read_file(root.path(), "README.md").expect("read readme");
        assert_eq!(readme.language.as_deref(), Some("Markdown"));
        let unknown = read_file(root.path(), "ignored.txt").expect("read txt");
        assert_eq!(unknown.language.as_deref(), Some("Text"));
    }

    #[test]
    fn read_truncates_files_over_the_512kib_cap() {
        let root = tempfile::tempdir().expect("root");
        let mut big = "a".repeat(MAX_READ_BYTES);
        big.push_str("TAIL");
        fs::write(root.path().join("big.txt"), &big).expect("big");
        let file = read_file(root.path(), "big.txt").expect("read big");
        assert!(file.truncated, "truncated flag");
        assert!(!file.binary);
        assert_eq!(file.content.len(), MAX_READ_BYTES);
        assert_eq!(file.size, big.len() as u64);
        assert!(!file.content.contains("TAIL"));
    }

    #[test]
    fn previews_reject_hard_links_without_reading_the_other_name() {
        let parent = tempfile::tempdir().expect("parent");
        let root = parent.path().join("repo");
        fs::create_dir(&root).expect("root");
        let source = parent.path().join("external.pdf");
        fs::write(&source, b"%PDF-1.7\nOutside").expect("external file");
        fs::hard_link(source, root.join("alias.pdf")).expect("hard link");
        assert!(read_file(&root, "alias.pdf").is_err());
        assert!(read_media(&root, "alias.pdf").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn workspace_target_rejects_redirects_after_resolution() {
        use std::os::unix::fs::symlink;
        let parent = tempfile::tempdir().expect("parent");
        let root = parent.path().join("repo");
        let dir = root.join("nested");
        fs::create_dir_all(&dir).expect("nested");
        fs::write(dir.join("notes"), "inside").expect("inside");
        fs::write(parent.path().join("notes"), "secret").expect("outside");
        let raw = "nested/notes";
        let target = resolve_workspace_file(&root, raw).expect("resolve");
        assert_eq!(target.read_prefix(4, raw).expect("bounded"), b"insi");
        fs::remove_file(dir.join("notes")).expect("remove file");
        symlink(parent.path().join("notes"), dir.join("notes")).expect("redirect file");
        assert!(target.read_prefix(6, raw).is_err());
        fs::rename(&dir, root.join("saved")).expect("move");
        symlink(parent.path(), &dir).expect("redirect parent");
        assert!(target.read_prefix(6, raw).is_err());
    }

    #[test]
    fn read_flags_nul_and_invalid_utf8_as_binary_without_content() {
        let root = tempfile::tempdir().expect("root");
        fs::write(root.path().join("image.bin"), [0u8, 1, 2, 3, 4, 5]).expect("nul");
        let bin = read_file(root.path(), "image.bin").expect("binary result ok");
        assert!(bin.binary);
        assert_eq!(bin.content, "");
        assert_eq!(bin.size, 6);
        assert!(!bin.truncated);

        fs::write(root.path().join("bad.dat"), [0xff, 0xfe, 0xfd, 0x80]).expect("bad utf8");
        let bad = read_file(root.path(), "bad.dat").expect("invalid utf8 ok");
        assert!(bad.binary);
        assert_eq!(bad.content, "");
    }

    #[test]
    fn read_rejects_outside_missing_directory_and_traversal_paths() {
        let root = fixture();
        let outside = tempfile::tempdir().expect("outside");
        fs::write(outside.path().join("secret.txt"), "secret").expect("secret");

        for bad in [
            "/etc/passwd",
            outside.path().join("secret.txt").to_str().expect("path"),
            "../outside/secret.txt",
            "src/../../outside.txt",
        ] {
            let error = read_file(root.path(), bad).expect_err("outside rejected");
            assert!(
                error.contains("outside the workspace"),
                "bad {bad:?} → {error}"
            );
        }
        let missing = read_file(root.path(), "src/nope.ts").expect_err("missing rejected");
        assert!(missing.contains("was not found"), "{missing}");
        let dir = read_file(root.path(), "src").expect_err("directory rejected");
        assert!(dir.contains("folder, not a file"), "{dir}");
        let empty = read_file(root.path(), "   ").expect_err("empty rejected");
        assert_eq!(empty, "Choose a file to open.");
        let root_itself = read_file(root.path(), ".").expect_err("root rejected");
        assert!(
            root_itself.contains("workspace folder itself") || root_itself.contains("folder"),
            "{root_itself}"
        );
    }

    #[test]
    fn directory_pages_make_bounded_stable_progress_and_reject_another_revision() {
        use opencode_tui::tui::completions::{DirectoryInventory, WorkspaceChild};

        let entries = (0..2025)
            .map(|i| WorkspaceChild {
                name: format!("entry-{i:04}.rs"),
                directory: i < 10,
            })
            .collect::<Vec<_>>();
        let version = uuid::Uuid::new_v4();
        let run = |after: Option<String>, version, seed: &[u8]| {
            slice_directory(
                DirectoryQuery {
                    folder: "src".into(),
                    after,
                    focus: None,
                },
                version,
                DirectoryInventory {
                    entries: entries.clone(),
                    revision: blake3::hash(seed),
                },
            )
        };
        let mut seen = Vec::new();
        let mut after = None;
        for _ in 0..11 {
            let page = run(after.clone(), version, b"live").expect("valid page");
            assert!(!page.entries.is_empty() && page.entries.len() <= DIRECTORY_PAGE_SIZE);
            assert_ne!(page.next, after);
            seen.extend(page.entries);
            after = page.next;
            if after.is_none() {
                break;
            }
            assert!(run(after.clone(), version, b"changed").is_err());
            assert!(run(after.clone(), uuid::Uuid::new_v4(), b"live").is_err());
        }
        assert!(after.is_none());
        assert_eq!(seen, entries);
        for malformed in ["", "0-", "123-invalid", "18446744073709551616-000"] {
            assert!(run(Some(malformed.into()), version, b"live").is_err());
        }
        let long = slice_directory(
            DirectoryQuery {
                folder: "".into(),
                after: None,
                focus: None,
            },
            version,
            DirectoryInventory {
                entries: (0..200)
                    .map(|i| WorkspaceChild {
                        name: format!("{i:03}{}", "x".repeat(1000)),
                        directory: false,
                    })
                    .collect(),
                revision: blake3::hash(b"long names"),
            },
        )
        .expect("long names");
        assert!(long.next.is_some());
        assert!(
            long.entries
                .iter()
                .map(|entry| entry.name.len())
                .sum::<usize>()
                <= DIRECTORY_NAME_BYTES
        );
    }

    #[test]
    fn tree_listing_is_sorted_ignored_aware_and_bounded() {
        let root = fixture();
        let listing = list_tree_files(root.path(), None);
        let paths: Vec<&str> = listing
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        assert!(paths.contains(&"README.md"), "{paths:?}");
        assert!(paths.contains(&"src/App.tsx"), "{paths:?}");
        assert!(paths.contains(&"src/main.tsx"), "{paths:?}");
        assert!(paths.contains(&"docs/notes.md"), "{paths:?}");
        assert!(
            !paths.iter().any(|path| path.contains("ignored")),
            "{paths:?}"
        );
        assert!(!paths.iter().any(|path| path == &".env"), "{paths:?}");
        assert!(
            paths.windows(2).all(|pair| pair[0] <= pair[1]),
            "sorted: {paths:?}"
        );
        assert_eq!(listing.limit, MAX_TREE_FILES);
        assert!(!listing.truncated);
        let app = listing
            .files
            .iter()
            .find(|file| file.path == "src/App.tsx")
            .expect("app row");
        assert_eq!(app.name, "App.tsx");
        assert_eq!(app.dir, "src");

        // Explicit limit clamps to 1..=MAX_TREE_FILES and reports truncation.
        let capped = list_tree_files(root.path(), Some(2));
        assert_eq!(capped.files.len(), 2);
        assert_eq!(capped.limit, 2);
        assert!(capped.truncated);
        let zero = list_tree_files(root.path(), Some(0));
        assert_eq!(zero.files.len(), 1);
        assert_eq!(zero.limit, 1);
        assert!(zero.truncated);
        let huge = list_tree_files(root.path(), Some(99_999));
        assert_eq!(huge.limit, MAX_TREE_FILES);
        assert!(!huge.truncated);
    }

    #[test]
    fn tree_listing_handles_a_missing_workspace_without_error() {
        let missing = tempfile::tempdir().expect("temp");
        let listing = list_tree_files(&missing.path().join("gone"), None);
        assert!(listing.files.is_empty());
        assert!(!listing.truncated);
    }

    #[cfg(unix)]
    #[test]
    fn read_rejects_symlinks_escaping_the_workspace() {
        use std::os::unix::fs::symlink;
        let root = fixture();
        let outside = tempfile::tempdir().expect("outside");
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "top secret").expect("secret");
        symlink(&secret, root.path().join("src/escape.txt")).expect("symlink");

        let error =
            read_file(root.path(), "src/escape.txt").expect_err("escaping symlink rejected");
        assert!(error.contains("outside the workspace"), "{error}");
        // The symlink also must not be served through a search hit.
        assert!(search_files(root.path(), "escape", None).is_empty());
    }

    // -----------------------------------------------------------------------
    // T59 — workspace media read for the FileViewer image preview
    // -----------------------------------------------------------------------

    const PNG_BYTES: [u8; 16] = [
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52,
    ];

    fn media_fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("root");
        fs::write(root.path().join("pixel.png"), PNG_BYTES).expect("png");
        fs::write(
            root.path().join("photo.jpg"),
            [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'],
        )
        .expect("jpeg");
        fs::write(root.path().join("anim.gif"), b"GIF89a\x01\x00\x01\x00").expect("gif");
        fs::write(
            root.path().join("pic.webp"),
            b"RIFF\x24\x00\x00\x00WEBPVP8 ",
        )
        .expect("webp");
        fs::write(
            root.path().join("bitmap.bmp"),
            b"BM\x36\x00\x00\x00\x00\x00\x00\x00\x36\x00\x00\x00",
        )
        .expect("bmp");
        fs::write(
            root.path().join("icon.svg"),
            "<?xml version=\"1.0\"?>\n<!-- icon -->\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 4 4\"><rect width=\"4\" height=\"4\"/></svg>\n",
        )
        .expect("svg");
        fs::write(root.path().join("notes.txt"), "plain text").expect("txt");
        root
    }

    #[test]
    fn media_returns_mime_base64_and_bytes_for_allowlisted_images() {
        let root = media_fixture();
        let cases: [(&str, &str, &[u8]); 6] = [
            ("pixel.png", "image/png", &PNG_BYTES),
            (
                "photo.jpg",
                "image/jpeg",
                &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'],
            ),
            ("anim.gif", "image/gif", b"GIF89a\x01\x00\x01\x00"),
            ("pic.webp", "image/webp", b"RIFF\x24\x00\x00\x00WEBPVP8 "),
            (
                "bitmap.bmp",
                "image/bmp",
                b"BM\x36\x00\x00\x00\x00\x00\x00\x00\x36\x00\x00\x00",
            ),
            (
                "icon.svg",
                "image/svg+xml",
                b"<?xml version=\"1.0\"?>\n<!-- icon -->\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 4 4\"><rect width=\"4\" height=\"4\"/></svg>\n",
            ),
        ];
        for (name, mime, raw) in cases {
            let media = read_media(root.path(), name).expect(name);
            assert_eq!(media.path, name);
            assert_eq!(media.name, name);
            assert_eq!(media.mime, mime);
            assert_eq!(media.bytes, raw.len() as u64);
            assert_eq!(media.base64, crate::attachments::encode_base64(raw));
            assert_eq!(
                crate::attachments::decode_base64(&media.base64).expect("valid base64"),
                raw
            );
        }
        // Uppercase extensions are accepted (the resolved extension is lowercased).
        fs::write(root.path().join("UPPER.PNG"), PNG_BYTES).expect("upper png");
        assert_eq!(
            read_media(root.path(), "UPPER.PNG")
                .expect("upper png")
                .mime,
            "image/png"
        );
    }

    #[test]
    fn media_rejects_unsupported_types_mismatched_content_and_empty_files() {
        let root = media_fixture();
        let unsupported = read_media(root.path(), "notes.txt").expect_err("txt rejected");
        assert!(
            unsupported.contains("isn't a supported preview type"),
            "{unsupported}"
        );
        assert!(
            unsupported
                .contains("audio (MP3, WAV, M4A, OGG, FLAC), video (MP4, WebM, MOV) and PDF"),
            "{unsupported}"
        );
        let extensionless = read_media(root.path(), "notes").expect_err("missing rejected");
        assert!(extensionless.contains("was not found"), "{extensionless}");

        fs::write(
            root.path().join("fake.png"),
            "<html><script>alert(1)</script></html>",
        )
        .expect("fake png");
        let mismatch = read_media(root.path(), "fake.png").expect_err("mismatch rejected");
        assert!(
            mismatch.contains("does not match its image file type"),
            "{mismatch}"
        );

        // A real PNG renamed .jpg must not be served under the wrong MIME.
        fs::write(root.path().join("renamed.jpg"), PNG_BYTES).expect("renamed");
        let renamed = read_media(root.path(), "renamed.jpg").expect_err("renamed rejected");
        assert!(
            renamed.contains("does not match its image file type"),
            "{renamed}"
        );

        fs::write(root.path().join("empty.png"), []).expect("empty png");
        let empty = read_media(root.path(), "empty.png").expect_err("empty rejected");
        assert!(empty.contains("is empty"), "{empty}");

        // An HTML page that merely embeds an <svg> is not an SVG document.
        fs::write(
            root.path().join("page.svg"),
            "<html><body><svg></svg></body></html>",
        )
        .expect("html as svg");
        let html_svg = read_media(root.path(), "page.svg").expect_err("html as svg rejected");
        assert!(
            html_svg.contains("does not match its image file type"),
            "{html_svg}"
        );
    }

    #[test]
    fn media_svg_sniff_accepts_bom_doctype_comments_and_rejects_embedded_svg() {
        for valid in [
            "<svg></svg>",
            "<svg/>",
            "  \n<svg width=\"4\"></svg>",
            "\u{feff}<?xml version=\"1.0\"?><svg></svg>",
            "<?xml version=\"1.0\"?>\n<!-- note -->\n<svg></svg>",
            "<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\">\n<svg></svg>",
            "<SVG VIEWBOX=\"0 0 4 4\"></SVG>",
        ] {
            assert!(looks_like_svg(valid.as_bytes()), "should be svg: {valid:?}");
        }
        for invalid in [
            "",
            "hello",
            "<html><svg></svg></html>",
            "<div><svg/></div>",
            "<?xml version=\"1.0\"?><html></html>",
            "<svgx></svgx>",
            "<svg:svg xmlns:svg=\"http://www.w3.org/2000/svg\"></svg:svg>",
        ] {
            assert!(
                !looks_like_svg(invalid.as_bytes()),
                "should not be svg: {invalid:?}"
            );
        }
    }

    #[test]
    fn media_rejects_over_cap_and_accepts_exactly_the_cap() {
        let root = tempfile::tempdir().expect("root");
        let mut oversized = vec![0u8; MAX_MEDIA_BYTES + 1];
        oversized[..PNG_BYTES.len()].copy_from_slice(&PNG_BYTES);
        fs::write(root.path().join("huge.png"), &oversized).expect("huge");
        let error = read_media(root.path(), "huge.png").expect_err("over cap rejected");
        assert_eq!(error, ERR_MEDIA_TOO_LARGE);
        assert_eq!(error, "File is too large to preview (max 8 MiB).");

        // Exactly 8 MiB is still allowed (and returned whole, base64-encoded).
        let mut at_cap = vec![0u8; MAX_MEDIA_BYTES];
        at_cap[..PNG_BYTES.len()].copy_from_slice(&PNG_BYTES);
        fs::write(root.path().join("at-cap.png"), &at_cap).expect("at cap");
        let media = read_media(root.path(), "at-cap.png").expect("at cap allowed");
        assert_eq!(media.bytes, MAX_MEDIA_BYTES as u64);
        assert_eq!(media.mime, "image/png");
        assert_eq!(
            crate::attachments::decode_base64(&media.base64)
                .expect("valid base64")
                .len(),
            MAX_MEDIA_BYTES
        );
    }

    #[test]
    fn media_rejects_outside_missing_directory_and_traversal_paths() {
        let root = media_fixture();
        let outside = tempfile::tempdir().expect("outside");
        let outside_png = outside.path().join("secret.png");
        fs::write(&outside_png, PNG_BYTES).expect("outside png");
        for bad in [
            "/etc/passwd",
            outside_png.to_str().expect("path"),
            "../outside/secret.png",
            "src/../../outside.png",
        ] {
            let error = read_media(root.path(), bad).expect_err("outside rejected");
            assert!(
                error.contains("outside the workspace"),
                "bad {bad:?} → {error}"
            );
        }
        let missing = read_media(root.path(), "missing.png").expect_err("missing rejected");
        assert!(missing.contains("was not found"), "{missing}");
        let dir = read_media(root.path(), ".").expect_err("root rejected");
        assert!(
            dir.contains("workspace folder itself") || dir.contains("folder, not a file"),
            "{dir}"
        );
        fs::create_dir(root.path().join("folder.png")).expect("dir named png");
        let folder = read_media(root.path(), "folder.png").expect_err("directory rejected");
        assert!(folder.contains("folder, not a file"), "{folder}");
        let empty = read_media(root.path(), "   ").expect_err("empty rejected");
        assert_eq!(empty, "Choose a file to open.");
    }

    #[cfg(unix)]
    #[test]
    fn media_rejects_symlinks_escaping_the_workspace() {
        use std::os::unix::fs::symlink;
        let root = media_fixture();
        let outside = tempfile::tempdir().expect("outside");
        let secret = outside.path().join("secret.png");
        fs::write(&secret, PNG_BYTES).expect("outside png");
        symlink(&secret, root.path().join("escape.png")).expect("symlink");
        let error = read_media(root.path(), "escape.png").expect_err("escaping symlink rejected");
        assert!(error.contains("outside the workspace"), "{error}");
        // A symlink that stays inside the workspace is still contained and
        // resolves to its canonical workspace-relative target.
        symlink(root.path().join("pixel.png"), root.path().join("alias.png")).expect("alias");
        let alias = read_media(root.path(), "alias.png").expect("inside symlink allowed");
        assert_eq!(alias.path, "pixel.png");
        assert_eq!(alias.mime, "image/png");
    }

    // -----------------------------------------------------------------------
    // T83 — audio, video and PDF preview media + live-refresh stat
    // -----------------------------------------------------------------------

    /// Minimal ID3v2-tagged MP3 header plus one MPEG-1 Layer III frame sync.
    const MP3_ID3: &[u8] = b"ID3\x04\x00\x00\x00\x00\x00\x00\xff\xfb\x90\x00";
    /// MPEG-1 Layer III frame-sync-only MP3 start (`FF FB 90 00`).
    const MP3_FRAME: &[u8] = &[0xFF, 0xFB, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00];
    /// RIFF/WAVE header.
    const WAV_BYTES: &[u8] = b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00";
    /// 24-byte `ftyp` box: major brand `M4A `, compatible `M4A ` + `isom`.
    const M4A_BYTES: &[u8] = &[
        0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'M', b'4', b'A', b' ', 0x00, 0x00, 0x00,
        0x00, b'M', b'4', b'A', b' ', b'i', b's', b'o', b'm',
    ];
    /// Ogg capture pattern + minimal page header.
    const OGG_BYTES: &[u8] = b"OggS\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00";
    /// Native FLAC stream marker + STREAMINFO size prefix.
    const FLAC_BYTES: &[u8] = b"fLaC\x00\x00\x00\x22";
    /// 24-byte `ftyp` box: major brand `isom`, compatible `isom` + `mp42`.
    const MP4_BYTES: &[u8] = &[
        0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0x00, 0x00, 0x02,
        0x00, b'i', b's', b'o', b'm', b'm', b'p', b'4', b'2',
    ];
    /// EBML header with a `webm` DocType.
    const WEBM_BYTES: &[u8] = &[
        0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x86, 0x81, 0x01, 0x42, 0x82, 0x84, b'w', b'e', b'b',
        b'm',
    ];
    /// 20-byte `ftyp` box with the QuickTime `qt  ` brand.
    const MOV_BYTES: &[u8] = &[
        0x00, 0x00, 0x00, 0x14, b'f', b't', b'y', b'p', b'q', b't', b' ', b' ', 0x00, 0x00, 0x00,
        0x00, b'q', b't', b' ', b' ',
    ];
    /// Minimal PDF document header/body.
    const PDF_BYTES: &[u8] =
        b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF\n";

    fn t83_media_fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("root");
        for (name, bytes) in [
            ("song.mp3", MP3_ID3),
            ("frame.mp3", MP3_FRAME),
            ("sound.wav", WAV_BYTES),
            ("track.m4a", M4A_BYTES),
            ("clip.ogg", OGG_BYTES),
            ("lossless.flac", FLAC_BYTES),
            ("movie.mp4", MP4_BYTES),
            ("clip.webm", WEBM_BYTES),
            ("film.mov", MOV_BYTES),
            ("doc.pdf", PDF_BYTES),
        ] {
            fs::write(root.path().join(name), bytes).expect("write media fixture");
        }
        root
    }

    #[test]
    fn m4v_preview_verifies_container_and_tracks_under_the_video_cap() {
        let root = tempfile::tempdir().unwrap();
        let name = "demo.M4v";
        let path = root.path().join(name);
        let bytes = crate::attachments::M4V_SAMPLE;
        fs::write(&path, bytes).unwrap();
        let media = read_media(root.path(), name).unwrap();
        assert_eq!(media.mime, "video/mp4");
        assert_eq!(media.name, name);
        assert_eq!(media.base64, encode_base64(bytes));
        for wrong in [MP4_BYTES, M4A_BYTES, MOV_BYTES, WEBM_BYTES, WAV_BYTES] {
            fs::write(&path, wrong).unwrap();
            assert!(read_media(root.path(), name)
                .unwrap_err()
                .contains("does not match its video file type"));
        }
        fs::File::create(&path)
            .unwrap()
            .set_len(MAX_VIDEO_BYTES as u64 + 1)
            .unwrap();
        assert_eq!(
            read_media(root.path(), name).unwrap_err(),
            ERR_VIDEO_TOO_LARGE
        );
    }

    #[test]
    fn media_serves_audio_video_and_pdf_with_matching_mime_base64_and_mtime() {
        let root = t83_media_fixture();
        let cases: [(&str, &str, &[u8]); 10] = [
            ("song.mp3", "audio/mpeg", MP3_ID3),
            ("frame.mp3", "audio/mpeg", MP3_FRAME),
            ("sound.wav", "audio/wav", WAV_BYTES),
            ("track.m4a", "audio/mp4", M4A_BYTES),
            ("clip.ogg", "audio/ogg", OGG_BYTES),
            ("lossless.flac", "audio/flac", FLAC_BYTES),
            ("movie.mp4", "video/mp4", MP4_BYTES),
            ("clip.webm", "video/webm", WEBM_BYTES),
            ("film.mov", "video/quicktime", MOV_BYTES),
            ("doc.pdf", "application/pdf", PDF_BYTES),
        ];
        for (name, mime, raw) in cases {
            let media = read_media(root.path(), name).expect(name);
            assert_eq!(media.path, name);
            assert_eq!(media.name, name);
            assert_eq!(media.mime, mime, "mime for {name}");
            assert_eq!(media.bytes, raw.len() as u64, "bytes for {name}");
            assert!(media.mtime_ms > 0, "mtime for {name}");
            assert_eq!(media.base64, encode_base64(raw), "base64 for {name}");
            assert_eq!(
                crate::attachments::decode_base64(&media.base64).expect("valid base64"),
                raw,
                "decoded bytes for {name}"
            );
        }
        // Uppercase extensions are accepted via the lowercased extension.
        fs::write(root.path().join("TRACK.MP4"), MP4_BYTES).expect("upper mp4");
        assert_eq!(
            read_media(root.path(), "TRACK.MP4").expect("upper").mime,
            "video/mp4"
        );
        fs::write(root.path().join("DOC.PDF"), PDF_BYTES).expect("upper pdf");
        assert_eq!(
            read_media(root.path(), "DOC.PDF").expect("upper").mime,
            "application/pdf"
        );
        // Classic QuickTime without an ftyp box (top-level mdat atom) is
        // accepted for .mov only.
        let classic_mov = b"\x00\x00\x00\x14mdat\x00\x00\x00\x00";
        fs::write(root.path().join("classic.mov"), classic_mov).expect("classic mov");
        assert_eq!(
            read_media(root.path(), "classic.mov")
                .expect("classic mov")
                .mime,
            "video/quicktime"
        );
    }

    #[test]
    fn media_sniffs_audio_video_and_pdf_magic_strictly() {
        // MP3: ID3 tag or a valid MPEG frame sync; reserved fields are rejected.
        assert!(looks_like_mp3(MP3_ID3));
        assert!(looks_like_mp3(&[0xFF, 0xFB, 0x90, 0x00]));
        assert!(looks_like_mp3(&[0xFF, 0xF3, 0x44, 0x00]));
        assert!(looks_like_mp3(&[0xFF, 0xFA, 0x90, 0x00]));
        assert!(!looks_like_mp3(&[0xFF, 0xF8, 0x00, 0x00]), "reserved layer");
        assert!(
            !looks_like_mp3(&[0xFF, 0xFB, 0xF0, 0x00]),
            "invalid bitrate index"
        );
        assert!(
            !looks_like_mp3(&[0xFF, 0xFB, 0x9C, 0x00]),
            "reserved sample rate"
        );
        assert!(!looks_like_mp3(&[0xFF, 0xD8, 0xFF, 0xE0]), "jpeg not mp3");
        assert!(
            !looks_like_mp3(&[0xFF, 0xE9, 0x90, 0x00]),
            "reserved version"
        );
        // RIFF distinguishes WAVE audio from WEBP images.
        assert!(looks_like_wav(WAV_BYTES));
        assert!(!looks_like_wav(b"RIFF\x24\x00\x00\x00WEBPVP8 "));
        assert!(!looks_like_wav(b"RIFF\x24\x00\x00\x00AVI LIST"));
        assert!(looks_like_ogg(OGG_BYTES));
        assert!(!looks_like_ogg(b"Ogg"));
        assert!(looks_like_flac(FLAC_BYTES));
        assert!(!looks_like_flac(b"fLa"));
        // ISO-BMFF brands separate audio M4A, generic/video MP4 and QuickTime.
        assert!(looks_like_m4a(M4A_BYTES));
        // An audio-only M4A (no generic `isom` compatible brand) is not an
        // MP4; the shared fixture also lists `isom`, but sniffing checks the
        // audio brand first so it is still served as `audio/mp4`.
        let audio_only_m4a = &[
            0x00, 0x00, 0x00, 0x14, b'f', b't', b'y', b'p', b'M', b'4', b'A', b' ', 0x00, 0x00,
            0x00, 0x00, b'M', b'4', b'A', b' ',
        ];
        assert!(looks_like_m4a(audio_only_m4a));
        assert!(!looks_like_mp4(audio_only_m4a));
        assert!(looks_like_mp4(MP4_BYTES));
        assert!(!looks_like_m4a(MP4_BYTES), "isom is not M4A");
        assert!(looks_like_mov(MOV_BYTES));
        assert!(!looks_like_mp4(MOV_BYTES));
        assert!(!looks_like_m4a(MOV_BYTES));
        assert!(looks_like_mov(b"\x00\x00\x00\x14mdat\x00\x00\x00\x00"));
        assert!(!looks_like_mov(b"<html><body>hi</body></html>"));
        // A bogus ftyp box (size past EOF) never matches.
        let mut bogus = MP4_BYTES.to_vec();
        bogus[0..4].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
        assert!(!looks_like_mp4(&bogus));
        assert!(!looks_like_m4a(&bogus));
        // EBML and PDF headers.
        assert!(looks_like_webm(WEBM_BYTES));
        assert!(!looks_like_webm(b"<html></html>"));
        assert!(looks_like_pdf(PDF_BYTES));
        assert!(!looks_like_pdf(b"%PDF"));
        assert_eq!(sniff_media_mime(M4A_BYTES), Some("audio/mp4"));
        assert_eq!(sniff_media_mime(MP4_BYTES), Some("video/mp4"));
        assert_eq!(sniff_media_mime(MOV_BYTES), Some("video/quicktime"));
        assert_eq!(sniff_media_mime(PDF_BYTES), Some("application/pdf"));
    }

    #[test]
    fn media_rejects_audio_video_pdf_extension_magic_mismatches_and_corrupt_files() {
        let root = t83_media_fixture();
        // Every cross-type rename / HTML masquerade is rejected with the
        // offending category in the error and no payload returned.
        let mismatch_cases: [(&str, &[u8], &str); 17] = [
            (
                "fake.mp3",
                b"<html><script>alert(1)</script></html>",
                "does not match its audio file type",
            ),
            (
                "png.mp3",
                &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
                "does not match its audio file type",
            ),
            (
                "html.wav",
                b"<html></html>",
                "does not match its audio file type",
            ),
            (
                "webp.wav",
                b"RIFF\x24\x00\x00\x00WEBPVP8 ",
                "does not match its audio file type",
            ),
            ("mp4.m4a", MP4_BYTES, "does not match its audio file type"),
            ("mov.m4a", MOV_BYTES, "does not match its audio file type"),
            ("mp3.ogg", MP3_ID3, "does not match its audio file type"),
            ("ogg.flac", OGG_BYTES, "does not match its audio file type"),
            (
                "fake.mp4",
                b"<html></html>",
                "does not match its video file type",
            ),
            ("m4a.mp4", M4A_BYTES, "does not match its video file type"),
            ("mov.mp4", MOV_BYTES, "does not match its video file type"),
            ("webm.mp4", WEBM_BYTES, "does not match its video file type"),
            ("mp4.webm", MP4_BYTES, "does not match its video file type"),
            ("mp3.mov", MP3_ID3, "does not match its video file type"),
            (
                "png.pdf",
                &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
                "does not match its PDF file type",
            ),
            (
                "html.pdf",
                b"<html></html>",
                "does not match its PDF file type",
            ),
            ("mp3.png", MP3_ID3, "does not match its image file type"),
        ];
        for (name, bytes, expected) in mismatch_cases {
            fs::write(root.path().join(name), bytes).expect("mismatch fixture");
            let error = read_media(root.path(), name).expect_err("mismatch rejected");
            assert!(
                error.contains(expected),
                "{name}: expected {expected:?}, got {error:?}"
            );
            assert!(!error.contains("base64"), "{name}: no payload in error");
        }
        // Truncated / corrupt containers are clean mismatches or empty errors.
        for (name, bytes) in [
            ("truncated.mp4", b"ftyp".as_slice()),
            ("short.m4a", b"\x00\x00\x00\x0cftyp".as_slice()),
            ("truncated.mp3", &[0xFF, 0xFB][..]),
            ("header.pdf", b"%PDF".as_slice()),
            ("garbage.mov", b"not a movie".as_slice()),
        ] {
            fs::write(root.path().join(name), bytes).expect("corrupt fixture");
            let error = read_media(root.path(), name).expect_err("corrupt rejected");
            assert!(
                error.contains("does not match its"),
                "{name}: expected mismatch, got {error:?}"
            );
        }
        for name in ["empty.mp3", "empty.mp4", "empty.pdf"] {
            fs::write(root.path().join(name), []).expect("empty fixture");
            let error = read_media(root.path(), name).expect_err("empty rejected");
            assert!(error.contains("is empty"), "{name}: {error}");
        }
    }

    #[test]
    fn media_audio_video_pdf_reject_over_cap_and_accept_exactly_the_cap() {
        let root = tempfile::tempdir().expect("root");
        let cases: [(&str, usize, &[u8], &str, &str); 3] = [
            (
                "big.mp3",
                MAX_AUDIO_BYTES,
                MP3_ID3,
                "audio/mpeg",
                ERR_AUDIO_TOO_LARGE,
            ),
            (
                "big.mp4",
                MAX_VIDEO_BYTES,
                MP4_BYTES,
                "video/mp4",
                ERR_VIDEO_TOO_LARGE,
            ),
            (
                "big.pdf",
                MAX_PDF_BYTES,
                PDF_BYTES,
                "application/pdf",
                ERR_PDF_TOO_LARGE,
            ),
        ];
        for (name, cap, prefix, mime, expected_error) in cases {
            let mut oversized = vec![0u8; cap + 1];
            oversized[..prefix.len()].copy_from_slice(prefix);
            fs::write(root.path().join(name), &oversized).expect("oversized");
            let error = read_media(root.path(), name).expect_err("over cap rejected");
            assert_eq!(error, expected_error, "{name}");
            drop(oversized);

            // Exactly at the cap is accepted whole (never truncated).
            let mut at_cap = vec![0u8; cap];
            at_cap[..prefix.len()].copy_from_slice(prefix);
            fs::write(root.path().join(name), &at_cap).expect("at cap");
            let media = read_media(root.path(), name).expect("at cap allowed");
            assert_eq!(media.bytes, cap as u64, "{name}");
            assert_eq!(media.mime, mime, "{name}");
            assert_eq!(
                crate::attachments::decode_base64(&media.base64)
                    .expect("valid base64")
                    .len(),
                cap,
                "{name}"
            );
            drop(at_cap);
            fs::remove_file(root.path().join(name)).expect("cleanup");
        }
        assert_eq!(
            ERR_AUDIO_TOO_LARGE,
            "File is too large to preview (max 24 MiB)."
        );
        assert_eq!(
            ERR_VIDEO_TOO_LARGE,
            "File is too large to preview (max 32 MiB)."
        );
        assert_eq!(
            ERR_PDF_TOO_LARGE,
            "File is too large to preview (max 32 MiB)."
        );
    }

    #[test]
    fn media_t83_rejects_outside_missing_directory_and_symlink_escapes() {
        let root = t83_media_fixture();
        let outside = tempfile::tempdir().expect("outside");
        for (name, bytes) in [
            ("secret.mp3", MP3_ID3),
            ("secret.mp4", MP4_BYTES),
            ("secret.pdf", PDF_BYTES),
        ] {
            let outside_file = outside.path().join(name);
            fs::write(&outside_file, bytes).expect("outside fixture");
            let raw = outside_file.to_str().expect("utf8 path");
            for bad in [
                raw.to_owned(),
                format!("../outside/{name}"),
                format!("sub/../../outside/{name}"),
            ] {
                let error = read_media(root.path(), &bad).expect_err("outside rejected");
                assert!(
                    error.contains("outside the workspace"),
                    "bad {bad}: {error}"
                );
            }
            let missing = read_media(root.path(), &format!("missing-{name}")).expect_err("missing");
            assert!(missing.contains("was not found"), "{missing}");
        }
        fs::create_dir(root.path().join("folder.mp4")).expect("dir named mp4");
        let folder = read_media(root.path(), "folder.mp4").expect_err("directory rejected");
        assert!(folder.contains("folder, not a file"), "{folder}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let secret_pdf = outside.path().join("secret.pdf");
            symlink(&secret_pdf, root.path().join("escape.pdf")).expect("symlink pdf");
            let error = read_media(root.path(), "escape.pdf").expect_err("symlink escape");
            assert!(error.contains("outside the workspace"), "{error}");
            let secret_mp3 = outside.path().join("secret.mp3");
            symlink(&secret_mp3, root.path().join("escape.mp3")).expect("symlink mp3");
            let error = read_media(root.path(), "escape.mp3").expect_err("symlink escape");
            assert!(error.contains("outside the workspace"), "{error}");
            // A symlink that stays inside the workspace resolves to its
            // canonical workspace-relative target.
            symlink(root.path().join("doc.pdf"), root.path().join("alias.pdf")).expect("alias pdf");
            let alias = read_media(root.path(), "alias.pdf").expect("inside symlink allowed");
            assert_eq!(alias.path, "doc.pdf");
            assert_eq!(alias.mime, "application/pdf");
        }
    }

    #[test]
    fn stat_file_reports_size_mtime_existence_and_guards_paths() {
        let root = media_fixture();
        let before = stat_file(root.path(), "notes.txt").expect("stat notes");
        assert_eq!(before.path, "notes.txt");
        assert!(before.exists);
        assert_eq!(before.size, 10);
        assert!(before.mtime_ms > 0);
        let metadata = fs::metadata(root.path().join("notes.txt")).expect("metadata");
        let expected_mtime = metadata
            .modified()
            .expect("modified")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("epoch")
            .as_millis() as u64;
        assert_eq!(before.mtime_ms, expected_mtime, "mtime_ms matches fs");
        // `./` is normalized and resolves to the same workspace-relative path.
        let dotted = stat_file(root.path(), "./notes.txt").expect("stat dotted");
        assert_eq!(dotted.path, "notes.txt");
        assert!(dotted.exists);
        // Rewriting the file changes size; mtime never goes backwards.
        std::thread::sleep(std::time::Duration::from_millis(5));
        fs::write(root.path().join("notes.txt"), "plain text, updated!").expect("rewrite");
        let after = stat_file(root.path(), "notes.txt").expect("stat after");
        assert!(after.exists);
        assert_eq!(after.size, 20);
        assert!(after.mtime_ms >= before.mtime_ms);
        // Missing paths and non-regular paths are `exists: false`, not errors.
        let missing = stat_file(root.path(), "gone.txt").expect("missing stat");
        assert!(!missing.exists);
        assert_eq!(missing.path, "gone.txt");
        assert_eq!(missing.size, 0);
        assert_eq!(missing.mtime_ms, 0);
        fs::create_dir(root.path().join("subdir")).expect("subdir");
        let dir = stat_file(root.path(), "subdir").expect("dir stat");
        assert!(!dir.exists);
        assert_eq!(dir.path, "subdir");
        let empty = stat_file(root.path(), "   ").expect_err("blank rejected");
        assert_eq!(empty, "Choose a file to open.");
        let root_itself = stat_file(root.path(), ".").expect_err("root rejected");
        assert!(
            root_itself.contains("workspace folder itself"),
            "{root_itself}"
        );

        // Containment: absolute, traversal and outside symlinks are rejected
        // exactly like read_file/read_media.
        let outside = tempfile::tempdir().expect("outside");
        let outside_file = outside.path().join("secret.txt");
        fs::write(&outside_file, "secret").expect("outside secret");
        for bad in [
            "/etc/passwd",
            outside_file.to_str().expect("utf8 path"),
            "../outside/secret.txt",
            "src/../../outside.txt",
        ] {
            let error = stat_file(root.path(), bad).expect_err("outside rejected");
            assert!(
                error.contains("outside the workspace"),
                "bad {bad:?} → {error}"
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&outside_file, root.path().join("escape.txt")).expect("escape symlink");
            let error = stat_file(root.path(), "escape.txt").expect_err("escape rejected");
            assert!(error.contains("outside the workspace"), "{error}");
            symlink(root.path().join("notes.txt"), root.path().join("alias.txt"))
                .expect("alias symlink");
            let alias = stat_file(root.path(), "alias.txt").expect("inside symlink");
            assert!(alias.exists);
            assert_eq!(alias.path, "notes.txt");
            assert_eq!(alias.size, after.size);
            symlink(
                root.path().join("nowhere.txt"),
                root.path().join("dangling.txt"),
            )
            .expect("dangling symlink");
            let dangling = stat_file(root.path(), "dangling.txt").expect("dangling stat");
            assert!(!dangling.exists);
        }
        // A missing workspace root is a clean error (not a fake stat).
        let no_root = stat_file(&root.path().join("no-such-root"), "notes.txt")
            .expect_err("missing workspace rejected");
        assert!(
            no_root.contains("workspace folder is not available"),
            "{no_root}"
        );
    }
}
