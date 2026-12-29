//! Re-establish the entire legacy HTTP catalog before replaying any call.
//! A replacement session can change its routing, even at the same URL and
//! with an identical session header. Never splice pages across sessions.

use serde_json::Value;

use super::super::client::InitializeOutcome;
use super::{
    build_mcp_tools, call_with_timeout, Arc, BTreeSet, Extras, McpClient, McpError, McpManager,
    McpTool, RefreshTarget, ServerEntry, ToolCatalog, Uuid,
};

/// A failed or cancelled re-initialization must retire the expired owner.
/// Keep the manager weak, just as for an ordinary notification refresh.
pub(in crate::mcp) struct Renewal {
    target: RefreshTarget,
}

fn changed() -> McpError {
    McpError::Protocol("MCP session changed. Review the current server catalog.".into())
}

impl ToolCatalog {
    fn manager(&self) -> Option<McpManager> {
        Some(McpManager {
            inner: self.0.upgrade()?,
        })
    }

    pub(in crate::mcp) fn begin_renewal(&self, client: &Arc<McpClient>) -> Option<Renewal> {
        let target = self.manager()?.refresh_snapshot(&Arc::downgrade(client))?;
        Some(Renewal { target })
    }
}

impl Drop for Renewal {
    fn drop(&mut self) {
        let Some(manager) = self.target.client.catalog.manager() else {
            return;
        };
        let departed = {
            let mut state = manager.lock_state();
            // A successful install has already rotated the connection id.
            // A concurrent disconnect/reconnect belongs to a different client.
            let Some(index) = state.entries.iter().position(|entry| {
                entry.connection == self.target.connection
                    && Arc::ptr_eq(&entry.client, &self.target.client)
            }) else {
                return;
            };
            state.park(index)
        };
        departed.worker.abort();
        departed.client.close_sync();
        manager.publish_departure(&departed.info.name, !departed.subscriptions.is_empty());
    }
}

impl Renewal {
    pub(in crate::mcp) async fn refresh(
        self,
        server: &str,
        mut handshake: InitializeOutcome,
        method: &str,
        params: &Value,
    ) -> Result<bool, McpError> {
        let client = &self.target.client;
        let generation = client.session_generation();
        let timeout = client
            .catalog
            .manager()
            .ok_or_else(changed)?
            .catalog_timeout(client);
        // A skill inventory is tied to an explicit connect and is never
        // negotiated by transparent expiry recovery.
        handshake.capabilities.skills = false;
        let mut descriptors = if handshake.capabilities.tools {
            call_with_timeout(timeout, server, "tools/list", client.list_tools()).await?
        } else {
            Vec::new()
        };
        // A tools/call has no discriminator beyond its wire name.
        let mut seen = BTreeSet::new();
        let collisions: BTreeSet<_> = descriptors
            .iter()
            .filter(|tool| !seen.insert(&tool.name))
            .map(|tool| tool.name.clone())
            .collect();
        descriptors.retain(|tool| !collisions.contains(&tool.name));
        let extras =
            McpManager::fetch_extras(client, server, handshake.capabilities, timeout, timeout)
                .await;
        let manager = client.catalog.manager().ok_or_else(changed)?;
        let (eligible, subscribed) = {
            let mut state = manager.lock_state();
            let index = state
                .entries
                .iter()
                .position(|entry| {
                    entry.connection == self.target.connection
                        && entry.info.name == server
                        && Arc::ptr_eq(&entry.client, client)
                        && entry.tool_revision == self.target.revision
                        && generation == client.session_generation()
                })
                .ok_or_else(changed)?;
            let tools = build_mcp_tools(
                &mut state.tool_names,
                client,
                server,
                &self.target.namespace,
                &descriptors,
                manager.execution_timeout(client),
            );
            let unique = state
                .entries
                .iter()
                .filter(|e| e.info.name == server)
                .take(2)
                .count()
                == 1;
            let entry = &mut state.entries[index];
            let eligible = unique
                && entry.can_resume(method, params, &tools, &extras)
                && entry.instructions == handshake.instructions
                && entry.capabilities == handshake.capabilities;
            let subscribed = !entry.subscriptions.is_empty();
            entry.connection = Uuid::new_v4();
            entry.subscriptions.clear();
            entry.skills = None;
            entry.capabilities = handshake.capabilities;
            entry.instructions = handshake.instructions;
            entry.info.has_instructions = entry.instructions.is_some();
            entry.info.prompt_count = extras.prompts.len();
            entry.info.resource_count = extras.resources.len();
            entry.info.resource_template_count = extras.templates.len();
            entry.prompts = extras.prompts;
            entry.resources = extras.resources;
            entry.templates = extras.templates;
            entry.replace_tools(tools);
            state.tool_generation = state.tool_generation.wrapping_add(1);
            (eligible, subscribed)
        };
        manager.publish_departure(server, subscribed);
        Ok(eligible)
    }
}

impl ServerEntry {
    fn can_resume(
        &self,
        method: &str,
        params: &Value,
        tools: &[Arc<McpTool>],
        extras: &Extras,
    ) -> bool {
        let name = params["name"].as_str();
        match method {
            "tools/call" => self.tools.iter().any(|old| {
                Some(old.mcp_name()) == name
                    && old.renewable()
                    && tools.iter().any(|new| old.same_binding(new))
            }),
            "prompts/get" => self
                .prompts
                .iter()
                .any(|old| Some(old.name.as_str()) == name && extras.prompts.contains(old)),
            "resources/read" => self.resources.iter().any(|old| {
                Some(old.uri.as_str()) == params["uri"].as_str()
                    && !crate::mcp::resources::app_uri(&old.uri)
                    && extras.resources.contains(old)
            }),
            // No cursors, subscriptions, skills or private UI state transfer.
            _ => false,
        }
    }
}
