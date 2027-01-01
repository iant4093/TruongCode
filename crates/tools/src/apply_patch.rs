//! Multi-file unified diffs and context-based Begin Patch operations.
//!
//! Context patches use Add, Update, Delete and optional Move to headers.
//! The other accepted input is a standard unified diff:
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
//! prefixes are stripped. Moves require an explicit context move or a matched
//! pair of Git rename headers. Malformed patch syntax is rejected with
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

mod context;
mod git;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::file_io::{self, Change};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use opencode_core::path_util::normalize_path;
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

use crate::file_tracker::blake3_hex;
use crate::path_guard::{guard_workspace_path, GuardedPath};
use crate::read::publish_diagnostics;
use crate::write::{display_path, resolve_without_context, DiffKind, LiveDiff};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyPatchArgs {
    #[serde(alias = "patchText")]
    patch: String,
}

/// Operation parsed from the proposal alone. It says nothing about
/// permissions, the target on disk or the outcome of the tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAction {
    /// Request to add a new path.
    Create,
    /// Request to change an existing path.
    Modify,
    /// Request to remove a path.
    Delete,
}

/// Bounded, syntax-only description of a single requested file for UI
/// labels. The returned path is untrusted and must pass the caller's
/// display policy. Never resolve or access it from this description.
pub fn single_file_request(patch: &str) -> Option<(FileAction, String)> {
    if patch.is_empty()
        || patch.len() > 128 * 1024
        || patch.contains('\0')
        || patch.lines().take(4097).count() > 4096
    {
        return None;
    }
    let mut changes = parse_patch(patch).ok()?;
    if changes.len() != 1 {
        return None;
    }
    let change = changes.pop()?;
    change
        .move_to
        .is_none()
        .then_some((change.action, change.path))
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
    body: Body,
    move_to: Option<String>,
}

#[derive(Debug, Clone)]
enum Body {
    Unified(Vec<Hunk>),
    Context(Vec<context::Chunk>),
}

impl FilePatch {
    /// A context update can repeat its own filename in a move header.
    /// Ignore only a single leading "./", never infer this from file identity.
    fn self_update(&self) -> Option<(&str, &str)> {
        let destination = self.move_to.as_deref()?;
        let path = self.path.strip_prefix("./").unwrap_or(&self.path);
        (matches!(&self.body, Body::Context(chunks) if !chunks.is_empty())
            && destination.strip_prefix("./").unwrap_or(destination) == path
            && !path.contains(['\\', ':'])
            && path.split('/').all(|part| !matches!(part, "" | "." | "..")))
        .then_some((path, destination))
    }

    fn paths(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.path.as_str()).chain(self.move_to.as_deref())
    }

    fn preview(&self, body: &mut crate::proposal::Preview) {
        let prefix = match self.action {
            FileAction::Create => "Create ",
            FileAction::Delete => "Delete ",
            FileAction::Modify if self.move_to.is_some() => "Move from ",
            FileAction::Modify => "Update ",
        };
        let show = |path: &str| {
            if path.trim() == path {
                path.to_owned()
            } else {
                format!("{path:?}")
            }
        };
        if !body.row(prefix, &show(&self.path)) {
            return;
        }
        if let Some(to) = &self.move_to {
            if !body.row("Move to ", &show(to)) {
                return;
            }
        }
        match &self.body {
            Body::Context(chunks) => {
                for chunk in chunks {
                    if !chunk.preview(body) {
                        return;
                    }
                }
            }
            Body::Unified(hunks) => {
                for hunk in hunks {
                    if !body.row(
                        "@@ ",
                        &format!("line {}, {} original lines", hunk.old_start, hunk.old_count),
                    ) {
                        return;
                    }
                    for line in &hunk.lines {
                        let prefix = match line.kind {
                            HunkLineKind::Context => "  ",
                            HunkLineKind::Remove => "- ",
                            HunkLineKind::Add => "+ ",
                        };
                        if !body.row(prefix, &line.text)
                            || (!line.has_newline && !body.row("  ", "[no final newline]"))
                        {
                            return;
                        }
                    }
                }
            }
        }
    }

    fn apply(&self, display: &str, original: &str) -> Result<String, ToolError> {
        match &self.body {
            Body::Unified(hunks) => apply_hunks(display, original, hunks),
            Body::Context(_) if self.action == FileAction::Delete => Ok(String::new()),
            Body::Context(chunks) => context::apply(display, original, chunks),
        }
    }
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
#[derive(Debug, Clone, Default)]
pub struct ApplyPatchTool {
    formatters: crate::formatter::Formatters,
}

