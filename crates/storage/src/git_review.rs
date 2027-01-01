//! T68 — read-only Git review sources beyond session snapshots.
//!
//! Three real-Git comparisons are built here on top of the same bounded
//! [`SessionReview`] shape as the T30 snapshot review:
//!
//! * **Uncommitted** — the workspace's working tree against `HEAD`: staged and
//!   unstaged tracked changes (`git diff HEAD`, so both layers are merged into
//!   one net diff) plus every untracked, non-ignored file from
//!   `git status --porcelain=v1 -z --untracked-files=all`. An unborn `HEAD`
//!   (a repository with no commits yet) has no baseline commit, so every file
//!   that currently exists in the working tree and appears in Git status is
//!   shown as added from `/dev/null` (staged and untracked alike).
//! * **Branch** — the working tree against the merge base of a base ref and
//!   `HEAD` (`git merge-base <base> HEAD`, then `git diff <merge-base>`),
//!   matching OpenCode's Branch source: committed branch changes **plus**
//!   current uncommitted and untracked work. The base is the explicit `base`
//!   ref when given, otherwise the auto-detected default (primary remote's
//!   `HEAD`, configured `init.defaultBranch`, local `main`/`master`,
//!   remote-tracking `main`/`master`, then the current branch's upstream).
//!
//! * **Committed** — the same merge base through the commit checked out at
//!   the start of the review. Both endpoints are full Git object IDs for
//!   every name, statistic and patch query. There is no working tree scan.
//!
//! Rename and copy detection (`-M -C`) runs on the tracked diff: renames carry
//! [`ReviewFileStatus::Renamed`] and `old_path`, copies are reported as added
//! with the source in `old_path`. Untracked files are read directly (bounded
//! to 64 KiB; NUL bytes or invalid UTF-8 mark them binary; symlinks show their
//! target as a `120000` added entry) and are rendered as added unified diffs.
//!
//! Read-only guarantees: every Git invocation runs with `GIT_OPTIONAL_LOCKS=0`,
//! `--no-pager`, `GIT_TERMINAL_PROMPT=0`, no external diff/textconv helpers and
//! no index writes (no `add`, `reset`, `checkout`, `stash`, …). The user's
//! checkout, index, refs and `.git` directory are never modified and no lock
//! file is taken. Repository discovery uses `git rev-parse --show-toplevel`.
//! Diffs use a literal pathspec and `--relative=<prefix>` so a workspace that is a
//! subdirectory of a larger repository only ever reports files inside that
//! workspace, and a linked worktree is reviewed at its own root.
//!
//! Bounds match the T30 review: at most [`MAX_REVIEW_FILES`] files, at most
//! [`MAX_REVIEW_FILE_DIFF_BYTES`] of patch per file, at most
//! [`MAX_REVIEW_TOTAL_DIFF_BYTES`] in total, at most [`MAX_REVIEW_LINE_CHARS`]
//! characters per patch line, and a wall-clock budget of
//! [`MAX_REVIEW_GIT_TIME`]. List output and individual Git commands are
//! output-capped as well; a cut list sets `totals.truncated`.

mod files;
pub use files::{listed_git_status, listed_worktree_status, ListedGitStatus};
mod folder;
pub use folder::UntrackedFolder;
mod guarded;
pub use guarded::{
    git_base_commands_allowed, review_branch_changes_guarded, review_committed_changes_guarded,
    review_git_bases_guarded, review_git_bases_with_commands, review_git_changes_guarded,
    review_worktree_changes_guarded, CommittedRevision, GitReviewBase, GitReviewCommands,
    WorktreeRevision,
};
mod isolation;
mod untracked;

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use uuid::Uuid;

use opencode_core::snapshot::SnapshotError;

use crate::review::{
    clamp_diff_lines, parse_name_status, parse_numstat, review_totals, GitRecords, NumstatEntry,
    ReviewFile, ReviewFileStatus, ReviewSource, SessionReview, StatusEntry, MAX_REVIEW_FILES,
    MAX_REVIEW_FILE_DIFF_BYTES, MAX_REVIEW_LINE_CHARS, MAX_REVIEW_TOTAL_DIFF_BYTES,
};
use crate::snapshots::{git_process, validate_relative_path, GitWorktreePath};

/// Wall-clock budget for one Git review (list + per-file reads/diffs).
pub const MAX_REVIEW_GIT_TIME: Duration = Duration::from_secs(10);
/// Maximum bytes accepted from a single Git list command (name-status, numstat,
/// status). A list cut at this bound still yields a partial review flagged
/// `totals.truncated`.
const MAX_REVIEW_GIT_LIST_BYTES: usize = 4 * 1024 * 1024;
/// Maximum number of base refs offered in the Branch selector (auto base first).
const MAX_REVIEW_BASES: usize = 50;
/// Maximum characters accepted in an explicit base ref label.
const MAX_REVIEW_BASE_LABEL_CHARS: usize = 200;
/// Bytes read from one untracked file (+1 to detect that the read was cut).
const MAX_REVIEW_UNTRACKED_READ: usize = MAX_REVIEW_FILE_DIFF_BYTES + 1;
/// Bytes of stderr kept for error messages.
const MAX_GIT_STDERR: usize = 8 * 1024;
/// Characters of an invalid base label echoed in an error.
const MAX_ERROR_LABEL_CHARS: usize = 80;

/// Git repository metadata attached to a review (T68, additive fields on
/// [`SessionReview`]): whether the workspace is a Git checkout, its current
/// branch, and the candidate base refs for the Branch source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewGitInfo {
    /// True when the workspace is inside a Git repository with a working tree.
    pub is_git: bool,
    /// Current branch short name; `None` when detached or not a repository.
    pub current_branch: Option<String>,
    /// Candidate base refs for the Branch selector, auto base first.
    pub bases: Vec<String>,
    /// Auto-detected base ref (also `bases[0]` when present).
    pub default_base: Option<String>,
}

/// T102: optional filters for the Git-backed review sources.
///
/// * `ignore_whitespace` mirrors `git diff --ignore-all-space` (`-w`): it is
///   applied to the tracked `--name-status` and `--numstat` listings **and**
///   to every per-file `git diff`, so the file list, counts and patch text all
///   come from the same filtered view (whitespace-only tracked files vanish;
///   lines whose only change is whitespace vanish from mixed files).
///   Untracked files and an unborn `HEAD` have no baseline to compare against,
///   so they remain full additions — exactly like `git diff -w` itself.
/// * A unified `-w` patch can still fail `git apply` against the unmodified
///   checkout: Git emits the *new* whitespace in context lines adjacent to a
///   real change and the old side then no longer matches the old file. The
///   review/export treats this as a view filter, not an apply-guaranteed
///   patch (documented in the README).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GitReviewOptions {
    /// Apply `git diff --ignore-all-space` to the tracked listing and diffs.
    pub ignore_whitespace: bool,
}

/// A bounded slice of a sorted review. A continuation can only come
/// from another native review and never reaches the Git command line.
#[derive(Debug, Clone, Copy)]
pub struct GitReviewPage<'a> {
    options: GitReviewOptions,
    selection: Option<crate::review::ReviewSlice<'a>>,
}

impl GitReviewOptions {
    /// Request the first page or continue after an earlier page's last
    /// candidate. Every read applies current policy to both rename endpoints.
    pub fn page(self, after: Option<&crate::review::ReviewCursor>) -> GitReviewPage<'_> {
        GitReviewPage {
            options: self,
            selection: after.map(crate::review::ReviewSlice::After),
        }
    }

    /// Restrict candidates before the output cap. On a rename either
    /// name can match, but both names must still pass the active policy.
    pub fn within(self, path: Option<&crate::review::ReviewPath>) -> GitReviewPage<'_> {
        GitReviewPage {
            options: self,
            selection: path.map(crate::review::ReviewSlice::Within),
        }
    }
}

impl From<GitReviewOptions> for GitReviewPage<'_> {
    fn from(options: GitReviewOptions) -> Self {
        Self {
            options,
            selection: None,
        }
    }
}

/// Resolved Git checkout a workspace belongs to.
struct RepoContext<'a> {
    /// Canonical workspace root for all filesystem reads.
    workspace: PathBuf,
    runner: GitRunner<'a>,
}

/// Raw result of one `git` invocation.
struct GitOutput {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    success: bool,
    truncated: bool,
}

#[derive(Debug, Clone)]
enum Metadata {
    Discover,
    Direct,
    Managed {
        checkout: GitWorktreePath,
        common: GitWorktreePath,
    },
}

// Even with GIT_OPTIONAL_LOCKS=0, git diff may write refreshed stat
// entries for a file whose timestamp changed but whose content is identical.
const NO_DIFF_REFRESH: [&str; 2] = ["-c", "diff.autoRefreshIndex=false"];

/// Run Git at the checkout root, keeping any short Windows alias alive.
struct GitRunner<'a> {
    commands: Option<&'a guarded::Commands<'a>>,
    checkout: GitWorktreePath,
    /// Workspace-relative scope from the checkout root, including a trailing slash.
    prefix: String,
    deadline: Instant,
    /// The opt-in Files listing cannot discover a repository above its root.
    metadata: Metadata,
    /// Resolve once per review or listing, never once per file.
    autocrlf: std::sync::OnceLock<&'static str>,
}

impl GitRunner<'_> {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = git_process(Some(self.checkout.as_path()));
        isolation::harden(&mut command);
        if args == isolation::AUTOCRLF_QUERY {
            isolation::text_config_environment(&mut command);
        } else if matches!(args.first(), Some(&"status" | &"diff")) {
            if let Some(value) = self.autocrlf.get() {
                command.args(["-c", value]);
            }
        }
        let explicit = match &self.metadata {
            Metadata::Discover => None,
            Metadata::Direct => Some((Path::new(".git"), Path::new(".git"))),
            Metadata::Managed { checkout, common } => Some((checkout.as_path(), common.as_path())),
        };
        if let Some((checkout, common)) = explicit {
            command
                .env("GIT_DIR", checkout)
                .env("GIT_COMMON_DIR", common)
                .env("GIT_WORK_TREE", ".")
                .arg("--no-optional-locks");
        }
        if args.first() == Some(&"diff") {
            command.args(NO_DIFF_REFRESH);
        }
        command.stdin(Stdio::null());
        // Git for Windows cannot chdir into a deep subdirectory even with
        // core.longpaths. Keep the pathspec rooted at the checkout and make
        // patch headers, numstat and name-status relative to the workspace.
        if !self.prefix.is_empty() && matches!(args.first(), Some(&"diff" | &"status")) {
            let mut paths = false;
            for &arg in args {
                if paths {
                    if arg == "." {
                        command.arg(&self.prefix);
                    } else {
                        command.arg(format!("{}{arg}", self.prefix));
                    }
                } else if arg == "--relative" {
                    command.arg(format!("--relative={}", self.prefix));
                } else {
                    paths = arg == "--";
                    command.arg(arg);
                }
            }
        } else {
            command.args(args);
        }
        command
    }

    /// Run one Git command with an output cap, a wall-clock deadline and an
    /// early kill once the cap is crossed.
    fn run_output(&self, args: &[&str], cap: usize) -> Result<GitOutput, SnapshotError> {
        // Another process can enable a filter after repository discovery.
        if matches!(args.first(), Some(&"diff" | &"status")) {
            self.load_autocrlf()?;
            self.check_config()?;
        }
        self.run_command(args, cap)
    }

    fn run_command(&self, args: &[&str], cap: usize) -> Result<GitOutput, SnapshotError> {
        if Instant::now() >= self.deadline {
            return Err(review_timeout());
        }
        let mut command = self.command(args);
        if let Some(commands) = self.commands {
            commands.authorize(args, &command)?;
            if Instant::now() >= self.deadline {
                return Err(review_timeout());
            }
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    SnapshotError::Other(
                        "Git is not available. Install Git and try again.".to_owned(),
                    )
                } else {
                    SnapshotError::Git(format!("failed to run `git {}`: {error}", args.join(" ")))
                }
            })?;
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SnapshotError::Git(
                "`git` did not expose a stdout pipe".to_owned(),
            ));
        };
        let Some(stderr) = child.stderr.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SnapshotError::Git(
                "`git` did not expose a stderr pipe".to_owned(),
            ));
        };
        let cut = Arc::new(AtomicBool::new(false));
        let cut_reader = Arc::clone(&cut);
        let stdout_handle = std::thread::spawn(move || read_capped(stdout, cap, cut_reader));
        let stderr_handle = std::thread::spawn(move || read_stderr(stderr));

        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {
                    if cut.load(Ordering::SeqCst) {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    if Instant::now() >= self.deadline {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(SnapshotError::Git(format!(
                        "wait for `git {}`: {error}",
                        args.join(" ")
                    )));
                }
            }
        };
        let (stdout_bytes, truncated) = stdout_handle.join().unwrap_or_default();
        let stderr_bytes: Vec<u8> = stderr_handle.join().unwrap_or_default();
        if timed_out {
            return Err(review_timeout());
        }
        let success = status.is_some_and(|status| status.success());
        Ok(GitOutput {
            stdout: stdout_bytes,
            stderr: stderr_bytes,
            success,
            truncated,
        })
    }

    fn failure(&self, args: &[&str], output: &GitOutput) -> SnapshotError {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        if detail.is_empty() {
            SnapshotError::Git(format!("`git {}` failed", args.join(" ")))
        } else {
            SnapshotError::Git(format!("`git {}` failed: {detail}", args.join(" ")))
        }
    }
}

fn review_timeout() -> SnapshotError {
    SnapshotError::Other("Review timed out while reading Git changes.".to_owned())
}

