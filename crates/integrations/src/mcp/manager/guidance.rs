//! Capture ownership and guidance with the exact handles used by one runner.
//! A later catalog refresh can retire a handle, never retarget this snapshot.

use super::{
    render_instructions_section, McpManager, McpResourceInfo, McpServerInstructions,
    ServerCapabilities, ServerEntry,
};
use crate::mcp::{
    resources, McpFormHandler, LIST_MCP_EVENTS_TOOL, LIST_MCP_RESOURCES_TOOL, POLL_MCP_EVENTS_TOOL,
    READ_MCP_RESOURCE_TOOL, SUBSCRIBE_MCP_RESOURCE_TOOL, UNSUBSCRIBE_MCP_RESOURCE_TOOL,
};
use opencode_core::{AgentMode, PermissionAction, PermissionRequester, Tool};
use std::{collections::BTreeSet, sync::Arc};

impl ServerEntry {
    fn instruction_uris<'a>(
        &self,
        catalog: &'a [McpResourceInfo],
    ) -> impl Iterator<Item = &'a str> {
        let enabled = self.instructions.is_some() && self.capabilities.resources;
        catalog
            .iter()
            .filter(move |item| enabled && !resources::app_uri(&item.uri))
            .map(|item| item.uri.as_str())
    }

    /// A reader without list access may reach only particular URIs. Names,
    /// sort order, templates and content updates cannot affect that decision.
    pub(super) fn resource_guidance_changed(&self, next: &[McpResourceInfo]) -> bool {
        self.instruction_uris(&self.resources)
            .collect::<BTreeSet<_>>()
            != self.instruction_uris(next).collect::<BTreeSet<_>>()
    }
}

struct Owner {
    server: String,
    instructions: Option<String>,
    capabilities: ServerCapabilities,
    tools: Vec<Arc<dyn Tool>>,
    uris: Vec<String>,
}

/// One immutable view of the MCP catalog, scoped to a single host's form
/// handler. An exposed tool name belongs to the server that registered the
/// handle. A shared namespace prefix does not establish ownership.
pub struct McpToolInventory {
    owners: Vec<Owner>,
}

impl McpManager {
    /// Snapshot the connected peers under one lock. No permission requests,
    /// provider actions or calls to the peers run under the inventory lock.
    pub fn tool_inventory(&self, handler: Option<&Arc<dyn McpFormHandler>>) -> McpToolInventory {
        let owners = self
            .lock_state()
            .entries
            .iter()
            .map(|entry| {
                let tools = entry
                    .tools
                    .iter()
                    .map(|tool| match handler {
                        Some(handler) => tool.interactive(Arc::clone(handler)),
                        None => tool.clone() as Arc<dyn Tool>,
                    })
                    .collect();
                let uris = entry
                    .instruction_uris(&entry.resources)
                    .map(str::to_owned)
                    .collect();
                Owner {
                    server: entry.info.name.clone(),
                    instructions: entry.instructions.clone(),
                    capabilities: entry.capabilities,
                    tools,
                    uris,
                }
            })
            .collect();
        McpToolInventory { owners }
    }
}

impl McpToolInventory {
    /// Whether there are any connected servers, including resource-only ones.
    pub fn is_empty(&self) -> bool {
        self.owners.is_empty()
    }

    /// Whether any peer negotiated event discovery.
    pub fn supports_events(&self) -> bool {
        self.owners.iter().any(|owner| owner.capabilities.events)
    }

    /// The direct tools, in the same order as the captured server catalogs.
    pub fn tools(&self) -> impl Iterator<Item = &Arc<dyn Tool>> {
        self.owners.iter().flat_map(|owner| &owner.tools)
    }

    /// Render instructions only for servers reachable through the effective
    /// tool set. An Ask remains reachable and still prompts at execution.
    pub fn instructions_for(
        &self,
        tools: &[Arc<dyn Tool>],
        mode: AgentMode,
        policy: &dyn PermissionRequester,
    ) -> Option<String> {
        let visible: BTreeSet<_> = tools
            .iter()
            .filter(|tool| !mode.is_read_only() || tool.is_read_only())
            .map(|tool| tool.name())
            .collect();
        let mut sections = Vec::new();
        for owner in &self.owners {
            let Some(instructions) = owner
                .instructions
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            else {
                continue;
            };
            if owner.reachable(&visible, policy) {
                sections.push(McpServerInstructions {
                    server: owner.server.clone(),
                    instructions: instructions.to_owned(),
                });
            }
        }
        sections.sort_by(|a, b| a.server.cmp(&b.server));
        render_instructions_section(&sections)
    }
}

impl Owner {
    fn reachable(&self, visible: &BTreeSet<&str>, policy: &dyn PermissionRequester) -> bool {
        use PermissionAction::{Mcp, Read};
        let server = &self.server;
        if self.tools.iter().any(|tool| {
            visible.contains(tool.name()) && !policy.is_explicitly_denied(Mcp, tool.name())
        }) {
            return true;
        }
        if self.capabilities.events
            && (visible.contains(LIST_MCP_EVENTS_TOOL) || visible.contains(POLL_MCP_EVENTS_TOOL))
            && !policy.is_explicitly_denied(Mcp, &format!("mcp events: {server}"))
        {
            return true;
        }
        // Generic resource tools are shared. Plan and Explore may reach a
        // resource-enabled peer even though all direct calls are mutating.
        self.capabilities.resources
            && ((visible.contains(LIST_MCP_RESOURCES_TOOL)
                && !policy.is_explicitly_denied(Read, &format!("mcp resources: {server}")))
                || self.uris.iter().any(|uri| {
                    [
                        (READ_MCP_RESOURCE_TOOL, Read, "resource"),
                        (SUBSCRIBE_MCP_RESOURCE_TOOL, Mcp, "subscribe"),
                        (UNSUBSCRIBE_MCP_RESOURCE_TOOL, Mcp, "unsubscribe"),
                    ]
                    .iter()
                    .any(|(name, action, operation)| {
                        visible.contains(*name)
                            && !policy.is_explicitly_denied(
                                *action,
                                &format!("mcp {operation}: {server}:{uri}"),
                            )
                    })
                }))
    }
}
