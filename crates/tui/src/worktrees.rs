//! T37/T48 Git worktrees for the active workspace: list, create, remove and
//! the project-level worktree startup script.
//!
//! The module talks to the user's real Git repositories only through argv
//! arrays passed to `git` (never a shell), with `--` guarding positional paths.
//! Every operation is anchored on the **active workspace** — the same path the
//! runtime is serving — and the effective repository is derived with
//! `git -C <workspace> rev-parse --show-toplevel`. No arbitrary frontend path can
//! reach Git:
//!
//! * `list_worktrees` runs `git worktree list --porcelain -z` (falling back to
//!   line-oriented porcelain for older Git), strips `refs/heads/`, marks the
//!   main checkout, the active current worktree (including when the active
//!   workspace is a subdirectory of a checkout), bare/detached/locked/prunable
//!   flags, and reports the local branches available as a base.
//! * `create_worktree` validates the name with a strict slug rule
//!   (`[A-Za-z0-9][A-Za-z0-9._-]{0,63}`, no `..`, no Windows device names, no
//!   trailing `.`/`.lock`), validates the base as `HEAD` or an existing local
//!   branch, refuses existing branches/folders, and creates branch
//!   `truongcode/<name>` at `${data_dir}/worktrees/<repo-hash>/<name>` — inside
//!   the app data directory and therefore **outside** the repository (no
//!   recursive checkout). A path that would land inside the repository or
//!   behind an escaping symlink is refused. Git owns cleanup on failure.
//! * `remove_worktree` accepts only a path currently reported by
//!   `list_worktrees` for the active repository (absolute or canonicalized to
//!   one of those rows), refuses the main checkout and the active worktree,
//!   refuses locked worktrees, and never passes `--force`. An independent
//!   check protects hidden changes and ignored files before Git removes
//!   anything. Missing/prunable worktrees are
//!   pruned cleanly. The branch (`truongcode/<name>`) is intentionally kept so
//!   removal can never lose commits; delete it with Git when no longer needed.
//!
//! ## T48 — worktree startup script
//!
//! The startup script is stored **per project** under `[worktree] startup` in
//! the **primary checkout's** `opencode.toml` (parsed and written with the
//! integrations config helper, re-exported as
//! [`opencode_integrations::config::WorktreeConfig`]). `get_worktree_settings`
//! / `set_worktree_startup` read and write that file for the active
//! repository's base checkout — when the active workspace is a linked
//! worktree, the main worktree resolved from `git worktree list` is used, so a
//! linked worktree's own `opencode.toml` can never change the script. Writes
//! are atomic (temp file + rename), preserve every other key and never touch a
//! malformed `opencode.toml`; validation is ≤ 2000 characters and no control
//! characters other than newlines/tabs/CR, with a blank script clearing the
//! setting.
//!
//! After `git worktree add` succeeds, `create_worktree` runs the script **once**
//! with the user's shell (`bash -lc`, falling back to `/bin/sh -lc`; Windows
//! `cmd.exe /D /S /C`) in the new worktree, stdin closed, with argv-only
//! invocation. The child inherits the normal environment **minus provider
//! `*_API_KEY` variables** plus `TRUONGCODE_WORKTREE_PATH` /
//! `TRUONGCODE_WORKTREE_BASE` and OpenCode's `OPENCODE_WORKTREE_PATH` /
//! `OPENCODE_WORKTREE_BASE`. The combined stdout/stderr tail is capped at
//! [`WORKTREE_STARTUP_OUTPUT_MAX_BYTES`]; a 180 s timeout kills the whole
//! process group and reaps the shell. A non-zero exit, timeout or spawn
//! failure never removes the worktree (unlike OpenCode's rollback) and never
//! fails the create; the outcome is returned as [`WorktreeStartupResult`].
//!
//! No network and no writes outside the app data directory, normal Git
//! worktree metadata and the target project's `opencode.toml`.

mod agent;
pub use agent::WorktreeAccess;
mod removal;
mod reviewed;
pub(crate) use reviewed::browse::{browse_project_worktrees, ProjectWorktrees};
pub use reviewed::create::{review_checkout_choices, CheckoutChoices};
pub(crate) use reviewed::data_root as checked_user_directory;
pub use reviewed::{
    review_managed_worktrees, review_worktree_create, review_worktree_move, review_worktree_remove,
    ManagedWorktree, Pin as WorkspaceDirectory, ReviewedWorktreeCreate, ReviewedWorktreeMove,
    ReviewedWorktreeRemove, ReviewedWorktrees,
};

use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use opencode_core::normalize_path;
use opencode_core::path_util::normalize_lexical;
use opencode_integrations::config::{
    apply_worktree_startup, raw_worktree_startup, validate_worktree_startup,
    worktree_config_from_table, WorktreeConfigError, WorktreeStartupError,
};
use opencode_storage::snapshots::workspace_hash;

/// Final directory name for display, retaining root paths.
pub fn project_name(path: &str) -> String {
    let raw = path.trim();
    if raw.is_empty() {
        return String::new();
    }
    let trimmed = raw.trim_end_matches(['/', '\\']);
    let bytes = trimmed.as_bytes();
    let drive_root = bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if trimmed.is_empty() || drive_root {
        return raw.to_owned();
    }
    trimmed
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| raw.to_owned())
}

/// Largest accepted worktree name (Unicode scalar values; the slug is ASCII).
pub const WORKTREE_NAME_MAX_CHARS: usize = 64;
/// Branch namespace for branches created by TruongCode.
pub const WORKTREE_BRANCH_PREFIX: &str = "truongcode";
/// Exact copy used for workspaces that are not inside a Git working tree.
pub const NOT_GIT_REPOSITORY: &str = "Not a git repository.";
/// Copy for bare repositories (they have no working tree to open).
pub const BARE_REPOSITORY: &str = "Bare Git repositories are not supported for worktrees.";
/// Copy when the app data directory would place worktrees inside the repo.
pub const REPO_LOCATION_MESSAGE: &str =
    "The worktrees folder is inside the repository. Move the app data folder outside the repository to create worktrees.";
/// Copy when a symlink makes the worktrees folder escape the app data dir.
pub const UNSAFE_LOCATION_MESSAGE: &str =
    "The worktrees folder is not safe to use. Check the app data folder and try again.";
/// T48: default timeout for one worktree startup script run (3 minutes).
pub const WORKTREE_STARTUP_TIMEOUT: Duration = Duration::from_secs(180);
/// T48: how much combined stdout/stderr tail is kept for one startup run.
pub const WORKTREE_STARTUP_OUTPUT_MAX_BYTES: usize = 64 * 1024;
/// Grace period for pipe readers to drain after the shell exits or is killed.
const STARTUP_READER_GRACE: Duration = Duration::from_millis(500);
/// Unix reader poll interval so the stop flag is observed promptly.
#[cfg(unix)]
const STARTUP_READER_POLL_MS: libc::c_int = 50;
/// Maximum bounded reads a Unix reader does after the stop flag is set.
#[cfg(unix)]
const STARTUP_FINAL_DRAIN_READS: usize = 64;

/// Environment variables that would redirect Git away from the `-C` directory.
const GIT_ENV_SCRUB: [&str; 14] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_EXEC_PATH",
    "GIT_EXTERNAL_DIFF",
    "GIT_ATTR_SOURCE",
];

/// One worktree row reported to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    /// Final path component (for example `main` or `fix-login`).
    pub name: String,
    /// Canonical absolute path with `/` separators.
    pub path: String,
    /// Short branch name (`main`, `truongcode/fix-login`), `None` when detached.
    pub branch: Option<String>,
    /// Full HEAD commit id, when Git reported one.
    pub head: Option<String>,
    /// True for the repository's primary checkout (first `git worktree list` row).
    pub is_main: bool,
    /// True for the checkout containing the active workspace.
    pub is_current: bool,
    /// Detached HEAD (no branch checked out).
    pub detached: bool,
    /// Locked with `git worktree lock`; removal refuses until unlocked.
    pub locked: bool,
    /// Git reports the worktree as prunable (its folder is missing/stale).
    pub prunable: bool,
}

/// Worktree inventory for the active repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeList {
    /// Canonical path of the primary checkout; also the identity key.
    pub repo_root: String,
    /// Final path component of [`Self::repo_root`] for display.
    pub repo_name: String,
    /// App-managed parent directory for new worktrees of this repository
    /// (`${data_dir}/worktrees/<repo-hash>`), normalized with `/`.
    pub worktrees_dir: String,
    /// Sorted local branch names usable as a create base.
    pub branches: Vec<String>,
    /// Main checkout first, then the remaining worktrees in Git order.
    pub worktrees: Vec<WorktreeInfo>,
}

/// T48: outcome of the one-shot startup script run reported by
/// `create_worktree`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeStartupStatus {
    /// No non-empty, valid startup script is configured for the base repository.
    Skipped,
    /// The script ran and exited with status 0.
    Ok,
    /// The script exited non-zero, was killed by a signal, failed to spawn or
    /// could not be waited for.
    Failed,
    /// The script exceeded the startup timeout; its process group was killed.
    Timeout,
}

impl WorktreeStartupStatus {
    /// Stable wire token: `skipped`, `ok`, `failed` or `timeout`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skipped => "skipped",
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Timeout => "timeout",
        }
    }
}

/// T48: result of the one-shot startup script run after `git worktree add`.
///
/// A failure or timeout is a normal value here (never a `WorktreeError`): the
/// worktree stays created and listed, and the UI reports the outcome concisely.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeStartupResult {
    /// `skipped` when no script ran, otherwise `ok`, `failed` or `timeout`.
    pub status: WorktreeStartupStatus,
    /// Shell exit code when available (`None` when skipped, timed out, killed
    /// by a signal or when the shell could not be started).
    pub exit_code: Option<i32>,
    /// Wall time of the script run in milliseconds (`0` when skipped).
    pub duration_ms: u64,
    /// Tail of the combined stdout/stderr, capped at
    /// [`WORKTREE_STARTUP_OUTPUT_MAX_BYTES`] bytes.
    pub output: String,
    /// True when earlier output was dropped to keep the tail bounded.
    pub truncated: bool,
}

impl WorktreeStartupResult {
    /// No script was configured (or the config could not be read tolerantly).
    fn skipped() -> Self {
        Self {
            status: WorktreeStartupStatus::Skipped,
            exit_code: None,
            duration_ms: 0,
            output: String::new(),
            truncated: false,
        }
    }
}

/// T48: `create_worktree` response — the new worktree row plus the startup
/// script outcome. The T37 `worktree` object keeps its exact shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeCreateResult {
    /// The freshly created worktree row.
    pub worktree: WorktreeInfo,
    /// The one-shot startup run; failures never undo the worktree.
    pub startup: WorktreeStartupResult,
}

/// T48: project-level worktree settings for the active repository, backed by
/// the primary checkout's `opencode.toml` (`[worktree] startup`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeSettings {
    /// The stored startup script (empty when none), exactly as stored.
    pub startup: String,
    /// The project config file that stores it (main checkout's `opencode.toml`).
    pub config_path: String,
}

/// Typed failures; `Display` is the exact clean copy shown by the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeError {
    NotGitRepository,
    BareRepository,
    GitUnavailable,
    GitFailed(String),
    NameEmpty,
    NameTooLong,
    NameTraversal,
    NameInvalid,
    NameReserved,
    NameSuffix,
    InvalidBase(String),
    BranchExists(String),
    DestinationExists(String),
    UnsafeLocation(String),
    UnknownWorktree(String),
    MainWorktree,
    ActiveWorktree,
    LockedWorktree,
    WorktreeInUse,
    DirtyWorktree,
    CreateFailed(String),
    RemoveFailed(String),
    /// T48: startup script rejected by validation (length / control characters).
    StartupScript(WorktreeStartupError),
    /// T48: unreadable, malformed or unwritable project `opencode.toml`.
    ProjectConfig(String),
}

impl fmt::Display for WorktreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotGitRepository => f.write_str(NOT_GIT_REPOSITORY),
            Self::BareRepository => f.write_str(BARE_REPOSITORY),
            Self::GitUnavailable => f.write_str(
                "Git is not available on this machine. Install Git and try again.",
            ),
            Self::GitFailed(detail) => write!(f, "Could not run git: {detail}"),
            Self::NameEmpty => f.write_str("Enter a worktree name."),
            Self::NameTooLong => write!(
                f,
                "Worktree names must be {WORKTREE_NAME_MAX_CHARS} characters or fewer."
            ),
            Self::NameTraversal => f.write_str("Worktree names cannot contain '..'."),
            Self::NameInvalid => f.write_str(
                "Use letters, numbers, '.', '_' or '-' for the worktree name, starting with a letter or number.",
            ),
            Self::NameReserved => {
                f.write_str("That worktree name is reserved. Choose another name.")
            }
            Self::NameSuffix => {
                f.write_str("Worktree names cannot end with '.' or '.lock'.")
            }
            Self::InvalidBase(message) => f.write_str(message),
            Self::BranchExists(branch) => write!(
                f,
                "A branch named `{branch}` already exists. Choose a different worktree name."
            ),
            Self::DestinationExists(path) => write!(
                f,
                "A folder already exists at `{path}`. Choose a different worktree name."
            ),
            Self::UnsafeLocation(message) => f.write_str(message),
            Self::UnknownWorktree(path) => {
                write!(f, "`{path}` is not a worktree of the active repository.")
            }
            Self::MainWorktree => f.write_str("The main checkout can't be removed."),
            Self::ActiveWorktree => f.write_str(
                "The active worktree can't be removed. Open another project or worktree first.",
            ),
            Self::LockedWorktree => f.write_str(
                "This worktree is locked. Unlock it with `git worktree unlock` before removing it.",
            ),
            Self::WorktreeInUse => f.write_str(
                "This worktree is in use. Finish its turns and commands and close its terminals before removing it.",
            ),
            Self::DirtyWorktree => f.write_str(
                "Worktree has uncommitted changes. Check for ignored files, hidden changes and submodule contents before removing it.",
            ),
            Self::CreateFailed(detail) => write!(f, "Could not create the worktree: {detail}"),
            Self::RemoveFailed(detail) => write!(f, "Could not remove the worktree: {detail}"),
            Self::StartupScript(error) => error.fmt(f),
            Self::ProjectConfig(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for WorktreeError {}

/// Validate a user-supplied worktree name (trimmed before checking).
///
/// Valid names are ASCII slugs `[A-Za-z0-9][A-Za-z0-9._-]{0,63}` without `..`,
/// without trailing `.`/`.lock`, and not a reserved Windows device name. The
/// frontend mirrors these exact messages so inline validation matches the host.
pub fn validate_worktree_name(raw: &str) -> Result<(), WorktreeError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(WorktreeError::NameEmpty);
    }
    if name.chars().count() > WORKTREE_NAME_MAX_CHARS {
        return Err(WorktreeError::NameTooLong);
    }
    if name.contains("..") {
        return Err(WorktreeError::NameTraversal);
    }
    let first_ok = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric());
    let all_ok = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !first_ok || !all_ok {
        return Err(WorktreeError::NameInvalid);
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with('.') || lower.ends_with(".lock") {
        return Err(WorktreeError::NameSuffix);
    }
    if is_reserved_name(&lower) {
        return Err(WorktreeError::NameReserved);
    }
    Ok(())
}