/// Read at most `cap` bytes, setting `cut` once more output arrived and then
/// stopping so the parent can kill the child.
fn read_capped(mut reader: impl Read, cap: usize, cut: Arc<AtomicBool>) -> (Vec<u8>, bool) {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.len() > cap {
                    buffer.truncate(cap);
                    cut.store(true, Ordering::SeqCst);
                    break;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let truncated = cut.load(Ordering::SeqCst);
    (buffer, truncated)
}

/// Drain stderr completely (so the child never blocks) while keeping a bounded
/// prefix for error messages.
fn read_stderr(mut reader: impl Read) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                if kept.len() < MAX_GIT_STDERR {
                    let room = MAX_GIT_STDERR - kept.len();
                    kept.extend_from_slice(&chunk[..read.min(room)]);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    kept
}

fn trim_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

pub(crate) fn is_hex_oid(text: &str) -> bool {
    (text.len() == 40 || text.len() == 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Detect the Git checkout containing `workspace_root`.
///
/// Returns `Ok(None)` when the workspace is not inside a work tree (including
/// bare repositories, where `--show-toplevel` fails). Spawn/timeout errors are
/// returned so the caller can tell "Git is unavailable" from "not a repo".
fn detect_repo(
    workspace_root: &Path,
    deadline: Instant,
) -> Result<Option<RepoContext<'static>>, SnapshotError> {
    detect_with_commands(workspace_root, deadline, None)
}

fn detect_with_commands<'a>(
    workspace_root: &Path,
    deadline: Instant,
    commands: Option<&'a guarded::Commands<'a>>,
) -> Result<Option<RepoContext<'a>>, SnapshotError> {
    let workspace = std::fs::canonicalize(workspace_root).map_err(|error| {
        SnapshotError::Other(format!(
            "workspace `{}` is not accessible: {error}",
            workspace_root.display()
        ))
    })?;
    if !workspace.is_dir() {
        return Err(SnapshotError::Other(format!(
            "workspace `{}` is not a directory",
            workspace.display()
        )));
    }
    // A junction pointing directly at a deep subdirectory would hide its
    // ancestors from Git discovery. Walk back to a short directory first,
    // stopping at the nearest repository or linked-worktree marker.
    let mut anchor = workspace.as_path();
    while anchor.as_os_str().len() >= 240 {
        match std::fs::symlink_metadata(anchor.join(".git")) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(SnapshotError::Io(format!("inspect Git root: {error}"))),
        }
        let Some(parent) = anchor.parent() else { break };
        anchor = parent;
    }
    let mut runner = GitRunner {
        commands,
        checkout: GitWorktreePath::new(anchor)?,
        prefix: String::new(),
        deadline,
        metadata: Metadata::Discover,
        autocrlf: Default::default(),
    };
    let top = runner.run_output(&["rev-parse", "--show-toplevel"], 64 * 1024)?;
    if !top.success || top.truncated {
        return Ok(None);
    }
    let top_text = String::from_utf8_lossy(&top.stdout).trim().to_owned();
    if top_text.is_empty() {
        return Ok(None);
    }
    let Ok(canonical_root) = std::fs::canonicalize(&top_text) else {
        return Ok(None);
    };
    let Ok(scope) = workspace.strip_prefix(&canonical_root) else {
        return Ok(None);
    };
    if !scope.as_os_str().is_empty() {
        let Some(relative) = scope.to_str() else {
            return Ok(None);
        };
        #[cfg(windows)]
        let relative = &*relative.replace(std::path::MAIN_SEPARATOR, "/");
        if validate_relative_path(relative).is_err()
            || scope
                .components()
                .any(|part| part.as_os_str().eq_ignore_ascii_case(".git"))
        {
            return Ok(None);
        }
        runner.prefix = format!("{relative}/");
    }
    if canonical_root != anchor {
        runner.checkout = GitWorktreePath::new(&canonical_root)?;
    }
    runner.check_config()?;
    Ok(Some(RepoContext { workspace, runner }))
}

/// Metadata-only inspection for any workspace; never fails (a non-repository,
/// missing Git binary or timeout simply yields the default "not Git" value).
pub fn review_git_metadata(workspace_root: &Path) -> ReviewGitInfo {
    let deadline = Instant::now() + MAX_REVIEW_GIT_TIME;
    match detect_repo(workspace_root, deadline) {
        Ok(Some(repo)) => inspect_repo(&repo.runner),
        Ok(None) | Err(_) => ReviewGitInfo::default(),
    }
}

/// T68 entry point for the Git-backed sources.
///
/// `session_id` is carried through to the DTO (Git reviews are not tied to a
/// snapshot session, so the caller may pass `Uuid::nil()` when none is active).
/// `base` applies to [`ReviewSource::Branch`] and [`ReviewSource::Committed`].
pub fn review_git_changes(
    workspace_root: &Path,
    session_id: Uuid,
    source: ReviewSource,
    base: Option<&str>,
) -> Result<SessionReview, SnapshotError> {
    review_git_changes_with_options(
        workspace_root,
        session_id,
        source,
        base,
        GitReviewOptions::default(),
    )
}

/// T102: [`review_git_changes`] with optional filters.
///
/// With [`GitReviewOptions::ignore_whitespace`] set, the tracked
/// `--name-status` / `--numstat` listings and each per-file `git diff` all run
/// with `--ignore-all-space`, so a whitespace-only file is absent from the
/// result entirely and a mixed file shows only its real changes while keeping
/// the new-file line numbers. Untracked files and an unborn `HEAD` (added from
/// `/dev/null`) are unaffected and keep their full added diffs. The response
/// records the filter in [`SessionReview::ignore_whitespace`].
pub fn review_git_changes_with_options(
    workspace_root: &Path,
    session_id: Uuid,
    source: ReviewSource,
    base: Option<&str>,
    options: GitReviewOptions,
) -> Result<SessionReview, SnapshotError> {
    run_review(workspace_root, session_id, source, base, options, None)
}

fn run_review(
    workspace_root: &Path,
    session_id: Uuid,
    source: ReviewSource,
    base: Option<&str>,
    options: GitReviewOptions,
    policy: guarded::Policy<'_>,
) -> Result<SessionReview, SnapshotError> {
    let deadline = Instant::now() + MAX_REVIEW_GIT_TIME;
    let repo = detect_repo(workspace_root, deadline)?
        .ok_or_else(|| SnapshotError::Other("Not a git repository.".to_owned()))?;
    review_in_repo(&repo, session_id, source, base, options, policy)
}

// Reuse the exact checkout and deadline for a pinned base comparison.
fn review_in_repo<'a>(
    repo: &RepoContext,
    session_id: Uuid,
    source: ReviewSource,
    base: Option<&str>,
    options: impl Into<GitReviewPage<'a>>,
    policy: guarded::Policy<'_>,
) -> Result<SessionReview, SnapshotError> {
    review_at_head(repo, session_id, source, base, options.into(), policy, None)
}

fn review_at_head(
    repo: &RepoContext,
    session_id: Uuid,
    source: ReviewSource,
    base: Option<&str>,
    page: GitReviewPage<'_>,
    policy: guarded::Policy<'_>,
    worktree: Option<&guarded::WorktreeState>,
) -> Result<SessionReview, SnapshotError> {
    let GitReviewPage { options, selection } = page;
    let runner = &repo.runner;
    // Guarded worktree and explicit-base reviews need no discovery of
    // remotes or other branch names.
    let info = if policy.is_some() && (source == ReviewSource::Uncommitted || base.is_some()) {
        ReviewGitInfo::default()
    } else {
        inspect_repo(runner)
    };

    let mut review = SessionReview::empty(session_id, None);
    review.source = source;
    review.is_git = true;
    review.current_branch = info.current_branch.clone();
    review.bases = info.bases.clone();
    review.ignore_whitespace = options.ignore_whitespace;
    let ignore_whitespace = options.ignore_whitespace;

    let mut committed = None;
    let (pending, truncated, diff_ref) = match source {
        ReviewSource::Uncommitted => {
            review.label = Some("Working tree".to_owned());
            let baseline = match worktree {
                Some(state) => state.head.clone(),
                None => head_commit(runner)?.map(|_| "HEAD".to_owned()),
            };
            match baseline {
                Some(reference) => {
                    let tracked =
                        collect_tracked(runner, &reference, ignore_whitespace, policy, selection)?;
                    let (untracked, untracked_truncated) =
                        collect_worktree_paths(runner, repo, true, policy, selection)?;
                    let pending = merge_pending(tracked.entries, &tracked.stats, untracked);
                    let truncated = tracked.truncated || untracked_truncated;
                    (pending, truncated, Some(reference))
                }
                None => {
                    let (paths, mut truncated) =
                        collect_worktree_paths(runner, repo, false, policy, selection)?;
                    // There is no baseline commit: a file exists "since the
                    // empty tree" only while it is still on disk. A path that
                    // was staged and then removed again has no net change.
                    let mut existing = Vec::new();
                    for path in paths {
                        match std::fs::symlink_metadata(repo.workspace.join(&path)) {
                            Ok(metadata) if metadata.is_dir() => truncated = true,
                            Ok(_) => existing.push(path),
                            Err(_) => {}
                        }
                    }
                    (unborn_pending(existing), truncated, None)
                }
            }
        }
        ReviewSource::Branch | ReviewSource::Committed => {
            let head = head_commit(runner)?.ok_or_else(|| {
                SnapshotError::Other(
                    "No commits yet — nothing to compare against a base branch.".to_owned(),
                )
            })?;
            let (label, base_sha) = resolve_branch_base(runner, &info, base)?;
            if !review.bases.iter().any(|candidate| candidate == &label) {
                review.bases.insert(0, label.clone());
                review.bases.truncate(MAX_REVIEW_BASES);
            }
            // Equal verified commit IDs already identify their merge base.
            // The working tree may still differ, including untracked files.
            let start = if base_sha == head {
                head.clone()
            } else {
                merge_base(runner, &base_sha, &head, &label)?
            };
            let empty_range = source == ReviewSource::Committed && start == head;
            review.base = Some(label.clone());
            let reference = if source == ReviewSource::Committed {
                review.label = Some(format!("Commits vs {label}"));
                // Never evaluate a user's ref expression as a revision range.
                // Both IDs were verified by Git and checked by is_hex_oid.
                let range = format!("{start}..{head}");
                committed = Some((head, label, base_sha));
                range
            } else {
                review.label = Some(format!("vs {label}"));
                start
            };
            // A branch behind the selected base also has an empty committed
            // range. Keep the normal final checkout and ref revalidation.
            let tracked = if empty_range {
                TrackedChanges::default()
            } else {
                collect_tracked(runner, &reference, ignore_whitespace, policy, selection)?
            };
            let (untracked, untracked_truncated) = if source == ReviewSource::Committed {
                (Vec::new(), false)
            } else {
                collect_worktree_paths(runner, repo, true, policy, selection)?
            };
            let pending = merge_pending(tracked.entries, &tracked.stats, untracked);
            let truncated = tracked.truncated || untracked_truncated;
            (pending, truncated, Some(reference))
        }
        ReviewSource::Session => {
            return Err(SnapshotError::Other(
                "the session review source is built from snapshots, not Git".to_owned(),
            ));
        }
    };

    // Both sources contribute up to one extra eligible entry. Mark
    // the merged boundary before rendering or omitting individual patches.
    if pending.len() > MAX_REVIEW_FILES {
        review.next_page = pending
            .keys()
            .nth(MAX_REVIEW_FILES - 1)
            .map(|path| crate::review::ReviewCursor::new(path));
    }
    let (files, any_truncated) = assemble_files(
        runner,
        repo,
        diff_ref.as_deref(),
        pending,
        truncated || matches!(selection, Some(crate::review::ReviewSlice::After(_))),
        ignore_whitespace,
        policy,
    )?;
    if let Some((head, label, base_sha)) = committed {
        guarded::root(policy)?;
        // A coherent historical patch should not be attributed to a branch
        // that has moved while collecting per-file patches.
        if head_commit(runner)? != Some(head) || resolve_commit(runner, &label) != Some(base_sha) {
            return Err(guarded::unavailable());
        }
    }
    review.totals = review_totals(&files, any_truncated);
    review.files = files;
    Ok(review)
}

/// One pending changed file before its bounded patch is materialized.
struct PendingFile {
    status: ReviewFileStatus,
    old_path: Option<String>,
    additions: u64,
    deletions: u64,
    binary: bool,
    /// True when the file is not tracked by Git (untracked, or any status
    /// entry in an unborn repository): its patch is built from worktree bytes.
    worktree: bool,
}

fn unborn_pending(paths: Vec<String>) -> BTreeMap<String, PendingFile> {
    let mut pending = BTreeMap::new();
    for path in paths {
        pending.insert(
            path,
            PendingFile {
                status: ReviewFileStatus::Added,
                old_path: None,
                additions: 0,
                deletions: 0,
                binary: false,
                worktree: true,
            },
        );
    }
    pending
}

fn merge_pending(
    entries: Vec<StatusEntry>,
    stats: &HashMap<String, NumstatEntry>,
    untracked: Vec<String>,
) -> BTreeMap<String, PendingFile> {
    let mut pending: BTreeMap<String, PendingFile> = BTreeMap::new();
    for entry in entries {
        let stat = stats.get(&entry.path);
        pending.insert(
            entry.path,
            PendingFile {
                status: entry.status,
                old_path: entry.old_path,
                additions: stat.map_or(0, |stat| stat.additions),
                deletions: stat.map_or(0, |stat| stat.deletions),
                binary: stat.is_some_and(|stat| stat.binary),
                worktree: false,
            },
        );
    }
    for path in untracked {
        pending.entry(path).or_insert(PendingFile {
            status: ReviewFileStatus::Added,
            old_path: None,
            additions: 0,
            deletions: 0,
            binary: false,
            worktree: true,
        });
    }
    pending
}

