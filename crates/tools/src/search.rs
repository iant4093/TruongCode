//! Shared pagination, cancellation and guarded dispatch for native searches.
use crate::path_guard::{guard_workspace_path, DenyFilter, GuardedPath};
mod page;
use ignore::WalkBuilder;
use opencode_core::{normalize_path, PermissionAction, ToolContext, ToolError, ToolOutput};
pub(crate) use page::{AgentPage, Ranked};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;

#[derive(Debug, Default, Deserialize)]
pub(crate) struct Options {
    #[serde(default)]
    pub hidden: bool,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Clone, Copy)]
pub(crate) struct Page {
    pub offset: usize,
    pub limit: usize,
}

impl Options {
    pub fn page(&self, cap: usize) -> Result<Page, ToolError> {
        let offset = self.offset.unwrap_or(1);
        let limit = self.limit.unwrap_or(cap);
        if offset == 0 || limit == 0 {
            return Err(ToolError::InvalidInput(
                "offset and limit must be positive integers".into(),
            ));
        }
        Ok(Page {
            offset,
            limit: limit.min(cap),
        })
    }

    pub fn walker(&self, root: &GuardedPath, filter: DenyFilter) -> WalkBuilder {
        self.walker_filtered(root, filter, |_| true)
    }

    /// Additional restrictions may only narrow the ordinary search.
    pub(crate) fn walker_filtered(
        &self,
        root: &GuardedPath,
        filter: DenyFilter,
        include: impl Fn(&ignore::DirEntry) -> bool + Send + Sync + 'static,
    ) -> WalkBuilder {
        let root = root.clone();
        let mut builder = WalkBuilder::new(&root.logical);
        builder
            .hidden(!self.hidden)
            .git_ignore(true)
            .git_global(false)
            .git_exclude(true)
            .ignore(true)
            .parents(true)
            .require_git(false)
            .follow_links(false)
            .filter_entry(move |entry| {
                if entry.depth() == 0 {
                    return true;
                }
                if entry.file_name() == ".git" || !include(entry) {
                    return false;
                }
                let path = entry.path();
                if entry.path_is_symlink() {
                    return filter.visible_link(path);
                }
                // follow_links(false) keeps every non-link descendant under
                // the same physical root, even when the root is an alias.
                path.strip_prefix(&root.logical)
                    .is_ok_and(|suffix| filter.visible(path, &root.canonical.join(suffix)))
            });
        builder
    }
}

impl Page {
    /// A grep result may include several context lines. Cut between
    /// matches only. The cursor advances by matches even when the runner
    /// has room for just the first group and the continuation.
    pub fn finish_groups(
        &self,
        mut rows: Vec<String>,
        mut more: bool,
        empty: &str,
        metadata: Value,
    ) -> Result<ToolOutput, ToolError> {
        use crate::truncate::MAX_TOOL_OUTPUT_LINES;
        let mut lines: usize = rows.iter().map(|row| row.lines().count()).sum();
        while lines + usize::from(more) > MAX_TOOL_OUTPUT_LINES {
            if rows.len() <= 1 {
                return Err(ToolError::InvalidInput("One result exceeds the preview line limit. Reduce the number of context lines.".into()));
            }
            if let Some(row) = rows.pop() {
                lines -= row.lines().count();
            }
            more = true;
        }
        self.finish(rows, more, empty, metadata)
    }

    pub fn finish(
        &self,
        mut rows: Vec<String>,
        mut more: bool,
        empty: &str,
        mut metadata: Value,
    ) -> Result<ToolOutput, ToolError> {
        use crate::truncate::MAX_TOOL_OUTPUT_BYTES;
        // Never let the generic tool spill cut through a path or skip
        // results in the middle of a numbered page.
        let mut bytes = rows.iter().map(String::len).sum::<usize>() + rows.len().saturating_sub(1);
        // Reserve the separator, continuation and any usize offset.
        while bytes > MAX_TOOL_OUTPUT_BYTES - if more { 80 } else { 0 } {
            if rows.len() <= 1 {
                return Err(ToolError::InvalidInput(
                    "One result exceeds 32 KiB. Use a shorter path or reduce the preview width."
                        .into(),
                ));
            }
            if let Some(row) = rows.pop() {
                bytes -= row.len() + 1;
            }
            more = true;
        }
        let count = rows.len();
        metadata["count"] = json!(count);
        metadata["truncated"] = json!(more);
        metadata["offset"] = json!(self.offset);
        if more {
            let next = self.offset.saturating_add(count);
            metadata["next_offset"] = json!(next);
            rows.push(format!(
                "(Results are truncated: continue with offset={next}.)"
            ));
        }
        Ok(ToolOutput {
            content: if rows.is_empty() {
                empty.to_owned()
            } else {
                rows.join("\n")
            },
            metadata,
            diff: None,
            truncated: more,
            documents: Vec::new(),
            recordings: Vec::new(),
            images: Vec::new(),
        })
    }
}

pub(crate) async fn run(
    ctx: &ToolContext,
    action: PermissionAction,
    path: Option<String>,
    job: impl FnOnce(GuardedPath, ToolContext, DenyFilter) -> Result<ToolOutput, ToolError>
        + Send
        + 'static,
) -> Result<ToolOutput, ToolError> {
    let input = path.unwrap_or_else(|| ".".to_owned());
    let guarded = guard_workspace_path(ctx, &input)?;
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    guarded.check_permission(ctx, action).await?;
    let worker = ctx.clone();
    let task = tokio::task::spawn_blocking(move || {
        if worker.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if guard_workspace_path(&worker, &input)?.canonical != guarded.canonical {
            return Err(ToolError::InvalidInput(
                "Search path changed during approval".into(),
            ));
        }
        let filter = DenyFilter::new(&worker, action)?;
        job(guarded, worker, filter)
    });
    tokio::select! {
        biased;
        _=ctx.cancel.cancelled()=>Err(ToolError::Cancelled),
        result=task=>result.map_err(|e|ToolError::Other(format!("Search worker failed: {e}")))?,
    }
}

/// Render a path for LLM-bound output with `/` separators: relative to the
/// working directory when it lives inside it, otherwise absolute.
pub(crate) fn display_path(path: &Path, working_dir: &Path) -> String {
    let name = match path.strip_prefix(working_dir) {
        Ok(relative) if !relative.as_os_str().is_empty() => normalize_path(relative),
        Ok(_) => ".".to_owned(),
        Err(_) => normalize_path(path),
    };
    // A literal line break or escape sequence in a filename must not
    // introduce a second result or a fake continuation marker.
    if name.chars().any(char::is_control) {
        let mut escaped = String::with_capacity(name.len());
        for c in name.chars() {
            if c.is_control() {
                escaped.extend(c.escape_default());
            } else {
                escaped.push(c);
            }
        }
        escaped
    } else {
        name
    }
}
