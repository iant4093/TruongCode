//! Typed MCP client operations on top of a JSON-RPC transport.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{json, Value};

use super::limits::{
    MAX_CURSOR_CHARS, MAX_LIST_PAGES, MAX_PROMPTS_PER_SERVER, MAX_RESOURCES_PER_SERVER,
    MAX_RESOURCE_TEMPLATES_PER_SERVER,
};
use super::prompts::{self, McpPromptInfo, McpPromptResult};
use super::protocol::{self, McpToolDescriptor, ToolCallOutcome};
use super::resources::{self, McpResourceInfo, McpResourceRead, McpResourceTemplateInfo};
use super::transport::RpcTransport;
use super::{McpError, MCP_PROTOCOL_VERSION};

const MAX_TOOL_PAGES: usize = 64;

/// Prompt/resource capabilities advertised by the server in its `initialize` result.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ServerCapabilities {
    pub(crate) prompts: bool,
    pub(crate) resources: bool,
}

/// Parsed `initialize` outcome: negotiated protocol, optional instructions and capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InitializeOutcome {
    pub(crate) protocol_version: String,
    pub(crate) instructions: Option<String>,
    pub(crate) capabilities: ServerCapabilities,
}

/// One initialized MCP session bound to a single server.
pub(crate) struct McpClient {
    server: String,
    transport: Arc<dyn RpcTransport>,
}

impl McpClient {
    pub(crate) fn new(server: String, transport: Arc<dyn RpcTransport>) -> Self {
        Self { server, transport }
    }

    /// Run `initialize` and `notifications/initialized`.
    ///
    /// Captures the optional `instructions` string (trimmed, 8 KiB cap) and whether the
    /// server advertises the `prompts` / `resources` capabilities. Servers that omit
    /// `capabilities` are treated as tools-only.
    pub(crate) async fn initialize(&self) -> Result<InitializeOutcome, McpError> {
        let result = self
            .transport
            .request("initialize", Some(protocol::initialize_params()))
            .await?;
        let Some(object) = result.as_object() else {
            return Err(McpError::Protocol(format!(
                "MCP server `{}` returned a non-object initialize result",
                self.server
            )));
        };
        let negotiated = object
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(MCP_PROTOCOL_VERSION)
            .to_owned();
        let instructions =
            prompts::bound_instructions(object.get("instructions").and_then(Value::as_str));
        let capabilities = match object.get("capabilities").and_then(Value::as_object) {
            Some(capabilities) => ServerCapabilities {
                prompts: capabilities
                    .get("prompts")
                    .is_some_and(|value| !value.is_null()),
                resources: capabilities
                    .get("resources")
                    .is_some_and(|value| !value.is_null()),
            },
            None => ServerCapabilities::default(),
        };
        self.transport
            .notify("notifications/initialized", None)
            .await?;
        Ok(InitializeOutcome {
            protocol_version: negotiated,
            instructions,
            capabilities,
        })
    }

