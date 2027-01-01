//! Discover guidance below the startup instruction chain after a successful read.
//! The caller owns the session/step deduplication policy. An inaccessible or
//! malformed guidance file must never turn a successful file read into a failure.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use opencode_core::agent::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
use opencode_core::{normalize_path, PermissionAction, ToolContext, ToolError, ToolOutput};
use serde_json::json;

use super::page::Layout;
use crate::file_io::linked;
use crate::path_guard::{guard_workspace_path, DenyFilter, GuardedPath};
use crate::search::Roots;

const MAX_BYTES: usize = 12 * 1024;
const MAX_LINES: usize = 80;
pub const HEADER: &str = "[Directory guidance ";

// Only identities cross a permission wait. Do not open the instruction file
// for reading, or hold a handle to its directory, while permission is pending.
#[derive(PartialEq, Eq)]
struct Candidate {
    file: GuardedPath,
    folder_id: Roots,
    file_id: Roots,
    tag: String,
}

struct Discovery {
    ctx: ToolContext,
    filter: DenyFilter,
    root: PathBuf,
    anchor: PathBuf,
    target: GuardedPath,
    target_id: Roots,
    files: Vec<Candidate>,
}

impl Discovery {
    fn gather(ctx: ToolContext, path: &str, directory: bool, boundary: &Path) -> Option<Self> {
        let filter = DenyFilter::new(&ctx, PermissionAction::Read).ok()?;
        let target = guard_workspace_path(&ctx, path).ok()?;
        if filter.blocked(&target) || !target.canonical.try_exists().ok()? {
            return None;
        }
        let root = ctx.workspace_root.canonicalize().ok()?;
        let stop = boundary.canonicalize().ok()?;
        // A symlinked workspace or a platform prefix can give the workspace
        // two names. Only the trusted prefix is interchangeable. The path
        // below it determines which folders the user actually visited.
        let anchor = [&ctx.workspace_root, &root]
            .into_iter()
            .filter(|prefix| target.logical.starts_with(prefix))
            .max_by_key(|prefix| prefix.components().count())?
            .clone();
        let target_id = Roots::inspect(&ctx, &target).ok()?;
        let mut walk = Self {
            ctx,
            filter,
            root,
            anchor,
            target,
            target_id,
            files: Vec::new(),
        };
        let start = if directory {
            walk.target.logical.as_path()
        } else {
            walk.target.logical.parent()?
        };
        for dir in start.ancestors().take(32) {
            if dir == walk.anchor || !dir.starts_with(&walk.anchor) || boundary.starts_with(dir) {
                break;
            }
            let folder = guard_workspace_path(&walk.ctx, dir.to_str()?).ok()?;
            if folder.canonical == walk.root || stop.starts_with(&folder.canonical) {
                break;
            }
            if let Some(file) = walk.candidate(&folder) {
                walk.files.push(file);
            }
        }
        Some(walk)
    }

    // Only absence permits fallback. A denial, a linked instruction file or
    // the read of AGENTS.md itself must never switch us to CLAUDE.md.
    fn candidate(&self, folder: &GuardedPath) -> Option<Candidate> {
        if self.filter.blocked(folder) {
            return None;
        }
        for name in ["AGENTS.md", "CLAUDE.md"] {
            let path = folder.logical.join(name);
            let file = guard_workspace_path(&self.ctx, path.to_str()?).ok()?;
            if self.filter.blocked(&file) || file.canonical.parent() != Some(&folder.canonical) {
                return None;
            }
            let meta = match file.logical.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Ok(meta) if meta.is_file() && !linked(&meta) => meta,
                _ => return None,
            };
            // A checkout can preserve both size and mtime. Distinguish an
            // atomic replacement by identity and an in-place edit by its
            // change time. Only the opaque tag enters the conversation.
            #[cfg(unix)]
            let stamp = {
                use std::os::unix::fs::MetadataExt;
                (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
            };
            #[cfg(windows)]
            let stamp = crate::file_io::instruction_stamp(&file.canonical).ok()?;
            let key = format!(
                "{}:{}:{:?}:{stamp:?}",
                normalize_path(&file.canonical),
                meta.len(),
                meta.modified().ok()?
            );
            return Some(Candidate {
                folder_id: Roots::inspect(&self.ctx, folder).ok()?,
                file_id: Roots::inspect(&self.ctx, &file).ok()?,
                file,
                tag: blake3::hash(key.as_bytes()).to_hex()[..24].to_string(),
            });
        }
        None
    }

    // Approval may outlive a symlink, a directory, the original read target
    // or an instruction file replaced with identical timestamps and size.
    fn unchanged(&self, indices: impl IntoIterator<Item = usize>) -> Option<()> {
        let target = guard_workspace_path(&self.ctx, self.target.logical.to_str()?).ok()?;
        if target != self.target
            || self.filter.blocked(&target)
            || Roots::inspect(&self.ctx, &target).ok()? != self.target_id
        {
            return None;
        }
        for index in indices {
            let expected = self.files.get(index)?;
            let folder =
                guard_workspace_path(&self.ctx, expected.file.logical.parent()?.to_str()?).ok()?;
            if self.candidate(&folder)? != *expected {
                return None;
            }
        }
        Some(())
    }

    async fn current(
        self: &Arc<Self>,
        indices: impl IntoIterator<Item = usize> + Send + 'static,
    ) -> bool {
        let walk = Arc::clone(self);
        tokio::task::spawn_blocking(move || walk.unchanged(indices).is_some())
            .await
            .unwrap_or(false)
    }
}

