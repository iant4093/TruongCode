//! `opencode_core::tool::Tool` adapter for one discovered MCP tool.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{
    Tool, ToolContext, ToolDefinition, ToolError, ToolMediaSupport, ToolOutput,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::client::McpClient;
use super::protocol::McpToolDescriptor;
use super::{McpError, McpTransport};

/// One discovered MCP tool exposed through the `opencode_core::tool::Tool` contract.
///
/// The provider-facing [`Tool::name`] is `<namespace>_<sanitized tool>`; the original MCP name is
/// kept in [`McpTool::mcp_name`] and sent in `tools/call`. See the [module documentation](super)
/// for naming, permission and error-mapping rules.
pub struct McpTool {
    retired: CancellationToken,
    pub(super) binding: uuid::Uuid,
    pub(super) app_uri: Option<String>,
    client: Arc<McpClient>,
    server: String,
    original_name: String,
    name: String,
    description: String,
    parameters: Value,
    plain: bool,
    request_timeout: Duration,
}

enum Attempt {
    Complete(Value),
    Relist(Duration),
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
            retired: CancellationToken::new(),
            binding: uuid::Uuid::new_v4(),
            app_uri: descriptor
                .app_uri
                .as_ref()
                // Capability loss invalidates the view, not an otherwise
                // identical tool. finish_call checks the current session.
                .filter(|_| client.advertised_app_resources())
                .cloned(),
            client,
            server: server.to_owned(),
            original_name: descriptor.name.clone(),
            name: name.to_owned(),
            description: descriptor.description.clone(),
            parameters: descriptor.input_schema.clone(),
            plain: descriptor.plain,
            request_timeout,
        }
    }

    pub(super) fn same_binding(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.client, &other.client)
            && self.name == other.name
            && self.original_name == other.original_name
            && self.description == other.description
            && self.parameters == other.parameters
            && self.plain == other.plain
            && self.app_uri == other.app_uri
    }

    /// Only a complete, unambiguous descriptor is eligible for the
    /// single recovery of a rejected call. Extensions can hide additional
    /// routing or an approval step not present in the model schema.
    pub(super) fn renewable(&self) -> bool {
        self.plain && self.app_uri.is_none() && !self.retired.is_cancelled()
    }

    pub(super) fn retire(&self) {
        self.retired.cancel();
        if let Some(views) = &self.client.app_views {
            views.forget(self.binding);
        }
    }

    fn ensure_active(&self) -> Result<(), ToolError> {
        if self.retired.is_cancelled() {
            return Err(ToolError::Other(
                "MCP tool changed or its connection closed. Review the current tools before retrying.".into(),
            ));
        }
        Ok(())
    }

    // A continuation belongs to the original approved invocation. Never
    // rediscover the server or call a replacement tool after waiting for the
    // user. Time spent in the UI does not consume the transport budget.
    async fn invoke(
        &self,
        input: &Value,
        ctx: &ToolContext,
        generation: u64,
        handler: Option<&dyn super::McpFormHandler>,
        mut remaining: Duration,
    ) -> Result<Attempt, ToolError> {
        let mut reply = None;
        let mut declined = false;
        let mut review = Duration::from_secs(300);
        const MAX_ROUNDS: usize = 3;
        for attempt in 0..=MAX_ROUNDS {
            self.ensure_active()?;
            if self.client.session_generation() != generation {
                return Err(ToolError::Other(
                    "MCP connection changed. No form response sent.".into(),
                ));
            }
            let start = tokio::time::Instant::now();
            let call = self.client.call_tool(
                (&self.original_name, generation),
                input,
                &self.parameters,
                handler,
                reply.take(),
                ctx,
            );
            let result = tokio::time::timeout(remaining, call).await.map_err(|_| {
                ToolError::Timeout(format!(
                    "MCP tool `{}` on server `{}` did not answer within {:?}",
                    self.name, self.server, self.request_timeout
                ))
            })?;
            remaining = remaining.saturating_sub(start.elapsed());
            let result = match result {
                Err(McpError::HeaderMismatch) if attempt == 0 => {
                    return Ok(Attempt::Relist(remaining))
                }
                Err(error) if attempt == 0 => return Err(tool_error_from_mcp(&error)),
                Err(_) => {
                    return Err(ToolError::Other(
                        "MCP server did not complete the form request.".into(),
                    ))
                }
                Ok(value) => value,
            };
            if result["resultType"] != "input_required" {
                return Ok(Attempt::Complete(result));
            }
            let Some(handler) = handler else {
                return Err(ToolError::Other(
                    "MCP form requires an interactive host.".into(),
                ));
            };
            if declined || attempt == MAX_ROUNDS || remaining.is_zero() {
                return Err(ToolError::Other(
                    "Stopped repeated MCP form requests.".into(),
                ));
            }
            self.ensure_active()?;
            let round = super::forms::Round::parse(
                &result,
                super::McpFormOrigin {
                    server: self.server.clone(),
                    tool: self.original_name.clone(),
                    transport: self.client.transport_kind,
                },
            )
            .map_err(|err| ToolError::Other(err.into()))?;
            let start = tokio::time::Instant::now();
            let response =
                tokio::time::timeout(review, round.ask(handler, ctx.session_id, &ctx.call_id))
                    .await
                    .map_err(|_| {
                        ToolError::Timeout("MCP form expired. No pending answers sent.".into())
                    })??;
            review = review.saturating_sub(start.elapsed());
            declined = response.declined;
            reply = Some(response);
            // Resume only after a fresh cancellation check. A ready broker
            // future and a cancelled owner can wake on the very same tick.
            if ctx.cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
        }
        Err(ToolError::Other(
            "Stopped repeated MCP form requests.".into(),
        ))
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
        self.execute_for(args, ctx, None, ToolMediaSupport::default())
            .await
    }

    async fn execute_with_native_documents(
        &self,
        args: Value,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        self.execute_with_native_media(
            args,
            ctx,
            ToolMediaSupport {
                documents: true,
                ..Default::default()
            },
        )
        .await
    }

    async fn execute_with_native_media(
        &self,
        args: Value,
        ctx: &ToolContext,
        support: ToolMediaSupport,
    ) -> Result<ToolOutput, ToolError> {
        self.execute_for(args, ctx, None, support).await
    }
}

