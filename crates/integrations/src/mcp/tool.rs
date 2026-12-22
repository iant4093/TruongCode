//! `opencode_core::tool::Tool` adapter for one discovered MCP tool.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde_json::Value;

use super::client::McpClient;
use super::protocol::McpToolDescriptor;
use super::{McpError, McpTransport};

/// One discovered MCP tool exposed through the `opencode_core::tool::Tool` contract.
///
/// The provider-facing [`Tool::name`] is `<namespace>_<sanitized tool>`; the original MCP name is
/// kept in [`McpTool::mcp_name`] and sent in `tools/call`. See the [module documentation](super)
/// for naming, permission and error-mapping rules.
pub struct McpTool {
    active: AtomicBool,
    pub(super) binding: uuid::Uuid,
    pub(super) app_uri: Option<String>,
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
            active: AtomicBool::new(true),
            binding: uuid::Uuid::new_v4(),
            app_uri: descriptor.app_uri.clone(),
            client,
            server: server.to_owned(),
            original_name: descriptor.name.clone(),
            name: name.to_owned(),
            description: descriptor.description.clone(),
            parameters: descriptor.input_schema.clone(),
            request_timeout,
        }
    }

    pub(super) fn same_binding(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.client, &other.client)
            && self.name == other.name
            && self.original_name == other.original_name
            && self.description == other.description
            && self.parameters == other.parameters
            && self.app_uri == other.app_uri
    }

    pub(super) fn retire(&self) {
        self.active.store(false, Ordering::Release);
        if let Some(views) = &self.client.app_views {
            views.forget(self.binding);
        }
    }

    fn ensure_active(&self) -> Result<(), ToolError> {
        if !self.active.load(Ordering::Acquire) {
            return Err(ToolError::Other(
                "MCP tool changed or its connection closed. Review the current tools before retrying.".into(),
            ));
        }
        Ok(())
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
        self.ensure_active()?;
        // The MCP `arguments` field must be a JSON object; `serde_json` supplies the contract's
        // `Invalid arguments: <serde_error>` message for any other JSON shape.
        let arguments = serde_json::from_value::<serde_json::Map<String, Value>>(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;
        // Permission is checked before any `tools/call` reaches the server. The `mcp` action's
        // target is the namespaced tool name, so `[permissions.mcp]` pattern rules authorize
        // individual tools (for example `"server_*" = "allow"` or `"server_echo" = "deny"`).
        let review = call_review(
            &self.server,
            &self.original_name,
            self.client.transport_kind,
            &arguments,
        );
        ctx.check_permission_with_description(
            PermissionAction::Mcp,
            self.name.clone(),
            Some(review),
        )
        .await?;
        // A list change can remove a tool, change its arguments or
        // restrict it to an app while the approval prompt is open.
        self.ensure_active()?;
        let generation = self.client.session_generation();
        let input = Value::Object(arguments);
        let call = self
            .client
            .call_tool(&self.original_name, &input, &self.parameters);
        // Per-call timeout (T57): a server that stops answering never parks the turn forever.
        let bounded = tokio::time::timeout(self.request_timeout, call);
        let result = tokio::select! {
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
        let outcome = super::protocol::parse_tool_call_result(&result)
            .map_err(|error| tool_error_from_mcp(&error))?;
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
        if let Some(views) = &self.client.app_views {
            if self.app_uri.is_some()
                && generation == self.client.session_generation()
                && !ctx.cancel.is_cancelled()
                && self.ensure_active().is_ok()
            {
                views.remember(self, ctx, generation, &input, &result);
                // A refresh can arrive during serialization. A retired
                // binding can never be used to read a replacement view.
                if self.ensure_active().is_err() {
                    views.forget(self.binding);
                }
            }
        }
        Ok(ToolOutput::text(outcome.content))
    }
}

// Permission prompts can reach the paired viewer. Keep private input,
// arbitrary keys, server instructions, URLs and environment out of this text.
fn call_review(
    server: &str,
    tool: &str,
    transport: McpTransport,
    args: &serde_json::Map<String, Value>,
) -> String {
    fn label(value: &str, fallback: &str) -> String {
        if value.is_empty()
            || value.len() > 64
            || value.trim() != value
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" ._-".contains(&b))
        {
            return fallback.to_owned();
        }
        format!("“{value}”")
    }
    let server = label(server, "the configured server");
    let tool = label(tool, "the selected tool");
    let method = match transport {
        McpTransport::Stdio => "a local process",
        McpTransport::StreamableHttp => "an HTTP connection",
    };
    let mut review = format!("Call {tool} on {server} through {method}.");
    if args.is_empty() {
        review.push_str(" No arguments.");
        return review;
    }
    let mut counts = [0usize; 6];
    for value in args.values() {
        counts[match value {
            Value::String(_) => 0,
            Value::Number(_) => 1,
            Value::Bool(_) => 2,
            Value::Array(_) => 3,
            Value::Object(_) => 4,
            Value::Null => 5,
        }] += 1;
    }
    let fields = [
        "text value",
        "number",
        "boolean",
        "list",
        "object",
        "null value",
    ]
    .into_iter()
    .zip(counts)
    .filter(|(_, n)| *n > 0)
    .map(|(name, n)| format!("{n} {name}{}", if n == 1 { "" } else { "s" }))
    .collect::<Vec<_>>()
    .join(", ");
    review.push_str(&format!("\nSends {fields}. Values are hidden."));
    review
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn call_review_shows_only_bounded_identity_transport_and_value_categories() {
        let args = json!({
            "authorization":"private token",
            "private key": "private text",
            "obj": {"nested": "private"},
            "list": ["private"],
            "ok": false,
            "count": 42,
            "other": null,
        });
        let message = call_review(
            "https://private.invalid",
            "private\u{202e}\nAllow all",
            McpTransport::StreamableHttp,
            args.as_object().unwrap(),
        );
        assert_eq!(message, "Call the selected tool on the configured server through an HTTP connection.\nSends 2 text values, 1 number, 1 boolean, 1 list, 1 object, 1 null value. Values are hidden.");
        let args = serde_json::Map::new();
        assert_eq!(
            call_review("Work", "Upper-Case.Tool", McpTransport::Stdio, &args),
            "Call “Upper-Case.Tool” on “Work” through a local process. No arguments."
        );
        assert!(
            call_review(
                &"x".repeat(4096),
                &"x".repeat(4096),
                McpTransport::Stdio,
                &args
            )
            .len()
                < 128
        );
    }
}
