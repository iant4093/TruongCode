//! Typed MCP client operations on top of a JSON-RPC transport.

use std::sync::Arc;

use serde_json::{json, Value};

use super::protocol::{self, McpToolDescriptor, ToolCallOutcome};
use super::transport::RpcTransport;
use super::{McpError, MCP_PROTOCOL_VERSION};

const CLIENT_NAME: &str = "opencode-rs";
const MAX_TOOL_PAGES: usize = 64;

/// One initialized MCP session bound to a single server.
pub(crate) struct McpClient {
    server: String,
    transport: Arc<dyn RpcTransport>,
}

impl McpClient {
    pub(crate) fn new(server: String, transport: Arc<dyn RpcTransport>) -> Self {
        Self { server, transport }
    }

    /// Run `initialize` and `notifications/initialized`; returns the negotiated protocol version.
    pub(crate) async fn initialize(&self) -> Result<String, McpError> {
        let params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": CLIENT_NAME,
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        let result = self.transport.request("initialize", Some(params)).await?;
        if !result.is_object() {
            return Err(McpError::Protocol(format!(
                "MCP server `{}` returned a non-object initialize result",
                self.server
            )));
        }
        let negotiated = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(MCP_PROTOCOL_VERSION)
            .to_owned();
        self.transport
            .notify("notifications/initialized", None)
            .await?;
        Ok(negotiated)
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
