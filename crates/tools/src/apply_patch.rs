//! Multi-file unified-diff patch tool (owned by T1.B1).
//!
//! The accepted input is a standard unified diff:
//!
//! * `---` / `+++` file headers, optionally preceded by `diff --git` / `index`
//!   / mode preamble lines;
//! * `@@ -l,s +l,s @@` hunk headers (the `,s` count is optional and defaults
//!   to 1);
//! * ` `/`-`/`+` prefixed hunk lines, with `\ No newline at end of file`
//!   markers respected for both old and new sides.
//!
//! File modification uses matching `---`/`+++` names, creation uses
//! `--- /dev/null`, deletion uses `+++ /dev/null`, and optional `a/` / `b/`
//! prefixes are stripped. Renames are rejected (not part of the tool
//! contract). Malformed patch syntax is rejected with
//! [`ToolError::InvalidArguments`]; patches whose hunks do not apply to the
//! current file contents (or that try to create an existing file, delete a
//! missing file, or delete only part of a file) are rejected with
//! [`ToolError::InvalidInput`].
//!
//! Application is atomic. Every touched path is authorized (`edit`) first;
//! every hunk is validated and every new file body is computed in memory
//! before a single snapshot covering all touched paths is taken and before any
//! byte on disk changes. If a write or delete fails midway, all touched paths
//! are restored from the in-memory originals before the error is returned.
//! After success, hashes are recorded (or invalidated for deletions), a
//! unified diff covering every change is returned, and LSP diagnostics are
//! fetched and published for every touched path.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use opencode_core::path_util::normalize_path;
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

