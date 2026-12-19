//! `opencode_core::tool::Tool` adapter for one discovered MCP tool.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde_json::Value;

use super::client::McpClient;
use super::protocol::McpToolDescriptor;
use super::McpError;

/// One discovered MCP tool exposed through the `opencode_core::tool::Tool` contract.
///
/// The provider-facing [`Tool::name`] is `<namespace>_<sanitized tool>`; the original MCP name is
/// kept in [`McpTool::mcp_name`] and sent in `tools/call`. See the [module documentation](super)
/// for naming, permission and error-mapping rules.
pub struct McpTool {
    client: Arc<McpClient>,
    server: String,
    original_name: String,
    name: String,
    description: String,
    parameters: Value,
    request_timeout: Duration,
}

impl McpTool {
    pub(crate) fn from_descriptor(
        client: Arc<McpClient>,
        server: &str,
        name: &str,
        descriptor: &McpToolDescriptor,
        request_timeout: Duration,
    ) -> Self {
        Self {
            client,
            server: server.to_owned(),
            original_name: descriptor.name.clone(),
            name: name.to_owned(),
            description: descriptor.description.clone(),
            parameters: descriptor.input_schema.clone(),
            request_timeout,
        }
    }

    /// Configured MCP server name that owns this tool.
    pub fn server(&self) -> &str {
        &self.server
    }

    /// Original MCP tool name sent in `tools/call`.
    pub fn mcp_name(&self) -> &str {
        &self.original_name
    }

    /// Namespaced name exposed to providers; equal to [`Tool::name`].
    pub fn tool_name(&self) -> &str {
        &self.name
    }
}

#[async_trait]
impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name.clone(),
            self.description.clone(),
            self.parameters.clone(),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Mcp)
    }

    fn is_read_only(&self) -> bool {
        false
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        // The MCP `arguments` field must be a JSON object; `serde_json` supplies the contract's
        // `Invalid arguments: <serde_error>` message for any other JSON shape.
        let arguments = serde_json::from_value::<serde_json::Map<String, Value>>(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;
        // Permission is checked before any `tools/call` reaches the server. The `mcp` action's
        // target is the namespaced tool name, so `[permissions.mcp]` pattern rules authorize
        // individual tools (for example `"server_*" = "allow"` or `"server_echo" = "deny"`).
        ctx.check_permission(PermissionAction::Mcp, self.name.clone())
            .await?;
        let call = self.client.call_tool(
            &self.original_name,
            Value::Object(arguments),
            &self.parameters,
        );
        // Per-call timeout (T57): a server that stops answering never parks the turn forever.
        let bounded = tokio::time::timeout(self.request_timeout, call);
        let outcome = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
            result = bounded => match result {
                Ok(result) => result.map_err(|error| tool_error_from_mcp(&error))?,
                Err(_) => {
                    return Err(ToolError::Timeout(format!(
                        "MCP tool `{}` on server `{}` did not answer within {:?}",
                        self.name, self.server, self.request_timeout
                    )))
                }
            },
        };
        if outcome.is_error {
            let message = if outcome.content.trim().is_empty() {
                format!(
                    "MCP tool `{}` on server `{}` returned an error",
                    self.name, self.server
                )
            } else {
                outcome.content
            };
            return Err(ToolError::Other(message));
        }
        Ok(ToolOutput::text(outcome.content))
    }
}

fn tool_error_from_mcp(error: &McpError) -> ToolError {
    match error {
        McpError::StartupTimeout { .. } | McpError::RequestTimeout { .. } => {
            ToolError::Timeout(error.to_string())
        }
        McpError::Io(_) => ToolError::Io(error.to_string()),
        _ => ToolError::Other(error.to_string()),
    }
}