impl ApplyPatchTool {
    /// Create the `apply_patch` tool.
    pub fn new() -> Self {
        Self::default()
    }

    /// Install trusted formatter commands for this runtime.
    pub fn with_formatters(mut self, formatters: crate::formatter::Formatters) -> Self {
        self.formatters = formatters;
        self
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
             delete one with `+++ /dev/null`. Optional `a/` and `b/` prefixes are stripped. Git renames need matching diff --git, rename from and rename to lines. Every \
             hunk is validated in memory first and either the whole patch is applied or nothing \
             changes. Alternatively use *** Begin Patch / *** End Patch with *** Add File: path, *** Delete File: path or *** Update File: path, optional *** Move to: new_path immediately after Update, @@ context anchors and lines prefixed by space, - or +. Use *** End of File to anchor a final change. Include enough context for a unique match. Returns a unified diff when it fits the preview limit.",
            json!({
                "type": "object",
                "properties": {
                    "patch": {
                        "type": "string",
                        "description": "Begin Patch text or standard unified diff text: `---`/`+++` headers and `@@ -l,s +l,s @@` hunks, optionally with `a/`/`b/` prefixes; `--- /dev/null` creates and `+++ /dev/null` deletes."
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
        for path in files.iter().flat_map(FilePatch::paths) {
            let resolved = resolve_without_context(path);
            if !paths.contains(&resolved) {
                paths.push(resolved);
            }
        }
        paths
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        ctx.ensure_writable()?;
        let args: ApplyPatchArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;

        let mut input_budget = file_io::PATCH_LIMIT;
        file_io::check_size(args.patch.len(), &mut input_budget)?;
        let mut files = parse_patch(&args.patch)?;

        // Every touched path must resolve (following symlinks) inside the
        // workspace before any permission request or read. `paths` keeps the
        // lexical spelling for permissions/diffs/tracker keys; `io_paths` holds
        // the symlink-resolved canonical targets used for I/O and snapshots.
        let mut paths: Vec<PathBuf> = Vec::new();
        let mut io_paths: Vec<PathBuf> = Vec::new();
        let mut snapshot_paths: Vec<PathBuf> = Vec::new();
        let mut targets = HashMap::new();
        for input in files.iter().flat_map(FilePatch::paths) {
            let guarded = guard_workspace_path(ctx, input)?;
            targets.insert(input.to_owned(), guarded.clone());
            if !paths.contains(&guarded.logical) {
                if io_paths.contains(&guarded.canonical) {
                    return Err(ToolError::InvalidInput(
                        "two patch paths refer to the same file".into(),
                    ));
                }
                snapshot_paths.push(guarded.snapshot_path());
                paths.push(guarded.logical);
                io_paths.push(guarded.canonical);
            }
        }

        // Only collapse the move after checking both spellings. The canonical
        // path must also match the literal name below the working directory,
        // excluding aliases through a symlink in any path component.
        let mut self_updates = HashSet::new();
        for file in &mut files {
            if let Some((path, destination)) = file.self_update() {
                let source = &targets[file.path.as_str()];
                let mut expected = guard_workspace_path(ctx, ".")?.canonical;
                expected.extend(path.split('/'));
                if source != &targets[destination] || source.canonical != expected {
                    return Err(ToolError::InvalidInput("ambiguous same-file move".into()));
                }
                self_updates.insert(&source.canonical);
                file.move_to = None;
            }
        }

        // Permission is requested for every touched path before any file is
        // read or mutated; one denial aborts the whole patch.
        // Group all operations on the same resolved spelling. Show a move
        // on both ends, without including proposals for unrelated files.
        let mut proposals = HashMap::<&PathBuf, Vec<&FilePatch>>::new();
        for file in &files {
            for input in file.paths() {
                proposals
                    .entry(&targets[input].logical)
                    .or_default()
                    .push(file);
            }
        }
        for (logical, canonical) in paths.iter().zip(&io_paths) {
            if self_updates.contains(canonical) && proposals[logical].len() != 1 {
                return Err(ToolError::InvalidInput(
                    "a same-file move cannot be combined with another change to that path".into(),
                ));
            }
            let mut body = crate::proposal::Preview::new();
            for file in &proposals[logical] {
                file.preview(&mut body);
            }
            GuardedPath {
                logical: logical.clone(),
                canonical: canonical.clone(),
            }
            .check_edit(ctx, body.finish("Apply patch"))
            .await?;
        }

        // Original bytes for every touched path: used for diffs and rollback.
        // Read through the canonical target so rollback writes never follow a
        // symlink out of the workspace.
        let mut originals = Vec::with_capacity(paths.len());
        let mut budget = file_io::PATCH_LIMIT;
        for (logical, path) in paths.iter().zip(&io_paths) {
            let target = GuardedPath {
                logical: logical.clone(),
                canonical: path.clone(),
            };
            let original = file_io::read(ctx, &target, budget).await?;
            if let Some(bytes) = &original {
                budget -= bytes.len();
            }
            originals.push((path.clone(), original));
        }

        // Validate every hunk and compute every final body in memory.
        let mut states: HashMap<PathBuf, Option<String>> = HashMap::new();
        let mut moves = HashMap::new();
        for file in &files {
            let guarded = targets[file.path.as_str()].clone();
            let resolved = guarded.logical;
            let io_path = guarded.canonical;
            let display = display_path(ctx, &resolved);
            let current: Option<String> = match states.get(&io_path) {
                Some(existing) => existing.clone(),
                None => match originals
                    .iter()
                    .find(|(path, _)| path == &io_path)
                    .and_then(|(_, bytes)| bytes.as_deref())
                {
                    Some(bytes) => Some(String::from_utf8(bytes.to_vec()).map_err(|_| {
                        ToolError::InvalidInput(format!(
                            "cannot apply patch to {display}: file is not valid UTF-8 text"
                        ))
                    })?),
                    None => None,
                },
            };
            if (matches!(file.body, Body::Context(_)) || file.move_to.is_some())
                && !states.contains_key(&io_path)
            {
                if let Some(record) = ctx.file_tracker.get(&resolved) {
                    if current
                        .as_ref()
                        .is_none_or(|text| blake3_hex(text.as_bytes()) != record.hash)
                    {
                        return Err(ToolError::StaleFile(format!(
                            "{display} changed since last read; read it again before patching"
                        )));
                    }
                }
            }
            if (file.move_to.is_some() || file.action == FileAction::Delete)
                && resolved.is_symlink()
            {
                return Err(ToolError::InvalidInput(format!(
                    "cannot move or delete a symlink: {display}"
                )));
            }
            let next = match file.action {
                FileAction::Create => {
                    if current.is_some() {
                        return Err(ToolError::InvalidInput(format!(
                            "cannot create {display}: file already exists"
                        )));
                    }
                    Some(file.apply(&display, "")?)
                }
                FileAction::Delete => {
                    let Some(original) = current.as_deref() else {
                        return Err(ToolError::NotFound(display));
                    };
                    let content = file.apply(&display, original)?;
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
                    Some(file.apply(&display, original)?)
                }
            };
            if let Some(text) = &next {
                file_io::check_file_size(text.len())?;
            }
            if let Some(destination) = &file.move_to {
                let target = targets[destination.as_str()].canonical.clone();
                if target == io_path
                    || states.contains_key(&target)
                    || originals
                        .iter()
                        .any(|(path, content)| path == &target && content.is_some())
                {
                    return Err(ToolError::InvalidInput(format!(
                        "move destination already exists or is used in this patch: {destination}"
                    )));
                }
                let permissions = originals
                    .iter()
                    .find(|(p, _)| p == &io_path)
                    .and_then(|(_, before)| before.as_ref())
                    .map(|original| original.permissions.clone())
                    .or_else(|| moves.get(&io_path).cloned())
                    .ok_or_else(|| {
                        ToolError::InvalidInput(format!(
                            "cannot move {display} without a source file"
                        ))
                    })?;
                moves.insert(target.clone(), permissions);
                states.insert(target, next);
                states.insert(io_path, None);
            } else {
                states.insert(io_path, next);
            }
        }
        let mut final_states: Vec<(PathBuf, Option<String>)> = io_paths
            .iter()
            .map(|path| (path.clone(), states.remove(path).flatten()))
            .collect();

        // Format each final destination once, after all hunks validate. Never
        // hand a deleted source or an intermediate body to the formatter.
        let mut report = crate::formatter::Report::default();
        for (index, (canonical, next)) in final_states.iter_mut().enumerate() {
            if let Some(next) = next {
                if originals[index].1.as_deref() == Some(next.as_bytes()) {
                    continue;
                }
                let target = GuardedPath {
                    logical: paths[index].clone(),
                    canonical: canonical.clone(),
                };
                self.formatters
                    .apply(ctx, &target, next, &mut report)
                    .await?;
            }
        }

        let mut remaining = file_io::PATCH_LIMIT;
        for (_, next) in &final_states {
            if let Some(text) = next {
                file_io::check_size(text.len(), &mut remaining)?;
            }
        }

        let changes: Vec<Change> = originals
            .into_iter()
            .zip(final_states)
            .zip(&paths)
            .map(|(((_, before), (canonical, after)), logical)| Change {
                mode: moves.remove(&canonical),
                target: GuardedPath {
                    logical: logical.clone(),
                    canonical,
                },
                before,
                after,
            })
            .collect();

        // Recheck every reviewed input in the transaction, including files
        // whose edits cancelled out. Only actual byte or existence changes
        // belong in undo, diagnostics, the tracker and the model receipt.
        let mut undo = Vec::new();
        let mut changed = Vec::new();
        let mut unchanged = Vec::new();
        let mut diff = LiveDiff::new();
        let mut created = Vec::new();
        let mut modified = Vec::new();
        let mut deleted = Vec::new();
        for (change, snapshot) in changes.iter().zip(snapshot_paths) {
            let path = &change.target.canonical;
            let display = display_path(ctx, path);
            let logical = normalize_path(&change.target.logical);
            if change.unchanged() {
                if self_updates.contains(path) {
                    return Err(ToolError::InvalidInput(format!(
                        "same-file move leaves {display} unchanged"
                    )));
                }
                unchanged.push(logical);
                continue;
            }
            let kind = match (&change.before, &change.after) {
                (None, Some(_)) => DiffKind::Created,
                (Some(_), None) => DiffKind::Deleted,
                _ => DiffKind::Modified,
            };
            let before = change
                .before
                .as_deref()
                .map(String::from_utf8_lossy)
                .unwrap_or_default();
            let after = change.after.as_deref().unwrap_or("");
            diff.file(&display, &before, after, kind);
            undo.push(snapshot);
            changed.push(logical.clone());
            match kind {
                DiffKind::Created => created.push(logical),
                DiffKind::Deleted => deleted.push(logical),
                DiffKind::Modified => modified.push(logical),
            }
        }

        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if changed.is_empty() {
            return Err(ToolError::InvalidInput(
                "No changes to apply: the patch leaves all files unchanged".into(),
            ));
        }
        ctx.snapshots
            .snapshot(ctx.session_id, ctx.message_id, &undo)
            .await
            .map_err(|error| ToolError::Snapshot(error.to_string()))?;

        let mut completed = file_io::commit(ctx, changes).await?;
        if !unchanged.is_empty() {
            completed.retain(|change| !change.unchanged());
        }
        for change in &completed {
            let logical = &change.target.logical;
            match &change.after {
                Some(content) => ctx
                    .file_tracker
                    .record(logical, &blake3_hex(content.as_bytes())),
                None => ctx.file_tracker.invalidate(logical),
            }
        }
        for change in &completed {
            publish_diagnostics(ctx, &change.target.logical).await;
        }

        let file_count = changed.len();
        let plural = if file_count == 1 { "" } else { "s" };
        Ok(diff.finish(
            report.describe(format!("Applied patch to {file_count} file{plural}")),
            json!({
                "files": changed,
                "unchanged": unchanged,
                "created": created,
                "modified": modified,
                "deleted": deleted,
            }),
        ))
    }
}

fn malformed(message: String) -> ToolError {
    ToolError::InvalidArguments(format!("malformed patch: {message}"))
}

fn strip_cr(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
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
                    "use explicit Git rename headers or Move to for {old_name} -> {new_name}"
                )));
            }
            Ok((FileAction::Modify, new_name.to_owned()))
        }
    }
}