/// Materialize bounded patches for the pending files (sorted by path).
fn assemble_files(
    runner: &GitRunner,
    repo: &RepoContext,
    diff_ref: Option<&str>,
    pending: BTreeMap<String, PendingFile>,
    mut any_truncated: bool,
    ignore_whitespace: bool,
    policy: guarded::Policy<'_>,
) -> Result<(Vec<ReviewFile>, bool), SnapshotError> {
    let capped_by_count = pending.len() > MAX_REVIEW_FILES;
    any_truncated |= capped_by_count;
    let mut remaining_total = MAX_REVIEW_TOTAL_DIFF_BYTES;
    let mut files: Vec<ReviewFile> = Vec::with_capacity(pending.len().min(MAX_REVIEW_FILES));

    for (path, entry) in pending.into_iter().take(MAX_REVIEW_FILES) {
        guarded::root(policy)?;
        if !guarded::allowed(policy, &path, entry.old_path.as_deref()) {
            continue;
        }
        if Instant::now() >= runner.deadline {
            any_truncated = true;
            files.push(ReviewFile {
                path,
                status: entry.status,
                old_path: entry.old_path,
                additions: entry.additions,
                deletions: entry.deletions,
                diff: String::new(),
                binary: entry.binary,
                truncated: true,
            });
            continue;
        }

        if entry.worktree {
            let reviewed = review_worktree_file(repo, &path, remaining_total)?;
            remaining_total = remaining_total.saturating_sub(reviewed.diff.len());
            any_truncated |= reviewed.truncated;
            files.push(reviewed);
            continue;
        }

        if entry.binary {
            files.push(ReviewFile {
                path,
                status: entry.status,
                old_path: entry.old_path,
                additions: 0,
                deletions: 0,
                diff: String::new(),
                binary: true,
                truncated: false,
            });
            continue;
        }

        if remaining_total == 0 {
            any_truncated = true;
            files.push(ReviewFile {
                path,
                status: entry.status,
                old_path: entry.old_path,
                additions: entry.additions,
                deletions: entry.deletions,
                diff: String::new(),
                binary: false,
                truncated: true,
            });
            continue;
        }

        let Some(reference) = diff_ref else {
            // Only worktree entries should exist when there is no diff ref.
            files.push(ReviewFile {
                path,
                status: entry.status,
                old_path: entry.old_path,
                additions: entry.additions,
                deletions: entry.deletions,
                diff: String::new(),
                binary: false,
                truncated: true,
            });
            any_truncated = true;
            continue;
        };

        let budget = MAX_REVIEW_FILE_DIFF_BYTES.min(remaining_total);
        let mut args: Vec<&str> = vec![
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
            "-M",
            "-C",
            "--find-copies-harder",
            "--relative",
            "--unified=3",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ];
        if ignore_whitespace {
            // T102: only tracked, non-worktree entries reach this branch.
            // `--ignore-all-space` filters whitespace-only lines from mixed
            // files; pure-whitespace files were already dropped from
            // `--name-status`, and the counts come from `--numstat -w`.
            args.push("--ignore-all-space");
        }
        args.extend([reference, "--"]);
        if let Some(old_path) = entry.old_path.as_deref() {
            // A path-scoped rename/copy diff needs both sides in the pathspec,
            // otherwise Git emits the destination as a plain new file.
            if old_path != path {
                args.push(old_path);
            }
        }
        args.push(&path);
        let output = runner.run_output(&args, budget)?;
        if !output.success && !output.truncated {
            return Err(runner.failure(&args, &output));
        }
        let cut_by_size = output.truncated;
        remaining_total = remaining_total.saturating_sub(output.stdout.len());
        let bytes = output.stdout;
        if policy.is_some() && !guarded::exact_patch(&bytes, &path, entry.old_path.as_deref()) {
            any_truncated = true;
            continue;
        }

        if bytes.contains(&0) {
            any_truncated |= cut_by_size;
            files.push(ReviewFile {
                path,
                status: entry.status,
                old_path: entry.old_path,
                additions: 0,
                deletions: 0,
                diff: String::new(),
                binary: true,
                truncated: false,
            });
            continue;
        }

        let decoded = String::from_utf8_lossy(&bytes);
        let decoded = if cut_by_size {
            decoded.trim_end_matches('\u{FFFD}')
        } else {
            decoded.as_ref()
        };
        let (diff, clamped) = clamp_diff_lines(decoded, MAX_REVIEW_LINE_CHARS);
        let truncated = cut_by_size || clamped;
        any_truncated |= truncated;
        files.push(ReviewFile {
            path,
            status: entry.status,
            old_path: entry.old_path,
            additions: entry.additions,
            deletions: entry.deletions,
            diff,
            binary: false,
            truncated,
        });
    }
    Ok((files, any_truncated))
}

/// Build the added-file review entry for one untracked/worktree file.
fn review_worktree_file(
    repo: &RepoContext,
    path: &str,
    remaining_total: usize,
) -> Result<ReviewFile, SnapshotError> {
    let added = |additions: u64, diff: String, binary: bool, truncated: bool| -> ReviewFile {
        ReviewFile {
            path: path.to_owned(),
            status: ReviewFileStatus::Added,
            old_path: None,
            additions,
            deletions: 0,
            diff,
            binary,
            truncated,
        }
    };
    let mut buffer = match untracked::read(&repo.workspace, path) {
        Some(untracked::Contents::File(bytes)) => bytes,
        Some(untracked::Contents::Link(target)) => {
            if remaining_total == 0 {
                return Ok(added(1, String::new(), false, true));
            }
            let budget = MAX_REVIEW_FILE_DIFF_BYTES.min(remaining_total);
            let content = format!("{target}\n");
            let (diff, cut, clamped) = build_added_diff(path, &content, "120000", budget);
            return Ok(added(
                1,
                diff,
                false,
                cut || clamped || target.len() > MAX_REVIEW_LINE_CHARS,
            ));
        }
        None => return Ok(added(0, String::new(), false, true)),
    };
    let read_truncated = buffer.len() > MAX_REVIEW_FILE_DIFF_BYTES;
    if read_truncated {
        buffer.truncate(MAX_REVIEW_FILE_DIFF_BYTES);
    }
    if buffer.contains(&0) {
        return Ok(added(0, String::new(), true, false));
    }
    let text = match std::str::from_utf8(&buffer) {
        Ok(text) => text,
        Err(error) => {
            // A cut at the 64 KiB cap may split a multi-byte character: trim
            // the incomplete tail instead of misclassifying the file binary.
            if read_truncated && error.error_len().is_none() {
                match std::str::from_utf8(&buffer[..error.valid_up_to()]) {
                    Ok(text) => text,
                    Err(_) => return Ok(added(0, String::new(), true, false)),
                }
            } else {
                return Ok(added(0, String::new(), true, false));
            }
        }
    };
    let line_count = if text.is_empty() {
        0
    } else {
        let breaks = text.bytes().filter(|byte| *byte == b'\n').count() as u64;
        breaks + u64::from(!text.ends_with('\n'))
    };
    if remaining_total == 0 {
        return Ok(added(line_count, String::new(), false, true));
    }
    let budget = MAX_REVIEW_FILE_DIFF_BYTES.min(remaining_total);
    let (diff, cut, clamped) = build_added_diff(path, text, "100644", budget);
    Ok(added(
        line_count,
        diff,
        false,
        read_truncated || cut || clamped,
    ))
}

/// Build a Git-style added-file patch from worktree text, bounded by `budget`.
///
/// Returns the patch, whether the byte budget cut it, and whether any line was
/// clamped to [`MAX_REVIEW_LINE_CHARS`].
fn build_added_diff(path: &str, text: &str, mode: &str, budget: usize) -> (String, bool, bool) {
    let header = format!(
        "diff --git a/{path} b/{path}\nnew file mode {mode}\n--- /dev/null\n+++ b/{path}\n"
    );
    if budget == 0 {
        return (String::new(), true, false);
    }
    if text.is_empty() {
        if header.len() > budget {
            return (String::new(), true, false);
        }
        return (header, false, false);
    }
    let total_lines = {
        let breaks = text.bytes().filter(|byte| *byte == b'\n').count() as u64;
        breaks + u64::from(!text.ends_with('\n'))
    };
    let header_len = header.len();
    let mut out = header;
    out.push_str(&format!("@@ -0,0 +1,{total_lines} @@\n"));
    if out.len() >= budget {
        return (String::new(), true, false);
    }
    let mut cut = false;
    for line in text.split_inclusive('\n') {
        let (body, has_newline) = match line.strip_suffix('\n') {
            Some(body) => (body, true),
            None => (line, false),
        };
        let mut piece = String::with_capacity(body.len() + 48);
        piece.push('+');
        piece.push_str(body);
        piece.push('\n');
        if !has_newline {
            piece.push_str("\\ No newline at end of file\n");
        }
        if out.len() + piece.len() > budget {
            cut = true;
            break;
        }
        out.push_str(&piece);
    }
    if cut && out.len() == header_len {
        return (String::new(), true, false);
    }
    let (clamped_text, clamped) = clamp_diff_lines(&out, MAX_REVIEW_LINE_CHARS);
    (clamped_text, cut, clamped)
}

/// `HEAD^{commit}` when the repository has at least one commit.
fn head_commit(runner: &GitRunner) -> Result<Option<String>, SnapshotError> {
    let output = runner.run_output(
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            "HEAD^{commit}",
        ],
        4096,
    )?;
    if !output.success || output.truncated {
        return Ok(None);
    }
    let sha = trim_text(&output.stdout);
    if is_hex_oid(&sha) {
        Ok(Some(sha))
    } else {
        Ok(None)
    }
}

/// Resolve a ref (base branch, remote HEAD target, …) to a commit SHA.
fn resolve_commit(runner: &GitRunner, reference: &str) -> Option<String> {
    resolve_with(&mut |args, cap| runner.run_output(args, cap), reference)
}

fn resolve_with(run: &mut Discovery<'_>, reference: &str) -> Option<String> {
    if reference.is_empty() || reference.chars().any(char::is_control) {
        return None;
    }
    let spec = format!("{reference}^{{commit}}");
    let output = run(
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &spec,
        ],
        4096,
    )
    .ok()?;
    if !output.success || output.truncated {
        return None;
    }
    let sha = trim_text(&output.stdout);
    if is_hex_oid(&sha) {
        Some(sha)
    } else {
        None
    }
}

/// Resolve the Branch source's base: validated explicit ref, or auto default.
fn resolve_branch_base(
    runner: &GitRunner,
    info: &ReviewGitInfo,
    explicit: Option<&str>,
) -> Result<(String, String), SnapshotError> {
    match explicit {
        Some(raw) => {
            let label = raw.trim();
            if label.is_empty() {
                return Err(SnapshotError::Other("Base ref cannot be empty.".to_owned()));
            }
            if label.chars().count() > MAX_REVIEW_BASE_LABEL_CHARS {
                return Err(SnapshotError::Other(
                    "Invalid base ref: too long.".to_owned(),
                ));
            }
            if label.chars().any(char::is_control) || label.starts_with('-') {
                let shown: String = label.chars().take(MAX_ERROR_LABEL_CHARS).collect();
                return Err(SnapshotError::Other(format!("Invalid base ref `{shown}`.")));
            }
            let sha = resolve_commit(runner, label).ok_or_else(|| {
                let shown: String = label.chars().take(MAX_ERROR_LABEL_CHARS).collect();
                SnapshotError::Other(format!("Unknown base ref `{shown}`."))
            })?;
            Ok((label.to_owned(), sha))
        }
        None => {
            let label = info
                .default_base
                .clone()
                .ok_or_else(|| SnapshotError::Other("No review base available.".to_owned()))?;
            let sha = resolve_commit(runner, &label)
                .ok_or_else(|| SnapshotError::Other("No review base available.".to_owned()))?;
            Ok((label, sha))
        }
    }
}

/// Compute the common ancestor of the two resolved commits.
fn merge_base(
    runner: &GitRunner,
    base_sha: &str,
    head: &str,
    label: &str,
) -> Result<String, SnapshotError> {
    let output = runner.run_output(&["merge-base", base_sha, head], 4096)?;
    if !output.success || output.truncated {
        return Err(SnapshotError::Other(format!(
            "No merge base available for {label}."
        )));
    }
    let sha = trim_text(&output.stdout);
    if is_hex_oid(&sha) {
        Ok(sha)
    } else {
        Err(SnapshotError::Other(format!(
            "No merge base available for {label}."
        )))
    }
}

/// Tracked changes for a committed range or between a single ref and the
/// working tree, with rename/copy detection.
#[derive(Default)]
struct TrackedChanges {
    entries: Vec<StatusEntry>,
    stats: HashMap<String, NumstatEntry>,
    truncated: bool,
}

fn collect_tracked(
    runner: &GitRunner,
    diff_ref: &str,
    ignore_whitespace: bool,
    policy: guarded::Policy<'_>,
    selection: Option<crate::review::ReviewSlice<'_>>,
) -> Result<TrackedChanges, SnapshotError> {
    guarded::root(policy)?;
    let mut name_args: Vec<&str> = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=all",
        "-M",
        "-C",
        "--find-copies-harder",
        "--relative",
    ];
    if ignore_whitespace {
        // T102: `git diff -w --name-status` omits files whose only change is
        // whitespace, so they never become pending files at all.
        name_args.push("--ignore-all-space");
    }
    name_args.extend(["--name-status", "-z", diff_ref, "--", "."]);
    let name_output = runner.run_output(&name_args, MAX_REVIEW_GIT_LIST_BYTES)?;
    if !name_output.success && !name_output.truncated {
        return Err(runner.failure(&name_args, &name_output));
    }
    let (mut entries, mut truncated) =
        parse_name_status(&name_output.stdout, name_output.truncated)?;
    // Defense in depth: only workspace-relative paths that pass the shared
    // path validator are ever joined to the workspace or passed to Git.
    // Git may reorder a diff. Always page by the destination path in
    // the same order used by merge_pending. Old paths remain policy inputs.
    entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let mut visible = 0;
    entries.retain(|entry| {
        if selection.is_some_and(|scope| !scope.includes(&entry.path, entry.old_path.as_deref())) {
            return false;
        }
        // A guarded client may perform filesystem checks on each endpoint.
        // Stop calling it after the first visible overflow or deadline.
        if policy.is_some() && (visible > MAX_REVIEW_FILES || Instant::now() >= runner.deadline) {
            truncated = true;
            return false;
        }
        // Git paths are bytes; lossy decoding of an invalid-UTF-8 filename is
        // not a usable pathspec, so skip and flag it as an omission.
        let path_ok =
            !entry.path.contains('\u{FFFD}') && validate_relative_path(&entry.path).is_ok();
        let old_ok = entry
            .old_path
            .as_deref()
            .is_none_or(|old| !old.contains('\u{FFFD}') && validate_relative_path(old).is_ok());
        let keep = path_ok && old_ok;
        if !keep {
            truncated = true;
        }
        let keep = keep && guarded::allowed(policy, &entry.path, entry.old_path.as_deref());
        visible += usize::from(keep);
        keep
    });

    let mut numstat_args: Vec<&str> = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=all",
        "-M",
        "-C",
        "--find-copies-harder",
        "--relative",
    ];
    if ignore_whitespace {
        // Same filter as the listing/diff so counts match the visible patch.
        numstat_args.push("--ignore-all-space");
    }
    numstat_args.extend(["--numstat", "-z", diff_ref, "--"]);
    if policy.is_some() {
        truncated |= entries.len() > MAX_REVIEW_FILES;
        // The extra name establishes continuation only. Do not request
        // numstats or a patch for it until the user opens the next page.
        let selected = &entries[..entries.len().min(MAX_REVIEW_FILES)];
        let stats = guarded::stats(runner, &numstat_args, selected, policy, &mut truncated)?;
        return Ok(TrackedChanges {
            entries,
            stats,
            truncated,
        });
    }
    numstat_args.push(".");
    let numstat_output = runner.run_output(&numstat_args, MAX_REVIEW_GIT_LIST_BYTES)?;
    if !numstat_output.success && !numstat_output.truncated {
        return Err(runner.failure(&numstat_args, &numstat_output));
    }
    let (stats, omitted) = parse_numstat(&numstat_output.stdout, numstat_output.truncated)?;
    truncated |= omitted;

    Ok(TrackedChanges {
        entries,
        stats,
        truncated,
    })
}

