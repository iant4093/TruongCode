//! Shared pagination, cancellation and guarded dispatch for native searches.
use crate::path_guard::guard_workspace_path;
use ignore::WalkBuilder;
use opencode_core::{normalize_path, PermissionAction, ToolContext, ToolError, ToolOutput};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Debug, Deserialize)]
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

    pub fn walker(&self, root: &std::path::Path) -> WalkBuilder {
        let mut builder = WalkBuilder::new(root);
        builder
            .hidden(!self.hidden)
            .git_ignore(true)
            .git_global(false)
            .git_exclude(true)
            .ignore(true)
            .parents(true)
            .require_git(false)
            .follow_links(false)
            .filter_entry(|e| e.depth() == 0 || e.file_name() != ".git");
        builder
    }
}

impl Page {
    pub fn select<T>(&self, rows: Vec<T>) -> (Vec<T>, bool) {
        let skip = self.offset - 1;
        let more = rows.len().saturating_sub(skip) > self.limit;
        (rows.into_iter().skip(skip).take(self.limit).collect(), more)
    }
    pub fn finish(
        &self,
        mut rows: Vec<String>,
        more: bool,
        empty: &str,
        mut metadata: Value,
    ) -> ToolOutput {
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
        ToolOutput {
            content: if rows.is_empty() {
                empty.to_owned()
            } else {
                rows.join("\n")
            },
            metadata,
            diff: None,
            truncated: more,
            images: Vec::new(),
        }
    }
}

pub(crate) async fn run(
    ctx: &ToolContext,
    action: PermissionAction,
    path: Option<String>,
    job: impl FnOnce(PathBuf, ToolContext) -> Result<ToolOutput, ToolError> + Send + 'static,
) -> Result<ToolOutput, ToolError> {
    let input = path.unwrap_or_else(|| ".".to_owned());
    let guarded = guard_workspace_path(ctx, &input)?;
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    ctx.check_permission(action, normalize_path(&guarded.logical))
        .await?;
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
        job(guarded.logical, worker)
    });
    tokio::select! {
        biased;
        _=ctx.cancel.cancelled()=>Err(ToolError::Cancelled),
        result=task=>result.map_err(|e|ToolError::Other(format!("Search worker failed: {e}")))?,
    }
}