    /// Fetch every tool from `tools/list`, following `nextCursor` pagination.
    pub(crate) async fn list_tools(&self) -> Result<Vec<McpToolDescriptor>, McpError> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors: Vec<String> = Vec::new();
        for _ in 0..MAX_TOOL_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let result = self.transport.request("tools/list", Some(params)).await?;
            let page = protocol::parse_tools_page(&result)?;
            tools.extend(page.tools);
            match page.next_cursor {
                Some(next) => {
                    if seen_cursors.iter().any(|seen| seen == &next) {
                        return Err(McpError::Protocol(format!(
                            "MCP server `{}` repeated a tools/list cursor",
                            self.server
                        )));
                    }
                    seen_cursors.push(next.clone());
                    cursor = Some(next);
                }
                None => return Ok(tools),
            }
        }
        Err(McpError::Protocol(format!(
            "MCP server `{}` returned more than {MAX_TOOL_PAGES} tools/list pages",
            self.server
        )))
    }

    /// Fetch a bounded, cursor-followed list from `method`, reading the item array at `key`.
    ///
    /// A repeated cursor, an over-long cursor or a non-array page is a protocol error. At most
    /// `max_pages` pages and `max_items` items are taken; a server that keeps returning pages
    /// or items is cut off at the bound (debug-logged) rather than growing memory without limit.
    async fn paginate(
        &self,
        method: &str,
        key: &str,
        max_pages: usize,
        max_items: usize,
    ) -> Result<Vec<Value>, McpError> {
        let mut items: Vec<Value> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors: Vec<String> = Vec::new();
        for page_index in 0..max_pages {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let result = self.transport.request(method, Some(params)).await?;
            let Some(object) = result.as_object() else {
                return Err(McpError::Protocol(format!(
                    "{method} result was not a JSON object"
                )));
            };
            let Some(page) = object.get(key).and_then(Value::as_array) else {
                return Err(McpError::Protocol(format!(
                    "{method} result is missing the `{key}` array"
                )));
            };
            for item in page {
                if items.len() >= max_items {
                    tracing::debug!(
                        target: "opencode_integrations::mcp",
                        server = %self.server,
                        method,
                        limit = max_items,
                        "MCP list truncated at the item cap"
                    );
                    return Ok(items);
                }
                items.push(item.clone());
            }
            let next = object
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|cursor| !cursor.is_empty());
            let Some(next) = next else {
                return Ok(items);
            };
            if next.chars().count() > MAX_CURSOR_CHARS {
                return Err(McpError::Protocol(format!(
                    "MCP server `{}` returned a {method} cursor longer than {MAX_CURSOR_CHARS} characters",
                    self.server
                )));
            }
            if seen_cursors.iter().any(|seen| seen == next) {
                return Err(McpError::Protocol(format!(
                    "MCP server `{}` repeated a {method} cursor",
                    self.server
                )));
            }
            seen_cursors.push(next.to_owned());
            cursor = Some(next.to_owned());
            if page_index + 1 == max_pages {
                tracing::debug!(
                    target: "opencode_integrations::mcp",
                    server = %self.server,
                    method,
                    limit = max_pages,
                    "MCP list truncated at the page cap"
                );
            }
        }
        Ok(items)
    }

    /// Fetch every prompt from `prompts/list` (bounded pagination) and parse it.
    pub(crate) async fn list_prompts(&self) -> Result<Vec<McpPromptInfo>, McpError> {
        let items = self
            .paginate(
                "prompts/list",
                "prompts",
                MAX_LIST_PAGES,
                MAX_PROMPTS_PER_SERVER,
            )
            .await?;
        Ok(prompts::parse_prompt_definitions(&self.server, &items))
    }

    /// Call `prompts/get` and parse the returned messages.
    pub(crate) async fn get_prompt(
        &self,
        name: &str,
        arguments: &BTreeMap<String, String>,
    ) -> Result<McpPromptResult, McpError> {
        let result = self
            .transport
            .request(
                "prompts/get",
                Some(json!({ "name": name, "arguments": arguments })),
            )
            .await?;
        prompts::parse_prompt_result(&self.server, name, &result)
    }

    /// Fetch every resource from `resources/list` (bounded pagination) and parse it.
    pub(crate) async fn list_resources(&self) -> Result<Vec<McpResourceInfo>, McpError> {
        let items = self
            .paginate(
                "resources/list",
                "resources",
                MAX_LIST_PAGES,
                MAX_RESOURCES_PER_SERVER,
            )
            .await?;
        Ok(resources::parse_resource_definitions(&self.server, &items))
    }

    /// Fetch every resource template from `resources/templates/list` (best-effort).
    pub(crate) async fn list_resource_templates(
        &self,
    ) -> Result<Vec<McpResourceTemplateInfo>, McpError> {
        let items = self
            .paginate(
                "resources/templates/list",
                "resourceTemplates",
                MAX_LIST_PAGES,
                MAX_RESOURCE_TEMPLATES_PER_SERVER,
            )
            .await?;
        Ok(resources::parse_resource_templates(&self.server, &items))
    }

    /// Call `resources/read` and parse the returned content parts.
    pub(crate) async fn read_resource(&self, uri: &str) -> Result<McpResourceRead, McpError> {
        let result = self
            .transport
            .request("resources/read", Some(json!({ "uri": uri })))
            .await?;
        resources::parse_read_result(&self.server, uri, &result)
    }

    /// Subscribe to change notifications for one resource URI (`resources/subscribe`, T87).
    ///
    /// The server acknowledges with an empty result; subsequent `notifications/resources/updated`
    /// messages arrive on the transport notification path.
    pub(crate) async fn subscribe_resource(&self, uri: &str) -> Result<(), McpError> {
        self.transport
            .request("resources/subscribe", Some(json!({ "uri": uri })))
            .await?;
        Ok(())
    }

    /// Stop change notifications for one resource URI (`resources/unsubscribe`, T87).
    pub(crate) async fn unsubscribe_resource(&self, uri: &str) -> Result<(), McpError> {
        self.transport
            .request("resources/unsubscribe", Some(json!({ "uri": uri })))
            .await?;
        Ok(())
    }

    /// Call one MCP tool by its original (un-namespaced) name.
    pub(crate) async fn call_tool(
        &self,
        tool: &str,
        arguments: Value,
    ) -> Result<ToolCallOutcome, McpError> {
        let result = self
            .transport
            .request(
                "tools/call",
                Some(json!({ "name": tool, "arguments": arguments })),
            )
            .await?;
        protocol::parse_tool_call_result(&result)
    }

    pub(crate) async fn close(&self) {
        self.transport.close().await;
    }

    pub(crate) fn close_sync(&self) {
        self.transport.close_sync();
    }
}