/// Windows reserves these device stems, with or without an extension.
fn is_reserved_name(lower: &str) -> bool {
    let stem = lower.split('.').next().unwrap_or("");
    matches!(stem, "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0')
}

/// Branch created for a worktree name: `truongcode/<name>`.
pub fn worktree_branch_name(name: &str) -> String {
    format!("{WORKTREE_BRANCH_PREFIX}/{}", name.trim())
}

// Git and the session database use conventional drive/UNC roots. Converting
// a Windows verbatim path directly to forward slashes produces an invalid
// "//?/C:/" path that cannot round-trip through the worktree inventory.
fn canonical_path(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    fs::canonicalize(path).map(crate::runtime::strip_verbatim_prefix)
}

/// App-managed parent directory for a repository's new worktrees:
/// `${data_dir}/worktrees/<blake3(repo_root)>`.
pub fn worktree_base_dir(data_dir: &Path, repo_root: &Path) -> PathBuf {
    let canonical = canonical_path(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
    data_dir.join("worktrees").join(workspace_hash(&canonical))
}

/// List the worktrees of the Git repository containing `active_workspace`.
///
/// Returns [`WorktreeError::NotGitRepository`] for a plain folder and
/// [`WorktreeError::BareRepository`] for a bare repository or a linked
/// worktree whose primary repository is bare.
pub fn list_worktrees(
    active_workspace: &Path,
    data_dir: &Path,
) -> Result<WorktreeList, WorktreeError> {
    // `git rev-parse --show-toplevel` yields the checkout containing the active
    // workspace — which may itself be a linked worktree. The primary checkout
    // is always the first `git worktree list` row, so use that as the repo
    // identity (and storage key) for every linked worktree of the same repo.
    let repo = resolve_repository(active_workspace)?;
    let raw = repo.raw;
    let main_root = repo.main_root;
    let branches = local_branches(&main_root)?;
    let active =
        canonical_path(active_workspace).unwrap_or_else(|_| active_workspace.to_path_buf());
    let mut worktrees: Vec<WorktreeInfo> = raw
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let raw_path = PathBuf::from(&entry.path);
            let resolved = canonical_path(&raw_path).unwrap_or(raw_path);
            let display_path = resolve_display_path(&resolved);
            WorktreeInfo {
                name: project_name(&display_path),
                path: display_path,
                branch: entry.branch.clone(),
                head: entry.head.clone(),
                is_main: index == 0,
                is_current: false,
                detached: entry.detached,
                locked: entry.locked,
                prunable: entry.prunable,
            }
        })
        .collect();

    // The active workspace can be the checkout root or a subdirectory of one;
    // mark the deepest matching worktree. The main checkout is never marked
    // current when the active workspace lives in a linked worktree, even if
    // that linked worktree was placed below the main folder.
    let mut current: Option<(usize, usize)> = None;
    for (index, entry) in worktrees.iter().enumerate() {
        let path = Path::new(&entry.path);
        if !active.starts_with(path) {
            continue;
        }
        let depth = path.components().count();
        if current.is_none_or(|(_, best)| depth > best) {
            current = Some((index, depth));
        }
    }
    if let Some((index, _)) = current {
        worktrees[index].is_current = true;
    }

    Ok(WorktreeList {
        repo_root: resolve_display_path(&main_root),
        repo_name: project_name(&resolve_display_path(&main_root)),
        worktrees_dir: resolve_worktrees_dir(data_dir, &main_root),
        branches,
        worktrees,
    })
}

/// Create a worktree for `name` (branch `truongcode/<name>`) at the app-managed
/// worktrees directory and return its fresh [`WorktreeInfo`].
///
/// `base` is `None`/blank for the active checkout's `HEAD`, `"HEAD"`, or one of
/// the local branch names; anything else is rejected before Git runs.
///
/// T48: after the checkout exists, the base repository's project-level
/// `[worktree] startup` script (if any) is run once in the new worktree. The
/// response carries both the worktree and the startup outcome; a script
/// failure/timeout never removes the worktree or turns into an `Err`.
pub fn create_worktree(
    active_workspace: &Path,
    data_dir: &Path,
    name: &str,
    base: Option<&str>,
) -> Result<WorktreeCreateResult, WorktreeError> {
    create_worktree_with_timeout(
        active_workspace,
        data_dir,
        name,
        base,
        WORKTREE_STARTUP_TIMEOUT,
    )
}

/// T48: [`create_worktree`] with an explicit startup-script timeout (tests and
/// embedders; the app always uses [`WORKTREE_STARTUP_TIMEOUT`]).
pub fn create_worktree_with_timeout(
    active_workspace: &Path,
    data_dir: &Path,
    name: &str,
    base: Option<&str>,
    startup_timeout: Duration,
) -> Result<WorktreeCreateResult, WorktreeError> {
    add_checkout(
        active_workspace,
        data_dir,
        name,
        base,
        Some(startup_timeout),
    )
}

/// Create a clean checkout for a one-shot CLI turn. Never execute a
/// repository-provided checkout hook or project startup script here.
pub(crate) fn create_for_run(
    active_workspace: &Path,
    data_dir: &Path,
    name: &str,
) -> Result<WorktreeInfo, WorktreeError> {
    add_checkout(active_workspace, data_dir, name, None, None).map(|result| result.worktree)
}

fn add_checkout(
    active_workspace: &Path,
    data_dir: &Path,
    name: &str,
    base: Option<&str>,
    startup_timeout: Option<Duration>,
) -> Result<WorktreeCreateResult, WorktreeError> {
    let name = name.trim();
    validate_worktree_name(name)?;
    let repo = resolve_repository(active_workspace)?;
    let raw = repo.raw;
    let main_root = repo.main_root;
    let branches = local_branches(&main_root)?;
    let mut base_ref = resolve_base(base, &branches)?;
    if base_ref != "HEAD" {
        // A same-named tag must never select a different base.
        base_ref.insert_str(0, "refs/heads/");
    }
    let branch = worktree_branch_name(name);
    if branches.iter().any(|candidate| candidate == &branch) {
        return Err(WorktreeError::BranchExists(branch));
    }

    let canonical_repo = main_root.clone();
    let existing: Vec<PathBuf> = raw
        .iter()
        .map(|entry| canonical_path(&entry.path).unwrap_or_else(|_| PathBuf::from(&entry.path)))
        .collect();
    let base_dir = prepare_base_dir(data_dir, &existing)?;
    let dest = base_dir.join(name);
    // Protect a newly listed checkout through the entire startup command.
    let _directory = opencode_core::background_shells::BackgroundShells::global()
        .claim_workdir(&dest)
        .ok_or(WorktreeError::WorktreeInUse)?;

    if fs::symlink_metadata(&dest).is_ok() {
        return Err(WorktreeError::DestinationExists(resolve_display_path(
            &dest,
        )));
    }
    if dest.starts_with(&canonical_repo)
        || existing.iter().any(|worktree| dest.starts_with(worktree))
    {
        return Err(WorktreeError::UnsafeLocation(
            REPO_LOCATION_MESSAGE.to_owned(),
        ));
    }

    let active =
        canonical_path(active_workspace).unwrap_or_else(|_| active_workspace.to_path_buf());
    let mut command = git_command(&active);
    if startup_timeout.is_none() {
        // A new checkout is an explicit user request. Project setup is a
        // separate operation and must not execute implicitly in run mode.
        command.args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ]);
    }
    command
        .args(["worktree", "add", "-b"])
        .arg(&branch)
        .arg("--")
        .arg(&dest)
        .arg(&base_ref);
    let output = command.output().map_err(|error| spawn_error(&error))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        // Git cleans its own failed add. Never remove a destination here:
        // between validation and add, a concurrent creator could have won.
        if stderr.to_ascii_lowercase().contains("already exists") {
            if stderr.to_ascii_lowercase().contains("branch") {
                return Err(WorktreeError::BranchExists(branch));
            }
            return Err(WorktreeError::DestinationExists(resolve_display_path(
                &dest,
            )));
        }
        return Err(WorktreeError::CreateFailed(git_error_detail(&stderr)));
    }

    let canonical_dest = canonical_path(&dest).map_err(|error| {
        WorktreeError::CreateFailed(format!(
            "git created `{}` but it could not be resolved: {error}",
            resolve_display_path(&dest)
        ))
    })?;
    let listed = list_worktrees(active_workspace, data_dir)?;
    let dest_key = resolve_display_path(&canonical_dest);
    let worktree = listed
        .worktrees
        .into_iter()
        .find(|entry| entry.path == dest_key)
        .ok_or_else(|| {
            WorktreeError::CreateFailed(
                "git reported success but the new worktree was not listed".to_owned(),
            )
        })?;
    // T48: the worktree now exists. Run the base repository's startup script
    // once inside it; never let that outcome undo or fail the create.
    let startup = match startup_timeout {
        Some(timeout) => run_worktree_startup(&main_root, &canonical_dest, timeout),
        None => WorktreeStartupResult::skipped(),
    };
    Ok(WorktreeCreateResult { worktree, startup })
}

/// Remove one worktree of the active repository, never with `--force`.
///
/// Only a path reported by [`list_worktrees`] for the active repository is
/// accepted. The main checkout and the active worktree are refused; a locked
/// or dirty worktree is refused with its dedicated message. On success the
/// branch is kept and the refreshed [`WorktreeList`] is returned.
pub fn remove_worktree(
    active_workspace: &Path,
    data_dir: &Path,
    path: &str,
) -> Result<WorktreeList, WorktreeError> {
    remove_worktree_guarded(active_workspace, data_dir, path, |_| Ok(()))
}

/// Remove a listed checkout while holding the host's reservation. The host
/// may refuse a stale workspace, or a conflicting lifecycle operation. Its
/// returned guard and the local job reservation are both owned by the actual
/// blocking operation, including if the requesting future gets dropped.
pub fn remove_worktree_guarded<G>(
    active_workspace: &Path,
    data_dir: &Path,
    path: &str,
    reserve: impl FnOnce(&WorktreeInfo) -> Result<G, WorktreeError>,
) -> Result<WorktreeList, WorktreeError> {
    let listed = list_worktrees(active_workspace, data_dir)?;
    let entry = find_listed_worktree(&listed, path)
        .ok_or_else(|| WorktreeError::UnknownWorktree(path.trim().to_owned()))?;
    if entry.is_main {
        return Err(WorktreeError::MainWorktree);
    }
    if entry.is_current
        || canonical_path(active_workspace)
            .map_err(|_| WorktreeError::ActiveWorktree)?
            .starts_with(&entry.path)
    {
        return Err(WorktreeError::ActiveWorktree);
    }
    if entry.locked {
        return Err(WorktreeError::LockedWorktree);
    }

    // Admin commands run against the primary checkout (the first listed row).
    let admin_root = PathBuf::from(
        listed
            .worktrees
            .first()
            .map(|row| row.path.clone())
            .unwrap_or_else(|| listed.repo_root.clone()),
    );
    let _directory = opencode_core::background_shells::BackgroundShells::global()
        .reserve_worktree_removal(Path::new(&entry.path))
        .ok_or(WorktreeError::WorktreeInUse)?;
    let identity = removal::pin(&admin_root, entry)?;
    let _host = reserve(entry)?;
    let text_settings = removal::check(&admin_root, &listed, entry, path)?;
    // A reservation may take time. Verify the reviewed identity again,
    // including the branch and head, without coupling unrelated worktrees.
    let current = list_worktrees(active_workspace, data_dir)?;
    if current.repo_root != listed.repo_root
        || find_listed_worktree(&current, path) != Some(entry)
        || removal::pin(&admin_root, entry)? != identity
    {
        return Err(WorktreeError::RemoveFailed(
            "The checkout changed. Review it again.".into(),
        ));
    }
    // Windows cannot finish deleting the checkout while our comparison
    // handles still refer to it. Keep the app reservations through Git.
    drop(identity);
    let output = removal::run(
        &admin_root,
        text_settings.as_ref(),
        &["worktree", "remove", "--", &entry.path],
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let lower = stderr.to_ascii_lowercase();
        if lower.contains("contains modified or untracked files")
            || lower.contains("contains local modifications")
        {
            return Err(WorktreeError::DirtyWorktree);
        }
        if lower.contains("locked") {
            return Err(WorktreeError::LockedWorktree);
        }
        if lower.contains("main working tree") || lower.contains("is a main worktree") {
            return Err(WorktreeError::MainWorktree);
        }
        // A prunable/missing worktree may be unremovable by `worktree remove`
        // on older Git; `git worktree prune` only drops stale admin files and
        // never deletes files or branches.
        if text_settings.is_none() {
            let _ = removal::run(&admin_root, None, &["worktree", "prune"])?;
            let after = list_worktrees(active_workspace, data_dir)?;
            if !after.worktrees.iter().any(|row| row.path == entry.path) {
                return Ok(after);
            }
        }
        if lower.contains("not a working tree") || lower.contains("not a worktree") {
            return Err(WorktreeError::UnknownWorktree(entry.path.clone()));
        }
        return Err(WorktreeError::RemoveFailed(
            "Git could not safely remove this checkout.".into(),
        ));
    }

    list_worktrees(active_workspace, data_dir)
}

/// Resolved repository facts shared by list/create/settings: the primary
/// checkout root (repository identity and home of the project-level worktree
/// settings) and the raw `git worktree list` rows.
struct RepositoryContext {
    raw: Vec<RawWorktree>,
    main_root: PathBuf,
}

/// Discover the repository for `active_workspace` and resolve its primary
/// checkout from `git worktree list` (first row), distinguishing a plain
/// folder from a bare repository.
fn resolve_repository(active_workspace: &Path) -> Result<RepositoryContext, WorktreeError> {
    let current_root = discover_repository(active_workspace)?;
    let raw = read_worktrees(&current_root)?;
    if raw.is_empty() {
        return Err(WorktreeError::NotGitRepository);
    }
    if raw.iter().any(|entry| entry.bare) {
        return Err(WorktreeError::BareRepository);
    }
    let main_root = canonical_path(&raw[0].path).unwrap_or_else(|_| PathBuf::from(&raw[0].path));
    Ok(RepositoryContext { raw, main_root })
}