struct InteractiveTool {
    tool: Arc<McpTool>,
    handler: Arc<dyn super::McpFormHandler>,
}

#[async_trait]
impl Tool for InteractiveTool {
    fn name(&self) -> &str {
        self.tool.name()
    }
    fn definition(&self) -> ToolDefinition {
        self.tool.definition()
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        self.tool.permission_action()
    }
    fn is_read_only(&self) -> bool {
        self.tool.is_read_only()
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.tool
            .execute_for(
                args,
                ctx,
                Some(self.handler.as_ref()),
                ToolMediaSupport::default(),
            )
            .await
    }

    async fn execute_with_native_documents(
        &self,
        args: Value,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        self.execute_with_native_media(
            args,
            ctx,
            ToolMediaSupport {
                documents: true,
                ..Default::default()
            },
        )
        .await
    }

    async fn execute_with_native_media(
        &self,
        args: Value,
        ctx: &ToolContext,
        support: ToolMediaSupport,
    ) -> Result<ToolOutput, ToolError> {
        self.tool
            .execute_for(args, ctx, Some(self.handler.as_ref()), support)
            .await
    }
}

impl McpTool {
    pub(super) fn interactive(
        self: &Arc<Self>,
        handler: Arc<dyn super::McpFormHandler>,
    ) -> Arc<dyn Tool> {
        Arc::new(InteractiveTool {
            tool: self.clone(),
            handler,
        })
    }

    async fn execute_for(
        &self,
        args: Value,
        ctx: &ToolContext,
        handler: Option<&dyn super::McpFormHandler>,
        support: ToolMediaSupport,
    ) -> Result<ToolOutput, ToolError> {
        ctx.ensure_writable()?;
        self.ensure_active()?;
        let generation = self.client.session_generation();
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
        if self.client.session_generation() != generation {
            return Err(ToolError::Other(
                "MCP session changed. Review the tool again.".into(),
            ));
        }
        let input = Value::Object(arguments);
        let first = self
            .guarded_call(&input, ctx, generation, handler, self.request_timeout)
            .await?;
        match first {
            Attempt::Complete(result) => {
                self.finish_call(result, input, generation, ctx, support)
                    .await
            }
            Attempt::Relist(remaining) => {
                let (fresh, budget) = self
                    .refresh_headers(&input, ctx, generation, remaining)
                    .await?;
                let Attempt::Complete(result) = fresh
                    .guarded_call(&input, ctx, generation, handler, budget)
                    .await?
                else {
                    return Err(tool_error_from_mcp(&McpError::HeaderMismatch));
                };
                fresh
                    .finish_call(result, input, generation, ctx, support)
                    .await
            }
        }
    }