/// One porcelain v1 record from status --no-renames. Never skip empty
/// fields or reinterpret a second path as a separate status.
fn worktree_status(chunk: &[u8]) -> Result<(&[u8], &[u8]), SnapshotError> {
    if chunk.len() < 4
        || chunk[2] != b' '
        || !matches!(
            &chunk[..2],
            b"??"
                | b"!!"
                | b"DD"
                | b"AU"
                | b"UD"
                | b"UA"
                | b"DU"
                | b"AA"
                | b"UU"
                | b"D "
                | [b' ', b'M' | b'T' | b'D' | b'A']
                | [b'M' | b'A' | b'T', b' ' | b'M' | b'T' | b'D']
        )
    {
        return Err(SnapshotError::Git(
            "Git returned an invalid worktree status.".to_owned(),
        ));
    }
    Ok((&chunk[..2], &chunk[3..]))
}

const WORKTREE_STATUS: [&str; 8] = [
    "status",
    "--porcelain=v1",
    "--ignore-submodules=all",
    "-z",
    "--untracked-files=all",
    "--no-renames",
    "--",
    ".",
];

/// Workspace-relative paths from `git status --porcelain=v1 -z`.
///
/// With `untracked_only` only `??` entries are returned (the tracked side is
/// covered by `git diff HEAD`). Without it every status entry is returned,
/// which is what the unborn-HEAD path uses: there is no baseline commit, so
/// every existing file with any status becomes an added file. Paths are
/// converted from Git's repository-root-relative status output to workspace
/// relative paths (important when the workspace is a subdirectory).
fn collect_worktree_paths(
    runner: &GitRunner,
    repo: &RepoContext,
    untracked_only: bool,
    policy: guarded::Policy<'_>,
    selection: Option<crate::review::ReviewSlice<'_>>,
) -> Result<(Vec<String>, bool), SnapshotError> {
    guarded::root(policy)?;
    let args = WORKTREE_STATUS;
    let output = runner.run_output(&args, MAX_REVIEW_GIT_LIST_BYTES)?;
    if !output.success && !output.truncated {
        return Err(runner.failure(&args, &output));
    }
    let mut records = GitRecords::new(&output.stdout, output.truncated);
    let mut paths: Vec<String> = Vec::new();
    while let Some(chunk) = records.next_token()? {
        if policy.is_some() && Instant::now() >= runner.deadline {
            records.omitted = true;
            break;
        }
        let (code, path) = worktree_status(chunk)?;
        if code == b"!!" || (untracked_only && code != b"??") {
            continue;
        }
        let Some(raw) = records.path(path) else {
            continue;
        };
        if raw.contains('\u{FFFD}') {
            records.omitted = true;
            continue;
        }
        let Some(relative) = strip_workspace_prefix(repo, raw) else {
            continue;
        };
        if selection.is_some_and(|scope| !scope.includes(&relative, None)) {
            continue;
        }
        if validate_relative_path(&relative).is_err() {
            records.omitted = true;
            continue;
        }
        paths.push(relative);
    }
    // Status groups tracked and untracked entries separately on an unborn
    // branch. Merge those groups before counting visible entries. The input
    // is still bounded by the same status listing byte and time budgets.
    paths.sort_unstable();
    paths.dedup();
    let mut visible = 0;
    paths.retain(|path| {
        if policy.is_some() && (visible > MAX_REVIEW_FILES || Instant::now() >= runner.deadline) {
            records.omitted = true;
            return false;
        }
        if !guarded::allowed(policy, path, None) {
            return false;
        }
        match std::fs::symlink_metadata(repo.workspace.join(path)) {
            Ok(metadata) if metadata.is_dir() => {
                records.omitted = true;
                return false;
            }
            Err(_) if !untracked_only => return false,
            _ => {}
        }
        visible += 1;
        true
    });
    Ok((paths, records.omitted))
}

/// Convert a repository-root-relative status path into a workspace-relative
/// one; paths outside the workspace are ignored.
fn strip_workspace_prefix(repo: &RepoContext, raw: &str) -> Option<String> {
    if repo.runner.prefix.is_empty() {
        return Some(raw.to_owned());
    }
    raw.strip_prefix(&repo.runner.prefix).map(str::to_owned)
}

/// Gather current branch, candidate base refs and the auto default base.
fn inspect_repo(runner: &GitRunner) -> ReviewGitInfo {
    inspect_with(&mut |args, cap| runner.run_output(args, cap))
}

// Route each discovery step through the caller so an authorized reader
// can check the actual arguments without duplicating default selection.
type Discovery<'a> = dyn FnMut(&[&str], usize) -> Result<GitOutput, SnapshotError> + 'a;

fn inspect_with(run: &mut Discovery<'_>) -> ReviewGitInfo {
    let current_branch = current_branch(run);
    let local_branches = local_branch_names(run);
    let remote_branches = remote_branch_names(run);
    let primary = primary_remote(run);

    let mut candidates: Vec<String> = Vec::new();
    if let Some(remote) = &primary {
        if let Some(target) = symbolic_ref(run, &format!("refs/remotes/{remote}/HEAD")) {
            if let Some(name) = target.strip_prefix("refs/remotes/") {
                candidates.push(name.to_owned());
            }
        }
    }
    if let Some(configured) = configured_init_branch(run) {
        if local_branches.iter().any(|branch| branch == &configured) {
            candidates.push(configured);
        }
    }
    for root_name in ["main", "master"] {
        if local_branches.iter().any(|branch| branch == root_name) {
            candidates.push(root_name.to_owned());
        }
    }
    if let Some(remote) = &primary {
        for root_name in ["main", "master"] {
            let label = format!("{remote}/{root_name}");
            if remote_branches.iter().any(|branch| branch == &label) {
                candidates.push(label);
            }
        }
    }
    if let Some(upstream) = upstream_branch(run) {
        candidates.push(upstream);
    }
    let mut seen: Vec<String> = Vec::new();
    candidates.retain(|candidate| {
        if seen.iter().any(|existing| existing == candidate) {
            false
        } else {
            seen.push(candidate.clone());
            true
        }
    });
    let default_base = candidates
        .iter()
        .find(|candidate| resolve_with(run, candidate).is_some())
        .cloned();

    let mut bases: Vec<String> = Vec::new();
    if let Some(default) = &default_base {
        bases.push(default.clone());
    }
    for branch in &local_branches {
        if current_branch.as_deref() == Some(branch.as_str()) {
            continue;
        }
        if bases.iter().any(|existing| existing == branch) {
            continue;
        }
        bases.push(branch.clone());
    }
    for branch in &remote_branches {
        if bases.iter().any(|existing| existing == branch) {
            continue;
        }
        bases.push(branch.clone());
    }
    bases.truncate(MAX_REVIEW_BASES);

    ReviewGitInfo {
        is_git: true,
        current_branch,
        bases,
        default_base,
    }
}

fn symbolic_ref(run: &mut Discovery<'_>, reference: &str) -> Option<String> {
    let output = run(&["symbolic-ref", "--quiet", reference], 4096).ok()?;
    if !output.success || output.truncated {
        return None;
    }
    let text = trim_text(&output.stdout);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn current_branch(run: &mut Discovery<'_>) -> Option<String> {
    let output = run(&["symbolic-ref", "--quiet", "--short", "HEAD"], 4096).ok()?;
    if !output.success || output.truncated {
        return None;
    }
    let text = trim_text(&output.stdout);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn local_branch_names(run: &mut Discovery<'_>) -> Vec<String> {
    let output = run(
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname:short)",
            "refs/heads",
        ],
        256 * 1024,
    )
    .ok();
    let Some(output) = output else {
        return Vec::new();
    };
    if !output.success {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn remote_branch_names(run: &mut Discovery<'_>) -> Vec<String> {
    let output = run(
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname:short)%00%(symref)",
            "refs/remotes",
        ],
        256 * 1024,
    )
    .ok();
    let Some(output) = output else {
        return Vec::new();
    };
    if !output.success {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(2, '\0');
            let name = parts.next().unwrap_or("").trim();
            let symref = parts.next().unwrap_or("");
            if name.is_empty() || !symref.is_empty() {
                return None;
            }
            Some(name.to_owned())
        })
        .collect()
}

fn primary_remote(run: &mut Discovery<'_>) -> Option<String> {
    let output = run(&["remote"], 64 * 1024).ok()?;
    if !output.success {
        return None;
    }
    let remotes: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    if remotes.iter().any(|remote| remote == "origin") {
        return Some("origin".to_owned());
    }
    if remotes.len() == 1 {
        return remotes.first().cloned();
    }
    if remotes.iter().any(|remote| remote == "upstream") {
        return Some("upstream".to_owned());
    }
    remotes.first().cloned()
}

