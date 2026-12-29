//! A runner's handles, tool policies and server hints must describe the same
//! inventory. Tool execution still obtains its own permission at call time.

use super::{reviewed_resource_reader, CustomAgentToolPolicy, CustomSubagentTools};
use opencode_core::{AgentMode, ModelSpec, PermissionAction, PermissionRequester, Tool};
use opencode_integrations::mcp::{
    ListMcpEventsTool, ListMcpResourcesTool, McpManager, McpToolInventory, PollMcpEventsTool,
    SubscribeMcpResourceTool, UnsubscribeMcpResourceTool,
};
use opencode_storage::repository::SqliteRepository;
use std::{collections::BTreeSet, sync::Arc};

pub(super) fn tools(
    manager: &McpManager,
    inventory: &McpToolInventory,
    repository: &SqliteRepository,
    policy: &dyn PermissionRequester,
) -> Vec<Arc<dyn Tool>> {
    let mut tools: Vec<_> = inventory
        .tools()
        .filter(|t| !policy.is_explicitly_denied(PermissionAction::Mcp, t.name()))
        .cloned()
        .collect();
    if inventory.supports_events() {
        tools.push(Arc::new(ListMcpEventsTool::new(manager.clone())));
        tools.push(Arc::new(PollMcpEventsTool::new(manager.clone())));
    }
    if !inventory.is_empty() {
        tools.push(Arc::new(ListMcpResourcesTool::new(manager.clone())));
        tools.push(reviewed_resource_reader(
            manager.clone(),
            repository.clone(),
        ));
        tools.push(Arc::new(SubscribeMcpResourceTool::new(manager.clone())));
        tools.push(Arc::new(UnsubscribeMcpResourceTool::new(manager.clone())));
    }
    tools
}

pub(super) fn section(
    inventory: &McpToolInventory,
    model: &ModelSpec,
    tools: &[Arc<dyn Tool>],
    mode: AgentMode,
    policy: &dyn PermissionRequester,
) -> Option<String> {
    if model.supports_tools == Some(false) {
        return None;
    }
    inventory.instructions_for(tools, mode, policy)
}

pub(super) fn denied<'a>(
    inventory: &'a McpToolInventory,
    policy: &dyn PermissionRequester,
) -> BTreeSet<&'a str> {
    inventory
        .tools()
        .filter(|tool| policy.is_explicitly_denied(PermissionAction::Mcp, tool.name()))
        .map(|tool| tool.name())
        .collect()
}

// A child's own restrictions narrow the effective parent inventory. Keep
// the original allow/disable semantics for every non-MCP tool.
pub(super) fn worker_policy(
    policy: &CustomAgentToolPolicy,
    denied: &BTreeSet<&str>,
) -> CustomSubagentTools {
    match policy {
        CustomAgentToolPolicy::Inherit if denied.is_empty() => CustomSubagentTools::All,
        CustomAgentToolPolicy::Allow(names) => CustomSubagentTools::Allow(
            names
                .iter()
                .filter(|s| !denied.contains(s.as_str()))
                .cloned()
                .collect(),
        ),
        CustomAgentToolPolicy::Disable(_) | CustomAgentToolPolicy::Inherit => {
            let mut excluded = match policy {
                CustomAgentToolPolicy::Disable(names) => names.clone(),
                _ => Vec::new(),
            };
            excluded.extend(denied.iter().map(|s| (*s).to_owned()));
            CustomSubagentTools::Except(excluded)
        }
    }
}
