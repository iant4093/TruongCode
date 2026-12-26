//! One manually approved MCP event page. There is no subscription, background
//! work or stored cursor. A caller must explicitly request every page.

mod schema;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::events::{Delivery, EventDescriptor};
use super::limits::{valid_identifier, MAX_CURSOR_CHARS, MAX_NAME_CHARS};
use super::manager::{CatalogTarget, McpManager};
use super::resource_tool::UNTRUSTED_NOTICE;
use super::{modern, protocol, McpError};

/// Fetch one page without opening a push stream or scheduling another poll.
pub const POLL_MCP_EVENTS_TOOL: &str = "poll_mcp_events";
const MAX_ARGUMENT_BYTES: usize = 16 * 1024;
const MAX_PAGE_BYTES: usize = 64 * 1024;
const MAX_EVENTS: usize = 128;
const MAX_REPLAY_MS: u64 = 60 * 60 * 1_000;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Read-only MCP event polling for negotiated, modern event servers.
pub struct PollMcpEventsTool {
    manager: McpManager,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    server: String,
    event: String,
    arguments: Option<Map<String, Value>>,
    cursor: Option<String>,
    max_age_ms: Option<u64>,
}

fn invalid() -> ToolError {
    ToolError::InvalidArguments(
        "Invalid arguments: expected an MCP server, event, optional argument object and bounded cursor. maxAgeMs requires a cursor and cannot exceed one hour.".into(),
    )
}

fn valid_cursor(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= MAX_CURSOR_CHARS
        && !value.chars().any(char::is_control)
}

/// Enforce limits without allocating a serialized copy of a rejected input.
/// This also applies the smaller event wire budget to stdio responses.
fn fits_json(value: &impl serde::Serialize, limit: usize) -> bool {
    struct Remaining(usize);
    impl std::io::Write for Remaining {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or_else(|| std::io::Error::other("MCP event size limit"))?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Remaining(limit), value).is_ok()
}

impl Request {
    fn parse(raw: Value) -> Result<Self, ToolError> {
        if !raw.is_object()
            || raw.get("arguments").is_some_and(Value::is_null)
            || raw.get("maxAgeMs").is_some_and(Value::is_null)
        {
            return Err(invalid());
        }
        let request: Self = serde_json::from_value(raw).map_err(|_| invalid())?;
        if [&request.server, &request.event]
            .iter()
            .any(|id| valid_identifier(id, MAX_NAME_CHARS) != Some(id.as_str()))
            || request.cursor.as_deref().is_some_and(|c| !valid_cursor(c))
            || request
                .max_age_ms
                .is_some_and(|ms| request.cursor.is_none() || ms > MAX_REPLAY_MS)
            || !fits_json(&request.arguments, MAX_ARGUMENT_BYTES)
        {
            return Err(invalid());
        }
        Ok(request)
    }

    fn params(self) -> Value {
        let mut params = json!({"name":self.event,"cursor":self.cursor});
        if let Some(arguments) = self.arguments {
            params["arguments"] = Value::Object(arguments);
        }
        if self.cursor.is_some() {
            params["maxAgeMs"] = Value::from(self.max_age_ms.unwrap_or(MAX_REPLAY_MS));
        }
        params
    }
}

impl PollMcpEventsTool {
    /// Bind to the runtime's live server registry.
    pub fn new(manager: McpManager) -> Self {
        Self { manager }
    }

    async fn descriptor(
        &self,
        target: &CatalogTarget,
        name: &str,
    ) -> Result<EventDescriptor, ToolError> {
        let result = self
            .manager
            .event_catalog(target, Delivery::Poll)
            .await
            .map_err(request_error)?;
        // A later declaration might be a duplicate or a hidden alternative.
        // Only a complete, unambiguous catalog can authorize routing.
        if result.truncated {
            return Err(ToolError::Other(
                "MCP event catalog is incomplete. Cannot verify this event.".into(),
            ));
        }
        result
            .events
            .into_iter()
            .find(|entry| entry.event == name)
            .ok_or_else(|| {
                ToolError::Other(
                    "No unique, visible poll event with this name is available.".into(),
                )
            })
    }