fn parse_patch(patch: &str) -> Result<Vec<FilePatch>, ToolError> {
    if patch.trim_start().starts_with("*** Begin Patch") {
        return context::parse(patch);
    }
    let lines: Vec<&str> = patch.split('\n').collect();
    let mut files: Vec<FilePatch> = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        if lines[index].trim().is_empty() {
            index += 1;
            continue;
        }
        let metadata = git::Headers::parse(&lines, &mut index)?;
        let header = lines.get(index).copied().map(strip_cr).unwrap_or_default();
        let Some(rest) = header.strip_prefix("--- ") else {
            if let Some(patch) = metadata.pure_move()? {
                files.push(patch);
                continue;
            }
            return Err(malformed(format!(
                "unexpected line outside a hunk at line {}: {header:?}",
                index + 1
            )));
        };
        let old_name = git::file_name(rest, "a/")?;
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
        let new_name = git::file_name(new_rest, "b/")?;
        let (action, path, move_to) = metadata.resolve(old_name, new_name)?;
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
            body: Body::Unified(hunks),
            move_to,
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
        let end = start
            .checked_add(hunk.old_count)
            .ok_or_else(|| hunk_failed(display, hunk, "range overflow"))?;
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

#[cfg(test)]
mod request_label_tests {
    use super::*;
    #[test]
    fn single_file_request_shares_the_real_parser_without_following_paths_or_guessing_moves() {
        for (proposal, expected) in [
            (
                "*** Begin Patch\n*** Add File: docs/lexer.md\n+body\n*** End Patch",
                FileAction::Create,
            ),
            (
                "--- a/docs/lexer.md\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n",
                FileAction::Delete,
            ),
            (
                "*** Begin Patch\n*** Update File: docs/lexer.md\n@@\n-old\n+new\n*** End Patch",
                FileAction::Modify,
            ),
        ] {
            assert_eq!(
                single_file_request(proposal),
                Some((expected, "docs/lexer.md".to_owned()))
            );
        }
        for bad in [
            "*** Begin Patch\n*** Add File: private\n+line",
            "*** Begin Patch\n*** Delete File: a\n*** Add File: b\n+x\n*** End Patch",
            "*** Begin Patch\n*** Update File: a\n*** Move to: b\n@@\n-a\n+b\n*** End Patch",
            "*** Begin Patch\n*** Delete File: te\0st\n*** End Patch",
            &format!(
                "*** Begin Patch\n*** Add File: a\n+{}\n*** End Patch",
                "a".repeat(128 * 1024)
            ),
            &format!(
                "*** Begin Patch\n*** Add File: a\n{}*** End Patch",
                "+a\n".repeat(4100)
            ),
        ] {
            assert!(single_file_request(bad).is_none());
        }
    }
}
