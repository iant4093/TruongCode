//! T30 — read-only, bounded session-wide Review (baseline snapshot → workspace).
//!
//! The earliest snapshot row of a session is its baseline (the tree captured
//! before the first mutation). The union of every snapshot's recorded paths is
//! the scope of the review: only files this session touched are compared, so
//! unrelated edits by other sessions or the user never appear.
//!
//! The comparison runs entirely against the hidden snapshot Git directory with
//! a **temporary index**:
//!
//! 1. `git read-tree <baseline tree>` seeds the temporary index with the
//!    baseline tree (the real hidden index and the user's `.git` are untouched).
//! 2. Union paths that exist in the baseline are resolved with `git ls-files`
//!    against that index; union paths that exist in the worktree are added too.
//!    Paths that neither exist in the baseline nor on disk (for example a
//!    never-created target or a file created and removed again) are skipped so
//!    `git add -A` never sees an unmatched pathspec.
//! 3. `git add -f -A -- <paths>` stages the current bytes for those paths
//!    (forced so session-touched files inside an ignore rule still show up).
//! 4. `git diff --cached` against the baseline tree yields name-status,
//!    numstat and the per-file unified patch. `--no-renames` keeps the status
//!    set to added / modified / deleted; `--no-ext-diff --no-textconv` keeps
//!    the output deterministic and free of external helpers.
//!
//! Everything is bounded: at most [`MAX_REVIEW_FILES`] files, at most
//! [`MAX_REVIEW_FILE_DIFF_BYTES`] of patch per file, at most
//! [`MAX_REVIEW_TOTAL_DIFF_BYTES`] in total and at most
//! [`MAX_REVIEW_LINE_CHARS`] characters per patch line. Binary files (Git's
//! numstat `-` marker or a NUL byte in the patch) are reported with
//! `binary: true` and no diff text. Hitting any bound sets `truncated` on the
//! file and/or the totals.
//!
//! No writes touch the workspace, the hidden index or `.git`: only the
//! temporary index file (removed when the call returns) is ever created.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use opencode_core::snapshot::SnapshotError;

use crate::snapshots::{git_command, validate_relative_path};

/// Maximum number of changed files returned by one review.
pub const MAX_REVIEW_FILES: usize = 200;
/// Maximum patch bytes returned for one file (64 KiB).
pub const MAX_REVIEW_FILE_DIFF_BYTES: usize = 64 * 1024;
/// Maximum patch bytes returned across the whole review (512 KiB).
pub const MAX_REVIEW_TOTAL_DIFF_BYTES: usize = 512 * 1024;
/// Maximum characters kept on one patch line before it is clamped with `…`.
pub const MAX_REVIEW_LINE_CHARS: usize = 2_000;

/// Change status of one reviewed file (`snake_case` on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewFileStatus {
    /// The file exists now but was absent from the baseline tree.
    Added,
    /// The file exists in both the baseline and the worktree with different bytes.
    Modified,
    /// The file existed in the baseline and is missing from the worktree now.
    Deleted,
    /// T68: a Git source detected a rename (`old_path` → `path`). Session
    /// reviews keep `--no-renames`, so they never produce this variant and a
    /// rename still appears as added + deleted there.
    Renamed,
}

/// T68: which comparison a review describes.
///
/// * [`ReviewSource::Session`] — the original T30 snapshot review (earliest
///   session snapshot baseline → current workspace, scoped to the session's
///   recorded paths).
/// * [`ReviewSource::Uncommitted`] — the workspace's Git working tree vs
///   `HEAD` (staged + unstaged + untracked, all as one review).
/// * [`ReviewSource::Branch`] — the workspace's current branch since the merge
///   base of a base ref (`base...working tree`, i.e. committed branch changes
///   plus uncommitted work, matching OpenCode's Branch source).
/// * [`ReviewSource::Committed`] — the same merge base through the checked
///   out commit, excluding staged, unstaged and untracked changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReviewSource {
    /// Session snapshot baseline → workspace (the default, T30 behavior).
    #[default]
    Session,
    /// Git working tree (staged + unstaged + untracked) vs `HEAD`.
    Uncommitted,
    /// Git working tree vs the merge base of a base ref and `HEAD`.
    Branch,
    /// Git merge base through the exact HEAD commit, excluding local edits.
    Committed,
}

/// Baseline metadata for a review (the earliest snapshot of the session).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewBaseline {
    /// Snapshot row whose tree is the pre-first-edit baseline.
    pub snapshot_id: Uuid,
    /// Baseline snapshot creation time (Unix epoch milliseconds).
    pub created_at: i64,
    /// How many snapshot rows the session has in total.
    pub snapshots: usize,
}

/// One changed file plus its bounded, read-only unified diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewFile {
    /// Workspace-relative path with `/` separators.
    pub path: String,
    /// Added / modified / deleted relative to the baseline tree.
    pub status: ReviewFileStatus,
    /// T68: for Git-detected renames/copies this is the original workspace-
    /// relative path; omitted from the wire when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// Added line count from `git diff --numstat` (0 for binary files).
    pub additions: u64,
    /// Deleted line count from `git diff --numstat` (0 for binary files).
    pub deletions: u64,
    /// Unified patch (`--unified=3`); empty for binary files or when omitted.
    pub diff: String,
    /// True when Git reports a binary file or the patch contains a NUL byte.
    pub binary: bool,
    /// True when this file's patch hit a size/line/total bound or was omitted.
    pub truncated: bool,
}

/// Session-wide review totals across the returned files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewTotals {
    /// Number of files included in `files` (at most [`MAX_REVIEW_FILES`]).
    pub files: usize,
    /// Sum of added lines across `files`.
    pub additions: u64,
    /// Sum of deleted lines across `files`.
    pub deletions: u64,
    /// True when any file, line, count or total bound was hit.
    pub truncated: bool,
}

/// A literal workspace-relative path, matched only against discovered
/// review candidates. It is never used to open a file or construct a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewPath(String);

impl ReviewPath {
    /// Accept a file or folder with an optional leading "./" and trailing
    /// slash. Reject ambiguous separators and empty or broadening paths.
    pub fn parse(raw: &str) -> Option<Self> {
        #[cfg(windows)]
        let native = raw.replace('\\', "/");
        #[cfg(windows)]
        let raw = native.as_str();
        let path = raw.strip_prefix("./").unwrap_or(raw);
        let path = path.strip_suffix('/').unwrap_or(path);
        if path.chars().any(char::is_control)
            || matches!(path.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
            || path
                .split('/')
                .any(|segment| matches!(segment, "" | "." | ".."))
            || validate_relative_path(path).is_err()
        {
            return None;
        }
        Some(Self(path.to_owned()))
    }

    fn contains(&self, name: &str) -> bool {
        name.strip_prefix(self.0.as_str())
            .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ReviewSlice<'a> {
    After(&'a ReviewCursor),
    Within(&'a ReviewPath),
}

impl ReviewSlice<'_> {
    pub(crate) fn includes(self, path: &str, old: Option<&str>) -> bool {
        match self {
            Self::After(cursor) => cursor.precedes(path),
            Self::Within(area) => {
                area.contains(path) || old.is_some_and(|name| area.contains(name))
            }
        }
    }
}

/// Position in the sorted candidate set. Only a bounded review can mint
/// one. The position never enters a pathspec or crosses the WebView boundary.
#[derive(Clone, PartialEq, Eq)]
pub struct ReviewCursor(String);

impl ReviewCursor {
    pub(crate) fn new(last: &str) -> Self {
        Self(last.to_owned())
    }

    pub(crate) fn precedes(&self, path: &str) -> bool {
        self.0.as_str() < path
    }
}

impl std::fmt::Debug for ReviewCursor {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("ReviewCursor")
    }
}

/// Result of `review_session`: baseline metadata, changed files and totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReview {
    /// Session that was reviewed.
    pub session_id: Uuid,
    /// Earliest snapshot metadata; `None` when the session has no snapshots.
    pub baseline: Option<ReviewBaseline>,
    /// Changed files (empty when clean or when the session has no snapshots).
    pub files: Vec<ReviewFile>,
    /// Native continuation for the next bounded set, even when no diff
    /// survived on this page. Truncation by line or byte count has no cursor.
    #[serde(skip)]
    pub next_page: Option<ReviewCursor>,
    /// Exact session patches for rows whose preview hides CRLF/LF changes.
    /// An empty value means the exact patch did not fit and must be omitted.
    /// Keep order stable for approval digests and charge the same byte budget.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub line_ending_patches: BTreeMap<String, String>,
    /// Aggregate counts and the truncation flag.
    pub totals: ReviewTotals,
    /// T68: which comparison produced this review. Older payloads without the
    /// field decode as [`ReviewSource::Session`].
    #[serde(default)]
    pub source: ReviewSource,
    /// Base ref label for the Branch and Committed comparisons;
    /// `None` for Session and Uncommitted.
    #[serde(default)]
    pub base: Option<String>,
    /// T68: human label for the compared tree: `Session`, `Working tree`, or
    /// `vs <base>`.
    #[serde(default)]
    pub label: Option<String>,
    /// T68: current branch of the workspace's Git repository when known.
    #[serde(default)]
    pub current_branch: Option<String>,
    /// T68: candidate base refs for the Branch selector (auto base first),
    /// empty when the workspace is not a Git repository.
    #[serde(default)]
    pub bases: Vec<String>,
    /// T68: whether the workspace (or the reviewed session's workspace) is a
    /// Git repository with a working tree.
    #[serde(default)]
    pub is_git: bool,
    /// T102: true when this Git review was produced with
    /// `git diff --ignore-all-space` (`-w`) — whitespace-only tracked changes
    /// and whitespace-only lines inside mixed changes are filtered out. The
    /// snapshot (`session`) source has no `-w` mode and always reports
    /// `false`. Older payloads without the field decode as `false`.
    #[serde(default)]
    pub ignore_whitespace: bool,
}

impl SessionReview {
    /// Copy and export must retain the actual line endings. An ignored-CR
    /// patch can contain context lines that do not apply to the old bytes.
    pub fn into_patch_files(mut self) -> Vec<ReviewFile> {
        if self.source == ReviewSource::Session {
            for file in &mut self.files {
                if let Some(raw) = self.line_ending_patches.remove(&file.path) {
                    file.diff = raw;
                }
            }
        }
        self.files
    }