    async fn read(&self, request: Request, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let selected = self.manager.event_target(&request.server);
        ctx.check_permission_with_description(
            PermissionAction::Mcp,
            format!("mcp events: {}", request.server),
            Some("List the server’s event types and recheck the selected declaration after poll approval. This does not read events.".into()),
        ).await?;
        active(ctx)?;
        let target = selected.map_err(|_| {
            ToolError::Other("This server is not connected with MCP event support.".into())
        })?;
        let event = self.descriptor(&target, &request.event).await?;
        let params = request.params();
        let mut validator = schema::Validator::new();
        validator.check(&event.args)?;
        validator.check(&event.data)?;
        if !validator.matches(&event.args, params.get("arguments").unwrap_or(&json!({})))? {
            return Err(ToolError::InvalidArguments(
                "Invalid arguments: values do not match this event’s input schema.".into(),
            ));
        }
        // Preflight routing on stdio too. No value is copied into the
        // permission preview, rule target, transport error or diagnostic.
        modern::route(
            &mut reqwest::header::HeaderMap::new(),
            &json!({"params":params}),
            "events/poll",
            Some(&event.args),
        )
        .map_err(|_| {
            ToolError::InvalidArguments(
                "Invalid arguments: unsupported MCP event routing values.".into(),
            )
        })?;
        let binding = {
            let review = zeroize::Zeroizing::new(
                serde_json::to_vec(&(&event, &params)).map_err(|_| invalid())?,
            );
            self.manager
                .event_binding(&target, &review)
                .map_err(request_error)?
        };
        let permission = format!(
            "mcp poll: {}:{}:{binding}",
            component(&target.server),
            component(&event.event)
        );
        let count = params["arguments"].as_object().map_or(0, Map::len);
        let start = if params["cursor"].is_string() {
            "Resume from a supplied cursor"
        } else {
            "Start from now"
        };
        active(ctx)?;
        ctx.check_permission_with_description(
            PermissionAction::Mcp,
            permission,
            Some(format!("Read one event page. {start} with {count} argument fields. Argument and cursor values stay out of the preview. No subscription or automatic retry.")),
        ).await?;
        active(ctx)?;
        let current = self.descriptor(&target, &event.event).await?;
        if current != event {
            return Err(ToolError::Other(
                "MCP event declaration changed. Review it again before polling.".into(),
            ));
        }
        active(ctx)?;
        let result = self
            .manager
            .poll_events(&target, params, &event.args)
            .await
            .map_err(request_error)?;
        active(ctx)?;
        page(result, &event, &mut validator)
    }
}

fn active(ctx: &ToolContext) -> Result<(), ToolError> {
    if ctx.cancel.is_cancelled() {
        Err(ToolError::Cancelled)
    } else {
        Ok(())
    }
}

/// Prevent delimiters, path normalization and glob characters in either
/// name from changing the meaning of a remembered approval.
fn component(name: &str) -> String {
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-') {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn request_error(error: McpError) -> ToolError {
    match error {
        McpError::RequestTimeout { .. } | McpError::StartupTimeout { .. } => {
            ToolError::Timeout("MCP event request timed out.".into())
        }
        McpError::Protocol(message) if message.starts_with("MCP event connection changed") => {
            ToolError::Other("MCP event connection changed. Review the server again.".into())
        }
        McpError::AuthRequired { .. } => {
            ToolError::Other("MCP event polling requires authentication.".into())
        }
        _ => ToolError::Other("MCP event request failed. No automatic retry was made.".into()),
    }
}

#[async_trait]
impl Tool for PollMcpEventsTool {
    fn name(&self) -> &str {
        POLL_MCP_EVENTS_TOOL
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name(),
            "Read one untrusted event page from a connected MCP server. Use list_mcp_events with delivery poll to find an event and its argument schema. Omit cursor to start from now. Supply the returned cursor explicitly to resume. No subscription or automatic retries.",
            json!({"type":"object","properties":{
                "server":{"type":"string","minLength":1,"maxLength":MAX_NAME_CHARS},
                "event":{"type":"string","minLength":1,"maxLength":MAX_NAME_CHARS},
                "arguments":{"type":"object","description":"Arguments matching this event’s args schema"},
                "cursor":{"type":["string","null"],"minLength":1,"maxLength":MAX_CURSOR_CHARS},
                "maxAgeMs":{"type":"integer","minimum":0,"maximum":MAX_REPLAY_MS,"description":"Replay window for a supplied cursor. Defaults to one hour."}
            },"required":["server","event"],"additionalProperties":false}))
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Mcp)
    }
    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        active(ctx)?;
        let request = Request::parse(args)?;
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
            result = self.read(request, ctx) => result,
        }
    }
}

fn malformed() -> ToolError {
    ToolError::Other("Invalid MCP event page. No cursor was returned.".into())
}