/// `claim` returns false for a file version already visible to this session
/// or claimed by a sibling read in the same batch.
pub async fn attach(
    ctx: &ToolContext,
    output: &mut ToolOutput,
    claim: impl FnMut(&str) -> bool + Send,
) -> Result<(), ToolError> {
    attach_below(ctx, &ctx.working_dir, output, claim).await
}

/// Runtime sessions initially load only the workspace root. Include changed
/// guidance in a later working directory without changing the caller's cwd
/// for permission checks, even when recovering from a missing directory.
pub async fn attach_from_workspace(
    ctx: &ToolContext,
    output: &mut ToolOutput,
    claim: impl FnMut(&str) -> bool + Send,
) -> Result<(), ToolError> {
    attach_below(ctx, &ctx.workspace_root, output, claim).await
}

async fn attach_below(
    ctx: &ToolContext,
    boundary: &Path,
    output: &mut ToolOutput,
    mut claim: impl FnMut(&str) -> bool + Send,
) -> Result<(), ToolError> {
    let layout = Layout::take(output);
    let Some(path) = output.metadata["path"].as_str().map(str::to_owned) else {
        return Ok(());
    };
    let directory = output.metadata["total_entries"].is_number();
    let context = ctx.clone();
    let boundary = boundary.to_owned();
    let found = tokio::task::spawn_blocking(move || {
        Discovery::gather(context, &path, directory, &boundary)
    })
    .await;
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let Ok(Some(found)) = found else {
        return Ok(());
    };
    let walk = Arc::new(found);
    let mut seen = std::collections::HashSet::new();
    let mut emitted = Vec::new();
    let mut tags = Vec::new();
    let mut guidance = String::new();
    'files: for (index, candidate) in walk.files.iter().enumerate().rev() {
        let file = &candidate.file;
        let real = &file.canonical;
        if *real == walk.target.canonical || !seen.insert(&candidate.tag) || !claim(&candidate.tag)
        {
            continue;
        }
        let Ok(relative) = file.logical.strip_prefix(&walk.anchor) else {
            continue;
        };
        // A link inside the workspace needs both approvals. An ordinary
        // path retains the single canonical instruction request.
        let alias = (walk.root.join(relative) != *real).then_some(&file.logical);
        for path in alias.into_iter().chain([real]) {
            if !walk.current([index]).await {
                continue 'files;
            }
            if ctx.cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            match ctx
                .check_permission(PermissionAction::Read, normalize_path(path))
                .await
            {
                Ok(()) => {}
                Err(ToolError::Cancelled) => return Err(ToolError::Cancelled),
                Err(_) => continue 'files,
            }
        }
        if !walk.current([index]).await {
            continue;
        }
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let Ok(data) = super::source::bounded(&walk.root, real, MAX_BYTES).await else {
            continue;
        };
        if data.contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&data) else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let relative = normalize_path(relative);
        let label = relative.replace(char::is_control, "�");
        let block = format!("Instructions from {label}\n{}\n", text.trim());
        if data.len() > MAX_BYTES
            || guidance.len() + block.len() > MAX_BYTES
            || guidance.lines().count() + block.lines().count() > MAX_LINES
        {
            let note = format!("Read {label} separately for additional directory instructions.\n");
            if guidance.len() + note.len() <= MAX_BYTES && guidance.lines().count() < MAX_LINES {
                emitted.push(index);
                guidance.push_str(&note);
            }
            continue;
        }
        emitted.push(index);
        tags.push(candidate.tag.as_str());
        guidance.push_str(&block);
    }
    // A later prompt can invalidate earlier guidance. Validate the whole
    // selected chain together before handing any of it to the model.
    let valid = !emitted.is_empty() && walk.current(emitted).await;
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    if valid {
        let prefix = format!(
            "{HEADER}{}]\n{guidance}[End directory guidance]\n",
            tags.join(",")
        );
        prepend(output, prefix, layout);
    }
    Ok(())
}

// Preserve contiguous paging even when a file already used the full read
// budget. For media, leave the original payload intact for ordinary spillover.
fn prepend(output: &mut ToolOutput, mut prefix: String, layout: Layout) {
    let directory = output.metadata["total_entries"].is_number();
    let (total_key, count_key, unit) = if directory {
        ("total_entries", "entries_returned", "entries")
    } else {
        ("total_lines", "lines_returned", "lines")
    };
    if let (Some(total), Some(count), Some(start)) = (
        output.metadata[total_key].as_u64(),
        output.metadata[count_key].as_u64(),
        output.metadata["offset"].as_u64(),
    ) {
        if prefix.len() + output.content.len() > MAX_TOOL_OUTPUT_BYTES
            || prefix.lines().count() + output.content.lines().count() > MAX_TOOL_OUTPUT_LINES
        {
            let Some((notice, body)) = output.content.split_at_checked(layout.notice_bytes) else {
                return;
            };
            prefix.push_str(notice);
            let rows = MAX_TOOL_OUTPUT_LINES.saturating_sub(prefix.lines().count() + 1);
            let mut kept = 0usize;
            for row in body.split_inclusive('\n').take(rows.min(count as usize)) {
                if prefix.len() + row.len() + 96 > MAX_TOOL_OUTPUT_BYTES {
                    break;
                }
                prefix.push_str(row);
                kept += 1;
            }
            let next = start + kept as u64;
            prefix.push_str(&format!(
                "[{total} {unit} total. Continue with offset={next}]\n"
            ));
            output.metadata[count_key] = json!(kept);
            if !directory {
                output.metadata["lines_omitted"] =
                    json!(layout.omitted.partition_point(|&row| row < kept));
            }
            output.metadata["next_offset"] = json!(next);
            output.metadata["truncated"] = json!(true);
            output.truncated = true;
            output.content = prefix;
            return;
        }
    }
    prefix.push_str(&output.content);
    output.content = prefix;
}