// ---------------------------------------------------------------------------
// T48: project-level startup script settings (`[worktree] startup`)
// ---------------------------------------------------------------------------

/// Project config file inside the **primary checkout** that stores
/// `[worktree] startup`. Linked worktrees deliberately share the base repo's
/// setting: their own checked-out `opencode.toml` can never change it.
fn project_config_path(main_root: &Path) -> PathBuf {
    main_root.join("opencode.toml")
}

/// Read the base repository's parsed `opencode.toml`. A missing file is an
/// empty table; malformed TOML is a clean error so an existing file is never
/// overwritten or destroyed.
fn read_project_config_table(path: &Path) -> Result<toml::Table, WorktreeError> {
    match fs::read_to_string(path) {
        Ok(source) => source.parse::<toml::Table>().map_err(|error| {
            WorktreeError::ProjectConfig(format!(
                "Your existing project config at `{}` could not be read: {error}. Fix or remove the file, then retry.",
                resolve_display_path(path)
            ))
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(error) => Err(WorktreeError::ProjectConfig(format!(
            "Could not read the project config at `{}`: {error}",
            resolve_display_path(path)
        ))),
    }
}

/// Write the serialized project config atomically: a temporary sibling file is
/// written and renamed over the target, so an interrupted write never leaves a
/// half-written `opencode.toml`.
fn write_project_config(path: &Path, serialized: &str) -> Result<(), WorktreeError> {
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return Err(WorktreeError::ProjectConfig(format!(
            "Could not write the project config at `{}`: the path has no parent folder.",
            resolve_display_path(path)
        )));
    };
    fs::create_dir_all(parent).map_err(|error| {
        WorktreeError::ProjectConfig(format!(
            "Could not create the project folder `{}`: {error}",
            resolve_display_path(parent)
        ))
    })?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "opencode.toml".to_owned());
    let temporary = path.with_file_name(format!(".{file_name}.tmp-{}", uuid::Uuid::new_v4()));
    let result = fs::write(&temporary, serialized).and_then(|()| fs::rename(&temporary, path));
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(WorktreeError::ProjectConfig(format!(
            "Could not write the project config at `{}`: {error}",
            resolve_display_path(path)
        )));
    }
    Ok(())
}

/// Read the project-level worktree settings for the active repository.
///
/// The base repository is discovered from `active_workspace` (the live runtime
/// workspace, never a frontend path). When the active workspace is a linked
/// worktree, the **primary checkout's** `opencode.toml` is read. A non-git
/// workspace is [`WorktreeError::NotGitRepository`]; malformed TOML is a clean
/// error; missing config / wrong shapes are tolerated (empty script).
pub fn get_worktree_settings(active_workspace: &Path) -> Result<WorktreeSettings, WorktreeError> {
    let repo = resolve_repository(active_workspace)?;
    let path = project_config_path(&repo.main_root);
    let table = read_project_config_table(&path)?;
    let startup = raw_worktree_startup(&table).unwrap_or_default();
    Ok(WorktreeSettings {
        startup,
        config_path: resolve_display_path(&path),
    })
}

/// Save (or clear) the project-level worktree startup script for the base repo.
///
/// `script` is validated first (≤ `WORKTREE_STARTUP_MAX_CHARS` (2000)
/// characters,
/// no control characters other than `\n`/`\r`/`\t`). A blank script removes
/// the key; otherwise the script is stored exactly as given under
/// `[worktree] startup` in the primary checkout's `opencode.toml`. Every other
/// key is preserved. A malformed existing `opencode.toml` is a clean error and
/// is never overwritten.
pub fn set_worktree_startup(
    active_workspace: &Path,
    script: &str,
) -> Result<WorktreeSettings, WorktreeError> {
    validate_worktree_startup(script).map_err(WorktreeError::StartupScript)?;
    let repo = resolve_repository(active_workspace)?;
    let path = project_config_path(&repo.main_root);
    let mut table = read_project_config_table(&path)?;
    apply_worktree_startup(&mut table, script).map_err(|error| match error {
        WorktreeConfigError::Startup(error) => WorktreeError::StartupScript(error),
        WorktreeConfigError::WorktreeNotTable => WorktreeError::ProjectConfig(
            "`worktree` in the project config is not a table; fix or remove it before editing the startup script."
                .to_owned(),
        ),
    })?;
    let serialized = toml::to_string_pretty(&table).map_err(|error| {
        WorktreeError::ProjectConfig(format!("Could not serialize the project config: {error}"))
    })?;
    write_project_config(&path, &serialized)?;
    let startup = if script.trim().is_empty() {
        String::new()
    } else {
        script.to_owned()
    };
    Ok(WorktreeSettings {
        startup,
        config_path: resolve_display_path(&path),
    })
}

/// Match a frontend path against the listed worktrees only. Relative paths and
/// anything that does not resolve to a reported row are rejected; a prunable
/// row is matched lexically because its folder no longer exists.
fn find_listed_worktree<'a>(listed: &'a WorktreeList, raw: &str) -> Option<&'a WorktreeInfo> {
    let raw = raw.trim();
    let candidate = Path::new(raw);
    if raw.is_empty() || !candidate.is_absolute() {
        return None;
    }
    let lexical = normalize_lexical(candidate);
    let canonical = canonical_path(candidate)
        .ok()
        .map(|resolved| normalize_lexical(&resolved));
    listed.worktrees.iter().find(|entry| {
        let listed_path = normalize_lexical(Path::new(&entry.path));
        listed_path == lexical || canonical.as_ref() == Some(&listed_path)
    })
}

/// Resolve the base branch argument (`None`/blank/`HEAD` or a local branch).
fn resolve_base(base: Option<&str>, branches: &[String]) -> Result<String, WorktreeError> {
    let raw = base.unwrap_or("").trim();
    if raw.is_empty() {
        return Ok("HEAD".to_owned());
    }
    if raw.chars().count() > 255 || raw.chars().any(char::is_control) {
        return Err(WorktreeError::InvalidBase(
            "Enter a valid local branch name, or leave the base empty to use the current HEAD."
                .to_owned(),
        ));
    }
    if raw.starts_with('-') {
        return Err(WorktreeError::InvalidBase(
            "Base branch names cannot start with '-'.".to_owned(),
        ));
    }
    if raw == "HEAD" {
        return Ok("HEAD".to_owned());
    }
    if branches.iter().any(|branch| branch == raw) {
        return Ok(raw.to_owned());
    }
    Err(WorktreeError::InvalidBase(format!(
        "Base branch `{raw}` does not exist in this repository."
    )))
}

/// Discover the repository root for `active_workspace`, distinguishing a plain
/// folder from a bare repository.
fn discover_repository(active_workspace: &Path) -> Result<PathBuf, WorktreeError> {
    let active =
        canonical_path(active_workspace).unwrap_or_else(|_| active_workspace.to_path_buf());
    let inside = git_command(&active)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .map_err(|error| spawn_error(&error))?;
    if inside.status.success() && String::from_utf8_lossy(&inside.stdout).trim() == "true" {
        let top = run_git_ok(&active, &["rev-parse", "--show-toplevel"])?;
        let top = top.trim_end_matches(['\r', '\n']);
        if top.is_empty() {
            return Err(WorktreeError::NotGitRepository);
        }
        let root = PathBuf::from(top);
        return Ok(canonical_path(&root).unwrap_or(root));
    }
    let stderr = String::from_utf8_lossy(&inside.stderr).to_string();
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("not a git repository") {
        return Err(WorktreeError::NotGitRepository);
    }
    if let Ok(bare) = run_git_ok(&active, &["rev-parse", "--is-bare-repository"]) {
        if bare.trim() == "true" {
            return Err(WorktreeError::BareRepository);
        }
    }
    if lower.contains("must be run in a work tree") {
        return Err(WorktreeError::BareRepository);
    }
    Err(WorktreeError::GitFailed(git_error_detail(&stderr)))
}

/// Parse `git worktree list --porcelain -z` output (NUL-terminated lines,
/// records separated by an empty token). Paths are raw, never quoted.
fn parse_porcelain_z(bytes: &[u8]) -> Vec<RawWorktree> {
    let mut entries = Vec::new();
    let mut current = RawWorktree::default();
    let mut has_path = false;
    for raw in bytes.split(|byte| *byte == 0) {
        if raw.is_empty() {
            if has_path {
                entries.push(std::mem::take(&mut current));
                has_path = false;
            }
            continue;
        }
        let line = String::from_utf8_lossy(raw);
        apply_porcelain_line(&mut current, &mut has_path, &line);
    }
    if has_path {
        entries.push(current);
    }
    entries
}

/// Fallback parser for line-oriented porcelain (Git before `-z` support).
/// Paths with newlines/quotes are C-quoted by Git in that mode; normal paths
/// (including spaces) are parsed as-is.
fn parse_porcelain(text: &str) -> Vec<RawWorktree> {
    let mut entries = Vec::new();
    let mut current = RawWorktree::default();
    let mut has_path = false;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            if has_path {
                entries.push(std::mem::take(&mut current));
                has_path = false;
            }
            continue;
        }
        apply_porcelain_line(&mut current, &mut has_path, line);
    }
    if has_path {
        entries.push(current);
    }
    entries
}