fn oversized() -> ToolError {
    ToolError::Other("MCP event page exceeds the size limit. No cursor was returned.".into())
}

fn page(
    result: Value,
    event: &EventDescriptor,
    validator: &mut schema::Validator,
) -> Result<ToolOutput, ToolError> {
    if !fits_json(&result, super::limits::response_limit("events/poll")) {
        return Err(oversized());
    }
    if !protocol::assistant_content(&result) {
        return Err(malformed());
    }
    let cursor = match result.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if valid_cursor(text) => Some(text.clone()),
        _ => return Err(malformed()),
    };
    let truncated = result["truncated"].as_bool().ok_or_else(malformed)?;
    let more = result["hasMore"].as_bool().ok_or_else(malformed)?;
    let next = result["nextPollMs"]
        .as_u64()
        .filter(|n| *n <= MAX_SAFE_INTEGER)
        .ok_or_else(malformed)?;
    let rows = result
        .get("events")
        .and_then(Value::as_array)
        .ok_or_else(malformed)?;
    if rows.len() > MAX_EVENTS {
        return Err(oversized());
    }
    let mut events = Vec::new();
    let mut bytes = 0;
    for row in rows {
        let name = row["name"].as_str().ok_or_else(malformed)?;
        let id = row["eventId"].as_str().ok_or_else(malformed)?;
        let timestamp = row["timestamp"].as_str().ok_or_else(malformed)?;
        if valid_identifier(name, MAX_NAME_CHARS) != Some(name)
            || valid_identifier(id, MAX_NAME_CHARS) != Some(id)
            || !valid_timestamp(timestamp)
            || !row["data"].is_object()
        {
            return Err(malformed());
        }
        if name != event.event
            || !protocol::assistant_content(row)
            || !protocol::assistant_content(&row["data"])
            || !validator.matches(&event.data, &row["data"])?
        {
            continue;
        }
        if !fits_json(&row["data"], MAX_PAGE_BYTES - bytes) {
            return Err(oversized());
        }
        // Never echo unknown protocol fields, routing annotations or _meta.
        let item =
            json!({"eventId":id,"name":event.event,"timestamp":timestamp,"data":row["data"]});
        bytes += item.to_string().len() + 1;
        if bytes > MAX_PAGE_BYTES {
            return Err(oversized());
        }
        events.push(item);
    }
    let text = json!({"events":events,"cursor":cursor,"hasMore":more,"truncated":truncated,
        "nextPollMs":next,"notice":UNTRUSTED_NOTICE})
    .to_string();
    // A page checkpoint covers every event. Do not advance it on local
    // truncation, even when the server also reports its own replay gap.
    if text.len() > MAX_PAGE_BYTES {
        return Err(oversized());
    }
    let mut output = ToolOutput::text(text);
    output.truncated = truncated;
    Ok(output)
}

/// ISO 8601 event timestamp, with required zone and optional seconds.
fn valid_timestamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    if !text.is_ascii() || !(17..=64).contains(&bytes.len()) {
        return false;
    }
    let number = |digits: &[u8]| -> Option<u32> {
        digits.iter().try_fold(0u32, |n, b| {
            b.is_ascii_digit().then(|| n * 10 + u32::from(*b - b'0'))
        })
    };
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || !matches!(number(&bytes[11..13]), Some(0..=23))
        || !matches!(number(&bytes[14..16]), Some(0..=59))
    {
        return false;
    }
    let Some(year) = number(&bytes[..4]) else {
        return false;
    };
    let days = match number(&bytes[5..7]) {
        Some(2) if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        Some(2) => 28,
        Some(4 | 6 | 9 | 11) => 30,
        Some(1..=12) => 31,
        _ => return false,
    };
    if !number(&bytes[8..10]).is_some_and(|day| (1..=days).contains(&day)) {
        return false;
    }
    let mut tail = &bytes[16..];
    if tail.starts_with(b":") {
        if tail.len() < 4 || !matches!(number(&tail[1..3]), Some(0..=59)) {
            return false;
        }
        tail = &tail[3..];
        if let Some(fraction) = tail.strip_prefix(b".") {
            let digits = fraction
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if digits == 0 {
                return false;
            }
            tail = &fraction[digits..];
        }
    }
    tail == b"Z"
        || (tail.len() == 6
            && matches!(tail[0], b'+' | b'-')
            && tail[3] == b':'
            && matches!(number(&tail[1..3]), Some(0..=14))
            && matches!(number(&tail[4..]), Some(0..=59)))
}