    /// Empty review for a session without snapshots (or without changes).
    pub fn empty(session_id: Uuid, baseline: Option<ReviewBaseline>) -> Self {
        Self {
            session_id,
            baseline,
            files: Vec::new(),
            line_ending_patches: BTreeMap::new(),
            totals: ReviewTotals {
                files: 0,
                additions: 0,
                deletions: 0,
                truncated: false,
            },
            source: ReviewSource::Session,
            base: None,
            label: None,
            current_branch: None,
            bases: Vec::new(),
            is_git: false,
            ignore_whitespace: false,
            next_page: None,
        }
    }
}

/// Name-status row parsed from `git diff --name-status -z`.
pub(crate) struct StatusEntry {
    pub(crate) status: ReviewFileStatus,
    pub(crate) path: String,
    pub(crate) old_path: Option<String>,
}

/// Stats row parsed from `git diff --numstat -z`.
pub(crate) struct NumstatEntry {
    pub(crate) additions: u64,
    pub(crate) deletions: u64,
    pub(crate) binary: bool,
}

/// Removes the temporary index file even if a Git step fails midway.
struct TempIndex(PathBuf);

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Build the review for one session from the hidden snapshot repository.
///
/// The caller holds the snapshot manager's serialization lock and passes the
/// already-open snapshot database connection, the hidden Git directory, the
/// canonical work tree and the canonical workspace root (for containment).
pub(crate) fn review_session(
    git_dir: &Path,
    work_tree: &Path,
    workspace_root: &Path,
    connection: &Connection,
    session_id: Uuid,
    selection: Option<ReviewSlice<'_>>,
) -> Result<SessionReview, SnapshotError> {
    let mut review = review_session_inner(
        git_dir,
        work_tree,
        workspace_root,
        connection,
        session_id,
        selection,
    )?;
    // A last or newly empty page is still a partial view of the review.
    review.totals.truncated |= matches!(selection, Some(ReviewSlice::After(_)));
    Ok(with_metadata(review, workspace_root))
}

pub(crate) fn with_metadata(mut review: SessionReview, workspace_root: &Path) -> SessionReview {
    let metadata = crate::git_review::review_git_metadata(workspace_root);
    review.source = ReviewSource::Session;
    review.label = Some("Session".to_owned());
    review.is_git = metadata.is_git;
    review.current_branch = metadata.current_branch;
    review.bases = metadata.bases;
    review
}

/// Original T30 snapshot-review implementation; `review_session` above folds in
/// the T68 Git metadata without changing the snapshot comparison itself.
fn review_session_inner(
    git_dir: &Path,
    work_tree: &Path,
    workspace_root: &Path,
    connection: &Connection,
    session_id: Uuid,
    selection: Option<ReviewSlice<'_>>,
) -> Result<SessionReview, SnapshotError> {
    let rows = session_snapshot_rows(connection, session_id)?;
    let Some((baseline_id_raw, baseline_tree, _, first_created_at)) = rows.first() else {
        return Ok(SessionReview::empty(session_id, None));
    };

    let baseline_id = Uuid::parse_str(baseline_id_raw).map_err(|error| {
        SnapshotError::Storage(format!(
            "invalid baseline snapshot uuid `{baseline_id_raw}`: {error}"
        ))
    })?;
    let baseline = ReviewBaseline {
        snapshot_id: baseline_id,
        created_at: *first_created_at,
        snapshots: rows.len(),
    };

    // Union of every path the session ever recorded, validated before any
    // path reaches Git. The set is sorted (`BTreeSet`) so output is stable.
    let mut union: BTreeSet<String> = BTreeSet::new();
    for (_, _, files_json, _) in &rows {
        for path in decode_files(files_json, session_id)? {
            validate_relative_path(&path)?;
            ensure_review_parent_inside(workspace_root, &path)?;
            union.insert(path);
        }
    }
    // Page candidate paths, not just displayed diffs. Unchanged entries,
    // including a whole unchanged page, must advance the position too.
    let mut candidates = union
        .into_iter()
        .filter(|path| selection.is_none_or(|scope| scope.includes(path, None)));
    let paths = candidates
        .by_ref()
        .take(MAX_REVIEW_FILES)
        .collect::<Vec<_>>();
    let capped_by_count = candidates.next().is_some();
    let next_page = paths
        .last()
        .filter(|_| capped_by_count)
        .map(|path| ReviewCursor::new(path));

    if paths.is_empty() {
        return Ok(SessionReview::empty(session_id, Some(baseline)));
    }

    let temp_index =
        TempIndex(std::env::temp_dir().join(format!("truongcode-review-{}.index", Uuid::new_v4())));
    // Only the selected session paths are staged. All filesystem checks
    // above and below continue to use the real canonical workspace.
    let staging = crate::snapshots::staging::prepare(work_tree, git_dir, Some(&paths))?;
    let engine = ReviewGit {
        git_dir,
        work_tree: staging.as_ref().map_or(work_tree, tempfile::TempDir::path),
        index: &temp_index.0,
    };

    // 1. Seed the temporary index from the baseline tree.
    engine.run(&["read-tree", baseline_tree])?;

    // 2. Keep only paths that exist in the baseline or in the worktree: a
    //    pathspec that matches neither makes `git add -A` fail.
    let (stageable, tracked_omitted) = select_stageable(workspace_root, &paths, &engine)?;
    if stageable.is_empty() {
        let mut empty = SessionReview::empty(session_id, Some(baseline));
        empty.next_page = next_page;
        empty.totals.truncated = capped_by_count || tracked_omitted;
        return Ok(empty);
    }

    // 3. Stage the current worktree state of those paths (temporary index only).
    let mut add_args: Vec<&str> = vec!["add", "-f", "-A", "--"];
    add_args.extend(stageable.iter().map(String::as_str));
    engine.run(&add_args)?;

    // 4. Collect name-status and numstat from baseline tree → temporary index.
    let mut status_args: Vec<&str> = vec![
        "diff",
        "--cached",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--name-status",
        "-z",
        baseline_tree,
        "--",
    ];
    status_args.extend(stageable.iter().map(String::as_str));
    let status_raw = engine.run(&status_args)?;
    let (statuses, names_omitted) = parse_name_status(&status_raw, false)?;

    let mut numstat_args: Vec<&str> = vec![
        "diff",
        "--cached",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--numstat",
        "-z",
        baseline_tree,
        "--",
    ];
    numstat_args.extend(stageable.iter().map(String::as_str));
    let numstat_raw = engine.run(&numstat_args)?;
    let (raw_stats, raw_omitted) = parse_numstat(&numstat_raw, false)?;
    // Keep the exact changed paths above (including line-ending-only rows).
    // Compare the counts before doing any extra per-file patch reads.
    numstat_args.insert(1, "--ignore-cr-at-eol");
    let (numstats, stats_omitted) = parse_numstat(&engine.run(&numstat_args)?, false)?;
    let mut line_ending_patches = BTreeMap::new();
    let mut any_truncated =
        capped_by_count || tracked_omitted || names_omitted || stats_omitted || raw_omitted;

    if statuses.is_empty() {
        let mut empty = SessionReview::empty(session_id, Some(baseline));
        empty.next_page = next_page;
        empty.totals.truncated = any_truncated;
        return Ok(empty);
    }

    // 5. Per-file bounded unified diffs within the total byte budget.
    let mut remaining_total = MAX_REVIEW_TOTAL_DIFF_BYTES;
    let mut files: Vec<ReviewFile> = Vec::with_capacity(statuses.len());
    for entry in statuses {
        let stat = numstats.get(&entry.path);
        let (mut additions, mut deletions, binary) = match stat {
            Some(stat) => (stat.additions, stat.deletions, stat.binary),
            None => (0, 0, false),
        };
        if binary {
            files.push(ReviewFile {
                path: entry.path,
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
                path: entry.path,
                status: entry.status,
                old_path: entry.old_path,
                additions,
                deletions,
                diff: String::new(),
                binary: false,
                truncated: true,
            });
            continue;
        }

        let budget = MAX_REVIEW_FILE_DIFF_BYTES.min(remaining_total);
        let diff_args: Vec<&str> = vec![
            "diff",
            "--cached",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--unified=3",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            baseline_tree,
            "--",
            &entry.path,
        ];
        let line_endings = raw_stats.get(&entry.path).is_some_and(|raw| {
            !raw.binary && (raw.additions, raw.deletions) != (additions, deletions)
        });
        let mut display_args = diff_args.clone();
        if line_endings {
            display_args.insert(1, "--ignore-cr-at-eol");
        }
        let (bytes, cut_by_size) = engine.run_capped(&display_args, budget)?;
        remaining_total = remaining_total.saturating_sub(bytes.len());

        if bytes.contains(&0) {
            any_truncated |= cut_by_size;
            files.push(ReviewFile {
                path: entry.path,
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
        let (mut diff, clamped_lines) = clamp_diff_lines(decoded, MAX_REVIEW_LINE_CHARS);
        let mut truncated = cut_by_size || clamped_lines;
        if line_endings {
            // A preview may be complete even when the original file is too
            // large. Never substitute preview text for an omitted patch.
            let available = budget.saturating_sub(bytes.len().max(diff.len()));
            let mut original = String::new();
            if !truncated && available > 0 {
                let (raw, cut) = engine.run_capped(&diff_args, available)?;
                if !cut && !raw.contains(&0) {
                    original = String::from_utf8(raw)
                        .ok()
                        .filter(|text| {
                            text.split('\n')
                                .all(|line| line.chars().count() <= MAX_REVIEW_LINE_CHARS)
                        })
                        .unwrap_or_default();
                }
            }
            truncated |= original.is_empty();
            remaining_total = remaining_total.saturating_sub(original.len());
            // Git's --ignore-cr-at-eol may *also* ignore adding or
            // removing a final newline. If only one side has a missing
            // terminator, show the original hunk and counts. A marker
            // begins with a backslash even under a translated locale.
            if changed_terminator(&original) {
                diff = original;
                if let Some(stat) = raw_stats.get(&entry.path) {
                    additions = stat.additions;
                    deletions = stat.deletions;
                }
            } else {
                line_ending_patches.insert(entry.path.clone(), original);
            }
        }
        any_truncated |= truncated;

        files.push(ReviewFile {
            path: entry.path,
            status: entry.status,
            old_path: entry.old_path,
            additions,
            deletions,
            diff,
            binary: false,
            truncated,
        });
    }

    let totals = review_totals(&files, any_truncated);
    Ok(SessionReview {
        session_id,
        baseline: Some(baseline),
        files,
        next_page,
        line_ending_patches,
        totals,
        ..SessionReview::empty(session_id, None)
    })
}

fn changed_terminator(patch: &str) -> bool {
    let mut previous = None;
    let mut missing = (false, false);
    for line in patch.split('\n') {
        let kind = line.as_bytes().first().copied();
        if kind == Some(b'\\') {
            missing.0 |= previous == Some(b'-');
            missing.1 |= previous == Some(b'+');
        }
        previous = kind;
    }
    missing.0 != missing.1
}

/// Aggregate file/line totals across the returned files (shared by the session
/// review and the T68 Git sources).
pub(crate) fn review_totals(files: &[ReviewFile], truncated: bool) -> ReviewTotals {
    ReviewTotals {
        files: files.len(),
        additions: files
            .iter()
            .fold(0u64, |sum, file| sum.saturating_add(file.additions)),
        deletions: files
            .iter()
            .fold(0u64, |sum, file| sum.saturating_add(file.deletions)),
        truncated,
    }
}

/// Snapshot rows for one session, oldest first: `(id, tree_oid, files_json, created_at)`.
fn session_snapshot_rows(
    connection: &Connection,
    session_id: Uuid,
) -> Result<Vec<(String, String, String, i64)>, SnapshotError> {
    let session = session_id.to_string();
    let mut statement = connection
        .prepare(
            "SELECT id, git_tree_oid, files_json, created_at FROM snapshots \
             WHERE session_id = ?1 ORDER BY created_at ASC, rowid ASC",
        )
        .map_err(|error| {
            SnapshotError::Storage(format!("prepare snapshot review query: {error}"))
        })?;
    let rows = statement
        .query_map([&session], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .map_err(|error| SnapshotError::Storage(format!("query snapshots for review: {error}")))?;
    let mut collected = Vec::new();
    for row in rows {
        collected.push(row.map_err(|error| {
            SnapshotError::Storage(format!("read snapshot review row: {error}"))
        })?);
    }
    Ok(collected)
}

fn decode_files(files_json: &str, session_id: Uuid) -> Result<Vec<String>, SnapshotError> {
    serde_json::from_str::<Vec<String>>(files_json).map_err(|error| {
        SnapshotError::Storage(format!(
            "decode snapshots.files_json for session {session_id}: {error}"
        ))
    })
}

/// Resolve the union paths that exist in the baseline tree or on disk.
///
/// Baseline membership is read from the temporary index (already seeded with
/// the baseline tree). Missing paths that are not in the baseline are skipped:
/// they are neither created nor changed, and would make `git add -A` fail.
fn select_stageable(
    workspace_root: &Path,
    paths: &[String],
    engine: &ReviewGit<'_>,
) -> Result<(Vec<String>, bool), SnapshotError> {
    let mut tracked_args: Vec<&str> = vec!["ls-files", "-z", "--"];
    tracked_args.extend(paths.iter().map(String::as_str));
    let tracked_raw = engine.run(&tracked_args)?;
    let mut tracked: BTreeSet<String> = BTreeSet::new();
    let mut records = GitRecords::new(&tracked_raw, false);
    while let Some(raw) = records.next_token()? {
        if let Some(path) = records.path(raw) {
            tracked.insert(path.to_owned());
        }
    }
    let mut stageable = Vec::new();
    for path in paths {
        let on_disk = std::fs::symlink_metadata(workspace_root.join(path)).is_ok();
        if on_disk || tracked.contains(path) {
            stageable.push(path.clone());
        }
    }
    Ok((stageable, records.omitted))
}

/// Reject review paths whose nearest existing parent resolves outside the
/// workspace (for example a symlinked directory pointing elsewhere). The final
/// component may itself be a symlink: Git stages its link text, never the target.
fn ensure_review_parent_inside(workspace_root: &Path, relative: &str) -> Result<(), SnapshotError> {
    let absolute = workspace_root.join(relative);
    let mut cursor = absolute.parent();
    while let Some(directory) = cursor {
        match std::fs::canonicalize(directory) {
            Ok(canonical) => {
                if canonical.starts_with(workspace_root) {
                    return Ok(());
                }
                return Err(SnapshotError::Other(format!(
                    "refusing to review `{relative}`: its parent resolves outside the workspace"
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                cursor = directory.parent();
            }
            Err(error) => {
                return Err(SnapshotError::Io(format!(
                    "resolve review parent {}: {error}",
                    directory.display()
                )));
            }
        }
    }
    Err(SnapshotError::Io(format!(
        "review path `{relative}` has no existing ancestor in the workspace"
    )))
}

/// A cap can cut through a path, its UTF-8 encoding, or a multi-field
/// rename. Never treat an unterminated suffix as a complete Git token.
/// A malformed complete record is an error even when the list was cut.
pub(crate) struct GitRecords<'a> {
    remaining: &'a [u8],
    capped: bool,
    pub(crate) omitted: bool,
}

impl<'a> GitRecords<'a> {
    pub(crate) fn new(raw: &'a [u8], capped: bool) -> Self {
        Self {
            remaining: raw,
            capped,
            omitted: capped,
        }
    }

    pub(crate) fn next_token(&mut self) -> Result<Option<&'a [u8]>, SnapshotError> {
        if self.remaining.is_empty() {
            return Ok(None);
        }
        let Some(end) = self.remaining.iter().position(|b| *b == 0) else {
            self.remaining = &[];
            return self.incomplete();
        };
        if end == 0 {
            // Empty fields cannot be skipped. The next token could be a
            // status or the first path of an entirely different record.
            return Err(invalid_git_list());
        }
        let (token, rest) = self.remaining.split_at(end);
        self.remaining = &rest[1..];
        Ok(Some(token))
    }

    fn incomplete(&self) -> Result<Option<&'a [u8]>, SnapshotError> {
        if self.capped {
            Ok(None)
        } else {
            Err(invalid_git_list())
        }
    }

    fn required_path(&mut self) -> Result<Option<&'a [u8]>, SnapshotError> {
        if self.remaining.is_empty() {
            return self.incomplete();
        }
        self.next_token()
    }

    pub(crate) fn path(&mut self, raw: &'a [u8]) -> Option<&'a str> {
        // A lossy replacement could select a different, valid path.
        match std::str::from_utf8(raw) {
            Ok(path) => Some(path),
            Err(_) => {
                self.omitted = true;
                None
            }
        }
    }
}

fn invalid_git_list() -> SnapshotError {
    SnapshotError::Git("Git returned an invalid file list.".to_owned())
}

fn status_kind(status: &[u8]) -> Result<ReviewFileStatus, SnapshotError> {
    match status {
        b"A" => Ok(ReviewFileStatus::Added),
        b"D" => Ok(ReviewFileStatus::Deleted),
        b"M" | b"T" => Ok(ReviewFileStatus::Modified),
        [code @ (b'R' | b'C' | b'M'), score @ ..]
            if score.len() == 3
                && score.iter().all(u8::is_ascii_digit)
                && score <= b"100".as_slice() =>
        {
            Ok(match code {
                b'R' => ReviewFileStatus::Renamed,
                b'C' => ReviewFileStatus::Added,
                _ => ReviewFileStatus::Modified,
            })
        }
        _ => Err(invalid_git_list()),
    }
}

/// Ordinary entries are status\0path\0. Renames and copies carry both
/// endpoints, and a copy is added with the source recorded in old_path.
pub(crate) fn parse_name_status(
    raw: &[u8],
    capped: bool,
) -> Result<(Vec<StatusEntry>, bool), SnapshotError> {
    let mut entries = Vec::new();
    let mut records = GitRecords::new(raw, capped);
    while let Some(code) = records.next_token()? {
        let status = status_kind(code)?;
        let Some(first) = records.required_path()? else {
            break;
        };
        let (old_path, path) = if matches!(code[0], b'R' | b'C') {
            let Some(dest) = records.required_path()? else {
                break;
            };
            let Some(old) = records.path(first) else {
                continue;
            };
            (Some(old.to_owned()), dest)
        } else {
            (None, first)
        };
        if let Some(path) = records.path(path) {
            entries.push(StatusEntry {
                status,
                path: path.to_owned(),
                old_path,
            });
        }
    }
    Ok((entries, records.omitted))
}

/// Ordinary records are adds\tdels\tpath\0. A rename/copy has an empty
/// path field and two separate endpoints. Stats use the destination.
pub(crate) fn parse_numstat(
    raw: &[u8],
    capped: bool,
) -> Result<(HashMap<String, NumstatEntry>, bool), SnapshotError> {
    let mut map = HashMap::new();
    let mut records = GitRecords::new(raw, capped);
    while let Some(chunk) = records.next_token()? {
        let mut fields = chunk.splitn(3, |byte| *byte == b'\t');
        let adds = fields.next().ok_or_else(invalid_git_list)?;
        let dels = fields.next().ok_or_else(invalid_git_list)?;
        let path = fields.next().ok_or_else(invalid_git_list)?;
        let binary = adds == b"-" && dels == b"-";
        let additions = if binary { 0 } else { parse_count(adds)? };
        let deletions = if binary { 0 } else { parse_count(dels)? };
        let path = if path.is_empty() {
            let Some(source) = records.required_path()? else {
                break;
            };
            let Some(dest) = records.required_path()? else {
                break;
            };
            if records.path(source).is_none() {
                continue;
            }
            dest
        } else {
            path
        };
        if let Some(path) = records.path(path) {
            map.insert(
                path.to_owned(),
                NumstatEntry {
                    additions,
                    deletions,
                    binary,
                },
            );
        }
    }
    Ok((map, records.omitted))
}

fn parse_count(raw: &[u8]) -> Result<u64, SnapshotError> {
    if !raw.iter().all(u8::is_ascii_digit) {
        return Err(invalid_git_list());
    }
    std::str::from_utf8(raw)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or_else(invalid_git_list)
}

/// Clamp overlong patch lines so one giant minified line cannot dominate the
/// payload; returns the clamped text and whether any line was shortened.
pub(crate) fn clamp_diff_lines(diff: &str, max_chars: usize) -> (String, bool) {
    if diff.is_empty() {
        return (String::new(), false);
    }
    let mut out = String::with_capacity(diff.len());
    let mut clamped = false;
    for (index, line) in diff.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if line.chars().count() > max_chars {
            out.extend(line.chars().take(max_chars));
            out.push('…');
            clamped = true;
        } else {
            out.push_str(line);
        }
    }
    (out, clamped)
}

/// Thin wrapper around the hidden-repository Git command used by the review.
struct ReviewGit<'a> {
    git_dir: &'a Path,
    work_tree: &'a Path,
    index: &'a Path,
}

impl ReviewGit<'_> {
    fn command(&self) -> Command {
        let mut command = git_command(self.git_dir, Some(self.work_tree));
        command
            .env("GIT_INDEX_FILE", self.index)
            // Literal pathspecs on every command: snapshot paths are exact
            // files, so names containing `*`, `?` or `[` must never expand as
            // globs (and must not pull unrelated matching files into scope).
            .args(["--literal-pathspecs", "-c", "core.quotePath=false"]);
        command
    }

    /// Run a Git command that must succeed and return its stdout.
    fn run(&self, args: &[&str]) -> Result<Vec<u8>, SnapshotError> {
        let output = self
            .command()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| {
                SnapshotError::Git(format!("failed to run `git {}`: {error}", args.join(" ")))
            })?;
        if !output.status.success() {
            return Err(SnapshotError::Git(format!(
                "`git {}` failed with {}: {}",
                args.join(" "),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(output.stdout)
    }

    /// Run a Git diff and read at most `cap` stdout bytes (+1 to detect a cut).
    ///
    /// Returns the bytes read and whether the output was cut at the cap. The
    /// child is killed once the cap is exceeded so a huge patch cannot keep
    /// producing output after the review has already bounded it.
    fn run_capped(&self, args: &[&str], cap: usize) -> Result<(Vec<u8>, bool), SnapshotError> {
        let mut child = self
            .command()
            .args(args.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                SnapshotError::Git(format!("failed to run `git {}`: {error}", args.join(" ")))
            })?;
        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SnapshotError::Git(
                "`git diff` did not expose a stdout pipe".to_owned(),
            ));
        };
        let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
        let mut buffer = Vec::new();
        stdout
            .by_ref()
            .take(limit)
            .read_to_end(&mut buffer)
            .map_err(|error| SnapshotError::Git(format!("read `git diff` output: {error}")))?;
        let truncated = buffer.len() > cap;
        if truncated {
            buffer.truncate(cap);
            let _ = child.kill();
            let _ = child.wait();
            return Ok((buffer, true));
        }
        drop(stdout);
        let output = child
            .wait_with_output()
            .map_err(|error| SnapshotError::Git(format!("wait for `git diff`: {error}")))?;
        if !output.status.success() {
            return Err(SnapshotError::Git(format!(
                "`git {}` failed with {}: {}",
                args.join(" "),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok((buffer, false))
    }
}

// ===========================================================================
// Tests — real temp workspace + `GitSnapshotManager` snapshots (T30).
// Kept in-module so the change stays inside the card's allowed `src/**` scope;
// every test injects temp workspace/state/db paths and never touches $HOME.
// ===========================================================================
#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshots::GitSnapshotManager;
    use opencode_core::snapshot::SnapshotManager;

    use std::path::{Path, PathBuf};

    use tempfile::TempDir;
    use uuid::Uuid;

    struct Fixture {
        _root: TempDir,
        workspace: PathBuf,
        db_path: PathBuf,
        manager: GitSnapshotManager,
        session_id: Uuid,
    }

    impl Fixture {
        async fn new() -> Self {
            let root = tempfile::tempdir().expect("temp dir");
            let workspace = root.path().join("workspace");
            let state_root = root.path().join("state");
            let db_path = root.path().join("data").join("opencode.db");
            std::fs::create_dir_all(&workspace).expect("create workspace");
            let manager = GitSnapshotManager::new(workspace.clone(), state_root, db_path.clone())
                .expect("construct manager");
            let session_id = Uuid::new_v4();
            // First call migrates the fresh database; then a session row can exist.
            assert_eq!(manager.latest(session_id).await.expect("fresh query"), None);
            insert_session_row(&db_path, session_id, &workspace);
            Self {
                _root: root,
                workspace,
                db_path,
                manager,
                session_id,
            }
        }

        fn write(&self, relative: &str, content: &str) {
            let path = self.workspace.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent");
            }
            std::fs::write(&path, content).expect("write workspace file");
        }

        fn write_bytes(&self, relative: &str, content: &[u8]) {
            let path = self.workspace.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent");
            }
            std::fs::write(&path, content).expect("write workspace bytes");
        }

        fn remove(&self, relative: &str) {
            std::fs::remove_file(self.workspace.join(relative)).expect("remove workspace file");
        }

        async fn snapshot(&self, session: Uuid, paths: &[&str]) -> String {
            let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
            self.manager
                .snapshot(session, Uuid::new_v4(), &paths)
                .await
                .expect("snapshot")
                .id
                .to_string()
        }

        async fn review(&self, session: Uuid) -> SessionReview {
            self.manager
                .review_session(session)
                .await
                .expect("review succeeds")
        }
    }

    // Native callers can use a local alias. The desktop records the
    // normalized canonical workspace and deliberately rejects other spellings.
    fn register_displayed_owner(fixture: &Fixture) {
        let path = opencode_core::normalize_path(fixture.manager.canonical_workspace_root());
        let path = path.strip_prefix("//?/").unwrap_or(&path);
        let db = rusqlite::Connection::open(&fixture.db_path).unwrap();
        db.execute(
            "UPDATE sessions SET workspace_path=?1 WHERE id=?2",
            [path, &fixture.session_id.to_string()],
        )
        .unwrap();
    }

    fn insert_session_row(db_path: &Path, session_id: Uuid, workspace: &Path) {
        let connection = rusqlite::Connection::open(db_path).expect("open database");
        connection
            .execute(
                "INSERT INTO sessions \
                 (id, title, workspace_path, mode, model_id, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    session_id.to_string(),
                    "review test",
                    workspace.to_string_lossy(),
                    "build",
                    "test-model",
                    1_i64,
                    1_i64,
                ],
            )
            .expect("insert session row");
    }

    fn insert_raw_snapshot(db_path: &Path, session_id: Uuid, tree_oid: &str, files_json: &str) {
        let connection = rusqlite::Connection::open(db_path).expect("open database");
        connection
            .execute(
                "INSERT INTO snapshots \
                 (id, session_id, message_id, git_tree_oid, files_json, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    Uuid::new_v4().to_string(),
                    session_id.to_string(),
                    Uuid::new_v4().to_string(),
                    tree_oid,
                    files_json,
                    opencode_core::now_millis(),
                ],
            )
            .expect("insert raw snapshot row");
    }

    /// Deterministic recursive workspace digest: relative path -> bytes.
    fn dir_digest(root: &Path) -> Vec<(String, Vec<u8>)> {
        fn walk(root: &Path, directory: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            let mut entries: Vec<_> = std::fs::read_dir(directory)
                .expect("read dir")
                .map(|entry| entry.expect("entry"))
                .collect();
            entries.sort_by_key(|entry| entry.path());
            for entry in entries {
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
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

    fn file<'a>(review: &'a SessionReview, path: &str) -> &'a ReviewFile {
        review
            .files
            .iter()
            .find(|file| file.path == path)
            .unwrap_or_else(|| panic!("review is missing `{path}`: {:?}", review.files))
    }

    #[tokio::test]
    async fn session_review_ignores_eol_churn_but_the_patch_applies_and_undo_restores_exact_bytes()
    {
        for (before, after) in [("\r\n", "\n"), ("\n", "\r\n")] {
            let fixture = Fixture::new().await;
            let id = fixture.session_id;
            let original = ["one", "two", "three", "four", ""].join(before);
            let converted = original.replace(before, after);
            let changed = converted.replace("two", "TWO");
            for name in ["only.txt", "mixed.txt"] {
                fixture.write(name, &original);
            }
            let snapshot = fixture.snapshot(id, &["only.txt", "mixed.txt"]).await;
            fixture.write("only.txt", &converted);
            fixture.write("mixed.txt", &changed);
            let review = fixture.review(id).await;
            assert_eq!(review.files.len(), 2);
            let only = file(&review, "only.txt");
            assert_eq!((only.additions, only.deletions), (0, 0));
            assert!(only.diff.is_empty());
            let mixed = file(&review, "mixed.txt");
            assert_eq!((mixed.additions, mixed.deletions), (1, 1));
            assert!(mixed.diff.contains("+TWO") && !mixed.diff.contains("+one"));
            assert_eq!((review.totals.additions, review.totals.deletions), (1, 1));
            assert!(!review.totals.truncated);
            assert_eq!(review.line_ending_patches.len(), 2);
            let receipt = serde_json::to_vec(&review).unwrap();
            assert_eq!(
                serde_json::to_vec(&fixture.review(id).await).unwrap(),
                receipt
            );
            let patch = review
                .into_patch_files()
                .into_iter()
                .map(|f| f.diff)
                .collect::<String>();
            let path = fixture.workspace.join("session.patch");
            std::fs::write(&path, patch).unwrap();
            fixture
                .manager
                .restore(Uuid::parse_str(&snapshot).unwrap())
                .await
                .unwrap();
            for name in ["only.txt", "mixed.txt"] {
                assert_eq!(
                    std::fs::read(fixture.workspace.join(name)).unwrap(),
                    original.as_bytes()
                );
            }
            let result = git_command(fixture.manager.git_dir(), Some(&fixture.workspace))
                .current_dir(&fixture.workspace)
                .arg("apply")
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert_eq!(
                std::fs::read(fixture.workspace.join("mixed.txt")).unwrap(),
                changed.as_bytes()
            );
            assert_eq!(
                std::fs::read(fixture.workspace.join("only.txt")).unwrap(),
                converted.as_bytes()
            );
            assert!(!fixture.workspace.join(".git").exists());
        }
    }

    #[tokio::test]
    async fn session_review_eol_filter_preserves_spaces_internal_cr_and_final_newline_changes() {
        let fixture = Fixture::new().await;
        let id = fixture.session_id;
        let cases = [
            ("spaces", "a\n", "a  \n"),
            ("eof", "one\ntwo", "one\ntwo\n"),
            ("middle", "a\rb\n", "ab\n"),
        ];
        for (name, before, _) in cases {
            fixture.write(name, before);
        }
        fixture
            .snapshot(id, &["spaces", "eof", "middle", "new"])
            .await;
        for (name, _, after) in cases {
            fixture.write(name, after);
        }
        fixture.write("new", "one\r\ntwo\r\n");
        let review = fixture.review(id).await;
        for (name, _, _) in cases {
            let changed = file(&review, name);
            assert_eq!((changed.additions, changed.deletions), (1, 1), "{name}");
            assert!(!changed.diff.is_empty());
        }
        assert_eq!(file(&review, "new").additions, 2);
        assert!(file(&review, "eof")
            .diff
            .contains("No newline at end of file"));
        assert!(review.line_ending_patches.is_empty());
        assert!(serde_json::to_value(review)
            .unwrap()
            .get("line_ending_patches")
            .is_none());
    }

    #[tokio::test]
    async fn session_review_omits_oversize_eol_patches_instead_of_exporting_display_context() {
        let fixture = Fixture::new().await;
        let id = fixture.session_id;
        let large = "old words\r\n".repeat(5700);
        fixture.write("large.txt", &large);
        fixture.snapshot(id, &["large.txt"]).await;
        fixture.write(
            "large.txt",
            &large.replace("\r\n", "\n").replacen("old", "new", 1),
        );
        let review = fixture.review(id).await;
        let item = file(&review, "large.txt");
        assert_eq!((item.additions, item.deletions), (1, 1));
        assert!(item.diff.contains("+new words"));
        assert!(item.truncated && review.totals.truncated);
        assert!(review.line_ending_patches["large.txt"].is_empty());
        assert!(review.into_patch_files()[0].diff.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn review_compares_earliest_snapshot_to_worktree_and_is_read_only() {
        let fixture = Fixture::new().await;
        fixture.write("keep.txt", "keep\n");
        fixture.write("src/mod.txt", "one\ntwo\nthree\n");
        fixture.write("old.txt", "gone\n");
        fixture.write("unscoped.txt", "untouched\n");

        // Baseline snapshot (earliest) records the paths the session will touch.
        let baseline_id = fixture
            .snapshot(
                fixture.session_id,
                &["src/mod.txt", "old.txt", "new.txt", "unscoped.txt"],
            )
            .await;

        // First edit round.
        fixture.write("src/mod.txt", "one\nTWO\nthree\nfour\n");
        fixture.write("new.txt", "new\nfile\n");
        fixture.remove("old.txt");
        // A second snapshot (before the next edit) must not replace the baseline.
        fixture.snapshot(fixture.session_id, &["src/mod.txt"]).await;
        // Later edit after the last snapshot is still in the worktree → included.
        fixture.write("src/mod.txt", "one\nTWO\nthree\nfour\nfive\n");
        // `unscoped.txt` is in the union (recorded above) but a separate file
        // changed by someone else after the baseline is never in scope.
        fixture.write("unrelated.txt", "changed elsewhere\n");
        fixture.write("unscoped.txt", "baseline\n");

        let index_before = std::fs::read(fixture.manager.git_dir().join("index")).expect("index");
        let workspace_before = dir_digest(&fixture.workspace);

        let review = fixture.review(fixture.session_id).await;

        let baseline = review.baseline.as_ref().expect("baseline metadata");
        assert_eq!(baseline.snapshot_id.to_string(), baseline_id);
        assert_eq!(baseline.snapshots, 2);
        assert_eq!(review.session_id, fixture.session_id);
        // T68: the session review keeps its source/label and reports a
        // non-Git workspace as such (Git metadata is additive).
        assert_eq!(review.source, ReviewSource::Session);
        assert_eq!(review.label.as_deref(), Some("Session"));
        assert!(review.base.is_none());
        assert!(!review.is_git);
        assert!(review.bases.is_empty());
        assert!(review.current_branch.is_none());

        // `unscoped.txt` changed since the baseline AND is in the union → shown.
        // `unrelated.txt` was never recorded by a snapshot → never shown.
        let paths: Vec<&str> = review.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["new.txt", "old.txt", "src/mod.txt", "unscoped.txt"]
        );
        assert!(!paths.contains(&"unrelated.txt"));
        assert!(!paths.contains(&"keep.txt"));

        let added = file(&review, "new.txt");
        assert_eq!(added.status, ReviewFileStatus::Added);
        assert_eq!((added.additions, added.deletions), (2, 0));
        assert!(added.diff.contains("+new") && added.diff.contains("+file"));
        assert!(!added.binary && !added.truncated);

        let deleted = file(&review, "old.txt");
        assert_eq!(deleted.status, ReviewFileStatus::Deleted);
        assert_eq!((deleted.additions, deleted.deletions), (0, 1));
        assert!(deleted.diff.contains("-gone"));
        assert!(deleted.diff.contains("+++ /dev/null"));

        let modified = file(&review, "src/mod.txt");
        assert_eq!(modified.status, ReviewFileStatus::Modified);
        assert_eq!((modified.additions, modified.deletions), (3, 1));
        assert!(modified.diff.contains("-two"));
        assert!(modified.diff.contains("+TWO"));
        assert!(modified.diff.contains("+five"));
        assert!(!modified.binary && !modified.truncated);

        assert_eq!(
            (
                review.totals.files,
                review.totals.additions,
                review.totals.deletions,
                review.totals.truncated,
            ),
            (4, 6, 3, false)
        );

        // Read-only: workspace bytes, hidden index and the absence of `.git` are
        // unchanged by the review; no temp index file from this manager is left in
        // the hidden git dir.
        assert_eq!(dir_digest(&fixture.workspace), workspace_before);
        assert_eq!(
            std::fs::read(fixture.manager.git_dir().join("index")).expect("index after"),
            index_before
        );
        assert!(!fixture.workspace.join(".git").exists());
        let leftovers: Vec<_> = std::fs::read_dir(fixture.manager.git_dir())
            .expect("read hidden git dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("truongcode-review-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp review index left behind: {leftovers:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn review_is_scoped_per_session_and_empty_without_snapshots() {
        let fixture = Fixture::new().await;
        fixture.write("a.txt", "a0\n");
        fixture.write("b.txt", "b0\n");
        let baseline_a = fixture.snapshot(fixture.session_id, &["a.txt"]).await;
        fixture.write("a.txt", "a1\n");

        // A second session in the same workspace has its own baseline (captured
        // after a.txt changed) and only b.txt is in its union.
        let other = Uuid::new_v4();
        insert_session_row(&fixture.db_path, other, &fixture.workspace);
        fixture.snapshot(other, &["b.txt"]).await;
        fixture.write("b.txt", "b1\n");
        fixture.write("c.txt", "created by another session\n");

        let first = fixture.review(fixture.session_id).await;
        assert_eq!(
            first.baseline.as_ref().map(|b| b.snapshot_id.to_string()),
            Some(baseline_a)
        );
        assert_eq!(first.files.len(), 1);
        assert_eq!(first.files[0].path, "a.txt");
        assert_eq!(first.files[0].status, ReviewFileStatus::Modified);
        assert!(first.files[0].diff.contains("-a0") && first.files[0].diff.contains("+a1"));

        let second = fixture.review(other).await;
        assert_eq!(second.files.len(), 1);
        assert_eq!(second.files[0].path, "b.txt");
        assert!(second.files[0].diff.contains("-b0") && second.files[0].diff.contains("+b1"));
        assert_eq!(second.baseline.as_ref().map(|b| b.snapshots), Some(1));

        // A valid session with no snapshots and an unknown session both resolve to
        // an empty review with no baseline.
        let fresh = Uuid::new_v4();
        insert_session_row(&fixture.db_path, fresh, &fixture.workspace);
        let empty = fixture.review(fresh).await;
        assert!(empty.files.is_empty());
        assert!(empty.baseline.is_none());
        assert_eq!(empty.totals.files, 0);
        assert!(!empty.totals.truncated);
        let unknown = fixture.review(Uuid::new_v4()).await;
        assert!(unknown.files.is_empty());
        assert!(unknown.baseline.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn review_reports_binary_files_without_patch_text() {
        let fixture = Fixture::new().await;
        fixture.write_bytes("asset.bin", b"before\0binary\x01data");
        fixture.snapshot(fixture.session_id, &["asset.bin"]).await;
        fixture.write_bytes("asset.bin", b"after\0binary\x02data");
        fixture.write("note.txt", "before\n");
        fixture.snapshot(fixture.session_id, &["note.txt"]).await;
        fixture.write("note.txt", "after\n");

        let review = fixture.review(fixture.session_id).await;
        let binary = file(&review, "asset.bin");
        assert_eq!(binary.status, ReviewFileStatus::Modified);
        assert!(binary.binary);
        assert!(binary.diff.is_empty());
        assert_eq!((binary.additions, binary.deletions), (0, 0));
        assert!(!binary.truncated);
        // The text file in the same review still carries its diff.
        let text = file(&review, "note.txt");
        assert!(!text.binary);
        assert!(text.diff.contains("+after"));
        // `note.txt` was created after the baseline snapshot, so it is an addition.
        assert_eq!(text.status, ReviewFileStatus::Added);
        assert_eq!((text.additions, text.deletions), (1, 0));
        // Binary files contribute no lines to the totals.
        assert_eq!((review.totals.additions, review.totals.deletions), (1, 0));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn review_bounds_patch_lines_per_file_and_totals() {
        // Per-file byte cap + long-line clamp.
        let fixture = Fixture::new().await;
        fixture.write("big.txt", "start\n");
        fixture.write("long.txt", "start\n");
        fixture
            .snapshot(fixture.session_id, &["big.txt", "long.txt"])
            .await;
        let mut big = String::new();
        for index in 0..3_000 {
            big.push_str(&format!("line-{index:04} {}\n", "x".repeat(40)));
        }
        fixture.write("big.txt", &big);
        let mut long = String::from("start\n");
        long.push_str(&"y".repeat(MAX_REVIEW_LINE_CHARS * 2));
        long.push('\n');
        fixture.write("long.txt", &long);

        let review = fixture.review(fixture.session_id).await;
        let big_file = file(&review, "big.txt");
        assert!(big_file.truncated, "oversized patch must be flagged");
        assert!(big_file.diff.len() <= MAX_REVIEW_FILE_DIFF_BYTES);
        assert!(!big_file.diff.is_empty());
        assert_eq!(big_file.additions, 3_000);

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

        // Total byte cap: eight 64 KiB files fill the 512 KiB budget; the ninth
        // and tenth are omitted with `truncated: true` and an empty diff.
        let fixture = Fixture::new().await;
        let names: Vec<String> = (0..10)
            .map(|index| format!("bulk/f{index:02}.txt"))
            .collect();
        for name in &names {
            fixture.write(name, "start\n");
        }
        let path_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        fixture.snapshot(fixture.session_id, &path_refs).await;
        for name in &names {
            let mut content = String::new();
            for line in 0..1_600 {
                content.push_str(&format!("bulk-{line:04} {}\n", "z".repeat(50)));
            }
            fixture.write(name, &content);
        }
        let review = fixture.review(fixture.session_id).await;
        assert_eq!(review.files.len(), 10);
        let total_diff: usize = review.files.iter().map(|file| file.diff.len()).sum();
        assert!(
            total_diff <= MAX_REVIEW_TOTAL_DIFF_BYTES,
            "total diff {total_diff} exceeded the cap"
        );
        let omitted = review
            .files
            .iter()
            .filter(|file| file.truncated && file.diff.is_empty())
            .count();
        assert!(
            omitted >= 1,
            "expected files omitted once the total budget ran out"
        );
        assert!(review
            .files
            .iter()
            .all(|file| file.diff.len() <= MAX_REVIEW_FILE_DIFF_BYTES));
        assert!(review.totals.truncated);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn review_caps_the_number_of_files_and_keeps_the_flag() {
        let fixture = Fixture::new().await;
        let names: Vec<String> = (0..MAX_REVIEW_FILES + 1)
            .map(|index| format!("many/f{index:03}.txt"))
            .collect();
        for name in &names {
            fixture.write(name, "before\n");
        }
        let path_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        fixture.snapshot(fixture.session_id, &path_refs).await;
        for name in &names {
            fixture.write(name, "after\n");
        }

        let review = fixture.review(fixture.session_id).await;
        assert_eq!(review.files.len(), MAX_REVIEW_FILES);
        assert_eq!(review.totals.files, MAX_REVIEW_FILES);
        assert!(review.totals.truncated);
        assert!(review
            .files
            .iter()
            .all(|file| file.path.starts_with("many/")));
        // Sorted union → the last path is the one dropped.
        assert!(!review
            .files
            .iter()
            .any(|file| file.path == names[MAX_REVIEW_FILES]));
        register_displayed_owner(&fixture);
        let next = review.next_page.clone().unwrap();
        assert!(!serde_json::to_value(&review)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("next_page"));
        assert!(fixture
            .manager
            .review_displayed_session_page(fixture.session_id, 2, Some(next.clone()))
            .await
            .is_err());
        let last = fixture
            .manager
            .review_displayed_session_page(fixture.session_id, 1, Some(next))
            .await
            .unwrap();
        assert_eq!(last.baseline, review.baseline);
        assert_eq!(last.files.len(), 1);
        assert_eq!(last.files[0].path, names[MAX_REVIEW_FILES]);
        assert!(last.files[0].diff.contains("+after"));
        assert_eq!(last.totals.files, 1);
        assert!(last.totals.truncated);
        assert!(last.next_page.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unchanged_snapshot_page_has_a_private_continuation_and_rechecks_the_last_page() {
        let fixture = Fixture::new().await;
        let paths: Vec<_> = (0..=MAX_REVIEW_FILES)
            .map(|n| format!("many/file{n:04}.txt"))
            .collect();
        let names: Vec<_> = paths.iter().map(String::as_str).collect();
        let last = names[MAX_REVIEW_FILES];
        fixture.write(last, "original\n");
        fixture.snapshot(fixture.session_id, &names).await;
        fixture.write(last, "changed\n");
        let id = fixture.session_id;
        register_displayed_owner(&fixture);
        let first = fixture
            .manager
            .review_displayed_session(id, 1)
            .await
            .unwrap();
        assert!(first.files.is_empty());
        assert!(first.totals.truncated);
        let next = first.next_page.unwrap();
        assert_eq!(format!("{next:?}"), "ReviewCursor");
        let second = fixture
            .manager
            .review_displayed_session_page(id, 1, Some(next.clone()))
            .await
            .unwrap();
        assert_eq!(second.files.len(), 1);
        assert_eq!(second.files[0].path, last);
        assert!(second.next_page.is_none());
        fixture.write(last, "original\n");
        let fresh = fixture
            .manager
            .review_displayed_session_page(id, 1, Some(next))
            .await
            .unwrap();
        assert!(fresh.files.is_empty());
        assert!(fresh.totals.truncated);
        assert!(fresh.next_page.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn review_treats_glob_characters_in_snapshot_paths_literally() {
        let fixture = Fixture::new().await;
        fixture.write("notes/a[1].txt", "before\n");
        fixture.write("notes/a1.txt", "other\n");
        // Only the bracketed path is recorded by this session's snapshots.
        fixture
            .snapshot(fixture.session_id, &["notes/a[1].txt"])
            .await;
        fixture.write("notes/a[1].txt", "after\n");
        // An unrelated path that a glob pathspec would have matched.
        fixture.write("notes/a1.txt", "changed elsewhere\n");

        let review = fixture.review(fixture.session_id).await;
        let paths: Vec<&str> = review.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec!["notes/a[1].txt"], "glob leaked into scope");
        assert!(review.files[0].diff.contains("+after"));
        assert!(!review.files[0].diff.contains("changed elsewhere"));
    }

    #[tokio::test]
    async fn review_readers_reject_an_identical_replacement_until_the_original_is_back() {
        let fixture = Fixture::new().await;
        let id = fixture.session_id;
        let manager = &fixture.manager;
        let workspace = opencode_core::normalize_path(manager.canonical_workspace_root());
        let owner = workspace.strip_prefix("//?/").unwrap_or(&workspace);
        rusqlite::Connection::open(&fixture.db_path)
            .unwrap()
            .execute("UPDATE sessions SET workspace_path=?1", [owner])
            .unwrap();
        fixture.write("project.txt", "old\n");
        fixture.snapshot(id, &["project.txt"]).await;
        fixture.write("project.txt", "current\n");
        assert_eq!(
            manager
                .review_displayed_session(id, 1)
                .await
                .unwrap()
                .files
                .len(),
            1
        );

        // These are closed files. Preserve the original inode so a copy
        // with the same session ID, timestamp and even tree cannot take over.
        let original = fixture.db_path.with_extension("original");
        std::fs::rename(&fixture.db_path, &original).unwrap();
        std::fs::copy(&original, &fixture.db_path).unwrap();
        let before = std::fs::read(&fixture.db_path).unwrap();
        assert!(manager.review_displayed_session(id, 1).await.is_err());
        assert!(manager.review_local_session(Some(id)).await.is_err());
        assert!(manager.review_local_session(None).await.is_err());
        assert!(manager.review_session(id).await.is_err());
        assert_eq!(std::fs::read(&fixture.db_path).unwrap(), before);
        assert!(!fixture.db_path.with_extension("db-shm").exists());
        assert!(!fixture.db_path.with_extension("db-wal").exists());

        std::fs::remove_file(&fixture.db_path).unwrap();
        std::fs::rename(&original, &fixture.db_path).unwrap();
        for review in [
            manager.review_displayed_session(id, 1).await.unwrap(),
            manager.review_local_session(None).await.unwrap().unwrap(),
            manager.review_session(id).await.unwrap(),
        ] {
            assert_eq!(review.files.len(), 1);
            assert!(review.files[0].diff.contains("+current"));
        }
    }

    #[tokio::test]
    async fn review_native_api_preserves_empty_results_without_creating_a_store_or_accepting_other_projects(
    ) {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("root");
        let db = root.path().join("profile/db");
        std::fs::create_dir(&workspace).unwrap();
        let manager =
            GitSnapshotManager::new(workspace, root.path().join("state"), db.clone()).unwrap();
        let id = Uuid::new_v4();
        let empty = manager.review_session(id).await.unwrap();
        assert_eq!(empty.session_id, id);
        assert_eq!(empty.label.as_deref(), Some("Session"));
        assert!(empty.baseline.is_none() && empty.files.is_empty());
        assert!(!db.parent().unwrap().exists());
        assert!(!manager.git_dir().exists());

        let fixture = Fixture::new().await;
        let id = fixture.session_id;
        fixture.write("project.txt", "old\n");
        fixture.snapshot(id, &["project.txt"]).await;
        fixture.write("project.txt", "current\n");
        assert_eq!(fixture.review(id).await.files.len(), 1);
        rusqlite::Connection::open(&fixture.db_path)
            .unwrap()
            .execute(
                "UPDATE sessions SET workspace_path='PRIVATE_OTHER_PROJECT'",
                [],
            )
            .unwrap();
        let failure = fixture
            .manager
            .review_session(id)
            .await
            .unwrap_err()
            .to_string();
        assert!(failure.contains("different workspace"));
        assert!(!failure.contains("PRIVATE_OTHER_PROJECT"));
    }

    #[tokio::test]
    async fn displayed_review_requires_the_same_chat_and_never_creates_or_converts_history() {
        let fixture = Fixture::new().await;
        let id = fixture.session_id;
        let manager = &fixture.manager;
        let other = Uuid::new_v4();
        let owner = opencode_core::normalize_path(manager.canonical_workspace_root());
        let owner = owner.strip_prefix("//?/").unwrap_or(&owner);
        {
            let db = rusqlite::Connection::open(&fixture.db_path).unwrap();
            db.execute("UPDATE sessions SET workspace_path=?1", [owner])
                .unwrap();
        }
        let initial = manager.review_displayed_session(id, 1).await.unwrap();
        assert_eq!(initial.session_id, id);
        assert!(initial.files.is_empty());
        assert!(manager.review_displayed_session(other, 1).await.is_err());
        fixture.write("visible.txt", "old\n");
        fixture.snapshot(id, &["visible.txt"]).await;
        fixture.write("visible.txt", "new\n");
        {
            let db = rusqlite::Connection::open(&fixture.db_path).unwrap();
            db.execute("UPDATE sessions SET created_at=2", []).unwrap();
            assert!(manager.review_displayed_session(id, 1).await.is_err());
            let live = manager.review_displayed_session(id, 2).await.unwrap();
            assert_eq!(live.files.len(), 1);
            assert_eq!(live.files[0].path, "visible.txt");
            db.execute(
                "UPDATE sessions SET workspace_path='OTHER_PRIVATE_PROJECT'",
                [],
            )
            .unwrap();
            let error = manager.review_displayed_session(id, 2).await.unwrap_err();
            assert!(!error.to_string().contains("OTHER_PRIVATE_PROJECT"));
        }
        std::fs::remove_file(&fixture.db_path).unwrap();
        assert!(manager.review_displayed_session(id, 2).await.is_err());
        assert!(!fixture.db_path.exists());
        {
            let db = rusqlite::Connection::open(&fixture.db_path).unwrap();
            db.execute("CREATE TABLE unrelated(private_value TEXT)", [])
                .unwrap();
        }
        let before = std::fs::read(&fixture.db_path).unwrap();
        assert!(manager.review_displayed_session(id, 2).await.is_err());
        assert_eq!(std::fs::read(&fixture.db_path).unwrap(), before);
        assert!(!fixture.db_path.with_extension("db-wal").exists());
        assert!(!fixture.db_path.with_extension("db-shm").exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn review_returns_clean_errors_for_corrupt_snapshots_and_escaping_paths() {
        // A snapshot row pointing at a tree that does not exist is a clean Git error.
        let fixture = Fixture::new().await;
        fixture.write("a.txt", "before\n");
        fixture.snapshot(fixture.session_id, &["a.txt"]).await;
        let broken = Uuid::new_v4();
        insert_session_row(&fixture.db_path, broken, &fixture.workspace);
        insert_raw_snapshot(
            &fixture.db_path,
            broken,
            "0000000000000000000000000000000000000000",
            r#"["a.txt"]"#,
        );
        let error = fixture
            .manager
            .review_session(broken)
            .await
            .expect_err("missing baseline tree must fail cleanly");
        assert!(
            matches!(error, opencode_core::snapshot::SnapshotError::Git(_)),
            "expected a typed Git error, got {error:?}"
        );

        // A stored path whose parent resolves outside the workspace (symlinked
        // directory) is refused before any file is read.
        let escaping = Uuid::new_v4();
        insert_session_row(&fixture.db_path, escaping, &fixture.workspace);
        let outside = fixture._root.path().join("outside");
        std::fs::create_dir_all(&outside).expect("create outside dir");
        std::fs::write(outside.join("secret.txt"), "top secret\n").expect("outside file");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, fixture.workspace.join("linked")).expect("symlink");
        #[cfg(unix)]
        {
            let tree = fixture
                .manager
                .latest(fixture.session_id)
                .await
                .expect("latest")
                .expect("baseline row")
                .git_tree_oid;
            insert_raw_snapshot(
                &fixture.db_path,
                escaping,
                &tree,
                r#"["linked/secret.txt"]"#,
            );
            let error = fixture
                .manager
                .review_session(escaping)
                .await
                .expect_err("escaping path must be refused");
            assert!(
                error.to_string().contains("outside the workspace"),
                "unexpected error: {error}"
            );
            assert!(
                !error.to_string().contains("top secret"),
                "error must never echo file content"
            );
        }
    }

    #[test]
    fn git_source_parsers_handle_renames_copies_and_legacy_payloads() {
        // `--name-status -z`: ordinary records carry one path, R/C records two.
        let raw = b"R094\0old.txt\0new.txt\0C100\0src.txt\0copy.txt\0M\0plain.txt\0A\0added.txt\0D\0gone.txt\0";
        let (entries, omitted) = parse_name_status(raw, false).expect("parse name-status");
        assert!(!omitted);
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].status, ReviewFileStatus::Renamed);
        assert_eq!(entries[0].path, "new.txt");
        assert_eq!(entries[0].old_path.as_deref(), Some("old.txt"));
        assert_eq!(entries[1].status, ReviewFileStatus::Added);
        assert_eq!(entries[1].path, "copy.txt");
        assert_eq!(entries[1].old_path.as_deref(), Some("src.txt"));
        assert_eq!(entries[2].status, ReviewFileStatus::Modified);
        assert!(entries[2].old_path.is_none());
        assert_eq!(entries[3].status, ReviewFileStatus::Added);
        assert_eq!(entries[4].status, ReviewFileStatus::Deleted);

        // `--numstat -z`: rename/copy records have an empty path field followed
        // by `old\0new`; stats are keyed by the destination.
        let mut numstat = Vec::new();
        numstat.extend_from_slice(b"1\t0\t\0old.txt\0new.txt\0");
        numstat.extend_from_slice(b"0\t0\t\0src.txt\0copy.txt\0");
        numstat.extend_from_slice(b"3\t2\tplain.txt\0");
        numstat.extend_from_slice(b"-\t-\tbin.dat\0");
        let (stats, omitted) = parse_numstat(&numstat, false).expect("parse numstat");
        assert!(!omitted);
        assert_eq!(stats["new.txt"].additions, 1);
        assert_eq!(stats["new.txt"].deletions, 0);
        assert!(!stats["new.txt"].binary);
        assert_eq!(stats["copy.txt"].additions, 0);
        assert!(!stats["copy.txt"].binary);
        assert_eq!(
            (stats["plain.txt"].additions, stats["plain.txt"].deletions),
            (3, 2)
        );
        assert!(stats["bin.dat"].binary);
        assert_eq!(
            (stats["bin.dat"].additions, stats["bin.dat"].deletions),
            (0, 0)
        );
        assert!(!stats.contains_key("old.txt"));
        assert!(!stats.contains_key("src.txt"));

        // T68 wire compatibility: a pre-T68 SessionReview payload (no source,
        // base, label, current_branch, bases, is_git or old_path) still
        // decodes with session defaults; new fields serialize additively.
        let legacy = r#"{
            "session_id": "11111111-1111-4111-8111-111111111111",
            "baseline": null,
            "files": [{
                "path": "legacy.txt",
                "status": "modified",
                "additions": 1,
                "deletions": 1,
                "diff": "+new\\n-old\\n",
                "binary": false,
                "truncated": false
            }],
            "totals": {"files": 1, "additions": 1, "deletions": 1, "truncated": false}
        }"#;
        let parsed: SessionReview = serde_json::from_str(legacy).expect("legacy payload decodes");
        assert_eq!(parsed.source, ReviewSource::Session);
        assert!(parsed.base.is_none());
        assert!(parsed.label.is_none());
        assert!(parsed.current_branch.is_none());
        assert!(parsed.bases.is_empty());
        assert!(!parsed.is_git);
        assert!(parsed.files[0].old_path.is_none());

        let renamed: ReviewFile = serde_json::from_str(
            r#"{"path":"new.txt","status":"renamed","old_path":"old.txt","additions":0,"deletions":0,"diff":"","binary":false,"truncated":false}"#,
        )
        .expect("renamed file decodes");
        assert_eq!(renamed.status, ReviewFileStatus::Renamed);
        assert_eq!(renamed.old_path.as_deref(), Some("old.txt"));
        let encoded = serde_json::to_value(&renamed).expect("encode renamed file");
        assert_eq!(encoded["status"], "renamed");
        assert_eq!(encoded["old_path"], "old.txt");

        let plain = ReviewFile {
            old_path: None,
            ..renamed.clone()
        };
        let encoded_plain = serde_json::to_value(&plain).expect("encode plain file");
        assert!(
            encoded_plain.get("old_path").is_none(),
            "old_path is omitted when absent: {encoded_plain}"
        );
    }

    #[test]
    fn session_review_ignore_whitespace_is_additive_and_defaults_false() {
        let session_id = Uuid::new_v4();
        let review = SessionReview::empty(session_id, None);
        assert!(!review.ignore_whitespace);
        let encoded = serde_json::to_value(&review).expect("encode review");
        assert_eq!(encoded["ignore_whitespace"], false);

        // Pre-T102 payloads without the field decode as false (no fake filter).
        let mut legacy = serde_json::to_value(&review).expect("encode review");
        legacy
            .as_object_mut()
            .expect("review object")
            .remove("ignore_whitespace");
        let decoded: SessionReview = serde_json::from_value(legacy).expect("decode legacy review");
        assert!(!decoded.ignore_whitespace);

        // The field round-trips when a Git review was filtered with `-w`.
        let mut filtered = serde_json::to_value(&review).expect("encode review");
        filtered["ignore_whitespace"] = serde_json::Value::Bool(true);
        let decoded: SessionReview =
            serde_json::from_value(filtered).expect("decode filtered review");
        assert!(decoded.ignore_whitespace);
    }
}