fn apply_porcelain_line(current: &mut RawWorktree, has_path: &mut bool, line: &str) {
    if let Some(rest) = line.strip_prefix("worktree ") {
        current.path = rest.to_owned();
        *has_path = true;
    } else if let Some(rest) = line.strip_prefix("HEAD ") {
        let head = rest.trim();
        if !head.is_empty() {
            current.head = Some(head.to_owned());
        }
    } else if let Some(rest) = line.strip_prefix("branch ") {
        let branch = rest.trim();
        current.branch = Some(
            branch
                .strip_prefix("refs/heads/")
                .unwrap_or(branch)
                .to_owned(),
        );
    } else if line == "bare" {
        current.bare = true;
    } else if line == "detached" {
        current.detached = true;
    } else if line == "locked" || line.starts_with("locked ") {
        current.locked = true;
    } else if line == "prunable" || line.starts_with("prunable ") {
        current.prunable = true;
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct RawWorktree {
    path: String,
    head: Option<String>,
    branch: Option<String>,
    bare: bool,
    detached: bool,
    locked: bool,
    prunable: bool,
}

fn read_worktrees(repo_root: &Path) -> Result<Vec<RawWorktree>, WorktreeError> {
    let output = git_command(repo_root)
        .args(["worktree", "list", "--porcelain", "-z"])
        .output()
        .map_err(|error| spawn_error(&error))?;
    if output.status.success() {
        return Ok(parse_porcelain_z(&output.stdout));
    }
    let fallback = run_git(repo_root, &["worktree", "list", "--porcelain"])?;
    if !fallback.status.success() {
        return Err(WorktreeError::GitFailed(git_error_detail(
            &String::from_utf8_lossy(&fallback.stderr),
        )));
    }
    Ok(parse_porcelain(&String::from_utf8_lossy(&fallback.stdout)))
}

fn local_branches(repo_root: &Path) -> Result<Vec<String>, WorktreeError> {
    let output = run_git_ok(
        repo_root,
        &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads"],
    )?;
    let mut branches: Vec<String> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    branches.sort();
    branches.dedup();
    Ok(branches)
}

/// Validate and prepare `${data_dir}/worktrees/<repo-hash>` containment.
///
/// * Refuses a data directory inside the repository (lexically or after
///   resolving symlinks) before writing anything to the repo.
/// * Refuses `worktrees` or the per-repo folder being a symlink that escapes
///   the canonical app data directory.
fn prepare_base_dir(data_dir: &Path, repo_roots: &[PathBuf]) -> Result<PathBuf, WorktreeError> {
    let lexical_data = normalize_lexical(data_dir);
    if repo_roots
        .iter()
        .any(|root| lexical_data.starts_with(normalize_lexical(root)))
    {
        return Err(WorktreeError::UnsafeLocation(
            REPO_LOCATION_MESSAGE.to_owned(),
        ));
    }
    fs::create_dir_all(data_dir).map_err(|error| {
        WorktreeError::UnsafeLocation(format!("{UNSAFE_LOCATION_MESSAGE} ({error})"))
    })?;
    let canonical_data = canonical_path(data_dir).map_err(|error| {
        WorktreeError::UnsafeLocation(format!("{UNSAFE_LOCATION_MESSAGE} ({error})"))
    })?;
    if repo_roots
        .iter()
        .any(|root| canonical_data.starts_with(root))
    {
        return Err(WorktreeError::UnsafeLocation(
            REPO_LOCATION_MESSAGE.to_owned(),
        ));
    }
    let worktrees_root = data_dir.join("worktrees");
    match fs::symlink_metadata(&worktrees_root) {
        Ok(_) => {
            let canonical = canonical_path(&worktrees_root)
                .map_err(|_| WorktreeError::UnsafeLocation(UNSAFE_LOCATION_MESSAGE.to_owned()))?;
            if !canonical.starts_with(&canonical_data) || !canonical.is_dir() {
                return Err(WorktreeError::UnsafeLocation(
                    UNSAFE_LOCATION_MESSAGE.to_owned(),
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(&worktrees_root).map_err(|error| {
                WorktreeError::UnsafeLocation(format!("{UNSAFE_LOCATION_MESSAGE} ({error})"))
            })?;
        }
        Err(error) => {
            return Err(WorktreeError::UnsafeLocation(format!(
                "{UNSAFE_LOCATION_MESSAGE} ({error})"
            )));
        }
    }
    let canonical_root = canonical_path(&worktrees_root).map_err(|error| {
        WorktreeError::UnsafeLocation(format!("{UNSAFE_LOCATION_MESSAGE} ({error})"))
    })?;
    if !canonical_root.starts_with(&canonical_data) {
        return Err(WorktreeError::UnsafeLocation(
            UNSAFE_LOCATION_MESSAGE.to_owned(),
        ));
    }
    let repo_identity = repo_roots
        .first()
        .ok_or_else(|| WorktreeError::UnsafeLocation(UNSAFE_LOCATION_MESSAGE.to_owned()))?;
    let base = canonical_root.join(workspace_hash(repo_identity));
    match fs::symlink_metadata(&base) {
        Ok(_) => {
            let canonical = canonical_path(&base)
                .map_err(|_| WorktreeError::UnsafeLocation(UNSAFE_LOCATION_MESSAGE.to_owned()))?;
            if !canonical.starts_with(&canonical_root) || !canonical.is_dir() {
                return Err(WorktreeError::UnsafeLocation(
                    UNSAFE_LOCATION_MESSAGE.to_owned(),
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(&base).map_err(|error| {
                WorktreeError::UnsafeLocation(format!("{UNSAFE_LOCATION_MESSAGE} ({error})"))
            })?;
        }
        Err(error) => {
            return Err(WorktreeError::UnsafeLocation(format!(
                "{UNSAFE_LOCATION_MESSAGE} ({error})"
            )));
        }
    }
    let canonical_base = canonical_path(&base).map_err(|error| {
        WorktreeError::UnsafeLocation(format!("{UNSAFE_LOCATION_MESSAGE} ({error})"))
    })?;
    if !canonical_base.starts_with(&canonical_root) {
        return Err(WorktreeError::UnsafeLocation(
            UNSAFE_LOCATION_MESSAGE.to_owned(),
        ));
    }
    Ok(canonical_base)
}

fn resolve_display_path(path: &Path) -> String {
    normalize_path(path)
}

/// Canonical display path for the app-managed worktrees folder. The data
/// directory may itself sit behind a symlink (for example `/var` →
/// `/private/var` on macOS); resolve it so the reported folder matches the
/// canonical paths that `create_worktree` actually checks out.
fn resolve_worktrees_dir(data_dir: &Path, main_root: &Path) -> String {
    let data = canonical_path(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let base = data.join("worktrees").join(workspace_hash(main_root));
    let resolved = canonical_path(&base).unwrap_or(base);
    normalize_path(&resolved)
}

fn first_nonempty_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_owned()
}

/// Short, safe detail from Git stderr: first non-empty line without the
/// `fatal:`/`error:` prefix, capped so clean UI errors never contain a dump.
fn git_error_detail(stderr: &str) -> String {
    let line = first_nonempty_line(stderr);
    let stripped = line
        .strip_prefix("fatal: ")
        .or_else(|| line.strip_prefix("error: "))
        .unwrap_or(&line);
    stripped.chars().take(200).collect()
}

/// These processes communicate via pipes and never need a console window,
/// including the timeout cleanup subprocess.
fn noninteractive_process(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    opencode_integrations::config::scrub_history_env(&mut command);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn git_command(dir: &Path) -> Command {
    let mut command = noninteractive_process("git");
    scrub_provider_env(&mut command);
    command
        .stdin(Stdio::null())
        .args(["-c", "core.longpaths=true", "-C"])
        .arg(dir);
    for key in GIT_ENV_SCRUB {
        command.env_remove(key);
    }
    command.env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn run_git(dir: &Path, args: &[&str]) -> Result<Output, WorktreeError> {
    git_command(dir)
        .args(args)
        .output()
        .map_err(|error| spawn_error(&error))
}

fn run_git_ok(dir: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let output = run_git(dir, args)?;
    if !output.status.success() {
        return Err(WorktreeError::GitFailed(git_error_detail(
            &String::from_utf8_lossy(&output.stderr),
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn spawn_error(error: &std::io::Error) -> WorktreeError {
    if error.kind() == std::io::ErrorKind::NotFound {
        WorktreeError::GitUnavailable
    } else {
        WorktreeError::GitFailed(error.to_string())
    }
}

// ---------------------------------------------------------------------------
// T48: one-shot startup script execution
// ---------------------------------------------------------------------------

/// Read the effective startup script from the base repository's project config
/// and run it once in the new worktree.
///
/// Best-effort and non-fatal: a missing/unreadable/malformed config or an
/// invalid script simply skips the script, and a spawn/exit/timeout outcome is
/// reported through the returned [`WorktreeStartupResult`] — never as an error
/// and never by removing the worktree.
fn run_worktree_startup(
    main_root: &Path,
    worktree: &Path,
    timeout: Duration,
) -> WorktreeStartupResult {
    let path = project_config_path(main_root);
    let table = match read_project_config_table(&path) {
        Ok(table) => table,
        Err(_) => return WorktreeStartupResult::skipped(),
    };
    let config = worktree_config_from_table(&table);
    let Some(script) = config.startup else {
        return WorktreeStartupResult::skipped();
    };
    let script = script.trim();
    if script.is_empty() {
        return WorktreeStartupResult::skipped();
    }
    execute_startup_script(script, worktree, main_root, timeout)
}

/// Run the user-authored startup script once inside `worktree`.
///
/// * argv only: `bash -lc <script>` (falling back to `/bin/sh -lc`) on Unix;
///   `cmd.exe /D /S /C "<script>"` on Windows (Node/OpenCode `shell: true`
///   shape) — the script is one argument, never interpolated into another
///   command;
/// * cwd is the new worktree and stdin is closed (`Stdio::null()`);
/// * the normal environment is inherited **minus provider `*_API_KEY`
///   variables**, plus `TRUONGCODE_WORKTREE_PATH` / `TRUONGCODE_WORKTREE_BASE`
///   and OpenCode's `OPENCODE_WORKTREE_PATH` / `OPENCODE_WORKTREE_BASE`;
/// * combined stdout/stderr is drained concurrently (no pipe deadlock) and only
///   the last [`WORKTREE_STARTUP_OUTPUT_MAX_BYTES`] bytes are kept;
/// * on timeout the child's process group is killed (Unix `killpg(SIGKILL)`,
///   Windows `taskkill /T /F` + `Child::kill`) and the shell is reaped.
fn execute_startup_script(
    script: &str,
    worktree: &Path,
    base: &Path,
    timeout: Duration,
) -> WorktreeStartupResult {
    let started = Instant::now();
    let mut command = startup_command(script);
    command
        .current_dir(worktree)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("TRUONGCODE_WORKTREE_PATH", worktree)
        .env("TRUONGCODE_WORKTREE_BASE", base)
        .env("OPENCODE_WORKTREE_PATH", worktree)
        .env("OPENCODE_WORKTREE_BASE", base);
    scrub_provider_env(&mut command);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own session/process group so a timeout can kill the shell *and* every
        // descendant (including children that inherited our pipes).
        command.process_group(0);
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return WorktreeStartupResult {
                status: WorktreeStartupStatus::Failed,
                exit_code: None,
                duration_ms: elapsed_ms(started),
                output: format!("Could not start the startup script: {error}\n"),
                truncated: false,
            };
        }
    };
    let process_group = process_group_of(child.id());
    let output = Arc::new(Mutex::new(TailBuffer::new(
        WORKTREE_STARTUP_OUTPUT_MAX_BYTES,
    )));
    let stop = Arc::new(AtomicBool::new(false));
    let mut readers: Vec<JoinHandle<()>> = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        readers.push(spawn_output_reader(
            stdout,
            Arc::clone(&output),
            Arc::clone(&stop),
        ));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(spawn_output_reader(
            stderr,
            Arc::clone(&output),
            Arc::clone(&stop),
        ));
    }

    let deadline = started + timeout;
    let mut timed_out = false;
    let mut wait_error: Option<String> = None;
    let mut exit: Option<ExitStatus> = None;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit = Some(status);
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_process_tree(&mut child, process_group);
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                wait_error = Some(error.to_string());
                kill_process_tree(&mut child, process_group);
                break;
            }
        }
    }
    if timed_out || wait_error.is_some() {
        // Reap the killed shell so no zombie is left behind.
        let _ = child.wait();
    }
    let duration_ms = elapsed_ms(started);
    wait_for_readers(&readers, &stop);
    let (text, truncated) = finish_output(&output);

    if let Some(error) = wait_error {
        let note = if text.is_empty() || text.ends_with('\n') {
            format!("Could not wait for the startup script: {error}\n")
        } else {
            format!("\nCould not wait for the startup script: {error}\n")
        };
        let mut bounded = TailBuffer::new(WORKTREE_STARTUP_OUTPUT_MAX_BYTES);
        bounded.push(text.as_bytes());
        bounded.push(note.as_bytes());
        let truncated = truncated || bounded.truncated;
        return WorktreeStartupResult {
            status: WorktreeStartupStatus::Failed,
            exit_code: None,
            duration_ms,
            output: decode_output_tail(&bounded.data),
            truncated,
        };
    }

    let exit_code = exit.and_then(|status| status.code());
    let (status, exit_code) = if timed_out {
        (WorktreeStartupStatus::Timeout, None)
    } else if exit_code == Some(0) {
        (WorktreeStartupStatus::Ok, Some(0))
    } else {
        (WorktreeStartupStatus::Failed, exit_code)
    };
    WorktreeStartupResult {
        status,
        exit_code,
        duration_ms,
        output: text,
        truncated,
    }
}

/// T48: the shell invocation for one startup script (argv only).
#[cfg(unix)]
fn startup_command(script: &str) -> Command {
    // OpenCode parity: `bash -lc <script>` (a login shell so the user's PATH and
    // profile exports are available). Fall back to `/bin/sh -lc` only when bash
    // is absent; `/bin/sh` exists on every Unix we target.
    let shell = if Path::new("/bin/bash").is_file() {
        "/bin/bash"
    } else {
        "/bin/sh"
    };
    let mut command = noninteractive_process(shell);
    command.arg("-lc").arg(script);
    command
}

/// T48: Windows uses `cmd.exe /D /S /C "<script>"`, mirroring Node/OpenCode's
/// `shell: true` invocation. The script is passed as a single raw argument.
#[cfg(windows)]
fn startup_command(script: &str) -> Command {
    use std::os::windows::process::CommandExt;

    let shell = std::env::var_os("COMSPEC")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| std::ffi::OsString::from("cmd.exe"));
    let mut command = noninteractive_process(shell);
    command.arg("/D").arg("/S").arg("/C");
    command.raw_arg(format!("\"{script}\""));
    command
}

/// Remove provider API-key variables from the startup script's environment.
///
/// Mirrors the `bash` tool, MCP child and terminal scrubbers: every variable
/// ending in `_API_KEY` plus the known provider key names is removed; the rest
/// of the environment (`PATH`, `HOME`, locale, ...) is inherited unchanged.
fn scrub_provider_env(command: &mut Command) {
    for (name, _value) in std::env::vars_os() {
        let text = name.to_string_lossy();
        let is_provider_key = text.ends_with("_API_KEY")
            || (cfg!(windows) && text.to_ascii_uppercase().ends_with("_API_KEY"));
        if is_provider_key {
            command.env_remove(&name);
        }
    }
}

#[cfg(unix)]
type ProcessGroup = libc::pid_t;
#[cfg(not(unix))]
type ProcessGroup = ();

#[cfg(unix)]
fn process_group_of(pid: u32) -> Option<ProcessGroup> {
    let group = libc::pid_t::try_from(pid).ok()?;
    (group > 0).then_some(group)
}

#[cfg(not(unix))]
fn process_group_of(_pid: u32) -> Option<ProcessGroup> {
    None
}

/// Kill the startup script and its descendants, then reap the shell.
#[cfg(unix)]
fn kill_process_tree(child: &mut Child, process_group: Option<ProcessGroup>) {
    if let Some(group) = process_group {
        // SAFETY: `group` is the positive process-group id created for the
        // child via `process_group(0)`; `killpg` only signals that group.
        let _ = unsafe { libc::killpg(group, libc::SIGKILL) };
    }
    let _ = child.kill();
}

/// Windows best-effort tree kill: `taskkill /T /F` walks the process tree, then
/// `Child::kill` makes sure the direct shell is gone.
#[cfg(not(unix))]
fn kill_process_tree(child: &mut Child, _process_group: Option<ProcessGroup>) {
    let _ = noninteractive_process("taskkill")
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
}

/// Bounded tail buffer: keeps only the last `limit` bytes and records whether
/// any earlier bytes were dropped.
struct TailBuffer {
    limit: usize,
    data: Vec<u8>,
    truncated: bool,
}

impl TailBuffer {
    fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            data: Vec::new(),
            truncated: false,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        if chunk.len() >= self.limit {
            let dropped_earlier = !self.data.is_empty() || chunk.len() > self.limit;
            self.data.clear();
            self.data
                .extend_from_slice(&chunk[chunk.len() - self.limit..]);
            self.truncated |= dropped_earlier;
            return;
        }
        let overflow = (self.data.len() + chunk.len()).saturating_sub(self.limit);
        if overflow > 0 {
            self.data.drain(..overflow);
            self.truncated = true;
        }
        self.data.extend_from_slice(chunk);
    }
}

/// Decode captured bytes, dropping a partial UTF-8 sequence at the tail start
/// and normalizing CRLF for display.
fn decode_output_tail(bytes: &[u8]) -> String {
    let mut start = 0;
    while start < bytes.len() && (bytes[start] & 0b1100_0000) == 0b1000_0000 {
        start += 1;
    }
    let text = String::from_utf8_lossy(&bytes[start..]);
    if text.contains("\r\n") {
        text.replace("\r\n", "\n")
    } else {
        text.into_owned()
    }
}

fn finish_output(output: &Arc<Mutex<TailBuffer>>) -> (String, bool) {
    let guard = match output.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    (decode_output_tail(&guard.data), guard.truncated)
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Wait briefly for the pipe readers to observe EOF after the shell exits or is
/// killed, then signal them to stop. The handles are never joined
/// indefinitely: a background process left behind by the script (`sleep 100 &`)
/// can keep a pipe open. The Unix reader stops at the flag after its final
/// non-blocking drain; a reader still blocked on another platform is detached.
fn wait_for_readers(readers: &[JoinHandle<()>], stop: &AtomicBool) {
    let deadline = Instant::now() + STARTUP_READER_GRACE;
    while !readers.iter().all(JoinHandle::is_finished) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    stop.store(true, Ordering::SeqCst);
    let settle = Instant::now() + Duration::from_millis(250);
    while !readers.iter().all(JoinHandle::is_finished) && Instant::now() < settle {
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(unix)]
fn spawn_output_reader<R: Read + Send + std::os::unix::io::AsRawFd + 'static>(
    mut reader: R,
    output: Arc<Mutex<TailBuffer>>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::spawn(move || read_output(&mut reader, &output, &stop))
}

#[cfg(not(unix))]
fn spawn_output_reader<R: Read + Send + 'static>(
    mut reader: R,
    output: Arc<Mutex<TailBuffer>>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::spawn(move || read_output(&mut reader, &output, &stop))
}

/// Drain one pipe into the shared tail buffer. Unix uses `poll` so the reader
/// can stop at the flag without blocking forever; other platforms use a plain
/// blocking read (the handle is detached after the grace period if a stray
/// process keeps the pipe open).
#[cfg(unix)]
fn read_output<R: Read + std::os::unix::io::AsRawFd>(
    reader: &mut R,
    output: &Arc<Mutex<TailBuffer>>,
    stop: &AtomicBool,
) {
    let fd = reader.as_raw_fd();
    let mut buffer = [0u8; 8192];
    let mut drained_after_stop = 0usize;
    loop {
        let stopping = stop.load(Ordering::Relaxed);
        let mut descriptor = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `descriptor` is a valid pollfd for the call; `fd` is owned by
        // `reader` and stays open until this function returns.
        let ready = unsafe {
            libc::poll(
                &mut descriptor,
                1,
                if stopping { 0 } else { STARTUP_READER_POLL_MS },
            )
        };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        if ready == 0 {
            if stopping {
                return;
            }
            continue;
        }
        if descriptor.revents & libc::POLLNVAL != 0 {
            return;
        }
        if descriptor.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) == 0 {
            if stopping {
                return;
            }
            continue;
        }
        match reader.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => {
                push_output(output, &buffer[..count]);
                if stopping {
                    drained_after_stop += 1;
                    // Bound the final drain: a background process that keeps
                    // writing must not hold the collector open.
                    if drained_after_stop >= STARTUP_FINAL_DRAIN_READS {
                        return;
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
}

#[cfg(not(unix))]
fn read_output<R: Read>(reader: &mut R, output: &Arc<Mutex<TailBuffer>>, stop: &AtomicBool) {
    let mut buffer = [0u8; 8192];
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        match reader.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => push_output(output, &buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
}

fn push_output(output: &Arc<Mutex<TailBuffer>>, chunk: &[u8]) {
    let mut guard = match output.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.push(chunk);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use crate::runtime::windows_shell::powershell;
    use tempfile::TempDir;

    mod create_review;
    mod removal_guards;
    mod reviewed;

    #[test]
    fn history_selector_is_removed_from_git_and_worktree_startup() {
        let root = TempDir::new().unwrap();
        for command in [git_command(root.path()), startup_command("exit 0")] {
            assert!(command.get_envs().any(|(name, value)| {
                name.eq_ignore_ascii_case("OPENCODE_RS_DB") && value.is_none()
            }));
            assert!(!command
                .get_envs()
                .any(|(name, value)| { name.eq_ignore_ascii_case("HOME") && value.is_none() }));
        }
    }

    struct Repo {
        root: TempDir,
        repo: PathBuf,
        data: PathBuf,
        active: PathBuf,
    }

    fn git(dir: &Path, args: &[&str]) -> Output {
        git_command(dir)
            .args(args)
            .output()
            .expect("spawn git in test")
    }

    fn git_ok(dir: &Path, args: &[&str]) -> String {
        let output = git(dir, args);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn git_commit(dir: &Path, message: &str) {
        git_ok(dir, &["add", "-A"]);
        git_ok(
            dir,
            &[
                "-c",
                "user.name=TC Test",
                "-c",
                "user.email=tc@example.test",
                "commit",
                "-qm",
                message,
            ],
        );
    }

    fn init_repo() -> Repo {
        let root = TempDir::new().expect("temp root");
        let repo = root.path().join("main");
        let data = root.path().join("data");
        fs::create_dir_all(&repo).expect("create repo dir");
        fs::create_dir_all(&data).expect("create data dir");
        git_ok(&repo, &["init", "-q", "-b", "main"]);
        git_ok(&repo, &["config", "core.autocrlf", "false"]);
        fs::write(repo.join("README.md"), "hello worktree\n").expect("write readme");
        git_commit(&repo, "init");
        let repo = canonical_path(&repo).expect("canonical repo");
        let data = canonical_path(&data).expect("canonical data");
        Repo {
            root,
            active: repo.clone(),
            repo,
            data,
        }
    }

    fn branches(repo: &Path) -> Vec<String> {
        git_ok(
            repo,
            &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
        )
        .lines()
        .map(str::to_owned)
        .collect()
    }

    #[test]
    fn non_git_workspace_is_a_clean_not_git_error() {
        let root = TempDir::new().expect("temp root");
        let plain = root.path().join("plain");
        let data = root.path().join("data");
        fs::create_dir_all(&plain).expect("plain dir");

        let listed = list_worktrees(&plain, &data).unwrap_err();
        assert_eq!(listed, WorktreeError::NotGitRepository);
        assert_eq!(listed.to_string(), "Not a git repository.");

        let created = create_worktree(&plain, &data, "valid-name", None).unwrap_err();
        assert_eq!(created, WorktreeError::NotGitRepository);

        let removed = remove_worktree(&plain, &data, "/tmp/whatever").unwrap_err();
        assert_eq!(removed, WorktreeError::NotGitRepository);

        assert!(
            !data.exists(),
            "a non-git workspace never creates the data dir"
        );
    }

    #[test]
    fn bare_repository_is_rejected_for_list_create_and_remove() {
        let root = TempDir::new().expect("temp root");
        let bare = root.path().join("bare.git");
        let data = root.path().join("data");
        git_ok(
            root.path(),
            &[
                "init",
                "-q",
                "--bare",
                bare.to_str().expect("bare path utf8"),
            ],
        );

        let listed = list_worktrees(&bare, &data).unwrap_err();
        assert_eq!(listed, WorktreeError::BareRepository);
        assert!(listed.to_string().contains("Bare Git repositories"));
        assert_eq!(
            create_worktree(&bare, &data, "from-bare", None).unwrap_err(),
            WorktreeError::BareRepository
        );
        assert_eq!(
            remove_worktree(&bare, &data, "/tmp/not-a-worktree").unwrap_err(),
            WorktreeError::BareRepository
        );
        assert!(!data.exists());
    }

    #[test]
    fn list_reports_the_main_checkout_as_current_with_branches() {
        let repo = init_repo();
        git_ok(&repo.repo, &["branch", "feature"]);
        let head = git_ok(&repo.repo, &["rev-parse", "HEAD"]);
        let list = list_worktrees(&repo.active, &repo.data).expect("list worktrees");

        assert_eq!(list.repo_root, normalize_path(&repo.repo));
        assert_eq!(list.repo_name, "main");
        assert_eq!(list.worktrees.len(), 1);
        let main = &list.worktrees[0];
        assert_eq!(main.name, "main");
        assert_eq!(main.path, normalize_path(&repo.repo));
        assert_eq!(main.branch.as_deref(), Some("main"));
        assert_eq!(main.head.as_deref(), Some(head.as_str()));
        assert!(main.is_main);
        assert!(main.is_current);
        assert!(!main.detached);
        assert!(!main.locked);
        assert!(!main.prunable);
        assert_eq!(list.branches, vec!["feature".to_owned(), "main".to_owned()]);
        assert_eq!(
            list.worktrees_dir,
            normalize_path(&worktree_base_dir(&repo.data, &repo.repo))
        );
        assert!(Path::new(&list.worktrees_dir).starts_with(&repo.data));
        assert!(!Path::new(&list.worktrees_dir).starts_with(&repo.repo));
    }

    #[test]
    fn deep_git_worktree_checkout_preserves_nested_files_and_cleans_up() {
        let repo = init_repo();
        let path = PathBuf::from("nested folder/".repeat(21)).join("file.txt");
        let source = repo.repo.join(&path);
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, b"deep file\n").unwrap();
        git_commit(&repo.repo, "track a file beyond MAX_PATH");

        let created = create_for_run(&repo.active, &repo.data, "deep-checkout").unwrap();
        let checkout = Path::new(&created.path);
        assert_eq!(fs::read(checkout.join(&path)).unwrap(), b"deep file\n");
        assert_eq!(git_ok(checkout, &["status", "--porcelain"]), "");
        remove_worktree(&repo.active, &repo.data, &created.path).unwrap();
        assert!(!checkout.exists());
    }

    #[test]
    fn create_makes_a_branch_and_clean_checkout_at_head_outside_the_repo() {
        let repo = init_repo();
        let head = git_ok(&repo.repo, &["rev-parse", "HEAD"]);
        let created = create_worktree(&repo.active, &repo.data, "fix-login", None)
            .expect("create worktree")
            .worktree;

        let expected_dir = worktree_base_dir(&repo.data, &repo.repo).join("fix-login");
        assert_eq!(created.name, "fix-login");
        assert_eq!(created.path, normalize_path(&expected_dir));
        assert_eq!(created.branch.as_deref(), Some("truongcode/fix-login"));
        assert_eq!(created.head.as_deref(), Some(head.as_str()));
        assert!(!created.is_main);
        assert!(!created.is_current);
        assert!(!created.detached);
        assert!(!created.locked);
        assert!(!created.prunable);

        let checkout = Path::new(&created.path);
        assert!(checkout.is_dir());
        assert!(!checkout.starts_with(&repo.repo));
        assert_eq!(
            fs::read_to_string(checkout.join("README.md")).expect("read checkout file"),
            "hello worktree\n"
        );
        assert_eq!(
            git_ok(checkout, &["symbolic-ref", "--short", "HEAD"]),
            "truongcode/fix-login"
        );
        assert_eq!(git_ok(checkout, &["status", "--porcelain"]), "");

        let list = list_worktrees(&repo.active, &repo.data).expect("list after create");
        assert_eq!(list.worktrees.len(), 2);
        assert!(list.worktrees[0].is_main);
        assert!(list.worktrees[0].is_current);
        assert!(!list.worktrees[1].is_current);
        assert_eq!(list.worktrees[1].path, created.path);
        assert!(list.branches.contains(&"truongcode/fix-login".to_owned()));
    }

    #[test]
    fn create_honours_the_requested_base_branch_and_defaults_to_current_head() {
        let repo = init_repo();
        git_ok(&repo.repo, &["branch", "feature"]);
        git_ok(&repo.repo, &["checkout", "-q", "feature"]);
        fs::write(repo.repo.join("feature.txt"), "on feature\n").expect("write feature file");
        git_commit(&repo.repo, "feature work");
        let feature_head = git_ok(&repo.repo, &["rev-parse", "HEAD"]);
        git_ok(&repo.repo, &["checkout", "-q", "main"]);
        fs::write(repo.repo.join("main-only.txt"), "on main\n").expect("write main file");
        git_commit(&repo.repo, "main work");
        let main_head = git_ok(&repo.repo, &["rev-parse", "HEAD"]);

        let from_feature =
            create_worktree(&repo.active, &repo.data, "from-feature", Some("feature"))
                .expect("create from feature")
                .worktree;
        assert_eq!(from_feature.head.as_deref(), Some(feature_head.as_str()));
        let feature_checkout = Path::new(&from_feature.path);
        assert!(feature_checkout.join("feature.txt").exists());
        assert!(!feature_checkout.join("main-only.txt").exists());

        let from_head = create_worktree(&repo.active, &repo.data, "from-head", None)
            .expect("create from HEAD")
            .worktree;
        assert_eq!(from_head.head.as_deref(), Some(main_head.as_str()));
        let head_checkout = Path::new(&from_head.path);
        assert!(head_checkout.join("main-only.txt").exists());
        assert!(!head_checkout.join("feature.txt").exists());

        let explicit = create_worktree(&repo.active, &repo.data, "from-main", Some("main"))
            .expect("from main")
            .worktree;
        assert_eq!(explicit.head.as_deref(), Some(main_head.as_str()));

        let explicit_head =
            create_worktree(&repo.active, &repo.data, "from-head-ref", Some("HEAD"))
                .expect("from explicit HEAD")
                .worktree;
        assert_eq!(explicit_head.head.as_deref(), Some(main_head.as_str()));
    }

    #[test]
    fn racing_creators_never_clean_up_the_successful_checkout() {
        let repo = init_repo();
        let start = std::sync::Barrier::new(2);
        let attempts = std::thread::scope(|scope| {
            let create = || {
                start.wait();
                create_for_run(&repo.active, &repo.data, "same")
            };
            let first = scope.spawn(create);
            let second = scope.spawn(create);
            [first.join().unwrap(), second.join().unwrap()]
        });
        let mut successes = attempts.into_iter().filter_map(Result::ok);
        let winner = successes.next().expect("a creator wins");
        assert!(successes.next().is_none());
        let path = Path::new(&winner.path);
        assert_eq!(
            fs::read_to_string(path.join("README.md")).unwrap(),
            "hello worktree\n"
        );
        assert_eq!(
            git_ok(path, &["branch", "--show-current"]),
            "truongcode/same"
        );
        assert!(git_ok(path, &["status", "--porcelain"]).is_empty());
    }

    #[test]
    fn duplicate_worktrees_and_preexisting_branches_or_folders_are_rejected() {
        let repo = init_repo();
        let first = create_worktree(&repo.active, &repo.data, "alpha", None)
            .expect("first create")
            .worktree;
        assert_eq!(first.name, "alpha");

        let duplicate = create_worktree(&repo.active, &repo.data, "alpha", None).unwrap_err();
        assert_eq!(
            duplicate,
            WorktreeError::BranchExists("truongcode/alpha".to_owned())
        );
        assert!(duplicate.to_string().contains("already exists"));
        assert_eq!(
            list_worktrees(&repo.active, &repo.data)
                .expect("list")
                .worktrees
                .len(),
            2,
            "duplicate attempt must not add a second row"
        );

        git_ok(&repo.repo, &["branch", "truongcode/taken"]);
        let taken = create_worktree(&repo.active, &repo.data, "taken", None).unwrap_err();
        assert_eq!(
            taken,
            WorktreeError::BranchExists("truongcode/taken".to_owned())
        );

        let occupied_dir = worktree_base_dir(&repo.data, &repo.repo).join("occupied");
        fs::create_dir_all(&occupied_dir).expect("create occupied dir");
        let occupied = create_worktree(&repo.active, &repo.data, "occupied", None).unwrap_err();
        assert!(matches!(occupied, WorktreeError::DestinationExists(_)));
        assert!(occupied.to_string().contains("already exists"));
        assert!(
            !branches(&repo.repo).contains(&"truongcode/occupied".to_owned()),
            "destination collision must happen before a branch is created"
        );
        assert!(
            occupied_dir.is_dir(),
            "preexisting folder must not be removed"
        );
    }

    #[test]
    fn invalid_names_are_rejected_before_any_git_write_or_shell_injection() {
        let repo = init_repo();
        let before_branches = branches(&repo.repo);
        let long = "a".repeat(WORKTREE_NAME_MAX_CHARS + 1);
        let cases: Vec<(&str, WorktreeError)> = vec![
            ("", WorktreeError::NameEmpty),
            ("   ", WorktreeError::NameEmpty),
            (long.as_str(), WorktreeError::NameTooLong),
            ("..", WorktreeError::NameTraversal),
            ("foo..bar", WorktreeError::NameTraversal),
            ("foo/bar", WorktreeError::NameInvalid),
            ("foo bar", WorktreeError::NameInvalid),
            ("-lead", WorktreeError::NameInvalid),
            (".hidden", WorktreeError::NameInvalid),
            ("a\\b", WorktreeError::NameInvalid),
            ("foo;rm -rf", WorktreeError::NameInvalid),
            ("$(touch pwned)", WorktreeError::NameInvalid),
            ("`id`", WorktreeError::NameInvalid),
            ("foo\nbar", WorktreeError::NameInvalid),
            ("con", WorktreeError::NameReserved),
            ("NUL", WorktreeError::NameReserved),
            ("com1", WorktreeError::NameReserved),
            ("lpt9", WorktreeError::NameReserved),
            ("con.txt", WorktreeError::NameReserved),
            ("foo.", WorktreeError::NameSuffix),
            ("foo.lock", WorktreeError::NameSuffix),
            ("foo.LOCK", WorktreeError::NameSuffix),
        ];
        for (name, expected) in cases {
            let error = create_worktree(&repo.active, &repo.data, name, None)
                .expect_err("invalid name must be rejected");
            assert_eq!(error, expected, "unexpected error for name `{name}`");
        }
        assert_eq!(branches(&repo.repo), before_branches);
        assert!(!repo.data.join("worktrees").exists());
        assert!(!repo.repo.join("pwned").exists());
        assert!(!repo.root.path().join("pwned").exists());

        // Surrounding whitespace is trimmed; 64 chars is the exact upper bound.
        let trimmed = create_worktree(&repo.active, &repo.data, "  spaced-ok  ", None)
            .expect("trimmed valid name")
            .worktree;
        assert_eq!(trimmed.name, "spaced-ok");
        let max_name = "b".repeat(WORKTREE_NAME_MAX_CHARS);
        let max = create_worktree(&repo.active, &repo.data, &max_name, None)
            .expect("64-char name is valid")
            .worktree;
        assert_eq!(max.name, max_name);
    }

    #[test]
    fn invalid_base_branches_are_rejected_before_git_creates_anything() {
        let repo = init_repo();
        let before_branches = branches(&repo.repo);
        let cases: Vec<(&str, &str)> = vec![
            ("-b", "cannot start with '-'"),
            ("--force", "cannot start with '-'"),
            ("does-not-exist", "does not exist"),
            ("HEAD~1", "does not exist"),
            ("refs/heads/main", "does not exist"),
            ("main; touch pwned", "does not exist"),
            ("main\nx", "valid local branch"),
        ];
        for (base, needle) in cases {
            let error = create_worktree(&repo.active, &repo.data, "base-check", Some(base))
                .expect_err("invalid base must be rejected");
            assert!(
                matches!(error, WorktreeError::InvalidBase(_)),
                "unexpected error for base `{base}`: {error:?}"
            );
            assert!(
                error.to_string().contains(needle),
                "unexpected copy for base `{base}`: {error}"
            );
        }
        assert_eq!(branches(&repo.repo), before_branches);
        assert!(!repo.data.join("worktrees").exists());
        assert!(!repo.repo.join("pwned").exists());

        let created = create_worktree(&repo.active, &repo.data, "base-check", Some("HEAD"))
            .expect("HEAD is an accepted base")
            .worktree;
        assert_eq!(created.branch.as_deref(), Some("truongcode/base-check"));
    }

    #[test]
    fn remove_refuses_main_active_unknown_and_arbitrary_paths() {
        let repo = init_repo();
        let created = create_worktree(&repo.active, &repo.data, "alpha", None)
            .expect("create")
            .worktree;
        let checkout = PathBuf::from(&created.path);
        let main_path = normalize_path(&repo.repo);
        let outside = repo.root.path().join("outside");
        fs::create_dir_all(&outside).expect("outside dir");
        let outside_path = normalize_path(&outside);
        let sneaky = repo.data.join("sneaky");
        fs::create_dir_all(&sneaky).expect("sneaky dir");
        let sneaky_path = normalize_path(&sneaky);

        assert_eq!(
            remove_worktree(&repo.active, &repo.data, &main_path).unwrap_err(),
            WorktreeError::MainWorktree
        );
        for target in [
            "",
            "alpha",
            "../outside",
            outside_path.as_str(),
            sneaky_path.as_str(),
            "/definitely/not/a/worktree",
        ] {
            let error = remove_worktree(&repo.active, &repo.data, target)
                .expect_err("only listed worktrees may be removed");
            assert!(
                matches!(error, WorktreeError::UnknownWorktree(_)),
                "target `{target}` gave {error:?}"
            );
        }
        assert!(outside.is_dir(), "arbitrary folder must be untouched");
        assert!(sneaky.is_dir(), "folder under data dir must be untouched");

        // The active worktree (opened as the workspace) cannot be removed.
        assert_eq!(
            remove_worktree(&checkout, &repo.data, &created.path).unwrap_err(),
            WorktreeError::ActiveWorktree
        );
        assert_eq!(
            remove_worktree(&checkout, &repo.data, &main_path).unwrap_err(),
            WorktreeError::MainWorktree
        );
        assert!(checkout.is_dir());

        // From the main checkout it is removable; the branch is kept.
        let after = remove_worktree(&repo.active, &repo.data, &created.path).expect("remove");
        assert_eq!(after.worktrees.len(), 1);
        assert!(after.worktrees[0].is_main);
        assert!(after.worktrees[0].is_current);
        assert!(!checkout.exists());
        assert!(
            branches(&repo.repo).contains(&"truongcode/alpha".to_owned()),
            "removing a worktree keeps its branch"
        );
        assert!(matches!(
            remove_worktree(&repo.active, &repo.data, &created.path).unwrap_err(),
            WorktreeError::UnknownWorktree(_)
        ));
    }

    #[test]
    fn remove_refuses_dirty_and_locked_worktrees_then_succeeds_when_clean() {
        let repo = init_repo();
        let created = create_worktree(&repo.active, &repo.data, "dirty", None)
            .expect("create")
            .worktree;
        let checkout = PathBuf::from(&created.path);

        fs::write(checkout.join("untracked.txt"), "new\n").expect("write untracked");
        let untracked = remove_worktree(&repo.active, &repo.data, &created.path).unwrap_err();
        assert_eq!(untracked, WorktreeError::DirtyWorktree);
        assert!(untracked
            .to_string()
            .starts_with("Worktree has uncommitted changes."));
        assert!(checkout.join("untracked.txt").exists());
        assert!(checkout.is_dir());
        fs::remove_file(checkout.join("untracked.txt")).expect("remove untracked");

        fs::write(checkout.join("README.md"), "modified in worktree\n").expect("modify readme");
        let modified = remove_worktree(&repo.active, &repo.data, &created.path).unwrap_err();
        assert_eq!(modified, WorktreeError::DirtyWorktree);
        assert!(
            checkout.join("README.md").exists(),
            "dirty work is never deleted"
        );
        git_ok(&checkout, &["checkout", "--", "README.md"]);

        git_ok(&repo.repo, &["worktree", "lock", &created.path]);
        let listed = list_worktrees(&repo.active, &repo.data).expect("list locked");
        assert!(listed
            .worktrees
            .iter()
            .find(|row| row.path == created.path)
            .is_some_and(|row| row.locked));
        let locked = remove_worktree(&repo.active, &repo.data, &created.path).unwrap_err();
        assert_eq!(locked, WorktreeError::LockedWorktree);
        assert!(locked.to_string().contains("locked"));
        assert!(checkout.is_dir(), "locked worktree must stay on disk");

        git_ok(&repo.repo, &["worktree", "unlock", &created.path]);
        let after = remove_worktree(&repo.active, &repo.data, &created.path).expect("remove clean");
        assert_eq!(after.worktrees.len(), 1);
        assert!(!checkout.exists());
    }

    #[test]
    fn remove_handles_a_missing_prunable_worktree() {
        let repo = init_repo();
        let created = create_worktree(&repo.active, &repo.data, "gone", None)
            .expect("create")
            .worktree;
        fs::remove_dir_all(&created.path).expect("delete worktree folder externally");

        let listed = list_worktrees(&repo.active, &repo.data).expect("list prunable");
        let gone = listed
            .worktrees
            .iter()
            .find(|row| row.name == "gone")
            .expect("prunable row still listed");
        assert!(gone.prunable);

        let after = remove_worktree(&repo.active, &repo.data, &created.path)
            .expect("missing worktree is pruned cleanly");
        assert_eq!(after.worktrees.len(), 1);
        assert!(after.worktrees[0].is_main);
        assert!(
            branches(&repo.repo).contains(&"truongcode/gone".to_owned()),
            "pruning keeps the branch"
        );
    }

    #[test]
    fn linked_worktree_is_current_uses_the_same_repo_and_creates_from_its_own_head() {
        let repo = init_repo();
        let first = create_worktree(&repo.active, &repo.data, "first", None)
            .expect("first")
            .worktree;
        let linked = PathBuf::from(&first.path);
        let main_path = normalize_path(&repo.repo);

        let listed = list_worktrees(&linked, &repo.data).expect("list from linked");
        assert_eq!(listed.repo_root, main_path);
        assert_eq!(listed.worktrees.len(), 2);
        let current: Vec<&WorktreeInfo> = listed
            .worktrees
            .iter()
            .filter(|row| row.is_current)
            .collect();
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].path, first.path);
        assert!(!current[0].is_main);
        assert!(listed.worktrees[0].is_main);
        assert!(!listed.worktrees[0].is_current);

        // A commit made only in the linked worktree is the base for a child
        // worktree created while that linked worktree is the active workspace.
        fs::write(linked.join("linked-only.txt"), "linked\n").expect("write linked-only");
        git_commit(&linked, "linked work");
        let second = create_worktree(&linked, &repo.data, "second", None)
            .expect("second from linked")
            .worktree;
        assert!(Path::new(&second.path).join("linked-only.txt").exists());
        assert!(!repo.repo.join("linked-only.txt").exists());
        assert_eq!(
            second.path,
            normalize_path(&worktree_base_dir(&repo.data, &repo.repo).join("second"))
        );
        assert_eq!(
            list_worktrees(&linked, &repo.data)
                .expect("list three")
                .worktrees
                .len(),
            3
        );

        assert_eq!(
            remove_worktree(&linked, &repo.data, &main_path).unwrap_err(),
            WorktreeError::MainWorktree
        );
        assert_eq!(
            remove_worktree(&linked, &repo.data, &first.path).unwrap_err(),
            WorktreeError::ActiveWorktree
        );
        let after = remove_worktree(&linked, &repo.data, &second.path).expect("remove sibling");
        assert_eq!(after.worktrees.len(), 2);
        assert!(Path::new(&first.path).is_dir());
    }

    #[test]
    fn subdirectory_workspace_marks_its_containing_worktree_current() {
        let repo = init_repo();
        let subdir = repo.repo.join("src");
        fs::create_dir_all(&subdir).expect("subdir");
        let listed = list_worktrees(&subdir, &repo.data).expect("list from subdir");
        assert_eq!(listed.worktrees.len(), 1);
        assert!(listed.worktrees[0].is_main);
        assert!(listed.worktrees[0].is_current);

        let created = create_worktree(&subdir, &repo.data, "from-subdir", None)
            .expect("create from subdir")
            .worktree;
        assert!(Path::new(&created.path).join("README.md").exists());
    }

    #[test]
    fn worktrees_directory_inside_the_repo_or_behind_an_escaping_symlink_is_refused() {
        // Data directory inside the repository: refused before any write.
        let repo = init_repo();
        let inside_data = repo.repo.join("app-data");
        let error = create_worktree(&repo.active, &inside_data, "oops", None).unwrap_err();
        assert!(matches!(error, WorktreeError::UnsafeLocation(_)));
        assert!(error.to_string().contains("inside the repository"));
        assert!(
            !inside_data.exists(),
            "no data folder is created inside the repo"
        );
        assert!(!branches(&repo.repo).contains(&"truongcode/oops".to_owned()));

        // A `worktrees` symlink pointing outside the app data directory.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let repo = init_repo();
            let escaped = repo.root.path().join("escaped-worktrees");
            fs::create_dir_all(&escaped).expect("escaped dir");
            symlink(&escaped, repo.data.join("worktrees")).expect("symlink worktrees");

            let error = create_worktree(&repo.active, &repo.data, "escape", None).unwrap_err();
            assert!(matches!(error, WorktreeError::UnsafeLocation(_)));
            assert!(error.to_string().contains("not safe"));
            assert!(!escaped.join(workspace_hash(&repo.repo)).exists());
            assert!(!branches(&repo.repo).contains(&"truongcode/escape".to_owned()));
        }
    }

    #[test]
    fn porcelain_parsers_handle_main_linked_detached_locked_prunable_and_spaces() {
        let z = b"worktree /work/main repo\0HEAD 0123456789abcdef\0branch refs/heads/main\0\0\
worktree /work/linked\0HEAD abcdef0123456789\0branch refs/heads/truongcode/fix-login\0locked reason text\0\0\
worktree /work/detached\0HEAD fedcba9876543210\0detached\0\0\
worktree /work/gone\0HEAD 1111111111111111\0branch refs/heads/truongcode/gone\0prunable gitdir file points to non-existent location\0\0";
        let parsed = parse_porcelain_z(z);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].path, "/work/main repo");
        assert_eq!(parsed[0].branch.as_deref(), Some("main"));
        assert!(!parsed[0].bare && !parsed[0].detached && !parsed[0].locked && !parsed[0].prunable);
        assert_eq!(parsed[1].path, "/work/linked");
        assert_eq!(parsed[1].branch.as_deref(), Some("truongcode/fix-login"));
        assert!(parsed[1].locked);
        assert!(parsed[2].detached);
        assert_eq!(parsed[2].branch, None);
        assert_eq!(parsed[2].head.as_deref(), Some("fedcba9876543210"));
        assert!(parsed[3].prunable);
        assert_eq!(parsed[3].branch.as_deref(), Some("truongcode/gone"));

        let plain = "worktree /work/bare.git\nbare\n\nworktree /work/simple\nHEAD 1234567890abcdef\nbranch refs/heads/main\n";
        let parsed = parse_porcelain(plain);
        assert_eq!(parsed.len(), 2);
        assert!(parsed[0].bare);
        assert_eq!(parsed[1].branch.as_deref(), Some("main"));
        assert_eq!(parsed[1].head.as_deref(), Some("1234567890abcdef"));
    }

    #[test]
    fn name_and_base_helpers_match_the_documented_rules() {
        assert_eq!(worktree_branch_name(" fix-login "), "truongcode/fix-login");
        for valid in ["a", "A1", "fix-login", "feat_2.0", "x-y_z.9"] {
            assert_eq!(validate_worktree_name(valid), Ok(()), "valid: {valid}");
        }
        assert_eq!(validate_worktree_name(""), Err(WorktreeError::NameEmpty));
        assert_eq!(validate_worktree_name("a".repeat(64).as_str()), Ok(()));
        assert_eq!(
            validate_worktree_name("a".repeat(65).as_str()),
            Err(WorktreeError::NameTooLong)
        );
        assert_eq!(
            validate_worktree_name("a..b"),
            Err(WorktreeError::NameTraversal)
        );
        assert_eq!(
            validate_worktree_name("a;b"),
            Err(WorktreeError::NameInvalid)
        );
        assert_eq!(
            validate_worktree_name("com1"),
            Err(WorktreeError::NameReserved)
        );
        assert_eq!(
            validate_worktree_name("name.lock"),
            Err(WorktreeError::NameSuffix)
        );

        let branches = vec!["main".to_owned(), "feature".to_owned()];
        assert_eq!(resolve_base(None, &branches), Ok("HEAD".to_owned()));
        assert_eq!(resolve_base(Some("  "), &branches), Ok("HEAD".to_owned()));
        assert_eq!(resolve_base(Some("HEAD"), &branches), Ok("HEAD".to_owned()));
        assert_eq!(
            resolve_base(Some("feature"), &branches),
            Ok("feature".to_owned())
        );
        assert!(matches!(
            resolve_base(Some("nope"), &branches),
            Err(WorktreeError::InvalidBase(_))
        ));
        assert!(matches!(
            resolve_base(Some("--upload-pack=x"), &branches),
            Err(WorktreeError::InvalidBase(_))
        ));
    }

    // -----------------------------------------------------------------------
    // T48: project-level startup script settings + one-shot execution
    // -----------------------------------------------------------------------

    fn read_trimmed(path: &Path) -> String {
        fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
            .trim()
            .to_owned()
    }

    fn parse_config(repo: &Path) -> toml::Table {
        fs::read_to_string(repo.join("opencode.toml"))
            .expect("read opencode.toml")
            .parse::<toml::Table>()
            .expect("opencode.toml is valid TOML")
    }

    #[cfg(unix)]
    fn wait_for_pid_exit(pid: i32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            // A zombie is already dead for our purposes (launchd/init reaps it).
            let stat = Command::new("ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .ok()
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned());
            if let Some(stat) = stat {
                if stat.is_empty() || stat.starts_with('Z') {
                    return true;
                }
            }
            // SAFETY: signal 0 only probes whether the PID exists.
            let alive = unsafe { libc::kill(pid, 0) } == 0
                || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
            if !alive {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn startup_settings_load_save_validate_and_clear_preserving_other_keys() {
        let repo = init_repo();
        assert_eq!(
            opencode_integrations::config::WORKTREE_STARTUP_MAX_CHARS,
            2000,
            "frontend mirrors the 2000-character limit"
        );
        assert_eq!(WORKTREE_STARTUP_OUTPUT_MAX_BYTES, 64 * 1024);
        assert_eq!(WORKTREE_STARTUP_TIMEOUT, Duration::from_secs(180));
        let config_path = repo.repo.join("opencode.toml");

        // Missing opencode.toml: a tolerant empty script and the base config path.
        let empty = get_worktree_settings(&repo.active).expect("get settings, no config");
        assert_eq!(empty.startup, "");
        assert_eq!(empty.config_path, normalize_path(&config_path));

        // Save into a missing file: creates [worktree] startup only, atomically.
        let saved = set_worktree_startup(&repo.active, "npm ci\nnpm run build")
            .expect("save startup into a new config");
        assert_eq!(saved.startup, "npm ci\nnpm run build");
        assert_eq!(saved.config_path, normalize_path(&config_path));
        assert_eq!(
            parse_config(&repo.repo)
                .get("worktree")
                .and_then(toml::Value::as_table)
                .and_then(|worktree| worktree.get("startup"))
                .and_then(toml::Value::as_str),
            Some("npm ci\nnpm run build")
        );
        assert_eq!(
            get_worktree_settings(&repo.active)
                .expect("get saved")
                .startup,
            "npm ci\nnpm run build"
        );
        let leftovers: Vec<String> = fs::read_dir(&repo.repo)
            .expect("read repo dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".tmp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "atomic write leaves no temp files: {leftovers:?}"
        );

        // Preserve every other project key (including unknown worktree siblings).
        fs::write(
            &config_path,
            "default_model = \"m\"\n\n[permissions]\nread = \"allow\"\n\n[worktree]\nkeep = \"yes\"\n\n[agents.build]\nmodel = \"m\"\n\n[unknown]\nvalue = 1\n",
        )
        .expect("write rich project config");
        let settings = set_worktree_startup(&repo.active, "pnpm install")
            .expect("save startup into existing config");
        assert_eq!(settings.startup, "pnpm install");
        let parsed = parse_config(&repo.repo);
        assert_eq!(
            parsed.get("default_model").and_then(toml::Value::as_str),
            Some("m")
        );
        assert_eq!(
            parsed
                .get("permissions")
                .and_then(toml::Value::as_table)
                .and_then(|permissions| permissions.get("read"))
                .and_then(toml::Value::as_str),
            Some("allow")
        );
        assert_eq!(
            parsed
                .get("agents")
                .and_then(toml::Value::as_table)
                .and_then(|agents| agents.get("build"))
                .and_then(toml::Value::as_table)
                .and_then(|build| build.get("model"))
                .and_then(toml::Value::as_str),
            Some("m")
        );
        assert_eq!(
            parsed
                .get("unknown")
                .and_then(toml::Value::as_table)
                .and_then(|unknown| unknown.get("value"))
                .and_then(toml::Value::as_integer),
            Some(1)
        );
        assert_eq!(
            parsed
                .get("worktree")
                .and_then(toml::Value::as_table)
                .and_then(|worktree| worktree.get("keep"))
                .and_then(toml::Value::as_str),
            Some("yes")
        );

        // Validation: too long / control characters are clean errors and the
        // file is never rewritten (exact bytes preserved).
        let before = fs::read_to_string(&config_path).expect("read before invalid");
        let too_long = "x".repeat(2001);
        let error = set_worktree_startup(&repo.active, &too_long).unwrap_err();
        assert!(matches!(
            error,
            WorktreeError::StartupScript(
                opencode_integrations::config::WorktreeStartupError::TooLong
            )
        ));
        assert_eq!(
            error.to_string(),
            "Startup scripts must be 2000 characters or fewer."
        );
        let control = set_worktree_startup(&repo.active, "echo\u{7}bad").unwrap_err();
        assert_eq!(
            control.to_string(),
            "Startup scripts cannot contain control characters other than newlines and tabs."
        );
        assert_eq!(
            fs::read_to_string(&config_path).expect("read after invalid"),
            before
        );

        // A 2000-character script is accepted.
        let max = "y".repeat(2000);
        assert_eq!(
            set_worktree_startup(&repo.active, &max)
                .expect("2000 chars is accepted")
                .startup,
            max
        );

        // A blank script clears only startup; the sibling key stays.
        let cleared = set_worktree_startup(&repo.active, "  \n\t ").expect("clear startup");
        assert_eq!(cleared.startup, "");
        let parsed = parse_config(&repo.repo);
        assert_eq!(
            parsed
                .get("worktree")
                .and_then(toml::Value::as_table)
                .and_then(|worktree| worktree.get("startup")),
            None
        );
        assert_eq!(
            parsed
                .get("worktree")
                .and_then(toml::Value::as_table)
                .and_then(|worktree| worktree.get("keep"))
                .and_then(toml::Value::as_str),
            Some("yes")
        );
        assert_eq!(
            get_worktree_settings(&repo.active)
                .expect("get cleared")
                .startup,
            ""
        );

        // Clearing the only startup removes the empty [worktree] table.
        let fresh = init_repo();
        set_worktree_startup(&fresh.active, "npm install").expect("save fresh");
        set_worktree_startup(&fresh.active, "").expect("clear fresh");
        assert!(parse_config(&fresh.repo).get("worktree").is_none());

        // Non-git workspace: the same clean error as the other worktree commands.
        let plain_root = TempDir::new().expect("plain root");
        let plain = plain_root.path().join("plain");
        fs::create_dir_all(&plain).expect("plain dir");
        assert_eq!(
            get_worktree_settings(&plain).unwrap_err(),
            WorktreeError::NotGitRepository
        );
        assert_eq!(
            set_worktree_startup(&plain, "npm install").unwrap_err(),
            WorktreeError::NotGitRepository
        );
    }

    #[test]
    fn startup_settings_refuse_malformed_or_non_table_config_without_overwriting() {
        let repo = init_repo();
        let config_path = repo.repo.join("opencode.toml");

        let malformed = "default_model = [not valid\n";
        fs::write(&config_path, malformed).expect("write malformed config");
        let read_error = get_worktree_settings(&repo.active).unwrap_err();
        assert!(matches!(read_error, WorktreeError::ProjectConfig(_)));
        assert!(
            read_error.to_string().contains("could not be read"),
            "{read_error}"
        );
        let write_error = set_worktree_startup(&repo.active, "npm install").unwrap_err();
        assert!(matches!(write_error, WorktreeError::ProjectConfig(_)));
        assert_eq!(
            fs::read_to_string(&config_path).expect("malformed file intact"),
            malformed,
            "a malformed opencode.toml must never be overwritten"
        );

        // Non-table worktree: tolerant read (no script), clean refusal to write.
        let conflict = "worktree = \"oops\"\ndefault_model = \"m\"\n";
        fs::write(&config_path, conflict).expect("write conflict config");
        assert_eq!(
            get_worktree_settings(&repo.active)
                .expect("tolerant read")
                .startup,
            ""
        );
        let conflict_error = set_worktree_startup(&repo.active, "npm install").unwrap_err();
        assert!(matches!(conflict_error, WorktreeError::ProjectConfig(_)));
        assert!(
            conflict_error.to_string().contains("not a table"),
            "{conflict_error}"
        );
        assert_eq!(
            set_worktree_startup(&repo.active, "")
                .unwrap_err()
                .to_string(),
            conflict_error.to_string()
        );
        assert_eq!(
            fs::read_to_string(&config_path).expect("conflict file intact"),
            conflict
        );
    }

    #[test]
    fn linked_worktrees_read_and_write_the_base_repo_project_config() {
        let repo = init_repo();
        let first =
            create_worktree(&repo.active, &repo.data, "first", None).expect("create linked");
        assert_eq!(first.startup.status, WorktreeStartupStatus::Skipped);
        let linked = PathBuf::from(&first.worktree.path);

        // A linked worktree's own opencode.toml is ignored by settings and create.
        fs::write(
            linked.join("opencode.toml"),
            "[worktree]\nstartup = \"echo linked > linked-run.txt\"\n",
        )
        .expect("write linked config");
        assert_eq!(
            get_worktree_settings(&linked)
                .expect("settings from linked")
                .startup,
            "",
            "linked worktree config does not define the base repo startup script"
        );

        // Saving from the linked worktree writes the primary checkout's file.
        #[cfg(unix)]
        let startup = "echo base > \"$TRUONGCODE_WORKTREE_PATH/base-run.txt\"";
        #[cfg(windows)]
        let startup = r#"echo base>"%TRUONGCODE_WORKTREE_PATH%\base-run.txt""#;
        let saved = set_worktree_startup(&linked, startup).expect("save from linked");
        assert_eq!(
            saved.config_path,
            normalize_path(&repo.repo.join("opencode.toml"))
        );
        assert!(repo.repo.join("opencode.toml").is_file());
        assert_eq!(
            fs::read_to_string(linked.join("opencode.toml")).expect("linked config intact"),
            "[worktree]\nstartup = \"echo linked > linked-run.txt\"\n",
            "the linked worktree's own config is never rewritten"
        );
        assert_eq!(
            get_worktree_settings(&linked)
                .expect("settings after save from linked")
                .startup,
            saved.startup
        );

        // Creating from the linked worktree runs the BASE config's script, not
        // the linked worktree's conflicting checked-out config.
        let second = create_worktree(&linked, &repo.data, "second", None)
            .expect("create from linked with startup");
        assert_eq!(second.startup.status, WorktreeStartupStatus::Ok);
        let second_path = PathBuf::from(&second.worktree.path);
        assert_eq!(
            read_trimmed(&second_path.join("base-run.txt")),
            "base",
            "the base repo startup script ran in the new worktree"
        );
        assert!(!second_path.join("linked-run.txt").exists());
        assert!(!linked.join("base-run.txt").exists());
    }

    #[test]
    fn create_runs_startup_once_in_the_new_worktree_with_env_and_cwd() {
        let repo = init_repo();
        #[cfg(windows)]
        let script = &powershell(
            r#"
$ErrorActionPreference = 'Stop'
$path = $env:TRUONGCODE_WORKTREE_PATH
[IO.File]::AppendAllText("$path/runs.txt", "run`n")
[IO.File]::WriteAllText("$path/pwd.txt", $PWD.Path.Replace('\', '/'))
[IO.File]::WriteAllText("$path/env-path.txt", $path.Replace('\', '/'))
[IO.File]::WriteAllText("$path/env-base.txt", $env:TRUONGCODE_WORKTREE_BASE.Replace('\', '/'))
[IO.File]::WriteAllText("$path/env-opencode.txt", "$env:OPENCODE_WORKTREE_PATH|$env:OPENCODE_WORKTREE_BASE".Replace('\', '/'))
'startup complete'
"#,
        );
        #[cfg(unix)]
        let script = r#"echo "run" >> "$TRUONGCODE_WORKTREE_PATH/runs.txt"
printf '%s\n' "$PWD" > "$TRUONGCODE_WORKTREE_PATH/pwd.txt"
printf '%s\n' "$TRUONGCODE_WORKTREE_PATH" > "$TRUONGCODE_WORKTREE_PATH/env-path.txt"
printf '%s\n' "$TRUONGCODE_WORKTREE_BASE" > "$TRUONGCODE_WORKTREE_PATH/env-base.txt"
printf '%s|%s\n' "$OPENCODE_WORKTREE_PATH" "$OPENCODE_WORKTREE_BASE" > "$TRUONGCODE_WORKTREE_PATH/env-opencode.txt"
echo "startup complete""#;
        set_worktree_startup(&repo.active, script).expect("set startup");

        let result =
            create_worktree(&repo.active, &repo.data, "started", None).expect("create worktree");
        let created = result.worktree;
        assert_eq!(result.startup.status, WorktreeStartupStatus::Ok);
        assert_eq!(result.startup.exit_code, Some(0));
        assert!(!result.startup.truncated);
        assert!(
            result.startup.output.contains("startup complete"),
            "stdout is captured: {:?}",
            result.startup.output
        );
        assert!(result.startup.duration_ms < 30_000);
        let checkout = PathBuf::from(&created.path);

        // Once: one run, and reads/lists do not re-run the script.
        assert_eq!(read_trimmed(&checkout.join("runs.txt")), "run");
        let _ = get_worktree_settings(&repo.active).expect("settings read");
        let _ = list_worktrees(&repo.active, &repo.data).expect("list read");
        assert_eq!(
            fs::read_to_string(checkout.join("runs.txt")).expect("read runs"),
            "run\n",
            "startup runs exactly once per create"
        );

        // cwd is the new worktree; env paths are the canonical worktree and
        // base repository, mirrored under OpenCode's env names too.
        assert_eq!(read_trimmed(&checkout.join("pwd.txt")), created.path);
        assert_eq!(read_trimmed(&checkout.join("env-path.txt")), created.path);
        assert_eq!(
            read_trimmed(&checkout.join("env-base.txt")),
            normalize_path(&repo.repo)
        );
        assert_eq!(
            read_trimmed(&checkout.join("env-opencode.txt")),
            format!("{}|{}", created.path, normalize_path(&repo.repo))
        );

        // Marker files exist only in the new worktree, never in the base repo.
        for name in [
            "runs.txt",
            "pwd.txt",
            "env-path.txt",
            "env-base.txt",
            "env-opencode.txt",
        ] {
            assert!(checkout.join(name).is_file(), "{name} in new worktree");
            assert!(!repo.repo.join(name).exists(), "{name} must not be in base");
        }
        assert!(
            !repo.repo.join("opencode.toml").exists() || {
                // The uncommitted startup config is only in the base repo; the new
                // checkout was created from committed HEAD and has no such file.
                !checkout.join("opencode.toml").exists()
            }
        );
    }

    #[test]
    fn failed_startup_is_reported_keeps_the_worktree_and_never_runs_on_remove() {
        let repo = init_repo();
        #[cfg(windows)]
        let script = &powershell(
            r#"
[IO.File]::AppendAllText("$env:TRUONGCODE_WORKTREE_BASE/startup-runs.log", "run`n")
[Console]::Error.WriteLine('boom detail')
exit 7
"#,
        );
        #[cfg(unix)]
        let script = r#"echo "run" >> "$TRUONGCODE_WORKTREE_BASE/startup-runs.log"
echo "boom detail" >&2
exit 7"#;
        set_worktree_startup(&repo.active, script).expect("set failing startup");

        let result = create_worktree(&repo.active, &repo.data, "broken", None)
            .expect("a failing startup script never fails the create");
        assert_eq!(result.startup.status, WorktreeStartupStatus::Failed);
        assert_eq!(result.startup.exit_code, Some(7));
        assert!(
            result.startup.output.contains("boom detail"),
            "stderr is captured: {:?}",
            result.startup.output
        );
        assert!(!result.startup.truncated);
        let checkout = PathBuf::from(&result.worktree.path);
        assert!(
            checkout.is_dir(),
            "the worktree is kept after a failed startup"
        );
        let listed = list_worktrees(&repo.active, &repo.data).expect("list after failure");
        assert!(listed
            .worktrees
            .iter()
            .any(|row| row.path == result.worktree.path));

        let runs_log = repo.repo.join("startup-runs.log");
        assert_eq!(
            fs::read_to_string(&runs_log)
                .expect("read base runs log")
                .lines()
                .count(),
            1,
            "startup ran once on create"
        );

        let after = remove_worktree(&repo.active, &repo.data, &result.worktree.path)
            .expect("remove the kept worktree");
        assert_eq!(after.worktrees.len(), 1);
        assert!(!checkout.exists());
        assert_eq!(
            fs::read_to_string(&runs_log)
                .expect("read base runs log after remove")
                .lines()
                .count(),
            1,
            "removing a worktree never runs the startup script"
        );
    }

    #[test]
    fn timeout_kills_the_process_group_reaps_and_keeps_the_worktree() {
        let repo = init_repo();
        #[cfg(windows)]
        let script = "echo waiting for sleep& powershell.exe -NoProfile -NonInteractive -Command Start-Sleep -Seconds 30";
        #[cfg(unix)]
        let script = r#"echo $$ > "$TRUONGCODE_WORKTREE_PATH/shell.pid"
sleep 30 &
echo $! > "$TRUONGCODE_WORKTREE_PATH/child.pid"
echo "waiting for sleep"
sleep 30"#;
        set_worktree_startup(&repo.active, script).expect("set slow startup");

        let started = Instant::now();
        let result = create_worktree_with_timeout(
            &repo.active,
            &repo.data,
            "slow",
            None,
            Duration::from_millis(450),
        )
        .expect("timeout is a normal startup result");
        let elapsed = started.elapsed();

        assert_eq!(result.startup.status, WorktreeStartupStatus::Timeout);
        assert_eq!(result.startup.exit_code, None);
        assert!(
            result.startup.output.contains("waiting for sleep"),
            "partial output is captured before the kill: {:?}",
            result.startup.output
        );
        assert!(
            result.startup.duration_ms >= 350,
            "timeout waited for the configured window: {} ms",
            result.startup.duration_ms
        );
        assert!(
            elapsed < Duration::from_secs(8),
            "create must not wait for `sleep 30`: {elapsed:?}"
        );
        let checkout = PathBuf::from(&result.worktree.path);
        assert!(checkout.is_dir(), "the worktree is kept after a timeout");
        assert!(list_worktrees(&repo.active, &repo.data)
            .expect("list after timeout")
            .worktrees
            .iter()
            .any(|row| row.path == result.worktree.path));

        // Both the shell and the background `sleep 30` (same process group)
        // are gone: no orphan is left behind.
        #[cfg(unix)]
        {
            let shell_pid = read_trimmed(&checkout.join("shell.pid"))
                .parse::<i32>()
                .expect("shell pid");
            let child_pid = read_trimmed(&checkout.join("child.pid"))
                .parse::<i32>()
                .expect("child pid");
            assert_ne!(shell_pid, child_pid);
            assert!(
                wait_for_pid_exit(shell_pid),
                "the timed-out shell (pid {shell_pid}) must be reaped/killed"
            );
            assert!(
                wait_for_pid_exit(child_pid),
                "background child pid {child_pid} must be killed with the process group"
            );
        }
    }

    #[test]
    fn startup_output_keeps_a_bounded_tail_and_marks_truncation() {
        let repo = init_repo();
        #[cfg(windows)]
        let script = &powershell(
            r#"
for ($i=0; $i -lt 3000; $i++) {
  [Console]::Write(("line-{0:D4} abcdefghijklmnopqrstuvwxyz`n" -f $i))
}
[Console]::Write("FINAL-TAIL-MARKER`n")
"#,
        );
        #[cfg(unix)]
        let script = r#"i=0
while [ $i -lt 3000 ]; do
  printf 'line-%04d abcdefghijklmnopqrstuvwxyz\n' "$i"
  i=$((i+1))
done
echo "FINAL-TAIL-MARKER""#;
        set_worktree_startup(&repo.active, script).expect("set verbose startup");
        let result = create_worktree(&repo.active, &repo.data, "verbose", None)
            .expect("create with verbose startup");
        assert_eq!(result.startup.status, WorktreeStartupStatus::Ok);
        assert!(result.startup.truncated, "earlier output was dropped");
        assert!(
            result.startup.output.len() <= WORKTREE_STARTUP_OUTPUT_MAX_BYTES,
            "output is capped: {} bytes",
            result.startup.output.len()
        );
        assert!(
            result.startup.output.ends_with("FINAL-TAIL-MARKER\n"),
            "the tail keeps the final line: {:?}",
            result
                .startup
                .output
                .chars()
                .rev()
                .take(40)
                .collect::<String>()
        );
        assert!(result.startup.output.contains("line-2999"));
        assert!(
            !result.startup.output.contains("line-0000"),
            "the head is dropped to keep the tail bounded"
        );
        assert!(
            result.startup.output.len() > WORKTREE_STARTUP_OUTPUT_MAX_BYTES - 128,
            "the tail is filled up to the cap"
        );

        // A quiet script is not marked truncated.
        set_worktree_startup(&repo.active, "echo tiny").expect("set tiny startup");
        let tiny = create_worktree(&repo.active, &repo.data, "tiny", None).expect("create tiny");
        assert_eq!(tiny.startup.status, WorktreeStartupStatus::Ok);
        assert!(!tiny.startup.truncated);
        assert_eq!(tiny.startup.output, "tiny\n");
    }

    #[test]
    fn startup_env_scrubs_provider_api_keys_and_keeps_other_variables() {
        let repo = init_repo();
        #[cfg(windows)]
        let script = &powershell(
            r#"
$key = if ($env:T48_TEST_PROVIDER_API_KEY) { $env:T48_TEST_PROVIDER_API_KEY } else { 'unset' }
[IO.File]::WriteAllText("$env:TRUONGCODE_WORKTREE_PATH/env-key.txt", "key=$key")
[IO.File]::WriteAllText("$env:TRUONGCODE_WORKTREE_PATH/env-keep.txt", "keep=$env:T48_TEST_KEEP_ME")
if ($env:T48_TEST_PROVIDER_API_KEY) { "secret=$env:T48_TEST_PROVIDER_API_KEY" } else { 'secret=none' }
"#,
        );
        #[cfg(unix)]
        let script = r#"echo "key=${T48_TEST_PROVIDER_API_KEY:-unset}" > "$TRUONGCODE_WORKTREE_PATH/env-key.txt"
echo "keep=${T48_TEST_KEEP_ME:-unset}" > "$TRUONGCODE_WORKTREE_PATH/env-keep.txt"
echo "secret=${T48_TEST_PROVIDER_API_KEY:-none}""#;
        set_worktree_startup(&repo.active, script).expect("set env startup");

        std::env::set_var("T48_TEST_PROVIDER_API_KEY", "sk-t48-super-secret");
        std::env::set_var("T48_TEST_KEEP_ME", "kept-value");
        let result = create_worktree(&repo.active, &repo.data, "env-check", None)
            .expect("create with env probe");
        std::env::remove_var("T48_TEST_PROVIDER_API_KEY");
        std::env::remove_var("T48_TEST_KEEP_ME");

        assert_eq!(result.startup.status, WorktreeStartupStatus::Ok);
        let checkout = PathBuf::from(&result.worktree.path);
        assert_eq!(
            read_trimmed(&checkout.join("env-key.txt")),
            "key=unset",
            "provider *_API_KEY variables are removed from the script environment"
        );
        assert_eq!(
            read_trimmed(&checkout.join("env-keep.txt")),
            "keep=kept-value",
            "normal environment variables are inherited"
        );
        assert!(
            !result.startup.output.contains("sk-t48-super-secret"),
            "the secret value never appears in captured output: {:?}",
            result.startup.output
        );
        assert!(result.startup.output.contains("secret=none"));
    }

    #[test]
    fn empty_invalid_or_unreadable_startup_config_is_skipped_tolerantly() {
        let repo = init_repo();
        let plain = create_worktree(&repo.active, &repo.data, "no-script", None)
            .expect("create without config");
        assert_eq!(plain.startup, WorktreeStartupResult::skipped());
        assert_eq!(plain.startup.status.as_str(), "skipped");

        fs::write(
            repo.repo.join("opencode.toml"),
            "[worktree]\nstartup = \"   \\n \"\n",
        )
        .expect("write blank startup");
        let blank = create_worktree(&repo.active, &repo.data, "blank-script", None)
            .expect("create with blank startup");
        assert_eq!(blank.startup.status, WorktreeStartupStatus::Skipped);

        fs::write(
            repo.repo.join("opencode.toml"),
            format!("[worktree]\nstartup = \"{}\"\n", "x".repeat(2001)),
        )
        .expect("write oversized startup");
        let oversized = create_worktree(&repo.active, &repo.data, "oversized-script", None)
            .expect("create with invalid startup");
        assert_eq!(oversized.startup.status, WorktreeStartupStatus::Skipped);

        fs::write(
            repo.repo.join("opencode.toml"),
            "[worktree]\nstartup = \"echo\\u0000bad\"\n",
        )
        .expect("write control-char startup");
        let control = create_worktree(&repo.active, &repo.data, "control-script", None)
            .expect("create with control-char startup");
        assert_eq!(control.startup.status, WorktreeStartupStatus::Skipped);

        fs::write(repo.repo.join("opencode.toml"), "not valid = [\n")
            .expect("write malformed config");
        let malformed = create_worktree(&repo.active, &repo.data, "malformed-config", None)
            .expect("a malformed project config never blocks create");
        assert_eq!(malformed.startup.status, WorktreeStartupStatus::Skipped);
        assert!(Path::new(&malformed.worktree.path).is_dir());
        assert_eq!(
            fs::read_to_string(repo.repo.join("opencode.toml")).expect("malformed stays"),
            "not valid = [\n"
        );
    }

    #[test]
    fn tail_buffer_and_utf8_tail_decoding_are_bounded_and_safe() {
        let mut buffer = TailBuffer::new(8);
        buffer.push(b"abc");
        assert_eq!(buffer.data, b"abc");
        assert!(!buffer.truncated);
        buffer.push(b"defghi");
        assert_eq!(buffer.data, b"bcdefghi");
        assert!(buffer.truncated);
        buffer.push(b"XY");
        assert_eq!(buffer.data, b"defghiXY");
        assert!(buffer.truncated);
        buffer.push(b"0123456789");
        assert_eq!(buffer.data, b"23456789");
        assert!(buffer.truncated);

        let mut exact = TailBuffer::new(4);
        exact.push(b"abcd");
        assert_eq!(exact.data, b"abcd");
        assert!(!exact.truncated, "an exactly-full buffer drops nothing");
        exact.push(b"ef");
        assert_eq!(exact.data, b"cdef");
        assert!(exact.truncated);

        assert_eq!(decode_output_tail("€!".as_bytes()), "€!");
        assert_eq!(decode_output_tail(&[0xE2, 0x82, 0xAC, b'!']), "€!");
        assert_eq!(
            decode_output_tail(&[0x82, 0xAC, b'!']),
            "!",
            "a partial leading UTF-8 sequence is dropped, not replaced"
        );
        assert_eq!(decode_output_tail(b"a\r\nb"), "a\nb");
        assert_eq!(decode_output_tail(b""), "");
    }
}