fn configured_init_branch(run: &mut Discovery<'_>) -> Option<String> {
    let output = run(&["config", "--get", "init.defaultBranch"], 4096).ok()?;
    if !output.success || output.truncated {
        return None;
    }
    let text = trim_text(&output.stdout);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn upstream_branch(run: &mut Discovery<'_>) -> Option<String> {
    let output = run(
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
        4096,
    )
    .ok()?;
    if !output.success || output.truncated {
        return None;
    }
    let text = trim_text(&output.stdout);
    if text.is_empty() || text == "@{upstream}" {
        None
    } else {
        Some(text)
    }
}

// ===========================================================================
// Tests — real temporary Git repositories (T68). Every test builds its own
// repo under a `TempDir`, configures a local identity under an isolated global
// config for setup commands and never touches $HOME or the network.
// ===========================================================================
#[cfg(test)]
mod records_tests;

#[cfg(test)]
mod tests {
    mod base_tests;
    mod commands;
    mod committed;
    mod isolation_tests;
    mod paging;
    use super::*;
    use tempfile::TempDir;

    struct RepoFixture {
        root: PathBuf,
        workspace: PathBuf,
        _temp: TempDir,
    }

    impl RepoFixture {
        fn new() -> Self {
            Self::with_default_branch("main")
        }

        fn with_default_branch(branch: &str) -> Self {
            let temp = tempfile::tempdir().expect("temp dir");
            let root = temp.path().to_path_buf();
            let workspace = root.join("repo");
            std::fs::create_dir_all(&workspace).expect("create repo dir");
            let fixture = Self {
                root,
                workspace,
                _temp: temp,
            };
            fixture.git(&["init", "-q", "-b", branch]);
            fixture.git(&["config", "user.email", "review@example.com"]);
            fixture.git(&["config", "user.name", "Review Test"]);
            fixture.git(&["config", "commit.gpgsign", "false"]);
            fixture
        }

        fn git(&self, args: &[&str]) -> String {
            git_in(&self.workspace, args)
        }

        fn write(&self, relative: &str, content: &str) {
            write_bytes(&self.workspace, relative, content.as_bytes());
        }

        fn write_bytes(&self, relative: &str, content: &[u8]) {
            write_bytes(&self.workspace, relative, content);
        }

        fn remove(&self, relative: &str) {
            std::fs::remove_file(self.workspace.join(relative)).expect("remove workspace file");
        }

        fn commit(&self, message: &str) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", message]);
        }

        fn review(&self, source: ReviewSource, base: Option<&str>) -> SessionReview {
            self.review_with(source, base, false)
        }

        /// T102: review with the optional `git diff -w` filter.
        fn review_with(
            &self,
            source: ReviewSource,
            base: Option<&str>,
            ignore_whitespace: bool,
        ) -> SessionReview {
            review_git_changes_with_options(
                &self.workspace,
                Uuid::new_v4(),
                source,
                base,
                GitReviewOptions { ignore_whitespace },
            )
            .expect("review succeeds")
        }
    }

    fn managed_status_fixture() -> (RepoFixture, PathBuf, PathBuf) {
        let fixture = RepoFixture::new();
        fixture.write("visible", "original\n");
        fixture.write("private", "original\n");
        fixture.commit("base");
        let canonical = fixture.workspace.canonicalize().expect("canonical project");
        let primary = GitWorktreePath::new(&canonical).expect("project");
        let main = primary.as_path().to_path_buf();
        let root = main
            .parent()
            .expect("home")
            .join("worktrees")
            .join(crate::snapshots::workspace_hash(&main))
            .join("fix-1");
        std::fs::create_dir_all(root.parent().expect("managed parent")).expect("directory");
        fixture.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "truongcode/fix-1",
            &root.to_string_lossy(),
            "main",
        ]);
        write_bytes(&root, "visible", b"modified\n");
        (fixture, root, main)
    }

    #[test]
    fn listed_status_managed_uses_only_the_requested_worktree_index() {
        let (fixture, root, main) = managed_status_fixture();
        fixture.write("private", "modified in main\n");
        write_bytes(&root, "added", b"new\n");
        git_in(&root, &["add", "--", "added"]);
        write_bytes(&root, "another", b"unlisted\n");
        let before = dir_digest(&fixture.root);
        let status = listed_worktree_status(
            &root,
            &main,
            &["added", "visible", "private"],
            |_| true,
            |_| true,
        )
        .expect("verified status");
        assert_eq!(status.changes, [(0, "A ".to_owned()), (1, " M".to_owned())]);
        assert!(!status.partial);
        assert_eq!(before, dir_digest(&fixture.root));
        assert!(listed_git_status(&root, &["visible"], |_| true, |_| true).is_err());
        assert!(
            listed_worktree_status(&root, &fixture.root, &["visible"], |_| true, |_| true).is_err()
        );
        for path in [
            ".git/worktrees",
            ".git/worktrees/fix-1/index",
            ".git/worktrees/fix-1/gitdir",
            ".git/worktrees/fix-1/HEAD",
            ".git/refs/heads/truongcode/fix-1",
            ".git/config",
            ".git",
        ] {
            assert!(
                listed_worktree_status(&root, &main, &["visible"], |p| p != path, |_| true)
                    .is_err()
            );
        }
    }

    #[test]
    fn listed_status_managed_never_follows_replaced_or_forged_links() {
        let (_fixture, root, main) = managed_status_fixture();
        let admin = main.join(".git/worktrees/fix-1");
        let check = || listed_worktree_status(&root, &main, &["visible"], |_| true, |_| true);
        assert!(check().is_ok());
        for (file, replacement) in [
            (admin.join("HEAD"), "ref: refs/heads/main\n"),
            (admin.join("commondir"), "../other\n"),
            (admin.join("gitdir"), "../sibling/.git\n"),
            (root.join(".git"), "gitdir: ../sibling/admin\n"),
        ] {
            let old = std::fs::read(&file).expect("metadata");
            std::fs::write(&file, replacement).expect("bad metadata");
            assert!(check().is_err(), "mismatch accepted");
            std::fs::write(&file, old).expect("restore");
        }
        let redirected = listed_worktree_status(
            &root,
            &main,
            &["visible"],
            |_| true,
            |command| {
                if command.contains(" -- visible") {
                    std::fs::write(admin.join("gitdir"), "changed\n").expect("changed on dispatch");
                }
                true
            },
        );
        assert!(redirected.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn listed_status_managed_refuses_metadata_symlinks_with_matching_contents() {
        let (fixture, root, main) = managed_status_fixture();
        let admin = main.join(".git/worktrees/fix-1");
        let check = || listed_worktree_status(&root, &main, &["visible"], |_| true, |_| true);
        let saved = fixture.root.join("original");
        for file in [
            root.join(".git"),
            admin.join("gitdir"),
            admin.join("index"),
            admin.join("commondir"),
            admin.join("HEAD"),
            main.join(".git/config"),
            admin,
        ] {
            std::fs::rename(&file, &saved).expect("move metadata");
            std::os::unix::fs::symlink(&saved, &file).expect("link");
            assert!(check().is_err(), "link to original metadata must fail");
            std::fs::remove_file(&file).expect("unlink");
            std::fs::rename(&saved, &file).expect("restore untouched metadata");
        }
        assert!(check().is_ok());
    }

    #[test]
    fn listed_status_restricts_rows_and_keeps_the_worktree_and_index_untouched() {
        let fixture = RepoFixture::new();
        fixture.git(&["config", "core.autocrlf", "false"]);
        for name in [
            "one",
            "two",
            "src/white space",
            "private",
            "other",
            ".secret",
        ] {
            fixture.write(name, "initial\n");
        }
        fixture.write(".gitignore", "ignore-me\n");
        fixture.commit("initial");
        for name in [
            "one",
            "two",
            "private",
            "other",
            ".secret",
            "ignore-me",
            "-option",
            "設計",
        ] {
            fixture.write(name, "changed bytes\n");
        }
        fixture.git(&["add", "--", "two", "-option"]);
        fixture.write("two", "changed again\n");
        let before = dir_digest(&fixture.workspace);
        let requests = std::cell::RefCell::new(Vec::new());
        let status = listed_git_status(
            &fixture.workspace,
            &[
                "one",
                "src/white space",
                "two",
                "-option",
                "設計",
                ".secret",
                "private",
                "../outside",
            ],
            |path| path != "private",
            |cmd| {
                requests.borrow_mut().push(cmd.to_string());
                true
            },
        )
        .expect("listed status");
        assert!(status.partial);
        assert_eq!(
            status.changes,
            [
                (0, " M".into()),
                (2, "MM".into()),
                (3, "A ".into()),
                (4, "??".into())
            ]
        );
        let commands = requests.borrow();
        assert_eq!(
            commands
                .iter()
                .filter(|cmd| cmd.contains(" --no-renames --"))
                .count(),
            1
        );
        for private in [".secret", "ignore-me", "private", "other", "outside"] {
            assert!(!commands.iter().any(|cmd| cmd.contains(private)));
        }
        assert_eq!(before, dir_digest(&fixture.workspace));
    }

    #[test]
    fn listed_status_preserves_merge_conflicts_and_literal_paths() {
        let fixture = RepoFixture::new();
        fixture.write("conflict", "one\n");
        fixture.commit("base");
        fixture.git(&["checkout", "-q", "-b", "other"]);
        fixture.write("conflict", "two\n");
        fixture.commit("other");
        fixture.git(&["checkout", "-q", "main"]);
        fixture.write("conflict", "three\n");
        fixture.commit("main");
        let merge = git_process(Some(&fixture.workspace))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null_config())
            .args(["merge", "--no-edit", "other"])
            .output()
            .expect("synthetic conflict");
        assert!(!merge.status.success());
        fixture.write("[ab]", "literal");
        fixture.write("a", "other");
        let status = listed_git_status(
            &fixture.workspace,
            &["conflict", "[ab]"],
            |_| true,
            |_| true,
        )
        .expect("conflict");
        assert_eq!(status.changes, [(0, "UU".into()), (1, "??".into())]);
        assert!(!status.partial);
    }

    #[test]
    fn listed_status_refuses_redirection_or_denials_and_rechecks_before_returning() {
        let fixture = RepoFixture::new();
        fixture.write("src/example", "nothing secret");
        fixture.commit("base");
        fixture.write("src/example", "new version");
        let check = |path: &Path| listed_git_status(path, &["src/example"], |_| true, |_| true);
        assert!(check(&fixture.workspace.join("src")).is_err());
        assert!(check(&fixture.root).is_err());
        let linked = fixture.root.join("linked");
        fixture.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "link",
            &linked.to_string_lossy(),
            "main",
        ]);
        assert!(check(&linked).is_err());
        for denied in [".", ".git", ".git/HEAD", ".git/index", ".git/config"] {
            assert!(listed_git_status(
                &fixture.workspace,
                &["src/example"],
                |path| path != denied,
                |_| true
            )
            .is_err());
        }
        for denied in [
            "git",
            "git config",
            "core.autocrlf",
            "git status",
            "git status --porcelain=v1",
            " -- src/example",
        ] {
            assert!(listed_git_status(
                &fixture.workspace,
                &["src/example"],
                |_| true,
                |cmd| !cmd.contains(denied)
            )
            .is_err());
        }
        let checks = std::cell::Cell::new(0);
        let lost = listed_git_status(
            &fixture.workspace,
            &["src/example"],
            |path| {
                if path != "." {
                    return true;
                }
                checks.set(checks.get() + 1);
                checks.get() < 3
            },
            |_| true,
        );
        assert!(lost.is_err());
        assert_eq!(checks.get(), 3);
    }

    #[test]
    fn listed_status_never_invokes_fsmonitor_or_external_filters() {
        let fixture = RepoFixture::new();
        fixture.write("test.txt", "old\n");
        fixture.write(".gitattributes", "*.txt filter=probe\n");
        fixture.commit("base");
        fixture.write("test.txt", "different\n");
        fixture.git(&["config", "core.fsmonitor", "echo unsafe > monitor-ran"]);
        let check = || listed_git_status(&fixture.workspace, &["test.txt"], |_| true, |_| true);
        assert_eq!(
            check().expect("fsmonitor disabled").changes,
            [(0, " M".into())]
        );
        assert!(!fixture.workspace.join("monitor-ran").exists());
        fixture.git(&["config", "filter.probe.clean", "echo unsafe > filter-ran"]);
        assert!(check().is_err());
        assert!(!fixture.workspace.join("filter-ran").exists());
    }

    fn git_in(directory: &Path, args: &[&str]) -> String {
        let output = git_process(Some(directory))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null_config())
            .env("LC_ALL", "C")
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "`git {}` failed: {}\n{}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim(),
            String::from_utf8_lossy(&output.stdout).trim()
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn null_config() -> &'static str {
        if cfg!(windows) {
            "NUL"
        } else {
            "/dev/null"
        }
    }

    fn write_bytes(workspace: &Path, relative: &str, content: &[u8]) {
        let path = workspace.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(&path, content).expect("write file");
    }

    fn numbered(prefix: &str, lines: usize) -> String {
        let mut out = String::new();
        for index in 0..lines {
            out.push_str(&format!("{prefix} line {index:02}\n"));
        }
        out
    }

    fn file<'a>(review: &'a SessionReview, path: &str) -> &'a ReviewFile {
        review
            .files
            .iter()
            .find(|file| file.path == path)
            .unwrap_or_else(|| panic!("review is missing `{path}`: {:?}", review.files))
    }

    fn paths(review: &SessionReview) -> Vec<&str> {
        review.files.iter().map(|file| file.path.as_str()).collect()
    }

    /// Deterministic recursive digest: relative path → bytes (covers the whole
    /// workspace including `.git`, so any write, lock or index refresh shows).
    fn dir_digest(root: &Path) -> Vec<(String, Vec<u8>)> {
        fn walk(root: &Path, directory: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            let mut entries: Vec<_> = std::fs::read_dir(directory)
                .expect("read dir")
                .map(|entry| entry.expect("entry"))
                .collect();
            entries.sort_by_key(|entry| entry.path());
            for entry in entries {
                let path = entry.path();
                let metadata = std::fs::symlink_metadata(&path).expect("metadata");
                if metadata.is_dir() {
                    walk(root, &path, out);
                } else if metadata.file_type().is_symlink() {
                    let relative = path
                        .strip_prefix(root)
                        .expect("under root")
                        .to_string_lossy()
                        .replace('\\', "/");
                    let target = std::fs::read_link(&path)
                        .expect("read link")
                        .to_string_lossy()
                        .into_owned();
                    out.push((relative, target.into_bytes()));
                } else {
                    let relative = path
                        .strip_prefix(root)
                        .expect("under root")
                        .to_string_lossy()
                        .replace('\\', "/");
                    out.push((relative, std::fs::read(&path).expect("read file")));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out
    }

    #[test]
    fn uncommitted_reviews_staged_unstaged_untracked_binary_and_is_read_only() {
        let fixture = RepoFixture::new();
        fixture.write(".gitignore", "ignored.txt\n");
        fixture.write("tracked.txt", "one\ntwo\n");
        fixture.write("staged.txt", "staged before\n");
        fixture.write("deleted.txt", "gone\n");
        fixture.write("keep.txt", "keep\n");
        fixture.write_bytes("tracked.bin", b"before\0binary\x01");
        fixture.commit("initial");

        // Staged modification.
        fixture.write("staged.txt", "staged after\n");
        fixture.git(&["add", "staged.txt"]);
        // Unstaged modification, deletion and binary modification.
        fixture.write("tracked.txt", "one\nTWO\n");
        fixture.remove("deleted.txt");
        fixture.write_bytes("tracked.bin", b"after\0binary\x02");
        // Staged new file.
        fixture.write("staged-new.txt", "fresh\n");
        fixture.git(&["add", "staged-new.txt"]);
        // Untracked: text with a space, nested path, empty file, binary and
        // invalid UTF-8.
        fixture.write("new file.txt", "alpha\nbeta\n");
        fixture.write("sub/notes/new.md", "hello\n");
        fixture.write("empty.txt", "");
        fixture.write_bytes("image.bin", b"png\0data");
        fixture.write_bytes("latin1.txt", b"caf\xe9\n");
        // Ignored files never appear.
        fixture.write("ignored.txt", "ignore me\n");
        fixture.write("sub/ignored.log", "ignored log\n");
        fixture.git(&["config", "status.showUntrackedFiles", "no"]);
        fixture.write(".git/info/exclude", "*.log\n");

        let workspace_before = dir_digest(&fixture.workspace);
        let review = fixture.review(ReviewSource::Uncommitted, None);

        assert_eq!(review.source, ReviewSource::Uncommitted);
        assert_eq!(review.label.as_deref(), Some("Working tree"));
        assert!(review.base.is_none());
        assert!(review.baseline.is_none());
        assert!(review.is_git);
        assert_eq!(review.current_branch.as_deref(), Some("main"));
        assert_eq!(review.bases, vec!["main".to_owned()]);
        assert_eq!(
            paths(&review),
            vec![
                "deleted.txt",
                "empty.txt",
                "image.bin",
                "latin1.txt",
                "new file.txt",
                "staged-new.txt",
                "staged.txt",
                "sub/notes/new.md",
                "tracked.bin",
                "tracked.txt",
            ]
        );
        assert!(!paths(&review).contains(&"ignored.txt"));
        assert!(!paths(&review).contains(&"sub/ignored.log"));
        assert!(!paths(&review).contains(&"keep.txt"));

        let deleted = file(&review, "deleted.txt");
        assert_eq!(deleted.status, ReviewFileStatus::Deleted);
        assert_eq!((deleted.additions, deleted.deletions), (0, 1));
        assert!(deleted.diff.contains("-gone"));
        assert!(deleted.diff.contains("+++ /dev/null"));
        assert!(!deleted.binary && !deleted.truncated);
        assert!(deleted.old_path.is_none());

        let empty = file(&review, "empty.txt");
        assert_eq!(empty.status, ReviewFileStatus::Added);
        assert_eq!((empty.additions, empty.deletions), (0, 0));
        assert!(empty.diff.contains("new file mode 100644"));
        assert!(!empty.binary && !empty.truncated);

        let image = file(&review, "image.bin");
        assert_eq!(image.status, ReviewFileStatus::Added);
        assert!(image.binary);
        assert!(image.diff.is_empty());
        assert_eq!((image.additions, image.deletions), (0, 0));
        assert!(!image.truncated);

        let latin1 = file(&review, "latin1.txt");
        assert_eq!(latin1.status, ReviewFileStatus::Added);
        assert!(latin1.binary, "invalid UTF-8 is treated as binary");
        assert!(latin1.diff.is_empty());

        let spaced = file(&review, "new file.txt");
        assert_eq!(spaced.status, ReviewFileStatus::Added);
        assert_eq!((spaced.additions, spaced.deletions), (2, 0));
        assert!(spaced.diff.contains("+alpha") && spaced.diff.contains("+beta"));
        assert!(spaced.diff.contains("new file mode 100644"));
        assert!(spaced.diff.contains("--- /dev/null"));
        assert!(!spaced.binary && !spaced.truncated);

        let nested = file(&review, "sub/notes/new.md");
        assert_eq!(nested.status, ReviewFileStatus::Added);
        assert!(nested.diff.contains("+hello"));

        let staged_new = file(&review, "staged-new.txt");
        assert_eq!(staged_new.status, ReviewFileStatus::Added);
        assert_eq!((staged_new.additions, staged_new.deletions), (1, 0));
        assert!(staged_new.diff.contains("+fresh"));

        // Staged change: one net diff for the file, not a repeated staged +
        // unstaged pair.
        let staged = file(&review, "staged.txt");
        assert_eq!(staged.status, ReviewFileStatus::Modified);
        assert_eq!((staged.additions, staged.deletions), (1, 1));
        assert!(staged.diff.contains("-staged before") && staged.diff.contains("+staged after"));
        assert_eq!(staged.diff.matches("diff --git").count(), 1);

        let tracked_bin = file(&review, "tracked.bin");
        assert_eq!(tracked_bin.status, ReviewFileStatus::Modified);
        assert!(tracked_bin.binary);
        assert!(tracked_bin.diff.is_empty());

        let tracked = file(&review, "tracked.txt");
        assert_eq!(tracked.status, ReviewFileStatus::Modified);
        assert_eq!((tracked.additions, tracked.deletions), (1, 1));
        assert!(tracked.diff.contains("-two") && tracked.diff.contains("+TWO"));
        assert!(tracked.diff.contains("--- a/tracked.txt"));
        assert!(tracked.diff.contains("+++ b/tracked.txt"));

        assert_eq!(
            (
                review.totals.files,
                review.totals.additions,
                review.totals.deletions,
                review.totals.truncated,
            ),
            (10, 6, 3, false)
        );

        // Read-only: workspace, `.git` (index + objects + config + info) and the
        // absence of lock/temp files are unchanged by the review.
        assert_eq!(dir_digest(&fixture.workspace), workspace_before);
        assert!(!fixture.workspace.join(".git/index.lock").exists());
        assert!(!fixture.workspace.join(".git/HEAD.lock").exists());
    }

    #[test]
    fn uncommitted_handles_an_unborn_head_without_commits() {
        let fixture = RepoFixture::new();
        fixture.write("a.txt", "first\n");
        fixture.git(&["add", "a.txt"]);
        // Edit after staging: the worktree bytes are what the review shows.
        fixture.write("a.txt", "second\n");
        fixture.write("b.txt", "bee\n");
        fixture.write("sub/c.txt", "sea\n");
        fixture.git(&["add", "sub/c.txt"]);
        // Staged then removed again: no net file against the empty tree.
        fixture.write("vanished.txt", "temp\n");
        fixture.git(&["add", "vanished.txt"]);
        fixture.remove("vanished.txt");

        let before = dir_digest(&fixture.workspace);
        let review = fixture.review(ReviewSource::Uncommitted, None);
        assert_eq!(review.source, ReviewSource::Uncommitted);
        assert_eq!(review.label.as_deref(), Some("Working tree"));
        assert!(review.baseline.is_none());
        assert!(review.is_git);
        assert_eq!(review.current_branch.as_deref(), Some("main"));
        assert!(review.bases.is_empty(), "an unborn branch has no base refs");
        assert_eq!(paths(&review), vec!["a.txt", "b.txt", "sub/c.txt"]);
        for path in ["a.txt", "b.txt", "sub/c.txt"] {
            let entry = file(&review, path);
            assert_eq!(entry.status, ReviewFileStatus::Added);
            assert!(!entry.binary);
            assert!(!entry.truncated);
            assert!(entry.diff.contains("new file mode 100644"));
            assert!(entry.diff.contains("--- /dev/null"));
        }
        assert!(
            file(&review, "a.txt").diff.contains("+second"),
            "worktree content wins over the staged snapshot"
        );
        assert!(!file(&review, "a.txt").diff.contains("+first"));
        assert_eq!((review.totals.additions, review.totals.deletions), (3, 0));
        assert_eq!(review.totals.files, 3);
        assert!(!review.totals.truncated);
        assert_eq!(dir_digest(&fixture.workspace), before);
        assert!(!fixture.workspace.join(".git/index.lock").exists());

        // Branch review needs a commit to compare against: clean error.
        let error = review_git_changes(
            &fixture.workspace,
            Uuid::new_v4(),
            ReviewSource::Branch,
            None,
        )
        .expect_err("unborn branch review must fail cleanly");
        assert!(
            error.to_string().contains("No commits yet"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn clean_non_git_and_auto_base_on_the_current_branch() {
        let fixture = RepoFixture::new();
        fixture.write("a.txt", "a\n");
        fixture.commit("initial");

        let clean = fixture.review(ReviewSource::Uncommitted, None);
        assert!(clean.files.is_empty());
        assert_eq!(clean.totals.files, 0);
        assert!(!clean.totals.truncated);
        assert_eq!(clean.label.as_deref(), Some("Working tree"));
        assert!(clean.is_git);

        // Branch review on the base branch itself compares HEAD with the
        // worktree, so uncommitted edits still show up (no double counting).
        fixture.write("a.txt", "a changed\n");
        let on_main = fixture.review(ReviewSource::Branch, None);
        assert_eq!(on_main.base.as_deref(), Some("main"));
        assert_eq!(on_main.label.as_deref(), Some("vs main"));
        assert_eq!(paths(&on_main), vec!["a.txt"]);
        assert_eq!(on_main.files[0].status, ReviewFileStatus::Modified);
        assert!(on_main.files[0].diff.contains("+a changed"));

        // Non-Git workspace: clean error for both Git sources and harmless
        // metadata for a session review.
        let non_git = tempfile::tempdir().expect("non-git temp dir");
        std::fs::write(non_git.path().join("plain.txt"), "plain\n").expect("write plain file");
        for source in [ReviewSource::Uncommitted, ReviewSource::Branch] {
            let error = review_git_changes(non_git.path(), Uuid::new_v4(), source, None)
                .expect_err("non-git workspace must fail cleanly");
            assert_eq!(error.to_string(), "Not a git repository.", "{error}");
        }
        let info = review_git_metadata(non_git.path());
        assert!(!info.is_git);
        assert!(info.current_branch.is_none());
        assert!(info.bases.is_empty());

        // A missing workspace path is a clean error too, not a panic.
        let missing = non_git.path().join("does-not-exist");
        let error = review_git_changes(&missing, Uuid::new_v4(), ReviewSource::Uncommitted, None)
            .expect_err("missing workspace");
        assert!(error.to_string().contains("not accessible"), "{error}");
    }

    #[test]
    fn uncommitted_detects_staged_renames_and_copies() {
        let fixture = RepoFixture::new();
        fixture.write("old.txt", &numbered("old", 20));
        fixture.write("source.txt", &numbered("source", 20));
        fixture.commit("initial");

        fixture.git(&["mv", "old.txt", "new.txt"]);
        let mut renamed = numbered("old", 20);
        renamed.push_str("old line 21\n");
        fixture.write("new.txt", &renamed);
        let mut copied = numbered("source", 20);
        copied.push_str("source line 21\n");
        fixture.write("copy.txt", &copied);
        fixture.git(&["add", "copy.txt"]);

        let review = fixture.review(ReviewSource::Uncommitted, None);
        assert_eq!(paths(&review), vec!["copy.txt", "new.txt"]);

        let rename = file(&review, "new.txt");
        assert_eq!(rename.status, ReviewFileStatus::Renamed);
        assert_eq!(rename.old_path.as_deref(), Some("old.txt"));
        assert_eq!((rename.additions, rename.deletions), (1, 0));
        assert!(!rename.binary && !rename.truncated);
        assert!(
            rename.diff.contains("rename from old.txt"),
            "{}",
            rename.diff
        );
        assert!(rename.diff.contains("rename to new.txt"), "{}", rename.diff);
        assert!(rename.diff.contains("+old line 21"));

        let copy = file(&review, "copy.txt");
        assert_eq!(copy.status, ReviewFileStatus::Added);
        assert_eq!(copy.old_path.as_deref(), Some("source.txt"));
        assert_eq!((copy.additions, copy.deletions), (1, 0));
        assert!(copy.diff.contains("copy from source.txt"), "{}", copy.diff);
        assert!(copy.diff.contains("copy to copy.txt"), "{}", copy.diff);
        assert!(copy.diff.contains("+source line 21"));

        assert_eq!(review.totals.files, 2);
        assert_eq!((review.totals.additions, review.totals.deletions), (2, 0));
        assert!(!review.totals.truncated);
    }

    #[test]
    fn branch_reviews_committed_and_uncommitted_work_against_the_merge_base() {
        let fixture = RepoFixture::new();
        fixture.write("app.txt", "v1\n");
        fixture.write("old.txt", "gone\n");
        fixture.write("lib.txt", &numbered("lib", 5));
        fixture.write("work.txt", "work\n");
        fixture.write("main-only.txt", "main\n");
        fixture.commit("initial");
        let initial = fixture.git(&["rev-parse", "HEAD"]).trim().to_owned();

        fixture.git(&["checkout", "-q", "-b", "feature"]);
        fixture.write("app.txt", "v2\n");
        fixture.remove("old.txt");
        fixture.git(&["mv", "lib.txt", "lib2.txt"]);
        let mut lib = numbered("lib", 5);
        lib.push_str("lib line 6\n");
        fixture.write("lib2.txt", &lib);
        fixture.write("feature.txt", "feature\n");
        fixture.commit("feature work");

        // Main advances after the branch diverged: its commit must NOT appear
        // in the branch review (the merge base is the initial commit).
        fixture.git(&["checkout", "-q", "main"]);
        fixture.write("main-only.txt", "main changed\n");
        fixture.commit("main moves");
        fixture.git(&["checkout", "-q", "feature"]);

        // Uncommitted + untracked work on the branch is included, matching
        // OpenCode's Branch source (merge-base → working tree).
        fixture.write("work.txt", "work dirty\n");
        fixture.write("draft.txt", "draft\n");

        let review = fixture.review(ReviewSource::Branch, None);
        assert_eq!(review.source, ReviewSource::Branch);
        assert_eq!(review.base.as_deref(), Some("main"));
        assert_eq!(review.label.as_deref(), Some("vs main"));
        assert_eq!(review.current_branch.as_deref(), Some("feature"));
        assert_eq!(review.bases.first().map(String::as_str), Some("main"));
        assert!(review.is_git);
        assert!(review.baseline.is_none());
        assert_eq!(
            paths(&review),
            vec![
                "app.txt",
                "draft.txt",
                "feature.txt",
                "lib2.txt",
                "old.txt",
                "work.txt",
            ]
        );
        assert!(!paths(&review).contains(&"main-only.txt"));

        assert_eq!(file(&review, "app.txt").status, ReviewFileStatus::Modified);
        assert!(file(&review, "app.txt").diff.contains("+v2"));
        assert_eq!(file(&review, "old.txt").status, ReviewFileStatus::Deleted);
        assert_eq!(file(&review, "lib2.txt").status, ReviewFileStatus::Renamed);
        assert_eq!(
            file(&review, "lib2.txt").old_path.as_deref(),
            Some("lib.txt")
        );
        assert!(file(&review, "lib2.txt")
            .diff
            .contains("rename from lib.txt"));
        assert_eq!(file(&review, "feature.txt").status, ReviewFileStatus::Added);
        assert_eq!(file(&review, "work.txt").status, ReviewFileStatus::Modified);
        assert!(file(&review, "work.txt").diff.contains("+work dirty"));
        assert_eq!(file(&review, "draft.txt").status, ReviewFileStatus::Added);
        assert!(file(&review, "draft.txt").diff.contains("+draft"));
        assert!(!review.totals.truncated);

        // Explicit base override: a branch pointing at the same merge base.
        fixture.git(&["branch", "release", &initial]);
        let explicit = fixture.review(ReviewSource::Branch, Some("main"));
        assert_eq!(explicit.base.as_deref(), Some("main"));
        assert_eq!(paths(&explicit), paths(&review));
        let release = fixture.review(ReviewSource::Branch, Some("release"));
        assert_eq!(release.base.as_deref(), Some("release"));
        assert_eq!(release.label.as_deref(), Some("vs release"));
        assert!(
            release.bases.iter().any(|candidate| candidate == "release"),
            "explicit base missing from the selector options: {:?}",
            release.bases
        );
        assert_eq!(paths(&release), paths(&review));

        // Invalid explicit bases are clean errors and never reach Git as
        // options or revision ranges.
        for (base, expected) in [
            ("does-not-exist", "Unknown base ref `does-not-exist`."),
            ("--output=/tmp/truongcode-review", "Invalid base ref"),
            ("   ", "Base ref cannot be empty."),
            ("main\n--all", "Invalid base ref"),
        ] {
            let error = review_git_changes(
                &fixture.workspace,
                Uuid::new_v4(),
                ReviewSource::Branch,
                Some(base),
            )
            .expect_err("invalid base must be rejected");
            assert!(
                error.to_string().contains(expected),
                "base {base:?}: {error} (expected {expected:?})"
            );
        }

        // On the base branch itself the merge base is HEAD: only the working
        // tree diff remains (the dirty work.txt carried across the checkout and
        // the untracked draft), never main-only history.
        fixture.git(&["checkout", "-q", "main"]);
        let on_main = fixture.review(ReviewSource::Branch, None);
        assert_eq!(on_main.base.as_deref(), Some("main"));
        assert_eq!(paths(&on_main), vec!["draft.txt", "work.txt"]);

        // A branch with no changes against its base is a clean empty review.
        fixture.remove("draft.txt");
        fixture.write("work.txt", "work\n");
        fixture.git(&["checkout", "-q", "-b", "clean"]);
        let clean = fixture.review(ReviewSource::Branch, None);
        assert!(clean.files.is_empty());
        assert_eq!(clean.totals.files, 0);
        assert!(!clean.totals.truncated);
        assert_eq!(clean.base.as_deref(), Some("main"));
        assert_eq!(clean.label.as_deref(), Some("vs main"));
        assert_eq!(clean.current_branch.as_deref(), Some("clean"));
    }

    #[test]
    fn branch_auto_base_prefers_remote_head_then_init_branch_then_upstream() {
        // 1. A configured primary remote's HEAD wins over the local main.
        let remote = RepoFixture::new();
        remote.write("app.txt", "v1\n");
        remote.commit("initial");
        let initial = remote.git(&["rev-parse", "HEAD"]).trim().to_owned();
        remote.git(&[
            "remote",
            "add",
            "origin",
            "https://example.invalid/repo.git",
        ]);
        remote.git(&["update-ref", "refs/remotes/origin/main", &initial]);
        remote.git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ]);
        remote.git(&["checkout", "-q", "-b", "feature"]);
        remote.write("app.txt", "v2\n");
        remote.commit("feature");
        let review = remote.review(ReviewSource::Branch, None);
        assert_eq!(review.base.as_deref(), Some("origin/main"));
        assert_eq!(review.label.as_deref(), Some("vs origin/main"));
        assert_eq!(
            review.bases,
            vec!["origin/main".to_owned(), "main".to_owned()]
        );
        assert_eq!(paths(&review), vec!["app.txt"]);

        // 2. No remote: a configured init.defaultBranch selects a custom trunk.
        let trunk = RepoFixture::with_default_branch("trunk");
        trunk.write("app.txt", "v1\n");
        trunk.commit("initial");
        trunk.git(&["config", "init.defaultBranch", "trunk"]);
        trunk.git(&["checkout", "-q", "-b", "feature"]);
        trunk.write("app.txt", "v2\n");
        trunk.commit("feature");
        let review = trunk.review(ReviewSource::Branch, None);
        assert_eq!(review.base.as_deref(), Some("trunk"));
        assert_eq!(review.label.as_deref(), Some("vs trunk"));
        assert_eq!(review.bases, vec!["trunk".to_owned()]);
        assert_eq!(paths(&review), vec!["app.txt"]);

        // 3. No remote / configured name / main / master: the upstream of the
        //    current branch is the last automatic fallback.
        let upstream = RepoFixture::with_default_branch("develop");
        upstream.write("app.txt", "v1\n");
        upstream.commit("initial");
        upstream.git(&["checkout", "-q", "-b", "feature"]);
        upstream.write("app.txt", "v2\n");
        upstream.commit("feature");
        upstream.git(&["branch", "--set-upstream-to=develop", "feature"]);
        let review = upstream.review(ReviewSource::Branch, None);
        assert_eq!(review.base.as_deref(), Some("develop"));
        assert_eq!(review.label.as_deref(), Some("vs develop"));
        assert_eq!(review.bases, vec!["develop".to_owned()]);
        assert_eq!(paths(&review), vec!["app.txt"]);

        // 4. A repository with no candidate base at all reports a clean error.
        let no_base = RepoFixture::with_default_branch("wip");
        no_base.write("app.txt", "v1\n");
        no_base.commit("initial");
        no_base.git(&["checkout", "-q", "-b", "feature"]);
        let error = review_git_changes(
            &no_base.workspace,
            Uuid::new_v4(),
            ReviewSource::Branch,
            None,
        )
        .expect_err("no candidate base");
        assert_eq!(error.to_string(), "No review base available.", "{error}");
        // The selector still gets the local branches it can offer as explicit
        // bases (the current branch is omitted).
        let info = review_git_metadata(&no_base.workspace);
        assert!(info.is_git);
        assert_eq!(info.default_base, None);
        assert_eq!(info.bases, vec!["wip".to_owned()]);
        let explicit = review_git_changes(
            &no_base.workspace,
            Uuid::new_v4(),
            ReviewSource::Branch,
            Some("wip"),
        )
        .expect("explicit base works even without an auto base");
        assert_eq!(explicit.base.as_deref(), Some("wip"));
    }

    #[test]
    fn untracked_folder_scopes_before_the_caps_and_never_includes_tracked_changes() {
        let fixture = RepoFixture::new();
        fixture.write(".gitignore", "ignored.txt\n");
        fixture.write("z book[1]/tracked", "baseline\n");
        fixture.commit("baseline");
        fixture.write("z book[1]/tracked", "modified\n");
        fixture.write("z book[1]/staged", "index only\n");
        fixture.git(&["add", "--", "z book[1]/staged"]);
        fixture.write("z book[1]/ignored.txt", "ignored\n");
        fixture.write("z book[1]/再見.txt", "visible\n");
        fixture.write("z book1/decoy", "literal only\n");
        fixture.write("z book[1]-other/decoy", "sibling\n");
        for n in 0..MAX_REVIEW_FILES + 2 {
            fixture.write(&format!("a-build/bin/{n:03}.txt"), "generated\n");
        }
        fixture.write("a-build/src/later", "nested sibling\n");
        let ordinary = fixture.review(ReviewSource::Uncommitted, None);
        assert!(ordinary.totals.truncated);
        assert!(!paths(&ordinary).contains(&"z book[1]/再見.txt"));
        let index = fixture.workspace.join(".git/index");
        let saved = std::fs::read(&index).unwrap();
        let session = Uuid::new_v4();
        let read = |name| {
            UntrackedFolder::open(&fixture.workspace, name, |_| true)
                .unwrap()
                .review(session, |_| true, |_| true)
                .unwrap()
        };
        let whole = read("a-build");
        assert_eq!(whole.files.len(), MAX_REVIEW_FILES);
        assert!(whole.totals.truncated);
        let sibling = read("a-build/src");
        assert_eq!(paths(&sibling), ["a-build/src/later"]);
        let review = read("z book[1]");
        assert_eq!(review.session_id, session);
        assert_eq!(review.source, ReviewSource::Uncommitted);
        assert_eq!(paths(&review), ["z book[1]/再見.txt"]);
        assert!(review.files[0].diff.contains("+visible"));
        assert_eq!(review.totals.additions, 1);
        assert!(!review.totals.truncated);
        assert_eq!(std::fs::read(&index).unwrap(), saved);
        assert!(!fixture.workspace.join(".git/index.lock").exists());
    }

    #[test]
    fn untracked_folder_excludes_denied_rows_before_counting_and_checks_each_command() {
        let fixture = RepoFixture::new();
        fixture.write("folder/private", "unpublished\n");
        fixture.write("folder/open", "visible\n");
        fixture.write("folder/staged", "staged\n");
        fixture.git(&["add", "--", "folder/staged"]);
        let target = UntrackedFolder::open(&fixture.workspace, "folder", |_| true).unwrap();
        let allowed = |path: &str| !path.contains("private");
        let review = target.review(Uuid::nil(), allowed, |_| true).unwrap();
        assert_eq!(paths(&review), ["folder/open"]);
        assert_eq!(review.totals.files, 1);
        assert!(!review.totals.truncated);
        let text = serde_json::to_string(&review).unwrap();
        assert!(!text.contains("private") && !text.contains("unpublished"));
        for denied in ["git config", "git status", "git status -- folder"] {
            let error = target
                .review(Uuid::nil(), |_| true, |cmd| cmd != denied)
                .unwrap_err();
            assert!(!error.to_string().contains("folder"));
        }
        assert!(target
            .review(Uuid::nil(), |path| path != "folder", |_| true)
            .is_err());
        assert!(!fixture.workspace.join(".git/index.lock").exists());
    }

    #[test]
    fn untracked_folder_rejects_ambiguous_names_replaced_directories_and_nested_checkouts() {
        let fixture = RepoFixture::new();
        fixture.write("folder/file", "visible\n");
        fixture.write("sub/repo/inventory", "nested\n");
        git_in(&fixture.workspace.join("sub/repo"), &["init", "-q"]);
        fixture.write("sub/linked/.git", "gitdir: ../outside\n");
        let open = |name| UntrackedFolder::open(&fixture.workspace, name, |_| true);
        for invalid in [
            "",
            ".",
            "..",
            "../folder",
            "/folder",
            "folder/",
            "folder//file",
            "folder/file",
            ".git",
            "sub/repo",
            "sub/linked",
            ":(glob)*",
            "folder*",
            "folder?",
            "C:folder",
            "C:/folder",
            "folder:stream",
            "aux.txt",
            "folder\n",
        ] {
            assert!(open(invalid).is_err(), "{invalid:?}");
        }
        assert!(
            UntrackedFolder::open(&fixture.workspace.join("folder"), "file", |_| true).is_err()
        );
        let target = open("folder").unwrap();
        fixture.write("folder/.git", "gitdir: ../elsewhere\n");
        assert!(target.review(Uuid::nil(), |_| true, |_| true).is_err());
        #[cfg(unix)]
        {
            let other = fixture.root.join("outside");
            std::fs::create_dir(&other).unwrap();
            std::fs::write(other.join("private"), "outside").unwrap();
            std::os::unix::fs::symlink(&other, fixture.workspace.join("link")).unwrap();
            assert!(open("link").is_err());
            fixture.write("safe/file", "shown");
            std::os::unix::fs::symlink(other.join("private"), fixture.workspace.join("safe/link"))
                .unwrap();
            let review = open("safe")
                .unwrap()
                .review(Uuid::nil(), |_| true, |_| true)
                .unwrap();
            assert_eq!(paths(&review), ["safe/file"]);
            assert!(!serde_json::to_string(&review).unwrap().contains("outside"));
        }
    }

    #[test]
    fn uncommitted_caps_file_count_untracked_size_and_long_lines() {
        // 201 untracked files: 200 are returned, sorted, and the last is dropped.
        let fixture = RepoFixture::new();
        fixture.git(&["commit", "-q", "--allow-empty", "-m", "initial"]);
        let names: Vec<String> = (0..=MAX_REVIEW_FILES)
            .map(|index| format!("bulk/f{index:03}.txt"))
            .collect();
        for name in &names {
            fixture.write(name, "x\n");
        }
        let review = fixture.review(ReviewSource::Uncommitted, None);
        assert_eq!(review.files.len(), MAX_REVIEW_FILES);
        assert_eq!(review.totals.files, MAX_REVIEW_FILES);
        assert!(review.totals.truncated);
        assert_eq!(review.files[0].path, "bulk/f000.txt");
        assert_eq!(
            review.files[MAX_REVIEW_FILES - 1].path,
            format!("bulk/f{:03}.txt", MAX_REVIEW_FILES - 1)
        );
        assert!(!paths(&review).contains(&names[MAX_REVIEW_FILES].as_str()));

        // Oversized untracked file: bounded diff, flagged truncated.
        let fixture = RepoFixture::new();
        fixture.git(&["commit", "-q", "--allow-empty", "-m", "initial"]);
        let mut big = String::new();
        for index in 0..3_000 {
            big.push_str(&format!("line-{index:04} {}\n", "x".repeat(40)));
        }
        fixture.write("big.txt", &big);
        let mut long = String::new();
        long.push_str(&"y".repeat(MAX_REVIEW_LINE_CHARS * 3));
        long.push('\n');
        fixture.write("long.txt", &long);
        let review = fixture.review(ReviewSource::Uncommitted, None);
        let big_file = file(&review, "big.txt");
        assert!(
            big_file.truncated,
            "oversized untracked diff must be flagged"
        );
        assert!(!big_file.binary);
        assert!(big_file.diff.len() <= MAX_REVIEW_FILE_DIFF_BYTES);
        assert!(!big_file.diff.is_empty());
        assert!(big_file.additions > 0);

        let long_file = file(&review, "long.txt");
        assert!(long_file.truncated, "overlong line must be clamped");
        assert!(long_file.diff.contains('…'));
        for line in long_file.diff.split('\n') {
            assert!(
                line.chars().count() <= MAX_REVIEW_LINE_CHARS + 1,
                "line kept {} chars",
                line.chars().count()
            );
        }
        assert!(review.totals.truncated);
    }

    #[test]
    fn uncommitted_caps_the_total_diff_budget() {
        let fixture = RepoFixture::new();
        fixture.git(&["commit", "-q", "--allow-empty", "-m", "initial"]);
        let names: Vec<String> = (0..10)
            .map(|index| format!("bulk/f{index:02}.txt"))
            .collect();
        for name in &names {
            let mut content = String::new();
            for line in 0..1_600 {
                content.push_str(&format!("bulk-{line:04} {}\n", "z".repeat(50)));
            }
            fixture.write(name, &content);
        }
        let review = fixture.review(ReviewSource::Uncommitted, None);
        assert_eq!(review.files.len(), 10);
        let total_diff: usize = review.files.iter().map(|file| file.diff.len()).sum();
        assert!(
            total_diff <= MAX_REVIEW_TOTAL_DIFF_BYTES,
            "total diff {total_diff} exceeded the cap: {:?}",
            review
                .files
                .iter()
                .map(|file| (file.path.as_str(), file.diff.len(), file.truncated))
                .collect::<Vec<_>>()
        );
        assert!(review
            .files
            .iter()
            .all(|file| file.diff.len() <= MAX_REVIEW_FILE_DIFF_BYTES));
        let omitted = review
            .files
            .iter()
            .filter(|file| file.truncated && file.diff.is_empty())
            .count();
        assert!(
            omitted >= 1,
            "expected files omitted once the total budget ran out"
        );
        assert!(review.totals.truncated);
        assert!(review.totals.additions > 0);
    }

    #[test]
    fn deep_git_review_handles_nested_checkout_files_and_subdirectory_scope() {
        let fixture = RepoFixture::new();
        let subdir = "nested folder/".repeat(21);
        let path = format!("{subdir}file.txt");
        fixture.write(&path, "before\n");
        fixture.commit("track a file beyond MAX_PATH");
        fixture.write(&path, "after\n");
        fixture.write("outside.txt", "outside the subdirectory\n");
        let review = fixture.review(ReviewSource::Uncommitted, None);
        assert_eq!(file(&review, &path).status, ReviewFileStatus::Modified);
        let scoped = review_git_changes(
            &fixture.workspace.join(&subdir),
            Uuid::new_v4(),
            ReviewSource::Uncommitted,
            None,
        )
        .unwrap();
        assert_eq!(paths(&scoped), ["file.txt"]);
        assert!(file(&scoped, "file.txt").diff.contains("+after"));
        assert!(file(&scoped, "file.txt").diff.contains("--- a/file.txt"));
        assert_eq!(file(&scoped, "file.txt").additions, 1);
        assert_eq!(file(&scoped, "file.txt").deletions, 1);

        fixture.write(&format!("{subdir}new [1].txt"), "inside\n");
        fixture.write(
            &format!("{} sibling/hidden.txt", subdir.trim_end_matches('/')),
            "must stay outside scope\n",
        );
        let nested = fixture.workspace.join(&subdir);
        assert_eq!(
            review_git_metadata(&nested).current_branch.as_deref(),
            Some("main")
        );
        let branch =
            review_git_changes(&nested, Uuid::new_v4(), ReviewSource::Branch, None).unwrap();
        assert_eq!(paths(&branch), ["file.txt", "new [1].txt"]);
        assert!(file(&branch, "new [1].txt").diff.contains("+inside"));
    }

    #[test]
    fn git_review_scopes_a_subdirectory_workspace_and_linked_worktrees() {
        let fixture = RepoFixture::new();
        fixture.write("root.txt", "root\n");
        fixture.write("sub/a.txt", "a before\n");
        fixture.write("sub/nested/b.txt", "b\n");
        fixture.commit("initial");

        fixture.write("root.txt", "root changed\n");
        fixture.write("sub/a.txt", "a after\n");
        fixture.write("root-new.txt", "outside\n");
        fixture.write("sub/new.txt", "inside new\n");

        let sub = fixture.workspace.join("sub");
        let review = review_git_changes(&sub, Uuid::new_v4(), ReviewSource::Uncommitted, None)
            .expect("subdir review");
        assert_eq!(paths(&review), vec!["a.txt", "new.txt"]);
        assert_eq!(file(&review, "a.txt").status, ReviewFileStatus::Modified);
        assert!(file(&review, "a.txt").diff.contains("+a after"));
        assert!(file(&review, "a.txt").diff.contains("--- a/a.txt"));
        assert_eq!(file(&review, "new.txt").status, ReviewFileStatus::Added);
        assert!(file(&review, "new.txt").diff.contains("+inside new"));
        assert!(!paths(&review).contains(&"root.txt"));
        assert!(!paths(&review).contains(&"root-new.txt"));
        assert!(!paths(&review).contains(&"nested/b.txt"));
        assert_eq!(review.current_branch.as_deref(), Some("main"));
        assert_eq!(review.bases, vec!["main".to_owned()]);

        // The same workspace through the Branch source uses the same relative
        // paths and merge base.
        let branch = review_git_changes(&sub, Uuid::new_v4(), ReviewSource::Branch, None)
            .expect("subdir branch review");
        assert_eq!(branch.base.as_deref(), Some("main"));
        assert_eq!(paths(&branch), vec!["a.txt", "new.txt"]);

        // Linked worktree: reviewed at its own root, independent of the main
        // checkout's uncommitted files.
        let wt = fixture.root.join("wt");
        let wt_arg = wt.to_string_lossy().into_owned();
        fixture.git(&["worktree", "add", "-q", "-b", "wt-branch", &wt_arg, "main"]);
        std::fs::write(wt.join("root.txt"), "root changed in main\n").expect("main change");
        std::fs::write(wt.join("root.txt"), "wt change\n").expect("write wt root");
        write_bytes(&wt, "wt-new.txt", b"worktree new\n");
        let wt_before = dir_digest(&wt);
        let wt_review = review_git_changes(&wt, Uuid::new_v4(), ReviewSource::Uncommitted, None)
            .expect("linked worktree review");
        assert_eq!(wt_review.current_branch.as_deref(), Some("wt-branch"));
        assert_eq!(paths(&wt_review), vec!["root.txt", "wt-new.txt"]);
        let wt_root = file(&wt_review, "root.txt");
        assert_eq!(wt_root.status, ReviewFileStatus::Modified);
        assert!(wt_root.diff.contains("+wt change"));
        assert!(!wt_root.diff.contains("main change"));
        assert!(wt_root.diff.contains("--- a/root.txt"));
        assert!(wt_root.diff.contains("+++ b/root.txt"));
        assert_eq!(dir_digest(&wt), wt_before);
    }

    #[cfg(unix)]
    #[test]
    fn git_review_handles_symlinks_and_skips_nested_repositories() {
        let fixture = RepoFixture::new();
        fixture.write("target.txt", "target\n");
        fixture.commit("initial");

        std::os::unix::fs::symlink("target.txt", fixture.workspace.join("link.txt"))
            .expect("untracked symlink");
        let nested = fixture.workspace.join("nested");
        std::fs::create_dir_all(&nested).expect("nested dir");
        git_in(&nested, &["init", "-q", "-b", "main"]);
        std::fs::write(nested.join("inner.txt"), "inner\n").expect("nested file");

        let review = fixture.review(ReviewSource::Uncommitted, None);
        assert_eq!(paths(&review), vec!["link.txt"]);
        let link = file(&review, "link.txt");
        assert_eq!(link.status, ReviewFileStatus::Added);
        assert!(!link.binary);
        assert_eq!((link.additions, link.deletions), (1, 0));
        assert!(link.diff.contains("new file mode 120000"), "{}", link.diff);
        assert!(link.diff.contains("+target.txt"), "{}", link.diff);
        // The nested repository is not descended into; its omission is flagged.
        assert!(review.totals.truncated);
        assert!(!paths(&review).iter().any(|path| path.starts_with("nested")));
    }

    // -----------------------------------------------------------------------
    // T102 — ignore whitespace (`git diff --ignore-all-space`)
    // -----------------------------------------------------------------------

    /// Added / removed patch lines (excluding `---` / `+++` file headers).
    fn diff_line_counts(diff: &str) -> (usize, usize) {
        let mut added = 0;
        let mut removed = 0;
        for line in diff.lines() {
            if line.starts_with("+++") || line.starts_with("---") {
                continue;
            }
            if line.starts_with('+') {
                added += 1;
            } else if line.starts_with('-') {
                removed += 1;
            }
        }
        (added, removed)
    }

    #[test]
    fn ignore_whitespace_filters_uncommitted_whitespace_only_and_mixed_files() {
        let fixture = RepoFixture::new();
        fixture.write("ws-only.txt", "const x = 1;\nconst y = 2;\n");
        fixture.write("reindent.txt", "  indented\nplain\n");
        fixture.write("mixed.txt", "line 1\nline 2\nline 3\nline 4\nline 5\n");
        fixture.write("untouched.txt", "same\n");
        fixture.commit("initial");

        // Whitespace-only edits: an inner-space change and a reindent.
        fixture.write("ws-only.txt", "const  x  =  1;\nconst y = 2;\n");
        fixture.write("reindent.txt", "    indented\nplain\n");
        // Mixed: line 2 is whitespace-only, line 5 is a real code change.
        fixture.write(
            "mixed.txt",
            "line 1\nline  2\nline 3\nline 4\nline 5 changed\n",
        );
        // Untracked files have no baseline: they stay full additions, like `git diff -w`.
        fixture.write("new.txt", "brand new\n");

        // Default (filter off): every change, with the whitespace lines counted.
        let full = fixture.review(ReviewSource::Uncommitted, None);
        assert!(!full.ignore_whitespace);
        assert_eq!(
            paths(&full),
            vec!["mixed.txt", "new.txt", "reindent.txt", "ws-only.txt"]
        );
        let full_mixed = file(&full, "mixed.txt");
        assert_eq!((full_mixed.additions, full_mixed.deletions), (2, 2));
        assert!(full_mixed.diff.contains("-line 2") && full_mixed.diff.contains("+line  2"));
        assert!(full_mixed.diff.contains("-line 5") && full_mixed.diff.contains("+line 5 changed"));
        assert_eq!(file(&full, "ws-only.txt").additions, 1);
        assert_eq!(file(&full, "reindent.txt").deletions, 1);
        assert_eq!(full.totals.files, 4);
        assert_eq!(full.totals.deletions, 4);

        // Filter on: whitespace-only tracked files disappear entirely; the mixed
        // file keeps only the real change; counts/status reflect the filtered view.
        let filtered = fixture.review_with(ReviewSource::Uncommitted, None, true);
        assert!(filtered.ignore_whitespace);
        assert_eq!(filtered.source, ReviewSource::Uncommitted);
        assert_eq!(filtered.label.as_deref(), Some("Working tree"));
        assert_eq!(paths(&filtered), vec!["mixed.txt", "new.txt"]);
        let mixed = file(&filtered, "mixed.txt");
        assert_eq!(mixed.status, ReviewFileStatus::Modified);
        assert_eq!((mixed.additions, mixed.deletions), (1, 1));
        assert!(!mixed.binary);
        // The whitespace-only pair is gone (line 2 is now a context line with the
        // new spelling, never a `-line 2` / `+line  2` pair).
        assert!(
            !mixed
                .diff
                .lines()
                .any(|line| line == "-line 2" || line == "+line  2"),
            "whitespace-only pair leaked into filtered diff:\n{}",
            mixed.diff
        );
        // The real change survives with the correct new-file line number: the
        // hunk starts at old/new line 2 and the + line is new line 5.
        assert!(
            mixed.diff.contains("@@ -2,4 +2,4 @@"),
            "unexpected filtered hunk header:\n{}",
            mixed.diff
        );
        assert!(
            mixed.diff.contains("-line 5\n+line 5 changed"),
            "{}",
            mixed.diff
        );
        assert_eq!(diff_line_counts(&mixed.diff), (1, 1));
        // Untracked additions are unaffected by `-w`.
        let new = file(&filtered, "new.txt");
        assert_eq!(new.status, ReviewFileStatus::Added);
        assert_eq!((new.additions, new.deletions), (1, 0));
        assert!(new.diff.contains("+brand new"));
        assert_eq!(filtered.totals.files, 2);
        assert_eq!(filtered.totals.additions, 2);
        assert_eq!(filtered.totals.deletions, 1);
        assert!(!filtered.totals.truncated);
        // The untouched file never appears in either view.
        assert!(!paths(&full).contains(&"untouched.txt"));
        assert!(!paths(&filtered).contains(&"untouched.txt"));
    }

    #[test]
    fn ignore_whitespace_applies_to_branch_reviews_against_the_merge_base() {
        let fixture = RepoFixture::new();
        fixture.write("app.txt", "one\ntwo\nthree\nfour\n");
        fixture.write("ws.txt", "const  x = 1;\n");
        fixture.commit("base");
        fixture.git(&["checkout", "-q", "-b", "feature"]);
        // Committed branch changes: whitespace-only line 2 + real line 3 change
        // in app.txt, plus a whitespace-only change in ws.txt.
        fixture.write("app.txt", "one\ntwo \nthree changed\nfour\n");
        fixture.write("ws.txt", "const x = 1;\n");
        fixture.commit("feature");

        let full = fixture.review_with(ReviewSource::Branch, None, false);
        assert!(!full.ignore_whitespace);
        assert_eq!(full.source, ReviewSource::Branch);
        assert_eq!(full.base.as_deref(), Some("main"));
        assert_eq!(full.label.as_deref(), Some("vs main"));
        assert_eq!(paths(&full), vec!["app.txt", "ws.txt"]);
        assert_eq!(file(&full, "ws.txt").additions, 1);
        assert_eq!(file(&full, "ws.txt").deletions, 1);
        assert!(file(&full, "app.txt").diff.contains("+two "));
        assert!(file(&full, "app.txt").diff.contains("+three changed"));

        let filtered = fixture.review_with(ReviewSource::Branch, None, true);
        assert!(filtered.ignore_whitespace);
        assert_eq!(filtered.source, ReviewSource::Branch);
        assert_eq!(filtered.base.as_deref(), Some("main"));
        assert_eq!(filtered.label.as_deref(), Some("vs main"));
        assert_eq!(filtered.bases.first().map(String::as_str), Some("main"));
        assert_eq!(filtered.current_branch.as_deref(), Some("feature"));
        // ws.txt is whitespace-only → omitted; app.txt keeps only its real change.
        assert_eq!(paths(&filtered), vec!["app.txt"]);
        let app = file(&filtered, "app.txt");
        assert_eq!((app.additions, app.deletions), (1, 1));
        assert!(app.diff.contains("-three\n+three changed"), "{}", app.diff);
        assert!(
            !app.diff
                .lines()
                .any(|line| line == "-two" || line == "+two "),
            "whitespace-only pair leaked into filtered branch diff:\n{}",
            app.diff
        );
        assert_eq!(diff_line_counts(&app.diff), (1, 1));
        assert_eq!(filtered.totals.files, 1);
        assert_eq!(filtered.totals.additions, 1);
        assert_eq!(filtered.totals.deletions, 1);

        // An explicit base still works with the filter (branch: explicit base
        // resolves through the same merge-base + `-w` path).
        let explicit = fixture.review_with(ReviewSource::Branch, Some("main"), true);
        assert_eq!(paths(&explicit), vec!["app.txt"]);
        assert!(explicit.ignore_whitespace);
        assert_eq!(explicit.base.as_deref(), Some("main"));
    }

    #[test]
    fn ignore_whitespace_can_yield_an_empty_review_and_leaves_unborn_head_added() {
        let fixture = RepoFixture::new();
        fixture.write("notes.txt", "const a = 1;\n");
        fixture.commit("initial");
        // Only a whitespace-only change: default shows it, `-w` yields empty.
        fixture.write("notes.txt", "const  a  =  1;\n");
        let full = fixture.review(ReviewSource::Uncommitted, None);
        assert_eq!(paths(&full), vec!["notes.txt"]);
        let filtered = fixture.review_with(ReviewSource::Uncommitted, None, true);
        assert!(filtered.ignore_whitespace);
        assert!(filtered.files.is_empty());
        assert_eq!(filtered.totals.files, 0);
        assert_eq!(filtered.totals.additions, 0);
        assert_eq!(filtered.totals.deletions, 0);
        assert!(!filtered.totals.truncated);

        // Unborn HEAD: there is no baseline to compare, so every status file is
        // an added full diff even with the flag on (matching `git diff -w`).
        let unborn = RepoFixture::new();
        unborn.write("first.txt", "  spaced\n");
        let review = unborn.review_with(ReviewSource::Uncommitted, None, true);
        assert!(review.ignore_whitespace);
        assert_eq!(paths(&review), vec!["first.txt"]);
        let first = file(&review, "first.txt");
        assert_eq!(first.status, ReviewFileStatus::Added);
        assert_eq!((first.additions, first.deletions), (1, 0));
        assert!(first.diff.contains("+  spaced"));
    }

    #[test]
    fn ignore_whitespace_is_read_only_and_the_default_wrapper_stays_unfiltered() {
        let fixture = RepoFixture::new();
        fixture.write("app.txt", "alpha\nbeta\ngamma\n");
        fixture.commit("initial");
        fixture.write("app.txt", " alpha\nbeta\ngamma changed\n");
        let status_before = fixture.git(&["status", "--porcelain=v1", "--untracked-files=all"]);
        let index_before = std::fs::read(fixture.workspace.join(".git/index")).expect("read index");

        let filtered = fixture.review_with(ReviewSource::Uncommitted, None, true);
        assert!(filtered.ignore_whitespace);
        assert!(filtered
            .files
            .iter()
            .all(|file| !file.diff.contains("-alpha") && !file.diff.contains("+ alpha")));

        // The legacy entry point still means "no filter".
        let legacy = review_git_changes(
            &fixture.workspace,
            Uuid::new_v4(),
            ReviewSource::Uncommitted,
            None,
        )
        .expect("legacy review");
        assert!(!legacy.ignore_whitespace);
        assert!(file(&legacy, "app.txt").diff.contains("+ alpha"));

        // Neither the working tree nor the index was modified by `-w` reviews.
        assert_eq!(
            fixture.git(&["status", "--porcelain=v1", "--untracked-files=all"]),
            status_before
        );
        assert_eq!(
            std::fs::read(fixture.workspace.join(".git/index")).expect("read index after"),
            index_before
        );
    }
}