use crate::file_tracker::blake3_hex;
use crate::path_guard::guard_workspace_path;
use crate::read::publish_diagnostics;
use crate::write::{display_path, render_unified_diff, resolve_without_context, DiffKind};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyPatchArgs {
    patch: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileAction {
    Create,
    Modify,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HunkLineKind {
    Context,
    Remove,
    Add,
}

#[derive(Debug, Clone)]
struct HunkLine {
    kind: HunkLineKind,
    /// Line text without the terminating `\n`. For CRLF files this retains the
    /// `\r`, so reconstructing `text + "\n"` yields the exact original bytes.
    text: String,
    has_newline: bool,
}

#[derive(Debug, Clone)]
struct Hunk {
    old_start: usize,
    old_count: usize,
    lines: Vec<HunkLine>,
}

#[derive(Debug, Clone)]
struct FilePatch {
    action: FileAction,
    /// Target path with optional `a/` / `b/` prefixes removed.
    path: String,
    hunks: Vec<Hunk>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TextLine {
    text: String,
    ending: String,
}

/// Applies a multi-file unified diff atomically.
///
/// Flow: `ensure_writable` → parse the whole patch → resolve every touched
/// path → `edit` permission check for every touched path → read originals and
/// compute every new body in memory → one snapshot covering all touched paths
/// → apply writes/deletes with rollback on failure → update tracker hashes →
/// unified diff + diagnostics. See the module docs for the accepted patch
/// syntax.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApplyPatchTool;

impl ApplyPatchTool {
    /// Create the `apply_patch` tool.
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for ApplyPatchTool {
    fn name(&self) -> &str {
        "apply_patch"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "Apply a standard unified diff touching one or more files atomically. Use `---`/`+++` \
             file headers and `@@ -l,s +l,s @@` hunks; create a file with `--- /dev/null` and \
             delete one with `+++ /dev/null`. Optional `a/` and `b/` prefixes are stripped. Every \
             hunk is validated in memory first and either the whole patch is applied or nothing \
             changes. Returns a unified diff of the applied changes.",
            json!({
                "type": "object",
                "properties": {
                    "patch": {
                        "type": "string",
                        "description": "Standard unified diff text: `---`/`+++` headers and `@@ -l,s +l,s @@` hunks, optionally with `a/`/`b/` prefixes; `--- /dev/null` creates and `+++ /dev/null` deletes."
                    }
                },
                "required": ["patch"],
                "additionalProperties": false
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Edit)
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn affected_paths(&self, args: &Value) -> Vec<PathBuf> {
        let Ok(args) = serde_json::from_value::<ApplyPatchArgs>(args.clone()) else {
            return Vec::new();
        };
        let Ok(files) = parse_patch(&args.patch) else {
            return Vec::new();
        };
        let mut paths = Vec::new();
        for file in &files {
            let resolved = resolve_without_context(&file.path);
            if !paths.contains(&resolved) {
                paths.push(resolved);
            }
        }
        paths
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let args: ApplyPatchArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
        ctx.ensure_writable()?;

        let files = parse_patch(&args.patch)?;

        // Every touched path must resolve (following symlinks) inside the
        // workspace before any permission request or read. `paths` keeps the
        // lexical spelling for permissions/diffs/tracker keys; `io_paths` holds
        // the symlink-resolved canonical targets used for I/O and snapshots.
        let mut paths: Vec<PathBuf> = Vec::new();
        let mut io_paths: Vec<PathBuf> = Vec::new();
        let mut snapshot_paths: Vec<PathBuf> = Vec::new();
        for file in &files {
            let guarded = guard_workspace_path(ctx, &file.path)?;
            if !paths.contains(&guarded.logical) {
                snapshot_paths.push(guarded.snapshot_path());
                paths.push(guarded.logical);
                io_paths.push(guarded.canonical);
            }
        }

        // Permission is requested for every touched path before any file is
        // read or mutated; one denial aborts the whole patch.
        for path in &paths {
            ctx.check_permission(PermissionAction::Edit, normalize_path(path))
                .await?;
        }

        // Original bytes for every touched path: used for diffs and rollback.
        // Read through the canonical target so rollback writes never follow a
        // symlink out of the workspace.
        let mut originals: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::with_capacity(paths.len());
        for (index, path) in io_paths.iter().enumerate() {
            let original = read_optional(path).await.map_err(|error| {
                ToolError::Io(format!(
                    "failed to read {}: {error}",
                    display_path(ctx, &paths[index])
                ))
            })?;
            originals.push((path.clone(), original));
        }

        // Validate every hunk and compute every final body in memory.
        let mut states: HashMap<PathBuf, Option<String>> = HashMap::new();
        for file in &files {
            let guarded = guard_workspace_path(ctx, &file.path)?;
            let resolved = guarded.logical;
            let io_path = guarded.canonical;
            let display = display_path(ctx, &resolved);
            let current: Option<String> = match states.get(&io_path) {
                Some(existing) => existing.clone(),
                None => match originals
                    .iter()
                    .find(|(path, _)| path == &io_path)
                    .and_then(|(_, bytes)| bytes.as_ref())
                {
                    Some(bytes) => Some(String::from_utf8(bytes.clone()).map_err(|_| {
                        ToolError::InvalidInput(format!(
                            "cannot apply patch to {display}: file is not valid UTF-8 text"
                        ))
                    })?),
                    None => None,
                },
            };
            let next = match file.action {
                FileAction::Create => {
                    if current.is_some() {
                        return Err(ToolError::InvalidInput(format!(
                            "cannot create {display}: file already exists"
                        )));
                    }
                    Some(apply_hunks(&display, "", &file.hunks)?)
                }
                FileAction::Delete => {
                    let Some(original) = current.as_deref() else {
                        return Err(ToolError::NotFound(display));
                    };
                    let content = apply_hunks(&display, original, &file.hunks)?;
                    if !content.is_empty() {
                        return Err(ToolError::InvalidInput(format!(
                            "deletion patch for {display} does not remove the whole file"
                        )));
                    }
                    None
                }
                FileAction::Modify => {
                    let Some(original) = current.as_deref() else {
                        return Err(ToolError::NotFound(display));
                    };
                    Some(apply_hunks(&display, original, &file.hunks)?)
                }
            };
            states.insert(io_path, next);
        }
        let final_states: Vec<(PathBuf, Option<String>)> = io_paths
            .iter()
            .map(|path| (path.clone(), states.get(path).cloned().flatten()))
            .collect();

        // Build the returned diff and categorize files while everything is still in memory.
        let mut diff = String::new();
        let mut created: Vec<String> = Vec::new();
        let mut modified: Vec<String> = Vec::new();
        let mut deleted: Vec<String> = Vec::new();
        for (index, (path, next)) in final_states.iter().enumerate() {
            let display = display_path(ctx, path);
            let original = originals.get(index).and_then(|(_, bytes)| bytes.as_deref());
            let before: String = original
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                .unwrap_or_default();
            let after = next.as_deref().unwrap_or("");
            let kind = match (original, next) {
                (None, Some(_)) => DiffKind::Created,
                (Some(_), None) => DiffKind::Deleted,
                _ => DiffKind::Modified,
            };
            if kind == DiffKind::Modified && before == after {
                continue;
            }
            let file_diff = render_unified_diff(&display, &before, after, kind);
            if !file_diff.is_empty() {
                if !diff.is_empty() && !diff.ends_with('\n') {
                    diff.push('\n');
                }
                diff.push_str(&file_diff);
            }
            let logical = &paths[index];
            match kind {
                DiffKind::Created => created.push(normalize_path(logical)),
                DiffKind::Deleted => deleted.push(normalize_path(logical)),
                DiffKind::Modified => modified.push(normalize_path(logical)),
            }
        }

        // One snapshot covering every touched path, taken before any write or delete.
        ctx.snapshots
            .snapshot(ctx.session_id, ctx.message_id, &snapshot_paths)
            .await
            .map_err(|error| ToolError::Snapshot(error.to_string()))?;

        // Apply writes and deletes; on the first failure restore every touched path.
        for (index, (path, next)) in final_states.iter().enumerate() {
            let display = display_path(ctx, path);
            let outcome: Result<(), String> = match next {
                Some(content) => write_file_with_parents(path, &display, content.as_bytes()).await,
                None => tokio::fs::remove_file(path)
                    .await
                    .map_err(|error| format!("failed to delete {display}: {error}")),
            };
            if let Err(message) = outcome {
                let rollback_failures = restore_originals(&originals).await;
                let mut detail = format!(
                    "patch application failed after writing {index} file(s): {message}; \
                     restored {} touched path(s) from memory",
                    originals.len()
                );
                if !rollback_failures.is_empty() {
                    detail.push_str(&format!(
                        "; rollback failures: {}",
                        rollback_failures.join(", ")
                    ));
                }
                return Err(ToolError::Io(detail));
            }
        }

        for (index, (_path, next)) in final_states.iter().enumerate() {
            let logical = &paths[index];
            match next {
                Some(content) => ctx
                    .file_tracker
                    .record(logical, &blake3_hex(content.as_bytes())),
                None => ctx.file_tracker.invalidate(logical),
            }
        }
        for path in &paths {
            publish_diagnostics(ctx, path).await;
        }

        let file_count = paths.len();
        let plural = if file_count == 1 { "" } else { "s" };
        Ok(ToolOutput {
            content: format!("Applied patch to {file_count} file{plural}"),
            diff: Some(diff),
            metadata: json!({
                "files": paths.iter().map(|path| normalize_path(path)).collect::<Vec<_>>(),
                "created": created,
                "modified": modified,
                "deleted": deleted,
            }),
            truncated: false,
            images: Vec::new(),
        })
    }
}

fn malformed(message: String) -> ToolError {
    ToolError::InvalidArguments(format!("malformed patch: {message}"))
}

fn strip_cr(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

/// Extract a path from the text after a `--- ` / `+++ ` marker: drop an
/// optional tab-separated timestamp and the side's optional `a/` / `b/` prefix.
fn header_path(raw: &str, side_prefix: &str) -> String {
    let raw = strip_cr(raw);
    let raw = raw.split('\t').next().unwrap_or(raw);
    let raw = raw.trim();
    let raw = raw.strip_prefix(side_prefix).unwrap_or(raw);
    raw.to_owned()
}

fn is_git_preamble(line: &str) -> bool {
    const PREFIXES: [&str; 13] = [
        "diff --git ",
        "index ",
        "new file mode ",
        "deleted file mode ",
        "old mode ",
        "new mode ",
        "similarity index ",
        "dissimilarity index ",
        "rename from ",
        "rename to ",
        "copy from ",
        "copy to ",
        "Binary files ",
    ];
    PREFIXES.iter().any(|prefix| line.starts_with(prefix))
}

fn classify_headers(old_name: &str, new_name: &str) -> Result<(FileAction, String), ToolError> {
    let old_null = old_name == "/dev/null";
    let new_null = new_name == "/dev/null";
    match (old_null, new_null) {
        (true, true) => Err(malformed(
            "both sides of a file header are /dev/null".to_owned(),
        )),
        (true, false) => {
            if new_name.is_empty() {
                return Err(malformed("creation header has an empty path".to_owned()));
            }
            Ok((FileAction::Create, new_name.to_owned()))
        }
        (false, true) => {
            if old_name.is_empty() {
                return Err(malformed("deletion header has an empty path".to_owned()));
            }
            Ok((FileAction::Delete, old_name.to_owned()))
        }
        (false, false) => {
            if old_name.is_empty() || new_name.is_empty() {
                return Err(malformed("file header has an empty path".to_owned()));
            }
            if old_name != new_name {
                return Err(ToolError::InvalidInput(format!(
                    "unsupported patch: renamed files ({old_name} -> {new_name}) are not supported"
                )));
            }
            Ok((FileAction::Modify, new_name.to_owned()))
        }
    }
}

fn parse_patch(patch: &str) -> Result<Vec<FilePatch>, ToolError> {
    let lines: Vec<&str> = patch.split('\n').collect();
    let mut files: Vec<FilePatch> = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        let header = strip_cr(lines[index]);
        if header.trim().is_empty() || is_git_preamble(header) {
            index += 1;
            continue;
        }
        let Some(rest) = header.strip_prefix("--- ") else {
            return Err(malformed(format!(
                "unexpected line outside a hunk at line {}: {header:?}",
                index + 1
            )));
        };
        let old_name = header_path(rest, "a/");
        if index + 1 >= lines.len() {
            return Err(malformed(format!(
                "`--- {old_name}` is missing its `+++` header"
            )));
        }
        let next = strip_cr(lines[index + 1]);
        let Some(new_rest) = next.strip_prefix("+++ ") else {
            return Err(malformed(format!(
                "expected `+++` header after `--- {old_name}`, found {next:?}"
            )));
        };
        let new_name = header_path(new_rest, "b/");
        let (action, path) = classify_headers(&old_name, &new_name)?;
        index += 2;

        let mut hunks = Vec::new();
        while index < lines.len() && strip_cr(lines[index]).starts_with("@@") {
            let (hunk, consumed) = parse_hunk(&lines[index..])?;
            hunks.push(hunk);
            index += consumed;
        }
        if hunks.is_empty() && action == FileAction::Modify {
            return Err(malformed(format!("file section for {path} has no hunks")));
        }
        files.push(FilePatch {
            action,
            path,
            hunks,
        });
    }
    if files.is_empty() {
        return Err(malformed("patch contains no file changes".to_owned()));
    }
    Ok(files)
}

fn parse_range_number(value: &str, whole: &str) -> Result<usize, ToolError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(malformed(format!("invalid hunk range `{whole}`")));
    }
    value
        .parse::<usize>()
        .map_err(|_| malformed(format!("hunk range `{whole}` is too large")))
}

fn parse_hunk_range(range: &str) -> Result<(usize, usize), ToolError> {
    let trimmed = range.trim();
    let (start, count) = match trimmed.split_once(',') {
        Some((start, count)) => (start, Some(count)),
        None => (trimmed, None),
    };
    let start = parse_range_number(start, trimmed)?;
    let count = match count {
        Some(count) => parse_range_number(count, trimmed)?,
        None => 1,
    };
    Ok((start, count))
}

/// Parse one hunk starting at `lines[0]` (`@@ -l,s +l,s @@`). Returns the hunk
/// and how many raw lines (including the header) it consumed.
fn parse_hunk(lines: &[&str]) -> Result<(Hunk, usize), ToolError> {
    let header = strip_cr(lines[0]);
    let Some(rest) = header.strip_prefix("@@ -") else {
        return Err(malformed(format!("invalid hunk header: {header:?}")));
    };
    let Some((old_range, rest)) = rest.split_once(" +") else {
        return Err(malformed(format!("invalid hunk header: {header:?}")));
    };
    let Some((new_range, _section)) = rest.split_once(" @@") else {
        return Err(malformed(format!("invalid hunk header: {header:?}")));
    };
    let (old_start, old_count) = parse_hunk_range(old_range)?;
    let (_new_start, new_count) = parse_hunk_range(new_range)?;
    if old_count == 0 && new_count == 0 {
        return Err(malformed(format!("empty hunk: {header:?}")));
    }

    let mut hunk_lines: Vec<HunkLine> = Vec::new();
    let mut old_seen = 0usize;
    let mut new_seen = 0usize;
    let mut consumed = 1usize;
    while old_seen < old_count || new_seen < new_count {
        if consumed >= lines.len() {
            return Err(malformed(format!(
                "hunk `{header}` ends early: expected {old_count} old and {new_count} new lines, \
                 found {old_seen} old and {new_seen} new"
            )));
        }
        let raw = lines[consumed];
        consumed += 1;
        if raw.starts_with('\\') {
            let Some(previous) = hunk_lines.last_mut() else {
                return Err(malformed(format!(
                    "`\\ No newline at end of file` marker without a preceding line in hunk \
                     `{header}`"
                )));
            };
            previous.has_newline = false;
            continue;
        }
        let (kind, text) = if raw.is_empty() || raw == "\r" {
            // Some unified diffs strip the single leading space of an empty
            // context line; accept it as an empty context line.
            (HunkLineKind::Context, String::new())
        } else {
            match raw.as_bytes()[0] {
                b' ' => (HunkLineKind::Context, raw[1..].to_owned()),
                b'-' => (HunkLineKind::Remove, raw[1..].to_owned()),
                b'+' => (HunkLineKind::Add, raw[1..].to_owned()),
                _ => {
                    return Err(malformed(format!(
                        "unexpected hunk line in `{header}`: {raw:?}"
                    )));
                }
            }
        };
        match kind {
            HunkLineKind::Context => {
                old_seen += 1;
                new_seen += 1;
            }
            HunkLineKind::Remove => old_seen += 1,
            HunkLineKind::Add => new_seen += 1,
        }
        if old_seen > old_count || new_seen > new_count {
            return Err(malformed(format!(
                "hunk line counts do not match header `{header}`"
            )));
        }
        hunk_lines.push(HunkLine {
            kind,
            text,
            has_newline: true,
        });
    }
    // A no-newline marker may sit right after the final counted hunk line.
    if consumed < lines.len() && lines[consumed].starts_with('\\') {
        if let Some(previous) = hunk_lines.last_mut() {
            previous.has_newline = false;
        }
        consumed += 1;
    }
    Ok((
        Hunk {
            old_start,
            old_count,
            lines: hunk_lines,
        },
        consumed,
    ))
}

fn split_text_lines(text: &str) -> Vec<TextLine> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'\n' {
            let (text_end, ending) = if index > start && bytes[index - 1] == b'\r' {
                (index - 1, "\r\n")
            } else {
                (index, "\n")
            };
            lines.push(TextLine {
                text: text[start..text_end].to_owned(),
                ending: ending.to_owned(),
            });
            start = index + 1;
        }
        index += 1;
    }
    if start < bytes.len() {
        lines.push(TextLine {
            text: text[start..].to_owned(),
            ending: String::new(),
        });
    }
    lines
}

fn join_text_lines(lines: &[TextLine]) -> String {
    let mut output = String::new();
    for line in lines {
        output.push_str(&line.text);
        output.push_str(&line.ending);
    }
    output
}

fn expected_raw(line: &HunkLine) -> String {
    let mut raw = line.text.clone();
    if line.has_newline {
        raw.push('\n');
    }
    raw
}

fn actual_raw(line: &TextLine) -> String {
    let mut raw = line.text.clone();
    raw.push_str(&line.ending);
    raw
}

fn hunk_failed(display: &str, hunk: &Hunk, detail: &str) -> ToolError {
    ToolError::InvalidInput(format!(
        "hunk @@ -{},{} @@ failed for {display}: {detail}",
        hunk.old_start, hunk.old_count
    ))
}

fn compare_hunk_line(
    display: &str,
    hunk: &Hunk,
    index: usize,
    actual: &TextLine,
    expected: &HunkLine,
) -> Result<(), ToolError> {
    let expected_raw = expected_raw(expected);
    let actual_raw = actual_raw(actual);
    if expected_raw == actual_raw {
        Ok(())
    } else {
        Err(hunk_failed(
            display,
            hunk,
            &format!(
                "line {} does not match: expected {expected_raw:?}, found {actual_raw:?}",
                index + 1
            ),
        ))
    }
}

/// Apply all hunks of one file to `original`, returning the new body. Hunks are
/// validated against the original lines and spliced; anything unexpected fails
/// without touching the filesystem.
fn apply_hunks(display: &str, original: &str, hunks: &[Hunk]) -> Result<String, ToolError> {
    let source_lines = split_text_lines(original);
    let mut output_lines: Vec<TextLine> = Vec::with_capacity(source_lines.len());
    let mut cursor = 0usize;
    let mut previous_range: Option<(usize, usize)> = None;
    for hunk in hunks {
        let start = if hunk.old_count == 0 {
            if hunk.old_start > source_lines.len() {
                return Err(hunk_failed(
                    display,
                    hunk,
                    &format!(
                        "insertion point is past the end of the file ({} lines)",
                        source_lines.len()
                    ),
                ));
            }
            hunk.old_start
        } else {
            if hunk.old_start == 0 {
                return Err(hunk_failed(display, hunk, "hunk range starts at line 0"));
            }
            hunk.old_start - 1
        };
        if let Some((previous_start, previous_end)) = previous_range {
            if start < previous_end || (start == previous_end && previous_start == previous_end) {
                return Err(ToolError::InvalidInput(format!(
                    "hunks for {display} overlap or are out of order"
                )));
            }
        }
        let end = start + hunk.old_count;
        if end > source_lines.len() {
            return Err(hunk_failed(
                display,
                hunk,
                &format!(
                    "hunk needs lines {}-{} but the file has {} lines",
                    start + 1,
                    end,
                    source_lines.len()
                ),
            ));
        }
        output_lines.extend_from_slice(&source_lines[cursor..start]);
        let mut old_index = start;
        for line in &hunk.lines {
            match line.kind {
                HunkLineKind::Context => {
                    let actual = &source_lines[old_index];
                    compare_hunk_line(display, hunk, old_index, actual, line)?;
                    output_lines.push(actual.clone());
                    old_index += 1;
                }
                HunkLineKind::Remove => {
                    let actual = &source_lines[old_index];
                    compare_hunk_line(display, hunk, old_index, actual, line)?;
                    old_index += 1;
                }
                HunkLineKind::Add => {
                    output_lines.push(TextLine {
                        text: line.text.clone(),
                        ending: if line.has_newline {
                            "\n".to_owned()
                        } else {
                            String::new()
                        },
                    });
                }
            }
        }
        cursor = end;
        previous_range = Some((start, end));
    }
    output_lines.extend_from_slice(&source_lines[cursor..]);
    Ok(join_text_lines(&output_lines))
}

async fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, std::io::Error> {
    match tokio::fs::read(path).await {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        // A path whose parent is not a directory cannot exist; report it as
        // absent so creation can fail (and roll back) at write time.
        Err(error) if error.kind() == ErrorKind::NotADirectory => Ok(None),
        Err(error) => Err(error),
    }
}

async fn write_file_with_parents(path: &Path, display: &str, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await.map_err(|error| {
                format!("failed to create parent directories for {display}: {error}")
            })?;
        }
    }
    tokio::fs::write(path, bytes)
        .await
        .map_err(|error| format!("failed to write {display}: {error}"))
}

/// Restore every touched path to its in-memory original. Returns one message
/// per path that could not be restored.
async fn restore_originals(originals: &[(PathBuf, Option<Vec<u8>>)]) -> Vec<String> {
    let mut failures = Vec::new();
    for (path, original) in originals {
        match original {
            Some(bytes) => {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        if let Err(error) = tokio::fs::create_dir_all(parent).await {
                            failures.push(format!("{}: {error}", path.display()));
                            continue;
                        }
                    }
                }
                if let Err(error) = tokio::fs::write(path, bytes).await {
                    failures.push(format!("{}: {error}", path.display()));
                }
            }
            None => match tokio::fs::remove_file(path).await {
                Ok(()) => {}
                Err(error)
                    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
                Err(error) => failures.push(format!("{}: {error}", path.display())),
            },
        }
    }
    failures
}