    async fn guarded_call(
        &self,
        input: &Value,
        ctx: &ToolContext,
        generation: u64,
        handler: Option<&dyn super::McpFormHandler>,
        budget: Duration,
    ) -> Result<Attempt, ToolError> {
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
            _ = self.retired.cancelled() => Err(ToolError::Other("MCP tool changed or its connection closed. Review the current tools before retrying.".into())),
            result = self.invoke(input,ctx,generation,handler,budget) => result,
        }
    }

    async fn refresh_headers(
        &self,
        input: &Value,
        ctx: &ToolContext,
        generation: u64,
        remaining: Duration,
    ) -> Result<(Arc<McpTool>, Duration), ToolError> {
        let stale = || tool_error_from_mcp(&McpError::HeaderMismatch);
        let expired = || {
            ToolError::Timeout("MCP routing refresh exceeded the original request timeout.".into())
        };
        self.ensure_active()?;
        if generation != self.client.session_generation() {
            return Err(stale());
        }
        if remaining.is_zero() {
            return Err(expired());
        }
        let start = tokio::time::Instant::now();
        let fresh = tokio::select! {
            biased;
            _=ctx.cancel.cancelled()=>return Err(ToolError::Cancelled),
            _=self.retired.cancelled()=>return Err(stale()),
            result=tokio::time::timeout(remaining,self.client.catalog.relist(&self.client,self))=>
                result.map_err(|_|expired())?.ok_or_else(stale)?,
        };
        let remaining = remaining.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(expired());
        }
        // Installing a replacement retires this handle. Never revive it or
        // transfer the first approval to a different action, view, or owner.
        fresh.ensure_active()?;
        if !self.plain
            || !fresh.plain
            || !Arc::ptr_eq(&self.client, &fresh.client)
            || generation != fresh.client.session_generation()
            || self.app_uri.is_some()
            || fresh.app_uri.is_some()
            || self.description != fresh.description
            || self.original_name != fresh.original_name
            || self.name != fresh.name
            || !super::modern::reroutes(&self.parameters, &fresh.parameters, input)
        {
            return Err(stale());
        }
        let summary = call_review(
            &fresh.server,
            &fresh.original_name,
            fresh.client.transport_kind,
            input.as_object().ok_or_else(stale)?,
        );
        let approval=ctx.check_permission_with_description(
            PermissionAction::Mcp,format!("mcp header retry: {}",fresh.name),
            Some(format!("The server rejected the routing headers before execution. Send the same arguments once with updated routing headers? Header values can be logged by intermediaries. {summary}")));
        tokio::select! {
            biased;
            _=ctx.cancel.cancelled()=>return Err(ToolError::Cancelled),
            _=fresh.retired.cancelled()=>return Err(stale()),
            result=approval=>result?,
        }
        fresh.ensure_active()?;
        if generation != fresh.client.session_generation() {
            return Err(stale());
        }
        Ok((fresh, remaining))
    }

    async fn finish_call(
        &self,
        result: Value,
        input: Value,
        generation: u64,
        ctx: &ToolContext,
        support: ToolMediaSupport,
    ) -> Result<ToolOutput, ToolError> {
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
        let images = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled()=>return Err(ToolError::Cancelled),
            _ = self.retired.cancelled()=>return Err(ToolError::Other("MCP tool changed while reading its result.".into())),
            images = super::images::collect(&result) => images,
        };
        if let Some(views) = &self.client.app_views {
            if self.app_uri.is_some()
                && self.client.supports_app_view(generation)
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
        let mut output = ToolOutput::text(outcome.content).with_images(images);
        if support != ToolMediaSupport::default()
            && self.app_uri.is_none()
            && generation == self.client.session_generation()
        {
            tokio::select! {
                biased;
                _=ctx.cancel.cancelled()=>return Err(ToolError::Cancelled),
                _=self.retired.cancelled()=>return Err(ToolError::Other("MCP tool changed after execution. No files were sent.".into())),
                done=async {
                    if support.documents {
                        super::resources::inline_documents(&self.server,&result,ctx,&mut output).await?;
                    }
                    if let Some(input)=support.recordings {
                        if generation==self.client.session_generation() {
                            super::recordings::from_call(&self.server,&self.name,&result,input,ctx,&mut output).await?;
                        }
                    }
                    Ok::<_,ToolError>(())
                }=>done?,
            }
            if ctx.cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            self.ensure_active()?;
            if generation != self.client.session_generation() {
                output.documents.clear();
                output.recordings.clear();
            }
        }
        Ok(output)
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
        McpError::Rpc { code: -32020, .. } => {
            ToolError::Other("MCP routing error. The call was not repeated.".into())
        }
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
