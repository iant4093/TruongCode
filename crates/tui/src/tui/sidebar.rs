//! Session sidebar input. Keep connection information aggregate-only
//! and refresh it with the live catalog, never during frame rendering.
use crate::runtime::Runtime;
use opencode_core::todo::{TodoItem, TodoStatus};
use std::path::PathBuf;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct McpOverview {
    pub(super) workspace: PathBuf,
    pub(super) configured: usize,
    pub(super) connected: usize,
    pub(super) tools: usize,
    pub(super) prompts: usize,
}

impl McpOverview {
    pub(super) fn capture(runtime: &Runtime) -> Self {
        let registrations = &runtime.loaded.config.mcp_servers;
        let mut summary = Self {
            workspace: runtime.workspace_root.clone(),
            configured: registrations.len(),
            connected: 0,
            tools: 0,
            prompts: 0,
        };
        for server in runtime.mcp.servers() {
            if registrations.contains_key(&server.name) {
                summary.connected += 1;
                summary.tools = summary.tools.saturating_add(server.tool_count);
                summary.prompts = summary.prompts.saturating_add(server.prompt_count);
            }
        }
        summary
    }
}

#[derive(Default)]
pub(super) struct TaskCounts {
    pub(super) pending: usize,
    pub(super) active: usize,
    pub(super) completed: usize,
    pub(super) cancelled: usize,
}

impl TaskCounts {
    pub(super) fn from_list(tasks: &[TodoItem]) -> Self {
        let mut counts = Self::default();
        for task in tasks {
            match task.status {
                TodoStatus::Pending => counts.pending += 1,
                TodoStatus::InProgress => counts.active += 1,
                TodoStatus::Completed => counts.completed += 1,
                TodoStatus::Cancelled => counts.cancelled += 1,
            }
        }
        counts
    }
}
