//! Discover guidance below the startup instruction chain after a successful read.
//! The caller owns the session/step deduplication policy. An inaccessible or
//! malformed guidance file must never turn a successful file read into a failure.

use std::path::Path;

use opencode_core::agent::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
use opencode_core::{normalize_path, PermissionAction, ToolContext, ToolError, ToolOutput};
use serde_json::json;

use super::page::Layout;
use crate::path_guard::{guard_workspace_path, DenyFilter};

const MAX_BYTES: usize = 12 * 1024;
const MAX_LINES: usize = 80;
pub const HEADER: &str = "[Directory guidance ";

// Only use a fallback when the higher priority file does not exist. In
// particular a denied AGENTS.md must not silently switch to CLAUDE.md.
fn candidate(
    dir: &Path,
    alias: Option<&Path>,
    ctx: &ToolContext,
    filter: &DenyFilter,
) -> Option<(String, std::path::PathBuf, String)> {
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let path = dir.join(name);
        let guarded = guard_workspace_path(ctx, path.to_str()?).ok()?;
        let meta = match std::fs::symlink_metadata(&guarded.logical) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(meta) if meta.is_file() => meta,
            _ => return None,
        };
        if filter.blocked(&guarded)
            || alias.is_some_and(|dir| !filter.visible(&dir.join(name), &guarded.canonical))
        {
            return None;
        }
        let key = format!(
            "{}:{}:{:?}",
            normalize_path(&path),
            meta.len(),
            meta.modified().ok()?
        );
        let tag = blake3::hash(key.as_bytes()).to_hex()[..24].to_string();
        return Some((normalize_path(&path), guarded.canonical, tag));
    }
    None
}

/// `claim` returns false for a file version already visible to this session
/// or claimed by a sibling read in the same batch.
pub async fn attach(
    ctx: &ToolContext,
    output: &mut ToolOutput,
    mut claim: impl FnMut(&str) -> bool + Send,
) -> Result<(), ToolError> {
    let layout = Layout::take(output);
    let Some(path) = output.metadata["path"].as_str() else {
        return Ok(());
    };
    let Ok(target) = guard_workspace_path(ctx, path) else {
        return Ok(());
    };
    let Ok(root) = std::fs::canonicalize(&ctx.workspace_root) else {
        return Ok(());
    };
    let Ok(cwd) = std::fs::canonicalize(&ctx.working_dir) else {
        return Ok(());
    };
    let Ok(filter) = DenyFilter::new(ctx, PermissionAction::Read) else {
        return Ok(());
    };
    let start = if output.metadata["total_entries"].is_number() {
        target.canonical.as_path()
    } else if let Some(dir) = target.canonical.parent() {
        dir
    } else {
        return Ok(());
    };
    let dirs: Vec<_> = start
        .ancestors()
        .take_while(|dir| dir.starts_with(&root) && *dir != root && !cwd.starts_with(dir))
        .take(32)
        .collect();
    let mut tags = Vec::new();
    let mut guidance = String::new();
    for dir in dirs.into_iter().rev() {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        // Guidance is discovered by physical location, but it must also
        // respect a deny on the spelling the model used to reach that folder.
        let alias = target
            .canonical
            .strip_prefix(dir)
            .ok()
            .and_then(|tail| target.logical.ancestors().nth(tail.components().count()))
            .filter(|path| *path != dir && path.starts_with(&ctx.workspace_root))
            .filter(|path| std::fs::canonicalize(path).as_deref().ok() == Some(dir));
        let Some((logical, real, tag)) = candidate(dir, alias, ctx, &filter) else {
            continue;
        };
        if real == target.canonical || !claim(&tag) {
            continue;
        }
        match ctx
            .check_permission(PermissionAction::Read, logical.clone())
            .await
        {
            Ok(()) => {}
            Err(ToolError::Cancelled) => return Err(ToolError::Cancelled),
            Err(_) => continue,
        }
        // Permission prompts can be open while files move or are replaced.
        if !matches!(candidate(dir,alias,ctx,&filter),Some((_,current,version)) if current==real && version==tag)
        {
            continue;
        }
        let Ok(data) = super::source::bounded(&root, &real, MAX_BYTES).await else {
            continue;
        };
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if !matches!(candidate(dir,alias,ctx,&filter),Some((_,current,version)) if current==real && version==tag)
            || data.contains(&0)
        {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&data) else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let relative = normalize_path(real.strip_prefix(&root).unwrap_or(&real));
        let label = relative.replace(char::is_control, "�");
        let block = format!("Instructions from {label}\n{}\n", text.trim());
        if data.len() > MAX_BYTES
            || guidance.len() + block.len() > MAX_BYTES
            || guidance.lines().count() + block.lines().count() > MAX_LINES
        {
            let note = format!("Read {label} separately for additional directory instructions.\n");
            if guidance.len() + note.len() <= MAX_BYTES && guidance.lines().count() < MAX_LINES {
                guidance.push_str(&note);
            }
            continue;
        }
        tags.push(tag);
        guidance.push_str(&block);
    }
    if !guidance.is_empty() {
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
